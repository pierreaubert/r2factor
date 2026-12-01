pub mod deslop;
pub mod global;
pub mod item;
pub mod llm;
pub mod mcp;
pub mod pipeline;
pub mod plan;
pub(crate) mod plan_type;
pub mod split;
pub mod tokensave;
pub mod verify;
pub mod write;

pub use global::{
    backups, discover, global_plan, graph, health, refactor, rewrite, spec, symbol_graph,
    workspace_model,
};
pub use split::{carve, cluster, combine, consolidate, flatten, names, promote, refine};

pub use pipeline::run_split;

#[derive(Clone)]
pub struct SplitOptions {
    pub use_tokensave: bool,
    pub llm: Option<llm::LlmConfig>,
    pub write: Option<write::WriteOptions>,
}
