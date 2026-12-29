//! Port traits and typed contracts. Depends only on `slate-domain`.
//! Native `async fn` in traits, per docs/architecture/ports-and-contracts.md.

#![deny(warnings)]

pub mod artifact_store;
pub mod encoder;
pub mod lipsync;
pub mod motion;
pub mod renderer;
pub mod role_runner;
pub mod run_store;
pub mod skill_registry;
pub mod sound;

pub use artifact_store::*;
pub use encoder::*;
pub use lipsync::*;
pub use motion::*;
pub use renderer::*;
pub use role_runner::*;
pub use run_store::*;
pub use skill_registry::*;
pub use sound::*;
