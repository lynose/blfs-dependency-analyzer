use std::path::PathBuf;

use clap::{Parser, Subcommand};

use blfs_dependency_analyzer::graph::DependencyGraph;
use blfs_dependency_analyzer::models::Level;
use blfs_dependency_analyzer::{parser, viz};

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
        default_value = "required,recommended,optional"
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
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(&cli) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run(cli: &Cli) -> Result<(), String> {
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
    }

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
