//! suix: durable raw-checkpoint indexer (docs/spec.md). The binary is src/main.rs; the modules
//! live in this library so integration tests in tests/ can reach them.

pub mod blob;
pub mod config;
pub mod coverage;
pub mod live;
pub mod store;
