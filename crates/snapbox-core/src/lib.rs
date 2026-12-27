//! SnapBox core engine: zero-dependency content-addressed snapshot store,
//! Myers unified diff, surgical path/glob restore, and MCP JSON-RPC 2.0 router.

pub mod diff;
pub mod json;
pub mod mcp;
pub mod model;
pub mod sha256;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::diff::{diff_file_bytes, is_binary_bytes, matches_any_filter, normalize_rel_path};
use crate::json::JsonValue;
use crate::model::{
    DiffReport, FileEntry, RepoStorageStats, RestoreAction, RestorePlan, RestoreResult,
    SnapBoxError, SnapResult, Snapshot, SnapshotStats,
};
use crate::sha256::{sha256_hex, Sha256};

pub const SNAPBOX_DIR: &str = ".snapbox";
pub const SNAPBOX_IGNORE_FILE: &str = ".snapboxignore";
pub const WORKTREE_REF: &str = "WORKTREE";

pub const DEFAULT_IGNORED_SEGMENTS: &[&str] = &[
    ".snapbox",
    ".git",
    "node_modules",
    "target",
    ".next",
    "dist",
    "__pycache__",
    ".venv",
    ".DS_Store",
    "Thumbs.db",
];

#[derive(Debug, Clone)]
pub struct CreateOptions {
    pub label: String,
    pub agent: String,
    pub kind: String,
    pub timestamp_ms: Option<u64>,
}

impl Default for CreateOptions {
    fn default() -> Self {
        Self {
            label: "checkpoint".to_string(),
            agent: "human".to_string(),
            kind: "checkpoint".to_string(),
            timestamp_ms: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DiffOptions {
    pub from: Option<String>,
    pub to: Option<String>,
    pub filters: Vec<String>,
    pub context_lines: usize,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            from: None,
            to: None,
            filters: Vec::new(),
            context_lines: 3,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RestoreOptions {
    pub target: String,
    pub filters: Vec<String>,
    pub dry_run: bool,
    pub auto_backup: bool,
    pub timestamp_ms: Option<u64>,
}

pub trait SnapBoxBackend {
    fn create_snapshot(&mut self, opts: CreateOptions) -> SnapResult<Snapshot>;
    fn list_snapshots(&self, limit: Option<usize>) -> SnapResult<Vec<Snapshot>>;
    fn get_snapshot(&self, reference: &str) -> SnapResult<Snapshot>;
    fn diff(&self, opts: DiffOptions) -> SnapResult<DiffReport>;
    fn restore(&mut self, opts: RestoreOptions) -> SnapResult<RestoreResult>;
    fn storage_stats(&self) -> SnapResult<RepoStorageStats>;
}

pub fn now_timestamp_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn parse_ignore_patterns(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(normalize_rel_path)
        .filter(|pat| !pat.is_empty())
        .collect()
}

pub fn should_ignore_rel_path(rel_path: &str, extra_patterns: &[String]) -> bool {
    let norm = normalize_rel_path(rel_path);
    if norm.is_empty() {
        return true;
    }
    for seg in norm.split('/') {
        if DEFAULT_IGNORED_SEGMENTS.contains(&seg) {
            return true;
        }
    }
    !extra_patterns.is_empty() && matches_any_filter(&norm, extra_patterns)
}

pub fn compute_tree_hash(files: &BTreeMap<String, FileEntry>) -> String {
    let mut hasher = Sha256::new();
    for (path, entry) in files {
        hasher.update(path.as_bytes());
        hasher.update(b"\0");
        hasher.update(entry.sha256.as_bytes());
        hasher.update(b"\n");
    }
    hasher.finalize_hex()
}

pub fn make_snap_id(seq: u64, tree_hash: &str, timestamp_ms: u64, label: &str) -> String {
    let seed = format!("{seq}:{tree_hash}:{timestamp_ms}:{label}");
    let digest = sha256_hex(seed.as_bytes());
    format!("s{seq:04}-{}", &digest[..8])
}

pub fn compute_snapshot_stats(
    files: &BTreeMap<String, FileEntry>,
    parent_files: Option<&BTreeMap<String, FileEntry>>,
) -> SnapshotStats {
    let total_files = files.len();
    let total_bytes = files.values().map(|f| f.bytes).sum();

    let mut added = 0usize;
    let mut modified = 0usize;
    let mut deleted = 0usize;
    let mut unchanged = 0usize;

    match parent_files {
        Some(prev_map) => {
            for (path, entry) in files {
                match prev_map.get(path) {
                    None => added += 1,
                    Some(prev) if prev.sha256 == entry.sha256 => unchanged += 1,
                    Some(_) => modified += 1,
                }
            }
            for path in prev_map.keys() {
                if !files.contains_key(path) {
                    deleted += 1;
                }
            }
        }
        None => {
            added = total_files;
        }
    }

    SnapshotStats {
        total_files,
        total_bytes,
        added,
        modified,
        deleted,
        unchanged,
    }
}

pub fn build_snapshot(
    seq: u64,
    label: String,
    agent: String,
    kind: String,
    timestamp_ms: u64,
    parent: Option<&Snapshot>,
    files: BTreeMap<String, FileEntry>,
) -> Snapshot {
    let tree_hash = compute_tree_hash(&files);
    let snap_id = make_snap_id(seq, &tree_hash, timestamp_ms, &label);
    let stats = compute_snapshot_stats(&files, parent.map(|p| &p.files));
    let parent_id = parent.map(|p| p.snap_id.clone());

    Snapshot {
        snap_id,
        seq,
        label,
        agent,
        kind,
        timestamp_ms,
        parent_id,
        tree_hash,
        stats,
        files,
    }
}

pub fn build_restore_plan(
    target_files: &BTreeMap<String, FileEntry>,
    current_files: &BTreeMap<String, FileEntry>,
    filters: &[String],
) -> RestorePlan {
    let mut all_paths: BTreeSet<&str> = BTreeSet::new();
    for k in target_files.keys() {
        all_paths.insert(k.as_str());
    }
    for k in current_files.keys() {
        all_paths.insert(k.as_str());
    }

    let mut actions = Vec::new();
    let mut created_count = 0usize;
    let mut overwritten_count = 0usize;
    let mut deleted_count = 0usize;
    let mut unchanged_count = 0usize;

    for path in all_paths {
        if !matches_any_filter(path, filters) {
            continue;
        }
        match (target_files.get(path), current_files.get(path)) {
            (Some(target), None) => {
                created_count += 1;
                actions.push(RestoreAction::Create {
                    path: path.to_string(),
                    sha256: target.sha256.clone(),
                    bytes: target.bytes,
                });
            }
            (Some(target), Some(cur)) => {
                if target.sha256 != cur.sha256 {
                    overwritten_count += 1;
                    actions.push(RestoreAction::Overwrite {
                        path: path.to_string(),
                        old_sha256: cur.sha256.clone(),
                        new_sha256: target.sha256.clone(),
                        bytes: target.bytes,
                    });
                } else {
                    unchanged_count += 1;
                }
            }
            (None, Some(cur)) => {
                deleted_count += 1;
                actions.push(RestoreAction::Delete {
                    path: path.to_string(),
                    old_sha256: cur.sha256.clone(),
                });
            }
            (None, None) => {}
        }
    }

    RestorePlan {
        actions,
        created_count,
        overwritten_count,
        deleted_count,
        unchanged_count,
    }
}

pub fn compute_storage_stats_from_snapshots(
    snapshots: &[Snapshot],
    extra_blobs: Option<&BTreeMap<String, u64>>,
) -> RepoStorageStats {
    let mut unique_map: BTreeMap<String, u64> = BTreeMap::new();
    let mut logical_bytes = 0u64;

    for snap in snapshots {
        logical_bytes = logical_bytes.saturating_add(snap.stats.total_bytes);
        for entry in snap.files.values() {
            unique_map.insert(entry.sha256.clone(), entry.bytes);
        }
    }

    if let Some(extra) = extra_blobs {
        for (sha, size) in extra {
            unique_map.entry(sha.clone()).or_insert(*size);
        }
    }

    let physical_bytes: u64 = unique_map.values().copied().sum();
    let saved_bytes = logical_bytes.saturating_sub(physical_bytes);
    let saved_percent_x100 = saved_bytes
        .saturating_mul(10_000)
        .checked_div(logical_bytes)
        .unwrap_or(0);

    RepoStorageStats {
        snapshot_count: snapshots.len(),
        unique_blobs: unique_map.len(),
        logical_bytes,
        physical_bytes,
        saved_bytes,
        saved_percent_x100,
    }
}

pub fn is_worktree_ref(reference: &str) -> bool {
    let trimmed = reference.trim();
    trimmed.eq_ignore_ascii_case("WORKTREE")
        || trimmed.eq_ignore_ascii_case("LIVE")
        || trimmed.eq_ignore_ascii_case("@worktree")
}

/// Resolves a snapshot reference against an ascending-ordered slice (`seq` 1..=N).
pub fn resolve_snapshot_index(snapshots: &[Snapshot], reference: &str) -> SnapResult<usize> {
    if snapshots.is_empty() {
        return Err(SnapBoxError::new(
            "No snapshots exist yet; create one first with `snapbox snap`",
        ));
    }

    let q = reference.trim();
    if q.is_empty()
        || q.eq_ignore_ascii_case("HEAD")
        || q.eq_ignore_ascii_case("latest")
        || q.eq_ignore_ascii_case("@latest")
    {
        return Ok(snapshots.len() - 1);
    }

    if q.eq_ignore_ascii_case("prev") || q.eq_ignore_ascii_case("@prev") {
        if snapshots.len() < 2 {
            return Err(SnapBoxError::new(
                "Cannot resolve `@prev`: fewer than 2 snapshots exist",
            ));
        }
        return Ok(snapshots.len() - 2);
    }

    let tilde_rest = q
        .strip_prefix("HEAD~")
        .or_else(|| q.strip_prefix("head~"))
        .or_else(|| q.strip_prefix('~'));
    if let Some(num_str) = tilde_rest {
        let back: usize = num_str
            .parse()
            .map_err(|_| SnapBoxError::new(format!("Invalid relative snapshot ref: {q}")))?;
        if back >= snapshots.len() {
            return Err(SnapBoxError::new(format!(
                "Snapshot ref `{q}` exceeds history length ({})",
                snapshots.len()
            )));
        }
        return Ok(snapshots.len() - 1 - back);
    }

    let seq_candidate = q.strip_prefix('#').unwrap_or(q);
    if !seq_candidate.is_empty() && seq_candidate.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(seq_num) = seq_candidate.parse::<u64>() {
            if let Some(idx) = snapshots.iter().position(|s| s.seq == seq_num) {
                return Ok(idx);
            }
        }
    }

    if let Some(idx) = snapshots.iter().position(|s| s.snap_id == q) {
        return Ok(idx);
    }

    let matches: Vec<usize> = snapshots
        .iter()
        .enumerate()
        .filter_map(|(i, s)| if s.snap_id.starts_with(q) { Some(i) } else { None })
        .collect();

    match matches.len() {
        1 => Ok(matches[0]),
        0 => Err(SnapBoxError::new(format!("Snapshot not found: `{q}`"))),
        _ => Err(SnapBoxError::new(format!(
            "Ambiguous snapshot prefix `{q}` matches {} snapshots",
            matches.len()
        ))),
    }
}

pub fn compute_tree_diff<F>(
    from_label: String,
    to_label: String,
    from_files: &BTreeMap<String, FileEntry>,
    to_files: &BTreeMap<String, FileEntry>,
    filters: &[String],
    context_lines: usize,
    mut load_bytes: F,
) -> SnapResult<DiffReport>
where
    F: FnMut(&str, Option<&str>, bool) -> SnapResult<Vec<u8>>,
{
    let mut all_paths: BTreeSet<&str> = BTreeSet::new();
    for k in from_files.keys() {
        all_paths.insert(k.as_str());
    }
    for k in to_files.keys() {
        all_paths.insert(k.as_str());
    }

    let mut added_files = 0usize;
    let mut modified_files = 0usize;
    let mut deleted_files = 0usize;
    let mut total_added_lines = 0usize;
    let mut total_deleted_lines = 0usize;
    let mut file_diffs = Vec::new();
    let mut combined_unified = String::new();

    for path in all_paths {
        if !matches_any_filter(path, filters) {
            continue;
        }
        let old_entry = from_files.get(path);
        let new_entry = to_files.get(path);

        if let (Some(oe), Some(ne)) = (old_entry, new_entry) {
            if oe.sha256 == ne.sha256 {
                continue;
            }
        }

        let old_bytes = match old_entry {
            Some(oe) => Some(load_bytes(path, Some(oe.sha256.as_str()), false)?),
            None => None,
        };
        let new_bytes = match new_entry {
            Some(ne) => Some(load_bytes(path, Some(ne.sha256.as_str()), true)?),
            None => None,
        };

        let fdiff = diff_file_bytes(
            path,
            old_bytes.as_deref(),
            new_bytes.as_deref(),
            old_entry.map(|e| e.sha256.clone()),
            new_entry.map(|e| e.sha256.clone()),
            context_lines,
        );

        match fdiff.status {
            crate::model::DiffStatus::Added => added_files += 1,
            crate::model::DiffStatus::Modified => modified_files += 1,
            crate::model::DiffStatus::Deleted => deleted_files += 1,
        }
        total_added_lines += fdiff.added_lines;
        total_deleted_lines += fdiff.deleted_lines;
        if !fdiff.unified.is_empty() {
            combined_unified.push_str(&fdiff.unified);
        }
        file_diffs.push(fdiff);
    }

    Ok(DiffReport {
        from_ref: from_label,
        to_ref: to_label,
        added_files,
        modified_files,
        deleted_files,
        total_added_lines,
        total_deleted_lines,
        files: file_diffs,
        unified: combined_unified,
    })
}

/// In-memory content-addressed SnapBox repository (usable in pure WASM and unit sandboxes).
#[derive(Debug, Clone, Default)]
pub struct MemRepo {
    pub worktree: BTreeMap<String, Vec<u8>>,
    pub blobs: BTreeMap<String, Vec<u8>>,
    pub snapshots: Vec<Snapshot>,
    pub ignore_patterns: Vec<String>,
    clock_ms: u64,
}

impl MemRepo {
    pub fn new() -> Self {
        Self {
            worktree: BTreeMap::new(),
            blobs: BTreeMap::new(),
            snapshots: Vec::new(),
            ignore_patterns: Vec::new(),
            clock_ms: 1_700_000_000_000,
        }
    }

    pub fn put_file(&mut self, path: &str, content: Vec<u8>) {
        let norm = normalize_rel_path(path);
        if norm == SNAPBOX_IGNORE_FILE {
            if let Ok(text) = std::str::from_utf8(&content) {
                self.ignore_patterns = parse_ignore_patterns(text);
            }
        }
        self.worktree.insert(norm, content);
    }

    pub fn delete_file(&mut self, path: &str) -> bool {
        let norm = normalize_rel_path(path);
        self.worktree.remove(&norm).is_some()
    }

    pub fn read_file(&self, path: &str) -> Option<&[u8]> {
        let norm = normalize_rel_path(path);
        self.worktree.get(&norm).map(Vec::as_slice)
    }

    fn scan_worktree(&self) -> BTreeMap<String, (FileEntry, Vec<u8>)> {
        let mut out = BTreeMap::new();
        for (path, bytes) in &self.worktree {
            if should_ignore_rel_path(path, &self.ignore_patterns) {
                continue;
            }
            let sha256 = sha256_hex(bytes);
            let entry = FileEntry {
                sha256,
                bytes: bytes.len() as u64,
                binary: is_binary_bytes(bytes),
            };
            out.insert(path.clone(), (entry, bytes.clone()));
        }
        out
    }
}

impl SnapBoxBackend for MemRepo {
    fn create_snapshot(&mut self, opts: CreateOptions) -> SnapResult<Snapshot> {
        let scanned = self.scan_worktree();
        let mut files = BTreeMap::new();
        for (path, (entry, bytes)) in scanned {
            self.blobs.entry(entry.sha256.clone()).or_insert(bytes);
            files.insert(path, entry);
        }

        let seq = (self.snapshots.len() as u64) + 1;
        self.clock_ms += 1000;
        let ts = opts.timestamp_ms.unwrap_or(self.clock_ms);
        let parent = self.snapshots.last();
        let snap = build_snapshot(seq, opts.label, opts.agent, opts.kind, ts, parent, files);
        self.snapshots.push(snap.clone());
        Ok(snap)
    }

    fn list_snapshots(&self, limit: Option<usize>) -> SnapResult<Vec<Snapshot>> {
        let mut list: Vec<Snapshot> = self.snapshots.iter().rev().cloned().collect();
        if let Some(lim) = limit {
            list.truncate(lim);
        }
        Ok(list)
    }

    fn get_snapshot(&self, reference: &str) -> SnapResult<Snapshot> {
        let idx = resolve_snapshot_index(&self.snapshots, reference)?;
        Ok(self.snapshots[idx].clone())
    }

    fn diff(&self, opts: DiffOptions) -> SnapResult<DiffReport> {
        let from_raw = opts.from.as_deref().unwrap_or("HEAD");
        let to_raw = opts.to.as_deref().unwrap_or(WORKTREE_REF);

        let scanned = self.scan_worktree();
        let worktree_entries: BTreeMap<String, FileEntry> = scanned
            .iter()
            .map(|(k, (e, _))| (k.clone(), e.clone()))
            .collect();

        let (from_label, from_files, from_is_wt) = if is_worktree_ref(from_raw) {
            (WORKTREE_REF.to_string(), worktree_entries.clone(), true)
        } else {
            let idx = resolve_snapshot_index(&self.snapshots, from_raw)?;
            let s = &self.snapshots[idx];
            (s.snap_id.clone(), s.files.clone(), false)
        };

        let (to_label, to_files, to_is_wt) = if is_worktree_ref(to_raw) {
            (WORKTREE_REF.to_string(), worktree_entries, true)
        } else {
            let idx = resolve_snapshot_index(&self.snapshots, to_raw)?;
            let s = &self.snapshots[idx];
            (s.snap_id.clone(), s.files.clone(), false)
        };

        compute_tree_diff(
            from_label,
            to_label,
            &from_files,
            &to_files,
            &opts.filters,
            opts.context_lines,
            |path, sha, is_to_side| {
                let use_wt = if is_to_side { to_is_wt } else { from_is_wt };
                if use_wt {
                    scanned
                        .get(path)
                        .map(|(_, b)| b.clone())
                        .ok_or_else(|| SnapBoxError::new(format!("Missing worktree file: {path}")))
                } else {
                    let hash = sha.ok_or_else(|| SnapBoxError::new("Missing blob hash"))?;
                    self.blobs
                        .get(hash)
                        .cloned()
                        .ok_or_else(|| SnapBoxError::new(format!("Missing blob `{hash}`")))
                }
            },
        )
    }

    fn restore(&mut self, opts: RestoreOptions) -> SnapResult<RestoreResult> {
        let idx = resolve_snapshot_index(&self.snapshots, &opts.target)?;
        let target_snap = self.snapshots[idx].clone();

        let scanned = self.scan_worktree();
        let current_files: BTreeMap<String, FileEntry> = scanned
            .into_iter()
            .map(|(k, (e, _))| (k, e))
            .collect();

        let plan = build_restore_plan(&target_snap.files, &current_files, &opts.filters);
        let mut backup_snap_id = None;

        if !opts.dry_run && !plan.actions.is_empty() {
            if opts.auto_backup {
                let backup = self.create_snapshot(CreateOptions {
                    label: format!("auto-backup before restore to {}", target_snap.snap_id),
                    agent: "snapbox".to_string(),
                    kind: "auto-backup".to_string(),
                    timestamp_ms: opts.timestamp_ms,
                })?;
                backup_snap_id = Some(backup.snap_id);
            }

            for action in &plan.actions {
                match action {
                    RestoreAction::Create { path, sha256, .. }
                    | RestoreAction::Overwrite {
                        path,
                        new_sha256: sha256,
                        ..
                    } => {
                        let bytes = self.blobs.get(sha256).cloned().ok_or_else(|| {
                            SnapBoxError::new(format!("Missing blob `{sha256}` for `{path}`"))
                        })?;
                        self.worktree.insert(path.clone(), bytes);
                    }
                    RestoreAction::Delete { path, .. } => {
                        self.worktree.remove(path);
                    }
                }
            }
        }

        Ok(RestoreResult {
            target_snap_id: target_snap.snap_id,
            backup_snap_id,
            dry_run: opts.dry_run,
            filters: opts.filters,
            plan,
        })
    }

    fn storage_stats(&self) -> SnapResult<RepoStorageStats> {
        let blob_sizes: BTreeMap<String, u64> = self
            .blobs
            .iter()
            .map(|(k, v)| (k.clone(), v.len() as u64))
            .collect();
        Ok(compute_storage_stats_from_snapshots(
            &self.snapshots,
            Some(&blob_sizes),
        ))
    }
}

/// Filesystem-backed content-addressed SnapBox repository (`<root>/.snapbox/`).
#[derive(Debug, Clone)]
pub struct FsRepo {
    root: PathBuf,
}

impl FsRepo {
    pub fn open(root: impl AsRef<Path>) -> SnapResult<Self> {
        let root_path = root.as_ref().to_path_buf();
        if !root_path.exists() {
            return Err(SnapBoxError::new(format!(
                "Workspace directory does not exist: {}",
                root_path.display()
            )));
        }
        Ok(Self { root: root_path })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn snapbox_dir(&self) -> PathBuf {
        self.root.join(SNAPBOX_DIR)
    }

    pub fn objects_dir(&self) -> PathBuf {
        self.snapbox_dir().join("objects")
    }

    pub fn snapshots_dir(&self) -> PathBuf {
        self.snapbox_dir().join("snapshots")
    }

    pub fn head_file(&self) -> PathBuf {
        self.snapbox_dir().join("HEAD")
    }

    pub fn ensure_dirs(&self) -> SnapResult<()> {
        fs::create_dir_all(self.objects_dir())?;
        fs::create_dir_all(self.snapshots_dir())?;
        Ok(())
    }

    pub fn blob_path(&self, sha256: &str) -> PathBuf {
        let prefix = if sha256.len() >= 2 { &sha256[..2] } else { "00" };
        self.objects_dir().join(prefix).join(sha256)
    }

    pub fn read_blob(&self, sha256: &str) -> SnapResult<Vec<u8>> {
        let path = self.blob_path(sha256);
        fs::read(&path).map_err(|e| {
            SnapBoxError::new(format!("Failed to read blob `{sha256}` ({}): {e}", path.display()))
        })
    }

    fn write_blob_if_missing(&self, sha256: &str, bytes: &[u8]) -> SnapResult<bool> {
        let path = self.blob_path(sha256);
        if path.exists() {
            return Ok(false);
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, bytes)?;
        Ok(true)
    }

    fn load_ignore_patterns(&self) -> Vec<String> {
        let ignore_path = self.root.join(SNAPBOX_IGNORE_FILE);
        match fs::read_to_string(ignore_path) {
            Ok(content) => parse_ignore_patterns(&content),
            Err(_) => Vec::new(),
        }
    }

    fn walk_workspace(&self) -> SnapResult<BTreeMap<String, PathBuf>> {
        let ignore_patterns = self.load_ignore_patterns();
        let mut files = BTreeMap::new();
        self.walk_dir_recursive(&self.root, "", &ignore_patterns, &mut files)?;
        Ok(files)
    }

    fn walk_dir_recursive(
        &self,
        dir: &Path,
        rel_prefix: &str,
        ignore_patterns: &[String],
        out: &mut BTreeMap<String, PathBuf>,
    ) -> SnapResult<()> {
        let entries = fs::read_dir(dir)?;
        for entry_res in entries {
            let entry = entry_res?;
            let ft = entry.file_type()?;
            if ft.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            let rel = if rel_prefix.is_empty() {
                name_str.to_string()
            } else {
                format!("{rel_prefix}/{name_str}")
            };

            if should_ignore_rel_path(&rel, ignore_patterns) {
                continue;
            }

            let full_path = entry.path();
            if ft.is_dir() {
                self.walk_dir_recursive(&full_path, &rel, ignore_patterns, out)?;
            } else if ft.is_file() {
                out.insert(rel, full_path);
            }
        }
        Ok(())
    }

    fn scan_worktree_entries(&self) -> SnapResult<BTreeMap<String, (FileEntry, Vec<u8>)>> {
        let paths = self.walk_workspace()?;
        let mut result = BTreeMap::new();
        for (rel, full_path) in paths {
            let bytes = fs::read(&full_path)?;
            let sha256 = sha256_hex(&bytes);
            let entry = FileEntry {
                sha256,
                bytes: bytes.len() as u64,
                binary: is_binary_bytes(&bytes),
            };
            result.insert(rel, (entry, bytes));
        }
        Ok(result)
    }

    pub fn load_all_snapshots(&self) -> SnapResult<Vec<Snapshot>> {
        let snap_dir = self.snapshots_dir();
        if !snap_dir.exists() {
            return Ok(Vec::new());
        }
        let mut snapshots = Vec::new();
        for entry_res in fs::read_dir(&snap_dir)? {
            let entry = entry_res?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let raw = fs::read_to_string(&path)?;
            let val = JsonValue::parse(&raw)
                .map_err(|e| SnapBoxError::new(format!("Corrupt snapshot {}: {e}", path.display())))?;
            snapshots.push(Snapshot::from_json(&val)?);
        }
        snapshots.sort_by_key(|s| s.seq);
        Ok(snapshots)
    }

    fn collect_physical_blobs(&self) -> SnapResult<BTreeMap<String, u64>> {
        let obj_dir = self.objects_dir();
        let mut blobs = BTreeMap::new();
        if !obj_dir.exists() {
            return Ok(blobs);
        }
        for prefix_res in fs::read_dir(&obj_dir)? {
            let prefix_entry = prefix_res?;
            if !prefix_entry.file_type()?.is_dir() {
                continue;
            }
            for blob_res in fs::read_dir(prefix_entry.path())? {
                let blob_entry = blob_res?;
                if blob_entry.file_type()?.is_file() {
                    if let Some(name) = blob_entry.file_name().to_str() {
                        let len = blob_entry.metadata()?.len();
                        blobs.insert(name.to_string(), len);
                    }
                }
            }
        }
        Ok(blobs)
    }

    fn prune_empty_parents(&self, start_file: &Path) {
        let mut cur = start_file.parent();
        while let Some(dir) = cur {
            if dir == self.root || !dir.starts_with(&self.root) {
                break;
            }
            let is_empty = fs::read_dir(dir)
                .map(|mut it| it.next().is_none())
                .unwrap_or(false);
            if is_empty {
                let _ = fs::remove_dir(dir);
                cur = dir.parent();
            } else {
                break;
            }
        }
    }
}

impl SnapBoxBackend for FsRepo {
    fn create_snapshot(&mut self, opts: CreateOptions) -> SnapResult<Snapshot> {
        self.ensure_dirs()?;
        let existing = self.load_all_snapshots()?;
        let seq = existing.last().map_or(1, |s| s.seq + 1);
        let ts = opts.timestamp_ms.unwrap_or_else(now_timestamp_ms);

        let scanned = self.scan_worktree_entries()?;
        let mut files = BTreeMap::new();
        for (rel, (entry, bytes)) in scanned {
            self.write_blob_if_missing(&entry.sha256, &bytes)?;
            files.insert(rel, entry);
        }

        let snap = build_snapshot(
            seq,
            opts.label,
            opts.agent,
            opts.kind,
            ts,
            existing.last(),
            files,
        );

        let manifest_name = format!("{:06}_{}.json", snap.seq, snap.snap_id);
        let manifest_path = self.snapshots_dir().join(manifest_name);
        fs::write(&manifest_path, snap.to_json(true).to_pretty_string())?;
        fs::write(self.head_file(), format!("{}\n", snap.snap_id))?;

        Ok(snap)
    }

    fn list_snapshots(&self, limit: Option<usize>) -> SnapResult<Vec<Snapshot>> {
        let mut all = self.load_all_snapshots()?;
        all.reverse();
        if let Some(lim) = limit {
            all.truncate(lim);
        }
        Ok(all)
    }

    fn get_snapshot(&self, reference: &str) -> SnapResult<Snapshot> {
        let all = self.load_all_snapshots()?;
        let idx = resolve_snapshot_index(&all, reference)?;
        Ok(all[idx].clone())
    }

    fn diff(&self, opts: DiffOptions) -> SnapResult<DiffReport> {
        let all = self.load_all_snapshots()?;
        let from_raw = opts.from.as_deref().unwrap_or("HEAD");
        let to_raw = opts.to.as_deref().unwrap_or(WORKTREE_REF);

        let need_wt = is_worktree_ref(from_raw) || is_worktree_ref(to_raw);
        let wt_scanned = if need_wt {
            self.scan_worktree_entries()?
        } else {
            BTreeMap::new()
        };
        let wt_entries: BTreeMap<String, FileEntry> = wt_scanned
            .iter()
            .map(|(k, (e, _))| (k.clone(), e.clone()))
            .collect();

        let (from_label, from_files, from_is_wt) = if is_worktree_ref(from_raw) {
            (WORKTREE_REF.to_string(), wt_entries.clone(), true)
        } else {
            let idx = resolve_snapshot_index(&all, from_raw)?;
            let s = &all[idx];
            (s.snap_id.clone(), s.files.clone(), false)
        };

        let (to_label, to_files, to_is_wt) = if is_worktree_ref(to_raw) {
            (WORKTREE_REF.to_string(), wt_entries, true)
        } else {
            let idx = resolve_snapshot_index(&all, to_raw)?;
            let s = &all[idx];
            (s.snap_id.clone(), s.files.clone(), false)
        };

        compute_tree_diff(
            from_label,
            to_label,
            &from_files,
            &to_files,
            &opts.filters,
            opts.context_lines,
            |path, sha, is_to_side| {
                let use_wt = if is_to_side { to_is_wt } else { from_is_wt };
                if use_wt {
                    wt_scanned
                        .get(path)
                        .map(|(_, b)| b.clone())
                        .ok_or_else(|| SnapBoxError::new(format!("Missing worktree file: {path}")))
                } else {
                    let hash = sha.ok_or_else(|| SnapBoxError::new("Missing blob hash"))?;
                    self.read_blob(hash)
                }
            },
        )
    }

    fn restore(&mut self, opts: RestoreOptions) -> SnapResult<RestoreResult> {
        let all = self.load_all_snapshots()?;
        let idx = resolve_snapshot_index(&all, &opts.target)?;
        let target_snap = all[idx].clone();

        let scanned = self.scan_worktree_entries()?;
        let current_files: BTreeMap<String, FileEntry> = scanned
            .into_iter()
            .map(|(k, (e, _))| (k, e))
            .collect();

        let plan = build_restore_plan(&target_snap.files, &current_files, &opts.filters);
        let mut backup_snap_id = None;

        if !opts.dry_run && !plan.actions.is_empty() {
            if opts.auto_backup {
                let backup = self.create_snapshot(CreateOptions {
                    label: format!("auto-backup before restore to {}", target_snap.snap_id),
                    agent: "snapbox".to_string(),
                    kind: "auto-backup".to_string(),
                    timestamp_ms: opts.timestamp_ms,
                })?;
                backup_snap_id = Some(backup.snap_id);
            }

            for action in &plan.actions {
                match action {
                    RestoreAction::Create { path, sha256, .. }
                    | RestoreAction::Overwrite {
                        path,
                        new_sha256: sha256,
                        ..
                    } => {
                        let bytes = self.read_blob(sha256)?;
                        let dest = self.root.join(path.replace('/', std::path::MAIN_SEPARATOR_STR));
                        if let Some(parent) = dest.parent() {
                            fs::create_dir_all(parent)?;
                        }
                        fs::write(&dest, &bytes)?;
                    }
                    RestoreAction::Delete { path, .. } => {
                        let dest = self.root.join(path.replace('/', std::path::MAIN_SEPARATOR_STR));
                        if dest.exists() {
                            fs::remove_file(&dest)?;
                            self.prune_empty_parents(&dest);
                        }
                    }
                }
            }
        }

        Ok(RestoreResult {
            target_snap_id: target_snap.snap_id,
            backup_snap_id,
            dry_run: opts.dry_run,
            filters: opts.filters,
            plan,
        })
    }

    fn storage_stats(&self) -> SnapResult<RepoStorageStats> {
        let snapshots = self.load_all_snapshots()?;
        let physical = self.collect_physical_blobs()?;
        Ok(compute_storage_stats_from_snapshots(
            &snapshots,
            Some(&physical),
        ))
    }
}
