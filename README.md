# SnapBox

[![CI](https://github.com/ninduwaraminecraft12-dotcom/snapbox/actions/workflows/ci.yml/badge.svg)](https://github.com/ninduwaraminecraft12-dotcom/snapbox/actions/workflows/ci.yml) [![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE) ![Zero Dependencies](https://img.shields.io/badge/dependencies-zero%20(std%20only)-brightgreen.svg)

**Instant content-addressed time-machine, Myers unified diff & surgical undo engine for AI coding agents.**

Built with **100% pure Rust (`std` only, zero external crates)**, a **zero-import WebAssembly core (`snapbox.wasm`)**, a dark-mode **Timeline & Diff Viewer UI**, CLI command guard, and an **MCP JSON-RPC 2.0 server** for Claude Code, Antigravity (AGY), Cursor, Codex, and Gemini CLI.

---

## Why SnapBox?

When an AI coding agent refactors 12 files and breaks your build, `git checkout .` wipes out your own uncommitted work too. SnapBox snapshots your working tree cleanly into a content-addressed SHA-256 store (`.snapbox/`), deduplicates unchanged blobs automatically, computes Myers unified line diffs, and lets you **surgically restore a single file** while creating an **auto-backup** before every restore.

## Features

- **SHA-256 Content-Addressed Store** — Unchanged files across snapshots share a single blob on disk.
- **Myers Unified Diff** — Fast, pure-Rust line-level diffing between any two snapshots or against `WORKTREE`, plus binary detection.
- **Surgical Single-File / Glob Restore** — Restore just `src/auth.rs` without touching unrelated edits. Every restore automatically creates a safety backup snapshot first.
- **Guard Mode** — Wrap any risky command with `snapbox guard --rollback-on-fail -- <cmd>`.
- **Dark-Mode Timeline UI** — Run `snapbox serve` to browse snapshots, inspect diffs, and trigger restores from your browser.
- **Zero-Import WASM + In-Memory Sandbox** — Works offline in Node.js, browsers, and edge runtimes with zero WASI/host imports.
- **MCP Server** — Exposes `snapbox_create`, `snapbox_list`, `snapbox_diff`, and `snapbox_restore`.

## Quick Start

```bash
# Create a checkpoint
node bin/snapbox.mjs snap "before auth refactor"

# Inspect history & deduplication savings
node bin/snapbox.mjs list
node bin/snapbox.mjs stats

# Diff HEAD vs live working tree
node bin/snapbox.mjs diff HEAD WORKTREE

# Surgically restore a single file (creates an auto-backup first)
node bin/snapbox.mjs restore HEAD src/auth.rs

# Launch interactive Timeline & Diff Viewer UI
node bin/snapbox.mjs serve --port 4747
```

## Guard Mode

```bash
node bin/snapbox.mjs guard --rollback-on-fail -- npm test
```

## MCP Configuration

```json
{
  "mcpServers": {
    "snapbox": {
      "command": "node",
      "args": ["/path/to/snapbox/bin/snapbox-mcp.mjs"],
      "env": {
        "SNAPBOX_DIR": "/path/to/your/project"
      }
    }
  }
}
```

## Building & Testing

```bash
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release
cargo build --target wasm32-unknown-unknown --profile wasm-release -p snapbox-wasm
cp target/wasm32-unknown-unknown/wasm-release/snapbox_wasm.wasm wasm/snapbox.wasm
npm test
```

## License

MIT
