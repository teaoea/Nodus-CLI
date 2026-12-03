//! 部署管理只委派已有运行组件。子进程凭据不继承，正常输出转换为 CLI 的单个 JSON 回执。
use crate::output::CliError;
use serde_json::Value;
use std::{
    io::Write,
    process::{Command, Stdio},
};

pub(crate) fn takes_value(flag: &str) -> bool {
    matches!(
        flag,
        "--instance"
            | "--kind"
            | "--login-server"
            | "--tailscaled-bin"
            | "--tailscale-bin"
            | "--port"
            | "--auth-key-file"
            | "--database"
            | "--coordinator"
            | "--id"
            | "--node-id"
            | "--ipv4"
            | "--ipv6"
            | "--endpoint"
            | "--expires-in"
            | "--output"
            | "--listen"
            | "--rendezvous"
            | "--qr-output"
    )
}

fn command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

fn result(output: std::process::Output, phase: &'static str) -> Result<Value, CliError> {
    if !output.status.success() {
        // 委派工具只输出安全失败原因；官方运行组件原始输出保存在私有文件，不在此转发。
        let message = format!(
            "部署步骤失败 [{phase}]：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        return Err(match output.status.code() {
            Some(64) => CliError::usage(message),
            Some(77) => CliError::permission_denied(phase, message),
            _ => CliError::deployment_failed(phase, message),
        });
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|_| CliError::deployment_failed(phase, "运行组件未返回有效 JSON"))
}

fn coordinator_result(output: std::process::Output) -> Result<Value, CliError> {
    if output.status.code() == Some(2) {
        return Err(CliError::usage(
            String::from_utf8_lossy(&output.stderr).trim(),
        ));
    }
    result(output, "invite")
}

fn nodus_result(output: std::process::Output) -> Result<Value, CliError> {
    #[derive(serde::Deserialize)]
    struct Receipt {
        ok: bool,
        schema_version: u32,
        data: Option<Value>,
        error: Option<crate::output::JsonErrorBody>,
    }
    let receipt: Receipt = serde_json::from_slice(&output.stdout)
        .map_err(|_| CliError::deployment_failed("invite-qr", "二维码子进程未返回有效错误协议"))?;
    if receipt.schema_version != 1 {
        return Err(CliError::deployment_failed(
            "invite-qr",
            "二维码子进程协议版本不匹配",
        ));
    }
    if receipt.ok && output.status.success() {
        return receipt
            .data
            .ok_or_else(|| CliError::deployment_failed("invite-qr", "二维码子进程缺少结果"));
    }
    if !receipt.ok
        && let Some(body) = receipt.error
        && output.status.code() == Some(i32::from(body.exit_code))
    {
        return Err(CliError::from_child(body));
    }
    Err(CliError::deployment_failed(
        "invite-qr",
        "二维码子进程退出状态与错误回执不一致",
    ))
}

pub(crate) fn tailnet(args: &[String]) -> Result<Value, CliError> {
    let mut cmd = command("/bin/bash");
    cmd.arg("-s").arg("--").args(args).stdin(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| crate::ipc::transport_error("tailnet-exec", e))?;
    if let Some(mut input) = child.stdin.take()
        && let Err(e) = input.write_all(include_bytes!("../tools/tailnet.sh"))
    {
        let _ = child.kill();
        let _ = child.wait();
        return Err(crate::ipc::transport_error("tailnet-input", e));
    }
    result(
        child
            .wait_with_output()
            .map_err(|e| crate::ipc::transport_error("tailnet-wait", e))?,
        "tailnet",
    )
}

pub(crate) fn invite(args: &[String]) -> Result<Value, CliError> {
    let action = match args.first().map(String::as_str) {
        Some("create") => "invite",
        Some("export") => "export-invite",
        Some("revoke") => "revoke-invite",
        _ => return Err(CliError::usage("invite 需要 create/export/revoke")),
    };
    let mut database = "/var/lib/nodus-coordinator/registry.sqlite".to_owned();
    let mut program = "/usr/local/libexec/nodus-coordinator.py".to_owned();
    let mut forwarded = Vec::new();
    let mut qr = None;
    let mut output_path = None;
    let mut index = 1;
    while index < args.len() {
        let flag = &args[index];
        if !takes_value(flag) {
            return Err(CliError::usage("未知邀请选项"));
        }
        let value = args
            .get(index + 1)
            .filter(|s| s.as_str() != "--")
            .ok_or_else(|| CliError::usage("邀请选项缺少值"))?;
        match flag.as_str() {
            "--database" => database = value.clone(),
            "--coordinator" => program = value.clone(),
            "--qr-output" => qr = Some(value.clone()),
            _ => {
                if flag == "--output" {
                    output_path = Some(value.clone());
                }
                forwarded.extend([flag.clone(), value.clone()]);
            }
        }
        index += 2;
    }
    if qr.is_some() && output_path.is_none() {
        return Err(CliError::usage("--qr-output 需要 --output 私有入网配置"));
    }
    let root = nix::unistd::geteuid().is_root();
    let mut cmd = if root {
        let mut cmd = command("/usr/sbin/runuser");
        cmd.args(["-u", "nodus-coordinator", "--", "/usr/bin/python3"]);
        cmd
    } else {
        command("/usr/bin/python3")
    };
    cmd.arg(program)
        .arg("--database")
        .arg(database)
        .arg(action)
        .args(forwarded);
    let mut receipt = coordinator_result(
        cmd.output()
            .map_err(|e| crate::ipc::transport_error("invite-exec", e))?,
    )?;
    if let (Some(qr), Some(input)) = (qr, output_path) {
        let executable =
            std::env::current_exe().map_err(|e| crate::ipc::transport_error("invite-qr", e))?;
        let mut cmd = if root {
            let mut cmd = command("/usr/sbin/runuser");
            cmd.args(["-u", "nodus-coordinator", "--"]).arg(executable);
            cmd
        } else {
            let path = executable
                .to_str()
                .ok_or_else(|| CliError::usage("无效程序路径"))?;
            command(path)
        };
        cmd.args(["--json", "mesh", "qr", "--input", &input, "--output", &qr]);
        let result = nodus_result(
            cmd.output()
                .map_err(|e| crate::ipc::transport_error("invite-qr", e))?,
        )
        .map_err(|mut error| {
            error.recovery_hint =
                Some("邀请配置已生成；检查 --output 后用 mesh qr 重试，不要重新创建邀请".into());
            error
        })?;
        receipt["qr"] = result;
    }
    Ok(receipt)
}
