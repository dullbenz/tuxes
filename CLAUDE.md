# tuxes — Agent Instructions

## Project Overview

tuxes is a Rust-based monorepo productivity platform. It aims to outperform tools like Nx and Turborepo through parallel computation, deterministic correctness, and AI-native extensibility.

## Workspace Structure

```
tuxes/
├── Cargo.toml              # Workspace root — all deps declared here
├── CLAUDE.md               # This file — agent instructions
├── crates/
│   ├── tuxes-hash/         # BLAKE3 parallel file scanner & Merkle tree
│   └── tuxes-cli/          # Binary crate (CLI entrypoint)
├── plans/                  # Implementation plans (do not modify)
└── docs/                   # Documentation and research
```

## Development Standards

### Adding new crates

1. Create `crates/<crate-name>/` with `Cargo.toml` and `src/lib.rs` (or `src/main.rs` for binaries).
2. Declare **all** external dependencies in the workspace `[workspace.dependencies]` table in the root `Cargo.toml`.
3. Reference them in the crate's `Cargo.toml` with `<dep>.workspace = true`.
4. Add internal crate references to `[workspace.dependencies]` too (e.g. `tuxes-hash = { path = "crates/tuxes-hash" }`).

### Code style

- **Edition:** 2024 (Rust 1.85+).
- **Formatting:** `cargo fmt` — no custom rustfmt config; use defaults.
- **Linting:** `cargo clippy --workspace --all-targets -- -D warnings` must pass with zero warnings.
- **Error handling:** Use `thiserror` for library error types. Avoid `anyhow` in library crates (ok in CLI).
- **Logging:** Use `tracing` (not `log`).
- **Parallelism:** Use `rayon` for CPU-bound parallel work. Use `tokio` only when async I/O is needed.
- **Serialization:** Use `serde` with derive macros.
- Keep functions small. Prefer explicit types over `impl Trait` in public APIs.

### Testing approach (TDD)

1. **Write tests first** — every new module should have a `#[cfg(test)] mod tests` block.
2. **Unit tests** live in the same file as the code they test (`mod tests` at the bottom).
3. **Integration tests** go in `crates/<crate>/tests/` when testing cross-module behaviour.
4. **Benchmarks** use `criterion` and go in `crates/<crate>/benches/`.
5. Use `tempfile::TempDir` for filesystem tests — never write to real project directories.
6. Tests must be deterministic: no timing-dependent assertions, no network calls.

### Verification checklist (run before marking work complete)

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

All three must pass. If any fails, fix before proceeding.

## Architecture Decisions

- **Graph model:** DICE (Dynamic Incremental Computation Engine) — single unified graph.
- **State management:** Memory-mapped files via `memmap2`, no daemon process.
- **Hashing:** BLAKE3 with parallel Merkle trees for content-addressable fingerprinting.
- **Plugin isolation:** WASM via Extism (planned Phase 4).
- **Distributed execution:** Bazel REAPI v2 (planned Phase 3).

## Crate Responsibilities

### `tuxes-hash`
- Parallel file scanning with `ignore` crate (respects `.gitignore`).
- BLAKE3 content hashing of files (includes executable bit on Unix for `chmod +x` detection).
- Merkle tree construction with deterministic directory hashing (children sorted by path).
- Tree diffing for change detection.
- Public API: `scan()`, `scan_with_options()`, `MerkleTree`, `NodeHash`, `ScanOptions`.

### `tuxes-cli`
- Binary entrypoint. Parses CLI args with `clap` (derive API).
- Delegates all logic to library crates.

## Implementation Phases

See `plans/RBE-IMPLEMENTATION-PLAN.md` for the full roadmap. Current status:

- [x] Phase 1.1 — BLAKE3 Parallel File Scanner
- [ ] Phase 1.2 — Project Graph Engine
- [ ] Phase 1.3 — Daemonless State Storage
- [ ] Phase 1.4 — Zero-Config Discovery Plugins

## Common Mistakes to Avoid

- Do not add `Cargo.lock` to `.gitignore` — this is a binary project, lock file should be committed.
- Do not use `unwrap()` in library code — return `Result` or use `expect()` with a message.
- Do not use `println!` / `eprintln!` in library crates — use `tracing`.
- Do not create new top-level directories without clear justification.
- Do not modify files in `plans/` — those are reference documents.
