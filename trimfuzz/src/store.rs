//! What a target's runs leave behind, in `.trimfuzz/<target>/` beside the config:
//!
//! - `corpus/`: inputs worth changing further, each named by its hash
//! - `failures/<id>/`: the input that failed and `failure.json`
//! - `log.jsonl`: every input that was sent, as the seed and the inputs it was made from
use crate::config::{Config, Target};
use crate::mutate::{mutate, Sources};
use crate::oracle::Failure;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter};
use std::path::PathBuf;

pub struct Store {
    pub folder: PathBuf,
}

/// One line of the log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Hash of the input.
    pub input: String,
    /// How it was made. Not there for an example input, which is in the corpus.
    #[serde(flatten)]
    pub recipe: Option<Recipe>,
    pub size: usize,
    pub result: String,
    pub ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recipe {
    pub parent: String,
    pub other: String,
    pub seed: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Saved {
    pub id: String,
    pub target: String,
    #[serde(flatten)]
    pub failure: Failure,
    /// Whether it failed the same way a second time, alone and in a new folder.
    pub repeats: bool,
    pub size: usize,
    pub ms: u64,
    /// The end of what the program wrote.
    pub output: String,
    /// The command that runs it again.
    pub replay: String,
}

pub fn hash(input: &[u8]) -> String {
    blake3::hash(input).to_hex()[..32].to_string()
}

pub fn id_of(failure: &Failure) -> String {
    format!("{}-{}", failure.kind.name(), &hash(failure.signature.as_bytes())[..8])
}

impl Store {
    pub fn open(config: &Config, target: &str) -> Result<Store> {
        let folder = config.root.join(".trimfuzz").join(target);
        for f in ["corpus", "failures"] {
            fs::create_dir_all(folder.join(f)).with_context(|| format!("cannot make {}", folder.display()))?;
        }
        // Inputs can be large and many, and can hold what the program printed.
        let ignore = config.root.join(".trimfuzz").join(".gitignore");
        if !ignore.exists() {
            fs::write(ignore, "*\n")?;
        }
        Ok(Store { folder })
    }

    pub fn log(&self) -> Result<BufWriter<File>> {
        Ok(BufWriter::new(File::options().create(true).append(true).open(self.folder.join("log.jsonl"))?))
    }

    pub fn keep(&self, input: &[u8]) -> Result<String> {
        let name = hash(input);
        let path = self.folder.join("corpus").join(&name);
        if !path.exists() {
            fs::write(path, input)?;
        }
        Ok(name)
    }

    /// The files of the corpus. The order of a folder differs between systems, and a seed must pick the same one everywhere.
    pub fn corpus(&self) -> Result<Vec<PathBuf>> {
        let mut paths: Vec<PathBuf> = fs::read_dir(self.folder.join("corpus"))?.map(|e| e.map(|e| e.path())).collect::<Result<_, _>>()?;
        paths.sort();
        Ok(paths)
    }

    pub fn save(&self, saved: &Saved, input: &[u8]) -> Result<()> {
        let folder = self.folder.join("failures").join(&saved.id);
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("input"), input)?;
        fs::write(folder.join("failure.json"), serde_json::to_string_pretty(saved)? + "\n")?;
        Ok(())
    }

    pub fn failures(&self) -> Result<Vec<Saved>> {
        let mut all = Vec::new();
        for entry in fs::read_dir(self.folder.join("failures"))? {
            let path = entry?.path().join("failure.json");
            // A run that was cut off can leave a folder without it.
            if let Ok(text) = fs::read_to_string(&path) {
                all.push(serde_json::from_str::<Saved>(&text).with_context(|| format!("in {}", path.display()))?);
            }
        }
        all.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(all)
    }

    /// The given names, or those of all failures when there are none.
    pub fn names(&self, given: &[String]) -> Result<Vec<String>> {
        if given.is_empty() {
            return Ok(self.failures()?.into_iter().map(|f| f.id).collect());
        }
        Ok(given.to_vec())
    }

    pub fn failing_input(&self, id: &str) -> Result<Vec<u8>> {
        fs::read(self.folder.join("failures").join(id).join("input")).with_context(|| format!("cannot read the input of {id}"))
    }

    /// The input of a failure, or any input that the log names, by the start of its hash.
    pub fn find(&self, target: &Target, max_len: usize, name: &str) -> Result<Vec<u8>> {
        if self.failures()?.iter().any(|f| f.id == name) {
            return self.failing_input(name);
        }
        if name.len() < 8 {
            bail!("no failure is called `{name}`. To run a logged input, give at least 8 characters of its hash");
        }
        let log = File::open(self.folder.join("log.jsonl")).with_context(|| format!("no failure is called `{name}`, and there is no log"))?;
        for line in BufReader::new(log).lines() {
            // The last line of a run that was cut off can be half a line.
            let Ok(entry) = serde_json::from_str::<Entry>(&line?) else { continue };
            if entry.input.starts_with(name) {
                return self.rebuild(target, max_len, &entry);
            }
        }
        bail!("`{name}` is neither a failure nor an input in the log")
    }

    /// An input that is kept in the corpus as it was sent, by the start of its hash.
    pub fn kept(&self, name: &str) -> Result<Vec<u8>> {
        let path = self.corpus()?.into_iter().find(|p| name.len() >= 8 && p.file_name().is_some_and(|f| f.to_string_lossy().starts_with(name)));
        let path = path.with_context(|| format!("`{name}` is neither a failure nor at least 8 characters of an input's hash in the log"))?;
        fs::read(&path).with_context(|| format!("cannot read {}", path.display()))
    }

    fn rebuild(&self, target: &Target, max_len: usize, entry: &Entry) -> Result<Vec<u8>> {
        let kept = |name: &str| fs::read(self.folder.join("corpus").join(name)).with_context(|| format!("input {name} is no longer in the corpus"));
        let input = match &entry.recipe {
            None => kept(&entry.input)?,
            Some(r) => mutate(&Sources { parent: &kept(&r.parent)?, other: &kept(&r.other)?, dictionary: &target.dictionary, max_len }, r.seed),
        };
        if hash(&input) != entry.input {
            bail!("input {} cannot be made again: `dictionary`, `max_input` or trimfuzz itself has changed since", entry.input);
        }
        Ok(input)
    }
}
