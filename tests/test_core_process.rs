//! 通过真实 CLI 子进程验证预构建资源校验、握手拒绝与通信失联语义。
#![cfg(target_os = "linux")]
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command, time::Instant};

struct Fixture(PathBuf);
impl Fixture {
    fn new(name: &str, body: &str) -> Self {
        let path = std::env::temp_dir().join(format!("nodus-core-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let script = path.join("core");
        fs::write(&script, format!("#!/usr/bin/python3\nimport sys,json,struct,time,platform\ndef send(v):\n b=json.dumps(v).encode();sys.stdout.buffer.write(struct.pack('<I',len(b))+b);sys.stdout.buffer.flush()\n{body}\n")).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let digest = Command::new("sha256sum").arg(&script).output().unwrap();
        let digest = String::from_utf8(digest.stdout).unwrap();
        let manifest =
            json!({"files":{"core":{"sha256":digest.split_whitespace().next().unwrap()}}});
        fs::write(
            path.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        Self(path)
    }
    fn invoke(&self) -> std::process::Output {
        let configuration = self.0.join("input.yaml");
        fs::write(&configuration, "port: 7890\nrules:\n  - final,direct\n").unwrap();
        Command::new(env!("CARGO_BIN_EXE_nodus"))
            .env("NODUS_CORE_BINARY", self.0.join("core"))
            .args(["--json", "config", "check"])
            .arg(configuration)
            .output()
            .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn core_resource_digest_mismatch_is_rejected_before_execution() {
    let fixture = Fixture::new("digest", "raise RuntimeError('must not execute')");
    fs::write(
        fixture.0.join("manifest.json"),
        r#"{"files":{"core":{"sha256":"wrong"}}}"#,
    )
    .unwrap();
    let result = fixture.invoke();
    assert_eq!(result.status.code(), Some(1));
    assert!(result.stderr.is_empty());
    let body: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(body["error"]["origin"], "cli");
    assert!(body["error"]["code"].is_null());
}

#[test]
fn incompatible_core_handshake_never_accepts_a_configuration() {
    let fixture = Fixture::new(
        "handshake",
        "send({'protocol_version':999,'version':{'architecture':platform.machine(),'capabilities':['mesh-node']}})",
    );
    let result = fixture.invoke();
    assert_eq!(result.status.code(), Some(7));
    assert!(result.stderr.is_empty());
    let body: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(body["error"]["name"], "ProtocolIncompatible");
}

#[test]
fn broken_core_reply_is_unconfirmed_and_reaps_the_child() {
    let fixture = Fixture::new(
        "broken",
        "send({'protocol_version':1,'version':{'architecture':platform.machine(),'capabilities':['mesh-node']}})\nn=struct.unpack('<I',sys.stdin.buffer.read(4))[0];sys.stdin.buffer.read(n)\nsys.stdout.buffer.write(struct.pack('<I',0xffffffff));sys.stdout.buffer.flush()\ntime.sleep(60)",
    );
    let start = Instant::now();
    let result = fixture.invoke();
    assert!(start.elapsed().as_secs() < 5);
    assert_eq!(result.status.code(), Some(8));
    assert!(result.stderr.is_empty());
    let body: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(body["error"]["name"], "UnconfirmedOutcome");
    assert!(body["error"]["code"].is_null());
}

#[test]
fn core_fifo_is_rejected_without_opening_or_blocking() {
    let fixture = Fixture::new("fifo", "raise RuntimeError('must not execute')");
    let path = fixture.0.join("core");
    fs::remove_file(&path).unwrap();
    nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU).unwrap();
    let result = Command::new("timeout")
        .args(["3s", env!("CARGO_BIN_EXE_nodus"), "--json", "version"])
        .env("NODUS_CORE_BINARY", path)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(5));
    assert!(result.stderr.is_empty());
    let body: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(body["error"]["code"].is_null());
}

// 持久守护进程经过真实 IPC；替身只控制 Core 回执，不替换 CLI 生命周期或错误处理。
struct Daemon(std::process::Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
fn control(fixture: &Fixture, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_nodus"))
        .args(["--json", "--timeout=1s", "--socket"])
        .arg(fixture.0.join("daemon.sock"))
        .args(args)
        .output()
        .unwrap()
}
fn start_daemon(fixture: &Fixture) -> Daemon {
    use std::{process::Stdio, thread, time::Duration};
    let config = fixture.0.join("main.yaml");
    fs::write(&config, "rules:\n  - final,direct\n").unwrap();
    let mut daemon = Daemon(
        Command::new(env!("CARGO_BIN_EXE_nodus"))
            .env("NODUS_CORE_BINARY", fixture.0.join("core"))
            .args(["--json", "--socket"])
            .arg(fixture.0.join("daemon.sock"))
            .args(["run", "--config"])
            .arg(config)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if control(fixture, &["status"]).status.success() {
            break;
        }
        assert!(daemon.0.try_wait().unwrap().is_none(), "守护进程启动失败");
        assert!(Instant::now() < deadline, "守护进程未就绪");
        thread::sleep(Duration::from_millis(20));
    }
    daemon
}
fn running_core(name: &str, reply: &str) -> Fixture {
    // 每次只记录操作名，不记录配置、凭据或整个请求。
    let directory = std::env::temp_dir().join(format!("nodus-core-{name}-{}", std::process::id()));
    let log = serde_json::to_string(&directory.join("requests")).unwrap();
    let pid = serde_json::to_string(&directory.join("pid")).unwrap();
    Fixture::new(
        name,
        &format!(
            r#"
import os
open({pid},'w').write(str(os.getpid()))
send({{'protocol_version':1,'version':{{'architecture':platform.machine(),'capabilities':['mesh-node']}}}})
while True:
 header=sys.stdin.buffer.read(4)
 if not header: break
 n=struct.unpack('<I',header)[0];request=json.loads(sys.stdin.buffer.read(n))
 op=request['op'];operation=request.get('request',{{}}).get('operation',op)
 with open({log},'a') as log: log.write(operation+'\n')
 if op=='close':
  send({{'ok':True,'data':None}});break
 if operation=='mesh_status':
  {reply}
 elif operation=='configuration_apply_file':
  send({{'ok':True,'data':{{'success':True,'network_revision':1,'configuration_status':{{'revision':1}}}}}})
 elif operation=='configuration_status':
  send({{'ok':True,'data':{{'success':True,'configuration_status':{{'revision':1}}}}}})
 else: send({{'ok':True,'data':None}})
"#
        ),
    )
}
fn assert_unconfirmed(result: &std::process::Output) -> Value {
    assert_eq!(
        result.status.code(),
        Some(8),
        "{:?}",
        String::from_utf8_lossy(&result.stdout)
    );
    assert!(result.stderr.is_empty());
    let body: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(body["error"]["name"], "UnconfirmedOutcome");
    assert!(body["error"]["code"].is_null());
    assert!(
        body["error"]["recovery_hint"]
            .as_str()
            .unwrap()
            .contains("exit confirmed")
    );
    body
}
fn assert_daemon_exit(daemon: &mut Daemon, code: i32) {
    use std::{io::Read, thread, time::Duration};
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = daemon.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "守护进程未结束");
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(code));
    let mut stdout = String::new();
    let mut stderr = String::new();
    daemon
        .0
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();
    daemon
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(stderr.is_empty());
    let body: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(body["ok"], code == 0);
    if code == 0 {
        assert_eq!(body["data"]["state"], "stopped");
    } else {
        assert_eq!(body["error"]["exit_code"], 8);
        assert!(body.get("data").is_none());
    }
}

#[test]
fn persistent_core_fault_is_not_promoted_to_success_by_stop_or_sigterm() {
    let cases = [
        ("reply-timeout", "time.sleep(60)", false),
        ("early-eof", "sys.exit(0)", false),
        ("not-object", "send([])", false),
        (
            "oversized",
            "sys.stdout.buffer.write(struct.pack('<I',0xffffffff));sys.stdout.buffer.flush()",
            false,
        ),
        ("bad-error", "send({'ok':False,'error':{}})", false),
        ("missing-ok", "send({'data':None})", false),
        ("wrong-ok", "send({'ok':'true','data':None})", false),
        ("missing-data", "send({'ok':True})", false),
        ("signal-exit", "send({'ok':False,'error':{}})", true),
    ];
    for (name, reply, signal) in cases {
        let fixture = running_core(name, reply);
        let mut daemon = start_daemon(&fixture);
        let first_result = if name == "reply-timeout" {
            Command::new(env!("CARGO_BIN_EXE_nodus"))
                .args(["--json", "--timeout=40s", "--socket"])
                .arg(fixture.0.join("daemon.sock"))
                .args(["mesh", "status", "--network", "fault"])
                .output()
                .unwrap()
        } else {
            control(&fixture, &["mesh", "status", "--network", "fault"])
        };
        let first = assert_unconfirmed(&first_result);
        let requests = fs::read(fixture.0.join("requests")).unwrap();
        let next = assert_unconfirmed(&control(&fixture, &["status"]));
        assert_eq!(first["error"]["message"], next["error"]["message"]);
        let pid: i32 = fs::read_to_string(fixture.0.join("pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None),
            Err(nix::errno::Errno::ESRCH)
        );
        if signal {
            nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(daemon.0.id() as i32),
                nix::sys::signal::Signal::SIGTERM,
            )
            .unwrap();
        } else {
            assert_unconfirmed(&control(&fixture, &["stop"]));
        }
        assert_daemon_exit(&mut daemon, 8);
        assert_eq!(
            fs::read(fixture.0.join("requests")).unwrap(),
            requests,
            "故障后仍向 Core 写入"
        );
        assert!(!fixture.0.join("daemon.sock").exists());
    }
}

#[test]
fn normal_core_business_rejection_preserves_the_same_daemon_and_graceful_stop() {
    let fixture = running_core(
        "business",
        "send({'ok':False,'error':{'code':200019,'name':'BusinessRejected','message':'test refusal','params':{'field':'test'},'category':'configuration','issues':[],'issues_truncated':False}})",
    );
    let mut daemon = start_daemon(&fixture);
    let before: Value = serde_json::from_slice(&control(&fixture, &["status"]).stdout).unwrap();
    let rejected = control(&fixture, &["mesh", "status", "--network", "refused"]);
    assert_eq!(rejected.status.code(), Some(3));
    let body: Value = serde_json::from_slice(&rejected.stdout).unwrap();
    assert_eq!(body["error"]["code"], 200019);
    assert_eq!(body["error"]["params"]["field"], "test");
    let after = control(&fixture, &["status"]);
    assert!(after.status.success());
    let after: Value = serde_json::from_slice(&after.stdout).unwrap();
    assert_eq!(before["data"]["instance"], after["data"]["instance"]);
    assert!(control(&fixture, &["stop"]).status.success());
    assert_daemon_exit(&mut daemon, 0);
}
