//! The deslop lints, reimplemented from the idea — deep modules,
//! narrow interfaces — over the syn model in [`super::model`].

use std::collections::{BTreeMap, BTreeSet};

use super::graph::strongly_connected;
use super::model::{Kind, Model, module_display};
use super::{DeslopOptions, Diagnostic, FixAction, Lint, Severity};

pub fn check(model: &Model, opts: &DeslopOptions) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let enabled = |lint: Lint| opts.lints.as_ref().is_none_or(|set| set.contains(&lint));
    if enabled(Lint::LongFile) {
        out.extend(long_files(model, opts));
    }
    if enabled(Lint::WideDirectory) {
        out.extend(wide_directories(model, opts));
    }
    if enabled(Lint::ModuleCycle) {
        out.extend(module_cycles(model, opts));
    }
    if enabled(Lint::Tangle) {
        out.extend(tangles(model, opts));
    }
    if enabled(Lint::FieldLeak) {
        out.extend(field_leaks(model, opts));
    }
    if enabled(Lint::ShallowModule) {
        out.extend(shallow_modules(model, opts));
    }
    if enabled(Lint::PassThrough) {
        out.extend(pass_throughs(model, opts));
    }
    if enabled(Lint::VagueName) {
        out.extend(vague_names(model, opts));
    }
    if enabled(Lint::ComplexFunction) {
        out.extend(complex_functions(model, opts));
    }
    if enabled(Lint::Repetition) {
        out.extend(repetitions(model, opts));
    }
    out.sort_by(|a, b| a.lint.name().cmp(b.lint.name()).then_with(|| a.key.cmp(&b.key)));
    out
}

fn diagnostic(lint: Lint, key: String, message: String, file: Option<String>, line: u32, notes: Vec<String>) -> Diagnostic {
    let suggestion = suggestion_for(lint, &key, file.as_deref());
    let fix = fix_for(lint, &key, file.as_deref());
    Diagnostic { lint, severity: Severity::Error, key, message, file, line, notes, suggestion, fix }
}

/// The mechanical next step for each lint: an r2factor command where an
/// engine resolves the shape, otherwise the first-principles question to
/// answer before touching code.
fn suggestion_for(lint: Lint, key: &str, file: Option<&str>) -> Option<String> {
    let suggestion = match lint {
        Lint::LongFile => format!(
            "try `r2factor split {} --write` (dry-run without --write first)",
            file.unwrap_or(key)
        ),
        Lint::WideDirectory => format!(
            "try `r2factor combine-suggest {}` to group peer files under a new module",
            if key == "." { ".".to_string() } else { key.to_string() }
        ),
        Lint::ModuleCycle => {
            "decide which module is the lower layer; move the shared item down or invert one direction".to_string()
        }
        Lint::Tangle => {
            "find the type that should own the shared knowledge and route the others through it".to_string()
        }
        Lint::FieldLeak => {
            "add methods on the owner that do the outside work, then make the fields private              (or baseline with --update-allow if the type is a plain data transfer)"
                .to_string()
        }
        Lint::ShallowModule => {
            "hide detail behind fewer entry points, or merge this layer into its caller".to_string()
        }
        Lint::PassThrough => "inline it, call the callee directly, or make it hide a decision".to_string(),
        Lint::VagueName => {
            "rename after the decision this code hides; a name that cannot be pictured hides no decision yet".to_string()
        }
        Lint::ComplexFunction => {
            "extract named phases into helpers; group related parameters into a struct".to_string()
        }
        Lint::Repetition => "extract one shared function and call it from each copy".to_string(),
    };
    Some(suggestion)
}

fn long_files(model: &Model, opts: &DeslopOptions) -> Vec<Diagnostic> {
    model
        .files
        .iter()
        .filter(|file| file.lines > opts.max_lines && !file.facade)
        .map(|file| {
            diagnostic(
                Lint::LongFile,
                file.rel.clone(),
                format!("`{}` is long: {} lines, more than {}", file.rel, file.lines, opts.max_lines),
                Some(file.rel.clone()),
                1,
                Vec::new(),
            )
        })
        .collect()
}

fn wide_directories(model: &Model, opts: &DeslopOptions) -> Vec<Diagnostic> {
    // Directory -> direct members (files and source-holding subdirectories).
    let mut members: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for file in &model.files {
        let parts: Vec<&str> = file.rel.split('/').collect();
        for depth in 0..parts.len() {
            let dir = parts[..depth].join("/");
            let member = if depth + 1 == parts.len() {
                parts[depth].to_string()
            } else {
                format!("{}/", parts[depth])
            };
            members.entry(dir).or_default().insert(member);
        }
    }
    members
        .into_iter()
        .filter(|(_, members)| members.len() > opts.max_dir_members)
        .map(|(dir, members)| {
            let shown = if dir.is_empty() { ".".to_string() } else { dir.clone() };
            diagnostic(
                Lint::WideDirectory,
                shown.clone(),
                format!(
                    "`{shown}` is wide: {} files and directories, more than {}",
                    members.len(),
                    opts.max_dir_members
                ),
                None,
                1,
                vec![members.iter().cloned().collect::<Vec<_>>().join(", ")],
            )
        })
        .collect()
}

/// Machine-readable form of the engine-backed suggestions. Only
/// `long-file` is executable: the split engine writes with backups and
/// cargo verification. `wide-directory` names the read-only analysis
/// command an agent or user can run next; it is never auto-executed.
fn fix_for(lint: Lint, key: &str, file: Option<&str>) -> Option<FixAction> {
    match lint {
        Lint::LongFile => file.map(|file| FixAction {
            argv: vec![
                "r2factor".to_string(),
                "split".to_string(),
                file.to_string(),
                "--write".to_string(),
            ],
            executable: true,
        }),
        Lint::WideDirectory => Some(FixAction {
            argv: vec![
                "r2factor".to_string(),
                "combine-suggest".to_string(),
                key.to_string(),
            ],
            executable: false,
        }),
        Lint::ModuleCycle
        | Lint::Tangle
        | Lint::FieldLeak
        | Lint::ShallowModule
        | Lint::PassThrough
        | Lint::VagueName
        | Lint::ComplexFunction
        | Lint::Repetition => None,
    }
}

/// Whether `module` is `ancestor` itself or nested inside it.
fn within(module: &[String], ancestor: &[String]) -> bool {
    module.len() >= ancestor.len() && module[..ancestor.len()] == *ancestor
}

/// Module-level reference edges from resolved function references. Edges
/// between a module and its own ancestors/descendants are normal Rust
/// (facades re-export children, children use `super::`), so callers that
/// care about cycles filter those out.
fn module_edges(model: &Model) -> BTreeMap<Vec<String>, BTreeSet<Vec<String>>> {
    let mut edges: BTreeMap<Vec<String>, BTreeSet<Vec<String>>> = BTreeMap::new();
    for func in &model.fns {
        if func.in_test {
            continue;
        }
        for target in &func.resolved {
            let target_module = &model.items[*target].module;
            if *target_module != func.module {
                edges
                    .entry(func.module.clone())
                    .or_default()
                    .insert(target_module.clone());
            }
        }
        for target_module in &func.semantic_modules {
            if *target_module != func.module {
                edges
                    .entry(func.module.clone())
                    .or_default()
                    .insert(target_module.clone());
            }
        }
    }
    edges
}

fn module_cycles(model: &Model, _opts: &DeslopOptions) -> Vec<Diagnostic> {
    let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (from, targets) in module_edges(model) {
        for to in targets {
            if within(&from, &to) || within(&to, &from) {
                continue;
            }
            edges
                .entry(module_display(&from))
                .or_default()
                .insert(module_display(&to));
        }
    }
    strongly_connected(&edges)
        .into_iter()
        .filter(|component| component.len() > 1)
        .map(|component| {
            let mut notes = Vec::new();
            for member in &component {
                if let Some(targets) = edges.get(member) {
                    for target in targets.iter().filter(|t| component.contains(t)) {
                        notes.push(format!("`{member}` uses `{target}`"));
                    }
                }
            }
            let first_file = component.iter().find_map(|member| {
                model.items.iter().find(|item| module_display(&item.module) == *member).map(|item| (item.file.clone(), item.line))
            });
            diagnostic(
                Lint::ModuleCycle,
                component.join("+"),
                format!("modules use each other in a cycle: {}", component.join(", ")),
                first_file.clone().map(|(file, _)| file),
                first_file.map(|(_, line)| line).unwrap_or(1),
                notes,
            )
        })
        .collect()
}

/// Things are data types. A thing knows another when its definition or one
/// of its `impl` methods references it. A tangle is a knot of things that
/// know each other which is too large to learn one at a time.
fn tangles(model: &Model, opts: &DeslopOptions) -> Vec<Diagnostic> {
    let mut thing_key: BTreeMap<usize, String> = BTreeMap::new();
    for ty in &model.types {
        thing_key.insert(ty.item, format!("{}::{}", module_display(&ty.module), ty.name));
    }
    let mut by_module_name: BTreeMap<(Vec<String>, String), usize> = BTreeMap::new();
    let mut by_name: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, item) in model.items.iter().enumerate() {
        if thing_key.contains_key(&idx) {
            by_module_name.entry((item.module.clone(), item.name.clone())).or_insert(idx);
            by_name.entry(item.name.clone()).or_default().push(idx);
        }
    }
    let resolve = |module: &[String], name: &str| -> Option<usize> {
        by_module_name
            .get(&(module.to_vec(), name.to_string()))
            .copied()
            .or_else(|| match by_name.get(name).map(Vec::as_slice) {
                Some([only]) => Some(*only),
                _ => None,
            })
    };
    let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for ty in &model.types {
        let from = &thing_key[&ty.item];
        for name in &ty.type_refs {
            if let Some(target) = resolve(&ty.module, name)
                && target != ty.item
            {
                edges.entry(from.clone()).or_default().insert(thing_key[&target].clone());
            }
        }
    }
    for func in &model.fns {
        let (Some(owner), false) = (func.owner_item, func.in_test) else { continue };
        let Some(from) = thing_key.get(&owner) else { continue };
        for target in &func.resolved {
            if *target != owner && let Some(to) = thing_key.get(target) {
                edges.entry(from.clone()).or_default().insert(to.clone());
            }
        }
    }
    strongly_connected(&edges)
        .into_iter()
        .filter(|component| component.len() > opts.max_tangle)
        .map(|component| {
            let first_file = component.iter().find_map(|member| {
                model
                    .types
                    .iter()
                    .find(|ty| format!("{}::{}", module_display(&ty.module), ty.name) == *member)
                    .map(|ty| {
                        let item = &model.items[ty.item];
                        (item.file.clone(), item.line)
                    })
            });
            diagnostic(
                Lint::Tangle,
                component.join("+"),
                format!(
                    "{} types know each other and cannot be learned one at a time (more than {}): {}",
                    component.len(),
                    opts.max_tangle,
                    component.join(", ")
                ),
                first_file.clone().map(|(file, _)| file),
                first_file.map(|(_, line)| line).unwrap_or(1),
                Vec::new(),
            )
        })
        .collect()
}

fn field_leaks(model: &Model, _opts: &DeslopOptions) -> Vec<Diagnostic> {
    // type item -> field -> outside uses. Grouped per type: one diagnostic
    // per leaked representation, with its fields listed, instead of one
    // diagnostic per field drowning the report.
    let known_fields: BTreeSet<(usize, String)> = model
        .types
        .iter()
        .flat_map(|ty| ty.fields.iter().map(|f| (ty.item, f.name.clone())))
        .collect();
    let mut uses: BTreeMap<usize, BTreeMap<String, Vec<&super::model::FieldUse>>> = BTreeMap::new();
    for field_use in &model.field_uses {
        let owner = &model.items[field_use.type_item];
        if within(&field_use.module, &owner.module) {
            continue; // at home: the defining module and its children
        }
        if !known_fields.contains(&(field_use.type_item, field_use.field.clone())) {
            continue;
        }
        uses.entry(field_use.type_item)
            .or_default()
            .entry(field_use.field.clone())
            .or_default()
            .push(field_use);
    }
    let mut out = Vec::new();
    for (type_item, fields) in uses {
        // A field leaks when two or more outside modules know it.
        let leaked: Vec<(&String, &Vec<&super::model::FieldUse>)> = fields
            .iter()
            .filter(|(_, places)| {
                places
                    .iter()
                    .map(|p| module_display(&p.module))
                    .collect::<BTreeSet<_>>()
                    .len()
                    >= 2
            })
            .collect();
        if leaked.is_empty() {
            continue;
        }
        let owner = &model.items[type_item];
        let mut notes = Vec::new();
        let mut field_names = Vec::new();
        for (field, places) in &leaked {
            field_names.push((*field).clone());
            let modules: BTreeSet<String> =
                places.iter().map(|p| module_display(&p.module)).collect();
            let writes = places.iter().filter(|p| p.write).count();
            notes.push(format!(
                "{field}: {} places ({} writes) in {} modules ({})",
                places.len(),
                writes,
                modules.len(),
                modules.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
            // First site per outside module, so the spread is clickable
            // without listing every access.
            let mut first_per_module: BTreeMap<String, (String, u32)> = BTreeMap::new();
            for place in *places {
                let entry = first_per_module
                    .entry(module_display(&place.module))
                    .or_insert_with(|| (place.file.clone(), place.line));
                if place.line < entry.1 {
                    *entry = (place.file.clone(), place.line);
                }
            }
            for (module, (file, line)) in first_per_module {
                notes.push(format!("{file}:{line}:1: `{module}` works on `{field}`"));
            }
        }
        out.push(diagnostic(
            Lint::FieldLeak,
            owner.name.clone(),
            format!(
                "`{}` fields are known outside `{}`: {}",
                owner.name,
                module_display(&owner.module),
                field_names.join(", ")
            ),
            Some(owner.file.clone()),
            owner.line,
            notes,
        ));
    }
    out
}

/// Whether every module on the path from the crate root is `pub`-declared
/// (missing declarations count as public; see `Model::module_pub`).
fn publicly_reachable(model: &Model, module: &[String]) -> bool {
    (2..=module.len()).all(|len| model.module_pub.get(&module[..len]).copied().unwrap_or(true))
}

fn shallow_modules(model: &Model, opts: &DeslopOptions) -> Vec<Diagnostic> {
    // The interface a module presents to the *outside*: unrestricted `pub`
    // items in a publicly reachable module. `pub(crate)`/`pub(super)`
    // items in split buckets are plumbing between siblings, not interface,
    // and counting them flag every generated bucket as shallow.
    let mut shown: BTreeMap<Vec<String>, usize> = BTreeMap::new();
    let mut shown_fns: BTreeMap<Vec<String>, usize> = BTreeMap::new();
    let mut hidden: BTreeMap<Vec<String>, usize> = BTreeMap::new();
    let mut first: BTreeMap<Vec<String>, (String, u32)> = BTreeMap::new();
    for item in &model.items {
        if item.in_test || matches!(item.kind, Kind::Fn) {
            continue; // free functions are counted via FnInfo below, once
        }
        let effective = item.is_pub && publicly_reachable(model, &item.module);
        let entry = if effective { shown.entry(item.module.clone()) } else { hidden.entry(item.module.clone()) };
        *entry.or_default() += 1;
        first.entry(item.module.clone()).or_insert_with(|| (item.file.clone(), item.line));
    }
    for func in &model.fns {
        if func.in_test {
            continue;
        }
        let effective = func.is_pub && publicly_reachable(model, &func.module);
        if effective {
            *shown_fns.entry(func.module.clone()).or_default() += 1;
        }
        let entry = if effective { shown.entry(func.module.clone()) } else { hidden.entry(func.module.clone()) };
        *entry.or_default() += 1;
        first.entry(func.module.clone()).or_insert_with(|| (func.file.clone(), func.line));
    }
    // Depth behind a module includes the implementation in its private
    // descendant modules: a facade over private submodules (the usual
    // `mod.rs` + children layout) is deep exactly because those children
    // are hidden. Public descendants present their own interface, so
    // their depth is judged when they are visited.
    let hidden_subtree = |module: &[String]| -> usize {
        hidden
            .iter()
            .filter(|(descendant, _)| {
                within(descendant, module)
                    && (**descendant == *module || !publicly_reachable(model, descendant))
            })
            .map(|(_, count)| *count)
            .sum()
    };
    let mut out = Vec::new();
    for (module, count) in &shown {
        // A module that shows no functions only defines vocabulary (types
        // and constants); showing them is its entire job.
        if shown_fns.get(module).copied().unwrap_or(0) == 0 {
            continue;
        }
        let hidden_count = hidden_subtree(module);
        if *count > opts.max_interface && *count > hidden_count {
            let display = module_display(module);
            let (file, line) = first.get(module).cloned().unwrap_or_default();
            out.push(diagnostic(
                Lint::ShallowModule,
                display.clone(),
                format!(
                    "`{display}` is shallow: it shows {count} things and hides {hidden_count} (interface larger than {})",
                    opts.max_interface
                ),
                Some(file),
                line,
                Vec::new(),
            ));
        }
    }
    out
}

/// Display name of a function: `crate::m::f`, or `crate::m::Type::f` for a
/// method.
fn fn_display(func: &super::model::FnInfo) -> String {
    match &func.owner_type {
        Some(owner) => format!("{}::{}::{}", module_display(&func.module), owner, func.name),
        None => format!("{}::{}", module_display(&func.module), func.name),
    }
}

/// A function whose whole body forwards its arguments unchanged to a
/// same-named callable in another module adds a layer without adding an
/// abstraction: callers must learn both interfaces.
fn pass_throughs(model: &Model, _opts: &DeslopOptions) -> Vec<Diagnostic> {
    model
        .fns
        .iter()
        .filter(|func| !func.in_test)
        .filter_map(|func| {
            let pass = func.pass_through.as_ref()?;
            let display = fn_display(func);
            Some(diagnostic(
                Lint::PassThrough,
                display.clone(),
                format!(
                    "`{display}` only forwards its arguments to `{}`: it adds a layer but no abstraction",
                    pass.callee
                ),
                Some(func.file.clone()),
                func.line,
                Vec::new(),
            ))
        })
        .collect()
}

/// Words that carry no information about what a thing is for. A name made
/// only of these words cannot be pictured, so readers must read the
/// definition to learn anything.
const VAGUE_WORDS: &[&str] = &[
    "misc", "miscellaneous", "util", "utils", "utility", "utilities", "helper", "helpers",
    "common", "shared", "stuff", "thing", "things", "other", "various", "general", "generic",
    "data", "info", "information", "object", "manager", "mod", "module", "func", "function", "it",
];

/// Split an identifier into lowercase words (`DataManager` -> data, manager).
fn name_words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    for part in name.split('_').filter(|part| !part.is_empty()) {
        let mut word = String::new();
        let chars: Vec<char> = part.chars().collect();
        for (idx, ch) in chars.iter().enumerate() {
            let boundary = idx > 0
                && ch.is_uppercase()
                && (chars[idx - 1].is_lowercase()
                    || chars.get(idx + 1).is_some_and(|next| next.is_lowercase()));
            if boundary && !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            word.extend(ch.to_lowercase());
        }
        if !word.is_empty() {
            words.push(word);
        }
    }
    words
}

fn all_vague(name: &str) -> bool {
    let words = name_words(name);
    !words.is_empty() && words.iter().all(|word| VAGUE_WORDS.contains(&word.as_str()))
}

fn vague_names(model: &Model, _opts: &DeslopOptions) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    // Modules: judge the last segment; `crate` and test modules are exempt.
    for module in &model.modules {
        let Some(last) = module.last() else { continue };
        if module.len() < 2 || last == "tests" || !all_vague(last) {
            continue;
        }
        let first = model
            .items
            .iter()
            .find(|item| item.module == *module)
            .map(|item| (item.file.clone(), item.line));
        let display = module_display(module);
        out.push(diagnostic(
            Lint::VagueName,
            display.clone(),
            format!("module `{display}` has a vague name: `{last}` says nothing about what it hides"),
            first.clone().map(|(file, _)| file),
            first.map(|(_, line)| line).unwrap_or(1),
            Vec::new(),
        ));
    }
    // Types: every word vague (`DataManager`), not meaningful compounds
    // (`SessionManager`).
    for item in &model.items {
        if item.in_test || !matches!(item.kind, Kind::Struct | Kind::Enum | Kind::Union | Kind::TypeAlias) {
            continue;
        }
        if all_vague(&item.name) {
            let display = format!("{}::{}", module_display(&item.module), item.name);
            out.push(diagnostic(
                Lint::VagueName,
                display.clone(),
                format!("`{display}` has a vague name: it cannot be pictured without reading its definition"),
                Some(item.file.clone()),
                item.line,
                Vec::new(),
            ));
        }
    }
    // Functions: fully vague multi-word names (`process_data`), plus a few
    // single words that name no action (`do_it` is covered as all-vague).
    // Bare verbs like `process` are left alone: the type/module supplies
    // the missing information.
    for func in &model.fns {
        if func.in_test {
            continue;
        }
        let words = name_words(&func.name);
        const VAGUE_FN_VERBS: &[&str] = &["do", "process", "handle", "perform", "execute", "manage"];
        let vague = words.len() >= 2
            && words
                .iter()
                .all(|w| VAGUE_WORDS.contains(&w.as_str()) || VAGUE_FN_VERBS.contains(&w.as_str()))
            || matches!(func.name.as_str(), "misc" | "helper" | "util" | "func");
        if vague {
            let display = fn_display(func);
            out.push(diagnostic(
                Lint::VagueName,
                display.clone(),
                format!("`{display}` has a vague name: it cannot be pictured without reading its body"),
                Some(func.file.clone()),
                func.line,
                Vec::new(),
            ));
        }
    }
    out
}

/// A function that is very long, takes very many parameters, branches very
/// often, or reaches into very many modules cannot be learned at a glance;
/// it usually does several jobs that want separating.
fn complex_functions(model: &Model, opts: &DeslopOptions) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for func in &model.fns {
        if func.in_test {
            continue;
        }
        let lines = (func.end_line.saturating_sub(func.line) + 1) as usize;
        let fanout: BTreeSet<&Vec<String>> = func
            .resolved
            .iter()
            .map(|idx| &model.items[*idx].module)
            .chain(func.semantic_modules.iter())
            .filter(|module| **module != func.module)
            .collect();
        let mut excess = Vec::new();
        if lines > opts.max_fn_lines {
            excess.push(format!("{lines} lines (more than {})", opts.max_fn_lines));
        }
        if func.param_count > opts.max_fn_params {
            excess.push(format!("{} parameters (more than {})", func.param_count, opts.max_fn_params));
        }
        if func.branches > opts.max_fn_branches {
            excess.push(format!("{} branches (more than {})", func.branches, opts.max_fn_branches));
        }
        if fanout.len() > opts.max_fn_fanout {
            excess.push(format!(
                "reaches into {} modules (more than {})",
                fanout.len(),
                opts.max_fn_fanout
            ));
        }
        if excess.is_empty() {
            continue;
        }
        let display = fn_display(func);
        out.push(diagnostic(
            Lint::ComplexFunction,
            display.clone(),
            format!("`{display}` is hard to learn at a glance: {}", excess.join(", ")),
            Some(func.file.clone()),
            func.line,
            Vec::new(),
        ));
    }
    out
}

/// Functions whose bodies are copies of each other (locals renamed,
/// literals changed) repeat one decision in several places: every fix
/// must be made in all of them. Grouped by normalized-body fingerprint.
fn repetitions(model: &Model, opts: &DeslopOptions) -> Vec<Diagnostic> {
    let mut groups: BTreeMap<u64, Vec<&super::model::FnInfo>> = BTreeMap::new();
    for func in &model.fns {
        if func.in_test || func.body_tokens < opts.min_duplicate_tokens || func.body_hash == 0 {
            continue;
        }
        groups.entry(func.body_hash).or_default().push(func);
    }
    let mut out = Vec::new();
    for group in groups.values() {
        if group.len() < 2 {
            continue;
        }
        let mut members: Vec<String> = group.iter().map(|f| fn_display(f)).collect();
        members.sort();
        let notes: Vec<String> = group
            .iter()
            .map(|f| format!("{}:{}:1: `{}`", f.file, f.line, fn_display(f)))
            .collect();
        let first = group[0];
        out.push(diagnostic(
            Lint::Repetition,
            members.join("+"),
            format!(
                "{} functions share the same body shape ({} normalized tokens): {} — a change must be made {} times",
                group.len(),
                first.body_tokens,
                members.join(", "),
                group.len()
            ),
            Some(first.file.clone()),
            first.line,
            notes,
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vague_word_splitting() {
        assert!(all_vague("DataManager"));
        assert!(all_vague("misc_mod"));
        assert!(!all_vague("SessionManager"));
        assert!(!all_vague("queue"));
        assert_eq!(name_words("HTTPServer"), ["http", "server"]);
    }
}

