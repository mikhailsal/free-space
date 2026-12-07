//! Remove a backend's files while holding its locks, so a running scan keeps its
//! files and an open v2 query keeps its pinned generation. Shared by `prune` and
//! `install-timer --uninstall`.

use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::Path;

use freespace_core::config::Backend;
use freespace_core::snapshot::backends::{self, Leftover};
use freespace_core::snapshot::lock::{self, LockGuard};
use freespace_core::snapshot::{SnapshotDir, fsutil};
use freespace_core::{Error, ErrorCode, Result};

/// The backend's writer lock and, for v2, its reader lease; released on drop.
pub struct Hold {
    _writer: Option<LockGuard>,
    _readers: Option<File>,
}

/// Take the writer lock (when the backend has a `.lock`; none is created) and
/// v2's reader lease. Fails with `LOCK` while a scan writes or a query reads.
pub fn hold(l: &Leftover, op: &str) -> Result<Hold> {
    let dir = SnapshotDir::new(&l.dir);
    let has_lock = fs::symlink_metadata(dir.lock()).is_ok_and(|m| m.is_file());
    let writer = if has_lock {
        Some(lock::acquire_with_path_arg(&dir, op, "", None).map_err(|e| busy(e, l.backend))?)
    } else {
        None
    };
    let readers = match l.backend {
        Backend::V2 => reader_lease(&dir, op)?,
        Backend::V1 | Backend::Coarse => None,
    };
    Ok(Hold {
        _writer: writer,
        _readers: readers,
    })
}

fn busy(mut e: Error, backend: Backend) -> Error {
    if e.code == ErrorCode::Lock {
        e.fix = Some(format!(
            "wait for it to finish (freespace --backend {} status shows progress), then rerun",
            backend.name()
        ));
    }
    e
}

/// Hold the existing reader lease exclusively through deletion. Removing a WAL
/// with an in-flight reader would break its pinned generation transaction.
fn reader_lease(dir: &SnapshotDir, op: &str) -> Result<Option<File>> {
    use std::os::fd::AsRawFd;
    let path = dir.path.join("generations.db.readers");
    let file = match fs::OpenOptions::new().read(true).write(true).open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) if denied(&error) => return Err(not_root(op, &path)),
        Err(error) => return Err(Error::io("open v2 reader lease", error)),
    };
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(Error::new(
            ErrorCode::Lock,
            "v2 readers are active: a query, freespace gui or serve has the store open",
        )
        .with_fix("close freespace gui, serve and running queries, then rerun"));
    }
    Ok(Some(file))
}

fn denied(e: &std::io::Error) -> bool {
    e.kind() == ErrorKind::PermissionDenied && !fsutil::is_root()
}

fn not_root(op: &str, what: &Path) -> Error {
    Error::new(
        ErrorCode::NotRoot,
        format!("{op} needs root: it removes {}", what.display()),
    )
    .with_fix(format!("rerun the same {op} command with sudo"))
}

/// What removing one backend's files did.
#[derive(Default)]
pub struct Outcome {
    pub removed: Vec<String>,
    /// Files that are still there after the attempt.
    pub failed: Vec<String>,
    /// Bytes on disk of the removed files.
    pub freed: u64,
}

/// Remove the backend's files (a symlink itself, never its target). Its
/// directory stays: the caller decides whether an empty one goes too.
pub fn remove(l: &Leftover, op: &str) -> Result<Outcome> {
    let mut o = Outcome::default();
    for f in &l.files {
        let bytes = fs::symlink_metadata(f)
            .map(|m| backends::allocated_bytes(&m))
            .unwrap_or(0);
        match fs::remove_file(f) {
            Ok(()) => {
                o.removed.push(f.display().to_string());
                o.freed += bytes;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) if denied(&e) => return Err(not_root(op, f)),
            Err(_) => o.failed.push(f.display().to_string()),
        }
    }
    Ok(o)
}

/// Remove `p` when it is an empty directory; a directory holding other files is kept.
pub fn remove_empty_dir(p: &Path, removed: &mut Vec<String>, kept: &mut Vec<String>) {
    if !p.exists() {
        return;
    }
    match fs::remove_dir(p) {
        Ok(()) => removed.push(format!("{}/", p.display())),
        Err(_) => kept.push(format!("{}/", p.display())),
    }
}
