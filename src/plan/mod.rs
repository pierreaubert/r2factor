//! The `Plan` type — a `module name -> [ItemId]` mapping with per-id
//! rationales. The deterministic build pipeline lives in [`build`] and the
//! human-readable dry-run printer in [`dry_run`].

mod build;
mod cohesion;
mod dry_run;

pub use build::build;
pub use cohesion::{CohesionReport, CrossEdge, cohesion_report, report_cohesion};
pub use dry_run::{BucketReport, DryRunReport, ItemReport, dry_run_report, print_dry_run};

pub use crate::plan_type::Plan;
