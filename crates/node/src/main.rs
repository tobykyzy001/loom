use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use loom_node::lifecycle::{
    LifecycleStop, StartupDisposition, EXIT_OFFLINE_EXPIRED, EXIT_REVOKED,
};
use loom_node::runner::{LocalNodeRunner, NodeOptions};
use loom_node::Bindings;
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    name = "loom-node",
    version,
    about = "Loom bare deterministic Local Node"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Debug, Subcommand)]
enum Command {
    Bind {
        #[arg(long)]
        state_dir: PathBuf,
        #[arg(long = "project-root", required = true)]
        project_roots: Vec<String>,
    },
    Start {
        /// Coordinator HTTP(S) base URL, not a prompt or implicit local service.
        /// May be omitted when a `--config` file supplies `coordinator`.
        #[arg(long, default_value = "")]
        coordinator: String,
        /// Private directory owned solely by this node identity (must be mode 700).
        #[arg(long)]
        state_dir: PathBuf,
        /// Private artifact/effect ledger directory distinct from every project root.
        #[arg(long)]
        artifact_dir: PathBuf,
        /// Repeatable PROJECT_ID=/CANONICAL/APPROVED/ROOT. Never defaults to cwd.
        /// A signed bindings file may independently provide the same owner-selected roots.
        #[arg(long = "project-root", conflicts_with = "bindings_file")]
        project_roots: Vec<String>,
        /// Repeatable read-only scan root for candidate workspaces reported as
        /// `discovered_workspaces`; never grants execution authority.
        #[arg(long = "workspace-scan-root")]
        workspace_scan_roots: Vec<PathBuf>,
        /// Exit gracefully after N days without an authenticated Concierge
        /// contact (supports fractions such as 0.5; default 7.0; 0 disables).
        #[arg(long = "offline-exit-after-days", value_parser = parse_offline_exit_days)]
        offline_exit_after_days: Option<f64>,
        /// Optional private node config file (mode 0600 `loom.node-config.v1`).
        #[arg(long, env = "LOOM_NODE_CONFIG_FILE")]
        config: Option<PathBuf>,
        /// Repeatable ACP Agent profile: a preset name (`dsh`, `gemini`,
        /// `claude`, `codex`), `<preset>:readonly`, or `<id>=<program> [args...]`.
        #[arg(long = "enable-acp-agent")]
        enable_acp_agents: Vec<String>,
        /// Read-only probe of known ACP executables on PATH (default true).
        /// Probing never enables a Worker or executes a binary.
        #[arg(long, action = clap::ArgAction::Set, default_value_t = true)]
        probe_acp_agents: bool,
        /// Empty ACP session idle reclamation threshold in seconds (10..=3600).
        #[arg(long, default_value_t = 300, value_parser = bounded_idle_ttl)]
        acp_idle_ttl_seconds: u64,
        /// Optional enrollment override; prefer LOOM_ENROLLMENT_CODE environment input.
        #[arg(long, env = "LOOM_ENROLLMENT_CODE", hide_env_values = true)]
        enrollment_code: Option<String>,
        /// One bounded poll/execution cycle, then flush already due outbox messages.
        #[arg(long)]
        once: bool,
        /// Explicit heartbeat interval, still independent of 45-second real leases.
        #[arg(long, default_value_t=15, value_parser=bounded_heartbeat)]
        heartbeat_seconds: u64,
        /// Poll wait is intentionally in the controller-supported [1,15] window.
        #[arg(long, default_value_t=1, value_parser=bounded_poll)]
        wait_seconds: u64,
        /// Optional root -> project binding JSON, loaded read-only at startup.
        #[arg(long, env = "LOOM_BINDINGS_FILE")]
        bindings_file: Option<PathBuf>,
        /// Optional private operator map: assigned producer Node ID -> loopback base URL.
        #[arg(long, env = "LOOM_DIRECT_PEERS_FILE")]
        direct_peers_file: Option<PathBuf>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Bind {
            state_dir,
            project_roots,
        } => {
            let dir = prepare_private_root(&state_dir)?;
            let identity = loom_node::identity::Identity::open(&dir)?;
            let path = loom_node::binding::write_signed_binding(&dir, &identity, &project_roots)?;
            println!(
                "{}",
                serde_json::json!({"node_id":identity.node_id,"binding_file":path,"connected_identity":true})
            );
            Ok(())
        }
        Command::Start {
            coordinator,
            state_dir,
            artifact_dir,
            project_roots,
            workspace_scan_roots,
            offline_exit_after_days,
            config,
            enable_acp_agents,
            probe_acp_agents,
            acp_idle_ttl_seconds,
            enrollment_code,
            once,
            heartbeat_seconds,
            wait_seconds,
            bindings_file,
            direct_peers_file,
        } => {
            // At least one of --project-root / --bindings-file /
            // --workspace-scan-root / --config must be provided; cwd is never
            // an implicit fallback.
            if project_roots.is_empty()
                && bindings_file.is_none()
                && workspace_scan_roots.is_empty()
                && config.is_none()
            {
                bail!(
                    "supply at least one of --project-root, --bindings-file, --workspace-scan-root or --config; the process cwd is never used as a project"
                );
            }
            let config_file = match &config {
                Some(path) => Some(loom_node::config::load_node_config(path)?),
                None => None,
            };
            let resolved = loom_node::config::merge_node_config(
                config_file.as_ref(),
                &coordinator,
                offline_exit_after_days,
                &workspace_scan_roots,
                &project_roots,
                if probe_acp_agents { Some(true) } else { None },
                if acp_idle_ttl_seconds != loom_node::config::DEFAULT_ACP_IDLE_TTL_SECONDS {
                    Some(acp_idle_ttl_seconds)
                } else {
                    None
                },
                &enable_acp_agents,
            )?;
            // A config file cannot be combined with a signed bindings file.
            if config_file.is_some() && bindings_file.is_some() {
                bail!("--config and --bindings-file cannot be combined");
            }
            let initial = if bindings_file.is_some() {
                let identity = loom_node::identity::Identity::open_existing(
                    &prepare_private_root(&state_dir)?,
                )?;
                Bindings::load_as(
                    &resolved.project_roots,
                    bindings_file.as_deref(),
                    Some((
                        &identity.node_id,
                        &identity.installation_id,
                        identity.public_key(),
                    )),
                )?
            } else {
                Bindings::load(&resolved.project_roots, bindings_file.as_deref())?
            };
            let bindings = initial;
            let coordinator = resolved.coordinator.clone().unwrap_or_default();
            let mut runner = LocalNodeRunner::open(NodeOptions {
                coordinator,
                state_dir,
                artifact_dir,
                bindings,
                wait_seconds,
                enrollment_code: enrollment_code.clone(),
                direct_peers: loom_node::direct::load_peers(direct_peers_file.as_deref())?,
                workspace_scan_roots: resolved.workspace_scan_roots.clone(),
                offline_exit_after_seconds: resolved.offline_exit_after_seconds,
                acp_agents: resolved.acp_agents.clone(),
                probe_acp_agents: resolved.probe_acp_agents,
                acp_idle_ttl_seconds: resolved.acp_idle_ttl_seconds,
            })?;
            // Binary self-protection against an OS supervisor that restarts
            // by exit code: a previously revoked installation refuses any
            // network work without a new enrollment code.
            match runner.startup_disposition() {
                StartupDisposition::RefuseRevoked => {
                    eprintln!(
                        "{}",
                        serde_json::json!({
                            "event": "node_decommissioned",
                            "reason": "revoked_by_coordinator",
                            "exit_code": EXIT_REVOKED,
                            "note": "supply a new enrollment code to re-enroll this installation"
                        })
                    );
                    std::process::exit(EXIT_REVOKED as i32);
                }
                StartupDisposition::ProbeThenExitOfflineExpired => {
                    // One bounded lightweight contact attempt; if it fails the
                    // node exits 75 again without resuming polling.
                    let probe = tokio::time::timeout(
                        std::time::Duration::from_secs(10),
                        runner.heartbeat(),
                    )
                    .await;
                    let recovered = matches!(&probe, Ok(Ok(())));
                    if !recovered {
                        eprintln!(
                            "{}",
                            serde_json::json!({
                                "event": "node_decommissioned",
                                "reason": "offline_timeout_exceeded",
                                "exit_code": EXIT_OFFLINE_EXPIRED
                            })
                        );
                        std::process::exit(EXIT_OFFLINE_EXPIRED as i32);
                    }
                }
                StartupDisposition::Normal => {}
            }
            let started = match runner.start().await {
                Ok(started) => started,
                Err(error) => {
                    if let Some(stop) = runner.stop_reason() {
                        eprintln!(
                            "{}",
                            serde_json::json!({
                                "event": "node_decommissioned",
                                "reason": stop_reason_name(stop),
                                "exit_code": stop.exit_code()
                            })
                        );
                        std::process::exit(stop.exit_code() as i32);
                    }
                    return Err(error);
                }
            };
            // Only non-secret public identity and control-plane acknowledgement are printed.
            println!("{}", serde_json::to_string(&started)?);
            let mut cycles = 0u64;
            loop {
                let status = runner.once().await;
                if let Some(stop) = runner.stop_reason().cloned() {
                    eprintln!(
                        "{}",
                        serde_json::json!({
                            "event": "node_decommissioned",
                            "reason": stop_reason_name(&stop),
                            "exit_code": stop.exit_code()
                        })
                    );
                    println!("{}", serde_json::to_string(&runner.public_state())?);
                    std::process::exit(stop.exit_code() as i32);
                }
                match status {
                    Ok(loom_node::TickStatus::Rejected) if once => {
                        anyhow::bail!("single bounded cycle retained an authoritative delivery rejection for reconciliation");
                    }
                    Ok(loom_node::TickStatus::Deferred) if once => {
                        anyhow::bail!("single bounded cycle retained undelivered evidence for later reconciliation");
                    }
                    Ok(_) => {}
                    Err(error) => {
                        eprintln!("loom-node cycle deferred: {error:#}");
                        if once {
                            bail!("single bounded cycle did not complete: {error:#}");
                        }
                        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    }
                }
                cycles = cycles.saturating_add(1);
                if once {
                    break;
                }
                // Every network operation and sleep is bounded. The maintenance
                // endpoint refreshes a real poll lease; a local-only sleep cannot.
                if cycles.is_multiple_of(heartbeat_seconds.max(1)) {
                    if let Err(error) = runner.heartbeat().await {
                        if let Some(stop) = runner.stop_reason().cloned() {
                            eprintln!(
                                "{}",
                                serde_json::json!({
                                    "event": "node_decommissioned",
                                    "reason": stop_reason_name(&stop),
                                    "exit_code": stop.exit_code()
                                })
                            );
                            println!("{}", serde_json::to_string(&runner.public_state())?);
                            std::process::exit(stop.exit_code() as i32);
                        }
                        eprintln!("loom-node heartbeat deferred: {error:#}");
                    }
                }
            }
            println!("{}", serde_json::to_string(&runner.public_state())?);
            Ok(())
        }
    }
}
fn prepare_private_root(path: &std::path::Path) -> Result<PathBuf> {
    loom_node::binding::prepare_owned_directory(path, "node state directory")
}

fn stop_reason_name(stop: &LifecycleStop) -> &'static str {
    match stop {
        LifecycleStop::OfflineExpired { .. } => "offline_timeout_exceeded",
        LifecycleStop::Revoked { .. } => "revoked_by_coordinator",
    }
}

fn parse_offline_exit_days(value: &str) -> Result<f64, String> {
    loom_node::config::parse_offline_exit_days(value)
}

fn bounded_idle_ttl(value: &str) -> Result<u64, String> {
    loom_node::config::bounded_idle_ttl(value)
}

fn bounded_poll(value: &str) -> Result<u64, String> {
    let value = value.parse().map_err(|_| "wait must be an integer")?;
    if (1..=15).contains(&value) {
        Ok(value)
    } else {
        Err("poll wait must be from 1 through 15 seconds".to_owned())
    }
}
fn bounded_heartbeat(value: &str) -> Result<u64, String> {
    let value = value
        .parse()
        .map_err(|_| "heartbeat interval must be an integer")?;
    if (1..=60).contains(&value) {
        Ok(value)
    } else {
        Err("heartbeat interval must be from 1 through 60 seconds".to_owned())
    }
}
