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

Files may be discovered and hashed in any order. Each folder keeps its direct
children in a [Rust ordered map](https://doc.rust-lang.org/std/collections/struct.BTreeMap.html).
Iteration produces the same path order after every edit. Each entry uses its
full path relative to the scan root and its 32-byte fingerprint, preserving
the existing directory format for the same inputs.

## Incremental updates

`IncrementalScanner::new(root, options)` builds an in-memory index. Pass a
complete list of root-relative paths to `update`. Renames need the previous
and new paths. Each successful call returns `files_hashed` and
`directories_hashed`. Read the current snapshot through `tree()`.

1. Deduplicate events and read the final state of each affected file. When
   membership could change, walk the paths again to apply the same ignore
   rules. Read new files and affected subtrees while reusing other file hashes.
2. Finish all fallible reads before mutating the snapshot. Remove vanished
   files and prune empty directories, then install changed fingerprints.
3. Queue affected parents in a set. Pop the greatest path first. A descendant
   always sorts after its parent, so siblings finish before their shared parent.
   This approach parallels [Git’s cache tree](https://git-scm.com/docs/gitformat-index.html#_cache_tree).
4. Each affected folder combines all of its direct entries once. For one
   changed file in a balanced binary layout, that is two inputs per level.
   In general the work is proportional to the entries and path bytes in
   affected folders, plus index operations. One very wide folder can still
   require a linear pass.

`rescan()` reads every file when the event stream is incomplete. Following
symlinks and detecting a changed file with multiple Unix hard links also
trigger a full check because the same data can have several paths. Git
administrative files are excluded so a checkout can restore the original
fingerprint. A change to global ignore configuration requires a rescan.

### Why keep path order?

Start with `a, m, z`. Remove `m` on another branch and restore it on return.
Appending to a recorded sequence produces `a, z, m`. Both worktrees now have
the same files but use different cache keys. Remembering slots for deleted
files could repair this one case, yet a fresh checkout would still have no
record of which file arrived first.

Run the comparison and its deterministic checks from the workspace root.

```bash
cargo run --release -p tuxes-hash --example order_experiment
cargo test -p tuxes-hash --example order_experiment
cargo test -p tuxes-hash --test incremental
```

The example times an index update plus one directory combination per batch.
It uses precomputed child fingerprints, excludes file I/O, rotates trial order
and reports the median of 21 measured rounds after three warmups. Recorded
order preserves existing slots on edits and appends new names. The following
sample uses 4,096 siblings on Apple silicon, in microseconds per scenario.

| Scenario | Sort on demand | Ordered map | Recorded order | Recorded agrees with fresh scan |
|---|---:|---:|---:|:---:|
| Shuffled initial load | 2023.31 | 2234.06 | 639.96 | No |
| One edit | 1732.27 | 253.69 | 243.38 | Yes |
| Eight edits | 1723.60 | 260.38 | 242.33 | Yes |
| Add in the middle | 1737.65 | 255.96 | 243.06 | No |
| Append at the end | 1725.10 | 257.56 | 244.48 | Yes |
| Delete | 1720.48 | 255.08 | 243.12 | Yes |
| Rename | 1726.35 | 252.52 | 242.94 | No |
| Branch A → B → A | 3448.15 | 510.73 | 490.42 | No |

The last row models two batches. The integration test also switches real
branches in a temporary Git repository and checks every node against a fresh
scan. Timings vary with hardware and workload. Arrival order was faster here
but disagreed with canonical order in five of nine scenarios at both sizes,
including the addition before the first entry. Maintaining path order avoids
a fresh sort on each update and keeps cache keys reproducible.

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
- Independent of file discovery order
- Incremental updates reuse unchanged branches

### Error Handling (`error.rs`)

Uses `thiserror` for zero-cost error types with context:

- `Io { path, source }` — wraps `std::io::Error` with file path
- `RootNotFound` — scan target doesn't exist
- `NotADirectory` — scan target is a file

## Test Coverage

Scanner tests cover these behaviours.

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

# Tests
cargo test --workspace
cargo test -p tuxes-hash --example order_experiment
```

## Limitations & Future Work

### Current Limitations

1. The index and cached folder entries occupy memory for the lifetime of the scanner.
2. Complete change events must come from the caller. A one-shot invocation starts cold.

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
