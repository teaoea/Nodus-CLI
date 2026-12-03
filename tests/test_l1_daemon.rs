//! 通过真实 nodus 子进程验证本地控制和 Core 运行态行为。
#![cfg(target_os = "linux")]

use serde_json::Value;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(1);

struct Fixture {
    dir: PathBuf,
    child: Option<Child>,
}

impl Fixture {
    fn new() -> Self {
        let id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        // 私有 Socket 使用短路径，避免超过 sockaddr_un 的路径上限。
        let serial = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let dir = PathBuf::from(format!("/tmp/nodus-{}-{id:x}-{serial}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self { dir, child: None }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_nodus"));
        cmd.args(["--json", "--timeout=1s"])
            .arg("--socket")
            .arg(self.dir.join("c.sock"));
        cmd
    }

    fn call(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    fn start(&mut self, config: &str) -> Value {
        self.start_with_state(config, false)
    }

    fn start_with_state(&mut self, config: &str, persistent: bool) -> Value {
        let path = self.dir.join("main.yaml");
        fs::write(&path, config).unwrap();
        let mut command = self.command();
        command
            .args(["run", "--config"])
            .arg(path)
            .args(if persistent {
                vec![]
            } else {
                vec!["--memory-budget=64MiB"]
            });
        if persistent {
            command.arg("--state-dir").arg(&self.dir);
        }
        self.child = Some(
            command
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let output = self.call(&["status"]);
            if output.status.success() {
                return envelope(&output, 0);
            }
            if self.child.as_mut().unwrap().try_wait().unwrap().is_some() {
                let out = self.child.take().unwrap().wait_with_output().unwrap();
                panic!(
                    "daemon exited during startup: {:?}",
                    String::from_utf8_lossy(&out.stdout)
                );
            }
            assert!(Instant::now() < deadline, "daemon did not become ready");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn persistent_mesh_identity_restores_after_restart_and_down_preserves_it() {
    let mut fixture = Fixture::new();
    let config = "tun: {enable: false}\nrules:\n  - final,direct\n";
    let create = ["mesh", "create", "--network", "persist"];
    let status = ["mesh", "status", "--network", "persist"];
    let down = ["mesh", "down", "--network", "persist"];
    let started = fixture.start_with_state(config, true);
    assert!(started["data"]["root_memory_budget_bytes"].is_null());
    let created = envelope(&fixture.call(&create), 0);
    let file = fixture.dir.join("mesh-persist.identity-v1");
    let meta = fs::symlink_metadata(&file).unwrap();
    let inactive = file.with_extension("identity-v1-inactive");
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    assert_eq!(meta.len(), 64);

    envelope(&fixture.call(&["stop"]), 0);
    assert!(fixture.child.take().unwrap().wait().unwrap().success());
    fixture.start_with_state(config, true);
    let restored = envelope(&fixture.call(&status), 0);
    assert_eq!(
        restored["data"]["local_node_public_key"],
        created["data"]["local_node_public_key"]
    );
    assert!(!fixture.call(&create).status.success());
    envelope(&fixture.call(&down), 0);
    assert!(!file.exists());
    assert_eq!(
        fs::metadata(&inactive).unwrap().permissions().mode() & 0o777,
        0o600
    );
    envelope(&fixture.call(&["stop"]), 0);
    assert!(fixture.child.take().unwrap().wait().unwrap().success());
    fixture.start_with_state(config, true);
    assert!(!fixture.call(&status).status.success());
    let reactivated = envelope(&fixture.call(&create), 0);
    assert_eq!(
        reactivated["data"]["local_node_public_key"],
        created["data"]["local_node_public_key"]
    );
    envelope(&fixture.call(&down), 0);
    let purged = envelope(
        &fixture.call(&["mesh", "down", "--network", "persist", "--purge-identity"]),
        0,
    );
    assert_eq!(purged["data"]["identity_purged"], true);
    assert!(!inactive.exists());
    let replaced = envelope(&fixture.call(&create), 0);
    assert_ne!(
        replaced["data"]["local_node_public_key"],
        created["data"]["local_node_public_key"]
    );
    envelope(&fixture.call(&["stop"]), 0);
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn envelope(output: &Output, code: i32) -> Value {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["ok"], code == 0);
    if code != 0 {
        assert_eq!(value["error"]["exit_code"], code);
    }
    value
}

#[test]
fn daemon_creates_queries_and_removes_a_nodus_node_without_exposing_keys() {
    let mut fixture = Fixture::new();
    envelope(&fixture.call(&["mesh", "create"]), 2);
    envelope(&fixture.call(&["mesh", "create", "--network", "lab"]), 4);
    let initial = fixture.start("tun: {enable: false}\nrules:\n  - final,direct\n");

    let create = ["mesh", "create", "--network", "lab"];
    let status = ["mesh", "status", "--network=lab"];
    let down = ["mesh", "down", "--network", "lab"];
    let created = envelope(&fixture.call(&create), 0);
    assert_eq!(created["revision"], initial["revision"]);
    let state = &created["data"];
    assert_eq!(state["network_id"], "lab");
    assert_eq!(state["network_kind"], "nodus-self-hosted");
    assert_eq!(state["active_peer_count"], 0);
    assert_eq!(state["peers"], serde_json::json!([]));
    let key = state["local_node_public_key"].as_str().unwrap();
    assert_eq!(key.strip_prefix("nodekey:").unwrap().len(), 64);
    assert!(!created.to_string().contains("private_key"));
    assert!(!fixture.call(&create).status.success());
    let queried = envelope(&fixture.call(&status), 0);
    for field in [
        "network_id",
        "network_kind",
        "local_node_public_key",
        "authority_generation",
        "active_peer_count",
        "peers",
    ] {
        assert_eq!(queried["data"][field], state[field], "{field}");
    }

    assert_eq!(
        envelope(&fixture.call(&down), 0)["data"]["network_id"],
        "lab"
    );
    assert!(!fixture.call(&status).status.success());
    let recreated = envelope(&fixture.call(&create), 0);
    assert_ne!(recreated["data"]["local_node_public_key"], key);
    envelope(&fixture.call(&["stop"]), 0);
}

#[test]
fn daemon_applies_revisions_and_confirms_close_after_socket_removal() {
    let mut fixture = Fixture::new();
    envelope(&fixture.call(&["status"]), 4);
    let initial = fixture.start("tun: {enable: false}\nrules:\n  - final,direct\n");
    let revision = initial["revision"].as_u64().unwrap();
    assert_eq!(initial["data"]["state"], "running");
    assert_eq!(
        initial["data"]["root_memory_budget_bytes"],
        64 * 1024 * 1024
    );
    let endpoint = fixture.dir.join("c.sock");
    assert_eq!(
        fs::symlink_metadata(&endpoint)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    let duplicate = fixture
        .command()
        .args(["run", "--config"])
        .arg(fixture.dir.join("main.yaml"))
        .arg("--memory-budget=64MiB")
        .output()
        .unwrap();
    envelope(&duplicate, 5);

    let candidate = fixture.dir.join("next.yaml");
    fs::write(
        &candidate,
        "tun: {enable: false}\nrules:\n  - final,reject\n",
    )
    .unwrap();
    let applied = fixture
        .command()
        .args(["config", "apply"])
        .arg(&candidate)
        .args(["--expected-revision", &revision.to_string()])
        .output()
        .unwrap();
    let current = envelope(&applied, 0)["revision"].as_u64().unwrap();
    assert!(current > revision);
    assert_eq!(
        envelope(&fixture.call(&["config", "current"]), 0)["revision"],
        current
    );
    fs::write(&candidate, "rules: [\n").unwrap();
    let failure = fixture.call(&["config", "reload"]);
    let error: Value = serde_json::from_slice(&failure.stdout).unwrap();
    assert_eq!(error["ok"], false);
    assert!(error["error"]["code"].is_u64());
    assert_eq!(
        envelope(&fixture.call(&["config", "current"]), 0)["revision"],
        current
    );

    let close = envelope(&fixture.call(&["stop"]), 0);
    assert_eq!(close["data"]["state"], "stopped");
    assert!(!endpoint.exists());
    let daemon = fixture.child.take().unwrap().wait_with_output().unwrap();
    assert_eq!(envelope(&daemon, 0)["data"]["state"], "stopped");
}

#[test]
fn sigterm_closes_the_instance() {
    let mut fixture = Fixture::new();
    fixture.start("tun: {enable: false}\nrules:\n  - final,direct\n");
    let child = fixture.child.as_mut().unwrap();
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(child.id() as i32),
        nix::sys::signal::Signal::SIGTERM,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(20));
    }
    envelope(
        &fixture.child.take().unwrap().wait_with_output().unwrap(),
        0,
    );
    assert!(!fixture.dir.join("c.sock").exists());
}

#[test]
fn restart_reclaims_only_the_recorded_socket() {
    let mut fixture = Fixture::new();
    let first = fixture.start("tun: {enable: false}\nrules:\n  - final,direct\n");
    let mut child = fixture.child.take().unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(fixture.dir.join("c.sock").exists());
    let second = fixture.start("tun: {enable: false}\nrules:\n  - final,direct\n");
    assert_ne!(first["data"]["instance"], second["data"]["instance"]);
    envelope(&fixture.call(&["stop"]), 0);
    envelope(
        &fixture.child.take().unwrap().wait_with_output().unwrap(),
        0,
    );
}

#[test]
fn explicit_config_init_preserves_existing_file() {
    let fixture = Fixture::new();
    let config = fixture.dir.join("installed.yaml");
    let init = || {
        fixture
            .command()
            .arg("--config")
            .arg(&config)
            .args(["config", "init"])
            .output()
            .unwrap()
    };
    assert_eq!(envelope(&init(), 0)["data"]["created"], true);
    let checked = fixture
        .command()
        .arg("--config")
        .arg(&config)
        .args(["config", "summary"])
        .output()
        .unwrap();
    let summary = envelope(&checked, 0);
    assert_eq!(
        summary["data"]["main_summary"]["system_proxy_enabled"],
        false
    );
    assert_eq!(summary["data"]["main_summary"]["lan_share_enabled"], false);
    assert_eq!(
        fs::metadata(&config).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let contents = "rules:\n  - final,reject\n";
    fs::write(&config, contents).unwrap();
    assert_eq!(envelope(&init(), 0)["data"]["created"], false);
    assert_eq!(fs::read_to_string(&config).unwrap(), contents);
}

#[test]
fn mesh_host_rejects_proxy_and_tun_configuration_without_changing_instance() {
    let mut fixture = Fixture::new();
    let initial = fixture.start_with_state(include_str!("../src/default_config.yaml"), true);
    let created = envelope(&fixture.call(&["mesh", "create", "--network", "scope"]), 0);
    for section in ["system-proxy", "lan-share", "tun"] {
        let candidate = fixture.dir.join("rejected.yaml");
        // 明确先完成对旧内容的离线预检，再原子替换；实际提交必须约束新读取的候选。
        fs::write(&candidate, include_str!("../src/default_config.yaml")).unwrap();
        let checked = fixture
            .command()
            .args(["config", "check"])
            .arg(&candidate)
            .output()
            .unwrap();
        envelope(&checked, 0);
        let replacement = candidate.with_extension("replacement");
        fs::write(&replacement, format!("system-proxy: {{enable: {}}}\nlan-share: {{enable: {}}}\ntun: {{enable: {}}}\nrules: [\"final,direct\"]\n", section == "system-proxy", section == "lan-share", section == "tun")).unwrap();
        fs::rename(&replacement, &candidate).unwrap();
        let output = fixture
            .command()
            .args(["config", "apply"])
            .arg(&candidate)
            .output()
            .unwrap();
        envelope(&output, 7);
        assert_eq!(
            envelope(&fixture.call(&["status"]), 0)["revision"],
            initial["revision"]
        );
        assert_eq!(
            envelope(&fixture.call(&["mesh", "status", "--network", "scope"]), 0)["data"]["local_node_public_key"],
            created["data"]["local_node_public_key"]
        );
    }
    envelope(&fixture.call(&["stop"]), 0);
    assert!(fixture.child.take().unwrap().wait().unwrap().success());
    let rejected = fixture
        .command()
        .args(["run", "--config"])
        .arg(fixture.dir.join("rejected.yaml"))
        .arg("--memory-budget=64MiB")
        .arg("--state-dir")
        .arg(&fixture.dir)
        .output()
        .unwrap();
    envelope(&rejected, 7);
    assert!(!fixture.dir.join("c.sock").exists());
    fixture.start_with_state(include_str!("../src/default_config.yaml"), true);
    assert_eq!(
        envelope(&fixture.call(&["mesh", "status", "--network", "scope"]), 0)["data"]["local_node_public_key"],
        created["data"]["local_node_public_key"]
    );
    envelope(&fixture.call(&["stop"]), 0);
    assert!(fixture.child.take().unwrap().wait().unwrap().success());
}
