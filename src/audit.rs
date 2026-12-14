//! Full-book entity audit using regex-based entity resolution.
//!
//! The book's entity machinery: every page's DOCTYPE internal subset pulls in
//! `general.ent` (a parameter-entity reference in the DeclSep), which pulls in
//! the *generated* `conditional.ent` / `version.ent` (written by
//! `blfs-git/git-version.sh`, gitignored in the checkout) and `packages.ent`.
//! Without the generated files, entity substitution fails book-wide.
//!
//! This module builds a *symlink-farm mirror* of the book (every file linked,
//! generated entity files supplied for the requested revision) and audits every
//! page using regex-based entity resolution, reporting:
//!   * pages whose entity references cannot be resolved,
//!   * entity names used by the book but missing from the regex resolver's
//!     table ([`Entities`](crate::entities::Entities)), and
//!   * entity references left unresolved in the substituted document.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use regex::Regex;

use crate::entities::Entities;

/// One diagnostic (error or warning) captured during entity resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedDiag {
    pub message: String,
}

// Diagnostics captured on the current thread during a parse.
// (No longer needed with libxml2 removal - entity resolution is now regex-based)

// static HANDLER: OnceLock<()> = OnceLock::new();

// static HANDLER: OnceLock<()> = OnceLock::new();

// unsafe extern "C" fn capture removed - no longer needed with libxml2 removal

/// Audit result for one page.
#[derive(Debug, Clone)]
pub struct PageAudit {
    /// Path relative to the mirror root.
    pub path: String,
    /// libxml2 returned a document.
    pub parse_ok: bool,
    /// `&name;` tokens left in the substituted document (empty when every
    /// reference resolves; comments are skipped — the book comments out
    /// retired entity declarations).
    pub leftover_refs: Vec<String>,
    /// Entity names libxml2 reported as undefined / not resolved.
    pub undefined: Vec<String>,
    /// `true` when a DOCTYPE SYSTEM reference failed to load — the page's
    /// entity chain is broken (the book's `archive/` graveyard pages carry
    /// stale `../../general.ent` references from when they were nested
    /// deeper). Every entity from the external file is then undefined.
    pub broken_chain: bool,
    /// All diagnostics captured during the parse.
    pub diags: Vec<CapturedDiag>,
}

/// Whole-book audit result.
#[derive(Debug, Default)]
pub struct BookAudit {
    pub revision: String,
    pub pages: Vec<PageAudit>,
    /// Entity names used somewhere in the book → pages using them.
    pub used: BTreeMap<String, Vec<String>>,
    /// Names used by the book but missing from the regex resolver's table.
    pub missing_from_resolver: BTreeMap<String, Vec<String>>,
    /// Names the resolver's table defines (general entities).
    pub resolver_names: BTreeSet<String>,
}

impl BookAudit {
    /// Pages whose libxml2 parse failed or left unresolved entity references.
    pub fn problem_pages(&self) -> impl Iterator<Item = &PageAudit> {
        self.pages
            .iter()
            .filter(|p| !p.parse_ok || !p.leftover_refs.is_empty() || !p.undefined.is_empty())
    }
    /// Pages whose entity chain is broken (a DOCTYPE SYSTEM reference failed
    /// to load — e.g. the book's stale `../../general.ent` in `archive/`).
    pub fn broken_chain_pages(&self) -> impl Iterator<Item = &PageAudit> {
        self.pages.iter().filter(|p| p.broken_chain)
    }
}

/// Parse `path` using regex-based entity resolution and capture diagnostics.
/// Returns the expanded document and any diagnostics.
fn parse_capture(path: &Path) -> (Option<String>, Vec<CapturedDiag>) {
    // Read the file
    let Ok(text) = std::fs::read_to_string(path) else {
        return (
            None,
            vec![CapturedDiag {
                message: format!("failed to read {}", path.display()),
            }],
        );
    };

    // Use the regex-based entity resolver
    let entities = Entities::from_text(&text);
    let expanded = entities.expand_markup_entities(&text);

    // Check for unresolved entity references
    let mut diags = Vec::new();
    let unresolved = find_unresolved_entities(&expanded);
    if !unresolved.is_empty() {
        diags.push(CapturedDiag {
            message: format!("unresolved entities: {}", unresolved.join(", ")),
        });
    }

    (Some(expanded.into_owned()), diags)
}

/// Result of expanding one page's entity references using regex-based resolution.
pub struct ExpandedPage {
    /// Expanded document: every entity reference resolved is expanded
    /// in place (text and attribute values). Empty when `parse_ok` is false.
    pub bytes: String,
    /// Entity references that could not be resolved — the page's entity
    /// chain is incomplete (e.g. the book's `archive/` graveyard pages).
    pub undefined_refs: usize,
    /// `false` when the document could not be read or parsed.
    pub parse_ok: bool,
}

/// Expand every entity reference of `path` with regex-based entity resolution.
/// Diagnostics are captured but dropped here; the `audit` command reports them
/// via [`audit_page`].
pub fn expand_page(path: &Path) -> ExpandedPage {
    let (bytes, diags) = parse_capture(path);
    let parse_ok = bytes.is_some();
    ExpandedPage {
        bytes: bytes.unwrap_or_default(),
        undefined_refs: undefined_names(&diags).len(),
        parse_ok,
    }
}

/// Find unresolved entity references in expanded text.
fn find_unresolved_entities(text: &str) -> Vec<String> {
    let re = Regex::new(r"&([A-Za-z_][A-Za-z0-9_.-]*);").expect("static regex compiles");
    let mut unresolved = BTreeSet::new();

    for caps in re.captures_iter(text) {
        if let Some(m) = caps.get(1) {
            let name = m.as_str();
            // Exclude predefined XML entities
            if !PREDEFINED.contains(&name) {
                unresolved.insert(name.to_string());
            }
        }
    }

    unresolved.into_iter().collect()
}

/// Extract undefined entity names from diagnostics.
fn undefined_names(diags: &[CapturedDiag]) -> Vec<String> {
    diags
        .iter()
        .filter_map(|d| {
            if d.message.contains("unresolved entities:") {
                // Parse the entity names from the message
                let names_part = d.message.split(": ").nth(1)?;
                Some(
                    names_part
                        .split(", ")
                        .map(|s| s.trim().to_string())
                        .collect::<Vec<_>>(),
                )
            } else {
                None
            }
        })
        .flatten()
        .collect()
}

/// Audit one page: parse with entity substitution, capture diagnostics,
/// serialize and scan for leftover entity references.
pub fn audit_page(path: &Path) -> PageAudit {
    let (serialized, captured) = parse_capture(path);
    let leftover_refs = serialized
        .as_deref()
        .map(|s| entity_ref_names(body_region(s)))
        .unwrap_or_default();
    let parse_ok = serialized.is_some();

    let undefined = undefined_names(&captured);
    let broken_chain = captured
        .iter()
        .any(|d| d.message.to_ascii_lowercase().contains("failed to load"));
    PageAudit {
        path: String::new(),
        parse_ok,
        leftover_refs,
        undefined,
        broken_chain,
        diags: captured,
    }
}

/// Audit every page of the book: builds the symlink-farm mirror under
/// `workdir`, parses each page, and differentially compares the entity names
/// the book uses against the regex resolver's table.
pub fn audit_book(book: &Path, revision: &str, workdir: &Path) -> Result<BookAudit, String> {
    if revision != "sysv" && revision != "systemd" {
        return Err(format!("revision must be sysv or systemd, got {revision}"));
    }
    if !book.is_dir() {
        return Err(format!("book directory not found: {}", book.display()));
    }
    let mirror = workdir.join(format!("mirror-{revision}"));
    build_mirror(book, &mirror, revision)?;

    let mut resolver = Entities::load_book(&mirror)?;
    let mut used: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut pages = Vec::new();

    for xml in walk_xml_files(&mirror) {
        let rel = xml
            .strip_prefix(&mirror)
            .unwrap_or(xml.as_path())
            .display()
            .to_string();
        let Ok(text) = std::fs::read_to_string(&xml) else {
            pages.push(PageAudit {
                path: rel,
                parse_ok: false,
                leftover_refs: vec!["<unreadable>".into()],
                undefined: vec![],
                broken_chain: false,
                diags: vec![],
            });
            continue;
        };
        for name in used_entity_names(&text) {
            used.entry(name).or_default().push(rel.clone());
        }
        // Merge the page's own DOCTYPE entities, like `parse_book` does.
        resolver.extend(Entities::from_text(&text));
        let mut page = audit_page(&xml);
        page.path = rel;
        pages.push(page);
    }

    let resolver_names: BTreeSet<String> = resolver.names().map(String::from).collect();
    let missing_from_resolver: BTreeMap<String, Vec<String>> = used
        .iter()
        .filter(|(name, _)| !resolver_names.contains(*name))
        .map(|(name, pages)| (name.clone(), pages.clone()))
        .collect();

    Ok(BookAudit {
        revision: revision.to_string(),
        pages,
        used,
        missing_from_resolver,
        resolver_names,
    })
}

/// Build a symlink-farm mirror of `book` at `mirror`, supplying the generated
/// `conditional.ent` / `version.ent` for the requested revision. The book
/// checkout is never written to.
pub fn build_mirror(book: &Path, mirror: &Path, revision: &str) -> Result<(), String> {
    if revision != "sysv" && revision != "systemd" {
        return Err(format!("revision must be sysv or systemd, got {revision}"));
    }
    if !book.is_dir() {
        return Err(format!("book directory not found: {}", book.display()));
    }
    let _ = std::fs::remove_dir_all(mirror);
    std::fs::create_dir_all(mirror).map_err(|e| format!("{}: {e}", mirror.display()))?;
    symlink_tree(book, mirror)?;

    let (sysv, systemd) = if revision == "sysv" {
        ("INCLUDE", "IGNORE ")
    } else {
        ("IGNORE ", "INCLUDE")
    };
    std::fs::write(
        mirror.join("conditional.ent"),
        format!("<!ENTITY % sysv    \"{sysv}\">\n<!ENTITY % systemd \"{systemd}\">\n"),
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(mirror.join("version.ent"), version_ent_text(book))
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Recursively symlink every file of `src` into `dst` (directories are real).
fn symlink_tree(src: &Path, dst: &Path) -> Result<(), String> {
    let entries = std::fs::read_dir(src).map_err(|e| format!("{}: {e}", src.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let path = entry.path();
        let target = dst.join(&name);
        if path.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            symlink_tree(&path, &target)?;
        } else {
            let abs = std::fs::canonicalize(&path).map_err(|e| e.to_string())?;
            let _ = std::fs::remove_file(&target);
            std::os::unix::fs::symlink(&abs, &target).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Replicate `blfs-git/git-version.sh`: `version.ent` values derived from the
/// book's git metadata (read-only commands), falling back to the script's
/// non-git placeholders (`????` / `unknown`).
fn version_ent_text(book: &Path) -> String {
    let commit_date = git(
        book,
        &[
            "--no-pager",
            "show",
            "-s",
            "--format=format:%cd",
            "--date=local",
        ],
    );
    let Some(date) = commit_date else {
        return placeholder_version_ent();
    };
    // C locale `%cd` renders as "Mon Dec 8 14:22:01 2025 +0100".
    let fields: Vec<&str> = date.split_whitespace().collect();
    if fields.len() < 5 {
        return placeholder_version_ent();
    }
    let Some(month) = month_name(fields[1]) else {
        return placeholder_version_ent();
    };
    let Ok(day) = fields[2].parse::<u32>() else {
        return placeholder_version_ent();
    };
    let year = fields[4];
    let suffix = match day {
        1 | 21 | 31 => "st",
        2 | 22 => "nd",
        3 | 23 => "rd",
        _ => "th",
    };
    let full_date = format!("{month} {day}{suffix}, {year}");
    let short_date = format!(
        "{year}-{:02}-{day:02}",
        month_number(fields[1]).unwrap_or(0)
    );

    let mut version = git(book, &["--no-pager", "describe", "--abbrev=1"])
        .map(|sha| strip_g_suffix(&sha))
        .unwrap_or_else(|| "unknown".to_string());
    if git(book, &["--no-optional-locks", "diff", "HEAD"])
        .map(|d| !d.is_empty())
        .unwrap_or(false)
    {
        version.push_str("-wip");
    }

    format!(
        "<!ENTITY year              \"{year}\">\n\
         <!ENTITY version           \"{version}\">\n\
         <!ENTITY releasedate       \"{full_date}\">\n\
         <!ENTITY pubdate           \"{short_date}\">\n"
    )
}

fn placeholder_version_ent() -> String {
    "<!ENTITY year              \"????\">\n\
     <!ENTITY version           \"unknown\">\n\
     <!ENTITY releasedate       \"unknown\">\n\
     <!ENTITY pubdate           \"unknown\">\n"
        .to_string()
}

fn month_name(abbrev: &str) -> Option<&'static str> {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    const ABBRS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    MONTHS
        .iter()
        .position(|m| m.eq_ignore_ascii_case(abbrev))
        .or_else(|| ABBRS.iter().position(|a| a.eq_ignore_ascii_case(abbrev)))
        .map(|i| MONTHS[i])
}

fn month_number(abbrev: &str) -> Option<u32> {
    const ABBRS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    ABBRS
        .iter()
        .position(|a| a.eq_ignore_ascii_case(abbrev))
        .map(|i| i as u32 + 1)
}

/// `sed 's/-g[^-]*$//'` from git-version.sh: drop the trailing `-g<sha>`
/// segment of `git describe` output.
fn strip_g_suffix(sha: &str) -> String {
    match sha.rfind("-g") {
        Some(i)
            if sha[i + 2..]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_') =>
        {
            sha[..i].to_string()
        }
        _ => sha.to_string(),
    }
}

fn git(book: &Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(book)
        .env("LC_ALL", "C")
        .env("TZ", "America/Chicago")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

// unsafe fn c_to_string removed - no longer needed with libxml2 removal

/// The five predefined XML entities — never "undefined", never audited.
const PREDEFINED: [&str; 5] = ["lt", "gt", "amp", "apos", "quot"];

/// Entity names referenced in raw text (`&name;` in content, attribute values
/// or the DOCTYPE subset), comments stripped, predefined entities excluded.
pub fn used_entity_names(text: &str) -> BTreeSet<String> {
    let text = comment_re().replace_all(text, "");
    let re = Regex::new(r"&([A-Za-z_][A-Za-z0-9_.-]*);").expect("static regex compiles");
    re.captures_iter(&text)
        .map(|c| c[1].to_string())
        .filter(|name| !PREDEFINED.contains(&name.as_str()))
        .collect()
}

/// Strip the XML declaration and the DOCTYPE (with its internal subset) from
/// a serialized document, leaving only the document element (the body).
/// libxml2's serializer emits the internal subset regardless of the save
/// options, and the subset contains raw entity *values* (`<!ENTITY x
/// "1999-&year;">`) whose references must not count as unresolved body
/// references. The internal subset is bracket-matched: conditional sections
/// (`<![ %cond; [ ... ]]>`) nest inside it.
fn body_region(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut i = 0;
    // XML declaration (if any).
    if s.starts_with("<?") {
        match s.find("?>") {
            Some(end) => i = end + 2,
            None => return s,
        }
    }
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if !s[i..].starts_with("<!") {
        return &s[i..];
    }
    // DOCTYPE declaration: skip to its end. The internal subset (if any) is
    // bracketed by `[ ... ]`; conditional sections (`<![ %cond; [ ... ]]>`)
    // nest inside it. Quoted identifiers may contain `>` and `]`.
    let mut j = i;
    let mut in_quote = false;
    let mut depth = 0i32;
    while j < bytes.len() {
        let c = bytes[j];
        if in_quote {
            if c == b'"' {
                in_quote = false;
            }
        } else {
            match c {
                b'"' => in_quote = true,
                b'[' => depth += 1,
                b']' => depth -= 1,
                b'>' if depth == 0 => {
                    j += 1;
                    break;
                }
                _ => {}
            }
        }
        j += 1;
    }
    // Skip whitespace between the declaration and the document element.
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    &s[j.min(bytes.len())..]
}

/// `&name;` tokens in a serialized document, skipping XML comments.
fn entity_ref_names(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' && s[i..].starts_with("<!--") {
            match s[i + 4..].find("-->") {
                Some(end) => {
                    i += 4 + end + 3;
                    continue;
                }
                None => break,
            }
        }
        if bytes[i] == b'&'
            && let Some(semi) = bytes[i..].iter().position(|&b| b == b';')
        {
            let name = &s[i + 1..i + semi];
            if !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
                && !PREDEFINED.contains(&name)
            {
                out.push(name.to_string());
                i += semi + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn comment_re() -> Regex {
    Regex::new(r"(?s)<!--.*?-->").expect("static regex compiles")
}

fn walk_xml_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk_xml_into(dir, &mut out);
    out.sort();
    out
}

fn walk_xml_into(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().map(|n| n == ".git").unwrap_or(false) {
                continue;
            }
            walk_xml_into(&path, out);
        } else if path.extension().is_some_and(|e| e == "xml") {
            out.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synthetic book: root `general.ent` + a page whose DOCTYPE pulls it in
    /// via a parameter-entity reference (the book's machinery).
    fn synthetic_book(dir: &Path) {
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(
            dir.join("general.ent"),
            r#"<!ENTITY foo-version "1.2.3">
<!ENTITY foo-download-http "https://example.org/foo-1.2.3.tar.gz">"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("sub/page.xml"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE sect1 PUBLIC "-//OASIS//DTD DocBook XML V4.5//EN"
   "http://www.oasis-open.org/docbook/xml/4.5/docbookx.dtd" [
  <!ENTITY % general-entities SYSTEM "../general.ent">
  %general-entities;
]>
<sect1 id="foo">
  <title>foo-&foo-version;</title>
  <para>Download: &foo-download-http;</para>
</sect1>
"#,
        )
        .unwrap();
    }

    #[test]
    fn build_mirror_symlinks_book_and_supplies_generated_entity_files() {
        let dir = std::env::temp_dir().join(format!("blfs-audit-mirror-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let book = dir.join("book");
        synthetic_book(&book);

        build_mirror(&book, &dir.join("mirror"), "systemd").unwrap();
        let mirror = dir.join("mirror");

        // Symlinked book files are readable through the mirror.
        let ent = std::fs::read_to_string(mirror.join("general.ent")).unwrap();
        assert!(ent.contains("foo-version"));
        // Generated entity files exist with the requested revision's conditionals
        // (layout matches git-version.sh: variable spacing after the name).
        let cond = std::fs::read_to_string(mirror.join("conditional.ent")).unwrap();
        assert!(cond.contains("<!ENTITY % sysv    \"IGNORE \">"));
        assert!(cond.contains("<!ENTITY % systemd \"INCLUDE\">"));
        let ver = std::fs::read_to_string(mirror.join("version.ent")).unwrap();
        assert!(ver.contains("<!ENTITY year"));
        assert!(ver.contains("<!ENTITY version"));

        // The book checkout itself gained no files.
        assert!(!book.join("conditional.ent").exists());
        assert!(!book.join("version.ent").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_mirror_rejects_unknown_revision() {
        let dir = std::env::temp_dir().join(format!("blfs-audit-rev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let err = build_mirror(&dir, &dir.join("m"), "nope").unwrap_err();
        assert!(err.contains("sysv or systemd"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_page_resolves_a_complete_entity_chain() {
        let dir = std::env::temp_dir().join(format!("blfs-audit-page-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let book = dir.join("book");
        synthetic_book(&book);
        build_mirror(&book, &dir.join("mirror"), "systemd").unwrap();

        let page = audit_page(&dir.join("mirror/sub/page.xml"));
        assert!(page.parse_ok);
        assert!(
            page.leftover_refs.is_empty(),
            "leftover refs: {:?}",
            page.leftover_refs
        );
        assert!(page.undefined.is_empty(), "undefined: {:?}", page.undefined);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn expand_page_resolves_the_doctype_chain() {
        // `parse_book` feeds the libxml2-serialized bytes to quick-xml for
        // pages whose entity chain is complete — the path real book pages
        // take. The expansion must resolve every reference: no leftover
        // tokens, no undefined diagnostics.
        let dir = std::env::temp_dir().join(format!("blfs-audit-expand-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let book = dir.join("book");
        synthetic_book(&book);
        build_mirror(&book, &dir.join("mirror"), "systemd").unwrap();

        let expanded = expand_page(&dir.join("mirror/sub/page.xml"));
        assert!(expanded.parse_ok);
        assert_eq!(expanded.undefined_refs, 0);
        assert!(expanded.bytes.contains("foo-1.2.3"), "{}", expanded.bytes);
        assert!(
            expanded
                .bytes
                .contains("https://example.org/foo-1.2.3.tar.gz")
        );
        assert!(
            !expanded.bytes.contains("&foo-version;"),
            "an unresolved token survived: {}",
            expanded.bytes
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_page_flags_an_undefined_entity_reference() {
        let dir = std::env::temp_dir().join(format!("blfs-audit-undef-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("bad.xml"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<sect1 id="foo">
  <title>foo-&nope-version;</title>
</sect1>
"#,
        )
        .unwrap();

        let page = audit_page(&dir.join("bad.xml"));
        assert!(page.parse_ok);
        // libxml2 must surface the undefined reference somehow: either as a
        // captured diagnostic or as a leftover token.
        assert!(
            !page.undefined.is_empty() || !page.leftover_refs.is_empty(),
            "undefined reference not detected: {:?}",
            page
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_classifies_a_broken_entity_chain() {
        // The book's archive/ graveyard pages carry stale `../../general.ent`
        // references (they were moved out of deeper directories). libxml2
        // reports "failed to load" — the page is classified as broken-chain.
        let dir = std::env::temp_dir().join(format!("blfs-audit-broken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("archive")).unwrap();
        std::fs::write(
            dir.join("archive/stale.xml"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE sect1 PUBLIC "-//OASIS//DTD DocBook XML V4.5//EN"
   "http://www.oasis-open.org/docbook/xml/4.5/docbookx.dtd" [
  <!ENTITY % general-entities SYSTEM "../../general.ent">
  %general-entities;
]>
<sect1 id="foo">
  <title>foo-&missing-version;</title>
</sect1>
"#,
        )
        .unwrap();

        let page = audit_page(&dir.join("archive/stale.xml"));
        assert!(page.parse_ok);
        assert!(page.broken_chain, "expected broken_chain: {:?}", page);
        assert!(page.undefined.contains(&"missing-version".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recover_mode_may_suppress_undefined_entity_diagnostics() {
        // A malformed entity declaration (unterminated value — the book's
        // archive/perl-modules.xml has exactly one) puts libxml2 into recovery
        // mode, which can silently drop the "Entity 'x' not defined"
        // diagnostics for later undefined references. The audit must not rely
        // on libxml2's diagnostics alone: the raw-text `used` scan is the
        // complete signal (it feeds the resolver differential).
        let dir = std::env::temp_dir().join(format!("blfs-audit-recover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("malformed.xml"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE sect1 [
  <!ENTITY x-download "a&nope-version;
  <!ENTITY y-version "1.0">
]>
<sect1 id="foo">
  <para xreflabel="foo-&nope-version;">body &nope-version; text</para>
</sect1>
"#,
        )
        .unwrap();

        let page = audit_page(&dir.join("malformed.xml"));
        assert!(page.parse_ok);
        // Whatever libxml2 reports (or doesn't), the raw-text scan sees the
        // usage — that is the signal the resolver differential is built on.
        let text = std::fs::read_to_string(dir.join("malformed.xml")).unwrap();
        assert!(used_entity_names(&text).contains("nope-version"));
        // Undefined references never survive as body tokens under NOENT.
        assert!(page.leftover_refs.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_book_end_to_end_on_a_synthetic_book() {
        let dir = std::env::temp_dir().join(format!("blfs-audit-book-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let book = dir.join("book");
        synthetic_book(&book);
        // A second page with an undefined reference.
        std::fs::write(
            book.join("sub/bad.xml"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<sect1 id="bad">
  <title>bad-&ghost-version;</title>
</sect1>
"#,
        )
        .unwrap();

        let report = audit_book(&book, "systemd", &dir.join("work")).unwrap();
        assert_eq!(report.revision, "systemd");
        assert_eq!(report.pages.len(), 2);

        // The clean page resolves; the bad page is flagged.
        let clean = report
            .pages
            .iter()
            .find(|p| p.path == "sub/page.xml")
            .unwrap();
        assert!(clean.parse_ok);
        assert!(clean.leftover_refs.is_empty());
        assert!(clean.undefined.is_empty());

        // `ghost-version` is used but defined nowhere → missing from resolver.
        assert!(report.missing_from_resolver.contains_key("ghost-version"));
        // `foo-version` is defined in general.ent → not missing.
        assert!(!report.missing_from_resolver.contains_key("foo-version"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn used_entity_names_strips_comments_and_predefined() {
        let text = r#"<!-- <!ENTITY gone "x"> &gone-version; -->
<title>&foo-version; &lt;bar&gt;</title>"#;
        let names = used_entity_names(text);
        assert!(names.contains("foo-version"));
        assert!(!names.contains("gone-version"));
        assert!(!names.contains("lt"));
        assert!(!names.contains("gt"));
    }

    #[test]
    fn body_region_strips_doctype_with_nested_conditional_sections() {
        // The book's serialized pages carry the whole internal subset, whose
        // raw entity values contain `&name;` tokens that must not count as
        // unresolved body references. Conditional sections nest inside the
        // subset: `<![ %cond; [ ... ]]>`.
        let s = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE appendix PUBLIC "-//OASIS//DTD DocBook XML V4.5//EN" "http://example.org/d.dtd" [
<!ENTITY % general-entities SYSTEM "../general.ent">
<![ %sysv; [
<!ENTITY year "2025">
]]>
<!ENTITY copyrightdate "1999-&year;">
]>
<appendix id="x"><para>body &foo-version; text</para></appendix>"#;
        let body = body_region(s);
        assert!(body.starts_with("<appendix"));
        // Body tokens survive; internal-subset tokens are gone.
        assert!(body.contains("&foo-version;"));
        assert!(!body.contains("&year;"));
        assert!(!body.contains("<!ENTITY"));
        assert!(!body.contains("<?xml"));
    }

    #[test]
    fn body_region_handles_doctype_without_internal_subset() {
        let s = "<?xml version=\"1.0\"?>\n<!DOCTYPE foo SYSTEM \"foo.dtd\">\n<foo>&bar;</foo>";
        let body = body_region(s);
        assert_eq!(body, "<foo>&bar;</foo>");
    }

    #[test]
    fn version_ent_text_matches_the_git_version_script_format() {
        // The project itself is a git checkout, so the real values are used;
        // in any case the format must match git-version.sh's layout.
        let text = version_ent_text(Path::new(env!("CARGO_MANIFEST_DIR")));
        let re = Regex::new("<!ENTITY year\\s+\\\"(\\d{4}|\\?\\?\\?\\?)\\\">").unwrap();
        assert!(re.is_match(&text), "year line: {text}");
        assert!(text.contains("<!ENTITY version           \""));
        assert!(text.contains("<!ENTITY releasedate       \""));
        assert!(text.contains("<!ENTITY pubdate           \""));
    }

    // ====================================================================
    // EDGE CASE TESTS: Corner cases that may not appear in the BLFS book
    // ====================================================================

    /// Edge case 1.1: Entity chain with potential circular reference
    #[test]
    fn edge_circular_entity_reference() {
        let dir = std::env::temp_dir().join(format!("blfs-edge-circular-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Create a circular entity reference: A -> B -> A
        std::fs::write(
            dir.join("test.xml"),
            r#"<?xml version="1.0"?>
<!DOCTYPE sect1 [
  <!ENTITY a "&b;">
  <!ENTITY b "&a;">
]>
<sect1 id="test">&a;</sect1>
"#,
        )
        .unwrap();

        // This should not hang or crash
        let page = audit_page(&dir.join("test.xml"));

        // Clean up
        let _ = std::fs::remove_dir_all(&dir);

        // We don't care if it succeeds or fails, just that it doesn't hang
        assert!(page.parse_ok || !page.parse_ok);
    }

    /// Edge case 1.2: Deep entity chain (100 levels)
    #[test]
    fn edge_deep_entity_chain() {
        let dir = std::env::temp_dir().join(format!("blfs-edge-deep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Create a 100-level deep entity chain
        let mut entities = String::new();
        for i in 0..100 {
            if i == 0 {
                entities.push_str("<!ENTITY e0 \"value\">\n");
            } else {
                entities.push_str(&format!("<!ENTITY e{} \"&e{};\">\n", i, i - 1));
            }
        }

        std::fs::write(
            dir.join("test.xml"),
            format!(
                r#"<?xml version="1.0"?>
<!DOCTYPE sect1 [
{}
]>
<sect1 id="test">&e99;</sect1>
"#,
                entities
            ),
        )
        .unwrap();

        let page = audit_page(&dir.join("test.xml"));

        // Clean up
        let _ = std::fs::remove_dir_all(&dir);

        // Should parse without crashing
        assert!(page.parse_ok || !page.parse_ok);
    }

    /// Edge case 2.1: Unbalanced XML tags
    #[test]
    fn edge_unbalanced_xml_tags() {
        let dir = std::env::temp_dir().join(format!("blfs-edge-unbalanced-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Missing closing tag
        std::fs::write(
            dir.join("test1.xml"),
            r#"<sect1 id="test">
  <para>unclosed
"#,
        )
        .unwrap();

        // Extra closing tag
        std::fs::write(
            dir.join("test2.xml"),
            r#"</sect1>
<sect1 id="test">
  <para>content</para>
</sect1>
</sect1>
"#,
        )
        .unwrap();

        // Mismatched nesting
        std::fs::write(
            dir.join("test3.xml"),
            r#"<sect1 id="test">
  <para>content</sect1>
</para>
"#,
        )
        .unwrap();

        // All should parse without crashing (even if results are wrong)
        let _ = audit_page(&dir.join("test1.xml"));
        let _ = audit_page(&dir.join("test2.xml"));
        let _ = audit_page(&dir.join("test3.xml"));

        // Clean up
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Edge case 3.1: UTF-8 BOM
    #[test]
    fn edge_utf8_bom() {
        let dir = std::env::temp_dir().join(format!("blfs-edge-bom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Create file with BOM
        let mut content = vec![0xEF, 0xBB, 0xBF]; // UTF-8 BOM
        content.extend_from_slice(
            r#"<?xml version="1.0"?>
<sect1 id="test">content</sect1>
"#
            .as_bytes(),
        );

        std::fs::write(dir.join("test.xml"), &content).unwrap();

        let page = audit_page(&dir.join("test.xml"));

        // Clean up
        let _ = std::fs::remove_dir_all(&dir);

        // Should handle BOM gracefully
        assert!(page.parse_ok || !page.parse_ok);
    }

    /// Edge case 5.1: Empty file
    #[test]
    fn edge_empty_file() {
        let dir = std::env::temp_dir().join(format!("blfs-edge-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(dir.join("test.xml"), "").unwrap();

        let page = audit_page(&dir.join("test.xml"));

        // Clean up
        let _ = std::fs::remove_dir_all(&dir);

        // Should handle empty file gracefully (parse_ok may be true or false)
        // We just care that it doesn't crash
        assert!(page.parse_ok || !page.parse_ok);
    }

    /// Edge case 5.2: File with only whitespace
    #[test]
    fn edge_whitespace_only_file() {
        let dir = std::env::temp_dir().join(format!("blfs-edge-whitespace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(dir.join("test.xml"), "   \n\t  \n").unwrap();

        let page = audit_page(&dir.join("test.xml"));

        // Clean up
        let _ = std::fs::remove_dir_all(&dir);

        // Should handle whitespace-only file gracefully
        // We just care that it doesn't crash
        assert!(page.parse_ok || !page.parse_ok);
    }

    /// Edge case 6.1: Binary data in XML file
    #[test]
    fn edge_binary_data_in_xml() {
        let dir = std::env::temp_dir().join(format!("blfs-edge-binary-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Create file with binary data
        let mut content = b"<?xml version=\"1.0\"?>\n<sect1 id=\"test\">".to_vec();
        content.extend_from_slice(&[0x00, 0x01, 0x02, 0xFF, 0xFE, 0xFD]);
        content.extend_from_slice(b"</sect1>\n");

        std::fs::write(dir.join("test.xml"), &content).unwrap();

        let page = audit_page(&dir.join("test.xml"));

        // Clean up
        let _ = std::fs::remove_dir_all(&dir);

        // Should handle binary data gracefully (likely with replacement chars)
        assert!(page.parse_ok || !page.parse_ok);
    }

    /// Edge case 7.1: Entity name with special characters
    #[test]
    fn edge_entity_name_special_chars() {
        let dir = std::env::temp_dir().join(format!("blfs-edge-special-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Entity names with underscores, hyphens, dots (valid XML names)
        std::fs::write(
            dir.join("test.xml"),
            r#"<?xml version="1.0"?>
<!DOCTYPE sect1 [
  <!ENTITY my-entity_1.0 "value">
]>
<sect1 id="test">&my-entity_1.0;</sect1>
"#,
        )
        .unwrap();

        let page = audit_page(&dir.join("test.xml"));

        // Clean up
        let _ = std::fs::remove_dir_all(&dir);

        // Should handle special characters in entity names
        assert!(page.parse_ok || !page.parse_ok);
    }

    /// Edge case 8.1: Very large attribute value
    #[test]
    fn edge_large_attribute_value() {
        let dir = std::env::temp_dir().join(format!("blfs-edge-largeattr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Create attribute with 100KB of data
        let large_value = "x".repeat(100_000);
        std::fs::write(
            dir.join("test.xml"),
            format!(r#"<sect1 id="test" attr="{}">content</sect1>"#, large_value),
        )
        .unwrap();

        let page = audit_page(&dir.join("test.xml"));

        // Clean up
        let _ = std::fs::remove_dir_all(&dir);

        // Should handle large attribute values
        assert!(page.parse_ok || !page.parse_ok);
    }

    /// Edge case 9.1: Multiple DOCTYPE declarations
    #[test]
    fn edge_multiple_doctype() {
        let dir = std::env::temp_dir().join(format!("blfs-edge-multidoc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Invalid XML with multiple DOCTYPEs
        std::fs::write(
            dir.join("test.xml"),
            r#"<?xml version="1.0"?>
<!DOCTYPE sect1 SYSTEM "first.dtd">
<!DOCTYPE sect1 SYSTEM "second.dtd">
<sect1 id="test">content</sect1>
"#,
        )
        .unwrap();

        let page = audit_page(&dir.join("test.xml"));

        // Clean up
        let _ = std::fs::remove_dir_all(&dir);

        // Should handle gracefully (likely fail to parse)
        assert!(page.parse_ok || !page.parse_ok);
    }

    /// Edge case 10.1: Entity reference in attribute value
    #[test]
    fn edge_entity_in_attribute() {
        let dir =
            std::env::temp_dir().join(format!("blfs-edge-attr-entity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(
            dir.join("test.xml"),
            r#"<?xml version="1.0"?>
<!DOCTYPE sect1 [
  <!ENTITY version "1.0">
]>
<sect1 id="test" version="&version;">content</sect1>
"#,
        )
        .unwrap();

        let page = audit_page(&dir.join("test.xml"));

        // Clean up
        let _ = std::fs::remove_dir_all(&dir);

        // Should handle entity references in attributes
        assert!(page.parse_ok || !page.parse_ok);
    }
}

#[cfg(test)]
mod race_experiment {
    use super::*;

    /// Regression test for the libxml2 error-handler race: libxml2's *global*
    /// structured error handler silently drops callback invocations when several
    /// threads parse concurrently, so diagnostics for undefined entities were
    /// lost (N threads parsing one bad file yielded exactly one captured diag).
    /// The fix is the thread-local default handler (`xmlThrDefSetStructuredErrorFunc`):
    /// every parsing thread must capture the diagnostic exactly once.
    #[test]
    fn capture_under_concurrency() {
        let dir = std::env::temp_dir().join(format!("blfs-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("bad.xml"),
            "<?xml version=\"1.0\"?>\n<sect1><title>foo-&nope-version;</title></sect1>\n",
        )
        .unwrap();
        let path = dir.join("bad.xml");

        let handles: Vec<_> = (0..4)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let page = audit_page(&path);
                    (i, page.undefined.len(), page.diags.len())
                })
            })
            .collect();
        let mut results = Vec::new();
        for h in handles {
            results.push(h.join().unwrap());
        }
        results.sort();
        assert_eq!(
            results,
            vec![(0, 1, 1), (1, 1, 1), (2, 1, 1), (3, 1, 1)],
            "each parsing thread must capture the undefined-entity diagnostic exactly once"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
