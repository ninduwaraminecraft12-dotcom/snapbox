#!/usr/bin/env node
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { openSnapBox, formatBytes } from "../js/index.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const WEB_INDEX = path.join(__dirname, "..", "web", "index.html");

function printHelp() {
  console.log(`SnapBox v0.1.0 — Instant Time-Machine, Unified Diff & Surgical Undo Engine

USAGE:
  snapbox [-C <dir>] [--json] <COMMAND> [ARGS...]

COMMANDS:
  snap [label]              Create an instant SHA-256 deduplicated snapshot
  list [--limit N]          List snapshot history & deduplication metrics
  diff [from] [to]          Compute Myers unified diff (default: HEAD -> WORKTREE)
  restore [snap] [paths...] Full or surgical single-file restore with auto-backup
  guard [--rollback-on-fail] -- <cmd...>
                            Snapshot before running a command
  stats                     Show SHA-256 storage deduplication statistics
  serve [--port 4747]       Launch dark-mode Timeline & Diff Viewer HTTP UI
  mcp                       Run stdio JSON-RPC 2.0 MCP server`);
}

function parseGlobal(argv) {
  let dir = process.env.SNAPBOX_DIR || process.cwd();
  let json = false;
  let i = 0;
  while (i < argv.length) {
    const a = argv[i];
    if (a === "-C" || a === "--dir") {
      dir = argv[++i];
    } else if (a === "--json") {
      json = true;
    } else if (a === "-h" || a === "--help") {
      return { help: true };
    } else {
      break;
    }
    i += 1;
  }
  const rest = argv.slice(i);
  if (rest.length === 0) return { help: true };
  return { dir, json, cmd: rest[0], args: rest.slice(1) };
}

function readJsonBody(req) {
  return new Promise((resolve) => {
    let raw = "";
    req.on("data", (chunk) => { raw += chunk; });
    req.on("end", () => {
      try {
        resolve(raw ? JSON.parse(raw) : {});
      } catch {
        resolve({});
      }
    });
  });
}

function sendJson(res, status, obj) {
  res.writeHead(status, { "Content-Type": "application/json; charset=utf-8" });
  res.end(JSON.stringify(obj));
}

async function main() {
  const parsed = parseGlobal(process.argv.slice(2));
  if (parsed.help) {
    printHelp();
    return;
  }

  const { dir, json, cmd, args } = parsed;
  if (cmd === "mcp") {
    const { runMcpServer } = await import("./snapbox-mcp.mjs");
    await runMcpServer(dir);
    return;
  }

  const box = await openSnapBox(dir);

  if (cmd === "snap" || cmd === "snapshot" || cmd === "create") {
    let agent = "cli";
    let kind = "checkpoint";
    const labelParts = [];
    for (let i = 0; i < args.length; i += 1) {
      if (args[i] === "--agent") agent = args[++i];
      else if (args[i] === "--kind") kind = args[++i];
      else if (args[i] === "--json") continue;
      else labelParts.push(args[i]);
    }
    const label = labelParts.join(" ").trim() || "checkpoint";
    const snap = box.createSnapshot({ label, agent, kind });
    if (json || args.includes("--json")) {
      console.log(JSON.stringify(snap, null, 2));
    } else {
      console.log(`Created snapshot #${snap.seq} ${snap.snap_id} — ${snap.label}`);
      console.log(`  files: ${Object.keys(snap.files).length} | agent: ${snap.agent}`);
    }
    return;
  }

  if (cmd === "list" || cmd === "ls") {
    let limit = null;
    for (let i = 0; i < args.length; i += 1) {
      if (args[i] === "--limit") limit = Number(args[++i]);
    }
    const snaps = box.listSnapshots(limit);
    const storage = box.storageStats();
    if (json || args.includes("--json")) {
      console.log(JSON.stringify({ snapshots: snaps, storage }, null, 2));
    } else if (snaps.length === 0) {
      console.log("No snapshots yet. Run: snapbox snap \"initial\"");
    } else {
      for (const s of snaps) {
        console.log(`#${s.seq}\t${s.snap_id}\t[${s.agent}]\t${s.label}`);
      }
      const pct = Number(storage.saved_percent ?? 0).toFixed(2);
      console.log(`Storage: ${formatBytes(storage.physical_bytes)} physical / ${formatBytes(storage.logical_bytes)} logical (${pct}% saved)`);
    }
    return;
  }

  if (cmd === "diff") {
    const positionals = args.filter((a) => !a.startsWith("-"));
    const from = positionals[0] ?? "HEAD";
    const to = positionals[1] ?? "WORKTREE";
    const report = box.diff({ from, to });
    if (json || args.includes("--json")) {
      console.log(JSON.stringify(report, null, 2));
    } else {
      console.log(`Diff ${report.from} -> ${report.to}: ${report.files_changed} file(s) changed (+${report.insertions} -${report.deletions})`);
      for (const f of report.files) {
        console.log(`--- a/${f.path}`);
        console.log(`+++ b/${f.path} [${f.status}]`);
        if (f.unified) console.log(f.unified);
      }
    }
    return;
  }

  if (cmd === "restore" || cmd === "undo") {
    const dryRun = args.includes("--dry-run");
    const autoBackup = !args.includes("--no-backup");
    const pos = args.filter((a) => !a.startsWith("-"));
    const target = pos[0] ?? "HEAD";
    const filters = pos.slice(1);
    const result = box.restore({ target, filters, dryRun, autoBackup });
    if (json || args.includes("--json")) {
      console.log(JSON.stringify(result, null, 2));
    } else {
      console.log(`${dryRun ? "[DRY RUN] " : ""}Restored to ${result.target_snap_id}: ${result.restored_count} restored, ${result.deleted_count} deleted`);
      if (result.backup_snap_id) {
        console.log(`  safety backup: ${result.backup_snap_id}`);
      }
    }
    return;
  }

  if (cmd === "stats") {
    const stats = box.storageStats();
    if (json || args.includes("--json")) {
      console.log(JSON.stringify(stats, null, 2));
    } else {
      const pct = Number(stats.saved_percent ?? 0).toFixed(2);
      console.log(`SnapBox Storage Deduplication (${box.root})`);
      console.log(`  snapshots      : ${stats.snapshot_count}`);
      console.log(`  unique blobs   : ${stats.unique_blobs}`);
      console.log(`  logical size   : ${formatBytes(stats.logical_bytes)}`);
      console.log(`  physical size  : ${formatBytes(stats.physical_bytes)}`);
      console.log(`  saved          : ${formatBytes(stats.saved_bytes)} (${pct}%)`);
    }
    return;
  }

  if (cmd === "guard") {
    const sep = args.indexOf("--");
    const optArgs = sep >= 0 ? args.slice(0, sep) : [];
    const cmdArgs = sep >= 0 ? args.slice(sep + 1) : args;
    if (cmdArgs.length === 0) throw new Error("Usage: snapbox guard [--rollback-on-fail] -- <command...>");
    const rollbackOnFail = optArgs.includes("--rollback-on-fail");
    const pre = box.createSnapshot({
      label: `pre-guard: ${cmdArgs.join(" ")}`,
      agent: "snapbox-guard",
      kind: "pre-edit",
    });
    const proc = spawnSync(cmdArgs[0], cmdArgs.slice(1), {
      cwd: box.root,
      stdio: "inherit",
      shell: process.platform === "win32",
    });
    const code = proc.status ?? 1;
    let rolledBack = false;
    if (code !== 0 && rollbackOnFail) {
      box.restore({ target: pre.snap_id, autoBackup: false });
      rolledBack = true;
    }
    if (json) {
      console.log(JSON.stringify({ pre_snap_id: pre.snap_id, exit_code: code, rolled_back: rolledBack }, null, 2));
    } else if (code !== 0) {
      console.error(`[snapbox guard] exit ${code}. Undo with: snapbox restore ${pre.snap_id}`);
    }
    process.exit(code);
  }

  if (cmd === "serve") {
    let port = 4747;
    let host = "127.0.0.1";
    for (let i = 0; i < args.length; i += 1) {
      if (args[i] === "-p" || args[i] === "--port") port = Number(args[++i]);
      else if (args[i] === "--host") host = args[++i];
    }
    const server = createSnapBoxServer(box);
    server.listen(port, host, () => {
      const addr = server.address();
      console.log(`SnapBox Time-Machine UI listening at http://${host}:${addr.port}`);
      console.log(`Workspace: ${box.root}`);
    });
    return;
  }

  throw new Error(`Unknown command: ${cmd}`);
}

export function createSnapBoxServer(box) {
  const html = fs.readFileSync(WEB_INDEX, "utf8");
  return http.createServer(async (req, res) => {
    const url = new URL(req.url || "/", "http://127.0.0.1");
    try {
      if (req.method === "GET" && (url.pathname === "/" || url.pathname === "/index.html")) {
        res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
        res.end(html);
        return;
      }
      if (req.method === "GET" && (url.pathname === "/api/status" || url.pathname === "/api/snapshots")) {
        const snapshots = box.listSnapshots(null);
        const storage = box.storageStats();
        sendJson(res, 200, {
          workspace: box.root,
          head: snapshots[0]?.snap_id ?? null,
          snapshots,
          storage,
        });
        return;
      }
      if (req.method === "GET" && url.pathname === "/api/snapshot") {
        const snap = box.getSnapshot(url.searchParams.get("id") || "HEAD");
        sendJson(res, 200, snap);
        return;
      }
      if (req.method === "GET" && url.pathname === "/api/diff") {
        const filter = url.searchParams.get("filter");
        const report = box.diff({
          from: url.searchParams.get("from") || "HEAD",
          to: url.searchParams.get("to") || "WORKTREE",
          filters: filter ? [filter] : [],
          contextLines: Number(url.searchParams.get("context") || "3"),
        });
        sendJson(res, 200, report);
        return;
      }
      if (req.method === "POST" && url.pathname === "/api/snap") {
        const body = await readJsonBody(req);
        const snap = box.createSnapshot({
          label: body.label || "web checkpoint",
          agent: body.agent || "web-ui",
          kind: body.kind || "checkpoint",
        });
        sendJson(res, 200, snap);
        return;
      }
      if (req.method === "POST" && url.pathname === "/api/restore") {
        const body = await readJsonBody(req);
        const result = box.restore({
          target: body.target || "HEAD",
          filters: Array.isArray(body.paths) ? body.paths : [],
          dryRun: Boolean(body.dry_run),
          autoBackup: body.auto_backup !== false,
        });
        sendJson(res, 200, result);
        return;
      }
      sendJson(res, 404, { error: "Not found" });
    } catch (err) {
      sendJson(res, 400, { error: String(err.message || err) });
    }
  });
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((err) => {
    console.error(`snapbox error: ${err.message || err}`);
    process.exit(1);
  });
}
