//! Remove the installation manifest in its established cleanup order.

use std::fs;
use std::path::Path;

use freespace_core::config::{self, Config};
use freespace_core::platform;
use freespace_core::snapshot::backends::{self, Leftover};
use freespace_core::snapshot::fsutil;
use freespace_core::systemd::{self, BIN_TARGET, SERVICE, TIMER};
use freespace_core::{Error, ErrorCode, Result};

use super::{COMPLETIONS, InstallArgs, systemctl};
use crate::prune::remove::{self, remove_empty_dir};
use crate::{output, skill};

/// The DX manifest (OV-8), in order. Only files freespace writes are removed;
/// a snapshot dir holding anything else is left in place.
pub(super) fn uninstall(a: &InstallArgs) -> output::Result<()> {
    let cfg_path = config::config_path();
    let mut c = config::load_from(&cfg_path)
        .map(|l| l.config)
        .unwrap_or_else(|_| Config::default());
    if let Ok(loaded) = crate::backend::load() {
        c.backend = loaded.config.backend;
    }
    super::lifecycle::validate_backend_base(&c)?;
    let mut removed: Vec<String> = Vec::new();
    let mut kept: Vec<String> = Vec::new();

    let _ = systemctl(&["disable", "--now", TIMER]);
    let _ = systemctl(&["stop", SERVICE]);
    // A manual writer or reader is independent of systemd. Refuse cleanup while
    // one runs, before anything is removed.
    let data: Vec<Leftover> = backends::ALL
        .into_iter()
        .filter_map(|b| backends::leftover(&c.snapshot_dir, b))
        .collect();
    let _holds = data
        .iter()
        .map(|l| remove::hold(l, "uninstall"))
        .collect::<Result<Vec<_>>>()?;
    // Snapshots go first: when one cannot be removed, the config and the
    // binary stay, so rerunning this command can finish the job.
    remove_snapshots(&c.snapshot_dir, &data, &mut removed, &mut kept)?;
    let unit_dir = systemd::unit_dir();
    for u in [TIMER, SERVICE] {
        remove_file(&unit_dir.join(u), &mut removed);
    }
    let _ = systemctl(&["daemon-reload"]);
    let _ = systemctl(&["reset-failed", SERVICE]);

    remove_file(&cfg_path, &mut removed);
    if let Some(parent) = cfg_path.parent()
        && parent == Path::new("/etc/freespace")
    {
        remove_empty_dir(parent, &mut removed, &mut kept);
    }

    for p in COMPLETIONS {
        remove_file(Path::new(p), &mut removed);
    }
    let user = match &a.user {
        Some(n) => platform::user_by_name(n),
        None => platform::invoking_user(),
    };
    if let Some(u) = &user {
        let sd = skill::default_dir_for(u);
        for f in skill::FILES {
            remove_file(&sd.join(f), &mut removed);
        }
        remove_empty_dir(&sd, &mut removed, &mut kept);
    }
    remove_file(Path::new(BIN_TARGET), &mut removed);

    print_report(&removed, &kept, a.json)
}

fn print_report(removed: &[String], kept: &[String], json: bool) -> output::Result<()> {
    if json {
        output::print_json(
            &serde_json::json!({"removed": removed, "kept": kept, "group_kept": fsutil::GROUP}),
        )?;
        return Ok(());
    }
    let mut out = String::from("freespace uninstalled\n");
    for r in removed {
        out.push_str(&format!("  removed  {}\n", output::escape(r)));
    }
    for k in kept {
        out.push_str(&format!(
            "  kept     {} (not empty: holds files freespace did not write)\n",
            output::escape(k)
        ));
    }
    out.push_str(&format!(
        "The group {} stays (harmless): sudo groupdel {} removes it.\n",
        fsutil::GROUP,
        fsutil::GROUP
    ));
    output::print(&out)?;
    Ok(())
}

fn remove_file(p: &Path, removed: &mut Vec<String>) {
    if fs::remove_file(p).is_ok() {
        removed.push(p.display().to_string());
    }
}

/// Every backend's files, not only the configured one's: after uninstall no
/// config names a backend, so another backend's snapshot would stay forever.
fn remove_snapshots(
    base: &Path,
    data: &[Leftover],
    removed: &mut Vec<String>,
    kept: &mut Vec<String>,
) -> Result<()> {
    let mut failed = Vec::new();
    for l in data {
        let o = remove::remove(l, "uninstall")?;
        removed.extend(o.removed);
        failed.extend(o.failed);
    }
    if !failed.is_empty() {
        return Err(not_removed(removed.len(), &failed));
    }
    for b in backends::ALL.into_iter().filter(|b| b.subdir().is_some()) {
        let dir = backends::dir(base, b);
        // Never follow a replaced/symlinked backend directory during cleanup.
        if backends::symlinked(base, b) {
            kept.push(format!("{}/", dir.display()));
        } else {
            remove_empty_dir(&dir, removed, kept);
        }
    }
    remove_empty_dir(base, removed, kept);
    Ok(())
}

/// Uninstall stops before the config and the binary go: without them nothing
/// would know where the files are or remove them later.
fn not_removed(done: usize, failed: &[String]) -> Error {
    Error::new(
        ErrorCode::Generic,
        format!(
            "removed {done} snapshot files but could not remove {}: {}",
            failed.len(),
            failed.join(", ")
        ),
    )
    .with_fix(
        "make them removable (a read-only mount?), then rerun sudo freespace install-timer \
         --uninstall; the config and the binary stay until then",
    )
}
