//! `prune [--yes] [--json]`: snapshots of backends not in use. Switching backends
//! (v1 to coarse, say) leaves the old backend's snapshot behind, and no scan reads
//! or rewrites it again. Without `--yes`, list it; with `--yes`, remove it.

use std::path::{Path, PathBuf};

use clap::Args;
use freespace_core::config::{self, Backend};
use freespace_core::format;
use freespace_core::platform::now_secs;
use freespace_core::queries::types::{PruneResponse, RetiredBackend};
use freespace_core::snapshot::backends::{self, Leftover};
use freespace_core::{Error, ErrorCode, Result};

use crate::output;

pub mod remove;

#[derive(Args)]
pub struct PruneArgs {
    /// Remove the listed files (root); without it, prune only lists them
    #[arg(long)]
    pub yes: bool,
    /// Print the answer as JSON on stdout (shape: `freespace schema`)
    #[arg(long)]
    pub json: bool,
}

/// The configured snapshot directory and what backends not in use left there.
pub struct Found {
    pub base: PathBuf,
    pub keep: Vec<Backend>,
    pub retired: Vec<Leftover>,
}

impl Found {
    /// The configured backend stays, and so does the one `--backend` selects.
    pub fn load() -> Result<Self> {
        let loaded = config::load()?;
        let mut keep = vec![loaded.config.backend];
        if let Some(b) = crate::backend::selected().filter(|b| !keep.contains(b)) {
            keep.push(b);
        }
        Ok(Self::in_dir(loaded.config.snapshot_dir, keep))
    }

    pub fn in_dir(base: PathBuf, keep: Vec<Backend>) -> Self {
        let retired = backends::retired(&base, &keep);
        Found {
            base,
            keep,
            retired,
        }
    }

    pub fn allocated(&self) -> u64 {
        self.retired.iter().map(|l| l.allocated).sum()
    }

    /// Some of it has not been written for longer than a missed nightly run:
    /// neither the timer nor anyone by hand scans with that backend.
    pub fn stale(&self) -> bool {
        let now = now_secs();
        self.retired
            .iter()
            .any(|l| now - l.newest_mtime > crate::doctor::STALE_SECONDS)
    }

    /// The `prune` command that keeps the same backends: a `--backend` that
    /// selected one besides the configured one goes with it, or the suggested
    /// command would remove that backend's snapshot.
    pub fn command(&self) -> String {
        match self.keep.get(1) {
            Some(b) => format!("freespace --backend {} prune", b.name()),
            None => "freespace prune".to_owned(),
        }
    }

    /// The command that removes what this list shows.
    pub fn fix(&self) -> String {
        format!("sudo {} --yes", self.command())
    }

    /// "v2, v1"
    pub fn names(&self) -> String {
        let names: Vec<&str> = self.retired.iter().map(|l| l.backend.name()).collect();
        names.join(", ")
    }
}

/// "v2 8.9 G, written 37 d ago"
pub fn describe(l: &Leftover) -> String {
    format!(
        "{} {}, written {} ago",
        l.backend.name(),
        format::size(l.allocated),
        format::age(now_secs() - l.newest_mtime)
    )
}

/// The line `status` and bare `freespace` print when unused snapshots waste space.
pub fn hint() -> Option<String> {
    let found = Found::load().ok()?;
    found.stale().then(|| {
        format!(
            "Snapshots of unused backends ({}) take {}. Run: {}",
            found.names(),
            format::size(found.allocated()),
            found.command()
        )
    })
}

/// `install-timer`'s note when another backend's snapshot stays behind.
pub fn install_note(base: &Path, backend: Backend) -> Option<String> {
    let found = Found::in_dir(base.to_path_buf(), vec![backend]);
    (!found.retired.is_empty()).then(|| {
        format!(
            "note: snapshots of unused backends ({}) still take {} in {}; {} removes them",
            found.names(),
            format::size(found.allocated()),
            output::escape(&base.display().to_string()),
            found.fix()
        )
    })
}

pub fn run(a: &PruneArgs) -> output::Result<()> {
    let found = Found::load()?;
    let mut resp = response(&found, !a.yes);
    let mut removed = Vec::new();
    if a.yes && !found.retired.is_empty() {
        let holds = found
            .retired
            .iter()
            .map(|l| remove::hold(l, "prune"))
            .collect::<Result<Vec<_>>>()
            .map_err(|e| with_sudo(e, &found))?;
        for (l, r) in found.retired.iter().zip(&mut resp.retired) {
            let o = remove::remove(l, "prune").map_err(|e| with_sudo(e, &found))?;
            removed.extend(o.removed);
            r.kept = o.failed;
            resp.freed += o.freed;
            if l.backend.subdir().is_some() {
                remove::remove_empty_dir(&l.dir, &mut removed, &mut r.kept);
            }
        }
        drop(holds);
    }
    if a.json {
        output::print_json(&resp)?;
        return Ok(());
    }
    output::print(&text(&found, &resp, &removed))?;
    Ok(())
}

/// Without root the fix is the same command under sudo.
fn with_sudo(mut e: Error, found: &Found) -> Error {
    if e.code == ErrorCode::NotRoot {
        e.fix = Some(found.fix());
    }
    e
}

fn response(found: &Found, dry_run: bool) -> PruneResponse {
    let retired = found
        .retired
        .iter()
        .map(|l| RetiredBackend {
            backend: l.backend.name().into(),
            dir: l.dir.display().to_string(),
            files: l.files.iter().map(|f| f.display().to_string()).collect(),
            allocated: l.allocated,
            newest_mtime: l.newest_mtime,
            kept: Vec::new(),
        })
        .collect();
    PruneResponse {
        snapshot_dir: found.base.display().to_string(),
        keep: found.keep.iter().map(|b| b.name().to_owned()).collect(),
        dry_run,
        retired,
        allocated: found.allocated(),
        freed: 0,
    }
}

fn text(found: &Found, r: &PruneResponse, removed: &[String]) -> String {
    let keep: Vec<&str> = found.keep.iter().map(|b| b.name()).collect();
    let keep = keep.join(", ");
    let base = output::escape(&r.snapshot_dir);
    if found.retired.is_empty() {
        return format!("Nothing to prune: {base} holds no snapshots of backends but {keep}.\n");
    }
    if r.dry_run {
        let mut out = format!("{base} holds snapshots of backends not in use (in use: {keep}):\n");
        for l in &found.retired {
            let n = l.files.len();
            out.push_str(&format!(
                "  {:<7} {:>7}  {n} file{} in {}, written {} ago\n",
                l.backend.name(),
                format::size(l.allocated),
                if n == 1 { "" } else { "s" },
                output::escape(&l.dir.display().to_string()),
                format::age(now_secs() - l.newest_mtime)
            ));
        }
        out.push_str(&format!(
            "Run `{}` to remove them and free {}.\n",
            found.fix(),
            format::size(r.allocated)
        ));
        return out;
    }
    let mut out = String::new();
    for p in removed {
        out.push_str(&format!("removed  {}\n", output::escape(p)));
    }
    for k in r.retired.iter().flat_map(|b| &b.kept) {
        let why = if k.ends_with('/') {
            "holds files freespace did not write"
        } else {
            "could not remove it"
        };
        out.push_str(&format!("kept     {} ({why})\n", output::escape(k)));
    }
    out.push_str(&format!("Freed {}.\n", format::size(r.freed)));
    out
}
