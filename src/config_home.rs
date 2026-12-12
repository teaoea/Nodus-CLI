//! 宿主默认配置定位和显式初始化。本模块只创建用户授权的 YAML，配置语义由 Core 校验。
use crate::{output::CliError, security::resolve_authorized_path};
use serde::Serialize;
use std::{
    env,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

pub(crate) const INSTALL_DIRECTORY: &str = "/usr/local/etc/nodus";
const TEMPLATE: &str = include_str!("default_config.yaml");

pub(crate) fn installed() -> bool {
    env::current_exe().is_ok_and(|path| path == Path::new(INSTALL_DIRECTORY).join("nodus"))
}

pub(crate) fn default_path() -> Result<PathBuf, CliError> {
    if installed() {
        return service_config("nodus.service");
    }
    let directory = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".config"))
        })
        .ok_or_else(|| {
            CliError::usage("Cannot locate the user configuration directory. Specify --config.")
        })?;
    resolve_authorized_path(&directory.join("nodus").join("config.yaml"))
}

/// 读取 systemd 已合并覆盖文件的启动参数，不自行解释单元文本或执行其中的命令。
pub(crate) fn service_config(unit: &str) -> Result<PathBuf, CliError> {
    if !unit.ends_with(".service")
        || unit.starts_with('-')
        || !unit
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.@-".contains(&c))
    {
        return Err(CliError::usage("Expected a valid systemd service name"));
    }
    let object = systemd(&[
        "call",
        "org.freedesktop.systemd1",
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
        "LoadUnit",
        "s",
        unit,
    ])?;
    let path = object["data"][0].as_str().ok_or_else(service_error)?;
    let reply = systemd(&[
        "get-property",
        "org.freedesktop.systemd1",
        path,
        "org.freedesktop.systemd1.Service",
        "ExecStart",
    ])?;
    exec_config(&reply["data"])
}

fn service_error() -> CliError {
    CliError::deployment_failed(
        "service-config",
        "Cannot determine the systemd --config path. Check ExecStart and busctl or specify --config.",
    )
}

fn systemd(args: &[&str]) -> Result<serde_json::Value, CliError> {
    let output = std::process::Command::new("/usr/bin/busctl")
        .env_clear()
        .args(["--system", "--timeout=5s", "--json=short"])
        .args(args)
        .output()
        .map_err(|_| service_error())?;
    if !output.status.success() {
        return Err(service_error());
    }
    serde_json::from_slice(&output.stdout).map_err(|_| service_error())
}

fn exec_config(entries: &serde_json::Value) -> Result<PathBuf, CliError> {
    let [entry] = entries.as_array().ok_or_else(service_error)?.as_slice() else {
        return Err(service_error());
    };
    let mut args = entry[1]
        .as_array()
        .ok_or_else(service_error)?
        .iter()
        .skip(1);
    let mut config = None;
    while let Some(arg) = args.next() {
        let arg = arg.as_str().ok_or_else(service_error)?;
        let value = if arg == "--config" {
            args.next()
                .and_then(|v| v.as_str())
                .ok_or_else(service_error)?
        } else if let Some(path) = arg.strip_prefix("--config=") {
            path
        } else {
            continue;
        };
        // 未展开的环境引用或相对路径不能按调用 CLI 时的环境猜测。
        if config.is_some() || !Path::new(value).is_absolute() || value.contains('$') {
            return Err(service_error());
        }
        config = Some(resolve_authorized_path(Path::new(value))?);
    }
    config.ok_or_else(service_error)
}

#[cfg(test)]
#[test]
fn service_uses_single_absolute_config_argument() {
    use serde_json::json;
    for args in [
        json!(["nodus", "run", "--config", "/srv/a b/live.yaml"]),
        json!(["nodus", "--config=/srv/a b/live.yaml", "run"]),
    ] {
        assert_eq!(
            exec_config(&json!([["/bin/nodus", args]])).unwrap(),
            Path::new("/srv/a b/live.yaml")
        );
    }
    for args in [
        json!(["nodus", "run"]),
        json!(["nodus", "run", "--config", "relative"]),
        json!(["nodus", "run", "--config=/a", "--config=/b"]),
        json!(["nodus", "run", "--config=/srv/$PROFILE"]),
    ] {
        assert!(exec_config(&json!([["/bin/nodus", args]])).is_err());
    }
}

#[derive(Serialize)]
pub(crate) struct Initialized {
    pub path: PathBuf,
    pub created: bool,
}

pub(crate) fn initialize(explicit: Option<&Path>) -> Result<Initialized, CliError> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    let path = explicit.map_or_else(default_path, resolve_authorized_path)?;
    let parent = path
        .parent()
        .ok_or_else(|| CliError::usage("Configuration path has no parent directory"))?;
    if explicit.is_none() && !installed() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .map_err(config_io)?;
        crate::security::verify_private_directory(parent)?;
    } else if !parent.is_dir() {
        return Err(CliError::usage(
            "The parent directory of an explicit configuration path must exist",
        ));
    }
    let uid = nix::unistd::geteuid().as_raw();
    let existing = || match fs::symlink_metadata(&path) {
        Ok(info) if info.is_file() && info.nlink() == 1 && info.uid() == uid => Ok(true),
        Ok(_) => Err(CliError::permission_denied(
            "config-init",
            "The existing target must be a regular file owned by this user with one link",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(config_io(e)),
    };
    if existing()? {
        return Ok(Initialized {
            path,
            created: false,
        });
    }

    let stage = parent.join(format!(".nodus-config-{}", crate::ipc::identity()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&stage)
        .map_err(config_io)?;
    let published = (|| {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(TEMPLATE.as_bytes())?;
        file.sync_all()?;
        use nix::fcntl::{AT_FDCWD, RenameFlags, renameat2};
        renameat2(
            AT_FDCWD,
            &stage,
            AT_FDCWD,
            &path,
            RenameFlags::RENAME_NOREPLACE,
        )
        .map_err(io::Error::from)
    })();
    if published.is_err() {
        fs::remove_file(&stage).map_err(config_io)?;
    }
    match published {
        Ok(()) => {
            fs::File::open(parent)
                .and_then(|directory| directory.sync_all())
                .map_err(config_io)?;
            Ok(Initialized {
                path,
                created: true,
            })
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if existing()? {
                Ok(Initialized {
                    path,
                    created: false,
                })
            } else {
                Err(config_io(error))
            }
        }
        Err(error) => Err(config_io(error)),
    }
}

fn config_io(error: io::Error) -> CliError {
    if error.kind() == io::ErrorKind::PermissionDenied {
        CliError::permission_denied("config-init", "Cannot write the default configuration")
    } else {
        CliError::io("config-init", error)
    }
}
