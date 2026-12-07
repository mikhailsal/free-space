//! The files each snapshot backend writes, and the data backends other than the
//! configured one left behind (`prune`, `doctor`, `install-timer --uninstall`).
//!
//! Files are found by the names freespace gives them, never by following a
//! symlink: a backend directory that is a symlink is skipped, and anything else
//! in a snapshot directory (a user's file, a SQLite temp dir) is not ours.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::{CURRENT, LOCK, PREV, PREV_TMP, PROGRESS, STAGE, STATE};
use crate::config::Backend;

pub const ALL: [Backend; 3] = [Backend::V1, Backend::V2, Backend::Coarse];

/// The v2 store and its bookkeeping, below `<snapshot_dir>/v2`.
pub const V2_FILES: [&str; 10] = [
    "generations.db",
    "generations.db-wal",
    "generations.db-shm",
    "generations.db-journal",
    "generations.db.readers",
    STATE,
    "state.json.tmp",
    PROGRESS,
    "progress.json.tmp",
    LOCK,
];

/// The v1 snapshot files: in `<snapshot_dir>` itself, and for coarse in `<snapshot_dir>/coarse`.
const V1_FILES: [&str; 9] = [
    CURRENT,
    PREV,
    PREV_TMP,
    STAGE,
    STATE,
    LOCK,
    PROGRESS,
    "state.json.tmp",
    "progress.json.tmp",
];

/// One backend's files in its directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leftover {
    pub backend: Backend,
    pub dir: PathBuf,
    pub files: Vec<PathBuf>,
    /// Bytes on disk, what removing the files frees.
    pub allocated: u64,
    /// The newest modification time among the files but the lock: when a scan
    /// last wrote them. Taking the writer lock rewrites the lock file, even in a
    /// `prune` that then fails, so it would make old data look new.
    pub newest_mtime: i64,
}

/// The directory a backend keeps its files in below the configured snapshot directory.
pub fn dir(base: &Path, backend: Backend) -> PathBuf {
    match backend.subdir() {
        None => base.to_path_buf(),
        Some(name) => base.join(name),
    }
}

/// The backend's own directory (`v2/`, `coarse/`) is a symlink; v1 has none.
pub fn symlinked(base: &Path, backend: Backend) -> bool {
    backend.subdir().is_some()
        && fs::symlink_metadata(dir(base, backend)).is_ok_and(|m| m.file_type().is_symlink())
}

/// The backend's files in `dir` that exist: the fixed names, then its temporaries.
/// Directories are never listed.
pub fn files(backend: Backend, dir: &Path) -> Vec<PathBuf> {
    let fixed: &[&str] = match backend {
        Backend::V2 => &V2_FILES,
        Backend::V1 | Backend::Coarse => &V1_FILES,
    };
    let mut out: Vec<PathBuf> = fixed
        .iter()
        .map(|name| dir.join(name))
        .filter(|p| not_dir(p))
        .collect();
    let mut temporaries: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| temporary(backend, n))
        })
        .map(|e| e.path())
        .filter(|p| not_dir(p) && !out.contains(p))
        .collect();
    temporaries.sort();
    out.append(&mut temporaries);
    out
}

/// What a backend left in its directory; `None` when it holds none of its files
/// or its directory is a symlink.
pub fn leftover(base: &Path, backend: Backend) -> Option<Leftover> {
    if symlinked(base, backend) {
        return None;
    }
    let dir = dir(base, backend);
    let files = files(backend, &dir);
    if files.is_empty() {
        return None;
    }
    let (mut allocated, mut written, mut locked) = (0, 0, 0);
    for (f, meta) in files
        .iter()
        .filter_map(|f| fs::symlink_metadata(f).ok().map(|m| (f, m)))
    {
        allocated += allocated_bytes(&meta);
        let t = if f.ends_with(LOCK) {
            &mut locked
        } else {
            &mut written
        };
        *t = (*t).max(meta.mtime());
    }
    // A lone lock file: its own time is all there is.
    let newest_mtime = if written == 0 { locked } else { written };
    Some(Leftover {
        backend,
        dir,
        files,
        allocated,
        newest_mtime,
    })
}

/// The data of every backend not in `keep`, in `ALL` order.
pub fn retired(base: &Path, keep: &[Backend]) -> Vec<Leftover> {
    ALL.into_iter()
        .filter(|b| !keep.contains(b))
        .filter_map(|b| leftover(base, b))
        .collect()
}

pub fn allocated_bytes(meta: &fs::Metadata) -> u64 {
    meta.blocks().saturating_mul(512)
}

fn not_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| !m.is_dir())
}

/// `crash-<secs>.log` from any backend, v1's `snapshot.<generation>.tmp`, v2's
/// `scan-<16 hex>.stage.tmp`.
fn temporary(backend: Backend, name: &str) -> bool {
    let between = |prefix: &str, suffix: &str| {
        name.strip_prefix(prefix)
            .and_then(|s| s.strip_suffix(suffix))
            .filter(|s| !s.is_empty())
    };
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let crash = between("crash-", ".log").is_some_and(digits);
    match backend {
        Backend::V1 | Backend::Coarse => crash || between("snapshot.", ".tmp").is_some_and(digits),
        Backend::V2 => {
            crash
                || between("scan-", ".stage.tmp").is_some_and(|s| {
                    s.len() == 16
                        && s.bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                })
        }
    }
}

#[cfg(test)]
mod tests;
