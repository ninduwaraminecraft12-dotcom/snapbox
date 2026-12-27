import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const DEFAULT_WASM_PATH = path.join(__dirname, "..", "wasm", "snapbox.wasm");

const DEFAULT_IGNORED_SEGMENTS = new Set([
  ".git", ".snapbox", ".hg", ".svn", "node_modules", "target", "dist", "build", "out",
  ".next", ".nuxt", ".turbo", ".cache", "__pycache__", ".venv", "venv",
]);

export async function loadSnapBoxWasm(wasmPath = DEFAULT_WASM_PATH) {
  const bytes = fs.readFileSync(wasmPath);
  const mod = new WebAssembly.Module(bytes);
  const imports = WebAssembly.Module.imports(mod);
  if (imports.length !== 0) {
    throw new Error(`Expected zero-import WASM module, got ${imports.length} imports`);
  }
  const instance = new WebAssembly.Instance(mod, {});
  const ex = instance.exports;
  const enc = new TextEncoder();
  const dec = new TextDecoder();

  function allocBytes(buf) {
    const u8 = buf instanceof Uint8Array ? buf : enc.encode(String(buf));
    const ptr = ex.wasm_alloc(u8.length);
    if (u8.length > 0) {
      new Uint8Array(ex.memory.buffer, ptr, u8.length).set(u8);
    }
    return [ptr, u8.length];
  }

  function readResultBytes() {
    const ptr = ex.wasm_result_ptr();
    const len = ex.wasm_result_len();
    return new Uint8Array(ex.memory.buffer.slice(ptr, ptr + len));
  }

  function readResultText() {
    return dec.decode(readResultBytes());
  }

  function readErrorText() {
    const ptr = ex.wasm_error_ptr();
    const len = ex.wasm_error_len();
    return dec.decode(new Uint8Array(ex.memory.buffer, ptr, len));
  }

  function callJson(fn, payload) {
    const [ptr, len] = allocBytes(JSON.stringify(payload));
    try {
      const rc = fn(ptr, len);
      if (rc !== 0) throw new Error(readErrorText());
      return JSON.parse(readResultText());
    } finally {
      ex.wasm_free(ptr, len);
    }
  }

  return {
    exports: ex,
    imports,
    sha256Hex(data) {
      const [ptr, len] = allocBytes(data);
      try {
        const rc = ex.wasm_sha256_hex(ptr, len);
        if (rc !== 0) throw new Error(readErrorText());
        return readResultText();
      } finally {
        ex.wasm_free(ptr, len);
      }
    },
    isBinary(data) {
      const [ptr, len] = allocBytes(data);
      try {
        return ex.wasm_is_binary(ptr, len) === 1;
      } finally {
        ex.wasm_free(ptr, len);
      }
    },
    filterWorkspacePaths(paths, ignoreText = "") {
      return callJson(ex.wasm_filter_workspace_paths, { paths, ignore_text: ignoreText });
    },
    filterMatchingPaths(paths, filters = []) {
      return callJson(ex.wasm_filter_matching_paths, { paths, filters });
    },
    buildSnapshot(req) {
      return callJson(ex.wasm_build_snapshot, req);
    },
    resolveSnapshot(snapshots, reference = "HEAD") {
      return callJson(ex.wasm_resolve_snapshot, { snapshots, reference });
    },
    diffPair({ path: relPath, oldBytes = null, newBytes = null, oldSha256 = null, newSha256 = null, contextLines = 3 }) {
      const meta = {
        path: relPath,
        has_old: oldBytes !== null,
        has_new: newBytes !== null,
        old_sha256: oldSha256,
        new_sha256: newSha256,
        context_lines: contextLines,
      };
      const [mPtr, mLen] = allocBytes(JSON.stringify(meta));
      const [oPtr, oLen] = allocBytes(oldBytes ?? new Uint8Array(0));
      const [nPtr, nLen] = allocBytes(newBytes ?? new Uint8Array(0));
      try {
        const rc = ex.wasm_diff_pair(mPtr, mLen, oPtr, oLen, nPtr, nLen);
        if (rc !== 0) throw new Error(readErrorText());
        return JSON.parse(readResultText());
      } finally {
        ex.wasm_free(mPtr, mLen);
        ex.wasm_free(oPtr, oLen);
        ex.wasm_free(nPtr, nLen);
      }
    },
    planRestore({ targetFiles, currentFiles, filters = [] }) {
      return callJson(ex.wasm_plan_restore, {
        target_files: targetFiles,
        current_files: currentFiles,
        filters,
      });
    },
    storageStats({ snapshots, physicalBlobs = {} }) {
      return callJson(ex.wasm_storage_stats, {
        snapshots,
        physical_blobs: physicalBlobs,
      });
    },
    mcpToolsSchema() {
      const rc = ex.wasm_mcp_tools_schema();
      if (rc !== 0) throw new Error(readErrorText());
      return JSON.parse(readResultText());
    },
    mcpRoute(rawMessage) {
      const [ptr, len] = allocBytes(rawMessage);
      try {
        const rc = ex.wasm_mcp_route(ptr, len);
        if (rc !== 0) throw new Error(readErrorText());
        return JSON.parse(readResultText());
      } finally {
        ex.wasm_free(ptr, len);
      }
    },
    mcpWrapResult({ id, ok, payload = null, error = null }) {
      return callJson(ex.wasm_mcp_wrap_result, { id, ok, payload, error });
    },
    createMemRepo() {
      const handle = ex.wasm_mem_new();
      return {
        handle,
        putFile(relPath, content) {
          const [pPtr, pLen] = allocBytes(relPath);
          const [dPtr, dLen] = allocBytes(content);
          try {
            const rc = ex.wasm_mem_put_file(handle, pPtr, pLen, dPtr, dLen);
            if (rc !== 0) throw new Error(readErrorText());
          } finally {
            ex.wasm_free(pPtr, pLen);
            ex.wasm_free(dPtr, dLen);
          }
        },
        deleteFile(relPath) {
          const [pPtr, pLen] = allocBytes(relPath);
          try {
            const rc = ex.wasm_mem_delete_file(handle, pPtr, pLen);
            if (rc < 0) throw new Error(readErrorText());
            return rc === 1;
          } finally {
            ex.wasm_free(pPtr, pLen);
          }
        },
        readFile(relPath) {
          const [pPtr, pLen] = allocBytes(relPath);
          try {
            const rc = ex.wasm_mem_read_file(handle, pPtr, pLen);
            if (rc !== 0) throw new Error(readErrorText());
            return readResultBytes();
          } finally {
            ex.wasm_free(pPtr, pLen);
          }
        },
        mcpHandle(rawMessage) {
          const [ptr, len] = allocBytes(rawMessage);
          try {
            const rc = ex.wasm_mem_mcp_handle(handle, ptr, len);
            if (rc < 0) throw new Error(readErrorText());
            if (rc === 0) return null;
            return readResultText();
          } finally {
            ex.wasm_free(ptr, len);
          }
        },
        free() {
          ex.wasm_mem_free(handle);
        },
      };
    },
  };
}

export class FsSnapBox {
  constructor(rootDir, wasm) {
    this.root = path.resolve(rootDir);
    this.wasm = wasm;
    this.metaDir = path.join(this.root, ".snapbox");
    this.blobsDir = path.join(this.metaDir, "blobs");
    this.snapsDir = path.join(this.metaDir, "snapshots");
  }

  ensureDirs() {
    fs.mkdirSync(this.blobsDir, { recursive: true });
    fs.mkdirSync(this.snapsDir, { recursive: true });
  }

  readIgnoreText() {
    const p = path.join(this.root, ".snapboxignore");
    return fs.existsSync(p) ? fs.readFileSync(p, "utf8") : "";
  }

  blobPath(sha256) {
    return path.join(this.blobsDir, sha256.slice(0, 2), sha256);
  }

  storeBlob(bytes) {
    this.ensureDirs();
    const sha = this.wasm.sha256Hex(bytes);
    const bp = this.blobPath(sha);
    if (!fs.existsSync(bp)) {
      fs.mkdirSync(path.dirname(bp), { recursive: true });
      fs.writeFileSync(bp, bytes);
    }
    return sha;
  }

  loadBlob(sha256) {
    const bp = this.blobPath(sha256);
    return fs.existsSync(bp) ? new Uint8Array(fs.readFileSync(bp)) : null;
  }

  listPhysicalBlobs() {
    const out = {};
    if (!fs.existsSync(this.blobsDir)) return out;
    for (const shard of fs.readdirSync(this.blobsDir, { withFileTypes: true })) {
      if (!shard.isDirectory()) continue;
      const sdir = path.join(this.blobsDir, shard.name);
      for (const f of fs.readdirSync(sdir, { withFileTypes: true })) {
        if (!f.isFile()) continue;
        out[f.name] = fs.statSync(path.join(sdir, f.name)).size;
      }
    }
    return out;
  }

  scanWorkspacePaths() {
    const candidates = [];
    const walk = (cur) => {
      const entries = fs.readdirSync(cur, { withFileTypes: true });
      for (const ent of entries) {
        if (ent.isSymbolicLink()) continue;
        const full = path.join(cur, ent.name);
        const rel = path.relative(this.root, full).replace(/\\/g, "/");
        if (ent.isDirectory()) {
          if (DEFAULT_IGNORED_SEGMENTS.has(ent.name)) continue;
          walk(full);
        } else if (ent.isFile()) {
          candidates.push(rel);
        }
      }
    };
    walk(this.root);
    return this.wasm.filterWorkspacePaths(candidates, this.readIgnoreText()).sort();
  }

  scanWorkspaceEntries(persistBlobs = false) {
    const relPaths = this.scanWorkspacePaths();
    const files = {};
    for (const rel of relPaths) {
      const full = path.join(this.root, rel);
      const bytes = new Uint8Array(fs.readFileSync(full));
      const sha256 = persistBlobs ? this.storeBlob(bytes) : this.wasm.sha256Hex(bytes);
      const isBinary = this.wasm.isBinary(bytes);
      files[rel] = {
        sha256,
        bytes: bytes.byteLength,
        binary: isBinary,
      };
    }
    return files;
  }

  loadSnapshotsAsc() {
    if (!fs.existsSync(this.snapsDir)) return [];
    const snaps = [];
    for (const name of fs.readdirSync(this.snapsDir)) {
      if (!name.endsWith(".json")) continue;
      try {
        snaps.push(JSON.parse(fs.readFileSync(path.join(this.snapsDir, name), "utf8")));
      } catch {
        // Skip corrupt snapshot entry.
      }
    }
    snaps.sort((a, b) => (a.seq ?? 0) - (b.seq ?? 0));
    return snaps;
  }

  listSnapshots(limit = null) {
    const desc = [...this.loadSnapshotsAsc()].reverse();
    return limit && limit > 0 ? desc.slice(0, limit) : desc;
  }

  getSnapshot(reference = "HEAD") {
    const snaps = this.loadSnapshotsAsc();
    if (snaps.length === 0) throw new Error("No snapshots found in workspace");
    const resolved = this.wasm.resolveSnapshot(snaps, reference);
    return snaps[resolved.index];
  }

  createSnapshot({ label = "checkpoint", agent = "cli", kind = "checkpoint", timestampMs = Date.now() } = {}) {
    this.ensureDirs();
    const snaps = this.loadSnapshotsAsc();
    const parent = snaps.length > 0 ? snaps[snaps.length - 1] : null;
    const seq = parent ? parent.seq + 1 : 1;
    const files = this.scanWorkspaceEntries(true);
    const snap = this.wasm.buildSnapshot({
      seq,
      label,
      agent,
      kind,
      timestamp_ms: timestampMs,
      parent,
      files,
    });
    const outName = `${String(seq).padStart(6, "0")}_${snap.snap_id}.json`;
    fs.writeFileSync(path.join(this.snapsDir, outName), JSON.stringify(snap, null, 2));
    return snap;
  }

  storageStats() {
    const snaps = this.loadSnapshotsAsc();
    return this.wasm.storageStats({
      snapshots: snaps,
      physicalBlobs: this.listPhysicalBlobs(),
    });
  }

  diff({ from = "HEAD", to = "WORKTREE", filters = [], contextLines = 3 } = {}) {
    const isRefWorktree = (r) => !r || String(r).toUpperCase() === "WORKTREE";
    const fromSnap = isRefWorktree(from) ? null : this.getSnapshot(from);
    const toSnap = isRefWorktree(to) ? null : this.getSnapshot(to);

    const fromFiles = fromSnap ? fromSnap.files : this.scanWorkspaceEntries(false);
    const toFiles = toSnap ? toSnap.files : this.scanWorkspaceEntries(false);

    const allPaths = [...new Set([...Object.keys(fromFiles), ...Object.keys(toFiles)])].sort();
    const selected = filters.length > 0 ? this.wasm.filterMatchingPaths(allPaths, filters) : allPaths;

    const files = [];
    let added = 0;
    let deleted = 0;
    let modified = 0;
    let insertions = 0;
    let deletions = 0;

    for (const rel of selected) {
      const fMeta = fromFiles[rel] ?? null;
      const tMeta = toFiles[rel] ?? null;
      if (fMeta && tMeta && fMeta.sha256 === tMeta.sha256) continue;

      const oldBytes = fMeta
        ? (fromSnap ? this.loadBlob(fMeta.sha256) : new Uint8Array(fs.readFileSync(path.join(this.root, rel))))
        : null;
      const newBytes = tMeta
        ? (toSnap ? this.loadBlob(tMeta.sha256) : new Uint8Array(fs.readFileSync(path.join(this.root, rel))))
        : null;

      const fd = this.wasm.diffPair({
        path: rel,
        oldBytes,
        newBytes,
        oldSha256: fMeta?.sha256 ?? null,
        newSha256: tMeta?.sha256 ?? null,
        contextLines,
      });
      files.push(fd);
      if (fd.status === "added") added += 1;
      else if (fd.status === "deleted") deleted += 1;
      else if (fd.status === "modified") modified += 1;
      insertions += fd.added_lines ?? 0;
      deletions += fd.deleted_lines ?? 0;
    }

    return {
      from_ref: fromSnap ? fromSnap.snap_id : "WORKTREE",
      to_ref: toSnap ? toSnap.snap_id : "WORKTREE",
      from: fromSnap ? fromSnap.snap_id : "WORKTREE",
      to: toSnap ? toSnap.snap_id : "WORKTREE",
      files_changed: files.length,
      added_files: added,
      deleted_files: deleted,
      modified_files: modified,
      total_added_lines: insertions,
      total_deleted_lines: deletions,
      insertions,
      deletions,
      files,
      unified: files.map((f) => f.unified || "").filter(Boolean).join("\n"),
    };
  }

  restore({ target = "HEAD", filters = [], dryRun = false, autoBackup = true, timestampMs = Date.now() } = {}) {
    const snap = this.getSnapshot(target);
    const currentFiles = this.scanWorkspaceEntries(false);
    const plan = this.wasm.planRestore({
      targetFiles: snap.files,
      currentFiles,
      filters,
    });

    let backupSnapId = null;
    if (!dryRun && autoBackup && plan.actions.length > 0) {
      const backup = this.createSnapshot({
        label: `auto-backup before restore to ${snap.snap_id}`,
        agent: "snapbox-safety",
        kind: "auto-backup",
        timestampMs,
      });
      backupSnapId = backup.snap_id;
    }

    if (!dryRun) {
      for (const act of plan.actions) {
        const abs = path.join(this.root, act.path);
        if (act.action === "delete") {
          if (fs.existsSync(abs)) fs.rmSync(abs, { force: true });
        } else {
          const entry = snap.files[act.path];
          if (!entry) throw new Error(`Missing manifest entry for ${act.path}`);
          const bytes = this.loadBlob(entry.sha256);
          if (!bytes) throw new Error(`Missing blob ${entry.sha256} for ${act.path}`);
          fs.mkdirSync(path.dirname(abs), { recursive: true });
          fs.writeFileSync(abs, bytes);
        }
      }
    }

    return {
      target_snap_id: snap.snap_id,
      dry_run: dryRun,
      backup_snap_id: backupSnapId,
      actions: plan.actions,
      restored_count: plan.restored_count ?? plan.actions.filter((a) => a.action !== "delete").length,
      deleted_count: plan.deleted_count ?? plan.actions.filter((a) => a.action === "delete").length,
      unchanged_count: plan.unchanged_count ?? 0,
    };
  }
}

export async function openSnapBox(rootDir = process.cwd(), wasmPath = DEFAULT_WASM_PATH) {
  const wasm = await loadSnapBoxWasm(wasmPath);
  return new FsSnapBox(rootDir, wasm);
}

export function formatBytes(n) {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KiB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MiB`;
}
