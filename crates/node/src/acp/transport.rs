//! ACP stdio NDJSON transport over `tokio::process::Command`.
//!
//! Security boundaries enforced here (design §3.6.2, risk R3):
//! - no `sh -c`, no shell string; fixed `program` + `args` array;
//! - `.current_dir(&verified_canonical_root)`;
//! - `.env_clear()` followed only by the Profile `env_passthrough` whitelist,
//!   with a hard-coded blacklist for every `LOOM_*` variable so node credentials
//!   (`LOOM_ENROLLMENT_CODE`, `LOOM_CLIENT_TOKEN`, ...) can never leak to a
//!   third-party Agent CLI;
//! - per-line stdout bound of 4 MiB (an over-long line is a protocol failure);
//! - stderr is drained into a bounded 16 KiB sanitized ring buffer for local
//!   diagnostics only and is never treated as JSON-RPC or echoed publicly;
//! - `kill_on_drop(true)` so a dropped transport cannot leave an orphan child.

use crate::acp::protocol::{
    self, decode_line, Incoming, RequestIds, MAX_LINE_BYTES,
};
use crate::config::AcpAgentConfig;
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::collections::VecDeque;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};

/// Bounded local stderr diagnostic buffer. Never exposed as a public field.
pub const STDERR_BUFFER_BYTES: usize = 16 * 1024;
/// Maximum number of stderr lines retained in the ring buffer.
const STDERR_BUFFER_LINES: usize = 64;

/// Node-controlled environment variables that must never reach an ACP child,
/// regardless of what an `env_passthrough` list says.
pub fn is_forbidden_child_env(name: &str) -> bool {
    name.to_ascii_uppercase().starts_with("LOOM_")
}

/// Build the child `Command` for one verified Profile + workspace root.
/// This is the only place an ACP process is constructed.
pub fn child_command(
    profile: &AcpAgentConfig,
    canonical_root: &Path,
) -> Result<Command> {
    profile.validate()?;
    Ok(raw_child_command(profile, canonical_root))
}

/// Assemble the sandboxed command without profile validation. The `LOOM_*`
/// filter is applied here too, so a profile that escaped validation still
/// cannot forward node credentials. Kept separate so tests can prove that
/// defense-in-depth filter directly.
pub fn raw_child_command(profile: &AcpAgentConfig, canonical_root: &Path) -> Command {
    let mut command = Command::new(&profile.command);
    command
        .args(&profile.args)
        .current_dir(canonical_root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env_clear();
    for name in &profile.env_passthrough {
        if is_forbidden_child_env(name) {
            continue;
        }
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
}

/// Bounded ring buffer for local stderr diagnostics (sanitized).
#[derive(Clone, Default)]
pub struct StderrBuffer {
    inner: Arc<Mutex<VecDeque<String>>>,
    bytes: Arc<Mutex<usize>>,
}

impl StderrBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    fn push(&self, raw: &str) {
        let line: String = raw
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(512)
            .collect();
        if line.trim().is_empty() {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        let mut bytes = self.bytes.lock().unwrap();
        *bytes += line.len();
        inner.push_back(line);
        while inner.len() > STDERR_BUFFER_LINES || *bytes > STDERR_BUFFER_BYTES {
            if let Some(front) = inner.pop_front() {
                *bytes = bytes.saturating_sub(front.len());
            } else {
                break;
            }
        }
    }

    /// Snapshot of the sanitized stderr tail, joined by ` | `. For local
    /// troubleshooting summaries only.
    pub fn tail(&self) -> String {
        let inner = self.inner.lock().unwrap();
        let mut text: String = inner.iter().cloned().collect::<Vec<_>>().join(" | ");
        if text.len() > STDERR_BUFFER_BYTES {
            let start = text.len() - STDERR_BUFFER_BYTES;
            text = text[start..].to_owned();
        }
        text
    }

    pub fn is_empty(&self) -> bool {
        self.inner.lock().unwrap().is_empty()
    }
}

/// Shared handles to one live ACP child. `stdin` is a mutex so frame writes
/// never interleave, `stdout` is taken once by the pool reader task, and the
/// child handle stays here so the pool can reap / kill it even while a reader
/// task still holds its stdout pipe.
pub struct AcpTransport {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Option<BufReader<tokio::process::ChildStdout>>,
    stderr: StderrBuffer,
    ids: RequestIds,
    pid: Option<u32>,
    /// Whether the agent advertised `sessionCapabilities.close`.
    pub close_capable: bool,
}

impl AcpTransport {
    /// Spawn the child process with the exact sandboxed command shape.
    pub async fn spawn(profile: &AcpAgentConfig, canonical_root: &Path) -> Result<Self> {
        let mut command = child_command(profile, canonical_root)?;
        let mut child = command
            .spawn()
            .with_context(|| format!("cannot spawn ACP agent {:?}", profile.command))?;
        let stdin = child.stdin.take().context("ACP child has no stdin")?;
        let stdout = child.stdout.take().context("ACP child has no stdout")?;
        let stderr_pipe = child.stderr.take().context("ACP child has no stderr")?;
        let stderr = StderrBuffer::new();
        let buffer = stderr.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr_pipe);
            let mut line = Vec::new();
            loop {
                line.clear();
                match reader.read_until(b'\n', &mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let text = String::from_utf8_lossy(&line);
                        buffer.push(text.trim_end_matches(['\r', '\n']));
                    }
                }
            }
        });
        let pid = child.id();
        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout: Some(BufReader::new(stdout)),
            stderr,
            ids: RequestIds::default(),
            pid,
            close_capable: false,
        })
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn stderr_snapshot(&self) -> String {
        self.stderr.tail()
    }

    pub fn take_stdout(&mut self) -> Option<BufReader<tokio::process::ChildStdout>> {
        self.stdout.take()
    }

    pub fn next_id(&mut self) -> u64 {
        self.ids.next()
    }

    /// Write one JSON value as a single NDJSON line to the child's stdin.
    pub async fn send_value(&mut self, value: &Value) -> Result<()> {
        let text = protocol::encode(value)?;
        let stdin = self.stdin.as_mut().context("ACP child stdin is closed")?;
        stdin
            .write_all(text.as_bytes())
            .await
            .context("cannot write ACP frame to child stdin")?;
        stdin.flush().await.context("cannot flush ACP child stdin")?;
        Ok(())
    }

    /// If the child has already exited, reap it and return its exit status.
    pub fn try_reap(&mut self) -> Option<std::process::ExitStatus> {
        match self.child.try_wait() {
            Ok(Some(status)) => Some(status),
            _ => None,
        }
    }

    /// Close stdin, wait up to `timeout` for exit, then force kill.
    pub async fn shutdown(mut self, timeout: Duration) {
        // Dropping stdin signals EOF to a cooperative agent.
        self.stdin.take();
        match tokio::time::timeout(timeout, self.child.wait()).await {
            Ok(_) => {}
            Err(_) => {
                let _ = self.child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await;
            }
        }
    }

    /// Read one bounded line and decode it into a typed `Incoming` frame.
    /// A line longer than `MAX_LINE_BYTES` is rejected without buffering it.
    /// Uses `AsyncBufReadExt::fill_buf`/`consume` so bytes after a newline
    /// that arrived in the same read are retained for the next call.
    pub async fn read_incoming(
        reader: &mut BufReader<tokio::process::ChildStdout>,
    ) -> Result<Option<Incoming>> {
        use tokio::io::AsyncBufReadExt;
        loop {
            let mut line = Vec::new();
            let mut eof = false;
            loop {
                let available = reader.fill_buf().await?;
                if available.is_empty() {
                    eof = true;
                    break;
                }
                match available.iter().position(|byte| *byte == b'\n') {
                    Some(position) => {
                        if line.len() + position > MAX_LINE_BYTES {
                            bail!("ACP stdout line exceeds the {MAX_LINE_BYTES} byte bound");
                        }
                        line.extend_from_slice(&available[..position]);
                        reader.consume(position + 1);
                        break;
                    }
                    None => {
                        let length = available.len();
                        if line.len() + length > MAX_LINE_BYTES {
                            bail!("ACP stdout line exceeds the {MAX_LINE_BYTES} byte bound");
                        }
                        line.extend_from_slice(available);
                        reader.consume(length);
                    }
                }
            }
            let text = std::str::from_utf8(&line).context("ACP stdout line is not UTF-8")?;
            let trimmed = text.trim_end_matches(['\r', '\n']);
            if trimmed.trim().is_empty() {
                if eof {
                    return Ok(None);
                }
                continue;
            }
            return Ok(Some(decode_line(trimmed)?));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn profile(command: &str, args: &[&str], passthrough: &[&str]) -> AcpAgentConfig {
        AcpAgentConfig {
            worker_id: "acp-test".into(),
            harness_kind: "acp:test".into(),
            profile_id: "acp".into(),
            command: command.into(),
            args: args.iter().map(|a| (*a).into()).collect(),
            enabled: true,
            allow_write: false,
            max_turn_seconds: 30,
            env_passthrough: passthrough.iter().map(|a| (*a).into()).collect(),
        }
    }

    #[test]
    fn forbidden_env_is_any_loom_prefixed_name_case_insensitively() {
        assert!(is_forbidden_child_env("LOOM_ENROLLMENT_CODE"));
        assert!(is_forbidden_child_env("LOOM_CLIENT_TOKEN"));
        assert!(is_forbidden_child_env("loom_client_token"));
        assert!(!is_forbidden_child_env("PATH"));
        assert!(!is_forbidden_child_env("GEMINI_API_KEY"));
    }

    #[test]
    fn child_command_clears_env_and_only_passes_whitelist_without_loom() {
        // Validation rejects LOOM_* outright; the transport ALSO has a hard
        // blacklist (defense in depth) so even an unvalidated profile cannot
        // leak node credentials.
        let p = profile("/bin/true", &[], &["HOME", "PATH"]);
        assert!(p.validate().is_ok());
        let command = child_command(&p, Path::new("/tmp")).unwrap();
        let envs: Vec<(String, Option<String>)> = command
            .as_std()
            .get_envs()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned())))
            .collect();
        assert!(envs.iter().all(|(k, _)| !k.to_ascii_uppercase().starts_with("LOOM_")), "{envs:?}");
        for name in ["HOME", "PATH"] {
            if std::env::var_os(name).is_some() {
                assert!(envs.iter().any(|(k, v)| k == name && v.is_some()), "{name} missing from {envs:?}");
            }
        }
        // `.env_clear()` means unrelated host vars are absent from the command.
        assert!(!envs.iter().any(|(k, _)| k == "CARGO_MANIFEST_DIR"));
        // A raw command built with a LOOM_* passthrough entry still filters it.
        let forbidden = AcpAgentConfig {
            env_passthrough: vec!["LOOM_ENROLLMENT_CODE".into(), "LOOM_CLIENT_TOKEN".into(), "PATH".into()],
            ..p.clone()
        };
        let raw = raw_child_command(&forbidden, Path::new("/tmp"));
        let raw_envs: Vec<String> = raw
            .as_std()
            .get_envs()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        assert!(raw_envs.iter().all(|k| !k.to_ascii_uppercase().starts_with("LOOM_")), "{raw_envs:?}");
    }

    #[tokio::test]
    async fn oversized_stdout_line_is_rejected_without_unbounded_buffering() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("spam.mjs");
        // Write synchronously so the child cannot exit before the pipe drains.
        std::fs::write(
            &script,
            "import fs from 'node:fs';\nconst buf = Buffer.alloc(64 * 1024, 0x78);\nfor (let i = 0; i < 80; i++) fs.writeSync(1, buf);\nfs.writeSync(1, '\\n');\n",
        )
        .unwrap();
        let p = profile("node", &[script.to_str().unwrap()], &["PATH", "HOME"]);
        let mut transport = AcpTransport::spawn(&p, dir.path()).await.unwrap();
        let mut reader = transport.take_stdout().unwrap();
        // The driver may surface the size violation directly or as a rejected
        // line; either way it must NOT decode the oversized payload as JSON.
        let error = AcpTransport::read_incoming(&mut reader).await.unwrap_err();
        assert!(error.to_string().contains("byte bound"), "{error}");
    }

    #[test]
    fn stderr_buffer_is_bounded_and_sanitized() {
        let buffer = StderrBuffer::new();
        for index in 0..200 {
            buffer.push(&format!("line {index}\u{0007}\u{001b}"));
        }
        let tail = buffer.tail();
        assert!(tail.len() <= STDERR_BUFFER_BYTES);
        assert!(!tail.contains('\u{0007}'));
        let _ = PathBuf::new();
    }
}
