//! `nodus` 命令行解析、结果呈现与本地控制命令分发。
//!
//! 职责与不变量：
//! 1. 解析阶段优先识别 `--json`，一旦识别到有效的 `--json` 请求，后续所有参数错误、密钥拒绝与执行失败
//!    均严格以 JSON 格式在 stdout 输出，不向 stdout 混入任何人类文本或日志；
//! 2. 拦截被禁止的明文凭据命令行标志（`--auth-key`、`--private-key`、`--token` 等），返回退出码 `5`；
//! 3. 仅提供 Mesh 节点部署及必要的宿主控制，当前契约见 CLI.md。

use crate::{
    budget::{BudgetSource, MemoryBudget, ResourceBudgetConfig},
    control::{self, Action, MeshSource},
    core_bridge::{
        ConfigCheckReport, ConfigKind, VersionReport, check_config_file, version_report,
    },
    output::{CliError, ExitCode, write_error, write_success},
    security::{
        reject_if_forbidden_secret_flag, resolve_authorized_path, verify_private_directory,
    },
};
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

/// 默认本地控制请求超时（10 秒）。
pub const DEFAULT_IPC_TIMEOUT: Duration = Duration::from_secs(10);

/// 全局命令行参数（遵循 `CLI.md` 1.1 节与《命令行与输出契约》第一.2 条）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlobalOptions {
    /// 全局 `--config <FILE>`（可由全局或子命令传入，显式值优先且不得静默回退）。
    pub config: Option<PathBuf>,
    /// 全局 `--socket <PATH>`（本地控制 Unix Domain Socket 端点）。
    pub socket: Option<PathBuf>,
    /// 机器可读 JSON 输出模式。
    pub json: bool,
    /// 本地 IPC 控制请求超时（默认 `10s`）。
    pub timeout: Duration,
    /// 静默模式（与 `--verbose` 互斥）。
    pub quiet: bool,
    /// 详细诊断摘要模式（与 `--quiet` 互斥，仍不输出密钥）。
    pub verbose: bool,
    /// 全局或子命令显式提供的 `--memory-budget`。
    pub memory_budget: Option<ResourceBudgetConfig>,
}

impl Default for GlobalOptions {
    fn default() -> Self {
        Self {
            config: None,
            socket: None,
            json: false,
            timeout: DEFAULT_IPC_TIMEOUT,
            quiet: false,
            verbose: false,
            memory_budget: None,
        }
    }
}

impl GlobalOptions {
    /// 获取有效控制 Socket 路径：显式 `--socket` 优先（验证合法性，无效直接报错）；
    /// 未显式指定时，root 默认 `/run/nodus/nodus.sock`，普通用户默认 `$XDG_RUNTIME_DIR/nodus/nodus.sock`。
    pub fn effective_socket_path(&self) -> Result<PathBuf, CliError> {
        if let Some(explicit) = &self.socket {
            return resolve_authorized_path(explicit);
        }
        if crate::config_home::installed() {
            return Ok(Path::new(crate::config_home::INSTALL_DIRECTORY).join("run/nodus.sock"));
        }
        {
            if nix::unistd::geteuid().is_root() {
                return Ok(PathBuf::from("/run/nodus/nodus.sock"));
            }
        }
        if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                let base = resolve_authorized_path(Path::new(trimmed))?;
                return Ok(base.join("nodus").join("nodus.sock"));
            }
        }
        Err(CliError::usage(
            "Specify --socket <PATH> or set XDG_RUNTIME_DIR",
        ))
    }
}

/// 解析后的顶层命令树。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// 显示顶层或子命令帮助。
    Help(HelpTopic),
    /// `nodus version` 或 `nodus -V / --version`。
    Version,
    /// `nodus config check [FILE] [--kind <main|mesh>]`。
    ConfigCheck {
        file: PathBuf,
        kind: ConfigKind,
    },
    /// `nodus config summary [FILE] [--kind <main|mesh>]`。
    ConfigSummary {
        file: PathBuf,
        kind: ConfigKind,
    },
    /// 显式初始化宿主管理的主配置。
    ConfigInit,
    ConfigPath {
        service: Option<String>,
    },
    Deployment {
        name: String,
        args: Vec<String>,
    },
    /// 将私有入网配置导出为 SVG 二维码。
    JoinQr {
        input: PathBuf,
        output: PathBuf,
    },
    LogFollow {
        channel: control::MeshLogChannel,
        interval: Duration,
        duration: Option<Duration>,
    },
    MeshAutostart {
        enabled: Option<bool>,
    },
    MeshInspect {
        profile: MeshSource,
    },
    MeshInit {
        name: String,
        bind: String,
        profile: Option<PathBuf>,
    },
    /// 离线修改私有节点 YAML；不改变运行实例或连接授权。
    MeshRemoteSet {
        profile: MeshSource,
        name: String,
        public_key: String,
        domain: String,
        port: u16,
    },
    MeshTunnelSet {
        profile: MeshSource,
        name: String,
        hostname: String,
        token_file: PathBuf,
    },
    MeshTunnelFetch {
        profile: MeshSource,
        name: String,
        hostname: String,
        account_id: String,
        tunnel_id: String,
        api_token_file: PathBuf,
    },
    MeshTunnelDisable {
        profile: MeshSource,
        name: String,
    },
    /// `nodus run` 前台运行用户态 Core 守护实例，退出前确认关闭。
    Run {
        config: PathBuf,
        budget: Option<ResourceBudgetConfig>,
        log_dir: Option<PathBuf>,
    },
    /// 连接已运行的本地守护实例。
    Control(Action),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelpTopic {
    Tailnet,
    Invite,
    JoinQr,
    Root,
    Version,
    Config,
}

/// 顶层解析结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedInvocation {
    pub global: GlobalOptions,
    pub command: Command,
}

#[derive(Clone, Copy)]
enum OptionScope<'a> {
    Root,
    ConfigAction,
    OfflineConfig,
    Run,
    ControlGroup(&'static str),
    ControlAction(&'static str, &'a str),
    Deployment,
    Other,
}

impl OptionScope<'_> {
    fn for_command(command: &str) -> Self {
        match command {
            "config" => Self::ConfigAction,
            "run" | "daemon" => Self::Run,
            "mesh" => Self::ControlGroup("mesh"),
            "logs" => Self::ControlGroup("logs"),
            "tailnet" | "invite" => Self::Deployment,
            _ => Self::Other,
        }
    }

    fn accepts_local_budget(self) -> bool {
        matches!(self, Self::OfflineConfig | Self::Run)
    }

    fn takes_value(self, flag: &str) -> bool {
        if flag == "--socket" {
            return true;
        }
        match self {
            Self::Root => matches!(flag, "--config" | "--timeout" | "--memory-budget"),
            Self::OfflineConfig => matches!(flag, "--kind" | "--config" | "--memory-budget"),
            Self::Run => matches!(flag, "--config" | "--memory-budget" | "--log-dir"),
            Self::ControlAction(group, action) => control::takes_value(group, action, flag),
            Self::Deployment => crate::deployment::takes_value(flag),
            Self::ConfigAction | Self::ControlGroup(_) | Self::Other => false,
        }
    }
}

fn is_forwarded_global(token: &str) -> bool {
    matches!(
        token,
        "--json" | "-q" | "--quiet" | "-v" | "--verbose" | "--socket"
    ) || token.starts_with("--socket=")
}

/// 按命令位置识别选项头。错误渲染、凭据检查和子命令全局选项提取共用值与终止符边界。
fn scan_options<'a>(
    args: impl Iterator<Item = Option<&'a str>>,
    mut scope: OptionScope<'a>,
) -> impl Iterator<Item = (usize, OptionScope<'a>, &'a str, usize)> {
    let mut args = args.enumerate().peekable();
    let mut root_shortcut = false;
    std::iter::from_fn(move || {
        while let Some((index, token)) = args.next() {
            let Some(token) = token else {
                continue;
            };
            if token == "--" {
                return None;
            }

            let option_scope = scope;
            match scope {
                OptionScope::Root if matches!(token, "-h" | "--help" | "-V" | "--version") => {
                    root_shortcut = true;
                }
                OptionScope::Root if !token.starts_with('-') => {
                    scope = if root_shortcut {
                        OptionScope::Other
                    } else {
                        OptionScope::for_command(token)
                    };
                }
                OptionScope::ConfigAction if !is_forwarded_global(token) => {
                    scope = match token {
                        "check" | "summary" => OptionScope::OfflineConfig,
                        "apply" => OptionScope::ControlAction("config", "apply"),
                        _ => OptionScope::Other,
                    };
                }
                OptionScope::ControlGroup(group) if !is_forwarded_global(token) => {
                    scope = OptionScope::ControlAction(group, token);
                }
                _ => {}
            }
            if token.starts_with('-') {
                let width = if option_scope.takes_value(token)
                    && args.next_if(|(_, value)| *value != Some("--")).is_some()
                {
                    2
                } else {
                    1
                };
                return Some((index, option_scope, token, width));
            }
        }
        None
    })
    .fuse()
}

/// 在原始进程参数中识别独立的 `--json`，包括含非 UTF-8 参数的调用。
pub fn detect_json_mode_os(args: &[std::ffi::OsString]) -> bool {
    scan_options(args.iter().map(|arg| arg.to_str()), OptionScope::Root)
        .any(|(_, _, token, _)| token == "--json")
}

/// 在 UTF-8 参数中识别独立的 `--json`。
pub fn detect_json_mode(args: &[String]) -> bool {
    scan_options(args.iter().map(|arg| Some(arg.as_str())), OptionScope::Root)
        .any(|(_, _, token, _)| token == "--json")
}

/// 解析超时时间字符串（如 `"5s"`、`"500ms"`、`"1m"`）。
pub fn parse_duration_flag(flag_name: &str, raw: &str) -> Result<Duration, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliError::usage(format!("{flag_name} requires a duration")));
    }
    let split_idx = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (num_part, unit_part) = trimmed.split_at(split_idx);
    if num_part.is_empty() {
        return Err(CliError::usage(format!(
            "Expected a positive integer in '{trimmed}' for {flag_name}"
        )));
    }
    let value: u64 = num_part.parse().map_err(|_| {
        CliError::usage(format!(
            "Duration '{num_part}' exceeds the range for {flag_name}"
        ))
    })?;
    if value == 0 {
        return Err(CliError::usage(format!("{flag_name} must be positive")));
    }
    let millis = match unit_part.trim() {
        "ms" => value,
        "" | "s" => value.checked_mul(1000).ok_or_else(|| {
            CliError::usage(format!("Duration exceeds the range for {flag_name}"))
        })?,
        "m" => value.checked_mul(60_000).ok_or_else(|| {
            CliError::usage(format!("Duration exceeds the range for {flag_name}"))
        })?,
        other => {
            return Err(CliError::usage(format!(
                "Unsupported unit '{other}' for {flag_name}. Use ms, s or m."
            )));
        }
    };
    Ok(Duration::from_millis(millis))
}

/// 解析完整命令行参数（不含 `argv[0]` 程序名）。
///
/// 选项、参数值及参数终止符 `--` 在预扫描（`detect_json_mode`）、凭据拦截与正式解析之间严格保持同一边界：
/// - 遇到 `--` 停止选项识别，其后的全部 token 均按字面位置参数交给对应子命令；
/// - 当前命令接受的带值选项（`--flag <VAL>`）消费紧随其后的一个非终止符参数，选项值不会触发输出模式或凭据检查；
/// - 顶层 `-h/--help` 与 `-V/--version` 在完成全局选项收集与冲突校验后返回，因此 `nodus --help --json` 与 `nodus --json --help` 均以 JSON 输出帮助。
pub fn parse_cli_args(args: &[String]) -> Result<ParsedInvocation, CliError> {
    let mut global = GlobalOptions::default();
    for (_, _, token, _) in
        scan_options(args.iter().map(|arg| Some(arg.as_str())), OptionScope::Root)
    {
        reject_if_forbidden_secret_flag(token)?;
        global.json |= token == "--json";
    }

    let mut raw_memory_budget: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut subcommand_args: Vec<String> = Vec::new();
    let mut in_subcommand = false;
    let mut top_level_help = false;
    let mut top_level_version = false;

    let mut i = 0;
    while i < args.len() {
        let token = &args[i];
        if in_subcommand {
            subcommand_args.push(token.clone());
            i += 1;
            continue;
        }

        match token.as_str() {
            "--" => {
                // 顶层参数终止符：其后第一个 token 作为子命令名，剩余 token 原样保留在 `--` 之后传给子命令
                if i + 1 < args.len() {
                    positional.push(args[i + 1].clone());
                    if i + 2 < args.len() {
                        subcommand_args.push("--".to_string());
                        subcommand_args.extend_from_slice(&args[i + 2..]);
                    }
                }
                break;
            }
            "--json" => i += 1,
            "-q" | "--quiet" => {
                global.quiet = true;
                i += 1;
            }
            "-v" | "--verbose" => {
                global.verbose = true;
                i += 1;
            }
            "-h" | "--help" => {
                if top_level_version {
                    return Err(CliError::usage("Cannot combine --help and --version"));
                }
                top_level_help = true;
                i += 1;
            }
            "-V" | "--version" => {
                if top_level_help {
                    return Err(CliError::usage("Cannot combine --help and --version"));
                }
                top_level_version = true;
                i += 1;
            }
            "--socket" => {
                let val = next_flag_value(args, &mut i, "--socket")?;
                if val.trim().is_empty() {
                    return Err(CliError::usage("--socket requires a nonempty path"));
                }
                let resolved = resolve_authorized_path(Path::new(&val))?;
                global.socket = Some(resolved);
                i += 1;
            }
            "--config" => {
                let val = next_flag_value(args, &mut i, "--config")?;
                if val.trim().is_empty() {
                    return Err(CliError::usage("--config requires a nonempty path"));
                }
                let resolved = resolve_authorized_path(Path::new(&val))?;
                global.config = Some(resolved);
                i += 1;
            }
            "--timeout" => {
                let val = next_flag_value(args, &mut i, "--timeout")?;
                global.timeout = parse_duration_flag("--timeout", &val)?;
                i += 1;
            }
            "--memory-budget" => {
                let val = next_flag_value(args, &mut i, "--memory-budget")?;
                raw_memory_budget = Some(val);
                i += 1;
            }
            _ if token.starts_with("--socket=") => {
                let val = &token["--socket=".len()..];
                if val.trim().is_empty() {
                    return Err(CliError::usage("--socket requires a nonempty path"));
                }
                global.socket = Some(resolve_authorized_path(Path::new(val))?);
                i += 1;
            }
            _ if token.starts_with("--config=") => {
                let val = &token["--config=".len()..];
                if val.trim().is_empty() {
                    return Err(CliError::usage("--config requires a nonempty path"));
                }
                global.config = Some(resolve_authorized_path(Path::new(val))?);
                i += 1;
            }
            _ if token.starts_with("--timeout=") => {
                let val = &token["--timeout=".len()..];
                global.timeout = parse_duration_flag("--timeout", val)?;
                i += 1;
            }
            _ if token.starts_with("--memory-budget=") => {
                let val = &token["--memory-budget=".len()..];
                raw_memory_budget = Some(val.to_string());
                i += 1;
            }
            _ if token.starts_with('-') => {
                return Err(CliError::usage(format!(
                    "Unknown global option '{token}'. Run nodus --help for usage."
                )));
            }
            _ => {
                if top_level_version {
                    return Err(CliError::usage(format!(
                        "Unexpected argument '{token}' after nodus --version"
                    )));
                }
                positional.push(token.clone());
                in_subcommand = true;
                i += 1;
            }
        }
    }

    // 只移除当前命令接受的全局选项及预算。其余选项、值和字面参数原样交给子命令。
    let scope = if top_level_help {
        OptionScope::Other
    } else {
        positional
            .first()
            .map_or(OptionScope::Other, |name| OptionScope::for_command(name))
    };
    let mut filtered_sub_args = Vec::with_capacity(subcommand_args.len());
    let mut pending = 0;
    for (index, scope, token, width) in
        scan_options(subcommand_args.iter().map(|arg| Some(arg.as_str())), scope)
    {
        let (flag, inline_value) = token
            .split_once('=')
            .map_or((token, None), |(flag, value)| (flag, Some(value)));
        let value = || match inline_value {
            Some(value) => Ok(value.to_owned()),
            None => flag_value(&subcommand_args, index, flag).cloned(),
        };

        match flag {
            "--json" if inline_value.is_none() => {}
            "-q" | "--quiet" if inline_value.is_none() => global.quiet = true,
            "-v" | "--verbose" if inline_value.is_none() => global.verbose = true,
            "--socket" => {
                let value = value()?;
                if value.trim().is_empty() {
                    return Err(CliError::usage("--socket requires a nonempty path"));
                }
                global.socket = Some(resolve_authorized_path(Path::new(&value))?);
            }
            "--memory-budget" if scope.accepts_local_budget() => raw_memory_budget = Some(value()?),
            _ => continue,
        }
        filtered_sub_args.extend_from_slice(&subcommand_args[pending..index]);
        pending = index + width;
    }
    filtered_sub_args.extend_from_slice(&subcommand_args[pending..]);

    if global.quiet && global.verbose {
        return Err(CliError::usage("Cannot combine --quiet and --verbose"));
    }

    if let Some(ref mem_raw) = raw_memory_budget {
        let mem = MemoryBudget::parse(mem_raw, BudgetSource::CliFlag)?;
        global.memory_budget = Some(ResourceBudgetConfig::new(mem));
    }

    if top_level_help {
        let topic = match positional.first().map(String::as_str) {
            None | Some("help") => HelpTopic::Root,
            Some("version") => HelpTopic::Version,
            Some("config") => HelpTopic::Config,
            Some("tailnet") => HelpTopic::Tailnet,
            Some("invite") => HelpTopic::Invite,
            Some("qr") => HelpTopic::JoinQr,
            Some(_) => return Err(CliError::unknown_command()),
        };
        return Ok(ParsedInvocation {
            global,
            command: parse_help_subcommand(&filtered_sub_args, Some(topic))?,
        });
    }

    if top_level_version {
        if let Some(extra) = positional.first() {
            return Err(CliError::usage(format!(
                "Unexpected argument '{extra}' after nodus --version"
            )));
        }
        return Ok(ParsedInvocation {
            global,
            command: Command::Version,
        });
    }

    let Some(subcmd) = positional.first() else {
        return Err(CliError::usage(
            "Missing command. Run nodus --help to see available commands.",
        ));
    };

    if subcmd == "mesh"
        && global.config.is_some()
        && scan_options(
            filtered_sub_args.iter().map(|s| Some(s.as_str())),
            OptionScope::ControlGroup("mesh"),
        )
        .any(|(_, _, token, _)| token == "--profile" || token.starts_with("--profile="))
    {
        return Err(CliError::usage("Cannot combine --config and --profile"));
    }
    let command = match subcmd.as_str() {
        "help" => parse_help_subcommand(&filtered_sub_args, None)?,
        "version" => parse_version_subcommand(&filtered_sub_args)?,
        "config" => parse_config_subcommand(&global, &filtered_sub_args)?,
        "tailnet" | "invite"
            if filtered_sub_args.len() == 1
                && matches!(filtered_sub_args[0].as_str(), "-h" | "--help") =>
        {
            Command::Help(if subcmd == "tailnet" {
                HelpTopic::Tailnet
            } else {
                HelpTopic::Invite
            })
        }
        "mesh"
            if filtered_sub_args.len() == 2
                && filtered_sub_args[0] == "qr"
                && matches!(filtered_sub_args[1].as_str(), "-h" | "--help") =>
        {
            Command::Help(HelpTopic::JoinQr)
        }
        "tailnet" | "invite" => Command::Deployment {
            name: subcmd.clone(),
            args: filtered_sub_args.clone(),
        },
        "run" | "daemon" => parse_run_subcommand(&global, &filtered_sub_args)?,
        "logs" if filtered_sub_args.first().is_some_and(|s| s == "follow") => {
            let (channel, interval, duration) = control::follow_options(&filtered_sub_args[1..])?;
            Command::LogFollow {
                channel,
                interval: interval
                    .map(|v| parse_duration_flag("--interval", &v))
                    .transpose()?
                    .unwrap_or(Duration::from_millis(500)),
                duration: duration
                    .map(|v| parse_duration_flag("--duration", &v))
                    .transpose()?,
            }
        }
        "mesh"
            if filtered_sub_args.first().is_some_and(|s| {
                matches!(
                    s.as_str(),
                    "remote-set" | "tunnel-set" | "tunnel-fetch" | "tunnel-disable"
                )
            }) =>
        {
            parse_mesh_profile_change(&filtered_sub_args, &global)?
        }

        "mesh" if filtered_sub_args.first().is_some_and(|s| s == "autostart") => {
            let enabled = match &filtered_sub_args[1..] {
                [] => None,
                [flag, value] if flag == "--enabled" => Some(
                    value
                        .parse()
                        .map_err(|_| CliError::usage("--enabled requires true or false"))?,
                ),
                _ => return Err(CliError::usage("mesh autostart [--enabled true|false]")),
            };
            Command::MeshAutostart { enabled }
        }
        "mesh" if filtered_sub_args.first().is_some_and(|s| s == "inspect") => {
            let profile = match &filtered_sub_args[1..] {
                [] => MeshSource::resolve(None, global.config.as_deref())?,
                [flag, path] if flag == "--profile" => {
                    MeshSource::File(resolve_authorized_path(Path::new(path))?)
                }
                _ => return Err(CliError::usage("mesh inspect [--profile <YAML>]")),
            };
            Command::MeshInspect { profile }
        }

        "mesh" if filtered_sub_args.first().is_some_and(|s| s == "init") => {
            let mut name = None;
            let mut bind = None;
            let mut profile = None;
            let mut i = 1;
            while i < filtered_sub_args.len() {
                let flag = &filtered_sub_args[i];
                let value = next_flag_value(&filtered_sub_args, &mut i, flag)?;
                match flag.as_str() {
                    "--name" if name.is_none() => name = Some(value),
                    "--bind" if bind.is_none() => bind = Some(value),
                    "--profile" if profile.is_none() => {
                        profile = Some(resolve_authorized_path(Path::new(&value))?)
                    }
                    _ => {
                        return Err(CliError::usage(
                            "mesh init accepts --profile, --name and --bind at most once each",
                        ));
                    }
                }
                i += 1;
            }
            Command::MeshInit {
                name: name.unwrap_or_else(|| "local".into()),
                bind: bind.unwrap_or_else(|| "0.0.0.0".into()),
                profile,
            }
        }
        "mesh" if filtered_sub_args.first().is_some_and(|s| s == "qr") => {
            let mut input = None;
            let mut output = None;
            let mut i = 1;
            while i < filtered_sub_args.len() {
                let flag = &filtered_sub_args[i];
                let value = next_flag_value(&filtered_sub_args, &mut i, flag)?;
                match flag.as_str() {
                    "--input" => input = Some(resolve_authorized_path(Path::new(&value))?),
                    "--output" => output = Some(resolve_authorized_path(Path::new(&value))?),
                    _ => return Err(CliError::usage("mesh qr accepts only --input and --output")),
                }
                i += 1;
            }
            Command::JoinQr {
                input: input.ok_or_else(|| CliError::usage("Missing --input"))?,
                output: output.ok_or_else(|| CliError::usage("Missing --output"))?,
            }
        }
        "stop" | "status" | "mesh" | "logs" | "diag" => {
            if let Some(action) =
                control::parse_with_config(subcmd, &filtered_sub_args, global.config.as_deref())?
            {
                Command::Control(action)
            } else {
                return Err(CliError::unknown_command());
            }
        }
        _ => return Err(CliError::unknown_command()),
    };

    Ok(ParsedInvocation { global, command })
}

fn flag_value<'a>(args: &'a [String], index: usize, flag: &str) -> Result<&'a String, CliError> {
    args.get(index + 1)
        .filter(|value| value.as_str() != "--")
        .ok_or_else(|| CliError::usage(format!("Missing value for {flag}")))
}

fn next_flag_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, CliError> {
    let value = flag_value(args, *index, flag)?;
    *index += 1;
    Ok(value.clone())
}

/// 当调用方式已确定帮助主题时，继续核验余下参数并拒绝第二个主题。
fn parse_help_subcommand(
    args: &[String],
    mut topic: Option<HelpTopic>,
) -> Result<Command, CliError> {
    let mut terminated = false;
    for token in args {
        match token.as_str() {
            "--" if !terminated => terminated = true,
            "-h" | "--help" if !terminated => {}
            "version" if topic.is_none() => topic = Some(HelpTopic::Version),
            "config" if topic.is_none() => topic = Some(HelpTopic::Config),
            "tailnet" if topic.is_none() => topic = Some(HelpTopic::Tailnet),
            "invite" if topic.is_none() => topic = Some(HelpTopic::Invite),
            "qr" if topic.is_none() => topic = Some(HelpTopic::JoinQr),
            _ => return Err(CliError::unknown_command()),
        }
    }
    Ok(Command::Help(topic.unwrap_or(HelpTopic::Root)))
}

fn parse_version_subcommand(args: &[String]) -> Result<Command, CliError> {
    let mut terminated = false;
    let mut help = false;
    for arg in args {
        if !terminated && arg == "--" {
            terminated = true;
            continue;
        }
        if !terminated && matches!(arg.as_str(), "-h" | "--help") {
            help = true;
            continue;
        }
        return Err(CliError::usage(format!(
            "Unexpected argument '{arg}' after nodus version"
        )));
    }
    Ok(if help {
        Command::Help(HelpTopic::Version)
    } else {
        Command::Version
    })
}

fn parse_config_subcommand(global: &GlobalOptions, args: &[String]) -> Result<Command, CliError> {
    let Some(first) = args.first() else {
        return Err(CliError::usage(
            "Missing config command. Run nodus config --help for usage.",
        ));
    };

    let (action, start_idx, mut terminated) = if first == "--" {
        let Some(act) = args.get(1) else {
            return Err(CliError::usage(
                "Missing config command. Run nodus config --help for usage.",
            ));
        };
        (act.as_str(), 2usize, true)
    } else {
        (first.as_str(), 1usize, false)
    };

    if !terminated && matches!(action, "-h" | "--help" | "help") {
        return parse_help_subcommand(&args[start_idx..], Some(HelpTopic::Config));
    }

    match action {
        "path" => {
            let service = match &args[start_idx..] {
                [] => None,
                [flag, unit] if flag == "--service" && global.config.is_none() => {
                    Some(unit.clone())
                }
                _ => {
                    return Err(CliError::usage(
                        "Use config path [--service <UNIT>]. Cannot combine --config and --service.",
                    ));
                }
            };
            Ok(Command::ConfigPath { service })
        }
        "check" | "summary" => {
            let mut file_arg: Option<PathBuf> = None;
            let mut kind = ConfigKind::Main;
            let mut help_requested = false;
            let mut i = start_idx;
            while i < args.len() {
                let token = &args[i];
                if terminated {
                    if file_arg.is_some() {
                        return Err(CliError::usage(format!(
                            "Unexpected positional argument '{token}' for nodus config {action}"
                        )));
                    }
                    file_arg = Some(resolve_authorized_path(Path::new(token))?);
                    i += 1;
                    continue;
                }
                match token.as_str() {
                    "--" => {
                        terminated = true;
                        i += 1;
                    }
                    "-h" | "--help" => {
                        help_requested = true;
                        i += 1;
                    }
                    "--kind" => {
                        let val = next_flag_value(args, &mut i, "--kind")?;
                        kind = ConfigKind::parse(&val)?;
                        i += 1;
                    }
                    _ if token.starts_with("--kind=") => {
                        let val = &token["--kind=".len()..];
                        kind = ConfigKind::parse(val)?;
                        i += 1;
                    }
                    "--config" => {
                        let val = next_flag_value(args, &mut i, "--config")?;
                        if file_arg.is_some() {
                            return Err(CliError::usage(
                                "Specify the configuration path only once",
                            ));
                        }
                        file_arg = Some(resolve_authorized_path(Path::new(&val))?);
                        i += 1;
                    }
                    _ if token.starts_with("--config=") => {
                        let val = &token["--config=".len()..];
                        if file_arg.is_some() {
                            return Err(CliError::usage(
                                "Specify the configuration path only once",
                            ));
                        }
                        file_arg = Some(resolve_authorized_path(Path::new(val))?);
                        i += 1;
                    }
                    _ if token.starts_with('-') => {
                        return Err(CliError::usage(format!(
                            "Unknown option '{token}' for nodus config {action}"
                        )));
                    }
                    _ => {
                        if file_arg.is_some() {
                            return Err(CliError::usage(format!(
                                "Unexpected positional argument '{token}' for nodus config {action}"
                            )));
                        }
                        file_arg = Some(resolve_authorized_path(Path::new(token))?);
                        i += 1;
                    }
                }
            }

            if help_requested {
                return Ok(Command::Help(HelpTopic::Config));
            }

            let target_file = match (file_arg, global.config.clone()) {
                (Some(f), None) | (None, Some(f)) => f,
                (Some(a), Some(b)) if a == b => a,
                (Some(_), Some(_)) => {
                    return Err(CliError::usage(
                        "The --config path conflicts with the positional configuration path",
                    ));
                }
                (None, None) if crate::config_home::installed() => {
                    crate::config_home::default_path()?
                }
                (None, None) => {
                    return Err(CliError::usage(format!(
                        "nodus config {action} requires <FILE> or --config <FILE>"
                    )));
                }
            };

            if action == "check" {
                Ok(Command::ConfigCheck {
                    file: target_file,
                    kind,
                })
            } else {
                Ok(Command::ConfigSummary {
                    file: target_file,
                    kind,
                })
            }
        }
        "init" if args.len() == start_idx || (!terminated && args[start_idx..] == ["--"]) => {
            Ok(Command::ConfigInit)
        }
        "init" => Err(CliError::usage(
            "config init takes no extra arguments. Specify the path with global --config.",
        )),
        "apply" | "reload" | "current" => control::parse("config", args)?
            .map(Command::Control)
            .ok_or_else(CliError::unknown_command),
        _ => Err(CliError::unknown_command()),
    }
}

fn parse_run_subcommand(global: &GlobalOptions, args: &[String]) -> Result<Command, CliError> {
    let mut config_path = global.config.clone();
    let mut log_dir: Option<PathBuf> = None;
    let mut terminated = false;

    let mut i = 0;
    while i < args.len() {
        let token = &args[i];
        if terminated {
            return Err(CliError::usage(format!(
                "Unknown argument '{token}' for nodus run"
            )));
        }
        match token.as_str() {
            "--" => {
                terminated = true;
                i += 1;
            }
            "--config" => {
                let val = next_flag_value(args, &mut i, "--config")?;
                let resolved = resolve_authorized_path(Path::new(&val))?;
                if let Some(ref existing) = config_path
                    && existing != &resolved
                {
                    return Err(CliError::usage("Conflicting --config paths"));
                }
                config_path = Some(resolved);
                i += 1;
            }
            _ if token.starts_with("--config=") => {
                let val = &token["--config=".len()..];
                let resolved = resolve_authorized_path(Path::new(val))?;
                if let Some(ref existing) = config_path
                    && existing != &resolved
                {
                    return Err(CliError::usage("Conflicting --config paths"));
                }
                config_path = Some(resolved);
                i += 1;
            }
            "--log-dir" => {
                let val = next_flag_value(args, &mut i, "--log-dir")?;
                log_dir = Some(resolve_authorized_path(Path::new(&val))?);
                i += 1;
            }
            _ if token.starts_with("--log-dir=") => {
                let val = &token["--log-dir=".len()..];
                log_dir = Some(resolve_authorized_path(Path::new(val))?);
                i += 1;
            }
            other => {
                return Err(CliError::usage(format!(
                    "Unknown argument '{other}' for nodus run"
                )));
            }
        }
    }

    let budget = global.memory_budget;

    Ok(Command::Run {
        config: config_path.map_or_else(crate::config_home::default_path, Ok)?,
        budget,
        log_dir,
    })
}

/// 从进程级 `OsString` 参数切片（不含 `argv[0]`）执行命令行调用。
///
/// 显式处理非 UTF-8 字节参数，绝不因 `std::env::args()` 在非 UTF-8 参数上 panic：
/// - 先用 `detect_json_mode_os` 在 `--` 终止符前检测是否请求了 `--json` 模式；
/// - 逐项校验 UTF-8 编码，若任一参数包含无效 UTF-8 字节，立即按用法错误（退出码 `2`）返回，
///   并在已请求 `--json` 模式时在 `stdout` 输出标准 JSON 错误信封。
pub fn execute_cli_os<W1, W2>(
    os_args: &[std::ffi::OsString],
    stdout: &mut W1,
    stderr: &mut W2,
) -> ExitCode
where
    W1: Write,
    W2: Write,
{
    let mut utf8_args = Vec::with_capacity(os_args.len());
    for (idx, os_arg) in os_args.iter().enumerate() {
        match os_arg.to_str() {
            Some(s) => utf8_args.push(s.to_owned()),
            None => {
                let err = CliError::usage(format!("Argument {} is not valid UTF-8", idx + 1));
                let _ = write_error(stdout, stderr, detect_json_mode_os(os_args), &err);
                return err.exit_code;
            }
        }
    }
    execute_cli(&utf8_args, stdout, stderr)
}

/// 执行一次完整的命令行调用，并将结果写入提供的 `stdout` / `stderr`，返回确定性 `ExitCode`。
pub fn execute_cli<W1, W2>(args: &[String], stdout: &mut W1, stderr: &mut W2) -> ExitCode
where
    W1: Write,
    W2: Write,
{
    let parsed = match parse_cli_args(args) {
        Ok(inv) => inv,
        Err(err) => {
            let _ = write_error(stdout, stderr, detect_json_mode(args), &err);
            return err.exit_code;
        }
    };

    let effective_json = parsed.global.json;
    let quiet = parsed.global.quiet;

    match run_command(&parsed, stdout, effective_json, quiet) {
        Ok(()) => ExitCode::Success,
        Err(err) => {
            let _ = write_error(stdout, stderr, effective_json, &err);
            err.exit_code
        }
    }
}

fn run_command<W>(
    inv: &ParsedInvocation,
    stdout: &mut W,
    json_mode: bool,
    quiet: bool,
) -> Result<(), CliError>
where
    W: Write,
{
    match &inv.command {
        Command::Help(topic) => {
            let text = render_help(*topic);
            if json_mode {
                #[derive(serde::Serialize)]
                struct HelpPayload<'a> {
                    topic: &'a str,
                    help: &'a str,
                }
                let topic_name = match topic {
                    HelpTopic::Root => "nodus",
                    HelpTopic::Version => "nodus version",
                    HelpTopic::Config => "nodus config",
                    HelpTopic::Tailnet => "nodus tailnet",
                    HelpTopic::Invite => "nodus invite",
                    HelpTopic::JoinQr => "nodus mesh qr",
                };
                write_success(
                    stdout,
                    true,
                    quiet,
                    None,
                    &HelpPayload {
                        topic: topic_name,
                        help: text,
                    },
                    |_, _| String::new(),
                )?;
            } else {
                write!(stdout, "{text}")
                    .and_then(|()| stdout.flush())
                    .map_err(|e| CliError::io("help-output", e))?;
            }
            Ok(())
        }
        Command::Deployment { name, args } => {
            let data = if name == "tailnet" {
                crate::deployment::tailnet(args)?
            } else {
                crate::deployment::invite(args)?
            };
            write_control_result(
                stdout,
                json_mode,
                quiet,
                crate::ipc::Outcome {
                    revision: None,
                    data,
                },
            )
        }
        Command::JoinQr { input, output } => {
            let result = crate::join_qr::export(input, output)?;
            write_control_result(
                stdout,
                json_mode,
                quiet,
                crate::ipc::Outcome {
                    revision: None,
                    data: result,
                },
            )
        }
        Command::LogFollow {
            channel,
            interval,
            duration,
        } => {
            let socket = inv.global.effective_socket_path()?;
            let deadline = duration
                .map(|d| {
                    std::time::Instant::now()
                        .checked_add(d)
                        .ok_or_else(|| CliError::usage("--duration exceeds the clock range"))
                })
                .transpose()?;
            let mut first = true;
            loop {
                let outcome = crate::ipc::call(
                    &socket,
                    &Action::LogsRead { channel: *channel },
                    inv.global.timeout,
                )?;
                let enabled = outcome.data["log_batch"]["enabled"]
                    .as_bool()
                    .ok_or_else(|| {
                        CliError::protocol_incompatible(
                            "logs-follow",
                            "Core did not return log channel status",
                        )
                    })?;
                let count = outcome.data["log_batch"]["records"]
                    .as_array()
                    .ok_or_else(|| {
                        CliError::protocol_incompatible(
                            "logs-follow",
                            "Core did not return an event array",
                        )
                    })?
                    .len();
                if first || count > 0 {
                    write_control_result(stdout, json_mode, quiet, outcome)?;
                    first = false;
                }
                if !enabled || deadline.is_some_and(|t| std::time::Instant::now() >= t) {
                    break;
                }
                let delay = deadline
                    .map(|t| {
                        t.saturating_duration_since(std::time::Instant::now())
                            .min(*interval)
                    })
                    .unwrap_or(*interval);
                std::thread::sleep(delay);
            }
            Ok(())
        }
        Command::MeshRemoteSet {
            profile,
            name,
            public_key,
            domain,
            port,
        } => {
            let data = crate::mesh_profile_store::configure_remote(
                profile, name, public_key, domain, *port,
            )?;
            write_control_result(
                stdout,
                json_mode,
                quiet,
                crate::ipc::Outcome {
                    revision: None,
                    data,
                },
            )
        }
        Command::MeshTunnelSet {
            profile,
            name,
            hostname,
            token_file,
        } => {
            let data = crate::mesh_profile_store::configure_tunnel(
                profile,
                name,
                Some((hostname, token_file)),
            )?;
            write_control_result(
                stdout,
                json_mode,
                quiet,
                crate::ipc::Outcome {
                    revision: None,
                    data,
                },
            )
        }
        Command::MeshTunnelFetch {
            profile,
            name,
            hostname,
            account_id,
            tunnel_id,
            api_token_file,
        } => {
            let timeout_ms = u64::try_from(inv.global.timeout.as_millis())
                .map_err(|_| CliError::usage("Credential timeout exceeds the clock range"))?;
            let data = crate::mesh_profile_store::fetch_tunnel(
                profile,
                name,
                hostname,
                account_id,
                tunnel_id,
                api_token_file,
                timeout_ms,
            )?;
            write_control_result(
                stdout,
                json_mode,
                quiet,
                crate::ipc::Outcome {
                    revision: None,
                    data,
                },
            )
        }
        Command::MeshTunnelDisable { profile, name } => {
            let data = crate::mesh_profile_store::configure_tunnel(profile, name, None)?;
            write_control_result(
                stdout,
                json_mode,
                quiet,
                crate::ipc::Outcome {
                    revision: None,
                    data,
                },
            )
        }
        Command::MeshAutostart { enabled } => {
            let config = inv
                .global
                .config
                .clone()
                .map_or_else(crate::config_home::default_path, Ok)?;
            let data = crate::mesh_profile_store::autostart(&config, *enabled)?;
            write_control_result(
                stdout,
                json_mode,
                quiet,
                crate::ipc::Outcome {
                    revision: None,
                    data,
                },
            )
        }
        Command::MeshInspect { profile } => {
            let data = crate::mesh_profile_store::inspect(profile)?;
            write_control_result(
                stdout,
                json_mode,
                quiet,
                crate::ipc::Outcome {
                    revision: None,
                    data,
                },
            )
        }
        Command::MeshInit {
            name,
            bind,
            profile,
        } => {
            let data = crate::mesh_profile_store::initialize(
                name,
                bind,
                profile.as_deref(),
                inv.global.config.as_deref(),
            )?;
            write_control_result(
                stdout,
                json_mode,
                quiet,
                crate::ipc::Outcome {
                    revision: None,
                    data,
                },
            )
        }
        Command::Version => {
            let report = version_report()?;
            write_success(
                stdout,
                json_mode,
                quiet,
                None,
                &report,
                render_version_human,
            )
        }
        Command::ConfigCheck { file, kind } => {
            let report = check_config_file(file, *kind, inv.global.memory_budget.as_ref())?;
            write_success(
                stdout,
                json_mode,
                quiet,
                None,
                &report,
                render_config_check_human,
            )
        }
        Command::ConfigSummary { file, kind } => {
            let report = check_config_file(file, *kind, inv.global.memory_budget.as_ref())?;
            write_success(
                stdout,
                json_mode,
                quiet,
                None,
                &report,
                render_config_summary_human,
            )
        }
        Command::ConfigPath { service } => {
            let path = match service {
                Some(unit) => crate::config_home::service_config(unit)?,
                None => inv
                    .global
                    .config
                    .clone()
                    .map_or_else(crate::config_home::default_path, Ok)?,
            };
            write_success(
                stdout,
                json_mode,
                quiet,
                None,
                &serde_json::json!({"path":path}),
                |_, _| format!("{}\n", path.display()),
            )
        }
        Command::ConfigInit => {
            let initialized = crate::config_home::initialize(inv.global.config.as_deref())?;
            write_success(stdout, json_mode, quiet, None, &initialized, |result, _| {
                format!(
                    "{}：{}\n",
                    if result.created {
                        "Configuration created"
                    } else {
                        "Existing configuration preserved"
                    },
                    result.path.display()
                )
            })
        }
        Command::Run {
            config,
            budget,
            log_dir,
        } => {
            if let Some(dir) = log_dir {
                verify_private_directory(dir)?;
            }
            {
                let result = crate::daemon::run(
                    inv.global.effective_socket_path()?,
                    inv.global.socket.is_none(),
                    config,
                    *budget,
                )?;
                write_control_result(stdout, json_mode, quiet, result)
            }
        }
        Command::Control(action) => {
            let result = crate::ipc::call(
                &inv.global.effective_socket_path()?,
                action,
                inv.global.timeout,
            )?;
            // 安装器在确认升级前核对运行实例，不能只依赖候选配置校验。
            if let (Action::Status, Some(budget)) = (action, inv.global.memory_budget)
                && result.data["root_memory_budget_bytes"].as_u64()
                    != Some(budget.memory.bytes_u64())
            {
                return Err(CliError::deployment_failed(
                    "status-budget",
                    "The running instance does not match the requested memory budget",
                ));
            }
            write_control_result(stdout, json_mode, quiet, result)
        }
    }
}

fn write_control_result<W: Write>(
    stdout: &mut W,
    json_mode: bool,
    quiet: bool,
    result: crate::ipc::Outcome,
) -> Result<(), CliError> {
    write_success(
        stdout,
        json_mode,
        quiet,
        result.revision,
        &result.data,
        |data, _| serde_json::to_string_pretty(data).unwrap_or_default() + "\n",
    )
}

fn render_version_human(report: &VersionReport, quiet: bool) -> String {
    if quiet {
        return format!("{} {}\n", report.cli_name, report.cli_version);
    }
    let commit = report.core_source_commit.as_deref().unwrap_or("unknown");
    let dirty = match report.core_source_dirty {
        Some(true) => " (dirty)",
        Some(false) => " (clean)",
        None => "",
    };
    format!(
        "Nodus-CLI:       {} (stage {})\n\
         Nodus-Core:      {} (ABI v{}, commit {}{})\n\
         Core Build ID:   {}\n\
         Target / Arch:   {} ({}, {})\n\
         Capabilities:    0x{:016x} [offline-check={}, budget={}, secret-guard={}, mesh-deploy={}]\n",
        report.cli_version,
        report.stage,
        report.core_version,
        report.core_abi_version,
        commit,
        dirty,
        report.core_build_id,
        report.target_triple,
        report.architecture,
        report.build_profile,
        report.core_capability_bits,
        report.capabilities.offline_config_check,
        report.capabilities.explicit_memory_budget,
        report.capabilities.secret_file_isolation,
        report.capabilities.nodus_mesh_deployment,
    )
}

fn render_config_check_human(report: &ConfigCheckReport, quiet: bool) -> String {
    if quiet {
        return "OK\n".to_string();
    }
    if let Some(ref s) = report.main_summary {
        format!(
            "Configuration valid ({}): {}\n  Mode: {:?} | Port: {} | Nodes: {} | Rules: {} | Rule sets: {} | DNS: {}\n",
            report.kind.as_str(),
            report.path,
            s.mode,
            s.port,
            s.node_count,
            s.rule_count,
            s.rule_provider_count,
            if s.dns_enabled { "enabled" } else { "disabled" }
        )
    } else {
        format!(
            "Configuration valid ({}): {}\n",
            report.kind.as_str(),
            report.path
        )
    }
}

fn render_config_summary_human(report: &ConfigCheckReport, quiet: bool) -> String {
    if let Some(ref s) = report.main_summary {
        if quiet {
            return format!(
                "mode={:?} port={} nodes={} rules={} providers={}\n",
                s.mode, s.port, s.node_count, s.rule_count, s.rule_provider_count
            );
        }
        let mut out = format!(
            "Configuration: {}\n\
             ----------------------------------------\n\
             Routing mode:           {:?}\n\
             Mixed port:       {}\n\
             System proxy:           {} (port {})\n\
             LAN sharing:         {} (port {})\n\
             Outbound nodes:         {}\n\
             Inline rules:         {}\n\
             Rule sets:       {}\n\
             Built-in DNS:           {} (timeout {}s)\n\
             GeoIP database:       {}\n\
             TUN requested:       {} (DNS interception {})\n",
            report.path,
            s.mode,
            s.port,
            if s.system_proxy_enabled {
                "enabled"
            } else {
                "disabled"
            },
            s.system_proxy_port,
            if s.lan_share_enabled {
                "enabled"
            } else {
                "disabled"
            },
            s.lan_share_port,
            s.node_count,
            s.rule_count,
            s.rule_provider_count,
            if s.dns_enabled { "enabled" } else { "disabled" },
            s.dns_timeout_seconds,
            if s.geoip_enabled {
                "enabled"
            } else {
                "disabled"
            },
            if s.tun_requested {
                "enabled"
            } else {
                "disabled"
            },
            if s.tun_dns_hijack_enabled {
                "enabled"
            } else {
                "disabled"
            },
        );
        if let Some(warn) = &s.rewrite_warning {
            out.push_str(&format!("Override warning: {warn:?}\n"));
        }
        out
    } else {
        render_config_check_human(report, quiet)
    }
}

/// 帮助文本（遵循《命令行与输出契约》第一.1 & 第一.2 条：只列出当前已实现的可用命令，并明确说明各参数适用场景）。
pub fn render_help(topic: HelpTopic) -> &'static str {
    match topic {
        HelpTopic::Tailnet => {
            "Usage: nodus tailnet install --instance ID --kind tailscale|headscale [--login-server HTTPS] [--tailscale-bin FILE --tailscaled-bin FILE] [--port N]\nnodus tailnet status|start|stop|down|uninstall --instance ID\nnodus tailnet up --instance ID [--auth-key-file FILE]\nRequires root, systemd and matching official Tailscale binaries. Each instance has its own userspace network, account, socket and state. Configure Headscale before login. Uninstall preserves identity.\n"
        }
        HelpTopic::Invite => {
            "Usage: nodus invite create --id ID --node-id N --ipv4 IP --ipv6 IP --endpoint IP:PORT --expires-in SECONDS --output FILE [--rendezvous IP:PORT] [--listen IP:PORT] [--qr-output SVG]\nnodus invite export --id ID --output FILE [--qr-output SVG] [--rendezvous IP:PORT]\nnodus invite revoke --id ID\nManage an existing nodus-coordinator. Root uses the service account. Use a private output directory owned by that account. Override paths with --database and --coordinator. Protect the configuration and QR code.\n"
        }
        HelpTopic::JoinQr => {
            "Usage: nodus mesh qr --input PRIVATE_JSON --output PRIVATE_SVG [--json]\nCreate a QR code offline from private join JSON (mode 0600). Use a new file in a private directory. Protect the QR code as a credential. This does not join the network or bypass HTTPS verification.\n"
        }
        HelpTopic::Root => {
            "Nodus CLI (nodus) - Linux Mesh node deployment\n\
             \n\
             Usage:\n\
               nodus [global options] <command> [options] [arguments]\n\
             \n\
             Commands:\n\
               config check [FILE] [--kind <main|mesh>]\n\
                                 Validate offline and report error codes and locations.\n\
               config summary [FILE] [--kind <main|mesh>]\n\
                                 Show a read-only summary without credentials.\n\
               run [--config <FILE>] [--memory-budget <SIZE>] Start a user-mode instance\n\
               status | stop     Query or stop the running instance\n\
               config path [--service <UNIT>] Show the configuration path for the next service start\n\
               config init       Create the main configuration without overwriting existing files\n\
               config current | reload | apply <FILE> Manage the active configuration\n\
               mesh autostart [--enabled true|false] Read or set device autostart for the next service start\n\
               mesh inspect [--profile <YAML>] Show public node and connection details\n\
               mesh init [--profile <YAML>] [--name <local>] [--bind <0.0.0.0>] Initialize a device identity or create a separate profile\n\
               mesh remote-set [--profile <YAML>] --name <NAME> --public-key <KEY> --domain <HOST> [--port <443>]   Configure a remote WSS node offline\n\
               mesh tunnel-set [--profile <YAML>] --name <NAME> --hostname <HOST> --token-file <FILE>   Configure a local tunnel offline\n\
               mesh tunnel-fetch [--profile <YAML>] --name <NAME> --hostname <HOST> --account-id <ID> --tunnel-id <UUID> --api-token-file <FILE>   Core Fetch and save a tunnel token via Core\n\
               mesh tunnel-disable [--profile <YAML>] --name <NAME>   Remove local tunnel settings\n\
               mesh start [--profile <YAML>] [--name <NAME>] [--bind <IP>] Start a node and return its handle\n\
               mesh status | stop --network <HANDLE> Query or stop a node without deleting its configuration\n\
               mesh admin --network <HANDLE> --public-key <KEY> --allow true|false Grant or revoke administrator access separately from peer access\n\
               mesh admins --network <HANDLE> List current administrators\n\
               mesh handshake --network <HANDLE> --public-key <KEY> Request a handshake and check status separately\n\
               mesh peer --network <HANDLE> --public-key <KEY> [--endpoint <IP:PORT>] --allow <true|false> Grant or revoke peer access\n\
               mesh access-status --network <HANDLE> Show local services and guest fingerprints\n\
               mesh access-set --network <HANDLE> --service ssh|remote_desktop --enabled true|false [--target <IP:PORT>] [--protocol rdp|vnc] [--allow-peer <KEY>]... Configure remote access\n\
               mesh guest-grant --network <HANDLE> --service ssh|remote_desktop --ttl-minutes <N> --output <FILE> Write a new private file (0600). Never overwrite.\n\
               mesh guest-renew --network <HANDLE> --service ssh|remote_desktop --fingerprint <FP> --extend-minutes <N> Extend an active guest key\n\
               mesh guest-revoke --network <HANDLE> --service ssh|remote_desktop [--fingerprint <FP>] Revoke a guest key or all guest keys for this service\n\
               mesh access-query --network <HANDLE> --public-key <KEY> [--timeout-ms <MS>] Query remote services (1-5000 ms, default 3000). Allow 2 extra seconds for IPC.\n\
               mesh forward-start --network <HANDLE> --public-key <KEY> --service ssh|remote_desktop --bind 127.0.0.1:<PORT> [--access-key-file <FILE>] Start a loopback TCP forward\n\
               mesh forward-stop --network <HANDLE> --id <ID> | mesh forwards --network <HANDLE> Stop or list loopback forwards\n\
               tailnet install/status/up/down/start/stop/uninstall --instance <ID> Deploy an official Tailscale node\n\
               invite create/export/revoke             Manage join invitations\n\
               mesh qr --input <FILE> --output <SVG>   Export a private join QR code\n\
               logs status | enable|disable|read --channel diagnostic|access\n\
               logs follow --channel diagnostic|access [--interval 500ms] [--duration 10s]\n\
               diag export <FILE>       Export local diagnostics\n\
               version           Show CLI and Core versions, build and capabilities\n\
               help [version|config|tailnet|invite|qr] Show help\n\
             \n\
             Global options:\n\
               --config <FILE>           Configuration path for validation and startup\n\
               --socket <PATH>           Local control socket path\n\
               --memory-budget <SIZE>    Core budget, e.g. 64M (unlimited by default). With status, verify the live value.\n\
               --timeout <DURATION>      IPC timeout (default 10s, units ms/s/m)\n\
               --json                    Write UTF-8 JSON results and errors\n\
               -q, --quiet               Show essential output only. Conflicts with --verbose.\n\
               -v, --verbose             Include diagnostics without secrets. Conflicts with --quiet.\n\
               -h, --help [version|config|tailnet|invite|qr] Show general or topic help\n\
               -V, --version             Show version\n\
             \n\
             Exit codes:\n\
               0  Success                    4  Daemon unreachable\n\
               1  Core or runtime failure    5  Permission or secret policy violation\n\
               2  Invalid command or usage   6  Timeout or cancellation\n\
               3  Invalid configuration      7  Unsupported operation or protocol\n\
                                         8  Outcome unconfirmed\n"
        }
        HelpTopic::Version => {
            "Usage: nodus version [--json] [-q|--quiet]\n\
             \n\
             Details:\n\
               Show CLI and bundled Core versions, ABI, build ID and capabilities offline.\n"
        }
        HelpTopic::Config => {
            "Usage:\n\
               nodus config path [--service <UNIT>]\n\
               nodus [--config <FILE>] config init\n\
               nodus config check [FILE] [--kind <main|mesh>] [--memory-budget <SIZE>] [--json]\n\
               nodus config current | reload | apply <FILE> [--expected-revision <N>]\n\
               nodus config summary [FILE] [--kind <main|mesh>] [--memory-budget <SIZE>] [--json]\n\
             \n\
             Details:\n\
               path     Show the effective systemd --config path. Use config current for the running instance.\n\
               check/summary  Installed clients default to the service path. Otherwise specify a file.\n\
               check    Validate offline. Configuration errors include codes and locations and exit with 3.\n\
               summary  Validate and report settings without credentials.\n"
        }
    }
}

/// 配置编辑参数只定位文件及节点；协议语义由 Core 的同一 YAML 校验入口裁决。
fn parse_mesh_profile_change(args: &[String], global: &GlobalOptions) -> Result<Command, CliError> {
    let action = args[0].as_str();
    let allowed: &[&str] = match action {
        "remote-set" => &["--profile", "--name", "--public-key", "--domain", "--port"],
        "tunnel-set" => &["--profile", "--name", "--hostname", "--token-file"],
        "tunnel-fetch" => &[
            "--profile",
            "--name",
            "--hostname",
            "--account-id",
            "--tunnel-id",
            "--api-token-file",
        ],
        _ => &["--profile", "--name"],
    };
    let mut values = std::collections::BTreeMap::new();
    let mut i = 1;
    while i < args.len() {
        let flag = &args[i];
        if !allowed.contains(&flag.as_str()) || values.contains_key(flag.as_str()) {
            return Err(CliError::usage("Unknown or duplicate configuration option"));
        }
        let value = next_flag_value(args, &mut i, flag)?;
        values.insert(flag.as_str(), value);
        i += 1;
    }
    let profile = MeshSource::resolve(
        values
            .remove("--profile")
            .map(|p| resolve_authorized_path(Path::new(&p)))
            .transpose()?,
        global.config.as_deref(),
    )?;
    let mut required = |flag: &str| {
        values
            .remove(flag)
            .ok_or_else(|| CliError::usage(format!("Missing {flag}")))
    };
    let name = required("--name")?;
    Ok(match action {
        "remote-set" => {
            let public_key = required("--public-key")?;
            let domain = required("--domain")?;
            let port = values
                .remove("--port")
                .map(|v| {
                    v.parse::<u16>()
                        .map_err(|_| CliError::usage("--port requires a valid port"))
                })
                .transpose()?
                .unwrap_or(443);
            Command::MeshRemoteSet {
                profile,
                name,
                public_key,
                domain,
                port,
            }
        }
        "tunnel-fetch" => Command::MeshTunnelFetch {
            profile,
            name,
            hostname: required("--hostname")?,
            account_id: required("--account-id")?,
            tunnel_id: required("--tunnel-id")?,
            api_token_file: resolve_authorized_path(Path::new(&required("--api-token-file")?))?,
        },
        "tunnel-set" => Command::MeshTunnelSet {
            profile,
            name,
            hostname: required("--hostname")?,
            token_file: resolve_authorized_path(Path::new(&required("--token-file")?))?,
        },
        _ => Command::MeshTunnelDisable { profile, name },
    })
}
