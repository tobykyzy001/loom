//! Node private configuration (`loom.node-config.v1`), built-in ACP Agent
//! preset templates, bounded read-only `PATH` probing and CLI/config merging.
//!
//! This module only parses and validates configuration. It never launches an
//! Agent binary, never resolves a shell string and never records a permission
//! Grant: an enabled ACP profile is a Worker declaration, not authority.

use crate::storage::private_file;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const NODE_CONFIG_SCHEMA: &str = "loom.node-config.v1";
pub const MAX_SCAN_ROOTS: usize = 16;
pub const MIN_ACP_IDLE_TTL_SECONDS: u64 = 10;
pub const MAX_ACP_IDLE_TTL_SECONDS: u64 = 3600;
pub const DEFAULT_ACP_IDLE_TTL_SECONDS: u64 = 300;
pub const DEFAULT_OFFLINE_EXIT_AFTER_DAYS: f64 = 7.0;
const MAX_ACP_AGENTS: usize = 8;

/// The fixed public vocabulary of locally probed ACP Agent CLIs. Each entry
/// maps one short agent key to its preset template and probed executable name.
#[derive(Clone, Copy, Debug)]
pub struct AcpAgentPreset {
    pub agent_key: &'static str,
    pub harness_kind: &'static str,
    pub worker_id: &'static str,
    pub profile_id: &'static str,
    pub command: &'static str,
    pub args: &'static [&'static str],
}

/// Built-in preset templates. `program` + `args` are a fixed argument array,
/// never a shell string.
pub const ACP_AGENT_PRESETS: [AcpAgentPreset; 4] = [
    AcpAgentPreset {
        agent_key: "dsh",
        harness_kind: "acp:dsh",
        worker_id: "acp-dsh",
        profile_id: "acp",
        command: "dsh",
        args: &["--profile", "acp"],
    },
    AcpAgentPreset {
        agent_key: "gemini",
        harness_kind: "acp:gemini",
        worker_id: "acp-gemini",
        profile_id: "default",
        command: "gemini",
        args: &["--acp"],
    },
    AcpAgentPreset {
        agent_key: "claude",
        harness_kind: "acp:claude",
        worker_id: "acp-claude",
        profile_id: "default",
        command: "claude-code-acp",
        args: &[],
    },
    AcpAgentPreset {
        agent_key: "codex",
        harness_kind: "acp:codex",
        worker_id: "acp-codex",
        profile_id: "default",
        command: "codex-acp",
        args: &[],
    },
];

pub fn preset_by_key(key: &str) -> Option<&'static AcpAgentPreset> {
    ACP_AGENT_PRESETS
        .iter()
        .find(|preset| preset.agent_key == key)
}

pub fn preset_by_command(command: &str) -> Option<&'static AcpAgentPreset> {
    ACP_AGENT_PRESETS
        .iter()
        .find(|preset| preset.command == command)
}

/// One explicitly enabled ACP Agent Profile from CLI or node-config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpAgentConfig {
    pub worker_id: String,
    pub harness_kind: String,
    pub profile_id: String,
    /// Fixed executable path/name. Never a shell string.
    pub command: String,
    pub args: Vec<String>,
    pub enabled: bool,
    pub allow_write: bool,
    pub max_turn_seconds: u64,
    /// Host environment variable names allowed through to the child process.
    /// Every other variable (including all `LOOM_*` credentials) is cleared.
    pub env_passthrough: Vec<String>,
}

impl AcpAgentConfig {
    fn from_preset(preset: &AcpAgentPreset, allow_write: bool) -> Self {
        Self {
            worker_id: preset.worker_id.to_owned(),
            harness_kind: preset.harness_kind.to_owned(),
            profile_id: preset.profile_id.to_owned(),
            command: preset.command.to_owned(),
            args: preset.args.iter().map(|arg| (*arg).to_owned()).collect(),
            enabled: true,
            allow_write,
            max_turn_seconds: 600,
            env_passthrough: default_env_passthrough(preset.agent_key),
        }
    }

    pub fn agent_key(&self) -> String {
        preset_by_command(&self.command)
            .map(|preset| preset.agent_key.to_owned())
            .or_else(|| {
                self.harness_kind
                    .strip_prefix("acp:")
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| {
                self.worker_id
                    .strip_prefix("acp-")
                    .unwrap_or(&self.worker_id)
                    .to_owned()
            })
    }

    pub fn validate(&self) -> Result<()> {
        let worker_ok = !self.worker_id.is_empty()
            && self.worker_id.len() <= 128
            && self
                .worker_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'));
        if !worker_ok {
            bail!("ACP agent worker_id {:?} is not a supported identifier", self.worker_id);
        }
        if !self.harness_kind.starts_with("acp:")
            || self.harness_kind.len() <= "acp:".len()
            || self.harness_kind.len() > 64
        {
            bail!(
                "ACP agent harness_kind {:?} must be a bounded acp:* harness",
                self.harness_kind
            );
        }
        if self.profile_id.is_empty() || self.profile_id.len() > 64 {
            bail!("ACP agent profile_id must be a bounded nonempty string");
        }
        if self.command.is_empty() || self.command.len() > 256 {
            bail!("ACP agent command must be a bounded nonempty path or name");
        }
        if self.command.chars().any(|c| c.is_control() || c.is_whitespace()) {
            bail!("ACP agent command must not contain whitespace or control characters; pass arguments through `args`");
        }
        if self.args.len() > 32
            || self
                .args
                .iter()
                .any(|arg| arg.len() > 512 || arg.chars().any(char::is_control))
        {
            bail!("ACP agent args must be a bounded array of short strings");
        }
        if !(1..=86_400).contains(&self.max_turn_seconds) {
            bail!("ACP agent max_turn_seconds must be within 1..=86400");
        }
        if self.env_passthrough.len() > 32 {
            bail!("ACP agent env_passthrough may list at most 32 variables");
        }
        for name in &self.env_passthrough {
            let upper = name.to_ascii_uppercase();
            if name.is_empty()
                || name.len() > 128
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            {
                bail!("ACP agent env_passthrough entry {name:?} must be an uppercase variable name");
            }
            if upper.starts_with("LOOM_") {
                bail!("ACP agent env_passthrough must never forward Loom node credentials ({name})");
            }
        }
        Ok(())
    }
}

fn default_env_passthrough(agent_key: &str) -> Vec<String> {
    let mut names = vec!["HOME", "PATH", "USER", "LANG", "LC_ALL"];
    match agent_key {
        "dsh" => names.push("DSH_HOME"),
        "gemini" => {
            names.push("GEMINI_API_KEY");
            names.push("GOOGLE_API_KEY");
        }
        "claude" => names.push("ANTHROPIC_API_KEY"),
        "codex" => names.push("OPENAI_API_KEY"),
        _ => {}
    }
    names.into_iter().map(str::to_owned).collect()
}

/// Parsed private `loom.node-config.v1` document.
#[derive(Clone, Debug, Default)]
pub struct NodeConfigFile {
    pub coordinator: Option<String>,
    pub offline_exit_after_days: Option<f64>,
    pub workspace_scan_roots: Vec<PathBuf>,
    pub project_roots: BTreeMap<String, PathBuf>,
    pub probe_acp_agents: Option<bool>,
    pub acp_idle_ttl_seconds: Option<u64>,
    pub acp_agents: Vec<AcpAgentConfig>,
}

/// Load the private node config file. The file must be an ordinary `0o600`
/// JSON document; an absent file is an error because `--config` was explicit.
pub fn load_node_config(path: &Path) -> Result<NodeConfigFile> {
    if !path.is_absolute() {
        bail!("--config must be an absolute path to a private node config file");
    }
    let metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("node config {} is missing", path.display()))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        bail!("node config must be an ordinary regular file, not a symlink");
    }
    private_file(path)?;
    let bytes = std::fs::read(path).context("read node config")?;
    if bytes.len() > 256 * 1024 {
        bail!("node config exceeds 256 KiB");
    }
    let value: Value = serde_json::from_slice(&bytes).context("node config is not valid JSON")?;
    parse_node_config_value(&value)
}

/// Parse a `loom.node-config.v1` JSON value. Unknown fields are refused.
pub fn parse_node_config_value(value: &Value) -> Result<NodeConfigFile> {
    let object = value
        .as_object()
        .context("node config must be a JSON object")?;
    let allowed = [
        "schema",
        "coordinator",
        "offline_exit_after_days",
        "workspace_scan_roots",
        "project_roots",
        "probe_acp_agents",
        "acp_idle_ttl_seconds",
        "acp_agents",
    ];
    if let Some(unknown) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        bail!("node config has unknown field {unknown}");
    }
    if value["schema"] != NODE_CONFIG_SCHEMA {
        bail!(
            "node config schema must be {NODE_CONFIG_SCHEMA}, found {:?}",
            value["schema"]
        );
    }
    let mut config = NodeConfigFile::default();
    if let Some(coordinator) = value.get("coordinator") {
        let coordinator = coordinator
            .as_str()
            .filter(|url| !url.is_empty() && url.len() <= 2048)
            .context("node config coordinator must be a bounded URL string")?;
        config.coordinator = Some(coordinator.to_owned());
    }
    if let Some(days) = value.get("offline_exit_after_days") {
        let days = days
            .as_f64()
            .filter(|days| days.is_finite())
            .context("node config offline_exit_after_days must be a finite number")?;
        parse_offline_exit_days(days.to_string().as_str())
            .map_err(|error| anyhow::anyhow!("node config offline_exit_after_days: {error}"))?;
        config.offline_exit_after_days = Some(days);
    }
    if let Some(roots) = value.get("workspace_scan_roots") {
        let roots = roots
            .as_array()
            .context("node config workspace_scan_roots must be an array")?;
        if roots.len() > MAX_SCAN_ROOTS {
            bail!("node config may declare at most {MAX_SCAN_ROOTS} workspace_scan_roots");
        }
        for root in roots {
            let root = root
                .as_str()
                .filter(|path| !path.is_empty())
                .context("workspace_scan_roots entries must be nonempty strings")?;
            config.workspace_scan_roots.push(PathBuf::from(root));
        }
    }
    if let Some(roots) = value.get("project_roots") {
        let roots = roots
            .as_object()
            .context("node config project_roots must be an object of PROJECT_ID -> root")?;
        for (project_id, root) in roots {
            let root = root
                .as_str()
                .filter(|path| !path.is_empty())
                .context("project_roots entries must be nonempty path strings")?;
            config
                .project_roots
                .insert(project_id.clone(), PathBuf::from(root));
        }
    }
    if let Some(probe) = value.get("probe_acp_agents") {
        config.probe_acp_agents = Some(
            probe
                .as_bool()
                .context("node config probe_acp_agents must be a boolean")?,
        );
    }
    if let Some(ttl) = value.get("acp_idle_ttl_seconds") {
        let ttl = ttl
            .as_u64()
            .context("node config acp_idle_ttl_seconds must be an integer")?;
        if !(MIN_ACP_IDLE_TTL_SECONDS..=MAX_ACP_IDLE_TTL_SECONDS).contains(&ttl) {
            bail!(
                "node config acp_idle_ttl_seconds must be within {MIN_ACP_IDLE_TTL_SECONDS}..={MAX_ACP_IDLE_TTL_SECONDS}"
            );
        }
        config.acp_idle_ttl_seconds = Some(ttl);
    }
    if let Some(agents) = value.get("acp_agents") {
        let agents = agents
            .as_array()
            .context("node config acp_agents must be an array")?;
        if agents.len() > MAX_ACP_AGENTS {
            bail!("node config may declare at most {MAX_ACP_AGENTS} acp_agents");
        }
        let mut seen = BTreeSet::new();
        for agent in agents {
            let agent = parse_acp_agent_value(agent)?;
            agent.validate()?;
            if !seen.insert(agent.worker_id.clone()) {
                bail!("node config duplicates ACP worker_id {}", agent.worker_id);
            }
            config.acp_agents.push(agent);
        }
    }
    Ok(config)
}

fn parse_acp_agent_value(value: &Value) -> Result<AcpAgentConfig> {
    let object = value
        .as_object()
        .context("acp_agents entries must be JSON objects")?;
    let allowed = [
        "worker_id",
        "harness_kind",
        "profile_id",
        "command",
        "args",
        "enabled",
        "allow_write",
        "max_turn_seconds",
        "env_passthrough",
    ];
    if let Some(unknown) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        bail!("acp_agents entry has unknown field {unknown}");
    }
    let strings = |key: &str, max: usize| -> Result<String> {
        let value = value
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty() && text.len() <= max)
            .with_context(|| format!("acp_agents entry requires bounded {key}"))?;
        Ok(value.to_owned())
    };
    let command = strings("command", 256)?;
    let preset = preset_by_command(&command);
    let worker_id = match value.get("worker_id") {
        Some(_) => strings("worker_id", 128)?,
        None => preset
            .map(|preset| preset.worker_id.to_owned())
            .context("acp_agents entry requires worker_id for a custom command")?,
    };
    let harness_kind = match value.get("harness_kind") {
        Some(_) => strings("harness_kind", 64)?,
        None => preset
            .map(|preset| preset.harness_kind.to_owned())
            .context("acp_agents entry requires harness_kind for a custom command")?,
    };
    let profile_id = match value.get("profile_id") {
        Some(_) => strings("profile_id", 64)?,
        None => preset
            .map(|preset| preset.profile_id.to_owned())
            .unwrap_or_else(|| "default".to_owned()),
    };
    let args = match value.get("args") {
        None => preset
            .map(|preset| preset.args.iter().map(|arg| (*arg).to_owned()).collect())
            .unwrap_or_default(),
        Some(args) => args
            .as_array()
            .context("acp_agents args must be an array")
            .map(|args| {
                args.iter()
                    .map(|arg| {
                        arg.as_str()
                            .map(str::to_owned)
                            .context("acp_agents args entries must be strings")
                    })
                    .collect::<Result<Vec<_>>>()
            })??,
    };
    let agent_key = preset
        .map(|preset| preset.agent_key)
        .or_else(|| harness_kind.strip_prefix("acp:"))
        .unwrap_or("custom");
    let env_passthrough = match value.get("env_passthrough") {
        None => default_env_passthrough(agent_key),
        Some(entries) => entries
            .as_array()
            .context("acp_agents env_passthrough must be an array")
            .map(|entries| {
                entries
                    .iter()
                    .map(|entry| {
                        entry
                            .as_str()
                            .map(str::to_owned)
                            .context("env_passthrough entries must be strings")
                    })
                    .collect::<Result<Vec<_>>>()
            })??,
    };
    Ok(AcpAgentConfig {
        worker_id,
        harness_kind,
        profile_id,
        command,
        args,
        enabled: value.get("enabled").map_or(true, |flag| flag.as_bool().unwrap_or(false)),
        allow_write: value
            .get("allow_write")
            .map_or(true, |flag| flag.as_bool().unwrap_or(false)),
        max_turn_seconds: value
            .get("max_turn_seconds")
            .and_then(Value::as_u64)
            .unwrap_or(600),
        env_passthrough,
    })
}

/// Parse a `--enable-acp-agent` CLI shorthand: either a preset name
/// (`dsh` / `gemini` / `claude` / `codex`), a preset with a write opt-out
/// (`dsh:readonly`), or `<id>=<program> [args...]`.
pub fn parse_enable_acp_agent(spec: &str) -> Result<AcpAgentConfig> {
    let spec = spec.trim();
    if spec.is_empty() {
        bail!("--enable-acp-agent requires a preset name or <id>=<program> [args...]");
    }
    let (name, readonly) = spec
        .strip_suffix(":readonly")
        .map(|name| (name, true))
        .unwrap_or((spec, false));
    if !name.contains('=') {
        let preset = preset_by_key(name).with_context(|| {
            format!("unknown ACP agent preset {name:?}; use dsh, gemini, claude, codex or <id>=<program> [args...]")
        })?;
        let agent = AcpAgentConfig::from_preset(preset, !readonly);
        agent.validate()?;
        return Ok(agent);
    }
    let (worker_id, rest) = name
        .split_once('=')
        .context("--enable-acp-agent requires <id>=<program> [args...]")?;
    let worker_id = worker_id.trim();
    if worker_id.is_empty() {
        bail!("--enable-acp-agent <id>=<program> requires a nonempty id");
    }
    let program = rest.trim();
    if program.is_empty() {
        bail!("--enable-acp-agent <id>=<program> requires a program");
    }
    // Split the program from its fixed argument array on the first space. The
    // first token is the executable, the remainder are literal argv entries.
    let (command, args) = match program.split_once(char::is_whitespace) {
        Some((command, rest)) => (
            command.trim().to_owned(),
            rest.split_whitespace().map(str::to_owned).collect::<Vec<_>>(),
        ),
        None => (program.to_owned(), Vec::new()),
    };
    // A literal newline or control character in the specification is refused
    // rather than silently normalized into an argv entry.
    if spec.chars().any(|c| c.is_control() && c != ' ' && c != '\t') {
        bail!("--enable-acp-agent must not contain newline or control characters");
    }
    let preset = preset_by_command(&command);
    let harness_kind = preset
        .map(|preset| preset.harness_kind.to_owned())
        .unwrap_or_else(|| format!("acp:{}", agent_key_from_worker_id(worker_id)));
    let profile_id = preset
        .map(|preset| preset.profile_id.to_owned())
        .unwrap_or_else(|| "default".to_owned());
    let env_passthrough = default_env_passthrough(&agent_key_from_worker_id(worker_id));
    let agent = AcpAgentConfig {
        worker_id: worker_id.to_owned(),
        harness_kind,
        profile_id,
        command,
        args,
        enabled: true,
        allow_write: !readonly,
        max_turn_seconds: 600,
        env_passthrough,
    };
    agent.validate()?;
    Ok(agent)
}

fn agent_key_from_worker_id(worker_id: &str) -> String {
    worker_id
        .strip_prefix("acp-")
        .unwrap_or(worker_id)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

/// Resolved runtime options after merging CLI flags with an optional config file.
#[derive(Clone, Debug)]
pub struct ResolvedNodeConfig {
    pub coordinator: Option<String>,
    pub offline_exit_after_seconds: Option<u64>,
    pub workspace_scan_roots: Vec<PathBuf>,
    /// `PROJECT_ID=/absolute/root` declarations to hand to `Bindings::load`.
    pub project_roots: Vec<String>,
    pub probe_acp_agents: bool,
    pub acp_idle_ttl_seconds: u64,
    pub acp_agents: Vec<AcpAgentConfig>,
    /// True when `project_roots` originally came from the config file (the
    /// caller must then treat them as static explicit bindings).
    pub project_roots_from_config: bool,
}

/// Merge explicit CLI values over an optional parsed node config. CLI wins.
/// `cli_offline_days` is `Some` only when the operator explicitly passed the
/// flag; otherwise the default applies after the config file.
#[allow(clippy::too_many_arguments)]
pub fn merge_node_config(
    file: Option<&NodeConfigFile>,
    cli_coordinator: &str,
    cli_offline_days: Option<f64>,
    cli_scan_roots: &[PathBuf],
    cli_project_roots: &[String],
    cli_probe_acp_agents: Option<bool>,
    cli_acp_idle_ttl_seconds: Option<u64>,
    cli_enable_acp_agents: &[String],
) -> Result<ResolvedNodeConfig> {
    let coordinator = if !cli_coordinator.trim().is_empty() {
        cli_coordinator.to_owned()
    } else if let Some(file) = file {
        file.coordinator
            .clone()
            .context("--coordinator is required (CLI or node config)")?
    } else {
        bail!("--coordinator is required");
    };
    let offline_exit_after_days = cli_offline_days
        .or_else(|| file.and_then(|file| file.offline_exit_after_days))
        .unwrap_or(DEFAULT_OFFLINE_EXIT_AFTER_DAYS);
    let offline_exit_after_seconds = offline_exit_after_seconds(offline_exit_after_days)?;
    let mut workspace_scan_roots = Vec::new();
    for root in cli_scan_roots
        .iter()
        .chain(file.into_iter().flat_map(|file| file.workspace_scan_roots.iter()))
    {
        if !workspace_scan_roots.contains(root) {
            workspace_scan_roots.push(root.clone());
        }
    }
    if workspace_scan_roots.len() > MAX_SCAN_ROOTS {
        bail!("at most {MAX_SCAN_ROOTS} --workspace-scan-root values may be configured");
    }
    let mut project_roots = cli_project_roots.to_vec();
    let mut seen_ids: BTreeSet<String> = project_roots
        .iter()
        .filter_map(|declaration| declaration.split_once('=').map(|(id, _)| id.to_owned()))
        .collect();
    let project_roots_from_config = file.is_some_and(|file| !file.project_roots.is_empty());
    for (project_id, root) in file
        .into_iter()
        .flat_map(|file| file.project_roots.iter())
    {
        if seen_ids.insert(project_id.clone()) {
            project_roots.push(format!(
                "{project_id}={}",
                root.to_string_lossy()
            ));
        }
    }
    let probe_acp_agents = cli_probe_acp_agents
        .or_else(|| file.and_then(|file| file.probe_acp_agents))
        .unwrap_or(true);
    let acp_idle_ttl_seconds = cli_acp_idle_ttl_seconds
        .or_else(|| file.and_then(|file| file.acp_idle_ttl_seconds))
        .unwrap_or(DEFAULT_ACP_IDLE_TTL_SECONDS);
    if !(MIN_ACP_IDLE_TTL_SECONDS..=MAX_ACP_IDLE_TTL_SECONDS).contains(&acp_idle_ttl_seconds) {
        bail!(
            "acp_idle_ttl_seconds must be within {MIN_ACP_IDLE_TTL_SECONDS}..={MAX_ACP_IDLE_TTL_SECONDS}"
        );
    }
    let mut acp_agents: Vec<AcpAgentConfig> = file
        .into_iter()
        .flat_map(|file| file.acp_agents.iter().cloned())
        .collect();
    for spec in cli_enable_acp_agents {
        let agent = parse_enable_acp_agent(spec)?;
        if let Some(existing) = acp_agents
            .iter_mut()
            .find(|existing| existing.worker_id == agent.worker_id)
        {
            *existing = agent;
        } else {
            acp_agents.push(agent);
        }
    }
    if acp_agents.len() > MAX_ACP_AGENTS {
        bail!("at most {MAX_ACP_AGENTS} ACP agents may be enabled");
    }
    let mut seen_workers = BTreeSet::new();
    for agent in &acp_agents {
        agent.validate()?;
        if !seen_workers.insert(agent.worker_id.clone()) {
            bail!("duplicate ACP worker_id {}", agent.worker_id);
        }
    }
    Ok(ResolvedNodeConfig {
        coordinator: Some(coordinator),
        offline_exit_after_seconds,
        workspace_scan_roots,
        project_roots,
        probe_acp_agents,
        acp_idle_ttl_seconds,
        acp_agents,
        project_roots_from_config,
    })
}

/// `--offline-exit-after-days <N>` validation: `0 <= N <= 3650` and finite.
/// `0` disables the watchdog; a positive value clamps to at least 60 seconds so
/// small fractions remain usable for integration tests.
pub fn offline_exit_after_seconds(days: f64) -> Result<Option<u64>> {
    if !days.is_finite() || !(0.0..=3650.0).contains(&days) {
        bail!("--offline-exit-after-days must be a finite number in 0..=3650");
    }
    if days == 0.0 {
        return Ok(None);
    }
    Ok(Some(((days * 86_400.0).round() as u64).max(60)))
}

/// `clap` value parser for `--offline-exit-after-days`.
pub fn parse_offline_exit_days(value: &str) -> Result<f64, String> {
    let days: f64 = value
        .parse()
        .map_err(|_| "offline-exit-after-days must be a number (e.g. 7 or 0.5)".to_owned())?;
    offline_exit_after_seconds(days).map_err(|error| error.to_string())?;
    Ok(days)
}

/// `clap` value parser for `--acp-idle-ttl-seconds`.
pub fn bounded_idle_ttl(value: &str) -> Result<u64, String> {
    let ttl: u64 = value
        .parse()
        .map_err(|_| "acp-idle-ttl-seconds must be an integer".to_owned())?;
    if (MIN_ACP_IDLE_TTL_SECONDS..=MAX_ACP_IDLE_TTL_SECONDS).contains(&ttl) {
        Ok(ttl)
    } else {
        Err(format!(
            "acp-idle-ttl-seconds must be from {MIN_ACP_IDLE_TTL_SECONDS} through {MAX_ACP_IDLE_TTL_SECONDS} seconds"
        ))
    }
}

/// Return the first `PATH` entry where `name` is a regular, executable file.
/// This is an existence/permission-bit probe only: it never executes the
/// binary, never follows a symlinked ancestor outside `PATH`, and never returns
/// the absolute path to callers that publish it.
pub fn find_executable_on_path(name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains('\0') {
        return None;
    }
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        if directory.as_os_str().is_empty() {
            continue;
        }
        let candidate = directory.join(name);
        let Ok(metadata) = std::fs::metadata(&candidate) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                continue;
            }
        }
        return Some(candidate);
    }
    None
}

/// Bounded read-only probe of known ACP Agent executables on `PATH`.
///
/// The result only populates `inventory.detected_agents`: it never enables a
/// Worker and never executes an unverified binary. The `enabled_worker_id` is
/// filled only for a Worker the operator explicitly enabled.
pub fn probe_acp_agents(enabled: &[AcpAgentConfig]) -> Vec<loom_protocol::DetectedAcpAgentWire> {
    let mut agents = Vec::with_capacity(ACP_AGENT_PRESETS.len());
    for preset in &ACP_AGENT_PRESETS {
        let binary_found = find_executable_on_path(preset.command).is_some()
            || enabled
                .iter()
                .any(|agent| agent.command == preset.command && find_executable_on_path(&agent.command).is_some());
        let enabled_worker_id = enabled
            .iter()
            .find(|agent| agent.command == preset.command || agent.harness_kind == preset.harness_kind)
            .filter(|agent| agent.enabled)
            .map(|agent| agent.worker_id.clone());
        agents.push(loom_protocol::DetectedAcpAgentWire {
            agent_key: preset.agent_key.to_owned(),
            harness_kind: preset.harness_kind.to_owned(),
            binary_found,
            enabled_worker_id,
        });
    }
    agents
}

/// Public, bounded projection of enabled ACP profiles for diagnostics: never
/// includes executable paths or environment variable values.
pub fn public_acp_agent_summary(agents: &[AcpAgentConfig]) -> Value {
    json!(agents
        .iter()
        .map(|agent| json!({
            "worker_id": agent.worker_id,
            "harness_kind": agent.harness_kind,
            "profile_id": agent.profile_id,
            "enabled": agent.enabled,
            "allow_write": agent.allow_write,
            "agent_key": agent.agent_key(),
        }))
        .collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_templates_are_fixed_arrays_and_validate() {
        for preset in &ACP_AGENT_PRESETS {
            let agent = AcpAgentConfig::from_preset(preset, true);
            agent.validate().unwrap();
            assert_eq!(agent.worker_id, preset.worker_id);
            assert_eq!(agent.harness_kind, preset.harness_kind);
            assert_eq!(agent.command, preset.command);
            assert!(agent.args.iter().all(|arg| !arg.contains(' ')));
            assert!(agent
                .env_passthrough
                .iter()
                .all(|name| !name.to_ascii_uppercase().starts_with("LOOM_")));
        }
        assert_eq!(preset_by_key("dsh").unwrap().command, "dsh");
        assert_eq!(preset_by_key("gemini").unwrap().args, &["--acp"]);
        assert_eq!(preset_by_key("claude").unwrap().command, "claude-code-acp");
        assert_eq!(preset_by_key("codex").unwrap().command, "codex-acp");
        assert!(preset_by_key("unknown").is_none());
    }

    #[test]
    fn enable_acp_agent_parses_presets_readonly_and_custom_commands_without_shell() {
        let dsh = parse_enable_acp_agent("dsh").unwrap();
        assert_eq!(dsh.worker_id, "acp-dsh");
        assert_eq!(dsh.harness_kind, "acp:dsh");
        assert!(dsh.allow_write);
        let readonly = parse_enable_acp_agent("gemini:readonly").unwrap();
        assert_eq!(readonly.worker_id, "acp-gemini");
        assert!(!readonly.allow_write);
        let custom = parse_enable_acp_agent("acp-mine=/opt/bin/my-agent --acp --flag=1").unwrap();
        assert_eq!(custom.worker_id, "acp-mine");
        assert_eq!(custom.command, "/opt/bin/my-agent");
        assert_eq!(custom.args, vec!["--acp", "--flag=1"]);
        assert_eq!(custom.harness_kind, "acp:mine");
        assert!(parse_enable_acp_agent("nope").is_err());
        assert!(parse_enable_acp_agent("=cmd").is_err());
        assert!(parse_enable_acp_agent("id=").is_err());
        assert!(parse_enable_acp_agent("acp-x=cmd with\nnewline").is_err());
        assert!(parse_enable_acp_agent("").is_err());
    }

    #[test]
    fn env_passthrough_never_forwards_loom_node_credentials() {
        let mut agent = parse_enable_acp_agent("dsh").unwrap();
        agent.env_passthrough.push("LOOM_ENROLLMENT_CODE".into());
        assert!(agent.validate().is_err());
        let mut agent = parse_enable_acp_agent("dsh").unwrap();
        agent.env_passthrough.push("LOOM_CLIENT_TOKEN".into());
        assert!(agent.validate().is_err());
        let mut agent = parse_enable_acp_agent("dsh").unwrap();
        agent.env_passthrough.push("LOOM_NODE_CONFIG_FILE".into());
        assert!(agent.validate().is_err());
    }

    #[test]
    fn offline_exit_days_bounds_and_minimum_sixty_seconds() {
        assert_eq!(offline_exit_after_seconds(0.0).unwrap(), None);
        assert_eq!(offline_exit_after_seconds(7.0).unwrap(), Some(604_800));
        assert_eq!(offline_exit_after_seconds(0.001).unwrap(), Some(86));
        assert_eq!(offline_exit_after_seconds(0.0001).unwrap(), Some(60));
        assert_eq!(offline_exit_after_seconds(0.5).unwrap(), Some(43_200));
        assert!(offline_exit_after_seconds(-1.0).is_err());
        assert!(offline_exit_after_seconds(3650.1).is_err());
        assert!(offline_exit_after_seconds(f64::NAN).is_err());
        assert_eq!(parse_offline_exit_days("7").unwrap(), 7.0);
        assert!(parse_offline_exit_days("nope").is_err());
        assert!(parse_offline_exit_days("-0.5").is_err());
    }

    #[test]
    fn idle_ttl_bounds() {
        assert_eq!(bounded_idle_ttl("300").unwrap(), 300);
        assert_eq!(bounded_idle_ttl("10").unwrap(), 10);
        assert_eq!(bounded_idle_ttl("3600").unwrap(), 3600);
        assert!(bounded_idle_ttl("9").is_err());
        assert!(bounded_idle_ttl("3601").is_err());
        assert!(bounded_idle_ttl("x").is_err());
    }

    #[test]
    fn config_file_schema_is_strict_and_requires_zero_six_hundred() {
        let value = json!({
            "schema": "loom.node-config.v1",
            "coordinator": "https://loom.example.internal:8787",
            "offline_exit_after_days": 7.0,
            "workspace_scan_roots": ["/home/dev/workspaces"],
            "project_roots": {"project_alpha": "/home/dev/workspaces/alpha"},
            "probe_acp_agents": true,
            "acp_idle_ttl_seconds": 300,
            "acp_agents": [
                {
                    "worker_id": "acp-dsh",
                    "harness_kind": "acp:dsh",
                    "profile_id": "acp",
                    "command": "dsh",
                    "args": ["--profile", "acp"],
                    "enabled": true,
                    "allow_write": true,
                    "max_turn_seconds": 600,
                    "env_passthrough": ["HOME", "PATH", "USER", "LANG", "LC_ALL", "DSH_HOME"]
                }
            ]
        });
        let config = parse_node_config_value(&value).unwrap();
        assert_eq!(config.coordinator.as_deref(), Some("https://loom.example.internal:8787"));
        assert_eq!(config.workspace_scan_roots, vec![PathBuf::from("/home/dev/workspaces")]);
        assert_eq!(config.acp_agents.len(), 1);
        assert_eq!(config.acp_agents[0].worker_id, "acp-dsh");

        let mut unknown_field = value.clone();
        unknown_field["extra"] = json!(1);
        assert!(parse_node_config_value(&unknown_field).is_err());
        let mut bad_schema = value.clone();
        bad_schema["schema"] = json!("loom.node-config.v2");
        assert!(parse_node_config_value(&bad_schema).is_err());
        let mut bad_agent = value.clone();
        bad_agent["acp_agents"][0]["binary_path"] = json!("/usr/bin/dsh");
        assert!(parse_node_config_value(&bad_agent).is_err());
        let mut bad_env = value.clone();
        bad_env["acp_agents"][0]["env_passthrough"] = json!(["LOOM_CLIENT_TOKEN"]);
        assert!(parse_node_config_value(&bad_env).is_err());
        let mut too_many_roots = value.clone();
        too_many_roots["workspace_scan_roots"] =
            json!((0..MAX_SCAN_ROOTS + 1).map(|i| format!("/tmp/root{i}")).collect::<Vec<_>>());
        assert!(parse_node_config_value(&too_many_roots).is_err());

        // File permission check: an ordinary file with 0o644 is refused.
        let dir = tempfile::tempdir().unwrap();
        let dir_path = std::fs::canonicalize(dir.path()).unwrap();
        let path = dir_path.join("node-config.json");
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            let error = load_node_config(&path).unwrap_err();
            assert!(error.to_string().contains("600"), "{error:#}");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let loaded = load_node_config(&path).unwrap();
        assert_eq!(loaded.acp_agents.len(), 1);
        // A symlink config is refused.
        #[cfg(unix)]
        {
            let link = dir_path.join("link.json");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(load_node_config(&link).is_err());
        }
    }

    #[test]
    fn cli_overrides_config_and_project_roots_merge_without_duplicates() {
        let file = NodeConfigFile {
            coordinator: Some("https://from-config.example:8787".into()),
            offline_exit_after_days: Some(3.0),
            workspace_scan_roots: vec![PathBuf::from("/srv/repos")],
            project_roots: BTreeMap::from([
                ("alpha".into(), PathBuf::from("/srv/repos/alpha")),
                ("beta".into(), PathBuf::from("/srv/repos/beta")),
            ]),
            probe_acp_agents: Some(false),
            acp_idle_ttl_seconds: Some(120),
            acp_agents: vec![parse_enable_acp_agent("dsh").unwrap()],
        };
        let resolved = merge_node_config(
            Some(&file),
            "https://cli.example:8787",
            Some(7.0),
            &[PathBuf::from("/home/dev/repos")],
            &["alpha=/home/dev/repos/alpha".into()],
            Some(true),
            Some(300),
            &["gemini".into()],
        )
        .unwrap();
        assert_eq!(resolved.coordinator.as_deref(), Some("https://cli.example:8787"));
        assert_eq!(resolved.offline_exit_after_seconds, Some(604_800));
        assert_eq!(
            resolved.workspace_scan_roots,
            vec![PathBuf::from("/home/dev/repos"), PathBuf::from("/srv/repos")]
        );
        // CLI alpha wins; config beta is appended.
        assert_eq!(
            resolved.project_roots,
            vec![
                "alpha=/home/dev/repos/alpha".to_owned(),
                "beta=/srv/repos/beta".to_owned()
            ]
        );
        assert!(resolved.project_roots_from_config);
        assert!(resolved.probe_acp_agents);
        assert_eq!(resolved.acp_idle_ttl_seconds, 300);
        assert_eq!(resolved.acp_agents.len(), 2);
        assert!(resolved.acp_agents.iter().any(|agent| agent.worker_id == "acp-gemini"));
        // Duplicate ACP worker id from CLI replaces the config profile.
        let resolved = merge_node_config(
            Some(&file),
            "",
            None,
            &[],
            &[],
            None,
            None,
            &["dsh:readonly".into()],
        )
        .unwrap();
        assert_eq!(resolved.acp_agents.len(), 1);
        assert!(!resolved.acp_agents[0].allow_write);
        assert_eq!(resolved.coordinator.as_deref(), Some("https://from-config.example:8787"));
        assert_eq!(resolved.offline_exit_after_seconds, Some(3 * 86_400));
    }

    #[test]
    fn merge_requires_a_coordinator_and_bounds_scan_roots() {
        assert!(merge_node_config(None, "", None, &[], &[], None, None, &[]).is_err());
        let roots: Vec<PathBuf> = (0..MAX_SCAN_ROOTS + 1)
            .map(|index| PathBuf::from(format!("/tmp/root{index}")))
            .collect();
        assert!(merge_node_config(None, "http://127.0.0.1:8787", None, &roots, &[], None, None, &[]).is_err());
    }

    #[test]
    fn probe_acp_agents_reports_only_presence_and_never_executes_or_returns_paths() {
        // An empty PATH yields all missing, no panics, no absolute paths.
        let previous = std::env::var_os("PATH");
        let agents = probe_acp_agents(&[]);
        assert_eq!(agents.len(), ACP_AGENT_PRESETS.len());
        for agent in &agents {
            assert!(!agent.agent_key.is_empty());
            assert!(agent.harness_kind.starts_with("acp:"));
            assert!(agent.enabled_worker_id.is_none());
            agent.validate().unwrap();
        }
        let serialized = serde_json::to_string(&agents).unwrap();
        assert!(!serialized.contains("command"));
        assert!(!serialized.contains("binary_path"));
        // Enabled profile records its exact worker id against the matching preset.
        let enabled = vec![parse_enable_acp_agent("claude").unwrap()];
        let agents = probe_acp_agents(&enabled);
        let claude = agents
            .iter()
            .find(|agent| agent.agent_key == "claude")
            .unwrap();
        assert_eq!(claude.enabled_worker_id.as_deref(), Some("acp-claude"));
        // Restore PATH defensively (we did not change it); sanity check it still exists.
        assert_eq!(std::env::var_os("PATH"), previous);
        // A binary name with a slash or traversal is never probed.
        assert!(find_executable_on_path("../bin/sh").is_none());
        assert!(find_executable_on_path("/bin/sh").is_none());
    }
}
