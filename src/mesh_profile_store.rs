//! 宿主创建和编辑私有节点配置；身份生成及 YAML 校验委派 Core，编辑只发布磁盘文件。
use crate::{core_process, ipc, output::CliError, security};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
};
use zeroize::Zeroize;

pub(crate) fn initialize(name: &str, bind: &str, output: &Path) -> Result<Value, CliError> {
    let output = security::resolve_authorized_path(output)?;
    let parent = output
        .parent()
        .ok_or_else(|| CliError::usage("配置输出缺少父目录"))?;
    security::verify_private_directory(parent)?;
    let mut generated =
        core_process::once(json!({"op":"generate_profile","name":name,"bind":bind}))?;
    let result = (|| {
        let yaml = generated["profile_yaml"]
            .as_str()
            .ok_or_else(|| CliError::protocol_incompatible("mesh-init", "Core 未返回节点配置"))?;
        let stage = parent.join(format!(".nodus-profile-{}", ipc::identity()));
        let publish = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&stage)
                .map_err(|e| CliError::io("mesh-init", e))?;
            file.write_all(yaml.as_bytes())
                .and_then(|()| file.sync_all())
                .map_err(|e| CliError::io("mesh-init", e))?;
            fs::hard_link(&stage, &output).map_err(|e| CliError::io("mesh-publish", e))?;
            fs::File::open(parent)
                .and_then(|f| f.sync_all())
                .map_err(|_| CliError::ipc_unconfirmed())?;
            Ok(
                json!({"profile":output,"public_key":generated["public_key"],"name":name,"running":false}),
            )
        })();
        let cleanup = fs::remove_file(&stage);
        match publish {
            Err(e) => Err(e),
            Ok(value) => {
                cleanup.map_err(|e| CliError::io("mesh-cleanup", e))?;
                Ok(value)
            }
        }
    })();
    if let Some(Value::String(yaml)) = generated.get_mut("profile_yaml") {
        yaml.zeroize();
    }
    result
}

/// 私有文档离开编辑作用域时擦除所有字符串，包括原节点身份与 Tunnel 凭据。
struct Document(Value);
fn wipe(value: &mut Value) {
    match value {
        Value::String(v) => v.zeroize(),
        Value::Array(v) => v.iter_mut().for_each(wipe),
        Value::Object(v) => v.values_mut().for_each(wipe),
        _ => {}
    }
}
impl Drop for Document {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

pub(crate) fn configure_remote(
    profile: &Path,
    name: &str,
    public_key: &str,
    domain: &str,
    port: u16,
) -> Result<Value, CliError> {
    edit(profile, name, |document| {
        let entries = document["nodus"]
            .as_array_mut()
            .ok_or_else(|| CliError::usage("配置缺少 Nodus 节点"))?;
        let candidate = json!({"type":"remote","name":name,"public_key":public_key,"transport":"wss","address":[domain],"port":port});
        if let Some(entry) = entries
            .iter_mut()
            .find(|e| e["name"].as_str() == Some(name))
        {
            if entry["type"] != "remote" {
                return Err(CliError::usage("该名称已属于本地节点"));
            }
            *entry = candidate;
        } else {
            entries.push(candidate);
        }
        Ok(())
    })
}

pub(crate) fn configure_tunnel(
    profile: &Path,
    name: &str,
    config: Option<(&str, &Path)>,
) -> Result<Value, CliError> {
    // 凭据只从已核验的私有文件读取，不作为命令行原文、输出或第三方进程参数。
    let token = config
        .map(|(_, path)| security::read_secret_file_string(path))
        .transpose()?;
    edit(profile, name, |document| {
        let entry = document["nodus"]
            .as_array_mut()
            .and_then(|entries| {
                entries
                    .iter_mut()
                    .find(|e| e["name"].as_str() == Some(name))
            })
            .ok_or_else(|| CliError::usage("未找到指定本地节点"))?;
        if entry["type"] != "local" {
            return Err(CliError::usage("Tunnel 只能配置在本地节点"));
        }
        let fields = entry
            .as_object_mut()
            .ok_or_else(|| CliError::usage("无效本地节点"))?;
        if let Some(mut previous) = fields.remove("cloudflare_tunnel") {
            wipe(&mut previous);
        }
        if let (Some((hostname, _)), Some(token)) = (config, token.as_ref()) {
            fields.insert(
                "cloudflare_tunnel".into(),
                json!({"hostname":hostname,"token":token.expose_str()}),
            );
        }
        Ok(())
    })
}

/// 同目录文件操作由目录锁串行化；完整 Core 校验通过后原子发布，失败不修改原配置。
/// 外部编辑不遵守锁时，在发布前复核读取内容；同 UID 的恶意并发写不在该锁的信任边界内。
fn edit(
    profile: &Path,
    name: &str,
    change: impl FnOnce(&mut Value) -> Result<(), CliError>,
) -> Result<Value, CliError> {
    use nix::fcntl::{Flock, FlockArg};
    use zeroize::Zeroizing;
    let profile = security::resolve_authorized_path(profile)?;
    let parent = profile
        .parent()
        .ok_or_else(|| CliError::usage("节点配置缺少父目录"))?;
    security::verify_private_directory(parent)?;
    let directory =
        fs::File::open(parent).map_err(|e| CliError::io("mesh-profile-directory", e))?;
    let lock = Flock::lock(directory, FlockArg::LockExclusiveNonblock)
        .map_err(|(_, e)| CliError::io("mesh-profile-lock", e.into()))?;
    let original = security::read_secret_file_bytes(&profile)?;
    let text = std::str::from_utf8(original.expose_bytes())
        .map_err(|_| CliError::usage("节点配置必须为 UTF-8 YAML"))?;
    let mut document = Document(core_process::once(
        json!({"op":"decode_profile","yaml":text}),
    )?);
    change(&mut document.0)?;
    // JSON 流式语法属于 YAML；使用已有 serde_json，避免另引入 YAML 库或不完整的行编辑解析器。
    // 完整文档保留未修改节点及其字段，格式和注释会规范化。
    let yaml =
        Zeroizing::new(serde_json::to_string_pretty(&document.0).map_err(|_| {
            CliError::protocol_incompatible("mesh-profile-encode", "无法编码节点配置")
        })?);
    if yaml.len() > security::MAX_SECRET_FILE_BYTES {
        return Err(CliError::usage("编辑后的节点配置超过私有配置读取容量"));
    }
    core_process::once(json!({"op":"check_yaml","kind":"mesh","yaml":yaml.as_str()}))?;
    let current = security::read_secret_file_bytes(&profile)?;
    if current.expose_bytes() != original.expose_bytes() {
        return Err(CliError::deployment_failed(
            "mesh-profile-changed",
            "配置在编辑期间发生变化，未发布候选配置",
        ));
    }
    if current.expose_bytes() == yaml.as_bytes() {
        return Ok(json!({"profile":profile,"name":name,"changed":false,"applied":false}));
    }
    let stage = parent.join(format!(".nodus-profile-{}", ipc::identity()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&stage)
        .map_err(|e| CliError::io("mesh-profile-stage", e))?;
    let published = (|| {
        file.write_all(yaml.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|e| CliError::io("mesh-profile-write", e))?;
        fs::rename(&stage, &profile).map_err(|e| CliError::io("mesh-profile-publish", e))?;
        lock.sync_all().map_err(|_| CliError::ipc_unconfirmed())?;
        Ok(json!({"profile":profile,"name":name,"changed":true,"applied":false}))
    })();
    // rename 成功后临时路径已消失；失败则只清理本次创建的临时文件。
    match fs::remove_file(&stage) {
        Ok(()) => published,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => published,
        Err(e) => match published {
            Ok(_) => Err(CliError::io("mesh-profile-cleanup", e)),
            Err(mut primary) => {
                primary.recovery_hint = Some(format!(
                    "原操作失败；本次临时文件清理也失败（{:?}），请检查私有配置目录",
                    e.kind()
                ));
                Err(primary)
            }
        },
    }
}

/// CLI 只读取已授权凭据并原子发布 Core 准备的文档；不实现 Cloudflare HTTP 或配置合并业务。
pub(crate) fn fetch_tunnel(
    profile: &Path,
    name: &str,
    hostname: &str,
    account_id: &str,
    tunnel_id: &str,
    api_token_file: &Path,
    timeout_ms: u64,
) -> Result<Value, CliError> {
    let api_token = security::read_secret_file_string(api_token_file)?;
    let mut result = edit(profile, name, |document| {
        let yaml =
            zeroize::Zeroizing::new(serde_json::to_string(document).map_err(|_| {
                CliError::protocol_incompatible("tunnel-prepare", "无法编码私有输入")
            })?);
        let prepared = Document(core_process::once(
            json!({"op":"cloudflare_tunnel_prepare","request":{"profile_yaml":yaml.as_str(),"name":name,"hostname":hostname,"account_id":account_id,"tunnel_id":tunnel_id,"api_token":api_token.expose_str(),"timeout_ms":timeout_ms}}),
        )?);
        let candidate = prepared
            .0
            .get("profile_yaml")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                CliError::protocol_incompatible("tunnel-prepare", "Core 未返回私有候选配置")
            })?;
        let value = serde_json::from_str(candidate).map_err(|_| {
            CliError::protocol_incompatible("tunnel-prepare", "Core 候选配置编码无效")
        })?;
        wipe(document);
        *document = value;
        Ok(())
    })?;
    result["fetched"] = json!(true);
    result["persisted"] = json!(true);
    Ok(result)
}
