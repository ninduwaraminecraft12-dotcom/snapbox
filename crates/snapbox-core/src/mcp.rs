//! Pure-Rust Model Context Protocol (MCP) JSON-RPC 2.0 router exposing
//! `snapbox_create`, `snapbox_list`, `snapbox_diff`, and `snapbox_restore`.

use crate::json::JsonValue;
use crate::model::SnapResult;
use crate::{CreateOptions, DiffOptions, RestoreOptions, SnapBoxBackend};

pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
pub const MCP_SERVER_NAME: &str = "snapbox-mcp";
pub const MCP_SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

pub const TOOL_CREATE: &str = "snapbox_create";
pub const TOOL_LIST: &str = "snapbox_list";
pub const TOOL_DIFF: &str = "snapbox_diff";
pub const TOOL_RESTORE: &str = "snapbox_restore";

#[derive(Debug, Clone)]
pub enum McpRouteOutcome {
    /// Immediate JSON-RPC response (e.g. `initialize`, `ping`, `tools/list`, or protocol error).
    Immediate(JsonValue),
    /// Notification requiring no response frame.
    NoReply,
    /// Validated `tools/call` invocation ready to be executed against a backend.
    ToolCall {
        id: JsonValue,
        name: String,
        arguments: JsonValue,
    },
}

pub fn mcp_tools_schema() -> JsonValue {
    JsonValue::Array(vec![
        JsonValue::object(vec![
            ("name".to_string(), JsonValue::Str(TOOL_CREATE.to_string())),
            (
                "description".to_string(),
                JsonValue::Str(
                    "Create an instant content-addressed workspace snapshot before risky edits or refactors. Deduplicates unchanged files via SHA-256."
                        .to_string(),
                ),
            ),
            (
                "inputSchema".to_string(),
                JsonValue::object(vec![
                    ("type".to_string(), JsonValue::Str("object".to_string())),
                    (
                        "properties".to_string(),
                        JsonValue::object(vec![
                            (
                                "label".to_string(),
                                JsonValue::object(vec![
                                    ("type".to_string(), JsonValue::Str("string".to_string())),
                                    (
                                        "description".to_string(),
                                        JsonValue::Str(
                                            "Human or agent label describing this checkpoint."
                                                .to_string(),
                                        ),
                                    ),
                                ]),
                            ),
                            (
                                "agent".to_string(),
                                JsonValue::object(vec![
                                    ("type".to_string(), JsonValue::Str("string".to_string())),
                                    (
                                        "description".to_string(),
                                        JsonValue::Str(
                                            "Agent identifier (e.g. claude-code, cursor, antigravity)."
                                                .to_string(),
                                        ),
                                    ),
                                ]),
                            ),
                            (
                                "kind".to_string(),
                                JsonValue::object(vec![
                                    ("type".to_string(), JsonValue::Str("string".to_string())),
                                    (
                                        "description".to_string(),
                                        JsonValue::Str(
                                            "Snapshot kind (checkpoint, pre-edit, milestone)."
                                                .to_string(),
                                        ),
                                    ),
                                ]),
                            ),
                        ]),
                    ),
                ]),
            ),
        ]),
        JsonValue::object(vec![
            ("name".to_string(), JsonValue::Str(TOOL_LIST.to_string())),
            (
                "description".to_string(),
                JsonValue::Str(
                    "List workspace snapshots in reverse chronological order with SHA-256 deduplication storage statistics."
                        .to_string(),
                ),
            ),
            (
                "inputSchema".to_string(),
                JsonValue::object(vec![
                    ("type".to_string(), JsonValue::Str("object".to_string())),
                    (
                        "properties".to_string(),
                        JsonValue::object(vec![(
                            "limit".to_string(),
                            JsonValue::object(vec![
                                ("type".to_string(), JsonValue::Str("integer".to_string())),
                                (
                                    "description".to_string(),
                                    JsonValue::Str(
                                        "Maximum number of snapshots to return (newest first)."
                                            .to_string(),
                                    ),
                                ),
                            ]),
                        )]),
                    ),
                ]),
            ),
        ]),
        JsonValue::object(vec![
            ("name".to_string(), JsonValue::Str(TOOL_DIFF.to_string())),
            (
                "description".to_string(),
                JsonValue::Str(
                    "Compute a Myers unified line diff between two snapshots or between a snapshot and the live working tree (WORKTREE)."
                        .to_string(),
                ),
            ),
            (
                "inputSchema".to_string(),
                JsonValue::object(vec![
                    ("type".to_string(), JsonValue::Str("object".to_string())),
                    (
                        "properties".to_string(),
                        JsonValue::object(vec![
                            (
                                "from".to_string(),
                                JsonValue::object(vec![
                                    ("type".to_string(), JsonValue::Str("string".to_string())),
                                    (
                                        "description".to_string(),
                                        JsonValue::Str(
                                            "Base snapshot ref (HEAD, HEAD~1, #1, snap_id, or WORKTREE). Defaults to HEAD."
                                                .to_string(),
                                        ),
                                    ),
                                ]),
                            ),
                            (
                                "to".to_string(),
                                JsonValue::object(vec![
                                    ("type".to_string(), JsonValue::Str("string".to_string())),
                                    (
                                        "description".to_string(),
                                        JsonValue::Str(
                                            "Target snapshot ref or WORKTREE. Defaults to WORKTREE."
                                                .to_string(),
                                        ),
                                    ),
                                ]),
                            ),
                            (
                                "paths".to_string(),
                                JsonValue::object(vec![
                                    ("type".to_string(), JsonValue::Str("array".to_string())),
                                    (
                                        "items".to_string(),
                                        JsonValue::object(vec![(
                                            "type".to_string(),
                                            JsonValue::Str("string".to_string()),
                                        )]),
                                    ),
                                    (
                                        "description".to_string(),
                                        JsonValue::Str(
                                            "Optional file paths or glob filters (e.g. [\"src/auth.rs\", \"**/*.ts\"])."
                                                .to_string(),
                                        ),
                                    ),
                                ]),
                            ),
                            (
                                "context_lines".to_string(),
                                JsonValue::object(vec![
                                    ("type".to_string(), JsonValue::Str("integer".to_string())),
                                    (
                                        "description".to_string(),
                                        JsonValue::Str(
                                            "Context lines around each diff hunk (default 3)."
                                                .to_string(),
                                        ),
                                    ),
                                ]),
                            ),
                        ]),
                    ),
                ]),
            ),
        ]),
        JsonValue::object(vec![
            ("name".to_string(), JsonValue::Str(TOOL_RESTORE.to_string())),
            (
                "description".to_string(),
                JsonValue::Str(
                    "Restore the entire workspace or surgically restore specific files/globs from a snapshot, with automatic pre-restore safety backup."
                        .to_string(),
                ),
            ),
            (
                "inputSchema".to_string(),
                JsonValue::object(vec![
                    ("type".to_string(), JsonValue::Str("object".to_string())),
                    (
                        "properties".to_string(),
                        JsonValue::object(vec![
                            (
                                "target".to_string(),
                                JsonValue::object(vec![
                                    ("type".to_string(), JsonValue::Str("string".to_string())),
                                    (
                                        "description".to_string(),
                                        JsonValue::Str(
                                            "Target snapshot reference to restore (HEAD, HEAD~1, #1, or snap_id)."
                                                .to_string(),
                                        ),
                                    ),
                                ]),
                            ),
                            (
                                "paths".to_string(),
                                JsonValue::object(vec![
                                    ("type".to_string(), JsonValue::Str("array".to_string())),
                                    (
                                        "items".to_string(),
                                        JsonValue::object(vec![(
                                            "type".to_string(),
                                            JsonValue::Str("string".to_string()),
                                        )]),
                                    ),
                                    (
                                        "description".to_string(),
                                        JsonValue::Str(
                                            "Optional file paths or globs for surgical partial restore. Omit to restore full workspace."
                                                .to_string(),
                                        ),
                                    ),
                                ]),
                            ),
                            (
                                "dry_run".to_string(),
                                JsonValue::object(vec![
                                    ("type".to_string(), JsonValue::Str("boolean".to_string())),
                                    (
                                        "description".to_string(),
                                        JsonValue::Str(
                                            "If true, preview planned file operations without modifying disk."
                                                .to_string(),
                                        ),
                                    ),
                                ]),
                            ),
                            (
                                "auto_backup".to_string(),
                                JsonValue::object(vec![
                                    ("type".to_string(), JsonValue::Str("boolean".to_string())),
                                    (
                                        "description".to_string(),
                                        JsonValue::Str(
                                            "Create an automatic safety snapshot before applying changes (default true)."
                                                .to_string(),
                                        ),
                                    ),
                                ]),
                            ),
                        ]),
                    ),
                    (
                        "required".to_string(),
                        JsonValue::Array(vec![JsonValue::Str("target".to_string())]),
                    ),
                ]),
            ),
        ]),
    ])
}

pub fn jsonrpc_result(id: JsonValue, result: JsonValue) -> JsonValue {
    JsonValue::object(vec![
        ("jsonrpc".to_string(), JsonValue::Str("2.0".to_string())),
        ("id".to_string(), id),
        ("result".to_string(), result),
    ])
}

pub fn jsonrpc_error(id: JsonValue, code: i64, message: impl Into<String>) -> JsonValue {
    JsonValue::object(vec![
        ("jsonrpc".to_string(), JsonValue::Str("2.0".to_string())),
        ("id".to_string(), id),
        (
            "error".to_string(),
            JsonValue::object(vec![
                ("code".to_string(), JsonValue::Int(code)),
                ("message".to_string(), JsonValue::Str(message.into())),
            ]),
        ),
    ])
}

pub fn wrap_tool_success(id: JsonValue, payload: JsonValue) -> JsonValue {
    let text = payload.to_pretty_string();
    jsonrpc_result(
        id,
        JsonValue::object(vec![
            (
                "content".to_string(),
                JsonValue::Array(vec![JsonValue::object(vec![
                    ("type".to_string(), JsonValue::Str("text".to_string())),
                    ("text".to_string(), JsonValue::Str(text)),
                ])]),
            ),
            ("structuredContent".to_string(), payload),
            ("isError".to_string(), JsonValue::Bool(false)),
        ]),
    )
}

pub fn wrap_tool_failure(id: JsonValue, err_msg: impl Into<String>) -> JsonValue {
    let msg = err_msg.into();
    jsonrpc_result(
        id,
        JsonValue::object(vec![
            (
                "content".to_string(),
                JsonValue::Array(vec![JsonValue::object(vec![
                    ("type".to_string(), JsonValue::Str("text".to_string())),
                    ("text".to_string(), JsonValue::Str(msg)),
                ])]),
            ),
            ("isError".to_string(), JsonValue::Bool(true)),
        ]),
    )
}

pub fn route_mcp_envelope(raw_json: &str) -> McpRouteOutcome {
    let parsed = match JsonValue::parse(raw_json) {
        Ok(v) => v,
        Err(e) => {
            return McpRouteOutcome::Immediate(jsonrpc_error(
                JsonValue::Null,
                -32700,
                format!("Parse error: {e}"),
            ));
        }
    };

    let has_id = parsed.get("id").is_some();
    let id = parsed.get("id").cloned().unwrap_or(JsonValue::Null);

    let Some(method) = parsed.get("method").and_then(JsonValue::as_str) else {
        return McpRouteOutcome::Immediate(jsonrpc_error(
            id,
            -32600,
            "Invalid Request: missing `method` string",
        ));
    };

    if !has_id || method.starts_with("notifications/") {
        return McpRouteOutcome::NoReply;
    }

    match method {
        "initialize" => {
            let client_version = parsed
                .get("params")
                .and_then(|p| p.get("protocolVersion"))
                .and_then(JsonValue::as_str)
                .unwrap_or(MCP_PROTOCOL_VERSION);
            let negotiated = if client_version.is_empty() {
                MCP_PROTOCOL_VERSION
            } else {
                client_version
            };
            McpRouteOutcome::Immediate(jsonrpc_result(
                id,
                JsonValue::object(vec![
                    (
                        "protocolVersion".to_string(),
                        JsonValue::Str(negotiated.to_string()),
                    ),
                    (
                        "capabilities".to_string(),
                        JsonValue::object(vec![("tools".to_string(), JsonValue::empty_object())]),
                    ),
                    (
                        "serverInfo".to_string(),
                        JsonValue::object(vec![
                            ("name".to_string(), JsonValue::Str(MCP_SERVER_NAME.to_string())),
                            (
                                "version".to_string(),
                                JsonValue::Str(MCP_SERVER_VERSION.to_string()),
                            ),
                        ]),
                    ),
                ]),
            ))
        }
        "ping" => McpRouteOutcome::Immediate(jsonrpc_result(id, JsonValue::empty_object())),
        "tools/list" => McpRouteOutcome::Immediate(jsonrpc_result(
            id,
            JsonValue::object(vec![("tools".to_string(), mcp_tools_schema())]),
        )),
        "tools/call" => {
            let Some(params) = parsed.get("params") else {
                return McpRouteOutcome::Immediate(jsonrpc_error(
                    id,
                    -32602,
                    "Missing `params` for tools/call",
                ));
            };
            let Some(name) = params.get("name").and_then(JsonValue::as_str) else {
                return McpRouteOutcome::Immediate(jsonrpc_error(
                    id,
                    -32602,
                    "Missing tool `name` in tools/call",
                ));
            };
            if !matches!(name, TOOL_CREATE | TOOL_LIST | TOOL_DIFF | TOOL_RESTORE) {
                return McpRouteOutcome::Immediate(jsonrpc_error(
                    id,
                    -32602,
                    format!("Unknown SnapBox MCP tool: `{name}`"),
                ));
            }
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(JsonValue::empty_object);
            McpRouteOutcome::ToolCall {
                id,
                name: name.to_string(),
                arguments,
            }
        }
        _ => McpRouteOutcome::Immediate(jsonrpc_error(
            id,
            -32601,
            format!("Method not found: `{method}`"),
        )),
    }
}

pub fn extract_path_filters(args: &JsonValue) -> Vec<String> {
    let mut filters = Vec::new();
    if let Some(arr) = args
        .get("paths")
        .or_else(|| args.get("filters"))
        .and_then(JsonValue::as_array)
    {
        for item in arr {
            if let Some(s) = item.as_str() {
                if !s.trim().is_empty() {
                    filters.push(s.trim().to_string());
                }
            }
        }
    }
    if let Some(single) = args
        .get("path")
        .or_else(|| args.get("filter"))
        .and_then(JsonValue::as_str)
    {
        if !single.trim().is_empty() {
            filters.push(single.trim().to_string());
        }
    }
    filters
}

pub fn execute_mcp_tool(
    backend: &mut dyn SnapBoxBackend,
    name: &str,
    args: &JsonValue,
) -> SnapResult<JsonValue> {
    match name {
        TOOL_CREATE => {
            let label = args
                .get("label")
                .and_then(JsonValue::as_str)
                .unwrap_or("checkpoint")
                .to_string();
            let agent = args
                .get("agent")
                .and_then(JsonValue::as_str)
                .unwrap_or("mcp-agent")
                .to_string();
            let kind = args
                .get("kind")
                .and_then(JsonValue::as_str)
                .unwrap_or("checkpoint")
                .to_string();
            let timestamp_ms = args.get("timestamp_ms").and_then(JsonValue::as_u64);
            let snap = backend.create_snapshot(CreateOptions {
                label,
                agent,
                kind,
                timestamp_ms,
            })?;
            Ok(snap.to_json(false))
        }
        TOOL_LIST => {
            let limit = args.get("limit").and_then(JsonValue::as_usize);
            let snaps = backend.list_snapshots(limit)?;
            let stats = backend.storage_stats()?;
            Ok(JsonValue::object(vec![
                (
                    "snapshots".to_string(),
                    JsonValue::Array(snaps.iter().map(|s| s.to_json(false)).collect()),
                ),
                ("storage".to_string(), stats.to_json()),
            ]))
        }
        TOOL_DIFF => {
            let from = args
                .get("from")
                .and_then(JsonValue::as_str)
                .map(ToString::to_string);
            let to = args
                .get("to")
                .and_then(JsonValue::as_str)
                .map(ToString::to_string);
            let filters = extract_path_filters(args);
            let context_lines = args
                .get("context_lines")
                .and_then(JsonValue::as_usize)
                .unwrap_or(3);
            let report = backend.diff(DiffOptions {
                from,
                to,
                filters,
                context_lines,
            })?;
            Ok(report.to_json())
        }
        TOOL_RESTORE => {
            let target = args
                .get("target")
                .or_else(|| args.get("snap_id"))
                .and_then(JsonValue::as_str)
                .unwrap_or("HEAD")
                .to_string();
            let filters = extract_path_filters(args);
            let dry_run = args
                .get("dry_run")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            let auto_backup = args
                .get("auto_backup")
                .and_then(JsonValue::as_bool)
                .unwrap_or(true);
            let timestamp_ms = args.get("timestamp_ms").and_then(JsonValue::as_u64);
            let res = backend.restore(RestoreOptions {
                target,
                filters,
                dry_run,
                auto_backup,
                timestamp_ms,
            })?;
            Ok(res.to_json())
        }
        _ => Err(crate::model::SnapBoxError::new(format!(
            "Unknown tool: {name}"
        ))),
    }
}

pub fn handle_mcp_message(raw_json: &str, backend: &mut dyn SnapBoxBackend) -> Option<String> {
    match route_mcp_envelope(raw_json) {
        McpRouteOutcome::NoReply => None,
        McpRouteOutcome::Immediate(resp) => Some(resp.to_compact_string()),
        McpRouteOutcome::ToolCall {
            id,
            name,
            arguments,
        } => {
            let resp = match execute_mcp_tool(backend, &name, &arguments) {
                Ok(payload) => wrap_tool_success(id, payload),
                Err(err) => wrap_tool_failure(id, err.to_string()),
            };
            Some(resp.to_compact_string())
        }
    }
}
