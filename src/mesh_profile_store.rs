//! 宿主创建和编辑私有节点配置；身份生成及 YAML 校验委派 Core，编辑只发布磁盘文件。
use crate::{control::MeshSource, core_process, ipc, output::CliError, security};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use zeroize::Zeroize;

fn binding_path() -> Result<PathBuf, CliError> {
    if crate::config_home::installed() {
        return Ok(Path::new(crate::config_home::INSTALL_DIRECTORY)
            .join("state/nodus")
            .join("mesh-bindings.json"));
    }
    Ok(crate::config_home::default_path()?.with_file_name("mesh-bindings.json"))
}

pub(crate) fn initialize(
    name: &str,
    bind: &str,
    profile: Option<&Path>,
    config: Option<&Path>,
) -> Result<Value, CliError> {
    let source = MeshSource::resolve(
        profile.map(security::resolve_authorized_path).transpose()?,
        config,
    )?;
    let output = source.path().to_owned();
    let parent = output
        .parent()
        .ok_or_else(|| CliError::usage("配置输出缺少父目录"))?;
    let reserved = binding_path()?;
    if output.file_name() == reserved.file_name()
        && (output == reserved
            || reserved
                .parent()
                .and_then(|p| p.canonicalize().ok())
                .is_some_and(|p| parent.canonicalize().is_ok_and(|dir| dir == p)))
    {
        return Err(CliError::usage("配置路径不能占用本机绑定表"));
    }
    if source.device() {
        // 主 YAML 由宿主维护，节点私密材料只进入设备状态，不能覆盖主配置。
        let address = bind
            .parse()
            .map_err(|_| CliError::usage("监听地址必须为 IP"))?;
        // 单次命令只解析一次服务路径，防止重载单元期间初始化到另一文件。
        if crate::config_home::installed() {
            crate::config_home::initialize(Some(&output))?;
        } else {
            crate::config_home::initialize(config)?;
        }
        crate::core_bridge::check_config_file(&output, crate::core_bridge::ConfigKind::Main, None)?;
        return update_bindings(&output, |entries, key| {
            if entries.contains_key(&key) {
                return Err(CliError::usage("默认节点已初始化，禁止覆盖"));
            }
            let mut generated = Document(core_process::once(
                json!({"op":"generate_profile","name":name,"bind":bind}),
            )?);
            let public_key = generated.0["public_key"]
                .as_str()
                .ok_or_else(|| CliError::protocol_incompatible("mesh-init", "缺少公钥"))?
                .to_owned();
            let Value::String(yaml) = generated.0["profile_yaml"].take() else {
                return Err(CliError::protocol_incompatible(
                    "mesh-init",
                    "Core 未返回节点配置",
                ));
            };
            entries.insert(
                key,
                DeviceBinding {
                    name: name.into(),
                    bind: address,
                    autostart: false,
                    expected_public_key: Some(public_key),
                    identity: Some(Identity(yaml)),
                },
            );
            Ok(
                json!({"profile":output,"public_key":generated.0["public_key"],"name":name,"running":false}),
            )
        });
    }
    if output
        .try_exists()
        .map_err(|e| CliError::io("mesh-init", e))?
    {
        return Err(CliError::usage("配置已存在，禁止重新初始化或覆盖"));
    }
    security::verify_private_directory(parent)?;
    use nix::fcntl::{AT_FDCWD, Flock, FlockArg, RenameFlags, renameat2};
    let directory = fs::File::open(parent).map_err(|e| CliError::io("mesh-init-directory", e))?;
    let lock = Flock::lock(directory, FlockArg::LockExclusiveNonblock)
        .map_err(|(_, e)| CliError::io("mesh-init-lock", e.into()))?;
    match fs::symlink_metadata(&output) {
        Ok(_) => return Err(CliError::usage("配置已存在，禁止重新初始化或覆盖")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(CliError::io("mesh-init", e)),
    }
    let binding = DeviceBinding {
        name: name.into(),
        bind: bind
            .parse()
            .map_err(|_| CliError::usage("监听地址必须为 IP"))?,
        autostart: false,
        expected_public_key: None,
        identity: None,
    };
    let mut generated =
        core_process::once(json!({"op":"generate_profile","name":name,"bind":bind}))?;
    let result = (|| {
        let yaml = generated["profile_yaml"]
            .as_str()
            .ok_or_else(|| CliError::protocol_incompatible("mesh-init", "Core 未返回节点配置"))?;
        let stage = parent.join(format!(".nodus-profile-{}", ipc::identity()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&stage)
            .map_err(|e| CliError::io("mesh-init", e))?;
        let publish = (|| {
            file.write_all(yaml.as_bytes())
                .and_then(|()| file.sync_all())
                .map_err(|e| CliError::io("mesh-init", e))?;
            // 发布瞬间只有一个名字，进程中断也不会留下需要修复的双链接。
            renameat2(
                AT_FDCWD,
                &stage,
                AT_FDCWD,
                &output,
                RenameFlags::RENAME_NOREPLACE,
            )
            .map_err(|e| CliError::io("mesh-publish", e.into()))
        })();
        if let Err(error) = publish {
            let _ = fs::remove_file(&stage);
            return Err(error);
        }
        lock.sync_all().map_err(|_| CliError::ipc_unconfirmed())?;
        Ok(
            json!({"profile":output,"public_key":generated["public_key"],"name":name,"running":false}),
        )
    })();
    drop(lock);
    let result = result.and_then(|value| {
        save_binding(&output, binding)?;
        Ok(value)
    });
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
    profile: &MeshSource,
    name: &str,
    public_key: &str,
    domain: &str,
    port: u16,
) -> Result<Value, CliError> {
    let binding = load_binding(profile.path())?;
    edit(profile, name, |text| {
        let mut prepared = Document(core_process::once(
            json!({"op":"prepare_profile","request":{
          "profile_yaml":text,"local_name":binding.name,
          "upsert_peer":{"name":name,"public_key":public_key,"transport":"wss","address":[domain],"port":port}}}),
        )?);
        Ok(Document(prepared.0["profile_document"].take()))
    })
}

pub(crate) fn configure_tunnel(
    profile: &MeshSource,
    name: &str,
    config: Option<(&str, &Path)>,
) -> Result<Value, CliError> {
    // 凭据只从已核验的私有文件读取，不作为命令行原文、输出或第三方进程参数。
    let token = config
        .map(|(_, path)| security::read_secret_file_string(path))
        .transpose()?;
    let binding = load_binding(profile.path())?;
    edit(profile, name, |text| {
        let mut prepared = Document(core_process::once(
            json!({"op":"prepare_profile","request":{
          "profile_yaml":text,"local_name":binding.name,
          "tunnel":{"name":name,"hostname":config.map(|(host,_)| host),"token":token.as_ref().map(|t|t.expose_str())}}}),
        )?);
        Ok(Document(prepared.0["profile_document"].take()))
    })
}

/// 同目录文件操作由目录锁串行化；完整 Core 校验通过后原子发布，失败不修改原配置。
/// 外部编辑不遵守锁时，在发布前复核读取内容；同 UID 的恶意并发写不在该锁的信任边界内。
fn edit(
    source: &MeshSource,
    name: &str,
    change: impl FnOnce(&str) -> Result<Document, CliError>,
) -> Result<Value, CliError> {
    use nix::fcntl::{Flock, FlockArg};
    use zeroize::Zeroizing;
    let profile = security::resolve_authorized_path(source.path())?;
    let binding = load_binding(&profile)?;
    let embedded = source.device();
    if embedded != binding.identity.is_some() {
        return Err(CliError::usage("配置来源与设备记录不符"));
    }
    if !embedded {
        security::verify_private_directory(
            profile
                .parent()
                .ok_or_else(|| CliError::usage("节点配置缺少父目录"))?,
        )?;
    }
    let original = binding.input(source)?;
    let text = std::str::from_utf8(original.expose_bytes())
        .map_err(|_| CliError::usage("节点配置必须为 UTF-8 YAML"))?;
    let document = change(text)?;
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
    if embedded {
        return update_bindings(&profile, |entries, key| {
            let identity = entries
                .get_mut(&key)
                .and_then(|b| b.identity.as_mut())
                .ok_or_else(|| CliError::usage("缺少默认节点身份"))?;
            if identity.0.as_bytes() != original.expose_bytes() {
                return Err(CliError::deployment_failed(
                    "mesh-profile-changed",
                    "编辑期间身份已变更",
                ));
            }
            let changed = identity.0 != *yaml;
            if changed {
                *identity = Identity(yaml.to_string());
            }
            Ok(json!({"profile":profile,"name":name,"changed":changed,"applied":false}))
        });
    }
    let parent = profile
        .parent()
        .ok_or_else(|| CliError::usage("节点配置缺少父目录"))?;
    security::verify_private_directory(parent)?;
    let directory =
        fs::File::open(parent).map_err(|e| CliError::io("mesh-profile-directory", e))?;
    let lock = Flock::lock(directory, FlockArg::LockExclusiveNonblock)
        .map_err(|(_, e)| CliError::io("mesh-profile-lock", e.into()))?;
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
    profile: &MeshSource,
    name: &str,
    hostname: &str,
    account_id: &str,
    tunnel_id: &str,
    api_token_file: &Path,
    timeout_ms: u64,
) -> Result<Value, CliError> {
    let api_token = security::read_secret_file_string(api_token_file)?;
    let mut result = edit(profile, name, |text| {
        let prepared = Document(core_process::once(
            json!({"op":"cloudflare_tunnel_prepare","request":{"profile_yaml":text,"name":name,"hostname":hostname,"account_id":account_id,"tunnel_id":tunnel_id,"api_token":api_token.expose_str(),"timeout_ms":timeout_ms}}),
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
        Ok(Document(value))
    })?;
    result["fetched"] = json!(true);
    result["persisted"] = json!(true);
    Ok(result)
}

/// 默认节点的 Core 私有文档随本机绑定原子保存，离开作用域即擦除。
#[derive(serde::Serialize, serde::Deserialize, zeroize::ZeroizeOnDrop, PartialEq)]
#[serde(transparent)]
struct Identity(String);

/// 本机选择不跟随共享 YAML；只在运行用户的本地配置目录保存。
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeviceBinding {
    pub name: String,
    pub bind: std::net::IpAddr,
    // 自启仅由主配置对应的设备记录控制，身份随记录核验。
    autostart: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<Identity>,
}
fn profile_key(profile: &Path) -> Result<String, CliError> {
    security::resolve_authorized_path(profile)?
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| CliError::usage("配置路径必须为 UTF-8"))
}
fn bindings(path: &Path) -> Result<std::collections::BTreeMap<String, DeviceBinding>, CliError> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(CliError::io("mesh-binding-read", e)),
        Ok(_) => serde_json::from_slice(security::read_secret_file_bytes(path)?.expose_bytes())
            .map_err(|_| CliError::usage("本机绑定文件无效，原文件已保留")),
    }
}
pub(crate) fn load_binding(profile: &Path) -> Result<DeviceBinding, CliError> {
    bindings(&binding_path()?)?
        .remove(&profile_key(profile)?)
        .ok_or_else(|| CliError::usage("此设备尚未绑定该配置，请执行 mesh start --name <名称>"))
}
pub(crate) fn save_binding(profile: &Path, binding: DeviceBinding) -> Result<(), CliError> {
    update_bindings(profile, |entries, key| {
        let old = entries.get(&key);
        if old.is_some_and(|b| b.autostart != binding.autostart)
            || old.and_then(|b| b.expected_public_key.as_ref())
                != binding.expected_public_key.as_ref()
            || old.and_then(|b| b.identity.as_ref()) != binding.identity.as_ref()
        {
            return Err(CliError::deployment_failed(
                "mesh-binding-changed",
                "节点身份已变化，未覆盖设备状态",
            ));
        }
        entries.insert(key, binding);
        Ok(())
    })
}

type Bindings = std::collections::BTreeMap<String, DeviceBinding>;

fn update_bindings<T>(
    profile: &Path,
    update: impl FnOnce(&mut Bindings, String) -> Result<T, CliError>,
) -> Result<T, CliError> {
    use nix::fcntl::{Flock, FlockArg};
    use std::os::unix::fs::DirBuilderExt;
    let path = binding_path()?;
    let parent = path
        .parent()
        .ok_or_else(|| CliError::usage("本机绑定缺少目录"))?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .map_err(|e| CliError::io("mesh-binding-directory", e))?;
    security::verify_private_directory(parent)?;
    let directory =
        fs::File::open(parent).map_err(|e| CliError::io("mesh-binding-directory", e))?;
    let lock = Flock::lock(directory, FlockArg::LockExclusiveNonblock)
        .map_err(|(_, e)| CliError::io("mesh-binding-lock", e.into()))?;
    let mut entries = bindings(&path)?;
    let key = profile_key(profile)?;
    let value = update(&mut entries, key)?;
    let mut bytes = zeroize::Zeroizing::new(Vec::with_capacity(security::MAX_SECRET_FILE_BYTES));
    serde_json::to_writer(&mut *bytes, &entries)
        .map_err(|_| CliError::usage("无法编码本机绑定"))?;
    if bytes.len() > security::MAX_SECRET_FILE_BYTES {
        return Err(CliError::deployment_failed(
            "mesh-binding-capacity",
            "本机绑定表超过私有文件容量，原表已保留",
        ));
    }
    let stage = parent.join(format!(".mesh-binding-{}", ipc::identity()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&stage)
            .map_err(|e| CliError::io("mesh-binding-stage", e))?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| CliError::io("mesh-binding-write", e))?;
        fs::rename(&stage, &path).map_err(|e| CliError::io("mesh-binding-publish", e))?;
        lock.sync_all().map_err(|_| CliError::ipc_unconfirmed())
    })();
    if stage.exists() {
        fs::remove_file(stage).map_err(|e| CliError::io("mesh-binding-cleanup", e))?;
    }
    result.map(|()| value)
}

impl DeviceBinding {
    pub(crate) fn device_input(&self) -> Result<security::ManagedSecretBytes, CliError> {
        let identity = self
            .identity
            .as_ref()
            .ok_or_else(|| CliError::usage("请先执行 mesh init"))?;
        Ok(security::ManagedSecretBytes::new(
            identity.0.as_bytes().to_vec(),
        ))
    }

    pub(crate) fn input(
        &self,
        source: &MeshSource,
    ) -> Result<security::ManagedSecretBytes, CliError> {
        match source {
            MeshSource::Device(_) => self.device_input(),
            MeshSource::File(_) if self.identity.is_some() => {
                Err(CliError::usage("独立配置路径已用于设备身份"))
            }
            MeshSource::File(path) => security::read_secret_file_bytes(path),
        }
    }
}

pub(crate) fn inspect(source: &MeshSource) -> Result<Value, CliError> {
    let profile = source.path();
    let bytes = match source {
        MeshSource::File(_) => security::read_secret_file_bytes(profile)?,
        MeshSource::Device(_) => load_binding(profile)?.device_input()?,
    };
    let text = std::str::from_utf8(bytes.expose_bytes())
        .map_err(|_| CliError::usage("节点配置必须为 UTF-8 YAML"))?;
    let mut prepared = Document(core_process::once(
        json!({"op":"prepare_profile","request":{"profile_yaml":text}}),
    )?);
    Ok(json!({"profile":profile,"configured_nodes":prepared.0["configured_nodes"].take()}))
}

/// 名称交由启动入口的 Core 核验。只有同名节点沿用本机已有监听地址。
pub(crate) fn select(
    profile: &Path,
    name: &str,
    bind: Option<&str>,
) -> Result<DeviceBinding, CliError> {
    let mut previous = bindings(&binding_path()?)?.remove(&profile_key(profile)?);
    let bind = match bind {
        Some(value) => value
            .parse()
            .map_err(|_| CliError::usage("监听地址必须为 IP"))?,
        None => previous
            .as_ref()
            .filter(|b| b.name == name)
            .map_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), |b| {
                b.bind
            }),
    };
    Ok(DeviceBinding {
        name: name.into(),
        bind,
        autostart: previous.as_ref().is_some_and(|b| b.autostart),
        identity: previous.as_mut().and_then(|b| b.identity.take()),
        expected_public_key: previous.and_then(|b| b.expected_public_key),
    })
}

/// 空宿主没有设备记录；开启自启的记录必须同时持有私有身份和预期公钥。
pub(crate) fn startup(config: &Path) -> Result<Option<DeviceBinding>, CliError> {
    let binding = bindings(&binding_path()?)?.remove(&profile_key(config)?);
    match binding {
        Some(b) if b.autostart => {
            if b.identity.is_none() || b.expected_public_key.is_none() {
                return Err(CliError::deployment_failed(
                    "mesh-autostart",
                    "自启设备缺少身份或公钥",
                ));
            }
            Ok(Some(b))
        }
        _ => Ok(None),
    }
}

fn verify_identity(binding: &DeviceBinding) -> Result<(), CliError> {
    let identity = binding
        .identity
        .as_ref()
        .ok_or_else(|| CliError::usage("请先执行 mesh init"))?;
    let prepared = Document(core_process::once(
        json!({"op":"prepare_profile","request":{
            "profile_yaml":identity.0,"local_name":binding.name
        }}),
    )?);
    if binding.expected_public_key.is_none()
        || prepared.0["local_public_key"].as_str() != binding.expected_public_key.as_deref()
    {
        return Err(CliError::deployment_failed(
            "mesh-autostart",
            "设备公钥与预期不符",
        ));
    }
    Ok(())
}

/// 离线读写设备自启意图，不改变当前进程的运行状态。
pub(crate) fn autostart(config: &Path, enabled: Option<bool>) -> Result<Value, CliError> {
    let active = match enabled {
        Some(value) => update_bindings(config, |entries, key| {
            let binding = entries
                .get_mut(&key)
                .filter(|b| b.identity.is_some())
                .ok_or_else(|| CliError::usage("请先执行 mesh init"))?;
            if value {
                verify_identity(binding)?;
            }
            binding.autostart = value;
            Ok(value)
        })?,
        None => match startup(config)? {
            Some(binding) => {
                verify_identity(&binding)?;
                true
            }
            None => false,
        },
    };
    Ok(json!({"config":config,"autostart":active}))
}
