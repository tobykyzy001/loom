use crate::binding::{prepare_owned_directory, Bindings};
use crate::client::{HeartbeatPayload, NodeClient};
use crate::executor;
use crate::identity::Identity;
use crate::state::StateStore;
use crate::wire::Assignment;
use anyhow::{bail, Context, Result};
use loom_protocol::NodeStatus;
use serde_json::{json, Value};

use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct NodeOptions {
    pub coordinator: String,
    pub state_dir: PathBuf,
    pub artifact_dir: PathBuf,
    pub bindings: Bindings,
    pub wait_seconds: u64,
    pub enrollment_code: Option<String>,
    /// Explicit origin Node ID to numeric loopback listener; default denies direct input.
    pub direct_peers: std::collections::BTreeMap<String, String>,
    /// Read-only scan roots for `discovered_workspaces`; never execution authority.
    pub workspace_scan_roots: Vec<PathBuf>,
    /// `--offline-exit-after-days` limit; `None` disables the watchdog.
    pub offline_exit_after_seconds: Option<u64>,
    /// Explicitly enabled ACP Agent profiles (workers[] snapshots only in 2A).
    pub acp_agents: Vec<crate::config::AcpAgentConfig>,
    /// Whether to probe `PATH` for candidate ACP CLIs (`detected_agents`).
    pub probe_acp_agents: bool,
    /// Empty ACP session reclamation threshold reserved for the ACP driver.
    pub acp_idle_ttl_seconds: u64,
}

impl NodeOptions {
    /// Convenience constructor preserving every legacy field with Phase 2
    /// defaults (no scan roots, 7-day watchdog, no ACP agents, probe enabled).
    pub fn new(
        coordinator: String,
        state_dir: PathBuf,
        artifact_dir: PathBuf,
        bindings: Bindings,
        wait_seconds: u64,
        enrollment_code: Option<String>,
        direct_peers: std::collections::BTreeMap<String, String>,
    ) -> Self {
        Self {
            coordinator,
            state_dir,
            artifact_dir,
            bindings,
            wait_seconds,
            enrollment_code,
            direct_peers,
            workspace_scan_roots: Vec::new(),
            offline_exit_after_seconds: Some(7 * 86_400),
            acp_agents: Vec::new(),
            probe_acp_agents: true,
            acp_idle_ttl_seconds: crate::config::DEFAULT_ACP_IDLE_TTL_SECONDS,
        }
    }
}

pub struct LocalNodeRunner {
    // The OS releases this advisory lock on drop, even when the owner crashes.
    // Opening the same owned state directory twice during this lifetime refuses.
    _state_lock: std::fs::File,
    options: NodeOptions,
    client: NodeClient,
    identity: Identity,
    state: StateStore,
    last_heartbeat: Instant,
    authority: crate::scanner::NodeWorkspaceAuthority,
    scanner: crate::scanner::WorkspaceScanner,
    watchdog: crate::lifecycle::OfflineWatchdog,
    guard: crate::lifecycle::RevocationGuard,
    /// Node-level stop observed during a tick; the caller exits with its code.
    stop: Option<crate::lifecycle::LifecycleStop>,
    /// On-demand ACP Agent process pool (zero resident processes when idle).
    acp_pool: crate::acp::AcpPool,
}

struct DiscoverySnapshot {
    workspaces: Vec<loom_protocol::DiscoveredWorkspaceWire>,
    detected_agents: Vec<loom_protocol::DetectedAcpAgentWire>,
    acp_workers: Vec<loom_protocol::WorkerSnapshot>,
}

/// Build the exact `WorkerSnapshot` for every explicitly enabled ACP Agent
/// profile. A missing local executable degrades that Worker to `degraded`
/// without enabling a Grant. The ACP stdio driver arrives in Slice 2C; this
/// split keeps heartbeat discovery honest about what is actually enabled.
fn enabled_acp_workers(agents: &[crate::config::AcpAgentConfig]) -> Vec<loom_protocol::WorkerSnapshot> {
    let mut workers = Vec::new();
    for agent in agents {
        if !agent.enabled {
            continue;
        }
        let executable_present = std::path::Path::new(&agent.command).is_file()
            || crate::config::find_executable_on_path(&agent.command).is_some();
        let status = if executable_present {
            NodeStatus::Online
        } else {
            NodeStatus::Degraded
        };
        let Ok(worker_id) = loom_protocol::WorkerId::parse(agent.worker_id.clone()) else {
            continue;
        };
        let Ok(harness) = loom_protocol::HarnessKind::parse(agent.harness_kind.clone()) else {
            continue;
        };
        let Ok(profile) = loom_protocol::ProfileId::parse(agent.profile_id.clone()) else {
            continue;
        };
        let mut capabilities = vec![loom_protocol::Capability {
            ticket_kind: loom_protocol::TicketKind::AcpAgentTurn,
            permission: loom_protocol::Permission::Read,
        }];
        let mut supported_effects = Vec::new();
        if agent.allow_write {
            capabilities.push(loom_protocol::Capability {
                ticket_kind: loom_protocol::TicketKind::AcpAgentEdit,
                permission: loom_protocol::Permission::Write,
            });
            supported_effects = vec!["acp.write".to_owned(), "file.write".to_owned()];
        }
        workers.push(loom_protocol::WorkerSnapshot {
            worker_id,
            harness_kind: harness,
            profile_id: profile,
            status,
            capabilities,
            observed_at: chrono::Utc::now(),
            supported_effects,
        });
    }
    workers
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TickStatus {
    Idle,
    Enrolled,
    Delivered,
    Deferred,
    Rejected,
    Unknown,
    Succeeded,
    Cancelled,
}

impl LocalNodeRunner {
    fn acquire_state_lock(state_dir: &Path) -> Result<std::fs::File> {
        let path = state_dir.join("runner.lock");
        let original = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    bail!("state ownership lock must be an ordinary single-linked file, not a symlink or non-file");
                }
                Some(metadata)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error).context("cannot inspect the Node ownership lock"),
        };
        #[cfg(unix)]
        if let Some(metadata) = &original {
            use std::os::unix::fs::MetadataExt;
            if metadata.nlink() != 1 {
                bail!(
                    "state ownership lock must be an ordinary single-linked file, not a hard link"
                );
            }
        }
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(&path)
            .context("cannot open the local Node ownership lock")?;
        let opened = lock.metadata()?;
        if opened.file_type().is_symlink() || !opened.is_file() {
            bail!("state ownership lock must remain an ordinary single-linked file");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if opened.nlink() != 1 {
                bail!("state ownership lock must have exactly one filesystem link");
            }
            if let Some(before) = &original {
                if before.ino() != opened.ino() || before.dev() != opened.dev() {
                    bail!("state ownership lock was replaced while opening");
                }
            }
            let current = std::fs::symlink_metadata(&path)?;
            if current.file_type().is_symlink()
                || !current.is_file()
                || current.nlink() != 1
                || current.ino() != opened.ino()
                || current.dev() != opened.dev()
            {
                bail!("state ownership lock path changed while opening");
            }
        }
        if path.canonicalize()? != path {
            bail!("state ownership lock path was redirected while opening");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            lock.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        match lock.try_lock() {
            Ok(()) => Ok(lock),
            Err(std::fs::TryLockError::WouldBlock) => {
                bail!("another LocalNodeRunner already owns this node state directory")
            }
            Err(std::fs::TryLockError::Error(error)) => {
                Err(error).context("cannot acquire the local node state ownership lock")
            }
        }
    }

    pub fn open(options: NodeOptions) -> Result<Self> {
        if !(1..=15).contains(&options.wait_seconds) {
            bail!("poll wait must be within [1,15] seconds");
        }
        if options.bindings.is_empty() && options.workspace_scan_roots.is_empty() {
            bail!("at least one explicit project-root mapping or workspace scan root is required; cwd is never used as a project");
        }
        let state_dir = prepare_owned_directory(&options.state_dir, "node state directory")?;
        let artifact_dir =
            prepare_owned_directory(&options.artifact_dir, "node artifact directory")?;
        options
            .bindings
            .validate_separated_from(&state_dir, &artifact_dir)?;
        // Validate every scan root against filesystem roots, system directories
        // and the owned state/artifact storage before any use.
        let mut scan_roots = Vec::new();
        for root in &options.workspace_scan_roots {
            scan_roots.push(crate::scanner::validate_scan_root(
                root,
                &state_dir,
                &artifact_dir,
            )?);
        }
        if scan_roots.len() > crate::scanner::MAX_SCAN_ROOTS {
            bail!("at most {} workspace scan roots may be configured", crate::scanner::MAX_SCAN_ROOTS);
        }
        let _state_lock = Self::acquire_state_lock(&state_dir)?;
        let identity = Identity::open(&state_dir)?;
        let state = StateStore::open(&state_dir)?;
        let client = NodeClient::new(&options.coordinator)?;
        let mut authority =
            crate::scanner::NodeWorkspaceAuthority::new(options.bindings.clone());
        let mut scanner = crate::scanner::WorkspaceScanner::new(
            scan_roots.clone(),
            state_dir.clone(),
            artifact_dir.clone(),
        );
        // Prime the discovered candidate set once at startup so an Assignment
        // for a previously adopted workspace can be verified immediately.
        if !scan_roots.is_empty() {
            let observed = scanner.fresh_scan(Instant::now()).to_vec();
            authority.set_discovered_candidates(observed.iter());
        }
        let scan_roots = scan_roots;
        let mut options = options;
        options.workspace_scan_roots = scan_roots;
        let watchdog = crate::lifecycle::OfflineWatchdog::new(options.offline_exit_after_seconds);
        let acp_pool =
            crate::acp::AcpPool::new(&options.acp_agents, options.acp_idle_ttl_seconds);
        Ok(Self {
            _state_lock,
            options,
            client,
            identity,
            state,
            last_heartbeat: Instant::now() - Duration::from_secs(60 * 60),
            authority,
            scanner,
            watchdog,
            guard: crate::lifecycle::RevocationGuard::new(),
            stop: None,
            acp_pool,
        })
    }

    /// Shared ACP process pool (diagnostics/tests).
    pub fn acp_pool(&self) -> &crate::acp::AcpPool {
        &self.acp_pool
    }

    /// Reclaim ACP sessions idle beyond the configured TTL. Called from the
    /// heartbeat / idle cycle.
    pub async fn reap_idle_acp(&mut self) -> usize {
        self.acp_pool.reap_idle(Instant::now()).await
    }

    /// Reclaim every idle ACP session. Called on offline-timeout (75),
    /// revocation self-stop (78) and node shutdown.
    pub async fn shutdown_acp(&self) {
        self.acp_pool.shutdown_all().await;
    }

    /// The last node-level lifecycle stop observed (exit 75 or 78), if any.
    pub fn stop_reason(&self) -> Option<&crate::lifecycle::LifecycleStop> {
        self.stop.as_ref()
    }

    /// Startup gate: refuse to run a node that was already decommissioned.
    /// Called by the binary before any network work; tests may call it directly.
    pub fn startup_disposition(&self) -> crate::lifecycle::StartupDisposition {
        crate::lifecycle::startup_disposition(
            &self.state,
            self.options.enrollment_code.is_some(),
        )
    }

    /// Refresh the discovered candidate set from the shared scanner cache and
    /// return the heartbeat discovery fields.
    fn refresh_discovery(&mut self) -> Result<DiscoverySnapshot> {
        let workspaces = self
            .scanner
            .inventory(Instant::now(), &self.options.bindings);
        self.authority.set_discovered_candidates(workspaces.iter());
        let detected_agents = if self.options.probe_acp_agents {
            crate::config::probe_acp_agents(&self.options.acp_agents)
        } else {
            Vec::new()
        };
        let acp_workers = enabled_acp_workers(&self.options.acp_agents);
        Ok(DiscoverySnapshot {
            workspaces,
            detected_agents,
            acp_workers,
        })
    }

    fn heartbeat_request(&mut self, _status: NodeStatus) -> Result<HeartbeatPayload> {
        let discovery = self.refresh_discovery()?;
        let mut project_roots = self.options.bindings.inventory();
        // Explicit bindings only; adopted roots are declared by the Concierge
        // from verified discovered_workspaces, not fabricated locally.
        if !project_roots.is_object() {
            project_roots = serde_json::Map::new().into();
        }
        let _ = &mut project_roots;
        Ok(HeartbeatPayload {
            project_roots,
            discovered_workspaces: discovery.workspaces,
            detected_agents: discovery.detected_agents,
            acp_workers: discovery.acp_workers,
        })
    }

    /// Observe a client failure: a node-level revocation stops the node, while
    /// a single-assignment fence is returned unchanged for local isolation.
    fn observe_failure(&mut self, error: &anyhow::Error) -> Option<crate::lifecycle::LifecycleStop> {
        let http = error.downcast_ref::<crate::client::HttpError>()?;
        let stop = self.guard.observe(&http.auth_kind)?;
        if let crate::lifecycle::LifecycleStop::Revoked { .. } = stop {
            if let Err(apply) =
                crate::lifecycle::RevocationGuard::apply_revoked_stop(&mut self.state, &mut self.identity)
            {
                eprintln!("loom-node could not persist revocation self-stop: {apply:#}");
            }
        }
        self.stop = Some(stop.clone());
        Some(stop)
    }

    pub fn node_id(&self) -> &str {
        &self.identity.node_id
    }
    pub fn installation_id(&self) -> &str {
        &self.identity.installation_id
    }
    pub fn public_state(&self) -> Value {
        let completions: Vec<Value> = self.state.data.completions.values().map(|completion| {
            json!({"assignment_id":completion["assignment_id"],"state":completion["state"],
                "artifact_ids":completion["artifacts"],"recovered_from_restart":completion["recovered_from_restart"],
                "report_enqueued":completion["report_enqueued"]})
        }).collect();
        json!({"node_id":self.identity.node_id,"installation_id":self.identity.installation_id,
            "last_assignment_id":self.state.data.last_assignment_id,"outbox":self.state.data.outbox.len(),
            "completions":completions,"active_assignment_id":self.state.data.active_assignment_id,
            "proof_actions":{"outbox_durable":true,"private_identity_files":true,"effects_written_before_outcome":true}})
    }
    pub fn state_directory(&self) -> &Path {
        &self.options.state_dir
    }

    pub async fn start(&mut self) -> Result<Value> {
        if self.options.enrollment_code.is_some() || self.identity.token().is_err() {
            let code = self
                .options
                .enrollment_code
                .as_deref()
                .context("no persistent token; supply LOOM_ENROLLMENT_CODE")?;
            self.client
                .enroll(&mut self.identity, code, self.options.bindings.inventory())
                .await?;
            self.record_contact();
        }
        let payload = self.heartbeat_request(NodeStatus::Online)?;
        let response = match self
            .client
            .heartbeat_payload(&self.identity, NodeStatus::Online, &payload)
            .await
        {
            Ok(response) => response,
            Err(error) => {
                if self.observe_failure(&error).is_none() {
                    // An unreachable/unauthorized-failing first contact is
                    // checked against the persisted offline anchor too.
                    self.check_watchdog();
                }
                if self.stop.is_some() {
                    self.acp_pool.shutdown_all().await;
                }
                return Err(error);
            }
        };
        self.record_contact();
        self.state.data.heartbeat_at = Some(chrono::Utc::now().to_rfc3339());
        self.state.flush()?;
        // Wait for the normal poll below before transporting completed evidence.
        // Bare execution precedes its ordinary ACK, so a local outbox alone does
        // not prove that Concierge has durably admitted this Assignment. The poll
        // revalidates the current Grant/root/epoch/logical digest; a completed
        // success then gets its original (or first) admission before dispatch.
        // Transport attempts without an admission remain queued for that closure.
        self.last_heartbeat = Instant::now();
        self.heartbeat_if_due().await?;
        Ok(
            json!({"node_id":self.node_id(),"installation_id":self.installation_id(),"heartbeat":response.get("accepted")}),
        )
    }

    pub async fn heartbeat(&mut self) -> Result<()> {
        let payload = self.heartbeat_request(NodeStatus::Online)?;
        match self
            .client
            .heartbeat_payload(&self.identity, NodeStatus::Online, &payload)
            .await
        {
            Ok(_) => {}
            Err(error) => {
                if self.observe_failure(&error).is_none() {
                    self.check_watchdog();
                }
                if self.stop.is_some() {
                    self.acp_pool.shutdown_all().await;
                }
                return Err(error);
            }
        }
        self.record_contact();
        self.state.data.heartbeat_at = Some(chrono::Utc::now().to_rfc3339());
        self.last_heartbeat = Instant::now();
        // Idle cycle: reclaim ACP sessions past the Idle TTL.
        let _ = self.acp_pool.reap_idle(Instant::now()).await;
        self.state.flush()
    }

    /// Record one authenticated successful Concierge response, advancing the
    /// offline watchdog anchor (and clearing any prior offline-timeout marker).
    fn record_contact(&mut self) {
        if let Err(error) = self.state.record_successful_contact(chrono::Utc::now()) {
            eprintln!("loom-node could not persist last_successful_contact_at: {error:#}");
        }
    }

    /// Evaluate the offline watchdog against the persisted anchor.
    fn check_watchdog(&mut self) -> Option<crate::lifecycle::LifecycleStop> {
        if let Some(stop) = self.watchdog.check(&self.state, chrono::Utc::now()) {
            if let Err(error) = crate::lifecycle::RevocationGuard::apply_offline_stop(&mut self.state) {
                eprintln!("loom-node could not persist offline timeout: {error:#}");
            }
            self.stop = Some(stop.clone());
            return Some(stop);
        }
        None
    }

    async fn heartbeat_if_due(&mut self) -> Result<()> {
        if self.last_heartbeat.elapsed() >= Duration::from_secs(15) {
            self.heartbeat().await?;
        } else {
            // Even without a due heartbeat, reclaim idle ACP sessions.
            let _ = self.acp_pool.reap_idle(Instant::now()).await;
        }
        Ok(())
    }

    pub async fn once(&mut self) -> Result<TickStatus> {
        if self.check_watchdog().is_some() {
            // Offline timeout: stop issuing new polls; the caller exits 75.
            self.acp_pool.shutdown_all().await;
            return Ok(TickStatus::Deferred);
        }
        if let Err(error) = self.heartbeat_if_due().await {
            if self.stop.is_some() {
                self.acp_pool.shutdown_all().await;
                return Ok(TickStatus::Deferred);
            }
            return Err(error);
        }
        let polled = match self
            .client
            .poll(
                &self.identity,
                self.state.data.last_assignment_id.as_deref(),
                self.options.wait_seconds,
            )
            .await
        {
            Ok(polled) => {
                self.record_contact();
                polled
            }
            Err(error) => {
                if self.observe_failure(&error).is_some() {
                    self.acp_pool.shutdown_all().await;
                    return Ok(TickStatus::Deferred);
                }
                // A failed poll is a failed contact: re-evaluate the persisted
                // offline anchor before giving up this cycle.
                if self.check_watchdog().is_some() {
                    self.acp_pool.shutdown_all().await;
                }
                return Err(error);
            }
        };
        let Some(raw) = polled.assignment else {
            return self.dispatch_outbox().await;
        };
        let raw_id = raw["id"]
            .as_str()
            .or_else(|| raw["assignment_id"].as_str())
            .unwrap_or_default();
        if raw_id.is_empty() {
            bail!("poll assignment id is missing");
        }
        // Decode cancellation and identity before trusting any other field. Cancel
        // reports never grant execution permission and never expose a configured root.
        let preliminary = PreliminaryAssignment::decode(&raw, &self.identity)?;
        let has_completion = self.state.data.completions.contains_key(&preliminary.id);
        // Before responding to cancellation, apply the same grant/binding/lease and
        // relative-path validation as execution. Intent alone is not an authorization.
        //
        // Two-set authority: an explicit operator binding must match exactly;
        // otherwise the coordinator-signed Grant root must be exactly one
        // scanned discovered workspace root (never a prefix/child/parent path).
        let grant_project_root = raw["grant"]["project_root"].as_str();
        let root = match self.authority.resolve_execution_root(
            &preliminary.project_id,
            grant_project_root,
            raw.get("grant").is_some(),
        ) {
            Ok(root) => root,
            Err(error) if has_completion => {
                return Err(error.context(
                    "completed assignment cannot be replayed under an invalid assignment",
                ))
            }
            Err(error) => return self.reject_assignment(preliminary, raw, error, true).await,
        };
        let root = root.as_path();
        let assignment = match Assignment::decode(
            &raw,
            &self.identity.node_id,
            &self.identity.installation_id,
            root,
            chrono::Utc::now(),
        ) {
            Ok(assignment) => assignment,
            Err(error) if has_completion => {
                return Err(error.context(
                    "completed assignment cannot be replayed under an invalid assignment",
                ))
            }
            Err(error) => return self.reject_assignment(preliminary, raw, error, true).await,
        };
        if has_completion {
            // State::start compares this fully decoded packet with the original
            // immutable assignment-digest. It returns the existing completion without
            // running another executor, so a validated replay emits only its originals.
            // If decoding/digests fail, preserve the completed history and original
            // outbox rather than overwriting it with a generated rejection.
            if let Some(previous) = self.state.start(&assignment)? {
                if previous["state"] == "running" {
                    bail!("running assignment requires reconciliation before evidence replay");
                }
                let direct_unknown = previous["state"] == "unknown"
                    && previous["evidence"][0]["kind"] == "direct_handoff_unverified";
                if raw["purpose"] == "reconcile"
                    && assignment.grant.revoked_at.is_some()
                    && !direct_unknown
                {
                    // An immutable revoked frame carries evidence only. The local
                    // completed operation must never be started or re-ACKed anew.
                    if !self.state.record_revocation_race(&assignment)? {
                        bail!(
                            "revoked local history has no uniquely matching evidence-only Report"
                        );
                    }
                    self.state.data.last_assignment_id = Some(assignment.id.clone());
                    self.state.flush()?;
                    return self.dispatch_outbox().await;
                }
                if direct_unknown {
                    // The original Assignment already yielded a durable transport
                    // ambiguity. Replay only the preserved Report, never resolve or
                    // execute it again. A stale/revoked evidence delivery remains held.
                    if previous["digest"] != assignment.logical_digest() {
                        bail!("direct unknown Assignment identity differs from retained evidence");
                    }
                } else if previous["state"] == "succeeded" {
                    // An ordinary acknowledgement may have needed a retry after
                    // transport loss. The server checks this same current lease,
                    // Grant and input before returning the original admission.
                    // Do not execute the completed local operation a second time.
                    if !self.client.acknowledge(&self.identity, &assignment, true, "Replay a completed local assignment; retry only the ordinary admission receipt").await.is_ok() {
                        return Ok(TickStatus::Deferred);
                    }
                }
                self.state.data.last_assignment_id = Some(assignment.id.clone());
                self.state.flush()?;
                // Preserve the established replay TickStatus for ordinary work.
                // Direct acquisition failures are different: there was no file
                // executor outcome to report, so delivery denial must remain visible.
                let delivery = self.dispatch_outbox().await?;
                return Ok(if direct_unknown {
                    delivery
                } else {
                    TickStatus::Deferred
                });
            }
            bail!("completed assignment replay does not match the original assignment evidence");
        }
        let cancel_now = if raw["purpose"] == "reconcile" {
            false
        } else {
            assignment.cancel_requested
                || self
                    .client
                    .cancellation_for(&self.identity, &assignment.id, &assignment.ticket_id)
                    .await
                    .unwrap_or(false)
        };
        if cancel_now {
            let mut cancelled = assignment.clone();
            cancelled.cancel_requested = true;
            self.state
                .data
                .assignments
                .insert(cancelled.id.clone(), raw);
            self.state.flush()?;
            let outcome = executor::cancel_before_effect(&cancelled, &mut self.state)?;
            let cancellation_acknowledged = self
                .client
                .cancellation_observed(
                    &self.identity,
                    &cancelled,
                    "Validated cancellation intent; no local file effect started",
                )
                .await
                .is_ok();
            self.state.data.last_assignment_id = Some(assignment.id.clone());
            self.state.flush()?;
            self.dispatch_outbox().await?;
            return Ok(
                if cancellation_acknowledged && outcome["state"] == "cancelled" {
                    TickStatus::Cancelled
                } else {
                    TickStatus::Unknown
                },
            );
        }
        if raw["purpose"] == "reconcile" && !has_completion {
            if self
                .state
                .data
                .outbox
                .iter()
                .any(|item| item.body["assignment_id"] == preliminary.id)
            {
                bail!("revoked assignment has durable outbox but no completion to correlate; retain original evidence without another acknowledgement");
            }
            return self
                .reject_assignment(
                    preliminary,
                    raw,
                    anyhow::anyhow!(
                        "a revoked reconcile frame cannot start a first local execution"
                    ),
                    false,
                )
                .await;
        }
        if let Some(previous) = self.state.start(&assignment)? {
            self.state.data.last_assignment_id = Some(assignment.id.clone());
            self.state.flush()?;
            if previous["state"] == "running" {
                bail!("concurrent/repeated assignment is forbidden; prior execution has not been reconciled");
            }
            self.dispatch_outbox().await?;
            return Ok(TickStatus::Deferred);
        }
        // Route ACP assignments (`acp_agent_turn` / `acp_agent_edit`) to the
        // generic ACP v1 driver, keyed by exact `worker_id`. The deterministic
        // `default` worker and file kinds keep the existing executor path.
        if crate::wire::is_acp_kind(&assignment.kind) {
            return self
                .run_acp_assignment(assignment, &preliminary, &raw)
                .await;
        }
        let direct_input = if assignment.raw["artifact_input"]["direct_offer"] == json!(true)
            && raw["purpose"] != "reconcile"
        {
            match crate::direct::resolve(
                &self.client,
                &self.identity,
                &assignment,
                &self.options.direct_peers,
            )
            .await
            {
                Ok(input) => Some(input),
                Err(error) => {
                    // Transport/integrity failures are Unknown effects, not an
                    // ordinary edit failure and never a payload-substitution fallback.
                    executor::record_direct_unknown(&assignment, &mut self.state, &error)?;
                    self.state.data.last_assignment_id = Some(assignment.id.clone());
                    self.state.flush()?;
                    // Preserve the durable Unknown outcome while reporting whether
                    // its exact Report was actually accepted, deferred or fenced.
                    // A non-empty / held outbox must never be reported as a
                    // normally delivered or authority-acknowledged completion.
                    let delivery = self.dispatch_outbox().await?;
                    return Ok(match delivery {
                        TickStatus::Delivered => TickStatus::Unknown,
                        other => other,
                    });
                }
            }
        } else {
            None
        };
        let signal = Arc::new(AtomicBool::new(false));
        let cancellation_witness = signal.clone();
        let mut execution_assignment = assignment.clone();
        let executor_signal = signal.clone();
        let execution_artifacts = self.options.artifact_dir.clone();
        let mut execution_state = self.state.clone();
        let mut task = tokio::task::spawn_blocking(move || {
            let outcome = executor::execute_with_verified_input(
                &execution_assignment,
                &execution_artifacts,
                &mut execution_state,
                Some(&executor_signal),
                direct_input,
            );
            execution_assignment.cancel_requested =
                execution_assignment.cancel_requested || executor_signal.load(Ordering::Acquire);
            (execution_state, outcome, execution_assignment)
        });
        let (completion_state, outcome, assignment) = loop {
            tokio::select! {
                result = &mut task => {
                    let (state,result,assignment)=result.context("deterministic executor thread failed")?;
                    break (state,result,assignment);
                }
                observed = self.client.cancellation_for(&self.identity, &assignment.id, &assignment.ticket_id) => {
                    if observed.unwrap_or(false) { cancellation_witness.store(true, Ordering::Release); }
                }
            }
        };
        let observed_cancellation = assignment.cancel_requested;
        let final_assignment = assignment;
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => bail!("durable/executor failure retained locally: {error}"),
        };
        self.state = completion_state;
        let assignment = final_assignment;
        // One last exact-attempt observation may beat the normal transport even
        // when the deterministic filesystem operation finished in microseconds.
        let observed_cancellation = observed_cancellation
            || self
                .client
                .cancellation_for(&self.identity, &assignment.id, &assignment.ticket_id)
                .await
                .unwrap_or(false);
        if observed_cancellation {
            self.state.record_cancellation_race(&assignment.id)?;
        }
        let mut assignment = assignment;
        assignment.cancel_requested = observed_cancellation;
        // Acknowledge only after executor completion and its effect/report facts are
        // durable. Delivery itself remains asynchronous and idempotent.
        let accepted = outcome["state"] == "succeeded";
        let acknowledged = if observed_cancellation {
            self.client.cancellation_observed(&self.identity, &assignment, "Cancellation intent observed after executor was already admitted; effect outcome remains unknown").await.is_ok()
        } else {
            self.client
                .acknowledge(
                    &self.identity,
                    &assignment,
                    accepted,
                    "Executor ended; structured outcome assigned to durable outbox",
                )
                .await
                .is_ok()
        };
        if accepted && !acknowledged {
            // The local file exists and remains owned by this worker. Without a
            // valid, affirmative admission receipt with a timestamp, it is not
            // time to upload its artifact or mark the work successfully admitted.
            return Ok(TickStatus::Deferred);
        }
        self.state.data.last_assignment_id = Some(assignment.id.clone());
        self.state.flush()?;
        let delivery = self.dispatch_outbox().await?;
        Ok(if matches!(delivery, TickStatus::Rejected) {
            TickStatus::Rejected
        } else {
            match outcome["state"].as_str().unwrap_or("unknown") {
                "succeeded" if acknowledged => TickStatus::Succeeded,
                "succeeded" => TickStatus::Deferred,
                "cancelled" => TickStatus::Cancelled,
                _ => TickStatus::Unknown,
            }
        })
    }

    /// Execute one ACP Assignment through the generic ACP v1 driver. The
    /// Assignment was already validated by `Assignment::decode` (identity,
    /// lease, grant digest, root binding), and `state.start` recorded it as
    /// active. This method enforces the local worker enablement rules, spawns
    /// on demand, persists a durable outcome and completes the ACK/outbox
    /// transport sequence identically to the deterministic executor.
    async fn run_acp_assignment(
        &mut self,
        assignment: crate::wire::Assignment,
        _preliminary: &PreliminaryAssignment,
        _raw: &Value,
    ) -> Result<TickStatus> {
        // Local Worker enablement: the targeted `worker_id` must be explicitly
        // enabled on this node, and an `acp_agent_edit` requires the Profile's
        // `allow_write == true`. A mismatch fails closed as a local rejection
        // with an honest unknown Report, never a fabricated success.
        let worker_enabled = self
            .options
            .acp_agents
            .iter()
            .any(|agent| agent.enabled && agent.worker_id == assignment.worker_id);
        let profile_allows_write = self
            .options
            .acp_agents
            .iter()
            .find(|agent| agent.enabled && agent.worker_id == assignment.worker_id)
            .map(|agent| agent.allow_write)
            .unwrap_or(false);
        let local_refusal = if !worker_enabled {
            Some(format!(
                "ACP worker {} is not enabled on this node; refusing to execute",
                assignment.worker_id
            ))
        } else if assignment.kind == "acp_agent_edit" && !profile_allows_write {
            Some(format!(
                "ACP worker {} does not allow write; acp_agent_edit cannot execute",
                assignment.worker_id
            ))
        } else {
            None
        };
        if let Some(reason) = local_refusal {
            // No session was spawned and no effect can exist: report `failed`
            // (safe to retry) with a structured local refusal.
            let effect_id = Uuid::new_v4();
            let input_digest = crate::wire::digest_json(&json!({
                "assignment_id": assignment.id,
                "kind": assignment.kind,
                "relative_path": assignment.relative_path,
            }));
            let mut report = assignment.envelope(
                &Uuid::new_v4().to_string(),
                &assignment.node_id,
                &assignment.installation_id,
            );
            for key in ["requested_state", "state", "status"] {
                report.insert(key.into(), json!("failed"));
            }
            report.insert("summary".into(), json!(reason));
            report.insert("report_id".into(), json!(Uuid::new_v4()));
            report.insert("sequence".into(), json!(1));
            report.insert("created_at".into(), json!(chrono::Utc::now()));
            report.insert("cancel_acknowledged".into(), json!(false));
            report.insert("artifacts".into(), json!([]));
            report.insert("artifact_ids".into(), json!([]));
            report.insert(
                "effects".into(),
                json!([{
                    "effect_id": effect_id,
                    "ticket_id": assignment.ticket_id,
                    "assignment_id": assignment.id,
                    "node_id": assignment.node_id,
                    "attempt": assignment.attempt,
                    "input_digest": input_digest,
                    "status": "unknown",
                    "evidence": [{"kind": "acp_local_refusal", "reason": reason}],
                    "artifacts": [],
                }]),
            );
            report.insert(
                "evidence".into(),
                json!([{"kind": "acp_local_refusal", "reason": reason}]),
            );
            self.state.enqueue("report", Value::Object(report))?;
            let completion = json!({
                "assignment_id": assignment.id,
                "digest": assignment.logical_digest(),
                "state": "failed",
                "summary": reason,
                "artifacts": [],
                "effects": [{"effect_id": effect_id, "status": "unknown"}],
                "report_enqueued": true,
                "cancel_acknowledged": false,
            });
            self.state.complete(&assignment.id, completion)?;
            let _ = self
                .client
                .acknowledge(&self.identity, &assignment, false, "ACP Worker locally refused the Assignment")
                .await;
            self.state.data.last_assignment_id = Some(assignment.id.clone());
            self.state.flush()?;
            let delivery = self.dispatch_outbox().await?;
            return Ok(if matches!(delivery, TickStatus::Rejected) {
                TickStatus::Rejected
            } else {
                TickStatus::Deferred
            });
        }
        let envelope = assignment.acp_budget_envelope()?;
        let canonical_root =
            crate::binding::canonical_host_root(&assignment.binding_root, "approved project root")?;
        if canonical_root != assignment.binding_root {
            bail!("approved project root changed before ACP execution");
        }
        let config = crate::acp::AcpRunConfig {
            assignment: assignment.clone(),
            envelope,
            canonical_root,
            artifact_dir: self.options.artifact_dir.clone(),
            state_dir: self.options.state_dir.clone(),
            pool: self.acp_pool.clone(),
        };
        let signal = Arc::new(AtomicBool::new(false));
        let coordinator = RunnerCoordinator {
            client: self.client.clone(),
            identity: self.identity.clone(),
            cancellation_signal: signal.clone(),
        };
        let outcome = {
            let mut state = self.state.clone();
            let cancellation_witness = signal.clone();
            let cancel_task = tokio::spawn({
                let client = self.client.clone();
                let identity = self.identity.clone();
                let assignment = assignment.clone();
                async move {
                    loop {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        if client
                            .cancellation_for(&identity, &assignment.id, &assignment.ticket_id)
                            .await
                            .unwrap_or(false)
                        {
                            cancellation_witness.store(true, Ordering::Release);
                            break;
                        }
                    }
                }
            });
            let result = crate::acp::executor::run(config, &mut state, &coordinator, Some(&signal))
                .await;
            cancel_task.abort();
            let outcome = match result {
                Ok(outcome) => outcome,
                Err(error) => {
                    // An internal failure after `state.start` may have left a
                    // mutating effect unconfirmed; never lose it silently.
                    let completion = json!({
                        "assignment_id": assignment.id,
                        "digest": assignment.logical_digest(),
                        "state": "unknown",
                        "summary": format!("ACP driver failed after admission: {error}"),
                        "artifacts": [], "effects": [], "report_enqueued": false,
                        "cancel_acknowledged": false,
                    });
                    state.complete(&assignment.id, completion)?;
                    return Err(error);
                }
            };
            self.state = state;
            outcome
        };
        let observed_cancellation = signal.load(Ordering::Acquire);
        if observed_cancellation {
            self.state.record_cancellation_race(&assignment.id)?;
        }
        let mut assignment = assignment;
        assignment.cancel_requested = observed_cancellation;
        let accepted = outcome.completion["state"] == "succeeded";
        let acknowledged = if observed_cancellation {
            self.client
                .cancellation_observed(
                    &self.identity,
                    &assignment,
                    "Cancellation intent observed during the ACP turn; effect outcome is reported honestly",
                )
                .await
                .is_ok()
        } else {
            self.client
                .acknowledge(
                    &self.identity,
                    &assignment,
                    accepted,
                    "ACP turn ended; structured outcome assigned to durable outbox",
                )
                .await
                .is_ok()
        };
        if accepted && !acknowledged {
            return Ok(TickStatus::Deferred);
        }
        self.state.data.last_assignment_id = Some(assignment.id.clone());
        self.state.flush()?;
        let delivery = self.dispatch_outbox().await?;
        Ok(if matches!(delivery, TickStatus::Rejected) {
            TickStatus::Rejected
        } else {
            match outcome.completion["state"].as_str().unwrap_or("unknown") {
                "succeeded" if acknowledged => TickStatus::Succeeded,
                "succeeded" => TickStatus::Deferred,
                "cancelled" => TickStatus::Cancelled,
                "failed" => TickStatus::Deferred,
                _ => TickStatus::Unknown,
            }
        })
    }

    async fn reject_assignment(
        &mut self,
        preliminary: PreliminaryAssignment,
        raw: Value,
        error: anyhow::Error,
        send_rejection_acknowledgement: bool,
    ) -> Result<TickStatus> {
        let mut stub = crate::wire::scoped_envelope(&raw, &Uuid::new_v4().to_string())?;
        self.state
            .data
            .assignments
            .insert(preliminary.id.clone(), raw);
        self.state.flush()?;
        let mut report = stub.clone();
        for key in ["requested_state", "state", "status"] {
            report.insert(key.to_owned(), json!("unknown"));
        }
        report.insert("report_id".into(), json!(Uuid::new_v4()));
        report.insert("sequence".into(), json!(1));
        report.insert(
            "summary".into(),
            json!(format!(
                "Assignment failed closed during local authorization: {error}"
            )),
        );
        report.insert("created_at".into(), json!(chrono::Utc::now()));
        report.insert("artifacts".into(), json!([]));
        report.insert("artifact_ids".into(), json!([]));
        report.insert("effects".into(), json!([{"effect_id":Uuid::new_v4(),"input_digest":preliminary.logical_digest(),"status":"unknown","evidence":[{"kind":"assignment_rejected"}]}]));
        report.insert("cancel_acknowledged".into(), json!(false));
        self.state.enqueue("report", Value::Object(report))?;
        // A reconciliation refusal must not gain ordinary Admission before a
        // revocation arrives. Its unknown evidence can be recorded on that path
        // without a successful, rejected or cancellation-flavoured assignment ACK.
        if send_rejection_acknowledgement {
            let _ = self
                .client
                .acknowledge_envelope(
                    &mut stub,
                    &self.identity,
                    false,
                    &format!("Rejected locally: {error}"),
                )
                .await;
        }
        let completion = json!({"assignment_id":preliminary.id,"digest":preliminary.logical_digest(),"state":"unknown","summary":error.to_string(),"artifacts":[],"effects":[],"report_enqueued":true,"cancel_acknowledged":false});
        self.state.complete(&preliminary.id, completion)?;
        self.dispatch_outbox().await?;
        Ok(TickStatus::Rejected)
    }

    pub async fn dispatch_outbox(&mut self) -> Result<TickStatus> {
        if self.state.data.outbox.iter().any(|item| {
            item.next_attempt_at != crate::state::HOLD_SCHEDULE
                && chrono::DateTime::parse_from_rfc3339(&item.next_attempt_at).is_err()
        }) {
            bail!(
                "invalid durable outbox schedule: retain undelivered evidence for reconciliation"
            );
        }
        let mut pending = false;
        let mut permanently_rejected = false;
        loop {
            let now = chrono::Utc::now();
            let Some(index) = self.state.data.outbox.iter().position(|item| {
                chrono::DateTime::parse_from_rfc3339(&item.next_attempt_at)
                    .is_ok_and(|at| at.with_timezone(&chrono::Utc) <= now)
            }) else {
                break;
            };
            // Snapshot by value because a failure mutates the delivery bookkeeping.
            let item = self.state.data.outbox[index].clone();
            match self
                .client
                .deliver(&self.identity, &item.kind, &item.body)
                .await
            {
                Ok(_) => self.state.mark_delivered(index)?,
                Err(error) => {
                    let retryable = error
                        .downcast_ref::<crate::client::HttpError>()
                        .is_some_and(|error| error.retryable);
                    self.state
                        .mark_delivery_error(index, &error.to_string(), retryable)?;
                    if retryable {
                        pending = true;
                        break; // Reports depend on earlier artifact acceptance for this attempt.
                    }
                    // Permanent fencing/validation receipts need operator review,
                    // not infinite resend. Keep evidence locally and let unrelated
                    // assignments make progress instead of poisoning the whole host.
                    permanently_rejected = true;
                    // A failed artifact cannot let a report for the same assignment
                    // jump over its provenance and pretend it was also accepted.
                    // Independent assignments keep their own delivery path open.
                    self.state
                        .hold_dependent_reports(&item.body["assignment_id"])?;
                }
            }
        }
        if pending {
            Ok(TickStatus::Deferred)
        } else if permanently_rejected {
            Ok(TickStatus::Rejected)
        } else if !self.state.data.outbox.is_empty() {
            // A future or intentionally quarantined item is still undelivered,
            // even when no local attempt is currently due.
            Ok(TickStatus::Deferred)
        } else {
            Ok(TickStatus::Delivered)
        }
    }

    // Restart reconciliation helpers live in StateStore, with no second authority here.
}

#[derive(Clone, Debug)]
struct PreliminaryAssignment {
    id: String,
    project_id: String,
    lease_epoch: u64,
    grant_digest: String,
    kind: String,
    relative_path: String,
}
impl PreliminaryAssignment {
    fn decode(raw: &Value, identity: &Identity) -> Result<Self> {
        let id = raw["id"]
            .as_str()
            .or_else(|| raw["assignment_id"].as_str())
            .context("assignment id is required")?
            .to_owned();
        if raw["node_id"].as_str() != Some(&identity.node_id)
            || raw["installation_id"].as_str() != Some(&identity.installation_id)
        {
            bail!("assignment identity does not match authenticated local identity");
        }
        let kind = required(raw, "kind")?;
        // ACP turns treat `relative_path` as an optional focus hint; the
        // deterministic file kinds still require it exactly.
        let relative_path = if crate::wire::is_acp_kind(&kind) {
            match raw.get("relative_path") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(path)) => path.clone(),
                _ => bail!("relative_path must be a string or null"),
            }
        } else {
            required(raw, "relative_path")?
        };
        Ok(Self {
            id,
            project_id: required(raw, "project_id")?,
            lease_epoch: number(raw, "lease_epoch")?,
            grant_digest: required(raw, "grant_digest")?,
            kind,
            relative_path,
        })
    }
    fn logical_digest(&self) -> String {
        crate::wire::digest_json(
            &json!({"assignment_id":self.id,"lease_epoch":self.lease_epoch,"grant_digest":self.grant_digest,"kind":self.kind,"relative_path":self.relative_path}),
        )
    }
}

// Recovery UUIDs have a single specification in wire::restart_reconciliation_report.

fn required(raw: &Value, key: &str) -> Result<String> {
    crate::wire::required(raw, key).map(str::to_owned)
}
fn number(raw: &Value, key: &str) -> Result<u64> {
    raw[key]
        .as_u64()
        .with_context(|| format!("{key} must be an integer"))
}

/// Coordinator callbacks for the ACP executor. Bound to the exact active
/// Assignment; never widens authority.
struct RunnerCoordinator {
    client: NodeClient,
    identity: Identity,
    cancellation_signal: Arc<AtomicBool>,
}

impl crate::acp::AcpCoordinator for RunnerCoordinator {
    fn report_activity<'a>(
        &'a self,
        assignment: &'a crate::wire::Assignment,
        kind: &'a str,
        summary: &'a str,
        usage: Option<&'a loom_protocol::BudgetUsage>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            self.client
                .event(&self.identity, assignment, kind, summary, usage)
                .await
                .is_ok()
        })
    }

    fn cancellation_requested<'a>(
        &'a self,
        assignment: &'a crate::wire::Assignment,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            if self.cancellation_signal.load(Ordering::Acquire) {
                return true;
            }
            self.client
                .cancellation_for(&self.identity, &assignment.id, &assignment.ticket_id)
                .await
                .unwrap_or(false)
        })
    }
}
