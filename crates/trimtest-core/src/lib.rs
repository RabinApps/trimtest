//! trimtest core: map format, snapshotting, propagation and selection.
pub mod adapter;
pub mod config;
pub mod estimate;
pub mod glob;
pub mod history;
pub mod junit;
pub mod map;
pub mod proc;
pub mod rename;
pub mod result_cache;
pub mod select;
pub mod shard;

#[cfg(test)]
mod mock;

pub use adapter::{executed_by_name, executed_units, without_unexecuted, Adapter, Command, CoverageRun, Covered, EnvVars, Extracted, FuncNames, Index, Unit, UnitKind};
pub use map::Map;
pub use select::{select, Selection, Tier};

pub fn hash_str(s: &str) -> String {
    hash_bytes(s.as_bytes())
}

pub fn hash_bytes(b: &[u8]) -> String {
    blake3::hash(b).to_hex()[..16].to_string()
}
