# P1 prototype brief: file count on your Mac

Status: ready to run. Author: Eng Architect, 2026-12-10 (UTC+7). Source of the question: docs/plan.md "P1", docs/spec.md C2-A and "File count", docs/decisions.tsv row 4.

## The question
Spec C2-A stores one file per checkpoint in one flat folder. At the 50 GB cap that is about 520k to 870k files. Is one flat folder of 800,000 files of 57.4 KB (about 46 GB of file bytes) fast enough on your Mac's disk?

Rule (plan.md P1), applied by the script when it runs the full 800,000 files:
- **Keep C2-A** if p99 of `stat` <= 5 ms, p99 of open+read <= 5 ms, and one readdir of the whole folder <= 60 s.
- **Switch to C2-B** (pack files of 10,000 checkpoints) if any of the three fails. That happens before Unit 2 is merged. It does not change a risk class.

It also measures three things the plan needs but with no pass/fail line (the Architect reads them):
- `op=scan`: readdir plus lstat of every entry, the cost of recounting store bytes from disk at start (decisions.tsv N1, Unit 5).
- `op=fsync_put_empty_dir` and `op=fsync_put_full_dir`: 300 puts each that copy what FsStore does (write a temp file, full fsync, rename, full fsync of the folder), once in an empty folder and once in the full one (decisions.tsv N2: per-put folder fsync, cost unmeasured).
- `du_kb` against `apparent_bytes`: how much more disk the files take than their byte size (4 KiB blocks), for the 50 GB cap.

## What you need
- Apple Silicon Mac on AC power, Low Power Mode off, other heavy apps closed. No sudo, no network.
- **Free space on the disk where the store will live: at least about 57.2 GB (49.2 GB on disk for 800,000 files at 4 KiB blocks, plus an 8 GB margin).** The script prints the exact need and refuses to start if free space is lower (it also stops if free space falls under 4 GB while running). If you have less, use `--files 300000` for a scaled run: it gives numbers but no verdict.
- macOS system bash (3.2 is fine) and /usr/bin/perl. Nothing to install.
- The script file: docs/prototypes/p1-file-count/p1-file-count.sh in this repo (from the PR, or main once merged). It does not depend on the rest of the repo.

## Run it
All commands in Terminal, from the folder that holds the script.

1. Look at the plan, write nothing:
   ```
   bash p1-file-count.sh --dry-run --dir ~/suix-p1
   ```
   Use a `--dir` on the volume where `store_dir` will be. Prints files, bytes, free space, and REFUSING if it does not fit.
2. Smoke run, about 1 to 2 minutes, 20,000 files (about 1.2 GB):
   ```
   bash p1-file-count.sh --quick --dir ~/suix-p1 --yes
   ```
   It must end with `=== END SUMMARY ===` and `verdict=NONE (scaled run ...)`. If anything errors, stop and paste the output.
3. Full run (keeps the Mac awake):
   ```
   caffeinate -i bash p1-file-count.sh --dir ~/suix-p1
   ```
   Type `yes` at the prompt. Progress prints every 20,000 files.

Expected runtime for step 3: about 30 to 60 minutes including the delete at the end (estimate, unverified on a Mac; the script was smoke-tested only on the Linux box with 3,000 files in 1.4 s). Slowest parts are the fill (46 GB of writes), the full scan and `du`, and deleting 800k files.

## What the script touches
- It creates `<dir>/suix-p1-<time>.noindex/` (the `.noindex` suffix keeps Spotlight out) with `data/` (the 800k files) and `out/` (helper script, logs, results). Nothing else is read or written.
- It deletes only that run's `data/` at the end (after a safety check on the path and a marker file). `out/` stays. Add `--keep` to keep `data/` too.
- It does not use sudo, so it does not flush the disk cache: reads are partly warm (46 GB of files, 16 GB of RAM). Say so if you also rebooted first or ran `sudo purge` yourself.

## Abort and clean up
- Press Ctrl-C. The script deletes its `data/` and exits (the delete itself can take a few minutes; let it finish).
- If the Terminal was closed or the Mac slept and lost power, remove the folder yourself:
  ```
  rm -rf ~/suix-p1/suix-p1-*.noindex
  ```
  (adjust the path to your `--dir`). Then check free space with `df -h ~`. If space does not come back, local Time Machine snapshots may be holding it: `tmutil listlocalsnapshots /`.

## What to paste back
1. Everything between `=== P1 SUMMARY (paste this block back) ===` and `=== END SUMMARY ===` (also saved as `out/summary.txt`).
2. The line `delete_seconds=...` printed at the end (in `out/results.txt`).
3. One sentence if anything unusual happened: Mac asleep, on battery, another heavy app, the run aborted, disk nearly full.

Do not paste file names or paths beyond what the summary prints. The data is random bytes; nothing private is read.

## What the Architect does with it
Logs the summary and the verdict in docs/prototypes.md (answer: keep C2-A or switch to C2-B), updates decisions.tsv row 4, and reads `op=scan`, the fsync puts and `du_kb` into Unit 5 and the N2 note. No source code is touched by this prototype.

## Limits of the measurement (stated, not hidden)
- Files are slices of one 8 MB random pool plus an 8-byte number each, not zstd output; same size and incompressible, so the disk sees the same bytes. Sizes are a constant 57,400 bytes; real blobs vary from about 20 KB to 200 KB.
- One directory, one volume, one run. No concurrent writers (live and backfill write at once in production, about 25 files/s).
- stat and read samples are 50,000 and 20,000 pseudo-random names (fixed seed), not all 800k.
- Cold-cache numbers need a reboot or `sudo purge`; the script does not do that.
- On a scaled run (fewer than 800,000 files) the verdict is not printed.
