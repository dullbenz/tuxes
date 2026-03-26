use criterion::{Criterion, criterion_group, criterion_main};
use std::fs;
use std::path::Path;
use tempfile::TempDir;
use tuxes_hash::{ScanOptions, scan, scan_with_options};

fn create_test_tree(dir: &Path, depth: usize, files_per_dir: usize) {
    if depth == 0 {
        return;
    }
    for i in 0..files_per_dir {
        let content = format!("file content {depth}-{i}");
        fs::write(dir.join(format!("file_{i}.txt")), &content).unwrap();
    }
    for i in 0..3 {
        let child = dir.join(format!("dir_{i}"));
        fs::create_dir_all(&child).unwrap();
        create_test_tree(&child, depth - 1, files_per_dir);
    }
}

fn bench_scan_small(c: &mut Criterion) {
    let tmp = TempDir::new().unwrap();
    create_test_tree(tmp.path(), 3, 5); // ~65 files

    c.bench_function("scan_small_tree_65_files", |b| {
        b.iter(|| scan(tmp.path()).unwrap());
    });
}

fn bench_scan_medium(c: &mut Criterion) {
    let tmp = TempDir::new().unwrap();
    create_test_tree(tmp.path(), 4, 5); // ~200 files

    c.bench_function("scan_medium_tree_200_files", |b| {
        b.iter(|| scan(tmp.path()).unwrap());
    });
}

fn bench_scan_single_thread(c: &mut Criterion) {
    let tmp = TempDir::new().unwrap();
    create_test_tree(tmp.path(), 3, 5);

    let opts = ScanOptions {
        threads: Some(1),
        ..Default::default()
    };

    c.bench_function("scan_small_tree_single_thread", |b| {
        b.iter(|| scan_with_options(tmp.path(), &opts).unwrap());
    });
}

criterion_group!(
    benches,
    bench_scan_small,
    bench_scan_medium,
    bench_scan_single_thread
);
criterion_main!(benches);
