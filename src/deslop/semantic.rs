//! Optional tokensave-backed resolution. When a `.tokensave/` index is
//! present, its semantic edges are matched back onto the syntactic model:
//! they attribute outgoing references to modules the heuristics cannot
//! reach (through re-exports, associated functions, ambiguous names) and
//! type field accesses whose receiver came from a function call, via the
//! callee's recorded return type. Everything here is additive: with no
//! index, or on any read failure, the model is left exactly as the
//! syntactic pass built it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::model::{FieldUse, Model, module_for_path};
use super::{ResolutionInfo, ResolutionMode};

/// A tokensave node, reduced to what matching needs.
#[derive(Debug, Clone)]
pub struct SemanticNode {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub file: String,
    pub line: u32,
    pub signature: Option<String>,
}

/// An unresolved reference at a node: full reference text as written.
#[derive(Debug, Clone)]
pub struct SemanticRef {
    pub from: String,
    pub reference: String,
}

#[derive(Debug, Clone)]
pub struct SemanticEdge {
    pub source: String,
    pub target: String,
}

/// Whether an index updated at `index_updated` predates the newest
/// checked source file (2s tolerance for write-then-index races). An
/// index that was never built (`0`) is the caller's missing-index case,
/// not staleness.
pub(crate) fn is_stale(index_updated: u64, newest_source: u64) -> bool {
    index_updated > 0 && newest_source > index_updated.saturating_add(2)
}

/// Load the index (if any) and augment `model`. Never fails the caller:
/// any problem degrades to heuristic resolution, reported as such.
pub fn try_augment(model: &mut Model, base: &Path) -> ResolutionInfo {
    match load_and_augment(model, base) {
        Ok(info) => {
            if info.mode == ResolutionMode::Tokensave {
                eprintln!(
                    "[deslop] tokensave: {} semantic edge(s) folded in",
                    info.semantic_edges
                );
                if info.stale {
                    eprintln!(
                        "[deslop] warning: tokensave index is stale (sources changed since last sync); \
                         semantic edges may be missing or wrong — run `tokensave sync` or pass --no-tokensave"
                    );
                }
            }
            info
        }
        Err(error) => {
            eprintln!("[deslop] tokensave augmentation skipped: {error}");
            ResolutionInfo::default()
        }
    }
}

fn load_and_augment(model: &mut Model, base: &Path) -> anyhow::Result<ResolutionInfo> {
    let Some(root) = crate::tokensave::Tokensave::locate(base) else {
        return Ok(ResolutionInfo::default());
    };
    let ts = crate::tokensave::Tokensave::open_safe(&root)?;
    let stats = ts.stats().ok();
    let index_updated = stats.map(|s| s.last_updated.max(s.last_sync_at));
    let newest_source = model.files.iter().map(|f| f.mtime_secs).max().unwrap_or(0);
    let stale = index_updated.is_some_and(|ts| is_stale(ts, newest_source));
    let mut nodes = Vec::new();
    for file in &model.files {
        let abs = base.join(&file.rel);
        let rel = abs
            .strip_prefix(ts.project_root())
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| file.rel.clone());
        for node in ts.nodes_by_file(&rel)? {
            nodes.push(SemanticNode {
                id: node.id,
                kind: node.kind.as_str().to_string(),
                name: node.name,
                file: ts.project_root().join(&node.file_path).to_string_lossy().into_owned(),
                line: node.start_line,
                signature: node.signature,
            });
        }
    }
    if nodes.is_empty() {
        return Ok(ResolutionInfo {
            mode: ResolutionMode::Tokensave,
            semantic_edges: 0,
            stale,
            index_updated,
        });
    }
    let ids: Vec<String> = nodes.iter().map(|n| n.id.clone()).collect();
    let edges: Vec<SemanticEdge> = ts
        .internal_edges(&ids)?
        .into_iter()
        .map(|edge| SemanticEdge { source: edge.source, target: edge.target })
        .collect();
    let refs: Vec<SemanticRef> = ts
        .unresolved_refs_for_sources(&ids)?
        .into_iter()
        .map(|row| SemanticRef { from: row.from_node_id, reference: row.reference_name })
        .collect();
    let landed = augment(model, &nodes, &edges, &refs);
    Ok(ResolutionInfo {
        mode: ResolutionMode::Tokensave,
        semantic_edges: landed,
        stale,
        index_updated,
    })
}

/// Whether two file paths denote the same file, allowing different roots
/// (`src/a.rs` from the project vs `a.rs` from a check rooted at `src/`).
fn same_file(a: &str, b: &str) -> bool {
    a == b || a.ends_with(&format!("/{b}")) || b.ends_with(&format!("/{a}"))
}

/// Fold semantic edges into the model. Returns how many edges landed on a
/// modeled function.
pub fn augment(model: &mut Model, nodes: &[SemanticNode], edges: &[SemanticEdge], refs: &[SemanticRef]) -> usize {
    // Node -> modeled function (name, same file, line within span).
    let mut node_fn: BTreeMap<&str, usize> = BTreeMap::new();
    // Node -> modeled item (any kind), for target attribution.
    let mut node_item: BTreeMap<&str, usize> = BTreeMap::new();
    for node in nodes {
        if let Some(idx) = model.fns.iter().position(|func| {
            func.name == node.name
                && same_file(&func.file, &node.file)
                && node.line >= func.line.saturating_sub(2)
                && node.line <= func.end_line
        }) {
            node_fn.insert(&node.id, idx);
        }
        if let Some(idx) = model.items.iter().position(|item| {
            item.name == node.name
                && same_file(&item.file, &node.file)
                && node.line.abs_diff(item.line) <= 2
        }) {
            node_item.insert(&node.id, idx);
        }
    }
    let node_by_id: BTreeMap<&str, &SemanticNode> =
        nodes.iter().map(|n| (n.id.as_str(), n)).collect();

    let mut landed = 0;
    for edge in edges {
        let (Some(&fn_idx), Some(target)) = (
            node_fn.get(edge.source.as_str()),
            node_by_id.get(edge.target.as_str()),
        ) else {
            continue;
        };
        landed += 1;
        let target_module = module_for_path(Path::new(&target.file), &target.file, &model.crate_roots);
        model.fns[fn_idx].semantic_modules.insert(target_module);
        if let Some(&item_idx) = node_item.get(edge.target.as_str()) {
            model.fns[fn_idx].resolved.insert(item_idx);
        }
    }

    landed += follow_reexports(model, nodes, edges, refs, &node_fn, &node_item, &node_by_id);
    augment_field_uses(model, nodes);
    landed
}

/// Tokensave resolves `pub use` re-exports to their target node even when
/// a call through the re-export stays unresolved (`crate::Engine::run`
/// where `Engine` is re-exported). Follow those edges: an unresolved
/// reference whose path passes through a re-exported name attributes the
/// caller to the target's module and item.
fn follow_reexports(
    model: &mut Model,
    nodes: &[SemanticNode],
    edges: &[SemanticEdge],
    refs: &[SemanticRef],
    node_fn: &BTreeMap<&str, usize>,
    node_item: &BTreeMap<&str, usize>,
    node_by_id: &BTreeMap<&str, &SemanticNode>,
) -> usize {
    // alias -> target node id, from resolved edges out of `use` nodes.
    let mut reexports: BTreeMap<String, &str> = BTreeMap::new();
    for edge in edges {
        let Some(source) = node_by_id.get(edge.source.as_str()) else { continue };
        if source.kind != "use" {
            continue;
        }
        let text = source.name.trim().trim_start_matches("pub ").trim_start_matches("use ").trim();
        let alias = match text.rsplit(" as ").next() {
            Some(tail) if tail != text => tail.trim().to_string(),
            _ => text.rsplit("::").next().unwrap_or(text).trim().trim_matches(['{', '}', ';']).to_string(),
        };
        if !alias.is_empty() {
            reexports.entry(alias).or_insert(edge.target.as_str());
        }
    }
    if reexports.is_empty() {
        return 0;
    }
    let _ = nodes;
    let mut landed = 0;
    for reference in refs {
        let Some(&fn_idx) = node_fn.get(reference.from.as_str()) else { continue };
        let segments: Vec<&str> = reference.reference.split("::").collect();
        let Some(target_id) = segments.iter().find_map(|seg| reexports.get(seg.trim())) else {
            continue;
        };
        let Some(target) = node_by_id.get(target_id) else { continue };
        landed += 1;
        model.fns[fn_idx].semantic_modules.insert(module_for_path(Path::new(&target.file), &target.file, &model.crate_roots));
        if let Some(&item_idx) = node_item.get(target_id) {
            model.fns[fn_idx].resolved.insert(item_idx);
        }
    }
    landed
}

/// Type name after the last `->` of a signature, e.g. `RunQueue` for
/// `pub fn make_queue() -> RunQueue`.
fn return_type_name(signature: &str) -> Option<String> {
    let tail = signature.rsplit("->").next()?.trim();
    let path = tail.split(['<', '(', '[', ' ', '&']).next()?;
    path.rsplit("::").next().filter(|name| !name.is_empty()).map(str::to_string)
}

/// Field accesses on `let x = callee(..)` bindings: the callee node's
/// signature names the returned type, which types the access.
fn augment_field_uses(model: &mut Model, nodes: &[SemanticNode]) {
    let mut returns: BTreeMap<String, String> = BTreeMap::new();
    for node in nodes {
        if let Some(sig) = &node.signature
            && let Some(ty) = return_type_name(sig)
        {
            returns.entry(node.name.clone()).or_insert(ty);
        }
    }
    if returns.is_empty() {
        return;
    }
    let mut by_module_name: BTreeMap<(Vec<String>, String), usize> = BTreeMap::new();
    let mut by_name: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, item) in model.items.iter().enumerate() {
        by_module_name.entry((item.module.clone(), item.name.clone())).or_insert(idx);
        by_name.entry(item.name.clone()).or_default().push(idx);
    }
    let known: BTreeSet<(usize, String, u32)> = model
        .field_uses
        .iter()
        .map(|u| (u.type_item, u.field.clone(), u.line))
        .collect();
    let mut extra = Vec::new();
    for func in &model.fns {
        if func.in_test {
            continue;
        }
        for (binding, field, line, write) in &func.field_accesses {
            if func.bindings.contains_key(binding) {
                continue; // already typed syntactically
            }
            let Some(callee) = func.call_bindings.get(binding) else { continue };
            let Some(type_name) = returns.get(callee) else { continue };
            let type_item = by_module_name
                .get(&(func.module.clone(), type_name.clone()))
                .copied()
                .or_else(|| match by_name.get(type_name).map(Vec::as_slice) {
                    Some([only]) => Some(*only),
                    _ => None,
                });
            let Some(type_item) = type_item else { continue };
            if known.contains(&(type_item, field.clone(), *line)) {
                continue;
            }
            extra.push(FieldUse {
                type_item,
                field: field.clone(),
                write: *write,
                module: func.module.clone(),
                file: func.file.clone(),
                line: *line,
            });
        }
    }
    model.field_uses.extend(extra);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deslop::model::{FnInfo, ItemInfo, Kind};

    fn item(name: &str, module: &[&str], file: &str, line: u32) -> ItemInfo {
        ItemInfo {
            name: name.into(),
            module: module.iter().map(|s| s.to_string()).collect(),
            kind: Kind::Fn,
            is_pub: true,
            file: file.into(),
            line,
            in_test: false,
        }
    }

    fn func(name: &str, module: &[&str], file: &str) -> FnInfo {
        FnInfo {
            name: name.into(),
            module: module.iter().map(|s| s.to_string()).collect(),
            file: file.into(),
            line: 1,
            end_line: 10,
            is_pub: true,
            in_test: false,
            in_trait_impl: false,
            param_count: 0,
            branches: 0,
            pass_through: None,
            body_hash: 0,
            body_tokens: 0,
            semantic_modules: BTreeSet::new(),
            bindings: BTreeMap::new(),
            call_bindings: BTreeMap::new(),
            field_accesses: Vec::new(),
            owner_type: None,
            owner_item: None,
            resolved: BTreeSet::new(),
            sig_type_refs: BTreeSet::new(),
        }
    }

    fn node(id: &str, name: &str, file: &str) -> SemanticNode {
        SemanticNode { id: id.into(), kind: "function".into(), name: name.into(), file: file.into(), line: 1, signature: None }
    }

    #[test]
    fn semantic_edge_disambiguates_same_named_items() {
        // Two `helper` items: syntactic unique-name resolution must refuse
        // both, but the semantic edge picks `a`'s.
        let mut model = Model::default();
        model.items.push(item("helper", &["crate", "a"], "src/a.rs", 1));
        model.items.push(item("helper", &["crate", "b"], "src/b.rs", 1));
        model.fns.push(func("gather", &["crate", "hub"], "src/hub.rs"));
        let nodes = vec![
            node("n_hub", "gather", "src/hub.rs"),
            node("n_a", "helper", "src/a.rs"),
            node("n_b", "helper", "src/b.rs"),
        ];
        let edges = vec![SemanticEdge { source: "n_hub".into(), target: "n_a".into() }];
        let landed = augment(&mut model, &nodes, &edges, &[]);
        assert_eq!(landed, 1);
        assert!(model.fns[0].resolved.contains(&0), "{:?}", model.fns[0].resolved);
        assert!(
            model.fns[0].semantic_modules.contains(&vec!["crate".to_string(), "a".to_string()]),
            "{:?}",
            model.fns[0].semantic_modules
        );
    }

    #[test]
    fn unresolved_call_through_reexport_attributes_to_target_module() {
        let mut model = Model::default();
        let mut engine = item("Engine", &["crate", "inner"], "src/inner.rs", 1);
        engine.kind = Kind::Struct;
        model.items.push(engine);
        model.fns.push(func("gather", &["crate", "hub"], "src/hub.rs"));
        let mut use_node = node("n_use", "pub use inner::Engine", "src/lib.rs");
        use_node.kind = "use".into();
        let nodes = vec![
            node("n_hub", "gather", "src/hub.rs"),
            node("n_engine", "Engine", "src/inner.rs"),
            use_node,
        ];
        let edges = vec![SemanticEdge { source: "n_use".into(), target: "n_engine".into() }];
        let refs = vec![SemanticRef { from: "n_hub".into(), reference: "crate::Engine::run".into() }];
        augment(&mut model, &nodes, &edges, &refs);
        assert!(
            model.fns[0].semantic_modules.contains(&vec!["crate".to_string(), "inner".to_string()]),
            "{:?}",
            model.fns[0].semantic_modules
        );
        assert!(model.fns[0].resolved.contains(&0), "{:?}", model.fns[0].resolved);
    }

    #[test]
    fn return_type_signature_types_call_bindings() {
        let mut model = Model::default();
        let mut queue = item("RunQueue", &["crate", "queue"], "src/queue.rs", 1);
        queue.kind = Kind::Struct;
        model.items.push(queue);
        let mut func = func("admit", &["crate", "policy"], "src/policy.rs");
        func.call_bindings.insert("q".into(), "make_queue".into());
        func.field_accesses.push(("q".into(), "items".into(), 3, true));
        model.fns.push(func);
        let mut maker = node("n_make", "make_queue", "src/queue.rs");
        maker.signature = Some("pub fn make_queue() -> RunQueue".into());
        augment(&mut model, &[maker], &[], &[]);
        assert_eq!(model.field_uses.len(), 1, "{:?}", model.field_uses);
        assert_eq!(model.field_uses[0].type_item, 0);
        assert!(model.field_uses[0].write);
    }
}


#[cfg(test)]
mod stale_tests {
    use super::is_stale;

    #[test]
    fn staleness_window() {
        assert!(!is_stale(0, 1_000), "never-built is not stale");
        assert!(!is_stale(100, 100));
        assert!(!is_stale(100, 102), "within write-then-index tolerance");
        assert!(is_stale(100, 103));
    }
}
