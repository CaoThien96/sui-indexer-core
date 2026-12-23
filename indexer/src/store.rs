//! FsStore: the framework's `Store` + `ConcurrentStore` over a local directory, in Mysten's
//! checkpoint-blob layout (spec Design "Data on disk", decision C1-A, C2-A).
//!
//! - `<n>.binpb.zst`: one checkpoint. Put = write temp, fsync, rename, fsync dir.
//! - `_metadata/watermarks/<pipeline_task>.json`: Mysten's watermark JSON, written atomically.
//! - `_metadata/chain_id/<pipeline_task>`: 32 raw bytes, pinned on first use.
//! - `_suix/state.json`: chain id, L0, floor (written once).
//!
//! Any name containing `.tmp-` is a temp: never read, never counted. At open, temps whose
//! owning process (`<file>.tmp-<pid>-<seq>`) is dead are deleted.

use std::fs;
use std::fs::File;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use anyhow::Context as _;
use anyhow::bail;
use async_trait::async_trait;
use serde::Deserialize;
use serde::Serialize;
use sui_indexer_alt_framework::store::CommitterWatermark;
use sui_indexer_alt_framework::store::ConcurrentConnection;
use sui_indexer_alt_framework::store::ConcurrentStore;
use sui_indexer_alt_framework::store::Connection;
use sui_indexer_alt_framework::store::InitWatermark;
use sui_indexer_alt_framework::store::PrunerWatermark;
use sui_indexer_alt_framework::store::ReaderWatermark;
use sui_indexer_alt_framework::store::Store;
use tokio::sync::Mutex;

pub const BLOB_SUFFIX: &str = ".binpb.zst";
const TMP_MARK: &str = ".tmp-";

/// Written once by `suix live` at first start (and `suix floor` later).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct State {
    pub chain_id: String,
    pub l0: u64,
    pub floor: Option<u64>,
    pub floor_time: String,
}

/// Same fields and names as Mysten's object-store watermark
/// (sui-indexer-alt-object-store `ObjectStoreWatermark`), so Mysten tooling reads it unchanged.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct WatermarkFile {
    pub epoch_hi_inclusive: u64,
    pub checkpoint_hi_inclusive: Option<u64>,
    pub tx_hi: u64,
    pub timestamp_ms_hi_inclusive: u64,
    pub reader_lo: u64,
    pub pruner_hi: u64,
    pub pruner_timestamp_ms: u64,
}

#[derive(Clone)]
pub struct FsStore {
    inner: Arc<Inner>,
}

struct Inner {
    root: PathBuf,
    /// Serializes watermark read-modify-write within this process.
    watermark_lock: Mutex<()>,
    /// Test hook: fail a blob put after the temp is written and synced, before the rename.
    fault_before_rename: AtomicBool,
    tmp_counter: AtomicU64,
}

pub struct FsConnection {
    store: FsStore,
}

impl FsStore {
    /// Opens (creating if needed) a store directory and deletes stale temps left by a crash.
    pub fn open(root: impl AsRef<Path>) -> anyhow::Result<Self> {
        let root = root.as_ref().to_path_buf();
        for dir in [
            root.clone(),
            root.join("_metadata").join("watermarks"),
            root.join("_metadata").join("chain_id"),
            root.join("_suix"),
        ] {
            fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
            sweep_temps(&dir)?;
        }
        Ok(Self {
            inner: Arc::new(Inner {
                root,
                watermark_lock: Mutex::new(()),
                fault_before_rename: AtomicBool::new(false),
                tmp_counter: AtomicU64::new(0),
            }),
        })
    }

    /// Opens an existing store for reading only: creates nothing and sweeps nothing (a live
    /// writer may be mid-put). Errors when the directory does not exist.
    pub fn open_read_only(root: impl AsRef<Path>) -> anyhow::Result<Self> {
        let root = root.as_ref().to_path_buf();
        if !root.is_dir() {
            bail!(
                "store_dir {} does not exist (check store_dir in the config, or run suix live first)",
                root.display()
            );
        }
        Ok(Self {
            inner: Arc::new(Inner {
                root,
                watermark_lock: Mutex::new(()),
                fault_before_rename: AtomicBool::new(false),
                tmp_counter: AtomicU64::new(0),
            }),
        })
    }

    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    pub fn blob_path(&self, seq: u64) -> PathBuf {
        self.inner.root.join(format!("{seq}{BLOB_SUFFIX}"))
    }

    pub fn set_fault_before_rename(&self, on: bool) {
        self.inner.fault_before_rename.store(on, Ordering::SeqCst);
    }

    /// Atomically stores one compressed checkpoint blob. Re-putting the same number replaces it
    /// atomically (a retried commit after a crash writes the same bytes).
    pub fn put_blob(&self, seq: u64, data: &[u8]) -> anyhow::Result<()> {
        let path = self.blob_path(seq);
        let tmp = self.write_temp(&path, data)?;
        if self.inner.fault_before_rename.load(Ordering::SeqCst) {
            bail!("fault: put interrupted before rename ({})", tmp.display());
        }
        rename_and_sync(&tmp, &path)
    }

    /// Size of the stored blob for `seq`, if any.
    pub fn blob_len(&self, seq: u64) -> anyhow::Result<Option<u64>> {
        match fs::metadata(self.blob_path(seq)) {
            Ok(m) => Ok(Some(m.len())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Total size of stored blobs numbered `lo` or higher (temps excluded).
    pub fn blob_bytes_from(&self, lo: u64) -> anyhow::Result<u64> {
        let mut total = 0;
        for n in self.list_blobs()?.into_iter().filter(|&n| n >= lo) {
            total += self.blob_len(n)?.unwrap_or(0);
        }
        Ok(total)
    }

    pub fn get_blob(&self, seq: u64) -> anyhow::Result<Option<Vec<u8>>> {
        read_optional(&self.blob_path(seq))
    }

    /// Checkpoint numbers with a final blob file. Temps are ignored.
    pub fn list_blobs(&self) -> anyhow::Result<Vec<u64>> {
        let mut out = vec![];
        for entry in fs::read_dir(&self.inner.root)? {
            let name = entry?.file_name();
            let Some(name) = name.to_str() else { continue };
            if let Some(n) = name
                .strip_suffix(BLOB_SUFFIX)
                .and_then(|n| n.parse::<u64>().ok())
            {
                out.push(n);
            }
        }
        out.sort_unstable();
        Ok(out)
    }

    pub fn state_path(&self) -> PathBuf {
        self.inner.root.join("_suix").join("state.json")
    }

    pub fn read_state(&self) -> anyhow::Result<Option<State>> {
        read_optional(&self.state_path())?
            .map(|b| serde_json::from_slice(&b).context("parse _suix/state.json"))
            .transpose()
    }

    pub fn write_state(&self, state: &State) -> anyhow::Result<()> {
        self.write_atomic(&self.state_path(), &serde_json::to_vec_pretty(state)?)
    }

    /// Reads a small counter file under `_suix/` (0 when absent).
    pub fn read_counter(&self, name: &str) -> anyhow::Result<u64> {
        match read_optional(&self.inner.root.join("_suix").join(name))? {
            None => Ok(0),
            Some(b) => Ok(String::from_utf8(b)?.trim().parse()?),
        }
    }

    pub fn write_counter(&self, name: &str, value: u64) -> anyhow::Result<()> {
        let path = self.inner.root.join("_suix").join(name);
        self.write_atomic(&path, format!("{value}\n").as_bytes())
    }

    pub fn watermark_path(&self, pipeline_task: &str) -> PathBuf {
        self.inner
            .root
            .join("_metadata")
            .join("watermarks")
            .join(format!("{pipeline_task}.json"))
    }

    pub fn read_watermark(&self, pipeline_task: &str) -> anyhow::Result<Option<WatermarkFile>> {
        read_optional(&self.watermark_path(pipeline_task))?
            .map(|b| {
                serde_json::from_slice(&b)
                    .with_context(|| format!("parse watermark pipeline={pipeline_task}"))
            })
            .transpose()
    }

    fn write_watermark(&self, pipeline_task: &str, w: &WatermarkFile) -> anyhow::Result<()> {
        self.write_atomic(&self.watermark_path(pipeline_task), &serde_json::to_vec(w)?)
    }

    /// Temp, fsync, rename, fsync dir.
    fn write_atomic(&self, path: &Path, data: &[u8]) -> anyhow::Result<()> {
        let tmp = self.write_temp(path, data)?;
        rename_and_sync(&tmp, path)
    }

    fn write_temp(&self, path: &Path, data: &[u8]) -> anyhow::Result<PathBuf> {
        let n = self.inner.tmp_counter.fetch_add(1, Ordering::Relaxed);
        let mut name = path
            .file_name()
            .context("path has no file name")?
            .to_os_string();
        name.push(format!("{TMP_MARK}{}-{n}", std::process::id()));
        let tmp = path.with_file_name(name);
        let mut f = File::create(&tmp).with_context(|| format!("create {}", tmp.display()))?;
        f.write_all(data)?;
        f.sync_all()?;
        Ok(tmp)
    }

    /// Reads a watermark, hiding one whose checkpoint_hi_inclusive < reader_lo.
    fn get_watermark_for_read(
        &self,
        pipeline_task: &str,
    ) -> anyhow::Result<Option<(WatermarkFile, u64)>> {
        let Some(w) = self.read_watermark(pipeline_task)? else {
            return Ok(None);
        };
        // Hide watermarks where checkpoint_hi_inclusive < reader_lo (same rule as Mysten).
        let Some(cp) = w.checkpoint_hi_inclusive.filter(|&cp| w.reader_lo <= cp) else {
            return Ok(None);
        };
        Ok(Some((w, cp)))
    }

    fn get_watermark_for_write(&self, pipeline_task: &str) -> anyhow::Result<WatermarkFile> {
        self.read_watermark(pipeline_task)?
            .with_context(|| format!("no watermark for pipeline={pipeline_task}"))
    }
}

/// Owner PID from a temp name <file>.tmp-<pid>-<seq> (see write_temp). None when the name
/// does not have that exact shape, so unknown .tmp- names are left alone.
fn temp_owner_pid(name: &str) -> Option<u32> {
    let (_, tail) = name.rsplit_once(TMP_MARK)?;
    let (pid, seq) = tail.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(pid) || !digits(seq) {
        return None;
    }
    seq.parse::<u64>().ok()?;
    pid.parse::<u32>().ok().filter(|&p| p > 0)
}

/// Whether a process with the given pid exists on this host. Unknown answers count as alive, so a
/// temp is only ever deleted when its owner is certainly gone.
fn pid_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return true;
    };
    // SAFETY: kill with signal 0 sends no signal; it only checks that the process exists.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    // EPERM: the process exists but belongs to another user.
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// Deletes temps left by processes that are no longer running. Temps of live processes (a
/// concurrent suix live or suix backfill sharing this store) and temps whose owner cannot
/// be parsed are kept. A temp renamed or removed by its owner mid-sweep is not an error.
fn sweep_temps(dir: &Path) -> anyhow::Result<usize> {
    let gone = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
    let mut n = 0;
    for entry in fs::read_dir(dir)? {
        let entry = match entry {
            Ok(e) => e,
            Err(e) if gone(&e) => continue,
            Err(e) => return Err(e.into()),
        };
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(temp_owner_pid) else {
            continue;
        };
        if pid_alive(pid) {
            continue;
        }
        match entry.file_type() {
            Ok(t) if t.is_file() => {}
            Ok(_) => continue,
            Err(e) if gone(&e) => continue,
            Err(e) => return Err(e.into()),
        }
        match fs::remove_file(entry.path()) {
            Ok(()) => n += 1,
            Err(e) if gone(&e) => {}
            Err(e) => return Err(e.into()),
        }
    }
    if n > 0 {
        tracing::info!(dir = %dir.display(), swept = n, "removed stale temps");
        sync_dir(dir)?;
    }
    Ok(n)
}

fn rename_and_sync(tmp: &Path, path: &Path) -> anyhow::Result<()> {
    fs::rename(tmp, path)
        .with_context(|| format!("rename {} -> {}", tmp.display(), path.display()))?;
    sync_dir(path.parent().context("path has no parent")?)
}

fn sync_dir(dir: &Path) -> anyhow::Result<()> {
    File::open(dir)?.sync_all()?;
    Ok(())
}

fn read_optional(path: &Path) -> anyhow::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}

fn now_ms() -> anyhow::Result<u128> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())
}

impl FsConnection {
    pub fn store(&self) -> &FsStore {
        &self.store
    }
}

#[async_trait]
impl Store for FsStore {
    type Connection<'c> = FsConnection;

    async fn connect<'c>(&'c self) -> anyhow::Result<Self::Connection<'c>> {
        Ok(FsConnection {
            store: self.clone(),
        })
    }
}

#[async_trait]
impl ConcurrentStore for FsStore {
    type ConcurrentConnection<'c> = FsConnection;
}

#[async_trait]
impl Connection for FsConnection {
    async fn init_watermark(
        &mut self,
        pipeline_task: &str,
        checkpoint_hi_inclusive: Option<u64>,
    ) -> anyhow::Result<Option<InitWatermark>> {
        let _g = self.store.inner.watermark_lock.lock().await;
        if let Some(w) = self.store.read_watermark(pipeline_task)? {
            return Ok(Some(InitWatermark {
                checkpoint_hi_inclusive: w.checkpoint_hi_inclusive,
                reader_lo: Some(w.reader_lo),
            }));
        }
        let reader_lo = checkpoint_hi_inclusive.map_or(0, |cp| cp + 1);
        let w = WatermarkFile {
            epoch_hi_inclusive: 0,
            checkpoint_hi_inclusive,
            tx_hi: 0,
            timestamp_ms_hi_inclusive: 0,
            reader_lo,
            pruner_hi: reader_lo,
            pruner_timestamp_ms: 0,
        };
        self.store.write_watermark(pipeline_task, &w)?;
        Ok(Some(InitWatermark {
            checkpoint_hi_inclusive,
            reader_lo: Some(reader_lo),
        }))
    }

    async fn accepts_chain_id(
        &mut self,
        pipeline_task: &str,
        chain_id: [u8; 32],
    ) -> anyhow::Result<bool> {
        let _g = self.store.inner.watermark_lock.lock().await;
        let path = self
            .store
            .root()
            .join("_metadata")
            .join("chain_id")
            .join(pipeline_task);
        match read_optional(&path)? {
            Some(stored) => Ok(stored.as_slice() == chain_id.as_slice()),
            None => {
                self.store.write_atomic(&path, &chain_id)?;
                Ok(true)
            }
        }
    }

    async fn committer_watermark(
        &mut self,
        pipeline_task: &str,
    ) -> anyhow::Result<Option<CommitterWatermark>> {
        Ok(self
            .store
            .get_watermark_for_read(pipeline_task)?
            .map(|(w, cp)| CommitterWatermark {
                epoch_hi_inclusive: w.epoch_hi_inclusive,
                checkpoint_hi_inclusive: cp,
                tx_hi: w.tx_hi,
                timestamp_ms_hi_inclusive: w.timestamp_ms_hi_inclusive,
            }))
    }

    async fn set_committer_watermark(
        &mut self,
        pipeline_task: &str,
        watermark: CommitterWatermark,
    ) -> anyhow::Result<bool> {
        let _g = self.store.inner.watermark_lock.lock().await;
        let current = self.store.get_watermark_for_write(pipeline_task)?;
        if current
            .checkpoint_hi_inclusive
            .is_some_and(|cp| cp >= watermark.checkpoint_hi_inclusive)
        {
            return Ok(false);
        }
        let new = WatermarkFile {
            epoch_hi_inclusive: watermark.epoch_hi_inclusive,
            checkpoint_hi_inclusive: Some(watermark.checkpoint_hi_inclusive),
            tx_hi: watermark.tx_hi,
            timestamp_ms_hi_inclusive: watermark.timestamp_ms_hi_inclusive,
            ..current
        };
        self.store.write_watermark(pipeline_task, &new)?;
        Ok(true)
    }
}

#[async_trait]
impl ConcurrentConnection for FsConnection {
    async fn reader_watermark(
        &mut self,
        pipeline: &str,
    ) -> anyhow::Result<Option<ReaderWatermark>> {
        Ok(self
            .store
            .get_watermark_for_read(pipeline)?
            .map(|(w, cp)| ReaderWatermark {
                checkpoint_hi_inclusive: cp,
                reader_lo: w.reader_lo,
            }))
    }

    async fn pruner_watermark(
        &mut self,
        pipeline: &'static str,
        delay: Duration,
    ) -> anyhow::Result<Option<PrunerWatermark>> {
        let Some((w, _)) = self.store.get_watermark_for_read(pipeline)? else {
            return Ok(None);
        };
        let ready = (w.pruner_timestamp_ms as u128) + delay.as_millis();
        let wait_for_ms = i64::try_from(ready.saturating_sub(now_ms()?))?;
        Ok(Some(PrunerWatermark {
            wait_for_ms,
            reader_lo: w.reader_lo,
            pruner_hi: w.pruner_hi,
        }))
    }

    async fn set_reader_watermark(
        &mut self,
        pipeline: &'static str,
        reader_lo: u64,
    ) -> anyhow::Result<bool> {
        let _g = self.store.inner.watermark_lock.lock().await;
        let current = self.store.get_watermark_for_write(pipeline)?;
        if reader_lo <= current.reader_lo {
            return Ok(false);
        }
        let new = WatermarkFile {
            reader_lo,
            pruner_timestamp_ms: u64::try_from(now_ms()?)?,
            ..current
        };
        self.store.write_watermark(pipeline, &new)?;
        Ok(true)
    }

    async fn set_pruner_watermark(
        &mut self,
        pipeline: &'static str,
        pruner_hi: u64,
    ) -> anyhow::Result<bool> {
        let _g = self.store.inner.watermark_lock.lock().await;
        let current = self.store.get_watermark_for_write(pipeline)?;
        if pruner_hi <= current.pruner_hi {
            return Ok(false);
        }
        let new = WatermarkFile {
            pruner_hi,
            ..current
        };
        self.store.write_watermark(pipeline, &new)?;
        Ok(true)
    }
}

#[cfg(test)]
mod sweep_tests {
    use super::*;

    /// A PID that belonged to a child process which has exited and been reaped.
    fn dead_pid() -> u32 {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    }

    fn tmp_names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(TMP_MARK))
            .collect();
        v.sort();
        v
    }

    #[test]
    fn sweep_keeps_temp_of_live_pid() {
        let dir = tempfile::tempdir().unwrap();
        let live = format!("5.binpb.zst.tmp-{}-0", std::process::id());
        fs::write(dir.path().join(&live), b"inflight").unwrap();
        sweep_temps(dir.path()).unwrap();
        assert!(
            dir.path().join(&live).exists(),
            "sweep deleted a temp owned by a live process (pid {})",
            std::process::id()
        );
    }

    #[test]
    fn sweep_deletes_temp_of_dead_pid() {
        let dir = tempfile::tempdir().unwrap();
        let dead = format!("6.binpb.zst.tmp-{}-3", dead_pid());
        fs::write(dir.path().join(&dead), b"stale").unwrap();
        let n = sweep_temps(dir.path()).unwrap();
        assert!(
            !dir.path().join(&dead).exists(),
            "stale temp of a dead pid kept"
        );
        assert_eq!(n, 1);
    }

    #[test]
    fn sweep_ignores_temp_removed_concurrently() {
        // Another process renames or removes its temp while we sweep: NotFound must not fail.
        for round in 0..200 {
            let dir = tempfile::tempdir().unwrap();
            let dead = dead_pid();
            for i in 0..300 {
                fs::write(
                    dir.path().join(format!("{i}.binpb.zst.tmp-{dead}-{i}")),
                    b"stale",
                )
                .unwrap();
            }
            let paths: Vec<PathBuf> = (0..300)
                .step_by(2)
                .map(|i| dir.path().join(format!("{i}.binpb.zst.tmp-{dead}-{i}")))
                .collect();
            let remover = std::thread::spawn(move || {
                for p in paths {
                    let _ = fs::remove_file(p);
                }
            });
            let r = sweep_temps(dir.path());
            remover.join().unwrap();
            assert!(
                r.is_ok(),
                "round {round}: sweep failed on a concurrently removed temp: {:#}",
                r.unwrap_err()
            );
        }
    }

    #[test]
    fn sweep_keeps_unexpected_tmp_names() {
        let dir = tempfile::tempdir().unwrap();
        let odd = [
            ".tmp-notapid-1",
            "7.binpb.zst.tmp-0-1",
            "8.binpb.zst.tmp-",
            "9.binpb.zst.tmp-12",
            "10.binpb.zst.tmp--1-2",
            "11.binpb.zst.tmp-99999999999999999999-1",
        ];
        for n in odd {
            fs::write(dir.path().join(n), b"x").unwrap();
        }
        sweep_temps(dir.path()).unwrap();
        assert_eq!(
            tmp_names(dir.path()).len(),
            odd.len(),
            "an unknown temp was deleted"
        );
    }
}
