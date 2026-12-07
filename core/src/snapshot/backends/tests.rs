use std::fs;
use std::path::Path;

use super::*;

fn touch(p: &Path, bytes: usize) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, vec![1u8; bytes]).unwrap();
}

fn names(files: &[PathBuf], dir: &Path) -> Vec<String> {
    files
        .iter()
        .map(|f| f.strip_prefix(dir).unwrap().display().to_string())
        .collect()
}

#[test]
fn lists_only_the_files_each_backend_writes() {
    let t = tempfile::tempdir().unwrap();
    let base = t.path();
    for n in [
        "snapshot.db",
        "state.json",
        ".lock",
        "snapshot.7.tmp",
        "crash-1700000000.log",
        // not ours: a user's file, a stray name, a SQLite temp dir
        "notes.txt",
        "snapshot.x.tmp",
        "crash-.log",
    ] {
        touch(&base.join(n), 10);
    }
    fs::create_dir_all(base.join("sqlite-tmp")).unwrap();
    for n in [
        "generations.db",
        "generations.db-wal",
        "scan-0123456789abcdef.stage.tmp",
        "scan-123.stage.tmp",
    ] {
        touch(&base.join("v2").join(n), 10);
    }
    let v1 = files(Backend::V1, base);
    assert_eq!(
        names(&v1, base),
        [
            "snapshot.db",
            "state.json",
            ".lock",
            "crash-1700000000.log",
            "snapshot.7.tmp"
        ]
    );
    let v2_dir = base.join("v2");
    assert_eq!(
        names(&files(Backend::V2, &v2_dir), &v2_dir),
        [
            "generations.db",
            "generations.db-wal",
            "scan-0123456789abcdef.stage.tmp"
        ]
    );
    assert!(files(Backend::Coarse, &base.join("coarse")).is_empty());
}

#[test]
fn retired_skips_kept_backends_and_symlinked_directories() {
    let t = tempfile::tempdir().unwrap();
    let base = t.path();
    touch(&base.join("snapshot.db"), 8192);
    touch(&base.join("coarse/snapshot.db"), 10);
    let elsewhere = tempfile::tempdir().unwrap();
    touch(&elsewhere.path().join("generations.db"), 10);
    std::os::unix::fs::symlink(elsewhere.path(), base.join("v2")).unwrap();

    let found = retired(base, &[Backend::Coarse]);
    assert_eq!(found.len(), 1, "{found:?}");
    let v1 = &found[0];
    assert_eq!(v1.backend, Backend::V1);
    assert_eq!(v1.dir, base);
    assert!(v1.allocated >= 8192, "{}", v1.allocated);
    assert!(v1.newest_mtime > 0);
    assert!(symlinked(base, Backend::V2));
    assert!(leftover(base, Backend::V2).is_none());

    let both = retired(base, &[]);
    let kinds: Vec<Backend> = both.iter().map(|l| l.backend).collect();
    assert_eq!(kinds, [Backend::V1, Backend::Coarse]);
}
