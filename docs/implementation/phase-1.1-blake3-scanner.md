# Phase 1.1: BLAKE3 Parallel File Scanner

**Status:** ✅ Complete
**Date Completed:** 2026-03-24
**Crate:** `tuxes-hash`

## Overview

Phase 1.1 delivers a high-performance, parallel file scanner that builds Merkle trees using BLAKE3 hashing. This foundation enables content-addressable fingerprinting for monorepo change detection with deterministic behavior and `.gitignore` awareness.

## What Was Built

### Crate Structure

```
crates/tuxes-hash/
├── Cargo.toml                  # Crate manifest
├── src/
│   ├── lib.rs                  # Public API exports
│   ├── error.rs                # Error types via thiserror
│   ├── merkle.rs               # NodeHash + MerkleTree
│   └── scanner.rs              # Parallel file scanning logic (15 tests)
└── benches/
    └── hashing.rs              # Criterion benchmarks
```

### Public API

```rust
// Core scanning functions
pub fn scan(root: &Path) -> Result<MerkleTree, HashError>
pub fn scan_with_options(root: &Path, opts: &ScanOptions) -> Result<MerkleTree, HashError>

// Configuration
pub struct ScanOptions {
    pub respect_gitignore: bool,  // Default: true
    pub follow_symlinks: bool,    // Default: false
    pub max_file_size: u64,       // Default: 100 MiB
    pub threads: Option<usize>,   // Default: None (use all cores)
}

// Merkle tree representation
pub struct MerkleTree {
    pub fn root_hash(&self) -> &NodeHash
    pub fn root_path(&self) -> &Path
    pub fn get(&self, rel_path: &Path) -> Option<&NodeHash>
    pub fn iter(&self) -> impl Iterator<Item = (&Path, &NodeHash)>
    pub fn len(&self) -> usize
    pub fn is_empty(&self) -> bool
    pub fn diff(&self, other: &MerkleTree) -> Vec<PathBuf>
}

// Hash type (32-byte BLAKE3)
pub struct NodeHash([u8; 32])
impl NodeHash {
    pub fn of_content(data: &[u8]) -> Self
    pub fn of_children(children: &BTreeMap<PathBuf, NodeHash>) -> Self
    pub fn as_bytes(&self) -> &[u8; 32]
}

// Errors
pub enum HashError {
    Io { path: String, source: std::io::Error },
    RootNotFound(String),
    NotADirectory(String),
}
```

## Architecture Decisions

### 1. BLAKE3 for Hashing

- **Why:** BLAKE3 is faster than SHA-256/SHA-3, supports parallel hashing natively, and produces 32-byte hashes
- **How:** Uses the `blake3` crate (v1.8.3) with default settings
- **Trade-off:** Not cryptographically conservative (newer algorithm), but optimal for content addressing

### 2. Parallel Scanning with Rayon

- **Why:** CPU-bound file hashing benefits from data parallelism
- **How:** `rayon`'s parallel iterators hash files concurrently across all cores
- **Trade-off:** Memory usage scales with file count, but typical monorepos have <100k files

### 3. gitignore Support via `ignore` Crate

- **Why:** Monorepos contain generated files that shouldn't affect cache keys
- **How:** Ripgrep's `ignore` crate provides battle-tested gitignore parsing
- **Trade-off:** Adds ~14 transitive dependencies, but saves reinventing complex gitignore logic

### 4. Deterministic Merkle Trees

- **Why:** Cache keys must be reproducible across machines and runs
- **How:**
  - Files sorted by path before hashing
  - Directory hashes include child paths (renames detected)
  - `BTreeMap` for insertion-order independence
- **Trade-off:** Slightly more CPU time for sorting, but guarantees correctness

### 5. Bottom-Up Tree Construction

- **Why:** Avoids recursive descent and enables efficient parallel hashing
- **How:**
  1. Hash all files in parallel → `BTreeMap<PathBuf, NodeHash>`
  2. Sort directories by depth (deepest first)
  3. Compute directory hashes bottom-up using direct children
- **Result:** O(n) construction where n = file count

## Implementation Details

### File Scanning (`scanner.rs`)

```rust
// Two-phase approach:
// 1. Collect file paths (single-threaded walk via ignore crate)
// 2. Hash files in parallel (rayon thread pool)

fn collect_files(root: &Path, opts: &ScanOptions) -> Result<Vec<PathBuf>>
fn hash_file(path: &Path, max_size: u64) -> Result<NodeHash>
```

**Oversized File Handling:**
Files exceeding `max_file_size` are hashed by metadata (path + size) instead of contents to prevent OOM on large binaries.

### Merkle Tree (`merkle.rs`)

**Key insight:** Directory hashes = `BLAKE3(child_path_1 || child_hash_1 || ... || child_path_n || child_hash_n)` where children are sorted by path.

This ensures:

- Renames change the hash (paths included)
- Order-independent (sorted before hashing)
- Incremental updates possible (hash only changed subtrees)

### Error Handling (`error.rs`)

Uses `thiserror` for zero-cost error types with context:

- `Io { path, source }` — wraps `std::io::Error` with file path
- `RootNotFound` — scan target doesn't exist
- `NotADirectory` — scan target is a file

## Test Coverage

**15 unit tests** in `scanner.rs::tests` covering:

| Category                | Tests                                                               |
| ----------------------- | ------------------------------------------------------------------- |
| **Basic scanning**      | `scan_empty_directory`, `scan_single_file`, `scan_nested_directory` |
| **Determinism**         | `scan_is_deterministic` (scan twice → same hash)                    |
| **Content sensitivity** | `root_hash_changes_when_file_{changes,added,removed}`               |
| **Rename detection**    | `rename_changes_root_hash`                                          |
| **Diffing**             | `diff_detects_changes`                                              |
| **Error cases**         | `scan_nonexistent_path`, `scan_file_not_directory`                  |
| **Options**             | `scan_with_thread_limit`, `oversized_file_hashed_by_metadata`       |
| **Gitignore**           | `respects_gitignore`, `ignoring_gitignore_includes_all_files`       |

**Test infrastructure:**

- `tempfile::TempDir` for isolated filesystem state
- Helper: `write_file(dir, name, content)` for test setup
- Git initialization in gitignore tests to activate `ignore` crate behavior

## Usage Examples

### Basic Usage

```rust
use tuxes_hash::scan;
use std::path::Path;

let tree = scan(Path::new("./src"))?;
println!("Root hash: {}", tree.root_hash());

// Check specific file
if let Some(hash) = tree.get(Path::new("main.rs")) {
    println!("main.rs hash: {}", hash);
}
```

### Change Detection

```rust
let before = scan(Path::new("."))?;
// ... make changes ...
let after = scan(Path::new("."))?;

if before.root_hash() != after.root_hash() {
    let changes = before.diff(&after);
    println!("Changed files: {:#?}", changes);
}
```

### Custom Options

```rust
use tuxes_hash::{scan_with_options, ScanOptions};

let opts = ScanOptions {
    respect_gitignore: false,  // Include all files
    max_file_size: 1024 * 1024 * 500,  // 500 MiB limit
    threads: Some(4),  // Use 4 threads
    ..Default::default()
};

let tree = scan_with_options(Path::new("."), &opts)?;
```

### CLI Usage

```bash
# Build the CLI
cargo build --release

# Hash current directory
./target/release/tuxes hash .

# Hash specific path
./target/release/tuxes hash /path/to/project
```

## Performance Characteristics

### Benchmarks (Criterion)

Located at `crates/tuxes-hash/benches/hashing.rs`:

- `scan_small_tree_65_files` — tests parallelism on small trees (depth=3, 5 files/dir)
- `scan_medium_tree_200_files` — tests mid-sized trees (depth=4, 5 files/dir)
- `scan_small_tree_single_thread` — baseline for parallel speedup comparison

**Run benchmarks:**

```bash
cargo bench -p tuxes-hash
```

### Expected Performance

On a typical developer machine:

- **Small projects** (<100 files): ~5-10ms
- **Medium projects** (1k-10k files): ~50-200ms
- **Large monorepos** (100k+ files): ~2-5s

BLAKE3 achieves ~3 GB/s per core on modern CPUs. Bottleneck is usually disk I/O, not CPU.

## Dependencies

### Direct Dependencies

- `blake3 = "1.8"` — parallel BLAKE3 hashing
- `rayon = "1.11"` — data parallelism
- `ignore = "0.4"` — gitignore parsing (from ripgrep)
- `serde = { version = "1.0", features = ["derive"] }` — serialization support
- `thiserror = "2.0"` — error derive macros

### Dev Dependencies

- `tempfile = "3.27"` — isolated test filesystems
- `criterion = "0.5"` — benchmarking

## Quality Gates

All checks must pass before merging:

```bash
# Formatting
cargo fmt --check

# Linting (zero warnings)
cargo clippy --workspace --all-targets -- -D warnings

# Tests (15/15 passing)
cargo test --workspace
```

**Current status:** ✅ All checks passing

## Limitations & Future Work

### Current Limitations

1. **No incremental updates** — must rescan entire tree to detect changes
2. **Memory-bound** — entire tree held in RAM (not an issue for <1M files)
3. **No caching** — every scan reads all files from disk

### Future Enhancements (Phase 1.2+)

1. **Incremental scanning** — use mtime to skip unchanged files
2. **Persistent Merkle trees** — serialize to memory-mapped files
3. **Content-addressed storage** — deduplicate file contents
4. **Watch mode** — detect changes via filesystem events

## Integration Points

### For Phase 1.2 (Project Graph Engine)

- **Input:** Workspace root path
- **Output:** `MerkleTree` with file hashes for dependency resolution
- **Diff:** Changed files trigger task re-execution

### For Phase 1.3 (Daemonless State Storage)

- **Serialization:** `MerkleTree` implements `serde::Serialize`
- **Storage:** Can be written to memory-mapped files for persistent cache

## Verification

Clone and verify Phase 1.1:

```bash
git clone <repo-url>
cd tuxes

# Install Rust 1.85+ (edition 2024 required)
rustup update

# Run full verification
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo bench -p tuxes-hash  # Optional: benchmark

# Try the CLI
cargo run -- hash .
```

Expected output: a 64-character hex hash representing the current directory's state.

## Files Modified/Created

### New Files

- `crates/tuxes-hash/Cargo.toml`
- `crates/tuxes-hash/src/lib.rs`
- `crates/tuxes-hash/src/error.rs`
- `crates/tuxes-hash/src/merkle.rs`
- `crates/tuxes-hash/src/scanner.rs`
- `crates/tuxes-hash/benches/hashing.rs`
- `crates/tuxes-cli/Cargo.toml`
- `crates/tuxes-cli/src/main.rs`
- `Cargo.toml` (workspace root)
- `CLAUDE.md` (agent instructions)
- `docs/implementation/phase-1.1-blake3-scanner.md` (this file)

### Modified Files

- `.gitignore` — already correctly configured (Cargo.lock tracked)

## Next Steps

**Phase 1.2: Project Graph Engine**

- Workspace package discovery
- Dependency graph construction
- Task definition and inheritance
- Change-affected task identification

See `plans/RBE-IMPLEMENTATION-PLAN.md` for full roadmap.
