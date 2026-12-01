use std::collections::HashMap;
use std::fs;
use std::path::Path;

use regex::Regex;

/// DocBook entities (`<!ENTITY name "value">`) collected from the book's
/// `.ent` files and from the per-file DOCTYPE blocks. Used to resolve
/// package versions (which may reference other entities).
#[derive(Debug, Default, Clone)]
pub struct Entities {
    map: HashMap<String, String>,
}

impl Entities {
    /// Load entities from every `.ent` file below `book`.
    pub fn load_book(book: &Path) -> Result<Self, String> {
        let mut entities = Self::default();
        for ent in walk_ent_files(book) {
            let Ok(text) = fs::read_to_string(&ent) else {
                continue;
            };
            entities.extend(Self::from_text(&text));
        }
        Ok(entities)
    }

    /// Parse the `<!ENTITY name "value">` definitions in arbitrary text
    /// (e.g. the DOCTYPE internal subset of one XML file).
    pub fn from_text(text: &str) -> Self {
        let re = entity_re();
        let map: HashMap<String, String> = re
            .captures_iter(text)
            .map(|caps| (caps[1].to_string(), caps[2].to_string()))
            .collect();
        Self { map }
    }

    /// Merge `other` into `self` (entries of `other` win).
    pub fn extend(&mut self, other: Self) {
        self.map.extend(other.map);
    }

    /// Look up a plain entity value (unresolved).
    pub fn get(&self, name: &str) -> Option<&str> {
        self.map.get(name).map(String::as_str)
    }

    /// Resolve an entity value, expanding nested `&name;` references.
    pub fn resolved(&self, name: &str, depth: usize) -> Option<String> {
        const MAX_DEPTH: usize = 8;
        let value = self.map.get(name)?;
        if depth >= MAX_DEPTH {
            return Some(value.clone());
        }
        let re = entity_ref_re();
        let mut out = String::with_capacity(value.len());
        let mut last = 0;
        for caps in re.captures_iter(value) {
            let m = caps.get(0)?;
            out.push_str(&value[last..m.start()]);
            match self.map.get(&caps[1]) {
                Some(inner) => out.push_str(
                    &self
                        .resolved(&caps[1], depth + 1)
                        .unwrap_or_else(|| inner.clone()),
                ),
                // Unknown reference: keep the token as-is.
                None => out.push_str(m.as_str()),
            }
            last = m.end();
        }
        out.push_str(&value[last..]);
        Some(out)
    }

    /// Resolve the version of `pkg` via its `{pkg}-version` entity.
    pub fn version_of(&self, pkg: &str) -> Option<String> {
        self.resolved(&format!("{pkg}-version"), 0)
    }

    /// Resolve the source-archive URL of `pkg` via its `{pkg}-download-http`
    /// entity. Blank values (some books define `" "`) are treated as absent.
    pub fn download_url_of(&self, pkg: &str) -> Option<String> {
        self.resolved(&format!("{pkg}-download-http"), 0)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }

    /// Resolve the MD5 checksum of `pkg` via its `{pkg}-md5sum` entity.
    pub fn md5sum_of(&self, pkg: &str) -> Option<String> {
        self.resolved(&format!("{pkg}-md5sum"), 0)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }

    /// Resolve the human-readable size of `pkg` via its `{pkg}-size` entity.
    pub fn size_of(&self, pkg: &str) -> Option<String> {
        self.resolved(&format!("{pkg}-size"), 0)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }

    /// Expand every `entity` reference in `text` (e.g. a build command).
    /// Unknown references are kept as-is.
    pub fn resolve_text(&self, text: &str) -> String {
        let re = entity_ref_re();
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for caps in re.captures_iter(text) {
            let Some(m) = caps.get(0) else {
                continue;
            };
            out.push_str(&text[last..m.start()]);
            match self.map.get(&caps[1]) {
                Some(inner) => {
                    out.push_str(&self.resolved(&caps[1], 0).unwrap_or_else(|| inner.clone()))
                }
                // Unknown reference: keep the token as-is.
                None => out.push_str(m.as_str()),
            }
            last = m.end();
        }
        out.push_str(&text[last..]);
        out
    }

    /// `true` when `text` still contains `entity` references that this
    /// table cannot resolve (e.g. a command is not runnable as-is).
    pub fn has_unresolved(&self, text: &str) -> bool {
        entity_ref_re()
            .captures(text)
            .is_some_and(|caps| !self.map.contains_key(&caps[1]))
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

fn entity_re() -> Regex {
    // Matches `<!ENTITY name "value">`; parameter entities (`<!ENTITY % ...`)
    // don't match because of the leading character class.
    Regex::new(r#"<!ENTITY\s+([A-Za-z][A-Za-z0-9_-]*)\s+"([^"]*)"#).expect("static regex compiles")
}

fn entity_ref_re() -> Regex {
    Regex::new(r#"&([A-Za-z][A-Za-z0-9_-]*);"#).expect("static regex compiles")
}

fn walk_ent_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().map(|n| n == ".git").unwrap_or(false) {
                continue;
            }
            out.extend(walk_ent_files(&path));
        } else if path.extension().is_some_and(|e| e == "ent") {
            out.push(path);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_simple_entities() {
        let text = r#"
            <!ENTITY % general-entities SYSTEM "general.ent">
            <!ENTITY xorg-server-version          "21.1.26">
            <!ENTITY xorg-server-md5sum        "bbae291f">
            <!ENTITY lfs-version   "development">
        "#;
        let e = Entities::from_text(text);
        assert_eq!(e.get("xorg-server-version"), Some("21.1.26"));
        assert_eq!(e.get("xorg-server-md5sum"), Some("bbae291f"));
        assert_eq!(e.get("lfs-version"), Some("development"));
        assert!(e.get("general-entities").is_none());
    }

    #[test]
    fn resolves_nested_entity_references() {
        let text = r#"
            <!ENTITY libepoxy-minor "1.5">
            <!ENTITY libepoxy-version "&libepoxy-minor;.10">
        "#;
        let e = Entities::from_text(text);
        assert_eq!(e.version_of("libepoxy").as_deref(), Some("1.5.10"));
    }

    #[test]
    fn unknown_references_are_kept() {
        let e = Entities::from_text(r#""<!ENTITY v "&unknown;.1""#);
        assert_eq!(e.resolved("v", 0).as_deref(), Some("&unknown;.1"));
    }

    #[test]
    fn version_of_unknown_entity_is_none() {
        let e = Entities::from_text(r#""<!ENTITY a-version "1.0""#);
        assert_eq!(e.version_of("a").as_deref(), Some("1.0"));
        assert_eq!(e.version_of("b"), None);
    }

    #[test]
    fn deeply_nested_references_resolve() {
        let text = r#"
            <!ENTITY a "1">
            <!ENTITY b "&a;2">
            <!ENTITY c-version "&b;3">
        "#;
        let e = Entities::from_text(text);
        assert_eq!(e.version_of("c").as_deref(), Some("123"));
    }

    #[test]
    fn self_reference_terminates() {
        let e = Entities::from_text(r#""<!ENTITY loop-version "&loop-version;""#);
        assert!(e.version_of("loop").is_some());
    }

    #[test]
    fn resolve_text_expands_all_references() {
        let e = Entities::from_text(r#""<!ENTITY a "1"><!ENTITY b "&a;2""#);
        assert_eq!(
            e.resolve_text("install -D /usr/include/a-&a; b-&b;"),
            "install -D /usr/include/a-1 b-12"
        );
        // Unknown references survive; text without references is unchanged.
        assert_eq!(e.resolve_text("echo &nope; x"), "echo &nope; x");
        assert_eq!(e.resolve_text("plain text"), "plain text");
    }

    #[test]
    fn has_unresolved_detects_unknown_references() {
        let e = Entities::from_text(r#""<!ENTITY a "1""#);
        assert!(!e.has_unresolved("echo &a;"));
        assert!(!e.has_unresolved("plain text"));
        assert!(e.has_unresolved("echo &unknown-thing;"));
    }

    #[test]
    fn load_book_reads_ent_files_recursively() {
        let dir = std::env::temp_dir().join(format!("blfs-ent-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a.ent"), r#"<!ENTITY alpha-version "1.0""#).unwrap();
        fs::write(
            dir.join("sub").join("b.ent"),
            r#"<!ENTITY beta-version "2.0""#,
        )
        .unwrap();
        fs::write(dir.join("ignored.txt"), "not an entity file").unwrap();

        let e = Entities::load_book(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(e.get("alpha-version"), Some("1.0"));
        assert_eq!(e.get("beta-version"), Some("2.0"));
        assert!(e.get("ignored").is_none());
    }
}
