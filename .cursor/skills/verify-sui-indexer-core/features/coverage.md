# suix coverage

- Reach: `suix coverage [--json] --config <cfg>` (without --config: ./suix.toml, config/suix.toml,
  then config/suix.example.toml).
- Drive: run after (or while) `suix live` runs.
- End state that proves it: JSON `ranges` = `[[L0, hi]]`, `missing` = `[]`, `stored_checkpoints` =
  hi - L0 + 1, `store_bytes` equal to the summed size of the `<n>.binpb.zst` files >= L0 once live
  has stopped, `fullnode_height` set and `lag_cp_fullnode` = height - hi.
- Read-only: on a missing store_dir it exits 1 with `does not exist` and creates nothing; it never
  deletes temps.
- Gotchas: while live runs, `store_bytes` is the last 60 s persist; it is exact after a stop or a
  restart (live recounts at start).
