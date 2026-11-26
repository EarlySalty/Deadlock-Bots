//! Community Clip Studio Discord adapter: domain + repository wiring.
mod domain;
pub use domain::*;
pub mod native_handler;
pub mod pg_authority;
pub mod reconcile;
pub mod repo_bridge;
