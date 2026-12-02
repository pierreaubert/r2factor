//! End-to-end tests for `r2factor deslop`: clean-room reimplementation of
//! the deslop-please lint ideas (deep modules, narrow interfaces) for Rust.

use std::fs;
use std::path::Path;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_r2factor");

fn write_crate(root: &Path, files: &[(&str, &str)]) {
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .expect("write Cargo.toml");
    for (rel, body) in files {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(&path, body).expect("write fixture");
    }
}

fn deslop(root: &Path, extra: &[&str]) -> (bool, String) {
    let mut cmd = Command::new(BIN);
    cmd.arg("deslop").arg(root);
    for arg in extra {
        cmd.arg(arg);
    }
    let out = cmd.output().expect("run r2factor deslop");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

#[test]
fn clean_crate_passes() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_crate(
        tmp.path(),
        &[
            ("src/lib.rs", "pub mod queue;\npub mod app;\n"),
            (
                "src/queue.rs",
                "pub struct Queue { items: Vec<u32> }\nimpl Queue {\n    pub fn new() -> Self { Self { items: Vec::new() } }\n    pub fn push(&mut self, v: u32) { self.items.push(v); }\n    pub fn len(&self) -> usize { self.items.len() }\n}\n",
            ),
            (
                "src/app.rs",
                "use crate::queue::Queue;\npub fn run() -> usize { let mut q = Queue::new(); q.push(1); q.len() }\n",
            ),
        ],
    );
    let (ok, text) = deslop(tmp.path(), &[]);
    assert!(ok, "clean crate should pass:\n{text}");
    assert!(!text.contains("error["), "no errors expected:\n{text}");
}

#[test]
fn module_cycle_between_siblings_is_reported() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_crate(
        tmp.path(),
        &[
            ("src/lib.rs", "pub mod kinds;\npub mod socket;\n"),
            (
                "src/kinds.rs",
                "use crate::socket::Stream;\npub struct Kinds;\npub fn make() -> u32 { Stream::limit() }\n",
            ),
            (
                "src/socket.rs",
                "use crate::kinds::Kinds;\npub struct Stream;\nimpl Stream { pub fn limit() -> u32 { let _ = Kinds; 3 } }\n",
            ),
        ],
    );
    let (ok, text) = deslop(tmp.path(), &[]);
    assert!(!ok, "module cycle should fail:\n{text}");
    assert!(text.contains("error[module-cycle]"), "{text}");

    let diags = r2factor::deslop::check(tmp.path(), &r2factor::deslop::DeslopOptions::default())
        .expect("library deslop check");
    assert!(
        diags.iter().any(|d| d.lint.name() == "module-cycle"),
        "{diags:?}"
    );
}

#[test]
fn field_leak_across_two_modules_is_reported() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_crate(
        tmp.path(),
        &[
            (
                "src/lib.rs",
                "pub mod queue;\npub mod policy;\npub mod report;\n",
            ),
            (
                "src/queue.rs",
                "pub struct RunQueue { pub items: Vec<u32>, pub head: usize, pub limit: usize }\n",
            ),
            (
                "src/policy.rs",
                "use crate::queue::RunQueue;\npub fn admit(q: &mut RunQueue, v: u32) { q.items.push(v); }\npub fn next(q: &RunQueue) -> usize { q.items.len() }\n",
            ),
            (
                "src/report.rs",
                "use crate::queue::RunQueue;\npub fn backlog(q: &RunQueue) -> usize { q.items.len() }\n",
            ),
        ],
    );
    let (ok, text) = deslop(tmp.path(), &[]);
    assert!(!ok, "field leak should fail:\n{text}");
    assert!(text.contains("error[field-leak]"), "{text}");
    // One grouped diagnostic for the type, naming the leaked field and
    // counting the outside write (`q.items.push(..)`).
    assert!(text.contains("`RunQueue`"), "{text}");
    assert!(text.contains("items:"), "{text}");
    assert!(text.contains("writes"), "{text}");
    // `limit` is never touched outside its home module: no leak for it.
    assert!(!text.contains("limit"), "{text}");
    let diags = r2factor::deslop::check(tmp.path(), &r2factor::deslop::DeslopOptions::default())
        .expect("library deslop check");
    let leaks: Vec<_> = diags.iter().filter(|d| d.lint.name() == "field-leak").collect();
    assert_eq!(leaks.len(), 1, "one grouped diagnostic per type: {leaks:?}");
    assert_eq!(leaks[0].key, "RunQueue");
}

#[test]
fn shallow_module_is_reported() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut store = String::new();
    for i in 0..9 {
        store.push_str(&format!("pub fn op{i}() -> u32 {{ {i} }}\n"));
    }
    write_crate(
        tmp.path(),
        &[("src/lib.rs", "pub mod store;\n"), ("src/store.rs", &store)],
    );
    let (ok, text) = deslop(tmp.path(), &[]);
    assert!(!ok, "shallow module should fail:\n{text}");
    assert!(text.contains("error[shallow-module]"), "{text}");
}

#[test]
fn long_file_and_wide_directory_use_thresholds() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut files: Vec<(String, String)> =
        vec![("src/lib.rs".into(), "pub mod a;\npub mod b;\npub mod c;\npub mod d;\n".into())];
    for name in ["a", "b", "c", "d"] {
        let mut body = String::new();
        for i in 0..12 {
            body.push_str(&format!("pub fn f{i}() -> u32 {{ {i} }}\n"));
        }
        files.push((format!("src/{name}.rs"), body));
    }
    let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    write_crate(tmp.path(), &refs);
    let (ok, text) = deslop(
        tmp.path(),
        &["--max-lines", "10", "--max-dir-members", "3"],
    );
    assert!(!ok, "layout lints should fail:\n{text}");
    assert!(text.contains("error[long-file]"), "{text}");
    assert!(text.contains("error[wide-directory]"), "{text}");
    // Guided fixes point at the r2factor engines that resolve these.
    assert!(text.contains("r2factor split src/a.rs"), "{text}");
    assert!(text.contains("r2factor combine-suggest"), "{text}");
    // The same crate passes layout at default thresholds (files are short,
    // the directory is narrow); shallow-module may still fire, so filter.
    let (_, text) = deslop(tmp.path(), &["--lint", "long-file,wide-directory"]);
    assert!(!text.contains("error[long-file]"), "{text}");
    assert!(!text.contains("error[wide-directory]"), "{text}");
}

#[test]
fn tangle_over_threshold_is_reported() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut body = String::new();
    for i in 0..8 {
        let next = (i + 1) % 8;
        body.push_str(&format!(
            "pub struct T{i} {{ pub next: Option<Box<T{next}>> }}\n"
        ));
    }
    write_crate(
        tmp.path(),
        &[("src/lib.rs", "pub mod types;\n"), ("src/types.rs", &body)],
    );
    let (ok, text) = deslop(tmp.path(), &["--lint", "tangle"]);
    assert!(!ok, "tangle of 8 should fail at default 7:\n{text}");
    assert!(text.contains("error[tangle]"), "{text}");
    let (ok, text) = deslop(tmp.path(), &["--lint", "tangle", "--max-tangle", "8"]);
    assert!(ok, "tangle of 8 passes with --max-tangle 8:\n{text}");
}

#[test]
fn allow_file_suppresses_existing_debt() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_crate(
        tmp.path(),
        &[
            ("src/lib.rs", "pub mod kinds;\npub mod socket;\n"),
            (
                "src/kinds.rs",
                "use crate::socket::Stream;\npub struct Kinds;\npub fn make() -> u32 { Stream::limit() }\n",
            ),
            (
                "src/socket.rs",
                "use crate::kinds::Kinds;\npub struct Stream;\nimpl Stream { pub fn limit() -> u32 { let _ = Kinds; 3 } }\n",
            ),
        ],
    );
    let allow = tmp.path().join(".deslop.allow");
    let allow_arg = allow.to_str().expect("utf8 path").to_string();
    let (ok, text) = deslop(tmp.path(), &["--update-allow", &allow_arg]);
    assert!(ok, "--update-allow should succeed:\n{text}");
    let written = fs::read_to_string(&allow).expect("read allow file");
    assert!(written.contains("module-cycle:"), "{written}");
    let (ok, text) = deslop(tmp.path(), &["--allow", &allow_arg]);
    assert!(ok, "allowed debt should pass:\n{text}");
}

#[test]
fn json_output_is_machine_readable() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_crate(
        tmp.path(),
        &[
            ("src/lib.rs", "pub mod kinds;\npub mod socket;\n"),
            ("src/kinds.rs", "use crate::socket::Stream;\npub struct Kinds;\npub fn make() -> u32 { Stream::limit() }\n"),
            ("src/socket.rs", "use crate::kinds::Kinds;\npub struct Stream;\nimpl Stream { pub fn limit() -> u32 { let _ = Kinds; 3 } }\n"),
        ],
    );
    let out = Command::new(BIN).arg("deslop").arg(tmp.path()).arg("--json").output().expect("run deslop --json");
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON diagnostics");
    assert!(value["diagnostics"][0]["suggestion"].is_string(), "{value}");
    let diags = value["diagnostics"].as_array().expect("diagnostics array");
    assert!(diags.iter().any(|d| d["lint"] == "module-cycle"), "{value}");
    assert!(value["errors"].as_u64().expect("errors count") >= 1);
}

#[test]
fn pass_through_forwards_to_another_module_are_reported() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_crate(
        tmp.path(),
        &[
            (
                "src/lib.rs",
                "pub mod inner;\npub mod outer;\npub mod queue;\npub mod shell;\n",
            ),
            (
                "src/inner.rs",
                "pub fn process(x: u32) -> u32 { x + 1 }\npub fn compute(x: u32) -> u32 { x * 2 }\n",
            ),
            (
                "src/outer.rs",
                // `process` forwards unchanged across a layer: pass-through.
                // `adapt` transforms its argument: not a pass-through.
                // `local_alias` forwards within its own module: not reported.
                "pub fn process(x: u32) -> u32 { crate::inner::process(x) }\npub fn adapt(x: u32) -> u32 { crate::inner::compute(x + 1) }\nfn helper(x: u32) -> u32 { x + 3 }\npub fn local_alias(x: u32) -> u32 { helper(x) }\n",
            ),
            (
                "src/queue.rs",
                // Inherent methods delegating to an owned field hide the
                // representation; they are not pass-throughs.
                "pub struct Queue { items: Vec<u32> }\nimpl Queue {\n    pub fn new() -> Self { Self { items: Vec::new() } }\n    pub fn push(&mut self, v: u32) { self.items.push(v); }\n}\n",
            ),
            (
                "src/shell.rs",
                // Free function forwarding to a method on its parameter,
                // same name, other module: pass-through.
                "use crate::queue::Queue;\npub fn push(q: &mut Queue, v: u32) { q.push(v); }\n",
            ),
        ],
    );
    let (ok, text) = deslop(tmp.path(), &["--lint", "pass-through"]);
    assert!(!ok, "pass-throughs should fail:\n{text}");
    assert!(text.contains("error[pass-through]"), "{text}");
    assert!(text.contains("demo::outer::process"), "{text}");
    assert!(text.contains("demo::shell::push"), "{text}");
    assert!(!text.contains("adapt"), "{text}");
    assert!(!text.contains("local_alias"), "{text}");
    assert!(!text.contains("demo::queue"), "{text}");
}

#[test]
fn trait_impl_forwards_are_not_pass_throughs() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_crate(
        tmp.path(),
        &[
            ("src/lib.rs", "pub mod inner;\npub mod outer;\n"),
            ("src/inner.rs", "pub fn render(x: u32) -> u32 { x + 1 }\n"),
            (
                "src/outer.rs",
                "pub trait Render { fn render(x: u32) -> u32; }\npub struct Widget;\nimpl Render for Widget {\n    fn render(x: u32) -> u32 { crate::inner::render(x) }\n}\n",
            ),
        ],
    );
    let (ok, text) = deslop(tmp.path(), &["--lint", "pass-through"]);
    assert!(ok, "trait-required forwards should pass:\n{text}");
}

#[test]
fn vague_names_are_reported() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_crate(
        tmp.path(),
        &[
            ("src/lib.rs", "pub mod misc;\npub mod queue;\n"),
            (
                "src/misc.rs",
                "pub struct DataManager;\npub fn process_data(x: u32) -> u32 { x }\npub fn do_it(x: u32) -> u32 { x }\n",
            ),
            (
                "src/queue.rs",
                // Meaningful compounds and plain `process` are fine.
                "pub struct SessionManager;\npub fn process(x: u32) -> u32 { x }\n",
            ),
        ],
    );
    let (ok, text) = deslop(tmp.path(), &["--lint", "vague-name"]);
    assert!(!ok, "vague names should fail:\n{text}");
    assert!(text.contains("error[vague-name]"), "{text}");
    assert!(text.contains("`misc`"), "{text}");
    assert!(text.contains("DataManager"), "{text}");
    assert!(text.contains("process_data"), "{text}");
    assert!(!text.contains("SessionManager"), "{text}");
    assert!(!text.contains("demo::queue"), "{text}");
}

#[test]
fn complex_functions_are_reported_and_thresholds_apply() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut long_body = String::from("pub fn long_fn() -> u32 {\n    let mut total = 0u32;\n");
    for i in 0..110 {
        long_body.push_str(&format!("    total += {i};\n"));
    }
    long_body.push_str("    total\n}\n");
    let mut branchy = String::from("pub fn branchy(x: u32) -> u32 {\n    let mut total = x;\n");
    for i in 0..16 {
        branchy.push_str(&format!("    if x > {i} {{ total += 1; }}\n"));
    }
    branchy.push_str("    total\n}\n");
    let wide = "pub fn wide(a: u32, b: u32, c: u32, d: u32, e: u32, f: u32, g: u32, h: u32) -> u32 { a + b + c + d + e + f + g + h }\n";
    let work = format!("{long_body}{branchy}{wide}");
    write_crate(
        tmp.path(),
        &[("src/lib.rs", "pub mod work;\n"), ("src/work.rs", &work)],
    );
    let (ok, text) = deslop(tmp.path(), &["--lint", "complex-function"]);
    assert!(!ok, "complex functions should fail:\n{text}");
    assert!(text.contains("error[complex-function]"), "{text}");
    assert!(text.contains("long_fn"), "{text}");
    assert!(text.contains("branchy"), "{text}");
    assert!(text.contains("wide"), "{text}");
    let (ok, text) = deslop(
        tmp.path(),
        &[
            "--lint", "complex-function",
            "--max-fn-lines", "1000",
            "--max-fn-params", "20",
            "--max-fn-branches", "100",
        ],
    );
    assert!(ok, "raised thresholds should pass:\n{text}");
}

#[test]
fn complex_function_fan_out_is_reported() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut files: Vec<(String, String)> = Vec::new();
    let mut lib = String::from("pub mod hub;\n");
    let mut hub = String::from("pub fn gather() -> u32 {\n");
    for i in 0..8 {
        lib.push_str(&format!("pub mod spoke{i};\n"));
        files.push((format!("src/spoke{i}.rs"), "pub fn value() -> u32 { 1 }\n".into()));
        hub.push_str(&format!("    let v{i} = crate::spoke{i}::value();\n"));
    }
    hub.push_str("    v0 + v1 + v2 + v3 + v4 + v5 + v6 + v7\n}\n");
    files.push(("src/lib.rs".into(), lib));
    files.push(("src/hub.rs".into(), hub));
    let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    write_crate(tmp.path(), &refs);
    let (ok, text) = deslop(tmp.path(), &["--lint", "complex-function"]);
    assert!(!ok, "fan-out over 8 modules should fail:\n{text}");
    assert!(text.contains("gather"), "{text}");
    assert!(text.contains("modules"), "{text}");
}

#[test]
fn method_names_and_shadowed_locals_do_not_create_phantom_cycle() {
    // `user` never references `health`: it calls a same-named *method* on a
    // local type and uses a parameter that shadows the free fn's name.
    // Bare-identifier resolution used to invent a user -> health edge,
    // which with the real health -> user edge reported a false cycle.
    let tmp = tempfile::tempdir().expect("tempdir");
    write_crate(
        tmp.path(),
        &[
            ("src/lib.rs", "pub mod health;\npub mod user;\n"),
            (
                "src/health.rs",
                "pub fn check() -> u32 { crate::user::run() }\n",
            ),
            (
                "src/user.rs",
                "pub struct Local;\nimpl Local {\n    pub fn check(&self) -> u32 { 1 }\n}\npub fn run() -> u32 {\n    let local = Local;\n    let check = local.check();\n    check + 1\n}\n",
            ),
        ],
    );
    let (ok, text) = deslop(tmp.path(), &["--lint", "module-cycle"]);
    assert!(ok, "no real cycle exists:\n{text}");
}

#[test]
fn shallow_ignores_restricted_visibility_and_types_only_modules() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut bucket = String::new();
    for i in 0..9 {
        bucket.push_str(&format!("pub(super) fn op{i}() -> u32 {{ {i} }}\n"));
    }
    let mut types = String::new();
    for i in 0..9 {
        types.push_str(&format!("pub struct T{i} {{ pub value: u32 }}\n"));
    }
    write_crate(
        tmp.path(),
        &[
            ("src/lib.rs", "pub mod bucket;\npub mod types;\n"),
            ("src/bucket.rs", &bucket),
            ("src/types.rs", &types),
        ],
    );
    // `pub(super)` functions in a split bucket are not an external
    // interface, and a module that only defines types shows its vocabulary
    // by design.
    let (ok, text) = deslop(tmp.path(), &["--lint", "shallow-module"]);
    assert!(ok, "neither module is shallow in the interface sense:\n{text}");
}

#[test]
fn shallow_counts_private_submodules_as_hidden_depth() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut api = String::from("mod inner;\n");
    for i in 0..9 {
        api.push_str(&format!("pub fn op{i}() -> u32 {{ inner::work{i}() }}\n"));
    }
    let mut inner = String::new();
    for i in 0..12 {
        inner.push_str(&format!("pub(super) fn work{i}() -> u32 {{ {i} }}\n"));
    }
    write_crate(
        tmp.path(),
        &[
            ("src/lib.rs", "pub mod api;\n"),
            ("src/api.rs", &api),
            ("src/api/inner.rs", &inner),
        ],
    );
    // `api` shows 9 functions but hides a whole private submodule of
    // implementation behind them: that is a deep module, not a shallow one.
    let (ok, text) = deslop(tmp.path(), &["--lint", "shallow-module"]);
    assert!(ok, "private submodule depth should count as hidden:\n{text}");
}

#[test]
fn tokensave_index_supplies_edges_heuristics_miss() {
    // Needs the real tokensave indexer; covered everywhere by the pure
    // matcher unit tests, so skip when the binary is absent (CI).
    if Command::new("tokensave").arg("--version").output().is_err() {
        eprintln!("skipping: tokensave binary not on PATH");
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    write_crate(
        tmp.path(),
        &[
            (
                "src/lib.rs",
                "pub mod hub;\npub mod inner;\npub use inner::Engine;\n",
            ),
            (
                "src/inner.rs",
                "pub struct Engine;\nimpl Engine {\n    pub fn run() -> u32 { 7 }\n}\n",
            ),
            (
                "src/hub.rs",
                // `crate::Engine` only resolves through the re-export;
                // syn-only heuristics cannot attribute this to `inner`.
                "pub fn gather() -> u32 { crate::Engine::run() }\n",
            ),
        ],
    );
    let init = Command::new("tokensave")
        .arg("init")
        .current_dir(tmp.path())
        .output()
        .expect("run tokensave init");
    assert!(
        init.status.success(),
        "tokensave init failed:\n{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let (ok, text) = deslop(
        tmp.path(),
        &["--lint", "complex-function", "--max-fn-fanout", "0", "--no-tokensave"],
    );
    assert!(ok, "without tokensave the re-export edge is invisible:\n{text}");
    let (ok, text) = deslop(
        tmp.path(),
        &["--lint", "complex-function", "--max-fn-fanout", "0"],
    );
    assert!(!ok, "tokensave edge should attribute gather to inner:\n{text}");
    assert!(text.contains("gather"), "{text}");
}

#[test]
fn repeated_function_bodies_are_reported() {
    let tmp = tempfile::tempdir().expect("tempdir");
    // Same body shape in two modules; only local names and literals differ.
    let body_a = "pub fn summarize_a(values: &[u32]) -> u32 {\n    let mut total = 0u32;\n    let mut count = 0u32;\n    for value in values {\n        if *value > 10 {\n            total += value * 2;\n            count += 1;\n        } else {\n            total += value + 1;\n        }\n    }\n    if count > 0 { total / count.max(1) } else { total + 100 }\n}\n";
    let body_b = "pub fn summarize_b(items: &[u32]) -> u32 {\n    let mut sum = 0u32;\n    let mut seen = 0u32;\n    for item in items {\n        if *item > 99 {\n            sum += item * 2;\n            seen += 1;\n        } else {\n            sum += item + 1;\n        }\n    }\n    if seen > 0 { sum / seen.max(1) } else { sum + 7 }\n}\n";
    let different = "pub fn unique(x: u32) -> u32 {\n    let mut y = x;\n    while y > 3 {\n        y = y / 2 + 1;\n    }\n    y * 9\n}\n";
    write_crate(
        tmp.path(),
        &[
            ("src/lib.rs", "pub mod a;\npub mod b;\npub mod c;\n"),
            ("src/a.rs", body_a),
            ("src/b.rs", body_b),
            ("src/c.rs", different),
        ],
    );
    let (ok, text) = deslop(tmp.path(), &["--lint", "repetition", "--min-duplicate-tokens", "20"]);
    assert!(!ok, "repeated bodies should fail:\n{text}");
    assert!(text.contains("error[repetition]"), "{text}");
    assert!(text.contains("summarize_a"), "{text}");
    assert!(text.contains("summarize_b"), "{text}");
    assert!(!text.contains("unique"), "{text}");
    let (ok, text) = deslop(tmp.path(), &["--lint", "repetition", "--min-duplicate-tokens", "100000"]);
    assert!(ok, "huge threshold suppresses the report:\n{text}");
}

#[test]
fn binary_root_references_library_by_crate_name() {
    // A `src/bin` binary references its library by crate name (`demo::`),
    // not `crate::`. Without manifest-aware crate roots the edge is
    // invisible; with them, fan-out attributes `gather` to the library.
    let tmp = tempfile::tempdir().expect("tempdir");
    write_crate(
        tmp.path(),
        &[
            ("src/lib.rs", "pub mod engine;\n"),
            ("src/engine.rs", "pub fn run() -> u32 { 7 }\n"),
            (
                "src/bin/tool.rs",
                "pub fn gather() -> u32 { demo::engine::run() }\nfn main() { let _ = gather(); }\n",
            ),
        ],
    );
    let (ok, text) = deslop(
        tmp.path(),
        &["--lint", "complex-function", "--max-fn-fanout", "0", "--no-tokensave"],
    );
    assert!(!ok, "crate-name path should resolve to the library:\n{text}");
    assert!(text.contains("gather"), "{text}");
}

#[test]
fn workspace_members_get_their_own_crate_roots() {
    // Two member crates, each with a same-named module. Module identity
    // must be per-crate (`alpha::engine` vs `beta::engine`), so a cycle
    // inside one member is not merged with namesakes in the other.
    let tmp = tempfile::tempdir().expect("tempdir");
    fs::write(
        tmp.path().join("Cargo.toml"),
        "[workspace]\nmembers = [\"alpha\", \"beta\"]\nresolver = \"2\"\n",
    )
    .expect("write workspace manifest");
    for (member, other) in [("alpha", "kinds"), ("beta", "socket")] {
        let dir = tmp.path().join(member);
        fs::create_dir_all(dir.join("src")).expect("mkdir member");
        fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname = \"{member}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
        )
        .expect("write member manifest");
        fs::write(dir.join("src/lib.rs"), format!("pub mod {other};\npub mod engine;\n"))
            .expect("write member lib");
        fs::write(
            dir.join("src/engine.rs"),
            format!("use crate::{other}::Thing;\npub fn go() -> u32 {{ Thing::value() }}\n"),
        )
        .expect("write member engine");
        fs::write(
            dir.join(format!("src/{other}.rs")),
            "use crate::engine::go;\npub struct Thing;\nimpl Thing { pub fn value() -> u32 { let _ = go; 1 } }\n",
        )
        .expect("write member other");
    }
    let diags = r2factor::deslop::check(tmp.path(), &r2factor::deslop::DeslopOptions {
        lints: Some([r2factor::deslop::Lint::ModuleCycle].into_iter().collect()),
        ..Default::default()
    })
    .expect("library deslop check");
    let keys: Vec<&str> = diags.iter().map(|d| d.key.as_str()).collect();
    assert_eq!(diags.len(), 2, "one cycle per member crate: {keys:?}");
    assert!(keys.iter().any(|k| k.contains("alpha::")), "{keys:?}");
    assert!(keys.iter().any(|k| k.contains("beta::")), "{keys:?}");
}

#[test]
fn warn_severity_reports_without_failing() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut store = String::new();
    for i in 0..9 {
        store.push_str(&format!("pub fn op{i}() -> u32 {{ {i} }}\n"));
    }
    write_crate(
        tmp.path(),
        &[("src/lib.rs", "pub mod store;\n"), ("src/store.rs", &store)],
    );
    let (ok, text) = deslop(tmp.path(), &["--warn", "shallow-module"]);
    assert!(ok, "warn-only diagnostics should not fail:\n{text}");
    assert!(text.contains("warning[shallow-module]"), "{text}");
    assert!(!text.contains("error[shallow-module]"), "{text}");
    let (ok, text) = deslop(tmp.path(), &["--warn", "shallow-module", "--deny", "shallow-module"]);
    assert!(!ok, "conflicting severities should be an error:\n{text}");
    assert!(text.contains("both"), "{text}");
    // Library view: severity is stamped on diagnostics.
    let diags = r2factor::deslop::check(
        tmp.path(),
        &r2factor::deslop::DeslopOptions {
            severities: [(r2factor::deslop::Lint::ShallowModule, r2factor::deslop::Severity::Warn)]
                .into_iter()
                .collect(),
            lints: Some([r2factor::deslop::Lint::ShallowModule].into_iter().collect()),
            ..Default::default()
        },
    )
    .expect("library deslop check");
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0].severity, r2factor::deslop::Severity::Warn);
}

fn write_long_crate(tmp: &tempfile::TempDir) {
    let mut big = String::new();
    for i in 0..6 {
        big.push_str(&format!(
            "pub struct Thing{i} {{\n    pub value: u32,\n    pub extra: u32,\n}}\n\npub fn make{i}() -> Thing{i} {{\n    Thing{i} {{ value: {i}, extra: {i} + 1 }}\n}}\n\n"
        ));
    }
    write_crate(
        tmp.path(),
        &[("src/lib.rs", "pub mod big;\n"), ("src/big.rs", &big)],
    );
}

#[test]
fn fix_preview_lists_split_without_writing() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_long_crate(&tmp);
    let big_path = tmp.path().join("src/big.rs");
    let before = fs::read_to_string(&big_path).expect("read big.rs");

    let (ok, text) = deslop(tmp.path(), &["--lint", "long-file", "--max-lines", "25", "--fix"]);
    assert!(!ok, "preview does not apply, errors remain:\n{text}");
    assert!(text.contains("would run: r2factor split"), "{text}");
    assert!(!tmp.path().join("src/big").exists(), "preview must not split");
    assert_eq!(fs::read_to_string(&big_path).expect("re-read big.rs"), before);

    // The fix action is machine-readable in JSON.
    let out = Command::new(BIN)
        .arg("deslop")
        .arg(tmp.path())
        .args(["--lint", "long-file", "--max-lines", "25", "--json"])
        .output()
        .expect("run deslop --json");
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).expect("valid JSON");
    let argv = value["diagnostics"][0]["fix"]["argv"]
        .as_array()
        .expect("fix argv array");
    let argv: Vec<&str> = argv.iter().filter_map(|v| v.as_str()).collect();
    assert_eq!(argv[..3], ["r2factor", "split", "src/big.rs"], "{argv:?}");
    assert_eq!(value["diagnostics"][0]["fix"]["executable"], true, "{value}");
}

#[test]
fn fix_write_splits_long_file_and_reports_fixed() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_long_crate(&tmp);
    let (ok, text) = deslop(
        tmp.path(),
        &["--lint", "long-file", "--max-lines", "25", "--fix", "--write"],
    );
    assert!(ok, "after fixing, long-file should pass:\n{text}");
    assert!(tmp.path().join("src/big").is_dir(), "split output: {text}");
    assert!(tmp.path().join("src/big.rs.bak").exists(), "backup kept: {text}");
    assert!(text.contains("fixed 1 diagnostic"), "{text}");
}

#[test]
fn resolution_mode_is_stamped_and_baseline_records_it() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut store = String::new();
    for i in 0..9 {
        store.push_str(&format!("pub fn op{i}() -> u32 {{ {i} }}\n"));
    }
    write_crate(
        tmp.path(),
        &[("src/lib.rs", "pub mod store;\n"), ("src/store.rs", &store)],
    );
    // No .tokensave under the fixture: resolution is heuristic and the
    // report says so, whatever the host machine has indexed elsewhere.
    let out = Command::new(BIN)
        .arg("deslop")
        .arg(tmp.path())
        .args(["--lint", "shallow-module", "--json"])
        .output()
        .expect("run deslop --json");
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).expect("valid JSON");
    assert_eq!(value["resolution"]["mode"], "heuristic", "{value}");
    assert_eq!(value["resolution"]["stale"], false, "{value}");

    let allow = tmp.path().join(".deslop.allow");
    let allow_arg = allow.to_str().expect("utf8").to_string();
    let (ok, text) = deslop(tmp.path(), &["--update-allow", &allow_arg]);
    assert!(ok, "{text}");
    let written = fs::read_to_string(&allow).expect("read allow");
    assert!(written.contains("# resolution: heuristic"), "{written}");

    // Same mode: no mismatch warning.
    let (ok, text) = deslop(tmp.path(), &["--allow", &allow_arg]);
    assert!(ok, "{text}");
    assert!(!text.contains("baseline was generated"), "{text}");

    // A baseline recorded under the other mode warns instead of silently
    // comparing incomparable diagnostic sets.
    fs::write(&allow, written.replace("# resolution: heuristic", "# resolution: tokensave"))
        .expect("rewrite allow");
    let (ok, text) = deslop(tmp.path(), &["--allow", &allow_arg]);
    assert!(ok, "mismatch warns but still applies the baseline:\n{text}");
    assert!(text.contains("baseline was generated with tokensave resolution"), "{text}");
}
