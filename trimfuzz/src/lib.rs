//! trimfuzz sends varied and broken input to a program and records what makes it crash, hang or run out of memory.
//!
//! A run goes through these parts: [`config`] says what to fuzz, [`mutate`] makes an input, [`sandbox`] gives the
//! program a folder of its own, [`runner`] runs it within its limits, [`oracle`] decides whether it failed, and
//! [`store`] keeps the failures. [`engine`] ties them together.
pub mod config;
pub mod discover;
pub mod engine;
pub mod minimize;
pub mod mutate;
pub mod network;
pub mod oracle;
pub mod rng;
pub mod runner;
pub mod sandbox;
pub mod store;
