# Changelog

All notable changes to this project. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow [SemVer](https://semver.org/). The snapshot format and the `--json` answers (`skill/schema.json`) are part of the public interface: a breaking change to either bumps the major version once 1.0 is out.

## [Unreleased]

## [0.3.3] - 2026-12-19

### Fixed

- The web page lets you dismiss the “Scan incomplete” warning for the current snapshot. Loading another incomplete snapshot shows the warning again.

### Security

- Updated `serde_json` to 1.0.157 to address RUSTSEC-2026-0649, RUSTSEC-2026-0650 and RUSTSEC-2026-0659.

## [0.3.2] - 2026-12-07

### Added

- `freespace prune` lists the snapshots of backends other than the configured one. Switching from v1 to coarse or v2, or back, left the old snapshot on disk, and nothing read, rewrote or removed it (9.8 GiB on the author's machine). It removes nothing; `sudo freespace prune --yes` removes the files freespace wrote there while holding each backend's lock, so a running scan or an open v2 query keeps its files. Files freespace did not write, symlink targets and a symlinked backend directory stay. `--json` answers with `PruneResponse` (`freespace schema`).
- `freespace doctor` has a `retired` check. It fails, with `sudo freespace prune --yes` as the fix, once such a snapshot has not been written for 26 hours; one a recent `--backend` run wrote passes. `freespace status` and bare `freespace` print a line pointing to `freespace prune` in the same case, and `install-timer` prints a note when the backend it configures leaves another one's snapshot behind.

### Changed

- `sudo freespace install-timer --uninstall` removes the snapshots of every backend, not only the configured one's. A v2 or coarse install kept the v1 snapshot in place, and nothing would ever have removed it after uninstalling.
- Uninstall removes the snapshots first. When a snapshot file cannot be removed, it stops with an error that names the file and keeps the config and the binary, so rerunning it finishes the job; it used to report success and leave the file with nothing to remove it.

### Security

- The bundled SQLite is 3.54 (rusqlite 0.43, libsqlite3-sys 0.40). SQLite before 3.54 could return uninitialized memory when it opened a database together with a `-wal` file whose page size differs (RUSTSEC-2026-0459, CVE-2026-119375). freespace opens the snapshot files that root writes in a directory only root can write, so the risk was low; still, every build carried the affected library. Building freespace now needs Rust 1.89 or newer.

## [0.3.1] - 2026-11-09

### Changed

- `--help` describes every option. Fifteen options showed a flag and nothing else: `--json` of `ls`, `top`, `find`, `diff`, `status`, `doctor`, `maintain` and `install-timer`, `--limit` of `top`, `find` and `diff`, `--min-size` and `--snapshot` of `find`, and `--dir` of `skill install` and `skill uninstall`. A test now fails when any option of any command has no description.

### Fixed

- `sudo freespace install-timer --uninstall` works on a machine without systemd. It stopped with "systemd is not running here" before removing anything, so a machine installed with `--no-timer` could not be uninstalled with the documented command.
- `sudo freespace scan` gives the user who ran `sudo` read access to the snapshot when no timer is installed, that is on a machine without systemd or one installed with `--no-timer`: an ACL, else the `freespace` group. Before, such a scan left a snapshot that only root could read, and `freespace status` stopped with `SNAPSHOT_ACCESS`; the fix it printed, `sudo freespace install-timer`, refuses to run without systemd. A scan that has no sudo user (cron, the timer) grants nothing, and neither does a machine where `install-timer` has set the timer up and chosen the reader.

## [0.3.0] - 2026-11-08

### Added

- Opt-in coarse snapshots (`--backend coarse`, or `backend = "coarse"` in the config) keep the entries above a share of the filesystem (`--coarse-ppm`, default 0.1 %) and fold the rest into exact `[small items]` totals. On the author's 9.8-million-entry disk a prototype wrote a 3.0 MiB snapshot instead of 1.37 GiB and refreshed a folder in 0.3 to 2.4 s instead of 66.6 s; the scan took 22 % longer. The snapshots live in `<snapshot_dir>/coarse/`, v1 stays the default, and answers carry `folded_below` and `folded` so that readers know what is not listed. Releases before 0.3.0 refuse a config that sets `backend = "coarse"` or `coarse_ppm`: every command, the nightly scan included, stops with a config error. Remove both keys (or set `backend = "v1"`) before rolling back. See `docs/coarse-snapshot.md`.
- The web page shows that a snapshot is coarse: a dismissible notice names the fold threshold, stand-in rows read `small items` with their entry count in a muted style, their details say that the total is exact, and Top files and Find note that folded entries are not listed.

## [0.2.0] - 2026-10-27

### Added

- Opt-in v2 snapshots make local refresh update the selected subtree, its ancestors and affected hardlinks while preserving atomic generations and pinned readers. Select v2 explicitly; v1 remains the default.
- `scan --low-memory` uses disk staging and one walker for a smaller process working set. The installer now selects this mode from the scan-size estimate and available RAM, including visible container limits. Saved choices are preserved; `install-timer --low-memory auto|true|false` recalculates or overrides the choice.
- `maintain` performs bounded v2 history cleanup and store maintenance, with crash recovery and retention controls.

### Changed

- V2 revision 5 stores immutable paths once and reduces database size and sampled disk peaks in the published GitHub container comparisons. Full scans remain slower than v1; see the benchmark guide for measured tradeoffs.
- Earlier experimental v2 stores require a new snapshot directory and a full scan. They are not migrated in place; retain the old binary, configuration and state for rollback. Existing v1 snapshots remain supported.
- Full scans and v1 refresh release completed tree data before index construction to reduce overlapping memory allocations.
- Shared Rust, shell, TypeScript, formatting and source-size checks run before pushes and in CI; reproducible benchmark records include container limits and cache conditions.

### Fixed

- Snapshot rotation, corruption and concurrent-reader edge cases now preserve usable generations or return explicit errors. Local refresh preserves mount boundaries, hardlink ownership and ancestor aggregates through deletion and failure recovery.
- Query output escapes terminal control characters, reports output-write failures and distinguishes truncated diffs. Recovery commands quote paths safely, and schema and access errors retain actionable diagnostics.
- Installation and cleanup reject unsafe snapshot paths and nonregular lock/diagnostic files, preserve active readers and writers, and recover abandoned staging files.
- In the GUI, `/` or the Find tab sometimes opened Find without the cursor in the name field: the field was focused from a timer that could run before the form was drawn. It is now focused right after the form is drawn.

## [0.1.1] - 2026-10-23

### Fixed

- The nightly scan skipped `/home` and `/root`. The unit's `ProtectSystem=strict` mounts them (and the snapshot folder) onto themselves inside the unit, and the walk stopped at every same-device mount. It now stops only at mounts that show another part of the filesystem, so nothing is counted twice and those folders are walked. After upgrading, run `sudo systemctl start freespace.service` for a full snapshot now.
- `doctor` asked for 2 % of the used space per snapshot before the first one existed (25 G on a 408 G disk whose snapshot is 1 G). It now estimates from the inodes in use, as `scan` does.
- The first scan showed no progress percent when one of the roots was a FAT partition such as `/boot/efi`.

## [0.1.0] - 2026-10-23

First public release.

### Added

- `scan`: parallel walk of every real filesystem (or the given roots), one snapshot per scan in SQLite, published with a rename so readers never see a partial file; hardlinks counted once; unreadable folders reported as `incomplete` with their paths.
- `ls`, `top`, `find`, `diff`, `status`: answers from the snapshot, not the disk, as tables or `--json` (`ls`, `diff` and `status` in milliseconds; `top` and `find` read a 7.7 M-entry snapshot in parallel in under 1.7 s cold); `top --kind dir --older-than` lists folders by their newest file; `find` totals every match and counts nested matches once.
- `refresh`: rescan one folder into the current snapshot.
- `install-timer`: nightly systemd timer at idle priority, read access for the sudo user through an ACL (group fallback), first scan right away; `--uninstall` removes everything it added.
- `gui` and `serve`: the snapshot in the browser on 127.0.0.1 with a per-run token, keyboard driven, with Browse, Top files, Find and Changes views; over ssh `gui` prints the tunnel line.
- `doctor`: checks the config, timer, unit, binary, `PATH`, access, freshness, last error, free space and skill, and prints a fix for each failing check.
- `skill`: the Claude Code skill (`SKILL.md` plus `schema.json`); `schema` prints the JSON Schema of every answer.
- Error contract: every error has a stable code, exit number, `fix`, `recovery` hint and a `docs` link into the README.
- `install.sh`: one-line install, upgrade and rollback (`--version X`) from GitHub Releases with sha256 checks; static musl builds for x86_64 and aarch64.

[Unreleased]: https://github.com/mikhailsal/free-space/compare/v0.3.3...HEAD
[0.3.3]: https://github.com/mikhailsal/free-space/compare/v0.3.2...v0.3.3
[0.3.2]: https://github.com/mikhailsal/free-space/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/mikhailsal/free-space/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/mikhailsal/free-space/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/mikhailsal/free-space/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/mikhailsal/free-space/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/mikhailsal/free-space/releases/tag/v0.1.0
