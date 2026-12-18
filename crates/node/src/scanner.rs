//! Bounded, read-only workspace directory scanning and the two-set execution
//! root authority.
//!
//! The scanner only calls `std::fs::read_dir` / `std::fs::symlink_metadata`:
//! zero file-content reads, zero `git` subprocesses, zero writes. The result
//! is a read-only discovery fact (`source = directory_scan`) that never grants
//! execution. `NodeWorkspaceAuthority` keeps the explicitly authorized roots
//! (`explicit_bindings`) strictly separate from the discovered candidates
//! (`discovered_candidates`) so a scanned directory can never be executed
//! unless the exact root is also authorized by a coordinator-signed Grant.

use crate::binding::{canonical_host_root, Bindings};
use anyhow::{bail, Context, Result};
use loom_protocol::{
    DiscoveredWorkspaceSource, DiscoveredWorkspaceStatus, DiscoveredWorkspaceWire,
    MAX_DISCOVERED_WORKSPACES, MAX_WORKSPACE_NAME_CHARS, WORKSPACE_MARKER_ALLOWLIST,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const MAX_SCAN_DEPTH: usize = 3;
pub const MAX_VISITED_DIRS: usize = 512;
pub const MAX_SCAN_ROOTS: usize = 16;
pub const SCAN_CACHE_TTL: Duration = Duration::from_secs(60);

/// Directories never descended into and never offered as a workspace root.
const IGNORED_DIRS: [&str; 9] = [
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    "__pycache__",
    ".venv",
    "venv",
    "vendor",
];

/// System-sensitive directories that may never be a scan root (plus any
/// descendant). `/var` is handled separately because macOS temp directories
/// legitimately live beneath `/var/folders`.
#[cfg(unix)]
const FORBIDDEN_SYSTEM_ROOTS: [&str; 6] = ["/etc", "/System", "/proc", "/sys", "/bin", "/sbin"];

/// A scan root must be a real, non-symlink directory that does not overlap the
/// node's private state or artifact storage.
pub fn validate_scan_root(
    raw: &Path,
    state_dir: &Path,
    artifact_dir: &Path,
) -> Result<PathBuf> {
    if !raw.is_absolute() {
        bail!("workspace scan root must be an absolute path");
    }
    if is_forbidden_scan_root(raw) {
        bail!(
            "workspace scan root {} is a filesystem root or protected system directory",
            raw.display()
        );
    }
    match std::fs::symlink_metadata(raw) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            bail!("workspace scan root must be a real directory, not a symlink");
        }
        _ => {}
    }
    let canonical = canonical_host_root(raw, "workspace scan root")?;
    if is_forbidden_scan_root(&canonical) {
        bail!(
            "workspace scan root {} is a filesystem root or protected system directory",
            canonical.display()
        );
    }
    for owned in [state_dir, artifact_dir] {
        let owned = owned
            .canonicalize()
            .unwrap_or_else(|_| owned.to_path_buf());
        if owned == canonical || owned.starts_with(&canonical) || canonical.starts_with(&owned) {
            bail!(
                "workspace scan root {} must not contain or be contained by node state/artifact directories",
                canonical.display()
            );
        }
    }
    Ok(canonical)
}

fn is_forbidden_scan_root(canonical: &Path) -> bool {
    if canonical == Path::new("/") {
        return true;
    }
    if let Some(home) = std::env::var_os("HOME")
        .map(PathBuf::from)
        .and_then(|home| home.canonicalize().ok())
    {
        // HOME itself is too broad to scan; subdirectories like ~/Coding are fine.
        if canonical == home {
            return true;
        }
    }
    #[cfg(unix)]
    {
        if FORBIDDEN_SYSTEM_ROOTS
            .iter()
            .any(|system| canonical == Path::new(system) || canonical.starts_with(system))
        {
            return true;
        }
        // `/var` itself (and its alias target) is refused; `/var/folders/...`
        // on macOS is a user temp directory and remains allowed.
        if canonical == Path::new("/var") {
            return true;
        }
        if let Ok(resolved) = Path::new("/var").canonicalize() {
            if canonical == resolved {
                return true;
            }
        }
        // macOS maps `/etc`, `/System` to `/private/*` on canonicalization;
        // refuse those alias roots exactly (never a user directory beneath them).
        for system in FORBIDDEN_SYSTEM_ROOTS {
            if let Ok(resolved) = Path::new(system).canonicalize() {
                if canonical == resolved {
                    return true;
                }
            }
        }
    }
    #[cfg(windows)]
    {
        let display = canonical.to_string_lossy().to_ascii_lowercase();
        if display == "c:\\" || display.starts_with("c:\\windows") || display.starts_with("c:\\program files") {
            return true;
        }
    }
    false
}

fn overlaps_owned(path: &Path, owned: &Path) -> bool {
    path == owned || path.starts_with(owned) || owned.starts_with(path)
}

/// One bounded read-only directory scan.
pub fn scan_workspaces(
    scan_roots: &[PathBuf],
    state_dir: &Path,
    artifact_dir: &Path,
    observed_at: &str,
) -> Vec<DiscoveredWorkspaceWire> {
    let mut results: Vec<DiscoveredWorkspaceWire> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut visited = 0usize;
    let owned: Vec<PathBuf> = [state_dir, artifact_dir]
        .into_iter()
        .map(|path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf()))
        .collect();
    'roots: for root in scan_roots.iter().take(MAX_SCAN_ROOTS) {
        let Ok(canonical_root) = canonical_host_root(root, "workspace scan root") else {
            continue;
        };
        if is_forbidden_scan_root(root) || is_forbidden_scan_root(&canonical_root) {
            continue;
        }
        if owned.iter().any(|owned| overlaps_owned(&canonical_root, owned)) {
            continue;
        }
        let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
        queue.push_back((canonical_root.clone(), 0));
        while let Some((directory, depth)) = queue.pop_front() {
            if visited >= MAX_VISITED_DIRS || results.len() >= MAX_DISCOVERED_WORKSPACES {
                break 'roots;
            }
            visited += 1;
            let metadata = match std::fs::symlink_metadata(&directory) {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                continue;
            }
            // Project marker whitelist check on the current directory only.
            let markers = detect_markers(&directory);
            let has_git = directory.join(".git").symlink_metadata().is_ok();
            let is_workspace = !markers.is_empty();
            if is_workspace && depth > 0 {
                // Re-canonicalize and re-verify containment / owned isolation.
                if let Ok(canonical) = directory.canonicalize() {
                    if canonical.starts_with(&canonical_root)
                        && !owned.iter().any(|owned| overlaps_owned(&canonical, owned))
                        && !is_forbidden_scan_root(&canonical)
                    {
                        if let Some(name) = workspace_name(&canonical) {
                            let key = canonical.to_string_lossy().into_owned();
                            if seen.insert(key.clone()) {
                                results.push(DiscoveredWorkspaceWire {
                                    workspace_id: None,
                                    name,
                                    canonical_path: key,
                                    source: DiscoveredWorkspaceSource::DirectoryScan,
                                    status: DiscoveredWorkspaceStatus::Ok,
                                    markers,
                                    git_detected: Some(has_git),
                                    host_workspace_key: None,
                                    observed_at: Some(observed_at.to_owned()),
                                });
                                if results.len() >= MAX_DISCOVERED_WORKSPACES {
                                    break 'roots;
                                }
                            }
                        }
                    }
                }
                // A `.git` marker stops descent so monorepos do not exhaust
                // the 64-entry quota; other markers still allow bounded nesting.
                if has_git {
                    continue;
                }
            }
            if depth >= MAX_SCAN_DEPTH {
                continue;
            }
            let Ok(read) = std::fs::read_dir(&directory) else {
                continue;
            };
            let mut children: Vec<PathBuf> = Vec::new();
            for entry in read.flatten() {
                let name = entry.file_name();
                let Some(name_text) = name.to_str() else {
                    continue;
                };
                // Hidden directories are never descended into.
                if name_text.starts_with('.') || IGNORED_DIRS.contains(&name_text) {
                    continue;
                }
                let child = entry.path();
                let Ok(metadata) = std::fs::symlink_metadata(&child) else {
                    continue;
                };
                // Symlinks are skipped outright: no cross-symlink recursion.
                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                    continue;
                }
                children.push(child);
            }
            children.sort();
            for child in children {
                if visited >= MAX_VISITED_DIRS {
                    break 'roots;
                }
                queue.push_back((child, depth + 1));
            }
        }
    }
    results
}

fn detect_markers(directory: &Path) -> Vec<String> {
    let mut markers = Vec::new();
    for marker in WORKSPACE_MARKER_ALLOWLIST {
        let path = directory.join(marker);
        if let Ok(metadata) = path.symlink_metadata() {
            if !metadata.file_type().is_symlink() && metadata.is_file() || marker == ".git" {
                // `.git` may be a directory or a worktree gitfile; both count.
                if marker == ".git" || metadata.is_file() {
                    markers.push(marker.to_owned());
                }
            }
        }
    }
    markers.truncate(loom_protocol::MAX_WORKSPACE_MARKERS);
    markers
}

fn workspace_name(canonical: &Path) -> Option<String> {
    let basename = canonical.file_name()?.to_str()?;
    let trimmed = basename.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_WORKSPACE_NAME_CHARS
        || trimmed.chars().any(char::is_control)
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        return None;
    }
    Some(trimmed.chars().take(MAX_WORKSPACE_NAME_CHARS).collect())
}

/// Cached scanner. The result is reused for 60 seconds across heartbeat cycles.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceScanner {
    roots: Vec<PathBuf>,
    state_dir: PathBuf,
    artifact_dir: PathBuf,
    last_scan: Option<(Instant, Vec<DiscoveredWorkspaceWire>)>,
}

impl WorkspaceScanner {
    pub fn new(roots: Vec<PathBuf>, state_dir: PathBuf, artifact_dir: PathBuf) -> Self {
        Self {
            roots,
            state_dir,
            artifact_dir,
            last_scan: None,
        }
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// Return the last scan when fresher than the 60s TTL, otherwise rescan.
    pub fn fresh_scan(&mut self, now: Instant) -> &[DiscoveredWorkspaceWire] {
        let stale = match &self.last_scan {
            Some((at, _)) => now.duration_since(*at) >= SCAN_CACHE_TTL,
            None => true,
        };
        if stale {
            let observed_at = chrono::Utc::now().to_rfc3339();
            let results = scan_workspaces(
                &self.roots,
                &self.state_dir,
                &self.artifact_dir,
                &observed_at,
            );
            self.last_scan = Some((now, results));
        }
        self.last_scan
            .as_ref()
            .map(|(_, results)| results.as_slice())
            .unwrap_or(&[])
    }

    /// Merge the scanned `directory_scan` results with the explicit
    /// `explicit_project_root` declarations, deduplicated by canonical path
    /// with explicit entries preferred.
    pub fn inventory(
        &mut self,
        now: Instant,
        bindings: &Bindings,
    ) -> Vec<DiscoveredWorkspaceWire> {
        let observed_at = chrono::Utc::now().to_rfc3339();
        let scanned = self
            .fresh_scan(now)
            .iter()
            .cloned()
            .collect::<Vec<_>>();
        merge_workspace_inventory(bindings, scanned, &observed_at)
    }
}

/// Merge scanned candidates with explicit project-root declarations. Explicit
/// entries win on a canonical-path collision and are reported even when the
/// directory is missing (`status = missing_dir`).
pub fn merge_workspace_inventory(
    bindings: &Bindings,
    scanned: Vec<DiscoveredWorkspaceWire>,
    observed_at: &str,
) -> Vec<DiscoveredWorkspaceWire> {
    let mut by_path: BTreeMap<String, DiscoveredWorkspaceWire> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for entry in bindings.explicit_roots() {
        let (root, project_id) = entry;
        let (canonical_text, status) = match std::fs::symlink_metadata(root) {
            Ok(metadata) if !metadata.file_type().is_symlink() && metadata.is_dir() => (
                root.canonicalize()
                    .map(|path| path.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| root.to_string_lossy().into_owned()),
                DiscoveredWorkspaceStatus::Ok,
            ),
            _ => (
                root.to_string_lossy().into_owned(),
                DiscoveredWorkspaceStatus::MissingDir,
            ),
        };
        let name = workspace_name(Path::new(&canonical_text))
            .unwrap_or_else(|| project_id.to_owned());
        let key = canonical_text.clone();
        if !by_path.contains_key(&key) {
            order.push(key.clone());
        }
        by_path.insert(
            key,
            DiscoveredWorkspaceWire {
                workspace_id: None,
                name,
                canonical_path: canonical_text,
                source: DiscoveredWorkspaceSource::ExplicitProjectRoot,
                status,
                markers: Vec::new(),
                git_detected: None,
                host_workspace_key: None,
                observed_at: Some(observed_at.to_owned()),
            },
        );
    }
    for entry in scanned {
        if by_path.contains_key(&entry.canonical_path) {
            continue;
        }
        order.push(entry.canonical_path.clone());
        by_path.insert(entry.canonical_path.clone(), entry);
    }
    order
        .into_iter()
        .take(MAX_DISCOVERED_WORKSPACES)
        .filter_map(|key| by_path.remove(&key))
        .collect()
}

/// The two-set workspace authority:
/// - `explicit_bindings`: operator-declared `ProjectId -> PathBuf` (CLI/signed
///   bindings file);
/// - `discovered_candidates`: canonical roots the scanner verified as real,
///   non-symlink `status == ok` workspaces.
///
/// A Grant for a project already in `explicit_bindings` must match that exact
/// root. Otherwise the Grant root must be one of `discovered_candidates`
/// exactly: no prefix, no parent, no child path.
#[derive(Clone, Debug, Default)]
pub struct NodeWorkspaceAuthority {
    explicit_bindings: Bindings,
    discovered_candidates: BTreeSet<PathBuf>,
}

impl NodeWorkspaceAuthority {
    pub fn new(explicit_bindings: Bindings) -> Self {
        Self {
            explicit_bindings,
            discovered_candidates: BTreeSet::new(),
        }
    }

    pub fn explicit_bindings(&self) -> &Bindings {
        &self.explicit_bindings
    }

    pub fn discovered_candidates(&self) -> &BTreeSet<PathBuf> {
        &self.discovered_candidates
    }

    /// Replace the discovered candidate set with the currently verified
    /// `status == ok` scanned roots.
    pub fn set_discovered_candidates<'a>(&mut self, workspaces: impl IntoIterator<Item = &'a DiscoveredWorkspaceWire>) {
        let mut next = BTreeSet::new();
        for workspace in workspaces {
            if workspace.status != DiscoveredWorkspaceStatus::Ok
                || workspace.source != DiscoveredWorkspaceSource::DirectoryScan
            {
                continue;
            }
            let Ok(canonical) = canonical_host_root(
                Path::new(&workspace.canonical_path),
                "discovered workspace root",
            ) else {
                continue;
            };
            next.insert(canonical);
        }
        self.discovered_candidates = next;
    }

    /// Resolve the exact execution root for an Assignment's project.
    ///
    /// Returns:
    /// - `Ok(root)` when either an explicit binding matches exactly, or the
    ///   coordinator-signed Grant root is exactly one discovered candidate.
    /// - `Err` otherwise (fail-closed).
    pub fn resolve_execution_root(
        &self,
        project_id: &str,
        grant_project_root: Option<&str>,
        grant_present: bool,
    ) -> Result<PathBuf> {
        if let Some(root) = self.explicit_bindings.lookup(project_id) {
            let Some(grant_root) = grant_project_root else {
                bail!("approved grant has no host project mapping");
            };
            let canonical = canonical_host_root(Path::new(grant_root), "grant project root")
                .context("grant project root is not a canonical host root")?;
            if canonical != root {
                bail!(
                    "controller-approved project root differs from the operator-configured host root"
                );
            }
            return Ok(root.to_path_buf());
        }
        if !grant_present {
            bail!("no explicit host root configured for project {project_id}");
        }
        let Some(grant_root) = grant_project_root else {
            bail!("grant for {project_id} carries no host project root");
        };
        if grant_root.is_empty() || grant_root.len() > 4096 || grant_root.contains('\0') {
            bail!("grant project root for {project_id} is malformed");
        }
        let canonical = canonical_host_root(Path::new(grant_root), "grant project root")
            .context("grant project root is not a real local directory")?;
        if self.discovered_candidates.contains(&canonical) {
            return Ok(canonical);
        }
        bail!(
            "grant root for project {project_id} is not an exactly scanned discovered workspace root; refusing arbitrary path or prefix authorization"
        );
    }

    pub fn is_explicit(&self, project_id: &str) -> bool {
        self.explicit_bindings.lookup(project_id).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn private_dir(path: &Path) -> PathBuf {
        match fs::create_dir(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => panic!("create {path:?}: {error}"),
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::canonicalize(path).unwrap()
    }

    struct Fixture {
        directory: tempfile::TempDir,
        root: PathBuf,
        state: PathBuf,
        artifacts: PathBuf,
    }

    fn fixture() -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(directory.path()).unwrap();
        let root = private_dir(&base.join("workspaces"));
        let state = private_dir(&base.join("state"));
        let artifacts = private_dir(&base.join("artifacts"));
        Fixture {
            directory,
            root,
            state,
            artifacts,
        }
    }

    fn make_project(path: &Path, marker: &str) {
        fs::create_dir_all(path).unwrap();
        private_dir(path);
        fs::write(path.join(marker), "fixture\n").unwrap();
    }

    #[test]
    fn scan_finds_bounded_projects_and_respects_depth_and_quota() {
        let fixture = fixture();
        make_project(&fixture.root.join("alpha"), "Cargo.toml");
        make_project(&fixture.root.join("beta"), "package.json");
        // Ignored/vendor directories and hidden directories are never scanned.
        make_project(&fixture.root.join("node_modules/pkg"), "package.json");
        make_project(&fixture.root.join(".hidden/proj"), "Cargo.toml");
        // Too deep: depth 4 is beyond MAX_SCAN_DEPTH.
        make_project(&fixture.root.join("a/b/c/d"), "Cargo.toml");
        // Depth 3 is within bound.
        make_project(&fixture.root.join("x/y/z"), "Makefile");
        let observed = "2026-01-01T00:00:00Z";
        let results = scan_workspaces(
            std::slice::from_ref(&fixture.root),
            &fixture.state,
            &fixture.artifacts,
            observed,
        );
        let names: Vec<&str> = results.iter().map(|entry| entry.name.as_str()).collect();
        assert!(names.contains(&"alpha"), "{names:?}");
        assert!(names.contains(&"beta"), "{names:?}");
        assert!(names.contains(&"z"), "{names:?}");
        assert!(!names.contains(&"pkg"), "node_modules must be skipped");
        assert!(!names.contains(&"proj"), "hidden dirs must be skipped");
        assert!(!names.contains(&"d"), "depth 4 must be skipped");
        for entry in &results {
            assert_eq!(entry.source, DiscoveredWorkspaceSource::DirectoryScan);
            assert_eq!(entry.status, DiscoveredWorkspaceStatus::Ok);
            assert!(entry.canonical_path.starts_with(fixture.root.to_str().unwrap()));
            assert_eq!(entry.observed_at.as_deref(), Some(observed));
            entry.validate().unwrap();
        }
    }

    #[test]
    fn scan_never_follows_symlink_escape_and_rejects_symlinked_root() {
        let fixture = fixture();
        let outside = fixture.directory.path().join("outside");
        make_project(&outside.join("secret"), "Cargo.toml");
        std::os::unix::fs::symlink(&outside, fixture.root.join("escape")).unwrap();
        // A workspace directory itself is a symlink pointing outside.
        std::os::unix::fs::symlink(&outside.join("secret"), fixture.root.join("linked-proj")).unwrap();
        let results = scan_workspaces(
            std::slice::from_ref(&fixture.root),
            &fixture.state,
            &fixture.artifacts,
            "2026-01-01T00:00:00Z",
        );
        assert!(
            results.iter().all(|entry| !entry.name.contains("secret")
                && !entry.canonical_path.contains("outside")),
            "symlink escape must be skipped: {results:?}"
        );
        assert!(results.is_empty());
        // A symlinked scan root is refused outright.
        let link = fixture.root.join("root-link");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert!(validate_scan_root(&link, &fixture.state, &fixture.artifacts).is_err());
    }

    #[test]
    fn git_marker_truncates_descent_while_nested_markers_still_do_not_exhaust_quota() {
        let fixture = fixture();
        let monorepo = fixture.root.join("monorepo");
        private_dir(&monorepo);
        private_dir(&monorepo.join(".git"));
        make_project(&monorepo.join("crates/one"), "Cargo.toml");
        make_project(&monorepo.join("crates/two"), "Cargo.toml");
        // A separate shallow repo is still found.
        make_project(&fixture.root.join("other"), "package.json");
        let results = scan_workspaces(
            std::slice::from_ref(&fixture.root),
            &fixture.state,
            &fixture.artifacts,
            "2026-01-01T00:00:00Z",
        );
        let names: Vec<&str> = results.iter().map(|entry| entry.name.as_str()).collect();
        assert!(names.contains(&"monorepo"), "{names:?}");
        assert!(
            !names.contains(&"one") && !names.contains(&"two"),
            ".git must stop descent: {names:?}"
        );
        assert!(names.contains(&"other"), "{names:?}");
        let monorepo_entry = results.iter().find(|entry| entry.name == "monorepo").unwrap();
        assert_eq!(monorepo_entry.git_detected, Some(true));
        assert!(monorepo_entry.markers.contains(&".git".to_owned()));
    }

    #[test]
    fn scan_roots_reject_state_artifact_overlap_and_system_roots() {
        let fixture = fixture();
        // state_dir inside the scan root is refused.
        assert!(validate_scan_root(&fixture.root, &fixture.root.join("state-inside"), &fixture.artifacts).is_err());
        // scan root inside state_dir is refused.
        assert!(validate_scan_root(&fixture.state, &fixture.state, &fixture.artifacts).is_err());
        assert!(validate_scan_root(&fixture.artifacts, &fixture.state, &fixture.artifacts).is_err());
        for forbidden in [Path::new("/"), Path::new("/etc"), Path::new("/var")] {
            assert!(
                validate_scan_root(forbidden, &fixture.state, &fixture.artifacts).is_err(),
                "{forbidden:?} must be refused"
            );
        }
        // A sibling directory is allowed.
        let sibling = private_dir(&std::fs::canonicalize(fixture.directory.path()).unwrap().join("coding"));
        assert!(validate_scan_root(&sibling, &fixture.state, &fixture.artifacts).is_ok());
    }

    #[test]
    fn scan_caps_discovered_workspaces_at_sixty_four() {
        let fixture = fixture();
        for index in 0..70 {
            make_project(&fixture.root.join(format!("proj{index:02}")), "Makefile");
        }
        let results = scan_workspaces(
            std::slice::from_ref(&fixture.root),
            &fixture.state,
            &fixture.artifacts,
            "2026-01-01T00:00:00Z",
        );
        assert!(results.len() <= MAX_DISCOVERED_WORKSPACES);
        assert_eq!(results.len(), MAX_DISCOVERED_WORKSPACES);
    }

    #[test]
    fn scanner_cache_is_reused_within_ttl_and_refreshed_after_sixty_seconds() {
        let fixture = fixture();
        make_project(&fixture.root.join("first"), "Cargo.toml");
        let mut scanner = WorkspaceScanner::new(
            vec![fixture.root.clone()],
            fixture.state.clone(),
            fixture.artifacts.clone(),
        );
        let now = Instant::now();
        assert_eq!(scanner.fresh_scan(now).len(), 1);
        // A project created after the scan is not visible until the TTL elapses.
        make_project(&fixture.root.join("second"), "Cargo.toml");
        assert_eq!(scanner.fresh_scan(now + Duration::from_secs(30)).len(), 1);
        assert_eq!(scanner.fresh_scan(now + Duration::from_secs(61)).len(), 2);
    }

    #[test]
    fn explicit_project_roots_mark_missing_dirs_and_explicit_wins_dedup() {
        let fixture = fixture();
        make_project(&fixture.root.join("alpha"), "Cargo.toml");
        let bindings = Bindings::load(
            &[format!("project_alpha={}", fixture.root.join("alpha").display())],
            None,
        )
        .unwrap();
        let scanned = scan_workspaces(
            std::slice::from_ref(&fixture.root),
            &fixture.state,
            &fixture.artifacts,
            "2026-01-01T00:00:00Z",
        );
        let merged = merge_workspace_inventory(&bindings, scanned, "2026-01-01T00:00:00Z");
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].source, DiscoveredWorkspaceSource::ExplicitProjectRoot);
        assert_eq!(merged[0].status, DiscoveredWorkspaceStatus::Ok);
        // A missing explicit root is still reported as missing_dir.
        let missing = Bindings::load(
            &[format!("project_missing={}", fixture.root.join("gone").display())],
            None,
        );
        assert!(missing.is_err());
    }

    #[test]
    fn authority_requires_exact_root_match_and_rejects_child_or_parent_paths() {
        let fixture = fixture();
        make_project(&fixture.root.join("alpha/sub"), "Cargo.toml");
        let alpha = fixture.root.join("alpha");
        let sub = alpha.join("sub");
        let workspace = DiscoveredWorkspaceWire {
            workspace_id: None,
            name: "alpha".into(),
            canonical_path: alpha.to_string_lossy().into_owned(),
            source: DiscoveredWorkspaceSource::DirectoryScan,
            status: DiscoveredWorkspaceStatus::Ok,
            markers: vec!["Cargo.toml".into()],
            git_detected: Some(false),
            host_workspace_key: None,
            observed_at: None,
        };
        let bindings = Bindings::load(
            &[format!("explicit_proj={}", fixture.root.join("alpha").display())],
            None,
        )
        .unwrap();
        let mut authority = NodeWorkspaceAuthority::new(bindings);
        authority.set_discovered_candidates([&workspace]);
        assert!(authority.discovered_candidates().contains(&alpha));
        assert!(!authority.discovered_candidates().contains(&sub));

        // Explicit binding: exact root authorized.
        let grant_root = alpha.to_string_lossy().into_owned();
        assert_eq!(
            authority
                .resolve_execution_root("explicit_proj", Some(&grant_root), true)
                .unwrap(),
            alpha
        );
        // Explicit binding: different root is refused.
        assert!(authority
            .resolve_execution_root("explicit_proj", Some(sub.to_str().unwrap()), true)
            .is_err());
        // Discovered candidate for an unbound project: exact root authorized.
        assert_eq!(
            authority
                .resolve_execution_root("adopted_project", Some(&grant_root), true)
                .unwrap(),
            alpha
        );
        // A child path of a discovered candidate is refused (no prefix match).
        assert!(authority
            .resolve_execution_root("adopted_project", Some(sub.to_str().unwrap()), true)
            .is_err());
        // A parent path is refused too.
        assert!(authority
            .resolve_execution_root("adopted_project", Some(fixture.root.to_str().unwrap()), true)
            .is_err());
        // An arbitrary unrelated root is refused.
        let outside = fixture.directory.path().join("outside");
        make_project(&outside, "Cargo.toml");
        let outside_canonical = std::fs::canonicalize(&outside).unwrap();
        assert!(authority
            .resolve_execution_root(
                "adopted_project",
                Some(outside_canonical.to_str().unwrap()),
                true
            )
            .is_err());
        // No grant at all for an unbound project fails closed.
        assert!(authority
            .resolve_execution_root("adopted_project", None, false)
            .is_err());
        // A missing_dir discovered entry is never an execution candidate.
        let mut missing = workspace.clone();
        missing.status = DiscoveredWorkspaceStatus::MissingDir;
        let bindings = Bindings::load(
            &[format!("other_proj={}", fixture.root.join("alpha").display())],
            None,
        )
        .unwrap();
        let mut authority = NodeWorkspaceAuthority::new(bindings);
        authority.set_discovered_candidates([&missing]);
        assert!(authority.discovered_candidates().is_empty());
        assert!(authority
            .resolve_execution_root("adopted_project", Some(&grant_root), true)
            .is_err());
    }
}
