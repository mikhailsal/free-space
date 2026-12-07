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
