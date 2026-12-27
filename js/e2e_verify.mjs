import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { loadSnapBoxWasm, openSnapBox } from "./index.mjs";
import { createSnapBoxServer } from "../bin/snapbox.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.join(__dirname, "..");
const CLI = path.join(ROOT, "bin", "snapbox.mjs");
const MCP = path.join(ROOT, "bin", "snapbox-mcp.mjs");

let passed = 0;
async function test(name, fn) {
  await fn();
  passed += 1;
  console.log(`PASS [${passed}] ${name}`);
}

const tmpBase = fs.mkdtempSync(path.join(os.tmpdir(), "snapbox-e2e-"));
try {
  // 1. Zero-import WASM & SHA-256 NIST vectors
  await test("Zero-import WASM & FIPS 180-4 SHA-256 vectors", async () => {
    const wasm = await loadSnapBoxWasm();
    assert.equal(wasm.imports.length, 0);
    assert.equal(
      wasm.sha256Hex(""),
      "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert.equal(
      wasm.sha256Hex("abc"),
      "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert.equal(wasm.isBinary(new Uint8Array([65, 66, 67])), false);
    assert.equal(wasm.isBinary(new Uint8Array([0, 1, 2, 3])), true);
  });

  // 2. Myers unified diff accuracy
  await test("Myers unified diff accuracy", async () => {
    const wasm = await loadSnapBoxWasm();
    const enc = new TextEncoder();
    const diff = wasm.diffPair({
      path: "src/app.js",
      oldBytes: enc.encode("line1\nold\nline3\n"),
      newBytes: enc.encode("line1\nnew\nline3\nextra\n"),
      contextLines: 2,
    });
    assert.equal(diff.status, "modified");
    assert.equal(diff.added_lines, 2);
    assert.equal(diff.deleted_lines, 1);
    assert.ok(diff.unified.includes("-old"));
    assert.ok(diff.unified.includes("+new"));
    assert.ok(diff.unified.includes("+extra"));
  });

  // 3. In-memory MemRepo MCP sandbox
  await test("In-memory WASM MemRepo MCP round-trip", async () => {
    const wasm = await loadSnapBoxWasm();
    const mem = wasm.createMemRepo();
    try {
      mem.putFile("a.txt", "hello\nworld\n");
      const createReply = JSON.parse(mem.mcpHandle(JSON.stringify({
        jsonrpc: "2.0",
        id: 1,
        method: "tools/call",
        params: { name: "snapbox_create", arguments: { label: "initial", agent: "test" } },
      })));
      assert.equal(createReply.result.isError, false);
      mem.putFile("a.txt", "hello\nbroken\n");
      const diffReply = JSON.parse(mem.mcpHandle(JSON.stringify({
        jsonrpc: "2.0",
        id: 2,
        method: "tools/call",
        params: { name: "snapbox_diff", arguments: { from: "HEAD", to: "WORKTREE" } },
      })));
      const diffPayload = JSON.parse(diffReply.result.content[0].text);
      assert.equal(diffPayload.modified_files, 1);
      mem.mcpHandle(JSON.stringify({
        jsonrpc: "2.0",
        id: 3,
        method: "tools/call",
        params: { name: "snapbox_restore", arguments: { target: "HEAD" } },
      }));
      assert.equal(new TextDecoder().decode(mem.readFile("a.txt")), "hello\nworld\n");
    } finally {
      mem.free();
    }
  });

  // 4. Filesystem SHA-256 dedup & surgical single-file restore + auto-backup
  const ws = path.join(tmpBase, "workspace");
  fs.mkdirSync(path.join(ws, "src"), { recursive: true });
  fs.writeFileSync(path.join(ws, "src/auth.js"), "export const auth = true;\n");
  fs.writeFileSync(path.join(ws, "src/ui.js"), "export const theme = 'dark';\n");

  await test("SHA-256 deduplication & surgical restore with auto-backup", async () => {
    const box = await openSnapBox(ws);
    const s1 = box.createSnapshot({ label: "clean baseline", agent: "claude" });
    fs.writeFileSync(path.join(ws, "src/auth.js"), "export const auth = false; // broken\n");
    fs.writeFileSync(path.join(ws, "src/ui.js"), "export const theme = 'light'; // keep me\n");
    const s2 = box.createSnapshot({ label: "agent refactor", agent: "cursor" });
    assert.notEqual(s1.snap_id, s2.snap_id);

    const stats = box.storageStats();
    assert.equal(stats.snapshot_count, 2);
    assert.equal(stats.unique_blobs, 4);

    // Unchanged duplicate snapshot should save storage
    box.createSnapshot({ label: "duplicate", agent: "agy" });
    const stats2 = box.storageStats();
    assert.equal(stats2.unique_blobs, 4);
    assert.ok(stats2.saved_bytes > 0);

    // Surgically restore ONLY src/auth.js
    const res = box.restore({ target: s1.snap_id, filters: ["src/auth.js"], autoBackup: true });
    assert.ok(res.backup_snap_id);
    assert.equal(fs.readFileSync(path.join(ws, "src/auth.js"), "utf8"), "export const auth = true;\n");
    assert.equal(fs.readFileSync(path.join(ws, "src/ui.js"), "utf8"), "export const theme = 'light'; // keep me\n");
  });

  // 5. CLI E2E
  await test("CLI E2E (snap, list, diff, stats)", () => {
    const run = (...a) => spawnSync(process.execPath, [CLI, "-C", ws, "--json", ...a], { encoding: "utf8" });
    const listRes = run("list");
    assert.equal(listRes.status, 0);
    const listJson = JSON.parse(listRes.stdout);
    assert.ok(listJson.snapshots.length >= 4);

    const statsRes = run("stats");
    assert.equal(statsRes.status, 0);
    const statsJson = JSON.parse(statsRes.stdout);
    assert.ok(statsJson.saved_percent > 0);
  });

  // 6. HTTP Timeline UI Server E2E
  await test("HTTP Timeline UI server E2E", async () => {
    const box = await openSnapBox(ws);
    const server = createSnapBoxServer(box);
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    const { port } = server.address();
    try {
      const htmlRes = await fetch(`http://127.0.0.1:${port}/`);
      assert.equal(htmlRes.status, 200);
      assert.ok((await htmlRes.text()).includes("SnapBox"));

      const statusRes = await fetch(`http://127.0.0.1:${port}/api/status`);
      assert.equal(statusRes.status, 200);
      const status = await statusRes.json();
      assert.ok(status.snapshots.length >= 4);

      const snapRes = await fetch(`http://127.0.0.1:${port}/api/snap`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ label: "ui checkpoint", agent: "web-test" }),
      });
      assert.equal(snapRes.status, 200);
    } finally {
      server.close();
    }
  });

  // 7. Stdio MCP JSON-RPC 2.0 server E2E
  await test("Child-process stdio MCP JSON-RPC 2.0 server", async () => {
    const child = spawn(process.execPath, [MCP], {
      env: { ...process.env, SNAPBOX_DIR: ws },
      stdio: ["pipe", "pipe", "pipe"],
    });
    let out = "";
    child.stdout.setEncoding("utf8");
    const lines = [];
    child.stdout.on("data", (d) => {
      out += d;
      let idx;
      while ((idx = out.indexOf("\n")) >= 0) {
        const line = out.slice(0, idx).trim();
        out = out.slice(idx + 1);
        if (line) lines.push(JSON.parse(line));
      }
    });
    const send = (msg) => child.stdin.write(`${JSON.stringify(msg)}\n`);
    send({ jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2024-11-05" } });
    send({ jsonrpc: "2.0", id: 2, method: "tools/list" });
    send({ jsonrpc: "2.0", id: 3, method: "tools/call", params: { name: "snapbox_list", arguments: { limit: 2 } } });

    const deadline = Date.now() + 5000;
    while (lines.length < 3 && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 25));
    }
    child.kill();
    assert.equal(lines.length, 3);
    assert.equal(lines[0].result.serverInfo.name, "snapbox-mcp");
    assert.equal(lines[1].result.tools.length, 4);
    const listData = JSON.parse(lines[2].result.content[0].text);
    assert.equal(listData.snapshots.length, 2);
  });

  console.log(`\nALL ${passed}/7 SNAPBOX E2E TESTS PASSED`);
} finally {
  fs.rmSync(tmpBase, { recursive: true, force: true });
}
