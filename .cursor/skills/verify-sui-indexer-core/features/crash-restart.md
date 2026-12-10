# Crash and restart

- Reach: `kill -9` a running `suix live`, then start it again with the same config.
- Drive: start live (see live.md), wait for `Updated watermark`, `kill -9 <pid>`, start again,
  wait 20 s, `kill -TERM <pid>`, then `suix coverage --json --config <cfg>`.
- End state that proves it: the restart log has `next_checkpoint=<old watermark + 1>` (and
  `removed stale temps` if a temp was left); coverage is still one range with `missing: []`;
  `store_bytes` equals blob bytes on disk >= L0 (live recounts at start); no `*.tmp-*` files.
- Gotchas: the restart refills the gap from the archive; long gaps can hit archive 429 retries
  (Unit 4).
