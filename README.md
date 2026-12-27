# tuxes

**Faster Tooling, Memory efficient Tasks and Monorepos made light**

[![Rust](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

---

## What is tuxes?

**tuxes** is a next-generation monorepo productivity platform built in Rust. It aims to outperform existing tools like Nx and Turborepo through:

- ⚡ **Parallel computation** — BLAKE3 hashing across all CPU cores
- 🎯 **Deterministic correctness** — reproducible builds and cache keys
- 🤖 **AI-native extensibility** — designed for LLM-assisted development
- 🚀 **Zero-config discovery** — smart defaults, explicit overrides
- 💾 **Daemonless architecture** — memory-mapped state, no background processes

Built for developers who need fast, reliable, and transparent build orchestration.

---

## Current Status

**Phase 1.1: BLAKE3 Parallel File Scanner** — ✅ Complete

- High-performance file scanning with parallel BLAKE3 hashing
- Merkle tree construction for content-addressable fingerprinting
- `.gitignore` awareness via ripgrep's `ignore` crate
- Deterministic hashing (renames detected, order-independent)
- Incremental updates for batches of changes in a running scanner

**Next Up:**
- Phase 1.2: Project Graph Engine
- Phase 1.3: Daemonless State Storage
- Phase 1.4: Zero-Config Discovery Plugins

See [`docs/implementation/`](./docs/implementation/) for detailed phase documentation.

---

## Quick Start

### Prerequisites

- **Rust 1.85+** (for edition 2024 support)

```bash
rustup update
```

### Installation

```bash
# Clone the repository
git clone https://github.com/yourusername/tuxes.git
cd tuxes

# Build the project
cargo build --release

# Run tests
cargo test --workspace
```

### Usage

```bash
# Hash the current directory
cargo run -- hash .

# Or use the release binary
./target/release/tuxes hash /path/to/project
```

**Example output:**
```
a3f5e8d9c7b2a1e6f4d8c3b9a7e5f2d1c8b6a4e9f7d5c3b1a8e6f4d2c9b7a5e3
```

The root reflects included file contents, their paths and Unix executable
bits. Git administrative files (`.git`) are excluded.

### Reuse hashes between runs

By default local CLI runs save the content hashes in the operating system's
user cache directory. On restart, tuxes walks the project to find additions,
removals and ignore-rule changes. It reads the contents again when the saved
metadata differs, reliable metadata is unavailable, or timestamps are too
recent to safely reuse. A cache that is missing or unreadable starts cold.

Run `tuxes hash --no-cache .` to read and hash all included content, including
large files. The CLI also bypasses the disk cache when `CI` is set to a value
other than empty, `false`, or `0`. Library callers can opt in with
`IncrementalScanner::new_with_cache` and checkpoint with `save_cache`. The
library's existing file size limit still applies unless configured otherwise.

### Release builds

Use a clean checkout of the exact approved commit. Build outputs need a
separate cache key that also accounts for inputs such as the lockfile,
toolchain version, target, and build flags. Use `tuxes hash --no-cache` if the
pipeline needs a content fingerprint of its working files. Keep release cache
writes limited to trusted jobs.

### Update a running scan

Run `tuxes hash --updates /path/to/project`. It prints the initial root. After
changing files on disk, send one JSON array of relative paths per line on stdin.
Each line produces one new root. For example, after editing two files and then
renaming a third, send the following two batches.

```jsonl
["src/a.rs", "src/b.rs"]
["old/name.rs", "new/name.rs"]
```

Report both sides of a move. A directory covers its descendants. Send `["."]`
to reconcile everything after missing events or changing branches without a
complete list. The running scanner keeps the tree in memory. The CLI saves
its local file hash cache after the initial scan and again when the update
stream ends.

Library callers can keep an `IncrementalScanner` and call `update` for each
batch or `rescan` to reconcile. The returned counts show how many files and
directories were hashed. See the [ordering experiment and update rules](./docs/implementation/phase-1.1-blake3-scanner.md#incremental-updates).

---

## Architecture Highlights

### BLAKE3 Parallel Hashing

tuxes uses [BLAKE3](https://github.com/BLAKE3-team/BLAKE3) for content hashing:
- **3-5x faster** than SHA-256 on modern CPUs
- **Parallel by design** — utilizes all available cores
- **32-byte hashes** — compact yet collision-resistant

### Merkle Tree Structure

Each directory combines the relative paths and fingerprints of its direct
children in path order. A folder with two files contributes one fingerprint to
its parent. If both files change together, the folder and its ancestors are
each recomputed once. Other branches keep their previous fingerprints.

### Daemonless Design (Planned)

Unlike Nx and Turborepo, tuxes will **not** run a background daemon:
- State persisted via memory-mapped files (`memmap2`)
- Lock-free concurrent reads
- Atomic writes via copy-on-write
- Zero "cache server" overhead

---

## Project Structure

```
tuxes/
├── crates/
│   ├── tuxes-hash/          # Phase 1.1: BLAKE3 scanner + Merkle trees
│   └── tuxes-cli/           # CLI entrypoint
├── docs/
│   └── implementation/      # Detailed phase documentation
├── plans/                   # Implementation roadmap
├── Cargo.toml               # Workspace manifest
├── CLAUDE.md                # Agent/contributor instructions
└── README.md                # This file
```

---

## Documentation

- **[Implementation Docs](./docs/implementation/)** — detailed phase-by-phase documentation
- **[Phase 1.1 Details](./docs/implementation/phase-1.1-blake3-scanner.md)** — BLAKE3 scanner architecture
- **[CLAUDE.md](./CLAUDE.md)** — development standards and agent instructions
- **[API Docs](https://docs.rs/tuxes-hash)** — generated from doc comments (coming soon)

---

## Development

### Code Quality Standards

All contributions must pass:

```bash
# Formatting
cargo fmt --check

# Linting (zero warnings)
cargo clippy --workspace --all-targets -- -D warnings

# Tests
cargo test --workspace
```

### Running Benchmarks

```bash
# Benchmark file scanning performance
cargo bench -p tuxes-hash
```

### Test-Driven Development

This project follows strict TDD:
1. Write tests first in `#[cfg(test)] mod tests`
2. Implement to make tests pass
3. Refactor while keeping tests green

See [`CLAUDE.md`](./CLAUDE.md) for complete development guidelines.

---

## Roadmap

### Phase 1: Local Correctness (Current)

- [x] **1.1** — BLAKE3 Parallel File Scanner
- [ ] **1.2** — Project Graph Engine
- [ ] **1.3** — Daemonless State Storage
- [ ] **1.4** — Zero-Config Discovery Plugins

### Phase 2: Local Performance

- [ ] **2.1** — Incremental Computation (DICE)
- [ ] **2.2** — Persistent Task Cache
- [ ] **2.3** — Watch Mode

### Phase 3: Remote Execution

- [ ] **3.1** — Bazel Remote Execution API client
- [ ] **3.2** — Content-Addressable Storage
- [ ] **3.3** — Distributed Cache

### Phase 4: AI-Native Features

- [ ] **4.1** — WASM Plugin Runtime (Extism)
- [ ] **4.2** — LLM Code Generation Hooks
- [ ] **4.3** — Natural Language Task Definitions

Full roadmap: [`plans/RBE-IMPLEMENTATION-PLAN.md`](./plans/RBE-IMPLEMENTATION-PLAN.md)

---

## Performance

### Phase 1.1 Benchmarks

On a typical developer machine (M1 MacBook Pro):

| Tree Size | Files | Time |
|-----------|-------|------|
| Small     | 65    | ~5ms |
| Medium    | 200   | ~15ms |
| Large     | 10k   | ~500ms |

BLAKE3 achieves **~3 GB/s per core** on modern CPUs. Bottleneck is typically disk I/O, not hashing.

---

## Contributing

Contributions welcome! Please:

1. Read [`CLAUDE.md`](./CLAUDE.md) for coding standards
2. Write tests first (TDD approach)
3. Ensure all quality gates pass (`fmt`, `clippy`, `test`)
4. Update documentation in `docs/implementation/` for new phases

---

## License

This project is licensed under the [MIT License](LICENSE).

---

## Acknowledgments

- **BLAKE3** — [BLAKE3-team](https://github.com/BLAKE3-team/BLAKE3)
- **ripgrep** — for the excellent `ignore` crate
- **Rayon** — data parallelism made easy
- **Bazel** — inspiration for remote execution architecture

---

Built with ❤️ in Rust 🦀
