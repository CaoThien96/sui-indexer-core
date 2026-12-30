//! suix: durable raw-checkpoint indexer (docs/spec.md). The binary is src/main.rs; the modules
//! live in this library so integration tests in tests/ can reach them.

pub mod blob;
pub mod cap;
pub mod config;
pub mod coverage;
pub mod dash;
pub mod live;
pub mod status;
pub mod store;

// Seams for the parallel units 2, 3 and 4 (plan.md Unit 1c): stubs, one module per later owner.
pub mod audit;
pub mod backfill;
pub mod chunks;
pub mod control;
#[cfg(feature = "fault")]
pub mod fault;
pub mod floor;
pub mod objects;
pub mod read;
pub mod throttle;
pub mod verify;
