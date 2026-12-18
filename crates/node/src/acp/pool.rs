//! On-demand ACP process pool keyed by `(worker_id, canonical_project_root)`.
//!
//! Design §3.6.2:
//! - zero resident processes when idle: a session is spawned only when an
//!   Assignment first needs it;
//! - at most `MAX_IDLE_ACP_PROCESSES` idle sessions retained;
//! - a session idle for longer than `acp_idle_ttl_seconds` is reclaimed: the
//!   Node sends `session/close` (3s timeout) when the agent advertised
//!   `sessionCapabilities.close`, closes stdin, waits 2s, then kills;
//! - `shutdown_all` reclaims every session for offline-timeout / revocation /
//!   process exit.

use crate::acp::protocol::{
    self, decode_initialize_response, decode_session_id, session_close_params, session_new_params,
    Incoming,
};
use crate::acp::transport::AcpTransport;
use crate::config::AcpAgentConfig;
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Mutex};

/// Maximum number of idle (no active Assignment) ACP sessions retained.
pub const MAX_IDLE_ACP_PROCESSES: usize = 4;
/// Timeout for the graceful `session/close` RPC on reclamation.
pub const SESSION_CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
/// Grace period for the child to exit after stdin closes.
pub const EXIT_GRACE: Duration = Duration::from_secs(2);
/// Timeout for each handshake RPC (`initialize`, `session/new`).
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

/// Pool key: one session per Worker and per canonical workspace root.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SessionKey {
    pub worker_id: String,
    pub canonical_root: PathBuf,
}

impl SessionKey {
    pub fn new(worker_id: &str, canonical_root: &PathBuf) -> Self {
        Self {
            worker_id: worker_id.to_owned(),
            canonical_root: canonical_root.to_owned(),
        }
    }
}

/// Events delivered to an active Assignment driver from the session reader.
#[derive(Debug)]
pub enum SessionEvent {
    Notification { method: String, params: Value },
    Request { id: Value, method: String, params: Value },
    Response { id: Value, result: Option<Value>, error: Option<protocol::RpcError> },
    /// The reader hit EOF / protocol boundary; the session is dead.
    Closed { reason: String },
}

/// A live ACP session: transport + session id + reader channel.
pub struct AcpSession {
    pub key: SessionKey,
    pub session_id: String,
    pub close_capable: bool,
    transport: Arc<Mutex<AcpTransport>>,
    events: mpsc::UnboundedReceiver<SessionEvent>,
    /// `None` while an Assignment is actively driving it.
    idle_since: Option<Instant>,
    /// Set when the reader task observed EOF or died.
    closed: bool,
}

impl AcpSession {
    pub async fn send(&self, value: &Value) -> Result<()> {
        self.transport.lock().await.send_value(value).await
    }

    /// Allocate the next JSON-RPC request id for this session.
    pub async fn next_request_id(&self) -> u64 {
        self.transport.lock().await.next_id()
    }

    /// Next inbound event from the reader channel.
    pub async fn next_event(&mut self) -> Option<SessionEvent> {
        match self.events.recv().await {
            Some(SessionEvent::Closed { reason }) => {
                self.closed = true;
                Some(SessionEvent::Closed { reason })
            }
            other => other,
        }
    }

    /// Receive the next event within `timeout` (for polling loops/select).
    pub async fn next_event_timeout(&mut self, timeout: Duration) -> Option<SessionEvent> {
        let deadline = tokio::time::Instant::now() + timeout;
        match tokio::time::timeout_at(deadline, self.events.recv()).await {
            Ok(Some(SessionEvent::Closed { reason })) => {
                self.closed = true;
                Some(SessionEvent::Closed { reason })
            }
            Ok(other) => other,
            Err(_) => None,
        }
    }

    pub fn mark_active(&mut self) {
        self.idle_since = None;
    }

    pub fn mark_idle(&mut self, now: Instant) {
        self.idle_since = Some(now);
    }

    pub fn idle_for(&self, now: Instant) -> Option<Duration> {
        self.idle_since.map(|since| now.saturating_duration_since(since))
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// A session whose child has exited cannot be reused.
    pub async fn is_alive(&mut self) -> bool {
        if self.closed {
            return false;
        }
        let mut transport = self.transport.lock().await;
        transport.try_reap().is_none()
    }

    /// Gracefully close the session: send `session/close` if the agent
    /// supports it, then close stdin and wait/kill the child.
    pub async fn close(mut self) {
        if self.close_capable && !self.closed {
            let id = {
                let mut transport = self.transport.lock().await;
                let id = transport.next_id();
                let frame = protocol::request(id, "session/close", session_close_params(&self.session_id));
                let _ = transport.send_value(&frame).await;
                id
            };
            let deadline = tokio::time::Instant::now() + SESSION_CLOSE_TIMEOUT;
            loop {
                match tokio::time::timeout_at(deadline, self.events.recv()).await {
                    Ok(Some(SessionEvent::Response { id: rid, .. })) if rid == serde_json::json!(id) => break,
                    Ok(Some(_)) => continue,
                    _ => break,
                }
            }
        }
        // The child handle lives inside the transport and does not depend on
        // the reader task; shut it down deterministically.
        let shared = Arc::into_inner(self.transport);
        drop(self.events);
        if let Some(shared) = shared {
            let transport = shared.into_inner();
            transport.shutdown(EXIT_GRACE).await;
        }
    }
}

/// Per-(worker, root) handshake: spawn, `initialize`, `session/new`.
async fn spawn_session(profile: &AcpAgentConfig, canonical_root: &PathBuf) -> Result<AcpSession> {
    let mut transport = AcpTransport::spawn(profile, canonical_root).await?;
    let mut stdout = transport
        .take_stdout()
        .context("ACP stdout already consumed")?;
    let transport = Arc::new(Mutex::new(transport));
    let (sender, mut events) = mpsc::unbounded_channel();
    let reader_sender = sender.clone();
    // Reader task: pulls bounded lines from stdout and forwards typed events.
    tokio::spawn(async move {
        loop {
            let incoming = AcpTransport::read_incoming(&mut stdout).await;
            let event = match incoming {
                Ok(Some(Incoming::Notification { method, params })) => {
                    SessionEvent::Notification { method, params }
                }
                Ok(Some(Incoming::Request { id, method, params })) => {
                    SessionEvent::Request { id, method, params }
                }
                Ok(Some(Incoming::Response { id, result, error })) => {
                    SessionEvent::Response { id, result, error }
                }
                Ok(None) => {
                    let _ = reader_sender.send(SessionEvent::Closed {
                        reason: "agent closed stdout".into(),
                    });
                    break;
                }
                Err(error) => {
                    let _ = reader_sender.send(SessionEvent::Closed {
                        reason: format!("protocol failure: {error}"),
                    });
                    break;
                }
            };
            if reader_sender.send(event).is_err() {
                break;
            }
        }
    });

    // Handshake: initialize.
    let init_id = transport.lock().await.next_id();
    let init_frame = protocol::request(init_id, "initialize", protocol::initialize_params());
    transport.lock().await.send_value(&init_frame).await?;
    let init_result = wait_for_response(&mut events, init_id, HANDSHAKE_TIMEOUT).await?;
    let initialized = decode_initialize_response(&init_result)?;

    // Handshake: session/new bound to the verified canonical root.
    let new_id = transport.lock().await.next_id();
    let cwd = canonical_root
        .to_str()
        .context("canonical workspace root is not valid UTF-8")?
        .to_owned();
    let new_frame = protocol::request(new_id, "session/new", session_new_params(&cwd));
    transport.lock().await.send_value(&new_frame).await?;
    let new_result = wait_for_response(&mut events, new_id, HANDSHAKE_TIMEOUT).await?;
    let session_id = decode_session_id(&new_result)?;

    {
        let mut guard = transport.lock().await;
        guard.close_capable = initialized.close_capable;
    }
    let mut session = AcpSession {
        key: SessionKey::new(&profile.worker_id, canonical_root),
        session_id,
        close_capable: initialized.close_capable,
        transport,
        events,
        idle_since: None,
        closed: false,
    };
    session.mark_active();
    Ok(session)
}

async fn wait_for_response(
    events: &mut mpsc::UnboundedReceiver<SessionEvent>,
    expected_id: u64,
    timeout: Duration,
) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        match tokio::time::timeout_at(deadline, events.recv()).await {
            Ok(Some(SessionEvent::Response { id, result, error })) if id == serde_json::json!(expected_id) => {
                if let Some(error) = error {
                    bail!("ACP agent error {}: {}", error.code, error.message);
                }
                return Ok(result.unwrap_or(Value::Null));
            }
            Ok(Some(SessionEvent::Response { .. })) => continue,
            Ok(Some(SessionEvent::Closed { reason })) => {
                bail!("ACP agent closed during handshake: {reason}")
            }
            Ok(Some(_)) => continue,
            Ok(None) => bail!("ACP session channel closed during handshake"),
            Err(_) => bail!("ACP handshake timed out"),
        }
    }
}

struct PoolState {
    /// Idle sessions ready to be reused by key.
    idle: HashMap<SessionKey, AcpSession>,
    /// Sessions currently owned by an active Assignment, keyed by key.
    active: HashMap<SessionKey, ()>,
}

/// Process pool shared by the runner. Cheap to clone via `Arc`.
#[derive(Clone)]
pub struct AcpPool {
    inner: Arc<Mutex<PoolState>>,
    profiles: Arc<HashMap<String, AcpAgentConfig>>,
    idle_ttl: Duration,
}

impl AcpPool {
    pub fn new(agents: &[AcpAgentConfig], idle_ttl_seconds: u64) -> Self {
        let profiles = agents
            .iter()
            .filter(|agent| agent.enabled)
            .map(|agent| (agent.worker_id.clone(), agent.clone()))
            .collect::<HashMap<_, _>>();
        Self {
            inner: Arc::new(Mutex::new(PoolState {
                idle: HashMap::new(),
                active: HashMap::new(),
            })),
            profiles: Arc::new(profiles),
            idle_ttl: Duration::from_secs(idle_ttl_seconds.max(1)),
        }
    }

    pub fn idle_ttl(&self) -> Duration {
        self.idle_ttl
    }

    /// True when the given Worker is explicitly enabled on this node.
    pub fn has_worker(&self, worker_id: &str) -> bool {
        self.profiles.contains_key(worker_id)
    }

    pub fn profile(&self, worker_id: &str) -> Option<&AcpAgentConfig> {
        self.profiles.get(worker_id)
    }

    /// Acquire a session for `(worker_id, canonical_root)`. Reuses an idle
    /// session when present; otherwise spawns a new child on demand.
    pub async fn acquire(&self, worker_id: &str, canonical_root: &PathBuf) -> Result<AcpSession> {
        let key = SessionKey::new(worker_id, canonical_root);
        {
            let mut state = self.inner.lock().await;
            if let Some(mut session) = state.idle.remove(&key) {
                if !session.is_closed() && session.is_alive().await {
                    session.mark_active();
                    state.active.insert(key.clone(), ());
                    return Ok(session);
                }
                // Dead idle session: drop it (its Drop kills the child).
                drop(session);
            }
            state.active.insert(key.clone(), ());
        }
        let profile = self
            .profiles
            .get(worker_id)
            .context("ACP Worker is not enabled on this node")?
            .clone();
        match spawn_session(&profile, canonical_root).await {
            Ok(mut session) => {
                session.mark_active();
                Ok(session)
            }
            Err(error) => {
                let mut state = self.inner.lock().await;
                state.active.remove(&key);
                Err(error)
            }
        }
    }

    /// Return a session to the idle pool after an Assignment finishes. If the
    /// pool already holds `MAX_IDLE_ACP_PROCESSES`, the oldest idle session is
    /// closed first.
    pub async fn release(&self, mut session: AcpSession) {
        if session.is_closed() {
            return;
        }
        session.mark_idle(Instant::now());
        let mut state = self.inner.lock().await;
        state.active.remove(&session.key);
        while state.idle.len() >= MAX_IDLE_ACP_PROCESSES {
            let Some(oldest_key) = state
                .idle
                .iter()
                .max_by_key(|(_, entry)| entry.idle_since)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(oldest) = state.idle.remove(&oldest_key) {
                drop(state);
                oldest.close().await;
                state = self.inner.lock().await;
            }
        }
        state.idle.insert(session.key.clone(), session);
    }

    /// Discard a session that must not be reused (protocol failure, crash).
    pub async fn discard(&self, session: AcpSession) {
        {
            let mut state = self.inner.lock().await;
            state.active.remove(&session.key);
        }
        session.close().await;
    }

    /// Reclaim idle sessions whose idle TTL has elapsed. Called from the
    /// heartbeat/idle cycle. Returns how many sessions were reclaimed.
    pub async fn reap_idle(&self, now: Instant) -> usize {
        let expired: Vec<AcpSession> = {
            let mut state = self.inner.lock().await;
            let keys: Vec<SessionKey> = state
                .idle
                .iter()
                .filter(|(_, session)| {
                    session.is_closed()
                        || session
                            .idle_for(now)
                            .is_some_and(|idle| idle >= self.idle_ttl)
                })
                .map(|(key, _)| key.clone())
                .collect();
            keys.into_iter()
                .filter_map(|key| state.idle.remove(&key))
                .collect()
        };
        let count = expired.len();
        for session in expired {
            session.close().await;
        }
        count
    }

    /// Reclaim every idle session (offline timeout, revocation, node exit).
    pub async fn shutdown_all(&self) {
        let sessions: Vec<AcpSession> = {
            let mut state = self.inner.lock().await;
            state.idle.drain().map(|(_, session)| session).collect()
        };
        for session in sessions {
            session.close().await;
        }
    }

    /// Number of idle sessions retained (tests / diagnostics).
    pub async fn idle_count(&self) -> usize {
        self.inner.lock().await.idle.len()
    }

    /// Number of active sessions currently owned (tests / diagnostics).
    pub async fn active_count(&self) -> usize {
        self.inner.lock().await.active.len()
    }

    /// Whether a Worker is explicitly enabled on this node.
    pub async fn is_worker_enabled(&self, worker_id: &str) -> bool {
        self.has_worker(worker_id)
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_keys_are_worker_and_root_scoped() {
        let a = SessionKey::new("acp-dsh", &PathBuf::from("/a"));
        let b = SessionKey::new("acp-dsh", &PathBuf::from("/b"));
        let c = SessionKey::new("acp-gemini", &PathBuf::from("/a"));
        assert_ne!(a, b);
        assert_ne!(a, c);
    }
}
