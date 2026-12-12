//! `Nodus-CLI` 用户态宿主库入口。
//!
//! 职责边界：
//! - `budget`：显式内存预算解析、溢出检查与 Core 根预算交付（L0-04）；
//! - `cli`：命令行参数解析、帮助输出、全局参数优先级与命令分发（L0-02）；
//! - `core_bridge`：与 随包 Core 二进制 的受约束集成入口（版本溯源、离线配置校验与摘要）（L0-01）；
//! - `output`：确定性退出码映射表、Core 原始六位错误码保留、人类与 `--json` 机器输出渲染（L0-02）；
//! - `daemon`、`ipc`：活跃 Core 实例、信号与本地控制传输；
//! - `join_qr`：私有入网配置的 SVG 二维码导出；
//! - `deployment`：协调服务邀请管理及官方 tailscaled 独立实例部署；
//! - `config_home`：宿主管理的默认配置定位与初始化；
//! - `security`：私有目录与 `0600` 密钥文件权限核验、受控环境变量读取与 `Zeroizing` 凭据托管（L0-03）。

#[cfg(not(target_os = "linux"))]
compile_error!("Nodus CLI requires a Linux build target and runtime.");

#[cfg(target_os = "linux")]
pub mod budget;
#[cfg(target_os = "linux")]
pub mod cli;
#[cfg(target_os = "linux")]
pub mod core_bridge;
#[cfg(target_os = "linux")]
pub mod core_process;
#[cfg(target_os = "linux")]
pub mod output;
#[cfg(target_os = "linux")]
pub mod security;

#[cfg(target_os = "linux")]
mod config_home;
#[cfg(target_os = "linux")]
pub mod control;
#[cfg(target_os = "linux")]
mod daemon;
#[cfg(target_os = "linux")]
mod ipc;
#[cfg(target_os = "linux")]
mod mesh_profile_store;

#[cfg(target_os = "linux")]
mod join_qr;

#[cfg(target_os = "linux")]
mod deployment;
