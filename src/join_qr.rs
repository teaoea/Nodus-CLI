//! 入网配置的离线二维码导出。只生成用户显式请求的私有文件，不复制节点身份。
use crate::{output::CliError, security};
use qrcodegen::{QrCode, QrCodeEcc};
use serde_json::{Value, json};
use std::{
    fmt::Write as _,
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
};
use zeroize::Zeroizing;

pub(crate) fn export(input: &Path, output: &Path) -> Result<Value, CliError> {
    let bytes = security::read_secret_file_bytes(input)?;
    let mut value: Value = serde_json::from_slice(bytes.expose_bytes())
        .map_err(|_| CliError::usage("Invalid join configuration JSON"))?;
    // 兼容 Core 启动文件与 App 的既有导入格式。只投影入网字段，不导出身份或控制授权计划。
    if let Some(directory) = value.get("directory") {
        value = json!({"kind":"nodus", "name":value["name"], "network_id":value["network_id"],
            "directory_url":directory["url"], "authority_key":directory["authority_public_key"],
            "minimum_revision":directory["minimum_revision"], "bind":value["bind"],
            "registration":value["registration"], "rendezvous":value["rendezvous"]});
    }
    let mut projected = serde_json::Map::new();
    for key in [
        "kind",
        "name",
        "network_id",
        "directory_url",
        "authority_key",
        "minimum_revision",
        "bind",
        "rendezvous",
        "path_probe_interval_seconds",
    ] {
        if let Some(field) = value.get(key) {
            projected.insert(key.into(), field.clone());
        }
    }
    if let Some(registration) = value.get("registration").filter(|r| !r.is_null()) {
        projected.insert(
            "registration".into(),
            json!({"url":registration["url"],"key":registration["key"]}),
        );
    }
    value = Value::Object(projected);
    if value["kind"] != "nodus"
        || !["network_id", "directory_url", "authority_key", "bind"]
            .iter()
            .all(|key| value[*key].as_str().is_some_and(|s| !s.is_empty()))
        || value["minimum_revision"].as_u64().is_none()
    {
        return Err(CliError::usage(
            "A complete Nodus join configuration is required. A node identity file cannot generate a QR code.",
        ));
    }
    let payload = Zeroizing::new(
        serde_json::to_string(&value)
            .map_err(|_| CliError::usage("Cannot encode the join configuration"))?,
    );
    let qr = QrCode::encode_text(&payload, QrCodeEcc::Medium)
        .map_err(|_| CliError::usage("Join configuration exceeds QR capacity"))?;
    let side = qr.size() + 8; // QR 标准静区四个模块。
    let mut svg = Zeroizing::new(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {side} {side}\" shape-rendering=\"crispEdges\"><rect width=\"100%\" height=\"100%\" fill=\"white\"/><path fill=\"black\" d=\""
    ));
    for y in 0..qr.size() {
        for x in 0..qr.size() {
            if qr.get_module(x, y) {
                write!(&mut *svg, "M{},{}h1v1h-1z", x + 4, y + 4)
                    .map_err(|_| CliError::usage("QR encoding failed"))?;
            }
        }
    }
    svg.push_str("\"/></svg>\n");
    let output = security::resolve_authorized_path(output)?;
    let parent = output
        .parent()
        .ok_or_else(|| CliError::usage("Output path has no parent directory"))?;
    security::verify_private_directory(parent)?;
    let stage = parent.join(format!(".nodus-qr-{}", crate::ipc::identity()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&stage)
            .map_err(|e| crate::ipc::transport_error("qr-export", e))?;
        file.write_all(svg.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|e| crate::ipc::transport_error("qr-export", e))?;
        fs::hard_link(&stage, &output).map_err(|e| crate::ipc::transport_error("qr-publish", e))?;
        Ok(
            json!({"output":output,"format":"svg","modules":qr.size(),"contains_credentials":value.pointer("/registration/key").and_then(Value::as_str).is_some()}),
        )
    })();
    let _ = fs::remove_file(stage);
    result
}
