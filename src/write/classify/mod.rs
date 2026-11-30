//! Classification helpers for the write stage: what a file or `use`
//! tree is, and which existing sibling imports must be preserved.
//! Re-exported from `write` under their historical module names.

pub(crate) mod crate_root_ref_visitor;
pub(crate) mod direct;
pub(crate) mod is;
pub(crate) mod macro_names;
pub(crate) mod trait_methods;
pub(crate) mod use_sibling_imports;
