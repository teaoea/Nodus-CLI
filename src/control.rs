//! 本地控制操作及命令行语法。IPC 只接受此处定义的宿主意图。
use crate::output::CliError;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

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
    MeshCreate {
        network_id: String,
    },
    MeshStatus {
        network_id: String,
    },
    MeshDown {
        network_id: String,
        purge_identity: bool,
    },
    LogsStatus,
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
                | Self::MeshCreate { .. }
                | Self::MeshDown { .. }
                | Self::DiagExport { .. }
        )
    }
}

pub(crate) fn takes_value(command: &str, action: &str, flag: &str) -> bool {
    matches!(
        (command, action, flag),
        ("config", "apply", "--expected-revision")
            | ("mesh", "qr", "--input" | "--output")
            | ("mesh", "create" | "status" | "down", "--network")
    )
}

pub(crate) fn parse(command: &str, args: &[String]) -> Result<Option<Action>, CliError> {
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
        ("mesh", Some(action @ ("create" | "status" | "down"))) => {
            let network_id = parser
                .flag("--network")?
                .ok_or_else(|| CliError::usage("Mesh 命令需要 `--network <ID>`"))?
                .to_owned();
            match action {
                "create" => Action::MeshCreate { network_id },
                "status" => Action::MeshStatus { network_id },
                _ => Action::MeshDown {
                    network_id,
                    purge_identity: parser.switch("--purge-identity"),
                },
            }
        }
        ("logs", Some("status")) => Action::LogsStatus,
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

struct Arguments<'a> {
    args: &'a [String],
    options: bool,
}

impl<'a> Arguments<'a> {
    fn switch(&mut self, name: &str) -> bool {
        if self.options && self.args.first().is_some_and(|arg| arg == name) {
            self.args = &self.args[1..];
            return true;
        }
        false
    }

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
