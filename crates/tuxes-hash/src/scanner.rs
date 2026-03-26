use crate::error::HashError;
use crate::merkle::{MerkleTree, NodeHash};
use rayon::prelude::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Options controlling the file scanner behaviour.
#[derive(Debug, Clone)]
pub struct ScanOptions {
    /// Respect `.gitignore` rules (default: true).
    pub respect_gitignore: bool,
    /// Follow symbolic links (default: false).
    pub follow_symlinks: bool,
    /// Maximum file size to hash in bytes. Files larger than this are skipped.
    /// Default: 100 MiB.
    pub max_file_size: u64,
    /// Number of threads for parallel hashing. `None` means use all available
    /// cores via Rayon's default thread pool.
    pub threads: Option<usize>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            respect_gitignore: true,
            follow_symlinks: false,
            max_file_size: 100 * 1024 * 1024,
            threads: None,
        }
    }
}

/// Scan a directory tree starting at `root` and build a [`MerkleTree`].
///
/// Uses the default [`ScanOptions`].
pub fn scan(root: &Path) -> Result<MerkleTree, HashError> {
    scan_with_options(root, &ScanOptions::default())
}

/// Scan a directory tree with explicit options.
pub fn scan_with_options(root: &Path, opts: &ScanOptions) -> Result<MerkleTree, HashError> {
    let root = root
        .canonicalize()
        .map_err(|e| HashError::io(root.display().to_string(), e))?;

    if !root.exists() {
        return Err(HashError::RootNotFound(root.display().to_string()));
    }
    if !root.is_dir() {
        return Err(HashError::NotADirectory(root.display().to_string()));
    }

    let file_paths = collect_files(&root, opts)?;

    let maybe_pool = opts.threads.map(|n| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .expect("failed to build rayon thread pool")
    });

    let hash_work = || -> Result<BTreeMap<PathBuf, NodeHash>, HashError> {
        file_paths
            .par_iter()
            .map(|abs_path| {
                let rel = abs_path
                    .strip_prefix(&root)
                    .expect("file should be under root")
                    .to_path_buf();
                let hash = hash_file(abs_path, opts.max_file_size)?;
                Ok((rel, hash))
            })
            .collect()
    };

    let file_hashes = match &maybe_pool {
        Some(pool) => pool.install(hash_work)?,
        None => hash_work()?,
    };

    Ok(MerkleTree::build(&root, file_hashes))
}

/// Collect all file paths under `root` that should be hashed.
fn collect_files(root: &Path, opts: &ScanOptions) -> Result<Vec<PathBuf>, HashError> {
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .hidden(false)
        .git_ignore(opts.respect_gitignore)
        .git_global(opts.respect_gitignore)
        .git_exclude(opts.respect_gitignore)
        .follow_links(opts.follow_symlinks)
        .sort_by_file_name(|a, b| a.cmp(b));

    let mut files = Vec::new();
    for entry in builder.build() {
        let entry = entry
            .map_err(|e| HashError::io(e.to_string(), std::io::Error::other(e.to_string())))?;
        let path = entry.path();
        if path.is_file() {
            files.push(path.to_path_buf());
        }
    }
    Ok(files)
}

/// Hash a single file's contents with BLAKE3.
///
/// The hash includes:
/// - File content (primary)
/// - Executable bit on Unix (chmod +x detection)
///
/// Other metadata (full permissions, ownership, timestamps) is NOT included
/// to match typical monorepo tool behavior.
fn hash_file(path: &Path, max_size: u64) -> Result<NodeHash, HashError> {
    let display = path.display().to_string();

    let metadata = fs::metadata(path).map_err(|e| HashError::io(&display, e))?;

    let mut hasher = blake3::Hasher::new();

    // Include executable bit in hash (Unix only).
    // This ensures `chmod +x script.sh` changes the hash, which is critical
    // for shell scripts, binaries, and other executables.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = metadata.permissions().mode();
        // Check if any executable bit is set (user, group, or other)
        let is_executable = (mode & 0o111) != 0;
        hasher.update(&[if is_executable { 1 } else { 0 }]);
    }

    if metadata.len() > max_size {
        // For oversized files, hash just the metadata (size + path) so they
        // still contribute to the tree without blowing up memory.
        hasher.update(b"oversized:");
        hasher.update(display.as_bytes());
        hasher.update(&metadata.len().to_le_bytes());
        return Ok(NodeHash::from_bytes(*hasher.finalize().as_bytes()));
    }

    let contents = fs::read(path).map_err(|e| HashError::io(&display, e))?;
    hasher.update(&contents);
    Ok(NodeHash::from_bytes(*hasher.finalize().as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn write_file(dir: &Path, name: &str, content: &str) {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, content).unwrap();
    }

    // ── Scan basics ──────────────────────────────────────────────

    #[test]
    fn scan_empty_directory() {
        let tmp = TempDir::new().unwrap();
        let tree = scan(tmp.path()).unwrap();
        // Only the root directory node should exist.
        assert_eq!(tree.len(), 1);
    }

    #[test]
    fn scan_single_file() {
        let tmp = TempDir::new().unwrap();
        write_file(tmp.path(), "hello.txt", "hello world");
        let tree = scan(tmp.path()).unwrap();

        // File should exist in tree
        assert!(
            tree.get(Path::new("hello.txt")).is_some(),
            "file should be present in the tree"
        );

        // Scanning twice should produce identical hash (determinism check)
        let tree2 = scan(tmp.path()).unwrap();
        assert_eq!(
            tree.get(Path::new("hello.txt")),
            tree2.get(Path::new("hello.txt")),
            "file hash should be deterministic"
        );
    }

    #[test]
    fn scan_nested_directory() {
        let tmp = TempDir::new().unwrap();
        write_file(tmp.path(), "src/main.rs", "fn main() {}");
        write_file(tmp.path(), "src/lib.rs", "pub fn hello() {}");
        write_file(tmp.path(), "README.md", "# hello");
        let tree = scan(tmp.path()).unwrap();

        // All three files should be present.
        assert!(tree.get(Path::new("src/main.rs")).is_some());
        assert!(tree.get(Path::new("src/lib.rs")).is_some());
        assert!(tree.get(Path::new("README.md")).is_some());

        // The `src` directory node should exist with a composite hash.
        assert!(tree.get(Path::new("src")).is_some());
    }

    // ── Determinism ──────────────────────────────────────────────

    #[test]
    fn scan_is_deterministic() {
        let tmp = TempDir::new().unwrap();
        write_file(tmp.path(), "a.txt", "aaa");
        write_file(tmp.path(), "b.txt", "bbb");
        write_file(tmp.path(), "c/d.txt", "ddd");

        let tree1 = scan(tmp.path()).unwrap();
        let tree2 = scan(tmp.path()).unwrap();
        assert_eq!(
            tree1.root_hash(),
            tree2.root_hash(),
            "scanning twice should produce the same root hash"
        );
    }

    // ── Content sensitivity ─────────────────────────────────────

    #[test]
    fn root_hash_changes_when_file_changes() {
        let tmp = TempDir::new().unwrap();
        write_file(tmp.path(), "a.txt", "version1");
        let tree1 = scan(tmp.path()).unwrap();

        write_file(tmp.path(), "a.txt", "version2");
        let tree2 = scan(tmp.path()).unwrap();

        assert_ne!(
            tree1.root_hash(),
            tree2.root_hash(),
            "root hash should change when file content changes"
        );
    }

    #[test]
    fn root_hash_changes_when_file_added() {
        let tmp = TempDir::new().unwrap();
        write_file(tmp.path(), "a.txt", "aaa");
        let tree1 = scan(tmp.path()).unwrap();

        write_file(tmp.path(), "b.txt", "bbb");
        let tree2 = scan(tmp.path()).unwrap();

        assert_ne!(tree1.root_hash(), tree2.root_hash());
    }

    #[test]
    fn root_hash_changes_when_file_removed() {
        let tmp = TempDir::new().unwrap();
        write_file(tmp.path(), "a.txt", "aaa");
        write_file(tmp.path(), "b.txt", "bbb");
        let tree1 = scan(tmp.path()).unwrap();

        fs::remove_file(tmp.path().join("b.txt")).unwrap();
        let tree2 = scan(tmp.path()).unwrap();

        assert_ne!(tree1.root_hash(), tree2.root_hash());
    }

    // ── Rename detection ────────────────────────────────────────

    #[test]
    fn rename_changes_root_hash() {
        let tmp = TempDir::new().unwrap();
        write_file(tmp.path(), "old_name.txt", "content");
        let tree1 = scan(tmp.path()).unwrap();

        fs::rename(
            tmp.path().join("old_name.txt"),
            tmp.path().join("new_name.txt"),
        )
        .unwrap();
        let tree2 = scan(tmp.path()).unwrap();

        assert_ne!(
            tree1.root_hash(),
            tree2.root_hash(),
            "renaming a file should change the root hash"
        );
    }

    // ── Executable bit detection ────────────────────────────────

    #[test]
    #[cfg(unix)]
    fn chmod_changes_root_hash() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDir::new().unwrap();
        write_file(tmp.path(), "script.sh", "#!/bin/bash\necho hello");
        let tree1 = scan(tmp.path()).unwrap();

        // Make the file executable
        let script_path = tmp.path().join("script.sh");
        let mut perms = fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script_path, perms).unwrap();

        let tree2 = scan(tmp.path()).unwrap();

        assert_ne!(
            tree1.root_hash(),
            tree2.root_hash(),
            "chmod +x should change the root hash"
        );
    }

    #[test]
    #[cfg(unix)]
    fn identical_content_different_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDir::new().unwrap();

        // Create two files with identical content but different permissions
        write_file(tmp.path(), "non_exec.sh", "#!/bin/bash\necho hello");
        write_file(tmp.path(), "exec.sh", "#!/bin/bash\necho hello");

        let exec_path = tmp.path().join("exec.sh");
        let mut perms = fs::metadata(&exec_path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&exec_path, perms).unwrap();

        let tree = scan(tmp.path()).unwrap();

        let non_exec_hash = tree.get(Path::new("non_exec.sh")).unwrap();
        let exec_hash = tree.get(Path::new("exec.sh")).unwrap();

        assert_ne!(
            non_exec_hash, exec_hash,
            "files with identical content but different executable bits should have different hashes"
        );
    }

    // ── Diff ─────────────────────────────────────────────────────

    #[test]
    fn diff_detects_changes() {
        let tmp = TempDir::new().unwrap();
        write_file(tmp.path(), "a.txt", "aaa");
        write_file(tmp.path(), "b.txt", "bbb");
        let tree1 = scan(tmp.path()).unwrap();

        write_file(tmp.path(), "b.txt", "modified");
        let tree2 = scan(tmp.path()).unwrap();

        let changes = tree1.diff(&tree2);
        assert!(
            changes.iter().any(|p| p == Path::new("b.txt")),
            "diff should detect changed file"
        );
        assert!(
            !changes.iter().any(|p| p == Path::new("a.txt")),
            "unchanged file should not appear in diff"
        );
    }

    // ── Error cases ─────────────────────────────────────────────

    #[test]
    fn scan_nonexistent_path() {
        let result = scan(Path::new("/nonexistent/path/xyz123"));
        assert!(result.is_err());
    }

    #[test]
    fn scan_file_not_directory() {
        let tmp = TempDir::new().unwrap();
        write_file(tmp.path(), "file.txt", "hello");
        let result = scan(&tmp.path().join("file.txt"));
        assert!(result.is_err());
    }

    // ── Options ─────────────────────────────────────────────────

    #[test]
    fn scan_with_thread_limit() {
        let tmp = TempDir::new().unwrap();
        write_file(tmp.path(), "a.txt", "aaa");
        write_file(tmp.path(), "b.txt", "bbb");

        let opts = ScanOptions {
            threads: Some(1),
            ..Default::default()
        };
        let tree = scan_with_options(tmp.path(), &opts).unwrap();
        assert!(tree.get(Path::new("a.txt")).is_some());
        assert!(tree.get(Path::new("b.txt")).is_some());
    }

    #[test]
    fn oversized_file_hashed_by_metadata() {
        let tmp = TempDir::new().unwrap();
        write_file(tmp.path(), "small.txt", "small");

        let opts = ScanOptions {
            max_file_size: 3, // anything > 3 bytes is "oversized"
            ..Default::default()
        };
        let tree = scan_with_options(tmp.path(), &opts).unwrap();

        // "small" is 5 bytes which exceeds max_file_size=3.
        // It should still appear in the tree but with a metadata-based hash.
        let plain_hash = NodeHash::of_content(b"small");
        let actual = tree.get(Path::new("small.txt")).unwrap();
        assert_ne!(
            actual, &plain_hash,
            "oversized file should not have a content hash"
        );
    }

    // ── Gitignore handling ──────────────────────────────────────

    #[test]
    fn respects_gitignore() {
        let tmp = TempDir::new().unwrap();
        write_file(tmp.path(), ".gitignore", "ignored.txt\n");
        write_file(tmp.path(), "kept.txt", "keep");
        write_file(tmp.path(), "ignored.txt", "ignore");

        // Initialize a git repo so .gitignore is respected.
        std::process::Command::new("git")
            .args(["init"])
            .current_dir(tmp.path())
            .output()
            .unwrap();

        let tree = scan(tmp.path()).unwrap();
        assert!(tree.get(Path::new("kept.txt")).is_some());
        assert!(
            tree.get(Path::new("ignored.txt")).is_none(),
            "gitignored file should be excluded"
        );
    }

    #[test]
    fn ignoring_gitignore_includes_all_files() {
        let tmp = TempDir::new().unwrap();
        write_file(tmp.path(), ".gitignore", "ignored.txt\n");
        write_file(tmp.path(), "kept.txt", "keep");
        write_file(tmp.path(), "ignored.txt", "ignore");

        std::process::Command::new("git")
            .args(["init"])
            .current_dir(tmp.path())
            .output()
            .unwrap();

        let opts = ScanOptions {
            respect_gitignore: false,
            ..Default::default()
        };
        let tree = scan_with_options(tmp.path(), &opts).unwrap();
        assert!(tree.get(Path::new("kept.txt")).is_some());
        assert!(
            tree.get(Path::new("ignored.txt")).is_some(),
            "with respect_gitignore=false, all files should be included"
        );
    }
}
