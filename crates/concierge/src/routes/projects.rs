use crate::api::*;
use axum::extract::State as AppState;
use axum::http::StatusCode;
use axum::Json;
use rusqlite::params;
use serde_json::{json, Value};

pub(crate) async fn projects(AppState(state): AppState<Arc<State>>) -> ApiResult<Json<Value>> {
    let projects = state.lock()?.list("projects")?;
    Ok(Json(json!({"projects":projects})))
}
pub(crate) async fn create_project(
    AppState(state): AppState<Arc<State>>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let name = required(&body, "name", 200)?;
    let root = required(&body, "root", 4096)?;
    let mode = body["mode"].as_str().unwrap_or("read_only");
    if !matches!(mode, "read_only" | "read_write") {
        return Err(ApiError::bad("mode must be read_only or read_write"));
    }
    let canonical = std::fs::canonicalize(root).map_err(|_| {
        ApiError::bad("Project must be an existing directory accessible to this coordinator")
    })?;
    if !canonical.is_dir() {
        return Err(ApiError::bad("Project root must be a directory"));
    }
    let id = id("project");
    let probe_root = canonical.clone();
    let p = tokio::task::spawn_blocking(move || project_probe(&probe_root))
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "probe_interrupted",
                "Project probe did not complete",
            )
        })??;
    let time = now();
    let mut store = state.lock()?;
    let tx = store
        .conn_mut()
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES(?1,?2,?3,?4,1,?5,?6)",params![id,name,canonical.to_string_lossy(),mode,time,serde_json::to_string(&p).unwrap()])?;
    store::audit_tx(
        &tx,
        None,
        "client",
        "project.probed",
        &json!({"project_id":id,"mode":mode,"source":"controller_read_only_probe"}),
    )?;
    let project = tx.query_row(
        "SELECT * FROM projects WHERE id=?1",
        [&id],
        store::row_value,
    )?;
    tx.commit()?;
    Ok(Json(json!({"project":project})))
}
pub(crate) const PROJECT_GIT_STDOUT_LIMIT: usize = 16 * 1024;
pub(crate) const PROJECT_GIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Run only fixed, repository-local Git inspection commands. In particular,
/// never copy stderr into an inventory: Git diagnostics can echo remote URLs.
pub(crate) fn project_git(root: &Path, args: &[&str]) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let isolated_home = root.join(".git/.loom-probe-empty-home");
    let mut command = Command::new("git");
    // Never derive extra configuration or credentials from this directory.
    command
        .env("HOME", &isolated_home)
        .env("USERPROFILE", &isolated_home)
        .env("XDG_CONFIG_HOME", &isolated_home)
        // Discovered repository config supplies revision/remote/change facts;
        // global/system/credential configuration and hook execution do not.
        .args([
            "-c",
            "protocol.file.allow=never",
            "-c",
            "protocol.ext.allow=never",
            "-c",
            if cfg!(windows) {
                "core.hooksPath=NUL"
            } else {
                "core.hooksPath=/dev/null"
            },
            "-c",
            "core.fsmonitor=",
            // Fsmonitor is a separate external helper config, not a .git hook.
            "-c",
            "credential.helper=",
        ])
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env_clear()
        .env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| {
                if cfg!(windows) {
                    "C:\\Windows\\System32".into()
                } else {
                    "/usr/bin:/bin:/usr/sbin:/sbin:/usr/local/bin:/opt/homebrew/bin".into()
                }
            }),
        )
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ASKPASS", if cfg!(windows) { "echo" } else { "false" })
        .env("SSH_ASKPASS", if cfg!(windows) { "echo" } else { "false" })
        .env(
            "GIT_SSH_COMMAND",
            if cfg!(windows) {
                "C:\\Windows\\System32\\cmd.exe /c exit 1"
            } else {
                "/bin/false"
            },
        )
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_DIR", root.join(".git"))
        .env("GIT_WORK_TREE", root)
        .env("LANG", "C")
        .env("LC_ALL", "C");
    #[cfg(windows)]
    if let Some(system_root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", system_root);
    }

    let mut child = command.spawn().ok()?;
    let mut stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
    };
    let overflow = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader_overflow = overflow.clone();
    let stdout_reader = std::thread::spawn(move || {
        let mut captured = Vec::new();
        let mut buffer = [0_u8; 4096];
        loop {
            match stdout.read(&mut buffer) {
                Ok(0) => return Some(captured),
                Ok(count) => {
                    if captured.len() + count > PROJECT_GIT_STDOUT_LIMIT {
                        reader_overflow.store(true, std::sync::atomic::Ordering::Relaxed);
                    } else if !reader_overflow.load(std::sync::atomic::Ordering::Relaxed) {
                        captured.extend_from_slice(&buffer[..count]);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
    });
    let deadline = Instant::now() + PROJECT_GIT_TIMEOUT;
    loop {
        let timed_out = Instant::now() >= deadline;
        let overflowed = overflow.load(std::sync::atomic::Ordering::Relaxed);
        if timed_out || overflowed {
            let _ = child.kill();
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() && !timed_out && !overflowed => {
                return stdout_reader
                    .join()
                    .ok()
                    .flatten()
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .map(|value| value.trim().to_owned());
            }
            Ok(Some(_)) => {
                let _ = stdout_reader.join();
                return None;
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_reader.join();
                return None;
            }
            Ok(None) if timed_out || overflowed => {
                let _ = child.wait();
                let _ = stdout_reader.join();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(2)),
        }
    }
}

/// Convert a raw configured remote into public metadata. It never performs I/O,
/// resolves credentials, or returns rejected input. Query and fragment are
/// always discarded before validation; an unrecognized value becomes unknown.
pub(crate) fn public_remote(raw: &str) -> Option<String> {
    // 512-byte path + bounded scheme/authority; cap the whole input as well so
    // arbitrarily long discarded suffixes are not treated as public metadata.
    if raw.is_empty() || raw.len() > 1536 || !raw.is_ascii() {
        return None;
    }
    if raw.contains(char::is_whitespace) || raw.ends_with(['?', '#']) {
        return None;
    }
    let separator = raw.find(['?', '#']);
    if let Some(separator) = separator {
        let discarded = &raw[separator + 1..];
        // Do not attempt to classify credentials/token spellings. Anything
        // outside a plain printable suffix is unsupported and fully redacted.
        if discarded.is_empty() || discarded.bytes().any(|byte| !(0x20..=0x7e).contains(&byte)) {
            return None;
        }
    }
    let without_secrets = separator.map_or(raw, |index| &raw[..index]);
    if let Some(rest) = without_secrets.strip_prefix("git@") {
        let separator = rest.find(':')?;
        if separator == 0 || rest[..separator].contains(['@', ':', '/']) {
            return None;
        }
        let host = public_host(&rest[..separator])?;
        let path = rest[separator + 1..]
            .strip_prefix('/')
            .unwrap_or(&rest[separator + 1..]);
        return Some(format!("ssh://git@{host}/{}", safe_remote_path(path)?));
    }

    let (scheme, remainder) = without_secrets.split_once("://")?;
    let scheme = match scheme {
        "http" | "https" | "ssh" | "git" => scheme,
        _ => return None,
    };
    if remainder.is_empty() || remainder.starts_with('/') {
        return None;
    }
    let authority_end = remainder.find('/').unwrap_or(remainder.len());
    let authority = &remainder[..authority_end];
    let raw_path = &remainder[authority_end..];
    if authority.is_empty() || authority.contains('@') && scheme == "git" {
        return None;
    }
    let userinfo = authority.rsplit_once('@').map(|(user, _)| user);
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let ssh_user = match scheme {
        "http" | "https" => None, // Deliberately discard all HTTP userinfo.
        "ssh" => match userinfo {
            None | Some("git") => Some("git"),
            _ => return None,
        },
        _ => None,
    };
    if userinfo.is_some() && scheme == "git" {
        return None;
    }
    let (host, port) = public_authority(host_port, scheme == "ssh")?;
    let path = safe_remote_path(raw_path.strip_prefix('/').unwrap_or_default())?;
    let user = ssh_user.map_or("", |_| "git@");
    let port = port.map_or_else(String::new, |value| format!(":{value}"));
    Some(format!("{scheme}://{user}{host}{port}/{path}"))
}

pub(crate) fn public_host(host: &str) -> Option<String> {
    if host.is_empty()
        || host.len() > 253
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || host.starts_with('[')
        || host.ends_with(']')
        || !host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
    {
        return None;
    }
    (!host.split(['.', '-', '_']).any(str::is_empty)).then(|| host.to_ascii_lowercase())
}

pub(crate) fn public_authority(authority: &str, allow_port: bool) -> Option<(String, Option<u16>)> {
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) if !port.contains(':') => (
            host,
            allow_port
                .then(|| port.parse::<u16>().ok())
                .flatten()
                .filter(|port| *port > 0),
        ),
        Some(_) => return None,
        None => (authority, None),
    };
    if authority.contains(':') && port.is_none() {
        return None;
    }
    Some((public_host(host)?, port))
}

pub(crate) fn safe_remote_path(path: &str) -> Option<&str> {
    if path.is_empty() {
        return Some(path);
    }
    if path.len() > 512 {
        return None;
    }
    if !path.is_ascii()
        || path.bytes().any(|byte| !(0x21..=0x7e).contains(&byte))
        || path.contains("..")
        || path.contains("/./")
        || path.contains("//")
        || path.starts_with("./")
        || path.ends_with("/.")
        || path.starts_with('/')
        || path.ends_with('/')
    {
        return None;
    }
    for component in path.split('/') {
        if component.is_empty()
            || component == "."
            || component.starts_with('-')
            || !component.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'+')
            })
        {
            return None;
        }
    }
    Some(path)
}

#[cfg(test)]
pub(crate) static TEST_PROJECT_PROBE_GATE: std::sync::OnceLock<
    Arc<(std::sync::Barrier, std::sync::Barrier)>,
> = std::sync::OnceLock::new();
pub(crate) fn project_probe(root: &Path) -> Result<Value> {
    #[cfg(test)]
    if root.ends_with("probe-concurrency") {
        if let Some(gate) = TEST_PROJECT_PROBE_GATE.get() {
            gate.0.wait();
            gate.1.wait();
        }
    }
    let git = root.join(".git").exists();
    let run = |args: &[&str]| project_git(root, args);
    let revision = if git {
        run(&["rev-parse", "HEAD"]).filter(|revision| {
            matches!(revision.len(), 40 | 64)
                && revision.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
    } else {
        None
    };
    let dirty = if git {
        run(&["status", "--porcelain"]).map(|s| !s.is_empty())
    } else {
        None
    };
    let raw_remote = if git {
        run(&["--no-optional-locks", "remote", "get-url", "origin"])
    } else {
        None
    };
    let canonical_remote = raw_remote.as_deref().and_then(public_remote);
    let remote_redacted = raw_remote.is_some() && canonical_remote.is_none();
    let canonical_remote_status = canonical_remote
        .as_ref()
        .map(|_| "public")
        .or(remote_redacted.then_some("unsupported_or_redacted"));
    Ok(json!({
        "form": if git { "working_tree" } else { "documents" },
        "project_kind": "project",
        "canonical_remote": canonical_remote,
        "canonical_remote_status": canonical_remote_status,
        "redacted_remote": remote_redacted,
        "needs_review": remote_redacted,
        "revision": revision,
        "dirty": dirty,
        "git_available": git,
        "location_kind": "local_working_tree",
        "credential_location": null,
        "credential_available": "unknown",
        "credential_lookup_performed": false,
        "source": "controller_probe",
        "probed_at": now(),
        "pending": "No implicit Clone, credentials or access grant created."
    }))
}
pub(crate) async fn create_credential_action(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let mut store = state.lock()?;
    Ok(Json(crate::credential_ref::create(&mut store, &id, &body)?))
}
pub(crate) async fn probe_project(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    let before = {
        state
            .lock()?
            .get("projects", &id)?
            .ok_or_else(|| ApiError::bad("project not found"))?
    };
    let root = before["root"]
        .as_str()
        .ok_or_else(|| ApiError::bad("Stored project root is invalid"))?
        .to_owned();
    // A project adopted from a remote host's discovered workspaces stores the
    // target host's canonical path. The coordinator's own filesystem cannot
    // probe it, and running local `git` here would fabricate facts about the
    // wrong machine, so refuse explicitly instead.
    if before["origin_node_id"].as_str().is_some_and(|origin| !origin.is_empty()) {
        return Err(ApiError::conflict(
            "remote_host_probe_unsupported",
            "This project was adopted from a host-discovered workspace; the coordinator cannot probe the remote host's local path. It is observed through the node's heartbeats instead.",
        ));
    }
    let p = tokio::task::spawn_blocking(move || project_probe(Path::new(&root)))
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "probe_interrupted",
                "Project probe did not complete",
            )
        })??;
    let mut store = state.lock()?;
    let current = store
        .get("projects", &id)?
        .ok_or_else(|| ApiError::bad("project not found"))?;
    if current != before {
        return Err(ApiError::conflict(
            "project_changed_during_probe",
            "Project changed during the independent read-only probe; retry against its current state",
        ));
    }
    let tx = store
        .conn_mut()
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute(
        "UPDATE projects SET inventory=?1,version=version+1 WHERE id=?2",
        params![serde_json::to_string(&p).unwrap(), id],
    )?;
    let project = tx.query_row(
        "SELECT * FROM projects WHERE id=?1",
        [&id],
        store::row_value,
    )?;
    store::audit_tx(
        &tx,
        None,
        "client",
        "project.probed",
        &json!({"project_id":id,"source":"controller_read_only_probe"}),
    )?;
    tx.commit()?;
    Ok(Json(json!({"project":project,"read_only_probe":true})))
}
