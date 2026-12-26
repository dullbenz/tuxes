//! Reuse a scan across complete batches of filesystem events.
use crate::merkle::IndexedTree;
use crate::scanner::{collect_files, hash_files, scan_indexed};
use crate::{HashError, MerkleTree, ScanOptions};
use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Work actually performed, including the root in the directory count.
/// An event that leaves a file unchanged costs one file read and no directory hashes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct UpdateStats {
    pub files_hashed: usize,
    pub directories_hashed: usize,
}

/// A live, in-memory snapshot. Keep this instance between edits.
pub struct IncrementalScanner {
    index: IndexedTree,
    options: ScanOptions,
}

impl IncrementalScanner {
    /// Start with a complete scan and cache ordered children for each folder.
    pub fn new(root: &Path, options: ScanOptions) -> Result<Self, HashError> {
        let index = scan_indexed(root, &options)?;
        Ok(Self { index, options })
    }

    pub fn tree(&self) -> &MerkleTree {
        &self.index.tree
    }

    /// Apply one complete batch of paths relative to the root, in any order.
    /// Supply both sides of a rename. A directory includes its descendants.
    /// If events were missed, use [Self::rescan]. Errors leave the snapshot intact.
    pub fn update(&mut self, paths: &[PathBuf]) -> Result<UpdateStats, HashError> {
        if paths.is_empty() {
            return Ok(UpdateStats::default());
        }
        let changes = paths
            .iter()
            .map(|p| normalize(p))
            .collect::<Result<HashSet<_>, _>>()?;
        // A followed link may give one edited file multiple names.
        if self.options.follow_symlinks || changes.contains(Path::new("")) {
            return self.rescan();
        }
        let root = self.tree().root_path();
        let mut checked = HashSet::new();
        let mut edits = Vec::new();
        let mut removed = Vec::new();
        for path in &changes {
            // Additions, directory changes and ignore rules need the walker's
            // view of membership, but unchanged file contents remain cached.
            if !self.index.is_file(path) || changes_membership(path) {
                return self.discover(Some(&changes));
            }
            // A formerly ordinary directory could have been replaced by a
            // symlink. Check from the root down before opening any descendant.
            let parents: Vec<_> = path.ancestors().skip(1).collect();
            for parent in parents.into_iter().rev() {
                if checked.insert(parent) {
                    let dir = if parent.as_os_str().is_empty() {
                        root.to_owned()
                    } else {
                        root.join(parent)
                    };
                    match fs::symlink_metadata(&dir) {
                        Ok(meta) if meta.is_dir() => {}
                        _ => return self.discover(Some(&changes)),
                    }
                }
            }
            let absolute = root.join(path);
            match fs::symlink_metadata(&absolute) {
                Ok(meta) if meta.is_file() => {
                    #[cfg(unix)]
                    if std::os::unix::fs::MetadataExt::nlink(&meta) > 1 {
                        return self.rescan();
                    }
                    edits.push(path.clone());
                }
                Ok(_) => return self.discover(Some(&changes)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => removed.push(path.clone()),
                Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => {
                    return self.discover(Some(&changes));
                }
                Err(e) => return Err(HashError::io(absolute.display().to_string(), e)),
            }
        }
        self.commit(edits, removed)
    }

    /// Recheck membership and all contents when a reliable change list isn't
    /// available. Only directories whose inputs changed are hashed again.
    pub fn rescan(&mut self) -> Result<UpdateStats, HashError> {
        self.discover(None)
    }

    fn discover(&mut self, changes: Option<&HashSet<PathBuf>>) -> Result<UpdateStats, HashError> {
        let root = self.tree().root_path();
        let files = collect_files(root, &self.options)?;
        let present: HashSet<_> = files.iter().collect();
        let removed = self
            .index
            .files()
            .filter(|p| !present.contains(p))
            .cloned()
            .collect();
        let edits: Vec<_> = files
            .into_iter()
            .filter(|p| {
                !self.index.is_file(p)
                    || changes.is_none_or(|paths| p.ancestors().any(|a| paths.contains(a)))
            })
            .collect();
        // A batch can include aliases outside the reported subtree. This check
        // is also needed when a new path sent us straight into discovery.
        #[cfg(unix)]
        if changes.is_some() {
            for path in &edits {
                let absolute = root.join(path);
                let meta = fs::symlink_metadata(&absolute)
                    .map_err(|e| HashError::io(absolute.display().to_string(), e))?;
                if std::os::unix::fs::MetadataExt::nlink(&meta) > 1 {
                    return self.rescan();
                }
            }
        }
        self.commit(edits, removed)
    }

    fn commit(
        &mut self,
        edits: Vec<PathBuf>,
        removed: Vec<PathBuf>,
    ) -> Result<UpdateStats, HashError> {
        let files = hash_files(self.tree().root_path(), edits, &self.options)?;
        Ok(UpdateStats {
            files_hashed: files.len(),
            directories_hashed: self.index.apply(removed, files),
        })
    }
}

fn normalize(path: &Path) -> Result<PathBuf, HashError> {
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(HashError::InvalidChange(path.to_owned()));
    }
    Ok(path
        .components()
        .filter(|c| *c != Component::CurDir)
        .collect())
}

fn changes_membership(path: &Path) -> bool {
    path.ends_with(".gitignore") || path.ends_with(".ignore") || path.ends_with(".git/info/exclude")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_changes_are_relative_and_deduplicable() {
        assert_eq!(
            normalize(Path::new("./src//./a")).unwrap(),
            Path::new("src/a")
        );
        assert_eq!(normalize(Path::new(".")).unwrap(), Path::new(""));
        for path in ["", "/other", "src/../outside"] {
            assert!(normalize(Path::new(path)).is_err());
        }
    }
}
