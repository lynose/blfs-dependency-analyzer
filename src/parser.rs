use std::fs;
use std::path::{Path, PathBuf};

use quick_xml::Reader;
use quick_xml::events::Event;

use crate::entities::Entities;
use crate::models::{Dependency, Level, Package};

/// Parse one DocBook XML file and return every package section (`<sect1 id=...>`)
/// found in it, with its declared dependencies.
pub fn parse_file(path: &Path) -> Result<Vec<Package>, String> {
    let data = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse_bytes(&data, path)
}

/// Parse package sections from already-read XML bytes.
fn parse_bytes(data: &[u8], path: &Path) -> Result<Vec<Package>, String> {
    let mut reader = Reader::from_reader(data);

    let mut packages: Vec<Package> = Vec::new();
    let mut pkg_stack: Vec<Package> = Vec::new();
    // `Some(level)` when inside a `<para role="...">`.
    let mut para_roles: Vec<Option<Level>> = Vec::new();
    // `Some(revision)` when inside a `<phrase revision="...">`.
    let mut revisions: Vec<Option<String>> = Vec::new();

    let mut buf = Vec::new();
    loop {
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        match event {
            Event::Start(e) => match e.local_name().as_ref() {
                "sect1" => {
                    if let Some(id) = attr(&e, "id") {
                        pkg_stack.push(Package {
                            name: id,
                            version: None,
                            source: path.to_string_lossy().into_owned(),
                            dependencies: Vec::new(),
                        });
                    }
                }
                "para" => para_roles.push(attr(&e, "role").and_then(|r| Level::parse(&r))),
                "phrase" => {
                    let rev = attr(&e, "revision");
                    revisions.push(rev);
                }
                "xref" | "link" => {
                    capture_dep(&mut pkg_stack, &para_roles, &revisions, &e);
                }
                _ => {}
            },
            // Self-closing tags (`<xref linkend="..."/>`) arrive as `Empty`.
            Event::Empty(e) => match e.local_name().as_ref() {
                "xref" | "link" => {
                    capture_dep(&mut pkg_stack, &para_roles, &revisions, &e);
                }
                _ => {}
            },
            Event::End(e) => match e.local_name().as_ref() {
                "sect1" => {
                    if let Some(pkg) = pkg_stack.pop() {
                        packages.push(pkg);
                    }
                }
                "para" => {
                    para_roles.pop();
                }
                "phrase" => {
                    revisions.pop();
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }

    if !pkg_stack.is_empty() {
        // Unbalanced markup: keep what we have rather than failing.
        packages.extend(pkg_stack.into_iter().rev());
    }
    Ok(packages)
}

/// Walk the book and parse every XML file. Files that fail to parse are
/// skipped with a warning on stderr. Versions are resolved from entities.
pub fn parse_book(book: &Path) -> Result<Vec<Package>, String> {
    if !book.is_dir() {
        return Err(format!("book directory not found: {}", book.display()));
    }
    let mut entities = Entities::load_book(book)?;

    let mut packages: Vec<Package> = Vec::new();
    let mut failed: Vec<(PathBuf, String)> = Vec::new();
    for file in walk_xml_files(book) {
        let Ok(data) = fs::read(&file) else {
            failed.push((file, "unreadable".into()));
            continue;
        };
        // Merge the file's own DOCTYPE entities (per-file versions, etc.).
        entities.extend(Entities::from_text(&String::from_utf8_lossy(&data)));
        match parse_bytes(&data, &file) {
            Ok(pkgs) => packages.extend(pkgs),
            Err(e) => failed.push((file, e)),
        }
    }

    for pkg in packages.iter_mut() {
        pkg.version = entities.version_of(&pkg.name);
        for dep in pkg.dependencies.iter_mut() {
            dep.version = entities.version_of(&dep.package);
        }
    }

    for (file, err) in &failed {
        eprintln!("warning: skipping {}: {}", file.display(), err);
    }

    Ok(packages)
}

/// Record an `<xref>`/`<link>` dependency, if one is in context.
fn capture_dep(
    pkg_stack: &mut [Package],
    para_roles: &[Option<Level>],
    revisions: &[Option<String>],
    e: &quick_xml::events::BytesStart,
) {
    let Some(pkg) = pkg_stack.last_mut() else {
        return;
    };
    let Some(role) = para_roles.iter().rev().find_map(|r| *r) else {
        return;
    };
    let Some(linkend) = attr(e, "linkend") else {
        return;
    };
    let runtime = attr(e, "role").is_some_and(|r| r == "runtime");
    let revision = revisions.iter().rev().find_map(|r| r.clone());
    let dep = Dependency {
        package: linkend,
        level: role,
        runtime,
        revision,
        version: None,
    };
    if !pkg.dependencies.iter().any(|d| d == &dep) {
        pkg.dependencies.push(dep);
    }
}

/// Read the value of attribute `key` on a start/empty tag, if present.
fn attr(e: &quick_xml::events::BytesStart, key: &str) -> Option<String> {
    e.try_get_attribute(key)
        .ok()
        .flatten()
        .map(|a| a.value.as_ref().to_string())
}

fn walk_xml_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().map(|n| n == ".git").unwrap_or(false) {
                continue;
            }
            out.extend(walk_xml_files(&path));
        } else if path.extension().is_some_and(|e| e == "xml") {
            out.push(path);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_role_runtime_and_revision() {
        let dir = std::env::temp_dir().join(format!("blfs-parser-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let xml = r#"<?xml version="1.0"?>
<sect1 id="alpha" xreflabel="Alpha-1.0;">
  <title>Alpha</title>
  <sect2 role="package">
    <bridgehead renderas="sect4">Required</bridgehead>
    <para role="required">
      <xref linkend="beta"/>, <xref linkend="gamma"/> (part), and at runtime:
      <xref role="runtime" linkend="delta"/>
    </para>
    <bridgehead renderas="sect4">Recommended</bridgehead>
    <para role="recommended">
      <phrase revision="sysv"><xref linkend="epsilon"/></phrase>,
      <phrase revision="systemd"><xref role="runtime" linkend="zeta"/></phrase>
    </para>
    <bridgehead renderas="sect4">Optional</bridgehead>
    <para role="optional">
      <link linkend="eta"/>
    </para>
    <note>
      <para>xrefs here must be ignored: <xref linkend="theta"/></para>
    </note>
  </sect2>
</sect1>"#;
        let path = dir.join("alpha.xml");
        fs::write(&path, xml).unwrap();

        let pkgs = parse_file(&path).unwrap();
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(pkgs.len(), 1);
        let pkg = &pkgs[0];
        assert_eq!(pkg.name, "alpha");
        assert_eq!(pkg.dependencies.len(), 6);

        let by_name = |n: &str| pkg.dependencies.iter().find(|d| d.package == n).unwrap();
        assert_eq!(by_name("beta").level, Level::Required);
        assert!(!by_name("beta").runtime);
        assert!(by_name("delta").runtime);
        assert_eq!(by_name("epsilon").revision.as_deref(), Some("sysv"));
        assert_eq!(by_name("zeta").revision.as_deref(), Some("systemd"));
        assert!(by_name("zeta").runtime);
        assert_eq!(by_name("eta").level, Level::Optional);
        assert!(pkg.dependencies.iter().all(|d| d.package != "theta"));
    }

    #[test]
    fn duplicate_xrefs_are_captured_once() {
        let xml = r#"<sect1 id="alpha">
  <para role="required"><xref linkend="beta"/><xref linkend="beta"/></para>
</sect1>"#;
        let pkgs = parse_bytes(xml.as_bytes(), Path::new("t.xml")).unwrap();
        assert_eq!(pkgs[0].dependencies.len(), 1);
        assert_eq!(pkgs[0].dependencies[0].package, "beta");
    }

    #[test]
    fn xref_without_linkend_is_ignored() {
        let xml = r#"<sect1 id="alpha">
  <para role="required"><xref linkend="beta"/><xref/></para>
</sect1>"#;
        let pkgs = parse_bytes(xml.as_bytes(), Path::new("t.xml")).unwrap();
        assert_eq!(pkgs[0].dependencies.len(), 1);
        assert_eq!(pkgs[0].dependencies[0].package, "beta");
    }

    #[test]
    fn file_without_sect1_yields_no_packages() {
        let pkgs = parse_bytes(
            b"<book><chapter><title>t</title></chapter></book>",
            Path::new("t.xml"),
        )
        .unwrap();
        assert!(pkgs.is_empty());
    }

    #[test]
    fn unbalanced_sect1_is_still_emitted() {
        let xml = r#"<sect1 id="alpha"><para role="required"><xref linkend="beta"/></para>"#;
        let pkgs = parse_bytes(xml.as_bytes(), Path::new("t.xml")).unwrap();
        assert_eq!(pkgs.len(), 1);
        assert_eq!(pkgs[0].name, "alpha");
        assert_eq!(pkgs[0].dependencies.len(), 1);
    }

    #[test]
    fn parse_file_missing_file_is_an_error() {
        let result = parse_file(Path::new("/nonexistent/blfs-file.xml"));
        assert!(result.is_err());
    }

    #[test]
    fn parse_book_requires_existing_directory() {
        let err = parse_book(Path::new("/nonexistent/blfs")).unwrap_err();
        assert!(err.contains("book directory not found"));
    }

    #[test]
    fn parse_book_resolves_versions_from_ent_files() {
        let dir = std::env::temp_dir().join(format!("blfs-book-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("alpha.xml"),
            r#"<sect1 id="alpha"><title>alpha</title>
               <para role="required"><xref linkend="beta"/></para>
             </sect1>"#,
        )
        .unwrap();
        fs::write(
            dir.join("beta.xml"),
            r#"<sect1 id="beta"><title>beta</title></sect1>"#,
        )
        .unwrap();
        fs::write(
            dir.join("packages.ent"),
            r#"<!ENTITY alpha-version "1.2">
               <!ENTITY beta-minor "9">
               <!ENTITY beta-version "&beta-minor;.4">"#,
        )
        .unwrap();

        let pkgs = parse_book(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);

        let alpha = pkgs.iter().find(|p| p.name == "alpha").unwrap();
        let beta = pkgs.iter().find(|p| p.name == "beta").unwrap();
        assert_eq!(alpha.version.as_deref(), Some("1.2"));
        assert_eq!(beta.version.as_deref(), Some("9.4"));
        let dep = &alpha.dependencies[0];
        assert_eq!(dep.package, "beta");
        assert_eq!(dep.version.as_deref(), Some("9.4"));
    }
}
