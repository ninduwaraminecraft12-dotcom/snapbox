//! Zero-import WebAssembly bindings (`wasm32-unknown-unknown`) for SnapBox.
//! Exports pure deterministic SHA-256, Myers unified diff, snapshot manifest builder,
//! glob filter, surgical restore planner, storage deduplication calculator,
//! MCP JSON-RPC 2.0 router, and in-memory sandbox repositories.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ptr::NonNull;
use std::slice;

use snapbox_core::diff::{
    diff_file_bytes, is_binary_bytes, matches_any_filter, normalize_rel_path,
};
use snapbox_core::json::JsonValue;
use snapbox_core::mcp::{
    handle_mcp_message, mcp_tools_schema, route_mcp_envelope, wrap_tool_failure, wrap_tool_success,
    McpRouteOutcome,
};
use snapbox_core::model::{FileEntry, Snapshot};
use snapbox_core::sha256::sha256_hex;
use snapbox_core::{
    build_restore_plan, build_snapshot, compute_storage_stats_from_snapshots,
    parse_ignore_patterns, resolve_snapshot_index, should_ignore_rel_path, MemRepo,
};

thread_local! {
    static RESULT_BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static ERROR_BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static MEM_REPOS: RefCell<BTreeMap<u32, MemRepo>> = const { RefCell::new(BTreeMap::new()) };
    static NEXT_HANDLE: Cell<u32> = const { Cell::new(1) };
}

fn set_result_bytes(bytes: Vec<u8>) {
    RESULT_BUF.with(|buf| {
        *buf.borrow_mut() = bytes;
    });
}

fn set_result_str(s: String) {
    set_result_bytes(s.into_bytes());
}

fn set_error(msg: impl Into<String>) -> i32 {
    let text = msg.into();
    ERROR_BUF.with(|buf| {
        *buf.borrow_mut() = text.into_bytes();
    });
    -1
}

unsafe fn read_bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if len == 0 {
        &[]
    } else {
        // SAFETY: caller guarantees `[ptr, ptr + len)` is valid in WASM linear memory.
        unsafe { slice::from_raw_parts(ptr, len) }
    }
}

unsafe fn read_utf8<'a>(ptr: *const u8, len: usize) -> Result<&'a str, i32> {
    // SAFETY: caller guarantees `[ptr, ptr + len)` is valid in WASM linear memory.
    let bytes = unsafe { read_bytes(ptr, len) };
    std::str::from_utf8(bytes).map_err(|e| set_error(format!("Invalid UTF-8 input: {e}")))
}

#[no_mangle]
pub extern "C" fn wasm_alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return NonNull::<u8>::dangling().as_ptr();
    }
    let mut buf = Vec::<u8>::with_capacity(len);
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

/// # Safety
/// `ptr` must have been allocated via `wasm_alloc(len)` and not yet freed.
#[no_mangle]
pub unsafe extern "C" fn wasm_free(ptr: *mut u8, len: usize) {
    if len == 0 || ptr.is_null() {
        return;
    }
    // SAFETY: `ptr` was allocated by `wasm_alloc` with capacity `len`.
    unsafe {
        drop(Vec::from_raw_parts(ptr, 0, len));
    }
}

#[no_mangle]
pub extern "C" fn wasm_result_ptr() -> *const u8 {
    RESULT_BUF.with(|buf| buf.borrow().as_ptr())
}

#[no_mangle]
pub extern "C" fn wasm_result_len() -> usize {
    RESULT_BUF.with(|buf| buf.borrow().len())
}

#[no_mangle]
pub extern "C" fn wasm_error_ptr() -> *const u8 {
    ERROR_BUF.with(|buf| buf.borrow().as_ptr())
}

#[no_mangle]
pub extern "C" fn wasm_error_len() -> usize {
    ERROR_BUF.with(|buf| buf.borrow().len())
}

/// # Safety
/// `[ptr, ptr + len)` must be valid readable bytes in WASM memory.
#[no_mangle]
pub unsafe extern "C" fn wasm_sha256_hex(ptr: *const u8, len: usize) -> i32 {
    let data = unsafe { read_bytes(ptr, len) };
    let hex = sha256_hex(data);
    set_result_str(hex);
    0
}

/// # Safety
/// `[ptr, ptr + len)` must be valid readable bytes in WASM memory.
#[no_mangle]
pub unsafe extern "C" fn wasm_is_binary(ptr: *const u8, len: usize) -> i32 {
    let data = unsafe { read_bytes(ptr, len) };
    i32::from(is_binary_bytes(data))
}

/// Filters candidate workspace relative paths against SnapBox default ignore segments
/// plus `.snapboxignore` text.
///
/// # Safety
/// `[req_ptr, req_ptr + req_len)` must be valid UTF-8 JSON bytes in WASM memory.
#[no_mangle]
pub unsafe extern "C" fn wasm_filter_workspace_paths(req_ptr: *const u8, req_len: usize) -> i32 {
    let Ok(raw) = (unsafe { read_utf8(req_ptr, req_len) }) else {
        return -1;
    };
    let parsed = match JsonValue::parse(raw) {
        Ok(v) => v,
        Err(e) => return set_error(format!("wasm_filter_workspace_paths JSON error: {e}")),
    };

    let ignore_text = parsed
        .get("ignore_text")
        .and_then(JsonValue::as_str)
        .unwrap_or("");
    let extra = parse_ignore_patterns(ignore_text);

    let mut kept = Vec::new();
    if let Some(paths) = parsed.get("paths").and_then(JsonValue::as_array) {
        for item in paths {
            if let Some(p) = item.as_str() {
                let norm = normalize_rel_path(p);
                if !should_ignore_rel_path(&norm, &extra) {
                    kept.push(JsonValue::Str(norm));
                }
            }
        }
    }

    set_result_str(JsonValue::Array(kept).to_compact_string());
    0
}

/// Filters a list of relative paths against user path/glob filters (`matches_any_filter`).
///
/// # Safety
/// `[req_ptr, req_ptr + req_len)` must be valid UTF-8 JSON bytes in WASM memory.
#[no_mangle]
pub unsafe extern "C" fn wasm_filter_matching_paths(req_ptr: *const u8, req_len: usize) -> i32 {
    let Ok(raw) = (unsafe { read_utf8(req_ptr, req_len) }) else {
        return -1;
    };
    let parsed = match JsonValue::parse(raw) {
        Ok(v) => v,
        Err(e) => return set_error(format!("wasm_filter_matching_paths JSON error: {e}")),
    };

    let mut filters = Vec::new();
    if let Some(arr) = parsed.get("filters").and_then(JsonValue::as_array) {
        for f in arr {
            if let Some(s) = f.as_str() {
                if !s.trim().is_empty() {
                    filters.push(s.trim().to_string());
                }
            }
        }
    }

    let mut matched = Vec::new();
    if let Some(paths) = parsed.get("paths").and_then(JsonValue::as_array) {
        for item in paths {
            if let Some(p) = item.as_str() {
                let norm = normalize_rel_path(p);
                if matches_any_filter(&norm, &filters) {
                    matched.push(JsonValue::Str(norm));
                }
            }
        }
    }

    set_result_str(JsonValue::Array(matched).to_compact_string());
    0
}

fn parse_file_map(val: Option<&JsonValue>) -> Result<BTreeMap<String, FileEntry>, String> {
    let mut map = BTreeMap::new();
    if let Some(obj) = val.and_then(JsonValue::as_object) {
        for (path, entry_json) in obj {
            let entry = FileEntry::from_json(entry_json).map_err(|e| e.to_string())?;
            map.insert(normalize_rel_path(path), entry);
        }
    }
    Ok(map)
}

/// Builds a full `Snapshot` manifest (computing `tree_hash`, `snap_id`, and `SnapshotStats`).
///
/// # Safety
/// `[req_ptr, req_ptr + req_len)` must be valid UTF-8 JSON bytes in WASM memory.
#[no_mangle]
pub unsafe extern "C" fn wasm_build_snapshot(req_ptr: *const u8, req_len: usize) -> i32 {
    let Ok(raw) = (unsafe { read_utf8(req_ptr, req_len) }) else {
        return -1;
    };
    let parsed = match JsonValue::parse(raw) {
        Ok(v) => v,
        Err(e) => return set_error(format!("wasm_build_snapshot JSON error: {e}")),
    };

    let seq = parsed.get("seq").and_then(JsonValue::as_u64).unwrap_or(1);
    let label = parsed
        .get("label")
        .and_then(JsonValue::as_str)
        .unwrap_or("checkpoint")
        .to_string();
    let agent = parsed
        .get("agent")
        .and_then(JsonValue::as_str)
        .unwrap_or("human")
        .to_string();
    let kind = parsed
        .get("kind")
        .and_then(JsonValue::as_str)
        .unwrap_or("checkpoint")
        .to_string();
    let timestamp_ms = parsed
        .get("timestamp_ms")
        .and_then(JsonValue::as_u64)
        .unwrap_or(0);

    let parent = match parsed.get("parent") {
        Some(p) if !p.is_null() => match Snapshot::from_json(p) {
            Ok(s) => Some(s),
            Err(e) => return set_error(format!("Invalid parent snapshot: {e}")),
        },
        _ => None,
    };

    let files = match parse_file_map(parsed.get("files")) {
        Ok(f) => f,
        Err(e) => return set_error(e),
    };

    let snap = build_snapshot(seq, label, agent, kind, timestamp_ms, parent.as_ref(), files);
    set_result_str(snap.to_json(true).to_pretty_string());
    0
}

/// Resolves a snapshot reference (`HEAD`, `HEAD~1`, `#1`, `snap_id`, or prefix) against a list.
///
/// # Safety
/// `[req_ptr, req_ptr + req_len)` must be valid UTF-8 JSON bytes in WASM memory.
#[no_mangle]
pub unsafe extern "C" fn wasm_resolve_snapshot(req_ptr: *const u8, req_len: usize) -> i32 {
    let Ok(raw) = (unsafe { read_utf8(req_ptr, req_len) }) else {
        return -1;
    };
    let parsed = match JsonValue::parse(raw) {
        Ok(v) => v,
        Err(e) => return set_error(format!("wasm_resolve_snapshot JSON error: {e}")),
    };

    let query = parsed
        .get("reference")
        .and_then(JsonValue::as_str)
        .unwrap_or("HEAD");
    let Some(arr) = parsed.get("snapshots").and_then(JsonValue::as_array) else {
        return set_error("Missing `snapshots` array");
    };

    let mut snaps = Vec::with_capacity(arr.len());
    for item in arr {
        match Snapshot::from_json(item) {
            Ok(s) => snaps.push(s),
            Err(e) => return set_error(format!("Invalid snapshot entry: {e}")),
        }
    }
    snaps.sort_by_key(|s| s.seq);

    match resolve_snapshot_index(&snaps, query) {
        Ok(idx) => {
            let out = JsonValue::object(vec![
                ("index".to_string(), JsonValue::UInt(idx as u64)),
                (
                    "snap_id".to_string(),
                    JsonValue::Str(snaps[idx].snap_id.clone()),
                ),
                ("seq".to_string(), JsonValue::UInt(snaps[idx].seq)),
            ]);
            set_result_str(out.to_compact_string());
            0
        }
        Err(e) => set_error(e.to_string()),
    }
}

/// Computes a Myers unified diff for a single file given raw old/new byte buffers.
///
/// # Safety
/// All three `(ptr, len)` pairs must reference valid readable slices in WASM memory.
#[no_mangle]
pub unsafe extern "C" fn wasm_diff_pair(
    meta_ptr: *const u8,
    meta_len: usize,
    old_ptr: *const u8,
    old_len: usize,
    new_ptr: *const u8,
    new_len: usize,
) -> i32 {
    let Ok(meta_raw) = (unsafe { read_utf8(meta_ptr, meta_len) }) else {
        return -1;
    };
    let meta = match JsonValue::parse(meta_raw) {
        Ok(v) => v,
        Err(e) => return set_error(format!("wasm_diff_pair meta JSON error: {e}")),
    };

    let path = meta
        .get("path")
        .and_then(JsonValue::as_str)
        .unwrap_or("unknown");
    let has_old = meta
        .get("has_old")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    let has_new = meta
        .get("has_new")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    let old_sha256 = meta
        .get("old_sha256")
        .and_then(JsonValue::as_str)
        .map(ToString::to_string);
    let new_sha256 = meta
        .get("new_sha256")
        .and_then(JsonValue::as_str)
        .map(ToString::to_string);
    let context_lines = meta
        .get("context_lines")
        .and_then(JsonValue::as_usize)
        .unwrap_or(3);

    let old_slice = if has_old {
        Some(unsafe { read_bytes(old_ptr, old_len) })
    } else {
        None
    };
    let new_slice = if has_new {
        Some(unsafe { read_bytes(new_ptr, new_len) })
    } else {
        None
    };

    let fdiff = diff_file_bytes(
        path,
        old_slice,
        new_slice,
        old_sha256,
        new_sha256,
        context_lines,
    );
    set_result_str(fdiff.to_json().to_compact_string());
    0
}

/// Computes a surgical or full `RestorePlan` comparing target snapshot files against current worktree files.
///
/// # Safety
/// `[req_ptr, req_ptr + req_len)` must be valid UTF-8 JSON bytes in WASM memory.
#[no_mangle]
pub unsafe extern "C" fn wasm_plan_restore(req_ptr: *const u8, req_len: usize) -> i32 {
    let Ok(raw) = (unsafe { read_utf8(req_ptr, req_len) }) else {
        return -1;
    };
    let parsed = match JsonValue::parse(raw) {
        Ok(v) => v,
        Err(e) => return set_error(format!("wasm_plan_restore JSON error: {e}")),
    };

    let target_files = match parse_file_map(parsed.get("target_files")) {
        Ok(m) => m,
        Err(e) => return set_error(format!("Invalid target_files: {e}")),
    };
    let current_files = match parse_file_map(parsed.get("current_files")) {
        Ok(m) => m,
        Err(e) => return set_error(format!("Invalid current_files: {e}")),
    };

    let mut filters = Vec::new();
    if let Some(arr) = parsed.get("filters").and_then(JsonValue::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                if !s.trim().is_empty() {
                    filters.push(s.trim().to_string());
                }
            }
        }
    }

    let plan = build_restore_plan(&target_files, &current_files, &filters);
    set_result_str(plan.to_json().to_compact_string());
    0
}

/// Computes SHA-256 deduplication storage statistics across snapshots and physical blobs.
///
/// # Safety
/// `[req_ptr, req_ptr + req_len)` must be valid UTF-8 JSON bytes in WASM memory.
#[no_mangle]
pub unsafe extern "C" fn wasm_storage_stats(req_ptr: *const u8, req_len: usize) -> i32 {
    let Ok(raw) = (unsafe { read_utf8(req_ptr, req_len) }) else {
        return -1;
    };
    let parsed = match JsonValue::parse(raw) {
        Ok(v) => v,
        Err(e) => return set_error(format!("wasm_storage_stats JSON error: {e}")),
    };

    let mut snaps = Vec::new();
    if let Some(arr) = parsed.get("snapshots").and_then(JsonValue::as_array) {
        for item in arr {
            match Snapshot::from_json(item) {
                Ok(s) => snaps.push(s),
                Err(e) => return set_error(format!("Invalid snapshot: {e}")),
            }
        }
    }

    let mut extra_blobs = BTreeMap::new();
    if let Some(obj) = parsed.get("physical_blobs").and_then(JsonValue::as_object) {
        for (sha, bytes_val) in obj {
            if let Some(sz) = bytes_val.as_u64() {
                extra_blobs.insert(sha.clone(), sz);
            }
        }
    }

    let stats = compute_storage_stats_from_snapshots(&snaps, Some(&extra_blobs));
    set_result_str(stats.to_json().to_compact_string());
    0
}

#[no_mangle]
pub extern "C" fn wasm_mcp_tools_schema() -> i32 {
    set_result_str(mcp_tools_schema().to_compact_string());
    0
}

/// Routes a raw JSON-RPC 2.0 MCP message in pure Rust (`initialize`, `ping`, `tools/list`, `tools/call`).
///
/// # Safety
/// `[raw_ptr, raw_ptr + raw_len)` must be valid UTF-8 bytes in WASM memory.
#[no_mangle]
pub unsafe extern "C" fn wasm_mcp_route(raw_ptr: *const u8, raw_len: usize) -> i32 {
    let Ok(raw) = (unsafe { read_utf8(raw_ptr, raw_len) }) else {
        return -1;
    };
    let out = match route_mcp_envelope(raw) {
        McpRouteOutcome::NoReply => {
            JsonValue::object(vec![("kind".to_string(), JsonValue::Str("no_reply".to_string()))])
        }
        McpRouteOutcome::Immediate(resp) => JsonValue::object(vec![
            ("kind".to_string(), JsonValue::Str("immediate".to_string())),
            (
                "response".to_string(),
                JsonValue::Str(resp.to_compact_string()),
            ),
        ]),
        McpRouteOutcome::ToolCall {
            id,
            name,
            arguments,
        } => JsonValue::object(vec![
            ("kind".to_string(), JsonValue::Str("tool_call".to_string())),
            ("id".to_string(), id),
            ("name".to_string(), JsonValue::Str(name)),
            ("arguments".to_string(), arguments),
        ]),
    };
    set_result_str(out.to_compact_string());
    0
}

/// Wraps a tool execution payload or error into a standard MCP JSON-RPC 2.0 `CallToolResult`.
///
/// # Safety
/// `[req_ptr, req_ptr + req_len)` must be valid UTF-8 JSON bytes in WASM memory.
#[no_mangle]
pub unsafe extern "C" fn wasm_mcp_wrap_result(req_ptr: *const u8, req_len: usize) -> i32 {
    let Ok(raw) = (unsafe { read_utf8(req_ptr, req_len) }) else {
        return -1;
    };
    let parsed = match JsonValue::parse(raw) {
        Ok(v) => v,
        Err(e) => return set_error(format!("wasm_mcp_wrap_result JSON error: {e}")),
    };
    let id = parsed.get("id").cloned().unwrap_or(JsonValue::Null);
    let ok = parsed.get("ok").and_then(JsonValue::as_bool).unwrap_or(false);
    let resp = if ok {
        let payload = parsed.get("payload").cloned().unwrap_or(JsonValue::Null);
        wrap_tool_success(id, payload)
    } else {
        let err = parsed
            .get("error")
            .and_then(JsonValue::as_str)
            .unwrap_or("Unknown tool error");
        wrap_tool_failure(id, err)
    };
    set_result_str(resp.to_compact_string());
    0
}

// --- In-memory sandbox repository exports (100% browser / edge compatible) ---

#[no_mangle]
pub extern "C" fn wasm_mem_new() -> u32 {
    let id = NEXT_HANDLE.with(|c| {
        let cur = c.get();
        c.set(cur.wrapping_add(1).max(1));
        cur
    });
    MEM_REPOS.with(|repos| {
        repos.borrow_mut().insert(id, MemRepo::new());
    });
    id
}

#[no_mangle]
pub extern "C" fn wasm_mem_free(handle: u32) -> i32 {
    let removed = MEM_REPOS.with(|repos| repos.borrow_mut().remove(&handle).is_some());
    if removed {
        0
    } else {
        set_error(format!("Unknown MemRepo handle: {handle}"))
    }
}

/// # Safety
/// `[path_ptr, path_ptr + path_len)` and `[data_ptr, data_ptr + data_len)` must be valid in WASM memory.
#[no_mangle]
pub unsafe extern "C" fn wasm_mem_put_file(
    handle: u32,
    path_ptr: *const u8,
    path_len: usize,
    data_ptr: *const u8,
    data_len: usize,
) -> i32 {
    let Ok(path) = (unsafe { read_utf8(path_ptr, path_len) }) else {
        return -1;
    };
    let data = unsafe { read_bytes(data_ptr, data_len) }.to_vec();
    MEM_REPOS.with(|repos| match repos.borrow_mut().get_mut(&handle) {
        Some(repo) => {
            repo.put_file(path, data);
            0
        }
        None => set_error(format!("Unknown MemRepo handle: {handle}")),
    })
}

/// # Safety
/// `[path_ptr, path_ptr + path_len)` must be valid UTF-8 bytes in WASM memory.
#[no_mangle]
pub unsafe extern "C" fn wasm_mem_delete_file(
    handle: u32,
    path_ptr: *const u8,
    path_len: usize,
) -> i32 {
    let Ok(path) = (unsafe { read_utf8(path_ptr, path_len) }) else {
        return -1;
    };
    MEM_REPOS.with(|repos| match repos.borrow_mut().get_mut(&handle) {
        Some(repo) => i32::from(repo.delete_file(path)),
        None => set_error(format!("Unknown MemRepo handle: {handle}")),
    })
}

/// # Safety
/// `[path_ptr, path_ptr + path_len)` must be valid UTF-8 bytes in WASM memory.
#[no_mangle]
pub unsafe extern "C" fn wasm_mem_read_file(
    handle: u32,
    path_ptr: *const u8,
    path_len: usize,
) -> i32 {
    let Ok(path) = (unsafe { read_utf8(path_ptr, path_len) }) else {
        return -1;
    };
    MEM_REPOS.with(|repos| match repos.borrow().get(&handle) {
        Some(repo) => match repo.read_file(path) {
            Some(bytes) => {
                set_result_bytes(bytes.to_vec());
                0
            }
            None => set_error(format!("File not found in MemRepo: {path}")),
        },
        None => set_error(format!("Unknown MemRepo handle: {handle}")),
    })
}

/// Executes a full MCP JSON-RPC 2.0 request against an in-memory `MemRepo`.
///
/// # Safety
/// `[req_ptr, req_ptr + req_len)` must be valid UTF-8 bytes in WASM memory.
#[no_mangle]
pub unsafe extern "C" fn wasm_mem_mcp_handle(
    handle: u32,
    req_ptr: *const u8,
    req_len: usize,
) -> i32 {
    let Ok(raw) = (unsafe { read_utf8(req_ptr, req_len) }) else {
        return -1;
    };
    MEM_REPOS.with(|repos| match repos.borrow_mut().get_mut(&handle) {
        Some(repo) => match handle_mcp_message(raw, repo) {
            Some(reply) => {
                set_result_str(reply);
                1
            }
            None => {
                set_result_bytes(Vec::new());
                0
            }
        },
        None => set_error(format!("Unknown MemRepo handle: {handle}")),
    })
}
