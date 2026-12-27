//! Core data models and JSON serialization for SnapBox.

use std::collections::BTreeMap;
use std::fmt;

use crate::json::JsonValue;

#[derive(Debug, Clone)]
pub struct SnapBoxError {
    pub message: String,
}

impl SnapBoxError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
        }
    }
}

impl fmt::Display for SnapBoxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl From<std::io::Error> for SnapBoxError {
    fn from(err: std::io::Error) -> Self {
        Self::new(format!("I/O error: {err}"))
    }
}

pub type SnapResult<T> = Result<T, SnapBoxError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub sha256: String,
    pub bytes: u64,
    pub binary: bool,
}

impl FileEntry {
    pub fn to_json(&self) -> JsonValue {
        JsonValue::object(vec![
            ("sha256".to_string(), JsonValue::Str(self.sha256.clone())),
            ("bytes".to_string(), JsonValue::UInt(self.bytes)),
            ("binary".to_string(), JsonValue::Bool(self.binary)),
        ])
    }

    pub fn from_json(v: &JsonValue) -> SnapResult<Self> {
        let sha256 = v
            .get("sha256")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| SnapBoxError::new("FileEntry missing sha256"))?
            .to_string();
        let bytes = v
            .get("bytes")
            .and_then(JsonValue::as_u64)
            .ok_or_else(|| SnapBoxError::new("FileEntry missing bytes"))?;
        let binary = v.get("binary").and_then(JsonValue::as_bool).unwrap_or(false);
        Ok(Self {
            sha256,
            bytes,
            binary,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SnapshotStats {
    pub total_files: usize,
    pub total_bytes: u64,
    pub added: usize,
    pub modified: usize,
    pub deleted: usize,
    pub unchanged: usize,
}

impl SnapshotStats {
    pub fn to_json(&self) -> JsonValue {
        JsonValue::object(vec![
            ("total_files".to_string(), JsonValue::UInt(self.total_files as u64)),
            ("total_bytes".to_string(), JsonValue::UInt(self.total_bytes)),
            ("added".to_string(), JsonValue::UInt(self.added as u64)),
            ("modified".to_string(), JsonValue::UInt(self.modified as u64)),
            ("deleted".to_string(), JsonValue::UInt(self.deleted as u64)),
            ("unchanged".to_string(), JsonValue::UInt(self.unchanged as u64)),
        ])
    }

    pub fn from_json(v: &JsonValue) -> SnapResult<Self> {
        Ok(Self {
            total_files: v.get("total_files").and_then(JsonValue::as_usize).unwrap_or(0),
            total_bytes: v.get("total_bytes").and_then(JsonValue::as_u64).unwrap_or(0),
            added: v.get("added").and_then(JsonValue::as_usize).unwrap_or(0),
            modified: v.get("modified").and_then(JsonValue::as_usize).unwrap_or(0),
            deleted: v.get("deleted").and_then(JsonValue::as_usize).unwrap_or(0),
            unchanged: v.get("unchanged").and_then(JsonValue::as_usize).unwrap_or(0),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub snap_id: String,
    pub seq: u64,
    pub label: String,
    pub agent: String,
    pub kind: String,
    pub timestamp_ms: u64,
    pub parent_id: Option<String>,
    pub tree_hash: String,
    pub stats: SnapshotStats,
    pub files: BTreeMap<String, FileEntry>,
}

impl Snapshot {
    pub fn to_json(&self, include_files: bool) -> JsonValue {
        let mut fields = vec![
            ("snap_id".to_string(), JsonValue::Str(self.snap_id.clone())),
            ("seq".to_string(), JsonValue::UInt(self.seq)),
            ("label".to_string(), JsonValue::Str(self.label.clone())),
            ("agent".to_string(), JsonValue::Str(self.agent.clone())),
            ("kind".to_string(), JsonValue::Str(self.kind.clone())),
            ("timestamp_ms".to_string(), JsonValue::UInt(self.timestamp_ms)),
            (
                "parent_id".to_string(),
                match &self.parent_id {
                    Some(p) => JsonValue::Str(p.clone()),
                    None => JsonValue::Null,
                },
            ),
            ("tree_hash".to_string(), JsonValue::Str(self.tree_hash.clone())),
            ("stats".to_string(), self.stats.to_json()),
        ];

        if include_files {
            let file_entries: Vec<(String, JsonValue)> = self
                .files
                .iter()
                .map(|(k, v)| (k.clone(), v.to_json()))
                .collect();
            fields.push(("files".to_string(), JsonValue::Object(file_entries)));
        }
        JsonValue::Object(fields)
    }

    pub fn from_json(v: &JsonValue) -> SnapResult<Self> {
        let snap_id = v
            .get("snap_id")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| SnapBoxError::new("Snapshot missing snap_id"))?
            .to_string();
        let seq = v.get("seq").and_then(JsonValue::as_u64).unwrap_or(0);
        let label = v
            .get("label")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string();
        let agent = v
            .get("agent")
            .and_then(JsonValue::as_str)
            .unwrap_or("human")
            .to_string();
        let kind = v
            .get("kind")
            .and_then(JsonValue::as_str)
            .unwrap_or("checkpoint")
            .to_string();
        let timestamp_ms = v
            .get("timestamp_ms")
            .and_then(JsonValue::as_u64)
            .unwrap_or(0);
        let parent_id = v.get("parent_id").and_then(|p| {
            if p.is_null() {
                None
            } else {
                p.as_str().map(ToString::to_string)
            }
        });
        let tree_hash = v
            .get("tree_hash")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string();
        let stats = match v.get("stats") {
            Some(sv) => SnapshotStats::from_json(sv)?,
            None => SnapshotStats::default(),
        };

        let mut files = BTreeMap::new();
        if let Some(files_obj) = v.get("files").and_then(JsonValue::as_object) {
            for (path, entry_val) in files_obj {
                files.insert(path.clone(), FileEntry::from_json(entry_val)?);
            }
        }

        Ok(Self {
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
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffStatus {
    Added,
    Modified,
    Deleted,
}

impl DiffStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            DiffStatus::Added => "added",
            DiffStatus::Modified => "modified",
            DiffStatus::Deleted => "deleted",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub op: char,
    pub old_lineno: Option<usize>,
    pub new_lineno: Option<usize>,
    pub content: String,
}

impl DiffLine {
    pub fn to_json(&self) -> JsonValue {
        JsonValue::object(vec![
            ("op".to_string(), JsonValue::Str(self.op.to_string())),
            (
                "old_lineno".to_string(),
                match self.old_lineno {
                    Some(n) => JsonValue::UInt(n as u64),
                    None => JsonValue::Null,
                },
            ),
            (
                "new_lineno".to_string(),
                match self.new_lineno {
                    Some(n) => JsonValue::UInt(n as u64),
                    None => JsonValue::Null,
                },
            ),
            ("content".to_string(), JsonValue::Str(self.content.clone())),
        ])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub old_start: usize,
    pub old_lines: usize,
    pub new_start: usize,
    pub new_lines: usize,
    pub header: String,
    pub lines: Vec<DiffLine>,
}

impl DiffHunk {
    pub fn to_json(&self) -> JsonValue {
        JsonValue::object(vec![
            ("old_start".to_string(), JsonValue::UInt(self.old_start as u64)),
            ("old_lines".to_string(), JsonValue::UInt(self.old_lines as u64)),
            ("new_start".to_string(), JsonValue::UInt(self.new_start as u64)),
            ("new_lines".to_string(), JsonValue::UInt(self.new_lines as u64)),
            ("header".to_string(), JsonValue::Str(self.header.clone())),
            (
                "lines".to_string(),
                JsonValue::Array(self.lines.iter().map(DiffLine::to_json).collect()),
            ),
        ])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub status: DiffStatus,
    pub old_sha256: Option<String>,
    pub new_sha256: Option<String>,
    pub is_binary: bool,
    pub added_lines: usize,
    pub deleted_lines: usize,
    pub hunks: Vec<DiffHunk>,
    pub unified: String,
}

impl FileDiff {
    pub fn to_json(&self) -> JsonValue {
        JsonValue::object(vec![
            ("path".to_string(), JsonValue::Str(self.path.clone())),
            ("status".to_string(), JsonValue::Str(self.status.as_str().to_string())),
            (
                "old_sha256".to_string(),
                match &self.old_sha256 {
                    Some(s) => JsonValue::Str(s.clone()),
                    None => JsonValue::Null,
                },
            ),
            (
                "new_sha256".to_string(),
                match &self.new_sha256 {
                    Some(s) => JsonValue::Str(s.clone()),
                    None => JsonValue::Null,
                },
            ),
            ("is_binary".to_string(), JsonValue::Bool(self.is_binary)),
            ("added_lines".to_string(), JsonValue::UInt(self.added_lines as u64)),
            ("deleted_lines".to_string(), JsonValue::UInt(self.deleted_lines as u64)),
            (
                "hunks".to_string(),
                JsonValue::Array(self.hunks.iter().map(DiffHunk::to_json).collect()),
            ),
            ("unified".to_string(), JsonValue::Str(self.unified.clone())),
        ])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffReport {
    pub from_ref: String,
    pub to_ref: String,
    pub added_files: usize,
    pub modified_files: usize,
    pub deleted_files: usize,
    pub total_added_lines: usize,
    pub total_deleted_lines: usize,
    pub files: Vec<FileDiff>,
    pub unified: String,
}

impl DiffReport {
    pub fn to_json(&self) -> JsonValue {
        JsonValue::object(vec![
            ("from_ref".to_string(), JsonValue::Str(self.from_ref.clone())),
            ("to_ref".to_string(), JsonValue::Str(self.to_ref.clone())),
            ("added_files".to_string(), JsonValue::UInt(self.added_files as u64)),
            ("modified_files".to_string(), JsonValue::UInt(self.modified_files as u64)),
            ("deleted_files".to_string(), JsonValue::UInt(self.deleted_files as u64)),
            (
                "total_added_lines".to_string(),
                JsonValue::UInt(self.total_added_lines as u64),
            ),
            (
                "total_deleted_lines".to_string(),
                JsonValue::UInt(self.total_deleted_lines as u64),
            ),
            (
                "files".to_string(),
                JsonValue::Array(self.files.iter().map(FileDiff::to_json).collect()),
            ),
            ("unified".to_string(), JsonValue::Str(self.unified.clone())),
        ])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreAction {
    Create {
        path: String,
        sha256: String,
        bytes: u64,
    },
    Overwrite {
        path: String,
        old_sha256: String,
        new_sha256: String,
        bytes: u64,
    },
    Delete {
        path: String,
        old_sha256: String,
    },
}

impl RestoreAction {
    pub fn path(&self) -> &str {
        match self {
            RestoreAction::Create { path, .. }
            | RestoreAction::Overwrite { path, .. }
            | RestoreAction::Delete { path, .. } => path,
        }
    }

    pub fn to_json(&self) -> JsonValue {
        match self {
            RestoreAction::Create { path, sha256, bytes } => JsonValue::object(vec![
                ("action".to_string(), JsonValue::Str("create".to_string())),
                ("path".to_string(), JsonValue::Str(path.clone())),
                ("sha256".to_string(), JsonValue::Str(sha256.clone())),
                ("bytes".to_string(), JsonValue::UInt(*bytes)),
            ]),
            RestoreAction::Overwrite {
                path,
                old_sha256,
                new_sha256,
                bytes,
            } => JsonValue::object(vec![
                ("action".to_string(), JsonValue::Str("overwrite".to_string())),
                ("path".to_string(), JsonValue::Str(path.clone())),
                ("old_sha256".to_string(), JsonValue::Str(old_sha256.clone())),
                ("new_sha256".to_string(), JsonValue::Str(new_sha256.clone())),
                ("bytes".to_string(), JsonValue::UInt(*bytes)),
            ]),
            RestoreAction::Delete { path, old_sha256 } => JsonValue::object(vec![
                ("action".to_string(), JsonValue::Str("delete".to_string())),
                ("path".to_string(), JsonValue::Str(path.clone())),
                ("old_sha256".to_string(), JsonValue::Str(old_sha256.clone())),
            ]),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestorePlan {
    pub actions: Vec<RestoreAction>,
    pub created_count: usize,
    pub overwritten_count: usize,
    pub deleted_count: usize,
    pub unchanged_count: usize,
}

impl RestorePlan {
    pub fn to_json(&self) -> JsonValue {
        JsonValue::object(vec![
            (
                "actions".to_string(),
                JsonValue::Array(self.actions.iter().map(RestoreAction::to_json).collect()),
            ),
            ("created_count".to_string(), JsonValue::UInt(self.created_count as u64)),
            (
                "overwritten_count".to_string(),
                JsonValue::UInt(self.overwritten_count as u64),
            ),
            ("deleted_count".to_string(), JsonValue::UInt(self.deleted_count as u64)),
            (
                "unchanged_count".to_string(),
                JsonValue::UInt(self.unchanged_count as u64),
            ),
        ])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreResult {
    pub target_snap_id: String,
    pub backup_snap_id: Option<String>,
    pub dry_run: bool,
    pub filters: Vec<String>,
    pub plan: RestorePlan,
}

impl RestoreResult {
    pub fn to_json(&self) -> JsonValue {
        JsonValue::object(vec![
            (
                "target_snap_id".to_string(),
                JsonValue::Str(self.target_snap_id.clone()),
            ),
            (
                "backup_snap_id".to_string(),
                match &self.backup_snap_id {
                    Some(id) => JsonValue::Str(id.clone()),
                    None => JsonValue::Null,
                },
            ),
            ("dry_run".to_string(), JsonValue::Bool(self.dry_run)),
            (
                "filters".to_string(),
                JsonValue::Array(
                    self.filters
                        .iter()
                        .map(|f| JsonValue::Str(f.clone()))
                        .collect(),
                ),
            ),
            ("created_count".to_string(), JsonValue::UInt(self.plan.created_count as u64)),
            (
                "overwritten_count".to_string(),
                JsonValue::UInt(self.plan.overwritten_count as u64),
            ),
            ("deleted_count".to_string(), JsonValue::UInt(self.plan.deleted_count as u64)),
            (
                "unchanged_count".to_string(),
                JsonValue::UInt(self.plan.unchanged_count as u64),
            ),
            (
                "actions".to_string(),
                JsonValue::Array(self.plan.actions.iter().map(RestoreAction::to_json).collect()),
            ),
        ])
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RepoStorageStats {
    pub snapshot_count: usize,
    pub unique_blobs: usize,
    pub logical_bytes: u64,
    pub physical_bytes: u64,
    pub saved_bytes: u64,
    pub saved_percent_x100: u64,
}

impl RepoStorageStats {
    pub fn to_json(&self) -> JsonValue {
        let pct = (self.saved_percent_x100 as f64) / 100.0;
        JsonValue::object(vec![
            ("snapshot_count".to_string(), JsonValue::UInt(self.snapshot_count as u64)),
            ("unique_blobs".to_string(), JsonValue::UInt(self.unique_blobs as u64)),
            ("logical_bytes".to_string(), JsonValue::UInt(self.logical_bytes)),
            ("physical_bytes".to_string(), JsonValue::UInt(self.physical_bytes)),
            ("saved_bytes".to_string(), JsonValue::UInt(self.saved_bytes)),
            ("saved_percent".to_string(), JsonValue::Float(pct)),
        ])
    }
}
