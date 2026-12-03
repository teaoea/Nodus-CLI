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
        return Ok(Path::new(INSTALL_DIRECTORY).join("config.yaml"));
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
        .ok_or_else(|| CliError::usage("无法定位用户配置目录，请指定 --config"))?;
    resolve_authorized_path(&directory.join("nodus").join("config.yaml"))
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
        .ok_or_else(|| CliError::usage("配置路径缺少父目录"))?;
    if explicit.is_none() && !installed() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .map_err(config_io)?;
        crate::security::verify_private_directory(parent)?;
    } else if !parent.is_dir() {
        return Err(CliError::usage("显式配置路径的父目录必须已存在"));
    }
    let uid = nix::unistd::geteuid().as_raw();
    let existing = || match fs::symlink_metadata(&path) {
        Ok(info) if info.is_file() && info.nlink() == 1 && info.uid() == uid => Ok(true),
        Ok(_) => Err(CliError::permission_denied(
            "config-init",
            "现有目标必须是当前用户所有的单链接普通文件",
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
        fs::hard_link(&stage, &path)
    })();
    let cleanup = fs::remove_file(&stage);
    match published {
        Ok(()) => {
            cleanup.map_err(config_io)?;
            fs::File::open(parent)
                .and_then(|directory| directory.sync_all())
                .map_err(config_io)?;
            Ok(Initialized {
                path,
                created: true,
            })
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            cleanup.map_err(config_io)?;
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
        CliError::permission_denied("config-init", "无法写入默认配置")
    } else {
        CliError::io("config-init", error)
    }
}
