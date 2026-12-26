use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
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
        IndexedTree::new(root, file_hashes).tree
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

/// The mutable scanner keeps each directory's *direct* children in path order.
/// The public snapshot stays flat, ordered, and compatible with existing serde data.
pub(crate) struct IndexedTree {
    pub(crate) tree: MerkleTree,
    children: HashMap<PathBuf, BTreeMap<PathBuf, NodeHash>>,
}

impl IndexedTree {
    pub(crate) fn new(root: &Path, files: impl IntoIterator<Item = (PathBuf, NodeHash)>) -> Self {
        let mut index = Self {
            tree: MerkleTree {
                root: root.to_owned(),
                root_hash: NodeHash::from_bytes([0; 32]),
                nodes: BTreeMap::new(),
            },
            children: HashMap::from([(PathBuf::new(), BTreeMap::new())]),
        };
        index.apply(Vec::new(), files);
        index
    }

    pub(crate) fn is_file(&self, path: &Path) -> bool {
        self.tree.nodes.contains_key(path) && !self.children.contains_key(path)
    }

    pub(crate) fn files(&self) -> impl Iterator<Item = &PathBuf> {
        self.tree
            .nodes
            .keys()
            .filter(|p| !self.children.contains_key(*p))
    }

    /// Apply a complete batch of file changes after all fallible I/O has finished.
    /// Remove leaves first so the same path can switch between file and directory.
    pub(crate) fn apply(
        &mut self,
        removed: Vec<PathBuf>,
        files: impl IntoIterator<Item = (PathBuf, NodeHash)>,
    ) -> usize {
        let mut dirty = BTreeSet::new();
        if self.tree.nodes.is_empty() {
            dirty.insert(PathBuf::new());
        }
        for path in removed {
            self.remove_file(&path, &mut dirty);
        }
        for (path, hash) in files {
            if self.tree.get(&path) != Some(&hash) {
                self.store(path, hash, &mut dirty);
            }
        }

        // A path sorts after every prefix. Popping from the end means all
        // children finish before their parent, even across disjoint branches.
        let mut count = 0;
        while let Some(dir) = dirty.pop_last() {
            let hash = NodeHash::of_children(&self.children[&dir]);
            self.store(dir, hash, &mut dirty);
            count += 1;
        }
        count
    }

    fn store(&mut self, path: PathBuf, hash: NodeHash, dirty: &mut BTreeSet<PathBuf>) {
        if let Some(parent) = path.parent() {
            dirty.insert(parent.to_owned());
            self.children
                .entry(parent.to_owned())
                .or_default()
                .insert(path.clone(), hash);
        } else {
            self.tree.root_hash = hash;
        }
        self.tree.nodes.insert(path, hash);
    }

    fn remove_file(&mut self, mut path: &Path, dirty: &mut BTreeSet<PathBuf>) {
        while let Some(parent) = path.parent() {
            self.tree.nodes.remove(path);
            let siblings = self
                .children
                .get_mut(parent)
                .expect("indexed file must have a parent");
            siblings.remove(path);
            if !siblings.is_empty() || parent.as_os_str().is_empty() {
                dirty.insert(parent.to_owned());
                break;
            }
            // Empty directories have no node in a clean scan. An earlier
            // deletion in this batch may already have queued this directory.
            dirty.remove(parent);
            self.children.remove(parent);
            path = parent;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(entries: &[(&str, &str)]) -> BTreeMap<PathBuf, NodeHash> {
        entries
            .iter()
            .map(|(name, value)| (PathBuf::from(name), NodeHash::of_content(value.as_bytes())))
            .collect()
    }

    #[test]
    fn siblings_share_one_parent_update() {
        let mut index = IndexedTree::new(
            Path::new("."),
            files(&[("a/src/one", "1"), ("a/src/two", "2"), ("b/lib", "3")]),
        );
        let untouched = *index.tree.get(Path::new("b")).unwrap();
        let changes = files(&[("a/src/one", "a"), ("a/src/two", "b")]);
        assert_eq!(index.apply(Vec::new(), changes.clone()), 3);
        assert_eq!(index.apply(Vec::new(), changes.clone()), 0);
        assert_eq!(index.tree.get(Path::new("b")), Some(&untouched));

        let src = NodeHash::of_children(&changes);
        let a = NodeHash::of_children(&BTreeMap::from([("a/src".into(), src)]));
        let expected =
            NodeHash::of_children(&BTreeMap::from([("a".into(), a), ("b".into(), untouched)]));
        assert_eq!(index.tree.root_hash(), &expected);
    }

    #[test]
    fn removing_final_files_prunes_ancestors_and_hashes_empty_root_once() {
        let mut index = IndexedTree::new(Path::new("."), files(&[("a/b/c", "1"), ("d/e", "2")]));
        assert_eq!(
            index.apply(vec!["a/b/c".into(), "d/e".into()], BTreeMap::new()),
            1
        );
        assert_eq!(index.tree.len(), 1);
        assert_eq!(
            *index.tree.root_hash(),
            NodeHash::of_children(&BTreeMap::new())
        );
        assert_eq!(index.apply(vec![], files(&[("a", "1")])), 1);
        assert_eq!(index.tree.len(), 2);
    }
}
