use crate::error::HashError;
use crate::merkle::{IndexedTree, MerkleTree, NodeHash};
use rayon::prelude::*;
use std::fs;
use std::fs::File;
use std::path::{Path, PathBuf};

/// Options controlling the file scanner behaviour.
#[derive(Debug, Clone)]
pub struct ScanOptions {
    /// Respect `.gitignore` rules (default: true).
    pub respect_gitignore: bool,
    /// Follow symbolic links (default: false).
    pub follow_symlinks: bool,
    /// Maximum file size to hash in bytes. Larger files use a metadata fingerprint.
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
    Ok(scan_indexed(root, opts)?.tree)
}

pub(crate) fn scan_indexed(root: &Path, opts: &ScanOptions) -> Result<IndexedTree, HashError> {
    let root = canonical_root(root)?;
    let paths = collect_files(&root, opts)?;
    Ok(IndexedTree::new(&root, hash_files(&root, paths, opts)?))
}

pub(crate) fn canonical_root(root: &Path) -> Result<PathBuf, HashError> {
    root.canonicalize()
        .map_err(|e| HashError::io(root.display().to_string(), e))
}

pub(crate) fn hash_files(
    root: &Path,
    paths: Vec<PathBuf>,
    opts: &ScanOptions,
) -> Result<Vec<(PathBuf, NodeHash)>, HashError> {
    map_files(root, paths, opts, |path| {
        let absolute = root.join(&path);
        let result = fs::metadata(&absolute)
            .and_then(|metadata| hash_file(&absolute, &metadata, opts.max_file_size, None));
        let digest = result.map_err(|e| HashError::io(absolute.display().to_string(), e))?;
        Ok((path, digest))
    })
}

/// Finish all I/O before modifying the snapshot. Worker order does not affect
/// the ordered map of children in each directory.
pub(crate) fn map_files<T: Send>(
    root: &Path,
    paths: Vec<PathBuf>,
    opts: &ScanOptions,
    hash: impl Fn(PathBuf) -> Result<T, HashError> + Sync + Send,
) -> Result<Vec<T>, HashError> {
    if paths.len() < 2 || opts.threads == Some(1) {
        return paths.into_iter().map(hash).collect();
    }
    let work = || paths.into_par_iter().map(hash).collect();
    match opts.threads {
        Some(n) => rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .map_err(|e| HashError::io(root.display().to_string(), std::io::Error::other(e)))?
            .install(work),
        None => work(),
    }
}

/// Collect relative paths. Ignore rules apply equally to cold and warm scans.
pub(crate) fn collect_files(root: &Path, opts: &ScanOptions) -> Result<Vec<PathBuf>, HashError> {
    if !fs::symlink_metadata(root)
        .map_err(|e| HashError::io(root.display().to_string(), e))?
        .is_dir()
    {
        return Err(HashError::NotADirectory(root.display().to_string()));
    }
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .hidden(false)
        .git_ignore(opts.respect_gitignore)
        .git_global(opts.respect_gitignore)
        .git_exclude(opts.respect_gitignore)
        .follow_links(opts.follow_symlinks)
        // Git's index, logs and refs change even when the working files do not.
        .filter_entry(|e| e.depth() == 0 || e.file_name() != ".git");

    let mut files = Vec::new();
    for entry in builder.build() {
        let entry = entry
            .map_err(|e| HashError::io(e.to_string(), std::io::Error::other(e.to_string())))?;
        if entry.file_type().is_some_and(|ty| ty.is_file()) {
            files.push(
                entry
                    .path()
                    .strip_prefix(root)
                    .expect("walk starts at root")
                    .to_owned(),
            );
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
pub(crate) fn hash_file(
    path: &Path,
    metadata: &fs::Metadata,
    max_size: u64,
    open_file: Option<File>,
) -> std::io::Result<NodeHash> {
    let mut hasher = blake3::Hasher::new();

    #[cfg(unix)]
    hasher.update(&[u8::from(executable(metadata))]);

    if metadata.len() > max_size {
        // Retain the existing behavior for callers using an explicit size limit.
        hasher.update(b"oversized:");
        hasher.update(path.to_string_lossy().as_bytes());
        hasher.update(&metadata.len().to_le_bytes());
    } else {
        let file = match open_file {
            Some(file) => file,
            None => File::open(path)?,
        };
        hasher.update_reader(file)?;
    }

    Ok(NodeHash::from_bytes(*hasher.finalize().as_bytes()))
}

#[cfg(unix)]
pub(crate) fn executable(metadata: &fs::Metadata) -> bool {
    std::os::unix::fs::MetadataExt::mode(metadata) & 0o111 != 0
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
