//! 宿主创建私有节点配置；身份生成及配置校验委派 Core，不输出秘密、不覆盖已有文件。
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
