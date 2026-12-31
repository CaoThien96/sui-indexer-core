# Simplify: monitoring-dashboard unit control (diff 4da24c3..3c5e8ab)
Architect, 2026-12-31T12:20 UTC+7. All path:line at 3c5e8ab. Callers checked with `git grep -n <name> 3c5e8ab -- indexer/`. Builder check.sh PASS and scope PASS (4 files) in /workspace/md-control-logs/check.log; dash_control 6 passed (/workspace/md-control-logs/dash_control.log:13). The snapshot unit's simplify content is in git at 5e101d5.

## Rulings
1. Mutex per ControlWriter instance (control.rs:41-45, :76): **accept; the server must share one writer.** plan.md unit 4 now has test (j).
   - Spec "Control write algorithm" says "Serialized by a mutex". The struct is the natural owner.
   - Two writers would break more than "last writer wins". Every write uses the same temp name `<name>.dash-new` (control.rs:171-176) and opens it with truncate (:178-182). Two unserialized writes can truncate and interleave in one temp file, then rename the other request's bytes (or a mix) over control.toml. The compare at (6) does not catch this, because control.toml itself has not changed yet.
   - Obligations for unit server:
     - One `ControlWriter` in the shared app state (`Arc`), built once in the `Dash` arm. Handlers must never call `ControlWriter::new()`.
     - The call runs in `tokio::task::spawn_blocking`, because it holds a std Mutex across file I/O and fsync.
   - Test (j): 50 rounds of two concurrent POSTs through the router, `{"paused":true}` and `{"max_streams":3}`, on a file `paused=false, max_streams=4`. Both answer 200, and the file has both paused = true and max_streams = 3 every round (no lost update, no `.dash-new` left).
2. Range check before the lock and the read (control.rs:71-75), so OutOfRange wins over Invalid: **accept.**
   - The spec's 8 steps do not include the range check. The API section lists 400 (value out of range) and 409 (file does not parse) as separate answers with no order between them.
   - 400 is pure input validation at the trust boundary and needs no file access. It also never takes the lock, so a bad request cannot queue behind a write.
   - The user's view: with both problems, they first see "value out of range", which is about what they just typed. After fixing the value they get 409 "fix control.toml by hand". Both messages are true, and nothing is written in either case (test (e) asserts the file is unchanged).
   - Values that cannot be a usize (negative, non-integer, string) never reach `Change::MaxStreams(usize)`. The server must answer 400 for them itself (unit 4 test (j) part 2).
3. A new control.toml gets the default mode (umask): **accept.**
   - Spec step (5) asks for "B0's permissions". A missing file has none, and the spec says nothing else about new files.
   - The existing-file path keeps the mode: perms are read at control.rs:143 and set on the temp file before fsync and rename (:184-186). Test f checks 0o640 through a symlink and 0o600 on a plain file (tests/dash_control.rs:145, :167, :174, :177).
   - Owner and group are not copied. The dashboard runs as the same user as the indexer, so no change.
4. Symlinks followed by hand, up to 40 deep (control.rs:87-113): **accept; `std::fs::canonicalize` is not equivalent.**
   - Rename-in-place holds. Temp and rename use the resolved target and its directory (control.rs:141, :170-176, :212), so the target is replaced and the link is kept. Test f asserts the link still points to `real/control.toml` and the target has the new bytes (tests/dash_control.rs:153-166). This matches spec step (1) ("resolved control path (symlink target...)") and the Data risk ("written through to its target").
   - Why not canonicalize: it calls realpath, which fails with NotFound for a dangling link or a missing file. The spec requires "missing file = empty" (step 1), and test (b) creates a missing file. A link whose target does not exist yet must create the target, not fail. The hand loop returns the final path on NotFound (:101).
   - Loops: a symlink cycle stops after 40 hops with "too many symlinks" (WriteError::Write, so 500). 40 matches the Linux ELOOP limit, so the error is clear and the file is not touched.
   - Relative targets resolve against the link's directory (:97), as the kernel does. Intermediate directory symlinks are left to the kernel; they do not change which file the rename replaces.

## Simplify items (removals, no behaviour change)
1. control.rs:102-106: the arm rebuilds what `io()` (control.rs:81-85) already does. Replace it with `Err(e) => return io(Err(e), "stat", &cur),`. The error text stays "stat <path>".
   Check: `git grep -n 'context(format!("stat' 3c5e8ab -- indexer/src/dash/control.rs` shows only :104 and nothing after.
2. control.rs:120-122: same duplication. Replace it with `Err(e) => io(Err(e), "read control", path),`. The text stays "read control <path>".
   Check: `git grep -n 'read control' 3c5e8ab -- indexer/src/dash/control.rs` shows only :121 before, and only the io call after.

Kept: `ControlWriter::new` (:48-50) duplicates the derived Default, but six tests call it (tests/dash_control.rs:41, 67, 85, 106, 125, 149), so removing it would mean editing tests.

## Spec/plan compliance before VERIFY
A. Unit 3's own plan (a)-(f) is met. The six tests pass, and steps (1)-(8) map one to one onto control.rs:140-223.
B. Server obligations not yet covered by unit 4 tests (added as plan.md unit 4 test (j)):
   - one shared writer and two concurrent POSTs (ruling 1);
   - 400 for -1, 2.5 and "3";
   - 409 for an unparsable file, with a body containing "fix control.toml by hand" (spec API) and the file unchanged;
   - WriteError -> HTTP mapping: OutOfRange 400, Invalid 409, Conflict 409, Write 500.
C. If the directory fsync fails after a successful rename (control.rs:220), the result is 500 even though control.toml already has the new bytes. Accept: the page re-reads the file every tick (spec Control panel) and shows the real value within 1 s. The server's 500 message should not say "nothing written". Noted for unit 4, no test.
D. A dangling symlink (target missing) is not tested. resolve() handles it (:101), and step (1) covers it. Optional for VERIFY; not a plan gap.
