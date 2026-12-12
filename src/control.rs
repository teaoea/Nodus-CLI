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
            _ => Err(CliError::usage(
                "Use diagnostic or access for the log channel",
            )),
        }
    }
    pub(crate) fn core(self) -> &'static str {
        match self {
            Self::Diagnostic => "mesh_diagnostic",
            Self::Access => "mesh_access",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteAccessService {
    Ssh,
    RemoteDesktop,
}
impl RemoteAccessService {
    pub(crate) fn parse(value: &str) -> Result<Self, CliError> {
        match value {
            "ssh" => Ok(Self::Ssh),
            "remote_desktop" | "remote-desktop" => Ok(Self::RemoteDesktop),
            _ => Err(CliError::usage("Use ssh or remote_desktop for --service")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteDesktopProtocol {
    Rdp,
    Vnc,
}
impl RemoteDesktopProtocol {
    pub(crate) fn parse(value: &str) -> Result<Self, CliError> {
        match value {
            "rdp" => Ok(Self::Rdp),
            "vnc" => Ok(Self::Vnc),
            _ => Err(CliError::usage("Use rdp or vnc for --protocol")),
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
    MeshConnect {
        profile: MeshSource,
        name: String,
    },
    MeshStart {
        profile: MeshSource,
        name: String,
        bind: Option<String>,
    },
    MeshHandshake {
        network_id: String,
        public_key: String,
    },
    MeshAdministrators {
        network_id: String,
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
    MeshAccessStatus {
        network_id: String,
    },
    MeshAccessSet {
        network_id: String,
        service: RemoteAccessService,
        enabled: bool,
        target: Option<std::net::SocketAddr>,
        desktop_protocol: Option<RemoteDesktopProtocol>,
        allow_peer_keys: Vec<String>,
    },
    MeshGuestGrant {
        network_id: String,
        service: RemoteAccessService,
        ttl_minutes: u64,
        output: PathBuf,
    },
    MeshGuestRenew {
        network_id: String,
        service: RemoteAccessService,
        fingerprint: String,
        extend_minutes: u64,
    },
    MeshGuestRevoke {
        network_id: String,
        service: RemoteAccessService,
        fingerprint: Option<String>,
    },
    MeshAccessQuery {
        network_id: String,
        public_key: String,
        timeout_ms: u64,
    },
    MeshForwardStart {
        network_id: String,
        public_key: String,
        service: RemoteAccessService,
        bind: std::net::SocketAddr,
        access_key_file: Option<PathBuf>,
    },
    MeshForwardStop {
        network_id: String,
        forward_id: u64,
    },
    MeshForwards {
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

// 串行 Core 通道限时 30 秒，单次业务查询须给后续控制及 IPC 回执留出时间。
pub(crate) fn validate_query(ms: u64, ipc: Option<std::time::Duration>) -> Result<(), CliError> {
    if !(1..=5000).contains(&ms)
        || ipc.is_some_and(|d| d < std::time::Duration::from_millis(ms + 2000))
    {
        return Err(CliError::usage(
            "--timeout-ms must be between 1 and 5000. Allow at least 2 extra seconds for IPC.",
        ));
    }
    Ok(())
}

impl Action {
    pub(crate) fn mutates(&self) -> bool {
        matches!(
            self,
            Self::Stop
                | Self::ConfigApply { .. }
                | Self::ConfigReload
                | Self::MeshConnect { .. }
                | Self::MeshStart { .. }
                | Self::MeshStop { .. }
                | Self::MeshPeer { .. }
                | Self::MeshHandshake { .. }
                | Self::MeshAccessSet { .. }
                | Self::MeshGuestGrant { .. }
                | Self::MeshGuestRenew { .. }
                | Self::MeshGuestRevoke { .. }
                | Self::MeshForwardStart { .. }
                | Self::MeshForwardStop { .. }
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
                "status"
                    | "stop"
                    | "peer"
                    | "handshake"
                    | "admins"
                    | "access-status"
                    | "access-set"
                    | "guest-grant"
                    | "guest-renew"
                    | "guest-revoke"
                    | "access-query"
                    | "forward-start"
                    | "forward-stop"
                    | "forwards",
                "--network"
            )
            | (
                "mesh",
                "access-set",
                "--service" | "--enabled" | "--target" | "--protocol" | "--allow-peer"
            )
            | (
                "mesh",
                "guest-grant",
                "--service" | "--ttl-minutes" | "--output"
            )
            | (
                "mesh",
                "guest-renew",
                "--service" | "--fingerprint" | "--extend-minutes"
            )
            | ("mesh", "guest-revoke", "--service" | "--fingerprint")
            | ("mesh", "access-query", "--public-key" | "--timeout-ms")
            | (
                "mesh",
                "forward-start",
                "--public-key" | "--service" | "--bind" | "--access-key-file"
            )
            | ("mesh", "forward-stop", "--id")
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
            | ("mesh", "connect", "--profile" | "--name")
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
        ("status" | "stop", Some(_)) => {
            return Err(CliError::usage(
                "This command takes no positional arguments",
            ));
        }
        ("status", None) => Action::Status,
        ("stop", None) => Action::Stop,
        ("config", Some("current")) => Action::ConfigCurrent,
        ("config", Some("reload")) => Action::ConfigReload,
        ("config", Some("apply")) => Action::ConfigApply {
            path: crate::security::resolve_authorized_path(&PathBuf::from(
                parser.required("configuration file")?,
            ))?,
            expected_revision: parser.number("--expected-revision")?,
        },
        ("mesh", Some(action @ ("start" | "connect"))) => {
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
                if action == "start" && bind.is_none()
                    && let Some(value) = parser.flag("--bind")?
                {
                    bind = Some(value.to_owned());
                    continue;
                }
                break;
            }
            let profile = MeshSource::resolve(profile, config)?;
            if action == "connect" {
                Action::MeshConnect {
                    profile,
                    name: name.ok_or_else(|| CliError::usage("Missing --name"))?,
                }
            } else {
                Action::MeshStart {
                    profile,
                    name: name.unwrap_or_else(|| "local".into()),
                    bind,
                }
            }
        }
        (
            "mesh",
            Some(
                action @ ("status" | "stop" | "peer" | "handshake" | "admins" | "access-status"
                | "access-set" | "guest-grant" | "guest-renew" | "guest-revoke"
                | "access-query" | "forward-start" | "forward-stop" | "forwards"),
            ),
        ) => {
            let network_id = parser
                .flag("--network")?
                .ok_or_else(|| {
                    CliError::usage("Missing --network. Use the current handle returned by Core.")
                })?
                .to_owned();
            match action {
                "admins" => Action::MeshAdministrators { network_id },
                "handshake" => Action::MeshHandshake {
                    network_id,
                    public_key: parser
                        .flag("--public-key")?
                        .ok_or_else(|| CliError::usage("Missing --public-key"))?
                        .to_owned(),
                },
                "status" => Action::MeshStatus { network_id },
                "stop" => Action::MeshStop { network_id },
                "access-status" => Action::MeshAccessStatus { network_id },
                "forwards" => Action::MeshForwards { network_id },
                "access-set" => {
                    let mut service = None;
                    let mut enabled = None;
                    let mut target = None;
                    let mut desktop_protocol = None;
                    let mut allow_peer_keys = Vec::new();
                    while !parser.args.is_empty() {
                        if let Some(v) = parser.flag("--service")? {
                            if service.is_some() {
                                return Err(CliError::usage("Duplicate --service"));
                            }
                            service = Some(RemoteAccessService::parse(v)?);
                        } else if let Some(v) = parser.flag("--enabled")? {
                            if enabled.is_some() {
                                return Err(CliError::usage("Duplicate --enabled"));
                            }
                            enabled = Some(v.parse().map_err(|_| {
                                CliError::usage("--enabled requires true or false")
                            })?);
                        } else if let Some(v) = parser.flag("--target")? {
                            if target.is_some() {
                                return Err(CliError::usage("Duplicate --target"));
                            }
                            target = Some(
                                v.parse()
                                    .map_err(|_| CliError::usage("--target requires IP:PORT"))?,
                            );
                        } else if let Some(v) = parser.flag("--protocol")? {
                            if desktop_protocol.is_some() {
                                return Err(CliError::usage("Duplicate --protocol"));
                            }
                            desktop_protocol = Some(RemoteDesktopProtocol::parse(v)?);
                        } else if let Some(v) = parser.flag("--allow-peer")? {
                            allow_peer_keys.push(v.to_owned());
                        } else {
                            break;
                        }
                    }
                    Action::MeshAccessSet {
                        network_id,
                        service: service.ok_or_else(|| {
                            CliError::usage("Missing --service ssh|remote_desktop")
                        })?,
                        enabled: enabled
                            .ok_or_else(|| CliError::usage("Missing --enabled true|false"))?,
                        target,
                        desktop_protocol,
                        allow_peer_keys,
                    }
                }
                "guest-grant" => {
                    let service =
                        RemoteAccessService::parse(parser.flag("--service")?.ok_or_else(
                            || CliError::usage("Missing --service ssh|remote_desktop"),
                        )?)?;
                    let ttl_minutes = parser
                        .number::<u64>("--ttl-minutes")?
                        .ok_or_else(|| CliError::usage("Missing --ttl-minutes"))?;
                    if ttl_minutes == 0 {
                        return Err(CliError::usage("--ttl-minutes must be a positive integer"));
                    }
                    Action::MeshGuestGrant {
                        network_id,
                        service,
                        ttl_minutes,
                        output: crate::security::resolve_authorized_path(std::path::Path::new(
                            parser.flag("--output")?.ok_or_else(|| {
                                CliError::usage("Specify a private output file with --output")
                            })?,
                        ))?,
                    }
                }
                "guest-renew" => {
                    let service =
                        RemoteAccessService::parse(parser.flag("--service")?.ok_or_else(
                            || CliError::usage("Missing --service ssh|remote_desktop"),
                        )?)?;
                    let fingerprint = parser
                        .flag("--fingerprint")?
                        .ok_or_else(|| CliError::usage("Missing --fingerprint"))?
                        .to_owned();
                    let extend_minutes = parser
                        .number::<u64>("--extend-minutes")?
                        .ok_or_else(|| CliError::usage("Missing --extend-minutes"))?;
                    if extend_minutes == 0 {
                        return Err(CliError::usage(
                            "--extend-minutes must be a positive integer",
                        ));
                    }
                    Action::MeshGuestRenew {
                        network_id,
                        service,
                        fingerprint,
                        extend_minutes,
                    }
                }
                "guest-revoke" => {
                    let service =
                        RemoteAccessService::parse(parser.flag("--service")?.ok_or_else(
                            || CliError::usage("Missing --service ssh|remote_desktop"),
                        )?)?;
                    let fingerprint = parser.flag("--fingerprint")?.map(str::to_owned);
                    Action::MeshGuestRevoke {
                        network_id,
                        service,
                        fingerprint,
                    }
                }
                "access-query" => {
                    let public_key = parser
                        .flag("--public-key")?
                        .ok_or_else(|| CliError::usage("Missing --public-key"))?
                        .to_owned();
                    let timeout_ms = parser.number::<u64>("--timeout-ms")?.unwrap_or(3_000);
                    validate_query(timeout_ms, None)?;
                    Action::MeshAccessQuery {
                        network_id,
                        public_key,
                        timeout_ms,
                    }
                }
                "forward-start" => {
                    let mut public_key = None;
                    let mut service = None;
                    let mut bind = None;
                    let mut access_key_file = None;
                    while !parser.args.is_empty() {
                        if let Some(v) = parser.flag("--public-key")? {
                            if public_key.is_some() {
                                return Err(CliError::usage("Duplicate --public-key"));
                            }
                            public_key = Some(v.to_owned());
                        } else if let Some(v) = parser.flag("--service")? {
                            if service.is_some() {
                                return Err(CliError::usage("Duplicate --service"));
                            }
                            service = Some(RemoteAccessService::parse(v)?);
                        } else if let Some(v) = parser.flag("--bind")? {
                            if bind.is_some() {
                                return Err(CliError::usage("Duplicate --bind"));
                            }
                            let addr: std::net::SocketAddr = v.parse().map_err(|_| {
                                CliError::usage("--bind requires a loopback IP:PORT")
                            })?;
                            if !addr.ip().is_loopback() {
                                return Err(CliError::usage(
                                    "--bind accepts only loopback addresses (127.0.0.1 or ::1)",
                                ));
                            }
                            bind = Some(addr);
                        } else if let Some(v) = parser.flag("--access-key-file")? {
                            if access_key_file.is_some() {
                                return Err(CliError::usage("Duplicate --access-key-file"));
                            }
                            access_key_file =
                                Some(crate::security::resolve_authorized_path(&PathBuf::from(v))?);
                        } else {
                            break;
                        }
                    }
                    Action::MeshForwardStart {
                        network_id,
                        public_key: public_key
                            .ok_or_else(|| CliError::usage("Missing --public-key"))?,
                        service: service.ok_or_else(|| {
                            CliError::usage("Missing --service ssh|remote_desktop")
                        })?,
                        bind: bind
                            .ok_or_else(|| CliError::usage("Missing --bind 127.0.0.1:PORT"))?,
                        access_key_file,
                    }
                }
                "forward-stop" => Action::MeshForwardStop {
                    network_id,
                    forward_id: parser
                        .number::<u64>("--id")?
                        .ok_or_else(|| CliError::usage("Missing --id"))?,
                },
                _ => Action::MeshPeer {
                    network_id,
                    public_key: parser
                        .flag("--public-key")?
                        .ok_or_else(|| CliError::usage("Missing --public-key"))?
                        .to_owned(),
                    endpoint: parser
                        .flag("--endpoint")?
                        .map(|v| {
                            v.parse()
                                .map_err(|_| CliError::usage("--endpoint requires IP:PORT"))
                        })
                        .transpose()?,
                    allow: parser
                        .flag("--allow")?
                        .ok_or_else(|| CliError::usage("Missing --allow true|false"))?
                        .parse()
                        .map_err(|_| CliError::usage("--allow requires true or false"))?,
                },
            }
        }
        ("logs", Some("status")) => Action::LogsStatus,
        ("logs", Some(action @ ("enable" | "disable" | "read"))) => {
            let channel = MeshLogChannel::parse(
                parser
                    .flag("--channel")?
                    .ok_or_else(|| CliError::usage("Missing --channel diagnostic|access"))?,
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
                parser.required("output path")?,
            ))?,
        },
        _ => return Ok(None),
    };
    if parser.args.first().is_some_and(|arg| arg == "--") && parser.options {
        parser.args = &parser.args[1..];
    }
    if !parser.args.is_empty() {
        return Err(CliError::usage(
            "Unknown option or extra argument for control command",
        ));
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
                return Err(CliError::usage("Duplicate --channel"));
            }
            channel = Some(MeshLogChannel::parse(value)?);
        } else if let Some(value) = p.flag("--interval")? {
            if interval.is_some() {
                return Err(CliError::usage("Duplicate --interval"));
            }
            interval = Some(value.to_owned());
        } else if let Some(value) = p.flag("--duration")? {
            if duration.is_some() {
                return Err(CliError::usage("Duplicate --duration"));
            }
            duration = Some(value.to_owned());
        } else {
            return Err(CliError::usage(
                "logs follow accepts only --channel, --interval and --duration",
            ));
        }
    }
    Ok((
        channel.ok_or_else(|| CliError::usage("Missing --channel"))?,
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
            .ok_or_else(|| CliError::usage(format!("Missing {name}")))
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
                .ok_or_else(|| CliError::usage(format!("Missing value for {expected}")))?;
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
                    .map_err(|_| CliError::usage(format!("Invalid {flag}")))
            })
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn connect_requires_a_target_and_never_accepts_a_bind_or_secret() {
        let config = std::path::Path::new("/tmp/config.yaml");
        let parse_target = |args: &[&str]| parse_with_config("mesh", &vec_s(args), Some(config));
        assert_eq!(
            parse_target(&["connect", "--name", "NAS"]).unwrap(),
            Some(Action::MeshConnect {
                name: "NAS".into(),
                profile: MeshSource::Device(config.to_owned()),
            })
        );
        assert!(parse_target(&["connect"]).is_err());
        for flag in ["--bind", "--private-key", "--credential", "--name"] {
            assert!(parse_target(&["connect", "--name", "NAS", flag, "extra"]).is_err());
        }
    }

    #[test]
    fn parse_remote_access_and_guest_commands() {
        let set = parse(
            "mesh",
            &vec_s(&[
                "access-set",
                "--network",
                "nodus-1",
                "--service",
                "remote_desktop",
                "--enabled",
                "true",
                "--target",
                "127.0.0.1:5900",
                "--protocol",
                "vnc",
                "--allow-peer",
                "peer-a",
                "--allow-peer",
                "peer-b",
            ]),
        )
        .unwrap();
        assert_eq!(
            set,
            Some(Action::MeshAccessSet {
                network_id: "nodus-1".into(),
                service: RemoteAccessService::RemoteDesktop,
                enabled: true,
                target: Some("127.0.0.1:5900".parse().unwrap()),
                desktop_protocol: Some(RemoteDesktopProtocol::Vnc),
                allow_peer_keys: vec!["peer-a".into(), "peer-b".into()],
            })
        );

        let grant = parse(
            "mesh",
            &vec_s(&[
                "guest-grant",
                "--network",
                "nodus-1",
                "--service",
                "ssh",
                "--ttl-minutes",
                "60",
                "--output",
                "/tmp/test-guest",
            ]),
        )
        .unwrap();
        assert_eq!(
            grant,
            Some(Action::MeshGuestGrant {
                network_id: "nodus-1".into(),
                service: RemoteAccessService::Ssh,
                ttl_minutes: 60,
                output: "/tmp/test-guest".into(),
            })
        );
        assert!(
            parse(
                "mesh",
                &vec_s(&[
                    "guest-grant",
                    "--network",
                    "nodus-1",
                    "--service",
                    "ssh",
                    "--ttl-minutes",
                    "0",
                ]),
            )
            .is_err()
        );

        let revoke = parse(
            "mesh",
            &vec_s(&[
                "guest-revoke",
                "--network",
                "nodus-1",
                "--service",
                "ssh",
                "--fingerprint",
                "0123456789abcdef",
            ]),
        )
        .unwrap();
        assert_eq!(
            revoke,
            Some(Action::MeshGuestRevoke {
                network_id: "nodus-1".into(),
                service: RemoteAccessService::Ssh,
                fingerprint: Some("0123456789abcdef".into()),
            })
        );

        assert!(
            parse(
                "mesh",
                &vec_s(&[
                    "forward-start",
                    "--network",
                    "nodus-1",
                    "--public-key",
                    "peer-a",
                    "--service",
                    "ssh",
                    "--bind",
                    "0.0.0.0:2222",
                ]),
            )
            .is_err()
        );
        let fwd = parse(
            "mesh",
            &vec_s(&[
                "forward-start",
                "--network",
                "nodus-1",
                "--public-key",
                "peer-a",
                "--service",
                "ssh",
                "--bind",
                "127.0.0.1:2222",
            ]),
        )
        .unwrap();
        assert_eq!(
            fwd,
            Some(Action::MeshForwardStart {
                network_id: "nodus-1".into(),
                public_key: "peer-a".into(),
                service: RemoteAccessService::Ssh,
                bind: "127.0.0.1:2222".parse().unwrap(),
                access_key_file: None,
            })
        );
    }
}
