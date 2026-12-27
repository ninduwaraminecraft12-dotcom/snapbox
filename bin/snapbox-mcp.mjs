#!/usr/bin/env node
import path from "node:path";
import { fileURLToPath } from "node:url";
import { openSnapBox } from "../js/index.mjs";

function executeTool(box, name, args = {}) {
  switch (name) {
    case "snapbox_create":
      return box.createSnapshot({
        label: args.label || "mcp checkpoint",
        agent: args.agent || "mcp-agent",
        kind: args.kind || "checkpoint",
      });
    case "snapbox_list":
      return {
        snapshots: box.listSnapshots(args.limit ?? null),
        storage: box.storageStats(),
      };
    case "snapbox_diff":
      return box.diff({
        from: args.from || "HEAD",
        to: args.to || "WORKTREE",
        filters: Array.isArray(args.paths) ? args.paths : [],
        contextLines: args.context_lines ?? 3,
      });
    case "snapbox_restore":
      return box.restore({
        target: args.target || "HEAD",
        filters: Array.isArray(args.paths) ? args.paths : [],
        dryRun: Boolean(args.dry_run),
        autoBackup: args.auto_backup !== false,
      });
    default:
      throw new Error(`Unknown tool: ${name}`);
  }
}

export async function runMcpServer(workspaceDir = process.env.SNAPBOX_DIR || process.cwd()) {
  const box = await openSnapBox(workspaceDir);

  function handleMessage(raw) {
    const route = box.wasm.mcpRoute(raw);
    if (route.kind === "no_reply") return null;
    if (route.kind === "immediate") return route.response;
    try {
      const payload = executeTool(box, route.name, route.arguments || {});
      return JSON.stringify(box.wasm.mcpWrapResult({ id: route.id, ok: true, payload }));
    } catch (err) {
      return JSON.stringify(box.wasm.mcpWrapResult({ id: route.id, ok: false, error: String(err.message || err) }));
    }
  }

  let buffer = "";
  process.stdin.setEncoding("utf8");
  process.stdin.on("data", (chunk) => {
    buffer += chunk;
    while (buffer.length > 0) {
      const headerMatch = buffer.match(/^Content-Length:\s*(\d+)\r?\n\r?\n/i);
      if (headerMatch) {
        const len = Number(headerMatch[1]);
        const bodyStart = headerMatch[0].length;
        if (buffer.length < bodyStart + len) return;
        const body = buffer.slice(bodyStart, bodyStart + len);
        buffer = buffer.slice(bodyStart + len);
        const reply = handleMessage(body);
        if (reply) {
          const byteLen = Buffer.byteLength(reply, "utf8");
          process.stdout.write(`Content-Length: ${byteLen}\r\n\r\n${reply}`);
        }
        continue;
      }
      const nl = buffer.indexOf("\n");
      if (nl === -1) return;
      const line = buffer.slice(0, nl).trim();
      buffer = buffer.slice(nl + 1);
      if (!line) continue;
      const reply = handleMessage(line);
      if (reply) {
        process.stdout.write(`${reply}\n`);
      }
    }
  });
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  runMcpServer().catch((err) => {
    console.error(`snapbox-mcp error: ${err.message || err}`);
    process.exit(1);
  });
}
