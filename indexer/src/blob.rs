//! Newtype over Mysten's stock `CheckpointBlobPipeline` (decision C3-A): `process()` delegates,
//! so the field mask is the stock one by construction; `commit()` writes through FsStore's
//! atomic put instead of the object store.

use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use sui_checkpoint_blob_indexer::CheckpointBlob;
use sui_checkpoint_blob_indexer::CheckpointBlobPipeline;
use sui_indexer_alt_framework::pipeline::Processor;
use sui_indexer_alt_framework::pipeline::concurrent::BatchStatus;
use sui_indexer_alt_framework::pipeline::concurrent::Handler;
use sui_indexer_alt_framework::store::Store;
use sui_types::full_checkpoint_content::Checkpoint;

use crate::store::FsStore;

/// zstd level of the stored blobs (spec C2-A).
pub const ZSTD_LEVEL: i32 = 3;

pub struct BlobPipeline {
    stock: CheckpointBlobPipeline,
    /// Compressed bytes committed by this process (feeds `_suix/live_bytes`).
    bytes_written: Arc<AtomicU64>,
}

impl BlobPipeline {
    pub fn new(bytes_written: Arc<AtomicU64>) -> Self {
        Self {
            stock: CheckpointBlobPipeline {
                compression_level: Some(ZSTD_LEVEL),
            },
            bytes_written,
        }
    }
}

#[async_trait::async_trait]
impl Processor for BlobPipeline {
    const NAME: &'static str = <CheckpointBlobPipeline as Processor>::NAME;
    type Value = CheckpointBlob;

    async fn process(&self, checkpoint: &Arc<Checkpoint>) -> anyhow::Result<Vec<Self::Value>> {
        self.stock.process(checkpoint).await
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
