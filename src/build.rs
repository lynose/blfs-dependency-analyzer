use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::graph::DependencyGraph;
use crate::models::{BuildStep, Download, Level, StepKind};

/// One package of a build plan: its installation steps for the requested
/// revision, in execution order.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageBuild {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Steps matching the requested revision, in book order.
    pub steps: Vec<BuildStep>,
    /// `true` when the book defines no executable steps for this revision
    /// (e.g. an LFS-level package): it must be built by hand.
    #[serde(default)]
    pub manual: bool,
    /// Where to fetch and verify the source archive (if the book defines one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download: Option<Download>,
    /// Additional archives (e.g. optional documentation) to fetch alongside
    /// the main source archive.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_downloads: Vec<Download>,
    /// Build-time dependencies that are part of this closure (by name). The
    /// parallel orchestrator uses this to know when the package is ready.
    #[serde(default)]
    pub deps: Vec<String>,
}

/// Generator options for a build plan (also baked into the emitted scripts).
#[derive(Debug, Clone)]
pub struct GenOptions {
    /// Revision variant the steps were filtered for (`sysv` / `systemd`).
    pub revision: String,
    /// Directory the source archives are downloaded to.
    pub sources_dir: String,
    /// Directory the archives are extracted and built in.
    pub build_dir: String,
    /// Verify downloaded archives against their MD5 (default `true`).
    pub checksums_enabled: bool,
    /// Skip packages that are already recorded in the build history (default `true`).
    pub history_check_enabled: bool,
    /// Extra build jobs over the core count, in percent (default 20).
    pub overcommit_pct: u32,
    /// Path of the build-history file (default `/var/lib/blfs-build-history`).
    pub history_file: String,
    /// Step kinds excluded from the plan. Test steps are optional and off by
    /// default (`gen --tests` includes them); `--no-doc` adds `Doc`.
    pub excluded_step_kinds: BTreeSet<StepKind>,
    /// Lowercased package names to skip entirely (from `--blacklist`);
    /// their dependents treat them as satisfied, like manual packages.
    pub blacklist: BTreeSet<String>,
}

impl Default for GenOptions {
    fn default() -> Self {
        Self {
            revision: "systemd".into(),
            sources_dir: "/sources".into(),
            build_dir: "/build".into(),
            checksums_enabled: true,
            history_check_enabled: true,
            overcommit_pct: 20,
            history_file: default_history_file(),
            // Test steps (`remap="test"`) are optional: excluded by default,
            // included with `gen --tests`.
            excluded_step_kinds: [StepKind::Test].into_iter().collect(),
            blacklist: BTreeSet::new(),
        }
    }
}

/// Read a blacklist file: one package name per line; blank lines and `#`
/// comments are ignored. Names are lowercased for case-insensitive matching
/// against the book's package ids (`Links` vs `links`).
pub fn load_blacklist(path: &Path) -> Result<BTreeSet<String>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("reading blacklist {}: {e}", path.display()))?;
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|name| name.to_lowercase())
        .collect())
}

/// The build plan: the source of truth that the renderers project into
/// shell/JSON output.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildPlan {
    /// The requested target package (the last one in `packages`).
    pub target: String,
    /// Revision variant the steps were filtered for (`sysv` / `systemd`).
    pub revision: String,
    /// Dependency levels that were considered active.
    pub levels: Vec<Level>,
    /// Packages in build order: dependencies first, target last.
    pub packages: Vec<PackageBuild>,
    /// Active build-time dependencies that are not defined in the book and
    /// are therefore assumed to be already installed (LFS base packages).
    pub assumed_present: Vec<String>,
    /// Directory source archives are downloaded to.
    #[serde(default = "default_sources_dir")]
    pub sources_dir: String,
    /// Directory archives are extracted and built in.
    #[serde(default = "default_build_dir")]
    pub build_dir: String,
    /// Whether the scripts verify archives against their MD5 checksum.
    #[serde(default = "default_true")]
    pub checksums_enabled: bool,
    /// Whether the scripts skip packages already in the build history.
    #[serde(default = "default_true")]
    pub history_check_enabled: bool,
    /// Overcommit of build jobs over the core count, in percent.
    #[serde(default = "default_overcommit")]
    pub overcommit_pct: u32,
    /// Path of the build-history file the scripts record successes in.
    #[serde(default = "default_history_file")]
    pub history_file: String,
}

fn default_history_file() -> String {
    "/var/lib/blfs-build-history".into()
}

fn default_sources_dir() -> String {
    "/sources".into()
}
fn default_build_dir() -> String {
    "/build".into()
}
fn default_true() -> bool {
    true
}
fn default_overcommit() -> u32 {
    20
}

impl BuildPlan {
    /// Build the plan for `target` plus its full build-time dependency
    /// closure, in topological order (target last).
    pub fn build(graph: &DependencyGraph, target: &str, opts: &GenOptions) -> Result<Self, String> {
        let order = graph
            .topological_order(target)
            .ok_or_else(|| format!("package '{target}' not found in the book"))?;
        Self::build_from_order(graph, target, opts, order)
    }

    /// Build a plan from an explicit package order (e.g. just the target
    /// for `--single`). The order must name packages that exist in the book.
    pub fn build_from_order(
        graph: &DependencyGraph,
        target: &str,
        opts: &GenOptions,
        order: Vec<String>,
    ) -> Result<Self, String> {
        let target_name = graph
            .get_package(target)
            .ok_or_else(|| format!("package '{target}' not found in the book"))?;
        let target_name = target_name.name.clone();
        if opts.blacklist.contains(&target_name.to_lowercase()) {
            return Err(format!("package '{target_name}' is blacklisted"));
        }
        // Blacklisted packages are skipped entirely; their dependents treat
        // them as satisfied (like manual packages).
        let order: Vec<String> = order
            .into_iter()
            .filter(|name| !opts.blacklist.contains(&name.to_lowercase()))
            .collect();

        let order_set: BTreeSet<&str> = order.iter().map(String::as_str).collect();
        let mut assumed: BTreeSet<String> = BTreeSet::new();
        let mut packages: Vec<PackageBuild> = Vec::new();
        for name in &order {
            let pkg = graph
                .get_package(name)
                .ok_or_else(|| format!("package '{name}' not found in the book"))?;
            let steps: Vec<BuildStep> = pkg
                .installation
                .iter()
                .filter(|s| matches_revision(s.revision.as_deref(), &opts.revision))
                .filter(|s| !opts.excluded_step_kinds.contains(&s.kind))
                .cloned()
                .collect();
            let manual = steps.is_empty();
            let mut deps: Vec<String> = Vec::new();
            for dep in graph.get_deps_by_package_name(&pkg.name) {
                if dep.runtime {
                    continue;
                }
                if graph.get_package(&dep.package).is_none() {
                    assumed.insert(dep.package.clone());
                } else if order_set.contains(dep.package.as_str()) {
                    deps.push(dep.package.clone());
                }
            }
            packages.push(PackageBuild {
                name: pkg.name.clone(),
                version: pkg.version.clone(),
                steps,
                manual,
                download: pkg.download.clone(),
                extra_downloads: pkg.extra_downloads.clone(),
                deps,
            });
        }

        Ok(BuildPlan {
            target: target_name,
            revision: opts.revision.clone(),
            levels: graph.levels().to_vec(),
            packages,
            assumed_present: assumed.into_iter().collect(),
            sources_dir: opts.sources_dir.clone(),
            build_dir: opts.build_dir.clone(),
            checksums_enabled: opts.checksums_enabled,
            history_check_enabled: opts.history_check_enabled,
            overcommit_pct: opts.overcommit_pct,
            history_file: opts.history_file.clone(),
        })
    }
}

/// A step applies when it has no revision scope or its scope matches.
fn matches_revision(step: Option<&str>, wanted: &str) -> bool {
    step.is_none_or(|r| r == wanted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Dependency, Package, Role, StepKind};

    fn pkg(name: &str, deps: &[(&str, Level)], steps: Vec<BuildStep>) -> Package {
        Package {
            name: name.into(),
            version: Some(format!("1.0-{name}")),
            source: "test.xml".into(),
            dependencies: deps
                .iter()
                .map(|(p, l)| Dependency {
                    package: (*p).into(),
                    level: *l,
                    runtime: false,
                    revision: None,
                    version: None,
                })
                .collect(),
            installation: steps,
            download: None,
            extra_downloads: Vec::new(),
        }
    }

    fn step(revision: Option<&str>, command: &str) -> BuildStep {
        BuildStep {
            revision: revision.map(String::from),
            role: Role::User,
            kind: StepKind::Build,
            command: command.into(),
            manual: false,
        }
    }

    fn opts(revision: &str) -> GenOptions {
        GenOptions {
            revision: revision.into(),
            ..GenOptions::default()
        }
    }

    #[test]
    fn builds_in_topological_order_with_target_last() {
        let graph = DependencyGraph::new(
            vec![
                pkg(
                    "top",
                    &[("mid", Level::Required)],
                    vec![step(None, "make install")],
                ),
                pkg(
                    "mid",
                    &[("base", Level::Required)],
                    vec![step(None, "make")],
                ),
                pkg("base", &[], vec![step(None, "make")]),
            ],
            Level::ALL.to_vec(),
        );
        let plan = BuildPlan::build(&graph, "top", &opts("systemd")).unwrap();
        assert_eq!(
            plan.packages
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            vec!["base", "mid", "top"]
        );
        assert_eq!(plan.target, "top");
        assert!(plan.assumed_present.is_empty());
    }

    #[test]
    fn revision_scoped_steps_are_filtered() {
        let graph = DependencyGraph::new(
            vec![pkg(
                "a",
                &[],
                vec![
                    step(Some("sysv"), "sysv-cmd"),
                    step(Some("systemd"), "systemd-cmd"),
                    step(None, "common-cmd"),
                ],
            )],
            Level::ALL.to_vec(),
        );
        let plan = BuildPlan::build(&graph, "a", &opts("systemd")).unwrap();
        let cmds: Vec<_> = plan.packages[0]
            .steps
            .iter()
            .map(|s| s.command.as_str())
            .collect();
        assert_eq!(cmds, vec!["systemd-cmd", "common-cmd"]);

        let plan = BuildPlan::build(&graph, "a", &opts("sysv")).unwrap();
        let cmds: Vec<_> = plan.packages[0]
            .steps
            .iter()
            .map(|s| s.command.as_str())
            .collect();
        assert_eq!(cmds, vec!["sysv-cmd", "common-cmd"]);
    }

    #[test]
    fn packages_without_steps_are_manual() {
        let graph = DependencyGraph::new(
            vec![
                pkg(
                    "top",
                    &[("base", Level::Required)],
                    vec![step(None, "make install")],
                ),
                pkg("base", &[], Vec::new()),
            ],
            Level::ALL.to_vec(),
        );
        let plan = BuildPlan::build(&graph, "top", &opts("systemd")).unwrap();
        let base = plan.packages.iter().find(|p| p.name == "base").unwrap();
        assert!(base.manual);
        assert!(base.steps.is_empty());
        assert!(
            !plan
                .packages
                .iter()
                .find(|p| p.name == "top")
                .unwrap()
                .manual
        );
    }

    #[test]
    fn book_external_dependencies_are_assumed_present_and_deps_recorded() {
        let graph = DependencyGraph::new(
            vec![
                pkg(
                    "top",
                    &[("base", Level::Required), ("glibc", Level::Required)],
                    vec![],
                ),
                pkg("base", &[], vec![step(None, "make")]),
            ],
            Level::ALL.to_vec(),
        );
        let plan = BuildPlan::build(&graph, "top", &opts("systemd")).unwrap();
        assert_eq!(plan.assumed_present, vec!["glibc"]);
        // The in-closure build-time dep is recorded for the scheduler.
        let top = plan.packages.iter().find(|p| p.name == "top").unwrap();
        assert_eq!(top.deps, vec!["base"]);
    }

    #[test]
    fn single_package_order_keeps_only_the_target() {
        let graph = DependencyGraph::new(
            vec![
                pkg("top", &[("base", Level::Required)], vec![step(None, "x")]),
                pkg("base", &[], vec![step(None, "y")]),
            ],
            Level::ALL.to_vec(),
        );
        let plan =
            BuildPlan::build_from_order(&graph, "top", &opts("sysv"), vec!["top".into()]).unwrap();
        assert_eq!(plan.packages.len(), 1);
        assert_eq!(plan.packages[0].name, "top");
        assert_eq!(plan.target, "top");
    }

    #[test]
    fn unknown_target_is_an_error() {
        let graph = DependencyGraph::new(vec![pkg("a", &[], vec![])], Level::ALL.to_vec());
        assert!(BuildPlan::build(&graph, "zzz", &opts("systemd")).is_err());
    }

    #[test]
    fn plan_carries_generator_options() {
        let graph = DependencyGraph::new(
            vec![pkg("a", &[], vec![step(None, "make")])],
            Level::ALL.to_vec(),
        );
        let opts = GenOptions {
            revision: "sysv".into(),
            sources_dir: "/data/sources".into(),
            build_dir: "/data/build".into(),
            checksums_enabled: false,
            history_check_enabled: false,
            overcommit_pct: 50,
            history_file: default_history_file(),
            ..GenOptions::default()
        };
        let plan = BuildPlan::build(&graph, "a", &opts).unwrap();
        assert_eq!(plan.sources_dir, "/data/sources");
        assert_eq!(plan.build_dir, "/data/build");
        assert!(!plan.checksums_enabled);
        assert!(!plan.history_check_enabled);
        assert_eq!(plan.overcommit_pct, 50);
        assert_eq!(plan.history_file, "/var/lib/blfs-build-history");
    }

    #[test]
    fn plan_serde_roundtrip() {
        let graph = DependencyGraph::new(
            vec![pkg("a", &[], vec![step(None, "make")])],
            Level::ALL.to_vec(),
        );
        let plan = BuildPlan::build(&graph, "a", &opts("systemd")).unwrap();
        let json = serde_json::to_string(&plan).unwrap();
        let back: BuildPlan = serde_json::from_str(&json).unwrap();
        assert_eq!(back.target, "a");
        assert_eq!(back.revision, "systemd");
        assert_eq!(back.packages[0].steps.len(), 1);
    }

    #[test]
    fn plan_deserializes_with_option_defaults() {
        let back: BuildPlan = serde_json::from_str(
            r#"{"target":"a","revision":"sysv","levels":["required"],"packages":[],"assumed_present":[]}"#,
        )
        .unwrap();
        assert_eq!(back.sources_dir, "/sources");
        assert_eq!(back.build_dir, "/build");
        assert!(back.checksums_enabled);
        assert!(back.history_check_enabled);
        assert_eq!(back.overcommit_pct, 20);
    }

    #[test]
    fn load_blacklist_parses_comments_blank_lines_and_case() {
        let dir = std::env::temp_dir().join(format!("blfs-blacklist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("blacklist.txt");
        std::fs::write(
            &path,
            "# packages to skip\nelogind\n\n  Links  \n# another comment\nMAKO\n",
        )
        .unwrap();

        let bl = load_blacklist(&path).unwrap();
        assert_eq!(bl.len(), 3);
        assert!(bl.contains("elogind"));
        // Names are lowercased for case-insensitive matching.
        assert!(bl.contains("links"));
        assert!(bl.contains("mako"));
        let _ = std::fs::remove_dir_all(&dir);

        assert!(load_blacklist(&dir.join("missing.txt")).is_err());
    }

    #[test]
    fn blacklist_skips_packages_and_dependents_proceed() {
        let graph = DependencyGraph::new(
            vec![
                pkg("top", &[("mid", Level::Required)], vec![step(None, "make")]),
                pkg(
                    "mid",
                    &[("base", Level::Required)],
                    vec![step(None, "make")],
                ),
                pkg("base", &[], vec![step(None, "make")]),
            ],
            Level::ALL.to_vec(),
        );
        let opts = GenOptions {
            blacklist: ["mid".to_string()].into_iter().collect(),
            ..GenOptions::default()
        };
        let plan = BuildPlan::build(&graph, "top", &opts).unwrap();
        let names: Vec<&str> = plan.packages.iter().map(|p| p.name.as_str()).collect();
        // `mid` is skipped; `top` proceeds (its dependency is treated as
        // satisfied) and `base` still builds.
        assert_eq!(names, vec!["base", "top"]);
        let top = plan.packages.iter().find(|p| p.name == "top").unwrap();
        assert!(!top.deps.contains(&"mid".to_string()));
        // A blacklisted package is not reported as "assumed present" either.
        assert!(!plan.assumed_present.contains(&"mid".to_string()));
    }

    #[test]
    fn blacklisted_target_is_an_error() {
        let graph = DependencyGraph::new(
            vec![pkg("mid", &[], vec![step(None, "make")])],
            Level::ALL.to_vec(),
        );
        let opts = GenOptions {
            blacklist: ["mid".to_string()].into_iter().collect(),
            ..GenOptions::default()
        };
        let err = BuildPlan::build(&graph, "mid", &opts).unwrap_err();
        assert!(err.contains("blacklisted"), "{err}");
    }

    #[test]
    fn excluded_step_kinds_are_filtered_from_the_plan() {
        let graph = DependencyGraph::new(
            vec![pkg(
                "a",
                &[],
                vec![
                    step(None, "build-cmd"),
                    BuildStep {
                        kind: StepKind::Doc,
                        ..step(None, "doc-cmd")
                    },
                    BuildStep {
                        kind: StepKind::Test,
                        ..step(None, "test-cmd")
                    },
                ],
            )],
            Level::ALL.to_vec(),
        );
        let opts = GenOptions {
            excluded_step_kinds: [StepKind::Doc].into_iter().collect(),
            ..GenOptions::default()
        };
        let plan = BuildPlan::build(&graph, "a", &opts).unwrap();
        let cmds: Vec<&str> = plan.packages[0]
            .steps
            .iter()
            .map(|s| s.command.as_str())
            .collect();
        assert_eq!(cmds, vec!["build-cmd", "test-cmd"]);
    }

    #[test]
    fn test_steps_are_excluded_by_default() {
        // Test steps (`remap="test"`) are optional: the default plan excludes
        // them; only an explicit inclusion keeps them.
        let graph = DependencyGraph::new(
            vec![pkg(
                "a",
                &[],
                vec![
                    step(None, "build-cmd"),
                    BuildStep {
                        kind: StepKind::Test,
                        ..step(None, "test-cmd")
                    },
                ],
            )],
            Level::ALL.to_vec(),
        );
        let plan = BuildPlan::build(&graph, "a", &GenOptions::default()).unwrap();
        let cmds: Vec<&str> = plan.packages[0]
            .steps
            .iter()
            .map(|s| s.command.as_str())
            .collect();
        assert_eq!(cmds, vec!["build-cmd"]);

        let mut opts = GenOptions::default();
        opts.excluded_step_kinds.clear();
        let plan = BuildPlan::build(&graph, "a", &opts).unwrap();
        let cmds: Vec<&str> = plan.packages[0]
            .steps
            .iter()
            .map(|s| s.command.as_str())
            .collect();
        assert_eq!(cmds, vec!["build-cmd", "test-cmd"]);
    }
}
