# Contributing to SnapBox

Thank you for helping improve **SnapBox**! We welcome bug reports, documentation fixes, test cases, and feature PRs.

## Guiding Principles

- **Zero external crates (`std` only)** in all Rust crates to keep builds fast, auditable, and supply-chain safe.
- **Zero-import WebAssembly** (`wasm32-unknown-unknown`) — no WASI or host imports required.
- **Strict clippy cleanliness**: `cargo clippy --workspace --all-targets -- -D warnings` must pass with 0 warnings.

## Local Verification

```bash
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release
cargo build --target wasm32-unknown-unknown --profile wasm-release -p snapbox-wasm
cp target/wasm32-unknown-unknown/wasm-release/snapbox_wasm.wasm wasm/snapbox.wasm
npm test
```

## Submitting a Pull Request

1. Fork the repository and create a branch from `main`.
2. Keep changes focused and include a test in `js/e2e_verify.mjs` when changing behavior.
3. Confirm CI checks pass and open your PR with a short summary.

## License

By contributing, you agree that your contributions will be licensed under the [MIT License](LICENSE).
