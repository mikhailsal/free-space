//! Snapshots of backends not in use: a backend switch leaves the old backend's
//! snapshot behind, and no scan reads or removes it.

use super::{Check, fail, pass};
use crate::prune::{self, Found};

/// `None` when the config cannot be read: the `config` check reports that.
pub(super) fn retired_check() -> Option<Check> {
    let found = Found::load().ok()?;
    let base = found.base.display();
    if found.retired.is_empty() {
        return Some(pass(
            "retired",
            format!("no snapshots of unused backends in {base}"),
        ));
    }
    let list: Vec<String> = found.retired.iter().map(prune::describe).collect();
    let list = list.join("; ");
    Some(if found.stale() {
        fail(
            "retired",
            format!("snapshots of unused backends in {base}: {list}"),
            found.fix(),
        )
    } else {
        pass(
            "retired",
            format!("{list}: a recent --backend run; freespace prune lists it"),
        )
    })
}
