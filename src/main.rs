use anyhow::Result;
use clap::{ArgAction, Parser, Subcommand};
use r2factor::SplitOptions;
use r2factor::combine::CombineOptions;
use r2factor::llm::LlmConfig;
use r2factor::refactor::{RefactorMode, RefactorOptions};
use r2factor::write::WriteOptions;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "r2factor", about = "Refactor large Rust files into modules")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List `.bak` files created by r2factor operations.
    Backups {
        /// File or directory to inspect. Defaults to cwd.
        path: Option<PathBuf>,
        /// Output the backup list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Architectural lints for deep modules and narrow interfaces
    /// (module-cycle, tangle, field-leak, shallow-module, wide-directory,
    /// long-file, pass-through, vague-name, complex-function, repetition), in the
    /// spirit of deslop-please. Read-only; exits 1 when diagnostics remain.
    Deslop {
        /// File or directory to check. Defaults to cwd.
        path: Option<PathBuf>,
        /// Suppress listed existing debt; new errors still fail.
        #[arg(long, conflicts_with = "update_allow")]
        allow: Option<PathBuf>,
        /// Write current diagnostics to this allow-list path.
        #[arg(long, conflicts_with_all = ["json", "sarif"])]
        update_allow: Option<PathBuf>,
        /// Only run these lints (comma separated).
        #[arg(long)]
        lint: Option<String>,
        /// Demote these lints to warnings (reported, exit 0 if alone).
        #[arg(long)]
        warn: Option<String>,
        /// Promote these lints to errors (the default for every lint).
        #[arg(long)]
        deny: Option<String>,
        /// Maximum lines per file before `long-file` fires.
        #[arg(long, default_value_t = 2000)]
        max_lines: usize,
        /// Maximum members per directory before `wide-directory` fires.
        #[arg(long, default_value_t = 15)]
        max_dir_members: usize,
        /// Largest interface that needs no justification (`shallow-module`).
        #[arg(long, default_value_t = 7)]
        max_interface: usize,
        /// Largest tangle that needs no justification.
        #[arg(long, default_value_t = 7)]
        max_tangle: usize,
        /// Longest function body, in lines, that needs no justification.
        #[arg(long, default_value_t = 100)]
        max_fn_lines: usize,
        /// Most parameters a function takes without justification.
        #[arg(long, default_value_t = 7)]
        max_fn_params: usize,
        /// Most branches in one function without justification.
        #[arg(long, default_value_t = 15)]
        max_fn_branches: usize,
        /// Most other modules one function may reach into.
        #[arg(long, default_value_t = 7)]
        max_fn_fanout: usize,
        /// Smallest body, in normalized tokens, counted by `repetition`.
        #[arg(long, default_value_t = 50)]
        min_duplicate_tokens: usize,
        /// Skip tokensave semantic resolution even if an index is found.
        #[arg(long)]
        no_tokensave: bool,
        /// Preview guided fixes: print the engine commands that would
        /// resolve fixable diagnostics, without writing anything.
        #[arg(long, conflicts_with = "update_allow")]
        fix: bool,
        /// With --fix, actually run the executable fixes (split writes
        /// with backups and cargo verification).
        #[arg(long, requires = "fix")]
        write: bool,
        /// Output diagnostics as JSON.
        #[arg(long, conflicts_with = "sarif")]
        json: bool,
        /// Output diagnostics as SARIF 2.1.0.
        #[arg(long)]
        sarif: bool,
    },
    /// Check local r2factor readiness: Cargo root, TokenSave index health,
    /// known weak signals, and local path dependencies.
    Check {
        /// Path inside the project to inspect. Defaults to cwd.
        path: Option<PathBuf>,
        /// Output the health report as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Discover all `.rs` files under a directory, parse them, and print a
    /// global item index + reference graph. Non-destructive.
    Discover {
        /// Directory to scan. Defaults to cwd.
        path: Option<PathBuf>,
        /// Output the discovery as JSON.
        #[arg(long)]
        json: bool,
        /// Skip tokensave discovery even if available.
        #[arg(long)]
        no_tokensave: bool,
    },
    /// Validate an architecture spec file (JSON or YAML) and report errors
    /// and warnings.
    SpecValidate {
        /// Path to the spec file.
        spec: PathBuf,
        /// Output the validation report as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Build a global refactoring plan from an architecture spec and a
    /// codebase directory. Non-destructive — produces a dry-run report.
    Plan {
        /// Path to the architecture spec file.
        spec: PathBuf,
        /// Directory to discover. Defaults to cwd.
        #[arg(long)]
        path: Option<PathBuf>,
        /// Skip tokensave discovery even if available.
        #[arg(long)]
        no_tokensave: bool,
        /// Output the plan as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Safe whole-codebase refactor engine: plan, preview, write, or rollback.
    Refactor {
        #[command(subcommand)]
        cmd: RefactorCmd,
    },
    /// Run r2factor as an MCP (Model Context Protocol) server over stdio.
    /// Lets an MCP-aware client (Claude Code, IDE extensions, etc.)
    /// discover and call `split_dry_run` and `split_write` as tools.
    Mcp,
    /// Restore a single `.bak` file to its original sibling path.
    Restore {
        /// Backup file to restore, such as `foo.rs.bak`.
        backup: PathBuf,
        /// Overwrite the restore target if it already exists.
        #[arg(long)]
        force: bool,
        /// Output the restore report as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Combine two or more peer `.rs` files into a new parent module directory.
    /// Generates a facade with mod declarations and re-exports, rewrites
    /// paths, and updates the parent module declaration.
    Combine {
        /// First `.rs` file to combine.
        file1: PathBuf,
        /// Second `.rs` file to combine.
        file2: PathBuf,
        /// Additional peer `.rs` files to combine into the same parent module.
        extra_files: Vec<PathBuf>,
        /// Name for the new parent module directory.
        #[arg(long)]
        name: Option<String>,
        /// Actually perform the combine. Without this, runs in dry-run mode.
        #[arg(long)]
        write: bool,
        /// Overwrite an existing target directory.
        #[arg(long, requires = "write")]
        force: bool,
        /// Output dry-run plan as JSON.
        #[arg(long)]
        json: bool,
        /// Show consumer impact report (requires tokensave).
        #[arg(long)]
        preview_impacts: bool,
        /// Skip tokensave discovery even if available.
        #[arg(long)]
        no_tokensave: bool,
        /// Filter pattern for re-exports (regex).
        #[arg(long)]
        re_export_filter: Option<String>,
        /// Rewrite crate consumers from old module paths to the new combined path.
        #[arg(long, requires = "write")]
        rewrite_consumers: bool,
        /// Preview crate consumer path rewrites in dry-run output.
        #[arg(long)]
        preview_consumer_rewrites: bool,
    },
    /// Suggest peer files that are good candidates for `combine`.
    CombineSuggest {
        /// Directory (or a file inside the directory) to inspect. Defaults to cwd.
        path: Option<PathBuf>,
        /// Output suggestions as JSON.
        #[arg(long)]
        json: bool,
        /// Minimum score required for a suggestion.
        #[arg(long, default_value_t = 1)]
        min_score: usize,
    },
    /// Consolidate `foo.rs + foo/` (or `foo/mod.rs + foo/*.rs`) back into
    /// a single `.rs` file. Inverse of `split`. Without --write, just
    /// prints the merged content to stdout.
    Consolidate {
        /// Either the facade file (`foo.rs` or `foo/mod.rs`) or the
        /// sub-directory containing the buckets.
        path: PathBuf,
        /// Actually replace the facade in place, backup to `.bak`, and
        /// delete the sub-dir.
        #[arg(long)]
        write: bool,
    },
    /// Flatten a consolidated file's inline modules into one scope with
    /// mechanical bucket-prefixed renames. Without --write, prints the
    /// flattened content to stdout.
    Flatten {
        /// The consolidated `.rs` file containing inline `mod name { ... }`
        /// blocks.
        file: PathBuf,
        /// Actually replace the file in place, backing it up to `.bak`.
        #[arg(long)]
        write: bool,
    },
    /// Split a Rust file, or with --write split every oversized .rs file under a directory.
    Split {
        /// Rust source file, or a directory to scan when --write is set.
        file: PathBuf,
        /// Skip tokensave even when a `.tokensave/` is found.
        #[arg(long)]
        no_tokensave: bool,
        /// Run an LLM placement signal over the deterministic plan.
        #[arg(long)]
        llm: bool,
        /// LLM endpoint (OpenAI-compatible). Defaults to local Ollama.
        #[arg(long, default_value = "http://localhost:11434/v1/chat/completions")]
        llm_endpoint: String,
        /// LLM model name.
        #[arg(long, default_value = "llama3.2:3b")]
        llm_model: String,
        /// Bearer token for hosted endpoints. Falls back to env
        /// `R2FACTOR_LLM_API_KEY`. Local endpoints (Ollama / llama.cpp /
        /// LM Studio) ignore this.
        #[arg(long, env = "R2FACTOR_LLM_API_KEY", hide_env_values = true)]
        llm_api_key: Option<String>,
        /// Actually write the split. Without this the run is dry-run only.
        #[arg(long)]
        write: bool,
        /// When writing, overwrite an existing target directory.
        #[arg(long, requires = "write")]
        force: bool,
        /// Recursively split generated files above this many lines. For directory input,
        /// also selects source files over this threshold. Use 0 to disable.
        #[arg(long, requires = "write", default_value_t = 1000)]
        max_lines: usize,
        /// Skip post-write Cargo verification.
        #[arg(long = "no-verify", default_value_t = true, action = ArgAction::SetFalse)]
        verify: bool,
    },
}

#[derive(Subcommand)]
enum RefactorCmd {
    /// Build a typed migration plan. Non-destructive.
    Plan {
        spec: PathBuf,
        #[arg(long)]
        path: Option<PathBuf>,
        #[arg(long)]
        no_tokensave: bool,
        #[arg(long)]
        no_rg: bool,
        #[arg(long)]
        llm: bool,
        #[arg(long, default_value = "http://localhost:11434/v1/chat/completions")]
        llm_endpoint: String,
        #[arg(long, default_value = "llama3.2:3b")]
        llm_model: String,
        #[arg(long, env = "R2FACTOR_LLM_API_KEY", hide_env_values = true)]
        llm_api_key: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Apply the migration plan to a temp copy and run checks.
    Preview {
        spec: PathBuf,
        #[arg(long)]
        path: Option<PathBuf>,
        #[arg(long)]
        no_tokensave: bool,
        #[arg(long)]
        no_rg: bool,
        /// Also run cargo test for affected packages after mandatory cargo check.
        #[arg(long)]
        run_tests: bool,
        #[arg(long)]
        json: bool,
    },
    /// Write only after preview/checks pass. Requires --confirm.
    Write {
        spec: PathBuf,
        #[arg(long)]
        path: Option<PathBuf>,
        #[arg(long)]
        no_tokensave: bool,
        #[arg(long)]
        no_rg: bool,
        #[arg(long)]
        confirm: bool,
        /// Also run cargo test for affected packages before and after writing.
        #[arg(long)]
        run_tests: bool,
        #[arg(long)]
        json: bool,
    },
    /// Restore files from a refactor write manifest.
    Rollback {
        manifest: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Backups { path, json } => {
            let path = path.unwrap_or(std::env::current_dir()?);
            let entries = r2factor::backups::list_backups(&path)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&entries)?);
            } else {
                print!("{}", r2factor::backups::human_list(&entries));
            }
            Ok(())
        }
        Cmd::Deslop {
            path,
            allow,
            update_allow,
            lint,
            warn,
            deny,
            max_lines,
            max_dir_members,
            max_interface,
            max_tangle,
            max_fn_lines,
            max_fn_params,
            max_fn_branches,
            max_fn_fanout,
            min_duplicate_tokens,
            no_tokensave,
            fix,
            write,
            json,
            sarif,
        } => {
            let path = path.unwrap_or(std::env::current_dir()?);
            let options = r2factor::deslop::DeslopOptions {
                max_lines,
                max_dir_members,
                max_interface,
                max_tangle,
                max_fn_lines,
                max_fn_params,
                max_fn_branches,
                max_fn_fanout,
                min_duplicate_tokens,
                use_tokensave: !no_tokensave,
                lints: lint
                    .as_deref()
                    .map(r2factor::deslop::parse_lint_filter)
                    .transpose()?,
                severities: r2factor::deslop::severity_overrides(
                    warn.as_deref(),
                    deny.as_deref(),
                )?,
            };
            let report = r2factor::deslop::check_with_report(&path, &options)?;
            let resolution = report.resolution;
            let mut diagnostics = report.diagnostics;
            if fix {
                diagnostics = apply_deslop_fixes(&path, &options, diagnostics, write)?;
            }
            if let Some(allow_path) = update_allow {
                r2factor::deslop::write_allow(&allow_path, &diagnostics, Some(&resolution))?;
                eprintln!(
                    "r2factor deslop: wrote {} entries to {}",
                    diagnostics.len(),
                    allow_path.display()
                );
                return Ok(());
            }
            let (diagnostics, fixed_allowed) = match &allow {
                Some(allow_path) => {
                    let allow = r2factor::deslop::read_allow_file(allow_path)?;
                    if let Some(recorded) = &allow.resolution
                        && recorded != resolution.mode.name()
                    {
                        eprintln!(
                            "[deslop] warning: baseline was generated with {recorded} resolution,                              this run uses {}; diagnostic sets may differ —                              regenerate with --update-allow for a comparable baseline",
                            resolution.mode.name()
                        );
                    }
                    r2factor::deslop::apply_allow(diagnostics, &allow.keys)
                }
                None => (diagnostics, 0),
            };
            if json {
                print!(
                    "{}",
                    r2factor::deslop::render_json_report(
                        &r2factor::deslop::CheckReport { diagnostics: diagnostics.clone(), resolution },
                        fixed_allowed
                    )
                );
            } else if sarif {
                print!("{}", r2factor::deslop::render_sarif(&diagnostics));
            } else {
                print!(
                    "{}",
                    r2factor::deslop::render_text_report(
                        &r2factor::deslop::CheckReport { diagnostics: diagnostics.clone(), resolution },
                        fixed_allowed
                    )
                );
            }
            if r2factor::deslop::has_errors(&diagnostics) {
                std::process::exit(1);
            }
            Ok(())
        }
        Cmd::Check { path, json } => {
            let path = path.unwrap_or(std::env::current_dir()?);
            let report = r2factor::health::check(&path)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", r2factor::health::human_report(&report));
            }
            Ok(())
        }
        Cmd::Discover {
            path,
            json,
            no_tokensave,
        } => {
            let path = path.unwrap_or(std::env::current_dir()?);
            let disc = r2factor::discover::discover_dir(&path, !no_tokensave)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&disc)?);
            } else {
                print!("{}", r2factor::discover::human_report(&disc));
            }
            Ok(())
        }
        Cmd::SpecValidate { spec, json } => {
            let s = r2factor::spec::parse_spec(&spec)?;
            let report = r2factor::spec::validate(&s);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "valid": report.is_valid(),
                        "errors": report.errors,
                        "warnings": report.warnings,
                    }))?
                );
            } else {
                if report.is_valid() {
                    println!("✓ spec is valid");
                } else {
                    println!("✗ spec is invalid");
                }
                for e in &report.errors {
                    println!("  error: {e}");
                }
                for w in &report.warnings {
                    println!("  warning: {w}");
                }
            }
            if report.is_valid() {
                Ok(())
            } else {
                std::process::exit(1);
            }
        }
        Cmd::Plan {
            spec,
            path,
            no_tokensave,
            json,
        } => {
            let s = r2factor::spec::parse_spec(&spec)?;
            let report = r2factor::spec::validate(&s);
            if !report.is_valid() {
                eprintln!("spec is invalid; aborting");
                for e in &report.errors {
                    eprintln!("  error: {e}");
                }
                std::process::exit(1);
            }
            let path = path.unwrap_or(std::env::current_dir()?);
            let disc = r2factor::discover::discover_dir(&path, !no_tokensave)?;
            let plan = r2factor::global_plan::build_plan(&disc, &s);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "assignments": plan.assignments,
                        "violations": plan.violations,
                        "operations": plan.operations,
                    }))?
                );
            } else {
                print!("{}", r2factor::global_plan::human_report(&plan, &disc));
            }
            Ok(())
        }
        Cmd::Refactor { cmd } => match cmd {
            RefactorCmd::Plan {
                spec,
                path,
                no_tokensave,
                no_rg,
                llm,
                llm_endpoint,
                llm_model,
                llm_api_key,
                json: _,
            } => {
                let spec = r2factor::spec::parse_spec(&spec)?;
                let path = path.unwrap_or(std::env::current_dir()?);
                let opts = RefactorOptions {
                    use_tokensave: !no_tokensave,
                    require_tokensave_for_rewrites: true,
                    use_rg_candidates: !no_rg,
                    llm: llm.then_some(LlmConfig {
                        endpoint: llm_endpoint,
                        model: llm_model,
                        timeout_secs: 120,
                        api_key: llm_api_key,
                    }),
                    run_full_tests: false,
                    mode: RefactorMode::Plan,
                };
                let report = r2factor::refactor::refactor_plan(&path, &spec, &opts)?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                Ok(())
            }
            RefactorCmd::Preview {
                spec,
                path,
                no_tokensave,
                no_rg,
                run_tests,
                json: _,
            } => {
                let spec = r2factor::spec::parse_spec(&spec)?;
                let path = path.unwrap_or(std::env::current_dir()?);
                let opts = RefactorOptions {
                    use_tokensave: !no_tokensave,
                    require_tokensave_for_rewrites: true,
                    use_rg_candidates: !no_rg,
                    llm: None,
                    run_full_tests: run_tests,
                    mode: RefactorMode::Preview,
                };
                let report = r2factor::refactor::refactor_preview(&path, &spec, &opts)?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                Ok(())
            }
            RefactorCmd::Write {
                spec,
                path,
                no_tokensave,
                no_rg,
                confirm,
                run_tests,
                json: _,
            } => {
                if !confirm {
                    anyhow::bail!("refactor write requires --confirm");
                }
                let spec = r2factor::spec::parse_spec(&spec)?;
                let path = path.unwrap_or(std::env::current_dir()?);
                let opts = RefactorOptions {
                    use_tokensave: !no_tokensave,
                    require_tokensave_for_rewrites: true,
                    use_rg_candidates: !no_rg,
                    llm: None,
                    run_full_tests: run_tests,
                    mode: RefactorMode::Write,
                };
                let report = r2factor::refactor::refactor_write(&path, &spec, &opts)?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                Ok(())
            }
            RefactorCmd::Rollback { manifest, json: _ } => {
                let report = r2factor::refactor::refactor_rollback_manifest(&manifest)?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                Ok(())
            }
        },
        Cmd::Mcp => r2factor::mcp::serve(),
        Cmd::Restore {
            backup,
            force,
            json,
        } => {
            let report = r2factor::backups::restore_backup(&backup, force)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", r2factor::backups::human_restore(&report));
            }
            Ok(())
        }
        Cmd::Consolidate { path, write } => {
            if write {
                let report = r2factor::consolidate::consolidate_write(
                    &path,
                    &r2factor::consolidate::ConsolidateOptions { write: true },
                )?;
                eprintln!("[consolidate] merged -> {}", report.merged_target.display());
                if let Some(b) = &report.backup {
                    eprintln!("[consolidate] backup -> {}", b.display());
                }
                eprintln!(
                    "[consolidate] removed {} sub-file(s)",
                    report.removed_files.len()
                );
                Ok(())
            } else {
                let merged = r2factor::consolidate::consolidate_dry_run(&path)?;
                println!("{merged}");
                Ok(())
            }
        }
        Cmd::Flatten { file, write } => {
            if write {
                let report = r2factor::flatten::flatten_write(
                    &file,
                    &r2factor::flatten::FlattenOptions { write: true },
                )?;
                eprintln!("[flatten] flattened -> {}", report.target.display());
                if let Some(b) = &report.backup {
                    eprintln!("[flatten] backup -> {}", b.display());
                }
                eprintln!("[flatten] rewrites -> {}", report.rewrites);
                for warning in &report.warnings {
                    eprintln!("[flatten] warning: {warning}");
                }
                Ok(())
            } else {
                let flattened = r2factor::flatten::flatten_dry_run(&file)?;
                println!("{flattened}");
                Ok(())
            }
        }
        Cmd::Combine {
            file1,
            file2,
            extra_files,
            name,
            write,
            force,
            json,
            preview_impacts,
            no_tokensave,
            re_export_filter,
            rewrite_consumers,
            preview_consumer_rewrites,
        } => {
            let mut files = vec![file1, file2];
            files.extend(extra_files);
            let opts = CombineOptions {
                module_name: name,
                write,
                force,
                json,
                preview_impacts,
                use_tokensave: !no_tokensave,
                re_export_filter,
                rewrite_consumers,
                preview_consumer_rewrites,
            };
            if write {
                let report = r2factor::combine::combine_write_many(&files, &opts)?;
                eprintln!("[combine] facade -> {}", report.facade_path.display());
                for m in &report.moved_files {
                    eprintln!("[combine] moved {} -> {}", m.from.display(), m.to.display());
                }
                if let Some(p) = &report.parent_update {
                    eprintln!(
                        "[combine] parent -> {} (add `{}`, remove {:?})",
                        p.path.display(),
                        p.add,
                        p.remove
                    );
                }
                for b in &report.backups {
                    eprintln!("[combine] backup -> {}", b.display());
                }
                for r in &report.consumer_rewrites {
                    eprintln!(
                        "[combine] consumer -> {} ({} replacement(s))",
                        r.file.display(),
                        r.replacements
                    );
                    for hunk in &r.hunks {
                        eprintln!("[combine]   L{}: {} -> {}", hunk.line, hunk.old, hunk.new);
                    }
                }
                for skipped in &report.skipped_consumer_rewrites {
                    eprintln!(
                        "[combine] skipped consumer -> {}:{} `{}` ({})",
                        skipped.file.display(),
                        skipped.line,
                        skipped.old,
                        skipped.reason
                    );
                }
                Ok(())
            } else {
                let report = r2factor::combine::combine_dry_run_many(&files, &opts)?;
                println!("{report}");
                Ok(())
            }
        }
        Cmd::CombineSuggest {
            path,
            json,
            min_score,
        } => {
            let path = path.unwrap_or(std::env::current_dir()?);
            let report = r2factor::combine::suggest_groups(
                &path,
                &r2factor::combine::SuggestOptions { min_score },
            )?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                if report.suggestions.is_empty() {
                    println!(
                        "No combine suggestions found in {}.",
                        report.directory.display()
                    );
                } else {
                    println!("Combine suggestions for {}:", report.directory.display());
                    for suggestion in &report.suggestions {
                        let files = suggestion
                            .files
                            .iter()
                            .map(|path| path.display().to_string())
                            .collect::<Vec<_>>()
                            .join(", ");
                        println!(
                            "- {} (score {}): {}",
                            suggestion.module_name, suggestion.score, files
                        );
                        for reason in &suggestion.reasons {
                            println!("  {reason}");
                        }
                    }
                }
                println!("[tokensave] {}", report.tokensave.message);
            }
            Ok(())
        }
        Cmd::Split {
            file,
            no_tokensave,
            llm,
            llm_endpoint,
            llm_model,
            llm_api_key,
            write,
            force,
            max_lines,
            verify,
        } => {
            let opts = SplitOptions {
                use_tokensave: !no_tokensave,
                llm: llm.then_some(LlmConfig {
                    endpoint: llm_endpoint,
                    model: llm_model,
                    timeout_secs: 120,
                    api_key: llm_api_key,
                }),
                write: write.then_some(WriteOptions {
                    force,
                    recursive_max_lines: Some(max_lines),
                }),
            };
            if write {
                if file.is_dir() || verify {
                    r2factor::run_split(&file, opts)?;
                } else {
                    r2factor::pipeline::split_write_tree_with_output(&file, opts)?;
                }
            } else {
                r2factor::run_split(&file, opts)?;
            }
            Ok(())
        }
    }
}

/// Preview or apply the executable guided fixes among `diagnostics`.
/// Returns the diagnostics to report: unchanged for a preview, or the
/// fresh post-fix check result when `write` applied fixes. Plans and
/// outcomes go to stderr so stdout stays a clean diagnostic render.
fn apply_deslop_fixes(
    root: &std::path::Path,
    options: &r2factor::deslop::DeslopOptions,
    diagnostics: Vec<r2factor::deslop::Diagnostic>,
    write: bool,
) -> anyhow::Result<Vec<r2factor::deslop::Diagnostic>> {
    let mut planned: Vec<&r2factor::deslop::Diagnostic> = Vec::new();
    let mut seen_files: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for diagnostic in &diagnostics {
        let Some(fix) = &diagnostic.fix else { continue };
        if fix.executable {
            eprintln!("[fix] would run: {}", fix.argv.join(" "));
            if seen_files.insert(diagnostic.file.as_deref().unwrap_or_default()) {
                planned.push(diagnostic);
            }
        } else {
            eprintln!("[fix] advisory (not executed): {}", fix.argv.join(" "));
        }
    }
    if !write {
        if planned.is_empty() {
            eprintln!("[fix] no executable fixes; preview only");
        } else {
            eprintln!("[fix] preview only; pass --write to apply");
        }
        return Ok(diagnostics);
    }
    // Apply in rounds: splitting one file can leave a generated bucket
    // that is itself still over the line limit, with its own fix.
    let before: std::collections::BTreeSet<String> =
        diagnostics.iter().map(|d| d.allow_key()).collect();
    let mut current = diagnostics;
    let mut failures: Vec<String> = Vec::new();
    let mut unfixable: std::collections::BTreeSet<std::path::PathBuf> =
        std::collections::BTreeSet::new();
    for _round in 0..8 {
        let mut round_files: Vec<std::path::PathBuf> = Vec::new();
        for diagnostic in &current {
            let Some(fix) = &diagnostic.fix else { continue };
            if !fix.executable {
                continue;
            }
            let Some(file) = &diagnostic.file else { continue };
            let candidate = std::path::Path::new(file);
            let target = if candidate.is_file() {
                candidate.to_path_buf()
            } else {
                root.join(file)
            };
            if !round_files.contains(&target) && !unfixable.contains(&target) {
                round_files.push(target);
            }
        }
        if round_files.is_empty() {
            break;
        }
        for target in &round_files {
            let opts = r2factor::SplitOptions {
                use_tokensave: options.use_tokensave,
                llm: None,
                write: Some(WriteOptions {
                    force: false,
                    recursive_max_lines: Some(options.max_lines),
                }),
            };
            match r2factor::pipeline::split_write_tree(target, opts) {
                Ok(tree) => eprintln!(
                    "[fix] split {} ({} file(s) written)",
                    target.display(),
                    tree.report.written_files.len()
                ),
                Err(error) if error.to_string().contains("r2factor facade") => {
                    // Generated facades refuse re-splitting by design;
                    // their remaining diagnostic is reported, not failed.
                    eprintln!("[fix] skipping {}: generated facade", target.display());
                    unfixable.insert(target.clone());
                }
                Err(error) => failures.push(format!("split {}: {error}", target.display())),
            }
        }
        if !failures.is_empty() {
            break;
        }
        let next = r2factor::deslop::check(root, options)?;
        if next.len() == current.len() && round_files.iter().all(|f| unfixable.contains(f)) {
            current = next;
            break;
        }
        current = next;
    }
    for failure in &failures {
        eprintln!("[fix] failed: {failure}");
    }
    let after_keys: std::collections::BTreeSet<String> =
        current.iter().map(|d| d.allow_key()).collect();
    let fixed: Vec<&String> = before.difference(&after_keys).collect();
    eprintln!("[fix] fixed {} diagnostic(s)", fixed.len());
    for key in &fixed {
        eprintln!("[fix] fixed: {key}");
    }
    eprintln!("[fix] allow list left unchanged; regenerate with --update-allow when ready");
    if !failures.is_empty() {
        anyhow::bail!("{} guided fix(es) failed", failures.len());
    }
    Ok(current)
}
