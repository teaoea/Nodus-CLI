//! Linux/systemd 故障集成：通过真实安装脚本验证未发布状态可重试、旧服务恢复需通过 IPC。
//! 升级夹具同时覆盖迁移缺失时保留原活动节点，以及显式准备 YAML 后恢复预期身份。
//! 仅在显式 --ignored 下运行；需要隔离 Linux 的 root，所有实例和账号均为本轮独占。
#![cfg(target_os = "linux")]
use std::process::Command;

fn run_fixture(mode: &str) {
    let result = Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/systemd_installers.py"
        ))
        .arg(mode)
        .arg(env!("CARGO_BIN_EXE_nodus"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    print!("{}", String::from_utf8_lossy(&result.stdout));
}
#[test]
#[ignore = "需要隔离 Linux/systemd root，创建并清理独占测试实例"]
fn tailnet_first_install_prepublication_failures_can_retry_without_losing_other_state() {
    run_fixture("tailnet");
}
#[test]
#[ignore = "需要隔离 Linux/systemd root，创建并清理独占测试实例"]
fn rollback_requires_old_ipc_readiness_and_preserves_material_on_failure() {
    run_fixture("rollback");
}
