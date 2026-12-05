use std::collections::BTreeSet;

use regex::Regex;

use crate::build::{BuildPlan, PackageBuild};
use crate::models::{BuildStep, Role};

/// One "emission" of the per-package **main** script: either a run of steps
/// that are executed inline (user-context steps and manual/placeholder steps),
/// or a run of root steps delegated to its own root script (launched via
/// `$SUDO`).
enum Emit<'a> {
    Inline(Vec<&'a BuildStep>),
    Root(String, Vec<&'a BuildStep>),
}

/// Paths the book references relative to the sources dir via `../` (or
/// `../../`) — patches, secondary doc archives, etc. These live in the
/// sources/archive dir and must be copied into the build dir so the relative
/// references resolve (the sources dir itself is left untouched).
fn referenced_source_files(steps: &[BuildStep]) -> Vec<String> {
    let re = Regex::new(r"(?:\.\./){1,2}([A-Za-z0-9._/-]+)").expect("static regex");
    let mut set: BTreeSet<String> = BTreeSet::new();
    for step in steps {
        if step.manual {
            continue;
        }
        for cap in re.captures_iter(&step.command) {
            let tok = cap
                .get(1)
                .map(|m| m.as_str().to_string())
                .unwrap_or_default();
            if tok.is_empty() || tok == "." || tok == ".." {
                continue;
            }
            set.insert(tok);
        }
    }
    set.into_iter().collect()
}

/// Split a package's ordered steps into consecutive same-role runs.
///
/// User-context and manual steps stay inline in the main script; each run of
/// non-manual root steps becomes a separate `<prefix>-r<N>.root.sh` script so
/// root work never has to be wrapped in a heredoc (no `$SUDO` / escaping
/// corner cases). The root script inherits the working directory from the
/// main script, so interleaved user/root sequences keep their order and CWD.
fn emission_plan(index: usize, pkg: &PackageBuild) -> Vec<Emit<'_>> {
    let prefix = format!("{:02}-{}", index + 1, pkg.name);
    let mut plan: Vec<Emit> = Vec::new();
    let mut inline: Vec<&BuildStep> = Vec::new();
    let mut root: Vec<&BuildStep> = Vec::new();
    let mut root_n = 0usize;

    for step in &pkg.steps {
        if step.role == Role::Root && !step.manual {
            if !inline.is_empty() {
                plan.push(Emit::Inline(std::mem::take(&mut inline)));
            }
            root.push(step);
        } else {
            if !root.is_empty() {
                root_n += 1;
                plan.push(Emit::Root(
                    format!("{prefix}-r{root_n}.root.sh"),
                    std::mem::take(&mut root),
                ));
            }
            inline.push(step);
        }
    }
    if !inline.is_empty() {
        plan.push(Emit::Inline(std::mem::take(&mut inline)));
    }
    if !root.is_empty() {
        root_n += 1;
        plan.push(Emit::Root(
            format!("{prefix}-r{root_n}.root.sh"),
            std::mem::take(&mut root),
        ));
    }
    plan
}

/// The root directory a source archive extracts into: the filename without
/// its archive extension (`Archive-Zip-1.68.tar.gz` → `Archive-Zip-1.68`).
/// This is the ground truth for what `tar` creates, and it differs from
/// `{name}-{version}` for Perl modules (CPAN naming), Python modules (PyPI
/// naming) and upstream tarballs like `httpd-2.4.71`.
fn archive_stem(filename: &str) -> String {
    const EXTS: [&str; 7] = [
        ".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst", ".tgz", ".tar", ".zip",
    ];
    let lower = filename.to_ascii_lowercase();
    for ext in EXTS {
        if lower.len() > ext.len() && lower.ends_with(ext) {
            return filename[..filename.len() - ext.len()].to_string();
        }
    }
    filename.to_string()
}

/// 0-based position of `pkg` within the plan (its build-order index).
fn script_index(plan: &BuildPlan, pkg: &PackageBuild) -> usize {
    plan.packages
        .iter()
        .position(|p| p.name == pkg.name)
        .unwrap_or(0)
}

/// Emit the download + MD5-verify block for one archive, using the given
/// shell variable names (`URL`/`FILE`/`MD5` for the main archive, `URL2`/…
/// for extra archives such as optional documentation).
fn push_download_block(o: &mut String, url: &str, file: &str, md5: &str) {
    o.push_str(&format!("if [ -n \"${url}\" ]; then\n"));
    o.push_str("    cd \"$SOURCES_DIR\"\n");
    o.push_str(&format!("    [ \"$CHECKSUMS\" = \"1\" ] || {md5}=\"\"\n"));
    o.push_str(&format!(
        "    ok() {{ [ -n \"${md5}\" ] && [ \"$(md5sum \"${file}\" | awk '{{print $1}}')\" = \"${md5}\" ]; }}\n"
    ));
    o.push_str(&format!(
        "    if [ -f \"${file}\" ] && {{ [ -z \"${md5}\" ] || ok; }}; then\n"
    ));
    o.push_str(&format!(
        "        echo \"==> ${file} present (checksum ok / none)\"\n"
    ));
    o.push_str("    else\n");
    o.push_str(&format!("        echo \"==> downloading ${url}\"\n"));
    o.push_str(&format!("        rm -f \"${file}\"\n"));
    o.push_str(&format!(
        "        if command -v wget >/dev/null 2>&1; then wget -q -c -O \"${file}\" \"${url}\"\n"
    ));
    o.push_str(&format!(
        "        elif command -v curl >/dev/null 2>&1; then curl -fsSL -o \"${file}\" \"${url}\"\n"
    ));
    o.push_str("        else echo \"!! need wget or curl to download\" >&2; exit 1; fi\n");
    o.push_str(&format!("        if [ -n \"${md5}\" ] && ! ok; then\n"));
    o.push_str("            echo \"!! md5 mismatch — retrying once\" >&2\n");
    o.push_str(&format!("            rm -f \"${file}\"\n"));
    o.push_str(&format!(
        "            if command -v wget >/dev/null 2>&1; then wget -q -c -O \"${file}\" \"${url}\"\n"
    ));
    o.push_str(&format!(
        "            elif command -v curl >/dev/null 2>&1; then curl -fsSL -o \"${file}\" \"${url}\"\n"
    ));
    o.push_str("            fi\n");
    o.push_str(&format!(
        "            if ! ok; then echo \"!! md5 still wrong: $(md5sum \"${file}\")\" >&2; exit 1; fi\n"
    ));
    o.push_str("        fi\n");
    o.push_str("    fi\n");
    o.push_str("fi\n");
}

/// Render the self-contained **main** build script for one package.
///
/// Each package gets its own script so packages can be built in parallel. The
/// main script handles, in order:
///
/// 1. a **build-history** check (skip if already built, unless disabled),
/// 2. **download** of the source archive + **MD5 verification** (one retry on
///    mismatch; verification can be disabled for books without checksums) —
///    always into the sources/archive dir,
/// 3. extraction into the build directory, and a copy of any `../`-referenced
///    source files (patches, extra archives) from the sources dir into the
///    build dir,
/// 4. the book's installation steps: user steps inline, and each run of root
///    steps delegated to a companion `NN-<pkg>-rN.root.sh` (launched via
///    `$SUDO`),
/// 5. recording success in the build history.
///
/// It is only ever *generated* by this tool, never executed here.
pub fn render_package_shell(plan: &BuildPlan, pkg: &PackageBuild) -> String {
    let name = &pkg.name;
    let version = pkg.version.as_deref().unwrap_or("");
    let label = if version.is_empty() {
        name.clone()
    } else {
        format!("{name} {version}")
    };

    let mut o = String::new();
    o.push_str("#!/bin/bash\n");
    o.push_str(&format!(
        "# {label} — generated by blfs-dep `gen` (revision: {})\n",
        plan.revision
    ));
    o.push_str("# Run inside a chroot / LFS sandbox only. Review before running.\n\n");
    o.push_str("set -euo pipefail\n\n");
    o.push_str("SUDO=\"${SUDO:-}\"\n");
    o.push_str(&format!(
        "SOURCES_DIR=\"${{SOURCES_DIR:-{}}}\"\n",
        plan.sources_dir
    ));
    o.push_str(&format!(
        "BUILD_DIR=\"${{BUILD_DIR:-{}}}\"\n",
        plan.build_dir
    ));
    o.push_str(&format!(
        "HISTORY_FILE=\"${{HISTORY_FILE:-{}}}\"\n",
        plan.history_file
    ));
    o.push_str(&format!(
        "SKIP_HISTORY=\"${{SKIP_HISTORY:-{}}}\"\n",
        if plan.history_check_enabled { 0 } else { 1 }
    ));
    o.push_str(&format!(
        "CHECKSUMS=\"${{CHECKSUMS:-{}}}\"\n",
        if plan.checksums_enabled { 1 } else { 0 }
    ));
    o.push_str(&format!("PKG=\"{name}\"\n"));
    o.push_str(&format!("VERSION=\"{version}\"\n"));
    if version.is_empty() {
        o.push_str(&format!("NAME=\"{name}\"\n"));
    } else {
        o.push_str(&format!("NAME=\"{}-${{VERSION}}\"\n", name));
    }
    // The directory `tar` extracts the archive into. Derived from the archive
    // filename when known (the tarball root need not be `{name}-{version}` —
    // e.g. Perl modules extract to `Archive-Zip-1.68`, Python modules to a
    // lower-cased `pyyaml-6.0.4`); falls back to `$NAME`.
    let src_dir = pkg
        .download
        .as_ref()
        .and_then(|d| d.filename.as_deref())
        .map(archive_stem)
        .unwrap_or_else(|| "$NAME".to_string());
    o.push_str(&format!("SRC_DIR=\"{src_dir}\"\n"));
    o.push_str("HERE=\"$(cd \"$(dirname \"${BASH_SOURCE[0]}\")\" && pwd)\"\n");

    if let Some(dl) = &pkg.download {
        o.push_str(&format!("URL=\"{}\"\n", dl.url.as_deref().unwrap_or("")));
        o.push_str(&format!(
            "FILE=\"{}\"\n",
            dl.filename.as_deref().unwrap_or("")
        ));
        o.push_str(&format!("MD5=\"{}\"\n", dl.md5sum.as_deref().unwrap_or("")));
    } else {
        o.push_str("URL=\"\"\nFILE=\"\"\nMD5=\"\"\n");
    }
    // Extra archives (e.g. the book's "Additional Downloads" documentation
    // tarballs) get their own URL/FILE/MD5 variables and download blocks.
    for (i, dl) in pkg.extra_downloads.iter().enumerate() {
        let n = i + 2;
        o.push_str(&format!("URL{n}=\"{}\"\n", dl.url.as_deref().unwrap_or("")));
        o.push_str(&format!(
            "FILE{n}=\"{}\"\n",
            dl.filename.as_deref().unwrap_or("")
        ));
        o.push_str(&format!(
            "MD5{n}=\"{}\"\n",
            dl.md5sum.as_deref().unwrap_or("")
        ));
    }

    if pkg.manual {
        o.push('\n');
        o.push_str("# !! This package has no installation steps in the book for this revision.\n");
        o.push_str(&format!(
            "echo \"!! {name}: no installation steps for revision '{}' — build it manually\" >&2\n",
            plan.revision
        ));
        o.push_str("exit 0\n");
        return o;
    }

    o.push('\n');
    o.push_str("# --- build history (skip if already built) ---\n");
    o.push_str("if [ \"$SKIP_HISTORY\" = \"0\" ] && [ -f \"$HISTORY_FILE\" ] && grep -qxF \"$NAME ok\" \"$HISTORY_FILE\" 2>/dev/null; then\n");
    o.push_str("    echo \"==> $NAME: already built (history) — skipping\"\n");
    o.push_str("    exit 0\n");
    o.push_str("fi\n");

    o.push('\n');
    o.push_str("# --- download + verify ---\n");
    push_download_block(&mut o, "URL", "FILE", "MD5");
    for i in 0..pkg.extra_downloads.len() {
        let n = i + 2;
        o.push_str(&format!(
            "\n# --- download extra {n} (e.g. documentation) ---\n"
        ));
        push_download_block(
            &mut o,
            &format!("URL{n}"),
            &format!("FILE{n}"),
            &format!("MD5{n}"),
        );
    }

    o.push('\n');
    o.push_str("# --- extract ---\n");
    o.push_str("if [ -n \"$URL\" ]; then\n");
    o.push_str("    mkdir -p \"$BUILD_DIR\"\n");
    o.push_str("    rm -rf \"$BUILD_DIR/$SRC_DIR\"\n");
    o.push_str("    tar -xf \"$SOURCES_DIR/$FILE\" -C \"$BUILD_DIR\"\n");
    o.push_str("    cd \"$BUILD_DIR/$SRC_DIR\"\n");
    let refs = referenced_source_files(&pkg.steps);
    if !refs.is_empty() {
        o.push_str(
            "    # copy source files referenced via ../ (patches, extra archives) from the sources dir\n",
        );
        o.push_str(&format!("    for f in {}; do\n", refs.join(" ")));
        o.push_str("        [ -f \"$SOURCES_DIR/$f\" ] || continue\n");
        o.push_str("        mkdir -p \"$(dirname \"$BUILD_DIR/$f\")\"\n");
        o.push_str("        cp -p \"$SOURCES_DIR/$f\" \"$BUILD_DIR/$f\" 2>/dev/null || true\n");
        o.push_str("    done\n");
    }
    o.push_str("else\n");
    o.push_str("    cd \"$SOURCES_DIR/$SRC_DIR\"\n");
    o.push_str("fi\n");

    o.push('\n');
    for emit in &emission_plan(script_index(plan, pkg), pkg) {
        match emit {
            Emit::Inline(steps) => {
                for step in steps {
                    let marker = step.kind.as_str();
                    if step.manual {
                        o.push_str(&format!(
                            "# ({marker}) — manual step (placeholder): substitute and run by hand\n"
                        ));
                        for line in step.command.lines() {
                            o.push_str("# ");
                            o.push_str(line);
                            o.push('\n');
                        }
                        o.push_str(&format!(
                            "echo \"!! {name}: substitute the placeholder above and run it manually\" >&2\n\n"
                        ));
                    } else {
                        o.push_str(&format!("# ({marker})\n"));
                        for line in step.command.lines() {
                            o.push_str(line);
                            o.push('\n');
                        }
                        o.push('\n');
                    }
                }
            }
            Emit::Root(root_script, _) => {
                o.push_str(&format!("# (root) — delegated to {root_script}\n"));
                o.push_str(&format!("$SUDO bash \"$HERE/{root_script}\"\n\n"));
            }
        }
    }

    o.push_str("# --- record success ---\n");
    o.push_str("if [ \"$SKIP_HISTORY\" = \"0\" ]; then\n");
    o.push_str("    mkdir -p \"$(dirname \"$HISTORY_FILE\")\"\n");
    o.push_str("    echo \"$NAME ok\" >> \"$HISTORY_FILE\"\n");
    o.push_str("fi\n");
    o.push_str(&format!("echo \"==> {name} built\"\n"));
    o
}

/// Render the companion **root** script(s) for a package: one per run of
/// consecutive root steps. Each runs as root (invoked by the main script via
/// `$SUDO`), in the inherited working directory, with **no** `$SUDO` prefix
/// and **no** heredoc — so multi-line root blocks carry over verbatim and the
/// only quoting concern is a plain `bash` script.
pub fn render_package_root_scripts(plan: &BuildPlan, pkg: &PackageBuild) -> Vec<(String, String)> {
    let index = script_index(plan, pkg);
    let name = &pkg.name;
    let version = pkg.version.as_deref().unwrap_or("");
    let label = if version.is_empty() {
        name.clone()
    } else {
        format!("{name} {version}")
    };

    let mut out = Vec::new();
    for emit in &emission_plan(index, pkg) {
        if let Emit::Root(root_script, steps) = emit {
            let mut r = String::new();
            r.push_str("#!/bin/bash\n");
            r.push_str(&format!(
                "# {label} — root steps (generated by blfs-dep `gen`, revision: {})\n",
                plan.revision
            ));
            r.push_str(
                "# Runs as root, in the package build dir (CWD inherited from the main script).\n",
            );
            r.push_str("set -euo pipefail\n\n");
            for step in steps {
                r.push_str(&format!("# (root {})\n", step.kind.as_str()));
                for line in step.command.lines() {
                    r.push_str(line);
                    r.push('\n');
                }
                r.push('\n');
            }
            out.push((root_script.clone(), r));
        }
    }
    out
}

/// Render the `manifest.txt` consumed by the runner: one line per package in
/// build order — `pkg|deps|script|manual`. The `script` is the package's main
/// script (its root scripts are invoked by the main script, not the runner).
pub fn render_manifest(plan: &BuildPlan) -> String {
    let mut o = String::from("# pkg|deps(space-sep)|script|manual(0/1)\n");
    for (i, pkg) in plan.packages.iter().enumerate() {
        let script = format!("{:02}-{}.sh", i + 1, pkg.name);
        let deps = pkg.deps.join(" ");
        let manual = if pkg.manual { 1 } else { 0 };
        o.push_str(&format!(
            "{0}|{1}|{2}|{3}\n",
            pkg.name, deps, script, manual
        ));
    }
    o
}

/// Render the build plan as pretty-printed JSON.
pub fn render_json(plan: &BuildPlan) -> String {
    serde_json::to_string_pretty(plan).expect("BuildPlan serializes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::BuildPlan;
    use crate::models::{Download, Level, StepKind};

    fn plan() -> BuildPlan {
        BuildPlan {
            target: "top".into(),
            revision: "systemd".into(),
            levels: vec![Level::Required],
            packages: vec![
                PackageBuild {
                    name: "base".into(),
                    version: Some("1.0".into()),
                    steps: vec![
                        BuildStep {
                            revision: None,
                            role: Role::User,
                            kind: StepKind::Build,
                            command: "make &&\nmake check".into(),
                            manual: false,
                        },
                        BuildStep {
                            revision: None,
                            role: Role::Root,
                            kind: StepKind::Build,
                            command: "make install".into(),
                            manual: false,
                        },
                        BuildStep {
                            revision: None,
                            role: Role::Root,
                            kind: StepKind::Build,
                            command: "usermod -a -G lpadmin <username>".into(),
                            manual: true,
                        },
                    ],
                    manual: false,
                    download: Some(Download {
                        url: Some("https://example.org/base-1.0.tar.xz".into()),
                        md5sum: Some("bbae291f5e85ca0e4ab07a539b8e8af6".into()),
                        filename: Some("base-1.0.tar.xz".into()),
                        size: Some("4 MB".into()),
                    }),
                    extra_downloads: Vec::new(),
                    deps: Vec::new(),
                },
                PackageBuild {
                    name: "top".into(),
                    version: Some("2.0".into()),
                    steps: vec![BuildStep {
                        revision: None,
                        role: Role::User,
                        kind: StepKind::Build,
                        command: "make install".into(),
                        manual: false,
                    }],
                    manual: false,
                    download: None,
                    extra_downloads: Vec::new(),
                    deps: vec!["base".into()],
                },
                PackageBuild {
                    name: "manualpkg".into(),
                    version: None,
                    steps: Vec::new(),
                    manual: true,
                    download: None,
                    extra_downloads: Vec::new(),
                    deps: Vec::new(),
                },
            ],
            assumed_present: vec!["glibc".into()],
            sources_dir: "/sources".into(),
            build_dir: "/build".into(),
            checksums_enabled: true,
            history_check_enabled: true,
            overcommit_pct: 20,
            history_file: "/var/lib/blfs-build-history".into(),
        }
    }

    #[test]
    fn extra_downloads_get_their_own_blocks() {
        let mut p = plan();
        p.packages[0].extra_downloads = vec![Download {
            url: Some("https://example.org/p-docs-1.0.tar.xz".into()),
            md5sum: None,
            filename: Some("p-docs-1.0.tar.xz".into()),
            size: None,
        }];
        let sh = render_package_shell(&p, &p.packages[0]);
        // Extra archive variables + its own download block.
        assert!(sh.contains("URL2=\"https://example.org/p-docs-1.0.tar.xz\""));
        assert!(sh.contains("FILE2=\"p-docs-1.0.tar.xz\""));
        assert!(sh.contains("MD52=\"\""));
        assert!(sh.contains("if [ -n \"$URL2\" ]; then"));
        assert!(sh.contains("wget -q -c -O \"$FILE2\" \"$URL2\""));
        // The main block is intact and references the right shell variables.
        assert!(sh.contains("echo \"==> $FILE present (checksum ok / none)\""));
        assert!(sh.contains("echo \"==> downloading $URL\""));
        assert!(sh.contains("echo \"==> downloading $URL2\""));
        // The script is valid bash.
        let out = std::process::Command::new("bash")
            .args(["-n", "-c", &sh])
            .output()
            .expect("bash -n runs");
        assert!(
            out.status.success(),
            "syntax failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn history_file_and_config_steps_come_from_the_plan() {
        let mut p = plan();
        p.history_file = "/tmp/custom-history".into();
        p.packages[0].steps.push(BuildStep {
            revision: None,
            role: Role::User,
            kind: StepKind::Config,
            command: "sed -i s/old/new/ /etc/pam.d/x".into(),
            manual: false,
        });
        p.packages[0].steps.push(BuildStep {
            revision: None,
            role: Role::Root,
            kind: StepKind::Config,
            command: "install -vdm755 /etc/pam.d".into(),
            manual: false,
        });
        let sh = render_package_shell(&p, &p.packages[0]);
        assert!(sh.contains("HISTORY_FILE=\"${HISTORY_FILE:-/tmp/custom-history}\""));
        // The user config step is inline, marked as `config`.
        assert!(sh.contains("# (config)"));
        assert!(sh.contains("sed -i s/old/new/ /etc/pam.d/x"));
        // The root config step is delegated to the root companion script.
        assert!(sh.contains("# (root) — delegated to"));
        let scripts = render_package_root_scripts(&p, &p.packages[0]);
        assert!(
            scripts
                .iter()
                .any(|(_, root)| root.contains("install -vdm755 /etc/pam.d"))
        );
    }

    #[test]
    fn package_script_header_and_config() {
        let sh = render_package_shell(&plan(), &plan().packages[0]);
        assert!(sh.starts_with("#!/bin/bash\n"));
        assert!(sh.contains("set -euo pipefail"));
        assert!(sh.contains("SUDO=\"${SUDO:-}\""));
        assert!(sh.contains("SOURCES_DIR=\"${SOURCES_DIR:-/sources}\""));
        assert!(sh.contains("BUILD_DIR=\"${BUILD_DIR:-/build}\""));
        assert!(sh.contains("SKIP_HISTORY=\"${SKIP_HISTORY:-0}\""));
        assert!(sh.contains("CHECKSUMS=\"${CHECKSUMS:-1}\""));
        assert!(sh.contains("NAME=\"base-${VERSION}\""));
        assert!(sh.contains("URL=\"https://example.org/base-1.0.tar.xz\""));
        assert!(sh.contains("HERE=\"$(cd \"$(dirname \"${BASH_SOURCE[0]}\")\" && pwd)\""));
    }

    #[test]
    fn package_script_has_history_download_and_delegates_root() {
        let sh = render_package_shell(&plan(), &plan().packages[0]);
        // build-history skip
        assert!(sh.contains("grep -qxF \"$NAME ok\" \"$HISTORY_FILE\""));
        assert!(sh.contains("already built (history) — skipping"));
        // download + md5 verify with one retry
        assert!(sh.contains("md5sum \"$FILE\" | awk '{print $1}'"));
        assert!(sh.contains("md5 mismatch — retrying once"));
        assert!(sh.contains("md5 still wrong"));
        // extract
        assert!(sh.contains("tar -xf \"$SOURCES_DIR/$FILE\" -C \"$BUILD_DIR\""));
        // the extraction dir comes from the archive filename stem, not $NAME
        assert!(sh.contains("SRC_DIR=\"base-1.0\""));
        assert!(sh.contains("cd \"$BUILD_DIR/$SRC_DIR\""));
        assert!(sh.contains("rm -rf \"$BUILD_DIR/$SRC_DIR\""));
        // user steps inline (no prefix)
        assert!(sh.contains("# (build)\nmake &&\nmake check"));
        // root steps delegated to a companion root script (invoked via $SUDO)
        assert!(sh.contains("# (root) — delegated to 01-base-r1.root.sh"));
        assert!(sh.contains("$SUDO bash \"$HERE/01-base-r1.root.sh\""));
        // manual (placeholder) step commented + reminder
        assert!(sh.contains("# (build) — manual step (placeholder)"));
        assert!(sh.contains("# usermod -a -G lpadmin <username>"));
        assert!(sh.contains("substitute the placeholder above and run it manually"));
        // record success
        assert!(sh.contains("echo \"$NAME ok\" >> \"$HISTORY_FILE\""));
    }

    #[test]
    fn source_dir_falls_back_to_name_without_a_filename() {
        let sh = render_package_shell(&plan(), &plan().packages[1]); // "top": no download
        assert!(sh.contains("SRC_DIR=\"$NAME\""));
        assert!(sh.contains("cd \"$BUILD_DIR/$SRC_DIR\""));
    }

    #[test]
    fn archive_stem_strips_known_extensions() {
        assert_eq!(archive_stem("Archive-Zip-1.68.tar.gz"), "Archive-Zip-1.68");
        assert_eq!(archive_stem("pyyaml-6.0.4.tar.gz"), "pyyaml-6.0.4");
        assert_eq!(
            archive_stem("xorg-server-21.1.26.tar.xz"),
            "xorg-server-21.1.26"
        );
        assert_eq!(archive_stem("foo-1.0.tar.bz2"), "foo-1.0");
        assert_eq!(archive_stem("foo-1.0.tgz"), "foo-1.0");
        assert_eq!(archive_stem("foo-1.0.zip"), "foo-1.0");
        assert_eq!(archive_stem("foo-1.0.tar"), "foo-1.0");
        // Unknown extensions are kept verbatim.
        assert_eq!(archive_stem("foo-1.0.rock"), "foo-1.0.rock");
    }

    #[test]
    fn root_steps_go_to_companion_root_script() {
        let p = BuildPlan {
            target: "lo".into(),
            revision: "systemd".into(),
            levels: vec![Level::Required],
            packages: vec![PackageBuild {
                name: "lo".into(),
                version: Some("1.0".into()),
                steps: vec![
                    BuildStep {
                        revision: None,
                        role: Role::Root,
                        kind: StepKind::Build,
                        command: "make distro-pack-install".into(),
                        manual: false,
                    },
                    BuildStep {
                        revision: None,
                        role: Role::Root,
                        kind: StepKind::Build,
                        command: "if [ -d /opt/lo ]; then\n  ln -svf /opt/lo/lib /usr/lib\nfi"
                            .into(),
                        manual: false,
                    },
                ],
                manual: false,
                download: None,
                extra_downloads: Vec::new(),
                deps: Vec::new(),
            }],
            assumed_present: Vec::new(),
            sources_dir: "/sources".into(),
            build_dir: "/build".into(),
            checksums_enabled: true,
            history_check_enabled: true,
            overcommit_pct: 20,
            history_file: "/var/lib/blfs-build-history".into(),
        };
        let sh = render_package_shell(&p, &p.packages[0]);
        // the main script delegates the whole root run to a companion script
        assert!(sh.contains("$SUDO bash \"$HERE/01-lo-r1.root.sh\""));
        // and it does not embed the root commands or a heredoc itself
        assert!(!sh.contains("BLFS_ROOT"));
        assert!(!sh.contains("make distro-pack-install"));

        let scripts = render_package_root_scripts(&p, &p.packages[0]);
        assert_eq!(scripts.len(), 1);
        let (name, root) = &scripts[0];
        assert_eq!(name, "01-lo-r1.root.sh");
        // multi-line root block carried over verbatim, no $SUDO, no heredoc
        assert!(root.starts_with("#!/bin/bash\n"));
        assert!(root.contains("set -euo pipefail"));
        assert!(root.contains("make distro-pack-install"));
        assert!(root.contains("if [ -d /opt/lo ]; then\n  ln -svf /opt/lo/lib /usr/lib\nfi"));
        assert!(!root.contains("SUDO"));
        assert!(!root.contains("BLFS_ROOT"));

        // both scripts are valid bash
        for script in [sh, root.clone()] {
            let out = std::process::Command::new("bash")
                .args(["-n", "-c", &script])
                .output()
                .expect("bash -n runs");
            assert!(
                out.status.success(),
                "syntax failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[test]
    fn interleaved_user_and_root_steps_keep_order() {
        let p = BuildPlan {
            target: "x".into(),
            revision: "systemd".into(),
            levels: vec![Level::Required],
            packages: vec![PackageBuild {
                name: "x".into(),
                version: Some("1.0".into()),
                steps: vec![
                    BuildStep {
                        revision: None,
                        role: Role::User,
                        kind: StepKind::Build,
                        command: "make".into(),
                        manual: false,
                    },
                    BuildStep {
                        revision: None,
                        role: Role::Root,
                        kind: StepKind::Build,
                        command: "make install".into(),
                        manual: false,
                    },
                    BuildStep {
                        revision: None,
                        role: Role::User,
                        kind: StepKind::Build,
                        command: "make doc".into(),
                        manual: false,
                    },
                    BuildStep {
                        revision: None,
                        role: Role::Root,
                        kind: StepKind::Build,
                        command: "make install/doc".into(),
                        manual: false,
                    },
                ],
                manual: false,
                download: None,
                extra_downloads: Vec::new(),
                deps: Vec::new(),
            }],
            assumed_present: Vec::new(),
            sources_dir: "/sources".into(),
            build_dir: "/build".into(),
            checksums_enabled: true,
            history_check_enabled: true,
            overcommit_pct: 20,
            history_file: "/var/lib/blfs-build-history".into(),
        };
        let sh = render_package_shell(&p, &p.packages[0]);
        // two separate root runs -> two root scripts, invoked in order,
        // interleaved with the inline user steps.
        let r1 = sh
            .find("$SUDO bash \"$HERE/01-x-r1.root.sh\"")
            .expect("r1 invoked");
        let r2 = sh
            .find("$SUDO bash \"$HERE/01-x-r2.root.sh\"")
            .expect("r2 invoked");
        let user_doc = sh.find("make doc").expect("user step inline");
        assert!(
            r1 < user_doc && user_doc < r2,
            "user step between the two root runs"
        );

        let scripts = render_package_root_scripts(&p, &p.packages[0]);
        assert_eq!(
            scripts.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
            vec!["01-x-r1.root.sh", "01-x-r2.root.sh"]
        );
        assert!(scripts[0].1.contains("make install"));
        assert!(scripts[1].1.contains("make install/doc"));
    }

    #[test]
    fn main_script_copies_referenced_source_files() {
        let p = BuildPlan {
            target: "p".into(),
            revision: "systemd".into(),
            levels: vec![Level::Required],
            packages: vec![PackageBuild {
                name: "p".into(),
                version: Some("1.0".into()),
                steps: vec![
                    BuildStep {
                        revision: None,
                        role: Role::User,
                        kind: StepKind::Pre,
                        command: "patch -Np1 < ../p-1.0-fix-1.patch".into(),
                        manual: false,
                    },
                    BuildStep {
                        revision: None,
                        role: Role::User,
                        kind: StepKind::Doc,
                        command: "tar xf ../../p-doc-1.0.tar.xz -C ..".into(),
                        manual: false,
                    },
                ],
                manual: false,
                download: Some(Download {
                    url: Some("https://example.org/p-1.0.tar.xz".into()),
                    md5sum: Some("bbae291f5e85ca0e4ab07a539b8e8af6".into()),
                    filename: Some("p-1.0.tar.xz".into()),
                    size: None,
                }),
                extra_downloads: Vec::new(),
                deps: Vec::new(),
            }],
            assumed_present: Vec::new(),
            sources_dir: "/sources".into(),
            build_dir: "/build".into(),
            checksums_enabled: true,
            history_check_enabled: true,
            overcommit_pct: 20,
            history_file: "/var/lib/blfs-build-history".into(),
        };
        let sh = render_package_shell(&p, &p.packages[0]);
        // both ../ and ../../ referenced files are copied from sources to build
        assert!(sh.contains("for f in p-1.0-fix-1.patch p-doc-1.0.tar.xz;"));
        assert!(sh.contains("[ -f \"$SOURCES_DIR/$f\" ] || continue"));
        assert!(sh.contains("cp -p \"$SOURCES_DIR/$f\" \"$BUILD_DIR/$f\" 2>/dev/null || true"));
        // and it stays valid bash
        let out = std::process::Command::new("bash")
            .args(["-n", "-c", &sh])
            .output()
            .expect("bash -n runs");
        assert!(
            out.status.success(),
            "syntax failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn manual_package_script_is_a_noop_warning() {
        let sh = render_package_shell(&plan(), &plan().packages[2]);
        assert!(sh.contains("no installation steps for revision 'systemd' — build it manually"));
        assert!(sh.contains("exit 0"));
        assert!(!sh.contains("tar -xf"));
        assert!(render_package_root_scripts(&plan(), &plan().packages[2]).is_empty());
    }

    #[test]
    fn package_scripts_are_valid_syntax() {
        let p = plan();
        for pkg in &p.packages {
            let sh = render_package_shell(&p, pkg);
            check_bash(&sh, &format!("main {}", pkg.name));
            for (_, root) in render_package_root_scripts(&p, pkg) {
                check_bash(&root, &format!("root {}", pkg.name));
            }
        }
    }

    fn check_bash(script: &str, what: &str) {
        let out = std::process::Command::new("bash")
            .args(["-n", "-c", script])
            .output()
            .expect("bash -n runs");
        assert!(
            out.status.success(),
            "syntax check failed for {what}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn manifest_lists_packages_in_order() {
        let m = render_manifest(&plan());
        assert!(m.lines().next().is_some_and(|l| l.starts_with('#')));
        assert!(m.contains("base||01-base.sh|0\n"));
        assert!(m.contains("top|base|02-top.sh|0\n"));
        assert!(m.contains("manualpkg||03-manualpkg.sh|1\n"));
    }

    #[test]
    fn json_contains_plan_data() {
        let json = render_json(&plan());
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["target"], "top");
        assert_eq!(value["revision"], "systemd");
        assert_eq!(value["sources_dir"], "/sources");
        assert_eq!(value["overcommit_pct"], 20);
        assert_eq!(value["packages"][0]["name"], "base");
        assert_eq!(value["packages"][1]["deps"][0], "base");
        assert_eq!(value["packages"][2]["manual"], true);
    }
}
