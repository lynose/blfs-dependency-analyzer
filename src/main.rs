use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};

use blfs_dependency_analyzer::build::{BuildPlan, GenOptions, load_blacklist};
use blfs_dependency_analyzer::graph::DependencyGraph;
use blfs_dependency_analyzer::models::{Level, StepKind};
use blfs_dependency_analyzer::{audit, parser, render, runner, viz};

#[derive(Parser)]
#[command(
    name = "blfs-dep",
    version,
    about = "Parses the BLFS book and analyzes package dependencies"
)]
struct Cli {
    /// Path to the BLFS git book (DocBook XML sources)
    #[arg(long, global = true, default_value = "blfs-git")]
    book: PathBuf,

    /// Directory where generated files are written
    #[arg(short = 'o', long, global = true)]
    out: Option<PathBuf>,

    /// Dependency levels to include (any of: required, recommended, optional)
    #[arg(
        short = 'l',
        long,
        global = true,
        default_value = "required,recommended"
    )]
    levels: String,

    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Parse the whole book and write the dependency graph as JSON
    Parse,
    /// Show the direct dependencies of one package
    Deps {
        /// Package name (e.g. xorg-server)
        package: String,
    },
    /// Show the full dependency tree of one package
    Tree {
        /// Package name (e.g. xorg-server)
        package: String,
    },
    /// Write the full dependency graph visualization (Mermaid)
    Graph,
    /// Generate per-package build scripts + a parallel orchestrator for one
    /// package and its dependencies
    Gen {
        /// Package name (e.g. xorg-server)
        package: String,
        /// Revision variant to build: sysv or systemd
        #[arg(long, default_value = "systemd")]
        revision: String,
        /// Only the target package (no dependency closure)
        #[arg(long)]
        single: bool,
        /// Directory source archives are downloaded to
        #[arg(long, default_value = "/sources")]
        sources_dir: String,
        /// Directory archives are extracted and built in
        #[arg(long, default_value = "/build")]
        build_dir: String,
        /// Disable MD5 verification of downloaded archives
        #[arg(long)]
        no_checksums: bool,
        /// Disable the build-history skip check
        #[arg(long)]
        no_history_check: bool,
        /// Path of the build-history file the scripts record successes in
        #[arg(long, default_value = "/var/lib/blfs-build-history")]
        history_file: String,
        /// Extra build jobs over the core count, in percent
        #[arg(long, default_value = "20")]
        overcommit: u32,
        /// Exclude documentation-generation steps (`<screen remap="doc">`)
        /// from the generated scripts
        #[arg(long)]
        no_doc: bool,
        /// Include test steps (`<screen remap="test">`); they are optional
        /// and off by default. Test output goes to a separate log file and a
        /// failing test does not stop the build
        #[arg(long)]
        tests: bool,
        /// File listing package names to skip (one per line, `#` comments);
        /// their dependents treat them as satisfied
        #[arg(long)]
        blacklist: Option<PathBuf>,
    },
    /// Audit entity resolution across the whole book with libxml2: builds a
    /// symlink-farm mirror (supplying the generated conditional.ent /
    /// version.ent), parses every page with entity substitution and reports
    /// unresolvable references
    Audit {
        /// Revision variant: sysv or systemd
        #[arg(long, default_value = "systemd")]
        revision: String,
        /// Directory for the audit mirror and the report
        #[arg(long, default_value = "target/audit")]
        audit_dir: PathBuf,
    },
    /// Build a generated plan folder's packages in parallel (run inside the
    /// chroot/sandbox — this executes the package scripts)
    Run {
        /// The `gen` folder (e.g. output/build-xorg-server-systemd)
        folder: PathBuf,
        /// Map `systemctl start|stop` to `enable`/`disable` in the scripts
        /// (a chroot has no running systemd; `enable` works offline)
        #[arg(long)]
        sandbox: bool,
        /// Directory the per-package build logs are written to
        #[arg(long, default_value = "/log")]
        log_dir: String,
    },
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(&cli) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run(cli: &Cli) -> Result<(), String> {
    if let Cmd::Audit {
        revision,
        audit_dir,
    } = &cli.command
    {
        return run_audit(cli, revision, audit_dir);
    }
    let levels = parse_levels(&cli.levels)?;
    let packages = parser::parse_book(&cli.book)?;
    let graph = DependencyGraph::new(packages, levels);

    if graph.is_empty() {
        return Err(format!(
            "no packages found in {} — is this a BLFS book directory?",
            cli.book.display()
        ));
    }

    let out_dir = cli.out.clone().unwrap_or_else(|| PathBuf::from("output"));

    match &cli.command {
        Cmd::Parse => {
            let path = graph.write_json(&out_dir)?;
            println!("parsed {} packages → {}", graph.len(), path.display());
            if !graph.unresolved_dependencies().is_empty() {
                println!(
                    "note: {} dependency targets are not defined in the book",
                    graph.unresolved_dependencies().len()
                );
            }
        }
        Cmd::Deps { package } => {
            let pkg = graph
                .get_package(package)
                .ok_or_else(|| format_unknown_package(&graph, package))?;
            let deps = graph.get_deps_by_package_name(&pkg.name);
            if deps.is_empty() {
                println!("{} has no active dependencies", pkg.name);
            } else {
                println!(
                    "{:<28} {:<12} {:<12} REVISION",
                    "PACKAGE", "LEVEL", "RUNTIME"
                );
                for d in &deps {
                    let version = d.version.as_deref().unwrap_or("-");
                    let revision = d.revision.as_deref().unwrap_or("").to_string();
                    println!(
                        "{:<28} {:<12} {:<12} {}",
                        format!("{} ({})", d.package, version),
                        d.level.as_str(),
                        if d.runtime { "yes" } else { "no" },
                        if revision.is_empty() {
                            "-"
                        } else {
                            revision.as_str()
                        }
                    );
                }
            }
            let path = write_json(&out_dir, &format!("{}.deps.json", pkg.name), &deps)?;
            println!("wrote {}", path.display());
        }
        Cmd::Tree { package } => {
            let pkg = graph
                .get_package(package)
                .ok_or_else(|| format_unknown_package(&graph, package))?;
            let tree = graph
                .full_dep_tree(&pkg.name)
                .ok_or_else(|| format_unknown_package(&graph, &pkg.name))?;

            let ascii = viz::render_tree(&tree);
            print!("{ascii}");

            let paths = vec![
                write_text(&out_dir, &format!("{}.tree.txt", pkg.name), &ascii)?,
                write_json(&out_dir, &format!("{}.tree.json", pkg.name), &tree)?,
                write_text(
                    &out_dir,
                    &format!("{}.mmd", pkg.name),
                    viz::render_package_mermaid(&graph, &pkg.name)
                        .as_deref()
                        .unwrap_or(""),
                )?,
            ];
            for p in paths {
                println!("wrote {}", p.display());
            }
        }
        Cmd::Graph => {
            let mmd = viz::render_full_mermaid(&graph);
            let path = write_text(&out_dir, "graph.mmd", &mmd)?;
            println!(
                "wrote {} ({} packages, see graph.json for data)",
                path.display(),
                graph.len()
            );
        }
        Cmd::Gen {
            package,
            revision,
            single,
            sources_dir,
            build_dir,
            no_checksums,
            no_history_check,
            history_file,
            overcommit,
            no_doc,
            tests,
            blacklist,
        } => {
            let pkg = graph
                .get_package(package)
                .ok_or_else(|| format_unknown_package(&graph, package))?;
            let revision = revision.to_lowercase();
            if revision != "sysv" && revision != "systemd" {
                return Err(format!(
                    "unknown revision '{revision}' (expected: sysv, systemd)"
                ));
            }
            let order = if *single {
                vec![pkg.name.clone()]
            } else {
                graph.topological_order(&pkg.name).unwrap_or_default()
            };
            let blacklist = match blacklist {
                Some(path) => load_blacklist(path)?,
                None => BTreeSet::new(),
            };
            let skipped_blacklist: Vec<String> = order
                .iter()
                .filter(|name| blacklist.contains(&name.to_lowercase()))
                .cloned()
                .collect();
            let opts = GenOptions {
                revision: revision.clone(),
                sources_dir: sources_dir.clone(),
                build_dir: build_dir.clone(),
                checksums_enabled: !no_checksums,
                history_check_enabled: !no_history_check,
                overcommit_pct: *overcommit,
                history_file: history_file.clone(),
                excluded_step_kinds: gen_excluded_step_kinds(*tests, *no_doc),
                blacklist,
            };
            let plan = BuildPlan::build_from_order(&graph, &pkg.name, &opts, order)?;

            // One folder per (target, revision) so variants don't collide.
            let dir_name = format!("build-{}-{}", pkg.name, revision);
            let dir = out_dir.join(dir_name);
            // Clean a previous run's folder first, so stale scripts (e.g. from
            // a package that dropped out of the closure) cannot linger.
            clean_gen_dir(&dir)?;
            std::fs::create_dir_all(&dir)
                .map_err(|e| format!("creating {}: {e}", dir.display()))?;

            // Per-package main scripts + their companion root scripts, named in
            // build order (dependencies first).
            let mut root_total = 0usize;
            for (i, pb) in plan.packages.iter().enumerate() {
                let script_name = format!("{:02}-{}.sh", i + 1, pb.name);
                let path = dir.join(&script_name);
                let sh = render::render_package_shell(&plan, pb);
                std::fs::write(&path, sh).map_err(|e| format!("writing {path:?}: {e}"))?;
                chmod_exec(&path)?;

                for (root_name, root_sh) in render::render_package_root_scripts(&plan, pb) {
                    let root_path = dir.join(&root_name);
                    std::fs::write(&root_path, root_sh)
                        .map_err(|e| format!("writing {root_path:?}: {e}"))?;
                    chmod_exec(&root_path)?;
                    root_total += 1;
                }
            }

            let manifest = dir.join("manifest.txt");
            std::fs::write(&manifest, render::render_manifest(&plan))
                .map_err(|e| format!("writing {manifest:?}: {e}"))?;

            let json_path = write_json(&dir, "plan.json", &plan)?;

            println!(
                "wrote {} ({} packages in build order, revision: {})",
                dir.display(),
                plan.packages.len(),
                revision
            );
            println!(
                "  {} main scripts, {root_total} root scripts, manifest.txt, {}",
                plan.packages.len(),
                json_path.display()
            );
            println!(
                "  build inside the chroot with: blfs-dep run {}",
                dir.display()
            );
            if !plan.assumed_present.is_empty() {
                println!(
                    "note: assuming already installed: {}",
                    plan.assumed_present.join(", ")
                );
            }
            let manual: Vec<&str> = plan
                .packages
                .iter()
                .filter(|p| p.manual)
                .map(|p| p.name.as_str())
                .collect();
            if !manual.is_empty() {
                println!(
                    "note: build manually (no steps in book): {}",
                    manual.join(", ")
                );
            }
            if !skipped_blacklist.is_empty() {
                println!(
                    "note: blacklisted (skipped): {}",
                    skipped_blacklist.join(", ")
                );
            }
        }
        Cmd::Run {
            folder,
            sandbox,
            log_dir,
        } => {
            let mut runner = runner::Runner::from_folder(folder)?;
            runner.set_sandbox(*sandbox);
            runner.set_log_dir(log_dir.clone());
            runner.run(folder)?;
        }
        // Handled by the early return at the top of `run`.
        Cmd::Audit { .. } => unreachable!("audit is handled before graph construction"),
    }

    Ok(())
}

/// `blfs-dep audit`: entity-resolution audit of the whole book via libxml2.
fn run_audit(cli: &Cli, revision: &str, audit_dir: &std::path::Path) -> Result<(), String> {
    let report = audit::audit_book(&cli.book, revision, audit_dir)?;

    std::fs::create_dir_all(audit_dir).map_err(|e| e.to_string())?;
    let report_path = audit_dir.join(format!("audit-{revision}.txt"));
    let mut lines = Vec::new();
    lines.push(format!(
        "blfs-dep entity audit — revision: {}",
        report.revision
    ));
    lines.push(format!("book: {}", cli.book.display()));
    lines.push(format!("pages audited: {}", report.pages.len()));
    let parse_failures = report.pages.iter().filter(|p| !p.parse_ok).count();
    let leftover_pages = report
        .pages
        .iter()
        .filter(|p| !p.leftover_refs.is_empty())
        .count();
    let undefined_pages = report
        .pages
        .iter()
        .filter(|p| !p.undefined.is_empty())
        .count();
    let broken_chain_pages = report.broken_chain_pages().count();
    lines.push(format!("parse failures: {parse_failures}"));
    lines.push(format!("pages with leftover entity refs: {leftover_pages}"));
    lines.push(format!(
        "pages with undefined entity refs: {undefined_pages}"
    ));
    lines.push(format!(
        "pages with a broken entity chain (failed SYSTEM load): {broken_chain_pages}"
    ));
    lines.push(format!("entity names used: {}", report.used.len()));
    lines.push(format!(
        "entity names defined (resolver table): {}",
        report.resolver_names.len()
    ));
    lines.push(format!(
        "names used but missing from resolver: {}",
        report.missing_from_resolver.len()
    ));

    lines.push(String::new());
    lines.push("== problem pages ==".to_string());
    let problems: Vec<&audit::PageAudit> = report.problem_pages().collect();
    if problems.is_empty() {
        lines.push("none".to_string());
    }
    for p in problems {
        lines.push(format!(
            "{}: parse_ok={} leftover={:?} undefined={:?}",
            p.path, p.parse_ok, p.leftover_refs, p.undefined
        ));
        for d in &p.diags {
            lines.push(format!(
                "    diag domain={} code={} level={} msg={} str1={}",
                d.domain, d.code, d.level, d.message, d.str1
            ));
        }
    }

    lines.push(String::new());
    lines.push("== entity names used but missing from the resolver table ==".to_string());
    if report.missing_from_resolver.is_empty() {
        lines.push("none".to_string());
    }
    for (name, pages) in &report.missing_from_resolver {
        lines.push(format!(
            "{name}: {} page(s): {}",
            pages.len(),
            pages.join(", ")
        ));
    }

    let text = lines.join("\n") + "\n";
    std::fs::write(&report_path, &text).map_err(|e| e.to_string())?;
    print!("{text}");
    println!("report written to {}", report_path.display());
    Ok(())
}

fn parse_levels(s: &str) -> Result<Vec<Level>, String> {
    let mut out = Vec::new();
    for part in s.split([',', ' ']).map(str::trim).filter(|p| !p.is_empty()) {
        match Level::parse(part) {
            Some(l) if !out.contains(&l) => out.push(l),
            Some(_) => {}
            None => {
                return Err(format!(
                    "unknown level '{part}' (expected: required, recommended, optional)"
                ));
            }
        }
    }
    if out.is_empty() {
        out = Level::ALL.to_vec();
    }
    Ok(out)
}

/// Step kinds excluded from a generated plan. Test steps (`remap="test"`) are
/// optional and off by default — `--tests` includes them (their output goes to
/// a separate log and a failure does not stop the build); `--no-doc` additionally
/// drops documentation steps.
fn gen_excluded_step_kinds(tests: bool, no_doc: bool) -> BTreeSet<StepKind> {
    let mut kinds = GenOptions::default().excluded_step_kinds;
    if tests {
        kinds.remove(&StepKind::Test);
    }
    if no_doc {
        kinds.insert(StepKind::Doc);
    }
    kinds
}

fn format_unknown_package(graph: &DependencyGraph, name: &str) -> String {
    let name = name.to_lowercase();
    let similar: Vec<String> = graph
        .package_names()
        .into_iter()
        .filter(|p| p.contains(&name) || name.contains(p))
        .take(5)
        .collect();
    if similar.is_empty() {
        format!("package '{name}' not found in the book")
    } else {
        format!(
            "package '{name}' not found — did you mean: {}?",
            similar.join(", ")
        )
    }
}

fn write_json(
    out_dir: &PathBuf,
    file_name: &str,
    value: &impl serde::Serialize,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("creating {}: {e}", out_dir.display()))?;
    let path = out_dir.join(file_name);
    let json = serde_json::to_string_pretty(value).map_err(|e| format!("serializing: {e}"))?;
    std::fs::write(&path, json).map_err(|e| format!("writing {path:?}: {e}"))?;
    Ok(path)
}

fn write_text(out_dir: &PathBuf, file_name: &str, text: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("creating {}: {e}", out_dir.display()))?;
    let path = out_dir.join(file_name);
    std::fs::write(&path, text).map_err(|e| format!("writing {path:?}: {e}"))?;
    Ok(path)
}

/// Remove a previous `gen` run's folder so stale scripts cannot linger.
/// A missing folder (first run) is fine.
fn clean_gen_dir(dir: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cleaning {}: {e}", dir.display())),
    }
}

/// Make a generated script executable (no-op on non-Unix platforms).
fn chmod_exec(path: &PathBuf) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("chmod {path:?}: {e}"))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_gen_dir_removes_stale_folder() {
        let dir = std::env::temp_dir().join(format!("blfs-gen-clean-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("stale.sh"), "#!/bin/bash\n").unwrap();

        clean_gen_dir(&dir).unwrap();
        assert!(!dir.exists());
        // A missing folder (first run) is not an error.
        clean_gen_dir(&dir).unwrap();
    }

    #[test]
    fn parse_levels_accepts_all_forms() {
        assert_eq!(parse_levels("required").unwrap(), vec![Level::Required]);
        assert_eq!(
            parse_levels("required,recommended").unwrap(),
            vec![Level::Required, Level::Recommended]
        );
        assert_eq!(
            parse_levels("required recommended optional").unwrap(),
            Level::ALL.to_vec()
        );
        // Input order is preserved.
        assert_eq!(
            parse_levels("optional required").unwrap(),
            vec![Level::Optional, Level::Required]
        );
    }

    #[test]
    fn parse_levels_dedupes_and_ignores_empty_parts() {
        assert_eq!(
            parse_levels("required, required,,optional").unwrap(),
            vec![Level::Required, Level::Optional]
        );
    }

    #[test]
    fn parse_levels_empty_falls_back_to_all() {
        assert_eq!(parse_levels("   ").unwrap(), Level::ALL.to_vec());
        assert_eq!(parse_levels("").unwrap(), Level::ALL.to_vec());
    }

    #[test]
    fn parse_levels_rejects_unknown() {
        let err = parse_levels("mandatory").unwrap_err();
        assert!(err.contains("mandatory"));
        let err = parse_levels("required, bogus").unwrap_err();
        assert!(err.contains("bogus"));
    }

    #[test]
    fn test_steps_are_excluded_by_default_and_tests_flag_enables_them() {
        // Default: test steps are excluded (optional feature).
        assert_eq!(
            gen_excluded_step_kinds(false, false),
            [StepKind::Test].into_iter().collect()
        );
        // `--tests` includes them.
        assert!(gen_excluded_step_kinds(true, false).is_empty());
        // `--no-doc` drops doc steps in addition to the default test exclusion.
        assert_eq!(
            gen_excluded_step_kinds(false, true),
            [StepKind::Test, StepKind::Doc].into_iter().collect()
        );
        // Both flags: only doc steps are excluded.
        assert_eq!(
            gen_excluded_step_kinds(true, true),
            [StepKind::Doc].into_iter().collect()
        );
    }
}
