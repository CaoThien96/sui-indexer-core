//! Unit 2b: object integrity in `suix read` and `coverage --audit --decode` (plan.md Unit 2b).
//! Every stored object is checked against the digest its transaction effects declare, or counted
//! as unchecked when no digest is declared (unchanged loaded runtime objects); proto object_id and
//! version must match the object BCS; stored and declared (id, version) sets must agree.

use std::path::Path;
use std::path::PathBuf;
use std::str::FromStr;

use prost::Message;
use sui_rpc::proto::sui::rpc;
use sui_types::base_types::ObjectID;
use sui_types::effects::TransactionEffectsAPI;
use sui_types::full_checkpoint_content::Checkpoint;
use suix::audit::audit;
use suix::read::check_file;
use suix::read::read_range;

const A: u64 = 354_347_000;
const MID: u64 = A + 1;
const HI: u64 = A + 2;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/chain3")
}

/// Copies the fixture blobs into a fresh temp store directory.
fn fixture_store() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    for n in A..=HI {
        let name = format!("{n}.binpb.zst");
        std::fs::copy(fixtures().join(&name), dir.path().join(&name)).unwrap();
    }
    let root = dir.path().to_path_buf();
    (dir, root)
}

fn blob_path(root: &Path, n: u64) -> PathBuf {
    root.join(format!("{n}.binpb.zst"))
}

fn decode(root: &Path, n: u64) -> rpc::v2::Checkpoint {
    let raw = zstd::decode_all(&std::fs::read(blob_path(root, n)).unwrap()[..]).unwrap();
    rpc::v2::Checkpoint::decode(&raw[..]).unwrap()
}

/// Decodes a stored blob, lets `edit` change the proto, and writes it back compressed.
fn rewrite(root: &Path, n: u64, edit: impl FnOnce(&mut rpc::v2::Checkpoint)) {
    let mut proto = decode(root, n);
    edit(&mut proto);
    let data = zstd::encode_all(&proto.encode_to_vec()[..], 3).unwrap();
    std::fs::write(blob_path(root, n), data).unwrap();
}

fn objects(proto: &mut rpc::v2::Checkpoint) -> &mut Vec<rpc::v2::Object> {
    &mut proto.objects.as_mut().unwrap().objects
}

/// Index in the proto object list of a stored object whose output digest some transaction's
/// effects declare, and its id as printed in errors.
fn declared_object(proto: &rpc::v2::Checkpoint) -> (usize, String) {
    let cp = Checkpoint::try_from(proto).unwrap();
    let declared: Vec<(ObjectID, u64)> = cp
        .transactions
        .iter()
        .flat_map(|tx| tx.effects.object_changes())
        .filter(|c| c.output_digest.is_some())
        .filter_map(|c| Some((c.id, c.output_version?.value())))
        .collect();
    proto
        .objects
        .as_ref()
        .unwrap()
        .objects
        .iter()
        .enumerate()
        .find_map(|(i, o)| {
            let id = ObjectID::from_str(o.object_id.as_deref()?).ok()?;
            declared
                .contains(&(id, o.version?))
                .then(|| (i, id.to_string()))
        })
        .expect("a declared object is stored")
}

/// Flips one bit in the last BCS byte (top byte of storage_rebate) of a declared object in MID:
/// still a valid object with the same id and version, but a different digest.
fn corrupt_declared_object(root: &Path) -> String {
    let mut id = String::new();
    rewrite(root, MID, |proto| {
        let (i, oid) = declared_object(proto);
        id = oid;
        let bcs = objects(proto)[i].bcs.as_mut().unwrap();
        let mut bytes = bcs.value.clone().unwrap().to_vec();
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01;
        bcs.value = Some(bytes.into());
    });
    id
}

fn mid_failures(report: &suix::read::ReadReport) -> Vec<&str> {
    report
        .failures
        .iter()
        .filter(|(n, _)| *n == MID)
        .map(|(_, r)| r.as_str())
        .collect()
}

#[test]
fn coverage_on_chain3() {
    let mut counts = vec![];
    for n in A..=HI {
        let c = check_file(&blob_path(&fixtures(), n), true, n).unwrap();
        assert!(
            c.objects.failures.is_empty(),
            "cp {n}: {:?}",
            c.objects.failures
        );
        counts.push((c.objects.checked, c.objects.unchecked));
    }
    assert_eq!(counts, vec![(161, 47), (285, 46), (336, 61)]);
}

#[test]
fn clean_fixtures_pass() {
    let (_dir, root) = fixture_store();
    let report = read_range(&root, A, HI).unwrap();
    assert!(report.ok(), "{:?}", report.failures);
    assert_eq!(report.line(), "checked=3 digest_ok=3 link_ok=2");
    assert_eq!(
        report.objects_line(),
        "objects_checked=782 objects_unchecked=154 objects_failed=0"
    );

    let audit = audit(&root, true).unwrap();
    assert!(audit.ok(), "{audit:?}");
    assert_eq!(
        audit.line(),
        "files=3 gaps=0 duplicates=0 temps=0 strays=0 beyond_watermark=3 \
         decoded=3 decode_failures=0 link_ok=2 link_failures=0"
    );
    assert_eq!(
        audit.objects_line().as_deref(),
        Some("objects_checked=782 objects_unchecked=154 objects_failed=0")
    );
}

#[test]
fn verifier_fuzz_40() {
    let tsv = std::fs::read_to_string(fixtures().join("fuzz40.tsv")).unwrap();
    let (mut caught, mut passed) = (vec![], vec![]);
    for line in tsv.lines().skip(1) {
        let f: Vec<u64> = line.split('\t').map(|s| s.parse().unwrap()).collect();
        let [k, n, offset, bit] = f[..] else {
            panic!("bad line {line:?}")
        };
        let (_dir, root) = fixture_store();
        let mut bytes = std::fs::read(blob_path(&root, n)).unwrap();
        bytes[offset as usize] ^= 1 << bit;
        std::fs::write(blob_path(&root, n), bytes).unwrap();
        let read_ok = read_range(&root, A, HI).unwrap().ok();
        let audit_ok = audit(&root, true).unwrap().ok();
        assert_eq!(read_ok, audit_ok, "k {k}: read and audit disagree");
        if read_ok {
            passed.push(k);
        } else {
            caught.push(k);
        }
    }
    assert_eq!(caught.len() + passed.len(), 40);
    // k 4 and 16 change only the BCS bytes of unchanged loaded runtime objects, which carry no
    // digest anywhere in the blob (plan.md Unit 2b, residual).
    assert_eq!(passed, vec![4, 16]);
    println!(
        "caught {}/40, residual {} (undeclared runtime objects)",
        caught.len(),
        passed.len()
    );
}

#[test]
fn digest_mismatch_names_checkpoint_and_object() {
    let (_dir, root) = fixture_store();
    let id = corrupt_declared_object(&root);
    let report = read_range(&root, A, HI).unwrap();
    assert!(!report.ok());
    let failures = mid_failures(&report);
    assert!(
        failures
            .iter()
            .any(|r| r.contains(&id) && r.contains("digest mismatch")),
        "{:?}",
        report.failures
    );
    assert!(
        report.failures.iter().all(|(n, _)| *n == MID),
        "{:?}",
        report.failures
    );
    assert_eq!(report.objects_failed, 1);
}

#[test]
fn version_mismatch() {
    let (_dir, root) = fixture_store();
    let mut id = String::new();
    rewrite(&root, MID, |proto| {
        let (i, oid) = declared_object(proto);
        id = oid;
        let o = &mut objects(proto)[i];
        o.version = Some(o.version.unwrap() + 1);
    });
    let report = read_range(&root, A, HI).unwrap();
    assert!(!report.ok());
    assert!(
        mid_failures(&report)
            .iter()
            .any(|r| r.contains(&id) && r.contains("proto object_id/version")),
        "{:?}",
        report.failures
    );
}

#[test]
fn missing_object() {
    let (_dir, root) = fixture_store();
    rewrite(&root, MID, |proto| {
        let (i, _) = declared_object(proto);
        objects(proto).remove(i);
    });
    let report = read_range(&root, A, HI).unwrap();
    assert!(!report.ok());
    assert!(
        mid_failures(&report)
            .iter()
            .any(|r| r.contains("declared in effects but not stored")),
        "{:?}",
        report.failures
    );
}

#[test]
fn extra_object() {
    let (_dir, root) = fixture_store();
    rewrite(&root, MID, |proto| {
        let first = objects(proto)[0].clone();
        objects(proto).push(first);
    });
    let report = read_range(&root, A, HI).unwrap();
    assert!(!report.ok());
    assert!(
        mid_failures(&report)
            .iter()
            .any(|r| r.contains("stored twice") || r.contains("stored but not referenced")),
        "{:?}",
        report.failures
    );
}

#[test]
fn audit_decode_reports_object_failure() {
    let (_dir, root) = fixture_store();
    let id = corrupt_declared_object(&root);
    let report = audit(&root, true).unwrap();
    assert!(!report.ok());
    let d = report.decode.as_ref().unwrap();
    assert!(
        d.decode_failures
            .iter()
            .any(|(n, r)| *n == MID && r.contains(&id) && r.contains("digest mismatch")),
        "{:?}",
        d.decode_failures
    );
    assert_eq!(d.objects_failed, 1);
}
