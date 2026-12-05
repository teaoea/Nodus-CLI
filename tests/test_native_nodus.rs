//! 新 Core 私有管道与真实 CLI 的独立 Nodus 生命周期；在 Linux 非 root 实例执行。
//! 保护私密配置不输出／不覆盖、当前句柄查询、启动拒绝隔离、停用后原文件可重建。
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};
struct Lab {
    dir: PathBuf,
    daemon: Option<Child>,
}
impl Lab {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "nodus-native-{}-{}",
            std::process::id(),
            SystemTimeToken::get()
        ));
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        Self { dir, daemon: None }
    }
    fn cli(&self, args: &[&str]) -> Output {
        Command::new(
            std::env::var_os("NODUS_TEST_CLI")
                .unwrap_or_else(|| env!("CARGO_BIN_EXE_nodus").into()),
        )
        .args(args)
        .arg("--json")
        .output()
        .unwrap()
    }
    fn online(&self, args: &[&str]) -> Output {
        let socket = self.dir.join("node.sock");
        let mut argv = vec!["--socket", socket.to_str().unwrap()];
        argv.extend_from_slice(args);
        self.cli(&argv)
    }
    fn start(&mut self, bootstrap: Option<&Path>) {
        fs::write(
            self.dir.join("main.yaml"),
            include_str!("../src/default_config.yaml"),
        )
        .unwrap();
        let mut cmd = Command::new(
            std::env::var_os("NODUS_TEST_CLI")
                .unwrap_or_else(|| env!("CARGO_BIN_EXE_nodus").into()),
        );
        cmd.args([
            "--socket",
            self.dir.join("node.sock").to_str().unwrap(),
            "run",
            "--config",
            self.dir.join("main.yaml").to_str().unwrap(),
        ]);
        if let Some(path) = bootstrap {
            cmd.arg("--mesh-bootstrap").arg(path);
        }
        self.daemon = Some(
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if self.online(&["status"]).status.success() {
                break;
            }
            assert!(Instant::now() < deadline, "daemon readiness");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
impl Drop for Lab {
    fn drop(&mut self) {
        if let Some(mut child) = self.daemon.take() {
            let _ = self.online(&["stop"]);
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}
struct SystemTimeToken;
impl SystemTimeToken {
    fn get() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    }
}

#[test]
fn mesh_log_switches_are_independent_and_follow_stops_when_disabled() {
    let mut lab = Lab::new();
    lab.start(None);
    let status = data(lab.online(&["logs", "status"]));
    assert_eq!(status["mesh_log_status"]["diagnostic"]["enabled"], false);
    assert_eq!(status["mesh_log_status"]["access"]["enabled"], false);
    data(lab.online(&["logs", "enable", "--channel", "diagnostic"]));
    data(lab.online(&["logs", "enable", "--channel", "access"]));
    let profile = lab.dir.join("logs.yaml");
    data(lab.cli(&[
        "mesh",
        "init",
        "--name",
        "logs-node",
        "--bind",
        "127.0.0.1",
        "--output",
        profile.to_str().unwrap(),
    ]));
    let node = data(lab.online(&["mesh", "create", "--profile", profile.to_str().unwrap()]));
    let first = data(lab.online(&["logs", "read", "--channel", "diagnostic"]));
    let records = first["log_batch"]["records"].as_array().unwrap();
    assert!(records.is_empty(), "正常绑定不进入诊断通道");
    let audit = data(lab.online(&["logs", "read", "--channel", "access"]));
    assert!(
        audit["log_batch"]["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["event"] == "bound")
    );
    assert!(!first.to_string().contains("nodus-secret:"));
    let second = data(lab.online(&["logs", "read", "--channel", "diagnostic"]));
    assert!(
        second["log_batch"]["records"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    data(lab.online(&["logs", "enable", "--channel", "access"]));
    data(lab.online(&["logs", "disable", "--channel", "diagnostic"]));
    let status = data(lab.online(&["logs", "status"]));
    assert_eq!(status["mesh_log_status"]["diagnostic"]["enabled"], false);
    assert_eq!(status["mesh_log_status"]["access"]["enabled"], true);
    let began = Instant::now();
    data(lab.online(&[
        "logs",
        "follow",
        "--channel",
        "diagnostic",
        "--duration",
        "1s",
    ]));
    assert!(began.elapsed() < Duration::from_secs(1));
    data(lab.online(&[
        "logs",
        "follow",
        "--channel",
        "access",
        "--interval",
        "10ms",
        "--duration",
        "30ms",
    ]));
    data(lab.online(&["logs", "disable", "--channel", "access"]));
    data(lab.online(&[
        "mesh",
        "down",
        "--network",
        node["network_id"].as_str().unwrap(),
    ]));
    data(lab.online(&["logs", "enable", "--channel", "diagnostic"]));
    let read = data(lab.online(&["logs", "read", "--channel", "diagnostic"]));
    assert!(read["log_batch"]["records"].as_array().unwrap().is_empty());
    assert!(
        !lab.online(&["logs", "enable", "--channel", "unknown"])
            .status
            .success()
    );
    assert!(lab.online(&["status"]).status.success());
}
fn data(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"].clone()
}
#[test]
fn native_profile_is_private_not_overwritten_and_restores_after_stop() {
    let mut lab = Lab::new();
    let profile = lab.dir.join("node.yaml");
    let path = profile.to_str().unwrap();
    let init = data(lab.cli(&[
        "mesh",
        "init",
        "--name",
        "native-test",
        "--bind",
        "127.0.0.1",
        "--output",
        path,
    ]));
    assert!(
        init["public_key"]
            .as_str()
            .unwrap()
            .starts_with("nodus-public:")
    );
    let bytes = fs::read(&profile).unwrap();
    assert_eq!(
        fs::metadata(&profile).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let repeat = lab.cli(&[
        "mesh",
        "init",
        "--name",
        "other",
        "--bind",
        "127.0.0.1",
        "--output",
        path,
    ]);
    assert!(!repeat.status.success());
    assert!(!String::from_utf8_lossy(&repeat.stdout).contains("nodus-secret:"));
    assert_eq!(bytes, fs::read(&profile).unwrap());
    lab.start(None);
    let node = data(lab.online(&["mesh", "create", "--profile", path]));
    let handle = node["network_id"].as_str().unwrap();
    let status = data(lab.online(&["mesh", "status", "--network", handle]));
    assert_eq!(
        status["static_nodus"]["local_node_public_key"],
        init["public_key"]
    );
    assert!(
        !lab.online(&["mesh", "create", "--profile", path])
            .status
            .success()
    );
    assert!(lab.online(&["status"]).status.success());
    data(lab.online(&["mesh", "down", "--network", handle]));
    assert_eq!(bytes, fs::read(&profile).unwrap());
    assert!(
        !lab.online(&["mesh", "status", "--network", handle])
            .status
            .success()
    );
    let restarted = data(lab.online(&["mesh", "create", "--profile", path]));
    assert_ne!(restarted["network_id"], node["network_id"]);
    assert_eq!(
        restarted["static_nodus"]["local_node_public_key"],
        init["public_key"]
    );
}
#[test]
fn native_profile_rejects_invalid_fields_without_publishing_or_breaking_daemon() {
    let mut lab = Lab::new();
    let profile = lab.dir.join("bad.yaml");
    let path = profile.to_str().unwrap();
    for (name, bind) in [("", "127.0.0.1"), ("node", "not-an-ip")] {
        let result = lab.cli(&[
            "mesh", "init", "--name", name, "--bind", bind, "--output", path,
        ]);
        assert!(!result.status.success());
        assert!(!profile.exists());
        assert!(!String::from_utf8_lossy(&result.stdout).contains("nodus-secret:"));
    }
    lab.start(None);
    fs::write(&profile, "nodus: []\n").unwrap();
    fs::set_permissions(&profile, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(
        !lab.online(&["mesh", "create", "--profile", path])
            .status
            .success()
    );
    assert!(lab.online(&["status"]).status.success());
    assert!(
        !lab.online(&["mesh", "create", "--network", "old"])
            .status
            .success()
    );
}

#[test]
fn native_bootstrap_restores_identity_and_reports_current_handles() {
    let mut lab = Lab::new();
    let profile = lab.dir.join("bootstrap.yaml");
    let init = data(lab.cli(&[
        "mesh",
        "init",
        "--name",
        "boot-node",
        "--bind",
        "127.0.0.1",
        "--output",
        profile.to_str().unwrap(),
    ]));
    let original = fs::read(&profile).unwrap();
    for _ in 0..2 {
        lab.start(Some(&profile));
        let state = data(lab.online(&["status"]));
        let nodes = state["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 1);
        let handle = nodes[0]["network_id"].as_str().unwrap();
        let current = data(lab.online(&["mesh", "status", "--network", handle]));
        assert_eq!(
            current["static_nodus"]["local_node_public_key"],
            init["public_key"]
        );
        assert_eq!(current["static_nodus"]["running"], true);
        data(lab.online(&["stop"]));
        assert!(lab.daemon.take().unwrap().wait().unwrap().success());
        assert_eq!(fs::read(&profile).unwrap(), original);
    }
}

// 实际 CLI + 随包 Core：编辑必须保留身份、完整校验再发布，并明确尚未应用。
#[test]
fn profile_domain_and_tunnel_preserve_identity_and_reject_invalid_candidates() {
    let lab = Lab::new();
    let profile = lab.dir.join("node.yaml");
    let path = profile.to_str().unwrap();
    data(lab.cli(&[
        "mesh",
        "init",
        "--name",
        "nas",
        "--bind",
        "127.0.0.1",
        "--output",
        path,
    ]));
    let original = fs::read_to_string(&profile).unwrap();
    let remote_profile = lab.dir.join("remote.yaml");
    let remote = data(lab.cli(&[
        "mesh",
        "init",
        "--name",
        "client",
        "--bind",
        "127.0.0.1",
        "--output",
        remote_profile.to_str().unwrap(),
    ]));
    let key = remote["public_key"].as_str().unwrap();
    let configured = data(lab.cli(&[
        "mesh",
        "remote-set",
        "--profile",
        path,
        "--name",
        "client",
        "--public-key",
        key,
        "--domain",
        "nas.example.com",
    ]));
    assert_eq!(configured["applied"], false);
    let document: Value = serde_json::from_slice(&fs::read(&profile).unwrap()).unwrap();
    let identity = document["nodus"][0]["private_key"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(original.contains(&identity));
    assert_eq!(document["nodus"][1]["type"], "remote");
    assert_eq!(document["nodus"][1]["transport"], "wss");
    assert_eq!(document["nodus"][1]["port"], 443);
    let repeated = data(lab.cli(&[
        "mesh",
        "remote-set",
        "--profile",
        path,
        "--name",
        "client",
        "--public-key",
        key,
        "--domain",
        "nas.example.com",
    ]));
    assert_eq!(repeated["changed"], false);
    let token_path = lab.dir.join("token");
    const TOKEN: &str = "eyJhIjoiMDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWYiLCJzIjoicGFXbHBhV2xwYVdscGFXbHBhV2xwYVdscGFXbHBhV2xwYVdscGFXbHBhVT0iLCJ0IjoiMDAxMTIyMzMtNDQ1NS02Njc3LTg4OTktYWFiYmNjZGRlZWZmIn0=";
    fs::write(&token_path, format!("{TOKEN}\n")).unwrap();
    fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).unwrap();
    let output = lab.cli(&[
        "mesh",
        "tunnel-set",
        "--profile",
        path,
        "--name",
        "nas",
        "--hostname",
        "nas.example.com",
        "--token-file",
        token_path.to_str().unwrap(),
    ]);
    assert!(!String::from_utf8_lossy(&output.stdout).contains(TOKEN));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(TOKEN));
    data(output);
    let document: Value = serde_json::from_slice(&fs::read(&profile).unwrap()).unwrap();
    assert_eq!(document["nodus"][0]["private_key"], identity);
    assert_eq!(document["nodus"][0]["cloudflare_tunnel"]["token"], TOKEN);
    assert_eq!(
        document["nodus"][0]["cloudflare_tunnel"]["hostname"],
        "nas.example.com"
    );
    assert_eq!(document["nodus"].as_array().unwrap().len(), 2);
    let stable = fs::read(&profile).unwrap();
    for (name, domain, public_key) in [
        ("nas", "nas.example.com", key),
        ("client", "https://nas.example.com/nodus", key),
        ("client", "nas.example.com", "invalid"),
    ] {
        let failure = lab.cli(&[
            "mesh",
            "remote-set",
            "--profile",
            path,
            "--name",
            name,
            "--public-key",
            public_key,
            "--domain",
            domain,
        ]);
        assert!(!failure.status.success());
        assert_eq!(fs::read(&profile).unwrap(), stable);
        assert!(!String::from_utf8_lossy(&failure.stdout).contains(&identity));
    }
    fs::write(&token_path, "invalid-secret-token").unwrap();
    let failure = lab.cli(&[
        "mesh",
        "tunnel-set",
        "--profile",
        path,
        "--name",
        "nas",
        "--hostname",
        "nas.example.com",
        "--token-file",
        token_path.to_str().unwrap(),
    ]);
    assert!(!failure.status.success());
    assert!(!String::from_utf8_lossy(&failure.stdout).contains("invalid-secret-token"));
    assert_eq!(fs::read(&profile).unwrap(), stable);
    data(lab.cli(&["mesh", "tunnel-disable", "--profile", path, "--name", "nas"]));
    let document: Value = serde_json::from_slice(&fs::read(&profile).unwrap()).unwrap();
    assert_eq!(document["nodus"][0]["private_key"], identity);
    assert!(document["nodus"][0].get("cloudflare_tunnel").is_none());
    assert_eq!(
        fs::metadata(&profile).unwrap().permissions().mode() & 0o777,
        0o600
    );
    data(lab.cli(&["config", "check", path, "--kind", "mesh"]));
}

#[test]
fn profile_edit_rejects_links_permissions_and_concurrent_editor() {
    use nix::fcntl::{Flock, FlockArg};
    let lab = Lab::new();
    let profile = lab.dir.join("node.yaml");
    let path = profile.to_str().unwrap();
    data(lab.cli(&[
        "mesh",
        "init",
        "--name",
        "nas",
        "--bind",
        "127.0.0.1",
        "--output",
        path,
    ]));
    let original = fs::read(&profile).unwrap();
    let invoke = |p: &str| lab.cli(&["mesh", "tunnel-disable", "--profile", p, "--name", "nas"]);
    let link = lab.dir.join("link.yaml");
    std::os::unix::fs::symlink(&profile, &link).unwrap();
    assert!(!invoke(link.to_str().unwrap()).status.success());
    fs::set_permissions(&profile, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!invoke(path).status.success());
    fs::set_permissions(&profile, fs::Permissions::from_mode(0o600)).unwrap();
    let lock = Flock::lock(
        fs::File::open(&lab.dir).unwrap(),
        FlockArg::LockExclusiveNonblock,
    )
    .unwrap();
    assert!(!invoke(path).status.success());
    drop(lock);
    assert_eq!(fs::read(&profile).unwrap(), original);
    assert_eq!(fs::read_dir(&lab.dir).unwrap().count(), 2);
}

// 自动获取入口只能交付 Core 准备的配置；输入被拒绝时不能修改原身份或输出 API 密钥。
#[test]
fn cloudflare_fetch_rejects_invalid_input_without_mutating_profile_or_exposing_credentials() {
    let lab = Lab::new();
    let profile = lab.dir.join("nas.yaml");
    let path = profile.to_str().unwrap();
    data(lab.cli(&[
        "mesh",
        "init",
        "--name",
        "nas",
        "--bind",
        "127.0.0.1",
        "--output",
        path,
    ]));
    let original = fs::read(&profile).unwrap();
    let api = lab.dir.join("api-token");
    fs::write(&api, "fixture-api-secret").unwrap();
    fs::set_permissions(&api, fs::Permissions::from_mode(0o600)).unwrap();
    let invoke = || {
        lab.cli(&[
            "mesh",
            "tunnel-fetch",
            "--profile",
            path,
            "--name",
            "nas",
            "--hostname",
            "nas.example.com",
            "--account-id",
            "invalid",
            "--tunnel-id",
            "00112233-4455-6677-8899-aabbccddeeff",
            "--api-token-file",
            api.to_str().unwrap(),
        ])
    };
    let output = invoke();
    assert!(!output.status.success());
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["error"]["origin"], "core");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("fixture-api-secret"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("fixture-api-secret"));
    assert_eq!(fs::read(&profile).unwrap(), original);
    fs::set_permissions(&api, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!invoke().status.success());
    assert_eq!(fs::read(&profile).unwrap(), original);
}
