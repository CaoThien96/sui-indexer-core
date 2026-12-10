//! Unit 3b (plan.md, decisions.tsv O1): verify-chunk's source-aware compare on the real
//! full node / archive pair for checkpoint 354352148 (stock mask output from each source).

use suix::verify::Verdict;
use suix::verify::compare;
use suix::verify::split_fields;

const FULLNODE: &[u8] = include_bytes!("fixtures/cp_354352148_fullnode.binpb");
const ARCHIVE: &[u8] = include_bytes!("fixtures/cp_354352148_archive.binpb");

/// Top-level records (field number, raw tag+length+payload bytes) of a fixture.
fn records(b: &[u8]) -> Vec<(u32, Vec<u8>)> {
    split_fields(b)
        .expect("fixture splits into top-level fields")
        .into_iter()
        .map(|(f, r)| (f, r.to_vec()))
        .collect()
}

fn join(recs: &[(u32, Vec<u8>)]) -> Vec<u8> {
    recs.iter().flat_map(|(_, r)| r.clone()).collect()
}

#[test]
fn fixtures_are_the_recorded_pair() {
    assert_eq!((FULLNODE.len(), ARCHIVE.len()), (151_664, 151_666));
    // Splitting and joining is lossless (wire level, no decode and re-encode).
    assert_eq!(join(&records(FULLNODE)), FULLNODE);
    assert_eq!(join(&records(ARCHIVE)), ARCHIVE);
}

#[test]
fn identical_bytes_are_equal() {
    assert_eq!(compare(FULLNODE, FULLNODE), Verdict::Equal);
    assert_eq!(compare(ARCHIVE, ARCHIVE), Verdict::Equal);
}

#[test]
fn real_fullnode_archive_pair_differs_only_in_the_signature() {
    assert_eq!(compare(FULLNODE, ARCHIVE), Verdict::SigOnly);
    assert_eq!(compare(ARCHIVE, FULLNODE), Verdict::SigOnly);
}

#[test]
fn flipped_byte_in_transactions_is_a_mismatch() {
    let mut recs = records(ARCHIVE);
    let tx = recs
        .iter_mut()
        .find(|(f, _)| *f == 6)
        .expect("a transactions record");
    let last = tx.1.len() - 1;
    tx.1[last] ^= 0x01;
    assert_eq!(
        compare(ARCHIVE, &join(&recs)),
        Verdict::Mismatch { field: 6 }
    );
    // Also when the signatures differ too (the stored blob came from the full node).
    assert_eq!(
        compare(FULLNODE, &join(&recs)),
        Verdict::Mismatch { field: 6 }
    );
}

#[test]
fn missing_signature_on_either_side_is_a_mismatch() {
    let no_sig: Vec<_> = records(ARCHIVE)
        .into_iter()
        .filter(|(f, _)| *f != 4)
        .collect();
    let no_sig = join(&no_sig);
    assert_eq!(compare(FULLNODE, &no_sig), Verdict::Mismatch { field: 4 });
    assert_eq!(compare(&no_sig, ARCHIVE), Verdict::Mismatch { field: 4 });
}

#[test]
fn reordered_fields_are_a_mismatch() {
    // Same records, sequence_number (field 1) moved to the end.
    let mut recs = records(ARCHIVE);
    let first = recs.remove(0);
    assert_eq!(first.0, 1);
    recs.push(first);
    assert!(matches!(
        compare(ARCHIVE, &join(&recs)),
        Verdict::Mismatch { .. }
    ));
    assert!(matches!(
        compare(FULLNODE, &join(&recs)),
        Verdict::Mismatch { .. }
    ));
}
