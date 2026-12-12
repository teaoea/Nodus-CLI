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
            "未显式指定 `--socket <PATH>`，且环境变量 `XDG_RUNTIME_DIR` 未设置或为空",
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
enum OptionScope {
    Root,
    ConfigAction,
    OfflineConfig,
    Run,
    ControlGroup(&'static str),
    ControlAction(&'static str, &'static str),
    Deployment,
    Other,
}

impl OptionScope {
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
    mut scope: OptionScope,
) -> impl Iterator<Item = (usize, OptionScope, &'a str, usize)> {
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
                    scope = match token {
                        "start" | "status" | "stop" | "qr" if group == "mesh" => {
                            OptionScope::ControlAction(
                                group,
                                match token {
                                    "start" => "start",
                                    "status" => "status",
                                    "qr" => "qr",
                                    _ => "stop",
                                },
                            )
                        }
                        _ => OptionScope::Other,
                    };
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
        return Err(CliError::usage(format!(
            "参数 `{flag_name}` 的时长不能为空"
        )));
    }
    let split_idx = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (num_part, unit_part) = trimmed.split_at(split_idx);
    if num_part.is_empty() {
        return Err(CliError::usage(format!(
            "参数 `{flag_name}` 的时长 `{trimmed}` 缺少有效正整数"
        )));
    }
    let value: u64 = num_part
        .parse()
        .map_err(|_| CliError::usage(format!("参数 `{flag_name}` 的时长数值 `{num_part}` 溢出")))?;
    if value == 0 {
        return Err(CliError::usage(format!(
            "参数 `{flag_name}` 的时长必须大于 0"
        )));
    }
    let millis = match unit_part.trim() {
        "ms" => value,
        "" | "s" => value
            .checked_mul(1000)
            .ok_or_else(|| CliError::usage(format!("参数 `{flag_name}` 时长溢出")))?,
        "m" => value
            .checked_mul(60_000)
            .ok_or_else(|| CliError::usage(format!("参数 `{flag_name}` 时长溢出")))?,
        other => {
            return Err(CliError::usage(format!(
                "参数 `{flag_name}` 不支持时长单位 `{other}`（支持 ms、s、m）"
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
                    return Err(CliError::usage(
                        "选项 `--help (-h)` 与 `--version (-V)` 不能同时指定",
                    ));
                }
                top_level_help = true;
                i += 1;
            }
            "-V" | "--version" => {
                if top_level_help {
                    return Err(CliError::usage(
                        "选项 `--help (-h)` 与 `--version (-V)` 不能同时指定",
                    ));
                }
                top_level_version = true;
                i += 1;
            }
            "--socket" => {
                let val = next_flag_value(args, &mut i, "--socket")?;
                if val.trim().is_empty() {
                    return Err(CliError::usage("`--socket` 路径不能为空"));
                }
                let resolved = resolve_authorized_path(Path::new(&val))?;
                global.socket = Some(resolved);
                i += 1;
            }
            "--config" => {
                let val = next_flag_value(args, &mut i, "--config")?;
                if val.trim().is_empty() {
                    return Err(CliError::usage("`--config` 路径不能为空"));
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
                    return Err(CliError::usage("`--socket` 路径不能为空"));
                }
                global.socket = Some(resolve_authorized_path(Path::new(val))?);
                i += 1;
            }
            _ if token.starts_with("--config=") => {
                let val = &token["--config=".len()..];
                if val.trim().is_empty() {
                    return Err(CliError::usage("`--config` 路径不能为空"));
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
                    "未知的全局选项 `{token}`（使用 `nodus --help` 查看帮助）"
                )));
            }
            _ => {
                if top_level_version {
                    return Err(CliError::usage(format!(
                        "`nodus --version` 不接受额外子命令或参数 `{token}`"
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
                    return Err(CliError::usage("`--socket` 路径不能为空"));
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
        return Err(CliError::usage(
            "选项 `--quiet (-q)` 与 `--verbose (-v)` 冲突，不能同时指定",
        ));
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
            Some(other) => {
                return Err(CliError::usage(format!(
                    "未知的帮助主题 `{other}`（使用 `nodus --help` 查看可用命令）"
                )));
            }
        };
        return Ok(ParsedInvocation {
            global,
            command: parse_help_subcommand(&filtered_sub_args, Some(topic))?,
        });
    }

    if top_level_version {
        if let Some(extra) = positional.first() {
            return Err(CliError::usage(format!(
                "`nodus --version` 不接受额外子命令或参数 `{extra}`"
            )));
        }
        return Ok(ParsedInvocation {
            global,
            command: Command::Version,
        });
    }

    let Some(subcmd) = positional.first() else {
        return Err(CliError::usage(
            "缺少子命令（使用 `nodus --help` 查看可用命令）",
        ));
    };

    if subcmd == "mesh"
        && global.config.is_some()
        && filtered_sub_args.iter().any(|arg| arg == "--profile")
    {
        return Err(CliError::usage("--config 与 --profile 不能同时指定"));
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
                        .map_err(|_| CliError::usage("--enabled 需要 true 或 false"))?,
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
                            "mesh init 仅接受唯一的 --profile、--name、--bind",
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
                    _ => return Err(CliError::usage("mesh qr 只接受 --input 与 --output")),
                }
                i += 1;
            }
            Command::JoinQr {
                input: input.ok_or_else(|| CliError::usage("缺少 --input"))?,
                output: output.ok_or_else(|| CliError::usage("缺少 --output"))?,
            }
        }
        "stop" | "status" | "mesh" | "logs" | "diag" => {
            if let Some(action) =
                control::parse_with_config(subcmd, &filtered_sub_args, global.config.as_deref())?
            {
                Command::Control(action)
            } else {
                return Err(CliError::usage("未知的 Mesh 部署控制命令"));
            }
        }
        other => {
            return Err(CliError::usage(format!(
                "未知的子命令 `{other}`（使用 `nodus --help` 查看可用命令）"
            )));
        }
    };

    Ok(ParsedInvocation { global, command })
}

fn flag_value<'a>(args: &'a [String], index: usize, flag: &str) -> Result<&'a String, CliError> {
    args.get(index + 1)
        .filter(|value| value.as_str() != "--")
        .ok_or_else(|| CliError::usage(format!("选项 `{flag}` 缺少参数值")))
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
            other => {
                return Err(CliError::usage(format!(
                    "帮助命令收到未知主题或多余参数 `{other}`（可选主题：`version`、`config`）"
                )));
            }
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
            "`nodus version` 不接受额外参数 `{arg}`"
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
            "`nodus config` 缺少子命令（可用子命令：`path`、`init`、`check`、`summary`、`current`、`apply`、`reload`；使用 `nodus config --help` 查看帮助）",
        ));
    };

    let (action, start_idx, mut terminated) = if first == "--" {
        let Some(act) = args.get(1) else {
            return Err(CliError::usage(
                "`nodus config` 缺少子命令（可用子命令：`path`、`init`、`check`、`summary`、`current`、`apply`、`reload`；使用 `nodus config --help` 查看帮助）",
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
                        "config path [--service <UNIT>]，不能同时指定 --config 与 --service",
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
                            "`nodus config {action}` 多余的位置参数 `{token}`"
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
                            return Err(CliError::usage("不能重复指定配置文件路径"));
                        }
                        file_arg = Some(resolve_authorized_path(Path::new(&val))?);
                        i += 1;
                    }
                    _ if token.starts_with("--config=") => {
                        let val = &token["--config=".len()..];
                        if file_arg.is_some() {
                            return Err(CliError::usage("不能重复指定配置文件路径"));
                        }
                        file_arg = Some(resolve_authorized_path(Path::new(val))?);
                        i += 1;
                    }
                    _ if token.starts_with('-') => {
                        return Err(CliError::usage(format!(
                            "`nodus config {action}` 未知选项 `{token}`"
                        )));
                    }
                    _ => {
                        if file_arg.is_some() {
                            return Err(CliError::usage(format!(
                                "`nodus config {action}` 多余的位置参数 `{token}`"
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
                        "全局 `--config` 与子命令位置参数指定了不同的配置文件路径，存在冲突",
                    ));
                }
                (None, None) if crate::config_home::installed() => {
                    crate::config_home::default_path()?
                }
                (None, None) => {
                    return Err(CliError::usage(format!(
                        "`nodus config {action}` 缺少必填的 `<FILE>`（或 `--config <FILE>`）参数"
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
            "config init 不接受额外参数，请使用全局 --config 指定路径",
        )),
        "apply" | "reload" | "current" => control::parse("config", args)?
            .map(Command::Control)
            .ok_or_else(|| CliError::usage("无效的控制配置命令")),
        other => Err(CliError::usage(format!(
            "`nodus config` 未知子命令 `{other}`（可用子命令：`path`、`init`、`check`、`summary`）"
        ))),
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
            return Err(CliError::usage(format!("`nodus run` 未知参数 `{token}`")));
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
                    return Err(CliError::usage("不能指定多个冲突的 `--config` 路径"));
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
                    return Err(CliError::usage("不能指定多个冲突的 `--config` 路径"));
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
                return Err(CliError::usage(format!("`nodus run` 未知参数 `{other}`")));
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
                let err =
                    CliError::usage(format!("第 {} 个命令行参数不是有效的 UTF-8 编码", idx + 1));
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
                        .ok_or_else(|| CliError::usage("--duration 超出时钟范围"))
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
                        CliError::protocol_incompatible("logs-follow", "Core未返回日志通道状态")
                    })?;
                let count = outcome.data["log_batch"]["records"]
                    .as_array()
                    .ok_or_else(|| {
                        CliError::protocol_incompatible("logs-follow", "Core未返回事件数组")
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
                .map_err(|_| CliError::usage("获取凭据超时无法表示"))?;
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
                        "已创建配置"
                    } else {
                        "已保留配置"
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
                    "运行实例的内存预算与请求不一致",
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
            "配置校验通过 ({}): {}\n  模式: {:?} | 监听端口: {} | 节点数: {} | 规则数: {} | 规则集: {} | DNS: {}\n",
            report.kind.as_str(),
            report.path,
            s.mode,
            s.port,
            s.node_count,
            s.rule_count,
            s.rule_provider_count,
            if s.dns_enabled { "启用" } else { "关闭" }
        )
    } else {
        format!("配置校验通过 ({}): {}\n", report.kind.as_str(), report.path)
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
            "配置摘要: {}\n\
             ----------------------------------------\n\
             路由模式:           {:?}\n\
             混合监听端口:       {}\n\
             系统代理:           {} (端口 {})\n\
             局域网共享:         {} (端口 {})\n\
             出站节点数:         {}\n\
             内联规则数:         {}\n\
             远程规则集数:       {}\n\
             内置 DNS:           {} (超时 {}s)\n\
             GeoIP 数据库:       {}\n\
             TUN 接管意图:       {} (DNS 劫持 {})\n",
            report.path,
            s.mode,
            s.port,
            if s.system_proxy_enabled {
                "启用"
            } else {
                "关闭"
            },
            s.system_proxy_port,
            if s.lan_share_enabled {
                "启用"
            } else {
                "关闭"
            },
            s.lan_share_port,
            s.node_count,
            s.rule_count,
            s.rule_provider_count,
            if s.dns_enabled { "启用" } else { "关闭" },
            s.dns_timeout_seconds,
            if s.geoip_enabled { "启用" } else { "关闭" },
            if s.tun_requested { "启用" } else { "关闭" },
            if s.tun_dns_hijack_enabled {
                "启用"
            } else {
                "关闭"
            },
        );
        if let Some(warn) = &s.rewrite_warning {
            out.push_str(&format!("复写提示:           {warn:?}\n"));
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
            "用法：nodus tailnet install --instance ID --kind tailscale|headscale [--login-server HTTPS] [--tailscale-bin FILE --tailscaled-bin FILE] [--port N]\nnodus tailnet status|start|stop|down|uninstall --instance ID\nnodus tailnet up --instance ID [--auth-key-file FILE]\n需要 root、systemd 和官方同版本 tailscale/tailscaled。各实例使用独立 userspace 网络栈、账号、Socket 与状态；安装不代表已登录。Headscale 可先部署，登录前须安装配置控制服务器。卸载保留身份。\n"
        }
        HelpTopic::Invite => {
            "用法：nodus invite create --id ID --node-id N --ipv4 IP --ipv6 IP --endpoint IP:PORT --expires-in SECONDS --output FILE [--rendezvous IP:PORT] [--listen IP:PORT] [--qr-output SVG]\nnodus invite export --id ID --output FILE [--qr-output SVG] [--rendezvous IP:PORT]\nnodus invite revoke --id ID\n管理已部署的 nodus-coordinator；root 自动以专用账号操作。输出父目录必须为该账号所有的私有目录。--database 和 --coordinator 可指定既有部署路径。登记密钥只写私有配置与二维码，不输出凭据。已绑定配置仅属于原节点。\n"
        }
        HelpTopic::JoinQr => {
            "用法：nodus mesh qr --input PRIVATE_JSON --output PRIVATE_SVG [--json]\n离线读取 App 入网 JSON 或 Core 启动部署 JSON，生成可扫描二维码。输入由调用账号所有且权限为 0600；输出位于该账号的私有目录，不覆盖已有文件。二维码可能包含登记凭据；不包含节点私钥。它不表示节点已入网，也不会跳过 HTTPS 证书验证。\n"
        }
        HelpTopic::Root => {
            "Nodus CLI (nodus) — Linux Mesh 节点部署\n\
             \n\
             用法:\n\
               nodus [全局选项] <子命令> [子命令选项] [参数]\n\
             \n\
             当前可用子命令:\n\
               config check [FILE] [--kind <main|mesh>]\n\
                                 [离线] 严格校验配置文件语法与语义，定位行列号与错误码\n\
               config summary [FILE] [--kind <main|mesh>]\n\
                                 [离线] 输出无凭据只读配置摘要（节点数、规则数、监听端口、DNS 等）\n\
               run [--config <FILE>] [--memory-budget <SIZE>] 启动用户态实例\n\
               status | stop     [本地 IPC] 查看状态或停止实例\n\
               config path [--service <UNIT>] 查看服务下次启动使用的主配置路径\n\
               config init       [离线] 创建默认主配置，保留现有文件\n\
               config current | reload | apply <FILE> [本地 IPC] 管理活动配置\n\
               mesh autostart [--enabled true|false] [离线] 查询或设置设备自启，下次启动服务生效\n\
               mesh inspect [--profile <YAML>] [离线] 查看节点稳定标识与连接信息，不输出私钥\n\
               mesh init [--profile <YAML>] [--name <local>] [--bind <0.0.0.0>] [离线] 为服务主配置初始化私有身份，或创建指定的独立配置\n\
               mesh remote-set [--profile <YAML>] --name <NAME> --public-key <KEY> --domain <HOST> [--port <443>]   离线配置远程 WSS 节点\n\
               mesh tunnel-set [--profile <YAML>] --name <NAME> --hostname <HOST> --token-file <FILE>   离线配置本地内建 Tunnel\n\
               mesh tunnel-fetch [--profile <YAML>] --name <NAME> --hostname <HOST> --account-id <ID> --tunnel-id <UUID> --api-token-file <FILE>   Core 自动获取并保存 Tunnel Token\n\
               mesh tunnel-disable [--profile <YAML>] --name <NAME>   离线移除本地 Tunnel 配置\n\
               mesh start [--profile <YAML>] [--name <NAME>] [--bind <IP>] [本地 IPC] 启动节点；返回当前运行句柄\n\
               mesh status | stop --network <HANDLE> [本地 IPC] 查询或停用节点；保留配置\n\
               mesh handshake --network <HANDLE> --public-key <KEY> [本地 IPC] 提交 Core 握手；完成状态另查\n\
               mesh peer --network <HANDLE> --public-key <KEY> [--endpoint <IP:PORT>] --allow <true|false> 显式授权\n\
               tailnet install/status/up/down/start/stop/uninstall --instance <ID> 官方节点部署\n\
               invite create/export/revoke             节点入网邀请\n\
               mesh qr --input <FILE> --output <SVG>   导出私有入网二维码\n\
               logs status | enable|disable|read --channel diagnostic|access\n\
               logs follow --channel diagnostic|access [--interval 500ms] [--duration 10s]\n\
               diag export <FILE>       [本地 IPC]\n\
               version           [离线] 查看 CLI 版本、锁定 Core 版本、构建指纹与平台能力矩阵\n\
               help [version|config|tailnet|invite|qr] [离线] 显示帮助信息\n\
             \n\
             全局选项:\n\
               --config <FILE>           指定配置文件路径（适用于离线 config check/summary 及守护启动）\n\
               --socket <PATH>           指定本地控制 Unix Domain Socket 路径（适用于在线 IPC 命令；显式无效时直接报错）\n\
               --memory-budget <SIZE>    显式设置 Core 根内存预算（如 64M、256M；默认不设上限，启动与离线校验可选，status 时核对运行值）\n\
               --timeout <DURATION>      本地 IPC 控制请求超时（默认 10s，支持 ms/s/m）\n\
               --json                    以稳定机器可读 UTF-8 JSON 格式输出结果或错误\n\
               -q, --quiet               仅输出必要结果或错误（与 --verbose 互斥）\n\
               -v, --verbose             输出附加阶段与诊断摘要，绝不输出密钥（与 --quiet 互斥）\n\
               -h, --help [version|config|tailnet|invite|qr] 显示全局或指定主题的帮助信息\n\
               -V, --version             显示版本信息（顶层选项）\n\
             \n\
             退出码契约:\n\
               0  成功                   4  守护进程未运行或本地 IPC 不可达\n\
               1  Core 业务/运行错误     5  权限不足或密钥文件权限过宽 (非 0600)\n\
               2  命令行参数或用法错误   6  超时或操作被取消\n\
               3  配置文件校验失败       7  当前阶段或平台不支持该能力 (Unsupported)\n\
                                         8  操作可能已提交但确认丢失 (UnconfirmedOutcome)\n"
        }
        HelpTopic::Version => {
            "用法: nodus version [--json] [-q|--quiet]\n\
             \n\
             说明:\n\
               [离线] 输出 Nodus-CLI 版本、锁定的 Nodus-Core 版本、ABI 版本、构建指纹与当前阶段能力矩阵。\n"
        }
        HelpTopic::Config => {
            "用法:\n\
               nodus config path [--service <UNIT>]\n\
               nodus [--config <FILE>] config init\n\
               nodus config check [FILE] [--kind <main|mesh>] [--memory-budget <SIZE>] [--json]\n\
               nodus config current | reload | apply <FILE> [--expected-revision <N>]\n\
               nodus config summary [FILE] [--kind <main|mesh>] [--memory-budget <SIZE>] [--json]\n\
             \n\
             说明:\n\
               path     安装版读取 systemd 生效的 ExecStart --config；当前实例实际路径用 config current 查看。\n\
               check/summary  安装版省略文件时采用服务路径；其他环境须提供文件。\n\
               check    [离线] 调用 Core 严格解析并校验配置；失败返回退出码 3 及精确字段、行列号与 Core 六位错误码。\n\
               summary  [离线] 调用 Core 校验配置并输出只读无凭据摘要（路由模式、端口、节点数、规则数、DNS 状态）。\n"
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
            return Err(CliError::usage("配置命令包含未知或重复选项"));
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
            .ok_or_else(|| CliError::usage(format!("缺少 {flag}")))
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
                        .map_err(|_| CliError::usage("--port 必须为有效端口"))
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
