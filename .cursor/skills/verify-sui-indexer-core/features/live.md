# suix live

- Reach: `suix live --config <cfg>`.
- Drive: start on a fresh `store_dir`, wait for `Updated watermark`, let it run 60 s, then
  `kill -TERM <pid>`. Or run `scripts/live-coverage.sh <evidence_dir> 60 200`.
- End state that proves it: `<store>/_suix/state.json` has `l0`; `<n>.binpb.zst` files from L0 up,
  contiguous; `_metadata/watermarks/checkpoint_blob.json` has `checkpoint_hi_inclusive` >= L0 + 200;
  the log ends with `live stopped`; no `*.tmp-*` files.
- Gotchas: a `Streaming error ... h2 protocol error` WARN followed by `starting streaming` again is
  the framework reconnecting, not a failure. Disk stop: free space below `live_min_free_bytes`
  logs `live stopped: disk` and exits 0.
