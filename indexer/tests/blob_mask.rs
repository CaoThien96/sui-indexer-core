//! Unit 1b (plan.md Replan 1): suix's own copy of the stock blob field mask must reproduce the
//! stock CheckpointBlobPipeline bytes. The fixture is the stock pipeline's uncompressed output for
//! mainnet checkpoint 150,000,000 (sui rev f396059c), written once by the pre-1b oracle build.
//! Dropping any of the 9 mask paths changes the output and fails this test.

use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use prost::Message;
use sui_indexer_alt_framework::pipeline::Processor;
use sui_rpc::proto::sui::rpc;
use sui_types::full_checkpoint_content::Checkpoint;
use suix::blob::BlobPipeline;

const STOCK_CP_150000000: &[u8] = include_bytes!("fixtures/cp_150000000.binpb");

#[tokio::test]
async fn copied_mask_reproduces_stock_blob_bytes() {
    let proto = rpc::v2::Checkpoint::decode(STOCK_CP_150000000).unwrap();
    let checkpoint = Arc::new(Checkpoint::try_from(&proto).unwrap());
    assert_eq!(checkpoint.summary.sequence_number, 150_000_000);

    let pipeline = BlobPipeline::new(Arc::new(AtomicU64::new(0)));
    let out = pipeline.process(&checkpoint).await.unwrap();

    assert_eq!(out.len(), 1);
    assert_eq!(out[0].sequence_number, 150_000_000);
    assert_eq!(out[0].proto_bytes.len(), STOCK_CP_150000000.len());
    assert!(
        out[0].proto_bytes[..] == STOCK_CP_150000000[..],
        "blob bytes differ from the stock pipeline output"
    );
}

#[test]
fn pipeline_name_keeps_the_watermark_file_name() {
    assert_eq!(<BlobPipeline as Processor>::NAME, "checkpoint_blob");
}
