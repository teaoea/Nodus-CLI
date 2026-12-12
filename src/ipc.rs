//! 同 UID 控制协议。每个连接先交换版本和实例身份，再接收一个有界请求及其回执。
use crate::{
    control::Action,
    output::{CliError, JsonErrorBody},
    security::verify_private_directory,
};
use nix::{
    fcntl::{Flock, FlockArg, OFlag},
    poll::{PollFd, PollFlags, PollTimeout, poll},
    sys::stat::{Mode, umask},
    unistd::geteuid,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::fd::AsFd,
    os::unix::{
        fs::{DirBuilderExt, FileExt, FileTypeExt, MetadataExt, OpenOptionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

// 当前配置文件节点与独立日志控制契约；旧客户端／守护进程在发送操作前拒绝，不设兼容分支。
pub(crate) const VERSION: u32 = 8;
// 请求只有控制字段与一个文件路径。响应覆盖 Core 的常规 256 KiB 回执及协议元数据。
const REQUEST_BYTES: usize = 8 * 1024;
const REPLY_BYTES: usize = 512 * 1024;
pub(crate) const SERVER_IO_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Hello {
    pub version: u32,
    pub instance: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub version: u32,
    pub instance: String,
    pub id: String,
    pub action: Action,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Reply {
    pub version: u32,
    pub instance: String,
    pub id: String,
    pub result: Result<Outcome, JsonErrorBody>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Outcome {
    pub revision: Option<u64>,
    pub data: Value,
}

pub(crate) fn identity() -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}-{}", std::process::id(), timestamp.as_nanos())
}

pub(crate) fn transport_error(phase: &'static str, error: io::Error) -> CliError {
    match error.kind() {
        io::ErrorKind::PermissionDenied => {
            CliError::permission_denied(phase, "Local control access denied")
        }
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => CliError::ipc_timeout(phase),
        _ => CliError::daemon_unreachable(
            phase,
            format!("Local control transport failed ({:?})", error.kind()),
        ),
    }
}

fn malformed() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid IPC frame")
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|value| !value.is_zero())
        .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "IPC deadline expired"))
}

// 已关闭的 Unix 对端仍可能留有完整回执，先消费已排队的字节。
fn wait_ready(stream: &UnixStream, events: PollFlags, deadline: Instant) -> io::Result<()> {
    let mut descriptors = [PollFd::new(stream.as_fd(), events)];
    loop {
        let remaining = remaining(deadline)?;
        let milliseconds = remaining.as_millis().clamp(1, i32::MAX as u128) as u32;
        let timeout = PollTimeout::try_from(milliseconds).unwrap_or(PollTimeout::MAX);
        match poll(&mut descriptors, timeout) {
            Ok(0) | Err(nix::errno::Errno::EINTR) => continue,
            Ok(_) => return Ok(()),
            Err(error) => return Err(error.into()),
        }
    }
}

fn read_exact(stream: &mut UnixStream, mut bytes: &mut [u8], deadline: Instant) -> io::Result<()> {
    while !bytes.is_empty() {
        remaining(deadline)?;
        match stream.read(bytes) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => bytes = &mut bytes[count..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                wait_ready(stream, PollFlags::POLLIN, deadline)?;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn read_frame<T: DeserializeOwned>(
    stream: &mut UnixStream,
    deadline: Instant,
    maximum: usize,
) -> io::Result<T> {
    let mut length = [0; 4];
    read_exact(stream, &mut length, deadline)?;
    let length = u32::from_be_bytes(length) as usize;
    if length == 0 || length > maximum {
        return Err(malformed());
    }
    let mut bytes = vec![0; length];
    read_exact(stream, &mut bytes, deadline)?;
    serde_json::from_slice(&bytes).map_err(|_| malformed())
}

fn write_frame<T: Serialize>(
    stream: &mut UnixStream,
    value: &T,
    deadline: Instant,
    maximum: usize,
) -> io::Result<()> {
    let body = serde_json::to_vec(value).map_err(|_| malformed())?;
    if body.is_empty() || body.len() > maximum {
        return Err(malformed());
    }
    let header = (body.len() as u32).to_be_bytes();
    for mut bytes in [header.as_slice(), body.as_slice()] {
        while !bytes.is_empty() {
            remaining(deadline)?;
            match stream.write(bytes) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(count) => bytes = &bytes[count..],
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    wait_ready(stream, PollFlags::POLLOUT, deadline)?;
                }
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

/// Tokio 仅用于读取内核对端凭据。调用方在同步 I/O 和 Core 请求之前退出运行时上下文。
pub(crate) fn verify_peer(
    stream: UnixStream,
    runtime: &tokio::runtime::Runtime,
) -> Result<UnixStream, CliError> {
    let phase = "ipc-authenticate";
    stream
        .set_nonblocking(true)
        .map_err(|e| transport_error(phase, e))?;
    let stream = {
        let _context = runtime.enter();
        tokio::net::UnixStream::from_std(stream).map_err(|e| transport_error(phase, e))?
    };
    let uid = stream
        .peer_cred()
        .map_err(|_| CliError::permission_denied(phase, "Cannot verify socket peer credentials"))?
        .uid();
    if uid != geteuid().as_raw() {
        return Err(CliError::permission_denied(
            phase,
            "Socket peer UID mismatch",
        ));
    }
    stream.into_std().map_err(|e| transport_error(phase, e))
}

pub(crate) fn credential_runtime() -> Result<tokio::runtime::Runtime, CliError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .map_err(|e| transport_error("ipc-initialize", e))
}

pub(crate) fn receive(stream: &mut UnixStream, instance: &str) -> io::Result<Request> {
    let deadline = Instant::now() + SERVER_IO_TIMEOUT;
    write_frame(
        stream,
        &Hello {
            version: VERSION,
            instance: instance.into(),
        },
        deadline,
        REQUEST_BYTES,
    )?;
    read_frame(stream, deadline, REQUEST_BYTES)
}

pub(crate) fn reply(stream: &mut UnixStream, response: &Reply) -> io::Result<()> {
    write_frame(
        stream,
        response,
        Instant::now() + SERVER_IO_TIMEOUT,
        REPLY_BYTES,
    )
}

pub(crate) fn call(path: &Path, action: &Action, timeout: Duration) -> Result<Outcome, CliError> {
    if let Action::MeshAccessQuery { timeout_ms, .. } = action {
        crate::control::validate_query(*timeout_ms, Some(timeout))?;
    }
    // 连接也受同一总截止时间约束，避免监听积压使控制进程无限等待。
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| CliError::usage("IPC timeout exceeds the clock range"))?;
    check_parent(path)?;
    socket_identity(path)?;
    let runtime = credential_runtime()?;
    let stream = runtime
        .block_on(async {
            let remaining = remaining(deadline)?;
            let stream = tokio::time::timeout(remaining, tokio::net::UnixStream::connect(path))
                .await
                .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
            stream.into_std()
        })
        .map_err(|e| transport_error("ipc-connect", e))?;
    let mut stream = verify_peer(stream, &runtime)?;
    let hello: Hello = read_frame(&mut stream, deadline, REQUEST_BYTES)
        .map_err(|e| transport_error("ipc-handshake", e))?;
    if hello.version != VERSION {
        return Err(CliError::protocol_incompatible(
            "ipc-handshake",
            "Incompatible daemon control protocol",
        ));
    }
    let request = Request {
        version: VERSION,
        instance: hello.instance,
        id: identity(),
        action: action.clone(),
    };
    let after_send = |error| {
        if action.mutates() {
            CliError::ipc_unconfirmed()
        } else {
            transport_error("ipc-reply", error)
        }
    };
    write_frame(&mut stream, &request, deadline, REQUEST_BYTES).map_err(after_send)?;
    let response: Reply = read_frame(&mut stream, deadline, REPLY_BYTES).map_err(after_send)?;
    if response.version != VERSION
        || response.id != request.id
        || response.instance != request.instance
    {
        return Err(after_send(malformed()));
    }
    response.result.map_err(CliError::from_ipc)
}

fn check_parent(path: &Path) -> Result<&Path, CliError> {
    let parent = path
        .parent()
        .ok_or_else(|| CliError::usage("Control socket has no parent directory"))?;
    if !parent.exists() {
        return Err(CliError::daemon_unreachable(
            "ipc-path",
            "Control socket directory does not exist",
        ));
    }
    verify_private_directory(parent)?;
    Ok(parent)
}

fn socket_identity(path: &Path) -> Result<(u64, u64), CliError> {
    let info = fs::symlink_metadata(path).map_err(|e| transport_error("ipc-path", e))?;
    if !info.file_type().is_socket()
        || info.uid() != geteuid().as_raw()
        || info.mode() & 0o7777 != 0o600
        || info.nlink() != 1
    {
        return Err(CliError::permission_denied(
            "ipc-path",
            "Expected a mode 0600 Unix socket owned by the current user",
        ));
    }
    Ok((info.dev(), info.ino()))
}

/// 监听器及持久锁文件共同标识端点，退出前仅删除仍为本实例 inode 的路径。
pub(crate) struct Endpoint {
    pub listener: UnixListener,
    path: PathBuf,
    object: (u64, u64),
    _lock: Flock<File>,
    removed: bool,
}

impl Endpoint {
    pub fn bind(path: PathBuf, default: bool) -> Result<Self, CliError> {
        if default
            && let Some(parent) = path.parent()
            && !parent.exists()
        {
            let base = parent
                .parent()
                .ok_or_else(|| CliError::usage("Invalid default socket directory"))?;
            verify_private_directory(base)?;
            match fs::DirBuilder::new().mode(0o700).create(parent) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(transport_error("ipc-directory", error)),
            }
        }
        let parent = check_parent(&path)?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| CliError::usage("Invalid control socket filename"))?;
        let lock_path = parent.join(format!(".{name}.lock"));
        let lock = OpenOptions::new()
            .write(true)
            .read(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
            .open(&lock_path)
            .map_err(|e| transport_error("ipc-lock", e))?;
        let metadata = lock
            .metadata()
            .map_err(|e| transport_error("ipc-lock", e))?;
        if !metadata.is_file()
            || metadata.uid() != geteuid().as_raw()
            || metadata.mode() & 0o7777 != 0o600
            || metadata.nlink() != 1
        {
            return Err(CliError::permission_denied(
                "ipc-lock",
                "Invalid control endpoint lock file",
            ));
        }
        let lock = Flock::lock(lock, FlockArg::LockExclusiveNonblock).map_err(|_| {
            CliError::permission_denied("ipc-lock", "Another instance owns the control endpoint")
        })?;
        if let Ok(existing) = socket_identity(&path) {
            let mut recorded = [0; 16];
            lock.read_exact_at(&mut recorded, 0).map_err(|_| {
                CliError::permission_denied(
                    "ipc-path",
                    "No trusted record of the previous control endpoint owner",
                )
            })?;
            if recorded != encode_socket_identity(existing) {
                return Err(CliError::permission_denied(
                    "ipc-path",
                    "Control endpoint was replaced",
                ));
            }
            let runtime = credential_runtime()?;
            let probe = runtime.block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(1),
                    tokio::net::UnixStream::connect(&path),
                )
                .await
            });
            if !matches!(probe, Ok(Err(error)) if error.kind() == io::ErrorKind::ConnectionRefused)
                || socket_identity(&path)? != existing
            {
                return Err(CliError::permission_denied(
                    "ipc-path",
                    "Control endpoint still in use or shutdown unconfirmed",
                ));
            }
            fs::remove_file(&path).map_err(|e| transport_error("ipc-cleanup", e))?;
        } else if !matches!(fs::symlink_metadata(&path), Err(error) if error.kind() == io::ErrorKind::NotFound)
        {
            return Err(CliError::permission_denied(
                "ipc-path",
                "Cannot verify ownership of the existing control endpoint",
            ));
        }

        // 守护进程初始化期间调用，早于 Core 工作线程。原始 inode 自创建起即为 0600。
        let old_mask = umask(Mode::from_bits_truncate(0o177));
        let listener = UnixListener::bind(&path);
        umask(old_mask);
        let listener = listener.map_err(|e| transport_error("ipc-bind", e))?;
        let object = socket_identity(&path)?;
        let endpoint = Self {
            listener,
            path,
            object,
            _lock: lock,
            removed: false,
        };
        endpoint
            ._lock
            .write_all_at(&encode_socket_identity(object), 0)
            .and_then(|()| endpoint._lock.sync_data())
            .map_err(|e| transport_error("ipc-lock", e))?;
        Ok(endpoint)
    }

    pub fn remove(&mut self) -> Result<(), CliError> {
        if !self.removed {
            if socket_identity(&self.path)? != self.object {
                return Err(CliError::permission_denied(
                    "ipc-cleanup",
                    "Control socket was replaced",
                ));
            }
            fs::remove_file(&self.path).map_err(|e| transport_error("ipc-cleanup", e))?;
            self.removed = true;
        }
        Ok(())
    }
}

fn encode_socket_identity((device, inode): (u64, u64)) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&device.to_be_bytes());
    bytes[8..].copy_from_slice(&inode.to_be_bytes());
    bytes
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}
