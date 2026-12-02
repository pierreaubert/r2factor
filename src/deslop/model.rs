//! A small syn-based model of a Rust workspace for the deslop lints:
//! modules (from file layout plus inline `mod` blocks), named items, data
//! types with their fields, and functions with the names, paths, typed
//! bindings, field accesses their bodies contain.
//!
//! Name resolution is deliberately conservative: `use` imports first, then
//! a same-module definition, then a globally unique name. Unresolved names
//! are dropped rather than guessed, so the lints under-report instead of
//! inventing edges.

use anyhow::{Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};

/// Item kinds the lints distinguish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Fn,
    Struct,
    Enum,
    Union,
    Trait,
    TypeAlias,
    Const,
    Static,
}

#[derive(Debug, Clone)]
pub struct ItemInfo {
    pub name: String,
    pub module: Vec<String>,
    pub kind: Kind,
    /// Unrestricted `pub` (not `pub(crate)`/`pub(super)`/`pub(in ..)`).
    pub is_pub: bool,
    pub file: String,
    pub line: u32,
    pub in_test: bool,
}

#[derive(Debug, Clone)]
pub struct FieldInfo {
    pub name: String,
    pub type_refs: BTreeSet<String>,
}

#[derive(Debug, Clone)]
pub struct TypeInfo {
    /// Index into `Model::items`.
    pub item: usize,
    pub name: String,
    pub module: Vec<String>,
    pub fields: Vec<FieldInfo>,
    /// Type names mentioned by the definition itself (fields, alias target,
    /// trait signatures), unresolved.
    pub type_refs: BTreeSet<String>,
}

/// A field access whose receiver type was inferred, resolved to a type item.
#[derive(Debug, Clone)]
pub struct FieldUse {
    pub type_item: usize,
    pub field: String,
    /// Assignment target, `&mut` borrow, or a commonly mutating method
    /// (`push`, `insert`, ...) called on the field.
    pub write: bool,
    pub module: Vec<String>,
    pub file: String,
    pub line: u32,
}

/// A body that is a single forwarded call, resolved after collection.
#[derive(Debug, Clone)]
pub struct PassThrough {
    /// Display form of the callee, e.g. `crate::inner::process`.
    pub callee: String,
}

#[derive(Debug, Clone)]
pub struct FnInfo {
    pub name: String,
    pub module: Vec<String>,
    pub file: String,
    pub line: u32,
    pub end_line: u32,
    /// Unrestricted `pub` (not `pub(crate)`/`pub(super)`/`pub(in ..)`).
    pub is_pub: bool,
    pub in_test: bool,
    pub in_trait_impl: bool,
    pub param_count: usize,
    pub branches: usize,
    /// Set when the body only forwards its arguments, unchanged and in
    /// order, to a same-named callable in another module.
    pub pass_through: Option<PassThrough>,
    /// `impl` self-type name for methods, resolved after collection.
    pub owner_type: Option<String>,
    pub owner_item: Option<usize>,
    /// Modules a tokensave index attributes to this function's outgoing
    /// semantic edges, when one was available.
    pub semantic_modules: BTreeSet<Vec<String>>,
    /// Binding -> inferred type name, retained for semantic augmentation.
    pub bindings: BTreeMap<String, String>,
    /// Binding -> callee function name for `let x = callee(..)` bindings
    /// whose type could not be inferred syntactically.
    pub call_bindings: BTreeMap<String, String>,
    /// (binding, field, line, write) accesses, retained for semantic
    /// augmentation.
    pub field_accesses: Vec<(String, String, u32, bool)>,
    /// Token-normalized body fingerprint (locals renamed by first-use
    /// order, literals erased) and its token count, for repetition.
    pub body_hash: u64,
    pub body_tokens: usize,
    /// Items this function references, resolved after collection.
    pub resolved: BTreeSet<usize>,
    /// Type names in its signature, resolved like body references.
    pub sig_type_refs: BTreeSet<String>,
}

#[derive(Debug, Clone)]
pub struct FileInfo {
    /// Path relative to the checked root, with `/` separators.
    pub rel: String,
    pub lines: usize,
    /// Modification time (unix seconds, 0 when unavailable).
    pub mtime_secs: u64,
    /// An r2factor-generated facade (marked `r2factor:facade`): a
    /// mechanical index of declarations, not authored code.
    pub facade: bool,
}

/// A Cargo package whose modules are rooted at its crate name.
#[derive(Debug, Clone)]
pub struct CrateRoot {
    /// Normalized crate name (`sotf-capture` becomes `sotf_capture`).
    pub name: String,
    pub package_dir: PathBuf,
    pub lib_file: PathBuf,
}

#[derive(Debug, Default)]
pub struct Model {
    /// Canonical directory file paths are relative to.
    pub base: PathBuf,
    pub crate_roots: Vec<CrateRoot>,
    pub files: Vec<FileInfo>,
    pub items: Vec<ItemInfo>,
    pub types: Vec<TypeInfo>,
    pub fns: Vec<FnInfo>,
    pub field_uses: Vec<FieldUse>,
    pub modules: BTreeSet<Vec<String>>,
    /// Whether each module was declared `pub`; missing entries (roots,
    /// layout-inferred modules without a scanned declaration) count as
    /// public so checks rooted below `src/` still see an interface.
    pub module_pub: BTreeMap<Vec<String>, bool>,
}

pub fn module_display(module: &[String]) -> String {
    module.join("::")
}

/// Build the model for `root`, which may be a directory or a single file.
pub fn build(root: &Path) -> Result<Model> {
    let (base, paths) = if root.is_file() {
        let parent = root.parent().map(Path::to_path_buf).unwrap_or_default();
        (parent, vec![root.to_path_buf()])
    } else {
        (root.to_path_buf(), collect_rust_files(root)?)
    };
    let base = base.canonicalize().unwrap_or(base);
    let crate_roots = discover_crate_roots(&base);
    let mut collector = Collector {
        crate_names: crate_roots.iter().map(|r| r.name.clone()).collect(),
        ..Collector::default()
    };
    collector.model.crate_roots = crate_roots.clone();
    for path in paths {
        let abs = path.canonicalize().unwrap_or_else(|_| path.clone());
        let rel_path = abs.strip_prefix(&base).unwrap_or(&abs).to_path_buf();
        let rel = rel_path.to_string_lossy().replace('\\', "/");
        let source =
            std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let module = module_for_path(&abs, &rel, &crate_roots);
        collector.model.modules.insert(module.clone());
        let mtime_secs = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|dur| dur.as_secs())
            .unwrap_or(0);
        collector.model.files.push(FileInfo {
            rel: rel.clone(),
            lines: source.lines().count(),
            mtime_secs,
            facade: source.lines().take(5).any(|line| line.contains("r2factor:facade")),
        });
        // Files that fail to parse still count for the layout lints.
        if let Ok(file) = syn::parse_file(&source) {
            collector.walk_items(&file.items, &module, &rel, is_test_path(&rel));
        }
    }
    collector.model.base = base;
    collector.resolve();
    Ok(collector.model)
}

fn is_test_path(rel: &str) -> bool {
    rel.starts_with("tests/")
        || rel.contains("/tests/")
        || rel.rsplit('/').next() == Some("tests.rs")
}

fn collect_rust_files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                let skip = path.file_name().and_then(|s| s.to_str()).is_some_and(|name| {
                    matches!(name, "target" | ".git" | ".tokensave" | "node_modules" | ".idea" | ".vscode")
                });
                if !skip {
                    stack.push(path);
                }
            } else if ft.is_file() && path.extension().and_then(|s| s.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// The module a file defines, from its path relative to the checked root.
#[cfg(test)]
pub(crate) fn module_for_file(rel: &str) -> Vec<String> {
    module_from_parts(rel.split('/').collect(), "crate")
}

/// The module a file defines, using discovered Cargo crate roots when one
/// contains it (root segment is the crate name, so `demo::engine` paths
/// resolve), and the layout heuristic otherwise.
pub fn module_for_path(abs: &Path, rel_fallback: &str, roots: &[CrateRoot]) -> Vec<String> {
    let root = roots
        .iter()
        .filter(|root| abs.starts_with(&root.package_dir))
        .max_by_key(|root| root.package_dir.components().count());
    match root {
        Some(root) if abs == root.lib_file => vec![root.name.clone()],
        Some(root) => {
            let pkg_rel = abs.strip_prefix(&root.package_dir).unwrap_or(abs);
            let parts: Vec<String> = pkg_rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            // A custom lib root (`src/custom.rs`) declares its siblings
            // from `src/custom/` as top-level modules, not `custom::` ones.
            let lib_rel = root.lib_file.strip_prefix(&root.package_dir).unwrap_or(&root.lib_file);
            let lib_stem = lib_rel.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
            if lib_stem != "lib"
                && lib_stem != "main"
                && !lib_stem.is_empty()
                && parts.len() > 2
                && parts[parts.len() - 2] == lib_stem
            {
                let mut trimmed: Vec<&str> = parts[..parts.len() - 2].to_vec();
                trimmed.push(parts[parts.len() - 1]);
                return module_from_parts(trimmed, &root.name);
            }
            module_from_parts(parts, &root.name)
        }
        None => {
            // Anchor at the last `src` component when given an absolute
            // path outside every discovered package.
            let parts: Vec<&str> = rel_fallback.split('/').collect();
            match parts.iter().rposition(|part| *part == "src") {
                Some(at) if rel_fallback.starts_with('/') => {
                    module_from_parts(parts[at..].to_vec(), "crate")
                }
                _ => module_from_parts(parts, "crate"),
            }
        }
    }
}

/// Cargo packages under `base`, or the enclosing package when `base` is
/// inside one. Manifest parsing is deliberately line-based and minimal:
/// package/lib `name` and lib `path` are all module derivation needs.
fn discover_crate_roots(base: &Path) -> Vec<CrateRoot> {
    let mut manifests: Vec<PathBuf> = Vec::new();
    let mut stack = vec![base.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                let skip = path.file_name().and_then(|s| s.to_str()).is_some_and(|name| {
                    matches!(name, "target" | ".git" | ".tokensave" | "node_modules")
                });
                if !skip {
                    stack.push(path);
                }
            } else if ft.is_file() && path.file_name().is_some_and(|n| n == "Cargo.toml") {
                manifests.push(path);
            }
        }
    }
    if manifests.is_empty() {
        let mut dir = base.parent().map(Path::to_path_buf);
        for _ in 0..8 {
            let Some(parent) = dir else { break };
            let candidate = parent.join("Cargo.toml");
            if candidate.is_file() {
                manifests.push(candidate);
                break;
            }
            dir = parent.parent().map(Path::to_path_buf);
        }
    }
    manifests.sort();
    manifests.iter().filter_map(|manifest| parse_crate_root(manifest)).collect()
}

fn parse_crate_root(manifest: &Path) -> Option<CrateRoot> {
    let text = std::fs::read_to_string(manifest).ok()?;
    let package_dir = manifest.parent()?.to_path_buf();
    let mut section = "";
    let mut package_name: Option<String> = None;
    let mut lib_name: Option<String> = None;
    let mut lib_path: Option<String> = None;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.starts_with('[') {
            section = line;
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let Some(value) = value.trim().strip_prefix('"').and_then(|v| v.strip_suffix('"')) else {
            continue;
        };
        match (section, key.trim()) {
            ("[package]", "name") => package_name = Some(value.to_string()),
            ("[lib]", "name") => lib_name = Some(value.to_string()),
            ("[lib]", "path") => lib_path = Some(value.to_string()),
            _ => {}
        }
    }
    let name = lib_name
        .or(package_name)?
        .replace('-', "_");
    let lib_file = package_dir.join(lib_path.as_deref().unwrap_or("src/lib.rs"));
    Some(CrateRoot {
        name,
        package_dir,
        lib_file: lib_file.canonicalize().unwrap_or(lib_file),
    })
}

fn module_from_parts(parts: Vec<&str>, root_name: &str) -> Vec<String> {
    let stem = |part: &str| part.strip_suffix(".rs").unwrap_or(part).replace('-', "_");
    let tail = |rest: &[&str]| -> Vec<String> {
        let mut out: Vec<String> = rest[..rest.len().saturating_sub(1)]
            .iter()
            .map(|dir| dir.replace('-', "_"))
            .collect();
        if let Some(last) = rest.last() {
            let name = stem(last);
            if name != "mod" && name != "lib" && name != "main" {
                out.push(name);
            }
        }
        out
    };
    match parts.as_slice() {
        ["src", "bin", file] => vec![stem(file)],
        ["src", "bin", name, rest @ ..] => {
            let mut module = vec![stem(name)];
            module.extend(tail(rest));
            module
        }
        ["examples" | "benches" | "tests", file] => vec![stem(file)],
        ["examples" | "benches" | "tests", name, rest @ ..] => {
            let mut module = vec![stem(name)];
            module.extend(tail(rest));
            module
        }
        ["src", rest @ ..] => {
            let mut module = vec![root_name.to_string()];
            module.extend(tail(rest));
            module
        }
        rest => {
            let mut module = vec![root_name.to_string()];
            module.extend(tail(rest));
            module
        }
    }
}

fn is_unrestricted_pub(vis: &syn::Visibility) -> bool {
    matches!(vis, syn::Visibility::Public(_))
}


fn is_cfg_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg") && {
            let mut hit = false;
            let _ = attr.parse_nested_meta(|meta| {
                hit |= meta.path.is_ident("test");
                Ok(())
            });
            hit
        }
    })
}

/// Last path segment of a type, e.g. `Queue` for `&mut crate::q::Queue`.
fn type_name(ty: &syn::Type) -> Option<String> {
    match ty {
        syn::Type::Path(path) => path.path.segments.last().map(|seg| seg.ident.to_string()),
        syn::Type::Reference(reference) => type_name(&reference.elem),
        syn::Type::Group(group) => type_name(&group.elem),
        syn::Type::Paren(paren) => type_name(&paren.elem),
        _ => None,
    }
}

/// Unresolved collection state for one function, resolved in `resolve`.
enum RawPassThrough {
    Call { segments: Vec<String> },
    Method { receiver_binding: String, method: String },
}

#[derive(Default)]
struct RawFn {
    names: BTreeSet<String>,
    paths: Vec<Vec<String>>,
    bindings: BTreeMap<String, String>,
    field_accesses: Vec<(String, String, u32, bool)>,
    call_bindings: BTreeMap<String, String>,
    /// Names bound inside the function (parameters, `let`s, patterns).
    /// A same-spelled global item is shadowed, never a reference.
    local_names: BTreeSet<String>,
    /// Typed-parameter names in order (receiver excluded); `None` entry for
    /// a non-identifier pattern, which disables pass-through detection.
    params: Vec<Option<String>>,
    has_receiver: bool,
    branches: usize,
    pass_through: Option<RawPassThrough>,
    body_hash: u64,
    body_tokens: usize,
}

/// Per module: imported binding -> (module, item name); `None` means an
/// external crate the lints do not model.
type ImportMap = BTreeMap<Vec<String>, BTreeMap<String, Option<(Vec<String>, String)>>>;

#[derive(Default)]
struct Collector {
    crate_names: BTreeSet<String>,
    model: Model,
    imports: ImportMap,
    globs: BTreeMap<Vec<String>, Vec<Vec<String>>>,
    raw_fns: Vec<RawFn>,
}

/// Where a function was found: everything about it except its signature
/// and body.
struct FnSite<'a> {
    in_trait_impl: bool,
    module: &'a [String],
    file: &'a str,
    line: u32,
    end_line: u32,
    is_pub: bool,
    in_test: bool,
}

impl Collector {
    #[allow(clippy::too_many_arguments)]
    fn add_item(
        &mut self,
        name: String,
        module: &[String],
        kind: Kind,
        is_pub: bool,
        file: &str,
        line: u32,
        in_test: bool,
    ) -> usize {
        let id = self.model.items.len();
        self.model.items.push(ItemInfo {
            name,
            module: module.to_vec(),
            kind,
            is_pub,
            file: file.to_string(),
            line,
            in_test,
        });
        id
    }

    fn walk_items(&mut self, items: &[syn::Item], module: &[String], file: &str, in_test: bool) {
        for item in items {
            let line = item.span().start().line as u32;
            match item {
                syn::Item::Fn(item_fn) => {
                    let in_test = in_test
                        || item_fn.attrs.iter().any(|attr| attr.path().is_ident("test"));
                    self.add_item(item_fn.sig.ident.to_string(), module, Kind::Fn, is_unrestricted_pub(&item_fn.vis), file, line, in_test);
                    self.collect_fn(&item_fn.sig, Some(&item_fn.block), None, FnSite { in_trait_impl: false, module, file, line, end_line: item_fn.span().end().line as u32, is_pub: is_unrestricted_pub(&item_fn.vis), in_test });
                }
                syn::Item::Struct(item_struct) => {
                    let id = self.add_item(item_struct.ident.to_string(), module, Kind::Struct, is_unrestricted_pub(&item_struct.vis), file, line, in_test);
                    let fields = named_fields(&item_struct.fields);
                    let type_refs = fields.iter().flat_map(|f| f.type_refs.iter().cloned()).collect();
                    self.model.types.push(TypeInfo { item: id, name: item_struct.ident.to_string(), module: module.to_vec(), fields, type_refs });
                }
                syn::Item::Enum(item_enum) => {
                    let id = self.add_item(item_enum.ident.to_string(), module, Kind::Enum, is_unrestricted_pub(&item_enum.vis), file, line, in_test);
                    let mut type_refs = BTreeSet::new();
                    for variant in &item_enum.variants {
                        for field in variant.fields.iter() {
                            type_refs.extend(type_refs_of(&field.ty));
                        }
                    }
                    self.model.types.push(TypeInfo { item: id, name: item_enum.ident.to_string(), module: module.to_vec(), fields: Vec::new(), type_refs });
                }
                syn::Item::Union(item_union) => {
                    let id = self.add_item(item_union.ident.to_string(), module, Kind::Union, is_unrestricted_pub(&item_union.vis), file, line, in_test);
                    let fields: Vec<FieldInfo> = item_union.fields.named.iter().map(|f| FieldInfo { name: f.ident.as_ref().map(|i| i.to_string()).unwrap_or_default(), type_refs: type_refs_of(&f.ty) }).collect();
                    let type_refs = fields.iter().flat_map(|f| f.type_refs.iter().cloned()).collect();
                    self.model.types.push(TypeInfo { item: id, name: item_union.ident.to_string(), module: module.to_vec(), fields, type_refs });
                }
                syn::Item::Trait(item_trait) => {
                    let id = self.add_item(item_trait.ident.to_string(), module, Kind::Trait, is_unrestricted_pub(&item_trait.vis), file, line, in_test);
                    let mut type_refs = BTreeSet::new();
                    for member in &item_trait.items {
                        if let syn::TraitItem::Fn(method) = member {
                            type_refs.extend(sig_type_refs(&method.sig));
                        }
                    }
                    self.model.types.push(TypeInfo { item: id, name: item_trait.ident.to_string(), module: module.to_vec(), fields: Vec::new(), type_refs });
                }
                syn::Item::Type(item_type) => {
                    let id = self.add_item(item_type.ident.to_string(), module, Kind::TypeAlias, is_unrestricted_pub(&item_type.vis), file, line, in_test);
                    self.model.types.push(TypeInfo { item: id, name: item_type.ident.to_string(), module: module.to_vec(), fields: Vec::new(), type_refs: type_refs_of(&item_type.ty) });
                }
                syn::Item::Const(item_const) => {
                    self.add_item(item_const.ident.to_string(), module, Kind::Const, is_unrestricted_pub(&item_const.vis), file, line, in_test);
                }
                syn::Item::Static(item_static) => {
                    self.add_item(item_static.ident.to_string(), module, Kind::Static, is_unrestricted_pub(&item_static.vis), file, line, in_test);
                }
                syn::Item::Impl(item_impl) => {
                    let owner = type_name(&item_impl.self_ty);
                    for member in &item_impl.items {
                        if let syn::ImplItem::Fn(method) = member {
                            let method_line = method.span().start().line as u32;
                            self.collect_fn(&method.sig, Some(&method.block), owner.clone(), FnSite { in_trait_impl: item_impl.trait_.is_some(), module, file, line: method_line, end_line: method.span().end().line as u32, is_pub: is_unrestricted_pub(&method.vis), in_test });
                        }
                    }
                }
                syn::Item::Mod(item_mod) => {
                    let mut child = module.to_vec();
                    child.push(item_mod.ident.to_string());
                    self.model.modules.insert(child.clone());
                    self.model
                        .module_pub
                        .entry(child.clone())
                        .and_modify(|pub_declared| *pub_declared |= is_unrestricted_pub(&item_mod.vis))
                        .or_insert_with(|| is_unrestricted_pub(&item_mod.vis));
                    if let Some((_, inner)) = &item_mod.content {
                        let child_test = in_test || is_cfg_test(&item_mod.attrs);
                        self.walk_items(inner, &child, file, child_test);
                    }
                }
                syn::Item::Use(item_use) => {
                    self.collect_use(&item_use.tree, Vec::new(), module);
                }
                syn::Item::ExternCrate(_)
                | syn::Item::ForeignMod(_)
                | syn::Item::Macro(_)
                | syn::Item::TraitAlias(_)
                | syn::Item::Verbatim(_) => {}
                other => panic!("unhandled syn::Item variant: {other:?}"),
            }
        }
    }

    fn collect_fn(
        &mut self,
        sig: &syn::Signature,
        block: Option<&syn::Block>,
        owner_type: Option<String>,
        site: FnSite<'_>,
    ) {
        let FnSite {
            in_trait_impl,
            module,
            file,
            line,
            end_line,
            is_pub,
            in_test,
        } = site;
        let raw = scan_fn(sig, block, owner_type.as_deref());
        let param_count = raw.params.len();
        let branches = raw.branches;
        let body_hash = raw.body_hash;
        let body_tokens = raw.body_tokens;
        let bindings = raw.bindings.clone();
        let call_bindings = raw.call_bindings.clone();
        let field_accesses = raw.field_accesses.clone();
        self.raw_fns.push(raw);
        self.model.fns.push(FnInfo {
            name: sig.ident.to_string(),
            module: module.to_vec(),
            file: file.to_string(),
            line,
            end_line,
            is_pub,
            in_test,
            in_trait_impl,
            param_count,
            branches,
            pass_through: None,
            body_hash,
            body_tokens,
            semantic_modules: BTreeSet::new(),
            bindings,
            call_bindings,
            field_accesses,
            owner_type,
            owner_item: None,
            resolved: BTreeSet::new(),
            sig_type_refs: sig_type_refs(sig),
        });
    }

    fn collect_use(&mut self, tree: &syn::UseTree, prefix: Vec<String>, module: &[String]) {
        match tree {
            syn::UseTree::Path(path) => {
                let mut next = prefix;
                next.push(path.ident.to_string());
                self.collect_use(&path.tree, next, module);
            }
            syn::UseTree::Name(name) => {
                let binding = if name.ident == "self" {
                    prefix.last().cloned().unwrap_or_default()
                } else {
                    name.ident.to_string()
                };
                let target = resolve_use_prefix(&prefix, module, &self.crate_names).map(|m| (m, binding.clone()));
                if name.ident == "self" {
                    // `use a::b::{self}`: binding is the module itself; keep
                    // it as a glob-like lookup root instead of an item.
                    if let Some(m) = resolve_use_prefix(&prefix, module, &self.crate_names) {
                        self.globs.entry(module.to_vec()).or_default().push(m);
                    }
                } else {
                    self.imports.entry(module.to_vec()).or_default().insert(binding, target);
                }
            }
            syn::UseTree::Rename(rename) => {
                let target = resolve_use_prefix(&prefix, module, &self.crate_names)
                    .map(|m| (m, rename.ident.to_string()));
                self.imports
                    .entry(module.to_vec())
                    .or_default()
                    .insert(rename.rename.to_string(), target);
            }
            syn::UseTree::Group(group) => {
                for inner in &group.items {
                    self.collect_use(inner, prefix.clone(), module);
                }
            }
            syn::UseTree::Glob(_) => {
                if let Some(m) = resolve_use_prefix(&prefix, module, &self.crate_names) {
                    self.globs.entry(module.to_vec()).or_default().push(m);
                }
            }
        }
    }
}



/// Resolve a `use` path prefix (everything before the final binding) to an
/// absolute module, or `None` for an external crate path.
fn resolve_use_prefix(prefix: &[String], module: &[String], crate_names: &BTreeSet<String>) -> Option<Vec<String>> {
    match prefix.first().map(String::as_str) {
        Some("crate") => {
            let root = module.first().cloned().unwrap_or_else(|| "crate".to_string());
            let mut out = vec![root];
            out.extend(prefix[1..].iter().cloned());
            Some(out)
        }
        Some("super") => {
            let mut ups = 0;
            while prefix.get(ups).map(String::as_str) == Some("super") {
                ups += 1;
            }
            if module.len() <= ups {
                return None;
            }
            let mut out: Vec<String> = module[..module.len() - ups].to_vec();
            out.extend(prefix[ups..].iter().cloned());
            Some(out)
        }
        Some("self") => {
            let mut out = module.to_vec();
            out.extend(prefix[1..].iter().cloned());
            Some(out)
        }
        Some(first) if module.first().map(String::as_str) == Some(first) || crate_names.contains(first) => {
            Some(prefix.to_vec())
        }
        Some(_) => None,
        None => Some(module.to_vec()),
    }
}

fn named_fields(fields: &syn::Fields) -> Vec<FieldInfo> {
    match fields {
        syn::Fields::Named(named) => named
            .named
            .iter()
            .map(|field| FieldInfo {
                name: field.ident.as_ref().map(|i| i.to_string()).unwrap_or_default(),
                type_refs: type_refs_of(&field.ty),
            })
            .collect(),
        syn::Fields::Unnamed(_) | syn::Fields::Unit => Vec::new(),
    }
}

fn type_refs_of(ty: &syn::Type) -> BTreeSet<String> {
    let mut collector = TypeRefs { found: BTreeSet::new() };
    collector.visit_type(ty);
    collector.found
}

fn sig_type_refs(sig: &syn::Signature) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for input in &sig.inputs {
        if let syn::FnArg::Typed(typed) = input {
            out.extend(type_refs_of(&typed.ty));
        }
    }
    if let syn::ReturnType::Type(_, ty) = &sig.output {
        out.extend(type_refs_of(ty));
    }
    out
}

struct TypeRefs {
    found: BTreeSet<String>,
}

impl<'ast> Visit<'ast> for TypeRefs {
    fn visit_path(&mut self, path: &'ast syn::Path) {
        if let Some(last) = path.segments.last() {
            self.found.insert(last.ident.to_string());
        }
        visit::visit_path(self, path);
    }
}

/// Scan one function: parameter/`let` binding types, referenced names
/// and paths, field accesses, branch count, and pass-through shape.
fn scan_fn(sig: &syn::Signature, block: Option<&syn::Block>, owner_type: Option<&str>) -> RawFn {
    let mut raw = RawFn::default();
    if let Some(owner) = owner_type {
        raw.bindings.insert("self".to_string(), owner.to_string());
    }
    for input in &sig.inputs {
        match input {
            syn::FnArg::Receiver(_) => raw.has_receiver = true,
            syn::FnArg::Typed(typed) => {
                let name = match &*typed.pat {
                    syn::Pat::Ident(pat) => Some(pat.ident.to_string()),
                    syn::Pat::Type(typed_pat) => match &*typed_pat.pat {
                        syn::Pat::Ident(pat) => Some(pat.ident.to_string()),
                        _ => None,
                    },
                    _ => None,
                };
                if let (Some(binding), Some(ty)) = (&name, type_name(&typed.ty)) {
                    raw.bindings.insert(binding.clone(), ty);
                }
                if let Some(binding) = &name {
                    raw.local_names.insert(binding.clone());
                }
                raw.params.push(name);
            }
        }
    }
    if let Some(block) = block {
        raw.pass_through = detect_pass_through(sig, block, &raw);
        let mut scanner = FnScanner { raw: &mut raw, write_depth: 0 };
        scanner.visit_block(block);
        let (hash, tokens) = body_fingerprint(block, &scanner.raw.local_names);
        scanner.raw.body_hash = hash;
        scanner.raw.body_tokens = tokens;
    }
    raw
}

/// Hash of a function body with local identifiers replaced by first-use
/// indices and literals erased, so copies that only rename locals or
/// change constants collide. Returns (hash, token count).
fn body_fingerprint(block: &syn::Block, locals: &BTreeSet<String>) -> (u64, usize) {
    use proc_macro2::TokenTree;
    use quote::ToTokens;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::Hasher;
    let mut hasher = DefaultHasher::new();
    let mut count = 0usize;
    let mut rename: BTreeMap<String, usize> = BTreeMap::new();
    fn walk(
        stream: proc_macro2::TokenStream,
        locals: &BTreeSet<String>,
        rename: &mut BTreeMap<String, usize>,
        hasher: &mut std::collections::hash_map::DefaultHasher,
        count: &mut usize,
    ) {
        use std::hash::Hash;
        for tree in stream {
            *count += 1;
            match tree {
                TokenTree::Ident(ident) => {
                    let name = ident.to_string();
                    if locals.contains(&name) {
                        let next = rename.len();
                        let index = *rename.entry(name).or_insert(next);
                        ("var", index).hash(hasher);
                    } else {
                        ("ident", name).hash(hasher);
                    }
                }
                TokenTree::Punct(punct) => {
                    ("punct", punct.as_char(), punct.spacing() as u8).hash(hasher);
                }
                TokenTree::Literal(_) => {
                    "lit".hash(hasher);
                }
                TokenTree::Group(group) => {
                    ("group", format!("{:?}", group.delimiter())).hash(hasher);
                    walk(group.stream(), locals, rename, hasher, count);
                }
            }
        }
    }
    walk(block.to_token_stream(), locals, &mut rename, &mut hasher, &mut count);
    (hasher.finish(), count)
}

/// Constructor/conversion names whose forwarding is idiomatic delegation to
/// an inner type rather than a redundant layer.
const FORWARDING_EXEMPT: &[&str] = &["new", "default", "from", "into", "try_from", "try_into", "clone"];

/// The forwarded callee when `block` is a single call passing every
/// parameter unchanged, in order, to a same-named callable.
fn detect_pass_through(sig: &syn::Signature, block: &syn::Block, raw: &RawFn) -> Option<RawPassThrough> {
    let fn_name = sig.ident.to_string();
    if FORWARDING_EXEMPT.contains(&fn_name.as_str()) {
        return None;
    }
    let params: Vec<String> = raw.params.iter().cloned().collect::<Option<Vec<_>>>()?;
    let [only] = block.stmts.as_slice() else { return None };
    let syn::Stmt::Expr(expr, _) = only else { return None };
    let expr = unwrap_forwarding(expr);
    match expr {
        syn::Expr::Call(call) => {
            let syn::Expr::Path(func) = &*call.func else { return None };
            let segments: Vec<String> =
                func.path.segments.iter().map(|s| s.ident.to_string()).collect();
            if segments.last().map(String::as_str) != Some(fn_name.as_str()) {
                return None;
            }
            if raw.has_receiver {
                // `self` must be among the forwarded arguments.
                let mut expected = vec!["self".to_string()];
                expected.extend(params);
                forwards_exactly(&call.args, &expected).then_some(RawPassThrough::Call { segments })
            } else {
                forwards_exactly(&call.args, &params).then_some(RawPassThrough::Call { segments })
            }
        }
        syn::Expr::MethodCall(call) => {
            if call.method != fn_name {
                return None;
            }
            // Only a plain parameter receiver counts: `self.field.m()`
            // delegates to an owned part (encapsulation), and `self.m()` /
            // a local variable receiver is ordinary use.
            let syn::Expr::Path(receiver) = &*call.receiver else { return None };
            if receiver.path.segments.len() != 1 {
                return None;
            }
            let binding = receiver.path.segments[0].ident.to_string();
            if binding == "self" || !params.contains(&binding) {
                return None;
            }
            let rest: Vec<String> = params.into_iter().filter(|p| *p != binding).collect();
            forwards_exactly(&call.args, &rest).then_some(RawPassThrough::Method {
                receiver_binding: binding,
                method: fn_name,
            })
        }
        _ => None,
    }
}

fn unwrap_forwarding(mut expr: &syn::Expr) -> &syn::Expr {
    loop {
        expr = match expr {
            syn::Expr::Try(inner) => &inner.expr,
            syn::Expr::Await(inner) => &inner.base,
            syn::Expr::Paren(inner) => &inner.expr,
            syn::Expr::Group(inner) => &inner.expr,
            syn::Expr::Return(inner) => match &inner.expr {
                Some(inner) => inner,
                None => return expr,
            },
            other => return other,
        };
    }
}

/// Whether every argument is exactly the expected binding, allowing a
/// single `&`/`&mut`/`*` adaptation (`q` forwarded as `&mut q`).
fn forwards_exactly(
    args: &syn::punctuated::Punctuated<syn::Expr, syn::token::Comma>,
    expected: &[String],
) -> bool {
    args.len() == expected.len()
        && args.iter().zip(expected).all(|(arg, want)| arg_binding(arg).as_deref() == Some(want.as_str()))
}

fn arg_binding(expr: &syn::Expr) -> Option<String> {
    match expr {
        syn::Expr::Path(path) if path.path.segments.len() == 1 => {
            Some(path.path.segments[0].ident.to_string())
        }
        syn::Expr::Reference(reference) => arg_binding(&reference.expr),
        syn::Expr::Unary(unary) if matches!(unary.op, syn::UnOp::Deref(_)) => arg_binding(&unary.expr),
        _ => None,
    }
}

struct FnScanner<'a> {
    raw: &'a mut RawFn,
    write_depth: usize,
}

impl<'ast> Visit<'ast> for FnScanner<'_> {
    // No blanket `visit_ident`: method names, field names, and pattern
    // bindings are identifiers too, and resolving them against global item
    // names invents phantom references (a `.check()` method call is not a
    // use of a free `check` function elsewhere). References are recorded
    // only in path positions, plus macro tokens (filtered by locals).
    fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
        self.raw.local_names.insert(pat.ident.to_string());
        visit::visit_pat_ident(self, pat);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        let segments: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        if segments.len() > 1 {
            self.raw.paths.push(segments);
        } else if let Some(only) = segments.first() {
            self.raw.names.insert(only.clone());
        }
        visit::visit_path(self, path);
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        let binding = match &local.pat {
            syn::Pat::Ident(pat) => Some(pat.ident.to_string()),
            syn::Pat::Type(typed) => match &*typed.pat {
                syn::Pat::Ident(pat) => {
                    if let Some(name) = type_name(&typed.ty) {
                        self.raw.bindings.insert(pat.ident.to_string(), name);
                    }
                    Some(pat.ident.to_string())
                }
                _ => None,
            },
            _ => None,
        };
        if let (Some(binding), Some(init)) = (binding, &local.init) {
            let mut callee: Option<String> = None;
            let inferred = match &*init.expr {
                syn::Expr::Struct(expr) => expr.path.segments.last().map(|s| s.ident.to_string()),
                syn::Expr::Call(call) => match &*call.func {
                    syn::Expr::Path(path) => {
                        callee = path.path.segments.last().map(|s| s.ident.to_string());
                        // `Type::new(..)` names its type; a plain function
                        // call names only the callee, whose return type a
                        // semantic index may know.
                        path.path
                            .segments
                            .first()
                            .map(|s| s.ident.to_string())
                            .filter(|first| {
                                path.path.segments.len() > 1
                                    && first.chars().next().is_some_and(|c| c.is_uppercase())
                            })
                    }
                    _ => None,
                },
                syn::Expr::MethodCall(_) | syn::Expr::Path(_) => None,
                _ => None,
            };
            if let Some(name) = inferred {
                self.raw.bindings.entry(binding.clone()).or_insert(name);
            } else if let Some(callee) = callee {
                self.raw.call_bindings.entry(binding).or_insert(callee);
            }
        }
        visit::visit_local(self, local);
    }

    fn visit_expr_assign(&mut self, expr: &'ast syn::ExprAssign) {
        self.write_depth += 1;
        self.visit_expr(&expr.left);
        self.write_depth -= 1;
        self.visit_expr(&expr.right);
    }

    fn visit_expr_reference(&mut self, expr: &'ast syn::ExprReference) {
        if expr.mutability.is_some() {
            self.write_depth += 1;
            self.visit_expr(&expr.expr);
            self.write_depth -= 1;
        } else {
            visit::visit_expr_reference(self, expr);
        }
    }

    fn visit_expr_method_call(&mut self, expr: &'ast syn::ExprMethodCall) {
        const MUTATING: &[&str] = &[
            "push", "push_str", "push_bytes", "pop", "insert", "remove", "swap_remove",
            "clear", "extend", "append", "truncate", "resize", "retain", "sort",
            "sort_by", "sort_unstable", "sort_unstable_by", "reverse", "fill", "drain",
            "take", "replace", "write", "write_all", "write_fmt", "set", "reset",
        ];
        if MUTATING.contains(&expr.method.to_string().as_str()) {
            self.write_depth += 1;
            self.visit_expr(&expr.receiver);
            self.write_depth -= 1;
            for arg in &expr.args {
                self.visit_expr(arg);
            }
        } else {
            visit::visit_expr_method_call(self, expr);
        }
    }

    fn visit_expr_field(&mut self, expr: &'ast syn::ExprField) {
        if let syn::Expr::Path(base) = &*expr.base
            && base.path.segments.len() == 1
            && let syn::Member::Named(field) = &expr.member
        {
            let binding = base.path.segments[0].ident.to_string();
            self.raw.field_accesses.push((
                binding,
                field.to_string(),
                expr.span().start().line as u32,
                self.write_depth > 0,
            ));
        }
        visit::visit_expr_field(self, expr);
    }


    fn visit_expr_if(&mut self, expr: &'ast syn::ExprIf) {
        self.raw.branches += 1;
        visit::visit_expr_if(self, expr);
    }

    fn visit_expr_match(&mut self, expr: &'ast syn::ExprMatch) {
        // One `match` is one decision, however many flat arms it has;
        // counting arms would punish obvious dispatch tables.
        self.raw.branches += 1;
        visit::visit_expr_match(self, expr);
    }

    fn visit_expr_loop(&mut self, expr: &'ast syn::ExprLoop) {
        self.raw.branches += 1;
        visit::visit_expr_loop(self, expr);
    }

    fn visit_expr_while(&mut self, expr: &'ast syn::ExprWhile) {
        self.raw.branches += 1;
        visit::visit_expr_while(self, expr);
    }

    fn visit_expr_for_loop(&mut self, expr: &'ast syn::ExprForLoop) {
        self.raw.branches += 1;
        visit::visit_expr_for_loop(self, expr);
    }

    fn visit_expr_binary(&mut self, expr: &'ast syn::ExprBinary) {
        if matches!(expr.op, syn::BinOp::And(_) | syn::BinOp::Or(_)) {
            self.raw.branches += 1;
        }
        visit::visit_expr_binary(self, expr);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        visit::visit_path(self, &mac.path);
        scan_tokens(&mac.tokens, &mut self.raw.names);
    }
}

fn scan_tokens(stream: &proc_macro2::TokenStream, names: &mut BTreeSet<String>) {
    for tree in stream.clone() {
        match tree {
            proc_macro2::TokenTree::Ident(ident) => {
                names.insert(ident.to_string());
            }
            proc_macro2::TokenTree::Group(group) => scan_tokens(&group.stream(), names),
            proc_macro2::TokenTree::Punct(_) | proc_macro2::TokenTree::Literal(_) => {}
        }
    }
}

impl Collector {
    /// Resolve every collected reference against the item tables.
    fn resolve(&mut self) {
        let mut by_module_name: BTreeMap<(Vec<String>, String), usize> = BTreeMap::new();
        let mut by_name: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (idx, item) in self.model.items.iter().enumerate() {
            by_module_name.entry((item.module.clone(), item.name.clone())).or_insert(idx);
            by_name.entry(item.name.clone()).or_default().push(idx);
        }
        let lookup = |collector: &Collector,
                        module: &[String],
                        name: &str|
         -> Option<usize> {
            if let Some(Some((target_module, target_name))) =
                collector.imports.get(module).and_then(|m| m.get(name))
                && let Some(idx) = by_module_name.get(&(target_module.clone(), target_name.clone()))
            {
                return Some(*idx);
            }
            if let Some(idx) = by_module_name.get(&(module.to_vec(), name.to_string())) {
                return Some(*idx);
            }
            if let Some(globs) = collector.globs.get(module) {
                for glob in globs {
                    if let Some(idx) = by_module_name.get(&(glob.clone(), name.to_string())) {
                        return Some(*idx);
                    }
                }
            }
            // Builtin/prelude names only resolve when imported or defined
            // in scope above; a globally unique namesake is a coincidence.
            const BUILTINS: &[&str] = &[
                "Self", "Ok", "Err", "Some", "None", "Option", "Result", "Vec", "Box",
                "String", "str", "bool", "char", "usize", "isize", "u8", "u16", "u32",
                "u64", "u128", "i8", "i16", "i32", "i64", "i128", "f32", "f64",
            ];
            if BUILTINS.contains(&name) {
                return None;
            }
            match by_name.get(name).map(Vec::as_slice) {
                Some([only]) => Some(*only),
                _ => None,
            }
        };
        let crate_names = self.crate_names.clone();
        let resolve_path = |module: &[String], segments: &[String]| -> Option<usize> {
            let (name, prefix) = segments.split_last()?;
            let candidates: Vec<Vec<String>> = match prefix.first().map(String::as_str) {
                Some("crate") => {
                    let mut module_path = vec![module.first().cloned().unwrap_or_else(|| "crate".into())];
                    module_path.extend(prefix[1..].iter().cloned());
                    vec![module_path]
                }
                Some("super") => resolve_use_prefix(prefix, module, &crate_names).into_iter().collect(),
                Some("self") => {
                    let mut module_path = module.to_vec();
                    module_path.extend(prefix[1..].iter().cloned());
                    vec![module_path]
                }
                Some(_) | None => {
                    let root = module.first().cloned().unwrap_or_else(|| "crate".into());
                    let mut via_root = vec![root];
                    via_root.extend(prefix.iter().cloned());
                    let mut via_self = module.to_vec();
                    via_self.extend(prefix.iter().cloned());
                    let mut via_parent = module[..module.len().saturating_sub(1)].to_vec();
                    via_parent.extend(prefix.iter().cloned());
                    vec![via_root, via_self, via_parent, prefix.to_vec()]
                }
            };
            candidates
                .into_iter()
                .find_map(|m| by_module_name.get(&(m, name.clone())).copied())
        };

        // Functions: resolved references, owner, and field uses. Raw scans
        // are in the same order as `model.fns`.
        let raw_fns = std::mem::take(&mut self.raw_fns);
        let mut field_uses = Vec::new();
        for (idx, raw) in raw_fns.iter().enumerate() {
            if self.model.fns[idx].in_test {
                continue;
            }
            let module = self.model.fns[idx].module.clone();
            let file = self.model.fns[idx].file.clone();
            let mut resolved = BTreeSet::new();
            for name in raw.names.iter().chain(self.model.fns[idx].sig_type_refs.iter()) {
                if raw.local_names.contains(name) {
                    continue;
                }
                if let Some(target) = lookup(self, &module, name) {
                    resolved.insert(target);
                }
            }
            for path in &raw.paths {
                if let Some(target) = resolve_path(&module, path) {
                    resolved.insert(target);
                } else if path.len() >= 3
                    && let Some(target) = resolve_path(&module, &path[..path.len() - 1])
                {
                    // `a::Type::method(...)`: the reference reaches `Type`.
                    resolved.insert(target);
                } else if path.len() == 2
                    && let Some(target) = lookup(self, &module, &path[0])
                    && matches!(
                        self.model.items[target].kind,
                        Kind::Struct | Kind::Enum | Kind::Union | Kind::Trait | Kind::TypeAlias
                    )
                {
                    resolved.insert(target);
                }
            }
            if let Some(owner) = self.model.fns[idx].owner_type.clone() {
                self.model.fns[idx].owner_item = lookup(self, &module, &owner);
            }
            self.model.fns[idx].resolved = resolved;
            // A pass-through only counts across a module boundary, and
            // trait impls are required to forward by the trait itself.
            if !self.model.fns[idx].in_trait_impl
                && let Some(raw_pass) = &raw.pass_through
            {
                let elsewhere = |collector: &Collector, item: usize| collector.model.items[item].module != module;
                self.model.fns[idx].pass_through = match raw_pass {
                    RawPassThrough::Call { segments } => {
                        let target = resolve_path(&module, segments).or_else(|| {
                            // `Type::method(...)`: resolve the type instead.
                            segments
                                .get(segments.len().wrapping_sub(2))
                                .and_then(|ty| lookup(self, &module, ty))
                        });
                        target
                            .filter(|item| elsewhere(self, *item))
                            .map(|_| PassThrough { callee: segments.join("::") })
                    }
                    RawPassThrough::Method { receiver_binding, method } => raw
                        .bindings
                        .get(receiver_binding)
                        .and_then(|ty| lookup(self, &module, ty).map(|item| (ty.clone(), item)))
                        .filter(|(_, item)| elsewhere(self, *item))
                        .map(|(ty, _)| PassThrough { callee: format!("{ty}::{method}") }),
                };
            }
            for (binding, field, line, write) in &raw.field_accesses {
                let Some(type_name) = raw.bindings.get(binding) else { continue };
                let Some(type_item) = lookup(self, &module, type_name) else { continue };
                field_uses.push(FieldUse {
                    type_item,
                    field: field.clone(),
                    write: *write,
                    module: module.clone(),
                    file: file.clone(),
                    line: *line,
                });
            }
        }
        self.model.field_uses = field_uses;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_paths_from_layout() {
        assert_eq!(module_for_file("src/lib.rs"), ["crate"]);
        assert_eq!(module_for_file("src/queue.rs"), ["crate", "queue"]);
        assert_eq!(module_for_file("src/bin/tool.rs"), ["tool"]);
        assert_eq!(module_for_file("src/bin/tool/run.rs"), ["tool", "run"]);
        assert_eq!(module_for_file("src/a/mod.rs"), ["crate", "a"]);
    }
}
