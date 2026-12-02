//! Workspace-wide analysis modules: discovery, graphs, health, specs,
//! and the refactor engine. Grouped here to keep the crate root narrow;
//! the historical `crate::<name>` paths remain available via the
//! re-exports in `lib.rs`.

pub mod backups;
pub mod discover;
pub mod global_plan;
pub mod graph;
pub mod health;
pub mod manifest;
pub mod refactor;
pub mod rewrite;
pub mod spec;
pub mod symbol_graph;
pub mod workspace_model;
