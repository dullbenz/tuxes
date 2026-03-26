use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// A 32-byte BLAKE3 hash stored inline.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NodeHash([u8; 32]);

impl NodeHash {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Hash raw content (a single file or a blob).
    pub fn of_content(data: &[u8]) -> Self {
        Self(*blake3::hash(data).as_bytes())
    }

    /// Combine child hashes into a parent hash. Children are sorted by path
    /// before hashing so the result is deterministic regardless of insertion
    /// order.
    pub fn of_children(children: &BTreeMap<PathBuf, NodeHash>) -> Self {
        let mut hasher = blake3::Hasher::new();
        for (path, hash) in children {
            // Include the path in the hash so renames are detected.
            hasher.update(path.as_os_str().as_encoded_bytes());
            hasher.update(hash.as_bytes());
        }
        Self(*hasher.finalize().as_bytes())
    }
}

impl fmt::Display for NodeHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in &self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for NodeHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NodeHash({self})")
    }
}

/// A Merkle tree built from a directory's file contents.
///
/// Each leaf holds the BLAKE3 hash of a file's contents.
/// Each interior node holds the hash of its sorted children (path + hash).
/// The root hash captures the entire directory state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MerkleTree {
    root: PathBuf,
    root_hash: NodeHash,
    /// Map from relative path to its hash. Files and directories are both
    /// included.
    nodes: BTreeMap<PathBuf, NodeHash>,
}

impl MerkleTree {
    /// Build a tree from pre-computed `(relative_path, file_hash)` pairs.
    ///
    /// Intermediate directory hashes are computed bottom-up.
    pub fn build(root: &Path, file_hashes: BTreeMap<PathBuf, NodeHash>) -> Self {
        // Collect all directory paths that need interior hashes.
        let mut dir_children: BTreeMap<PathBuf, BTreeMap<PathBuf, NodeHash>> = BTreeMap::new();

        // Ensure the root directory entry exists.
        dir_children.entry(PathBuf::new()).or_default();

        for (rel_path, hash) in &file_hashes {
            // Register the file under each ancestor directory.
            let mut ancestor = rel_path.clone();
            while ancestor.pop() {
                dir_children
                    .entry(ancestor.clone())
                    .or_default()
                    .insert(rel_path.clone(), *hash);
            }
            // Also register under root (empty path) if the file is at the top level.
            dir_children
                .entry(PathBuf::new())
                .or_default()
                .insert(rel_path.clone(), *hash);
        }

        // Compute directory hashes starting from deepest to shallowest.
        // Since BTreeMap is sorted lexicographically and we process from
        // longest paths first, children are always computed before parents.
        let mut nodes: BTreeMap<PathBuf, NodeHash> = file_hashes;
        let mut sorted_dirs: Vec<_> = dir_children.keys().cloned().collect();
        sorted_dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));

        for dir_path in &sorted_dirs {
            // Build the children map using only direct children's hashes.
            let direct_children: BTreeMap<PathBuf, NodeHash> = nodes
                .iter()
                .filter(|(path, _)| {
                    if let Some(parent) = path.parent() {
                        parent == dir_path.as_path()
                    } else {
                        dir_path.as_os_str().is_empty()
                    }
                })
                .map(|(p, h)| (p.clone(), *h))
                .collect();

            if !direct_children.is_empty() || dir_path.as_os_str().is_empty() {
                let hash = NodeHash::of_children(&direct_children);
                nodes.insert(dir_path.clone(), hash);
            }
        }

        let root_hash = nodes
            .get(Path::new(""))
            .copied()
            .unwrap_or(NodeHash::of_children(&BTreeMap::new()));

        Self {
            root: root.to_path_buf(),
            root_hash,
            nodes,
        }
    }

    pub fn root_hash(&self) -> &NodeHash {
        &self.root_hash
    }

    pub fn root_path(&self) -> &Path {
        &self.root
    }

    /// Get the hash for a specific relative path.
    pub fn get(&self, rel_path: &Path) -> Option<&NodeHash> {
        self.nodes.get(rel_path)
    }

    /// Iterator over all `(relative_path, hash)` pairs.
    pub fn iter(&self) -> impl Iterator<Item = (&Path, &NodeHash)> {
        self.nodes.iter().map(|(p, h)| (p.as_path(), h))
    }

    /// Number of entries (files + directories) in the tree.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Identify changed files between two trees. Returns relative paths of
    /// files whose hash differs or that exist in only one tree.
    pub fn diff(&self, other: &MerkleTree) -> Vec<PathBuf> {
        let mut changed = Vec::new();
        for (path, hash) in &self.nodes {
            match other.nodes.get(path) {
                Some(other_hash) if other_hash == hash => {}
                _ => changed.push(path.clone()),
            }
        }
        for path in other.nodes.keys() {
            if !self.nodes.contains_key(path) {
                changed.push(path.clone());
            }
        }
        changed.sort();
        changed.dedup();
        changed
    }
}
