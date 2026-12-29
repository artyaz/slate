//! `slate-app` library: environment config, dependency wiring, and
//! the noninteractive production commands behind the binary. The
//! binary in `main.rs` is a thin dispatcher over these modules.

#![forbid(unsafe_code)]

pub mod config;
pub mod dev_review;
pub mod dev_worktree;
pub(crate) mod json;
pub mod last_drop;
pub mod papercraft_cli;
pub mod pipeline_orchestrator;
pub mod production;
pub mod web_studio;
pub mod wiring;
