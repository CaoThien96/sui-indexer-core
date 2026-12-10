//! The checkpoint_blob pipeline. `process()` uses our own copy of the stock
//! sui-checkpoint-blob-indexer field mask (same 9 paths, same order, sui rev f396059c), so stored
//! bytes equal the stock pipeline's (plan.md Replan 1; tests/blob_mask.rs); the crate itself is
//! not a dependency because it pulls in RocksDB. `commit()` writes through FsStore's atomic put.

use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use prost::Message;
use sui_indexer_alt_framework::pipeline::Processor;
use sui_indexer_alt_framework::pipeline::concurrent::BatchStatus;
use sui_indexer_alt_framework::pipeline::concurrent::Handler;
use sui_indexer_alt_framework::store::Store;
use sui_rpc::field::FieldMask;
use sui_rpc::field::FieldMaskTree;
use sui_rpc::field::FieldMaskUtil;
use sui_rpc::merge::Merge;
use sui_rpc::proto::sui::rpc;
use sui_types::full_checkpoint_content::Checkpoint;

use crate::store::FsStore;

/// zstd level of the stored blobs (spec C2-A).
pub const ZSTD_LEVEL: i32 = 3;

/// One checkpoint as the stock pipeline stores it: the masked `rpc::v2::Checkpoint` proto,
/// before compression.
pub struct CheckpointBlob {
    pub sequence_number: u64,
    pub proto_bytes: Vec<u8>,
}

/// Copy of the mask in sui-checkpoint-blob-indexer src/handlers/checkpoint_blob.rs at the pinned
/// sui rev. Keep the paths and their order identical to stock.
static MASK: LazyLock<FieldMaskTree> = LazyLock::new(|| {
    FieldMask::from_paths([
        rpc::v2::Checkpoint::path_builder().sequence_number(),
        rpc::v2::Checkpoint::path_builder().summary().bcs().value(),
        rpc::v2::Checkpoint::path_builder().signature().finish(),
        rpc::v2::Checkpoint::path_builder().contents().bcs().value(),
        rpc::v2::Checkpoint::path_builder()
            .transactions()
            .transaction()
            .bcs()
            .value(),
        rpc::v2::Checkpoint::path_builder()
            .transactions()
            .effects()
            .bcs()
            .value(),
        rpc::v2::Checkpoint::path_builder()
            .transactions()
            .effects()
            .unchanged_loaded_runtime_objects()
            .finish(),
        rpc::v2::Checkpoint::path_builder()
            .transactions()
            .events()
            .bcs()
            .value(),
        rpc::v2::Checkpoint::path_builder()
            .objects()
            .objects()
            .bcs()
            .value(),
    ])
    .into()
});

pub struct BlobPipeline {
    /// Compressed bytes committed by this process (feeds `_suix/live_bytes`).
    bytes_written: Arc<AtomicU64>,
}

impl BlobPipeline {
    pub fn new(bytes_written: Arc<AtomicU64>) -> Self {
        Self { bytes_written }
    }
}

#[async_trait::async_trait]
impl Processor for BlobPipeline {
    /// Names the watermark file (spec F6, C2); same as stock.
    const NAME: &'static str = "checkpoint_blob";
    type Value = CheckpointBlob;

    async fn process(&self, checkpoint: &Arc<Checkpoint>) -> anyhow::Result<Vec<Self::Value>> {
        let proto = rpc::v2::Checkpoint::merge_from(checkpoint.as_ref(), &MASK);
        Ok(vec![CheckpointBlob {
            sequence_number: checkpoint.summary.sequence_number,
            proto_bytes: proto.encode_to_vec(),
        }])
    }
}

#[async_trait::async_trait]
impl Handler for BlobPipeline {
    type Store = FsStore;
    type Batch = Option<CheckpointBlob>;

    fn batch(
        &self,
        batch: &mut Self::Batch,
        values: &mut std::vec::IntoIter<Self::Value>,
    ) -> BatchStatus {
        if batch.is_none() && values.len() > 0 {
            *batch = values.next();
            BatchStatus::Ready
        } else {
            BatchStatus::Pending
        }
    }

    async fn commit<'a>(
        &self,
        batch: &Self::Batch,
        conn: &mut <Self::Store as Store>::Connection<'a>,
    ) -> anyhow::Result<usize> {
        let Some(blob) = batch else {
            return Ok(0);
        };
        let seq = blob.sequence_number;
        let proto = blob.proto_bytes.clone();
        let store = conn.store().clone();
        let (old, new) = tokio::task::spawn_blocking(move || {
            let data = zstd::encode_all(&proto[..], ZSTD_LEVEL)?;
            // A rewrite of the same checkpoint (retried commit) replaces bytes, not adds them.
            let old = store.blob_len(seq)?.unwrap_or(0);
            store.put_blob(seq, &data)?;
            anyhow::Ok((old, data.len() as u64))
        })
        .await??;
        let _ = self
            .bytes_written
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |b| {
                Some((b + new).saturating_sub(old))
            });
        Ok(1)
    }
}
