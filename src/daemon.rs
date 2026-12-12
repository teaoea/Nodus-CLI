//! 前台实例生命周期。一个控制循环串行调用 Core，配置提交和关闭共享这一所有权。
use crate::core_process::CoreProcess;
use crate::{
    budget::ResourceBudgetConfig,
    control::Action,
    ipc::{self, Endpoint, Outcome, Reply, VERSION},
    output::{CliError, JsonErrorEnvelope},
    security::{read_secret_file_string, resolve_authorized_path},
};
use nix::{
    poll::{PollFd, PollFlags, PollTimeout, poll},
    sys::{
        pthread::pthread_kill,
        signal::{SigSet, Signal},
    },
};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsFd,
        unix::{fs::OpenOptionsExt, net::UnixStream, thread::JoinHandleExt},
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Instant,
};

pub(crate) fn run(
    path: PathBuf,
    default_socket: bool,
    configuration: &Path,
    budget: Option<ResourceBudgetConfig>,
) -> Result<Outcome, CliError> {
    let signals = Signals::new()?;
    let mut endpoint = Endpoint::bind(path, default_socket)?;
    let mut core = CoreProcess::open(budget.map(|b| b.memory.bytes_u64()))?;
    let instance = ipc::identity();
    let result: Result<_, CliError> = (|| {
        let mut state = State {
            core: &mut core,
            revision: 0,
            networks: Default::default(),
            log_request: 0,
            path: configuration.to_owned(),
            started: Instant::now(),
            instance: &instance,
            memory: budget.map(|value| value.memory.bytes_u64()),
            reload_error: None,
        };
        state.apply(configuration, None)?;
        if let Some(binding) = crate::mesh_profile_store::startup(configuration)? {
            let input = binding.device_input()?;
            let reply = state
                .core
                .start_nodus_from_deployment(
                    input.expose_bytes(),
                    &binding.name,
                    binding.bind,
                    binding.expected_public_key.as_deref(),
                )
                .map_err(|error| core_error("mesh-autostart", error))?;
            state.remember(&reply)?;
        }
        let credentials = ipc::credential_runtime()?;
        loop {
            match signals.wait(&endpoint)? {
                Event::Stop => return Ok((state.revision, None)),
                Event::Reload => {
                    let path = state.path.clone();
                    state.reload_error = state
                        .apply(&path, Some(state.revision))
                        .err()
                        .map(|err| JsonErrorEnvelope::from_cli_error(&err).error);
                }
                Event::Connection => {
                    let (stream, _) = endpoint
                        .listener
                        .accept()
                        .map_err(|e| ipc::transport_error("ipc-accept", e))?;
                    let Ok(mut stream) = ipc::verify_peer(stream, &credentials) else {
                        continue;
                    };
                    let Ok(request) = ipc::receive(&mut stream, &instance) else {
                        continue;
                    };
                    let result = if request.version != VERSION || request.instance != instance {
                        Err(CliError::protocol_incompatible(
                            "ipc-generation",
                            "Request protocol or instance generation mismatch",
                        ))
                    } else if signals.stopping() {
                        Err(CliError::ipc_timeout("ipc-request"))
                    } else if request.id.is_empty() {
                        Err(CliError::usage("Missing IPC request ID"))
                    } else if request.action == Action::Stop {
                        return Ok((state.revision, Some((stream, request.id))));
                    } else {
                        state.execute(request.action)
                    };
                    let _ = ipc::reply(
                        &mut stream,
                        &Reply {
                            version: VERSION,
                            instance: instance.clone(),
                            id: request.id,
                            result: result.map_err(|e| JsonErrorEnvelope::from_cli_error(&e).error),
                        },
                    );
                }
            }
        }
    })();
    let closed = core.close().map_err(|e| core_error("daemon-close", e));
    let removed = endpoint.remove();
    let (revision, waiter) = match result {
        Ok(result) => result,
        Err(mut failure) => {
            if let Some(cleanup) = closed.err().or_else(|| removed.err()) {
                failure.recovery_hint = Some(format!(
                    "Cleanup failed [{}]: {}",
                    cleanup.phase, cleanup.message
                ));
            }
            return Err(failure);
        }
    };
    let outcome = closed.and(removed).map(|()| Outcome {
        revision: Some(revision),
        data: json!({"instance": instance, "state": "stopped"}),
    });
    if let Some((mut stream, id)) = waiter {
        let _ = ipc::reply(
            &mut stream,
            &Reply {
                version: VERSION,
                instance,
                id,
                result: match &outcome {
                    Ok(outcome) => Ok(Outcome {
                        revision: outcome.revision,
                        data: outcome.data.clone(),
                    }),
                    Err(error) => Err(JsonErrorEnvelope::from_cli_error(error).error),
                },
            },
        );
    }
    outcome
}

fn binding_failure(
    mut primary: CliError,
    network: &str,
    stopped: Result<Value, CliError>,
) -> CliError {
    let failure = stopped.err();
    let detail = match &failure {
        Some(error) => format!(
            "Rollback shutdown unconfirmed ({}, {}). Check the node with status.",
            error.phase, error.name
        ),
        None => "Rollback shutdown confirmed".to_owned(),
    };
    primary.core_params = Some(json!({
        "network_id":network,"binding_phase":primary.phase,
        "compensation":{"operation":"mesh_network_stop","confirmed":failure.is_none(),
            "error":failure.as_ref().map(|e| JsonErrorEnvelope::from_cli_error(e).error)}
    }));
    primary.phase = "mesh-binding-save".into();
    primary.recovery_hint = Some(format!(
        "Node {network} {detail}. {}",
        primary.recovery_hint.as_deref().unwrap_or_default()
    ));
    primary
}
fn core_error(phase: &'static str, mut error: CliError) -> CliError {
    error.phase = phase.into();
    error
}

struct State<'a> {
    core: &'a mut CoreProcess,
    revision: u64,
    networks: std::collections::BTreeSet<String>,
    log_request: u64,
    path: PathBuf,
    started: Instant,
    instance: &'a str,
    memory: Option<u64>,
    reload_error: Option<crate::output::JsonErrorBody>,
}

/// 签发前固定父目录和匿名文件。任何失败都只关闭自己的描述符，不按用户路径清理。
struct GuestOutput<'a> {
    path: &'a Path,
    directory: fs::File,
    file: fs::File,
}

impl<'a> GuestOutput<'a> {
    fn prepare(path: &'a Path) -> Result<Self, CliError> {
        use nix::fcntl::{AtFlags, OFlag, openat};
        use nix::sys::stat::{Mode, fstatat};
        use std::os::unix::fs::MetadataExt;
        let parent = path
            .parent()
            .ok_or_else(|| CliError::usage("Output path has no parent directory"))?;
        let parent = crate::security::verify_private_directory(parent)?;
        let failure = |e| CliError::io("guest-output-create", e);
        let directory = OpenOptions::new()
            .read(true)
            .custom_flags((OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW).bits())
            .open(parent)
            .map_err(failure)?;
        let meta = directory.metadata().map_err(failure)?;
        if meta.uid() != nix::unistd::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
            return Err(CliError::secret_policy(
                "guest-output-create",
                "Unsafe output directory",
            ));
        }
        let name = path
            .file_name()
            .ok_or_else(|| CliError::usage("Missing output filename"))?;
        match fstatat(&directory, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
            Err(nix::errno::Errno::ENOENT) => {}
            Ok(_) => {
                return Err(CliError::deployment_failed(
                    "guest-output-create",
                    "Output already exists. No guest key was issued.",
                ));
            }
            Err(e) => return Err(failure(e.into())),
        }
        let file = openat(
            &directory,
            ".",
            OFlag::O_TMPFILE | OFlag::O_WRONLY | OFlag::O_CLOEXEC,
            Mode::S_IRUSR | Mode::S_IWUSR,
        )
        .map_err(|e| failure(e.into()))?;
        Ok(Self {
            path,
            directory,
            file: file.into(),
        })
    }

    // linkat 从本次打开的文件发布，不覆盖在等待 Core 期间出现的目标。
    fn deliver(
        &mut self,
        mesh: &Value,
        network: &str,
        service: crate::control::RemoteAccessService,
    ) -> Result<Value, CliError> {
        use nix::fcntl::{AT_FDCWD, AtFlags};
        use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
        let grant = &mesh["remote_access_guest"];
        let service = match service {
            crate::control::RemoteAccessService::Ssh => "ssh",
            crate::control::RemoteAccessService::RemoteDesktop => "remote_desktop",
        };
        let fp = grant["fingerprint"].as_str().filter(|s| !s.is_empty());
        let failure = |step: &str, cause: io::Error, published: bool| {
            let status = if published {
                "Published but not confirmed. No path was removed."
            } else {
                "Not published. Anonymous output discarded."
            };
            let mut err = CliError::deployment_failed(
                "guest-delivery",
                format!("Guest key issued. Delivery failed at {step}: {cause}. {status}"),
            );
            err.core_params = Some(json!({
                "network_id": network,
                "service": service,
                "fingerprint": fp,
                "issued": true,
                "published": published,
                "step": step,
                "os_error": cause.raw_os_error(),
                "cleanup": if published {"no_unlink"} else {"anonymous_file_discarded"}
            }));
            err.recovery_hint = Some(match fp {
                Some(id) => format!(
                    "Do not reissue automatically. Revoke only this grant with nodus mesh guest-revoke --network {network} --service {service} --fingerprint {id}"
                ),
                None => format!(
                    "Check access-status for network {network}, service {service}. Fingerprint unavailable. Do not revoke all grants or reissue automatically."
                ),
            });
            err
        };
        let key = grant["guest_key"]
            .as_str()
            .filter(|s| !s.is_empty() && fp.is_some())
            .ok_or_else(|| failure("receipt", io::ErrorKind::InvalidData.into(), false))?;
        self.file
            .write_all(key.as_bytes())
            .map_err(|e| failure("write", e, false))?;
        self.file
            .sync_all()
            .map_err(|e| failure("file-sync", e, false))?;
        let name = self
            .path
            .file_name()
            .ok_or_else(|| failure("publish", io::ErrorKind::InvalidInput.into(), false))?;
        // 如果等待期间父目录移走，不能将凭据发布到旧目录。
        let parent = self
            .path
            .parent()
            .ok_or_else(|| failure("publish", io::ErrorKind::InvalidInput.into(), false))?;
        let current = fs::symlink_metadata(parent).map_err(|e| failure("publish", e, false))?;
        let pinned = self
            .directory
            .metadata()
            .map_err(|e| failure("publish", e, false))?;
        if current.dev() != pinned.dev()
            || current.ino() != pinned.ino()
            || current.uid() != nix::unistd::geteuid().as_raw()
            || current.mode() & 0o077 != 0
        {
            return Err(failure(
                "publish",
                io::Error::other("Output directory changed"),
                false,
            ));
        }
        let source = format!("/proc/self/fd/{}", self.file.as_raw_fd());
        nix::unistd::linkat(
            AT_FDCWD,
            source.as_str(),
            &self.directory,
            name,
            AtFlags::AT_SYMLINK_FOLLOW,
        )
        .map_err(|e| failure("publish", e.into(), false))?;
        self.directory
            .sync_all()
            .map_err(|e| failure("directory-sync", e, true))?;
        let actual = fs::symlink_metadata(self.path).map_err(|e| failure("verify", e, true))?;
        let owned = self
            .file
            .metadata()
            .map_err(|e| failure("verify", e, true))?;
        if actual.dev() != owned.dev()
            || actual.ino() != owned.ino()
            || actual.nlink() != 1
            || actual.mode() & 0o777 != 0o600
            || actual.len() != key.len() as u64
        {
            return Err(failure(
                "verify",
                io::Error::other("Output changed during delivery"),
                true,
            ));
        }
        Ok(
            json!({"network_id":network,"remote_access_guest":{"service":service,"fingerprint":fp,"ttl_minutes":grant["ttl_minutes"]}}),
        )
    }
}

impl State<'_> {
    fn request(
        &mut self,
        operation: &str,
        mut fields: Value,
        phase: &'static str,
    ) -> Result<Value, CliError> {
        fields["operation"] = json!(operation);
        let mut response = self
            .core
            .request(fields)
            .map_err(|e| core_error(phase, e))?;
        if response["success"] == true {
            return Ok(response);
        }
        crate::core_process::wipe(&mut response);
        Err(CliError::protocol_incompatible(
            phase,
            "Core did not confirm success",
        ))
    }

    fn core_result(&mut self, operation: &str, fields: Value) -> Result<Value, CliError> {
        self.request(operation, fields, "daemon-operation")
    }

    fn field(&mut self, operation: &str, options: Value, name: &str) -> Result<Value, CliError> {
        Ok(self.core_result(operation, options)?[name].take())
    }

    fn config_view(&mut self) -> Result<Value, CliError> {
        let mut result = self.field("configuration_status", json!({}), "configuration_status")?;
        result["path"] = json!(self.path);
        Ok(result)
    }

    fn apply(&mut self, source: &Path, expected: Option<u64>) -> Result<Outcome, CliError> {
        if !source.is_absolute() {
            return Err(CliError::usage("Configuration path must be absolute"));
        }
        let source = resolve_authorized_path(source)?;
        // Core 对实际读取并提交的候选文档实施 Mesh 部署约束。
        let response = self.request(
            "configuration_apply_file",
            json!({
                "path": source, "expected_revision": expected,
            }),
            "config-apply",
        )?;
        let revision = response["network_revision"]
            .as_u64()
            .ok_or_else(CliError::ipc_unconfirmed)?;
        self.revision = revision;
        self.path = source;
        self.reload_error = None;
        let mut data = response["configuration_status"].clone();
        data["path"] = json!(self.path);
        Ok(Outcome {
            revision: Some(revision),
            data,
        })
    }

    fn remember(&mut self, reply: &Value) -> Result<(), CliError> {
        let id = reply["network_id"]
            .as_str()
            .ok_or_else(|| CliError::ipc_unconfirmed())?;
        self.networks.insert(id.to_owned());
        Ok(())
    }
    fn status(&mut self) -> Result<Value, CliError> {
        let mut nodes = Vec::new();
        for id in self.networks.clone() {
            nodes.push(self.field("mesh_status", json!({"network_id":id}), "mesh")?);
        }
        Ok(json!({
            "nodes":nodes,
            "instance": self.instance, "state": "running",
            "uptime_ms": self.started.elapsed().as_millis() as u64,
            "configuration": self.config_view()?,
            "root_memory_budget_bytes": self.memory, "root_memory_used_bytes": null,
            "last_reload_error": self.reload_error,
        }))
    }

    fn execute(&mut self, action: Action) -> Result<Outcome, CliError> {
        let data = match action {
            Action::Status => self.status()?,
            Action::Stop => return Err(CliError::usage("The control loop must handle shutdown")),
            Action::ConfigCurrent => self.config_view()?,
            Action::ConfigApply {
                path,
                expected_revision,
            } => {
                return self.apply(&path, Some(expected_revision.unwrap_or(self.revision)));
            }
            Action::ConfigReload => return self.apply(&self.path.clone(), Some(self.revision)),
            Action::MeshConnect { profile, name } => {
                let bytes = crate::mesh_profile_store::profile_bytes(&profile)?;
                let text = std::str::from_utf8(bytes.expose_bytes())
                    .map_err(|_| CliError::usage("Node configuration must be UTF-8 YAML"))?;
                let reply = self.field(
                    "mesh_profile_connect",
                    json!({"profile_yaml":text, "name":name}),
                    "mesh",
                )?;
                self.remember(&reply)?;
                reply
            }
            Action::MeshStart { profile, name, bind } => {
                let binding = crate::mesh_profile_store::select(profile.path(), &name, bind.as_deref())?;
                let input = binding.input(&profile)?;
                let reply = self.core.start_nodus_from_deployment(
                    input.expose_bytes(),
                    &binding.name,
                    binding.bind,
                    binding.expected_public_key.as_deref(),
                ).map_err(|e| core_error("mesh-start", e))?;
                self.remember(&reply)?;
                if let Err(error) = crate::mesh_profile_store::save_binding(profile.path(), binding) {
                    let network = reply["network_id"].as_str().ok_or_else(CliError::ipc_unconfirmed)?;
                    let stopped = self.request(
                        "mesh_network_stop", json!({"network_id":network}), "mesh-stop",
                    );
                    if stopped.is_ok() {
                        self.networks.remove(network);
                    }
                    return Err(binding_failure(error, network, stopped));
                }
                reply
            }
            Action::MeshStatus { network_id } => {
                self.field("mesh_status", json!({"network_id":network_id}), "mesh")?
            }
            Action::MeshHandshake { network_id, public_key } => {
                self.field("mesh_nodus_static", json!({"network_id":network_id,"request":{"action":"handshake","public_key":public_key}}), "mesh")?
            }
            Action::MeshAdministrators { network_id } => self.field(
                "mesh_nodus_static",
                json!({"network_id":network_id, "request":{"action":"administrators"}}),
                "mesh",
            )?,
            Action::MeshPeer { network_id, public_key, endpoint, allow } => {
                self.field("mesh_nodus_static", json!({"network_id":network_id,"request":{"action":"peer_set","public_key":public_key,"endpoint":endpoint,"allow":allow}}), "mesh")?
            }
            Action::MeshStop { network_id } => {
                let reply = self.field("mesh_network_stop", json!({"network_id":network_id}), "mesh")?;
                self.networks.remove(&network_id);
                reply
            }
            Action::MeshAccessStatus { network_id } => self.field(
                "mesh_nodus_static",
                json!({"network_id": network_id, "request": {"action": "remote_access_status"}}),
                "mesh",
            )?,
            Action::MeshAccessSet {
                network_id,
                service,
                enabled,
                target,
                desktop_protocol,
                allow_peer_keys,
            } => self.field(
                "mesh_nodus_static",
                json!({
                    "network_id": network_id,
                    "request": {
                        "action": "remote_access_configure",
                        "service": service,
                        "enabled": enabled,
                        "target": target,
                        "desktop_protocol": desktop_protocol,
                        "allow_peer_keys": allow_peer_keys
                    }
                }),
                "mesh",
            )?,
            Action::MeshGuestGrant {
                network_id,
                service,
                ttl_minutes,
                output,
            } => {
                let mut destination = GuestOutput::prepare(&output)?;
                let delivered = self.field(
                    "mesh_nodus_static",
                    json!({
                        "network_id": network_id,
                        "request": {
                            "action": "remote_access_guest_grant",
                            "service": service,
                            "ttl_minutes": ttl_minutes
                        }
                    }),
                    "mesh",
                ).and_then(|mut mesh| {
                    let result = destination.deliver(&mesh, &network_id, service);
                    crate::core_process::wipe(&mut mesh);
                    result
                });
                delivered?
            }
            Action::MeshGuestRenew {
                network_id,
                service,
                fingerprint,
                extend_minutes,
            } => self.field(
                "mesh_nodus_static",
                json!({
                    "network_id": network_id,
                    "request": {
                        "action": "remote_access_guest_renew",
                        "service": service,
                        "fingerprint": fingerprint,
                        "extend_minutes": extend_minutes
                    }
                }),
                "mesh",
            )?,
            Action::MeshGuestRevoke {
                network_id,
                service,
                fingerprint,
            } => self.field(
                "mesh_nodus_static",
                json!({
                    "network_id": network_id,
                    "request": {
                        "action": "remote_access_guest_revoke",
                        "service": service,
                        "fingerprint": fingerprint
                    }
                }),
                "mesh",
            )?,
            Action::MeshAccessQuery {
                network_id,
                public_key,
                timeout_ms,
            } => {
                crate::control::validate_query(timeout_ms, None)?;
                self.field(
                    "mesh_nodus_static",
                    json!({
                        "network_id": network_id,
                        "request": {
                            "action": "remote_access_query",
                            "public_key": public_key,
                            "timeout_ms": timeout_ms
                        }
                    }),
                    "mesh",
                )?
            }
            Action::MeshForwardStart {
                network_id,
                public_key,
                service,
                bind,
                access_key_file,
            } => {
                let secret = access_key_file
                    .as_deref()
                    .map(read_secret_file_string)
                    .transpose()?;
                let access_key = secret.as_ref().map(|s| s.expose_str().trim());
                self.field(
                    "mesh_nodus_static",
                    json!({
                        "network_id": network_id,
                        "request": {
                            "action": "remote_access_forward_start",
                            "public_key": public_key,
                            "service": service,
                            "bind": bind,
                            "access_key": access_key
                        }
                    }),
                    "mesh",
                )?
            }
            Action::MeshForwardStop {
                network_id,
                forward_id,
            } => self.field(
                "mesh_nodus_static",
                json!({
                    "network_id": network_id,
                    "request": {
                        "action": "remote_access_forward_stop",
                        "forward_id": forward_id
                    }
                }),
                "mesh",
            )?,
            Action::MeshForwards { network_id } => self.field(
                "mesh_nodus_static",
                json!({"network_id": network_id, "request": {"action": "remote_access_forwards"}}),
                "mesh",
            )?,
            Action::LogsConfigure{channel,enabled}=>{
                self.log_request=self.log_request.checked_add(1).ok_or_else(||CliError::usage("Log request IDs exhausted"))?;
                self.core_result("log",json!({"request":{"action":"configure","schema_version":1,"request_id":self.log_request,"channel":channel.core(),"enabled":enabled}}))?
            }
            Action::LogsRead{channel}=>self.core_result("log",json!({"request":{"action":"read","channel":channel.core()}}))?,
            Action::LogsStatus => {
                self.core_result("log", json!({"request":{"action":"status"}}))?
            }
            Action::DiagExport { path } => {
                // 仅持久化 CLI 自己的状态和预算字段。
                let data = json!({"instance": self.instance, "revision": self.revision,
                    "root_memory_budget_bytes": self.memory,
                    "configuration": self.config_view()?,
                    "logging": self.core_result("log",json!({"request":{"action":"status"}}))?
                });
                export(&path, &data)?;
                json!({"path":path})
            }
        };
        Ok(Outcome {
            revision: Some(self.revision),
            data,
        })
    }
}

fn export(path: &Path, data: &Value) -> Result<(), CliError> {
    if !path.is_absolute() {
        return Err(CliError::usage("Diagnostic output path must be absolute"));
    }
    let path = resolve_authorized_path(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| CliError::usage("Diagnostic output path has no parent directory"))?;
    let stage = parent.join(format!(".nodus-diag-{}", ipc::identity()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&stage)
        .map_err(|e| ipc::transport_error("diag-export", e))?;
    let result = (|| {
        serde_json::to_writer(&mut file, data).map_err(io::Error::other)?;
        file.sync_all()?;
        fs::hard_link(&stage, &path)
    })();
    let cleanup = fs::remove_file(&stage);
    result
        .and(cleanup)
        .map_err(|e| ipc::transport_error("diag-export", e))
}

enum Event {
    Connection,
    Reload,
    Stop,
}

/// 在初始化 Core 前屏蔽信号，由一个可回收的工作线程转成控制循环事件。
struct Signals {
    events: UnixStream,
    done: Arc<AtomicBool>,
    stop_requested: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
    previous: SigSet,
}

impl Signals {
    fn new() -> Result<Self, CliError> {
        let phase = "daemon-signals";
        let map = |err: nix::errno::Errno| ipc::transport_error(phase, err.into());
        let mut set = SigSet::empty();
        set.add(Signal::SIGINT);
        set.add(Signal::SIGTERM);
        set.add(Signal::SIGHUP);
        let previous = SigSet::thread_get_mask().map_err(map)?;
        let (events, mut send) = UnixStream::pair().map_err(|e| ipc::transport_error(phase, e))?;
        send.set_nonblocking(true)
            .map_err(|e| ipc::transport_error(phase, e))?;
        set.thread_block().map_err(map)?;
        let mut signals = Self {
            events,
            done: Arc::new(AtomicBool::new(false)),
            stop_requested: Arc::new(AtomicBool::new(false)),
            worker: None,
            previous,
        };
        let done = signals.done.clone();
        let stop_requested = signals.stop_requested.clone();
        let worker = thread::Builder::new()
            .name("nodus-signals".into())
            .spawn(move || {
                while let Ok(signal) = set.wait() {
                    if done.load(Ordering::Acquire) {
                        return;
                    }
                    if signal == Signal::SIGHUP {
                        let _ = send.write(&[1]);
                    } else {
                        stop_requested.store(true, Ordering::Release);
                        return; // EOF 始终唤醒控制循环，含信号队列已满的情况。
                    }
                }
            })
            .map_err(|e| ipc::transport_error(phase, e))?;
        signals.worker = Some(worker);
        Ok(signals)
    }

    fn stopping(&self) -> bool {
        self.stop_requested.load(Ordering::Acquire)
    }

    fn wait(&self, endpoint: &Endpoint) -> Result<Event, CliError> {
        let mut fds = [
            PollFd::new(self.events.as_fd(), PollFlags::POLLIN),
            PollFd::new(endpoint.listener.as_fd(), PollFlags::POLLIN),
        ];
        loop {
            match poll(&mut fds, PollTimeout::NONE) {
                Ok(_) => break,
                Err(nix::errno::Errno::EINTR) => continue,
                Err(err) => return Err(ipc::transport_error("daemon-wait", err.into())),
            }
        }
        let received = fds[0].revents().unwrap_or_else(PollFlags::empty);
        if received.intersects(PollFlags::POLLHUP | PollFlags::POLLERR | PollFlags::POLLNVAL) {
            return Ok(Event::Stop);
        }
        if received.contains(PollFlags::POLLIN) {
            let mut wakeup = [0; 256];
            let count = (&self.events)
                .read(&mut wakeup)
                .map_err(|e| ipc::transport_error("daemon-signals", e))?;
            return Ok(if count == 0 {
                Event::Stop
            } else {
                Event::Reload
            });
        }
        Ok(Event::Connection)
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.done.store(true, Ordering::Release);
            if !worker.is_finished() {
                let _ = pthread_kill(
                    worker.as_pthread_t() as nix::sys::pthread::Pthread,
                    Signal::SIGTERM,
                );
            }
            let _ = worker.join();
        }
        let _ = self.previous.thread_set_mask();
    }
}

#[cfg(test)]
#[test]
fn binding_error_survives_failed_stop_and_ipc() {
    let original = CliError::usage("Binding table limit exceeded");
    let stop = CliError::deployment_failed("mesh-stop", "Still open");
    let result = binding_failure(original.clone(), "test-handle", Err(stop));
    let roundtrip = CliError::from_ipc(JsonErrorEnvelope::from_cli_error(&result).error);
    assert_eq!(roundtrip.message, original.message);
    assert_eq!(roundtrip.phase, "mesh-binding-save");
    let params = roundtrip.core_params.as_ref().unwrap();
    assert_eq!(params["network_id"], "test-handle");
    assert_eq!(params["compensation"]["confirmed"], false);
    assert_eq!(params["compensation"]["error"]["phase"], "mesh-stop");
    assert_eq!(params["compensation"]["error"]["message"], "Still open");
}

#[cfg(test)]
#[test]
fn guest_delivery_failure_never_includes_the_secret() {
    let mut output = GuestOutput {
        path: Path::new("/dev/full"),
        directory: fs::File::open("/dev").unwrap(),
        file: OpenOptions::new().write(true).open("/dev/full").unwrap(),
    };
    let mesh = json!({"remote_access_guest":{"guest_key":"test-secret","fingerprint":"test-fp"}});
    let error = output
        .deliver(
            &mesh,
            "test-handle",
            crate::control::RemoteAccessService::Ssh,
        )
        .unwrap_err();
    let envelope = JsonErrorEnvelope::from_cli_error(&error);
    assert!(
        !serde_json::to_string(&envelope)
            .unwrap()
            .contains("test-secret")
    );
    let error = CliError::from_ipc(envelope.error);
    assert_eq!(error.phase, "guest-delivery");
    assert_eq!(error.core_params.as_ref().unwrap()["step"], "write");
    assert_eq!(
        error.core_params.as_ref().unwrap()["os_error"],
        nix::errno::Errno::ENOSPC as i32
    );
    assert!(
        error
            .recovery_hint
            .as_ref()
            .unwrap()
            .contains("--network test-handle --service ssh --fingerprint test-fp")
    );
}
