//! The split pipeline's placement and write-out stages: carving,
//! clustering, refinement, promotion, combining, and flattening.
//! Grouped here to keep the crate root narrow; the historical
//! `crate::<name>` paths remain available via the re-exports in
//! `lib.rs`.

pub mod carve;
pub mod cluster;
pub mod combine;
pub mod consolidate;
pub mod flatten;
pub mod names;
pub mod promote;
pub mod refine;
