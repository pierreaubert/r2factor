//! MCP (Model Context Protocol) server for r2factor. Speaks newline-
//! delimited JSON-RPC 2.0 over stdio so an AI agent (Claude Code, an MCP-
//! aware IDE, …) can discover and invoke r2factor's split pipeline as
//! first-class tools.
//!
//! The core tools are:
//!   * `split_dry_run` — analyze a file, return the proposed plan and
//!     cohesion report as JSON.
//!   * `split_write` — actually materialize the split (destructive: takes
//!     a `force` flag).
//!   * `consolidate_*` — merge a facade + sub-files into inline modules.
//!   * `flatten_*` — dissolve those inline modules into one scope.
//!
//! The protocol stream lives on stdout; logs and diagnostics go to stderr,
//! which most MCP clients display in a separate channel.

use anyhow::Result;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

const PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "r2factor";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn serve() -> Result<()> {
    let stdin = std::io::stdin();
    let mut stdin = BufReader::new(stdin.lock());
    let stdout = std::io::stdout();
    let mut stdout = stdout.lock();

    let mut line = String::new();
    loop {
        line.clear();
        let n = stdin.read_line(&mut line)?;
        if n == 0 {
            return Ok(()); // EOF — client closed the pipe.
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(resp) = handle_message(trimmed) {
            stdout.write_all(resp.as_bytes())?;
            stdout.write_all(b"\n")?;
            stdout.flush()?;
        }
    }
}

/// Top-level dispatch. Returns the response JSON to write, or `None` when
/// the inbound message was a notification (no id, no response expected).
fn handle_message(line: &str) -> Option<String> {
    let req: serde_json::Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return Some(error_response(
                serde_json::Value::Null,
                -32700,
                &format!("parse error: {e}"),
            ));
        }
    };
    let id = req.get("id").cloned().unwrap_or(serde_json::Value::Null);
    let is_notification = req.get("id").is_none();
    let method = match req.get("method").and_then(|m| m.as_str()) {
        Some(m) => m,
        None => return Some(error_response(id, -32600, "missing method")),
    };
    let params = req
        .get("params")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));

    // Notifications (e.g. `notifications/initialized`) never get a reply
    // even on error — per JSON-RPC 2.0.
    if is_notification {
        return None;
    }

    let result = match method {
        "initialize" => Ok(handle_initialize(&params)),
        "tools/list" => Ok(handle_tools_list()),
        "tools/call" => handle_tools_call(params),
        // `ping` is a common MCP keepalive; reply with empty result.
        "ping" => Ok(serde_json::json!({})),
        _ => Err(format!("unknown method: {method}")),
    };
    match result {
        Ok(v) => Some(success_response(id, v)),
        Err(e) => Some(error_response(id, -32603, &e)),
    }
}

fn success_response(id: serde_json::Value, result: serde_json::Value) -> String {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
    .to_string()
}

fn error_response(id: serde_json::Value, code: i32, message: &str) -> String {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    })
    .to_string()
}

fn handle_initialize(_params: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION },
    })
}

fn handle_tools_list() -> serde_json::Value {
    serde_json::json!({
        "tools": [
            discover_descriptor(),
            spec_validate_descriptor(),
            plan_descriptor(),
            refactor_plan_descriptor(),
            refactor_preview_descriptor(),
            refactor_write_descriptor(),
            refactor_rollback_descriptor(),
            split_dry_run_descriptor(),
            split_write_descriptor(),
            combine_dry_run_descriptor(),
            combine_write_descriptor(),
            combine_suggest_descriptor(),
            check_descriptor(),
            deslop_check_descriptor(),
            backups_list_descriptor(),
            backup_restore_descriptor(),
            consolidate_dry_run_descriptor(),
            consolidate_write_descriptor(),
            flatten_dry_run_descriptor(),
            flatten_write_descriptor(),
        ],
    })
}

fn discover_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "discover",
        "description": "Walk a directory tree, discover all .rs files, parse them, and return a global item index plus a unified reference graph. Non-destructive — no files are touched. This is the foundation for whole-codebase refactoring.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Absolute or cwd-relative path to a directory to scan. Defaults to cwd.",
                },
                "use_tokensave": {
                    "type": "boolean",
                    "description": "If true and a .tokensave/ database is found, fold in cross-file semantic edges. Defaults to true.",
                },
            },
        },
    })
}

fn tool_discover(args: &serde_json::Value) -> Result<String, String> {
    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let use_tokensave = args
        .get("use_tokensave")
        .and_then(|b| b.as_bool())
        .unwrap_or(true);
    let disc = crate::discover::discover_dir(Path::new(path), use_tokensave)
        .map_err(|e| format!("discover {path}: {e}"))?;
    serde_json::to_string_pretty(&disc).map_err(|e| e.to_string())
}

fn spec_validate_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "spec_validate",
        "description": "Validate an architecture spec file (JSON or YAML) and report structural errors, duplicate modules, invalid visibility values, and malformed regex patterns.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "spec": {
                    "type": "string",
                    "description": "Absolute or cwd-relative path to the spec file.",
                },
            },
            "required": ["spec"],
        },
    })
}

fn tool_spec_validate(args: &serde_json::Value) -> Result<String, String> {
    let spec_path = require_string(args, "spec")?;
    let spec = crate::spec::parse_spec(Path::new(&spec_path))
        .map_err(|e| format!("parse spec {spec_path}: {e}"))?;
    let report = crate::spec::validate(&spec);
    serde_json::to_string_pretty(&serde_json::json!({
        "valid": report.is_valid(),
        "errors": report.errors,
        "warnings": report.warnings,
    }))
    .map_err(|e| e.to_string())
}

fn plan_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "plan",
        "description": "Build a global refactoring plan from an architecture spec and a codebase directory. Matches items against spec patterns, clusters unmatched items by call-graph, detects boundary violations, and returns the planned assignments + operations. Non-destructive.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "spec": {
                    "type": "string",
                    "description": "Absolute or cwd-relative path to the architecture spec file (JSON or YAML).",
                },
                "path": {
                    "type": "string",
                    "description": "Directory to discover. Defaults to cwd.",
                },
                "use_tokensave": {
                    "type": "boolean",
                    "description": "If true and a .tokensave/ database is found, fold in cross-file semantic edges. Defaults to true.",
                },
            },
            "required": ["spec"],
        },
    })
}

fn tool_plan(args: &serde_json::Value) -> Result<String, String> {
    let spec_path = require_string(args, "spec")?;
    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let use_tokensave = args
        .get("use_tokensave")
        .and_then(|b| b.as_bool())
        .unwrap_or(true);

    let spec = crate::spec::parse_spec(Path::new(&spec_path))
        .map_err(|e| format!("parse spec {spec_path}: {e}"))?;
    let report = crate::spec::validate(&spec);
    if !report.is_valid() {
        return Err(format!("spec is invalid: {}", report.errors.join("; ")));
    }

    let disc = crate::discover::discover_dir(Path::new(path), use_tokensave)
        .map_err(|e| format!("discover {path}: {e}"))?;
    let plan = crate::global_plan::build_plan(&disc, &spec);
    serde_json::to_string_pretty(&serde_json::json!({
        "assignments": plan.assignments,
        "violations": plan.violations,
        "operations": plan.operations,
    }))
    .map_err(|e| e.to_string())
}

fn refactor_plan_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "refactor_plan",
        "description": "Build a typed whole-codebase migration plan with workspace ownership, symbol evidence, diagnostics, exact edit intents, and safety status. Non-destructive.",
        "inputSchema": refactor_schema(false, false),
    })
}

fn refactor_preview_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "refactor_preview",
        "description": "Apply a whole-codebase refactor plan to a temporary copy and run parse/cargo checks. Non-destructive.",
        "inputSchema": refactor_schema(false, false),
    })
}

fn refactor_write_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "refactor_write",
        "description": "Write a whole-codebase refactor only after temp preview/checks pass. Requires confirm=true and creates a rollback manifest.",
        "inputSchema": refactor_schema(true, false),
    })
}

fn refactor_rollback_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "refactor_rollback",
        "description": "Restore files from a .r2factor-refactor-manifest.json produced by refactor_write.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "manifest": { "type": "string", "description": "Path to the write manifest." }
            },
            "required": ["manifest"],
        },
    })
}

fn refactor_schema(confirm: bool, llm: bool) -> serde_json::Value {
    let mut props = serde_json::json!({
        "spec": { "type": "string", "description": "Architecture spec file (JSON or YAML)." },
        "path": { "type": "string", "description": "Workspace or package root. Defaults to cwd." },
        "use_tokensave": { "type": "boolean", "description": "Use tokensave semantic evidence when available. Defaults to true." },
        "use_rg_candidates": { "type": "boolean", "description": "Use rg as a text candidate finder. Defaults to true." },
        "run_full_tests": { "type": "boolean", "description": "Run cargo test for affected packages after mandatory cargo check. Defaults to false." },
    });
    if confirm {
        props["confirm"] = serde_json::json!({
            "type": "boolean",
            "description": "Must be true for refactor_write."
        });
    }
    if llm {
        props["llm"] = serde_json::json!({ "type": "boolean" });
    }
    serde_json::json!({
        "type": "object",
        "properties": props,
        "required": ["spec"],
    })
}

fn refactor_options(
    args: &serde_json::Value,
    mode: crate::refactor::RefactorMode,
) -> crate::refactor::RefactorOptions {
    crate::refactor::RefactorOptions {
        use_tokensave: args
            .get("use_tokensave")
            .and_then(|b| b.as_bool())
            .unwrap_or(true),
        require_tokensave_for_rewrites: true,
        use_rg_candidates: args
            .get("use_rg_candidates")
            .and_then(|b| b.as_bool())
            .unwrap_or(true),
        llm: None,
        run_full_tests: args
            .get("run_full_tests")
            .and_then(|b| b.as_bool())
            .unwrap_or(false),
        mode,
    }
}

fn tool_refactor_plan(args: &serde_json::Value) -> Result<String, String> {
    let spec_path = require_string(args, "spec")?;
    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let spec = crate::spec::parse_spec(Path::new(spec_path))
        .map_err(|e| format!("parse spec {spec_path}: {e}"))?;
    let opts = refactor_options(args, crate::refactor::RefactorMode::Plan);
    let report = crate::refactor::refactor_plan(Path::new(path), &spec, &opts)
        .map_err(|e| format!("refactor plan: {e}"))?;
    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())
}

fn tool_refactor_preview(args: &serde_json::Value) -> Result<String, String> {
    let spec_path = require_string(args, "spec")?;
    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let spec = crate::spec::parse_spec(Path::new(spec_path))
        .map_err(|e| format!("parse spec {spec_path}: {e}"))?;
    let opts = refactor_options(args, crate::refactor::RefactorMode::Preview);
    let report = crate::refactor::refactor_preview(Path::new(path), &spec, &opts)
        .map_err(|e| format!("refactor preview: {e}"))?;
    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())
}

fn tool_refactor_write(args: &serde_json::Value) -> Result<String, String> {
    if !args
        .get("confirm")
        .and_then(|b| b.as_bool())
        .unwrap_or(false)
    {
        return Err("refactor_write requires confirm=true".to_string());
    }
    let spec_path = require_string(args, "spec")?;
    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let spec = crate::spec::parse_spec(Path::new(spec_path))
        .map_err(|e| format!("parse spec {spec_path}: {e}"))?;
    let opts = refactor_options(args, crate::refactor::RefactorMode::Write);
    let report = crate::refactor::refactor_write(Path::new(path), &spec, &opts)
        .map_err(|e| format!("refactor write: {e}"))?;
    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())
}

fn tool_refactor_rollback(args: &serde_json::Value) -> Result<String, String> {
    let manifest = require_string(args, "manifest")?;
    let report = crate::refactor::refactor_rollback_manifest(Path::new(manifest))
        .map_err(|e| format!("refactor rollback: {e}"))?;
    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())
}

fn split_dry_run_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "split_dry_run",
        "description": "Analyze a large .rs file and return r2factor's proposed split: which items go into which sub-modules, the rationale per item, and a cohesion score (intra- vs cross-bucket refs). Non-destructive — no files are touched. Use this first to preview, then call `split_write` to commit.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "file": {
                    "type": "string",
                    "description": "Absolute or cwd-relative path to a .rs file. Supports regular modules, crate roots such as main.rs/lib.rs, and mod.rs.",
                },
                "use_tokensave": {
                    "type": "boolean",
                    "description": "If true and a .tokensave/ database is found in an ancestor directory, fold in cross-symbol edges for better clustering. Defaults to true.",
                },
                "llm": { "type": "boolean", "description": "Run the optional LLM advisor pass before returning the plan." },
                "llm_endpoint": { "type": "string", "description": "OpenAI-compatible chat completions endpoint." },
                "llm_model": { "type": "string", "description": "LLM model name." },
                "llm_api_key": { "type": "string", "description": "Bearer token for hosted endpoints." },
            },
            "required": ["file"],
        },
    })
}

fn split_write_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "split_write",
        "description": "DESTRUCTIVE: replace the input .rs file with a facade module and write the proposed sub-modules. Normal files use a sibling directory, lib.rs uses lib/, and mod.rs writes beside the facade. The original is backed up to <file>.bak. Run `split_dry_run` first to preview.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "file": { "type": "string" },
                "force": {
                    "type": "boolean",
                    "description": "Overwrite an existing target directory and purge its stale .rs files. Use with care. Defaults to false.",
                },
                "use_tokensave": { "type": "boolean" },
                "max_lines": {
                    "type": "integer",
                    "description": "Recursively split generated files above this many lines. Defaults to 1000; use 0 to disable.",
                },
                "llm": { "type": "boolean", "description": "Run the optional LLM advisor pass before writing." },
                "llm_endpoint": { "type": "string", "description": "OpenAI-compatible chat completions endpoint." },
                "llm_model": { "type": "string", "description": "LLM model name." },
                "llm_api_key": { "type": "string", "description": "Bearer token for hosted endpoints." },
            },
            "required": ["file"],
        },
    })
}

fn handle_tools_call(params: serde_json::Value) -> Result<serde_json::Value, String> {
    let name = params
        .get("name")
        .and_then(|n| n.as_str())
        .ok_or("missing tool name")?;
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));

    let outcome = match name {
        "discover" => tool_discover(&arguments),
        "spec_validate" => tool_spec_validate(&arguments),
        "plan" => tool_plan(&arguments),
        "refactor_plan" => tool_refactor_plan(&arguments),
        "refactor_preview" => tool_refactor_preview(&arguments),
        "refactor_write" => tool_refactor_write(&arguments),
        "refactor_rollback" => tool_refactor_rollback(&arguments),
        "split_dry_run" => tool_split_dry_run(&arguments),
        "split_write" => tool_split_write(&arguments),
        "combine_dry_run" => tool_combine_dry_run(&arguments),
        "combine_write" => tool_combine_write(&arguments),
        "combine_suggest" => tool_combine_suggest(&arguments),
        "check" => tool_check(&arguments),
        "deslop_check" => tool_deslop_check(&arguments),
        "backups_list" => tool_backups_list(&arguments),
        "backup_restore" => tool_backup_restore(&arguments),
        "consolidate_dry_run" => tool_consolidate_dry_run(&arguments),
        "consolidate_write" => tool_consolidate_write(&arguments),
        "flatten_dry_run" => tool_flatten_dry_run(&arguments),
        "flatten_write" => tool_flatten_write(&arguments),
        _ => return Err(format!("unknown tool: {name}")),
    };
    // MCP convention: a *tool* error is data (isError: true in the result),
    // not a JSON-RPC error. Protocol-level errors (bad method name, etc.)
    // do bubble up as JSON-RPC errors.
    let content = match outcome {
        Ok(text) => serde_json::json!({
            "content": [{ "type": "text", "text": tool_success_payload(name, &text) }],
        }),
        Err(e) => serde_json::json!({
            "content": [{ "type": "text", "text": tool_error_payload(name, &e) }],
            "isError": true,
        }),
    };
    Ok(content)
}

fn tool_success_payload(name: &str, text: &str) -> String {
    let payload = match serde_json::from_str::<serde_json::Value>(text) {
        Ok(data) => serde_json::json!({
            "ok": true,
            "tool": name,
            "format": "json",
            "data": data,
        }),
        Err(_) => serde_json::json!({
            "ok": true,
            "tool": name,
            "format": "text",
            "text": text,
        }),
    };
    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| text.to_string())
}

fn tool_error_payload(name: &str, error: &str) -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "ok": false,
        "tool": name,
        "error": error,
    }))
    .unwrap_or_else(|_| format!("error: {error}"))
}

fn check_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "check",
        "description": "Inspect r2factor readiness for a project path: Cargo root, TokenSave index availability/statistics, local path dependencies, and warnings.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Path inside the project. Defaults to cwd." }
            }
        }
    })
}

fn tool_check(args: &serde_json::Value) -> Result<String, String> {
    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let report = crate::health::check(Path::new(path)).map_err(|e| format!("check {path}: {e}"))?;
    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())
}

fn deslop_check_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "deslop_check",
        "description": "Run architectural lints (deep modules, narrow interfaces) over a Rust workspace: module-cycle, tangle, field-leak, shallow-module, wide-directory, long-file, pass-through, vague-name, complex-function, repetition. Read-only. Diagnostics are data, not a tool error; `errors` counts error-severity findings.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File or directory to check. Defaults to cwd." },
                "lints": { "type": "array", "items": { "type": "string" }, "description": "Only run these lints. Defaults to all." },
                "warn": { "type": "array", "items": { "type": "string" }, "description": "Lints to demote to warnings." },
                "deny": { "type": "array", "items": { "type": "string" }, "description": "Lints to promote to errors (the default)." },
                "allow": { "type": "string", "description": "Path to an allow-list file of existing debt to suppress." },
                "no_tokensave": { "type": "boolean", "description": "Skip tokensave semantic resolution. Defaults to false." },
                "max_lines": { "type": "integer", "description": "long-file threshold in lines. Default 2000." },
                "max_dir_members": { "type": "integer", "description": "wide-directory threshold. Default 15." },
                "max_interface": { "type": "integer", "description": "shallow-module threshold. Default 7." },
                "max_tangle": { "type": "integer", "description": "tangle threshold. Default 7." },
                "max_fn_lines": { "type": "integer", "description": "complex-function line threshold. Default 100." },
                "max_fn_params": { "type": "integer", "description": "complex-function parameter threshold. Default 7." },
                "max_fn_branches": { "type": "integer", "description": "complex-function branch threshold. Default 15." },
                "max_fn_fanout": { "type": "integer", "description": "complex-function module fan-out threshold. Default 7." },
                "min_duplicate_tokens": { "type": "integer", "description": "repetition threshold in normalized tokens. Default 50." }
            }
        }
    })
}

fn lint_list_arg(args: &serde_json::Value, key: &str) -> Result<Option<String>, String> {
    match args.get(key) {
        None => Ok(None),
        Some(serde_json::Value::Array(items)) => {
            let names: Vec<&str> = items.iter().filter_map(|v| v.as_str()).collect();
            if names.len() != items.len() {
                return Err(format!("{key} must be an array of lint name strings"));
            }
            Ok((!names.is_empty()).then(|| names.join(",")))
        }
        Some(serde_json::Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("{key} must be an array of lint name strings")),
    }
}

fn tool_deslop_check(args: &serde_json::Value) -> Result<String, String> {
    use crate::deslop::{DeslopOptions, apply_allow, check_with_report, parse_lint_filter, read_allow_file, render_json_report, severity_overrides};
    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let number = |key: &str, default: usize| {
        args.get(key).and_then(|v| v.as_u64()).map(|v| v as usize).unwrap_or(default)
    };
    let defaults = DeslopOptions::default();
    let opts = DeslopOptions {
        max_lines: number("max_lines", defaults.max_lines),
        max_dir_members: number("max_dir_members", defaults.max_dir_members),
        max_interface: number("max_interface", defaults.max_interface),
        max_tangle: number("max_tangle", defaults.max_tangle),
        max_fn_lines: number("max_fn_lines", defaults.max_fn_lines),
        max_fn_params: number("max_fn_params", defaults.max_fn_params),
        max_fn_branches: number("max_fn_branches", defaults.max_fn_branches),
        max_fn_fanout: number("max_fn_fanout", defaults.max_fn_fanout),
        min_duplicate_tokens: number("min_duplicate_tokens", defaults.min_duplicate_tokens),
        severities: severity_overrides(
            lint_list_arg(args, "warn")?.as_deref(),
            lint_list_arg(args, "deny")?.as_deref(),
        )
        .map_err(|e| e.to_string())?,
        use_tokensave: !args
            .get("no_tokensave")
            .and_then(|b| b.as_bool())
            .unwrap_or(false),
        lints: lint_list_arg(args, "lints")?
            .as_deref()
            .map(parse_lint_filter)
            .transpose()
            .map_err(|e| e.to_string())?,
    };
    let report = check_with_report(Path::new(path), &opts).map_err(|e| format!("deslop {path}: {e}"))?;
    let resolution = report.resolution;
    let (diagnostics, fixed) = match args.get("allow").and_then(|v| v.as_str()) {
        Some(allow_path) => {
            let allow = read_allow_file(Path::new(allow_path)).map_err(|e| e.to_string())?;
            apply_allow(report.diagnostics, &allow.keys)
        }
        None => (report.diagnostics, 0),
    };
    Ok(render_json_report(
        &crate::deslop::CheckReport { diagnostics, resolution },
        fixed,
    ))
}

fn backups_list_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "backups_list",
        "description": "List .bak files under a path and report their restore targets, size, and modified time. Non-destructive.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File or directory to inspect. Defaults to cwd." }
            }
        }
    })
}

fn backup_restore_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "backup_restore",
        "description": "DESTRUCTIVE: restore one .bak file to its original sibling path. Refuses to overwrite unless force is true.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "backup": { "type": "string", "description": "Backup file to restore, such as foo.rs.bak." },
                "force": { "type": "boolean", "description": "Overwrite the restore target if it already exists. Defaults to false." }
            },
            "required": ["backup"]
        }
    })
}

fn tool_backups_list(args: &serde_json::Value) -> Result<String, String> {
    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let backups = crate::backups::list_backups(Path::new(path))
        .map_err(|e| format!("backups list {path}: {e}"))?;
    serde_json::to_string_pretty(&backups).map_err(|e| e.to_string())
}

fn tool_backup_restore(args: &serde_json::Value) -> Result<String, String> {
    let backup = require_string(args, "backup")?;
    let force = args.get("force").and_then(|b| b.as_bool()).unwrap_or(false);
    let report = crate::backups::restore_backup(Path::new(backup), force)
        .map_err(|e| format!("backup restore {backup}: {e}"))?;
    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())
}

fn combine_dry_run_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "combine_dry_run",
        "description": "Non-destructive. Analyze two or more peer .rs files and return the proposed combine plan: new parent module directory, facade content with mod declarations and re-exports, path rewrites, and parent module updates.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "file1": { "type": "string", "description": "Path to first .rs file" },
                "file2": { "type": "string", "description": "Path to second .rs file" },
                "files": { "type": "array", "items": { "type": "string" }, "description": "Alternative input: all peer .rs files to combine. Must contain at least two files." },
                "name": { "type": "string", "description": "Name for the new parent module. Defaults to stem of file1." },
                "json": { "type": "boolean", "description": "Return structured JSON instead of human text." },
                "preview_impacts": { "type": "boolean", "description": "Include consumer impact report (requires tokensave)." },
                "preview_consumer_rewrites": { "type": "boolean", "description": "Include repo-wide consumer rewrite previews using the local source scanner." },
                "use_tokensave": { "type": "boolean", "description": "Allow tokensave discovery. Defaults to true." },
                "re_export_filter": { "type": "string", "description": "Regex filter for re-exports." },
            },
        },
    })
}

fn combine_write_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "combine_write",
        "description": "DESTRUCTIVE: combine two or more peer .rs files into a new parent module. Backs up originals to .bak, creates facade, moves files, updates parent module declaration.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "file1": { "type": "string" },
                "file2": { "type": "string" },
                "files": { "type": "array", "items": { "type": "string" } },
                "name": { "type": "string" },
                "force": { "type": "boolean", "description": "Overwrite existing target directory." },
                "use_tokensave": { "type": "boolean" },
                "re_export_filter": { "type": "string" },
                "rewrite_consumers": { "type": "boolean", "description": "Rewrite crate consumers from old module paths to the new combined path." },
            },
        },
    })
}

fn combine_suggest_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "combine_suggest",
        "description": "Non-destructive. Suggest peer .rs files that are good candidates for combine, ranked by local source references and TokenSave readiness.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Directory, or a file inside the directory, to inspect. Defaults to cwd." },
                "min_score": { "type": "integer", "description": "Minimum score required for a suggestion. Defaults to 1." }
            },
        },
    })
}

fn tool_combine_dry_run(args: &serde_json::Value) -> Result<String, String> {
    let files = combine_files(args)?;
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let json = args.get("json").and_then(|b| b.as_bool()).unwrap_or(false);
    let preview_impacts = args
        .get("preview_impacts")
        .and_then(|b| b.as_bool())
        .unwrap_or(false);
    let preview_consumer_rewrites = args
        .get("preview_consumer_rewrites")
        .and_then(|b| b.as_bool())
        .unwrap_or(false);
    let use_tokensave = args
        .get("use_tokensave")
        .and_then(|b| b.as_bool())
        .unwrap_or(true);
    let re_export_filter = args
        .get("re_export_filter")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let opts = crate::combine::CombineOptions {
        module_name: name,
        write: false,
        force: false,
        json,
        preview_impacts,
        use_tokensave,
        re_export_filter,
        rewrite_consumers: false,
        preview_consumer_rewrites,
    };
    crate::combine::combine_dry_run_many(&files, &opts).map_err(|e| format!("combine dry-run: {e}"))
}

fn tool_combine_write(args: &serde_json::Value) -> Result<String, String> {
    let files = combine_files(args)?;
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let force = args.get("force").and_then(|b| b.as_bool()).unwrap_or(false);
    let use_tokensave = args
        .get("use_tokensave")
        .and_then(|b| b.as_bool())
        .unwrap_or(true);
    let re_export_filter = args
        .get("re_export_filter")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let rewrite_consumers = args
        .get("rewrite_consumers")
        .and_then(|b| b.as_bool())
        .unwrap_or(false);
    let opts = crate::combine::CombineOptions {
        module_name: name,
        write: true,
        force,
        json: false,
        preview_impacts: false,
        use_tokensave,
        re_export_filter,
        rewrite_consumers,
        preview_consumer_rewrites: false,
    };
    let report = crate::combine::combine_write_many(&files, &opts)
        .map_err(|e| format!("combine write: {e}"))?;
    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())
}

fn tool_combine_suggest(args: &serde_json::Value) -> Result<String, String> {
    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let min_score = args.get("min_score").and_then(|v| v.as_u64()).unwrap_or(1) as usize;
    let report = crate::combine::suggest_groups(
        Path::new(path),
        &crate::combine::SuggestOptions { min_score },
    )
    .map_err(|e| format!("combine suggest {path}: {e}"))?;
    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())
}

fn combine_files(args: &serde_json::Value) -> Result<Vec<std::path::PathBuf>, String> {
    if let Some(files) = args.get("files") {
        let files = files
            .as_array()
            .ok_or_else(|| "files must be an array".to_string())?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(std::path::PathBuf::from)
                    .ok_or_else(|| "files entries must be strings".to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        if files.len() < 2 {
            return Err("files must contain at least two paths".to_string());
        }
        return Ok(files);
    }

    let file1 = require_string(args, "file1")?;
    let file2 = require_string(args, "file2")?;
    Ok(vec![file1.into(), file2.into()])
}

fn consolidate_dry_run_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "consolidate_dry_run",
        "description": "Inverse of `split_dry_run`. Given a facade file (`foo.rs` next to `foo/`, or `foo/mod.rs`) or a directory containing the sub-buckets, return the merged single-file source as text. Non-destructive — no files are touched.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to the facade file or the sub-directory.",
                },
            },
            "required": ["path"],
        },
    })
}

fn consolidate_write_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "consolidate_write",
        "description": "DESTRUCTIVE: produce the merged single-file content AND write it to disk. Backs up the facade to <facade>.bak, writes the merged content to the resolved target path, and deletes the sub-directory. Run `consolidate_dry_run` first to preview.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string" },
            },
            "required": ["path"],
        },
    })
}

fn flatten_dry_run_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "flatten_dry_run",
        "description": "Post-pass for `consolidate`: given a single .rs file with top-level inline `mod bucket { ... }` blocks, return flattened source that drops the wrappers and renames named items to `bucket_name`. Non-destructive — no files are touched.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "file": {
                    "type": "string",
                    "description": "Path to the consolidated .rs file containing inline modules.",
                },
            },
            "required": ["file"],
        },
    })
}

fn flatten_write_descriptor() -> serde_json::Value {
    serde_json::json!({
        "name": "flatten_write",
        "description": "DESTRUCTIVE: flatten a consolidated .rs file in place. Backs up the original to <file>.bak, drops top-level inline module wrappers, and renames named items to `bucket_name`. This single-file mode does not rewrite other files.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "file": { "type": "string" },
            },
            "required": ["file"],
        },
    })
}

fn tool_consolidate_dry_run(args: &serde_json::Value) -> Result<String, String> {
    let path = require_string(args, "path")?;
    let merged = crate::consolidate::consolidate_dry_run(Path::new(path))
        .map_err(|e| format!("consolidate {path}: {e}"))?;
    Ok(merged)
}

fn tool_consolidate_write(args: &serde_json::Value) -> Result<String, String> {
    let path = require_string(args, "path")?;
    let opts = crate::consolidate::ConsolidateOptions { write: true };
    let report = crate::consolidate::consolidate_write(Path::new(path), &opts)
        .map_err(|e| format!("consolidate {path}: {e}"))?;
    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())
}

fn tool_flatten_dry_run(args: &serde_json::Value) -> Result<String, String> {
    let file = require_string(args, "file")?;
    crate::flatten::flatten_dry_run(Path::new(file)).map_err(|e| format!("flatten {file}: {e}"))
}

fn tool_flatten_write(args: &serde_json::Value) -> Result<String, String> {
    let file = require_string(args, "file")?;
    let opts = crate::flatten::FlattenOptions { write: true };
    let report = crate::flatten::flatten_write(Path::new(file), &opts)
        .map_err(|e| format!("flatten {file}: {e}"))?;
    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())
}

fn require_string<'a>(args: &'a serde_json::Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("missing required argument `{key}`"))
}

fn tool_split_dry_run(args: &serde_json::Value) -> Result<String, String> {
    let file = require_string(args, "file")?;
    let use_tokensave = args
        .get("use_tokensave")
        .and_then(|b| b.as_bool())
        .unwrap_or(true);
    let path = Path::new(file);
    let src = std::fs::read_to_string(path).map_err(|e| format!("read {file}: {e}"))?;
    if crate::write::is_r2factor_facade(&src) {
        return Err(format!(
            "{file} is already an r2factor facade — won't analyze it"
        ));
    }
    let mut items = crate::item::parse_file(&src).map_err(|e| format!("parse {file}: {e}"))?;
    let evidence = if use_tokensave {
        load_tokensave_evidence(path, &items)
    } else {
        None
    };
    crate::graph::annotate_refs(&mut items, evidence.as_ref());
    let mut plan = crate::plan::build(&items);
    if let Some(cfg) = llm_config_from_args(args) {
        match crate::llm::advise(&cfg, &plan, &items) {
            Ok(outcome) => plan = outcome.plan,
            Err(e) => eprintln!("[r2factor-mcp] llm advisor failed: {e}"),
        }
    }
    let dry = crate::plan::dry_run_report(&plan, &items);
    let cohesion = crate::plan::cohesion_report(&plan, &items);
    let payload = serde_json::json!({
        "plan": dry,
        "cohesion": cohesion,
    });
    serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())
}

fn tool_split_write(args: &serde_json::Value) -> Result<String, String> {
    let file = require_string(args, "file")?;
    let force = args.get("force").and_then(|b| b.as_bool()).unwrap_or(false);
    let use_tokensave = args
        .get("use_tokensave")
        .and_then(|b| b.as_bool())
        .unwrap_or(true);
    let max_lines = args
        .get("max_lines")
        .and_then(|n| n.as_u64())
        .map(|n| n as usize)
        .unwrap_or(1000);

    let opts = crate::write::WriteOptions {
        force,
        recursive_max_lines: Some(max_lines),
    };
    let split_opts = crate::SplitOptions {
        use_tokensave,
        llm: llm_config_from_args(args),
        write: Some(opts),
    };
    let tree = crate::pipeline::split_write_tree(Path::new(file), split_opts)
        .map_err(|e| format!("write: {e}"))?;
    serde_json::to_string_pretty(&tree).map_err(|e| e.to_string())
}

fn llm_config_from_args(args: &serde_json::Value) -> Option<crate::llm::LlmConfig> {
    let enabled = args.get("llm").and_then(|b| b.as_bool()).unwrap_or(false);
    if !enabled {
        return None;
    }
    Some(crate::llm::LlmConfig {
        endpoint: args
            .get("llm_endpoint")
            .and_then(|v| v.as_str())
            .unwrap_or("http://localhost:11434/v1/chat/completions")
            .to_string(),
        model: args
            .get("llm_model")
            .and_then(|v| v.as_str())
            .unwrap_or("llama3.2:3b")
            .to_string(),
        timeout_secs: 120,
        api_key: args
            .get("llm_api_key")
            .and_then(|v| v.as_str())
            .map(ToString::to_string),
    })
}

/// Best-effort tokensave evidence load. Failures fall back to `None` —
/// the splitter degrades gracefully and the MCP caller doesn't need to
/// care whether a `.tokensave/` was available.
fn load_tokensave_evidence(
    path: &Path,
    items: &[crate::item::ParsedItem],
) -> Option<crate::tokensave::CrossFileEvidence> {
    use crate::tokensave::Tokensave;
    let root = Tokensave::locate(path)?;
    let ts = match Tokensave::open_safe(&root) {
        Ok(ts) => ts,
        Err(e) => {
            eprintln!("[r2factor-mcp] tokensave open failed: {e}");
            return None;
        }
    };
    match ts.evidence_for_file(path, items) {
        Ok(ev) => Some(ev),
        Err(e) => {
            eprintln!("[r2factor-mcp] tokensave evidence failed: {e}");
            None
        }
    }
}
