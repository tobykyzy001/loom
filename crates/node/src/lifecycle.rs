//! Node lifecycle governance: offline-timeout watchdog, node-level revocation
//! self-stop and dedicated exit codes that stop OS supervisors from restarting
//! a decommissioned node.
//!
//! This module owns no network client and no authority: it only evaluates the
//! persisted anchor `last_successful_contact_at.or(first_started_at)` and the
//! explicit `AuthFailureKind` classification produced by the client.

use crate::client::AuthFailureKind;
use crate::identity::Identity;
use crate::state::{StateStore, DECOMMISSIONED_OFFLINE_TIMEOUT, DECOMMISSIONED_REVOKED};
use anyhow::Result;
use chrono::{DateTime, Utc};

/// Standard lifecycle exit codes. `75` and `78` are specified in the design so
/// `systemd` (`RestartPreventExitStatus=75 78`) and the binary's own startup
/// check both stop restarting a decommissioned node.
pub const EXIT_OK: u8 = 0;
pub const EXIT_ERROR: u8 = 1;
pub const EXIT_OFFLINE_EXPIRED: u8 = 75;
pub const EXIT_REVOKED: u8 = 78;

/// Optional cap on how long the node waits for an in-flight task to settle
/// while draining on offline timeout.
pub const DRAIN_WAIT_SECONDS: u64 = 30;

/// Why the node should stop, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LifecycleStop {
    /// Consecutive unreachable time exceeded `--offline-exit-after-days`.
    OfflineExpired { anchor: String, exceeded_seconds: i64 },
    /// The Coordinator revoked this exact installation (401 or node-level 403).
    Revoked { code: Option<String> },
}

impl LifecycleStop {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::OfflineExpired { .. } => EXIT_OFFLINE_EXPIRED,
            Self::Revoked { .. } => EXIT_REVOKED,
        }
    }
}

/// What startup must do before any network activity, based on persisted state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartupDisposition {
    Normal,
    /// Persisted `revoked_by_coordinator` and no new enrollment code: exit 78
    /// immediately without any network connection.
    RefuseRevoked,
    /// Persisted `offline_timeout_exceeded`: one bounded probe is allowed; if
    /// unreachable the node exits 75 again without resuming polling.
    ProbeThenExitOfflineExpired,
}

/// Evaluate the persisted decommission state at startup. A new enrollment code
/// is the only way an operator may revive a revoked installation.
pub fn startup_disposition(state: &StateStore, has_new_enrollment_code: bool) -> StartupDisposition {
    match state.data.decommissioned_reason.as_deref() {
        Some(DECOMMISSIONED_REVOKED) if !has_new_enrollment_code => StartupDisposition::RefuseRevoked,
        Some(DECOMMISSIONED_OFFLINE_TIMEOUT) => StartupDisposition::ProbeThenExitOfflineExpired,
        _ => StartupDisposition::Normal,
    }
}

/// Offline-timeout watchdog anchored on `last_successful_contact_at` falling
/// back to `first_started_at`. Neither value is ever reset by a restart.
#[derive(Clone, Debug)]
pub struct OfflineWatchdog {
    limit_seconds: Option<u64>,
}

impl OfflineWatchdog {
    /// `None` disables the watchdog (`--offline-exit-after-days 0`).
    pub fn new(limit_seconds: Option<u64>) -> Self {
        Self { limit_seconds }
    }

    pub fn limit_seconds(&self) -> Option<u64> {
        self.limit_seconds
    }

    /// Evaluate the persisted anchor at `now`. Returns a stop only when the
    /// watchdog is enabled and the anchor age reached the limit.
    pub fn check(&self, state: &StateStore, now: DateTime<Utc>) -> Option<LifecycleStop> {
        let limit = self.limit_seconds?;
        let anchor_text = state
            .data
            .last_successful_contact_at
            .clone()
            .or_else(|| state.data.first_started_at.clone())?;
        let anchor = DateTime::parse_from_rfc3339(&anchor_text).ok()?;
        let elapsed = now.signed_duration_since(anchor).num_seconds();
        if elapsed >= limit as i64 {
            Some(LifecycleStop::OfflineExpired {
                anchor: anchor_text,
                exceeded_seconds: elapsed,
            })
        } else {
            None
        }
    }
}

/// Node-level revocation guard. Only an `InstallationRevoked` HTTP failure
/// (401, or a node-level 403 code) triggers self-stop; a single-assignment
/// `403 stale_lease` / `assignment_owner` / `artifact_lineage` is fenced work,
/// never node revocation (risk R2).
#[derive(Clone, Debug, Default)]
pub struct RevocationGuard;

impl RevocationGuard {
    pub fn new() -> Self {
        Self
    }

    /// Classify one client failure into a revocation stop or `None`.
    pub fn observe(&self, kind: &AuthFailureKind) -> Option<LifecycleStop> {
        match kind {
            AuthFailureKind::InstallationRevoked { code } => Some(LifecycleStop::Revoked {
                code: code.clone(),
            }),
            AuthFailureKind::AssignmentFenced { .. } | AuthFailureKind::Other => None,
        }
    }

    /// Atomically erase the persisted bearer token and record
    /// `decommissioned_reason = "revoked_by_coordinator"` in the state store.
    pub fn apply_revoked_stop(state: &mut StateStore, identity: &mut Identity) -> Result<()> {
        identity.clear_token()?;
        state.mark_decommissioned(DECOMMISSIONED_REVOKED)?;
        Ok(())
    }

    /// Apply an offline-timeout stop: persist the reason, then return 75.
    pub fn apply_offline_stop(state: &mut StateStore) -> Result<()> {
        state.mark_decommissioned(DECOMMISSIONED_OFFLINE_TIMEOUT)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::atomic_json;
    use serde_json::{json, Value};
    use std::path::PathBuf;

    fn state_dir() -> (tempfile::TempDir, PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
        let canonical = std::fs::canonicalize(directory.path()).unwrap();
        (directory, canonical)
    }

    fn write_state(dir: &std::path::Path, value: Value) {
        atomic_json(&dir.join("node-state.json"), &value).unwrap();
    }

    #[test]
    fn exit_codes_match_the_supervisor_contract() {
        assert_eq!(EXIT_OK, 0);
        assert_eq!(EXIT_ERROR, 1);
        assert_eq!(EXIT_OFFLINE_EXPIRED, 75);
        assert_eq!(EXIT_REVOKED, 78);
        assert_eq!(
            LifecycleStop::OfflineExpired {
                anchor: String::new(),
                exceeded_seconds: 0
            }
            .exit_code(),
            75
        );
        assert_eq!(LifecycleStop::Revoked { code: None }.exit_code(), 78);
    }

    #[test]
    fn persisted_anchor_survives_restart_and_never_resets() {
        let (_holder, dir) = state_dir();
        let old = (Utc::now() - chrono::Duration::days(10)).to_rfc3339();
        write_state(
            &dir,
            json!({
                "version": 1,
                "assignments": {},
                "completions": {},
                "outbox": [],
                "deliveries": [],
                "last_assignment_id": null,
                "active_assignment_id": null,
                "heartbeat_at": null,
                "first_started_at": old,
                "last_successful_contact_at": old
            }),
        );
        let store = StateStore::open(&dir).unwrap();
        // Opening does not reset either timestamp.
        assert_eq!(store.data.first_started_at.as_deref(), Some(old.as_str()));
        assert_eq!(
            store.data.last_successful_contact_at.as_deref(),
            Some(old.as_str())
        );
        // A 7-day watchdog is already exceeded.
        let watchdog = OfflineWatchdog::new(Some(7 * 86_400));
        let stop = watchdog.check(&store, Utc::now()).unwrap();
        assert!(matches!(stop, LifecycleStop::OfflineExpired { .. }));
        assert_eq!(stop.exit_code(), EXIT_OFFLINE_EXPIRED);
        drop(store);

        // Simulate an external restart: the anchor is read back identically.
        let reopened = StateStore::open(&dir).unwrap();
        assert_eq!(
            reopened.data.last_successful_contact_at.as_deref(),
            Some(old.as_str())
        );
        assert!(watchdog.check(&reopened, Utc::now()).is_some());
    }

    #[test]
    fn offline_anchor_falls_back_to_first_started_at_when_no_contact_yet() {
        let (_holder, dir) = state_dir();
        let old = (Utc::now() - chrono::Duration::days(8)).to_rfc3339();
        write_state(
            &dir,
            json!({
                "version": 1,
                "assignments": {},
                "completions": {},
                "outbox": [],
                "deliveries": [],
                "last_assignment_id": null,
                "active_assignment_id": null,
                "heartbeat_at": null,
                "first_started_at": old
            }),
        );
        let store = StateStore::open(&dir).unwrap();
        // New state files now persist first_started_at; no contact marker yet.
        assert_eq!(store.data.first_started_at.as_deref(), Some(old.as_str()));
        assert!(store.data.last_successful_contact_at.is_none());
        let watchdog = OfflineWatchdog::new(Some(7 * 86_400));
        let stop = watchdog.check(&store, Utc::now()).unwrap();
        match stop {
            LifecycleStop::OfflineExpired { anchor, .. } => assert_eq!(anchor, old),
            other => panic!("unexpected stop {other:?}"),
        }
    }

    #[test]
    fn first_started_at_is_initialized_once_and_contact_refreshes() {
        let (_holder, dir) = state_dir();
        // Fresh state directory: first_started_at is written on first open.
        let store = StateStore::open(&dir).unwrap();
        let first = store.data.first_started_at.clone().expect("first_started_at");
        assert!(store.data.last_successful_contact_at.is_none());
        // A nil limit disables the watchdog.
        let disabled = OfflineWatchdog::new(None);
        assert!(disabled.check(&store, Utc::now() + chrono::Duration::days(9999)).is_none());
        drop(store);
        let mut reopened = StateStore::open(&dir).unwrap();
        assert_eq!(reopened.data.first_started_at.as_deref(), Some(first.as_str()));
        // A successful contact refreshes only last_successful_contact_at.
        let contact = Utc::now();
        reopened.record_successful_contact(contact).unwrap();
        assert_eq!(
            reopened.data.last_successful_contact_at.as_deref(),
            Some(contact.to_rfc3339().as_str())
        );
        assert_eq!(reopened.data.first_started_at.as_deref(), Some(first.as_str()));
        let watchdog = OfflineWatchdog::new(Some(7 * 86_400));
        assert!(watchdog.check(&reopened, contact + chrono::Duration::hours(1)).is_none());
        assert!(watchdog
            .check(&reopened, contact + chrono::Duration::days(8))
            .is_some());
    }

    #[test]
    fn only_node_level_revocation_triggers_self_stop_not_stale_lease() {
        let guard = RevocationGuard::new();
        for code in ["heartbeat_inactive", "node_revoked", "unauthorized"] {
            let stop = guard
                .observe(&AuthFailureKind::InstallationRevoked {
                    code: Some(code.to_owned()),
                })
                .expect("node-level revocation must stop the node");
            assert_eq!(stop.exit_code(), EXIT_REVOKED);
        }
        // 401 without a code still revokes.
        assert!(guard
            .observe(&AuthFailureKind::InstallationRevoked { code: None })
            .is_some());
        // Single-assignment fencing is NOT revocation.
        for code in ["stale_lease", "assignment_owner", "artifact_lineage"] {
            assert!(
                guard
                    .observe(&AuthFailureKind::AssignmentFenced {
                        code: Some(code.to_owned())
                    })
                    .is_none(),
                "{code} must never kill the node"
            );
        }
        assert!(guard.observe(&AuthFailureKind::Other).is_none());
    }

    #[test]
    fn revoked_stop_erases_the_token_and_persists_the_reason() {
        let (_holder, dir) = state_dir();
        let mut identity = Identity::open(&dir).unwrap();
        identity.set_token("owned-lifecycle-token-value").unwrap();
        let mut state = StateStore::open(&dir).unwrap();
        RevocationGuard::apply_revoked_stop(&mut state, &mut identity).unwrap();
        assert!(identity.token().is_err(), "token must be erased");
        assert_eq!(
            state.data.decommissioned_reason.as_deref(),
            Some(DECOMMISSIONED_REVOKED)
        );
        assert!(state.data.decommissioned_at.is_some());
        // The persisted identity file no longer carries a token.
        let raw: Value =
            serde_json::from_slice(&std::fs::read(dir.join("identity.json")).unwrap()).unwrap();
        assert!(raw.get("token").is_none_or(Value::is_null));
        // A fresh Identity::open sees no token.
        assert!(Identity::open(&dir).unwrap().token().is_err());
        assert_eq!(
            state_dir_perm(&dir.join("node-state.json")),
            0o600,
            "state file stays private"
        );
    }

    fn state_dir_perm(path: &std::path::Path) -> u32 {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::symlink_metadata(path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        }
        #[cfg(not(unix))]
        {
            0o600
        }
    }

    #[test]
    fn startup_refuses_a_revoked_node_without_a_new_enrollment_code() {
        let (_holder, dir) = state_dir();
        let mut state = StateStore::open(&dir).unwrap();
        state.mark_decommissioned(DECOMMISSIONED_REVOKED).unwrap();
        assert_eq!(
            startup_disposition(&state, false),
            StartupDisposition::RefuseRevoked
        );
        // A new explicit enrollment code is the only revival path.
        assert_eq!(
            startup_disposition(&state, true),
            StartupDisposition::Normal
        );
        drop(state);
        let reopened = StateStore::open(&dir).unwrap();
        assert_eq!(
            startup_disposition(&reopened, false),
            StartupDisposition::RefuseRevoked
        );
    }

    #[test]
    fn startup_probes_once_after_an_offline_timeout_but_normal_is_normal() {
        let (_holder, dir) = state_dir();
        let mut state = StateStore::open(&dir).unwrap();
        assert_eq!(startup_disposition(&state, false), StartupDisposition::Normal);
        state.mark_decommissioned(DECOMMISSIONED_OFFLINE_TIMEOUT).unwrap();
        assert_eq!(
            startup_disposition(&state, false),
            StartupDisposition::ProbeThenExitOfflineExpired
        );
        // A fresh successful contact clears the offline marker.
        state.record_successful_contact(Utc::now()).unwrap();
        assert!(state.data.decommissioned_reason.is_none());
        assert_eq!(startup_disposition(&state, false), StartupDisposition::Normal);
    }

    #[test]
    fn legacy_state_without_lifecycle_fields_still_reads() {
        let (_holder, dir) = state_dir();
        write_state(
            &dir,
            json!({
                "version": 1,
                "assignments": {},
                "completions": {},
                "outbox": [],
                "deliveries": [],
                "last_assignment_id": null,
                "active_assignment_id": null,
                "heartbeat_at": null
            }),
        );
        let store = StateStore::open(&dir).unwrap();
        assert!(store.data.decommissioned_reason.is_none());
        assert_eq!(
            startup_disposition(&store, false),
            StartupDisposition::Normal
        );
    }
}
