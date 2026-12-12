//! 预构建 Core 的受管子进程。校验随包清单，私有长度帧不经过命令行或日志。
use crate::output::{CliError, ConfigIssueView};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read, Write},
    os::fd::AsFd,
    os::unix::fs::MetadataExt,
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};
use zeroize::{Zeroize, Zeroizing};
pub const RESOURCE_VERSION: &str = "1.0.0";
const LIMIT: usize = 12 * 1024 * 1024;
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CoreErrorInfo {
    pub code: u32,
    pub name: String,
    pub message: String,
    pub params: Value,
    pub category: String,
    #[serde(default)]
    pub issues: Vec<ConfigIssueView>,
    #[serde(default)]
    pub issues_truncated: bool,
}
fn failure(phase: &'static str) -> CliError {
    CliError::deployment_failed(phase, "Failed to read Core resources or start Core")
}
// 父进程管道固定非阻塞；一个请求的读写共享同一截止时间，失联不能永久阻塞守护进程。
fn ready(fd: &impl AsFd, write: bool, deadline: Instant) -> Result<(), CliError> {
    use nix::poll::{PollFd, PollFlags, poll};
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(channel_failure("core-timeout"));
        }
        let timeout = u16::try_from(remaining.as_millis().max(1)).unwrap_or(u16::MAX);
        let mut fds = [PollFd::new(
            fd.as_fd(),
            if write {
                PollFlags::POLLOUT
            } else {
                PollFlags::POLLIN
            },
        )];
        match poll(&mut fds, timeout) {
            Ok(0) => continue,
            Ok(_) => return Ok(()),
            Err(nix::errno::Errno::EINTR) => continue,
            Err(_) => return Err(channel_failure("core-poll")),
        }
    }
}
fn channel_failure(phase: &'static str) -> CliError {
    CliError::unconfirmed(
        phase,
        "Core channel interrupted or timed out. Operation outcome unconfirmed.",
        "Check the original instance before retrying.",
    )
}
fn read_exact(
    input: &mut (impl Read + AsFd),
    mut bytes: &mut [u8],
    deadline: Instant,
) -> Result<(), CliError> {
    while !bytes.is_empty() {
        ready(input, false, deadline)?;
        match input.read(bytes) {
            Ok(0) => return Err(channel_failure("core-read")),
            Ok(n) => bytes = &mut bytes[n..],
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(_) => return Err(channel_failure("core-read")),
        }
    }
    Ok(())
}
fn write_all(
    output: &mut (impl Write + AsFd),
    mut bytes: &[u8],
    deadline: Instant,
) -> Result<(), CliError> {
    while !bytes.is_empty() {
        ready(output, true, deadline)?;
        match output.write(bytes) {
            Ok(0) => return Err(channel_failure("core-write")),
            Ok(n) => bytes = &bytes[n..],
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(_) => return Err(channel_failure("core-write")),
        }
    }
    Ok(())
}
fn read(input: &mut (impl Read + AsFd), deadline: Instant) -> Result<Value, CliError> {
    let mut header = [0; 4];
    read_exact(input, &mut header, deadline)?;
    let length = u32::from_le_bytes(header) as usize;
    if length == 0 || length > LIMIT {
        return Err(channel_failure("core-frame"));
    }
    let mut bytes = Zeroizing::new(vec![0; length]);
    read_exact(input, &mut bytes, deadline)?;
    serde_json::from_slice(&bytes).map_err(|_| channel_failure("core-decode"))
}
fn nonblocking(fd: &impl AsFd) -> Result<(), CliError> {
    use nix::fcntl::{FcntlArg, OFlag, fcntl};
    let flags = fcntl(fd, FcntlArg::F_GETFL).map_err(|_| failure("core-pipe"))?;
    fcntl(
        fd,
        FcntlArg::F_SETFL(OFlag::from_bits_retain(flags) | OFlag::O_NONBLOCK),
    )
    .map_err(|_| failure("core-pipe"))?;
    Ok(())
}
fn wait_child(child: &mut Child, timeout: Duration) -> Result<ExitStatus, CliError> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().map_err(|error| {
            let mut failure = channel_failure("core-close");
            failure.message = format!("Cannot check Core process status ({:?})", error.kind());
            failure
        })? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err(channel_failure("core-close"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn binary() -> Result<PathBuf, CliError> {
    let path = if let Some(path) = std::env::var_os("NODUS_CORE_BINARY") {
        PathBuf::from(path)
    } else {
        let directory = std::env::current_exe()
            .map_err(|_| failure("core-path"))?
            .parent()
            .ok_or_else(|| failure("core-path"))?
            .to_owned();
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            "x86_64" => "x86_64",
            _ => return Err(failure("core-arch")),
        };
        directory
            .join("core")
            .join(RESOURCE_VERSION)
            .join(format!("nodus-core-linux-{arch}-gnu"))
    };
    if !path.is_absolute() {
        return Err(CliError::usage("Core path must be absolute"));
    }
    let parent = path.parent().ok_or_else(|| failure("core-path"))?;
    for (target, is_directory) in [(path.as_path(), false), (parent, true)] {
        let metadata = fs::symlink_metadata(target).map_err(|_| {
            CliError::deployment_failed(
                "core-binary",
                "Missing bundled Core binary or version directory",
            )
        })?;
        if metadata.file_type().is_symlink()
            || (if is_directory {
                !metadata.is_dir()
            } else {
                !metadata.is_file()
            })
            || (metadata.uid() != 0 && metadata.uid() != nix::unistd::geteuid().as_raw())
            || metadata.mode() & 0o022 != 0
        {
            return Err(CliError::permission_denied(
                "core-binary",
                "Invalid ownership or write permissions on Core resources",
            ));
        }
    }
    let manifest = parent.join("manifest.json");
    let metadata = fs::symlink_metadata(&manifest).map_err(|_| failure("core-manifest"))?;
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.mode() & 0o022 != 0
        || metadata.len() > LIMIT as u64
        || (metadata.uid() != 0 && metadata.uid() != nix::unistd::geteuid().as_raw())
    {
        return Err(CliError::permission_denied(
            "core-manifest",
            "Unsafe Core manifest ownership",
        ));
    }
    let data: Value =
        serde_json::from_slice(&fs::read(&manifest).map_err(|_| failure("core-manifest"))?)
            .map_err(|_| failure("core-manifest"))?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| failure("core-path"))?;
    let expected = data["files"][name]["sha256"]
        .as_str()
        .ok_or_else(|| failure("core-manifest"))?;
    let hash = Command::new("/usr/bin/sha256sum")
        .env_clear()
        .args(["--"])
        .arg(&path)
        .output()
        .map_err(|_| failure("core-hash"))?;
    if !hash.status.success()
        || String::from_utf8_lossy(&hash.stdout)
            .split_whitespace()
            .next()
            != Some(expected)
    {
        return Err(CliError::deployment_failed(
            "core-hash",
            "Core binary does not match the bundled SHA-256 manifest",
        ));
    }
    Ok(path)
}
/// 正常关闭只有 Core 关闭回执和成功退出均确认后才能成立。
/// 通道故障保留原始失败，回收子进程不会将故障提升为正常关闭。
enum SessionState {
    Running,
    Closed,
    Faulted(CliError),
}

/// 一个 CLI 实例独占的 Core 管道及子进程；业务拒绝不改变通道可用状态。
pub struct CoreProcess {
    child: Child,
    input: Option<ChildStdin>,
    output: ChildStdout,
    pub version: Value,
    state: SessionState,
    reaped: Option<ExitStatus>,
}

// 结构校验位于同一 exchange 故障边界，合法 JSON 不等于合法协议回执。
fn decode_response(mut response: Value) -> Result<Result<Value, CoreErrorInfo>, CliError> {
    let object = response
        .as_object_mut()
        .ok_or_else(|| channel_failure("core-response"))?;
    match object.get("ok").and_then(Value::as_bool) {
        Some(true) if !object.contains_key("error") => object
            .remove("data")
            .map(Ok)
            .ok_or_else(|| channel_failure("core-response")),
        Some(false) if !object.contains_key("data") => {
            let error = object
                .remove("error")
                .ok_or_else(|| channel_failure("core-error"))?;
            serde_json::from_value(error)
                .map(Err)
                .map_err(|_| channel_failure("core-error"))
        }
        _ => Err(channel_failure("core-response")),
    }
}
impl CoreProcess {
    pub fn spawn() -> Result<Self, CliError> {
        let mut command = Command::new(binary()?);
        command
            .arg("--stdio")
            .env_clear()
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // 私有 CA 由宿主显式选择路径，其他凭据环境变量不向 Core 扩散。
        for key in ["SSL_CERT_FILE", "SSL_CERT_DIR"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        let mut child = command.spawn().map_err(|_| failure("core-exec"))?;
        let input = child.stdin.take().ok_or_else(|| failure("core-pipe"))?;
        let output = child.stdout.take().ok_or_else(|| failure("core-pipe"))?;
        let mut owner = Self {
            child,
            input: Some(input),
            output,
            version: Value::Null,
            state: SessionState::Running,
            reaped: None,
        };
        nonblocking(owner.input.as_ref().ok_or_else(|| failure("core-pipe"))?)?;
        nonblocking(&owner.output)?;
        let hello = read(&mut owner.output, Instant::now() + Duration::from_secs(15))?;
        if hello["protocol_version"] != 1
            || hello["version"]["architecture"] != std::env::consts::ARCH
            || hello["version"]["capabilities"] != json!(["mesh-node"])
        {
            return Err(CliError::protocol_incompatible(
                "core-handshake",
                "Incompatible Core protocol, architecture or capabilities",
            ));
        }
        owner.version = hello["version"].clone();
        Ok(owner)
    }
    pub fn open(memory: Option<u64>) -> Result<Self, CliError> {
        let mut owner = Self::spawn()?;
        owner.call(json!({"op":"open","memory_budget":memory.unwrap_or(0)}))?;
        Ok(owner)
    }
    pub fn call(&mut self, mut request: Value) -> Result<Value, CliError> {
        match &self.state {
            SessionState::Faulted(error) => {
                wipe(&mut request);
                return Err(error.clone());
            }
            SessionState::Closed => {
                wipe(&mut request);
                return Err(CliError::deployment_failed(
                    "core-request",
                    "Core session already closed",
                ));
            }
            SessionState::Running => {}
        }
        let encoded = serde_json::to_vec(&request);
        wipe(&mut request);
        let bytes = Zeroizing::new(encoded.map_err(|_| failure("core-encode"))?);
        if bytes.len() > LIMIT {
            return Err(CliError::usage("Core request exceeds protocol limits"));
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        let exchange = (|| {
            let input = self
                .input
                .as_mut()
                .ok_or_else(|| channel_failure("core-write"))?;
            write_all(input, &(bytes.len() as u32).to_le_bytes(), deadline)?;
            write_all(input, &bytes, deadline)?;
            decode_response(read(&mut self.output, deadline)?)
        })();
        match exchange {
            Ok(Ok(data)) => Ok(data),
            Ok(Err(info)) => Err(CliError::from_core_info("core-request", info, None)),
            Err(error) => Err(self.fault(error)),
        }
    }

    /// 停用管道并核对实际回收；所有等待有期限，不丢弃 kill／wait 的错误。
    fn reap(&mut self, force: bool) -> String {
        self.input.take();
        if let Some(status) = self.reaped {
            return format!("Child process exit confirmed ({status})");
        }
        let mut details = Vec::new();
        match self.child.try_wait() {
            Ok(Some(status)) => {
                self.reaped = Some(status);
                return format!("Child process exit confirmed ({status})");
            }
            Ok(None) => {}
            Err(error) => details.push(format!("Failed to check exit status ({:?})", error.kind())),
        }
        if !force && let Ok(status) = wait_child(&mut self.child, Duration::from_secs(1)) {
            self.reaped = Some(status);
            return format!("Child process exit confirmed ({status})");
        }
        match self.child.kill() {
            Ok(()) => details.push("Sent termination signal".to_owned()),
            Err(error) => details.push(format!(
                "Failed to terminate child process ({:?})",
                error.kind()
            )),
        }
        match wait_child(&mut self.child, Duration::from_secs(1)) {
            Ok(status) => {
                self.reaped = Some(status);
                details.push(format!("Child process exit confirmed ({status})"));
            }
            Err(error) => details.push(format!(
                "Child process exit unconfirmed [{}] {}",
                error.phase, error.message
            )),
        }
        details.join("；")
    }

    fn fault(&mut self, mut error: CliError) -> CliError {
        self.state = SessionState::Faulted(error.clone());
        let reaping = self.reap(true);
        let hint = error
            .recovery_hint
            .as_deref()
            .unwrap_or("Check the original instance before retrying.");
        error.recovery_hint = Some(format!(
            "{hint} Core channel disabled after failure in {}. Clean shutdown unconfirmed. {reaping}",
            error.phase
        ));
        self.state = SessionState::Faulted(error.clone());
        error
    }
    pub fn request(&mut self, request: Value) -> Result<Value, CliError> {
        // 移交所有权，避免在调用方留下访问密钥的 JSON 副本。
        let mut envelope = json!({"op":"request"});
        envelope["request"] = request;
        self.call(envelope)
    }
    pub fn start_nodus_from_deployment(
        &mut self,
        bytes: &[u8],
        local_name: &str,
        bind: std::net::IpAddr,
        expected: Option<&str>,
    ) -> Result<Value, CliError> {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| CliError::usage("Node configuration must be UTF-8 YAML"))?;
        // 用同一次读取的 YAML 解析本机名称和启动，避免同步更新使两步选择不同身份。
        let mut prepared = self.call(
            json!({"op":"prepare_profile","request":{"profile_yaml":text,"local_name":local_name}}),
        )?;
        let selected = prepared["local_public_key"].as_str().map(str::to_owned);
        wipe(&mut prepared);
        let local_public_key = selected.ok_or_else(|| {
            CliError::protocol_incompatible(
                "mesh-start",
                "Core did not return the local public key",
            )
        })?;
        if expected.is_some_and(|key| key != local_public_key) {
            return Err(CliError::deployment_failed(
                "mesh-identity",
                "Autostart node public key mismatch",
            ));
        }
        self.call(
            json!({"op":"bootstrap","profile_yaml":text,"local_public_key":local_public_key,"bind":bind}),
        )
    }
    pub fn close(&mut self) -> Result<(), CliError> {
        match &self.state {
            SessionState::Closed => return Ok(()),
            SessionState::Faulted(error) => return Err(error.clone()),
            SessionState::Running => {}
        }
        self.call(json!({"op":"close"}))?;
        self.input.take();
        match wait_child(&mut self.child, Duration::from_secs(10)) {
            Ok(status) => {
                self.reaped = Some(status);
                if !status.success() {
                    return Err(self.fault(channel_failure("core-close")));
                }
                self.state = SessionState::Closed;
                Ok(())
            }
            Err(error) => Err(self.fault(error)),
        }
    }
}
impl Drop for CoreProcess {
    fn drop(&mut self) {
        if self.reaped.is_none() {
            self.reap(false);
        }
    }
}
pub fn once(mut request: Value) -> Result<Value, CliError> {
    let mut core = CoreProcess::spawn().inspect_err(|_| wipe(&mut request))?;
    let result = core.call(request);
    let closed = if result.is_ok() { core.close() } else { Ok(()) };
    match result {
        Ok(mut data) => {
            if let Err(error) = closed {
                wipe(&mut data);
                return Err(error);
            }
            Ok(data)
        }
        Err(e) => Err(e),
    }
}
pub(crate) fn wipe(value: &mut Value) {
    match value {
        Value::String(s) => s.zeroize(),
        Value::Array(a) => a.iter_mut().for_each(wipe),
        Value::Object(o) => o.values_mut().for_each(wipe),
        Value::Number(_) => *value = Value::Null,
        _ => {}
    }
}
