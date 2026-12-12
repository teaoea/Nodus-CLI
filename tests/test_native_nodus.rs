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
        .env("XDG_CONFIG_HOME", self.dir.join("device"))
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
    fn start(&mut self) {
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
        cmd.env("XDG_CONFIG_HOME", self.dir.join("device"));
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
    lab.start();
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
        "--profile",
        profile.to_str().unwrap(),
    ]));
    let node = data(lab.online(&[
        "mesh",
        "start",
        "--name",
        "logs-node",
        "--profile",
        profile.to_str().unwrap(),
    ]));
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
        "stop",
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
        "1",
        "--bind",
        "127.0.0.1",
        "--profile",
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
        "--profile",
        path,
    ]);
    assert!(!repeat.status.success());
    assert!(!String::from_utf8_lossy(&repeat.stdout).contains("nodus-secret:"));
    assert_eq!(bytes, fs::read(&profile).unwrap());
    lab.start();
    let node = data(lab.online(&["mesh", "start", "--name", "1", "--profile", path]));
    let handle = node["network_id"].as_str().unwrap();
    let status = data(lab.online(&["mesh", "status", "--network", handle]));
    assert_eq!(
        status["static_nodus"]["local_node_public_key"],
        init["public_key"]
    );
    assert!(
        !lab.online(&["mesh", "start", "--name", "1", "--profile", path])
            .status
            .success()
    );
    assert!(lab.online(&["status"]).status.success());
    data(lab.online(&["mesh", "stop", "--network", handle]));
    assert_eq!(bytes, fs::read(&profile).unwrap());
    assert!(
        !lab.online(&["mesh", "status", "--network", handle])
            .status
            .success()
    );
    let restarted = data(lab.online(&["mesh", "start", "--name", "1", "--profile", path]));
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
            "mesh",
            "init",
            "--name",
            name,
            "--bind",
            bind,
            "--profile",
            path,
        ]);
        assert!(!result.status.success());
        assert!(!profile.exists());
        assert!(!String::from_utf8_lossy(&result.stdout).contains("nodus-secret:"));
    }
    lab.start();
    fs::write(&profile, "nodus: []\n").unwrap();
    fs::set_permissions(&profile, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(
        !lab.online(&["mesh", "start", "--profile", path])
            .status
            .success()
    );
    assert!(lab.online(&["status"]).status.success());
    assert!(
        !lab.online(&["mesh", "start", "--network", "old"])
            .status
            .success()
    );
}

#[test]
fn device_table_controls_autostart_and_restores_the_same_identity() {
    let mut lab = Lab::new();
    let config = lab.dir.join("main.yaml");
    let path = config.to_str().unwrap();
    let init = data(lab.cli(&[
        "--config",
        path,
        "mesh",
        "init",
        "--name",
        "boot-node",
        "--bind",
        "127.0.0.1",
    ]));
    assert_eq!(
        data(lab.cli(&["--config", path, "mesh", "autostart"]))["autostart"],
        false
    );
    let original = fs::read(&config).unwrap();
    assert_eq!(
        data(lab.cli(&["--config", path, "mesh", "autostart", "--enabled", "true"]))["autostart"],
        true
    );
    for _ in 0..2 {
        lab.start();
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
        assert_eq!(fs::read(&config).unwrap(), original);
    }
    assert_eq!(
        data(lab.cli(&["--config", path, "mesh", "autostart", "--enabled", "false"]))["autostart"],
        false
    );
    lab.start();
    assert_eq!(
        data(lab.online(&["status"]))["nodes"],
        serde_json::json!([])
    );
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
        "--profile",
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
        "--profile",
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
    assert!(document["nodus"][1].get("type").is_none());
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
        document["nodus"][0]["address"],
        serde_json::json!(["nas.example.com"])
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
        "--profile",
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
    assert_eq!(fs::read_dir(&lab.dir).unwrap().count(), 3);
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
        "--profile",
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

#[test]
fn shared_profile_has_independent_device_bindings_and_no_implicit_identity() {
    let mut mac = Lab::new();
    let mut phone = Lab::new();
    let profile = mac.dir.join("mesh.yaml");
    let path = profile.to_str().unwrap();
    let created = data(mac.cli(&["mesh", "init", "--name", "Mac", "--profile", path]));
    let mac_key = created["public_key"].as_str().unwrap();
    let original = fs::read(&profile).unwrap();
    phone.start();
    assert!(
        !phone
            .online(&["mesh", "start", "--profile", path])
            .status
            .success()
    );
    assert!(
        !phone
            .online(&["mesh", "start", "--profile", path, "--name", "missing"])
            .status
            .success()
    );
    assert_eq!(fs::read(&profile).unwrap(), original);
    // The shared document is prepared by Core; only the host writes the file.
    let second = nodus_cli::core_process::once(serde_json::json!({"op":"prepare_profile","request":{"profile_yaml":String::from_utf8(original).unwrap(),"local":{"name":"iPhone"}}})).unwrap();
    let phone_key = second["local_public_key"].as_str().unwrap();
    assert_ne!(mac_key, phone_key);
    fs::write(&profile, second["profile_document"].to_string()).unwrap();
    let stable = fs::read(&profile).unwrap();
    let inventory = data(phone.cli(&["mesh", "inspect", "--profile", path]));
    assert_eq!(inventory["configured_nodes"].as_array().unwrap().len(), 2);
    assert!(!inventory.to_string().contains("nodus-secret:"));
    for old in ["create", "bind", "add-local"] {
        assert!(
            !phone
                .online(&["mesh", old, "--profile", path])
                .status
                .success()
        );
    }
    let phone_node = data(phone.online(&[
        "mesh",
        "start",
        "--profile",
        path,
        "--name",
        "iPhone",
        "--bind",
        "127.0.0.1",
    ]));
    mac.start();
    let mac_node = data(mac.online(&[
        "mesh",
        "start",
        "--profile",
        path,
        "--name",
        "Mac",
        "--bind",
        "127.0.0.1",
    ]));
    assert_eq!(mac_node["static_nodus"]["local_node_public_key"], mac_key);
    assert_eq!(
        phone_node["static_nodus"]["local_node_public_key"],
        phone_key
    );
    assert_eq!(fs::read(&profile).unwrap(), stable);
    // 将真实监听端点写入共享文档，主动连接必须独立于已经运行的本机节点。
    let mut shared = second["profile_document"].clone();
    let target = shared["nodus"].as_array_mut().unwrap().iter_mut()
        .find(|node| node["name"] == "Mac").unwrap();
    target["transport"] = serde_json::json!("udp");
    target["address"] = serde_json::json!([mac_node["static_nodus"]["endpoint"]]);
    let shared = shared.to_string();
    fs::write(&profile, &shared).unwrap();
    let dial = data(phone.online(&["mesh", "connect", "--profile", path, "--name", "Mac"]));
    assert!(!dial.to_string().contains("nodus-secret:"));
    assert_eq!(dial["static_nodus"]["inbound_enabled"], false);
    let handle = dial["network_id"].as_str().unwrap();
    assert_ne!(handle, phone_node["network_id"].as_str().unwrap());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = data(phone.online(&["mesh", "status", "--network", handle]));
        if status["static_nodus"]["authenticated_peers"] == 1 {
            break;
        }
        assert!(Instant::now() < deadline, "outbound authentication timed out");
        std::thread::sleep(Duration::from_millis(100));
    }
    data(phone.online(&["mesh", "stop", "--network", handle]));
    let local = data(phone.online(&["mesh", "status", "--network", phone_node["network_id"].as_str().unwrap()]));
    assert_eq!(local["static_nodus"]["local_node_public_key"], phone_key);
    assert!(fs::read_to_string(&profile).unwrap() == shared);
    for (lab, name) in [(&mac, "Mac"), (&phone, "iPhone")] {
        let binding: Value = serde_json::from_slice(
            &fs::read(lab.dir.join("device/nodus/mesh-bindings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(binding[path]["name"], name);
        assert!(binding[path].get("public_key").is_none());
        assert!(binding[path].get("node_id").is_none());
    }
}

#[test]
fn explicit_profile_cannot_initialize_a_device_at_the_main_path() {
    let lab = Lab::new();
    data(lab.cli(&["config", "init"]));
    let main = lab.dir.join("device/nodus/config.yaml");
    let original = fs::read(&main).unwrap();
    let rejected = lab.cli(&["mesh", "init", "--profile", main.to_str().unwrap()]);
    assert_eq!(rejected.status.code(), Some(2));
    assert_eq!(fs::read(&main).unwrap(), original);
    assert!(!lab.dir.join("device/nodus/mesh-bindings.json").exists());
    data(lab.cli(&["mesh", "init"]));
}

#[test]
fn mesh_init_defaults_to_local_and_default_profile_without_starting_or_overwriting() {
    let lab = Lab::new();
    let created = data(lab.cli(&["mesh", "init"]));
    let profile = lab.dir.join("device/nodus/config.yaml");
    let path = profile.to_str().unwrap();
    assert_eq!(created["profile"], path);
    assert_eq!(
        data(lab.cli(&["mesh", "inspect"]))["configured_nodes"][0]["node_public_key"],
        created["public_key"]
    );
    assert_eq!(created["name"], "local");
    assert_eq!(created["running"], false);
    let original = fs::read(&profile).unwrap();
    let text = std::str::from_utf8(&original).unwrap();
    assert!(
        !lab.cli(&["mesh", "inspect", "--profile", path])
            .status
            .success()
    );
    assert!(!text.contains("private_key:"));
    assert!(!lab.dir.join("device/nodus/mesh.yaml").exists());
    assert!(!text.contains("bind:"));
    assert_eq!(
        fs::metadata(&profile).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(profile.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let binding_path = lab.dir.join("device/nodus/mesh-bindings.json");
    let binding = fs::read(&binding_path).unwrap();
    let parsed: Value = serde_json::from_slice(&binding).unwrap();
    assert_eq!(parsed[path]["name"], "local");
    assert_eq!(parsed[path]["bind"], "0.0.0.0");
    assert!(!lab.cli(&["mesh", "init"]).status.success());
    assert_eq!(fs::read(&profile).unwrap(), original);
    assert_eq!(fs::read(&binding_path).unwrap(), binding);
    let explicit = lab.dir.join("explicit.yaml");
    let configured = data(lab.cli(&[
        "mesh",
        "init",
        "--profile",
        explicit.to_str().unwrap(),
        "--name",
        "custom",
    ]));
    assert_eq!(configured["name"], "custom");
    assert_eq!(configured["profile"], explicit.to_str().unwrap());
    let named_default = lab.dir.join("default-name.yaml");
    assert_eq!(
        data(lab.cli(&["mesh", "init", "--profile", named_default.to_str().unwrap()]))["name"],
        "local"
    );
    let missing_parent = lab.dir.join("absent/node.yaml");
    assert!(
        !lab.cli(&[
            "mesh",
            "init",
            "--profile",
            missing_parent.to_str().unwrap()
        ])
        .status
        .success()
    );
    assert!(!missing_parent.exists());
    let concurrent = lab.dir.join("concurrent.yaml");
    let spawn = |name: &str| {
        Command::new(
            std::env::var_os("NODUS_TEST_CLI")
                .unwrap_or_else(|| env!("CARGO_BIN_EXE_nodus").into()),
        )
        .env("XDG_CONFIG_HOME", lab.dir.join("device"))
        .args([
            "mesh",
            "init",
            "--profile",
            concurrent.to_str().unwrap(),
            "--name",
            name,
            "--json",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
    };
    let first = spawn("one");
    let second = spawn("two");
    let results = [
        first.wait_with_output().unwrap(),
        second.wait_with_output().unwrap(),
    ];
    assert_eq!(results.iter().filter(|r| r.status.success()).count(), 1);
    let inspected = data(lab.cli(&["mesh", "inspect", "--profile", concurrent.to_str().unwrap()]));
    let winner: Value =
        serde_json::from_slice(&results.iter().find(|r| r.status.success()).unwrap().stdout)
            .unwrap();
    assert_eq!(
        inspected["configured_nodes"][0]["node_public_key"],
        winner["data"]["public_key"]
    );
    assert_eq!(
        fs::metadata(&concurrent).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let rejected = lab.dir.join("rejected.yaml");
    for extra in [
        vec!["--name", ""],
        vec!["--bind", "invalid"],
        vec!["--profile", path],
    ] {
        let mut args = vec!["mesh", "init", "--profile", rejected.to_str().unwrap()];
        args.extend(extra);
        assert!(!lab.cli(&args).status.success());
        assert!(!rejected.exists());
    }
    assert!(
        !lab.cli(&["mesh", "init", "--output", rejected.to_str().unwrap()])
            .status
            .success()
    );
    assert!(!rejected.exists());
    assert_eq!(fs::read(&profile).unwrap(), original);
}

#[test]
fn reserved_path_and_binding_limit_preserve_reusable_identity() {
    use std::os::unix::fs::MetadataExt;
    let mut lab = Lab::new();
    let table = lab.dir.join("device/nodus/mesh-bindings.json");
    fs::create_dir_all(table.parent().unwrap()).unwrap();
    fs::set_permissions(table.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    let refused = lab.cli(&["mesh", "init", "--profile", table.to_str().unwrap()]);
    assert_eq!(refused.status.code(), Some(2));
    assert!(!table.exists());
    let init = data(lab.cli(&["mesh", "init"]));
    let profile = Path::new(init["profile"].as_str().unwrap());
    assert_eq!(fs::metadata(profile).unwrap().nlink(), 1);
    let copy = lab.dir.join("copy.yaml");
    let other = Lab::new();
    data(other.cli(&["mesh", "init", "--profile", copy.to_str().unwrap()]));
    let mut entries: Value = serde_json::from_slice(&fs::read(&table).unwrap()).unwrap();
    let filler = serde_json::json!({"bind":"127.0.0.1","name":"unused","autostart":false});
    entries[""] = filler.clone();
    let padding = 65536 - serde_json::to_vec(&entries).unwrap().len();
    entries.as_object_mut().unwrap().remove("");
    entries["x".repeat(padding)] = filler;
    let full = serde_json::to_vec(&entries).unwrap();
    assert_eq!(full.len(), 65536);
    fs::write(&table, &full).unwrap();
    lab.start();
    let node = data(lab.online(&["mesh", "start"]));
    data(lab.online(&[
        "mesh",
        "stop",
        "--network",
        node["network_id"].as_str().unwrap(),
    ]));
    // 成功发布会按结构体顺序规范化字段，比较超限操作紧前的实际文件。
    let published = fs::read(&table).unwrap();
    assert_eq!(published.len(), 65536);
    let overflow = lab.online(&["mesh", "start", "--profile", copy.to_str().unwrap()]);
    assert_eq!(overflow.status.code(), Some(1));
    assert!(overflow.stderr.is_empty());
    let error = &serde_json::from_slice::<Value>(&overflow.stdout).unwrap()["error"];
    assert_eq!(error["phase"], "mesh-binding-save");
    assert_eq!(error["params"]["binding_phase"], "mesh-binding-capacity");
    assert_eq!(error["params"]["compensation"]["confirmed"], true);
    assert!(error["params"]["network_id"].is_string());
    assert!(fs::read(&table).unwrap() == published);
    assert_eq!(
        data(lab.online(&["status"]))["nodes"],
        serde_json::json!([])
    );
    let again = data(lab.online(&["mesh", "start"]));
    assert_eq!(
        again["static_nodus"]["local_node_public_key"],
        init["public_key"]
    );
}

#[test]
fn autostart_rejects_wrong_key_and_removed_commands() {
    let lab = Lab::new();
    let init = data(lab.cli(&["mesh", "init"]));
    let path = init["profile"].as_str().unwrap();
    let main = fs::read(path).unwrap();
    let table = lab.dir.join("device/nodus/mesh-bindings.json");
    data(lab.cli(&["mesh", "tunnel-disable", "--name", "local"]));
    data(lab.cli(&["config", "check", path, "--kind", "mesh"]));
    data(lab.cli(&["config", "check", path]));
    assert_eq!(fs::read(path).unwrap(), main);
    data(lab.cli(&["mesh", "autostart", "--enabled", "true"]));
    let mut entries: Value = serde_json::from_slice(&fs::read(&table).unwrap()).unwrap();
    entries[path]["expected_public_key"] = serde_json::json!("mismatch");
    fs::write(&table, serde_json::to_vec(&entries).unwrap()).unwrap();
    let check = lab.cli(&["mesh", "autostart"]);
    assert_eq!(check.status.code(), Some(1));
    assert!(check.stderr.is_empty());
    let error: Value = serde_json::from_slice(&check.stdout).unwrap();
    assert_eq!(error["error"]["phase"], "mesh-autostart");
    assert!(!String::from_utf8_lossy(&check.stdout).contains("private_key"));
    for args in [
        vec!["mesh", "bootstrap-prepare"],
        vec!["mesh", "bootstrap-check"],
        vec!["run", "--mesh-bootstrap", path],
    ] {
        assert_eq!(lab.cli(&args).status.code(), Some(2));
    }
}

/// 两个本机节点仅使用回环地址，目标是测试监听器，不依赖真实 SSH 账号。
#[test]
fn remote_management_lifecycle() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    let mut a = Lab::new();
    let mut b = Lab::new();
    let profile = a.dir.join("pair.yaml");
    let path = profile.to_str().unwrap();
    let first = data(a.cli(&["mesh", "init", "--name", "a", "--profile", path]));
    let second=nodus_cli::core_process::once(serde_json::json!({"op":"prepare_profile","request":{"profile_yaml":fs::read_to_string(&profile).unwrap(),"local":{"name":"b"}}})).unwrap();
    let ak = first["public_key"].as_str().unwrap();
    let bk = second["local_public_key"].as_str().unwrap();
    let doc = &second["profile_document"];
    assert!(doc["nodus"].as_array().unwrap().iter().all(|node| node.get("peers").is_none()));
    fs::write(&profile, doc.to_string()).unwrap();
    a.start();
    b.start();
    let start = |lab: &Lab, name: &str| {
        data(lab.online(&[
            "mesh",
            "start",
            "--profile",
            path,
            "--name",
            name,
            "--bind",
            "127.0.0.1",
        ]))
    };
    let na = start(&a, "a");
    let nb = start(&b, "b");
    let ah = na["network_id"].as_str().unwrap();
    let bh = nb["network_id"].as_str().unwrap();
    let call = |lab: &Lab, h: &str, action: &str, opts: &[&str]| {
        let mut args = vec!["mesh", action, "--network", h];
        args.extend(opts);
        let o = lab.online(&args);
        assert!(!String::from_utf8_lossy(&o.stdout).contains("nodus-guest:"));
        assert!(!String::from_utf8_lossy(&o.stderr).contains("nodus-guest:"));
        o
    };
    let aa = |op: &str, args: &[&str]| call(&a, ah, op, args);
    let bb = |op: &str, args: &[&str]| call(&b, bh, op, args);
    for (lab, h, k, n) in [(&a, ah, bk, &nb), (&b, bh, ak, &na)] {
        data(call(
            lab,
            h,
            "peer",
            &[
                "--public-key",
                k,
                "--endpoint",
                n["static_nodus"]["endpoint"].as_str().unwrap(),
                "--allow",
                "true",
            ],
        ));
    }
    assert_eq!(
        aa("admin", &["--public-key", bk, "--allow", "true"])
            .status
            .code(),
        Some(2)
    );
    assert!(
        !data(aa("admins", &[]))["administrators"]
            .to_string()
            .contains(bk)
    );
    let target = TcpListener::bind("127.0.0.1:0").unwrap();
    target.set_nonblocking(true).unwrap();
    data(aa(
        "access-set",
        &[
            "--service=ssh",
            "--enabled=true",
            "--target",
            &target.local_addr().unwrap().to_string(),
        ],
    ));
    let file = a.dir.join("guest");
    let f = file.to_str().unwrap();
    let grant = || {
        aa(
            "guest-grant",
            &["--service", "ssh", "--ttl-minutes", "1", "--output", f],
        )
    };
    let receipt = data(grant());
    let fp = receipt["remote_access_guest"]["fingerprint"]
        .as_str()
        .unwrap();
    assert!(receipt["remote_access_guest"].get("guest_key").is_none());
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let original = fs::read(&file).unwrap();
    assert!(original.starts_with(b"nodus-guest:"));
    assert!(!grant().status.success());
    assert!(fs::read(&file).unwrap() == original);
    // 只暂停本测试独占的对端 Core，保留已握手通道并制造无业务回执的场景。
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;
    let core_pid = |lab: &Lab| {
        let pid = lab.daemon.as_ref().unwrap().id();
        let children = fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap();
        Pid::from_raw(children.trim().parse().unwrap())
    };
    struct Resume(Pid);
    impl Drop for Resume {
        fn drop(&mut self) {
            let _ = kill(self.0, Signal::SIGCONT);
        }
    }
    // 确认预检完成且 Core 还未回复，再放入用户文件。分别走签发成功和服务关闭两条路径。
    let pid = a.daemon.as_ref().unwrap().id();
    let pending = || {
        fs::read_dir(format!("/proc/{pid}/fd"))
            .unwrap()
            .flatten()
            .any(|fd| {
                fs::read_link(fd.path()).is_ok_and(|target| {
                    target.starts_with(&a.dir) && target.to_string_lossy().ends_with(" (deleted)")
                })
            })
    };
    for service in ["ssh", "remote_desktop"] {
        let target = a.dir.join(service);
        let out = std::thread::scope(|scope| {
            let remote = core_pid(&a);
            kill(remote, Signal::SIGSTOP).unwrap();
            let paused = Resume(remote);
            let issuing = scope.spawn(|| {
                aa(
                    "guest-grant",
                    &[
                        "--service",
                        service,
                        "--ttl-minutes",
                        "1",
                        "--output",
                        target.to_str().unwrap(),
                    ],
                )
            });
            let deadline = Instant::now() + Duration::from_secs(3);
            while !pending() {
                assert!(Instant::now() < deadline, "missing anonymous guest file");
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!target.exists());
            fs::write(&target, b"user data").unwrap();
            drop(paused);
            issuing.join().unwrap()
        });
        assert!(!out.status.success());
        assert!(fs::read(target).unwrap() == b"user data");
        assert!(!pending());
        let err = &serde_json::from_slice::<Value>(&out.stdout).unwrap()["error"];
        if service == "ssh" {
            assert_eq!(err["phase"], "guest-delivery");
            let params = &err["params"];
            assert_eq!(params["network_id"], ah);
            assert_eq!(params["service"], service);
            assert_eq!(params["step"], "publish");
            assert_eq!(params["issued"], true);
            assert_eq!(params["published"], false);
            assert_eq!(params["os_error"], nix::errno::Errno::EEXIST as i32);
            let failed = params["fingerprint"].as_str().unwrap();
            assert_ne!(failed, fp);
            assert!(data(aa("access-status", &[])).to_string().contains(failed));
            data(aa(
                "guest-revoke",
                &["--service", service, "--fingerprint", failed],
            ));
            let current = data(aa("access-status", &[])).to_string();
            assert!(current.contains(fp) && !current.contains(failed));
        } else {
            assert_eq!(err["origin"], "core");
            assert_ne!(err["phase"], "guest-delivery");
        }
    }
    let renew = |id: &str, min: &str| {
        aa(
            "guest-renew",
            &[
                "--service",
                "ssh",
                "--fingerprint",
                id,
                "--extend-minutes",
                min,
            ],
        )
    };
    assert_eq!(renew(fp, "0").status.code(), Some(2));
    assert!(!renew("wrong", "1").status.success());
    assert!(data(aa("access-status", &[])).to_string().contains(fp));
    data(bb("handshake", &["--public-key", ak]));
    std::thread::sleep(Duration::from_millis(350));
    let query = data(bb("access-query", &["--public-key", ak]));
    assert!(query["remote_access_services"].to_string().contains("ssh"));
    let forward = || {
        bb(
            "forward-start",
            &[
                "--public-key",
                ak,
                "--service",
                "ssh",
                "--bind",
                "127.0.0.1:0",
                "--access-key-file",
                f,
            ],
        )
    };
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!forward().status.success());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let info = data(forward());
    let addr = info["remote_access_forward"]["listen_addr"]
        .as_str()
        .unwrap();
    let id = info["remote_access_forward"]["forward_id"].to_string();
    assert!(data(bb("forwards", &[])).to_string().contains(addr));
    let mut client = TcpStream::connect(addr).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    let mut server = loop {
        if let Ok((s, _)) = target.accept() {
            break s;
        }
        assert!(Instant::now() < end, "转发未连接回环监听器");
        std::thread::sleep(Duration::from_millis(20));
    };
    server
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    for i in [1, 2] {
        if i == 2 {
            data(renew(fp, "1"));
        }
        client.write_all(&[i]).unwrap();
        let mut buf = [0];
        server.read_exact(&mut buf).unwrap();
        assert_eq!(buf, [i]);
    }
    data(aa(
        "guest-revoke",
        &["--service", "ssh", "--fingerprint", fp],
    ));
    assert!(!renew(fp, "1").status.success());
    assert!(!data(aa("access-status", &[])).to_string().contains(fp));
    data(bb("forward-stop", &["--id", &id]));
    assert!(!data(bb("forwards", &[])).to_string().contains(addr));
    let remote = core_pid(&a);
    let local = core_pid(&b);
    kill(remote, Signal::SIGSTOP).unwrap();
    let paused = Resume(remote);
    for ms in [3000u64, 5000] {
        let start = Instant::now();
        let out = if ms == 3000 {
            bb("access-query", &["--public-key", ak])
        } else {
            bb("access-query", &["--public-key", ak, "--timeout-ms=5000"])
        };
        assert_eq!(out.status.code(), Some(1));
        let error = serde_json::from_slice::<Value>(&out.stdout).unwrap();
        assert_eq!(error["error"]["origin"], "core");
        assert!(start.elapsed() >= Duration::from_millis(ms - 100));
        assert_eq!(core_pid(&b), local);
        assert_eq!(data(bb("status", &[]))["static_nodus"]["running"], true);
        data(bb("admins", &[]));
    }
    drop(paused);
    assert_eq!(
        bb("access-query", &["--public-key", ak, "--timeout-ms=5001"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        b.online(&[
            "--timeout",
            "4s",
            "mesh",
            "access-query",
            "--network",
            bh,
            "--public-key",
            ak
        ])
        .status
        .code(),
        Some(2)
    );
    assert!(TcpListener::bind(addr).is_ok());
}
