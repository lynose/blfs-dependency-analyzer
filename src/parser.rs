use std::fs;
use std::path::{Path, PathBuf};

use quick_xml::Reader;
use quick_xml::events::Event;

use crate::entities::Entities;
use crate::models::{BuildStep, Dependency, Level, Package, Role, StepKind};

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
    // Stack of `true` when inside a `<sect2 role="installation">`.
    let mut in_installation: Vec<bool> = Vec::new();
    // The currently captured `<screen>` (only inside an installation section),
    // `None` when outside any `<screen>`.
    let mut screen: Option<(Option<String>, Role)> = None;
    // Accumulates command text while inside `<userinput>`.
    let mut userinput: Option<String> = None;
    // `remap` attribute of the current `<userinput>` (decides the step kind).
    let mut pending_remap: Option<String> = None;
    // Whether the captured command contains a `<replaceable>` placeholder.
    let mut has_placeholder = false;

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
                            installation: Vec::new(),
                            download: None,
                        });
                    }
                }
                "sect2" => {
                    in_installation.push(attr(&e, "role").is_some_and(|r| r == "installation"));
                }
                "para" => para_roles.push(attr(&e, "role").and_then(|r| Level::parse(&r))),
                "phrase" => {
                    let rev = attr(&e, "revision");
                    revisions.push(rev);
                }
                "screen" => {
                    if in_install_section(&in_installation) {
                        let role = if attr(&e, "role").is_some_and(|r| r == "root") {
                            Role::Root
                        } else {
                            Role::User
                        };
                        screen = Some((attr(&e, "revision"), role));
                    }
                }
                "userinput" => {
                    if screen.is_some() {
                        pending_remap = attr(&e, "remap");
                        userinput = Some(String::new());
                    }
                }
                "replaceable" => {
                    if userinput.is_some() {
                        has_placeholder = true;
                    }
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
            Event::Text(t) => {
                if let Some(text) = userinput.as_mut() {
                    text.push_str(t.as_ref());
                }
            }
            // Entity references arrive as their own events (quick-xml 0.42).
            // Decode the five predefined ones to clean shell syntax; keep
            // general entities (`&xorg-server-version;`) intact for the
            // post-pass resolution via `Entities`.
            Event::GeneralRef(g) => {
                if let Some(text) = userinput.as_mut() {
                    push_entity_ref(text, &g.into_inner());
                }
            }
            Event::End(e) => match e.local_name().as_ref() {
                "sect1" => {
                    if let Some(pkg) = pkg_stack.pop() {
                        packages.push(pkg);
                    }
                }
                "sect2" => {
                    in_installation.pop();
                }
                "para" => {
                    para_roles.pop();
                }
                "phrase" => {
                    revisions.pop();
                }
                "screen" => {
                    if let Some((revision, role)) = screen.take()
                        && let Some(cmd) = userinput.take()
                        && let Some(pkg) = pkg_stack.last_mut()
                    {
                        let kind = StepKind::from_remap(pending_remap.as_deref());
                        pending_remap = None;
                        pkg.installation.push(BuildStep {
                            revision,
                            role,
                            kind,
                            command: cmd.trim().to_string(),
                            manual: has_placeholder,
                        });
                        has_placeholder = false;
                    }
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
        if let Some(url) = entities.download_url_of(&pkg.name) {
            let filename = url
                .rsplit('/')
                .next()
                .map(str::to_string)
                .filter(|f| !f.is_empty());
            pkg.download = Some(crate::models::Download {
                url: Some(url),
                md5sum: entities.md5sum_of(&pkg.name),
                filename,
                size: entities.size_of(&pkg.name),
            });
        }
        for dep in pkg.dependencies.iter_mut() {
            dep.version = entities.version_of(&dep.package);
        }
        for step in pkg.installation.iter_mut() {
            step.command = entities.resolve_text(&step.command);
            // A step that still contains unresolvable entity references is
            // not runnable as-is (e.g. an archived package's version entity).
            if entities.has_unresolved(&step.command) {
                step.manual = true;
            }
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

/// `true` when the current `<sect2>` context is an installation section.
fn in_install_section(stack: &[bool]) -> bool {
    stack.iter().any(|b| *b)
}

/// Decode a predefined XML entity name to its character, or keep general
/// entities (`&name;`) / numeric references as-is for later resolution.
fn push_entity_ref(out: &mut String, name: &str) {
    match name {
        "lt" => out.push('<'),
        "gt" => out.push('>'),
        "quot" => out.push('"'),
        "apos" => out.push('\''),
        "amp" => out.push('&'),
        _ => {
            // Numeric character reference (`&#123;` / `&#x1F;`).
            if let Some(code) = parse_char_ref(name) {
                out.push(code);
                return;
            }
            // General entity: keep the token for `Entities::resolve_text`.
            out.push_str(&format!("&{name};"));
        }
    }
}

/// Decode a numeric character reference name (`#123` / `#x1F`).
fn parse_char_ref(name: &str) -> Option<char> {
    let digits = name.strip_prefix('#')?;
    let value: u32 = if let Some(hex) = digits
        .strip_prefix('x')
        .or_else(|| digits.strip_prefix('X'))
    {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        digits.parse().ok()?
    };
    char::from_u32(value)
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
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
            // `.git` and the book's `archive/` (superseded packages) are not
            // part of the current book and would shadow current versions.
            if name.as_deref() == Some(".git") || name.as_deref() == Some("archive") {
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
    fn installation_steps_are_captured() {
        let xml = r#"<sect1 id="alpha">
  <title>alpha</title>
  <sect2 role="installation">
    <screen revision="sysv"><userinput>sysv-build</userinput></screen>
    <screen revision="systemd"><userinput>systemd-build &amp;&amp;
make</userinput></screen>
    <screen role="root" revision="systemd"><userinput>ninja install &amp;&amp;
cat &gt;&gt; /etc/f &lt;&lt; "EOF"
<literal>line1
line2</literal>
EOF</userinput></screen>
    <screen><userinput remap="pre">patch -Np1 -i ../alpha-&alpha-version;-p1</userinput></screen>
    <screen role="root"><userinput>usermod -a -G group <replaceable>&lt;username&gt;</replaceable></userinput></screen>
  </sect2>
  <sect2 role="contents">
    <screen><userinput>must be ignored</userinput></screen>
  </sect2>
</sect1>"#;
        let pkgs = parse_bytes(xml.as_bytes(), Path::new("t.xml")).unwrap();
        let steps = &pkgs[0].installation;
        assert_eq!(steps.len(), 5, "got: {steps:?}");

        assert_eq!(steps[0].revision.as_deref(), Some("sysv"));
        assert_eq!(steps[0].kind, StepKind::Build);
        // Predefined entities become clean shell operators.
        assert_eq!(steps[1].command, "systemd-build &&\nmake");
        assert_eq!(steps[2].role, Role::Root);
        assert!(steps[2].command.contains("cat >> /etc/f << \"EOF\""));
        assert!(steps[2].command.contains("line1\nline2"));
        // `remap` sets the step kind.
        assert_eq!(steps[3].kind, StepKind::Pre);
        // General entities stay intact for post-pass resolution.
        assert!(steps[3].command.contains("&alpha-version;"));
        // <replaceable> placeholders mark the step as manual; the angle
        // brackets come from the decoded `&lt;`/`&gt;` entities.
        assert_eq!(steps[4].command, "usermod -a -G group <username>");
        assert!(steps[4].manual);
        assert!(!steps[0].manual && !steps[3].manual);
    }

    #[test]
    fn entity_ref_decoding() {
        let mut s = String::new();
        push_entity_ref(&mut s, "amp");
        push_entity_ref(&mut s, "xorg-server-version");
        push_entity_ref(&mut s, "#x65");
        push_entity_ref(&mut s, "#65");
        push_entity_ref(&mut s, "lt");
        assert_eq!(s, "&&xorg-server-version;eA<");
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
    fn parse_book_resolves_command_entities() {
        let dir = std::env::temp_dir().join(format!("blfs-cmd-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("alpha.xml"),
            r#"<sect1 id="alpha">
               <sect2 role="installation">
                 <screen><userinput>./configure --version=&alpha-version;</userinput></screen>
               </sect2>
             </sect1>"#,
        )
        .unwrap();
        fs::write(dir.join("pkgs.ent"), r#""<!ENTITY alpha-version "9.9.9""#).unwrap();

        let pkgs = parse_book(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(
            pkgs[0].installation[0].command,
            "./configure --version=9.9.9"
        );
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
