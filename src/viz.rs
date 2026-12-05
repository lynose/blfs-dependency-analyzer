use crate::graph::DependencyGraph;
use crate::models::{DepNode, Level};

/// Render a dependency tree as an indented ASCII tree.
pub fn render_tree(node: &DepNode) -> String {
    let mut out = String::new();
    render_node(&mut out, node, "", true, true);
    out
}

fn render_node(out: &mut String, node: &DepNode, prefix: &str, is_last: bool, is_root: bool) {
    let mut label = node.package.clone();
    if let Some(v) = &node.version {
        label.push_str("  ");
        label.push_str(v);
    }
    let mut meta: Vec<&str> = Vec::new();
    if let Some(l) = node.level {
        meta.push(l.as_str());
    }
    if node.runtime {
        meta.push("runtime");
    }
    if let Some(r) = &node.revision {
        meta.push(r.as_str());
    }
    if !meta.is_empty() {
        label.push_str("  [");
        label.push_str(&meta.join(", "));
        label.push(']');
    }
    if node.is_cycle {
        label.push_str("  (cycle)");
    }

    if is_root {
        out.push_str(&label);
        out.push('\n');
    } else {
        out.push_str(prefix);
        out.push_str(if is_last { "└── " } else { "├── " });
        out.push_str(&label);
        out.push('\n');
    }

    let child_prefix = if is_root {
        String::new()
    } else {
        format!("{prefix}{}", if is_last { "    " } else { "│   " })
    };
    let n = node.children.len();
    for (i, child) in node.children.iter().enumerate() {
        render_node(out, child, &child_prefix, i + 1 == n, false);
    }
}

/// Mermaid edge arrow per level.
fn arrow(level: Level) -> &'static str {
    match level {
        Level::Required => "==>",
        Level::Recommended => "-->",
        Level::Optional => "-.->",
    }
}

fn node_id(name: &str) -> String {
    // Package ids are already [a-z0-9-], but be safe for arbitrary names.
    let mut id: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if id.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        id.insert(0, '_');
    }
    id
}

fn node_label(name: &str, version: Option<&str>) -> String {
    match version {
        Some(v) if !v.is_empty() => format!("{name} {v}"),
        _ => name.to_string(),
    }
}

/// Mermaid diagram of one package's full dependency tree.
pub fn render_package_mermaid(graph: &DependencyGraph, name: &str) -> Option<String> {
    let tree = graph.full_dep_tree(name)?;
    let mut out = String::from("graph TD\n");
    let mut emitted: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();

    fn walk(out: &mut String, node: &DepNode, emitted: &mut std::collections::BTreeSet<String>) {
        let id = node_id(&node.package);
        if !emitted.contains(&id) {
            emitted.insert(id.clone());
            out.push_str(&format!(
                "    {id}[\"{}\"]\n",
                node_label(&node.package, node.version.as_deref())
            ));
        }
        for child in &node.children {
            if !emitted.contains(&node_id(&child.package)) {
                emitted.insert(node_id(&child.package));
                out.push_str(&format!(
                    "    {}[\"{}\"]\n",
                    node_id(&child.package),
                    node_label(&child.package, child.version.as_deref())
                ));
            }
            let level = child.level.unwrap_or(Level::Required);
            let mut label = level.as_str().to_string();
            if child.runtime {
                label.push_str(", runtime");
            }
            if let Some(r) = &child.revision {
                label.push_str(", ");
                label.push_str(r);
            }
            out.push_str(&format!(
                "    {} {}|\"{}\"| {}\n",
                node_id(&node.package),
                arrow(level),
                label,
                node_id(&child.package)
            ));
            walk(out, child, emitted);
        }
    }

    walk(&mut out, &tree, &mut emitted);
    Some(out)
}

/// Mermaid diagram of the whole book: every package node and every
/// active dependency edge.
pub fn render_full_mermaid(graph: &DependencyGraph) -> String {
    let mut out = String::from("graph TD\n");
    let mut ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();

    for pkg in graph.package_names() {
        let id = node_id(&pkg);
        if ids.insert(id.clone()) {
            let label = graph
                .get_package(&pkg)
                .and_then(|p| p.version.clone())
                .map(|v| node_label(&pkg, Some(&v)))
                .unwrap_or_else(|| pkg.clone());
            out.push_str(&format!("    {id}[\"{label}\"]\n"));
        }
    }

    for pkg in graph.package_names() {
        let from = node_id(&pkg);
        for dep in graph.get_deps_by_package_name(&pkg) {
            let to = node_id(&dep.package);
            let mut label = dep.level.as_str().to_string();
            if dep.runtime {
                label.push_str(", runtime");
            }
            if let Some(r) = &dep.revision {
                label.push_str(", ");
                label.push_str(r);
            }
            out.push_str(&format!(
                "    {from} {}|\"{label}\"| {to}\n",
                arrow(dep.level)
            ));
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Dependency, Package};

    fn pkg(name: &str, deps: &[(&str, Level)]) -> Package {
        Package {
            name: name.into(),
            version: Some("1.0".into()),
            source: "t.xml".into(),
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
    fn ascii_tree_shapes() {
        let graph = DependencyGraph::new(
            vec![
                pkg("a", &[("b", Level::Required), ("c", Level::Optional)]),
                pkg("b", &[]),
                pkg("c", &[]),
            ],
            Level::ALL.to_vec(),
        );
        let tree = render_tree(graph.full_dep_tree("a").as_ref().unwrap());
        assert!(tree.starts_with("a  1.0\n"));
        assert!(tree.contains("├── b  1.0  [required]"));
        assert!(tree.contains("└── c  1.0  [optional]"));
    }

    #[test]
    fn mermaid_edges_per_level() {
        let graph = DependencyGraph::new(
            vec![
                pkg("a", &[("b", Level::Required), ("c", Level::Optional)]),
                pkg("b", &[]),
                pkg("c", &[]),
            ],
            Level::ALL.to_vec(),
        );
        let mmd = render_full_mermaid(&graph);
        assert!(mmd.contains("a ==>|\"required\"| b"));
        assert!(mmd.contains("a -.->|\"optional\"| c"));
    }

    #[test]
    fn cycle_nodes_are_marked() {
        let graph = DependencyGraph::new(
            vec![
                pkg("a", &[("b", Level::Required)]),
                pkg("b", &[("a", Level::Required)]),
            ],
            Level::ALL.to_vec(),
        );
        let tree = render_tree(graph.full_dep_tree("a").as_ref().unwrap());
        assert!(tree.contains("(cycle)"), "got:\n{tree}");
    }

    #[test]
    fn package_mermaid_labels_runtime_and_revision_edges() {
        let b = Package {
            name: "b".into(),
            version: Some("1.0".into()),
            source: "t.xml".into(),
            dependencies: vec![Dependency {
                package: "c".into(),
                level: Level::Recommended,
                runtime: true,
                revision: Some("systemd".into()),
                version: None,
            }],
            installation: Vec::new(),
            download: None,
            extra_downloads: Vec::new(),
        };
        let c = pkg("c", &[]);
        let graph = DependencyGraph::new(vec![b, c], Level::ALL.to_vec());
        let mmd = render_package_mermaid(&graph, "b").unwrap();
        assert!(
            mmd.contains("b -->|\"recommended, runtime, systemd\"| c"),
            "got:\n{mmd}"
        );
    }

    #[test]
    fn package_mermaid_is_none_for_unknown_package() {
        let graph = DependencyGraph::new(vec![pkg("a", &[])], Level::ALL.to_vec());
        assert!(render_package_mermaid(&graph, "zzz").is_none());
    }

    #[test]
    fn node_ids_are_safe_identifiers() {
        let graph = DependencyGraph::new(
            vec![pkg("9lives", &[("a.b", Level::Required)]), pkg("a.b", &[])],
            Level::ALL.to_vec(),
        );
        let mmd = render_full_mermaid(&graph);
        assert!(mmd.contains("_9lives["), "got:\n{mmd}");
        assert!(mmd.contains("a_b["), "got:\n{mmd}");
    }

    #[test]
    fn full_mermaid_links_unresolved_targets_without_defining_them() {
        let graph = DependencyGraph::new(
            vec![pkg("a", &[("missing", Level::Required)])],
            Level::ALL.to_vec(),
        );
        let mmd = render_full_mermaid(&graph);
        assert!(mmd.contains("a ==>|\"required\"| missing"));
        assert!(!mmd.contains("missing["), "got:\n{mmd}");
    }

    #[test]
    fn diamond_emits_shared_node_once() {
        let graph = DependencyGraph::new(
            vec![
                pkg("a", &[("b", Level::Required), ("c", Level::Required)]),
                pkg("b", &[("d", Level::Required)]),
                pkg("c", &[("d", Level::Required)]),
                pkg("d", &[]),
            ],
            Level::ALL.to_vec(),
        );
        let mmd = render_package_mermaid(&graph, "a").unwrap();
        assert_eq!(mmd.matches("d[\"d 1.0\"").count(), 1, "got:\n{mmd}");
    }

    #[test]
    fn tree_root_without_version_is_bare() {
        let plain = Package {
            name: "a".into(),
            version: None,
            source: "t.xml".into(),
            dependencies: Vec::new(),
            installation: Vec::new(),
            download: None,
            extra_downloads: Vec::new(),
        };
        let graph = DependencyGraph::new(vec![plain], Level::ALL.to_vec());
        let tree = render_tree(graph.full_dep_tree("a").as_ref().unwrap());
        assert_eq!(tree, "a\n");
    }
}
