//! Safe control.toml writes from the dashboard (monitoring-dashboard plan unit control).
//!
//! Spec "Control write algorithm": serialized by a mutex. Read the resolved path (symlink target),
//! refuse a non-empty file that does not parse as [`control::Control`], edit with toml_edit (other
//! keys, comments and order kept), validate the new text, write `<name>.dash-new` in the same
//! directory with the old permissions and fsync it, re-read and refuse if the bytes changed, rename
//! over the path, fsync the directory, return the values parsed from the new text.

use std::fs::File;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;

use toml_edit::Document;
use toml_edit::Value;

use crate::control::Control;

/// One control change: `paused` or `max_streams`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Paused(bool),
    MaxStreams(usize),
}

/// Why a control write did not happen. Nothing is written for any of these.
#[derive(Debug)]
pub enum WriteError {
    /// The file on disk does not parse as control::Control (HTTP 409).
    Invalid,
    /// The file changed on disk between the read and the rename (HTTP 409).
    Conflict,
    /// max_streams is outside 1..=max_streams_cap (HTTP 400).
    OutOfRange,
    /// The new text does not parse as control::Control, or a file operation failed (HTTP 500).
    Write(anyhow::Error),
}

/// The dashboard's control writer. One write at a time.
#[derive(Debug, Default)]
pub struct ControlWriter {
    lock: Mutex<()>,
}

impl ControlWriter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply `change` to the control file at `path`.
    pub fn write(
        &self,
        path: &Path,
        max_streams_cap: usize,
        change: Change,
    ) -> Result<Control, WriteError> {
        self.write_with_hook(path, max_streams_cap, change, || {})
    }

    /// [`Self::write`] with `hook` run between writing the temp file and the compare (test hook
    /// for a concurrent hand edit).
    pub fn write_with_hook(
        &self,
        path: &Path,
        max_streams_cap: usize,
        change: Change,
        hook: impl FnOnce(),
    ) -> Result<Control, WriteError> {
        if let Change::MaxStreams(n) = change
            && !(1..=max_streams_cap).contains(&n)
        {
            return Err(WriteError::OutOfRange);
        }
        let _one_at_a_time = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        write_locked(path, change, hook)
    }
}

fn io<T>(r: std::io::Result<T>, what: &str, path: &Path) -> Result<T, WriteError> {
    r.map_err(|e| {
        WriteError::Write(anyhow::Error::new(e).context(format!("{what} {}", path.display())))
    })
}

/// The path with every symlink followed, also when the target does not exist yet.
fn resolve(path: &Path) -> Result<PathBuf, WriteError> {
    let mut cur = path.to_path_buf();
    for _ in 0..40 {
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => {
                let target = io(std::fs::read_link(&cur), "read link", &cur)?;
                cur = if target.is_absolute() {
                    target
                } else {
                    cur.parent().unwrap_or(Path::new(".")).join(target)
                };
            }
            Ok(_) => return Ok(cur),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(cur),
            Err(e) => {
                return Err(WriteError::Write(
                    anyhow::Error::new(e).context(format!("stat {}", cur.display())),
                ));
            }
        }
    }
    Err(WriteError::Write(anyhow::anyhow!(
        "too many symlinks at {}",
        path.display()
    )))
}

/// Bytes of `path`; a missing file is empty.
fn read_bytes(path: &Path) -> Result<Vec<u8>, WriteError> {
    match std::fs::read(path) {
        Ok(b) => Ok(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(WriteError::Write(
            anyhow::Error::new(e).context(format!("read control {}", path.display())),
        )),
    }
}

/// Replace `key`'s value and keep its spacing and inline comment, or add the key at the end.
fn set(doc: &mut Document, key: &str, mut new: Value) {
    match doc.get_mut(key).and_then(|item| item.as_value_mut()) {
        Some(old) => {
            *new.decor_mut() = old.decor().clone();
            *old = new;
        }
        None => {
            doc[key] = toml_edit::Item::Value(new);
        }
    }
}

fn write_locked(path: &Path, change: Change, hook: impl FnOnce()) -> Result<Control, WriteError> {
    // (1) Read B0 of the resolved path.
    let target = resolve(path)?;
    let b0 = read_bytes(&target)?;
    let perms = std::fs::metadata(&target).ok().map(|m| m.permissions());

    // (2) Never overwrite a file that does not parse.
    let text = std::str::from_utf8(&b0).map_err(|_| WriteError::Invalid)?;
    if !b0.is_empty() && toml::from_str::<Control>(text).is_err() {
        return Err(WriteError::Invalid);
    }

    // (3) Edit with toml_edit.
    let mut doc: Document = text.parse().map_err(|e| {
        WriteError::Write(anyhow::anyhow!("parse control {}: {e}", target.display()))
    })?;
    match change {
        Change::Paused(p) => set(&mut doc, "paused", Value::from(p)),
        Change::MaxStreams(n) => set(&mut doc, "max_streams", Value::from(n as i64)),
    }
    let new_text = doc.to_string();

    // (4) The new text must parse as control::Control.
    let parsed: Control = toml::from_str(&new_text).map_err(|e| {
        WriteError::Write(anyhow::anyhow!(
            "new control text for {} does not parse: {e}",
            target.display()
        ))
    })?;

    // (5) Temp file in the same directory, old permissions, fsync.
    let dir = target.parent().unwrap_or(Path::new("."));
    let mut tmp_name = target
        .file_name()
        .ok_or_else(|| WriteError::Write(anyhow::anyhow!("control path has no file name")))?
        .to_os_string();
    tmp_name.push(".dash-new");
    let tmp = dir.join(tmp_name);
    let written = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)?;
        f.write_all(new_text.as_bytes())?;
        if let Some(p) = &perms {
            f.set_permissions(p.clone())?;
        }
        f.sync_all()
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(WriteError::Write(
            anyhow::Error::new(e).context(format!("write {}", tmp.display())),
        ));
    }

    hook();

    // (6) Compare before rename.
    let now = match read_bytes(&target) {
        Ok(b) => b,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    };
    if now != b0 {
        let _ = std::fs::remove_file(&tmp);
        return Err(WriteError::Conflict);
    }

    // (7) Rename over the path, fsync the directory.
    if let Err(e) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(WriteError::Write(anyhow::Error::new(e).context(format!(
            "rename {} -> {}",
            tmp.display(),
            target.display()
        ))));
    }
    io(File::open(dir).and_then(|d| d.sync_all()), "fsync dir", dir)?;

    // (8) The values parsed from the new text.
    Ok(parsed)
}
