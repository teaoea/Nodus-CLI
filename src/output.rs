//! `nodus` 的退出码、错误分类与机器输出（`--json`）／人类可读输出契约。
//!
//! 职责与不变量：
//! 1. 集中维护 CLI 非零退出码以及 Core `ErrorCode` 到退出码的确定性映射表；
//! 2. 完整保留 Core 原始六位错误代码、`ErrorParams` 与配置诊断行列号（`CheckIssue`），
//!    禁止截断、重编号、按数字取模或解析错误消息文本猜测错误类别；
//! 3. 未知或后续新增的 Core 错误码统一走显式兜底路径（`ExitCode::CoreError = 1`）并保留原始六位代码；
//! 4. 机器模式（`--json`）在 stdout 固定输出一个 UTF-8 JSON 对象（含 `ok`、`schema_version`），
//!    空集合（`[]`）、真实零值（`0`）与暂不可观测／未启用（`null`）各自独立表达。

use crate::core_process::CoreErrorInfo;
use serde::{Deserialize, Serialize};
use serde_json::Value as ErrorParams;
use std::io::Write;

/// 机器可读 JSON 输出的固定 Schema 版本。
pub const JSON_SCHEMA_VERSION: u32 = 1;

/// `nodus` 命令行退出码契约（与 `CLI.md` 1.4 节及《命令行与输出契约》严格一致）。
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExitCode {
    /// 命令达到其公开成功条件。
    Success = 0,
    /// Core 业务／网络运行错误或通用操作失败（附带源错误码）。
    CoreError = 1,
    /// 命令行参数或用法错误。
    UsageError = 2,
    /// 配置文件语法或语义校验失败（附带字段路径、行列位置与本地化原因）。
    ConfigInvalid = 3,
    /// 守护进程未运行或本地控制 Socket 不可达。
    DaemonUnreachable = 4,
    /// 权限拒绝（缺少 `CAP_NET_ADMIN`、Socket 对端 UID 不符、密钥或目录权限过宽等）。
    PermissionDenied = 5,
    /// 操作超时或被取消。
    TimeoutOrCancelled = 6,
    /// 当前阶段、平台或协议不支持该能力（`Unsupported` / 控制协议不兼容）。
    Unsupported = 7,
    /// 操作可能已提交但确认丢失（结果未确认，禁止据此推断未执行或自动重放有副作用请求）。
    UnconfirmedOutcome = 8,
}

impl ExitCode {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn process_exit_code(self) -> std::process::ExitCode {
        std::process::ExitCode::from(self as u8)
    }
}

/// 错误来源分类：区分宿主 CLI 参数／安全检查、本地 IPC 控制通道与 Core 内核错误。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorOrigin {
    Cli,
    Ipc,
    Core,
}

/// 宿主侧稳定机器错误标识（不与 Core 六位整数错误码混用；当来源为 Core 时，`core_code` 保存原始六位代码）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostErrorName {
    DeploymentFailed,
    UsageError,
    InvalidBudget,
    InvalidConfig,
    SecretPolicyRejected,
    PermissionDenied,
    DaemonUnreachable,
    ProtocolIncompatible,
    TimeoutOrCancelled,
    Unsupported,
    UnconfirmedOutcome,
    CoreOperationFailed,
    IoFailure,
}

impl HostErrorName {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DeploymentFailed => "DeploymentFailed",
            Self::UsageError => "UsageError",
            Self::InvalidBudget => "InvalidBudget",
            Self::InvalidConfig => "InvalidConfig",
            Self::SecretPolicyRejected => "SecretPolicyRejected",
            Self::PermissionDenied => "PermissionDenied",
            Self::DaemonUnreachable => "DaemonUnreachable",
            Self::ProtocolIncompatible => "ProtocolIncompatible",
            Self::TimeoutOrCancelled => "TimeoutOrCancelled",
            Self::Unsupported => "Unsupported",
            Self::UnconfirmedOutcome => "UnconfirmedOutcome",
            Self::CoreOperationFailed => "CoreOperationFailed",
            Self::IoFailure => "IoFailure",
        }
    }
}

/// 单项配置诊断问题（完整保留 Core `ErrorInfo`、字段路径与源码行列位置）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigIssueView {
    pub code: u32,
    pub name: String,
    pub message: String,
    pub field: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utf16_offset: Option<usize>,
    pub params: ErrorParams,
}

/// `CliError` 内部数据体（通过 `Box<CliErrorDetail>` 持有，保持 `Result<T, CliError>` 栈体积紧凑为 8 字节，
/// 同时允许通过 `Deref` 直接透明访问全部字段）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliErrorDetail {
    pub exit_code: ExitCode,
    pub origin: ErrorOrigin,
    pub name: String,
    pub message: String,
    pub phase: std::borrow::Cow<'static, str>,
    pub core_code: Option<u32>,
    pub core_params: Option<ErrorParams>,
    pub issues: Vec<ConfigIssueView>,
    pub issues_truncated: bool,
    pub recovery_hint: Option<String>,
}

/// CLI 统一结构化错误：包含退出码、错误来源、Core 原始六位代码与参数、阶段标识及可选的后续查询指引。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliError(Box<CliErrorDetail>);

impl std::ops::Deref for CliError {
    type Target = CliErrorDetail;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for CliError {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

// 仅翻译已核对的公开错误，不在宿主重判 Core 的业务分类或退出状态。
fn core_reason(code: u32, fallback: &str) -> &str {
    match code {
        100001 => "Invalid input",
        140139 => "The Nodus peer is not authorized",
        140154 => "Timed out waiting for the remote management reply",
        200001 => "Invalid YAML syntax",
        200019 => "The listen port is below the minimum allowed value",
        200044 => "Missing final rule",
        200045 => "The final rule must appear exactly once at the end",
        600005 => "I/O permission denied",
        900001 => "The current state does not allow this operation",
        _ => fallback,
    }
}

impl CliError {
    fn new(detail: CliErrorDetail) -> Self {
        Self(Box::new(detail))
    }

    /// 宿主部署步骤失败，保留阶段和安全原因，不冒充 Core 业务错误码。
    pub(crate) fn deployment_failed(phase: &'static str, message: impl Into<String>) -> Self {
        Self::new(CliErrorDetail {
            exit_code: ExitCode::CoreError,
            origin: ErrorOrigin::Cli,
            name: HostErrorName::DeploymentFailed.as_str().into(),
            message: message.into(),
            phase: phase.into(),
            core_code: None,
            core_params: None,
            issues: Vec::new(),
            issues_truncated: false,
            recovery_hint: None,
        })
    }

    /// 构造命令行参数或用法错误（退出码 `2`）。
    pub(crate) fn unknown_command() -> Self {
        let mut err = Self::usage("Unrecognized command");
        err.recovery_hint = Some("Run nodus --help to see available commands.".into());
        err
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(CliErrorDetail {
            exit_code: ExitCode::UsageError,
            origin: ErrorOrigin::Cli,
            name: HostErrorName::UsageError.as_str().to_string(),
            message: message.into(),
            phase: "cli-parse".into(),
            core_code: None,
            core_params: None,
            issues: Vec::new(),
            issues_truncated: false,
            recovery_hint: None,
        })
    }

    /// 构造显式预算参数解析或边界校验失败错误（退出码 `2`）。
    pub fn invalid_budget(message: impl Into<String>) -> Self {
        Self::new(CliErrorDetail {
            exit_code: ExitCode::UsageError,
            origin: ErrorOrigin::Cli,
            name: HostErrorName::InvalidBudget.as_str().to_string(),
            message: message.into(),
            phase: "budget-validate".into(),
            core_code: None,
            core_params: None,
            issues: Vec::new(),
            issues_truncated: false,
            recovery_hint: None,
        })
    }

    /// 构造密钥文件／目录权限或敏感数据策略拒绝错误（退出码 `5`）。
    pub fn secret_policy(phase: &'static str, message: impl Into<String>) -> Self {
        Self::new(CliErrorDetail {
            exit_code: ExitCode::PermissionDenied,
            origin: ErrorOrigin::Cli,
            name: HostErrorName::SecretPolicyRejected.as_str().to_string(),
            message: message.into(),
            phase: phase.into(),
            core_code: None,
            core_params: None,
            issues: Vec::new(),
            issues_truncated: false,
            recovery_hint: None,
        })
    }

    /// 构造权限拒绝错误（退出码 `5`）。
    pub fn permission_denied(phase: &'static str, message: impl Into<String>) -> Self {
        Self::new(CliErrorDetail {
            exit_code: ExitCode::PermissionDenied,
            origin: ErrorOrigin::Cli,
            name: HostErrorName::PermissionDenied.as_str().to_string(),
            message: message.into(),
            phase: phase.into(),
            core_code: None,
            core_params: None,
            issues: Vec::new(),
            issues_truncated: false,
            recovery_hint: None,
        })
    }

    /// 构造守护进程未运行或本地 IPC Socket 不可达错误（退出码 `4`）。
    pub fn daemon_unreachable(phase: &'static str, message: impl Into<String>) -> Self {
        Self::new(CliErrorDetail {
            exit_code: ExitCode::DaemonUnreachable,
            origin: ErrorOrigin::Ipc,
            name: HostErrorName::DaemonUnreachable.as_str().to_string(),
            message: message.into(),
            phase: phase.into(),
            core_code: None,
            core_params: None,
            issues: Vec::new(),
            issues_truncated: false,
            recovery_hint: None,
        })
    }

    /// 构造控制协议版本不兼容错误（退出码 `7`）。
    pub fn protocol_incompatible(phase: &'static str, message: impl Into<String>) -> Self {
        Self::new(CliErrorDetail {
            exit_code: ExitCode::Unsupported,
            origin: ErrorOrigin::Ipc,
            name: HostErrorName::ProtocolIncompatible.as_str().to_string(),
            message: message.into(),
            phase: phase.into(),
            core_code: None,
            core_params: None,
            issues: Vec::new(),
            issues_truncated: false,
            recovery_hint: None,
        })
    }

    pub(crate) fn ipc_timeout(phase: &'static str) -> Self {
        let mut error = Self::daemon_unreachable(phase, "Local control operation timed out");
        error.exit_code = ExitCode::TimeoutOrCancelled;
        error.name = "TimeoutOrCancelled".into();
        error
    }

    pub(crate) fn ipc_unconfirmed() -> Self {
        let mut error =
            Self::daemon_unreachable("ipc-reply", "The daemon did not confirm the change");
        error.exit_code = ExitCode::UnconfirmedOutcome;
        error.name = "UnconfirmedOutcome".into();
        error.recovery_hint = Some(
            "Check the original control endpoint and active configuration before retrying.".into(),
        );
        error
    }

    pub(crate) fn from_ipc(body: JsonErrorBody) -> Self {
        let exit_code = match body.exit_code {
            2 => ExitCode::UsageError,
            3 => ExitCode::ConfigInvalid,
            4 => ExitCode::DaemonUnreachable,
            5 => ExitCode::PermissionDenied,
            6 => ExitCode::TimeoutOrCancelled,
            7 => ExitCode::Unsupported,
            8 => ExitCode::UnconfirmedOutcome,
            _ => ExitCode::CoreError,
        };
        let phase = match body.phase.as_str() {
            "config-apply" => "config-apply",
            "guest-delivery" => "guest-delivery",
            "guest-output-create" => "guest-output-create",
            "mesh-binding-save" => "mesh-binding-save",
            "mesh-identity" => "mesh-identity",
            "daemon-close" => "daemon-close",
            "ipc-generation" => "ipc-generation",
            "diag-export" => "diag-export",
            "ipc-request" => "ipc-request",
            _ => "daemon-operation",
        };
        Self::new(CliErrorDetail {
            exit_code,
            origin: body.origin,
            name: body.name,
            message: body.message,
            phase: phase.into(),
            core_code: body.code,
            core_params: body.params,
            issues: body.issues,
            issues_truncated: body.issues_truncated,
            recovery_hint: body.recovery_hint,
        })
    }

    /// 同一 nodus 二进制的子进程沿用其错误协议，保留实际失败阶段。
    pub(crate) fn from_child(body: JsonErrorBody) -> Self {
        let phase = body.phase.clone();
        let mut error = Self::from_ipc(body);
        error.phase = phase.into();
        error
    }

    /// 构造当前阶段或平台尚不支持的能力错误（退出码 `7`，保留源 Core `Unsupported` 错误码 `100023` 或宿主声明）。
    pub fn unsupported(phase: &'static str, message: impl Into<String>) -> Self {
        Self::new(CliErrorDetail {
            exit_code: ExitCode::Unsupported,
            origin: ErrorOrigin::Cli,
            name: HostErrorName::Unsupported.as_str().to_string(),
            message: message.into(),
            phase: phase.into(),
            core_code: None,
            core_params: Some(serde_json::json!({})),
            issues: Vec::new(),
            issues_truncated: false,
            recovery_hint: None,
        })
    }

    /// 构造操作可能已提交但确认丢失的错误（退出码 `8`），并附带状态查询方式。
    pub fn unconfirmed(
        phase: &'static str,
        message: impl Into<String>,
        query_hint: impl Into<String>,
    ) -> Self {
        Self::new(CliErrorDetail {
            exit_code: ExitCode::UnconfirmedOutcome,
            origin: ErrorOrigin::Ipc,
            name: HostErrorName::UnconfirmedOutcome.as_str().to_string(),
            message: message.into(),
            phase: phase.into(),
            core_code: None,
            core_params: None,
            issues: Vec::new(),
            issues_truncated: false,
            recovery_hint: Some(query_hint.into()),
        })
    }

    /// Core 分类与原始代码由预构建节点进程交付，不在 CLI 重建业务错误表。
    pub fn from_core_info(
        phase: &'static str,
        mut info: CoreErrorInfo,
        message_override: Option<String>,
    ) -> Self {
        // 保留 Core 代码、位置和参数。宿主输出使用英文，不将本地化文案作为机器标识。
        if !info.name.is_ascii() || !info.message.is_ascii() {
            info.name = format!("CoreError{}", info.code);
            let reason = match info.category.as_str() {
                "unsupported" => "Unsupported operation",
                "timeout" => "Operation timed out",
                "permission" => "Permission denied",
                "configuration" => "Invalid configuration",
                _ => "Core rejected the operation",
            };
            info.message = core_reason(info.code, reason).to_owned();
        }
        for issue in &mut info.issues {
            if !issue.name.is_ascii() || !issue.message.is_ascii() {
                issue.name = format!("CoreError{}", issue.code);
                issue.message = core_reason(issue.code, "Invalid configuration value").to_owned();
            }
        }
        let exit_code = match info.category.as_str() {
            "unsupported" => ExitCode::Unsupported,
            "timeout" => ExitCode::TimeoutOrCancelled,
            "permission" => ExitCode::PermissionDenied,
            "configuration" => ExitCode::ConfigInvalid,
            _ => ExitCode::CoreError,
        };
        Self::new(CliErrorDetail {
            exit_code,
            origin: ErrorOrigin::Core,
            name: info.name,
            message: message_override.unwrap_or(info.message),
            phase: phase.into(),
            core_code: Some(info.code),
            core_params: Some(info.params),
            issues: info.issues,
            issues_truncated: info.issues_truncated,
            recovery_hint: None,
        })
    }
    pub fn io(phase: &'static str, error: std::io::Error) -> Self {
        if error.kind() == std::io::ErrorKind::PermissionDenied {
            Self::permission_denied(phase, "File or output access denied")
        } else {
            Self::deployment_failed(phase, format!("I/O operation failed ({:?})", error.kind()))
        }
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(code) = self.core_code {
            write!(f, "[{}] {} (code={})", self.phase, self.message, code)
        } else {
            write!(f, "[{}] {}", self.phase, self.message)
        }
    }
}

impl std::error::Error for CliError {}

/// `--json` 成功响应信封（遵循 `CLI.md` 1.5 节）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonSuccessEnvelope<T> {
    pub ok: bool,
    pub schema_version: u32,
    /// 当前实例配置修订代次；离线命令或未观测时为 `None`（序列化为 `null`，与 `0` 严格区分）。
    pub revision: Option<u64>,
    pub data: T,
}

impl<T> JsonSuccessEnvelope<T> {
    pub const fn new(revision: Option<u64>, data: T) -> Self {
        Self {
            ok: true,
            schema_version: JSON_SCHEMA_VERSION,
            revision,
            data,
        }
    }
}

/// `--json` 失败响应中的错误对象（遵循 `CLI.md` 1.5 节与《命令行与输出契约》）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonErrorBody {
    /// Core 原始六位错误代码；纯宿主用法或 IPC 错误无 Core 错误码时为 `null`。
    pub code: Option<u32>,
    pub name: String,
    pub message: String,
    pub phase: String,
    pub origin: ErrorOrigin,
    pub exit_code: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<ErrorParams>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub issues: Vec<ConfigIssueView>,
    #[serde(skip_serializing_if = "is_false", default)]
    pub issues_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery_hint: Option<String>,
}

const fn is_false(value: &bool) -> bool {
    !*value
}

/// `--json` 失败响应信封。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonErrorEnvelope {
    pub ok: bool,
    pub schema_version: u32,
    pub error: JsonErrorBody,
}

impl JsonErrorEnvelope {
    pub fn from_cli_error(err: &CliError) -> Self {
        Self {
            ok: false,
            schema_version: JSON_SCHEMA_VERSION,
            error: JsonErrorBody {
                code: err.core_code,
                name: err.name.clone(),
                message: err.message.clone(),
                phase: err.phase.to_string(),
                origin: err.origin,
                exit_code: err.exit_code.as_u8(),
                params: err.core_params.clone(),
                issues: err.issues.clone(),
                issues_truncated: err.issues_truncated,
                recovery_hint: err.recovery_hint.clone(),
            },
        }
    }
}

/// 渲染成功结果到给定的 stdout 写入器。
/// - `json_mode = true`：在 `stdout` 输出单行 UTF-8 JSON；
/// - `json_mode = false`：在 `stdout` 输出人类可读文本。
pub fn write_success<T, W>(
    stdout: &mut W,
    json_mode: bool,
    quiet: bool,
    revision: Option<u64>,
    data: &T,
    human_render: impl FnOnce(&T, bool) -> String,
) -> Result<(), CliError>
where
    T: Serialize,
    W: Write,
{
    if json_mode {
        let envelope = JsonSuccessEnvelope::new(revision, data);
        let encoded = serde_json::to_string(&envelope).map_err(|_| {
            CliError::deployment_failed(
                "output-encode",
                "Failed to encode the result. Committed changes remain in effect.",
            )
        })?;
        writeln!(stdout, "{encoded}").map_err(|e| CliError::io("output-write", e))?;
    } else {
        let text = human_render(data, quiet);
        if !text.is_empty() {
            if text.ends_with('\n') {
                write!(stdout, "{text}").map_err(|e| CliError::io("output-write", e))?;
            } else {
                writeln!(stdout, "{text}").map_err(|e| CliError::io("output-write", e))?;
            }
        }
    }
    stdout.flush().map_err(|e| CliError::io("output-flush", e))
}

/// 渲染错误结果：
/// - `json_mode = true`：按《命令行与输出契约》第二.1 条，在 `stdout` 输出一个 UTF-8 JSON 错误对象，不污染 `stdout`；
/// - `json_mode = false`：在 `stderr` 输出人类可读错误、定位信息与恢复提示。
pub fn write_error<W1, W2>(
    stdout: &mut W1,
    stderr: &mut W2,
    json_mode: bool,
    err: &CliError,
) -> std::io::Result<()>
where
    W1: Write,
    W2: Write,
{
    if json_mode {
        let envelope = JsonErrorEnvelope::from_cli_error(err);
        let encoded = serde_json::to_string(&envelope).unwrap_or_else(|_| {
            format!(
                r#"{{"ok":false,"schema_version":{},"error":{{"code":null,"name":"SerializationFailed","message":"Failed to serialize error","phase":"{}","origin":"cli","exit_code":{}}}}}"#,
                JSON_SCHEMA_VERSION,
                err.phase,
                err.exit_code.as_u8()
            )
        });
        writeln!(stdout, "{encoded}")?;
        stdout.flush()
    } else {
        if let Some(code) = err.core_code {
            writeln!(
                stderr,
                "Error [{} | code={} | exit={}]: {}",
                err.phase,
                code,
                err.exit_code.as_u8(),
                err.message
            )?;
        } else {
            writeln!(
                stderr,
                "Error [{} | {} | exit={}]: {}",
                err.phase,
                err.name,
                err.exit_code.as_u8(),
                err.message
            )?;
        }
        for issue in &err.issues {
            match (issue.line, issue.column) {
                (Some(line), Some(col)) => {
                    writeln!(
                        stderr,
                        "  - {} (line {}, column {}): {} [code={}]",
                        issue.field, line, col, issue.message, issue.code
                    )?;
                }
                _ => {
                    writeln!(
                        stderr,
                        "  - {}: {} [code={}]",
                        issue.field, issue.message, issue.code
                    )?;
                }
            }
        }
        if err.issues_truncated {
            writeln!(
                stderr,
                "  Additional configuration issues omitted (limit 64)."
            )?;
        }
        if let Some(hint) = &err.recovery_hint {
            writeln!(stderr, "  Hint: {hint}")?;
        }
        stderr.flush()
    }
}
