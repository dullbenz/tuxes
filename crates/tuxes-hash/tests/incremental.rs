use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use tuxes_hash::{IncrementalScanner, MerkleTree, ScanOptions, scan};

fn write(root: &Path, name: &str, data: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn assert_same_tree(actual: &MerkleTree, expected: &MerkleTree) {
    assert_eq!(actual.root_hash(), expected.root_hash());
    assert_eq!(
        actual.iter().collect::<BTreeMap<_, _>>(),
        expected.iter().collect::<BTreeMap<_, _>>()
    );
}

fn assert_fresh(scanner: &IncrementalScanner) {
    let tree = scanner.tree();
    assert_same_tree(tree, &scan(tree.root_path()).unwrap());
}

#[test]
fn batch_hashes_each_changed_file_and_shared_ancestor_once() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let files = ["pkg/src/a", "pkg/src/b", "pkg/tests/c"];
    for file in files {
        write(root, file, "old");
    }
    write(root, "unrelated/deep/d", "untouched");
    let mut scanner = IncrementalScanner::new(root, ScanOptions::default()).unwrap();

    for file in files {
        write(root, file, "new");
    }
    let paths = ["pkg/src/b", "pkg/tests/c", "pkg/src/a", "pkg/src/b"].map(PathBuf::from);
    let stats = scanner.update(&paths).unwrap();
    assert_eq!(stats.files_hashed, 3);
    assert_eq!(stats.directories_hashed, 4); // src, tests, pkg, root
    assert_fresh(&scanner);

    assert_eq!(scanner.update(&paths).unwrap().directories_hashed, 0);
    let empty = scanner.update(&[]).unwrap();
    assert_eq!((empty.files_hashed, empty.directories_hashed), (0, 0));
    assert_fresh(&scanner);
}

#[test]
fn moves_additions_and_deletions_prune_empty_branches() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write(root, "old/deep/a", "a");
    write(root, "remove", "b");
    let mut scanner = IncrementalScanner::new(root, ScanOptions::default()).unwrap();

    write(root, "new/nested/c", "c");
    fs::rename(root.join("old/deep/a"), root.join("new/b")).unwrap();
    fs::remove_file(root.join("remove")).unwrap();
    let paths = ["new/b", "old/deep/a", "remove", "new/nested/c"].map(PathBuf::from);
    scanner.update(&paths).unwrap();
    assert_fresh(&scanner);

    fs::rename(root.join("new"), root.join("moved")).unwrap();
    scanner.update(&["moved".into(), "new".into()]).unwrap();
    assert_fresh(&scanner);

    fs::remove_dir_all(root.join("moved")).unwrap();
    scanner.update(&["moved".into()]).unwrap();
    assert_fresh(&scanner);
    assert_eq!(scanner.tree().len(), 1);
}

#[test]
fn a_path_can_switch_between_file_and_directory() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write(root, "entry", "original");
    let mut scanner = IncrementalScanner::new(root, ScanOptions::default()).unwrap();

    fs::remove_file(root.join("entry")).unwrap();
    write(root, "entry/nested/file", "nested");
    scanner.update(&["entry".into()]).unwrap();
    assert_fresh(&scanner);

    fs::remove_dir_all(root.join("entry")).unwrap();
    write(root, "entry", "replacement");
    scanner.update(&["entry".into()]).unwrap();
    assert_fresh(&scanner);
}

#[test]
fn changing_ignore_rules_rechecks_membership_without_file_events() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join(".git")).unwrap();
    write(root, ".gitignore", "skip/\n");
    write(root, "skip/hidden", "hidden");
    write(root, "keep", "visible");
    let mut scanner = IncrementalScanner::new(root, ScanOptions::default()).unwrap();

    write(root, "skip/hidden", "still hidden");
    scanner.update(&["skip/hidden".into()]).unwrap();
    assert!(scanner.tree().get(Path::new("skip/hidden")).is_none());
    assert_fresh(&scanner);

    write(root, ".gitignore", "keep\n");
    scanner.update(&[".gitignore".into()]).unwrap();
    assert!(scanner.tree().get(Path::new("skip/hidden")).is_some());
    assert!(scanner.tree().get(Path::new("keep")).is_none());
    assert_fresh(&scanner);
}

#[cfg(unix)]
#[test]
fn executable_bit_changes_are_edits() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write(root, "bin/run", "echo hi");
    let mut scanner = IncrementalScanner::new(root, ScanOptions::default()).unwrap();
    let before = *scanner.tree().root_hash();
    fs::set_permissions(root.join("bin/run"), fs::Permissions::from_mode(0o755)).unwrap();
    scanner.update(&["bin/run".into()]).unwrap();
    assert_ne!(*scanner.tree().root_hash(), before);
    assert_fresh(&scanner);
}

#[test]
fn rescan_discovers_changes_without_a_path_list() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write(root, "src/a", "one");
    write(root, "src/b", "two");
    write(root, "other/c", "untouched");
    let mut scanner = IncrementalScanner::new(root, ScanOptions::default()).unwrap();

    write(root, "src/a", "new");
    fs::remove_file(root.join("src/b")).unwrap();
    write(root, "docs/index", "added");
    let stats = scanner.rescan().unwrap();
    assert_eq!(stats.directories_hashed, 3); // src, docs, root
    assert_fresh(&scanner);
    assert_eq!(scanner.rescan().unwrap().directories_hashed, 0);
    assert_fresh(&scanner);
}

#[test]
fn invalid_batch_leaves_the_previous_snapshot_intact() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write(root, "good", "old");
    let mut scanner = IncrementalScanner::new(root, ScanOptions::default()).unwrap();
    let before = scanner.tree().clone();

    write(root, "good", "new");
    let result = scanner.update(&["good".into(), "../outside".into()]);
    assert!(result.is_err());
    assert_same_tree(scanner.tree(), &before);
    scanner.update(&["good".into()]).unwrap();
    assert_fresh(&scanner);
}

#[test]
fn git_branch_round_trip_restores_the_original_tree() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", root.join("empty-config"))
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-b", "first"]);
    for name in ["a", "m", "z"] {
        write(root, name, name);
    }
    git(&["add", "."]);
    git(&["commit", "-m", "first"]);
    let mut scanner = IncrementalScanner::new(root, ScanOptions::default()).unwrap();
    let first = scanner.tree().clone();

    git(&["switch", "-c", "second"]);
    fs::rename(root.join("m"), root.join("k")).unwrap();
    write(root, "z", "second");
    write(root, "lib/new", "added");
    git(&["add", "-A"]);
    git(&["commit", "-m", "second"]);
    let changes = ["z", "k", "m", "lib/new"].map(PathBuf::from);
    scanner.update(&changes).unwrap();
    assert_fresh(&scanner);
    let second = scanner.tree().clone();
    assert_ne!(first.root_hash(), second.root_hash());

    git(&["switch", "first"]);
    scanner.update(&changes).unwrap();
    assert_same_tree(scanner.tree(), &first);
    assert_fresh(&scanner);

    git(&["switch", "second"]);
    scanner.rescan().unwrap();
    assert_same_tree(scanner.tree(), &second);
}

#[cfg(unix)]
#[test]
fn replacing_a_parent_with_a_symlink_does_not_import_its_target() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("work");
    write(&root, "src/file", "before");
    let mut scanner = IncrementalScanner::new(&root, ScanOptions::default()).unwrap();
    fs::remove_dir_all(root.join("src")).unwrap();
    write(tmp.path(), "other/file", "outside");
    std::os::unix::fs::symlink(tmp.path().join("other"), root.join("src")).unwrap();
    scanner.update(&["src/file".into()]).unwrap();
    assert_fresh(&scanner);
    assert_eq!(scanner.tree().len(), 1);
}

#[test]
fn losing_the_root_is_an_error_even_for_a_deletion() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("work");
    write(&root, "file", "before");
    let mut scanner = IncrementalScanner::new(&root, ScanOptions::default()).unwrap();
    let before = scanner.tree().clone();
    fs::remove_dir_all(&root).unwrap();
    assert!(scanner.update(&["file".into()]).is_err());
    assert_same_tree(scanner.tree(), &before);
}

#[cfg(unix)]
#[test]
fn linked_files_in_other_folders_follow_directory_edits() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write(root, "src/a", "old");
    fs::hard_link(root.join("src/a"), root.join("alias")).unwrap();
    let mut scanner = IncrementalScanner::new(root, ScanOptions::default()).unwrap();
    write(root, "src/a", "new");
    write(root, "extra", "added");
    scanner.update(&["src".into(), "extra".into()]).unwrap();
    assert_fresh(&scanner);
}

#[cfg(unix)]
#[test]
fn replacing_the_root_with_a_link_preserves_the_snapshot() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("work");
    write(&root, "a", "before");
    let mut scanner = IncrementalScanner::new(&root, ScanOptions::default()).unwrap();
    let before = scanner.tree().clone();
    fs::remove_dir_all(&root).unwrap();
    write(tmp.path(), "other/a", "outside");
    std::os::unix::fs::symlink(tmp.path().join("other"), root).unwrap();
    assert!(scanner.update(&["a".into()]).is_err());
    assert_same_tree(scanner.tree(), &before);
}

#[test]
fn cache_restarts_reconcile_membership_and_ignore_corrupt_state() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("project");
    let cache = tmp.path().join("cache");
    write(&root, "old/file", "keep these contents");
    write(&root, "keep", "unchanged across restarts");
    write(&root, "remove", "gone after restart");
    write(&root, "edit", "old");
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let mut first =
        IncrementalScanner::new_with_cache(&root, ScanOptions::default(), &cache).unwrap();
    first.save_cache().unwrap();
    fs::rename(root.join("old"), root.join("new")).unwrap();
    fs::remove_file(root.join("remove")).unwrap();
    write(&root, "add", "new path");
    write(&root, "edit", "new");

    let mut restarted =
        IncrementalScanner::new_with_cache(&root, ScanOptions::default(), &cache).unwrap();
    assert_fresh(&restarted);
    restarted.save_cache().unwrap();

    let records: Vec<_> = fs::read_dir(&cache)
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    #[cfg(unix)]
    assert_eq!(records.len(), 1);
    for entry in records {
        fs::write(entry.path(), "{invalid cache").unwrap();
    }
    let restarted =
        IncrementalScanner::new_with_cache(&root, ScanOptions::default(), &cache).unwrap();
    assert_fresh(&restarted);
}
