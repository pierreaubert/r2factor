//! Finding the nearest `Cargo.toml` at or above a path. A leaf module on
//! purpose: discovery and the workspace model both need it, and sharing it
//! through either of them would couple two already-entangled modules.

use std::path::{Path, PathBuf};

pub(crate) fn find_manifest(start: &Path) -> Option<PathBuf> {
    let mut cur = if start.is_file() {
        start.parent()?.to_path_buf()
    } else {
        start.to_path_buf()
    };
    // Ensure we have an absolute base so pop() eventually reaches root,
    // not the empty string.
    if cur.as_os_str().is_empty() || cur.as_os_str() == "." {
        cur = std::env::current_dir().ok()?;
    }
    loop {
        let candidate = cur.join("Cargo.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
        if !cur.pop() {
            return None;
        }
    }
}
