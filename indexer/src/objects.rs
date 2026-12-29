//! Object integrity (plan.md Unit 2b, spec C3-A): ties every stored object in a checkpoint's
//! object set to the checkpoint digest, offline.
//! 1. Declared digests: each stored object whose (id, version) the transaction effects declare
//!    (input, output or read-only consensus root) must hash to that digest. The effects are
//!    checked against the contents and the contents against the summary (read.rs), so the
//!    declared digest is anchored in the checkpoint digest.
//! 2. Proto key fields: proto `object_id` and `version` must equal the BCS object's id and
//!    version (`Checkpoint::try_from` reads the BCS only, so it cannot see them).
//! 3. Reference set: every stored (id, version) is declared or listed in some transaction's
//!    unchanged-loaded runtime objects; every declared or listed one is stored; none is stored
//!    twice.
//!
//! Stored objects with no declared digest (unchanged loaded runtime objects) are counted as
//! unchecked: no digest of theirs is anywhere in the blob, so a change to their BCS bytes that
//! keeps the id and version passes (documented residual; only `suix verify-chunk` catches it).

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::str::FromStr;

use sui_rpc::proto::sui::rpc;
use sui_types::base_types::ObjectID;
use sui_types::digests::ObjectDigest;
use sui_types::effects::TransactionEffectsAPI;
use sui_types::effects::UnchangedConsensusKind;
use sui_types::full_checkpoint_content::Checkpoint;
use sui_types::object::Object;
use sui_types::storage::ObjectKey;

/// Object check result for one checkpoint.
#[derive(Debug, Default, Clone)]
pub struct ObjectReport {
    /// Stored objects with a declared digest (their digest was compared).
    pub checked: u64,
    /// Stored objects with no declared digest (unchanged loaded runtime objects).
    pub unchecked: u64,
    /// One reason per failed object, without the checkpoint number.
    pub failures: Vec<String>,
}

/// Runs the three object checks on a decoded checkpoint. `proto` is the stored proto (for the
/// object list and its key fields); `cp` is the same checkpoint decoded from it.
pub fn check(proto: &rpc::v2::Checkpoint, cp: &Checkpoint) -> ObjectReport {
    let mut declared: BTreeMap<ObjectKey, BTreeSet<ObjectDigest>> = BTreeMap::new();
    let mut listed: BTreeSet<ObjectKey> = BTreeSet::new();
    for tx in &cp.transactions {
        for c in tx.effects.object_changes() {
            if let (Some(v), Some(d)) = (c.input_version, c.input_digest) {
                declared.entry(ObjectKey(c.id, v)).or_default().insert(d);
            }
            if let (Some(v), Some(d)) = (c.output_version, c.output_digest) {
                declared.entry(ObjectKey(c.id, v)).or_default().insert(d);
            }
        }
        for (id, kind) in tx.effects.unchanged_consensus_objects() {
            if let UnchangedConsensusKind::ReadOnlyRoot((v, d)) = kind {
                declared.entry(ObjectKey(id, v)).or_default().insert(d);
            }
        }
        listed.extend(tx.unchanged_loaded_runtime_objects.iter().copied());
    }

    let mut report = ObjectReport::default();
    let mut stored: BTreeSet<ObjectKey> = BTreeSet::new();
    let list = proto
        .objects
        .as_ref()
        .map(|s| &s.objects[..])
        .unwrap_or(&[]);
    for (i, o) in list.iter().enumerate() {
        let object: Object = match o.bcs().deserialize() {
            Ok(object) => object,
            Err(e) => {
                report
                    .failures
                    .push(format!("object #{i}: bcs decode: {e}"));
                continue;
            }
        };
        let (id, version) = (object.id(), object.version());
        let proto_id = o
            .object_id
            .as_deref()
            .and_then(|s| ObjectID::from_str(s).ok());
        if proto_id != Some(id) || o.version != Some(version.value()) {
            report.failures.push(format!(
                "object {id}: proto object_id/version does not match its BCS"
            ));
        }
        let key = ObjectKey(id, version);
        let v = version.value();
        if !stored.insert(key) {
            report
                .failures
                .push(format!("object {id} version {v}: stored twice"));
            continue;
        }
        match declared.get(&key) {
            Some(digests) => {
                report.checked += 1;
                let actual = object.digest();
                if !digests.contains(&actual) {
                    let want = digests
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ");
                    report.failures.push(format!(
                        "object {id} version {v}: digest mismatch (declared {want}, stored {actual})"
                    ));
                }
            }
            None => {
                report.unchecked += 1;
                if !listed.contains(&key) {
                    report.failures.push(format!(
                        "object {id} version {v}: stored but not referenced by any effects or \
                         unchanged-loaded entry"
                    ));
                }
            }
        }
    }

    let expected: BTreeSet<&ObjectKey> = declared.keys().chain(&listed).collect();
    for ObjectKey(id, v) in expected.into_iter().filter(|k| !stored.contains(k)) {
        let v = v.value();
        report.failures.push(format!(
            "object {id} version {v}: declared in effects but not stored"
        ));
    }
    report
}
