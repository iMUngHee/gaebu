# Platform verification

## Linux

0.4.0 storage changes, 2026-11-13: Linux 7.2.15-1-omarchy, x86_64,
Btrfs, Rust 1.99.0. `cargo fmt --check`, strict clippy and `cargo test`
pass (293 passed, 0 failed, 3 helper entry points ignored). Native mod tests
pass 26 of 26; plugin validation passes with the existing missing-author and
catalog-icon warnings.

An isolated CLI process flow exercised Schedule acceptance and retirement,
the unit-close guard and explicit transfer, runtime compaction, archived duty
detail, and registration move. MCP tests recover full archived contracts and
invoke compaction. These checks do not install a global binary or modify a
live team's state.

Debug fixtures on this host: 76 items (43 complete, 1 cancelled, 32 open)
leave 4,191 bytes of tombstone overhead; `show --all` over 2,000 archived items
takes about 98 ms. The 10,000-entry runtime fixture measures about 0.43 ms
for boundary-check/append and 71 ms for locked lookup. These are synthetic
local observations, not production latency guarantees. Unix file/directory
sync ordering is reviewed in code; physical power-loss persistence is untested.

Archive fixture checks also pass with a symlinked `TMPDIR` on Linux. A Unix
subprocess regression exercises the read counter and registration-move checks
through that alias. Fixtures use canonical paths to match registration, and
I/O failure tests use invalid paths rather than assuming an OS-specific error
for a file used as a parent. CI passed on all three platforms with this
fixture correction in run 43739085864 (2026-11-16).

## Windows

Development host: Windows, Rust 1.99.1, `x86_64-pc-windows-gnu`;
Claude Code 2.1.317. Validation is recorded in `docs/verification.md`.
Runtime changes use existing Rust dependencies and the standard OS file lock.

Windows 11 Home 10.0.26300, NTFS, Rust 1.99.1, 2026-12-26, gaebu 0.11.0
with directory flushes: fmt, strict clippy and `cargo test --locked`
(612 passed, 0 failed, 8 ignored) pass, covering the 0.4.0 to 0.11.0 archive,
migration, repair, heal, handoff, purge, removal-failure and lock tests.
`claude plugin test mod` passes 32 of 32, and
`real_pager_delivers_an_automation_report` passes against pager 0.14.0 with a
scratch `PAGER_DB`.

With that pager's roster an isolated Gaebu home vacated a gone Claude session
and kept a Codex session whose host was gone but whose presence was unknown.
Appointing and vacating also save their state in a home on an SMB share
(`//localhost/C$`), which does not support directory flushes. Physical
power-loss persistence is untested.

`scripts/install.ps1` renames a running `gaebu.exe` aside, since Windows does
not overwrite one. Checked in PowerShell 7 and 5.1: a first install, an install
while `gaebu mcp` runs, a failed build, a failed swap and an interrupted one.
`scripts/install.sh` also replaces a running one from Git Bash.

## macOS

macOS 26.4 (arm64, APFS), Rust 1.95.0, 2026-11-11: `cargo fmt --check`,
`cargo clippy --all-targets --locked -- -D warnings` and `cargo test --locked`
(223 passed, including the migration and multi-process Schedule lock/recovery
tests) pass, and `claude plugin test mod` passes 25 of 25. Clippy 1.95 rejects
a negated `is_some_and` that newer toolchains accept; `src/identity.rs` uses
`is_none_or` so both pass.

macOS 26.4 (arm64, APFS), Rust 1.95.0, 2026-11-16, gaebu 0.9.0: fmt, strict
clippy and `cargo test --locked` (534 passed, 0 failed, 8 ignored helper and
real-pager entry points) pass, covering the 0.4.0 to 0.9.0 archive, migration,
repair, heal, handoff, purge and stall tests. `claude plugin test mod` passes
26 of 26, and `real_pager_delivers_an_automation_report` passes against pager
0.8.0 (`84ba3a4`) with a scratch `PAGER_DB`. Strict clippy for
`x86_64-pc-windows-gnu` also runs here and caught a Unix-only test helper
left unused on Windows.

`scripts/install.sh` replaces an installed binary by rename. Copying over it
in place keeps the inode, and macOS then kills the upgraded binary with
SIGKILL on its stale code-signature cache.

## 0.5.0 segmented archives

Linux: shared helper, Schedule and runtime segment/expiry/migration tests run
locally with fmt, strict clippy and the complete Rust suite. Forced interleavings
cover Schedule readers during prefix expiry; unit-only failure injection covers
unlink/sync deferral and publication failure. These do not simulate physical power
loss. Mutation checks cover both implementations; an equal-length extra fsync
mutation in the shared helper is equivalent for retained content.

## 0.5.1 explicit archive healing

Linux: hole recovery, read-only pre-checks, listed/unlisted accounting, partial
unlink/sync failures, retry, legacy migration and failed publication are covered
by the helper, Schedule and runtime tests. These are synthetic filesystem failures,
not physical power-loss tests.

## 0.6.0 Schedule handoff and cancelled-team purge

Linux 7.2.15-1-omarchy, Rust 1.99.0, 2026-11-16: fmt, strict clippy,
`cargo test` (including doctests), nextest (466 passed, 7 helper tests skipped)
and native mod tests (26 passed) succeed in an isolated repository-local `TMPDIR`.
Real CLI/MCP processes exercise handoff, retries, predecessor reads, redispatch,
seatless purge and evidence-backed path adoption. Failure-injection tests cover
publication, unlink/sync retry, repair and legacy Schedule path protection;
physical power-loss persistence remains untested.

## Pending checks

- macOS: exercise binding refresh with a real pager 0.10 roster. On Linux and
  Windows an isolated Gaebu home vacated a gone Claude session and kept a
  Codex session whose host was gone but whose presence was unknown.
- Linux and macOS: inspect narrow/wide, short-height, no-color, long Korean
  and ambiguous-width presentation.
- User terminal themes and a live multi-session project: exercise the operations
  desk with real observations; fixture and engine tests do not prove every theme
  or a remote team's behavior.
- Existing free-form `schedule.md` from another computer: inspect its actual
  contents before proposing a format conversion. Unknown prose is preserved by
  refusal; automatic migration of that unseen file is not established.

Concurrent execution from independent Schedule copies on separate computers is
outside the supported single canonical local-artifact contract.
