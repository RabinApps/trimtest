use crate::adapter::{Extracted, Unit};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const MAP_VERSION: u32 = 3;
/// Written into every map; extractions cached by another trimtest version are not reused.
pub const TOOL_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CacheEntry {
    pub fp: String,
    pub ex: Extracted,
    /// Resolved import edges (file -> files it depends on) as of recording.
    pub edges: Vec<String>,
    /// Function-level breakdown (None = file-level tracking only).
    #[serde(default)]
    pub units: Option<Vec<Unit>>,
}

/// Files a test unit actually executed, measured by the ecosystem's coverage tooling.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RecEntry {
    /// Fingerprint of the test file when it was measured; stale entries are ignored.
    pub fp: String,
    /// Sorted repo-relative files the test executed.
    pub files: Vec<String>,
    /// file -> keys of function units that ran (only for files measured with line data).
    #[serde(default)]
    pub exec: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Map {
    pub version: u32,
    /// trimtest version that wrote this map; cached extractions from other versions are ignored.
    #[serde(default)]
    pub tool: String,
    pub created: u64,
    pub commit: String,
    /// repo-relative path -> fingerprint (semantic where an adapter owns the file, raw otherwise).
    pub snap: BTreeMap<String, String>,
    /// adapter name -> path -> cached extraction.
    pub cache: BTreeMap<String, BTreeMap<String, CacheEntry>>,
    /// Recorded tier: adapter name -> test -> measured files (absent until `record --coverage`).
    #[serde(default)]
    pub rec: BTreeMap<String, BTreeMap<String, RecEntry>>,
}

impl Map {
    pub fn dir(root: &Path) -> PathBuf {
        root.join(".trimtest")
    }
    pub fn path(root: &Path) -> PathBuf {
        Self::dir(root).join("map.json")
    }
    pub fn load(root: &Path) -> Result<Option<Map>> {
        let p = Self::path(root);
        if !p.exists() {
            return Ok(None);
        }
        let map: Map = serde_json::from_str(&std::fs::read_to_string(&p)?).with_context(|| format!("reading {}", p.display()))?;
        // An older format is treated as "no map" rather than trusted.
        Ok(if map.version == MAP_VERSION { Some(map) } else { None })
    }
    pub fn save(&self, root: &Path) -> Result<()> {
        std::fs::create_dir_all(Self::dir(root))?;
        std::fs::write(Self::path(root), serde_json::to_string(self)?)?;
        Ok(())
    }
}

pub fn load_failed(root: &Path) -> Vec<String> {
    std::fs::read_to_string(Map::dir(root).join("lastfailed.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_failed(root: &Path, failed: &[String]) -> Result<()> {
    std::fs::create_dir_all(Map::dir(root))?;
    std::fs::write(Map::dir(root).join("lastfailed.json"), serde_json::to_string(failed)?)?;
    Ok(())
}
