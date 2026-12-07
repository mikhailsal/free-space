//! Snapshot checks: access, freshness, the recorded error and the next scan's space.

use std::path::PathBuf;

use freespace_core::ErrorCode;
use freespace_core::coarse::FIRST_SCAN_ROWS;
use freespace_core::config;
use freespace_core::format;
use freespace_core::platform::{self, now_secs};
use freespace_core::snapshot::publish;
use freespace_core::snapshot::reader::Snapshot;
use freespace_core::snapshot::{SnapshotDir, lock, state};
use freespace_core::systemd::{SERVICE, TIMER};

use super::{Check, STALE_SECONDS, fail, pass};

pub(super) fn snapshot_checks(
    dir: &SnapshotDir,
    keep_previous: bool,
    roots: &[PathBuf],
    backend: config::Backend,
) -> Vec<Check> {
    let mut v = Vec::new();
    let snap = Snapshot::open_current(dir);
    match &snap {
        Ok(s) => {
            v.push(pass(
                "access",
                format!("{} is readable as {}", dir.current().display(), whoami()),
            ));
            let age = now_secs() - s.meta.scanned_at;
            if age > STALE_SECONDS {
                v.push(fail(
                    "freshness",
                    format!(
                        "snapshot is {} old (generation {})",
                        format::age(age),
                        s.meta.generation
                    ),
                    format!("systemctl list-timers {TIMER}; journalctl -u {SERVICE} -n 50"),
                ));
            } else {
                v.push(pass(
                    "freshness",
                    format!(
                        "generation {} · {} old",
                        s.meta.generation,
                        format::age(age)
                    ),
                ));
            }
        }
        Err(e) => match e.code {
            ErrorCode::NoSnapshot if lock::probe(dir).is_some() => {
                v.push(pass("access", "no snapshot yet: the first scan is running"));
            }
            ErrorCode::NoSnapshot => v.push(fail(
                "access",
                format!("no snapshot in {}", dir.path.display()),
                format!("sudo systemctl start {SERVICE} (or sudo freespace install-timer)"),
            )),
            ErrorCode::Schema => v.push(fail(
                "access",
                e.message.clone(),
                format!("sudo systemctl start {SERVICE} to rescan with this version"),
            )),
            _ => v.push(fail(
                "access",
                e.message.clone(),
                e.fix
                    .clone()
                    .unwrap_or_else(|| "sudo freespace install-timer".into()),
            )),
        },
    }

    v.push(recorded_error_check(dir));

    // the next scan's precheck, computed the same way scan does it; before the
    // first snapshot, from the inodes in use on the roots (the fallback, 2 % of
    // the used space, asked for 8.1 G per snapshot where the real one is 1 G); a coarse
    // snapshot holds a few rows, not one per inode
    let entries = match &snap {
        Ok(s) => Some(s.meta.entries),
        Err(_) if backend == config::Backend::Coarse => Some(FIRST_SCAN_ROWS),
        Err(_) => freespace_core::job::expected_entries(roots),
    };
    if let Some(check) = next_scan_space_check(dir, entries, keep_previous) {
        v.push(check);
    }
    v
}

/// V2 publishes into one transactional database. V1's replacement-file space
/// estimate does not describe its WAL or retention admission policy.
pub(super) fn v2_snapshot_checks(dir: &SnapshotDir) -> Vec<Check> {
    let mut checks = Vec::new();
    match crate::backend::reader(dir).and_then(|reader| reader.meta(false)) {
        Ok(meta) => {
            checks.push(pass(
                "access",
                format!(
                    "{} is readable as {}",
                    crate::backend::database(dir).display(),
                    whoami()
                ),
            ));
            let age = now_secs() - meta.scanned_at;
            checks.push(if age > STALE_SECONDS {
                fail(
                    "freshness",
                    format!(
                        "snapshot is {} old (generation {})",
                        format::age(age),
                        meta.generation
                    ),
                    "sudo freespace --backend v2 scan",
                )
            } else {
                pass(
                    "freshness",
                    format!("generation {} · {} old", meta.generation, format::age(age)),
                )
            });
        }
        Err(error) if error.code == ErrorCode::NoSnapshot && lock::probe(dir).is_some() => {
            checks.push(pass("access", "no snapshot yet: the first scan is running"));
        }
        Err(error) => checks.push(fail(
            "access",
            error.message.clone(),
            "inspect the v2 store; then sudo freespace --backend v2 scan",
        )),
    }
    let mut recorded = recorded_error_check(dir);
    if !recorded.ok {
        recorded.fix =
            Some("inspect the v2 state and store; rerun sudo freespace --backend v2 scan".into());
    }
    checks.push(recorded);
    if dir.as_path().is_dir() {
        checks.push(match platform::statvfs(dir.as_path()) {
            Ok(stats) => pass(
                "space",
                format!(
                    "{} available; v2 checks WAL and retention admission during publication",
                    format::size(stats.avail)
                ),
            ),
            Err(error) => fail(
                "space",
                error.to_string(),
                "check access to the v2 snapshot directory",
            ),
        });
    }
    checks
}

fn recorded_error_check(dir: &SnapshotDir) -> Check {
    match state::read(dir) {
        Ok(Some(st)) => match &st.last_error {
            Some(le) => {
                let fix = match le.op.as_str() {
                    "precheck" | "reserve" => format!(
                        "free space, or set keep_previous = false / move snapshot_dir in {}, then sudo freespace install-timer",
                        config::config_path().display()
                    ),
                    _ => format!("journalctl -u {SERVICE} -n 50"),
                };
                fail(
                    "last_error",
                    format!("{} {}: {}", format::local_date(le.ts), le.op, le.message),
                    fix,
                )
            }
            None => pass("last_error", "none since the last successful scan"),
        },
        Ok(None) => pass("last_error", "no state.json yet"),
        Err(e) => fail(
            "last_error",
            format!("state.json unreadable: {e}"),
            "sudo freespace install-timer",
        ),
    }
}

fn next_scan_space_check(
    dir: &SnapshotDir,
    entries: Option<u64>,
    keep_previous: bool,
) -> Option<Check> {
    if !dir.as_path().is_dir() {
        return None;
    }
    let factor = if keep_previous { 3 } else { 2 };
    Some(match publish::precheck(dir, entries, factor) {
        Ok(i) => pass(
            "space",
            format!(
                "next scan needs {} free, {} available",
                format::size(i.need),
                format::size(i.avail)
            ),
        ),
        Err(e) => fail(
            "space",
            e.message.clone(),
            e.fix
                .clone()
                .unwrap_or_else(|| "free space or move snapshot_dir".into()),
        ),
    })
}

fn whoami() -> String {
    platform::current_user()
        .map(|u| u.name)
        .unwrap_or_else(|| "this user".into())
}
