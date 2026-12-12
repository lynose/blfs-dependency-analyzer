use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use quick_xml::Reader;
use quick_xml::events::Event;

use crate::entities::Entities;
use crate::models::{BuildStep, Dependency, Download, Level, Package, Role, StepKind};

/// Parse one DocBook XML file and return every package section (`<sect1 id=...>`)
/// found in it, with its declared dependencies.
pub fn parse_file(path: &Path) -> Result<Vec<Package>, String> {
    let data = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(parse_bytes(&data, path)?.0)
}

/// Maximum depth for following `<xi:include>` fragments.
const MAX_INCLUDE_DEPTH: usize = 4;

/// Mutable event-loop state. Shared when following `<xi:include>` fragments:
/// a fragment's `<screen>` blocks belong to the package that includes them
/// (the BLFS Perl-module pages keep their installation instructions in a
/// shared `xincludes/perl-standard-install.xml`).
#[derive(Default)]
struct ParseState {
    packages: Vec<Package>,
    pkg_stack: Vec<Package>,
    /// One entry per open `<sect2>`: `true` when it had an `id` and thus
    /// pushed a package onto `pkg_stack`.
    sect2_has_pkg: Vec<bool>,
    /// `Some(level)` when inside a `<para role="...">`.
    para_roles: Vec<Option<Level>>,
    /// `Some(revision)` when inside a `<phrase revision="...">`.
    revisions: Vec<Option<String>>,
    /// Stack of `true` when inside a `<sect2|sect3 role="installation">`.
    in_installation: Vec<bool>,
    /// One entry per open `<sect2|sect3>`: its `<title>` text, once seen.
    section_title: Vec<Option<String>>,
    /// `true` while inside a `<title>` element.
    in_title: bool,
    /// Text being accumulated inside a `<bridgehead>`.
    bridgehead_text: Option<String>,
    /// `true` after an "Additional Downloads" bridgehead closed, until the
    /// following `<itemizedlist>` has been consumed.
    additional_pending: bool,
    /// `true` while inside the `<itemizedlist>` of an "Additional Downloads"
    /// bridgehead: `<ulink url>` values are extra download archives.
    additional_mode: bool,
    /// The currently captured `<screen>` (only inside an installation section),
    /// `None` when outside any `<screen>`: (revision, role, screen remap).
    screen: Option<(Option<String>, Role, Option<String>)>,
    /// Accumulates command text while inside `<userinput>`.
    userinput: Option<String>,
    /// `remap` attribute of the current `<userinput>` (decides the step kind).
    pending_remap: Option<String>,
    /// Whether the captured command contains a `<replaceable>` placeholder.
    has_placeholder: bool,
    /// Nesting depth of `<replaceable>` inside the current `<userinput>`.
    replaceable_depth: usize,
    /// Text buffer of the innermost open `<replaceable>`.
    replaceable_buf: String,
    /// Bodies of the `<replaceable>` elements closed so far in the current
    /// `<userinput>` — a step is only "manual" when one of them is a real
    /// placeholder (e.g. `wifi0`), not a shell expression (`$(nproc)`).
    replaceables: Vec<String>,
    /// `true` when the currently captured `<screen>` lives in a "Configuration
    /// Information" section (its steps get the `config` kind).
    config_screen: bool,
    /// `true` once the file showed a `role="package"` section — the book's
    /// marker for "this documents a package". Front-matter pages (changelog,
    /// acknowledgments, configuration guides, overviews) never have one.
    saw_role_package: bool,
}

impl ParseState {
    /// `true` when the innermost open section is titled "Configuration
    /// Information": its `<userinput>` screens are configuration steps and
    /// are captured like installation steps (respecting their roles).
    fn in_config_section(&self) -> bool {
        self.section_title
            .last()
            .is_some_and(|t| t.as_deref() == Some("Configuration Information"))
    }
}

/// One package shell, ready to be pushed on the stack.
fn new_package(id: String, path: &Path) -> Package {
    Package {
        name: id,
        version: None,
        source: path.to_string_lossy().into_owned(),
        dependencies: Vec::new(),
        installation: Vec::new(),
        download: None,
        extra_downloads: Vec::new(),
    }
}

/// Parse package sections from already-read XML bytes. Returns the packages
/// and whether the file contained a `role="package"` section (the book's
/// marker for a package page; front-matter sections never have one).
fn parse_bytes(data: &[u8], path: &Path) -> Result<(Vec<Package>, bool), String> {
    let mut state = ParseState::default();
    run_events(data, path, &mut state, 0)?;
    if !state.pkg_stack.is_empty() {
        // Unbalanced markup: keep what we have rather than failing.
        state.packages.extend(state.pkg_stack.drain(..).rev());
    }
    Ok((state.packages, state.saw_role_package))
}

/// Stream one XML document's events into `state`.
fn run_events(
    data: &[u8],
    path: &Path,
    state: &mut ParseState,
    depth: usize,
) -> Result<(), String> {
    let mut reader = Reader::from_reader(data);

    let mut buf = Vec::new();
    loop {
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        match event {
            Event::Start(e) => {
                // Any `role="package"` section marks the file as a package
                // page (sect2 on normal pages, sect3 on the Perl-module
                // pages); front-matter filtering relies on it.
                if attr(&e, "role").is_some_and(|r| r == "package") {
                    state.saw_role_package = true;
                }
                match e.local_name().as_ref() {
                    "sect1" => {
                        if let Some(id) = attr(&e, "id") {
                            state.pkg_stack.push(new_package(id, path));
                        }
                    }
                    "sect2" => {
                        state
                            .in_installation
                            .push(attr(&e, "role").is_some_and(|r| r == "installation"));
                        state.section_title.push(None);
                        // A `<sect2 id=...>` is a package too: the Perl and Python
                        // module pages (and a few Xorg helpers) document their
                        // packages at the sect2 level.
                        let has_id = attr(&e, "id").is_some();
                        state.sect2_has_pkg.push(has_id);
                        if let Some(id) = attr(&e, "id") {
                            state.pkg_stack.push(new_package(id, path));
                        }
                    }
                    "sect3" => {
                        // Perl/Python module installation steps live in a
                        // `<sect3 role="installation">` inside the package sect2.
                        state
                            .in_installation
                            .push(attr(&e, "role").is_some_and(|r| r == "installation"));
                        state.section_title.push(None);
                    }
                    "title" => state.in_title = true,
                    "bridgehead" => state.bridgehead_text = Some(String::new()),
                    "itemizedlist" => {
                        if state.additional_pending {
                            state.additional_mode = true;
                            state.additional_pending = false;
                        }
                    }
                    "ulink" => capture_ulink(&mut state.pkg_stack, state.additional_mode, &e),
                    "include" => follow_xinclude(&e, path, state, depth),
                    "para" => state
                        .para_roles
                        .push(attr(&e, "role").and_then(|r| Level::parse(&r))),
                    "phrase" => {
                        let rev = attr(&e, "revision");
                        state.revisions.push(rev);
                    }
                    "screen" => {
                        // `role="nodump"` is the BLFS convention for commands
                        // that must not become part of a generated build
                        // script: human-only, interactive, chroot-breaking,
                        // conditional, or alternative-path steps. Skip such
                        // screens entirely — leaving `state.screen` unset
                        // drops the screen and its `<userinput>` with it.
                        let nodump = attr(&e, "role").is_some_and(|r| r == "nodump");
                        if !nodump
                            && (in_install_section(&state.in_installation)
                                || state.in_config_section())
                        {
                            state.config_screen = state.in_config_section();
                            let role = if attr(&e, "role").is_some_and(|r| r == "root") {
                                Role::Root
                            } else {
                                Role::User
                            };
                            // The `remap` attribute decides the step kind; it may
                            // sit on the `<screen>` itself (`<screen remap="doc">`)
                            // or on the `<userinput>` inside it.
                            state.screen = Some((attr(&e, "revision"), role, attr(&e, "remap")));
                        }
                    }
                    "userinput" => {
                        if state.screen.is_some() {
                            state.pending_remap = attr(&e, "remap");
                            state.userinput = Some(String::new());
                        }
                    }
                    "replaceable" => {
                        if state.userinput.is_some() {
                            state.has_placeholder = true;
                            state.replaceable_depth += 1;
                            if state.replaceable_depth == 1 {
                                state.replaceable_buf.clear();
                            }
                        }
                    }
                    "xref" | "link" => {
                        capture_dep(
                            &mut state.pkg_stack,
                            &state.para_roles,
                            &state.revisions,
                            &e,
                        );
                    }
                    _ => {}
                }
            }
            // Self-closing tags (`<xref linkend="..."/>`) arrive as `Empty`.
            Event::Empty(e) => {
                if attr(&e, "role").is_some_and(|r| r == "package") {
                    state.saw_role_package = true;
                }
                match e.local_name().as_ref() {
                    "xref" | "link" => {
                        capture_dep(
                            &mut state.pkg_stack,
                            &state.para_roles,
                            &state.revisions,
                            &e,
                        );
                    }
                    "ulink" => capture_ulink(&mut state.pkg_stack, state.additional_mode, &e),
                    "include" => follow_xinclude(&e, path, state, depth),
                    _ => {}
                }
            }
            Event::Text(t) => {
                if state.in_title
                    && let Some(entry) = state.section_title.last_mut()
                {
                    *entry = Some(t.as_ref().trim().to_string());
                }
                if let Some(text) = state.bridgehead_text.as_mut() {
                    text.push_str(t.as_ref());
                }
                if let Some(text) = state.userinput.as_mut() {
                    text.push_str(t.as_ref());
                    if state.replaceable_depth > 0 {
                        state.replaceable_buf.push_str(t.as_ref());
                    }
                }
            }
            // Entity references arrive as their own events (quick-xml 0.42).
            // Decode the five predefined ones to clean shell syntax; keep
            // general entities (`&xorg-server-version;`) intact for the
            // post-pass resolution via `Entities`.
            Event::GeneralRef(g) => {
                if let Some(text) = state.userinput.as_mut() {
                    push_entity_ref(text, &g.into_inner());
                }
            }
            Event::End(e) => match e.local_name().as_ref() {
                "sect1" => {
                    if let Some(pkg) = state.pkg_stack.pop() {
                        state.packages.push(pkg);
                    }
                }
                "sect2" => {
                    state.in_installation.pop();
                    state.section_title.pop();
                    if state.sect2_has_pkg.pop().unwrap_or(false)
                        && let Some(pkg) = state.pkg_stack.pop()
                    {
                        state.packages.push(pkg);
                    }
                }
                "sect3" => {
                    state.in_installation.pop();
                    state.section_title.pop();
                }
                "replaceable" => {
                    if state.replaceable_depth > 0 {
                        state.replaceable_depth -= 1;
                        if state.replaceable_depth == 0 {
                            state
                                .replaceables
                                .push(std::mem::take(&mut state.replaceable_buf));
                        }
                    }
                }
                "title" => state.in_title = false,
                "bridgehead" => {
                    let is_additional = state
                        .bridgehead_text
                        .as_deref()
                        .is_some_and(|t| t.trim() == "Additional Downloads");
                    state.bridgehead_text = None;
                    if is_additional {
                        state.additional_pending = true;
                    }
                }
                "itemizedlist" => state.additional_mode = false,
                "para" => {
                    state.para_roles.pop();
                }
                "phrase" => {
                    state.revisions.pop();
                }
                "screen" => {
                    if let Some((revision, role, screen_remap)) = state.screen.take()
                        && let Some(cmd) = state.userinput.take()
                        && let Some(pkg) = state.pkg_stack.last_mut()
                    {
                        // A step is manual only when a `<replaceable>` body is a
                        // real placeholder (`wifi0`, `<username>`, …); bodies
                        // that are shell expressions themselves (`$(nproc)`) run
                        // as-is.
                        let manual = state.has_placeholder
                            && (state.replaceables.is_empty()
                                || state.replaceables.iter().any(|c| !is_shell_expression(c)));
                        let kind = if state.config_screen {
                            StepKind::Config
                        } else {
                            StepKind::from_remap(
                                state.pending_remap.as_deref().or(screen_remap.as_deref()),
                            )
                        };
                        state.pending_remap = None;
                        state.config_screen = false;
                        state.has_placeholder = false;
                        state.replaceables.clear();
                        state.replaceable_buf.clear();
                        state.replaceable_depth = 0;
                        pkg.installation.push(BuildStep {
                            revision,
                            role,
                            kind,
                            command: cmd.trim().to_string(),
                            manual,
                        });
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok(())
}

/// Follow an `<xi:include href="...">` while inside an installation section.
///
/// The book reuses standard installation instructions via XInclude (e.g. all
/// Perl-module pages include `xincludes/perl-standard-install.xml`, whose
/// `<screen>` blocks are the modules' actual build steps). The include is
/// only followed in an installation context, depth-limited; unreadable
/// targets are skipped (the content sections' includes are irrelevant here).
fn follow_xinclude(
    e: &quick_xml::events::BytesStart,
    path: &Path,
    state: &mut ParseState,
    depth: usize,
) {
    if depth >= MAX_INCLUDE_DEPTH || !in_install_section(&state.in_installation) {
        return;
    }
    let Some(href) = attr(e, "href") else { return };
    let Some(dir) = path.parent() else { return };
    // `..` components in the href are resolved by the OS when reading.
    let target = dir.join(href);
    let Ok(data) = fs::read(&target) else { return };
    if let Err(err) = run_events(&data, &target, state, depth + 1) {
        eprintln!("warning: xi:include {}: {err}", target.display());
    }
}

/// Entity-expansion engine used by [`parse_book_with`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Expansion {
    /// libxml2 expands every page's entity references (full DocBook
    /// resolution: chains, parameter entities, DOCTYPE internal subsets,
    /// external SYSTEM files). Pages whose entity chain is incomplete fall
    /// back to the regex resolver, whose table is global and therefore more
    /// forgiving.
    #[default]
    Libxml2,
    /// Regex resolver only — the historical behaviour.
    Regex,
}

/// Parse the whole book (see [`parse_book_with`]).
pub fn parse_book(book: &Path) -> Result<Vec<Package>, String> {
    parse_book_with(book, Expansion::default())
}

/// Walk the book and parse every XML file. Files that fail to parse are
/// skipped with a warning on stderr. Versions are resolved from entities.
pub fn parse_book_with(book: &Path, expansion: Expansion) -> Result<Vec<Package>, String> {
    if !book.is_dir() {
        return Err(format!("book directory not found: {}", book.display()));
    }
    let mut entities = Entities::load_book(book)?;

    let mut packages: Vec<Package> = Vec::new();
    let mut failed: Vec<(PathBuf, String)> = Vec::new();
    // source files that contain a `role="package"` section — the book's
    // marker for a package page (see the front-matter filter below).
    let mut role_files: BTreeSet<String> = BTreeSet::new();
    // source file -> candidate entity prefixes derived from that file's own
    // DOCTYPE entity names. The book's entity prefix need not equal the
    // package id (`libyaml`'s entities are `yaml-*`, `Links`' are `links-*`,
    // `java`'s are `javabin-*`); lookups fall back to these prefixes.
    let mut prefixes_by_source: HashMap<String, BTreeSet<String>> = HashMap::new();
    for file in walk_xml_files(book) {
        let Ok(data) = fs::read(&file) else {
            failed.push((file, "unreadable".into()));
            continue;
        };
        // Merge the file's own DOCTYPE entities (per-file versions, etc.).
        let text = String::from_utf8_lossy(&data);
        let file_entities = Entities::from_text(&text);
        let prefixes = file_entities.candidate_prefixes();
        if !prefixes.is_empty() {
            prefixes_by_source
                .entry(file.to_string_lossy().into_owned())
                .or_insert(prefixes);
        }
        entities.extend(file_entities.clone());
        // Entity expansion is done by the real XML parser (libxml2): chains,
        // parameter entities, DOCTYPE internal subsets and external SYSTEM
        // files resolve exactly as the book's DocBook toolchain resolves them.
        // Pages whose entity chain is incomplete (the book's `archive/`
        // graveyard, pages using HTML entities from the external DTD) keep the
        // regex-resolver path — its table is global, so it is more forgiving
        // there. Markup-valued entities (e.g. BLFS's `&build-wheel;` holding a
        // `<screen>` block) expand in both paths.
        let expanded_bytes: Vec<u8> = match expansion {
            Expansion::Libxml2 => {
                let expanded = crate::audit::expand_page(&file);
                if expanded.parse_ok && expanded.undefined_refs == 0 {
                    expanded.bytes.into_bytes()
                } else {
                    entities
                        .expand_markup_entities(&text)
                        .into_owned()
                        .into_bytes()
                }
            }
            Expansion::Regex => entities
                .expand_markup_entities(&text)
                .into_owned()
                .into_bytes(),
        };
        match parse_bytes(&expanded_bytes, &file) {
            Ok((mut pkgs, saw_role_package)) => {
                if saw_role_package {
                    role_files.insert(file.to_string_lossy().into_owned());
                }
                attach_file_local_download(&mut pkgs, &file_entities, &entities);
                packages.extend(pkgs);
            }
            Err(e) => failed.push((file, e)),
        }
    }

    // Resolve every package's version once (with the per-file prefix
    // fallback), so dependency references to it show the same version.
    let mut versions: HashMap<String, String> = HashMap::new();
    for pkg in packages.iter() {
        let prefixes = prefixes_by_source.get(&pkg.source);
        if let Some(v) = resolve_with_prefixes(&pkg.name, prefixes, |k| entities.version_of(k)) {
            versions.entry(pkg.name.clone()).or_insert(v);
        }
    }

    for pkg in packages.iter_mut() {
        let prefixes = prefixes_by_source.get(&pkg.source);
        pkg.version = versions.get(&pkg.name).cloned();
        // Pages that do not follow the `{pkg}-download-http` / `{pkg}-md5sum`
        // naming (java's binary-only page: `javabin-download-binary-x64`,
        // `javabin-bin-md5sum-x64`) fall back to a family lookup over the
        // file's candidate entity prefixes.
        let url = resolve_with_prefixes(&pkg.name, prefixes, |k| entities.download_url_of(k))
            .or_else(|| prefixes.and_then(|p| entities.download_family(&pkg.name, p)));
        if let Some(url) = url {
            let filename = url
                .rsplit('/')
                .next()
                .map(str::to_string)
                .filter(|f| !f.is_empty());
            let md5sum = resolve_with_prefixes(&pkg.name, prefixes, |k| entities.md5sum_of(k))
                .or_else(|| prefixes.and_then(|p| entities.md5sum_family(&pkg.name, p)));
            let size = resolve_with_prefixes(&pkg.name, prefixes, |k| entities.size_of(k));
            // Merge with a download already attached by the file-local
            // (`my-*`) convention: never drop fields the convention lookup
            // resolved but the name-based lookup could not (e.g. the Perl
            // modules whose pages define `my-md5sum` but name their download
            // entity after the CPAN package, not the sect2 id).
            let existing = pkg.download.take();
            let md5sum = md5sum.or_else(|| existing.as_ref().and_then(|d| d.md5sum.clone()));
            let size = size.or_else(|| existing.as_ref().and_then(|d| d.size.clone()));
            pkg.download = Some(crate::models::Download {
                url: Some(url),
                md5sum,
                filename,
                size,
            });
        }
        for dep in pkg.dependencies.iter_mut() {
            dep.version = versions
                .get(&dep.package)
                .cloned()
                .or_else(|| entities.version_of(&dep.package));
        }
        // Resolve the entity references kept in the "Additional Downloads"
        // `<ulink url>` attribute values.
        for dl in pkg.extra_downloads.iter_mut() {
            if let Some(raw) = dl.url.take() {
                let url = entities.resolve_text(&raw).trim().to_string();
                let filename = url
                    .rsplit('/')
                    .next()
                    .filter(|f| !f.is_empty())
                    .map(String::from);
                dl.url = Some(url);
                dl.filename = filename;
            }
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

    // Front-matter filter: BLFS documents non-package sections (changelog,
    // acknowledgments, configuration guides, overviews, …) as `<sect1>` /
    // `<sect2>` too, and they pollute the graph. A section that is neither a
    // package page (its file has no `role="package"` section) nor carries a
    // download of its own is not a buildable package and is dropped here.
    packages.retain(|p| p.download.is_some() || role_files.contains(&p.source));

    // Extension-package inheritance: `glycin-gtk4` (built from the glycin
    // source tarball with `-D libglycin-gtk4=true`) documents itself with
    // the parent's `glycin-*` entities instead of defining its own; the same
    // holds for `java-bin`/`java-profile` from `java`. A package with no
    // download of its own inherits the download (and version) of the closest
    // ancestor package in its `-`-separated name.
    let index: HashMap<&str, usize> = packages
        .iter()
        .enumerate()
        .map(|(i, p)| (p.name.as_str(), i))
        .collect();
    let inherited: Vec<Option<(crate::models::Download, Option<String>)>> = packages
        .iter()
        .map(|p| {
            if p.download.is_some() {
                return None;
            }
            let parts: Vec<&str> = p.name.split('-').collect();
            for i in (1..parts.len()).rev() {
                let ancestor = parts[..i].join("-");
                if let Some(&j) = index.get(ancestor.as_str())
                    && let Some(dl) = &packages[j].download
                {
                    return Some((dl.clone(), packages[j].version.clone()));
                }
            }
            None
        })
        .collect();
    for (pkg, inherited) in packages.iter_mut().zip(inherited) {
        if let Some((dl, version)) = inherited {
            pkg.download = Some(dl);
            if pkg.version.is_none() {
                pkg.version = version;
            }
        }
    }

    Ok(packages)
}

/// Resolve a package's info: try the package name itself first, then the
/// candidate entity prefixes derived from its source file's DOCTYPE (the
/// book's entity prefix need not equal the package id — e.g. `libyaml`'s
/// entities are `yaml-*`, `Links`' are `links-*`, `java`'s are
/// `javabin-*`).
fn resolve_with_prefixes<T>(
    name: &str,
    prefixes: Option<&BTreeSet<String>>,
    f: impl Fn(&str) -> Option<T>,
) -> Option<T> {
    if let Some(value) = f(name) {
        return Some(value);
    }
    let prefixes = prefixes?;
    for candidate in prefixes {
        if let Some(value) = f(candidate) {
            return Some(value);
        }
    }
    None
}

/// `true` when a `<replaceable>` body is itself a shell expression that
/// needs no substitution (`$(nproc)`, `${FOO}`, "`cmd`") — the book marks
/// those with `<replaceable>` too, but they run as-is. Bare placeholders
/// (`wifi0`, `<username>`, `N`, …) are not shell expressions.
fn is_shell_expression(content: &str) -> bool {
    let c = content.trim_start();
    c.starts_with("$(") || c.starts_with("${") || c.starts_with('`')
}

/// Perl-module corner case: the BLFS Perl-module pages define their download
/// info in file-local DOCTYPE entities (`my-download-http`, `my-md5sum`)
/// instead of the `{pkg}-download-http` naming convention, so lookup by
/// package name finds nothing. When a file defines exactly one package and a
/// file-local `my-download-http`, use it as that package's download info
/// (resolved against the full entity table, so `&perl_authors;` and the
/// CPAN-name version entities resolve too).
fn attach_file_local_download(pkgs: &mut [Package], file_entities: &Entities, entities: &Entities) {
    if pkgs.len() != 1 {
        return;
    }
    let Some(raw) = file_entities.get("my-download-http") else {
        return;
    };
    let pkg = &mut pkgs[0];
    if pkg.download.as_ref().and_then(|d| d.url.as_ref()).is_some() {
        return;
    }
    let url = entities.resolve_text(raw).trim().to_string();
    if url.is_empty() {
        return;
    }
    let md5sum = file_entities
        .get("my-md5sum")
        .map(|v| entities.resolve_text(v).trim().to_string())
        .filter(|v| Entities::is_md5(v));
    let filename = url
        .rsplit('/')
        .next()
        .filter(|f| !f.is_empty())
        .map(String::from);
    pkg.download = Some(crate::models::Download {
        url: Some(url),
        md5sum,
        filename,
        size: None,
    });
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

/// Record an `<ulink url>` from an "Additional Downloads" list as an extra
/// download archive of the current package. The attribute value keeps its
/// entity references (`&linux-pam-docs-download;`); `parse_book` resolves
/// them once the full entity table is available.
fn capture_ulink(
    pkg_stack: &mut [Package],
    additional_mode: bool,
    e: &quick_xml::events::BytesStart,
) {
    if !additional_mode {
        return;
    }
    let Some(pkg) = pkg_stack.last_mut() else {
        return;
    };
    let Some(url) = attr(e, "url") else {
        return;
    };
    if url.trim().is_empty() {
        return;
    }
    pkg.extra_downloads.push(Download {
        url: Some(url),
        md5sum: None,
        filename: None,
        size: None,
    });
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
            // `.git`, the book's `archive/` (superseded packages) and
            // `template/` (contributor scaffolding whose dependency xrefs are
            // placeholders like `BLFS_DEPENDENCY`) are not part of the current
            // book and would shadow current versions / add phantom entries.
            if matches!(
                name.as_deref(),
                Some(".git") | Some("archive") | Some("template")
            ) {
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
        let pkgs = parse_bytes(xml.as_bytes(), Path::new("t.xml")).unwrap().0;
        assert_eq!(pkgs[0].dependencies.len(), 1);
        assert_eq!(pkgs[0].dependencies[0].package, "beta");
    }

    #[test]
    fn xref_without_linkend_is_ignored() {
        let xml = r#"<sect1 id="alpha">
  <para role="required"><xref linkend="beta"/><xref/></para>
</sect1>"#;
        let pkgs = parse_bytes(xml.as_bytes(), Path::new("t.xml")).unwrap().0;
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
        let pkgs = parse_bytes(xml.as_bytes(), Path::new("t.xml")).unwrap().0;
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
    fn nodump_screens_are_excluded_from_steps() {
        // `role="nodump"` is the BLFS convention for commands that must not
        // become part of a generated build script (human-only, interactive,
        // chroot-breaking, conditional, or alternative-path steps). Such
        // screens must be dropped entirely — in installation sections and in
        // "Configuration Information" sections alike — while their siblings
        // stay.
        let xml = r#"<sect1 id="alpha">
  <title>alpha</title>
  <sect2 role="installation">
    <screen><userinput>make</userinput></screen>
    <screen role="nodump"><userinput>rm -rf /usr/bin/gst-*</userinput></screen>
    <screen role="root"><userinput>make install</userinput></screen>
    <screen role="nodump"><userinput>groupadd -g 34 mail</userinput></screen>
    <screen><userinput remap="pre">patch -Np1 -i ../alpha-1.0-p1</userinput></screen>
  </sect2>
  <sect2>
    <title>Configuration Information</title>
    <screen><userinput>configure-thing</userinput></screen>
    <screen role="nodump"><userinput>service-thing start</userinput></screen>
  </sect2>
</sect1>"#;
        let pkgs = parse_bytes(xml.as_bytes(), Path::new("t.xml")).unwrap().0;
        let steps = &pkgs[0].installation;
        assert_eq!(steps.len(), 4, "got: {steps:?}");

        assert_eq!(steps[0].command, "make");
        assert_eq!(steps[1].role, Role::Root);
        assert_eq!(steps[2].kind, StepKind::Pre);
        // The config-section nodump screen is dropped as well.
        assert_eq!(steps[3].kind, StepKind::Config);
        assert_eq!(steps[3].command, "configure-thing");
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
        .unwrap()
        .0;
        assert!(pkgs.is_empty());
    }

    #[test]
    fn unbalanced_sect1_is_still_emitted() {
        let xml = r#"<sect1 id="alpha"><para role="required"><xref linkend="beta"/></para>"#;
        let pkgs = parse_bytes(xml.as_bytes(), Path::new("t.xml")).unwrap().0;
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
    fn sect2_with_id_is_captured_as_package() {
        // Perl/Python module pages document their package at the sect2 level,
        // with the installation steps in a nested sect3.
        let xml = r#"<sect1 id="parent">
  <para role="required"><xref linkend="other"/></para>
  <sect2 id="child-module" xreflabel="Child-1.0;">
    <para role="required"><xref linkend="sibling"/></para>
    <sect3 role="installation">
      <screen><userinput>perl Makefile.PL &amp;&amp;
make</userinput></screen>
      <screen role="root"><userinput>make install</userinput></screen>
    </sect3>
  </sect2>
  <sect2 role="contents">
    <screen><userinput>ignored: no id, not installation</userinput></screen>
  </sect2>
</sect1>"#;
        let pkgs = parse_bytes(xml.as_bytes(), Path::new("t.xml")).unwrap().0;
        assert_eq!(pkgs.len(), 2);

        let child = pkgs.iter().find(|p| p.name == "child-module").unwrap();
        assert_eq!(child.dependencies.len(), 1);
        assert_eq!(child.dependencies[0].package, "sibling");
        assert_eq!(child.installation.len(), 2);
        assert_eq!(child.installation[0].command, "perl Makefile.PL &&\nmake");
        assert_eq!(child.installation[0].role, Role::User);
        assert_eq!(child.installation[1].role, Role::Root);

        // The parent sect1 keeps its own dependency and gains no steps.
        let parent = pkgs.iter().find(|p| p.name == "parent").unwrap();
        assert_eq!(parent.dependencies.len(), 1);
        assert_eq!(parent.dependencies[0].package, "other");
        assert!(parent.installation.is_empty());
    }

    #[test]
    fn xi_include_in_installation_pulls_in_steps() {
        let dir = std::env::temp_dir().join(format!("blfs-xinclude-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::create_dir_all(dir.join("xincludes")).unwrap();
        fs::write(
            dir.join("xincludes").join("perl-standard-install.xml"),
            r#"<?xml version="1.0"?>
<para>
  <screen><userinput>perl Makefile.PL &amp;&amp;
make</userinput></screen>
  <screen role="root"><userinput>make install</userinput></screen>
</para>"#,
        )
        .unwrap();
        fs::write(
            dir.join("sub").join("mod.xml"),
            r#"<?xml version="1.0"?>
<sect2 id="perl-foo" xreflabel="Foo-1.0;">
  <sect3 role="installation">
    <xi:include xmlns:xi="http://www.w3.org/2001/XInclude"
                href="../xincludes/perl-standard-install.xml"/>
  </sect3>
</sect2>"#,
        )
        .unwrap();

        let pkgs = parse_file(&dir.join("sub").join("mod.xml")).unwrap();
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(pkgs.len(), 1);
        assert_eq!(pkgs[0].name, "perl-foo");
        let cmds: Vec<&str> = pkgs[0]
            .installation
            .iter()
            .map(|s| s.command.as_str())
            .collect();
        assert_eq!(cmds, vec!["perl Makefile.PL &&\nmake", "make install"]);
        assert_eq!(pkgs[0].installation[1].role, Role::Root);
    }

    #[test]
    fn xi_include_outside_installation_is_ignored() {
        let dir = std::env::temp_dir().join(format!("blfs-xinclude-ignore-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("inc.xml"),
            r#"<para><screen><userinput>should not be captured</userinput></screen></para>"#,
        )
        .unwrap();
        fs::write(
            dir.join("mod.xml"),
            r#"<sect1 id="foo">
  <para role="required"><xi:include xmlns:xi="http://www.w3.org/2001/XInclude" href="inc.xml"/></para>
  <sect2 role="contents"><para>text</para></sect2>
</sect1>"#,
        )
        .unwrap();

        let pkgs = parse_file(&dir.join("mod.xml")).unwrap();
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(pkgs.len(), 1);
        assert!(pkgs[0].installation.is_empty());
    }

    #[test]
    fn markup_entity_expansion_captures_screen_steps() {
        // BLFS hides whole build commands in entities whose value is a
        // <screen> block (e.g. &build-wheel;): they must be expanded so the
        // command becomes a step.
        let dir = std::env::temp_dir().join(format!("blfs-wheel-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("general.ent"),
            r#"<!ENTITY build-wheel-cmd "pip3 wheel -w dist">
               <!ENTITY build-wheel "<screen><userinput>&build-wheel-cmd; $PWD</userinput></screen>">"#,
        )
        .unwrap();
        fs::write(
            dir.join("pyyaml.xml"),
            r#"<sect2 id="PyYAML" role="package" xreflabel="PyYAML-6.0.4;">
  <sect3 role="installation">
    &build-wheel;
    <screen role="root"><userinput>pip3 install PyYAML</userinput></screen>
  </sect3>
</sect2>"#,
        )
        .unwrap();

        let pkgs = parse_book(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(pkgs.len(), 1);
        assert_eq!(pkgs[0].name, "PyYAML");
        let cmds: Vec<&str> = pkgs[0]
            .installation
            .iter()
            .map(|s| s.command.as_str())
            .collect();
        assert_eq!(cmds, vec!["pip3 wheel -w dist $PWD", "pip3 install PyYAML"]);
    }

    #[test]
    fn file_local_my_download_fallback() {
        // Perl-module pages define `my-download-http`/`my-md5sum` in their
        // file-local DOCTYPE instead of the {pkg}-download-http convention.
        let dir = std::env::temp_dir().join(format!("blfs-mydl-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("perl-modules")).unwrap();
        fs::write(
            dir.join("packages.ent"),
            r#"<!ENTITY perl_authors "https://www.cpan.org/authors">
               <!ENTITY Archive-Zip-version "1.68">"#,
        )
        .unwrap();
        fs::write(
            dir.join("perl-modules").join("perl-archive-zip.xml"),
            r#"<?xml version="1.0"?>
<!DOCTYPE sect2 PUBLIC "-//OASIS//DTD DocBook XML V4.5//EN"
  "http://www.oasis-open.org/docbook/xml/4.5/docbookx.dtd" [
  <!ENTITY my-download-http "&perl_authors;/id/P/PH/PHRED/Archive-Zip-&Archive-Zip-version;.tar.gz">
  <!ENTITY my-md5sum "a33993309322164867c99e04a4000ee3">
]>
<sect2 id="perl-archive-zip" xreflabel="Archive-Zip-&Archive-Zip-version;">
  <sect3 role="installation"><screen><userinput>make</userinput></screen></sect3>
</sect2>"#,
        )
        .unwrap();
        // A file with two packages gets no fallback (ambiguous). The file is
        // well-formed XML: a single root wraps the two package sections.
        fs::write(
            dir.join("perl-modules").join("two.xml"),
            r#"<?xml version="1.0"?>
<!DOCTYPE root PUBLIC "-//OASIS//DTD DocBook XML V4.5//EN" "x.dtd" [
  <!ENTITY my-download-http "https://example.org/one-1.0.tar.gz">
]>
<root>
  <sect2 id="one" role="package"><screen><userinput>make</userinput></screen></sect2>
  <sect2 id="two" role="package"><screen><userinput>make</userinput></screen></sect2>
</root>"#,
        )
        .unwrap();

        let pkgs = parse_book(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);

        let zip = pkgs.iter().find(|p| p.name == "perl-archive-zip").unwrap();
        let dl = zip.download.as_ref().expect("fallback download");
        assert_eq!(
            dl.url.as_deref(),
            Some("https://www.cpan.org/authors/id/P/PH/PHRED/Archive-Zip-1.68.tar.gz")
        );
        assert_eq!(
            dl.md5sum.as_deref(),
            Some("a33993309322164867c99e04a4000ee3")
        );
        assert_eq!(dl.filename.as_deref(), Some("Archive-Zip-1.68.tar.gz"));

        for name in ["one", "two"] {
            let pkg = pkgs.iter().find(|p| p.name == name).unwrap();
            assert!(pkg.download.is_none(), "{name} must not get the fallback");
        }
    }

    #[test]
    fn file_local_md5sum_survives_prefix_resolution() {
        // Regression: the Perl-module pages that *also* name their download
        // entity after the CPAN package (e.g. `IO-Socket-SSL-download-http`
        // next to `my-md5sum`) used to lose the file-local MD5: the
        // prefix-based resolution found the URL and overwrote the whole
        // download record. The merge must keep fields the name-based lookup
        // could not resolve.
        let dir = std::env::temp_dir().join(format!("blfs-md5-clobber-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("perl-modules")).unwrap();
        fs::write(
            dir.join("packages.ent"),
            r#"<!ENTITY perl_authors "https://www.cpan.org/authors">
               <!ENTITY IO-Socket-SSL-version "2.099">"#,
        )
        .unwrap();
        fs::write(
            dir.join("perl-modules").join("perl-io-socket-ssl.xml"),
            r#"<?xml version="1.0"?>
<!DOCTYPE sect2 PUBLIC "-//OASIS//DTD DocBook XML V4.5//EN" "x.dtd" [
  <!ENTITY my-download-http "&perl_authors;/id/S/SU/SULLR/IO-Socket-SSL-&IO-Socket-SSL-version;.tar.gz">
  <!ENTITY my-md5sum "3b5e1886ae3204b8f8d354e333a047eb">
  <!ENTITY IO-Socket-SSL-download-http "&perl_authors;/id/S/SU/SULLR/IO-Socket-SSL-&IO-Socket-SSL-version;.tar.gz">
]>
<sect2 id="perl-io-socket-ssl">
  <sect3 role="installation"><screen><userinput>make</userinput></screen></sect3>
</sect2>"#,
        )
        .unwrap();

        let pkgs = parse_book(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(pkgs.len(), 1);
        let dl = pkgs[0].download.as_ref().expect("download");
        assert_eq!(
            dl.url.as_deref(),
            Some("https://www.cpan.org/authors/id/S/SU/SULLR/IO-Socket-SSL-2.099.tar.gz")
        );
        assert_eq!(
            dl.md5sum.as_deref(),
            Some("3b5e1886ae3204b8f8d354e333a047eb"),
            "the file-local my-md5sum must survive prefix resolution"
        );
    }

    #[test]
    fn additional_downloads_and_configuration_information() {
        // "Additional Downloads" bridgehead lists extra archives (e.g. docs);
        // a "Configuration Information" section's userinput screens become
        // `config`-kind steps (respecting their roles).
        let dir = std::env::temp_dir().join(format!("blfs-extras-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("pam.xml"),
            r#"<?xml version="1.0"?>
<!DOCTYPE sect1 PUBLIC "-//OASIS//DTD DocBook XML V4.5//EN" "x.dtd" [
  <!ENTITY pam-docs-download "https://example.org/Linux-PAM-1.0-docs.tar.xz">
]>
<sect1 id="linux-pam">
  <bridgehead renderas="sect3">Package Information</bridgehead>
  <itemizedlist>
    <listitem><para>Download (HTTP): <ulink url="https://example.org/PAM-1.0.tar.xz"/></para></listitem>
  </itemizedlist>
  <bridgehead renderas="sect3">Additional Downloads</bridgehead>
  <itemizedlist spacing="compact">
    <listitem><para>Download (HTTP): <ulink url="&pam-docs-download;"/></para></listitem>
  </itemizedlist>
  <sect2 role="package"/>
  <sect2 role="installation">
    <screen><userinput>make</userinput></screen>
  </sect2>
  <sect3>
    <title>Configuration Information</title>
    <screen><userinput>install -vdm755 /etc/pam.d</userinput></screen>
    <screen role="root"><userinput>cat &gt; /etc/pam.d/x &lt;&lt; "EOF"
foo
EOF</userinput></screen>
  </sect3>
</sect1>"#,
        )
        .unwrap();

        let pkgs = parse_book(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(pkgs.len(), 1);
        let pkg = &pkgs[0];
        // The main download still comes from the {pkg}-download-http entity
        // (here: the plain ulink in the info list is not the main one — the
        // entity table has no linux-pam-download-http, so download stays None).
        assert!(pkg.download.is_none());
        // The additional archive was captured and its entity resolved.
        assert_eq!(pkg.extra_downloads.len(), 1);
        assert_eq!(
            pkg.extra_downloads[0].url.as_deref(),
            Some("https://example.org/Linux-PAM-1.0-docs.tar.xz")
        );
        assert_eq!(
            pkg.extra_downloads[0].filename.as_deref(),
            Some("Linux-PAM-1.0-docs.tar.xz")
        );
        // Installation step + two config steps (user and root), in order.
        let kinds: Vec<&str> = pkg.installation.iter().map(|s| s.kind.as_str()).collect();
        assert_eq!(kinds, vec!["build", "config", "config"]);
        assert_eq!(pkg.installation[1].role, Role::User);
        assert_eq!(pkg.installation[2].role, Role::Root);
        assert_eq!(
            pkg.installation[2].command,
            "cat > /etc/pam.d/x << \"EOF\"\nfoo\nEOF"
        );
    }

    #[test]
    fn template_dir_is_skipped() {
        // `template/` holds contributor scaffolding whose dependency xrefs are
        // placeholders; it must not contribute packages to the graph.
        let dir = std::env::temp_dir().join(format!("blfs-template-skip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("template")).unwrap();
        fs::write(
            dir.join("template").join("template.xml"),
            r#"<sect1 id="TEMPLATE"><para role="required"><xref linkend="BLFS_DEPENDENCY"/></para></sect1>"#,
        )
        .unwrap();
        fs::write(
            dir.join("real.xml"),
            r#"<sect1 id="real"><sect2 role="package"/><para role="required"><xref linkend="BLFS_DEPENDENCY"/></para></sect1>"#,
        )
        .unwrap();

        let pkgs = parse_book(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(pkgs.len(), 1);
        assert_eq!(pkgs[0].name, "real");
    }

    #[test]
    fn archive_dir_is_skipped() {
        // The book's `archive/` holds superseded packages (stale entity
        // chains, retired versions); it must not contribute packages to the
        // graph — the book's own build does not build it either.
        let dir = std::env::temp_dir().join(format!("blfs-archive-skip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("archive")).unwrap();
        fs::write(
            dir.join("archive").join("old-pkg.xml"),
            r#"<sect1 id="old-pkg"><para role="required"><xref linkend="BLFS_DEPENDENCY"/></para></sect1>"#,
        )
        .unwrap();
        fs::write(
            dir.join("real.xml"),
            r#"<sect1 id="real"><sect2 role="package"/><para role="required"><xref linkend="BLFS_DEPENDENCY"/></para></sect1>"#,
        )
        .unwrap();

        let pkgs = parse_book(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(pkgs.len(), 1);
        assert_eq!(pkgs[0].name, "real");
    }

    #[test]
    fn parse_book_resolves_command_entities() {
        // No DOCTYPE chain on the page: libxml2 reports the reference as
        // undefined, so the page takes the regex-resolver fallback path —
        // the global table still resolves it.
        let dir = std::env::temp_dir().join(format!("blfs-cmd-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("alpha.xml"),
            r#"<sect1 id="alpha">
               <sect2 role="package"/>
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
    fn parse_book_resolves_doctype_chain_via_libxml2() {
        // The book's pages pull `general.ent` in through a parameter entity
        // in the DOCTYPE internal subset — the chain is complete, so libxml2
        // expands every reference before quick-xml ever sees the bytes.
        let dir = std::env::temp_dir().join(format!("blfs-chain-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(
            dir.join("general.ent"),
            r#"<!ENTITY alpha-version "9.9.9">
<!ENTITY alpha-url "https://example.org/alpha-&alpha-version;.tar.gz">"#,
        )
        .unwrap();
        fs::write(
            dir.join("sub/alpha.xml"),
            r#"<?xml version="1.0"?>
<!DOCTYPE sect1 PUBLIC "-//OASIS//DTD DocBook XML V4.5//EN" "x.dtd" [
  <!ENTITY % general-entities SYSTEM "../general.ent">
  %general-entities;
]>
<sect1 id="alpha">
  <sect2 role="package"/>
  <sect2 role="installation">
    <screen><userinput>./configure --version=&alpha-version; &amp;&amp;
wget &alpha-url;</userinput></screen>
  </sect2>
</sect1>"#,
        )
        .unwrap();

        let pkgs = parse_book(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(pkgs.len(), 1);
        assert_eq!(
            pkgs[0].installation[0].command,
            "./configure --version=9.9.9 &&\nwget https://example.org/alpha-9.9.9.tar.gz"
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
            r#"<sect1 id="alpha"><title>alpha</title><sect2 role="package"/>
               <para role="required"><xref linkend="beta"/></para>
             </sect1>"#,
        )
        .unwrap();
        fs::write(
            dir.join("beta.xml"),
            r#"<sect1 id="beta"><title>beta</title><sect2 role="package"/></sect1>"#,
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

    #[test]
    fn parse_book_resolves_entity_prefix_from_file_doctype() {
        // The book's entity prefix need not equal the package id: `libyaml`'s
        // entities are `yaml-*`, `Links`' are `links-*`, `java`'s are
        // `javabin-*`. Lookups fall back to the prefixes derived from each
        // file's own DOCTYPE (and to a case-insensitive match).
        let dir = std::env::temp_dir().join(format!("blfs-prefix-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("packages.ent"),
            r#"<!ENTITY yaml-version "0.2.7">
               <!ENTITY links-version "2.30">
               <!ENTITY mako-version "1.4.3">
               <!ENTITY javabin-version "25.0.5.1">"#,
        )
        .unwrap();
        fs::write(
            dir.join("libyaml.xml"),
            r#"<?xml version="1.0"?>
<!DOCTYPE sect1 PUBLIC "-//OASIS//DTD DocBook XML V4.5//EN" "x.dtd" [
  <!ENTITY yaml-download-http "https://example.org/yaml-&yaml-version;.tar.gz">
  <!ENTITY yaml-md5sum "4ac4b82af03bd55052643ecc7685229a">
]>
<sect1 id="libyaml"><title>libyaml</title></sect1>"#,
        )
        .unwrap();
        fs::write(
            dir.join("links.xml"),
            r#"<?xml version="1.0"?>
<!DOCTYPE sect1 PUBLIC "-//OASIS//DTD DocBook XML V4.5//EN" "x.dtd" [
  <!ENTITY links-download-http "https://example.org/links-&links-version;.tar.bz2">
  <!ENTITY links-md5sum "dc56041551980c74dd354cd7c2882539">
]>
<sect1 id="Links"><title>Links</title></sect1>"#,
        )
        .unwrap();
        fs::write(
            dir.join("mako.xml"),
            r#"<?xml version="1.0"?>
<!DOCTYPE sect1 PUBLIC "-//OASIS//DTD DocBook XML V4.5//EN" "x.dtd" [
  <!ENTITY Mako-download-http "https://example.org/mako-&mako-version;.tar.gz">
]>
<sect1 id="Mako"><title>Mako</title></sect1>"#,
        )
        .unwrap();
        fs::write(
            dir.join("java.xml"),
            r#"<?xml version="1.0"?>
<!DOCTYPE sect1 PUBLIC "-//OASIS//DTD DocBook XML V4.5//EN" "x.dtd" [
  <!ENTITY javabin-download-binary-x64 "https://example.org/OpenJDK-&javabin-version;-bin.tar.xz">
  <!ENTITY javabin-bin-md5sum-x64 "6e22b3e59747a5d550749f1322deca32">
]>
<sect1 id="java"><title>Java</title></sect1>"#,
        )
        .unwrap();

        let pkgs = parse_book(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);

        // libyaml: prefix `yaml` from the file's DOCTYPE.
        let libyaml = pkgs.iter().find(|p| p.name == "libyaml").unwrap();
        assert_eq!(libyaml.version.as_deref(), Some("0.2.7"));
        let dl = libyaml.download.as_ref().expect("libyaml download");
        assert_eq!(
            dl.url.as_deref(),
            Some("https://example.org/yaml-0.2.7.tar.gz")
        );
        assert_eq!(
            dl.md5sum.as_deref(),
            Some("4ac4b82af03bd55052643ecc7685229a")
        );
        assert_eq!(dl.filename.as_deref(), Some("yaml-0.2.7.tar.gz"));

        // Links: prefix `links` (id differs only by case).
        let links = pkgs.iter().find(|p| p.name == "Links").unwrap();
        assert_eq!(links.version.as_deref(), Some("2.30"));
        assert_eq!(
            links.download.as_ref().and_then(|d| d.url.as_deref()),
            Some("https://example.org/links-2.30.tar.bz2")
        );

        // Mako: id `Mako` vs the lowercase `mako-version` entity — the
        // case-insensitive fallback resolves it.
        let mako = pkgs.iter().find(|p| p.name == "Mako").unwrap();
        assert_eq!(mako.version.as_deref(), Some("1.4.3"));

        // java: prefix `javabin` — the version resolves; the download entity
        // is non-standard (`javabin-download-binary-x64`), so the family
        // lookup over the file's candidate prefixes finds it.
        let java = pkgs.iter().find(|p| p.name == "java").unwrap();
        assert_eq!(java.version.as_deref(), Some("25.0.5.1"));
        let dl = java.download.as_ref().expect("java download");
        assert_eq!(
            dl.url.as_deref(),
            Some("https://example.org/OpenJDK-25.0.5.1-bin.tar.xz")
        );
        assert_eq!(dl.filename.as_deref(), Some("OpenJDK-25.0.5.1-bin.tar.xz"));
        assert_eq!(
            dl.md5sum.as_deref(),
            Some("6e22b3e59747a5d550749f1322deca32")
        );
    }

    #[test]
    fn screen_level_remap_sets_step_kind() {
        // The `remap` attribute may sit on the `<screen>` itself
        // (`<screen remap="doc">`), not only on the `<userinput>`.
        let dir = std::env::temp_dir().join(format!("blfs-remap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("libuv.xml"),
            r#"<sect1 id="libuv">
  <sect2 role="installation">
    <screen><userinput>make</userinput></screen>
    <screen remap="doc"><userinput>make man -C docs</userinput></screen>
    <screen remap="test"><userinput>make check</userinput></screen>
    <screen><userinput remap="pre">sed -i s/foo/bar/ Makefile</userinput></screen>
  </sect2>
</sect1>"#,
        )
        .unwrap();
        let pkgs = parse_file(&dir.join("libuv.xml")).unwrap();
        let _ = fs::remove_dir_all(&dir);

        let kinds: Vec<StepKind> = pkgs[0].installation.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            vec![
                StepKind::Build,
                StepKind::Doc,
                StepKind::Test,
                StepKind::Pre
            ]
        );
    }

    #[test]
    fn replaceable_shell_expression_is_not_a_placeholder() {
        // A `<replaceable>` body that is itself a shell expression
        // (`$(nproc)`) needs no substitution — the step stays executable.
        // Bare placeholders (`wifi0`, `<username>`) make the step manual.
        let dir = std::env::temp_dir().join(format!("blfs-replaceable-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("boost.xml"),
            r#"<sect1 id="boost">
  <sect2 role="installation">
    <screen><userinput>./b2 stage -j<replaceable>$(nproc)</replaceable></userinput></screen>
    <screen><userinput>iwconfig <replaceable>wifi0</replaceable> mode ad-hoc</userinput></screen>
    <screen><userinput>useradd -m <replaceable>&lt;username&gt;</replaceable></userinput></screen>
  </sect2>
</sect1>"#,
        )
        .unwrap();
        let pkgs = parse_file(&dir.join("boost.xml")).unwrap();
        let _ = fs::remove_dir_all(&dir);

        let manuals: Vec<bool> = pkgs[0].installation.iter().map(|s| s.manual).collect();
        assert_eq!(manuals, vec![false, true, true]);
    }

    #[test]
    fn front_matter_sections_are_filtered() {
        // BLFS documents front-matter and configuration sections (changelog,
        // acknowledgments, …) as `<sect1>`/`<sect2>` too. A section that is
        // neither a package page (no `role="package"` marker) nor carries a
        // download is not a buildable package and must not pollute the graph.
        let dir = std::env::temp_dir().join(format!("blfs-frontmatter-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("changelog.xml"),
            r#"<sect1 id="changelog"><title>Change log</title></sect1>"#,
        )
        .unwrap();
        fs::write(
            dir.join("ack.xml"),
            // A package page without a download still stays: the book marks it
            // as a package with `role="package"`.
            r#"<sect1 id="acknowledgments"><sect2 role="package"><title>Ack</title></sect2></sect1>"#,
        )
        .unwrap();
        fs::write(
            dir.join("foo.xml"),
            r#"<?xml version="1.0"?>
<!DOCTYPE sect1 PUBLIC "-//OASIS//DTD DocBook XML V4.5//EN" "x.dtd" [
  <!ENTITY foo-download-http "https://example.org/foo-1.0.tar.gz">
  <!ENTITY foo-md5sum "d3b07384d113edec49eaa6238ad5ff00">
]>
<sect1 id="foo"><sect2 role="package"><title>Foo</title></sect2></sect1>"#,
        )
        .unwrap();

        let pkgs = parse_book(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);

        let names: Vec<&str> = pkgs.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["acknowledgments", "foo"]);
    }

    #[test]
    fn extension_package_inherits_parent_download() {
        // `glycin-gtk4` is built from the glycin source tarball and documents
        // itself with the parent's `glycin-*` entities instead of defining its
        // own; it must inherit the parent's download and version rather than
        // appear without one. A front-matter section is filtered even when an
        // ancestor package exists.
        let dir = std::env::temp_dir().join(format!("blfs-inherit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("packages.ent"),
            r#"<!ENTITY glycin-version "2.2.6">
               <!ENTITY glycin-download-http "https://example.org/glycin-&glycin-version;.tar.xz">
               <!ENTITY glycin-md5sum "ef95007056a2c9f5750e61cd07f03daa">"#,
        )
        .unwrap();
        fs::write(
            dir.join("glycin.xml"),
            r#"<sect1 id="glycin"><sect2 role="package"><title>Glycin</title></sect2></sect1>"#,
        )
        .unwrap();
        fs::write(
            dir.join("glycin-gtk4.xml"),
            // No download entity of its own — only the parent's, referenced
            // in prose; the package marker is what keeps it in the graph.
            r#"<sect1 id="glycin-gtk4" xreflabel="libglycin-gtk4 from glycin-&glycin-version;">
  <sect2 role="package"><title>libglycin-gtk4</title></sect2>
  <para>Provides GTK-4 integration for <xref linkend="glycin"/>.</para>
</sect1>"#,
        )
        .unwrap();
        fs::write(
            dir.join("glycin-notes.xml"),
            // Front-matter: no marker, no download — filtered.
            r#"<sect1 id="glycin-notes"><title>Notes about glycin</title></sect1>"#,
        )
        .unwrap();

        let pkgs = parse_book(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);

        let mut names: Vec<&str> = pkgs.iter().map(|p| p.name.as_str()).collect();
        names.sort();
        assert_eq!(names, vec!["glycin", "glycin-gtk4"]);

        let child = pkgs.iter().find(|p| p.name == "glycin-gtk4").unwrap();
        assert_eq!(child.version.as_deref(), Some("2.2.6"));
        let dl = child.download.as_ref().expect("inherited download");
        assert_eq!(
            dl.url.as_deref(),
            Some("https://example.org/glycin-2.2.6.tar.xz")
        );
        assert_eq!(
            dl.md5sum.as_deref(),
            Some("ef95007056a2c9f5750e61cd07f03daa")
        );
        assert_eq!(dl.filename.as_deref(), Some("glycin-2.2.6.tar.xz"));
    }

    #[test]
    fn real_book_front_matter_is_filtered_and_extensions_resolve() {
        // Pedantic: the real book's front-matter sections must not reach the
        // graph, and the extension packages that document themselves with a
        // parent's entities must resolve their download.
        let book = Path::new(env!("CARGO_MANIFEST_DIR")).join("blfs-git");
        if !book.is_dir() {
            return;
        }
        let pkgs = parse_book(&book).unwrap();
        let names: BTreeSet<String> = pkgs.iter().map(|p| p.name.clone()).collect();

        // Front-matter / configuration sections (no download, no package
        // marker) are filtered out of the graph.
        for front in [
            "changelog",
            "contactinfo",
            "acknowledgments",
            "foreword",
            "errata",
            "mirrors",
            "maillists",
            "wiki",
            "credits",
            "organization",
            "conventions",
            "askhelp",
            "beyond",
            "position",
            "whichsections",
            "version",
            "packages",
            "intro-welcome-newsserver",
            "postlfs-config-logon",
            "xorg-env",
            "tex-path",
            "locale-issues",
            "fw-intro",
            "aboutlvm",
            "kde-intro",
            "lxqt-pre-install",
        ] {
            assert!(
                !names.contains(front),
                "front-matter section `{front}` must be filtered out"
            );
        }

        // Real packages stay — including the ones whose files carry no
        // `role="package"` marker but do have a download.
        for real in [
            "glycin",
            "glycin-gtk4",
            "openjdk",
            "java",
            "java-bin",
            "alsa",
            "kf6-frameworks",
            "plasma-build",
            "libyaml",
            "systemd",
            "fontconfig",
        ] {
            assert!(names.contains(real), "real package `{real}` must be kept");
        }

        // glycin-gtk4 inherits glycin's download (same source tarball).
        let child = pkgs.iter().find(|p| p.name == "glycin-gtk4").unwrap();
        assert_eq!(child.version.as_deref(), Some("2.2.6"));
        let dl = child.download.as_ref().expect("glycin-gtk4 download");
        assert_eq!(
            dl.url.as_deref(),
            Some("https://download.gnome.org/sources/glycin/2.2/glycin-2.2.6.tar.xz")
        );
        assert_eq!(
            dl.md5sum.as_deref(),
            Some("ef95007056a2c9f5750e61cd07f03daa")
        );

        // java-bin inherits java's binary download.
        let java_bin = pkgs.iter().find(|p| p.name == "java-bin").unwrap();
        assert!(
            java_bin.download.is_some(),
            "java-bin must inherit a download"
        );

        // The graph is pinned: 1059 packages (1182 before the front-matter
        // filter). A book update changes this — review the filter on purpose.
        assert_eq!(pkgs.len(), 1059);
    }

    #[test]
    fn real_book_nodump_screens_are_excluded() {
        // `role="nodump"` is the BLFS convention for commands that must not
        // become part of a generated build script. gstreamer10 documents a
        // conditional cleanup (`rm -rf /usr/bin/gst-* ...`) as a nodump screen
        // inside a <caution>; it must not appear as a build step, while the
        // real build steps stay.
        let book = Path::new(env!("CARGO_MANIFEST_DIR")).join("blfs-git");
        if !book.is_dir() {
            return;
        }
        let pkgs = parse_book(&book).unwrap();
        let gst = pkgs
            .iter()
            .find(|p| p.name == "gstreamer10")
            .expect("gstreamer10 package");
        for step in &gst.installation {
            assert!(
                !step.command.contains("rm -rf /usr/bin/gst-"),
                "nodump command leaked into a step: {:?}",
                step
            );
        }
        // Sanity: the real steps of the package are still captured.
        assert!(
            gst.installation
                .iter()
                .any(|s| s.command.contains("meson setup")),
            "gstreamer10 lost its build step"
        );
        assert!(
            gst.installation.iter().any(|s| s.role == Role::Root),
            "gstreamer10 lost its root steps"
        );
    }

    #[test]
    fn real_book_expansion_paths_agree() {
        // Differential test: the libxml2 expansion path and the regex resolver
        // must produce identical package data for the real book. Skipped when
        // the submodule is not checked out.
        let book = Path::new(env!("CARGO_MANIFEST_DIR")).join("blfs-git");
        if !book.is_dir() {
            return;
        }
        let libxml = parse_book_with(&book, Expansion::Libxml2).unwrap();
        let regex = parse_book_with(&book, Expansion::Regex).unwrap();
        assert_eq!(libxml.len(), regex.len(), "package count differs");
        for (x, y) in libxml.iter().zip(&regex) {
            assert_eq!(
                serde_json::to_value(x).unwrap(),
                serde_json::to_value(y).unwrap(),
                "package {} differs between the expansion paths",
                x.name
            );
        }
    }
}
