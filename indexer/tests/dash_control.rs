//! Unit control (monitoring-dashboard plan.md unit 3, spec "Control write algorithm"): safe
//! control.toml writes from the dashboard. Tests (a)-(f) of the plan.

use std::os::unix::fs::PermissionsExt;
use std::os::unix::fs::symlink;
use std::path::Path;

use suix::control;
use suix::dash::control::Change;
use suix::dash::control::ControlWriter;
use suix::dash::control::WriteError;

const CAP: usize = 8;

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn dash_new_left(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".dash-new"))
        .collect()
}

#[test]
fn a_pause_changes_only_the_paused_value_and_keeps_comments_order_and_fault_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("control.toml");
    let before = "\
# runtime knobs, re-read every 5 s
max_streams = 4   # ceiling

paused = false
fault_429_secs = 120
# trailing comment
";
    std::fs::write(&path, before).unwrap();

    let w = ControlWriter::new();
    let got = w.write(&path, CAP, Change::Paused(true)).unwrap();
    assert!(got.paused);
    assert_eq!(got.max_streams, Some(4));
    assert_eq!(got.fault_429_secs, Some(120));

    let after = std::fs::read_to_string(&path).unwrap();
    let b: Vec<&str> = before.lines().collect();
    let a: Vec<&str> = after.lines().collect();
    assert_eq!(a.len(), b.len(), "after:\n{after}");
    let changed: Vec<usize> = (0..b.len()).filter(|&i| a[i] != b[i]).collect();
    assert_eq!(changed.len(), 1, "diff must be one line, after:\n{after}");
    assert_eq!(a[changed[0]], "paused = true");
    assert_eq!(before.ends_with('\n'), after.ends_with('\n'));

    let parsed = control::read(&path).unwrap();
    assert_eq!(parsed, got);
    assert!(dash_new_left(dir.path()).is_empty());
}

#[test]
fn b_missing_file_plus_max_streams_3_creates_only_that_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("control.toml");
    assert!(!path.exists());

    let w = ControlWriter::new();
    let got = w.write(&path, CAP, Change::MaxStreams(3)).unwrap();
    assert_eq!(got.max_streams, Some(3));
    assert!(!got.paused);

    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text.trim_end_matches('\n'), "max_streams = 3");
    assert_eq!(control::read(&path).unwrap(), got);
    assert!(dash_new_left(dir.path()).is_empty());
}

#[test]
fn c_unparsable_file_is_invalid_and_bytes_stay() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("control.toml");
    let bad = b"paused = false\nmax_streams = \n";
    std::fs::write(&path, bad).unwrap();

    let w = ControlWriter::new();
    let err = w.write(&path, CAP, Change::Paused(true)).unwrap_err();
    assert!(matches!(err, WriteError::Invalid), "{err:?}");
    assert_eq!(std::fs::read(&path).unwrap(), bad);

    // Unknown keys fail suix's deny_unknown_fields parser too.
    let unknown = b"paused = false\nunknown_key = 1\n";
    std::fs::write(&path, unknown).unwrap();
    let err = w.write(&path, CAP, Change::MaxStreams(2)).unwrap_err();
    assert!(matches!(err, WriteError::Invalid), "{err:?}");
    assert_eq!(std::fs::read(&path).unwrap(), unknown);
    assert!(dash_new_left(dir.path()).is_empty());
}

#[test]
fn d_change_between_read_and_rename_is_conflict_and_keeps_the_other_writers_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("control.toml");
    std::fs::write(&path, "paused = false\n").unwrap();
    let other = b"# hand edit\npaused = false\nmax_streams = 2\n";

    let w = ControlWriter::new();
    let hook_path = path.clone();
    let err = w
        .write_with_hook(&path, CAP, Change::Paused(true), || {
            std::fs::write(&hook_path, other).unwrap();
        })
        .unwrap_err();
    assert!(matches!(err, WriteError::Conflict), "{err:?}");
    assert_eq!(std::fs::read(&path).unwrap(), other);
    assert!(dash_new_left(dir.path()).is_empty());
}

#[test]
fn e_max_streams_0_and_cap_plus_1_are_out_of_range_and_file_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("control.toml");
    let before = b"# keep\nmax_streams = 4\npaused = false\n";
    std::fs::write(&path, before).unwrap();

    let w = ControlWriter::new();
    for n in [0, CAP + 1] {
        let err = w.write(&path, CAP, Change::MaxStreams(n)).unwrap_err();
        assert!(matches!(err, WriteError::OutOfRange), "n={n}: {err:?}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
    // The bounds themselves are accepted.
    w.write(&path, CAP, Change::MaxStreams(1)).unwrap();
    let got = w.write(&path, CAP, Change::MaxStreams(CAP)).unwrap();
    assert_eq!(got.max_streams, Some(CAP));
    assert!(dash_new_left(dir.path()).is_empty());
}

#[test]
fn f_symlinked_control_path_updates_the_target_keeps_the_link_and_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let real_dir = dir.path().join("real");
    std::fs::create_dir(&real_dir).unwrap();
    let target = real_dir.join("control.toml");
    std::fs::write(&target, "# t\nmax_streams = 4\npaused = false\n").unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
    let link = dir.path().join("control.toml");
    symlink("real/control.toml", &link).unwrap();

    let w = ControlWriter::new();
    let got = w.write(&link, CAP, Change::Paused(true)).unwrap();
    assert!(got.paused);

    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::read_link(&link).unwrap(),
        Path::new("real/control.toml")
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "# t\nmax_streams = 4\npaused = true\n"
    );
    assert_eq!(mode(&target), 0o640);
    assert!(dash_new_left(&real_dir).is_empty());
    assert!(dash_new_left(dir.path()).is_empty());

    // Permissions of a plain file are kept as well.
    let plain = dir.path().join("plain.toml");
    std::fs::write(&plain, "paused = true\n").unwrap();
    std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o600)).unwrap();
    w.write(&plain, CAP, Change::Paused(false)).unwrap();
    assert_eq!(std::fs::read_to_string(&plain).unwrap(), "paused = false\n");
    assert_eq!(mode(&plain), 0o600);
}
