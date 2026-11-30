//! `syn` visitor collectors used by the `uses` prelude builder.
//! Re-exported from `uses` under their historical module names.

pub(crate) mod ident_collector;
pub(crate) mod path_root_collector;
pub(crate) mod path_root_edit_collector;
pub(crate) mod use_root_edit_collector;
