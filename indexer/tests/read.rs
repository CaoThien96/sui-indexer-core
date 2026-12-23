//! Unit 2: offline read (decode, digests, previous-digest chain) over a store directory.
//! The fixture tests/fixtures/chain3/ holds 3 consecutive real mainnet blobs written by Unit 1's
//! `suix live` (354,347,000 to 354,347,002).

use std::path::Path;
use std::path::PathBuf;

use prost::Message;
use sui_rpc::proto::sui::rpc;
use suix::read::read_range;

const A: u64 = 354_347_000;
const MID: u64 = A + 1;
const HI: u64 = A + 2;

/// Copies the fixture blobs into a fresh temp store directory.
fn fixture_store() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/chain3");
    for n in A..=HI {
        let name = format!("{n}.binpb.zst");
        std::fs::copy(src.join(&name), dir.path().join(&name)).unwrap();
    }
    let root = dir.path().to_path_buf();
    (dir, root)
}

fn blob_path(root: &Path, n: u64) -> PathBuf {
    root.join(format!("{n}.binpb.zst"))
}

/// Decodes a stored blob, lets `edit` change the proto, and writes it back compressed.
fn rewrite(root: &Path, n: u64, edit: impl FnOnce(&mut rpc::v2::Checkpoint)) {
    let raw = zstd::decode_all(&std::fs::read(blob_path(root, n)).unwrap()[..]).unwrap();
    let mut proto = rpc::v2::Checkpoint::decode(&raw[..]).unwrap();
    edit(&mut proto);
    let data = zstd::encode_all(&proto.encode_to_vec()[..], 3).unwrap();
    std::fs::write(blob_path(root, n), data).unwrap();
}

fn failure_numbers(report: &suix::read::ReadReport) -> Vec<u64> {
    report.failures.iter().map(|(n, _)| *n).collect()
}

#[test]
fn good_chain_passes() {
    let (_dir, root) = fixture_store();
    let report = read_range(&root, A, HI).unwrap();
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(report.line(), "checked=3 digest_ok=3 link_ok=2");
    assert!(report.ok());
}

#[test]
fn flipped_byte_fails_with_the_checkpoint_number() {
    let (_dir, root) = fixture_store();
    rewrite(&root, MID, |proto| {
        let bcs = proto.transactions[0]
            .transaction
            .as_mut()
            .unwrap()
            .bcs
            .as_mut()
            .unwrap();
        let mut bytes = bcs.value.clone().unwrap().to_vec();
        // Second-to-last byte: inside the gas budget u64 (the last byte is the expiration
        // tag), so the BCS still decodes and only the digest changes.
        let i = bytes.len() - 2;
        bytes[i] ^= 0x01;
        bcs.value = Some(bytes.into());
    });
    let report = read_range(&root, A, HI).unwrap();
    assert!(!report.ok());
    assert_eq!(failure_numbers(&report), vec![MID], "{:?}", report.failures);
    assert!(
        report.failures[0].1.contains("digest"),
        "{:?}",
        report.failures
    );
    assert_eq!(report.digest_ok, 2);
}

#[test]
fn missing_middle_file_fails() {
    let (_dir, root) = fixture_store();
    std::fs::remove_file(blob_path(&root, MID)).unwrap();
    let report = read_range(&root, A, HI).unwrap();
    assert!(!report.ok());
    assert_eq!(failure_numbers(&report), vec![MID], "{:?}", report.failures);
    assert!(
        report.failures[0].1.contains("missing"),
        "{:?}",
        report.failures
    );
    assert_eq!(report.line(), "checked=2 digest_ok=2 link_ok=0");
}

#[test]
fn temp_file_is_reported_not_read() {
    let (_dir, root) = fixture_store();
    let temp = format!("{MID}.binpb.zst.tmp-4242-0");
    std::fs::write(root.join(&temp), b"not a checkpoint").unwrap();
    let report = read_range(&root, A, HI).unwrap();
    assert_eq!(report.temps, vec![temp]);
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(report.line(), "checked=3 digest_ok=3 link_ok=2");
    assert!(report.ok());
}

#[test]
fn two_forms_of_one_number_is_a_duplicate() {
    let (_dir, root) = fixture_store();
    let raw = zstd::decode_all(&std::fs::read(blob_path(&root, MID)).unwrap()[..]).unwrap();
    std::fs::write(root.join(format!("{MID}.binpb")), raw).unwrap();
    let report = read_range(&root, A, HI).unwrap();
    assert_eq!(report.duplicates, vec![MID]);
    assert!(!report.ok());
}

#[test]
fn blob_without_signature_fails() {
    let (_dir, root) = fixture_store();
    rewrite(&root, MID, |proto| proto.signature = None);
    let report = read_range(&root, A, HI).unwrap();
    assert!(!report.ok());
    assert_eq!(failure_numbers(&report), vec![MID], "{:?}", report.failures);
    assert!(
        report.failures[0].1.contains("signature"),
        "{:?}",
        report.failures
    );
}
