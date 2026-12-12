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
        let mut cmd = Command::new(
            std::env::var_os("NODUS_TEST_CLI")
                .unwrap_or_else(|| env!("CARGO_BIN_EXE_nodus").into()),
        );
        cmd.env("HOME", &self.dir)
            .env("XDG_CONFIG_HOME", self.dir.join("device"))
            .args(["--json", "--timeout=1s"])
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
fn daemon_applies_revisions_and_confirms_close_after_socket_removal() {
    let mut fixture = Fixture::new();
    envelope(&fixture.call(&["status"]), 4);
    let initial = fixture.start("tun: {enable: false}\nrules:\n  - final,direct\n");
    envelope(&fixture.call(&["--memory-budget", "64MiB", "status"]), 0);
    let mismatch = envelope(&fixture.call(&["--memory-budget", "128MiB", "status"]), 1);
    assert_eq!(mismatch["error"]["phase"], "status-budget");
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
    let path = envelope(
        &fixture.call(&["--config", config.to_str().unwrap(), "config", "path"]),
        0,
    );
    assert_eq!(path["data"]["path"], config.to_str().unwrap());
    assert!(!config.exists());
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
    let profile = fixture.dir.join("scope.yaml");
    envelope(
        &fixture.call(&[
            "mesh",
            "init",
            "--name",
            "scope",
            "--bind",
            "127.0.0.1",
            "--profile",
            profile.to_str().unwrap(),
        ]),
        0,
    );
    let created = envelope(
        &fixture.call(&[
            "mesh",
            "start",
            "--name",
            "scope",
            "--profile",
            profile.to_str().unwrap(),
        ]),
        0,
    );
    assert!(
        fixture
            .dir
            .join("device/nodus/mesh-bindings.json")
            .is_file()
    );
    let handle = created["data"]["network_id"].as_str().unwrap();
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
            envelope(&fixture.call(&["mesh", "status", "--network", handle]), 0)["data"]["static_nodus"]
                ["local_node_public_key"],
            created["data"]["static_nodus"]["local_node_public_key"]
        );
    }
    envelope(&fixture.call(&["stop"]), 0);
    assert!(fixture.child.take().unwrap().wait().unwrap().success());
    let rejected = fixture
        .command()
        .args(["run", "--config"])
        .arg(fixture.dir.join("rejected.yaml"))
        .arg("--memory-budget=64MiB")
        .output()
        .unwrap();
    envelope(&rejected, 7);
    assert!(!fixture.dir.join("c.sock").exists());
    fixture.start_with_state(include_str!("../src/default_config.yaml"), true);
    let restarted = envelope(
        &fixture.call(&[
            "mesh",
            "start",
            "--name",
            "scope",
            "--profile",
            profile.to_str().unwrap(),
        ]),
        0,
    );
    let handle = restarted["data"]["network_id"].as_str().unwrap();
    assert_eq!(
        envelope(&fixture.call(&["mesh", "status", "--network", handle]), 0)["data"]["static_nodus"]
            ["local_node_public_key"],
        created["data"]["static_nodus"]["local_node_public_key"]
    );
    envelope(&fixture.call(&["stop"]), 0);
    assert!(fixture.child.take().unwrap().wait().unwrap().success());
}

#[test]
fn v5_hello_rejects_mutation_before_request() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;
    let fixture = Fixture::new();
    let path = fixture.dir.join("c.sock");
    let listener = UnixListener::bind(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let hello = br#"{"version":5,"instance":"legacy"}"#;
        stream
            .write_all(&(hello.len() as u32).to_be_bytes())
            .unwrap();
        stream.write_all(hello).unwrap();
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
    });
    let error = envelope(&fixture.call(&["mesh", "stop", "--network", "probe"]), 7);
    assert_eq!(error["error"]["name"], "ProtocolIncompatible");
    server.join().unwrap();
}

#[test]
fn remote_options_preserve_literal_values_and_ipc_outcomes() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;
    let fixture = Fixture::new();
    let path = fixture.dir.join("alternate.sock");
    let listener = UnixListener::bind(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let server = thread::spawn(move || {
        for version in [8, 8, 9, 9, 9, 9] {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let hello =
                serde_json::to_vec(&serde_json::json!({"version":version,"instance":"fixture"}))
                    .unwrap();
            stream
                .write_all(&(hello.len() as u32).to_be_bytes())
                .unwrap();
            stream.write_all(&hello).unwrap();
            if version == 8 {
                assert_eq!(stream.read(&mut [0]).unwrap(), 0);
                continue;
            }
            let mut len = [0; 4];
            stream.read_exact(&mut len).unwrap();
            let mut request = vec![0; u32::from_be_bytes(len) as usize];
            stream.read_exact(&mut request).unwrap();
            let body: Value = serde_json::from_slice(&request).unwrap();
            let action = &body["action"];
            assert_eq!(action["network_id"], "probe");
            match action["operation"].as_str().unwrap() {
                "mesh_peer" => assert_eq!(action["public_key"], "--socket"),
                "mesh_guest_renew" => assert_eq!(action["fingerprint"], "--json"),
                "mesh_access_set" => assert_eq!(action["allow_peer_keys"][0], "--quiet"),
                "mesh_forward_start" => assert!(
                    action["access_key_file"]
                        .as_str()
                        .unwrap()
                        .ends_with("/--json")
                ),
                _ => panic!("unexpected operation"),
            }
            // 已收到变更请求但不发送回执，客户端必须报告结果未确认。
        }
    });
    // v8 只能发送问候帧，不能收到 v9 的主动连接请求。
    let connect = fixture
        .command()
        .args(["mesh", "connect", "--name", "NAS"])
        .arg("--profile")
        .arg(fixture.dir.join("mesh.yaml"))
        .arg("--socket")
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(
        envelope(&connect, 7)["error"]["name"],
        "ProtocolIncompatible"
    );
    for (args, code) in [
        (vec!["peer", "--public-key", "key", "--allow", "true"], 7),
        (vec!["peer", "--public-key", "--socket", "--allow=true"], 8),
        (
            vec![
                "guest-renew",
                "--service=ssh",
                "--fingerprint",
                "--json",
                "--extend-minutes=1",
            ],
            8,
        ),
        (
            vec![
                "access-set",
                "--service=ssh",
                "--enabled=true",
                "--allow-peer",
                "--quiet",
            ],
            8,
        ),
        (
            vec![
                "forward-start",
                "--public-key=peer",
                "--service=ssh",
                "--bind=127.0.0.1:0",
                "--access-key-file",
                "--json",
            ],
            8,
        ),
    ] {
        let out = fixture
            .command()
            .args(["mesh", args[0], "--network=probe"])
            .args(&args[1..])
            .arg("--socket")
            .arg(&path)
            .output()
            .unwrap();
        assert_eq!(
            envelope(&out, code)["error"]["name"],
            if code == 7 {
                "ProtocolIncompatible"
            } else {
                "UnconfirmedOutcome"
            }
        );
    }
    server.join().unwrap();
    for args in [
        vec![
            "admin",
            "--network",
            "probe",
            "--public-key",
            "key",
            "--allow",
            "true",
        ],
        vec!["admin", "--network", "probe", "--public-key"],
        vec![
            "admin",
            "--network",
            "probe",
            "--public-key",
            "--",
            "--allow",
            "true",
        ],
        vec![
            "guest-grant",
            "--network",
            "probe",
            "--service=ssh",
            "--ttl-minutes=1",
        ],
        vec![
            "guest-renew",
            "--network",
            "probe",
            "--service=ssh",
            "--fingerprint",
            "--",
        ],
    ] {
        let mut cmd = fixture.command();
        cmd.arg("mesh").args(args);
        envelope(&cmd.output().unwrap(), 2);
    }
    for flag in ["--access-key", "--guest-key"] {
        envelope(
            &fixture.call(&["mesh", "forward-start", flag, "forbidden"]),
            5,
        );
    }
}
