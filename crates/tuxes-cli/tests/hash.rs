use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::process::Command;

fn fingerprint(root: &Path) -> Vec<u8> {
    let output = Command::new(env!("CARGO_BIN_EXE_tuxes"))
        .args(["hash", "--no-cache"])
        .arg(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn fresh_cli_hash_reads_content_above_the_old_size_limit() {
    let project = tempfile::tempdir().unwrap();
    let mut file = File::create(project.path().join("large")).unwrap();
    let size = 101 * 1024 * 1024;
    file.set_len(size).unwrap();
    let before = fingerprint(project.path());
    file.seek(SeekFrom::Start(size - 1)).unwrap();
    file.write_all(&[1]).unwrap();
    drop(file);
    assert_ne!(before, fingerprint(project.path()));
}
