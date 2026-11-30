//! Rendering helpers that materialize a split on disk: facade and
//! sub-file rendering, backups, preamble extraction, and proc-macro
//! entry handling. Re-exported from `write` under their historical
//! module names.

pub(crate) mod backup;
pub(crate) mod facade;
pub(crate) mod preamble;
pub(crate) mod proc_macro_entry;
pub(crate) mod subfile;

/// Sentinel emitted as the first line of the auto-generated facade. We refuse
/// to split a file that contains it in its first few lines: feeding the
/// facade back into `r2factor` would parse only the `mod`/`use` declarations
/// and regenerate a different facade, then stale-file cleanup would delete the
/// previously-generated sub-files. We don't want that.
pub(crate) const FACADE_MARKER: &str =
    "// r2factor:facade — do not pass this file back into r2factor";

/// Substring searched for inside the marker line. Centralized here so the
/// detection rule lives next to the emission rule — if `FACADE_MARKER`
/// changes shape later, callers don't drift.
pub(crate) const FACADE_MARKER_NEEDLE: &str = "r2factor:facade";

