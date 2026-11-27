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
    /// Build a graph from parsed packages, deduplicated by name.
    /// `levels` controls which dependency edges are considered active.
    pub fn new(packages: Vec<Package>, levels: Vec<Level>) -> Self {
        let mut map = BTreeMap::new();
        for pkg in packages {
            map.entry(pkg.name.clone()).or_insert(pkg);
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
                if dep.package == name && self.levels.contains(&dep.level) {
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
                if self.levels.contains(&dep.level) && !self.packages.contains_key(&dep.package) {
                    set.insert(dep.package.clone());
                }
            }
        }
        set.into_iter().collect()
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
}
