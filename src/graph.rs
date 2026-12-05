use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::models::{DepNode, Dependency, Level, Package};

/// The whole book as a package dependency graph.
#[derive(Debug, Clone)]
pub struct DependencyGraph {
    packages: BTreeMap<String, Package>,
    levels: Vec<Level>,
}

/// Serializable form of the graph (what gets written to `graph.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphFile {
    /// Dependency levels included in this graph.
    pub levels: Vec<Level>,
    /// Number of packages (convenience for tooling).
    pub package_count: usize,
    /// Packages with their dependencies.
    pub packages: Vec<Package>,
    /// Packages referenced as dependencies but not defined in the book.
    pub unresolved: Vec<String>,
}

impl DependencyGraph {
    /// Build a graph from parsed packages, deduplicated by name
    /// (case-insensitively, so `libXau` and `libxau` collapse to one).
    /// `levels` controls which dependency edges are considered active.
    pub fn new(packages: Vec<Package>, levels: Vec<Level>) -> Self {
        let mut map = BTreeMap::new();
        for pkg in packages {
            map.entry(pkg.name.to_lowercase()).or_insert(pkg);
        }
        let levels = if levels.is_empty() {
            Level::ALL.to_vec()
        } else {
            levels
        };
        Self {
            packages: map,
            levels,
        }
    }

    /// The active dependency levels of this graph.
    pub fn levels(&self) -> &[Level] {
        &self.levels
    }

    pub fn len(&self) -> usize {
        self.packages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.packages.is_empty()
    }

    /// All package names, sorted.
    pub fn package_names(&self) -> Vec<String> {
        self.packages.keys().cloned().collect()
    }

    /// Case-insensitive lookup of a package.
    pub fn get_package(&self, name: &str) -> Option<&Package> {
        self.packages.get(&name.to_lowercase())
    }

    /// Direct dependencies of `name`, limited to the graph's active levels.
    pub fn get_deps_by_package_name(&self, name: &str) -> Vec<Dependency> {
        self.get_package(name)
            .map(|p| {
                p.dependencies
                    .iter()
                    .filter(|d| self.levels.contains(&d.level))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Packages that (transitively or directly) depend on `name` — the
    /// direct reverse-dependency edges, with their levels.
    pub fn dependents_of(&self, name: &str) -> Vec<(String, Dependency)> {
        let name = name.to_lowercase();
        let mut out = Vec::new();
        for pkg in self.packages.values() {
            for dep in &pkg.dependencies {
                if dep.package.to_lowercase() == name && self.levels.contains(&dep.level) {
                    out.push((pkg.name.clone(), dep.clone()));
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Full dependency tree for `name`, respecting the active levels.
    /// Each package is expanded only once (first occurrence keeps its
    /// subtree); later references are marked as leaves, so cycles and
    /// shared dependencies can never cause infinite or exponential growth.
    pub fn full_dep_tree(&self, name: &str) -> Option<DepNode> {
        let mut seen = BTreeSet::new();
        self.build_node(name, &mut seen, 0)
    }

    fn build_node(&self, name: &str, seen: &mut BTreeSet<String>, depth: usize) -> Option<DepNode> {
        const MAX_DEPTH: usize = 32;
        let pkg = self.get_package(name)?;

        if seen.contains(&pkg.name) || depth >= MAX_DEPTH {
            return Some(DepNode {
                package: pkg.name.clone(),
                version: pkg.version.clone(),
                level: None,
                runtime: false,
                revision: None,
                children: Vec::new(),
                is_cycle: true,
            });
        }

        seen.insert(pkg.name.clone());
        let mut children = Vec::new();
        let mut deps = self.get_deps_by_package_name(&pkg.name);
        deps.sort_by(|a, b| (a.level, &a.package).cmp(&(b.level, &b.package)));
        for dep in deps {
            if let Some(mut child) = self.build_node(&dep.package, seen, depth + 1) {
                child.level = Some(dep.level);
                child.runtime = dep.runtime;
                child.revision = dep.revision.clone();
                if let Some(v) = dep.version.clone() {
                    child.version = Some(v);
                }
                children.push(child);
            }
        }

        Some(DepNode {
            package: pkg.name.clone(),
            version: pkg.version.clone(),
            level: None,
            runtime: false,
            revision: None,
            children,
            is_cycle: false,
        })
    }

    /// Packages referenced as dependencies but never defined in the book.
    pub fn unresolved_dependencies(&self) -> Vec<String> {
        let mut set: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for pkg in self.packages.values() {
            for dep in &pkg.dependencies {
                if self.levels.contains(&dep.level)
                    && !self.packages.contains_key(&dep.package.to_lowercase())
                {
                    set.insert(dep.package.clone());
                }
            }
        }
        set.into_iter().collect()
    }

    /// Build order for `name` and its active build-time dependencies:
    /// dependencies first, `name` last. Cycles are broken (a package is
    /// emitted once); dependencies that are not defined in the book are
    /// skipped (the caller may treat them as assumed present).
    pub fn topological_order(&self, name: &str) -> Option<Vec<String>> {
        let mut order: Vec<String> = Vec::new();
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut on_stack: BTreeSet<String> = BTreeSet::new();
        let target = self.get_package(name)?.name.clone();
        self.visit_order(&target, &mut visited, &mut on_stack, &mut order);
        Some(order)
    }

    fn visit_order(
        &self,
        name: &str,
        visited: &mut BTreeSet<String>,
        on_stack: &mut BTreeSet<String>,
        order: &mut Vec<String>,
    ) {
        if !visited.insert(name.to_lowercase()) || on_stack.contains(&name.to_lowercase()) {
            return;
        }
        on_stack.insert(name.to_lowercase());
        let mut deps = self.get_deps_by_package_name(name);
        deps.sort_by(|a, b| a.package.cmp(&b.package));
        for dep in deps {
            if dep.runtime {
                // Runtime-only dependencies are not needed for the build.
                continue;
            }
            if self.get_package(&dep.package).is_none() {
                continue; // Not in the book; assumed present.
            }
            self.visit_order(&dep.package, visited, on_stack, order);
        }
        on_stack.remove(&name.to_lowercase());
        order.push(name.to_string());
    }

    pub fn to_file(&self) -> GraphFile {
        let mut packages: Vec<Package> = self.packages.values().cloned().collect();
        for pkg in packages.iter_mut() {
            pkg.dependencies.retain(|d| self.levels.contains(&d.level));
            pkg.dependencies
                .sort_by(|a, b| (a.level, &a.package).cmp(&(b.level, &b.package)));
        }
        GraphFile {
            levels: self.levels.clone(),
            package_count: packages.len(),
            packages,
            unresolved: self.unresolved_dependencies(),
        }
    }

    /// Write the graph as JSON into `out_dir`; returns the written path.
    pub fn write_json(&self, out_dir: &Path) -> Result<PathBuf, String> {
        fs::create_dir_all(out_dir).map_err(|e| format!("creating {}: {e}", out_dir.display()))?;
        let path = out_dir.join("graph.json");
        let json = serde_json::to_string_pretty(&self.to_file())
            .map_err(|e| format!("serializing graph: {e}"))?;
        fs::write(&path, json).map_err(|e| format!("writing {path:?}: {e}"))?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkg(name: &str, deps: &[(&str, Level)]) -> Package {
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
            installation: Vec::new(),
            download: None,
            extra_downloads: Vec::new(),
        }
    }

    #[test]
    fn filters_by_level_and_finds_cycles() {
        let graph = DependencyGraph::new(
            vec![
                pkg("a", &[("b", Level::Required), ("c", Level::Optional)]),
                pkg("b", &[("c", Level::Recommended), ("a", Level::Required)]),
                pkg("c", &[]),
            ],
            vec![Level::Required, Level::Recommended],
        );

        let deps = graph.get_deps_by_package_name("a");
        assert_eq!(deps.len(), 1);
        assert_eq!(deps[0].package, "b");

        let tree = graph.full_dep_tree("a").unwrap();
        assert_eq!(tree.children.len(), 1);
        let b = &tree.children[0];
        assert_eq!(b.package, "b");
        assert_eq!(b.children.len(), 2);
        // a -> b -> a is a cycle
        let back = b.children.iter().find(|c| c.package == "a").unwrap();
        assert!(back.is_cycle);
        assert!(back.children.is_empty());

        let dependents = graph.dependents_of("c");
        assert_eq!(dependents.len(), 1);
        assert_eq!(dependents[0].0, "b");
    }

    #[test]
    fn duplicate_packages_keep_first() {
        let first = pkg("dup", &[("one", Level::Required)]);
        let second = pkg("dup", &[("two", Level::Optional)]);
        let graph = DependencyGraph::new(vec![first, second], Level::ALL.to_vec());
        assert_eq!(graph.len(), 1);
        let deps = graph.get_deps_by_package_name("dup");
        assert_eq!(deps.len(), 1);
        assert_eq!(deps[0].package, "one");
    }

    #[test]
    fn empty_graph_queries_return_none() {
        let graph = DependencyGraph::new(Vec::new(), Level::ALL.to_vec());
        assert!(graph.is_empty());
        assert!(graph.package_names().is_empty());
        assert!(graph.get_package("x").is_none());
        assert!(graph.full_dep_tree("x").is_none());
        assert!(graph.get_deps_by_package_name("x").is_empty());
        assert!(graph.dependents_of("x").is_empty());
        assert!(graph.unresolved_dependencies().is_empty());
    }

    #[test]
    fn package_names_are_sorted_and_lookup_is_case_insensitive() {
        let graph = DependencyGraph::new(
            vec![pkg("charlie", &[]), pkg("alpha", &[]), pkg("bravo", &[])],
            Level::ALL.to_vec(),
        );
        assert_eq!(graph.package_names(), vec!["alpha", "bravo", "charlie"]);
        assert!(graph.get_package("ALPHA").is_some());
        assert!(graph.get_package("Alpha").is_some());
    }

    #[test]
    fn mixed_case_names_are_found_everywhere() {
        // Regression: map keys and lookups must agree on casing, or
        // packages like `libXau` become invisible (deps dropped, edges lost).
        let graph = DependencyGraph::new(
            vec![
                pkg("libxcb", &[("libXau", Level::Required)]),
                pkg("libXau", &[("libXdmcp", Level::Required)]),
                pkg("libXdmcp", &[]),
            ],
            Level::ALL.to_vec(),
        );

        assert!(graph.get_package("libxau").is_some());
        assert!(graph.get_package("LIBXAU").is_some());
        assert_eq!(
            graph.get_deps_by_package_name("libxcb")[0].package,
            "libXau"
        );
        assert_eq!(
            graph
                .dependents_of("libxau")
                .into_iter()
                .map(|(n, _)| n)
                .collect::<Vec<_>>(),
            vec!["libxcb"]
        );
        assert!(
            !graph
                .unresolved_dependencies()
                .iter()
                .any(|u| u.eq_ignore_ascii_case("libXau"))
        );

        let order = graph.topological_order("libxcb").unwrap();
        assert_eq!(order, vec!["libXdmcp", "libXau", "libxcb"]);
    }

    #[test]
    fn full_dep_tree_expands_each_package_once() {
        // Diamond: a -> {b, c}, b -> d, c -> d
        let graph = DependencyGraph::new(
            vec![
                pkg("a", &[("b", Level::Required), ("c", Level::Required)]),
                pkg("b", &[("d", Level::Required)]),
                pkg("c", &[("d", Level::Required)]),
                pkg("d", &[]),
            ],
            Level::ALL.to_vec(),
        );
        let tree = graph.full_dep_tree("a").unwrap();
        let under_b = tree.children.iter().find(|c| c.package == "b").unwrap();
        let under_c = tree.children.iter().find(|c| c.package == "c").unwrap();
        let d_via_b = under_b.children.iter().find(|c| c.package == "d").unwrap();
        let d_via_c = under_c.children.iter().find(|c| c.package == "d").unwrap();
        assert!(!d_via_b.is_cycle, "first expansion of d keeps its subtree");
        assert!(d_via_c.is_cycle, "second reference to d is a leaf");
        assert!(d_via_c.children.is_empty());
    }

    #[test]
    fn topological_order_puts_dependencies_first_and_target_last() {
        // Diamond: a -> {b, c}, b -> d, c -> d
        let graph = DependencyGraph::new(
            vec![
                pkg("a", &[("b", Level::Required), ("c", Level::Required)]),
                pkg("b", &[("d", Level::Required)]),
                pkg("c", &[("d", Level::Required)]),
                pkg("d", &[]),
            ],
            Level::ALL.to_vec(),
        );
        let order = graph.topological_order("a").unwrap();
        assert_eq!(order.last().unwrap(), "a");
        assert_eq!(order.len(), 4, "d must appear exactly once: {order:?}");
        let target_pos = order.iter().position(|n| n == "a").unwrap();
        for dep in ["b", "c", "d"] {
            assert!(order.iter().position(|n| n == dep).unwrap() < target_pos);
        }
    }

    #[test]
    fn topological_order_breaks_cycles_and_skips_unknown() {
        let mut a = pkg("a", &[("b", Level::Required)]);
        a.dependencies.push(Dependency {
            package: "external".into(),
            level: Level::Required,
            runtime: false,
            revision: None,
            version: None,
        });
        let graph = DependencyGraph::new(
            vec![a, pkg("b", &[("a", Level::Required)])],
            Level::ALL.to_vec(),
        );
        let order = graph.topological_order("a").unwrap();
        assert!(order.iter().any(|n| n == "a") && order.iter().any(|n| n == "b"));
        assert!(!order.iter().any(|n| n == "external"));
        assert!(graph.topological_order("zzz").is_none());
    }

    #[test]
    fn self_dependency_terminates() {
        let graph = DependencyGraph::new(
            vec![pkg("a", &[("a", Level::Required)])],
            Level::ALL.to_vec(),
        );
        let tree = graph.full_dep_tree("a").unwrap();
        assert_eq!(tree.children.len(), 1);
        assert!(tree.children[0].is_cycle);
        assert!(tree.children[0].children.is_empty());
    }

    #[test]
    fn deep_chain_terminates_at_max_depth() {
        let n = 64;
        let packages: Vec<Package> = (0..n)
            .map(|i| Package {
                name: format!("p{i:02}"),
                version: None,
                source: "t.xml".into(),
                dependencies: if i + 1 < n {
                    vec![Dependency {
                        package: format!("p{:02}", i + 1),
                        level: Level::Required,
                        runtime: false,
                        revision: None,
                        version: None,
                    }]
                } else {
                    Vec::new()
                },
                installation: Vec::new(),
                download: None,
                extra_downloads: Vec::new(),
            })
            .collect();
        let graph = DependencyGraph::new(packages, Level::ALL.to_vec());
        let tree = graph.full_dep_tree("p00").unwrap();
        // Walk the single chain down to its leaf.
        let mut node: &DepNode = &tree;
        let mut steps = 0;
        while !node.children.is_empty() {
            node = &node.children[0];
            steps += 1;
            assert!(steps < 1000, "tree did not terminate");
        }
        assert!(node.is_cycle, "chain must stop at the depth limit");
    }

    #[test]
    fn dependents_are_sorted_and_level_filtered() {
        let graph = DependencyGraph::new(
            vec![
                pkg("zulu", &[("core", Level::Required)]),
                pkg("alpha", &[("core", Level::Optional)]),
            ],
            vec![Level::Required],
        );
        let dependents = graph.dependents_of("core");
        assert_eq!(dependents.len(), 1);
        assert_eq!(dependents[0].0, "zulu");
        // Case-insensitive target lookup.
        assert_eq!(graph.dependents_of("CORE").len(), 1);
    }

    #[test]
    fn to_file_filters_levels_and_lists_unresolved() {
        let graph = DependencyGraph::new(
            vec![
                pkg("a", &[("missing", Level::Required), ("b", Level::Optional)]),
                pkg("b", &[]),
            ],
            vec![Level::Required],
        );
        let file = graph.to_file();
        assert_eq!(file.package_count, 2);
        assert_eq!(file.levels, vec![Level::Required]);
        let a = file.packages.iter().find(|p| p.name == "a").unwrap();
        assert_eq!(a.dependencies.len(), 1);
        assert_eq!(a.dependencies[0].package, "missing");
        // Only active levels count as unresolved: optional `b` is defined anyway.
        assert_eq!(file.unresolved, vec!["missing"]);
    }

    #[test]
    fn graph_file_serde_roundtrip() {
        let graph = DependencyGraph::new(
            vec![pkg("a", &[("b", Level::Required)]), pkg("b", &[])],
            vec![Level::Required],
        );
        let file = graph.to_file();
        let json = serde_json::to_string(&file).unwrap();
        let back: GraphFile = serde_json::from_str(&json).unwrap();
        assert_eq!(back.package_count, 2);
        assert_eq!(back.levels, vec![Level::Required]);
        let a = back.packages.iter().find(|p| p.name == "a").unwrap();
        assert_eq!(a.dependencies.len(), 1);
    }
}
