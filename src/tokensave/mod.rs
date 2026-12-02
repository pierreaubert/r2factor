//! Thin wrapper over the local tokensave SQLite graph. The DB lives at
//! `<project_root>/.tokensave/tokensave.db`; we open it on demand and use
//! it to fold cross-symbol edges into our intra-file ref graph.

mod evidence;
pub mod matching;

use anyhow::{Context, Result};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use tokensave::db::Database;
use tokio::runtime::{Builder, Runtime};

pub use evidence::CrossFileEvidence;

pub struct Tokensave {
    db: Database,
    project_root: PathBuf,
    rt: Runtime,
}

#[derive(Debug, Clone, Copy)]
pub struct TokensaveStats {
    pub node_count: u64,
    pub edge_count: u64,
    pub file_count: u64,
    pub last_updated: u64,
    pub last_sync_at: u64,
}

/// An unresolved reference recorded at a specific node (call site).
#[derive(Debug, Clone)]
pub struct NodeRef {
    pub from_node_id: String,
    pub reference_name: String,
    pub file_path: String,
    pub line: usize,
}

/// One row of the `unresolved_refs` table.
#[derive(Debug, Clone)]
pub struct UnresolvedRef {
    pub reference_name: String,
    pub file_path: String,
    pub line: usize,
}

impl Tokensave {
    /// Walk up from `start` looking for `.tokensave/tokensave.db`. Returns
    /// the project root (parent of `.tokensave`).
    pub fn locate(start: &Path) -> Option<PathBuf> {
        let canonical = start.canonicalize().ok();
        let mut cur = canonical
            .as_deref()
            .and_then(|p| {
                if p.is_dir() {
                    Some(p.to_path_buf())
                } else {
                    p.parent().map(Path::to_path_buf)
                }
            })
            .or_else(|| {
                if start.is_dir() {
                    Some(start.to_path_buf())
                } else {
                    start.parent().map(Path::to_path_buf)
                }
            })?;
        loop {
            if cur.join(".tokensave").join("tokensave.db").exists() {
                return Some(cur);
            }
            if !cur.pop() {
                return None;
            }
        }
    }

    pub fn open(project_root: &Path) -> Result<Self> {
        let rt = Builder::new_current_thread()
            .enable_all()
            .build()
            .context("build tokio runtime for tokensave")?;
        let db_path = project_root.join(".tokensave").join("tokensave.db");
        let (db, _migrated) = rt
            .block_on(Database::open(&db_path))
            .with_context(|| format!("open tokensave db {}", db_path.display()))?;
        Ok(Self {
            db,
            project_root: project_root.to_path_buf(),
            rt,
        })
    }

    pub fn open_safe(project_root: &Path) -> Result<Self> {
        let old_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        match catch_unwind(AssertUnwindSafe(|| Self::open(project_root))) {
            Ok(result) => {
                std::panic::set_hook(old_hook);
                result
            }
            Err(_) => {
                std::panic::set_hook(old_hook);
                anyhow::bail!(
                    "tokensave open panicked; the database schema may be newer than the linked tokensave crate"
                )
            }
        }
    }

    pub fn project_root(&self) -> &Path {
        &self.project_root
    }

    pub fn stats(&self) -> Result<TokensaveStats> {
        let stats = self.rt.block_on(self.db.get_stats()).context("get_stats")?;
        Ok(TokensaveStats {
            node_count: stats.node_count,
            edge_count: stats.edge_count,
            file_count: stats.file_count,
            last_updated: stats.last_updated,
            last_sync_at: stats.last_sync_at,
        })
    }

    pub fn nodes_by_file(&self, rel_path: &str) -> Result<Vec<tokensave::types::Node>> {
        self.rt
            .block_on(self.db.get_nodes_by_file(rel_path))
            .context("get_nodes_by_file")
    }

    pub fn unresolved_refs_for_sources(&self, node_ids: &[String]) -> Result<Vec<NodeRef>> {
        let rows = self
            .rt
            .block_on(self.db.get_unresolved_refs_for_sources(node_ids))
            .context("get_unresolved_refs_for_sources")?;
        Ok(rows
            .into_iter()
            .map(|row| NodeRef {
                from_node_id: row.from_node_id,
                reference_name: row.reference_name,
                file_path: row.file_path,
                line: row.line as usize,
            })
            .collect())
    }

    pub fn internal_edges(&self, node_ids: &[String]) -> Result<Vec<tokensave::types::Edge>> {
        self.rt
            .block_on(self.db.get_internal_edges(node_ids))
            .context("get_internal_edges")
    }

    pub fn outgoing_edges(
        &self,
        node_id: &str,
        kinds: &[tokensave::types::EdgeKind],
    ) -> Result<Vec<tokensave::types::Edge>> {
        self.rt
            .block_on(self.db.get_outgoing_edges(node_id, kinds))
            .context("get_outgoing_edges")
    }

    /// Unresolved references to any of `symbols`, excluding files in
    /// `excluded_files`, ordered by file and line (at most 2000 rows).
    pub fn unresolved_refs(
        &self,
        symbols: &[String],
        excluded_files: &[String],
    ) -> Result<Vec<UnresolvedRef>> {
        if symbols.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; symbols.len()].join(", ");
        let excluded = if excluded_files.is_empty() {
            String::new()
        } else {
            format!(
                " AND file_path NOT IN ({})",
                vec!["?"; excluded_files.len()].join(", ")
            )
        };
        let sql = format!(
            "SELECT reference_name, file_path, line \
             FROM unresolved_refs \
             WHERE reference_name IN ({placeholders}){excluded} \
             ORDER BY file_path, line \
             LIMIT 2000"
        );
        let mut params: Vec<libsql::Value> =
            symbols.iter().map(|s| libsql::Value::Text(s.clone())).collect();
        params.extend(excluded_files.iter().cloned().map(libsql::Value::Text));
        self.rt.block_on(async {
            let mut rows = self
                .db
                .conn()
                .query(&sql, libsql::params_from_iter(params))
                .await
                .context("query tokensave unresolved refs")?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().await.context("read tokensave row")? {
                out.push(UnresolvedRef {
                    reference_name: row.get::<String>(0).unwrap_or_default(),
                    file_path: row.get::<String>(1).unwrap_or_default(),
                    line: row.get::<i64>(2).unwrap_or_default() as usize,
                });
            }
            anyhow::Ok(out)
        })
    }
}
