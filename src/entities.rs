use std::borrow::Cow;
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
    /// Parameter entities (`<!ENTITY % name "value">`), e.g. BLFS's `%relnum;
    /// "11.3"` — they appear inside general entity values and URLs.
    params: HashMap<String, String>,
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

    /// Parse the `<!ENTITY name "value">` and `<!ENTITY % name "value">`
    /// definitions in arbitrary text (e.g. the DOCTYPE internal subset of one
    /// XML file).
    pub fn from_text(text: &str) -> Self {
        let re = entity_re();
        let map: HashMap<String, String> = re
            .captures_iter(text)
            .map(|caps| (caps[1].to_string(), caps[2].to_string()))
            .collect();
        let pre = param_entity_re();
        let params: HashMap<String, String> = pre
            .captures_iter(text)
            .map(|caps| (caps[1].to_string(), caps[2].to_string()))
            .collect();
        Self { map, params }
    }

    /// Merge `other` into `self` (entries of `other` win), except that a
    /// self-referential placeholder (`<!ENTITY x "&x;">`) does not replace an
    /// existing entry: some book pages (e.g. the KF6 intro) define such
    /// placeholders while the real values live in the `.ent` files.
    pub fn extend(&mut self, other: Self) {
        for (name, value) in other.map {
            let is_selfref_placeholder = value == format!("&{name};");
            if is_selfref_placeholder && self.map.contains_key(&name) {
                continue;
            }
            self.map.insert(name, value);
        }
        for (name, value) in other.params {
            self.params.insert(name, value);
        }
    }

    /// Expand every `%name;` parameter-entity reference in `text` using the
    /// known parameter entities; unknown references are kept as-is.
    fn expand_params<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let re = param_entity_ref_re();
        let mut out: Option<String> = None;
        let mut last = 0usize;
        for caps in re.captures_iter(text) {
            let Some(m) = caps.get(0) else { continue };
            let Some(value) = self.params.get(&caps[1]) else {
                continue;
            };
            let o = out.get_or_insert_with(|| String::with_capacity(text.len()));
            o.push_str(&text[last..m.start()]);
            o.push_str(value);
            last = m.end();
        }
        match out {
            Some(mut o) => {
                o.push_str(&text[last..]);
                Cow::Owned(o)
            }
            None => Cow::Borrowed(text),
        }
    }

    /// Look up a plain entity value (unresolved).
    pub fn get(&self, name: &str) -> Option<&str> {
        self.map.get(name).map(String::as_str)
    }

    /// Resolve an entity value, expanding nested `&name;` references and
    /// `%name;` parameter references.
    pub fn resolved(&self, name: &str, depth: usize) -> Option<String> {
        const MAX_DEPTH: usize = 8;
        let value = self.map.get(name)?;
        if depth >= MAX_DEPTH {
            return Some(self.expand_params(value).into_owned());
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
        Some(self.expand_params(&out).into_owned())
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
    /// Values that are not a valid MD5 (32 hex digits) are treated as
    /// absent — some book pages define self-referential placeholder
    /// entities like `<!ENTITY PyYAML-md5sum "&PyYAML-md5sum;">`, which
    /// must not pretend to verify anything.
    pub fn md5sum_of(&self, pkg: &str) -> Option<String> {
        self.resolved(&format!("{pkg}-md5sum"), 0)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty() && Self::is_md5(v))
    }

    /// `true` when `value` is a valid MD5 checksum (32 hex digits).
    pub fn is_md5(value: &str) -> bool {
        value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit())
    }

    /// Resolve the human-readable size of `pkg` via its `{pkg}-size` entity.
    pub fn size_of(&self, pkg: &str) -> Option<String> {
        self.resolved(&format!("{pkg}-size"), 0)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }

    /// Expand every `entity` reference in `text` (e.g. a build command),
    /// including `%name;` parameter references. Unknown references are kept
    /// as-is.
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
        self.expand_params(&out).into_owned()
    }

    /// Replace every `&name;` reference in `text` whose entity value expands
    /// to markup containing a `<screen>` element.
    ///
    /// The BLFS book hides whole build commands in such entities (e.g.
    /// `&build-wheel;` in `general.ent` expands to
    /// `<screen><userinput>pip3 wheel …</userinput></screen>`). As raw XML
    /// the parser would see the reference as plain text and lose the command,
    /// so they are expanded here, before parsing.
    pub fn expand_markup_entities<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let re = entity_ref_re();
        let mut out: Option<String> = None;
        let mut last = 0usize;
        for caps in re.captures_iter(text) {
            let Some(m) = caps.get(0) else { continue };
            let Some(value) = self.get(&caps[1]) else {
                continue;
            };
            if !value.contains("<screen>") {
                continue;
            }
            let expanded = self
                .resolved(&caps[1], 0)
                .unwrap_or_else(|| value.to_string());
            let o = out.get_or_insert_with(|| String::with_capacity(text.len() * 2));
            o.push_str(&text[last..m.start()]);
            o.push_str(&expanded);
            last = m.end();
        }
        match out {
            Some(mut o) => {
                o.push_str(&text[last..]);
                Cow::Owned(o)
            }
            None => Cow::Borrowed(text),
        }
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

fn param_entity_re() -> Regex {
    // Matches `<!ENTITY % name "value">` (literal values only; the book's
    // `<!ENTITY % x SYSTEM "...">` declarations don't match). The space
    // between `%` and the name is part of the declaration syntax.
    Regex::new(r#"<!ENTITY\s+%\s*([A-Za-z][A-Za-z0-9_-]*)\s+"([^"]*)"#)
        .expect("static regex compiles")
}

fn param_entity_ref_re() -> Regex {
    // Matches `%name;` references.
    Regex::new(r#"%([A-Za-z][A-Za-z0-9_-]*);"#).expect("static regex compiles")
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
    fn extend_keeps_real_value_over_selfref_placeholder() {
        let mut base =
            Entities::from_text(r#"<!ENTITY kf6-download-http "https://example.org/kf6">"#);
        // A page-level self-referential placeholder must not shadow the real value.
        base.extend(Entities::from_text(
            r#"<!ENTITY kf6-download-http "&kf6-download-http;">"#,
        ));
        assert_eq!(
            base.get("kf6-download-http"),
            Some("https://example.org/kf6")
        );
        // ...but a placeholder with no other definition is kept (it resolves to itself).
        let mut alone = Entities::default();
        alone.extend(Entities::from_text(r#"<!ENTITY x "&x;">"#));
        assert_eq!(alone.get("x"), Some("&x;"));
        // Normal entries still override.
        base.extend(Entities::from_text(r#"<!ENTITY other "new">"#));
        assert_eq!(base.get("other"), Some("new"));
    }

    #[test]
    fn md5sum_of_rejects_non_checksum_values() {
        let e = Entities::from_text(
            r#"<!ENTITY good-md5sum "bbae291f5e85ca0e4ab07a539b8e8af6">
               <!ENTITY selfref-md5sum "&selfref-md5sum;">
               <!ENTITY short-md5sum "bbae291f">
               <!ENTITY empty-md5sum " ">"#,
        );
        assert_eq!(
            e.md5sum_of("good"),
            Some("bbae291f5e85ca0e4ab07a539b8e8af6".into())
        );
        assert_eq!(e.md5sum_of("selfref"), None);
        assert_eq!(e.md5sum_of("short"), None);
        assert_eq!(e.md5sum_of("empty"), None);
        assert_eq!(e.md5sum_of("missing"), None);
    }

    #[test]
    fn parameter_entities_are_resolved() {
        let e = Entities::from_text(
            r#"<!ENTITY % relnum "11.3">
               <!ENTITY blfs-patch-url "https://example.org/patches/blfs/%relnum;/foo-1.0.patch">
               <!ENTITY % external SYSTEM "other.ent">"#,
        );
        // %relnum; inside an entity value resolves…
        assert_eq!(
            e.resolve_text("fetch &blfs-patch-url;"),
            "fetch https://example.org/patches/blfs/11.3/foo-1.0.patch"
        );
        // …and unknown %tokens are kept as-is.
        assert_eq!(e.resolve_text("%nope;"), "%nope;");
        // The SYSTEM parameter entity declaration is not captured as a value.
        assert_eq!(e.get("external"), None);
    }

    #[test]
    fn expand_markup_entities_replaces_screen_valued_refs() {
        let e = Entities::from_text(
            r#"<!ENTITY build-wheel-cmd "pip3 wheel -w dist">
               <!ENTITY build-wheel "<screen><userinput>&build-wheel-cmd; $PWD</userinput></screen>">
               <!ENTITY plain "just text">"#,
        );
        // Only the `<screen>`-valued entity is expanded; plain ones are kept.
        let out = e.expand_markup_entities("pre &build-wheel; post &plain; end");
        assert_eq!(
            out,
            "pre <screen><userinput>pip3 wheel -w dist $PWD</userinput></screen> post &plain; end"
        );
        // Text without any markup-valued reference is borrowed unchanged.
        assert!(e.expand_markup_entities("nothing here").len() == "nothing here".len());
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
