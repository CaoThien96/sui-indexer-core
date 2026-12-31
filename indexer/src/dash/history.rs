//! Dashboard 24 h history segments (monitoring-dashboard plan unit snapshot, spec "History" and
//! "429 window"). One JSON line per sample in hourly segment files `<history-dir>/YYYYMMDD-HH.jsonl`
//! (UTC hour), no fsync. On open: load the segments that overlap the last 24 h, skip a torn line,
//! delete segments whose hour ended more than 24 h ago. The per-role 429 deltas are stored in the
//! lines, so the 24 h count survives a reload and a dashboard restart.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;

use anyhow::Context as _;
use serde::Deserialize;
use serde::Serialize;

use crate::chunks;
use crate::dash::snapshot::ArchivePanel;
use crate::dash::snapshot::Sample;
use crate::status::Role;

/// History window and 429 window: 24 h.
pub const WINDOW_MS: u64 = 24 * 3_600_000;
/// Bucket width of `/api/history`: 60 s.
pub const BUCKET_MS: u64 = 60_000;
const HOUR_MS: u64 = 3_600_000;

/// A process instance: counters are monotonic per (pid, started_at_ms).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Instance {
    pub pid: u32,
    pub started_at_ms: u64,
}

/// One stored delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Delta {
    at_ms: u64,
    value: u64,
}

/// Per-sample deltas of one monotonic counter of one role (spec "429 window"): same instance and
/// value >= previous = value - previous; a new instance (or a counter that went down) = the full
/// value. The first observation of an instance counts its full value.
#[derive(Debug, Default, Clone)]
pub struct Delta429 {
    last: Option<(Instance, u64)>,
    deltas: Vec<Delta>,
}

impl Delta429 {
    /// Records the counter `value` of `instance` seen at `at_ms` and returns this sample's delta.
    pub fn observe(&mut self, at_ms: u64, instance: Instance, value: u64) -> u64 {
        let delta = match self.last {
            Some((prev, prev_value)) if prev == instance && value >= prev_value => {
                value - prev_value
            }
            _ => value,
        };
        self.last = Some((instance, value));
        self.deltas.push(Delta {
            at_ms,
            value: delta,
        });
        delta
    }

    /// The instance and counter of the last observation.
    pub fn last(&self) -> Option<(Instance, u64)> {
        self.last
    }

    /// Restores the last observation without adding a delta (after a reload).
    pub fn restore_last(&mut self, instance: Instance, value: u64) {
        self.last = Some((instance, value));
    }

    /// Adds a stored delta (after a reload).
    pub fn push_stored(&mut self, at_ms: u64, value: u64) {
        self.deltas.push(Delta { at_ms, value });
    }

    /// Sum of the deltas with sampled_at in (now - 24 h, now].
    pub fn window_sum(&self, now_ms: u64) -> u64 {
        self.deltas
            .iter()
            .filter(|d| d.at_ms <= now_ms && now_ms - d.at_ms <= WINDOW_MS)
            .map(|d| d.value)
            .sum()
    }
}

/// The numeric fields of one sample kept in history, plus the 429 delta of that sample.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryRecord {
    pub sampled_at_ms: u64,
    pub lag_s: Option<f64>,
    pub store_bytes: u64,
    pub free_bytes: u64,
    pub download_bps: Option<f64>,
    pub streams: Option<f64>,
    #[serde(default)]
    pub delta_429: u64,
}

/// One stored line: the record plus the per-role counter positions, so deltas continue across a
/// dashboard restart.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Line {
    #[serde(flatten)]
    record: HistoryRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    live_429: Option<CounterMark>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backfill_429: Option<CounterMark>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct CounterMark {
    pid: u32,
    started_at_ms: u64,
    total: u64,
}

/// One 60 s bucket: max lag_s, last store_bytes, last free_bytes, mean download_bps, mean streams,
/// sum of 429.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Bucket {
    pub start_ms: u64,
    pub max_lag_s: Option<f64>,
    pub last_store_bytes: u64,
    pub last_free_bytes: u64,
    pub mean_download_bps: Option<f64>,
    pub mean_streams: Option<f64>,
    pub sum_429: u64,
}

/// `YYYYMMDD-HH.jsonl` (UTC hour) of the segment holding `at_ms`.
pub fn segment_name(at_ms: u64) -> String {
    let s = chunks::format_utc(at_ms / 1000);
    format!("{}{}{}-{}.jsonl", &s[0..4], &s[5..7], &s[8..10], &s[11..13])
}

/// Parses `YYYYMMDD-HH.jsonl` back to the hour start, or None for any other name.
fn segment_start(name: &str) -> Option<u64> {
    let stem = name.strip_suffix(".jsonl")?;
    let (date, hour) = stem.split_once('-')?;
    if date.len() != 8 || hour.len() != 2 || !stem.bytes().all(|b| b.is_ascii_digit() || b == b'-')
    {
        return None;
    }
    let y: i64 = date[0..4].parse().ok()?;
    let m: i64 = date[4..6].parse().ok()?;
    let d: i64 = date[6..8].parse().ok()?;
    let h: u64 = hour.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || h > 23 {
        return None;
    }
    let days = days_from_civil(y, m, d);
    u64::try_from(days * 86_400 + h as i64 * 3_600)
        .ok()
        .map(|s| s * 1000)
}

/// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The dashboard's history: segment files on disk plus the records of the last 24 h in memory.
#[derive(Debug)]
pub struct History {
    dir: PathBuf,
    records: Vec<HistoryRecord>,
    live: Delta429,
    backfill: Delta429,
    /// Per-sample 429 deltas summed over roles, for the 24 h count.
    deltas: Vec<(u64, u64)>,
}

impl History {
    /// Opens (creating if needed) `dir`, deletes segments whose hour ended more than 24 h before
    /// `now_ms`, and loads the others.
    pub fn open(dir: &Path, now_ms: u64) -> anyhow::Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        let mut history = Self {
            dir: dir.to_path_buf(),
            records: vec![],
            live: Delta429::default(),
            backfill: Delta429::default(),
            deltas: vec![],
        };
        let mut segments: Vec<(u64, PathBuf)> = vec![];
        for entry in std::fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(start) = segment_start(&name) else {
                continue;
            };
            // The hour ended more than 24 h ago.
            if (start + HOUR_MS).saturating_add(WINDOW_MS) < now_ms {
                std::fs::remove_file(entry.path())
                    .with_context(|| format!("delete {}", entry.path().display()))?;
                continue;
            }
            segments.push((start, entry.path()));
        }
        segments.sort();
        let mut lines: Vec<Line> = vec![];
        for (_, path) in segments {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("read {}", path.display()))?;
            // A torn or malformed line does not parse and is skipped.
            lines.extend(
                text.lines()
                    .filter_map(|l| serde_json::from_str::<Line>(l).ok()),
            );
        }
        lines.sort_by_key(|l| l.record.sampled_at_ms);
        for line in lines {
            if let Some(m) = line.live_429 {
                history.live.restore_last(
                    Instance {
                        pid: m.pid,
                        started_at_ms: m.started_at_ms,
                    },
                    m.total,
                );
            }
            if let Some(m) = line.backfill_429 {
                history.backfill.restore_last(
                    Instance {
                        pid: m.pid,
                        started_at_ms: m.started_at_ms,
                    },
                    m.total,
                );
            }
            history
                .deltas
                .push((line.record.sampled_at_ms, line.record.delta_429));
            history.records.push(line.record);
        }
        history.prune(now_ms);
        Ok(history)
    }

    /// Appends one record (the 429 delta is taken as given).
    pub fn append_record(&mut self, record: &HistoryRecord) -> anyhow::Result<()> {
        self.write_line(&Line {
            record: record.clone(),
            live_429: None,
            backfill_429: None,
        })?;
        self.records.push(record.clone());
        self.deltas.push((record.sampled_at_ms, record.delta_429));
        Ok(())
    }

    /// Appends one sample: computes the per-role 429 deltas against the previous sample.
    pub fn append(&mut self, sample: &Sample) -> anyhow::Result<()> {
        let at = sample.sampled_at_ms;
        let mut delta = 0;
        let mut marks = [None, None];
        for (i, (role, panel)) in [
            (Role::Live, &sample.archive.live),
            (Role::Backfill, &sample.archive.backfill),
        ]
        .into_iter()
        .enumerate()
        {
            let ArchivePanel::Data(a) = panel else {
                continue;
            };
            let Some(instance) = sample.processes.get(role).instance else {
                continue;
            };
            let tracker = if role == Role::Live {
                &mut self.live
            } else {
                &mut self.backfill
            };
            delta += tracker.observe(at, instance, a.fetch_429_total);
            marks[i] = Some(CounterMark {
                pid: instance.pid,
                started_at_ms: instance.started_at_ms,
                total: a.fetch_429_total,
            });
        }
        let record = HistoryRecord {
            sampled_at_ms: at,
            lag_s: sample.live.lag_s,
            store_bytes: sample.storage.store_bytes,
            free_bytes: sample.storage.free_bytes,
            download_bps: sample.archive.download_bps,
            streams: sample.archive.streams_total,
            delta_429: delta,
        };
        self.write_line(&Line {
            record: record.clone(),
            live_429: marks[0],
            backfill_429: marks[1],
        })?;
        self.deltas.push((record.sampled_at_ms, record.delta_429));
        self.records.push(record);
        Ok(())
    }

    fn write_line(&self, line: &Line) -> anyhow::Result<()> {
        let path = self.dir.join(segment_name(line.record.sampled_at_ms));
        let mut text = serde_json::to_string(line)?;
        text.push('\n');
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("open {}", path.display()))?;
        f.write_all(text.as_bytes())
            .with_context(|| format!("append {}", path.display()))
    }

    /// 429 count in the trailing 24 h ending at `now_ms`.
    pub fn count_429(&self, now_ms: u64) -> u64 {
        self.deltas
            .iter()
            .filter(|&&(at, _)| at <= now_ms && now_ms - at <= WINDOW_MS)
            .map(|&(_, d)| d)
            .sum()
    }

    /// Deletes segments whose hour ended more than 24 h before `now_ms` and forgets old records.
    pub fn prune(&mut self, now_ms: u64) {
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if let Some(start) = segment_start(&name)
                    && (start + HOUR_MS).saturating_add(WINDOW_MS) < now_ms
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        self.records
            .retain(|r| r.sampled_at_ms > now_ms || now_ms - r.sampled_at_ms <= WINDOW_MS);
        self.deltas
            .retain(|&(at, _)| at > now_ms || now_ms - at <= WINDOW_MS);
    }

    /// 60 s buckets of the last 24 h ending at `now_ms`; nothing older than now - 24 h.
    pub fn buckets(&self, now_ms: u64) -> Vec<Bucket> {
        let mut groups: BTreeMap<u64, Vec<&HistoryRecord>> = BTreeMap::new();
        for r in &self.records {
            if r.sampled_at_ms > now_ms || now_ms - r.sampled_at_ms > WINDOW_MS {
                continue;
            }
            groups
                .entry(r.sampled_at_ms - r.sampled_at_ms % BUCKET_MS)
                .or_default()
                .push(r);
        }
        groups
            .into_iter()
            .map(|(start_ms, mut rs)| {
                rs.sort_by_key(|r| r.sampled_at_ms);
                let mean = |f: fn(&HistoryRecord) -> Option<f64>| {
                    let v: Vec<f64> = rs.iter().filter_map(|r| f(r)).collect();
                    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
                };
                Bucket {
                    start_ms,
                    max_lag_s: rs
                        .iter()
                        .filter_map(|r| r.lag_s)
                        .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v)))),
                    last_store_bytes: rs.last().map_or(0, |r| r.store_bytes),
                    last_free_bytes: rs.last().map_or(0, |r| r.free_bytes),
                    mean_download_bps: mean(|r| r.download_bps),
                    mean_streams: mean(|r| r.streams),
                    sum_429: rs.iter().map(|r| r.delta_429).sum(),
                }
            })
            .collect()
    }
}
