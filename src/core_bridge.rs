//! CLI 与预构建 Core 的进程接口：配置解析、预算裁决和版本溯源由独立 Core 执行。
use crate::{
    budget::ResourceBudgetConfig,
    core_process::{self, CoreProcess},
    output::CliError,
    security::resolve_authorized_path,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

/// 配置校验与摘要的目标类型（对应 `nodus config check/summary --kind`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConfigKind {
    #[default]
    Main,
    Mesh,
}

impl ConfigKind {
    pub fn parse(raw: &str) -> Result<Self, CliError> {
        match raw.trim() {
            "main" => Ok(Self::Main),
            "mesh" => Ok(Self::Mesh),
            other => Err(CliError::usage(format!(
                "Invalid --kind '{other}'. Use main or mesh."
            ))),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Mesh => "mesh",
        }
    }
}

/// 平台与阶段能力矩阵（用于 `nodus version` 输出，严格区分 Core 能力位与 CLI 当前阶段支持态）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlatformCapabilities {
    pub offline_config_check: bool,
    pub explicit_memory_budget: bool,
    pub secret_file_isolation: bool,
    pub nodus_mesh_deployment: bool,
    pub join_qr: bool,
    pub official_tailnet_deployment: bool,
}

/// Core 协议返回的只读配置摘要；不承担配置解析或业务校验。
#[derive(Debug, Serialize, Deserialize)]
pub struct CoreConfigSummary {
    pub mode: String,
    pub port: u16,
    pub system_proxy_enabled: bool,
    pub system_proxy_port: u16,
    pub lan_share_enabled: bool,
    pub lan_share_port: u16,
    pub node_count: usize,
    pub rule_count: usize,
    pub rule_provider_count: usize,
    pub dns_enabled: bool,
    pub dns_timeout_seconds: u64,
    pub geoip_enabled: bool,
    pub tun_requested: bool,
    pub tun_dns_hijack: bool,
    pub tun_dns_hijack_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rewrite_warning: Option<Value>,
}
/// CLI 版本与实际子进程握手取得的 Core 构建信息。
#[derive(Debug, Serialize, Deserialize)]
pub struct VersionReport {
    pub cli_name: String,
    pub cli_version: String,
    pub core_version: String,
    pub core_abi_version: u32,
    pub core_capability_bits: u64,
    pub core_source_commit: Option<String>,
    pub core_source_dirty: Option<bool>,
    pub core_build_id: String,
    pub target_triple: String,
    pub build_profile: String,
    pub architecture: String,
    pub host_os: String,
    pub stage: String,
    pub capabilities: PlatformCapabilities,
}
pub fn version_report() -> Result<VersionReport, CliError> {
    let mut core = CoreProcess::spawn()?;
    let mut value = core.version.clone();
    core.close()?;
    value["cli_name"] = json!(env!("CARGO_PKG_NAME"));
    value["cli_version"] = json!(env!("CARGO_PKG_VERSION"));
    value["host_os"] = json!(std::env::consts::OS);
    value["stage"] = json!("L1");
    value["capabilities"] = json!(PlatformCapabilities {
        offline_config_check: true,
        explicit_memory_budget: true,
        secret_file_isolation: true,
        nodus_mesh_deployment: true,
        join_qr: true,
        official_tailnet_deployment: true
    });
    decode(value)
}
#[derive(Debug, Serialize)]
pub struct ConfigCheckReport {
    pub valid: bool,
    pub kind: ConfigKind,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_summary: Option<CoreConfigSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh_summary: Option<Value>,
}
fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, CliError> {
    serde_json::from_value(value)
        .map_err(|_| CliError::protocol_incompatible("core-response", "Invalid Core response"))
}
fn config_call(request: Value) -> Result<Value, CliError> {
    core_process::once(request).map_err(|mut error| {
        error.phase = "config-check".into();
        error
    })
}
/// 文件权限由宿主核验；有界读取、解析与摘要均委派给独立 Core。
pub fn check_config_file(
    path: &Path,
    kind: ConfigKind,
    budget: Option<&ResourceBudgetConfig>,
) -> Result<ConfigCheckReport, CliError> {
    let resolved = resolve_authorized_path(path)?;
    let path = resolved
        .to_str()
        .ok_or_else(|| CliError::usage("Configuration path is not valid UTF-8"))?
        .to_owned();
    let (main_summary, mesh_summary) = match kind {
        ConfigKind::Main => {
            let data = config_call(
                json!({"op":"check_file","path":path,"kind":"main","memory_budget":budget.map(|b|b.memory.bytes_u64()).unwrap_or(0)}),
            )?;
            (Some(decode(data)?), None)
        }
        ConfigKind::Mesh => {
            // 同一个已核验的私有文件对象交付 Core，避免路径复读与秘密配置权限绕过。
            let bytes = if crate::config_home::default_path().is_ok_and(|path| path == resolved) {
                crate::mesh_profile_store::load_binding(&resolved)?.device_input()?
            } else {
                crate::security::read_secret_file_bytes(&resolved)?
            };
            let yaml = std::str::from_utf8(bytes.expose_bytes())
                .map_err(|_| CliError::usage("Node configuration must be UTF-8 YAML"))?;
            let data = config_call(
                json!({"op":"check_yaml","yaml":yaml,"kind":"mesh","memory_budget":budget.map(|b|b.memory.bytes_u64()).unwrap_or(0)}),
            )?;
            let summary = data
                .get("profile_summary")
                .filter(|v| v.is_object())
                .ok_or_else(|| {
                    CliError::protocol_incompatible(
                        "config-check",
                        "Core did not return a node configuration summary",
                    )
                })?
                .clone();
            (None, Some(summary))
        }
    };
    Ok(ConfigCheckReport {
        valid: true,
        kind,
        path,
        main_summary,
        mesh_summary,
    })
}
/// 内存 YAML 同样由独立 Core 校验，宿主不复制配置规则。
pub fn check_main_yaml_str(
    yaml: &str,
    budget: Option<&ResourceBudgetConfig>,
) -> Result<CoreConfigSummary, CliError> {
    decode(config_call(
        json!({"op":"check_yaml","yaml":yaml,"memory_budget":budget.map(|b|b.memory.bytes_u64()).unwrap_or(0)}),
    )?)
}
