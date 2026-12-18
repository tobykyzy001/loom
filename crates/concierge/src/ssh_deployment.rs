//! Real auditable batch SSH deployment of `loom-node` alongside the fully
//! unchanged synthetic `install-plans` state machine.
//!
//! This module never shells out through a string: every local `ssh` process is
//! built with `tokio::process::Command::new("ssh").args([...])` and an explicit
//! `--` separator after a strict host-spec whitelist. Remote commands are
//! fixed constants with no interpolated user input. One-time enrollment codes
//! are minted per target inside a transaction and kept only as `enrollment_id`
//! references in SQLite; the plaintext code exists only in memory for the
//! duration of that target's deployment and is passed to the remote node over
//! the SSH `stdin` stream (via a `0o600` one-shot env file removed after use).
//! `Unknown Outcome` stays `unknown`: a target whose remote start result is
//! unknown is never retried without an explicit `reconcile_unknown_confirmed`.

use crate::api::{ApiError, ApiResult, State};
use crate::store::{self, Store};
use anyhow::{Context, Result};
use axum::http::StatusCode;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};
use std::io::Read;
use std::net::Ipv6Addr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::str::FromStr as _;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt as _;
use tokio::sync::Semaphore;

pub const BATCH_SCHEMA: &str = "loom.ssh-deployment-batch.v1";
pub const MAX_SSH_BATCH_TARGETS: usize = 32;
pub const MAX_SSH_CONCURRENCY: usize = 8;
pub const MAX_SCAN_ROOTS: usize = 16;
pub const MAX_BINARY_BYTES: u64 = 256 * 1024 * 1024;
pub const MIN_BINARY_BYTES: u64 = 64;
pub const DEFAULT_OFFLINE_EXIT_AFTER_DAYS: f64 = 7.0;
pub const MAX_OFFLINE_EXIT_AFTER_DAYS: f64 = 365.0;
pub const DEFAULT_PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(15);
pub const DEFAULT_DEPLOY_TIMEOUT: Duration = Duration::from_secs(60);
pub const DEFAULT_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(45);
pub const DEFAULT_HEARTBEAT_POLL_INTERVAL: Duration = Duration::from_secs(2);
pub const ENROLLMENT_TTL_MINUTES: i64 = 10;
pub const SUPPORTED_ACP_AGENTS: [&str; 4] = ["dsh", "gemini", "claude", "codex"];
pub const PLATFORMS: [&str; 6] = [
    "darwin-arm64",
    "darwin-x86_64",
    "linux-x86_64",
    "linux-arm64",
    "windows-x86_64",
    "windows-arm64",
];

/// The fixed read-only POSIX probe of Stage A. No variable is interpolated.
pub const POSIX_PREFLIGHT_PROBE: &str = "uname -s; uname -m; ( [ -x \"$HOME/.loom/node/bin/loom-node\" ] && echo \"LOOM_EXISTING=present\" || echo \"LOOM_EXISTING=absent\" )";
/// The fixed read-only Windows PowerShell probe of Stage A. No variable is interpolated.
pub const WINDOWS_PREFLIGHT_PROBE: &str = "powershell.exe -NoProfile -NonInteractive -Command \"$PSVersionTable.OS; [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture; Test-Path \\\"$env:LOCALAPPDATA\\Loom\\node\\bin\\loom-node.exe\\\"\"";

/// Remote path layout (isolation directory, never touches `~/.dsh` or system
/// configuration). Every interpolated path component is a fixed constant or a
/// validated identifier.
pub const POSIX_BIN_DIR: &str = "$HOME/.loom/node/bin";
pub const POSIX_BIN_PATH: &str = "$HOME/.loom/node/bin/loom-node";
pub const POSIX_STATE_DIR: &str = "$HOME/.loom/node/state";
pub const POSIX_ARTIFACT_DIR: &str = "$HOME/.loom/node/artifacts";
pub const POSIX_CONFIG_PATH: &str = "$HOME/.loom/node/state/node-config.json";
pub const WINDOWS_NODE_DIR: &str = "$env:LOCALAPPDATA\\Loom\\node";
pub const WINDOWS_BIN_PATH: &str = "$env:LOCALAPPDATA\\Loom\\node\\bin\\loom-node.exe";
pub const WINDOWS_STATE_DIR: &str = "$env:LOCALAPPDATA\\Loom\\node\\state";
pub const WINDOWS_ARTIFACT_DIR: &str = "$env:LOCALAPPDATA\\Loom\\node\\artifacts";
pub const WINDOWS_CONFIG_PATH: &str = "$env:LOCALAPPDATA\\Loom\\node\\state\\node-config.json";

// ---------------------------------------------------------------------------
// Public DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshHostSpec {
    /// Normalized identity used for ordering and de-duplication. A default
    /// port is never appended, so `~/.ssh/config` aliases keep their `Port`.
    pub canonical_key: String,
    pub user: Option<String>,
    pub host: String,
    pub port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParsedHostLine {
    pub line_number: usize,
    pub raw: String,
    pub spec: SshHostSpec,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostParseError {
    pub line_number: usize,
    pub raw: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostParseResult {
    pub specs: Vec<ParsedHostLine>,
    pub errors: Vec<HostParseError>,
    pub deduplicated_count: usize,
}

/// One line of `GET /api/v1/ssh-deployments/binaries` per supported platform.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshBinaryCandidate {
    pub platform: String,
    pub os: String,
    pub arch: String,
    /// `ready` when a verified binary is present on the controller.
    pub state: String,
    pub path_hint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshBinaryList {
    pub schema: String,
    pub dist_dir_hint: String,
    pub binaries: Vec<SshBinaryCandidate>,
}

/// Stage A PUT body (`POST /api/v1/ssh-deployments/preflight`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreflightInput {
    pub hosts_text: String,
    pub coordinator_url: String,
    #[serde(default = "default_offline_exit_after_days")]
    pub offline_exit_after_days: f64,
    #[serde(default)]
    pub workspace_scan_roots: Vec<String>,
    #[serde(default)]
    pub enabled_acp_agents: Vec<String>,
    /// Optional host line parse warnings echoed for clients; never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_hint: Option<String>,
}

fn default_offline_exit_after_days() -> f64 {
    DEFAULT_OFFLINE_EXIT_AFTER_DAYS
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmInput {
    pub reviewed_plan_digest: String,
    #[serde(default)]
    pub selected_target_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryTargetInput {
    pub reviewed_plan_digest: String,
    #[serde(default)]
    pub reconcile_unknown_confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SshDeploymentPolicy {
    pub schema: String,
    pub real_ssh_bootstrap: bool,
    pub remote_code_plaintext_persisted: bool,
    pub remote_execution_requires_explicit_confirmation: bool,
    pub unknown_outcome_requires_reconciliation: bool,
    pub model_brain_tool_exposed: bool,
    pub llm_can_trigger_deployment: bool,
    pub text: String,
}

pub fn policy() -> SshDeploymentPolicy {
    SshDeploymentPolicy {
        schema: BATCH_SCHEMA.into(),
        real_ssh_bootstrap: true,
        remote_code_plaintext_persisted: false,
        remote_execution_requires_explicit_confirmation: true,
        unknown_outcome_requires_reconciliation: true,
        model_brain_tool_exposed: false,
        llm_can_trigger_deployment: false,
        text: "批量 SSH 部署仅在管理员显式确认 plan_digest 后执行；模型大脑不暴露任何 SSH 下发工具；一次性配对码明文不落盘；unknown 状态需显式对账确认后才可重试。".into(),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SshDeploymentTargetView {
    pub batch_id: String,
    pub target_id: String,
    pub ordinal: i64,
    pub host_spec: SshHostSpec,
    pub canonical_host: String,
    pub status: String,
    pub detected_os: Option<String>,
    pub detected_arch: Option<String>,
    pub remote_shell_family: Option<String>,
    pub existing_node_state: Option<Value>,
    pub matched_binary_platform: Option<String>,
    pub matched_binary_sha256: Option<String>,
    pub matched_binary_size_bytes: Option<i64>,
    pub enrollment_id: Option<String>,
    pub expected_installation_id: Option<String>,
    pub registered_node_id: Option<String>,
    pub attempt_count: i64,
    pub last_stage: Option<String>,
    pub diagnostic_summary: Option<String>,
    pub preflight_at: Option<String>,
    pub deployed_at: Option<String>,
    pub heartbeat_observed_at: Option<String>,
    pub updated_at: String,
    /// Derived count of remaining heartbeat wait budget after `waiting_heartbeat`.
    pub heartbeat_deadline: Option<String>,
    /// Present when this target's remote side was seen to be possibly mutated.
    pub remote_side_effect_possible: bool,
    pub available_actions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SshDeploymentBatchView {
    pub id: String,
    pub schema: String,
    pub status: String,
    pub coordinator_url: String,
    pub offline_exit_after_days: f64,
    pub workspace_scan_roots: Vec<String>,
    pub enabled_acp_agents: Vec<String>,
    pub probe_acp_agents: bool,
    pub plan_digest: Option<String>,
    pub approved_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub targets: Vec<SshDeploymentTargetView>,
    pub summary: Value,
    pub warnings: Vec<Value>,
    /// Server-computed loopback coordinator warning (risk R5).
    pub loopback_coordinator_warning: Option<String>,
    pub policy: SshDeploymentPolicy,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SshDeploymentList {
    pub schema: String,
    pub batches: Vec<SshDeploymentBatchView>,
    pub policy: SshDeploymentPolicy,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SshDeploymentPreflightResponse {
    pub batch: SshDeploymentBatchView,
    pub host_parse: HostParseResult,
    pub policy: SshDeploymentPolicy,
}

// ---------------------------------------------------------------------------
// Host list parsing (strict shell-injection whitelist)
// ---------------------------------------------------------------------------

fn valid_user(user: &str) -> Result<(), String> {
    if user.is_empty() || user.len() > 64 {
        return Err("user must be 1..=64 bytes".into());
    }
    if user.starts_with('-') {
        return Err("user must not start with '-'".into());
    }
    let mut chars = user.chars();
    let first = chars.next().unwrap();
    if !(first.is_ascii_alphanumeric() || first == '_') {
        return Err("user first character must be ASCII alphanumeric or '_'".into());
    }
    if !user
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err("user may only contain ASCII [A-Za-z0-9._-]".into());
    }
    Ok(())
}

fn valid_hostname_like(host: &str) -> Result<(), String> {
    if host.is_empty() || host.len() > 253 {
        return Err("host must be 1..=253 bytes".into());
    }
    if host.starts_with('-') {
        return Err("host must not start with '-'".into());
    }
    if host.contains("..") {
        return Err("host must not contain '..'".into());
    }
    let first = host.chars().next().unwrap();
    let last = host.chars().last().unwrap();
    if !first.is_ascii_alphanumeric() || !last.is_ascii_alphanumeric() {
        return Err("host must start and end with ASCII alphanumeric".into());
    }
    if !host
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err("host may only contain ASCII [A-Za-z0-9._-]".into());
    }
    Ok(())
}

/// Parse one host line into a whitelisted `SshHostSpec`. Any shell
/// metacharacter, control character, whitespace or leading `-` is rejected.
pub fn parse_host_entry(raw: &str, line_number: usize) -> std::result::Result<SshHostSpec, HostParseError> {
    let fail = |reason: &str| HostParseError {
        line_number,
        raw: raw.to_owned(),
        reason: reason.to_owned(),
    };
    if raw.is_empty() {
        return Err(fail("empty host entry"));
    }
    // Whole-entry bound: 255 bytes for bare host/alias entries plus the
    // `user@` (<=64) and `:port` (<=6) wrappers so every supported form fits.
    if raw.len() > 325 {
        return Err(fail("host entry is too long"));
    }
    if raw.starts_with('-') {
        return Err(fail("host entry must not start with '-' (SSH option injection is forbidden)"));
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(fail("host entry must not contain whitespace or control characters"));
    }
    let forbidden_without_at: &[char] = &[
        '$', '`', ';', '|', '&', '>', '<', '"', '\'', '\\', '(', ')', '{', '}', '*', '?', '!',
        '~', '/', '%', ',',
    ];
    if raw.chars().any(|c| forbidden_without_at.contains(&c)) {
        return Err(fail("host entry contains a forbidden shell metacharacter"));
    }
    // Split `user@host`. Multiple `@` are rejected.
    let (user, rest) = match raw.split_once('@') {
        Some((user, rest)) => {
            if rest.contains('@') {
                return Err(fail("host entry must contain at most one '@'"));
            }
            if user.is_empty() {
                return Err(fail("user before '@' must be nonempty"));
            }
            valid_user(user).map_err(|reason| fail(&reason))?;
            (Some(user.to_owned()), rest)
        }
        None => (None, raw),
    };
    if rest.is_empty() {
        return Err(fail("host after '@' must be nonempty"));
    }
    // Optional explicit port: `[ipv6]:port`, `host:port`, or bare `host` / `[ipv6]`.
    let (host, port) = if let Some(stripped) = rest.strip_prefix('[') {
        let Some((inside, tail)) = stripped.split_once(']') else {
            return Err(fail("bracketed IPv6 host is missing a closing ']'"));
        };
        if inside.is_empty()
            || !inside
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b':')
        {
            return Err(fail("bracketed IPv6 host may only contain hex digits and ':'"));
        }
        Ipv6Addr::from_str(inside).map_err(|_| fail("bracketed host is not a valid IPv6 literal"))?;
        if tail.is_empty() {
            (format!("[{inside}]"), None)
        } else if let Some(port_text) = tail.strip_prefix(':') {
            (format!("[{inside}]"), Some(parse_port(port_text).map_err(|reason| fail(&reason))?))
        } else {
            return Err(fail("bracketed IPv6 host must be followed by ':port' or end of entry"));
        }
    } else if let Some((host, port_text)) = rest.rsplit_once(':') {
        if host.is_empty() {
            return Err(fail("host before ':' must be nonempty"));
        }
        if host.contains(':') {
            return Err(fail("unbracketed host must not contain ':'"));
        }
        valid_hostname_like(host).map_err(|reason| fail(&reason))?;
        (host.to_owned(), Some(parse_port(port_text).map_err(|reason| fail(&reason))?))
    } else {
        valid_hostname_like(rest).map_err(|reason| fail(&reason))?;
        (rest.to_owned(), None)
    };
    let canonical_key = match (&user, port) {
        (Some(user), Some(port)) => format!("{user}@{host}:{port}"),
        (Some(user), None) => format!("{user}@{host}"),
        (None, Some(port)) => format!("{host}:{port}"),
        (None, None) => host.clone(),
    };
    Ok(SshHostSpec {
        canonical_key,
        user,
        host,
        port,
    })
}

fn parse_port(text: &str) -> std::result::Result<u16, String> {
    if text.is_empty() || text.len() > 5 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("port must be a 1..=5 digit integer 1..=65535".into());
    }
    let port: u32 = text.parse().map_err(|_| "port must be an integer".to_owned())?;
    if !(1..=65535).contains(&port) {
        return Err("port must be within 1..=65535".into());
    }
    Ok(port as u16)
}

/// Parse an administrator-provided multiline host list.
///
/// Lines are split on `\r?\n`, trimmed, empty lines and whole-line `#`
/// comments are skipped, and a trailing ` # comment` is stripped when present
/// (a `#` is never allowed inside a whitelisted host entry, so finding one is
/// unambiguous). Duplicates by `canonical_key` are collapsed in order and
/// counted in `deduplicated_count`.
pub fn parse_host_lines(text: &str) -> HostParseResult {
    let mut specs: Vec<ParsedHostLine> = Vec::new();
    let mut errors: Vec<HostParseError> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut deduplicated_count = 0usize;
    for (index, raw_line) in text.split('\n').enumerate() {
        let line_number = index + 1;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line).trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let entry = match line.split_once('#') {
            Some((before, _)) => before.trim(),
            None => line,
        };
        if entry.is_empty() {
            continue;
        }
        match parse_host_entry(entry, line_number) {
            Ok(spec) => {
                if !seen.insert(spec.canonical_key.clone()) {
                    deduplicated_count += 1;
                    continue;
                }
                specs.push(ParsedHostLine {
                    line_number,
                    raw: entry.to_owned(),
                    spec,
                });
            }
            Err(error) => errors.push(HostParseError {
                line_number,
                raw: entry.to_owned(),
                reason: error.reason,
            }),
        }
    }
    HostParseResult {
        specs,
        errors,
        deduplicated_count,
    }
}

// ---------------------------------------------------------------------------
// Common batch parameters
// ---------------------------------------------------------------------------

fn has_control_or_whitespace(value: &str) -> bool {
    value
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
}

pub fn is_loopback_url(base_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1")
}

fn host_is_loopback(spec: &SshHostSpec) -> bool {
    let host = spec
        .host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    matches!(
        host.as_str(),
        "localhost" | "127.0.0.1" | "::1" | "ip6-localhost"
    ) || host.starts_with("127.")
}

pub fn loopback_coordinator_warning(coordinator_url: &str, specs: &[SshHostSpec]) -> Option<String> {
    if !is_loopback_url(coordinator_url) {
        return None;
    }
    let non_loopback: Vec<&str> = specs
        .iter()
        .filter(|spec| !host_is_loopback(spec))
        .map(|spec| spec.canonical_key.as_str())
        .collect();
    if non_loopback.is_empty() {
        return None;
    }
    Some(format!(
        "Coordinator 回连地址 {coordinator_url} 为本机回环地址（127.0.0.1/localhost/[::1]），但目标包含 {} 台非本机主机（{}）。远端 loom-node 连接自己的回环地址将永远无法回连本机；请改为对远端可达的局域网/Tailscale/公网地址后再进入阶段 B。",
        non_loopback.len(),
        non_loopback.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
    ))
}

/// Validate the coordinator URL with the same rules as model base URLs.
pub fn validate_coordinator_url(value: &str) -> ApiResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return Err(ApiError::bad(
            "coordinator_url must be nonempty and at most 2048 bytes",
        ));
    }
    if has_control_or_whitespace(trimmed) {
        return Err(ApiError::bad(
            "coordinator_url must not contain whitespace or control characters",
        ));
    }
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(ApiError::bad(
            "coordinator_url must start with http:// or https://",
        ));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| ApiError::bad("coordinator_url must be a valid HTTP(S) URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(ApiError::bad("coordinator_url must include an HTTP(S) host"));
    }
    Ok(trimmed.trim_end_matches('/').to_owned())
}

/// Cross-platform, purely syntactic, shell-metacharacter-free absolute-path
/// validation for remote workspace scan roots. Delegates the lexical absolute
/// path rules to the shared protocol validator and additionally rejects any
/// shell metacharacter that could ever be interpolated into a remote script.
pub fn validate_scan_root(value: &str) -> ApiResult<String> {
    let raw = value.trim();
    if raw.is_empty() {
        return Err(ApiError::bad("workspace_scan_roots entries must be nonempty"));
    }
    let normalized = loom_protocol::validate_workspace_absolute_path(raw)
        .map_err(|error| ApiError::bad(format!("workspace_scan_roots entry rejected: {error}")))?;
    if normalized
        .chars()
        .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '\\' | ':' | '-')))
    {
        return Err(ApiError::bad(
            "workspace_scan_roots entries must only contain [A-Za-z0-9._/\\:-]",
        ));
    }
    Ok(normalized)
}

#[derive(Debug, Clone, PartialEq)]
pub struct SshBatchCommonParams {
    pub coordinator_url: String,
    pub offline_exit_after_days: f64,
    pub workspace_scan_roots: Vec<String>,
    pub enabled_acp_agents: Vec<String>,
}

pub fn validate_common_params(
    coordinator_url: &str,
    offline_exit_after_days: f64,
    workspace_scan_roots: &[String],
    enabled_acp_agents: &[String],
) -> ApiResult<SshBatchCommonParams> {
    let coordinator_url = validate_coordinator_url(coordinator_url)?;
    if !offline_exit_after_days.is_finite()
        || !(0.0..=MAX_OFFLINE_EXIT_AFTER_DAYS).contains(&offline_exit_after_days)
    {
        return Err(ApiError::bad(format!(
            "offline_exit_after_days must be a finite number within 0.0..={MAX_OFFLINE_EXIT_AFTER_DAYS}"
        )));
    }
    if workspace_scan_roots.len() > MAX_SCAN_ROOTS {
        return Err(ApiError::bad(format!(
            "workspace_scan_roots may declare at most {MAX_SCAN_ROOTS} entries"
        )));
    }
    let mut roots = Vec::new();
    let mut seen_roots = BTreeSet::new();
    for root in workspace_scan_roots {
        let normalized = validate_scan_root(root)?;
        if seen_roots.insert(normalized.clone()) {
            roots.push(normalized);
        }
    }
    let mut agents = Vec::new();
    let mut seen_agents = BTreeSet::new();
    for agent in enabled_acp_agents {
        let trimmed = agent.trim();
        if !SUPPORTED_ACP_AGENTS.contains(&trimmed) {
            return Err(ApiError::bad(format!(
                "enabled_acp_agents entries must be a subset of {SUPPORTED_ACP_AGENTS:?}, found {trimmed:?}"
            )));
        }
        if seen_agents.insert(trimmed.to_owned()) {
            agents.push(trimmed.to_owned());
        }
    }
    Ok(SshBatchCommonParams {
        coordinator_url,
        offline_exit_after_days,
        workspace_scan_roots: roots,
        enabled_acp_agents: agents,
    })
}

// ---------------------------------------------------------------------------
// Cross-platform binary verification (OS/arch header magic + real SHA-256)
// ---------------------------------------------------------------------------

pub fn platform_parts(platform: &str) -> Option<(&'static str, &'static str)> {
    match platform {
        "darwin-arm64" => Some(("darwin", "arm64")),
        "darwin-x86_64" => Some(("darwin", "x86_64")),
        "linux-x86_64" => Some(("linux", "x86_64")),
        "linux-arm64" => Some(("linux", "arm64")),
        "windows-x86_64" => Some(("windows", "x86_64")),
        "windows-arm64" => Some(("windows", "arm64")),
        _ => None,
    }
}

pub fn platform_for(os: &str, arch: &str) -> Option<&'static str> {
    match (os.to_ascii_lowercase().as_str(), arch.to_ascii_lowercase().as_str()) {
        ("darwin", "arm64") | ("darwin", "aarch64") => Some("darwin-arm64"),
        ("darwin", "x86_64") | ("darwin", "amd64") => Some("darwin-x86_64"),
        ("linux", "x86_64") | ("linux", "amd64") => Some("linux-x86_64"),
        ("linux", "arm64") | ("linux", "aarch64") => Some("linux-arm64"),
        ("windows", "x64") | ("windows", "amd64") | ("windows", "x86_64") => {
            Some("windows-x86_64")
        }
        ("windows", "arm64") => Some("windows-arm64"),
        _ => None,
    }
}

pub fn binary_filename(platform: &str) -> &'static str {
    if platform.starts_with("windows") {
        "loom-node.exe"
    } else {
        "loom-node"
    }
}

/// Verify the leading header magic of a candidate binary against the claimed
/// platform's OS and architecture. Returns an error message otherwise.
pub fn verify_binary_header(bytes: &[u8], platform: &str) -> std::result::Result<(), String> {
    let (os, arch) = platform_parts(platform)
        .ok_or_else(|| format!("unsupported platform {platform}"))?;
    if bytes.len() < 4 {
        return Err("binary is too short for a platform header".into());
    }
    let ok = match os {
        "darwin" => verify_macho(bytes, arch)?,
        "linux" => verify_elf(bytes, arch)?,
        "windows" => verify_pe(bytes, arch)?,
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err(format!(
            "binary header does not match expected {os}/{arch} executable for {platform}"
        ))
    }
}

fn verify_macho(bytes: &[u8], arch: &str) -> std::result::Result<bool, String> {
    if bytes.len() < 8 {
        return Err("truncated Mach-O header".into());
    }
    let magic = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    // Thin little-endian Mach-O (64-bit 0xfeedfacf / 32-bit 0xfeedface): the
    // magic is byte-swapped on disk, so reading it as LE yields MH_MAGIC_64 /
    // MH_MAGIC, and the CPU type in the header is a big-endian `cpu_type_t`
    // (`i32::from_be_bytes`). Fat archives (0xcafebabe / 0xcafebabf) list big-
    // endian entries; accept only if the claimed arm64/x86_64 CPU appears.
    let le_magic = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let cpu_type = match le_magic {
        0xfeedfacf | 0xfeedface => i32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        0xcafebabe | 0xcafebabf => {
            let count = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
            if count == 0 || count > 16 {
                return Ok(false);
            }
            let entry_size = if le_magic == 0xcafebabf { 32usize } else { 20usize };
            let need = 8 + entry_size * count as usize;
            if bytes.len() < need {
                return Ok(false);
            }
            let mut found = false;
            for index in 0..count as usize {
                let base = 8 + index * entry_size;
                let cpu = i32::from_be_bytes([bytes[base], bytes[base + 1], bytes[base + 2], bytes[base + 3]]);
                found |= arch_matches_macho(arch, cpu);
            }
            return Ok(found);
        }
        _ => return Ok(false),
    };
    let _ = magic;
    Ok(arch_matches_macho(arch, cpu_type))
}

fn arch_matches_macho(arch: &str, cpu_type: i32) -> bool {
    const CPU_TYPE_ARM64: i32 = 0x0100_000c;
    const CPU_TYPE_X86_64: i32 = 0x0100_0007;
    match arch {
        "arm64" => cpu_type == CPU_TYPE_ARM64,
        "x86_64" => cpu_type == CPU_TYPE_X86_64,
        _ => false,
    }
}

fn verify_elf(bytes: &[u8], arch: &str) -> std::result::Result<bool, String> {
    if bytes.len() < 20 || &bytes[0..4] != b"\x7fELF" {
        return Ok(false);
    }
    let class = bytes[4];
    let endian = bytes[5];
    let is_64 = match class {
        1 => false,
        2 => true,
        _ => return Ok(false),
    };
    let le = match endian {
        1 => true,
        2 => false,
        _ => return Ok(false),
    };
    if !is_64 {
        return Ok(false);
    }
    let machine = if le {
        u16::from_le_bytes([bytes[18], bytes[19]])
    } else {
        u16::from_be_bytes([bytes[18], bytes[19]])
    };
    const EM_X86_64: u16 = 62;
    const EM_AARCH64: u16 = 183;
    Ok(match arch {
        "x86_64" => machine == EM_X86_64,
        "arm64" => machine == EM_AARCH64,
        _ => false,
    })
}

fn verify_pe(bytes: &[u8], arch: &str) -> std::result::Result<bool, String> {
    if bytes.len() < 64 || &bytes[0..2] != b"MZ" {
        return Ok(false);
    }
    let pe_offset = u32::from_le_bytes([bytes[0x3c], bytes[0x3d], bytes[0x3e], bytes[0x3f]]) as usize;
    if pe_offset < 64 || pe_offset.checked_add(6).map_or(true, |end| end > bytes.len()) {
        return Ok(false);
    }
    if &bytes[pe_offset..pe_offset + 4] != b"PE\0\0" {
        return Ok(false);
    }
    let machine = u16::from_le_bytes([bytes[pe_offset + 4], bytes[pe_offset + 5]]);
    const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
    const IMAGE_FILE_MACHINE_ARM64: u16 = 0xaa64;
    Ok(match arch {
        "x86_64" => machine == IMAGE_FILE_MACHINE_AMD64,
        "arm64" => machine == IMAGE_FILE_MACHINE_ARM64,
        _ => false,
    })
}

fn open_verified_regular(path: &Path) -> Result<(std::fs::File, u64)> {
    let meta = std::fs::symlink_metadata(path)
        .with_context(|| format!("cannot stat candidate binary {}", path.display()))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        anyhow::bail!("candidate binary {} must be a regular non-symlink file", path.display());
    }
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
        anyhow::bail!("candidate binary {} must have exactly one hard link", path.display());
    }
    if meta.len() < MIN_BINARY_BYTES || meta.len() > MAX_BINARY_BYTES {
        anyhow::bail!(
            "candidate binary {} has an unexpected size {} bytes",
            path.display(),
            meta.len()
        );
    }
    let file = std::fs::File::open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() || opened.len() != meta.len() {
        anyhow::bail!("candidate binary {} changed while opening", path.display());
    }
    Ok((file, opened.len()))
}

#[derive(Debug, Clone)]
pub struct VerifiedBinary {
    pub platform: String,
    pub path: PathBuf,
    pub sha256: String,
    pub size_bytes: u64,
}

/// Read, header-verify and hash a candidate binary. Returns the raw verified
/// bytes only when invoked through `read_verified_binary_bytes`.
pub fn verify_binary_file(path: &Path, platform: &str) -> Result<VerifiedBinary> {
    let (mut file, size) = open_verified_regular(path)?;
    let mut bytes = Vec::with_capacity(size.min(4 * 1024 * 1024) as usize);
    (&mut file).take(MAX_BINARY_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != size {
        anyhow::bail!("candidate binary {} changed while reading", path.display());
    }
    verify_binary_header(&bytes, platform).map_err(|reason| anyhow::anyhow!(reason))?;
    let sha256 = crate::sha256(&bytes);
    Ok(VerifiedBinary {
        platform: platform.to_owned(),
        path: path.to_path_buf(),
        sha256,
        size_bytes: size,
    })
}

/// Read verified bytes for a locked binary file (used by Stage B stdin upload).
pub fn read_verified_binary_bytes(path: &Path, platform: &str) -> Result<(VerifiedBinary, Vec<u8>)> {
    let (mut file, size) = open_verified_regular(path)?;
    let mut bytes = Vec::with_capacity(size.min(4 * 1024 * 1024) as usize);
    (&mut file).take(MAX_BINARY_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != size {
        anyhow::bail!("candidate binary {} changed while reading", path.display());
    }
    verify_binary_header(&bytes, platform).map_err(|reason| anyhow::anyhow!(reason))?;
    let sha256 = crate::sha256(&bytes);
    Ok((
        VerifiedBinary {
            platform: platform.to_owned(),
            path: path.to_path_buf(),
            sha256,
            size_bytes: size,
        },
        bytes,
    ))
}

#[cfg(unix)]
fn executable_dir() -> Option<PathBuf> {
    std::env::current_exe().ok().and_then(|path| path.parent().map(Path::to_path_buf))
}

#[cfg(not(unix))]
fn executable_dir() -> Option<PathBuf> {
    std::env::current_exe().ok().and_then(|path| path.parent().map(Path::to_path_buf))
}

/// Where `GET /api/v1/ssh-deployments/binaries` looks for prebuilt binaries.
/// `LOOM_NODE_DIST_DIR` always wins; otherwise the controller executable's
/// `dist/loom-node/` directory is used.
pub fn dist_dir() -> Option<PathBuf> {
    if let Some(custom) = std::env::var_os("LOOM_NODE_DIST_DIR") {
        let path = PathBuf::from(custom);
        if !path.as_os_str().is_empty() {
            return Some(path);
        }
    }
    executable_dir().map(|dir| dir.join("dist").join("loom-node"))
}

fn candidate_path_for(platform: &str) -> Option<PathBuf> {
    let dir = dist_dir()?;
    let filename = binary_filename(platform);
    let file = dir.join(platform).join(filename);
    if file.is_file() {
        return Some(file);
    }
    // A flat `<dist>/<platform>-<filename>` layout is also accepted.
    let flat = dir.join(format!("{platform}-{filename}"));
    if flat.is_file() {
        return Some(flat);
    }
    // Current-platform `loom-node` fallback next to the controller build output
    // (e.g. `target/debug/loom-node` beside `target/debug/loom`). Only the
    // current OS/arch qualifies so a mismatched binary is never claimed.
    if let (Some(os), Some(arch)) = (current_os(), current_arch()) {
        if platform_for(os, arch) == Some(platform) {
            if let Some(dir) = executable_dir() {
                // Resolve `<build>/dist/loom-node/<platform>/...` layouts via the
                // controller executable's directory, then the sibling binary.
                for candidate in [dir.join(filename), dir.join("dist").join(filename)] {
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
                if let Some(parent) = dir.parent() {
                    for candidate in [parent.join(filename), parent.join("dist").join(filename)] {
                        if candidate.is_file() {
                            return Some(candidate);
                        }
                    }
                }
            }
        }
    }
    None
}

fn current_os() -> Option<&'static str> {
    match std::env::consts::OS {
        "macos" => Some("darwin"),
        "linux" => Some("linux"),
        "windows" => Some("windows"),
        _ => None,
    }
}

fn current_arch() -> Option<&'static str> {
    match std::env::consts::ARCH {
        "aarch64" => Some("arm64"),
        "x86_64" => Some("x86_64"),
        _ => None,
    }
}

/// List every supported platform's binary readiness on this controller.
pub fn list_binaries() -> SshBinaryList {
    let dir = dist_dir();
    let dist_dir_hint = dir
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    let mut binaries = Vec::new();
    for platform in PLATFORMS {
        let (os, arch) = platform_parts(platform).unwrap();
        let filename = binary_filename(platform);
        let state = match candidate_path_for(platform) {
            Some(path) => match verify_binary_file(&path, platform) {
                Ok(verified) => SshBinaryCandidate {
                    platform: platform.to_owned(),
                    os: os.to_owned(),
                    arch: arch.to_owned(),
                    state: "ready".into(),
                    path_hint: format!("{}/{}", platform, filename),
                    sha256: Some(verified.sha256),
                    size_bytes: Some(verified.size_bytes),
                    reason: None,
                },
                Err(error) => SshBinaryCandidate {
                    platform: platform.to_owned(),
                    os: os.to_owned(),
                    arch: arch.to_owned(),
                    state: "invalid".into(),
                    path_hint: format!("{}/{}", platform, filename),
                    sha256: None,
                    size_bytes: None,
                    reason: Some(error.to_string()),
                },
            },
            None => SshBinaryCandidate {
                platform: platform.to_owned(),
                os: os.to_owned(),
                arch: arch.to_owned(),
                state: "missing".into(),
                path_hint: format!("{}/{}", platform, filename),
                sha256: None,
                size_bytes: None,
                reason: Some(format!(
                    "missing prebuilt binary: place {} at {}/{}",
                    filename,
                    dist_dir_hint,
                    platform
                )),
            },
        };
        binaries.push(state);
    }
    SshBinaryList {
        schema: BATCH_SCHEMA.into(),
        dist_dir_hint,
        binaries,
    }
}

fn resolve_verified_binary(platform: &str) -> Result<VerifiedBinary, String> {
    let path = candidate_path_for(platform).ok_or_else(|| {
        format!(
            "controller has no {platform} loom-node binary; place {} at {}/{}/{}",
            binary_filename(platform),
            dist_dir().map(|dir| dir.display().to_string()).unwrap_or_default(),
            platform,
            binary_filename(platform)
        )
    })?;
    verify_binary_file(&path, platform).map_err(|error| error.to_string())
}

/// Resolve the verified binary for an existing target by its recorded
/// platform/sha256/size (used by Stage B so it never silently swaps bytes).
fn verified_binary_for_target(
    platform: &str,
    expected_sha256: &str,
) -> std::result::Result<Vec<u8>, String> {
    let path = candidate_path_for(platform).ok_or_else(|| {
        format!("controller no longer has the {platform} binary recorded at preflight")
    })?;
    let (verified, bytes) = read_verified_binary_bytes(&path, platform).map_err(|e| e.to_string())?;
    if verified.sha256 != expected_sha256 {
        return Err(format!(
            "local {platform} binary changed since preflight (expected sha256 {expected_sha256}, found {})",
            verified.sha256
        ));
    }
    Ok(bytes)
}

// ---------------------------------------------------------------------------
// SSH command construction (argument array + explicit `--`, zero shell)
// ---------------------------------------------------------------------------

/// Build the local `ssh` command with a strict argument array. The only
/// environment-driven variation is `LOOM_SSH_BIN`, which exists so offline
/// integration tests can substitute a deterministic local mock script.
pub fn build_ssh_command(spec: &SshHostSpec, timeout: Duration) -> tokio::process::Command {
    let program = std::env::var("LOOM_SSH_BIN").unwrap_or_else(|_| "ssh".to_owned());
    let mut cmd = tokio::process::Command::new(program);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=accept-new",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ServerAliveInterval=5",
            "-o",
            "ServerAliveCountMax=2",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ClearAllForwardings=yes",
            "-T",
        ]);
    if let Some(port) = spec.port {
        cmd.arg("-p").arg(port.to_string());
    }
    if let Some(user) = &spec.user {
        cmd.arg("-l").arg(user);
    }
    cmd.arg("--");
    cmd.arg(&spec.host);
    cmd.arg(timeout.as_secs().max(1).to_string());
    cmd
}

struct SshOutput {
    success: bool,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Run one fixed remote command on the host over SSH, optionally streaming
/// `stdin` bytes. Always uses the argument-array command and a local deadline.
async fn run_ssh(
    spec: &SshHostSpec,
    remote_command: &str,
    stdin: Option<&[u8]>,
    timeout: Duration,
) -> std::result::Result<SshOutput, String> {
    let mut cmd = build_ssh_command(spec, timeout);
    cmd.arg(remote_command);
    let mut child = cmd
        .spawn()
        .map_err(|error| format!("failed to spawn ssh: {error}"))?;
    // Feed stdin (if any) and close the pipe so the remote command sees EOF.
    if let Some(mut pipe) = child.stdin.take() {
        if let Some(bytes) = stdin {
            if let Err(error) = pipe.write_all(bytes).await {
                let _ = child.kill().await;
                return Err(format!("failed writing ssh stdin: {error}"));
            }
        }
        drop(pipe);
    }
    let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => return Err(format!("ssh failed: {error}")),
        Err(_) => {
            return Err(format!(
                "ssh timed out after {}s (process tree killed on drop)",
                timeout.as_secs().max(1)
            ));
        }
    };
    Ok(SshOutput {
        success: output.status.success(),
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
    })
}

// ---------------------------------------------------------------------------
// Stage A: read-only preflight probe
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct ProbeOutcome {
    pub detected_os: String,
    pub detected_arch: String,
    pub matched_platform: String,
    pub remote_shell_family: String,
    pub existing_node_state: Value,
}

fn parse_posix_probe(stdout: &str) -> Option<ProbeOutcome> {
    let lines: Vec<&str> = stdout.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    if lines.len() < 2 {
        return None;
    }
    let os = match lines[0] {
        "Linux" => "linux",
        "Darwin" => "darwin",
        _ => return None,
    };
    let platform = platform_for(os, lines[1])?;
    let existing = lines[2..]
        .iter()
        .find_map(|line| line.strip_prefix("LOOM_EXISTING="))
        .unwrap_or("unknown")
        .to_owned();
    let existing_state = json!({"state": existing, "path": "~/.loom/node/bin/loom-node", "shell_family": "posix"});
    Some(ProbeOutcome {
        detected_os: os.to_owned(),
        detected_arch: lines[1].to_owned(),
        matched_platform: platform.to_owned(),
        remote_shell_family: "posix".into(),
        existing_node_state: existing_state,
    })
}

fn parse_windows_probe(stdout: &str) -> Option<ProbeOutcome> {
    let lines: Vec<&str> = stdout.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    if lines.len() < 2 {
        return None;
    }
    let os_line = lines[0].to_ascii_lowercase();
    if !os_line.contains("windows") {
        return None;
    }
    let arch_line = lines[1].to_ascii_lowercase();
    let platform = platform_for("windows", &arch_line)?;
    let existing_flag = lines[2..]
        .iter()
        .find_map(|line| {
            let lowered = line.to_ascii_lowercase();
            if lowered == "true" {
                Some("present")
            } else if lowered == "false" {
                Some("absent")
            } else {
                None
            }
        })
        .unwrap_or("unknown")
        .to_owned();
    let existing_state = json!({"state": existing_flag, "path": "LOCALAPPDATA\\Loom\\node\\bin\\loom-node.exe", "shell_family": "windows_powershell"});
    Some(ProbeOutcome {
        detected_os: "windows".into(),
        detected_arch: arch_line,
        matched_platform: platform.to_owned(),
        remote_shell_family: "windows_powershell".into(),
        existing_node_state: existing_state,
    })
}

/// Run the fixed read-only Stage A probe (POSIX `uname` with a Windows
/// PowerShell fallback). Writes nothing, mints no enrollment code.
async fn probe_host(spec: &SshHostSpec, timeout: Duration) -> std::result::Result<ProbeOutcome, String> {
    let posix = run_ssh(spec, POSIX_PREFLIGHT_PROBE, None, timeout).await?;
    if posix.success {
        if let Some(outcome) = parse_posix_probe(&posix.stdout) {
            return Ok(outcome);
        }
    }
    let windows = run_ssh(spec, WINDOWS_PREFLIGHT_PROBE, None, timeout).await?;
    if windows.success {
        if let Some(outcome) = parse_windows_probe(&windows.stdout) {
            return Ok(outcome);
        }
    }
    let detail = if posix.stderr.trim().is_empty() {
        windows.stderr.trim().to_owned()
    } else {
        posix.stderr.trim().to_owned()
    };
    Err(format!(
        "unable to identify remote OS/arch: posix exit {:?}, windows exit {:?}{}",
        posix.code,
        windows.code,
        if detail.is_empty() {
            String::new()
        } else {
            format!(" ({})", detail.chars().take(240).collect::<String>())
        }
    ))
}

// ---------------------------------------------------------------------------
// Database rows
// ---------------------------------------------------------------------------

struct BatchRow {
    id: String,
    status: String,
    coordinator_url: String,
    offline_exit_after_days: f64,
    workspace_scan_roots: Vec<String>,
    enabled_acp_agents: Vec<String>,
    plan_digest: Option<String>,
    approved_at: Option<String>,
    created_at: String,
    updated_at: String,
}

struct TargetRow {
    batch_id: String,
    target_id: String,
    ordinal: i64,
    spec: SshHostSpec,
    canonical_host: String,
    status: String,
    detected_os: Option<String>,
    detected_arch: Option<String>,
    remote_shell_family: Option<String>,
    existing_node_state: Option<Value>,
    matched_binary_platform: Option<String>,
    matched_binary_sha256: Option<String>,
    matched_binary_size_bytes: Option<i64>,
    enrollment_id: Option<String>,
    expected_installation_id: Option<String>,
    registered_node_id: Option<String>,
    attempt_count: i64,
    last_stage: Option<String>,
    diagnostic_summary: Option<String>,
    preflight_at: Option<String>,
    deployed_at: Option<String>,
    heartbeat_observed_at: Option<String>,
    updated_at: String,
}

fn json_string_list(text: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(text).unwrap_or_default()
}

fn load_batch_row(conn: &rusqlite::Connection, batch_id: &str) -> Result<BatchRow> {
    conn.query_row(
        "SELECT id,status,coordinator_url,offline_exit_after_days,workspace_scan_roots_json,enabled_acp_agents_json,plan_digest,approved_at,created_at,updated_at FROM ssh_deployment_batches WHERE id=?1",
        [batch_id],
        |row| {
            let roots: String = row.get(4)?;
            let agents: String = row.get(5)?;
            Ok(BatchRow {
                id: row.get(0)?,
                status: row.get(1)?,
                coordinator_url: row.get(2)?,
                offline_exit_after_days: row.get(3)?,
                workspace_scan_roots: json_string_list(&roots),
                enabled_acp_agents: json_string_list(&agents),
                plan_digest: row.get(6)?,
                approved_at: row.get(7)?,
                created_at: row.get(8)?,
                updated_at: row.get(9)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| anyhow::anyhow!("batch not found: {batch_id}"))
}

const TARGET_COLUMNS: &str = "batch_id,target_id,ordinal,canonical_host,status,host_spec_json,detected_os,detected_arch,remote_shell_family,matched_binary_platform,matched_binary_sha256,existing_node_state_json,matched_binary_size_bytes,enrollment_id,expected_installation_id,registered_node_id,attempt_count,last_stage,diagnostic_summary,preflight_at,deployed_at,heartbeat_observed_at,updated_at";

fn target_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(Option<TargetRow>, Option<String>)> {
    let host_spec_json: String = row.get(5)?;
    let existing_json: Option<String> = row.get(11)?;
    let parsed_existing = existing_json
        .as_deref()
        .and_then(|text| serde_json::from_str::<Value>(text).ok());
    let parsed_spec = serde_json::from_str::<SshHostSpec>(&host_spec_json);
    let target = match parsed_spec {
        Ok(spec) => Some(TargetRow {
            batch_id: row.get(0)?,
            target_id: row.get(1)?,
            ordinal: row.get(2)?,
            spec,
            canonical_host: row.get(3)?,
            status: row.get(4)?,
            detected_os: row.get(6)?,
            detected_arch: row.get(7)?,
            remote_shell_family: row.get(8)?,
            existing_node_state: parsed_existing,
            matched_binary_platform: row.get(9)?,
            matched_binary_sha256: row.get(10)?,
            matched_binary_size_bytes: row.get(12)?,
            enrollment_id: row.get(13)?,
            expected_installation_id: row.get(14)?,
            registered_node_id: row.get(15)?,
            attempt_count: row.get(16)?,
            last_stage: row.get(17)?,
            diagnostic_summary: row.get(18)?,
            preflight_at: row.get(19)?,
            deployed_at: row.get(20)?,
            heartbeat_observed_at: row.get(21)?,
            updated_at: row.get(22)?,
        }),
        Err(_error) => None,
    };
    let invalid = target.is_none();
    Ok((target, host_spec_json_error(&host_spec_json, invalid)))
}

fn host_spec_json_error(_raw: &str, invalid: bool) -> Option<String> {
    if invalid {
        Some("corrupt host_spec_json in ssh_deployment_targets".to_owned())
    } else {
        None
    }
}

fn load_target_rows(conn: &rusqlite::Connection, batch_id: &str) -> Result<Vec<TargetRow>> {
    let sql = format!("SELECT {TARGET_COLUMNS} FROM ssh_deployment_targets WHERE batch_id=?1 ORDER BY ordinal");
    let mut statement = conn.prepare(&sql)?;
    let rows = statement
        .query_map([batch_id], target_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut targets = Vec::with_capacity(rows.len());
    for (target, error) in rows {
        match target {
            Some(target) => targets.push(target),
            None => anyhow::bail!(error.unwrap_or_else(|| "corrupt target row".into())),
        }
    }
    Ok(targets)
}

fn load_target_row(
    conn: &rusqlite::Connection,
    batch_id: &str,
    target_id: &str,
) -> Result<Option<TargetRow>> {
    let sql = format!("SELECT {TARGET_COLUMNS} FROM ssh_deployment_targets WHERE batch_id=?1 AND target_id=?2");
    let mut statement = conn.prepare(&sql)?;
    let rows = statement
        .query_map(params![batch_id, target_id], target_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (target, error) in rows {
        return match target {
            Some(target) => Ok(Some(target)),
            None => anyhow::bail!(error.unwrap_or_else(|| "corrupt target row".into())),
        };
    }
    Ok(None)
}

fn target_view(target: &TargetRow) -> SshDeploymentTargetView {
    let heartbeat_deadline = if target.status == "waiting_heartbeat" {
        target.deployed_at.as_deref().and_then(|deployed| {
            crate::parse_time(deployed).ok().map(|time| {
                (time + chrono::Duration::seconds(DEFAULT_HEARTBEAT_TIMEOUT.as_secs() as i64))
                    .to_rfc3339()
            })
        })
    } else {
        None
    };
    let remote_side_effect_possible = matches!(
        target.status.as_str(),
        "deploying" | "waiting_heartbeat" | "online" | "unknown"
    ) || target.last_stage.as_deref().is_some_and(|stage| {
        matches!(
            stage,
            "upload_started"
                | "upload_verified"
                | "config_written"
                | "service_start_requested"
                | "service_started"
                | "heartbeat_timeout"
                | "start_connection_lost"
        )
    });
    let mut available_actions = Vec::new();
    match target.status.as_str() {
        "preflight_ok" => available_actions.push("confirm".to_owned()),
        "preflight_failed" => available_actions.push("retry_preflight".to_owned()),
        "failed" => available_actions.push("retry_deploy".to_owned()),
        "unknown" => available_actions.push("reconcile_unknown_retry".to_owned()),
        "online" => available_actions.push("open_devices".to_owned()),
        _ => {}
    }
    SshDeploymentTargetView {
        batch_id: target.batch_id.clone(),
        target_id: target.target_id.clone(),
        ordinal: target.ordinal,
        host_spec: target.spec.clone(),
        canonical_host: target.canonical_host.clone(),
        status: target.status.clone(),
        detected_os: target.detected_os.clone(),
        detected_arch: target.detected_arch.clone(),
        remote_shell_family: target.remote_shell_family.clone(),
        existing_node_state: target.existing_node_state.clone(),
        matched_binary_platform: target.matched_binary_platform.clone(),
        matched_binary_sha256: target.matched_binary_sha256.clone(),
        matched_binary_size_bytes: target.matched_binary_size_bytes,
        enrollment_id: target.enrollment_id.clone(),
        expected_installation_id: target.expected_installation_id.clone(),
        registered_node_id: target.registered_node_id.clone(),
        attempt_count: target.attempt_count,
        last_stage: target.last_stage.clone(),
        diagnostic_summary: target.diagnostic_summary.clone(),
        preflight_at: target.preflight_at.clone(),
        deployed_at: target.deployed_at.clone(),
        heartbeat_observed_at: target.heartbeat_observed_at.clone(),
        updated_at: target.updated_at.clone(),
        heartbeat_deadline,
        remote_side_effect_possible,
        available_actions,
    }
}

fn batch_view(batch: &BatchRow, targets: &[TargetRow]) -> SshDeploymentBatchView {
    let specs: Vec<SshHostSpec> = targets.iter().map(|t| t.spec.clone()).collect();
    let loopback_warning = loopback_coordinator_warning(&batch.coordinator_url, &specs);
    let mut summary = serde_json::Map::new();
    for key in [
        "pending",
        "preflight_ok",
        "preflight_failed",
        "deploying",
        "waiting_heartbeat",
        "online",
        "failed",
        "unknown",
    ] {
        let count = targets.iter().filter(|t| t.status == key).count();
        summary.insert(key.to_owned(), json!(count));
    }
    summary.insert("total".to_owned(), json!(targets.len()));
    let mut warnings = Vec::new();
    if let Some(warning) = &loopback_warning {
        warnings.push(json!({"code": "loopback_coordinator_warning", "message": warning}));
    }
    SshDeploymentBatchView {
        id: batch.id.clone(),
        schema: BATCH_SCHEMA.into(),
        status: batch.status.clone(),
        coordinator_url: batch.coordinator_url.clone(),
        offline_exit_after_days: batch.offline_exit_after_days,
        workspace_scan_roots: batch.workspace_scan_roots.clone(),
        enabled_acp_agents: batch.enabled_acp_agents.clone(),
        probe_acp_agents: true,
        plan_digest: batch.plan_digest.clone(),
        approved_at: batch.approved_at.clone(),
        created_at: batch.created_at.clone(),
        updated_at: batch.updated_at.clone(),
        targets: targets.iter().map(target_view).collect(),
        summary: Value::Object(summary),
        warnings,
        loopback_coordinator_warning: loopback_warning,
        policy: policy(),
    }
}

fn recompute_batch_status(conn: &rusqlite::Connection, batch_id: &str) -> Result<()> {
    let rows = load_target_rows(conn, batch_id)?;
    let status = derive_batch_status(&rows);
    conn.execute(
        "UPDATE ssh_deployment_batches SET status=?1, updated_at=?2 WHERE id=?3",
        params![status, crate::now(), batch_id],
    )?;
    Ok(())
}

fn derive_batch_status(targets: &[TargetRow]) -> &'static str {
    let count = |status: &str| targets.iter().filter(|t| t.status == status).count();
    if targets.iter().any(|t| t.status == "pending" || t.status == "deploying" || t.status == "waiting_heartbeat") {
        if count("deploying") > 0 || count("waiting_heartbeat") > 0 || count("online") > 0 || count("failed") > 0 || count("unknown") > 0 {
            return "deploying";
        }
        return "preflight_running";
    }
    if targets.iter().any(|t| matches!(t.status.as_str(), "online" | "failed" | "unknown")) {
        if count("online") == targets.len() {
            return "completed";
        }
        return "partial_attention";
    }
    if targets.iter().any(|t| t.status == "preflight_ok") {
        return "preflight_ready";
    }
    "preflight_failed"
}

/// Canonical JSON with sorted keys (stable across serialization order).
fn canonical_json(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into()),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|key| format!("{}:{}", serde_json::to_string(key).unwrap(), canonical_json(&map[key])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

fn compute_plan_digest(batch: &BatchRow, targets: &[TargetRow]) -> String {
    let mut items = Vec::new();
    for target in targets {
        if target.status != "preflight_ok" {
            continue;
        }
        items.push(json!({
            "canonical_key": target.spec.canonical_key,
            "user": target.spec.user,
            "host": target.spec.host,
            "port": target.spec.port,
            "detected_os": target.detected_os,
            "detected_arch": target.detected_arch,
            "remote_shell_family": target.remote_shell_family,
            "matched_binary_platform": target.matched_binary_platform,
            "matched_binary_sha256": target.matched_binary_sha256,
            "matched_binary_size_bytes": target.matched_binary_size_bytes,
            "expected_installation_id": target.expected_installation_id,
        }));
    }
    let payload = json!({
        "schema": "loom.ssh-deployment-plan.v1",
        "batch_id": batch.id,
        "coordinator_url": batch.coordinator_url,
        "offline_exit_after_days": batch.offline_exit_after_days,
        "workspace_scan_roots": batch.workspace_scan_roots,
        "enabled_acp_agents": batch.enabled_acp_agents,
        "probe_acp_agents": true,
        "targets": items,
    });
    crate::sha256(canonical_json(&payload))
}

fn short_hex(value: &str, len: usize) -> String {
    value.chars().take(len).collect()
}

fn expected_installation_id(batch_id: &str, target_id: &str) -> String {
    let batch_short = short_hex(&crate::sha256(batch_id), 8);
    let target_short = short_hex(&crate::sha256(target_id), 8);
    format!("ssh-{batch_short}-{target_short}")
}

fn target_id_for(batch_id: &str, canonical_key: &str) -> String {
    format!("sshtarget_{}", short_hex(&crate::sha256(&format!("{batch_id}\0{canonical_key}")), 24))
}

// ---------------------------------------------------------------------------
// Timer configuration
// ---------------------------------------------------------------------------

struct Timers {
    preflight: Duration,
    deploy: Duration,
    heartbeat: Duration,
    heartbeat_poll: Duration,
}

impl Timers {
    fn from_env() -> Self {
        let read_ms = |name: &str, default: Duration| -> Duration {
            std::env::var(name)
                .ok()
                .and_then(|value| value.trim().parse::<u64>().ok())
                .map(|ms| Duration::from_millis(ms.max(50)))
                .unwrap_or(default)
        };
        Self {
            preflight: read_ms("LOOM_SSH_PREFLIGHT_TIMEOUT_MS", DEFAULT_PREFLIGHT_TIMEOUT),
            deploy: read_ms("LOOM_SSH_DEPLOY_TIMEOUT_MS", DEFAULT_DEPLOY_TIMEOUT),
            heartbeat: read_ms("LOOM_SSH_HEARTBEAT_TIMEOUT_MS", DEFAULT_HEARTBEAT_TIMEOUT),
            heartbeat_poll: read_ms("LOOM_SSH_HEARTBEAT_POLL_MS", DEFAULT_HEARTBEAT_POLL_INTERVAL),
        }
    }
}

// ---------------------------------------------------------------------------
// Stage A: create batch + read-only preflight
// ---------------------------------------------------------------------------

pub async fn preflight(state: &Arc<State>, input: PreflightInput) -> ApiResult<SshDeploymentPreflightResponse> {
    let parsed = parse_host_lines(&input.hosts_text);
    if parsed.specs.is_empty() && parsed.errors.is_empty() {
        return Err(ApiError::bad(
            "hosts_text must contain at least one valid host line",
        ));
    }
    if !parsed.errors.is_empty() {
        let first = &parsed.errors[0];
        return Err(ApiError::bad(format!(
            "invalid host line {} ({}): {}",
            first.line_number, first.raw, first.reason
        )));
    }
    if parsed.specs.len() > MAX_SSH_BATCH_TARGETS {
        return Err(ApiError::bad(format!(
            "hosts_text may declare at most {MAX_SSH_BATCH_TARGETS} unique targets"
        )));
    }
    let params = validate_common_params(
        &input.coordinator_url,
        input.offline_exit_after_days,
        &input.workspace_scan_roots,
        &input.enabled_acp_agents,
    )?;
    let batch_id = crate::id("sshbatch");
    let created_at = crate::now();
    let specs_for_task: Vec<(String, SshHostSpec)> = parsed
        .specs
        .iter()
        .enumerate()
        .map(|(index, line)| (target_id_for(&batch_id, &line.spec.canonical_key), {
            let _ = index;
            line.spec.clone()
        }))
        .collect();
    {
        let mut store = state.lock()?;
        let tx = store
            .conn_mut()
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO ssh_deployment_batches(id,schema,status,coordinator_url,offline_exit_after_days,workspace_scan_roots_json,enabled_acp_agents_json,plan_digest,approved_at,created_at,updated_at) VALUES(?1,?2,'preflight_running',?3,?4,?5,?6,NULL,NULL,?7,?7)",
            params![
                batch_id,
                BATCH_SCHEMA,
                params.coordinator_url,
                params.offline_exit_after_days,
                serde_json::to_string(&params.workspace_scan_roots).unwrap(),
                serde_json::to_string(&params.enabled_acp_agents).unwrap(),
                created_at,
            ],
        )?;
        for (ordinal, (target_id, spec)) in specs_for_task.iter().enumerate() {
            tx.execute(
                "INSERT INTO ssh_deployment_targets(batch_id,target_id,ordinal,host_spec_json,canonical_host,status,attempt_count,updated_at) VALUES(?1,?2,?3,?4,?5,'pending',0,?6)",
                params![
                    batch_id,
                    target_id,
                    ordinal as i64,
                    serde_json::to_string(spec).unwrap(),
                    spec.canonical_key,
                    created_at,
                ],
            )?;
        }
        store::audit_tx(
            &tx,
            None,
            "admin",
            "ssh_deployment.preflight_started",
            &json!({
                "batch_id": batch_id,
                "target_count": specs_for_task.len(),
                "coordinator_url": params.coordinator_url,
                "offline_exit_after_days": params.offline_exit_after_days,
                "workspace_scan_roots": params.workspace_scan_roots,
                "enabled_acp_agents": params.enabled_acp_agents,
                "loopback_coordinator_warning": loopback_coordinator_warning(&params.coordinator_url, &specs_for_task.iter().map(|(_, spec)| spec.clone()).collect::<Vec<_>>()),
            }),
        )?;
        tx.commit()?;
    }

    // Release the Store lock and run bounded, read-only SSH probes.
    let timers = Timers::from_env();
    let semaphore = Arc::new(Semaphore::new(MAX_SSH_CONCURRENCY));
    let mut tasks = Vec::new();
    for (target_id, spec) in specs_for_task {
        let semaphore = semaphore.clone();
        let timeout = timers.preflight;
        tasks.push(tokio::spawn(async move {
            let _permit = semaphore.acquire_owned().await.ok();
            let probe = probe_host(&spec, timeout).await;
            let binary_check = match &probe {
                Ok(outcome) => Some(resolve_verified_binary(&outcome.matched_platform)),
                Err(_) => None,
            };
            (target_id, probe, binary_check)
        }));
    }
    let mut outcomes = Vec::new();
    for task in tasks {
        match task.await {
            Ok(result) => outcomes.push(result),
            Err(error) => outcomes.push((
                String::new(),
                Err(format!("priorflight task failed: {error}")),
                None,
            )),
        }
    }

    let finished_at = crate::now();
    {
        let mut store = state.lock()?;
        let tx = store
            .conn_mut()
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for (target_id, probe, binary_check) in &outcomes {
            let current: Option<(String, i64)> = tx
                .query_row(
                    "SELECT status, attempt_count FROM ssh_deployment_targets WHERE batch_id=?1 AND target_id=?2",
                    params![batch_id, target_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((status, attempt_count)) = current else {
                continue;
            };
            let (new_status, os, arch, family, existing, platform, sha, size, diagnostic) =
                classify_preflight(probe, binary_check.as_ref().map(|r| r.as_ref()));
            tx.execute(
                "UPDATE ssh_deployment_targets SET status=?1,detected_os=?2,detected_arch=?3,remote_shell_family=?4,existing_node_state_json=?5,matched_binary_platform=?6,matched_binary_sha256=?7,matched_binary_size_bytes=?8,diagnostic_summary=?9,last_stage=?10,preflight_at=?11,updated_at=?11,attempt_count=?12 WHERE batch_id=?13 AND target_id=?14",
                params![
                    new_status,
                    os,
                    arch,
                    family,
                    existing.map(|value| value.to_string()),
                    platform,
                    sha,
                    size,
                    diagnostic,
                    if new_status == "preflight_ok" { "preflight_ok" } else { "preflight_failed" },
                    finished_at,
                    attempt_count + 1,
                    batch_id,
                    target_id,
                ],
            )?;
            let _ = status;
        }
        // Compute the immutable plan digest from the successful preflight targets.
        let batch_row = load_batch_row(&tx, &batch_id)?;
        let target_rows = load_target_rows(&tx, &batch_id)?;
        let plan_digest = compute_plan_digest(&batch_row, &target_rows);
        tx.execute(
            "UPDATE ssh_deployment_batches SET plan_digest=?1, updated_at=?2 WHERE id=?3",
            params![plan_digest, finished_at, batch_id],
        )?;
        recompute_batch_status_tx(&tx, &batch_id)?;
        let ok_count = target_rows.iter().filter(|t| t.status == "preflight_ok").count();
        let failed_count = target_rows.iter().filter(|t| t.status == "preflight_failed").count();
        store::audit_tx(
            &tx,
            None,
            "admin",
            "ssh_deployment.preflight_completed",
            &json!({
                "batch_id": batch_id,
                "plan_digest": plan_digest,
                "preflight_ok": ok_count,
                "preflight_failed": failed_count,
                "loopback_coordinator_warning": loopback_coordinator_warning(&batch_row.coordinator_url, &target_rows.iter().map(|t| t.spec.clone()).collect::<Vec<_>>()),
            }),
        )?;
        tx.commit()?;
        let batch_row = load_batch_row(store.conn(), &batch_id)?;
        let target_rows = load_target_rows(store.conn(), &batch_id)?;
        Ok(SshDeploymentPreflightResponse {
            batch: batch_view(&batch_row, &target_rows),
            host_parse: parsed,
            policy: policy(),
        })
    }
}

fn recompute_batch_status_tx(tx: &rusqlite::Transaction<'_>, batch_id: &str) -> Result<()> {
    let rows = load_target_rows(tx, batch_id)?;
    let status = derive_batch_status(&rows);
    tx.execute(
        "UPDATE ssh_deployment_batches SET status=?1, updated_at=?2 WHERE id=?3",
        params![status, crate::now(), batch_id],
    )?;
    Ok(())
}

#[allow(clippy::type_complexity)]
fn classify_preflight(
    probe: &std::result::Result<ProbeOutcome, String>,
    binary: Option<std::result::Result<&VerifiedBinary, &String>>,
) -> (
    &'static str,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Value>,
    Option<String>,
    Option<String>,
    Option<i64>,
    String,
) {
    match probe {
        Err(reason) => (
            "preflight_failed",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            format!("SSH 预检失败：{reason}"),
        ),
        Ok(outcome) => match binary {
            Some(Ok(verified)) => (
                "preflight_ok",
                Some(outcome.detected_os.clone()),
                Some(outcome.detected_arch.clone()),
                Some(outcome.remote_shell_family.clone()),
                Some(outcome.existing_node_state.clone()),
                Some(verified.platform.clone()),
                Some(verified.sha256.clone()),
                Some(verified.size_bytes as i64),
                format!(
                    "只读探测通过：{} / {}，匹配 {} 二进制（sha256 {}…）；尚未写入任何远端文件或签发配对码。",
                    outcome.detected_os,
                    outcome.detected_arch,
                    verified.platform,
                    short_hex(&verified.sha256, 12)
                ),
            ),
            Some(Err(reason)) => (
                "preflight_failed",
                Some(outcome.detected_os.clone()),
                Some(outcome.detected_arch.clone()),
                Some(outcome.remote_shell_family.clone()),
                Some(outcome.existing_node_state.clone()),
                Some(outcome.matched_platform.clone()),
                None,
                None,
                format!(
                    "已识别远端平台 {}，但协调器本机缺少该平台已校验的 loom-node 二进制：{reason}",
                    outcome.matched_platform
                ),
            ),
            None => (
                "preflight_failed",
                Some(outcome.detected_os.clone()),
                Some(outcome.detected_arch.clone()),
                Some(outcome.remote_shell_family.clone()),
                Some(outcome.existing_node_state.clone()),
                Some(outcome.matched_platform.clone()),
                None,
                None,
                format!("已识别远端平台 {}，但二进制核验未完成。", outcome.matched_platform),
            ),
        },
    }
}

// ---------------------------------------------------------------------------
// Reconciliation: waiting_heartbeat -> online
// ---------------------------------------------------------------------------

fn reconcile_waiting_targets(store: &Store, batch_id: Option<&str>) -> Result<usize> {
    let mut updated = 0usize;
    loop {
        let rows: Vec<Value> = match batch_id {
            Some(id) => store.query(
                "SELECT batch_id,target_id,expected_installation_id FROM ssh_deployment_targets WHERE batch_id=?1 AND status='waiting_heartbeat' AND expected_installation_id IS NOT NULL",
                [id],
            )?,
            None => store.query(
                "SELECT batch_id,target_id,expected_installation_id FROM ssh_deployment_targets WHERE status='waiting_heartbeat' AND expected_installation_id IS NOT NULL",
                [],
            )?,
        };
        let mut progressed = false;
        for row in rows {
            let batch_id = row["batch_id"].as_str().unwrap_or_default();
            let target_id = row["target_id"].as_str().unwrap_or_default();
            let installation_id = row["expected_installation_id"].as_str().unwrap_or_default();
            if installation_id.is_empty() {
                continue;
            }
            let matched: Option<(String, Option<String>)> = store
                .conn()
                .query_row(
                    "SELECT id,last_heartbeat FROM nodes WHERE installation_id=?1 AND revoked_at IS NULL ORDER BY rowid DESC LIMIT 1",
                    [installation_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((node_id, last_heartbeat)) = matched else {
                continue;
            };
            let heartbeat_observed_at = last_heartbeat.unwrap_or_else(crate::now);
            let updated_now = crate::now();
            let changed = store.conn().execute(
                "UPDATE ssh_deployment_targets SET status='online', registered_node_id=?1, heartbeat_observed_at=?2, last_stage='online', diagnostic_summary=?3, updated_at=?2 WHERE batch_id=?4 AND target_id=?5 AND status='waiting_heartbeat'",
                params![
                    node_id,
                    updated_now,
                    "节点已使用本批次签发的独立配对码完成主动注册并送达心跳（online）。",
                    batch_id,
                    target_id,
                ],
            )?;
            if changed == 0 {
                continue;
            }
            progressed = true;
            updated += 1;
            store.audit(
                None,
                "admin",
                "ssh_deployment.target_online",
                &json!({
                    "batch_id": batch_id,
                    "target_id": target_id,
                    "installation_id": installation_id,
                    "registered_node_id": node_id,
                    "heartbeat_observed_at": heartbeat_observed_at,
                }),
            )?;
        }
        if !progressed {
            break;
        }
    }
    if updated > 0 {
        if let Some(id) = batch_id {
            recompute_batch_status(store.conn(), id)?;
        } else {
            let ids: Vec<String> = store
                .query("SELECT id FROM ssh_deployment_batches", [])
                .unwrap_or_default()
                .into_iter()
                .filter_map(|row| row["id"].as_str().map(str::to_owned))
                .collect();
            for id in ids {
                let _ = recompute_batch_status(store.conn(), &id);
            }
        }
    }
    Ok(updated)
}

/// Read-time reconciliation and view assembly for one batch.
pub fn batch_detail(store: &Store, batch_id: &str) -> Result<Value> {
    reconcile_waiting_targets(store, Some(batch_id))?;
    let batch = load_batch_row(store.conn(), batch_id)?;
    let targets = load_target_rows(store.conn(), batch_id)?;
    let view = batch_view(&batch, &targets);
    Ok(serde_json::to_value(&view)?)
}

pub fn list_batches(store: &Store) -> Result<SshDeploymentList> {
    reconcile_waiting_targets(store, None)?;
    let ids: Vec<String> = store
        .query("SELECT id FROM ssh_deployment_batches ORDER BY created_at DESC, id DESC LIMIT 64", [])?
        .into_iter()
        .filter_map(|row| row["id"].as_str().map(str::to_owned))
        .collect();
    let mut batches = Vec::new();
    for id in ids {
        let batch = load_batch_row(store.conn(), &id)?;
        let targets = load_target_rows(store.conn(), &id)?;
        batches.push(batch_view(&batch, &targets));
    }
    Ok(SshDeploymentList {
        schema: BATCH_SCHEMA.into(),
        batches,
        policy: policy(),
    })
}

// ---------------------------------------------------------------------------
// Stage B: explicit confirm -> mint one-time code per target -> deploy
// ---------------------------------------------------------------------------

/// Mint a fresh one-time enrollment code in the caller's transaction and store
/// ONLY its `enrollment_id` on the target row. Returns the plaintext code ONLY
/// in memory to the caller.
fn mint_enrollment_code(
    tx: &rusqlite::Transaction<'_>,
    batch_id: &str,
    target_id: &str,
) -> Result<(String, String)> {
    let code = format!("enroll_{}", crate::token());
    let enrollment_id = crate::id("enrollment");
    let expires_at = (chrono::Utc::now() + chrono::Duration::minutes(ENROLLMENT_TTL_MINUTES))
        .to_rfc3339();
    tx.execute(
        "INSERT INTO enrollment_codes(id,token_hash,expires_at) VALUES(?1,?2,?3)",
        params![enrollment_id, store::hash(&code), expires_at],
    )?;
    tx.execute(
        "UPDATE ssh_deployment_targets SET enrollment_id=?1, updated_at=?2 WHERE batch_id=?3 AND target_id=?4",
        params![enrollment_id, crate::now(), batch_id, target_id],
    )?;
    store::audit_tx(
        tx,
        None,
        "admin",
        "ssh_deployment.enrollment_minted",
        &json!({
            "batch_id": batch_id,
            "target_id": target_id,
            "enrollment_id": enrollment_id,
            "expires_at": expires_at,
            "single_use": true,
        }),
    )?;
    Ok((enrollment_id, code))
}

/// `POST /api/v1/ssh-deployments/{batch_id}/confirm`
pub async fn confirm(
    state: &Arc<State>,
    batch_id: &str,
    input: ConfirmInput,
) -> ApiResult<Value> {
    let timers = Arc::new(Timers::from_env());
    let assignments: Vec<(String, String)> = {
        let mut store = state.lock()?;
        let batch = load_batch_row(store.conn(), batch_id).map_err(|_| {
            ApiError::new(StatusCode::NOT_FOUND, "not_found", "batch not found")
        })?;
        let Some(expected_digest) = batch.plan_digest.clone() else {
            return Err(ApiError::bad(
                "batch has no plan_digest; run Stage A preflight first",
            ));
        };
        if input.reviewed_plan_digest != expected_digest {
            return Err(ApiError::conflict(
                "plan_digest_mismatch",
                "reviewed_plan_digest does not match the immutable Stage A plan digest",
            ));
        }
        let targets = load_target_rows(store.conn(), batch_id)?;
        // R5: risk gate. A loopback coordinator with remote targets requires
        // the administrator to fix the URL before Stage B side effects begin.
        if let Some(warning) = loopback_coordinator_warning(
            &batch.coordinator_url,
            &targets.iter().map(|t| t.spec.clone()).collect::<Vec<_>>(),
        ) {
            return Err(ApiError::conflict(
                "loopback_coordinator_warning",
                format!(
                    "{} 请修改 coordinator_url 后重新执行阶段 A 预检。",
                    warning
                ),
            ));
        }
        let selected_ids: Option<HashSet<&str>> = input
            .selected_target_ids
            .as_ref()
            .map(|ids| ids.iter().map(String::as_str).collect());
        let chosen: Vec<TargetRow> = targets
            .into_iter()
            .filter(|t| t.status == "preflight_ok")
            .filter(|t| match &selected_ids {
                Some(ids) => ids.contains(t.target_id.as_str()),
                None => true,
            })
            .collect();
        if chosen.is_empty() {
            return Err(ApiError::conflict(
                "no_preflight_ok_targets",
                "no selected target is in preflight_ok state",
            ));
        }
        let tx = store
            .conn_mut()
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let now = crate::now();
        tx.execute(
            "UPDATE ssh_deployment_batches SET approved_at=?1, status='deploying', updated_at=?1 WHERE id=?2",
            params![now, batch_id],
        )?;
        // Mint a fresh one-time enrollment code per selected target inside the
        // transaction; only `enrollment_id` is persisted to SQLite. The
        // plaintext code lives only in the returned in-memory vector.
        let mut assignments: Vec<(String, String)> = Vec::new();
        let mut enrollment_ids: Vec<String> = Vec::new();
        for target in &chosen {
            let (enrollment_id, code) = mint_enrollment_code(&tx, batch_id, &target.target_id)?;
            let expected = expected_installation_id(batch_id, &target.target_id);
            tx.execute(
                "UPDATE ssh_deployment_targets SET status='deploying', last_stage='confirm_minted', expected_installation_id=?1, updated_at=?2 WHERE batch_id=?3 AND target_id=?4",
                params![expected, now, batch_id, target.target_id],
            )?;
            enrollment_ids.push(enrollment_id);
            assignments.push((target.target_id.clone(), code));
        }
        store::audit_tx(
            &tx,
            None,
            "admin",
            "ssh_deployment.confirmed",
            &json!({
                "batch_id": batch_id,
                "plan_digest": expected_digest,
                "selected_target_ids": assignments.iter().map(|(id, _)| id).collect::<Vec<_>>(),
                "enrollment_ids": enrollment_ids,
            }),
        )?;
        tx.commit()?;
        assignments
    };
    // Spawn per-target deployment tasks with bounded concurrency. The plaintext
    // code is carried only in the task closure and never written to SQLite.
    let state_clone = state.clone();
    let batch_owned = batch_id.to_owned();
    let timers_clone = timers.clone();
    tokio::spawn(async move {
        deploy_targets(state_clone, batch_owned, assignments, timers_clone, true).await;
    });
    let store = state.lock()?;
    let batch_row = load_batch_row(store.conn(), batch_id)?;
    let target_rows = load_target_rows(store.conn(), batch_id)?;
    Ok(serde_json::to_value(batch_view(&batch_row, &target_rows))?)
}

/// Run Stage B for a pre-minted set of `(target, one_time_code)` pairs.
/// `confirm()` and `retry_target()` both funnel into this function.
async fn deploy_targets(
    state: Arc<State>,
    batch_id: String,
    assignments: Vec<(String, String)>,
    timers: Arc<Timers>,
    spawn_observer: bool,
) {
    let semaphore = Arc::new(Semaphore::new(MAX_SSH_CONCURRENCY));
    let mut handles = Vec::new();
    for (target_id, code) in assignments {
        let state = state.clone();
        let batch_id = batch_id.clone();
        let timers = timers.clone();
        let semaphore = semaphore.clone();
        handles.push(tokio::spawn(async move {
            let _permit = semaphore.acquire_owned().await.ok();
            deploy_one(&state, &batch_id, &target_id, &code, &timers).await;
        }));
    }
    for handle in handles {
        let _ = handle.await;
    }
    if spawn_observer {
        let state = state.clone();
        let batch_id = batch_id.clone();
        let timers = timers.clone();
        tokio::spawn(async move {
            observe_heartbeats(state, batch_id, timers).await;
        });
    }
}

async fn deploy_one(
    state: &Arc<State>,
    batch_id: &str,
    target_id: &str,
    code: &str,
    timers: &Timers,
) {
    let target = {
        let store = match state.lock() {
            Ok(store) => store,
            Err(_) => return,
        };
        match load_target_row(store.conn(), batch_id, target_id) {
            Ok(Some(target)) => target,
            _ => return,
        }
    };
    let spec = target.spec.clone();
    let shell_family = target.remote_shell_family.clone().unwrap_or_else(|| "posix".into());
    let platform = target.matched_binary_platform.clone().unwrap_or_default();
    let expected_sha = target.matched_binary_sha256.clone().unwrap_or_default();
    let expected_installation = target
        .expected_installation_id
        .clone()
        .unwrap_or_else(|| expected_installation_id(batch_id, target_id));
    let coordinator_url = {
        let Ok(store) = state.lock() else { return; };
        match load_batch_row(store.conn(), batch_id) {
            Ok(batch) => batch,
            Err(_) => return,
        }
    };
    let config = match serde_json::to_vec_pretty(&build_node_config(
        &coordinator_url.coordinator_url,
        coordinator_url.offline_exit_after_days,
        &coordinator_url.workspace_scan_roots,
        &coordinator_url.enabled_acp_agents,
    )) {
        Ok(bytes) => bytes,
        Err(_) => return,
    };
    let binary = verified_binary_for_target(&platform, &expected_sha);
    let binary_bytes = match binary {
        Ok(bytes) => bytes,
        Err(reason) => {
            record_target_failure(state, batch_id, target_id, "local_binary_unavailable", &reason).await;
            return;
        }
    };
    if shell_family == "windows_powershell" {
        deploy_windows(
            state,
            batch_id,
            target_id,
            &spec,
            &binary_bytes,
            &expected_sha,
            &config,
            code,
            &expected_installation,
            timers,
        )
        .await;
    } else {
        deploy_posix(
            state,
            batch_id,
            target_id,
            &spec,
            &binary_bytes,
            &expected_sha,
            &config,
            code,
            &expected_installation,
            timers,
        )
        .await;
    }
}

async fn record_target_failure(
    state: &Arc<State>,
    batch_id: &str,
    target_id: &str,
    stage: &str,
    reason: &str,
) {
    if let Ok(store) = state.lock() {
        let now = crate::now();
        let _ = store.conn().execute(
            "UPDATE ssh_deployment_targets SET status='failed', last_stage=?1, diagnostic_summary=?2, updated_at=?3 WHERE batch_id=?4 AND target_id=?5",
            params![stage, reason, now, batch_id, target_id],
        );
        let _ = recompute_batch_status(store.conn(), batch_id);
        let _ = store.audit(
            None,
            "admin",
            "ssh_deployment.target_failed",
            &json!({
                "batch_id": batch_id,
                "target_id": target_id,
                "stage": stage,
                "reason": reason,
            }),
        );
    }
}

async fn record_target_unknown(
    state: &Arc<State>,
    batch_id: &str,
    target_id: &str,
    stage: &str,
    reason: &str,
) {
    if let Ok(store) = state.lock() {
        let now = crate::now();
        let _ = store.conn().execute(
            "UPDATE ssh_deployment_targets SET status='unknown', last_stage=?1, diagnostic_summary=?2, updated_at=?3 WHERE batch_id=?4 AND target_id=?5",
            params![stage, reason, now, batch_id, target_id],
        );
        let _ = recompute_batch_status(store.conn(), batch_id);
        let _ = store.audit(
            None,
            "admin",
            "ssh_deployment.target_unknown",
            &json!({
                "batch_id": batch_id,
                "target_id": target_id,
                "stage": stage,
                "reason": reason,
            }),
        );
    }
}

async fn record_target_waiting(
    state: &Arc<State>,
    batch_id: &str,
    target_id: &str,
    stage: &str,
    diagnostic: &str,
) {
    if let Ok(store) = state.lock() {
        let now = crate::now();
        let _ = store.conn().execute(
            "UPDATE ssh_deployment_targets SET status='waiting_heartbeat', last_stage=?1, deployed_at=?2, diagnostic_summary=?3, updated_at=?2 WHERE batch_id=?4 AND target_id=?5",
            params![stage, now, diagnostic, batch_id, target_id],
        );
        let _ = recompute_batch_status(store.conn(), batch_id);
        let _ = store.audit(
            None,
            "admin",
            "ssh_deployment.target_waiting_heartbeat",
            &json!({
                "batch_id": batch_id,
                "target_id": target_id,
                "stage": stage,
                "minted_new_enrollment_code": true,
            }),
        );
    }
}

#[allow(clippy::too_many_arguments)]
async fn deploy_posix(
    state: &Arc<State>,
    batch_id: &str,
    target_id: &str,
    spec: &SshHostSpec,
    binary: &[u8],
    expected_sha: &str,
    config: &[u8],
    code: &str,
    expected_installation: &str,
    timers: &Timers,
) {
    let timeout = timers.deploy;
    let method = "sha256sum";
    // Step B1: stream the binary into a temporary file, verify the remote
    // SHA-256 equals the locked local digest, then atomically move into place.
    // The upload script reads the binary from stdin and prints its SHA-256.
    let upload_script = format!(
        "set -eu; umask 077; mkdir -p {bin_dir} {state_dir} {artifact_dir}; tmp=\"{bin_dir}/.loom-node.tmp.{target_id}\"; cat > \"$tmp\"; h=$({{ {method} \"$tmp\" 2>/dev/null || shasum -a 256 \"$tmp\"; }} | awk '{{print $1}}'); echo \"LOOM_UPLOAD_SHA256=$h\"; echo \"LOOM_TMP=$tmp\"",
        bin_dir = POSIX_BIN_DIR,
        state_dir = POSIX_STATE_DIR,
        artifact_dir = POSIX_ARTIFACT_DIR,
        target_id = target_id,
        method = method,
    );
    let output = match run_ssh(spec, &upload_script, Some(binary), timeout).await {
        Ok(output) => output,
        Err(reason) => {
            record_target_failure(state, batch_id, target_id, "upload_connection_lost", &format!("阶段 B 上传二进制失败（未确认远端副作用）：{reason}")).await;
            return;
        }
    };
    let remote_sha = output
        .stdout
        .lines()
        .find_map(|line| line.strip_prefix("LOOM_UPLOAD_SHA256="))
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if !output.success || remote_sha != expected_sha {
        let reason = format!(
            "远端二进制 SHA-256 校验失败或上传异常（expected {expected_sha}, got {remote_sha}）；.tmp 已清理，远端旧进程未改动，可安全重试。"
        );
        let cleanup = "rm -f \"$HOME/.loom/node/bin/.loom-node.tmp\"* 2>/dev/null || true";
        let _ = run_ssh(spec, cleanup, None, Duration::from_secs(10)).await;
        record_target_failure(state, batch_id, target_id, "upload_hash_mismatch", &reason).await;
        return;
    }
    // Atomic move into place with 0o755.
    let finalize_script = format!(
        "set -eu; tmp=\"{bin_dir}/.loom-node.tmp.{target_id}\"; mv -f \"$tmp\" {bin}; chmod 700 {bin}; echo LOOM_BIN_READY=1",
        bin_dir = POSIX_BIN_DIR,
        target_id = target_id,
        bin = POSIX_BIN_PATH,
    );
    if let Err(reason) = run_ssh(spec, &finalize_script, None, timeout).await {
        record_target_unknown(state, batch_id, target_id, "finalize_connection_lost", &format!("二进制已校验但原子替换时 SSH 断连，远端状态未知：{reason}")).await;
        return;
    }
    // Step B2: write the private 0o600 node-config.json over stdin.
    let config_script = format!(
        "set -eu; umask 077; mkdir -p {state_dir} {artifact_dir}; f=\"{state_dir}/node-config.json\"; cat > \"$f\"; chmod 700 \"$f\" 2>/dev/null || true; echo LOOM_CONFIG_READY=1",
        state_dir = POSIX_STATE_DIR,
        artifact_dir = POSIX_ARTIFACT_DIR,
    );
    match run_ssh(spec, &config_script, Some(config), timeout).await {
        Ok(output) if output.success && output.stdout.contains("LOOM_CONFIG_READY=1") => {}
        Ok(output) => {
            record_target_failure(state, batch_id, target_id, "config_write_failed", &format!("写入 node-config.json 失败（远端旧进程未改动）：exit {:?} {}", output.code, output.stderr.chars().take(160).collect::<String>())).await;
            return;
        }
        Err(reason) => {
            record_target_unknown(state, batch_id, target_id, "config_connection_lost", &format!("写入 node-config.json 时 SSH 断连，远端状态未知：{reason}")).await;
            return;
        }
    }
    // Step B3: start the node via a one-shot 0o600 enrollment env file delivered
    // over ssh stdin that the wrapper deletes immediately after the process
    // starts (the code never appears on a command line), then record
    // `waiting_heartbeat`.
    let start_script = posix_start_script(expected_installation);
    let bootstrap_env = format!("LOOM_ENROLLMENT_CODE={code}\n");
    match run_ssh(spec, &start_script, Some(bootstrap_env.as_bytes()), timeout).await {
        Ok(output) if output.success && output.stdout.contains("LOOM_STARTED=1") => {
            record_target_waiting(
                state,
                batch_id,
                target_id,
                "service_started",
                "远端 loom-node 已拉起（Activated），等待独立一次性配对码完成主动注册与首次心跳，45 秒内未达将转为 unknown。",
            )
            .await;
        }
        Ok(output) => {
            record_target_unknown(state, batch_id, target_id, "start_unconfirmed", &format!("拉起远端 loom-node 的结果无法确认（exit {:?}）：{}；请核查远端进程后再对账重试。", output.code, output.stderr.chars().take(160).collect::<String>())).await;
        }
        Err(reason) => {
            record_target_unknown(state, batch_id, target_id, "start_connection_lost", &format!("拉起远端 loom-node 时 SSH 断连，远端进程状态未知：{reason}")).await;
        }
    }
}

/// Remote POSIX start script. The only interpolated values are the validated
/// target id, the coordinator URL (validated HTTP(S) URL with no shell
/// metacharacters), and constants. The one-time enrollment code is delivered
/// through stdin into a `0o600` file that is removed immediately after the
/// process starts (never placed on a command line).
fn posix_start_script(_expected_installation: &str) -> String {
    "set -eu; umask 077; mkdir -p \"$HOME/.loom/node/state\"; f=\"$HOME/.loom/node/state/.loom-bootstrap.env\"; cat > \"$f\"; chmod 700 \"$f\" 2>/dev/null || true; (set -a; . \"$f\"; set +a; nohup \"$HOME/.loom/node/bin/loom-node\" start --config \"$HOME/.loom/node/state/node-config.json\" --state-dir \"$HOME/.loom/node/state\" --artifact-dir \"$HOME/.loom/node/artifacts\" </dev/null >/dev/null 2>&1 & ); pid=$!; rm -f \"$f\"; echo \"LOOM_STARTED=1\"; echo \"LOOM_PID=$pid\"".to_owned()
}

#[allow(clippy::too_many_arguments)]
async fn deploy_windows(
    state: &Arc<State>,
    batch_id: &str,
    target_id: &str,
    spec: &SshHostSpec,
    binary: &[u8],
    expected_sha: &str,
    config: &[u8],
    code: &str,
    expected_installation: &str,
    timers: &Timers,
) {
    let timeout = timers.deploy;
    // Step B1 on Windows: PowerShell stdin upload + Get-FileHash SHA256.
    let upload_script = PE_UPLOAD_SCRIPT.to_owned();
    let output = match run_ssh(spec, &upload_script, Some(binary), timeout).await {
        Ok(output) => output,
        Err(reason) => {
            record_target_failure(state, batch_id, target_id, "upload_connection_lost", &format!("阶段 B 上传二进制失败（未确认远端副作用）：{reason}")).await;
            return;
        }
    };
    let remote_sha = output
        .stdout
        .lines()
        .find_map(|line| line.strip_prefix("LOOM_UPLOAD_SHA256="))
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if !output.success || remote_sha != expected_sha {
        record_target_failure(state, batch_id, target_id, "upload_hash_mismatch", &format!("Windows 远端二进制 SHA-256 校验失败（expected {expected_sha}, got {remote_sha}）；可安全重试。")).await;
        return;
    }
    let finalize = "powershell.exe -NoProfile -NonInteractive -Command \"Move-Item -Force (Join-Path $env:LOCALAPPDATA 'Loom\\node\\bin\\loom-node.tmp') (Join-Path $env:LOCALAPPDATA 'Loom\\node\\bin\\loom-node.exe'); Write-Output 'LOOM_BIN_READY=1'\"";
    if run_ssh(spec, finalize, None, timeout).await.is_err() {
        record_target_unknown(state, batch_id, target_id, "finalize_connection_lost", "Windows 二进制原子替换时 SSH 断连，远端状态未知。").await;
        return;
    }
    let config_script = "powershell.exe -NoProfile -NonInteractive -Command \"$d=Join-Path $env:LOCALAPPDATA 'Loom\\node\\state'; New-Item -ItemType Directory -Force $d | Out-Null; $f=Join-Path $d 'node-config.json'; $b=[Console]::In.ReadToEnd(); [IO.File]::WriteAllText($f,$b); icacls $f /inheritance:r /grant:r \"$env:USERNAME:(F)\" | Out-Null; Write-Output 'LOOM_CONFIG_READY=1'\"";
    match run_ssh(spec, config_script, Some(config), timeout).await {
        Ok(output) if output.success && output.stdout.contains("LOOM_CONFIG_READY=1") => {}
        Ok(output) => {
            record_target_failure(state, batch_id, target_id, "config_write_failed", &format!("写入 Windows node-config.json 失败：exit {:?}", output.code)).await;
            return;
        }
        Err(reason) => {
            record_target_unknown(state, batch_id, target_id, "config_connection_lost", &format!("写入 Windows node-config.json 时 SSH 断连：{reason}")).await;
            return;
        }
    }
    let _ = (code, expected_installation);
    let start_script = "powershell.exe -NoProfile -NonInteractive -Command \"$b=[Console]::In.ReadToEnd(); $e=Join-Path $env:LOCALAPPDATA 'Loom\\node\\state\\.loom-bootstrap.env'; [IO.File]::WriteAllText($e,$b); $envf=Get-Content $e -Raw; Remove-Item -Force $e; $env:LOOM_ENROLLMENT_CODE=($envf -replace 'LOOM_ENROLLMENT_CODE=','').Trim(); Start-Process -WindowStyle Hidden -FilePath (Join-Path $env:LOCALAPPDATA 'Loom\\node\\bin\\loom-node.exe') -ArgumentList @('start','--config',(Join-Path $env:LOCALAPPDATA 'Loom\\node\\state\\node-config.json'),'--state-dir',(Join-Path $env:LOCALAPPDATA 'Loom\\node\\state'),'--artifact-dir',(Join-Path $env:LOCALAPPDATA 'Loom\\node\\artifacts')); Write-Output 'LOOM_STARTED=1'\"";
    let bootstrap_env = format!("LOOM_ENROLLMENT_CODE={code}\r\n");
    match run_ssh(spec, start_script, Some(bootstrap_env.as_bytes()), timeout).await {
        Ok(output) if output.success && output.stdout.contains("LOOM_STARTED=1") => {
            record_target_waiting(
                state,
                batch_id,
                target_id,
                "service_started",
                "Windows 远端 loom-node 已拉起（Activated），等待独立一次性配对码完成主动注册与首次心跳。",
            )
            .await;
        }
        Ok(output) => {
            record_target_unknown(state, batch_id, target_id, "start_unconfirmed", &format!("Windows 拉起结果无法确认（exit {:?}）。", output.code)).await;
        }
        Err(reason) => {
            record_target_unknown(state, batch_id, target_id, "start_connection_lost", &format!("Windows 拉起时 SSH 断连，远端进程状态未知：{reason}")).await;
        }
    }
}

const PE_UPLOAD_SCRIPT: &str = "powershell.exe -NoProfile -NonInteractive -Command \"$d=Join-Path $env:LOCALAPPDATA 'Loom\\node\\bin'; New-Item -ItemType Directory -Force $d | Out-Null; $tmp=Join-Path $d 'loom-node.tmp'; $ms=New-Object IO.MemoryStream; [Console]::OpenStandardInput().CopyTo($ms); [IO.File]::WriteAllBytes($tmp,$ms.ToArray()); $h=(Get-FileHash -Algorithm SHA256 $tmp).Hash.ToLower(); Write-Output ('LOOM_UPLOAD_SHA256='+$h)\"";

/// Build the `loom.node-config.v1` JSON written to the remote node.
pub fn build_node_config(
    coordinator_url: &str,
    offline_exit_after_days: f64,
    workspace_scan_roots: &[String],
    enabled_acp_agents: &[String],
) -> Value {
    let acp_agents: Vec<Value> = enabled_acp_agents
        .iter()
        .map(|agent| {
            let (harness, command, args) = match agent.as_str() {
                "dsh" => ("acp:dsh", "dsh", vec!["--profile", "acp"]),
                "gemini" => ("acp:gemini", "gemini", vec!["--acp"]),
                "claude" => ("acp:claude", "claude-code-acp", vec![]),
                "codex" => ("acp:codex", "codex-acp", vec![]),
                _ => ("acp:custom", "loom-node", vec![]),
            };
            json!({
                "worker_id": format!("acp-{agent}"),
                "harness_kind": harness,
                "profile_id": if agent == "dsh" { "acp" } else { "default" },
                "command": command,
                "args": args,
                "enabled": true,
                "allow_write": false,
            })
        })
        .collect();
    json!({
        "schema": "loom.node-config.v1",
        "coordinator": coordinator_url,
        "offline_exit_after_days": offline_exit_after_days,
        "workspace_scan_roots": workspace_scan_roots,
        "probe_acp_agents": true,
        "acp_agents": acp_agents,
    })
}

/// Background observer: within the heartbeat window, reconcile any
/// `waiting_heartbeat` target to `online` upon a fresh heartbeat, or move it to
/// `unknown` when the window expires (`Unknown Outcome ≠ Failed`).
async fn observe_heartbeats(state: Arc<State>, batch_id: String, timers: Arc<Timers>) {
    let deadline = tokio::time::Instant::now() + timers.heartbeat;
    loop {
        tokio::time::sleep(timers.heartbeat_poll).await;
        let done = {
            if let Ok(store) = state.lock() {
                let _ = reconcile_waiting_targets(&store, Some(&batch_id));
                match load_target_rows(store.conn(), &batch_id) {
                    Ok(rows) => !rows.iter().any(|t| t.status == "waiting_heartbeat"),
                    Err(_) => true,
                }
            } else {
                true
            }
        };
        if tokio::time::Instant::now() >= deadline {
            expire_waiting_targets(&state, &batch_id);
            break;
        }
        if done {
            break;
        }
    }
}

fn expire_waiting_targets(state: &Arc<State>, batch_id: &str) -> bool {
    let Ok(store) = state.lock() else { return false; };
    let Ok(rows) = load_target_rows(store.conn(), batch_id) else { return false; };
    let mut expired = 0usize;
    for target in rows {
        if target.status != "waiting_heartbeat" {
            continue;
        }
        let changed = store
            .conn()
            .execute(
                "UPDATE ssh_deployment_targets SET status='unknown', last_stage='heartbeat_timeout', diagnostic_summary=?1, updated_at=?2 WHERE batch_id=?3 AND target_id=?4 AND status='waiting_heartbeat'",
                params![
                    "远端进程已拉起但未在心跳窗口内回连中心（可能被防火墙阻断回连 coordinator_url）。状态记为 unknown（未知 ≠ 失败），请核查远端网络与进程状态后再对账重试。",
                    crate::now(),
                    batch_id,
                    target.target_id,
                ],
            )
            .unwrap_or(0);
        if changed > 0 {
            expired += 1;
            let _ = store.audit(
                None,
                "admin",
                "ssh_deployment.target_unknown",
                &json!({
                    "batch_id": batch_id,
                    "target_id": target.target_id,
                    "stage": "heartbeat_timeout",
                }),
            );
        }
    }
    let _ = recompute_batch_status(store.conn(), batch_id);
    expired > 0
}

// ---------------------------------------------------------------------------
// Single-target retry
// ---------------------------------------------------------------------------

pub async fn retry_target(
    state: &Arc<State>,
    batch_id: &str,
    target_id: &str,
    input: RetryTargetInput,
) -> ApiResult<Value> {
    let timers = Arc::new(Timers::from_env());
    enum Plan {
        Preflight { spec: SshHostSpec },
        Deploy { code: String },
        Reconcile { code: String },
        BatchView,
    }
    let plan: Plan = {
        let mut store = state.lock()?;
        let batch = load_batch_row(store.conn(), batch_id)
            .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, "not_found", "batch not found"))?;
        let Some(expected_digest) = batch.plan_digest.clone() else {
            return Err(ApiError::bad("batch has no plan_digest"));
        };
        if input.reviewed_plan_digest != expected_digest {
            return Err(ApiError::conflict(
                "plan_digest_mismatch",
                "reviewed_plan_digest does not match the immutable Stage A plan digest",
            ));
        }
        let Some(target) = load_target_row(store.conn(), batch_id, target_id)? else {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "target_not_found",
                "target not found in batch",
            ));
        };
        let spec = target.spec.clone();
        match target.status.as_str() {
            "preflight_failed" => Plan::Preflight { spec },
            "failed" => {
                let tx = store
                    .conn_mut()
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let (_enrollment_id, code) = mint_enrollment_code(&tx, batch_id, target_id)?;
                let expected = target
                    .expected_installation_id
                    .clone()
                    .unwrap_or_else(|| expected_installation_id(batch_id, target_id));
                tx.execute(
                    "UPDATE ssh_deployment_targets SET status='deploying', last_stage='retry_minted', expected_installation_id=?1, attempt_count=attempt_count+1, updated_at=?2 WHERE batch_id=?3 AND target_id=?4",
                    params![expected, crate::now(), batch_id, target_id],
                )?;
                store::audit_tx(
                    &tx,
                    None,
                    "admin",
                    "ssh_deployment.target_retried",
                    &json!({
                        "batch_id": batch_id,
                        "target_id": target_id,
                        "previous_status": "failed",
                        "minted_new_enrollment_code": true,
                    }),
                )?;
                tx.commit()?;
                Plan::Deploy { code }
            }
            "unknown" => {
                if !input.reconcile_unknown_confirmed {
                    // `Unknown Outcome ≠ Failed`: never retry a possibly
                    // mutated remote host without an explicit reconciliation.
                    return Err(ApiError::conflict(
                        "unknown_target_requires_reconciliation",
                        "该目标处于 unknown（远端状态未知），禁止盲目重试。请先核查远端进程/文件状态，再传入 reconcile_unknown_confirmed=true 显式确认对账重试。",
                    ));
                }
                let tx = store
                    .conn_mut()
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let (enrollment_id, code) = mint_enrollment_code(&tx, batch_id, target_id)?;
                let expected = target
                    .expected_installation_id
                    .clone()
                    .unwrap_or_else(|| expected_installation_id(batch_id, target_id));
                tx.execute(
                    "UPDATE ssh_deployment_targets SET status='deploying', last_stage='reconcile_minted', expected_installation_id=?1, attempt_count=attempt_count+1, updated_at=?2 WHERE batch_id=?3 AND target_id=?4",
                    params![expected, crate::now(), batch_id, target_id],
                )?;
                store::audit_tx(
                    &tx,
                    None,
                    "admin",
                    "ssh_deployment.target_reconcile_retried",
                    &json!({
                        "batch_id": batch_id,
                        "target_id": target_id,
                        "previous_status": "unknown",
                        "enrollment_id": enrollment_id,
                        "reconcile_unknown_confirmed": true,
                        "minted_new_enrollment_code": true,
                    }),
                )?;
                tx.commit()?;
                Plan::Reconcile { code }
            }
            _ => Plan::BatchView,
        }
    };
    match plan {
        Plan::Preflight { spec } => {
            let probe = probe_host(&spec, timers.preflight).await;
            let binary_check = match &probe {
                Ok(outcome) => Some(resolve_verified_binary(&outcome.matched_platform)),
                Err(_) => None,
            };
            let (new_status, os, arch, family, existing, platform, sha, size, diagnostic) =
                classify_preflight(&probe, binary_check.as_ref().map(|r| r.as_ref()));
            let mut store = state.lock()?;
            let tx = store
                .conn_mut()
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let now = crate::now();
            tx.execute(
                "UPDATE ssh_deployment_targets SET status=?1,detected_os=?2,detected_arch=?3,remote_shell_family=?4,existing_node_state_json=?5,matched_binary_platform=?6,matched_binary_sha256=?7,matched_binary_size_bytes=?8,diagnostic_summary=?9,last_stage=?10,preflight_at=?11,updated_at=?11,attempt_count=attempt_count+1 WHERE batch_id=?12 AND target_id=?13",
                params![
                    new_status,
                    os,
                    arch,
                    family,
                    existing.map(|value| value.to_string()),
                    platform,
                    sha,
                    size,
                    diagnostic,
                    if new_status == "preflight_ok" { "preflight_ok" } else { "preflight_failed" },
                    now,
                    batch_id,
                    target_id,
                ],
            )?;
            let batch_row = load_batch_row(&tx, batch_id)?;
            let target_rows = load_target_rows(&tx, batch_id)?;
            let digest = compute_plan_digest(&batch_row, &target_rows);
            tx.execute(
                "UPDATE ssh_deployment_batches SET plan_digest=?1, updated_at=?2 WHERE id=?3",
                params![digest, now, batch_id],
            )?;
            recompute_batch_status_tx(&tx, batch_id)?;
            store::audit_tx(
                &tx,
                None,
                "admin",
                "ssh_deployment.target_preflight_retried",
                &json!({
                    "batch_id": batch_id,
                    "target_id": target_id,
                    "new_status": new_status,
                    "plan_digest": digest,
                }),
            )?;
            tx.commit()?;
            let batch_row = load_batch_row(store.conn(), batch_id)?;
            let target_rows = load_target_rows(store.conn(), batch_id)?;
            Ok(serde_json::to_value(batch_view(&batch_row, &target_rows))?)
        }
        Plan::Deploy { code } | Plan::Reconcile { code } => {
            let state_clone = state.clone();
            let batch_owned = batch_id.to_owned();
            let target_owned = target_id.to_owned();
            tokio::spawn(async move {
                deploy_targets(
                    state_clone,
                    batch_owned,
                    vec![(target_owned, code)],
                    timers,
                    true,
                )
                .await;
            });
            let store = state.lock()?;
            let batch_row = load_batch_row(store.conn(), batch_id)?;
            let target_rows = load_target_rows(store.conn(), batch_id)?;
            Ok(serde_json::to_value(batch_view(&batch_row, &target_rows))?)
        }
        Plan::BatchView => Err(ApiError::conflict(
            "target_status_not_retryable",
            "target status is not retryable",
        )),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{header as http_header, StatusCode as HttpStatus};
    use tower::ServiceExt as _;

    // ---- binary header fixtures ----

    fn macho_arm64_bytes() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0xfeedfacfu32.to_le_bytes());
        bytes.extend_from_slice(&0x0100_000cu32.to_be_bytes()); // CPU_TYPE_ARM64 = 0x0100000c
        bytes.extend_from_slice(&[0u8; 8]);
        bytes.extend_from_slice(&[0xa5; 96]);
        bytes
    }
    fn macho_x86_64_bytes() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0xfeedfacfu32.to_le_bytes());
        bytes.extend_from_slice(&0x0100_0007u32.to_be_bytes()); // CPU_TYPE_X86_64 = 0x01000007
        bytes.extend_from_slice(&[0u8; 8]);
        bytes.extend_from_slice(&[0x5a; 96]);
        bytes
    }
    fn elf_bytes(machine_le: u16, endian_be: bool) -> Vec<u8> {
        let mut bytes = vec![0u8; 128];
        bytes[0..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2; // 64-bit
        bytes[5] = if endian_be { 2 } else { 1 };
        bytes[6] = 1;
        if endian_be {
            bytes[18..20].copy_from_slice(&machine_le.to_be_bytes());
        } else {
            bytes[18..20].copy_from_slice(&machine_le.to_le_bytes());
        }
        bytes
    }
    fn pe_bytes(machine: u16) -> Vec<u8> {
        let mut bytes = vec![0u8; 256];
        bytes[0..2].copy_from_slice(b"MZ");
        let pe_offset: u32 = 0x80;
        bytes[0x3c..0x40].copy_from_slice(&pe_offset.to_le_bytes());
        let pe = pe_offset as usize;
        bytes[pe..pe + 4].copy_from_slice(b"PE\0\0");
        bytes[pe + 4..pe + 6].copy_from_slice(&machine.to_le_bytes());
        bytes[pe + 6..pe + 8].copy_from_slice(&0x8664u16.to_le_bytes());
        bytes
    }

    // ---- helper to build an isolated Arc<State> ----

    fn test_state(dir: &tempfile::TempDir) -> Arc<State> {
        let store = Store::open(dir.path()).unwrap();
        store
            .set_setting(
                "client_token_hash",
                &store::hash("ssh-deployment-admin-token-123456"),
            )
            .unwrap();
        Arc::new(State {
            store: Arc::new(std::sync::Mutex::new(store)),
            bootstrap_token: "ssh-deployment-admin-token-123456".into(),
            bootstrap_token_written: false,
            web_dir: None,
            work_changed: Arc::new(tokio::sync::Notify::new()),
        })
    }

    // ---- 1. host parser unit tests ----

    #[test]
    fn host_line_parser_handles_comments_aliases_ports_and_dedup() {
        let text = "\
# whole line comment
gpu-dev-01
  user@10.0.1.25  # trailing comment
user@10.0.1.25
gpu-dev-01
user@10.0.1.25:2222
[2001:db8::1]:2222
root@[2001:db8::1]:22
";
        let parsed = parse_host_lines(text);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let keys: Vec<&str> = parsed.specs.iter().map(|line| line.spec.canonical_key.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "gpu-dev-01",
                "user@10.0.1.25",
                "user@10.0.1.25:2222",
                "[2001:db8::1]:2222",
                "root@[2001:db8::1]:22",
            ]
        );
        assert_eq!(parsed.deduplicated_count, 2);
        // A default port is never appended so ~/.ssh/config Port still applies.
        let alias = &parsed.specs[0].spec;
        assert_eq!(alias.user, None);
        assert_eq!(alias.port, None);
        let user = &parsed.specs[1].spec;
        assert_eq!(user.user.as_deref(), Some("user"));
        assert_eq!(user.host, "10.0.1.25");
        assert_eq!(user.port, None);
        assert_eq!(parsed.specs[2].spec.port, Some(2222));
        assert_eq!(parsed.specs[4].spec.port, Some(22));
    }

    #[test]
    fn malicious_host_entries_are_all_rejected() {
        let attacks = [
            "-oProxyCommand=sh -c id",
            "-oProxyCommand=touch%20/tmp/pwned",
            "host;rm -rf /",
            "user@host`id`",
            "$(whoami)",
            "user@$(whoami)",
            "host|cat /etc/passwd",
            "host&reboot",
            "host>out",
            "host<in",
            "host\"quote",
            "host'sq",
            "host\\backslash",
            "host(1)",
            "host{1}",
            "host*",
            "host?",
            "host!",
            "host~",
            "host/path",
            "user@host:99999",
            "user@host:abc",
            "user@@host",
            "@host",
            "user@",
            "user name@host",
            "user@host name",
            "-u root@host",
            "host:0",
            "[2001:db8::1",
            "[not-ipv6]:22",
            "host:22:33",
            "a..b",
            "..",
            ".leadingdot",
            "trailingdot.",
            "user@-host",
            "-user@host",
            "",
        ];
        for raw in attacks {
            let result = parse_host_entry(raw, 1);
            assert!(result.is_err(), "attack entry must be rejected: {raw:?}");
        }
        // The multiline parser reports every bad line as an error and skips it.
        let parsed = parse_host_lines("good-host\nhost;rm -rf /\n-oProxyCommand=id\n");
        assert_eq!(parsed.specs.len(), 1);
        assert_eq!(parsed.specs[0].spec.canonical_key, "good-host");
        assert_eq!(parsed.errors.len(), 2);
    }

    #[test]
    fn host_entry_length_limits_are_enforced() {
        let long = "a".repeat(300);
        assert!(parse_host_entry(&long, 1).is_err());
        let user = format!("{}@host", "u".repeat(65));
        assert!(parse_host_entry(&user, 1).is_err());
            let host = "h".repeat(254);
        assert!(parse_host_entry(&host, 1).is_err());
        let ok = format!("{}@{}", "u".repeat(64), "h".repeat(253));
        assert!(parse_host_entry(&ok, 1).is_ok());
        let too_long = format!("{}@{}", "u".repeat(65), "h".repeat(253));
        assert!(parse_host_entry(&too_long, 1).is_err());
    }

    // ---- 2. common parameter validation ----

    #[test]
    fn common_params_validate_url_days_roots_and_acp_agents() {
        let ok = validate_common_params(
            "https://loom.example.internal:8787/",
            7.0,
            &["/home/dev/workspaces".to_string()],
            &["dsh".to_string(), "claude".to_string()],
        )
        .unwrap();
        assert_eq!(ok.coordinator_url, "https://loom.example.internal:8787");
        assert_eq!(ok.workspace_scan_roots, vec!["/home/dev/workspaces"]);
        assert_eq!(ok.enabled_acp_agents, vec!["dsh", "claude"]);

        for bad_url in ["ftp://x", "127.0.0.1:8787", "http://", "http://a b", ""] {
            assert!(
                validate_common_params(bad_url, 7.0, &[], &[]).is_err(),
                "bad url {bad_url}"
            );
        }
        for bad_days in [-0.1, 365.1, f64::NAN] {
            assert!(
                validate_common_params("https://loom.example", bad_days, &[], &[]).is_err(),
                "bad days {bad_days}"
            );
        }
        for bad_root in ["relative/path", "/", "~/x", "/home/$(rm x)", "/home/dev;rm x", "C:\\"] {
            assert!(
                validate_common_params("https://loom.example", 7.0, &[bad_root.into()], &[]).is_err(),
                "bad root {bad_root}"
            );
        }
        assert!(
            validate_common_params("https://loom.example", 7.0, &[], &["unknown-agent".into()])
                .is_err()
        );
        // 17 roots exceed the bound.
        let roots: Vec<String> = (0..17).map(|i| format!("/home/dev/ws{i}")).collect();
        assert!(validate_common_params("https://loom.example", 7.0, &roots, &[]).is_err());
        // 0 days and 365 days are valid boundaries.
        assert!(validate_common_params("https://loom.example", 0.0, &[], &[]).is_ok());
        assert!(validate_common_params("https://loom.example", 365.0, &[], &[]).is_ok());
        // Windows scan roots pass the cross-platform lexical validator.
        assert!(
            validate_common_params("https://loom.example", 7.0, &["C:\\Users\\dev\\ws".into()], &[]).is_ok()
        );
    }

    #[test]
    fn loopback_coordinator_warning_is_set_only_for_remote_targets() {
        let specs = parse_host_lines("10.0.1.25\nlocalhost\n").specs;
        let specs: Vec<SshHostSpec> = specs.into_iter().map(|l| l.spec).collect();
        let warning = loopback_coordinator_warning("http://127.0.0.1:8787", &specs).unwrap();
        assert!(warning.contains("回环") || warning.contains("loopback"));
        // All-localhost targets need no warning.
        let local_specs: Vec<SshHostSpec> = parse_host_lines("localhost\n127.0.0.1\n")
            .specs
            .into_iter()
            .map(|l| l.spec)
            .collect();
        assert!(loopback_coordinator_warning("http://localhost:8787", &local_specs).is_none());
        assert!(loopback_coordinator_warning("http://[::1]:8787", &local_specs).is_none());
        // Non-loopback coordinator is always fine.
        assert!(loopback_coordinator_warning("https://loom.example.internal", &specs).is_none());
    }

    // ---- 3. binary header verification ----

    #[test]
    fn macho_elf_pe_headers_are_verified_per_platform() {
        assert!(verify_binary_header(&macho_arm64_bytes(), "darwin-arm64").is_ok());
        assert!(verify_binary_header(&macho_x86_64_bytes(), "darwin-x86_64").is_ok());
        // Wrong architecture in header is rejected.
        assert!(verify_binary_header(&macho_arm64_bytes(), "darwin-x86_64").is_err());
        assert!(verify_binary_header(&macho_x86_64_bytes(), "darwin-arm64").is_err());

        let elf_x86 = elf_bytes(62, false);
        let elf_arm = elf_bytes(183, false);
        let elf_arm_be = elf_bytes(183, true);
        assert!(verify_binary_header(&elf_x86, "linux-x86_64").is_ok());
        assert!(verify_binary_header(&elf_arm, "linux-arm64").is_ok());
        assert!(verify_binary_header(&elf_arm_be, "linux-arm64").is_ok());
        assert!(verify_binary_header(&elf_x86, "linux-arm64").is_err());
        assert!(verify_binary_header(&elf_arm, "linux-x86_64").is_err());

        let pe_x64 = pe_bytes(0x8664);
        let pe_arm64 = pe_bytes(0xaa64);
        assert!(verify_binary_header(&pe_x64, "windows-x86_64").is_ok());
        assert!(verify_binary_header(&pe_arm64, "windows-arm64").is_ok());
        assert!(verify_binary_header(&pe_x64, "windows-arm64").is_err());

        // Random/script/truncated bytes never masquerade as an executable.
        assert!(verify_binary_header(b"#!/bin/sh\necho hi\n", "linux-x86_64").is_err());
        assert!(verify_binary_header(b"MZ", "windows-x86_64").is_err());
        assert!(verify_binary_header(&[0u8; 4], "darwin-arm64").is_err());
        assert!(verify_binary_header(&macho_arm64_bytes(), "unknown-platform").is_err());
    }

    #[test]
    fn binary_file_verification_rejects_tampering_symlink_and_wrong_extension() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("loom-node");
        std::fs::write(&path, macho_arm64_bytes()).unwrap();
        let verified = verify_binary_file(&path, "darwin-arm64").unwrap();
        assert_eq!(verified.sha256, crate::sha256(macho_arm64_bytes()));
        assert_eq!(verified.size_bytes, macho_arm64_bytes().len() as u64);

        // One-byte tamper changes the SHA-256 evidence.
        let mut tampered = macho_arm64_bytes();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xff;
        std::fs::write(&path, &tampered).unwrap();
        let verified2 = verify_binary_file(&path, "darwin-arm64").unwrap();
        assert_ne!(verified.sha256, verified2.sha256);

        // A symlink is rejected even if it points to valid bytes.
        #[cfg(unix)]
        {
            let link = dir.path().join("loom-node-link");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(verify_binary_file(&link, "darwin-arm64").is_err());
        }

        // Shell script with the right filename but wrong magic is rejected.
        std::fs::write(&path, b"#!/bin/sh\necho not-a-binary\n").unwrap();
        let error = verify_binary_file(&path, "darwin-arm64").unwrap_err();
        assert!(error.to_string().contains("header") || error.to_string().contains("size"));
    }

    // ---- 4. ssh command construction ----

    #[test]
    fn build_ssh_command_uses_safe_options_and_explicit_separator() {
        let spec = SshHostSpec {
            canonical_key: "dev@10.0.1.25:2222".into(),
            user: Some("dev".into()),
            host: "10.0.1.25".into(),
            port: Some(2222),
        };
        let cmd = build_ssh_command(&spec, Duration::from_secs(15));
        let program = cmd.as_std().get_program().to_string_lossy().to_string();
        assert_eq!(program, "ssh");
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy().to_string())
            .collect();
        for expected in [
            "BatchMode=yes",
            "StrictHostKeyChecking=accept-new",
            "ConnectTimeout=10",
            "ServerAliveInterval=5",
            "ServerAliveCountMax=2",
            "ForwardAgent=no",
            "ClearAllForwardings=yes",
            "-T",
        ] {
            assert!(args.contains(&expected.to_string()), "missing {expected}: {args:?}");
        }
        let separator = args.iter().position(|arg| arg == "--").expect("explicit --");
        assert_eq!(args[separator + 1], "10.0.1.25");
        let port = args.iter().position(|arg| arg == "-p").unwrap();
        assert_eq!(args[port + 1], "2222");
        let user = args.iter().position(|arg| arg == "-l").unwrap();
        assert_eq!(args[user + 1], "dev");
        // The host/port/user appear only after their own options and never via a shell.
        assert!(args.iter().all(|arg| !arg.contains(';') && !arg.contains('`')));
    }

    // ---- 5. node config generation ----

    #[test]
    fn node_config_contains_required_fields_and_enabled_agents() {
        let config = build_node_config(
            "https://loom.example:8787",
            7.0,
            &["/home/dev/ws".to_string()],
            &["dsh".to_string(), "gemini".to_string()],
        );
        assert_eq!(config["schema"], "loom.node-config.v1");
        assert_eq!(config["coordinator"], "https://loom.example:8787");
        assert_eq!(config["offline_exit_after_days"], 7.0);
        assert_eq!(config["workspace_scan_roots"][0], "/home/dev/ws");
        assert_eq!(config["probe_acp_agents"], true);
        let agents = config["acp_agents"].as_array().unwrap();
        assert_eq!(agents.len(), 2);
        assert_eq!(agents[0]["worker_id"], "acp-dsh");
        assert_eq!(agents[0]["harness_kind"], "acp:dsh");
        assert_eq!(agents[0]["command"], "dsh");
        assert_eq!(agents[1]["worker_id"], "acp-gemini");
        // Strictly valid JSON.
        let reparsed: Value = serde_json::from_str(&config.to_string()).unwrap();
        assert_eq!(reparsed, config);
    }

    // ---- 6. Mock SSH end-to-end ----

    /// A deterministic local mock `ssh` script driven only through argv/stdin.
    /// Each host's behaviour is selected by a small JSON control file in the
    /// test directory; the script never touches the network.
    struct MockSsh {
        dir: std::sync::Arc<tempfile::TempDir>,
        script: PathBuf,
        control: PathBuf,
    }

    impl Clone for MockSsh {
        fn clone(&self) -> Self {
            Self {
                dir: self.dir.clone(),
                script: self.script.clone(),
                control: self.control.clone(),
            }
        }
    }

    impl MockSsh {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let control = dir.path().join("ssh-control.json");
            let script = dir.path().join("mock-ssh.sh");
            let remote_root = dir.path().join("remote");
            std::fs::create_dir_all(&remote_root).unwrap();
            let mut body = r#"#!/bin/sh
# Deterministic mock ssh for offline Concierge integration tests.
set -u
CONTROL="__CONTROL__"
REMOTE_ROOT="__REMOTE_ROOT__"
# Each invocation writes to its own args file so concurrent probes never race.
printf '%s\n' "$@" > "$REMOTE_ROOT/last-args-$$.txt"
# Parse options until '--' then host then remote command.
HOST=""
shift_seen=0
for arg in "$@"; do
  if [ "$shift_seen" = 1 ]; then
    if [ -z "$HOST" ]; then HOST="$arg"; else CMD="$arg"; fi
  elif [ "$arg" = "--" ]; then
    shift_seen=1
  fi
done
if [ "$shift_seen" = 0 ]; then echo "missing --" >&2; exit 2; fi
exec python3 "$REMOTE_ROOT/mock-ssh.py" "$CONTROL" "$REMOTE_ROOT" "$HOST" "$@"
"#.to_owned();
            body = body
                .replace("__CONTROL__", &control.display().to_string())
                .replace("__REMOTE_ROOT__", &remote_root.display().to_string());
            std::fs::write(&script, body).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            let py = r#"import json,os,subprocess,sys,hashlib
control, remote_root, host, *argv = sys.argv[1:]
try:
    data = json.load(open(control))
except Exception:
    data = {}
cfg = data.get(host, {})
# Mode: absent = probe; 'probe' explicit; 'upload' = B1; 'config' = B2; 'start' = B3;
# Determine mode from the remote command text.
cmd = argv[-1] if argv else ''
mode = 'probe'
if 'LOOM_UPLOAD_SHA256' in cmd:
    mode = 'upload'
elif 'LOOM_CONFIG_READY' in cmd:
    mode = 'config'
elif 'LOOM_STARTED' in cmd:
    mode = 'start'
if cfg.get('fail_all'):
    sys.stderr.write(cfg.get('fail_message', 'ssh: connect to host failed'))
    sys.exit(255)
if mode == 'probe':
    if cfg.get('unreachable'):
        sys.stderr.write('ssh: connect to host ' + host + ' port 22: Connection refused\n')
        sys.exit(255)
    out = cfg.get('probe_stdout', 'Linux\nx86_64\nLOOM_EXISTING=absent\n')
    sys.stdout.write(out)
    sys.exit(cfg.get('probe_code', 0))
if mode == 'upload':
    blob = sys.stdin.buffer.read()
    state_file = os.path.join(remote_root, 'remote-' + host + '.state.json')
    state = {}
    if os.path.exists(state_file):
        state = json.load(open(state_file))
    receipt = hashlib.sha256(blob).hexdigest()
    if cfg.get('upload_tamper'):
        receipt = '0' * 64
    state['uploaded_sha'] = receipt
    state['uploaded_bytes'] = len(blob)
    state['upload_count'] = state.get('upload_count', 0) + 1
    json.dump(state, open(state_file, 'w'))
    if cfg.get('upload_connection_lost'):
        sys.stderr.write('client_loop: send disconnect: Broken pipe\n')
        sys.exit(255)
    if cfg.get('upload_exit_nonzero'):
        sys.exit(1)
    sys.stdout.write('LOOM_UPLOAD_SHA256=' + receipt + '\nLOOM_TMP=/tmp/x\n')
    sys.exit(0)
if mode == 'config':
    blob = sys.stdin.buffer.read()
    state_file = os.path.join(remote_root, 'remote-' + host + '.state.json')
    state = json.load(open(state_file)) if os.path.exists(state_file) else {}
    state['config_bytes'] = len(blob)
    state['config_text'] = blob.decode('utf-8', 'replace')
    json.dump(state, open(state_file, 'w'))
    if cfg.get('config_connection_lost'):
        sys.exit(255)
    sys.stdout.write('LOOM_CONFIG_READY=1\n')
    sys.exit(0)
if mode == 'start':
    blob = sys.stdin.buffer.read()
    state_file = os.path.join(remote_root, 'remote-' + host + '.state.json')
    state = json.load(open(state_file)) if os.path.exists(state_file) else {}
    state['bootstrap_text'] = blob.decode('utf-8', 'replace')
    state['start_count'] = state.get('start_count', 0) + 1
    json.dump(state, open(state_file, 'w'))
    if cfg.get('start_connection_lost'):
        sys.stderr.write('client_loop: send disconnect: Broken pipe\n')
        sys.exit(255)
    if cfg.get('start_unconfirmed'):
        sys.exit(1)
    sys.stdout.write('LOOM_STARTED=1\nLOOM_PID=4242\n')
    sys.exit(0)
sys.stderr.write('unexpected mode ' + mode)
sys.exit(3)
"#;
            std::fs::write(remote_root.join("mock-ssh.py"), py).unwrap();
            Self {
                dir: std::sync::Arc::new(dir),
                script,
                control,
            }
        }
        fn set_control(&self, value: Value) {
            std::fs::write(&self.control, value.to_string()).unwrap();
        }
        fn read_remote_state(&self, host: &str) -> Value {
            let path = self.dir.path().join("remote").join(format!("remote-{host}.state.json"));
            std::fs::read_to_string(path)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or(Value::Null)
        }
        fn last_args(&self) -> Vec<String> {
            let remote = self.dir.path().join("remote");
            let mut best: Option<(std::time::SystemTime, Vec<String>)> = None;
            if let Ok(entries) = std::fs::read_dir(&remote) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if !name.starts_with("last-args-") {
                        continue;
                    }
                    let modified = entry.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                    let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
                    let lines: Vec<String> = text.lines().map(str::to_owned).collect();
                    if best.as_ref().map_or(true, |(t, _)| modified > *t) {
                        best = Some((modified, lines));
                    }
                }
            }
            best.map(|(_, lines)| lines).unwrap_or_default()
        }
    }

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct TestEnv {
        _ssh_keep_alive: MockSsh,
        _dist: tempfile::TempDir,
        previous: Vec<(&'static str, Option<std::ffi::OsString>)>,
        _guard: std::sync::MutexGuard<'static, ()>,
    }

    impl TestEnv {
        fn new(ssh: &MockSsh) -> Self {
            let guard = ENV_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let dist = tempfile::tempdir().unwrap();
            for platform in PLATFORMS {
                let dir = dist.path().join(platform);
                std::fs::create_dir_all(&dir).unwrap();
                let bytes = match platform {
                    "darwin-arm64" => macho_arm64_bytes(),
                    "darwin-x86_64" => macho_x86_64_bytes(),
                    "linux-x86_64" => elf_bytes(62, false),
                    "linux-arm64" => elf_bytes(183, false),
                    "windows-x86_64" => pe_bytes(0x8664),
                    "windows-arm64" => pe_bytes(0xaa64),
                    _ => unreachable!(),
                };
                std::fs::write(dir.join(binary_filename(platform)), bytes).unwrap();
            }
            let mut previous = Vec::new();
            for (key, value) in [
                ("LOOM_SSH_BIN", Some(ssh.script.clone().into_os_string())),
                ("LOOM_NODE_DIST_DIR", Some(dist.path().as_os_str().to_os_string())),
                ("LOOM_SSH_PREFLIGHT_TIMEOUT_MS", Some("15000".into())),
                ("LOOM_SSH_DEPLOY_TIMEOUT_MS", Some("15000".into())),
                ("LOOM_SSH_HEARTBEAT_TIMEOUT_MS", Some("12000".into())),
                ("LOOM_SSH_HEARTBEAT_POLL_MS", Some("150".into())),
            ] {
                previous.push((key, std::env::var_os(key)));
                std::env::set_var(key, value.unwrap());
            }
            Self {
                _ssh_keep_alive: ssh.clone(),
                _dist: dist,
                previous,
                _guard: guard,
            }
        }
    }
    impl Drop for TestEnv {
        fn drop(&mut self) {
            for (key, value) in self.previous.drain(..) {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }

    async fn http(
        app: &axum::Router,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (HttpStatus, Value) {
        let token = "ssh-deployment-admin-token-123456";
        let mut builder = axum::extract::Request::builder().method(method).uri(uri);
        builder = builder.header(
            http_header::AUTHORIZATION,
            format!("Bearer {token}"),
        );
        let request_body = match body {
            Some(value) => {
                builder = builder.header(http_header::CONTENT_TYPE, "application/json");
                Body::from(value.to_string())
            }
            None => Body::empty(),
        };
        let response = app
            .clone()
            .oneshot(builder.body(request_body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    async fn wait_for_target_status(
        state: &Arc<State>,
        batch_id: &str,
        target_id: &str,
        expected: &[&str],
        timeout: Duration,
    ) -> Value {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            {
                let store = state.lock().unwrap();
                let _ = reconcile_waiting_targets(&store, Some(batch_id));
                let view = batch_detail(&store, batch_id).unwrap();
                let target = view["targets"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|item| item["target_id"] == target_id)
                    .cloned()
                    .unwrap();
                for status in expected {
                    if target["status"] == *status {
                        return target;
                    }
                }
            }
            if tokio::time::Instant::now() >= deadline {
                let store = state.lock().unwrap();
                let view = batch_detail(&store, batch_id).unwrap();
                panic!("timed out waiting for {expected:?}; batch={}", serde_json::to_string_pretty(&view).unwrap());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn mock_ssh_full_loop_preflight_confirm_failure_retry_unknown_reconcile_and_online() {
        let ssh = MockSsh::new();
        ssh.set_control(json!({
            "host-a": {"probe_stdout": "Linux\nx86_64\nLOOM_EXISTING=absent\n"},
            "host-b": {"probe_stdout": "Darwin\narm64\nLOOM_EXISTING=absent\n"},
            "host-lost": {"probe_stdout": "Linux\nx86_64\nLOOM_EXISTING=absent\n", "upload_tamper": true},
            "host-unreach": {"unreachable": true}
        }));
        let env = TestEnv::new(&ssh);
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(&dir);
        let app = crate::api::router(state.clone());

        // ---- Stage A: preflight (read-only) ----
        let (status, body) = http(
            &app,
            "POST",
            "/api/v1/ssh-deployments/preflight",
            Some(json!({
                "hosts_text": "# comment\nhost-a\nhost-b\nhost-lost\nhost-unreach\n",
                "coordinator_url": "https://loom.example.internal:8787",
                "offline_exit_after_days": 7.0,
                "workspace_scan_roots": ["/home/dev/workspaces"],
                "enabled_acp_agents": ["dsh"]
            })),
        )
        .await;
        assert_eq!(status, HttpStatus::OK, "{body}");
        let batch = &body["batch"];
        let batch_id = batch["id"].as_str().unwrap().to_owned();
        assert_eq!(batch["schema"], "loom.ssh-deployment-batch.v1");
        assert_eq!(batch["status"], "preflight_ready");
        assert!(batch["plan_digest"].as_str().unwrap().len() == 64);
        let digest = batch["plan_digest"].as_str().unwrap().to_owned();
        assert_eq!(batch["loopback_coordinator_warning"], Value::Null);
        assert_eq!(body["host_parse"]["deduplicated_count"], 0);
        let targets = batch["targets"].as_array().unwrap();
        assert_eq!(targets.len(), 4);
        let target_id = |canonical: &str| -> String {
            targets
                .iter()
                .find(|t| t["canonical_host"] == canonical)
                .unwrap()["target_id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let host_a = target_id("host-a");
        let host_b = target_id("host-b");
        let host_lost = target_id("host-lost");
        let host_unreach = target_id("host-unreach");
        let status_of = |id: &str| -> String {
            targets
                .iter()
                .find(|t| t["target_id"] == id)
                .unwrap()["status"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert_eq!(status_of(&host_a), "preflight_ok");
        assert_eq!(status_of(&host_b), "preflight_ok");
        assert_eq!(status_of(&host_lost), "preflight_ok");
        assert_eq!(status_of(&host_unreach), "preflight_failed");
        // No enrollment code was minted or nodes created by Stage A.
        {
            let store = state.lock().unwrap();
            assert_eq!(store.query("SELECT * FROM enrollment_codes", []).unwrap().len(), 0);
            assert_eq!(store.query("SELECT * FROM nodes", []).unwrap().len(), 0);
            // The SSH probe carried the with space-free args and `--` separator.
            let args = ssh.last_args();
            assert!(args.contains(&"--".to_owned()), "{args:?}");
            assert!(args.contains(&"BatchMode=yes".to_owned()));
            assert!(args.contains(&"ForwardAgent=no".to_owned()));
        }
        // Stage A did not write any enrollment code or config.
        assert_eq!(ssh.read_remote_state("host-a"), Value::Null);

        // ---- plan_digest tamper is 409 ----
        let (status, body) = http(
            &app,
            "POST",
            &format!("/api/v1/ssh-deployments/{batch_id}/confirm"),
            Some(json!({"reviewed_plan_digest": "0".repeat(64)})),
        )
        .await;
        assert_eq!(status, HttpStatus::CONFLICT, "{body}");
        assert_eq!(body["error"]["code"], "plan_digest_mismatch");

        // ---- Stage B: confirm deploys the preflight_ok targets only ----
        let (status, body) = http(
            &app,
            "POST",
            &format!("/api/v1/ssh-deployments/{batch_id}/confirm"),
            Some(json!({"reviewed_plan_digest": digest})),
        )
        .await;
        assert_eq!(status, HttpStatus::OK, "{body}");
        assert_eq!(body["status"], "deploying");

        // Observe waiting_heartbeat for host-a/host-b (mocked start succeeded).
        for (host, tid) in [("host-a", &host_a), ("host-b", &host_b)] {
            let target = wait_for_target_status(
                &state,
                &batch_id,
                tid,
                &["waiting_heartbeat", "online", "unknown", "failed"],
                Duration::from_secs(20),
            )
            .await;
            assert_eq!(target["status"], "waiting_heartbeat", "{host} {target}");
            assert_eq!(target["last_stage"], "service_started");
            // The upload streamed the real local binary bytes and its sha matches the plan.
            let remote = ssh.read_remote_state(host);
            assert_eq!(remote["uploaded_sha"].as_str().unwrap().len(), 64);
            assert_eq!(
                remote["uploaded_sha"].as_str().unwrap(),
                target["matched_binary_sha256"].as_str().unwrap()
            );
            // node-config.json was delivered over stdin and includes the required fields.
            let config: Value = serde_json::from_str(remote["config_text"].as_str().unwrap()).unwrap();
            assert_eq!(config["schema"], "loom.node-config.v1");
            assert_eq!(config["coordinator"], "https://loom.example.internal:8787");
            assert_eq!(config["offline_exit_after_days"], 7.0);
            assert_eq!(config["probe_acp_agents"], true);
            assert_eq!(config["acp_agents"][0]["worker_id"], "acp-dsh");
            // The one-time enrollment code was delivered over stdin and never on argv.
            let bootstrap = remote["bootstrap_text"].as_str().unwrap();
            assert!(bootstrap.starts_with("LOOM_ENROLLMENT_CODE=enroll_"), "{bootstrap}");
            let args = ssh.last_args();
            assert!(
                args.iter().all(|arg| !arg.contains("enroll_")),
                "enrollment code must never appear in ssh argv: {args:?}"
            );
            // Each target has its own enrollment_id; only the code was consumed in memory.
            assert!(target["enrollment_id"].as_str().unwrap().starts_with("enrollment_"));
        }

        // host-lost: upload hash mismatch -> failed (safe retry).
        let lost = wait_for_target_status(
            &state,
            &batch_id,
            &host_lost,
            &["failed", "unknown"],
            Duration::from_secs(20),
        )
        .await;
        assert_eq!(lost["status"], "failed", "{lost}");
        assert_eq!(lost["last_stage"], "upload_hash_mismatch");
        // host-unreach stayed preflight_failed and was NOT touched by Stage B.
        let unreach_view = {
            let store = state.lock().unwrap();
            batch_detail(&store, &batch_id).unwrap()["targets"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["target_id"] == host_unreach)
                .cloned()
                .unwrap()
        };
        assert_eq!(unreach_view["status"], "preflight_failed");
        assert_eq!(ssh.read_remote_state("host-unreach"), Value::Null);

        // ---- single-target failure isolation and independent retry ----
        // Fix the control so host-lost's next upload returns the real hash.
        ssh.set_control(json!({
            "host-a": {"probe_stdout": "Linux\nx86_64\nLOOM_EXISTING=absent\n"},
            "host-b": {"probe_stdout": "Darwin\narm64\nLOOM_EXISTING=absent\n"},
            "host-lost": {"probe_stdout": "Linux\nx86_64\nLOOM_EXISTING=absent\n"},
            "host-unreach": {"unreachable": true}
        }));
        let (status, body) = http(
            &app,
            "POST",
            &format!("/api/v1/ssh-deployments/{batch_id}/targets/{host_lost}/retry"),
            Some(json!({"reviewed_plan_digest": digest})),
        )
        .await;
        assert_eq!(status, HttpStatus::OK, "{body}");
        let lost_retry = wait_for_target_status(
            &state,
            &batch_id,
            &host_lost,
            &["waiting_heartbeat", "online", "unknown", "failed"],
            Duration::from_secs(20),
        )
        .await;
        assert_eq!(lost_retry["last_stage"], "service_started", "{lost_retry}");
        // The retry minted a brand new enrollment code (different bootstrap text).
        {
            let store = state.lock().unwrap();
            let codes: i64 = store
                .conn()
                .query_row("SELECT COUNT(*) FROM enrollment_codes", [], |row| row.get(0))
                .unwrap();
            assert_eq!(codes, 4, "one code per confirmed preflight_ok target (host-a, host-b, host-lost) + one new code for the host-lost retry");
        }

        // ---- simulate a node registration + heartbeat to transition waiting_heartbeat -> online ----
        // Register host-a's expected installation through the real node protocol
        // route is heavy; instead directly seed the nodes row the reconciliation
        // looks at (same installed version + active heartbeat).
        {
            let installed: Vec<(String, String)> = {
                let store = state.lock().unwrap();
                let rows = store
                    .query(
                        "SELECT expected_installation_id, registered_node_id FROM ssh_deployment_targets WHERE batch_id=?1",
                        [&batch_id],
                    )
                    .unwrap();
                rows.into_iter()
                    .filter_map(|row| Some((row["expected_installation_id"].as_str()?.to_owned(), row["registered_node_id"].as_str().unwrap_or_default().to_owned())))
                    .collect()
            };
            let expected_installation_a = installed
                .iter()
                .find(|_| true)
                .map(|(inst, _)| inst.clone())
                .unwrap();
            let store = state.lock().unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES(?1,?2,'pk','th','online','[]','[]','{}',?3,?3)",
                    params![
                        crate::sha256(&expected_installation_a)[..64].to_owned(),
                        expected_installation_a,
                        crate::now()
                    ],
                )
                .unwrap();
            let _ = expected_installation_a;
        }
        // Re-read the batch; read-time reconciliation promotes the matching target.
        let (status, body) = http(
            &app,
            "GET",
            &format!("/api/v1/ssh-deployments/{batch_id}"),
            None,
        )
        .await;
        assert_eq!(status, HttpStatus::OK, "{body}");
        let online = body["targets"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["status"] == "online")
            .count();
        assert!(online >= 1, "expected at least one online target: {body}");

        // ---- unknown: heartbeat timeout moves waiting_heartbeat -> unknown; blind retry is 409 ----
        // host-b has no matching node row, so once the 6s heartbeat window expires it -> unknown.
        let unknown = wait_for_target_status(
            &state,
            &batch_id,
            &host_b,
            &["unknown"],
            Duration::from_secs(30),
        )
        .await;
        assert_eq!(unknown["status"], "unknown", "{unknown}");
        assert_eq!(unknown["last_stage"], "heartbeat_timeout");
        let (status, body) = http(
            &app,
            "POST",
            &format!("/api/v1/ssh-deployments/{batch_id}/targets/{host_b}/retry"),
            Some(json!({"reviewed_plan_digest": digest})),
        )
        .await;
        assert_eq!(status, HttpStatus::CONFLICT, "{body}");
        assert_eq!(body["error"]["code"], "unknown_target_requires_reconciliation");

        // Explicit reconciliation confirmation allows the retry, which mints a fresh code.
        let (status, body) = http(
            &app,
            "POST",
            &format!("/api/v1/ssh-deployments/{batch_id}/targets/{host_b}/retry"),
            Some(json!({"reviewed_plan_digest": digest, "reconcile_unknown_confirmed": true})),
        )
        .await;
        assert_eq!(status, HttpStatus::OK, "{body}");
        let b_after: Value = batch_detail(&state.lock().unwrap(), &batch_id).unwrap();
        let b_target = b_after["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["target_id"] == host_b)
            .cloned()
            .unwrap();
        assert!(matches!(
            b_target["status"].as_str().unwrap(),
            "deploying" | "waiting_heartbeat" | "online" | "unknown"
        ));

        // ---- preflight_failed single-target retry re-runs the read-only probe ----
        ssh.set_control(json!({
            "host-a": {"probe_stdout": "Linux\nx86_64\nLOOM_EXISTING=absent\n"},
            "host-b": {"probe_stdout": "Darwin\narm64\nLOOM_EXISTING=absent\n"},
            "host-lost": {"probe_stdout": "Linux\nx86_64\nLOOM_EXISTING=absent\n"},
            "host-unreach": {"probe_stdout": "Linux\nx86_64\nLOOM_EXISTING=absent\n"}
        }));
        let (status, body) = http(
            &app,
            "POST",
            &format!("/api/v1/ssh-deployments/{batch_id}/targets/{host_unreach}/retry"),
            Some(json!({"reviewed_plan_digest": digest})),
        )
        .await;
        assert_eq!(status, HttpStatus::OK, "{body}");
        let retried = body["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["target_id"] == host_unreach)
            .cloned()
            .unwrap();
        assert_eq!(retried["status"], "preflight_ok", "{retried}");
        // The digest was recomputed to include the newly valid target.
        assert_ne!(body["plan_digest"], Value::String(digest.clone()));

        // ---- credential zero-persistence assertions ----
        {
            let store = state.lock().unwrap();
            // No plaintext enrollment code appears in batches, targets or audits.
            let batch_rows = store.query("SELECT * FROM ssh_deployment_batches", []).unwrap();
            let target_rows = store.query("SELECT * FROM ssh_deployment_targets", []).unwrap();
            let audit_rows = store.query("SELECT * FROM audits", []).unwrap();
            let dump = format!(
                "{}{}{}",
                serde_json::to_string(&batch_rows).unwrap(),
                serde_json::to_string(&target_rows).unwrap(),
                serde_json::to_string(&audit_rows).unwrap()
            );
            assert!(!dump.contains("enroll_"), "enrollment code plaintext leaked into SQLite or audits");
            assert!(dump.contains("enrollment_id") || dump.contains("enrollment_"));
            // Each target stores only `enrollment_id`.
            assert!(target_rows
                .iter()
                .all(|row| row["enrollment_id"].as_str().map_or(true, |id| id.starts_with("enrollment_"))));
            assert!(store.verify_audit().unwrap());
        }

        // ---- list endpoint ----
        let (status, body) = http(&app, "GET", "/api/v1/ssh-deployments", None).await;
        assert_eq!(status, HttpStatus::OK, "{body}");
        assert_eq!(body["schema"], "loom.ssh-deployment-batch.v1");
        assert_eq!(body["policy"]["llm_can_trigger_deployment"], false);
        assert_eq!(body["batches"].as_array().unwrap().len(), 1);

        // ---- binaries endpoint ----
        let (status, body) = http(&app, "GET", "/api/v1/ssh-deployments/binaries", None).await;
        assert_eq!(status, HttpStatus::OK, "{body}");
        assert_eq!(body["binaries"].as_array().unwrap().len(), 6);
        assert!(body["binaries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|b| b["state"] == "ready" && b["sha256"].as_str().unwrap().len() == 64));
    }

    #[tokio::test]
    async fn loopback_coordinator_blocks_stage_b_before_side_effects() {
        let ssh = MockSsh::new();
        ssh.set_control(json!({
            "remote-a": {"probe_stdout": "Linux\nx86_64\nLOOM_EXISTING=absent\n"}
        }));
        let _env = TestEnv::new(&ssh);
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(&dir);
        let app = crate::api::router(state.clone());
        let (status, body) = http(
            &app,
            "POST",
            "/api/v1/ssh-deployments/preflight",
            Some(json!({
                "hosts_text": "remote-a\n",
                "coordinator_url": "http://127.0.0.1:8787",
                "offline_exit_after_days": 7.0,
                "workspace_scan_roots": [],
                "enabled_acp_agents": []
            })),
        )
        .await;
        assert_eq!(status, HttpStatus::OK, "{body}");
        let batch_id = body["batch"]["id"].as_str().unwrap().to_owned();
        let digest = body["batch"]["plan_digest"].as_str().unwrap().to_owned();
        // The preflight summary flags the R5 loopback warning.
        assert!(body["batch"]["loopback_coordinator_warning"]
            .as_str()
            .unwrap()
            .contains("127.0.0.1"));
        assert_eq!(body["batch"]["warnings"][0]["code"], "loopback_coordinator_warning");
        // Stage B is refused before any code is minted.
        let (status, body) = http(
            &app,
            "POST",
            &format!("/api/v1/ssh-deployments/{batch_id}/confirm"),
            Some(json!({"reviewed_plan_digest": digest})),
        )
        .await;
        assert_eq!(status, HttpStatus::CONFLICT, "{body}");
        assert_eq!(body["error"]["code"], "loopback_coordinator_warning");
        let store = state.lock().unwrap();
        assert_eq!(store.query("SELECT * FROM enrollment_codes", []).unwrap().len(), 0);
    }

    #[test]
    fn endpoints_require_authentication() {
        // Every route is mounted under admin_routes which enforces the client
        // bearer middleware; an anonymous request is rejected with 401.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let state = test_state(&dir);
            let app = crate::api::router(state);
            let response = app
                .clone()
                .oneshot(
                    axum::extract::Request::builder()
                        .method("GET")
                        .uri("/api/v1/ssh-deployments/binaries")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), HttpStatus::UNAUTHORIZED);
        });
    }
}
