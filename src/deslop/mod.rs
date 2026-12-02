//! Architectural lints for Rust workspaces, in the spirit of
//! [deslop-please](https://github.com/deterministic-machines/deslop-please)
//! (MIT): deep modules, narrow interfaces, after *A Philosophy of Software
//! Design*. This is a clean-room reimplementation of the lint ideas over
//! r2factor's own syn-based model — no upstream code is used. Semantics
//! therefore differ in detail: name resolution is heuristic (imports, then
//! same-module, then globally unique names), and ancestor/descendant module
//! references never count toward `module-cycle` because facades and
//! `super::` uses make them normal in Rust.

mod graph;
mod lints;
mod model;
mod semantic;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Lint {
    ModuleCycle,
    Tangle,
    FieldLeak,
    ShallowModule,
    WideDirectory,
    LongFile,
    PassThrough,
    VagueName,
    ComplexFunction,
    Repetition,
}

impl Lint {
    pub fn name(self) -> &'static str {
        match self {
            Lint::ModuleCycle => "module-cycle",
            Lint::Tangle => "tangle",
            Lint::FieldLeak => "field-leak",
            Lint::ShallowModule => "shallow-module",
            Lint::WideDirectory => "wide-directory",
            Lint::LongFile => "long-file",
            Lint::PassThrough => "pass-through",
            Lint::VagueName => "vague-name",
            Lint::ComplexFunction => "complex-function",
            Lint::Repetition => "repetition",
        }
    }

    pub fn parse(name: &str) -> Option<Lint> {
        match name {
            "module-cycle" => Some(Lint::ModuleCycle),
            "tangle" => Some(Lint::Tangle),
            "field-leak" => Some(Lint::FieldLeak),
            "shallow-module" => Some(Lint::ShallowModule),
            "wide-directory" => Some(Lint::WideDirectory),
            "long-file" => Some(Lint::LongFile),
            "pass-through" => Some(Lint::PassThrough),
            "vague-name" => Some(Lint::VagueName),
            "complex-function" => Some(Lint::ComplexFunction),
            "repetition" => Some(Lint::Repetition),
            _ => None,
        }
    }

    pub fn all() -> &'static [Lint] {
        &[
            Lint::ModuleCycle,
            Lint::Tangle,
            Lint::FieldLeak,
            Lint::ShallowModule,
            Lint::WideDirectory,
            Lint::LongFile,
            Lint::PassThrough,
            Lint::VagueName,
            Lint::ComplexFunction,
            Lint::Repetition,
        ]
    }
}

/// How a diagnostic is reported and whether it fails the run. Every lint
/// is an error unless demoted with `--warn` (or promoted back with
/// `--deny`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warn,
}

impl Severity {
    pub fn name(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warn => "warning",
        }
    }
}

/// A machine-readable guided fix: the command that resolves the shape.
/// Only fixes backed by a safe engine are `executable`; the rest are
/// advisory analysis commands listed in previews but never run.
#[derive(Debug, Clone, Serialize)]
pub struct FixAction {
    pub argv: Vec<String>,
    pub executable: bool,
}

/// How references were resolved for a run. Results legitimately differ
/// between modes, so every report and baseline records which one
/// produced it instead of silently mixing incomparable diagnostic sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ResolutionMode {
    /// A tokensave index supplied semantic edges.
    Tokensave,
    /// Syntactic heuristics only (no usable index).
    Heuristic,
}

impl ResolutionMode {
    pub fn name(self) -> &'static str {
        match self {
            ResolutionMode::Tokensave => "tokensave",
            ResolutionMode::Heuristic => "heuristic",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct ResolutionInfo {
    pub mode: ResolutionMode,
    pub semantic_edges: usize,
    /// The index predates the newest checked source file, so semantic
    /// data may be missing or wrong for recent changes.
    pub stale: bool,
    pub index_updated: Option<u64>,
}

impl Default for ResolutionInfo {
    fn default() -> Self {
        Self {
            mode: ResolutionMode::Heuristic,
            semantic_edges: 0,
            stale: false,
            index_updated: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub lint: Lint,
    pub severity: Severity,
    /// Stable allow-list key, without the lint prefix.
    pub key: String,
    pub message: String,
    pub file: Option<String>,
    pub line: u32,
    pub notes: Vec<String>,
    /// The suggested next step, naming the r2factor command that resolves
    /// this shape when one applies.
    pub suggestion: Option<String>,
    pub fix: Option<FixAction>,
}

impl Diagnostic {
    /// The full allow-list entry: `<lint>:<key>`.
    pub fn allow_key(&self) -> String {
        format!("{}:{}", self.lint.name(), self.key)
    }
}

#[derive(Debug, Clone)]
pub struct DeslopOptions {
    pub max_lines: usize,
    pub max_dir_members: usize,
    /// Largest interface that needs no justification.
    pub max_interface: usize,
    /// Largest tangle that needs no justification.
    pub max_tangle: usize,
    /// Longest function body, in lines, that needs no justification.
    pub max_fn_lines: usize,
    /// Most parameters a function takes without justification.
    pub max_fn_params: usize,
    /// Most branches (`if`/`match` arms/loops/`&&`/`||`) in one function.
    pub max_fn_branches: usize,
    /// Most other modules one function may reach into.
    pub max_fn_fanout: usize,
    /// Smallest body, in normalized tokens, that counts as repetition.
    pub min_duplicate_tokens: usize,
    /// Per-lint severity overrides; absent lints are errors.
    pub severities: BTreeMap<Lint, Severity>,
    /// Fold tokensave semantic edges into resolution when an index exists.
    pub use_tokensave: bool,
    /// Lints to run; `None` runs all of them.
    pub lints: Option<BTreeSet<Lint>>,
}

impl Default for DeslopOptions {
    fn default() -> Self {
        Self {
            max_lines: 2_000,
            max_dir_members: 15,
            max_interface: 7,
            max_tangle: 7,
            max_fn_lines: 100,
            max_fn_params: 7,
            max_fn_branches: 15,
            max_fn_fanout: 7,
            min_duplicate_tokens: 50,
            severities: BTreeMap::new(),
            use_tokensave: true,
            lints: None,
        }
    }
}

/// Diagnostics plus how they were resolved.
#[derive(Debug, Clone)]
pub struct CheckReport {
    pub diagnostics: Vec<Diagnostic>,
    pub resolution: ResolutionInfo,
}

/// Run every enabled lint over the Rust workspace at `path`. When
/// `opts.use_tokensave` is set (the default) and a `.tokensave/` index is
/// found, its semantic edges augment syntactic resolution; any failure to
/// open or read the index degrades to heuristics with a stderr warning.
pub fn check(path: &Path, opts: &DeslopOptions) -> Result<Vec<Diagnostic>> {
    Ok(check_with_report(path, opts)?.diagnostics)
}

pub fn check_with_report(path: &Path, opts: &DeslopOptions) -> Result<CheckReport> {
    if !path.exists() {
        bail!("deslop: {} does not exist", path.display());
    }
    let mut model = model::build(path)?;
    let resolution = if opts.use_tokensave {
        let base = model.base.clone();
        semantic::try_augment(&mut model, &base)
    } else {
        ResolutionInfo::default()
    };
    let mut diagnostics = lints::check(&model, opts);
    for diagnostic in &mut diagnostics {
        if let Some(severity) = opts.severities.get(&diagnostic.lint) {
            diagnostic.severity = *severity;
        }
    }
    Ok(CheckReport { diagnostics, resolution })
}

/// Parse a comma-separated lint filter such as `tangle,long-file`.
pub fn parse_lint_filter(value: &str) -> Result<BTreeSet<Lint>> {
    let mut out = BTreeSet::new();
    for name in value.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        let lint = Lint::parse(name).ok_or_else(|| {
            anyhow::anyhow!(
                "unknown lint `{name}`; expected one of: {}",
                Lint::all().iter().map(|l| l.name()).collect::<Vec<_>>().join(", ")
            )
        })?;
        out.insert(lint);
    }
    if out.is_empty() {
        bail!("empty lint filter");
    }
    Ok(out)
}

/// Merge `--warn`/`--deny` lint lists into per-lint severity overrides.
pub fn severity_overrides(
    warn: Option<&str>,
    deny: Option<&str>,
) -> Result<BTreeMap<Lint, Severity>> {
    let mut out: BTreeMap<Lint, Severity> = BTreeMap::new();
    for (list, severity) in [(warn, Severity::Warn), (deny, Severity::Error)] {
        let Some(list) = list else { continue };
        for lint in parse_lint_filter(list)? {
            if let Some(previous) = out.insert(lint, severity)
                && previous != severity
            {
                bail!("lint `{}` is given as both --warn and --deny", lint.name());
            }
        }
    }
    Ok(out)
}

/// Whether any diagnostic is error-severity (so the run should fail).
pub fn has_errors(diagnostics: &[Diagnostic]) -> bool {
    diagnostics.iter().any(|d| d.severity == Severity::Error)
}

// ---------------------------------------------------------------------------
// Allow list: one `<lint>:<key>` per line, `#` comments.

/// A parsed allow list: suppressed keys plus the resolution mode the
/// baseline was generated with, when recorded.
#[derive(Debug, Clone, Default)]
pub struct AllowList {
    pub keys: BTreeSet<String>,
    pub resolution: Option<String>,
}

pub fn read_allow_file(path: &Path) -> Result<AllowList> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("read allow file {}", path.display()))?;
    let mut allow = AllowList::default();
    for line in text.lines().map(str::trim) {
        if let Some(mode) = line.strip_prefix("# resolution:") {
            allow.resolution = Some(mode.trim().to_string());
        } else if !line.is_empty() && !line.starts_with('#') {
            allow.keys.insert(line.to_string());
        }
    }
    Ok(allow)
}

pub fn read_allow(path: &Path) -> Result<BTreeSet<String>> {
    Ok(read_allow_file(path)?.keys)
}

pub fn write_allow(
    path: &Path,
    diagnostics: &[Diagnostic],
    resolution: Option<&ResolutionInfo>,
) -> Result<()> {
    let mut keys: Vec<String> = diagnostics.iter().map(Diagnostic::allow_key).collect();
    keys.sort();
    let mut out = String::from("# r2factor deslop allow list: existing debt, one entry per line.\n");
    if let Some(resolution) = resolution {
        out.push_str(&format!("# resolution: {}\n", resolution.mode.name()));
    }
    for key in keys {
        out.push_str(&key);
        out.push('\n');
    }
    std::fs::write(path, out).with_context(|| format!("write allow file {}", path.display()))
}

/// Split diagnostics into (active, fixed-allow count) under an allow list.
pub fn apply_allow(diagnostics: Vec<Diagnostic>, allow: &BTreeSet<String>) -> (Vec<Diagnostic>, usize) {
    let present: BTreeSet<String> = diagnostics.iter().map(Diagnostic::allow_key).collect();
    let fixed = allow.iter().filter(|key| !present.contains(*key)).count();
    let active = diagnostics
        .into_iter()
        .filter(|d| !allow.contains(&d.allow_key()))
        .collect();
    (active, fixed)
}

// ---------------------------------------------------------------------------
// Output formats.

pub fn render_text(diagnostics: &[Diagnostic], fixed_allowed: usize) -> String {
    render_text_inner(diagnostics, fixed_allowed, None)
}

pub fn render_text_report(report: &CheckReport, fixed_allowed: usize) -> String {
    render_text_inner(&report.diagnostics, fixed_allowed, Some(&report.resolution))
}

fn render_text_inner(
    diagnostics: &[Diagnostic],
    fixed_allowed: usize,
    resolution: Option<&ResolutionInfo>,
) -> String {
    let mut out = String::new();
    for diagnostic in diagnostics {
        out.push_str(&format!(
            "{}[{}]: {}\n",
            diagnostic.severity.name(),
            diagnostic.lint.name(),
            diagnostic.message
        ));
        if let Some(file) = &diagnostic.file {
            out.push_str(&format!("  --> {file}:{}:1\n", diagnostic.line));
        }
        for note in &diagnostic.notes {
            out.push_str(&format!("  = note: {note}\n"));
        }
        if let Some(suggestion) = &diagnostic.suggestion {
            out.push_str(&format!("  = help: {suggestion}\n"));
        }
        out.push('\n');
    }
    if fixed_allowed > 0 {
        out.push_str(&format!("{fixed_allowed} allow-list entries no longer match anything (fixed).\n"));
    }
    if let Some(resolution) = resolution {
        out.push_str(&format!(
            "resolution: {}{}\n",
            resolution.mode.name(),
            if resolution.stale { " (stale index)" } else { "" }
        ));
    }
    let errors = diagnostics.iter().filter(|d| d.severity == Severity::Error).count();
    let warnings = diagnostics.len() - errors;
    match (errors, warnings) {
        (0, 0) => out.push_str("r2factor deslop: no errors\n"),
        (0, w) => out.push_str(&format!("r2factor deslop: {w} warning(s)\n")),
        (e, 0) => out.push_str(&format!("r2factor deslop: {e} error(s)\n")),
        (e, w) => out.push_str(&format!("r2factor deslop: {e} error(s), {w} warning(s)\n")),
    }
    out
}

pub fn render_json(diagnostics: &[Diagnostic], fixed_allowed: usize) -> String {
    render_json_inner(diagnostics, fixed_allowed, None)
}

pub fn render_json_report(report: &CheckReport, fixed_allowed: usize) -> String {
    render_json_inner(&report.diagnostics, fixed_allowed, Some(&report.resolution))
}

fn render_json_inner(
    diagnostics: &[Diagnostic],
    fixed_allowed: usize,
    resolution: Option<&ResolutionInfo>,
) -> String {
    let errors = diagnostics.iter().filter(|d| d.severity == Severity::Error).count();
    let value = serde_json::json!({
        "tool": "r2factor deslop",
        "resolution": resolution.map(|r| serde_json::json!({
            "mode": r.mode.name(),
            "semantic_edges": r.semantic_edges,
            "stale": r.stale,
            "index_updated": r.index_updated,
        })),
        "errors": errors,
        "warnings": diagnostics.len() - errors,
        "fixed_allowed": fixed_allowed,
        "diagnostics": diagnostics.iter().map(|d| serde_json::json!({
            "lint": d.lint.name(),
            "severity": d.severity.name(),
            "key": d.key,
            "message": d.message,
            "file": d.file,
            "line": d.line,
            "notes": d.notes,
            "suggestion": d.suggestion,
            "fix": d.fix,
        })).collect::<Vec<_>>(),
    });
    serde_json::to_string_pretty(&value).unwrap_or_default() + "\n"
}

pub fn render_sarif(diagnostics: &[Diagnostic]) -> String {
    let mut rules: Vec<serde_json::Value> = Vec::new();
    for lint in Lint::all() {
        if diagnostics.iter().any(|d| d.lint == *lint) {
            rules.push(serde_json::json!({
                "id": lint.name(),
                "name": lint.name(),
                "shortDescription": { "text": lint.name() },
            }));
        }
    }
    let results: Vec<serde_json::Value> = diagnostics
        .iter()
        .map(|d| {
            let mut result = serde_json::json!({
                "ruleId": d.lint.name(),
                "level": if d.severity == Severity::Error { "error" } else { "warning" },
                "message": { "text": d.message },
            });
            if let Some(file) = &d.file {
                result["locations"] = serde_json::json!([{
                    "physicalLocation": {
                        "artifactLocation": { "uri": file },
                        "region": { "startLine": d.line.max(1) },
                    }
                }]);
            }
            result
        })
        .collect();
    let value = serde_json::json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": { "driver": { "name": "r2factor deslop", "rules": rules } },
            "results": results,
        }],
    });
    serde_json::to_string_pretty(&value).unwrap_or_default() + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lint_names_round_trip() {
        for lint in Lint::all() {
            assert_eq!(Lint::parse(lint.name()), Some(*lint));
        }
        assert_eq!(Lint::parse("cobol"), None);
    }

    #[test]
    fn allow_round_trip() {
        let diagnostics = vec![Diagnostic {
            lint: Lint::LongFile,
            severity: Severity::Error,
            key: "src/big.rs".into(),
            message: "long".into(),
            file: Some("src/big.rs".into()),
            line: 1,
            notes: Vec::new(),
            suggestion: None,
            fix: None,
        }];
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("allow");
        write_allow(&path, &diagnostics, None).expect("write allow");
        let allow = read_allow(&path).expect("read allow");
        let (active, fixed) = apply_allow(diagnostics, &allow);
        assert!(active.is_empty());
        assert_eq!(fixed, 0);
    }
}
