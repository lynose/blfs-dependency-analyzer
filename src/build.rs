use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::graph::DependencyGraph;
use crate::models::{BuildStep, Level};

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
}

impl BuildPlan {
    /// Build the plan for `target` plus its full build-time dependency
    /// closure, in topological order (target last).
    pub fn build(graph: &DependencyGraph, target: &str, revision: &str) -> Result<Self, String> {
        let order = graph
            .topological_order(target)
            .ok_or_else(|| format!("package '{target}' not found in the book"))?;
        Self::build_from_order(graph, target, revision, order)
    }

    /// Build a plan from an explicit package order (e.g. just the target
    /// for `--single`). The order must name packages that exist in the book.
    pub fn build_from_order(
        graph: &DependencyGraph,
        target: &str,
        revision: &str,
        order: Vec<String>,
    ) -> Result<Self, String> {
        let target_name = graph
            .get_package(target)
            .ok_or_else(|| format!("package '{target}' not found in the book"))?
            .name
            .clone();

        let mut assumed: BTreeSet<String> = BTreeSet::new();
        let mut packages: Vec<PackageBuild> = Vec::new();
        for name in &order {
            let pkg = graph
                .get_package(name)
                .ok_or_else(|| format!("package '{name}' not found in the book"))?;
            let steps: Vec<BuildStep> = pkg
                .installation
                .iter()
                .filter(|s| matches_revision(s.revision.as_deref(), revision))
                .cloned()
                .collect();
            let manual = steps.is_empty();
            for dep in graph.get_deps_by_package_name(&pkg.name) {
                if dep.runtime {
                    continue;
                }
                if graph.get_package(&dep.package).is_none() {
                    assumed.insert(dep.package.clone());
                }
            }
            packages.push(PackageBuild {
                name: pkg.name.clone(),
                version: pkg.version.clone(),
                steps,
                manual,
            });
        }

        Ok(BuildPlan {
            target: target_name,
            revision: revision.to_string(),
            levels: graph.levels().to_vec(),
            packages,
            assumed_present: assumed.into_iter().collect(),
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
        let plan = BuildPlan::build(&graph, "top", "systemd").unwrap();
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
        let plan = BuildPlan::build(&graph, "a", "systemd").unwrap();
        let cmds: Vec<_> = plan.packages[0]
            .steps
            .iter()
            .map(|s| s.command.as_str())
            .collect();
        assert_eq!(cmds, vec!["systemd-cmd", "common-cmd"]);

        let plan = BuildPlan::build(&graph, "a", "sysv").unwrap();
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
        let plan = BuildPlan::build(&graph, "top", "systemd").unwrap();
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
    fn book_external_dependencies_are_assumed_present() {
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
        let plan = BuildPlan::build(&graph, "top", "systemd").unwrap();
        assert_eq!(plan.assumed_present, vec!["glibc"]);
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
        let plan = BuildPlan::build_from_order(&graph, "top", "sysv", vec!["top".into()]).unwrap();
        assert_eq!(plan.packages.len(), 1);
        assert_eq!(plan.packages[0].name, "top");
        assert_eq!(plan.target, "top");
    }

    #[test]
    fn unknown_target_is_an_error() {
        let graph = DependencyGraph::new(vec![pkg("a", &[], vec![])], Level::ALL.to_vec());
        assert!(BuildPlan::build(&graph, "zzz", "systemd").is_err());
    }

    #[test]
    fn plan_serde_roundtrip() {
        let graph = DependencyGraph::new(
            vec![pkg("a", &[], vec![step(None, "make")])],
            Level::ALL.to_vec(),
        );
        let plan = BuildPlan::build(&graph, "a", "systemd").unwrap();
        let json = serde_json::to_string(&plan).unwrap();
        let back: BuildPlan = serde_json::from_str(&json).unwrap();
        assert_eq!(back.target, "a");
        assert_eq!(back.revision, "systemd");
        assert_eq!(back.packages[0].steps.len(), 1);
    }
}
