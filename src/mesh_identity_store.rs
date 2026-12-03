//! 守护进程独占的节点身份文件。Core 生成并解释身份材料，宿主只负责持久化。
use crate::core_process::{self, CoreProcess};
use crate::{ipc, output::CliError, security};
use nix::fcntl::{Flock, FlockArg, OFlag};
use serde_json::Value;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

const PREFIX: &str = "mesh-";
const SUFFIX: &str = ".identity-v1";

pub(crate) struct Store {
    directory: PathBuf,
    lock: Flock<File>,
}

impl Store {
    pub(crate) fn open(path: &Path) -> Result<Self, CliError> {
        let directory = security::verify_private_directory(path)?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags((OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC).bits())
            .open(&directory)
            .map_err(file_error)?;
        let lock = Flock::lock(file, FlockArg::LockExclusiveNonblock).map_err(|_| {
            CliError::secret_policy("mesh-identity", "节点身份目录已被另一实例占用")
        })?;
        Ok(Self { directory, lock })
    }

    pub(crate) fn restore(&self, core: &mut CoreProcess) -> Result<(), CliError> {
        for entry in fs::read_dir(&self.directory).map_err(file_error)? {
            let entry = entry.map_err(file_error)?;
            let name = entry.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|name| name.strip_prefix(PREFIX))
                .and_then(|name| name.strip_suffix(SUFFIX))
            else {
                continue;
            };
            self.register_saved(core, id, &entry.path())?;
        }
        Ok(())
    }

    pub(crate) fn create(&self, core: &mut CoreProcess, id: &str) -> Result<Value, CliError> {
        let path = self.path(id)?;
        match fs::symlink_metadata(&path) {
            Ok(_) => return self.register_saved(core, id, &path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(file_error(error)),
        }
        let inactive = path.with_extension("identity-v1-inactive");
        match fs::symlink_metadata(&inactive) {
            Ok(_) => {
                let result = self.register_saved(core, id, &inactive)?;
                self.activate_file(core, id, &inactive, &path)?;
                return Ok(result);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(file_error(error)),
        }
        let identity = core.generate_nodus_identity().map_err(core_error)?;
        let identity: &[u8; 64] = identity
            .as_slice()
            .try_into()
            .map_err(|_| CliError::protocol_incompatible("mesh-identity", "Core 身份长度无效"))?;
        let stage = self
            .directory
            .join(format!(".mesh-pending-{}", ipc::identity()));
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&stage)
            .map_err(file_error)?;
        let result = (|| {
            file.write_all(identity.as_slice())
                .and_then(|()| file.sync_all())
                .map_err(file_error)?;
            let result = core
                .register_nodus_identity(id.to_owned(), identity)
                .map_err(core_error)?;
            self.activate_file(core, id, &stage, &path)?;
            Ok(result)
        })();
        if result.is_err() {
            let _ = fs::remove_file(stage);
        }
        result
    }

    pub(crate) fn check_stop(&self, id: &str) -> Result<(), CliError> {
        let path = self.path(id)?;
        security::open_verified_secret_file(&path)?;
        match fs::symlink_metadata(path.with_extension("identity-v1-inactive")) {
            Ok(_) => Err(CliError::secret_policy(
                "mesh-identity",
                "活动文件和停用文件同时存在",
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(file_error(error)),
        }
    }

    pub(crate) fn stop(&self, id: &str, purge: bool) -> Result<(), CliError> {
        let path = self.path(id)?;
        let changed = if purge {
            fs::remove_file(path)
        } else {
            fs::rename(&path, path.with_extension("identity-v1-inactive"))
        };
        changed
            .and_then(|()| self.lock.sync_all())
            .map_err(|_| CliError::ipc_unconfirmed())
    }

    pub(crate) fn purge_inactive(&self, id: &str) -> Result<bool, CliError> {
        let path = self.path(id)?;
        match fs::symlink_metadata(&path) {
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(file_error(error)),
        }
        let inactive = path.with_extension("identity-v1-inactive");
        match fs::symlink_metadata(&inactive) {
            Ok(_) => {
                security::open_verified_secret_file(&inactive)?;
                fs::remove_file(inactive).map_err(file_error)?;
                self.lock
                    .sync_all()
                    .map_err(|_| CliError::ipc_unconfirmed())?;
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(file_error(error)),
        }
    }

    fn activate_file(
        &self,
        core: &mut CoreProcess,
        id: &str,
        source: &Path,
        target: &Path,
    ) -> Result<(), CliError> {
        if let Err(error) = fs::rename(source, target) {
            let stopped =
                core.request(&serde_json::json!({"operation":"mesh_network_stop","network_id":id}));
            if !stopped.is_ok_and(|reply| reply["success"] == true) {
                return Err(CliError::ipc_unconfirmed());
            }
            return Err(file_error(error));
        }
        self.lock
            .sync_all()
            .map_err(|_| CliError::ipc_unconfirmed())
    }

    fn path(&self, id: &str) -> Result<PathBuf, CliError> {
        let id =
            core_process::once(serde_json::json!({"op":"validate_network_id","network_id":id}))?;
        let id = id.as_str().ok_or_else(|| {
            CliError::protocol_incompatible("mesh-identity", "Core 网络 ID 返回值无效")
        })?;
        Ok(self.directory.join(format!("{PREFIX}{}{SUFFIX}", id)))
    }

    fn register_saved(
        &self,
        core: &mut CoreProcess,
        id: &str,
        path: &Path,
    ) -> Result<Value, CliError> {
        let bytes = security::read_secret_file_bytes(path)?;
        let identity = bytes
            .expose_bytes()
            .try_into()
            .map_err(|_| CliError::secret_policy("mesh-identity", "节点身份文件的 v1 长度无效"))?;
        core.register_nodus_identity(id.to_owned(), identity)
            .map_err(core_error)
    }
}

fn file_error(error: io::Error) -> CliError {
    CliError::secret_policy(
        "mesh-identity",
        format!("无法访问节点身份文件（{:?}）", error.kind()),
    )
}

fn core_error(mut error: CliError) -> CliError {
    error.phase = "mesh-identity".into();
    error
}
