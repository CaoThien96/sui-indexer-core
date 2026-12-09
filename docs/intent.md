# Intent: Durable Sui mainnet indexer as the team's data foundation

Author: Thien Cao · Date: 2026-12-09 · Source: idea (goal change relayed by Eng Lead, Thien's words 2026-12-09 14:07, 15:04 and answers 15:14-15:21 UTC+7) · Written by: eng-ba

Supersedes the H1-approved intent of 2026-12-08 (token analytics pages with Noodles parity, commit 6d9ed71).

## Problem
Thien's goal is now a strong, long-lived, clean Sui indexer first; later services and features (token pages, balance tracking, add/remove liquidity, fund-flow tracing) read from it. Its first duty is correctness and completeness: nothing missed when it crashes, errors or restarts (Thien, 2026-12-09 15:21). Fetching chain history is the expensive part: the measured full scan of the free public archive is about 208 days from genesis or about 168 days from 2024-10-14 at 8 streams (estimates, docs/spec.md:104). So any checkpoint fetched once must keep everything those future uses need, and never be fetched again (Thien, 2026-12-09 14:07).

## Proposed outcome
One indexer on Thien's machine that follows Sui mainnet live, stores every checkpoint in full and exactly as the chain published it, fills history backwards to 2024-10-14 in the background, and never ends up with a missing, duplicated or corrupted checkpoint after a crash, error or restart. Later consumers can read any stored checkpoint offline, without going back to the network.

## Affected users and systems
Thien and the BECEN team as builders of later services on top. No end-user UI in this intent. Runs on Thien's personal machine plus external disk.

## Scope
- Live indexing of Sui mainnet from the current tip onward.
- Backfill of history, newest to oldest, down to checkpoint time 2024-10-14 (Thien, 2026-12-09), as a long-running background job.
- Every checkpoint stored in full, unchanged, in a form a later consumer can read offline.
- Coverage reporting: which checkpoint ranges are stored, and which are missing.
- Crash and error safety: after a crash, error or restart it resumes where it stopped, with no gaps, duplicates or partial checkpoints.

## Non-goals
- Token pages (trending list, coin page, chart, holders, traders, bubble map): a later intent, the indexer's first consumer (Thien, 2026-12-09).
- Any decoded or queryable data tables in this version: no swaps, balance changes, liquidity or fund-flow tables. Each comes later as its own consumer built from stored checkpoints (Thien, 2026-12-09 15:21).
- Backfill older than 2024-10-14 (possible later).
- Public API, public users, accounts.
- Paid data providers, paid buckets, own full node, multi-VPS or proxy fan-out without Thien's explicit OK.

## Acceptance criteria
- [ ] After 10 minutes of live running, the coverage report shows one contiguous range from the start checkpoint to within 60 s of the tip, with no gaps.
- [ ] Killing the indexer (`kill -9`) at random points 3 times, and once while a checkpoint is being written, then restarting: the coverage report still shows no gap, every checkpoint number is stored exactly once, and no stored checkpoint is partial or unreadable.
- [ ] Forcing an error (network cut for 10 min, and a burst of archive rate-limit errors) then restoring it: the indexer catches up by itself and the coverage report shows no gap.
- [ ] A backfill chunk of at least 100,000 checkpoints completes, and every stored checkpoint in it is identical to the same checkpoint fetched again from the archive (compared on all checkpoints, not a sample).
- [ ] With the network cut, reading back a stored range of at least 100,000 checkpoints offline succeeds for every checkpoint, and each checkpoint links to the one before it by its previous-checkpoint digest.

done means: on Thien's machine, a 10-minute live run plus the 100,000-checkpoint backfill chunk pass all checks above, with the coverage report and the command outputs saved as evidence. The backfill down to 2024-10-14 keeps running after "done"; it is not part of the done check.

## Constraints
- Free: no paid provider (Thien, decisions.tsv D2). Slow is acceptable.
- Personal machine first (16 GB RAM); VPS or multiple IPs only as a last resort with Thien's OK.
- No programming-language preference (Thien, 2026-12-09); language is chosen on technical merit.
- Raw history from 2024-10-14 needs about 16.4 TB of external disk (estimate, docs/spec.md:98-103); the disk is not chosen yet.

## Risks
- The scan leans on a free public service (archive.mainnet.sui.io) for months; its docs steer bulk backfill elsewhere, and 429 rate-limit errors were already seen (docs/spec.md:313). It may slow or block us.
- The live tip uses the public full node, documented as "testing only" for production ingestion (docs/spec.md:316).
- Fixed raw storage format and hundreds of millions of files on an external drive; behaviour at that scale is unverified (docs/spec.md:314).
- Months-long backfill is costly to redo if stored data proves incomplete.

## Open questions
1. Which external disk holds the stored checkpoints (about 16.4 TB, estimate). Thien (D9).
2. Thien explicitly accepts months of load on the public archive, at 4 streams (polite, about 14 months) or 8 (about 7 months); estimates for genesis, shorter from 2024-10-14. Thien at H2 (D10).
3. Accept the public full node for the live tip, or name a provider. Thien (D8).
4. How checkpoints are stored and packed, how the coverage report is produced, and the language. Eng Architect.
