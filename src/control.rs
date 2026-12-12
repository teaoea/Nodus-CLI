//! 本地控制操作及命令行语法。IPC 只接受此处定义的宿主意图。
use crate::output::CliError;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeshLogChannel {
    Diagnostic,
    Access,
}
impl MeshLogChannel {
    pub(crate) fn parse(value: &str) -> Result<Self, CliError> {
        match value {
            "diagnostic" => Ok(Self::Diagnostic),
            "access" => Ok(Self::Access),
            _ => Err(CliError::usage("日志通道只接受 diagnostic 或 access")),
        }
    }
    pub(crate) fn core(self) -> &'static str {
        match self {
            Self::Diagnostic => "mesh_diagnostic",
            Self::Access => "mesh_access",
        }
    }
}

/// 显式文件和设备表即使路径相同也代表不同操作，控制请求必须保留来源。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeshSource {
    File(PathBuf),
    Device(PathBuf),
}

impl MeshSource {
    pub(crate) fn resolve(
        profile: Option<PathBuf>,
        config: Option<&std::path::Path>,
    ) -> Result<Self, CliError> {
        match profile {
            Some(path) => Ok(Self::File(path)),
            None => Ok(Self::Device(
                config.map_or_else(crate::config_home::default_path, |path| Ok(path.to_owned()))?,
            )),
        }
    }

    pub(crate) fn path(&self) -> &std::path::Path {
        match self {
            Self::Device(path) | Self::File(path) => path,
        }
    }

    pub(crate) fn device(&self) -> bool {
        matches!(self, Self::Device(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Status,
    Stop,
    ConfigCurrent,
    ConfigApply {
        path: PathBuf,
        expected_revision: Option<u64>,
    },
    ConfigReload,
    MeshStart {
        profile: MeshSource,
        name: String,
        bind: Option<String>,
    },
    MeshHandshake {
        network_id: String,
        public_key: String,
    },
    MeshPeer {
        network_id: String,
        public_key: String,
        endpoint: Option<std::net::SocketAddr>,
        allow: bool,
    },
    MeshStatus {
        network_id: String,
    },
    MeshStop {
        network_id: String,
    },
    LogsStatus,
    LogsConfigure {
        channel: MeshLogChannel,
        enabled: bool,
    },
    LogsRead {
        channel: MeshLogChannel,
    },
    DiagExport {
        path: PathBuf,
    },
}

impl Action {
    pub(crate) fn mutates(&self) -> bool {
        matches!(
            self,
            Self::Stop
                | Self::ConfigApply { .. }
                | Self::ConfigReload
                | Self::MeshStart { .. }
                | Self::MeshStop { .. }
                | Self::MeshPeer { .. }
                | Self::MeshHandshake { .. }
                | Self::LogsConfigure { .. }
                | Self::LogsRead { .. }
                | Self::DiagExport { .. }
        )
    }
}

pub(crate) fn takes_value(command: &str, action: &str, flag: &str) -> bool {
    matches!(
        (command, action, flag),
        ("config", "apply", "--expected-revision")
            | ("mesh", "qr", "--input" | "--output")
            | (
                "mesh",
                "status" | "stop" | "peer" | "handshake",
                "--network"
            )
            | (
                "mesh",
                "remote-set",
                "--profile" | "--name" | "--public-key" | "--domain" | "--port"
            )
            | (
                "mesh",
                "tunnel-set",
                "--profile" | "--name" | "--hostname" | "--token-file"
            )
            | (
                "mesh",
                "tunnel-fetch",
                "--profile"
                    | "--name"
                    | "--hostname"
                    | "--account-id"
                    | "--tunnel-id"
                    | "--api-token-file"
            )
            | ("mesh", "tunnel-disable", "--profile" | "--name")
            | ("mesh", "start", "--profile" | "--name" | "--bind")
            | ("mesh", "init", "--name" | "--bind" | "--profile")
            | ("mesh", "peer", "--public-key" | "--endpoint" | "--allow")
            | ("mesh", "handshake", "--public-key")
            | (
                "logs",
                "enable" | "disable" | "read" | "follow",
                "--channel"
            )
            | ("logs", "follow", "--interval" | "--duration")
    )
}

pub(crate) fn parse(command: &str, args: &[String]) -> Result<Option<Action>, CliError> {
    parse_with_config(command, args, None)
}

pub(crate) fn parse_with_config(
    command: &str,
    args: &[String],
    config: Option<&std::path::Path>,
) -> Result<Option<Action>, CliError> {
    let mut parser = Arguments {
        args,
        options: true,
    };
    let action = parser.positional();
    let action = match (command, action) {
        ("status" | "stop", Some(_)) => return Err(CliError::usage("该命令不接受位置参数")),
        ("status", None) => Action::Status,
        ("stop", None) => Action::Stop,
        ("config", Some("current")) => Action::ConfigCurrent,
        ("config", Some("reload")) => Action::ConfigReload,
        ("config", Some("apply")) => Action::ConfigApply {
            path: crate::security::resolve_authorized_path(&PathBuf::from(
                parser.required("配置文件")?,
            ))?,
            expected_revision: parser.number("--expected-revision")?,
        },
        ("mesh", Some("start")) => {
            let (mut profile, mut name, mut bind) = (None, None, None);
            loop {
                if profile.is_none()
                    && let Some(value) = parser.flag("--profile")?
                {
                    profile = Some(crate::security::resolve_authorized_path(
                        std::path::Path::new(value),
                    )?);
                    continue;
                }
                if name.is_none()
                    && let Some(value) = parser.flag("--name")?
                {
                    name = Some(value.to_owned());
                    continue;
                }
                if bind.is_none()
                    && let Some(value) = parser.flag("--bind")?
                {
                    bind = Some(value.to_owned());
                    continue;
                }
                break;
            }
            Action::MeshStart {
                profile: MeshSource::resolve(profile, config)?,
                name: name.unwrap_or_else(|| "local".into()),
                bind,
            }
        }
        ("mesh", Some(action @ ("status" | "stop" | "peer" | "handshake"))) => {
            let network_id = parser
                .flag("--network")?
                .ok_or_else(|| CliError::usage("缺少 --network（使用 Core 返回的当前运行句柄）"))?
                .to_owned();
            match action {
                "handshake" => Action::MeshHandshake {
                    network_id,
                    public_key: parser
                        .flag("--public-key")?
                        .ok_or_else(|| CliError::usage("缺少 --public-key"))?
                        .to_owned(),
                },
                "status" => Action::MeshStatus { network_id },
                "stop" => Action::MeshStop { network_id },
                _ => Action::MeshPeer {
                    network_id,
                    public_key: parser
                        .flag("--public-key")?
                        .ok_or_else(|| CliError::usage("缺少 --public-key"))?
                        .to_owned(),
                    endpoint: parser
                        .flag("--endpoint")?
                        .map(|v| {
                            v.parse()
                                .map_err(|_| CliError::usage("endpoint 必须为 IP:端口"))
                        })
                        .transpose()?,
                    allow: parser
                        .flag("--allow")?
                        .ok_or_else(|| CliError::usage("缺少 --allow true|false"))?
                        .parse()
                        .map_err(|_| CliError::usage("allow 必须为 true|false"))?,
                },
            }
        }
        ("logs", Some("status")) => Action::LogsStatus,
        ("logs", Some(action @ ("enable" | "disable" | "read"))) => {
            let channel = MeshLogChannel::parse(
                parser
                    .flag("--channel")?
                    .ok_or_else(|| CliError::usage("缺少 --channel diagnostic|access"))?,
            )?;
            if action == "read" {
                Action::LogsRead { channel }
            } else {
                Action::LogsConfigure {
                    channel,
                    enabled: action == "enable",
                }
            }
        }
        ("diag", Some("export")) => Action::DiagExport {
            path: crate::security::resolve_authorized_path(&PathBuf::from(
                parser.required("输出路径")?,
            ))?,
        },
        _ => return Ok(None),
    };
    if parser.args.first().is_some_and(|arg| arg == "--") && parser.options {
        parser.args = &parser.args[1..];
    }
    if !parser.args.is_empty() {
        return Err(CliError::usage("控制命令收到未知选项或多余参数"));
    }
    Ok(Some(action))
}

pub(crate) fn follow_options(
    args: &[String],
) -> Result<(MeshLogChannel, Option<String>, Option<String>), CliError> {
    let mut p = Arguments {
        args,
        options: true,
    };
    let mut channel = None;
    let mut interval = None;
    let mut duration = None;
    while !p.args.is_empty() {
        if let Some(value) = p.flag("--channel")? {
            if channel.is_some() {
                return Err(CliError::usage("--channel 重复"));
            }
            channel = Some(MeshLogChannel::parse(value)?);
        } else if let Some(value) = p.flag("--interval")? {
            if interval.is_some() {
                return Err(CliError::usage("--interval 重复"));
            }
            interval = Some(value.to_owned());
        } else if let Some(value) = p.flag("--duration")? {
            if duration.is_some() {
                return Err(CliError::usage("--duration 重复"));
            }
            duration = Some(value.to_owned());
        } else {
            return Err(CliError::usage(
                "logs follow 只接受 --channel、--interval、--duration",
            ));
        }
    }
    Ok((
        channel.ok_or_else(|| CliError::usage("缺少 --channel"))?,
        interval,
        duration,
    ))
}

struct Arguments<'a> {
    args: &'a [String],
    options: bool,
}

impl<'a> Arguments<'a> {
    fn positional(&mut self) -> Option<&'a str> {
        if self.options && self.args.first().is_some_and(|arg| arg == "--") {
            self.args = &self.args[1..];
            self.options = false;
        }
        let (head, rest) = self.args.split_first()?;
        if self.options && head.starts_with('-') {
            return None;
        }
        self.args = rest;
        Some(head)
    }

    fn required(&mut self, name: &str) -> Result<&'a str, CliError> {
        self.positional()
            .ok_or_else(|| CliError::usage(format!("缺少{name}")))
    }

    fn flag(&mut self, expected: &str) -> Result<Option<&'a str>, CliError> {
        let Some((head, rest)) = self.args.split_first() else {
            return Ok(None);
        };
        if !self.options {
            return Ok(None);
        }
        if head == expected {
            let (value, tail) = rest
                .split_first()
                .filter(|(value, _)| *value != "--")
                .ok_or_else(|| CliError::usage(format!("选项 {expected} 缺少值")))?;
            self.args = tail;
            return Ok(Some(value));
        }
        if let Some((flag, value)) = head.split_once('=')
            && flag == expected
        {
            self.args = rest;
            return Ok(Some(value));
        }
        Ok(None)
    }

    fn number<T: std::str::FromStr>(&mut self, flag: &str) -> Result<Option<T>, CliError> {
        self.flag(flag)?
            .map(|value| {
                value
                    .parse()
                    .map_err(|_| CliError::usage(format!("无效的 {flag}")))
            })
            .transpose()
    }
}
