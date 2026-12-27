//! SnapBox CLI (`snapbox`): instant content-addressed time-machine, Myers unified diff,
//! surgical restore, command guard, interactive dark-mode HTTP UI server, and stdio MCP server.

use std::collections::BTreeMap;
use std::env;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{self, Command};

use snapbox_core::json::JsonValue;
use snapbox_core::mcp::handle_mcp_message;
use snapbox_core::model::{RestoreAction, SnapBoxError, SnapResult};
use snapbox_core::{CreateOptions, DiffOptions, FsRepo, RestoreOptions, SnapBoxBackend};

const WEB_INDEX_HTML: &str = include_str!("../../../web/index.html");
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if let Err(err) = run_cli(&args) {
        eprintln!("snapbox error: {err}");
        process::exit(1);
    }
}

fn print_help() {
    println!(
        "\
SnapBox v{VERSION} — Instant Time-Machine, Unified Diff & Surgical Undo Engine for AI Agents

USAGE:
  snapbox [GLOBAL_OPTIONS] <COMMAND> [ARGS...]

COMMANDS:
  snap [label]              Create an instant SHA-256 deduplicated workspace snapshot
  list                      List snapshot history and deduplication storage savings
  diff [from] [to]          Compute Myers unified line diff (defaults: HEAD -> WORKTREE)
  restore [snap] [paths...] Restore entire workspace or surgically restore specific files/globs
  guard [opts] -- <cmd...>  Snapshot before running a command; optional --rollback-on-fail
  serve                     Launch interactive dark-mode timeline & diff viewer HTTP UI
  mcp                       Run Model Context Protocol (MCP) JSON-RPC 2.0 server over stdio
  stats                     Show SHA-256 content-addressed storage deduplication metrics

GLOBAL OPTIONS:
  -C, --dir <path>          Target workspace directory (default: SNAPBOX_DIR or current dir)
      --json                Emit structured JSON output
  -h, --help                Show this help message
  -V, --version             Print version"
    );
}

fn default_workspace_dir() -> SnapResult<PathBuf> {
    if let Ok(val) = env::var("SNAPBOX_DIR") {
        if !val.trim().is_empty() {
            return Ok(PathBuf::from(val));
        }
    }
    Ok(env::current_dir()?)
}

fn run_cli(raw_args: &[String]) -> SnapResult<()> {
    if raw_args.is_empty() {
        print_help();
        return Ok(());
    }

    let mut workspace_dir: Option<PathBuf> = None;
    let mut global_json = false;
    let mut subcmd: Option<String> = None;
    let mut sub_args: Vec<String> = Vec::new();

    let mut i = 0usize;
    while i < raw_args.len() {
        let arg = &raw_args[i];
        if subcmd.is_none() {
            match arg.as_str() {
                "-h" | "--help" | "help" => {
                    print_help();
                    return Ok(());
                }
                "-V" | "--version" | "version" => {
                    println!("snapbox {VERSION}");
                    return Ok(());
                }
                "-C" | "--dir" => {
                    i += 1;
                    let dir = raw_args
                        .get(i)
                        .ok_or_else(|| SnapBoxError::new("Missing directory after -C/--dir"))?;
                    workspace_dir = Some(PathBuf::from(dir));
                }
                "--json" => {
                    global_json = true;
                }
                _ if arg.starts_with('-') => {
                    return Err(SnapBoxError::new(format!("Unknown global flag: {arg}")));
                }
                _ => {
                    subcmd = Some(arg.clone());
                }
            }
        } else {
            sub_args.push(arg.clone());
        }
        i += 1;
    }

    let Some(cmd) = subcmd else {
        print_help();
        return Ok(());
    };

    let mut root = match workspace_dir {
        Some(d) => d,
        None => default_workspace_dir()?,
    };

    if cmd != "guard" {
        let mut cleaned = Vec::new();
        let mut j = 0usize;
        while j < sub_args.len() {
            match sub_args[j].as_str() {
                "-C" | "--dir" => {
                    j += 1;
                    let dir = sub_args
                        .get(j)
                        .ok_or_else(|| SnapBoxError::new("Missing directory after -C/--dir"))?;
                    root = PathBuf::from(dir);
                }
                "--json" => {
                    global_json = true;
                }
                _ => cleaned.push(sub_args[j].clone()),
            }
            j += 1;
        }
        sub_args = cleaned;
    }

    match cmd.as_str() {
        "snap" | "create" => cmd_snap(&root, &sub_args, global_json),
        "list" | "ls" | "log" => cmd_list(&root, &sub_args, global_json),
        "diff" => cmd_diff(&root, &sub_args, global_json),
        "restore" | "undo" | "checkout" => cmd_restore(&root, &sub_args, global_json),
        "guard" => cmd_guard(&root, &sub_args, global_json),
        "serve" | "ui" | "web" => cmd_serve(&root, &sub_args),
        "mcp" => cmd_mcp(&root),
        "stats" => cmd_stats(&root, global_json),
        _ => Err(SnapBoxError::new(format!(
            "Unknown subcommand `{cmd}`. Run `snapbox --help` for usage."
        ))),
    }
}

fn cmd_snap(root: &Path, args: &[String], json_out: bool) -> SnapResult<()> {
    let mut label: Option<String> = None;
    let mut agent = "cli".to_string();
    let mut kind = "checkpoint".to_string();

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-m" | "--label" | "--message" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| SnapBoxError::new("Missing value after --label"))?;
                label = Some(val.clone());
            }
            "-a" | "--agent" => {
                i += 1;
                agent = args
                    .get(i)
                    .ok_or_else(|| SnapBoxError::new("Missing value after --agent"))?
                    .clone();
            }
            "-k" | "--kind" => {
                i += 1;
                kind = args
                    .get(i)
                    .ok_or_else(|| SnapBoxError::new("Missing value after --kind"))?
                    .clone();
            }
            "-h" | "--help" => {
                println!("Usage: snapbox snap [label] [-m|--label <text>] [--agent <name>] [--kind <kind>] [--json]");
                return Ok(());
            }
            other if other.starts_with('-') => {
                return Err(SnapBoxError::new(format!("Unknown flag for snap: {other}")));
            }
            pos => {
                label = Some(match label {
                    Some(prev) => format!("{prev} {pos}"),
                    None => pos.to_string(),
                });
            }
        }
        i += 1;
    }

    let mut repo = FsRepo::open(root)?;
    let snap = repo.create_snapshot(CreateOptions {
        label: label.unwrap_or_else(|| "checkpoint".to_string()),
        agent,
        kind,
        timestamp_ms: None,
    })?;

    if json_out {
        println!("{}", snap.to_json(false).to_pretty_string());
    } else {
        println!(
            "Created snapshot #{} ({}) [agent: {}, kind: {}]",
            snap.seq, snap.snap_id, snap.agent, snap.kind
        );
        println!("  label : {}", snap.label);
        println!("  tree  : {}", &snap.tree_hash[..16]);
        println!(
            "  files : {} total ({}) | +{} added, ~{} modified, -{} deleted, ={} unchanged",
            snap.stats.total_files,
            format_bytes(snap.stats.total_bytes),
            snap.stats.added,
            snap.stats.modified,
            snap.stats.deleted,
            snap.stats.unchanged
        );
    }
    Ok(())
}

fn cmd_list(root: &Path, args: &[String], json_out: bool) -> SnapResult<()> {
    let mut limit: Option<usize> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-n" | "--limit" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| SnapBoxError::new("Missing number after --limit"))?;
                limit = Some(
                    val.parse()
                        .map_err(|_| SnapBoxError::new(format!("Invalid --limit: {val}")))?,
                );
            }
            "-h" | "--help" => {
                println!("Usage: snapbox list [--limit <n>] [--json]");
                return Ok(());
            }
            other => {
                return Err(SnapBoxError::new(format!("Unknown flag for list: {other}")));
            }
        }
        i += 1;
    }

    let repo = FsRepo::open(root)?;
    let snaps = repo.list_snapshots(limit)?;
    let stats = repo.storage_stats()?;

    if json_out {
        let out = JsonValue::object(vec![
            (
                "snapshots".to_string(),
                JsonValue::Array(snaps.iter().map(|s| s.to_json(false)).collect()),
            ),
            ("storage".to_string(), stats.to_json()),
        ]);
        println!("{}", out.to_pretty_string());
        return Ok(());
    }

    if snaps.is_empty() {
        println!("No snapshots in {}. Run `snapbox snap \"initial\"` to create one.", root.display());
        return Ok(());
    }

    println!(
        "{:<5} {:<15} {:<13} {:<12} {:<16} {:<7} LABEL",
        "SEQ", "SNAP_ID", "AGENT", "KIND", "DELTA (+/~/-)", "FILES"
    );
    println!("{}", "-".repeat(86));
    for s in &snaps {
        let delta = format!("+{}/~{}/-{}", s.stats.added, s.stats.modified, s.stats.deleted);
        println!(
            "#{:<4} {:<15} {:<13} {:<12} {:<16} {:<7} {}",
            s.seq, s.snap_id, s.agent, s.kind, delta, s.stats.total_files, s.label
        );
    }
    println!("{}", "-".repeat(86));
    let pct = (stats.saved_percent_x100 as f64) / 100.0;
    println!(
        "Storage: {} unique SHA-256 blobs | {} physical vs {} logical ({:.1}% deduplication saved)",
        stats.unique_blobs,
        format_bytes(stats.physical_bytes),
        format_bytes(stats.logical_bytes),
        pct
    );
    Ok(())
}

fn cmd_diff(root: &Path, args: &[String], json_out: bool) -> SnapResult<()> {
    let mut refs: Vec<String> = Vec::new();
    let mut filters: Vec<String> = Vec::new();
    let mut context_lines = 3usize;
    let mut stat_only = false;
    let mut after_double_dash = false;

    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if after_double_dash {
            filters.push(arg.clone());
            i += 1;
            continue;
        }
        match arg.as_str() {
            "--" => {
                after_double_dash = true;
            }
            "-p" | "--path" | "--filter" => {
                i += 1;
                let pat = args
                    .get(i)
                    .ok_or_else(|| SnapBoxError::new("Missing pattern after --path/--filter"))?;
                filters.push(pat.clone());
            }
            "-U" | "--context" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| SnapBoxError::new("Missing number after --context"))?;
                context_lines = val
                    .parse()
                    .map_err(|_| SnapBoxError::new(format!("Invalid context lines: {val}")))?;
            }
            "--stat" => {
                stat_only = true;
            }
            "-h" | "--help" => {
                println!("Usage: snapbox diff [from] [to] [-p|--path <glob>...] [-U <n>] [--stat] [--json]");
                return Ok(());
            }
            other if other.starts_with('-') => {
                return Err(SnapBoxError::new(format!("Unknown flag for diff: {other}")));
            }
            pos => {
                if refs.len() < 2 {
                    refs.push(pos.to_string());
                } else {
                    filters.push(pos.to_string());
                }
            }
        }
        i += 1;
    }

    let (from, to) = match refs.len() {
        0 => (None, None),
        1 => (Some(refs[0].clone()), None),
        _ => (Some(refs[0].clone()), Some(refs[1].clone())),
    };

    let repo = FsRepo::open(root)?;
    let report = repo.diff(DiffOptions {
        from,
        to,
        filters,
        context_lines,
    })?;

    if json_out {
        println!("{}", report.to_json().to_pretty_string());
        return Ok(());
    }

    if report.files.is_empty() {
        println!("No differences between {} and {}.", report.from_ref, report.to_ref);
        return Ok(());
    }

    println!(
        "Diff {} -> {}: {} changed (+{} added, ~{} modified, -{} deleted) | +{} / -{} lines",
        report.from_ref,
        report.to_ref,
        report.files.len(),
        report.added_files,
        report.modified_files,
        report.deleted_files,
        report.total_added_lines,
        report.total_deleted_lines
    );

    if stat_only {
        for f in &report.files {
            println!(
                "  {:<9} {:<42} +{} / -{}",
                f.status.as_str(),
                f.path,
                f.added_lines,
                f.deleted_lines
            );
        }
    } else {
        print!("{}", report.unified);
    }
    Ok(())
}

fn cmd_restore(root: &Path, args: &[String], json_out: bool) -> SnapResult<()> {
    let mut target: Option<String> = None;
    let mut filters: Vec<String> = Vec::new();
    let mut dry_run = false;
    let mut auto_backup = true;
    let mut after_double_dash = false;

    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if after_double_dash {
            filters.push(arg.clone());
            i += 1;
            continue;
        }
        match arg.as_str() {
            "--" => {
                after_double_dash = true;
            }
            "-p" | "--path" | "--filter" => {
                i += 1;
                let pat = args
                    .get(i)
                    .ok_or_else(|| SnapBoxError::new("Missing pattern after --path/--filter"))?;
                filters.push(pat.clone());
            }
            "-n" | "--dry-run" => {
                dry_run = true;
            }
            "--no-backup" => {
                auto_backup = false;
            }
            "-h" | "--help" => {
                println!("Usage: snapbox restore [target_snap] [paths...] [-p|--path <glob>...] [--dry-run] [--no-backup] [--json]");
                return Ok(());
            }
            other if other.starts_with('-') => {
                return Err(SnapBoxError::new(format!("Unknown flag for restore: {other}")));
            }
            pos => {
                if target.is_none() {
                    target = Some(pos.to_string());
                } else {
                    filters.push(pos.to_string());
                }
            }
        }
        i += 1;
    }

    let mut repo = FsRepo::open(root)?;
    let res = repo.restore(RestoreOptions {
        target: target.unwrap_or_else(|| "HEAD".to_string()),
        filters,
        dry_run,
        auto_backup,
        timestamp_ms: None,
    })?;

    if json_out {
        println!("{}", res.to_json().to_pretty_string());
        return Ok(());
    }

    let mode = if res.dry_run { "Dry-run restore plan" } else { "Restored" };
    println!(
        "{mode} -> {}: {} created, {} overwritten, {} deleted, {} unchanged",
        res.target_snap_id,
        res.plan.created_count,
        res.plan.overwritten_count,
        res.plan.deleted_count,
        res.plan.unchanged_count
    );
    if let Some(bkp) = &res.backup_snap_id {
        println!("  safety backup snapshot: {bkp}");
    }
    for action in &res.plan.actions {
        match action {
            RestoreAction::Create { path, .. } => println!("  + create    {path}"),
            RestoreAction::Overwrite { path, .. } => println!("  ~ overwrite {path}"),
            RestoreAction::Delete { path, .. } => println!("  - delete    {path}"),
        }
    }
    Ok(())
}

fn cmd_guard(root: &Path, args: &[String], mut json_out: bool) -> SnapResult<()> {
    let mut workdir = root.to_path_buf();
    let mut label: Option<String> = None;
    let mut agent = "guard".to_string();
    let mut rollback_on_fail = false;
    let mut cmd_parts: Vec<String> = Vec::new();
    let mut in_cmd = false;

    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if in_cmd {
            cmd_parts.push(arg.clone());
            i += 1;
            continue;
        }
        match arg.as_str() {
            "--" => {
                in_cmd = true;
            }
            "-C" | "--dir" => {
                i += 1;
                let dir = args
                    .get(i)
                    .ok_or_else(|| SnapBoxError::new("Missing dir after -C/--dir"))?;
                workdir = PathBuf::from(dir);
            }
            "-m" | "--label" => {
                i += 1;
                label = Some(
                    args.get(i)
                        .ok_or_else(|| SnapBoxError::new("Missing value after --label"))?
                        .clone(),
                );
            }
            "-a" | "--agent" => {
                i += 1;
                agent = args
                    .get(i)
                    .ok_or_else(|| SnapBoxError::new("Missing value after --agent"))?
                    .clone();
            }
            "--rollback-on-fail" => {
                rollback_on_fail = true;
            }
            "--json" => {
                json_out = true;
            }
            "-h" | "--help" => {
                println!("Usage: snapbox guard [-m <label>] [--agent <name>] [--rollback-on-fail] -- <command> [args...]");
                return Ok(());
            }
            other if other.starts_with('-') => {
                return Err(SnapBoxError::new(format!("Unknown flag for guard: {other}")));
            }
            _ => {
                in_cmd = true;
                cmd_parts.push(arg.clone());
            }
        }
        i += 1;
    }

    if cmd_parts.is_empty() {
        return Err(SnapBoxError::new(
            "Missing guarded command. Usage: snapbox guard [--rollback-on-fail] -- <command> [args...]",
        ));
    }

    let cmd_summary = cmd_parts.join(" ");
    let mut repo = FsRepo::open(&workdir)?;
    let pre_snap = repo.create_snapshot(CreateOptions {
        label: label.unwrap_or_else(|| format!("pre-guard: {cmd_summary}")),
        agent: agent.clone(),
        kind: "guard-pre".to_string(),
        timestamp_ms: None,
    })?;

    if !json_out {
        eprintln!("[snapbox guard] pre-command snapshot: {}", pre_snap.snap_id);
    }

    let status = Command::new(&cmd_parts[0])
        .args(&cmd_parts[1..])
        .current_dir(&workdir)
        .status()
        .map_err(|e| SnapBoxError::new(format!("Failed to execute `{}`: {e}", cmd_parts[0])))?;

    let exit_code = status.code().unwrap_or(1);
    let mut rolled_back = false;
    let mut post_snap_id: Option<String> = None;

    if !status.success() && rollback_on_fail {
        repo.restore(RestoreOptions {
            target: pre_snap.snap_id.clone(),
            filters: Vec::new(),
            dry_run: false,
            auto_backup: true,
            timestamp_ms: None,
        })?;
        rolled_back = true;
        if !json_out {
            eprintln!(
                "[snapbox guard] command exited with {exit_code}; automatically rolled back to {}",
                pre_snap.snap_id
            );
        }
    } else if status.success() {
        let diff_after = repo.diff(DiffOptions {
            from: Some(pre_snap.snap_id.clone()),
            to: Some("WORKTREE".to_string()),
            filters: Vec::new(),
            context_lines: 0,
        })?;
        if !diff_after.files.is_empty() {
            let post = repo.create_snapshot(CreateOptions {
                label: format!("post-guard: {cmd_summary}"),
                agent,
                kind: "guard-post".to_string(),
                timestamp_ms: None,
            })?;
            post_snap_id = Some(post.snap_id);
        }
    } else if !json_out {
        eprintln!(
            "[snapbox guard] command failed (exit {exit_code}). Undo anytime with: snapbox restore {}",
            pre_snap.snap_id
        );
    }

    if json_out {
        let out = JsonValue::object(vec![
            ("pre_snap_id".to_string(), JsonValue::Str(pre_snap.snap_id)),
            (
                "post_snap_id".to_string(),
                match post_snap_id {
                    Some(id) => JsonValue::Str(id),
                    None => JsonValue::Null,
                },
            ),
            ("exit_code".to_string(), JsonValue::Int(i64::from(exit_code))),
            ("rolled_back".to_string(), JsonValue::Bool(rolled_back)),
        ]);
        println!("{}", out.to_pretty_string());
    }

    if exit_code != 0 {
        process::exit(exit_code);
    }
    Ok(())
}

fn cmd_stats(root: &Path, json_out: bool) -> SnapResult<()> {
    let repo = FsRepo::open(root)?;
    let stats = repo.storage_stats()?;
    if json_out {
        println!("{}", stats.to_json().to_pretty_string());
    } else {
        let pct = (stats.saved_percent_x100 as f64) / 100.0;
        println!("SnapBox Storage Deduplication ({})", root.display());
        println!("  snapshots      : {}", stats.snapshot_count);
        println!("  unique blobs   : {}", stats.unique_blobs);
        println!("  logical size   : {}", format_bytes(stats.logical_bytes));
        println!("  physical size  : {}", format_bytes(stats.physical_bytes));
        println!("  saved          : {} ({pct:.2}%)", format_bytes(stats.saved_bytes));
    }
    Ok(())
}

fn cmd_mcp(root: &Path) -> SnapResult<()> {
    let mut repo = FsRepo::open(root)?;
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = stdout.lock();

    loop {
        let mut line = String::new();
        let bytes_read = reader.read_line(&mut line)?;
        if bytes_read == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Some(rest) = trimmed
            .strip_prefix("Content-Length:")
            .or_else(|| trimmed.strip_prefix("content-length:"))
        {
            let content_len: usize = rest
                .trim()
                .parse()
                .map_err(|_| SnapBoxError::new("Invalid Content-Length header in MCP stream"))?;
            loop {
                let mut hdr = String::new();
                let n = reader.read_line(&mut hdr)?;
                if n == 0 || hdr == "\r\n" || hdr == "\n" {
                    break;
                }
            }
            let mut body_buf = vec![0u8; content_len];
            reader.read_exact(&mut body_buf)?;
            let body_str = String::from_utf8_lossy(&body_buf);
            if let Some(resp) = handle_mcp_message(&body_str, &mut repo) {
                write!(writer, "Content-Length: {}\r\n\r\n{}", resp.len(), resp)?;
                writer.flush()?;
            }
        } else if let Some(resp) = handle_mcp_message(trimmed, &mut repo) {
            writeln!(writer, "{resp}")?;
            writer.flush()?;
        }
    }
    Ok(())
}

fn cmd_serve(root: &Path, args: &[String]) -> SnapResult<()> {
    let mut host = "127.0.0.1".to_string();
    let mut port = 4747u16;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-p" | "--port" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| SnapBoxError::new("Missing port after --port"))?;
                port = val
                    .parse()
                    .map_err(|_| SnapBoxError::new(format!("Invalid port: {val}")))?;
            }
            "--host" => {
                i += 1;
                host = args
                    .get(i)
                    .ok_or_else(|| SnapBoxError::new("Missing host after --host"))?
                    .clone();
            }
            "-h" | "--help" => {
                println!("Usage: snapbox serve [--host 127.0.0.1] [--port 4747]");
                return Ok(());
            }
            other => {
                return Err(SnapBoxError::new(format!("Unknown flag for serve: {other}")));
            }
        }
        i += 1;
    }

    let addr = format!("{host}:{port}");
    let listener = TcpListener::bind(&addr)
        .map_err(|e| SnapBoxError::new(format!("Failed to bind HTTP server on {addr}: {e}")))?;
    let actual_addr = listener
        .local_addr()
        .map(|a| a.to_string())
        .unwrap_or(addr);
    println!("SnapBox Time-Machine UI listening at http://{actual_addr}");
    println!("Workspace: {}", root.display());

    for mut stream in listener.incoming().flatten() {
        let _ = handle_http_client(&mut stream, root);
    }
    Ok(())
}

fn handle_http_client(stream: &mut TcpStream, root: &Path) -> io::Result<()> {
    let cloned = stream.try_clone()?;
    let mut reader = BufReader::new(cloned);

    let mut req_line = String::new();
    if reader.read_line(&mut req_line)? == 0 {
        return Ok(());
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(());
    }
    let method = parts[0];
    let raw_target = parts[1];

    let mut content_len = 0usize;
    loop {
        let mut hdr = String::new();
        let n = reader.read_line(&mut hdr)?;
        if n == 0 || hdr == "\r\n" || hdr == "\n" {
            break;
        }
        if let Some((k, v)) = hdr.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
    }

    let mut body_bytes = vec![0u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut body_bytes)?;
    }
    let body_str = String::from_utf8_lossy(&body_bytes);

    let (path, query_map) = split_path_and_query(raw_target);

    if method == "GET" && (path == "/" || path == "/index.html") {
        return write_http_response(
            stream,
            200,
            "text/html; charset=utf-8",
            WEB_INDEX_HTML.as_bytes(),
        );
    }

    let mut repo = match FsRepo::open(root) {
        Ok(r) => r,
        Err(e) => {
            return write_json_error(stream, 500, &e.to_string());
        }
    };

    match (method, path) {
        ("GET", "/api/status" | "/api/snapshots") => {
            let snaps = match repo.list_snapshots(None) {
                Ok(s) => s,
                Err(e) => return write_json_error(stream, 500, &e.to_string()),
            };
            let storage = match repo.storage_stats() {
                Ok(st) => st,
                Err(e) => return write_json_error(stream, 500, &e.to_string()),
            };
            let head = snaps
                .first()
                .map(|s| JsonValue::Str(s.snap_id.clone()))
                .unwrap_or(JsonValue::Null);
            let payload = JsonValue::object(vec![
                (
                    "workspace".to_string(),
                    JsonValue::Str(root.display().to_string()),
                ),
                ("head".to_string(), head),
                (
                    "snapshots".to_string(),
                    JsonValue::Array(snaps.iter().map(|s| s.to_json(false)).collect()),
                ),
                ("storage".to_string(), storage.to_json()),
            ]);
            write_http_json(stream, 200, &payload)
        }
        ("GET", "/api/snapshot") => {
            let id = query_map
                .get("id")
                .map(String::as_str)
                .unwrap_or("HEAD");
            match repo.get_snapshot(id) {
                Ok(snap) => write_http_json(stream, 200, &snap.to_json(true)),
                Err(e) => write_json_error(stream, 404, &e.to_string()),
            }
        }
        ("GET", "/api/diff") => {
            let from = query_map.get("from").cloned();
            let to = query_map.get("to").cloned();
            let mut filters = Vec::new();
            if let Some(f) = query_map.get("filter") {
                if !f.trim().is_empty() {
                    filters.push(f.trim().to_string());
                }
            }
            let context_lines = query_map
                .get("context")
                .and_then(|c| c.parse().ok())
                .unwrap_or(3);
            match repo.diff(DiffOptions {
                from,
                to,
                filters,
                context_lines,
            }) {
                Ok(report) => write_http_json(stream, 200, &report.to_json()),
                Err(e) => write_json_error(stream, 400, &e.to_string()),
            }
        }
        ("POST", "/api/snap") => {
            let parsed = JsonValue::parse(&body_str).unwrap_or_else(|_| JsonValue::empty_object());
            let label = parsed
                .get("label")
                .and_then(JsonValue::as_str)
                .unwrap_or("web checkpoint")
                .to_string();
            let agent = parsed
                .get("agent")
                .and_then(JsonValue::as_str)
                .unwrap_or("web-ui")
                .to_string();
            let kind = parsed
                .get("kind")
                .and_then(JsonValue::as_str)
                .unwrap_or("checkpoint")
                .to_string();
            match repo.create_snapshot(CreateOptions {
                label,
                agent,
                kind,
                timestamp_ms: None,
            }) {
                Ok(snap) => write_http_json(stream, 200, &snap.to_json(false)),
                Err(e) => write_json_error(stream, 500, &e.to_string()),
            }
        }
        ("POST", "/api/restore") => {
            let parsed = match JsonValue::parse(&body_str) {
                Ok(v) => v,
                Err(e) => return write_json_error(stream, 400, &format!("Invalid JSON: {e}")),
            };
            let target = parsed
                .get("target")
                .and_then(JsonValue::as_str)
                .unwrap_or("HEAD")
                .to_string();
            let filters = snapbox_core::mcp::extract_path_filters(&parsed);
            let dry_run = parsed
                .get("dry_run")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            let auto_backup = parsed
                .get("auto_backup")
                .and_then(JsonValue::as_bool)
                .unwrap_or(true);
            match repo.restore(RestoreOptions {
                target,
                filters,
                dry_run,
                auto_backup,
                timestamp_ms: None,
            }) {
                Ok(res) => write_http_json(stream, 200, &res.to_json()),
                Err(e) => write_json_error(stream, 400, &e.to_string()),
            }
        }
        _ => write_json_error(stream, 404, "Not found"),
    }
}

fn split_path_and_query(raw_target: &str) -> (&str, BTreeMap<String, String>) {
    let mut params = BTreeMap::new();
    let Some((path, qs)) = raw_target.split_once('?') else {
        return (raw_target, params);
    };
    for pair in qs.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        params.insert(percent_decode(k), percent_decode(v));
    }
    (path, params)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn write_http_json(stream: &mut TcpStream, status: u16, val: &JsonValue) -> io::Result<()> {
    let body = val.to_compact_string();
    write_http_response(
        stream,
        status,
        "application/json; charset=utf-8",
        body.as_bytes(),
    )
}

fn write_json_error(stream: &mut TcpStream, status: u16, msg: &str) -> io::Result<()> {
    let payload = JsonValue::object(vec![("error".to_string(), JsonValue::Str(msg.to_string()))]);
    write_http_json(stream, status, &payload)
}

fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        _ => "Internal Server Error",
    };
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
