//! trimtest core: map format, snapshotting, propagation and selection.
pub mod adapter;
pub mod config;
pub mod glob;
pub mod map;
pub mod select;

pub use adapter::{Adapter, Command, CoverageRun, EnvVars, Extracted, Index};
pub use map::Map;
pub use select::{select, Selection, Tier};

pub fn hash_str(s: &str) -> String {
    hash_bytes(s.as_bytes())
}

pub fn hash_bytes(b: &[u8]) -> String {
    blake3::hash(b).to_hex()[..16].to_string()
}
