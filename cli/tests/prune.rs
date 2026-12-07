//! `prune`, and the `doctor` check and `status` line that point to it: a backend
//! not in use (here v2, while v1 is configured) leaves a snapshot that nothing
//! reads or rewrites. Removing it keeps the configured snapshot, files
//! freespace did not write, and data a running scan holds.

use std::fs;
use std::os::fd::AsRawFd;
use std::time::{Duration, SystemTime};

use serde_json::Value;

mod common;

use common::Env;

/// A v1 snapshot (the configured backend) and a v2 one from a `--backend v2` run.
fn two_backends() -> Env {
    let e = Env::new();
    let r = e.root();
    fs::create_dir_all(r.join("a")).unwrap();
    fs::write(r.join("a/f"), vec![1u8; 64 << 10]).unwrap();
    let root = r.to_str().unwrap();
    for args in [vec!["scan", root], vec!["--backend", "v2", "scan", root]] {
        let o = e.run(&args);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    e
}

/// Make the v2 files look as if no scan wrote them for 40 days.
fn age_v2(e: &Env) {
    let old = SystemTime::now() - Duration::from_secs(40 * 86400);
    for entry in fs::read_dir(e.snap().join("v2")).unwrap().flatten() {
        if entry.file_type().unwrap().is_file() {
            let f = fs::File::options().write(true).open(entry.path()).unwrap();
            f.set_modified(old).unwrap();
        }
    }
}

fn json(e: &Env, args: &[&str]) -> Value {
    let o = e.run(args);
    serde_json::from_slice(&o.stdout).unwrap_or_else(|_| {
        panic!(
            "{args:?}: {}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    })
}

fn text(e: &Env, args: &[&str]) -> String {
    String::from_utf8_lossy(&e.run(args).stdout).into_owned()
}

fn retired_check(e: &Env) -> Value {
    let v = json(e, &["doctor", "--json"]);
    v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "retired")
        .cloned()
        .unwrap_or_else(|| panic!("no retired check in {v}"))
}

#[test]
fn an_old_snapshot_of_another_backend_is_reported_then_removed() {
    let e = two_backends();
    age_v2(&e);
    let v2 = e.snap().join("v2");

    let preview = json(&e, &["prune", "--json"]);
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["keep"], serde_json::json!(["v1"]));
    let retired = preview["retired"].as_array().unwrap();
    assert_eq!(retired.len(), 1, "{preview}");
    assert_eq!(retired[0]["backend"], "v2");
    let files: Vec<&str> = retired[0]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    assert!(
        files.iter().any(|f| f.ends_with("/v2/generations.db")),
        "{files:?}"
    );
    assert!(preview["allocated"].as_u64().unwrap() > 0);
    assert_eq!(preview["freed"], 0);
    assert!(
        v2.join("generations.db").exists(),
        "a preview removes nothing"
    );

    let listed = text(&e, &["prune"]);
    assert!(listed.contains("(in use: v1)"), "{listed}");
    assert!(
        listed.contains("Run `sudo freespace prune --yes`"),
        "{listed}"
    );

    let check = retired_check(&e);
    assert_eq!(check["ok"], false, "{check}");
    assert!(check["detail"].as_str().unwrap().contains("v2 "), "{check}");
    assert_eq!(check["fix"], "sudo freespace prune --yes");
    let hint = "Snapshots of unused backends (v2) take";
    assert!(text(&e, &["status"]).contains(hint));
    assert!(text(&e, &[]).contains(hint), "bare freespace says it too");

    fs::write(v2.join("notes.txt"), "not ours").unwrap();
    let done = json(&e, &["prune", "--yes", "--json"]);
    assert_eq!(done["dry_run"], false);
    assert!(done["freed"].as_u64().unwrap() > 0, "{done}");
    let kept = done["retired"][0]["kept"].as_array().unwrap();
    assert_eq!(kept, &[Value::from(format!("{}/", v2.display()))]);
    assert!(!v2.join("generations.db").exists());
    assert_eq!(
        fs::read_to_string(v2.join("notes.txt")).unwrap(),
        "not ours"
    );
    assert!(
        e.snap().join("snapshot.db").exists(),
        "the v1 snapshot stays"
    );

    assert_eq!(retired_check(&e)["ok"], true);
    assert!(!text(&e, &["status"]).contains(hint));
    assert!(text(&e, &["prune"]).starts_with("Nothing to prune"));
}

#[test]
fn a_recent_run_of_another_backend_is_not_a_failure() {
    let e = two_backends();
    let check = retired_check(&e);
    assert_eq!(check["ok"], true, "{check}");
    assert!(
        check["detail"].as_str().unwrap().contains("recent"),
        "{check}"
    );
    assert!(!text(&e, &["status"]).contains("Run: freespace prune"));
}

#[test]
fn the_backend_in_use_for_this_run_is_kept() {
    let e = two_backends();
    age_v2(&e);
    let v = json(&e, &["--backend", "v2", "prune", "--json"]);
    assert_eq!(v["keep"], serde_json::json!(["v1", "v2"]));
    assert_eq!(v["retired"], serde_json::json!([]));
}

#[test]
fn without_root_it_says_to_rerun_with_sudo() {
    use std::os::unix::fs::PermissionsExt;
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let e = two_backends();
    let v2 = e.snap().join("v2");
    fs::set_permissions(v2.join(".lock"), fs::Permissions::from_mode(0o444)).unwrap();
    fs::set_permissions(&v2, fs::Permissions::from_mode(0o555)).unwrap();
    let v = json(&e, &["prune", "--yes", "--json"]);
    fs::set_permissions(&v2, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(v["error"]["code"], "NOT_ROOT", "{v}");
    assert_eq!(v["error"]["fix"], "sudo freespace prune --yes");
    assert!(v2.join("generations.db").exists());
}

#[test]
fn a_running_scan_of_that_backend_keeps_its_files() {
    let e = two_backends();
    age_v2(&e);
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(e.snap().join("v2/.lock"))
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let o = e.run(&["prune", "--yes", "--json"]);
    assert!(!o.status.success());
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["error"]["code"], "LOCK", "{v}");
    assert!(e.snap().join("v2/generations.db").exists());
}

// Value: protects=prune deletes only freespace's own files, never a symlink target;
// fails_when=remove follows a symlinked backend dir or file into its target;
// why_new=core tests only cover listing; no CLI test removes next to symlinks; seam=none;
// no_claim=uninstall's own symlink handling (namespace fixture)
#[test]
fn symlinks_are_never_followed_when_removing() {
    use std::os::unix::fs::symlink;
    let e = two_backends();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("generations.db"), "target").unwrap();
    fs::write(outside.path().join("precious"), "target").unwrap();
    // a v2 file that is a symlink: the link goes, its target stays
    let v2 = e.snap().join("v2");
    fs::remove_file(v2.join("progress.json")).ok();
    symlink(outside.path().join("precious"), v2.join("progress.json")).unwrap();
    let done = json(&e, &["prune", "--yes", "--json"]);
    assert_eq!(done["dry_run"], false);
    assert!(fs::symlink_metadata(v2.join("progress.json")).is_err());
    assert_eq!(
        fs::read(outside.path().join("precious")).unwrap(),
        b"target"
    );

    // a symlinked backend directory is skipped altogether
    let e = two_backends();
    let v2 = e.snap().join("v2");
    fs::remove_dir_all(&v2).unwrap();
    symlink(outside.path(), &v2).unwrap();
    let v = json(&e, &["prune", "--yes", "--json"]);
    assert_eq!(v["retired"], serde_json::json!([]), "{v}");
    assert_eq!(
        fs::read(outside.path().join("generations.db")).unwrap(),
        b"target"
    );
}

// Value: protects=prune refuses while a v2 reader holds the store, deleting nothing,
// and the failed attempt does not make the old data look recent to doctor;
// fails_when=the reader lease is not taken, so a pinned WAL is deleted under a query,
// or the lock prune rewrote counts as a write; why_new=only the scan writer lock is
// tested, the reader lease path is separate; seam=none; no_claim=lease released after prune
#[test]
fn an_open_v2_reader_keeps_the_files() {
    let e = two_backends();
    age_v2(&e);
    let lease = fs::File::options()
        .read(true)
        .write(true)
        .open(e.snap().join("v2/generations.db.readers"))
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(lease.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) },
        0
    );
    let o = e.run(&["prune", "--yes", "--json"]);
    assert!(!o.status.success());
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["error"]["code"], "LOCK", "{v}");
    assert!(e.snap().join("v2/generations.db").exists());
    assert!(e.snap().join("v2/.lock").exists());
    assert_eq!(retired_check(&e)["ok"], false, "still 40 days old");
}

// Value: protects=prune removes a retired backend's emptied directory but not the base;
// fails_when=remove_empty_dir is dropped (dir lingers) or removes the in-use backend's dir;
// why_new=the main test keeps v2/ because of a foreign file; empty case untested; seam=none;
// no_claim=coarse backend naming
#[test]
fn an_emptied_backend_directory_goes_too() {
    let e = two_backends();
    let v2 = e.snap().join("v2");
    let done = json(&e, &["prune", "--yes", "--json"]);
    assert!(done["retired"][0]["kept"].as_array().unwrap().is_empty());
    assert!(!v2.exists(), "the emptied v2/ is removed");
    assert!(e.snap().join("snapshot.db").exists());
    assert!(text(&e, &["prune"]).starts_with("Nothing to prune"));
}

// Value: protects=the command prune, doctor and status suggest keeps what the
// `--backend` run kept; fails_when=the suggestion drops `--backend v2`, so running it
// deletes the v2 snapshot the preview listed as in use; why_new=every other test runs
// without an override; seam=none; no_claim=install-timer's note (it sets the config)
#[test]
fn a_backend_override_stays_in_the_suggested_command() {
    let e = two_backends();
    let coarse = e.snap().join("coarse/snapshot.db");
    fs::create_dir_all(coarse.parent().unwrap()).unwrap();
    fs::write(&coarse, vec![1u8; 4096]).unwrap();
    let old = SystemTime::now() - Duration::from_secs(40 * 86400);
    fs::File::options()
        .write(true)
        .open(&coarse)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let fix = "sudo freespace --backend v2 prune --yes";

    let listed = text(&e, &["--backend", "v2", "prune"]);
    assert!(listed.contains("(in use: v1, v2)"), "{listed}");
    assert!(listed.contains(&format!("Run `{fix}`")), "{listed}");
    let doctor = json(&e, &["--backend", "v2", "doctor", "--json"]);
    let check = doctor["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "retired")
        .unwrap();
    assert_eq!(check["fix"], fix, "{check}");
    let status = text(&e, &["--backend", "v2", "status"]);
    assert!(
        status.contains("Run: freespace --backend v2 prune"),
        "{status}"
    );

    let done = json(&e, &["--backend", "v2", "prune", "--yes", "--json"]);
    assert_eq!(done["retired"][0]["backend"], "coarse", "{done}");
    assert!(!coarse.exists());
    assert!(e.snap().join("v2/generations.db").exists(), "v2 stays");
    assert!(e.snap().join("snapshot.db").exists(), "v1 stays");
}
