//! 真实 CLI 入口验证离线二维码、私有输出与参数边界。官方服务共存另在 Linux/systemd 环境验收。
#![cfg(target_os = "linux")]
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    process::Command,
};

#[test]
fn qr_export_is_private_does_not_echo_credentials_and_preserves_existing_output() {
    let root = std::env::temp_dir().join(format!("nodus-qr-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    let input = root.join("join.json");
    let output = root.join("join.svg");
    fs::write(&input,r#"{"kind":"nodus","name":"我的设备","network_id":"lab","directory_url":"https://mesh.example/v1/directory","authority_key":"fixture-public-key","minimum_revision":1,"bind":"0.0.0.0:48889","registration":{"url":"https://mesh.example/v1/invitations/phone","key":"fixture-private-registration"},"node_private_key":"MUST_NOT_BE_EXPORTED"}"#).unwrap();
    fs::set_permissions(&input, fs::Permissions::from_mode(0o600)).unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_nodus"))
            .args(["--json", "mesh", "qr", "--input"])
            .arg(&input)
            .arg("--output")
            .arg(&output)
            .output()
            .unwrap()
    };
    let result = run();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    assert!(result.stderr.is_empty());
    let text = String::from_utf8(result.stdout).unwrap();
    assert!(!text.contains("fixture-private-registration"));
    let value: Value = serde_json::from_str(&text).unwrap();
    assert!(value["ok"].as_bool().unwrap());
    assert_eq!(
        fs::metadata(&output).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let before = fs::read(&output).unwrap();
    assert!(before.starts_with(b"<svg"));
    assert!(!run().status.success());
    assert_eq!(fs::read(&output).unwrap(), before);
    fs::set_permissions(&input, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!run().status.success());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn deployment_parser_keeps_option_values_and_rejects_literal_secrets() {
    use nodus_cli::cli::{Command as Parsed, parse_cli_args};
    let args = ["tailnet", "install", "--instance", "--json"].map(str::to_owned);
    let invocation = parse_cli_args(&args).unwrap();
    assert!(!invocation.global.json);
    assert!(matches!(invocation.command, Parsed::Deployment { .. }));
    let output = Command::new(env!("CARGO_BIN_EXE_nodus"))
        .args([
            "--json",
            "tailnet",
            "up",
            "--instance",
            "lab",
            "--auth-key",
            "secret",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(5));
    assert!(output.stderr.is_empty());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("\"secret\""));
}

#[test]
fn deployment_help_and_capabilities_are_available_without_mutating_a_host() {
    for args in [
        vec!["tailnet", "--help"],
        vec!["invite", "--help"],
        vec!["mesh", "qr", "--help"],
        vec!["help", "tailnet"],
        vec!["--help", "invite"],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_nodus"))
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success());
        assert!(result.stderr.is_empty());
        let value: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(value["ok"], true);
    }
    let result = Command::new(env!("CARGO_BIN_EXE_nodus"))
        .args(["--json", "version"])
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(value["data"]["capabilities"]["join_qr"], true);
    assert_eq!(
        value["data"]["capabilities"]["official_tailnet_deployment"],
        true
    );
}

#[test]
#[ignore = "需要通过 NODUS_TEST_COORDINATOR 显式提供外部协调服务工具"]
fn invitation_child_errors_preserve_usage_permissions_and_committed_configuration() {
    let root = std::env::temp_dir().join(format!("nodus-invite-errors-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    let signer = root.join("signer");
    assert!(
        Command::new("openssl")
            .args(["genpkey", "-algorithm", "ED25519", "-out"])
            .arg(&signer)
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::set_permissions(&signer, fs::Permissions::from_mode(0o600)).unwrap();
    let database = root.join("registry.sqlite");
    let coordinator = std::path::PathBuf::from(
        std::env::var_os("NODUS_TEST_COORDINATOR").expect("设置外部协调服务工具路径"),
    );
    assert!(
        Command::new("python3")
            .arg(&coordinator)
            .arg("--database")
            .arg(&database)
            .args([
                "init",
                "--registry",
                "lab",
                "--origin",
                "https://mesh.example",
                "--signing-key"
            ])
            .arg(&signer)
            .args(["--lifetime", "600"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let root_user = nix::unistd::geteuid().is_root();
    if root_user {
        assert!(
            Command::new("chown")
                .args(["-R", "nobody"])
                .arg(&root)
                .status()
                .unwrap()
                .success()
        );
    }
    let invoke = |args: &[&str]| {
        let mut command = if root_user {
            let mut c = Command::new("runuser");
            c.args(["-u", "nobody", "--", env!("CARGO_BIN_EXE_nodus")]);
            c
        } else {
            Command::new(env!("CARGO_BIN_EXE_nodus"))
        };
        command
            .args(["--json", "invite", "create", "--coordinator"])
            .arg(&coordinator)
            .arg("--database")
            .arg(&database)
            .args(args)
            .output()
            .unwrap()
    };
    for args in [
        vec!["--id", "phone"],
        vec!["--id", "phone", "--node-id", "bad"],
    ] {
        let result = invoke(&args);
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stderr.is_empty());
        let body: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(body["error"]["name"], "UsageError");
    }
    let public = root.join("public");
    fs::create_dir(&public).unwrap();
    fs::set_permissions(&public, fs::Permissions::from_mode(0o755)).unwrap();
    let configuration = root.join("phone.json");
    let qr = public.join("phone.svg");
    let args = [
        "--id",
        "phone",
        "--node-id",
        "1",
        "--ipv4",
        "10.99.0.1",
        "--ipv6",
        "fd99::1",
        "--endpoint",
        "192.0.2.1:48889",
        "--expires-in",
        "600",
        "--output",
        configuration.to_str().unwrap(),
        "--qr-output",
        qr.to_str().unwrap(),
    ];
    for (index, invalid) in [(5, "invalid-ip"), (11, "0")] {
        let mut invalid_args = args;
        invalid_args[index] = invalid;
        let result = invoke(&invalid_args);
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stderr.is_empty());
        let body: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(body["error"]["name"], "UsageError");
    }
    let result = invoke(&args);
    assert_eq!(result.status.code(), Some(5));
    assert!(result.stderr.is_empty());
    let body: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(body["error"]["name"], "SecretPolicyRejected");
    assert_eq!(body["error"]["phase"], "dir-verify");
    assert!(!body["error"]["message"].as_str().unwrap().is_empty());
    assert!(
        body["error"]["recovery_hint"]
            .as_str()
            .unwrap()
            .contains("Invitation created")
    );
    assert!(configuration.exists());
    assert!(!qr.exists());
    let original = fs::read(&configuration).unwrap();
    let profile: Value = serde_json::from_slice(&original).unwrap();
    assert!(
        !String::from_utf8_lossy(&result.stdout)
            .contains(profile["registration"]["key"].as_str().unwrap())
    );
    let count = Command::new("python3").args(["-c", "import sqlite3,sys;print(sqlite3.connect(sys.argv[1]).execute('SELECT count(*) FROM invitations').fetchone()[0])"]).arg(&database).output().unwrap();
    assert_eq!(String::from_utf8(count.stdout).unwrap().trim(), "1");
    assert_eq!(fs::read(&configuration).unwrap(), original);
    fs::set_permissions(&database, fs::Permissions::from_mode(0o644)).unwrap();
    let result = invoke(&args);
    assert_eq!(result.status.code(), Some(5));
    let body: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(body["error"]["name"], "PermissionDenied");
    fs::remove_dir_all(root).unwrap();
}
