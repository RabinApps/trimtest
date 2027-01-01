//! Stands in for `screen.rs` when trimfuzz was built without the feature `desktop`.
use super::step::{Element, Step};
use anyhow::{bail, Result};

pub struct Handle;
pub struct Screen;
#[expect(dead_code)]
pub enum Look {
    Elements(Vec<(Element, Handle)>),
    Silent,
    Gone,
}

pub fn ready() -> Result<()> {
    bail!("this trimfuzz was built without desktop apps. Build it with `--features desktop`")
}

impl Screen {
    pub fn open(_processes: &[u32]) -> Result<Result<Screen, String>> {
        Ok(Err(String::new()))
    }

    pub fn process(&self) -> Option<u32> {
        None
    }

    pub fn look(&self) -> Look {
        Look::Gone
    }
}

pub fn act(_handle: &Handle, _step: &Step) {}
