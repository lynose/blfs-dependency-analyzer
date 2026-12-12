use std::collections::BTreeSet;

use regex::Regex;

use crate::build::{BuildPlan, PackageBuild};
use crate::models::{BuildStep, Role, StepKind};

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

/// Plumbing for scripts that contain test steps (`remap="test"`): test output
/// is redirected to a separate per-package log file (`<pkg>-tests.log`; default
/// dir `/log`, overridable via `TESTS_LOG_DIR` or a full `TESTS_LOG` path),
/// and a failing test does not stop the build.
fn push_tests_log_vars(o: &mut String, tests_log: &str) {
    o.push_str("# Test steps are optional (gen --tests): their output goes to a\n");
    o.push_str("# separate log file and a failing test does not stop the build.\n");
    o.push_str("TESTS_LOG_DIR=\"${TESTS_LOG_DIR:-/log}\"\n");
    o.push_str(&format!("TESTS_LOG=\"${{TESTS_LOG:-{tests_log}}}\"\n"));
    o.push_str("mkdir -p \"$(dirname \"$TESTS_LOG\")\" 2>/dev/null || true\n");
}

/// Append one non-manual step. Test steps are optional: they run in a
/// subshell whose output is redirected to `$TESTS_LOG`, and a failing test
/// does not stop the build (the package still records success). All other
/// steps run verbatim.
fn push_step(o: &mut String, step: &BuildStep) {
    if step.kind == StepKind::Test {
        // A subshell (not a brace group): `exit` inside a test command must
        // not terminate the whole script.
        o.push_str("(\n");
        for line in step.command.lines() {
            o.push_str(normalize_heredoc_chain(line));
            o.push('\n');
        }
        o.push_str(") >>\"$TESTS_LOG\" 2>&1 || echo \"!! tests failed (exit $?) — see $TESTS_LOG\" >&2\n\n");
    } else {
        for line in step.command.lines() {
            o.push_str(normalize_heredoc_chain(line));
            o.push('\n');
        }
        o.push('\n');
    }
}

/// The book chains heredoc writes with a trailing `&&` on the heredoc start
/// line (`cat > /etc/nsswitch.conf << "EOF" &&`, see elogind.xml). When such
/// a block is the last command of a script the `&&` dangles and bash reports
/// "syntax error: unexpected end of file". Under `set -euo pipefail` the
/// chaining is redundant anyway — a failing command aborts the script either
/// way — so drop a trailing `&&` from heredoc start lines. Other lines are
/// untouched (a mid-step `./configure … &&` continuation must stay).
fn normalize_heredoc_chain(line: &str) -> &str {
    let trimmed = line.trim_end();
    if trimmed.ends_with("&&") && trimmed.contains("<<") {
        trimmed
            .strip_suffix("&&")
            .map(str::trim_end)
            .unwrap_or(trimmed)
    } else {
        line
    }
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

/// The chroot/sandbox guard for generated scripts: `systemctl start|stop`
/// cannot work in a chroot (no systemd is running as PID 1), while
/// `systemctl enable` works offline. With `BLFS_SANDBOX=1`, a shell function
/// maps `start|restart` → `enable` and `stop` → `disable`; everything else
/// passes through to the real `systemctl`.
fn push_sandbox_guard(o: &mut String) {
    o.push_str("# Sandbox mode (BLFS_SANDBOX=1): systemctl start/stop need a running\n");
    o.push_str("# systemd, which a chroot does not have — map them to enable/disable.\n");
    o.push_str("if [ \"${BLFS_SANDBOX:-0}\" = \"1\" ]; then\n");
    o.push_str("    systemctl() {\n");
    o.push_str("        case \"${1:-}\" in\n");
    o.push_str("            start|restart) shift; command systemctl enable \"$@\" >/dev/null 2>&1 || true ;;\n");
    o.push_str(
        "            stop) shift; command systemctl disable \"$@\" >/dev/null 2>&1 || true ;;\n",
    );
    o.push_str("            *) command systemctl \"$@\" ;;\n");
    o.push_str("        esac\n");
    o.push_str("    }\n");
    o.push_str("fi\n");
}

/// User and group management is idempotent: the book's scripts create daemon
/// users and groups that may already exist (a re-run, or the base system
/// created them). `useradd`/`groupadd` exit non-zero when the account already
/// exists — under `set -euo pipefail` that would abort the build — so the
/// wrappers fall through with success when the account is there. The account
/// name is the last argument (`useradd [options] login`,
/// `groupadd [options] name`). Genuine errors still propagate: the wrapper
/// only short-circuits when `id`/`getent` confirm the account exists.
fn push_user_group_guard(o: &mut String) {
    o.push_str("# User/group management is idempotent: fall through when the\n");
    o.push_str("# account already exists (re-run, or the base system created it).\n");
    o.push_str("useradd() {\n");
    o.push_str("    if id \"${@: -1}\" >/dev/null 2>&1; then\n");
    o.push_str("        return 0\n");
    o.push_str("    fi\n");
    o.push_str("    command useradd \"$@\"\n");
    o.push_str("}\n");
    o.push_str("groupadd() {\n");
    o.push_str("    if getent group \"${@: -1}\" >/dev/null 2>&1; then\n");
    o.push_str("        return 0\n");
    o.push_str("    fi\n");
    o.push_str("    command groupadd \"$@\"\n");
    o.push_str("}\n");
}

/// On a non-zero exit the script identifies itself in the log: which script
/// failed and with what exit status. Without this the per-package log just
/// ends at the failing command — and a package consists of several scripts
/// (the main script plus root companions), so it is not obvious which one
/// caused the failure. The main script's trap additionally records the
/// failure in the build history (when history is enabled); the root scripts
/// only emit the marker (sudo strips the environment, and the main script's
/// trap records the history line when a root script fails under `set -e`).
fn push_failure_trap(o: &mut String, record_history: bool) {
    let marker = "echo \"!! ${BASH_SOURCE[0]##*/}: failed (exit $st)\" >&2; ";
    if record_history {
        o.push_str(&format!(
            "trap '{{ st=$?; if [ \"$st\" -ne 0 ]; then {marker}fi; if [ \"$SKIP_HISTORY\" = \"0\" ] && [ \"$st\" -ne 0 ]; then echo \"$NAME failed (exit $st)\" >> \"$HISTORY_FILE\" 2>/dev/null || true; fi; }}' EXIT\n"
        ));
    } else {
        o.push_str(&format!(
            "trap '{{ st=$?; if [ \"$st\" -ne 0 ]; then {marker}fi; }}' EXIT\n"
        ));
    }
}

/// Emit the extract block for the main archive: `.zip` files are extracted
/// with `unzip`, everything else with `tar`. The top-level directory is
/// detected from the archive listing itself (the archive root need not be
/// `{name}-{version}` — e.g. icu4c extracts to `icu`), falling back to
/// `$SRC_DIR`.
fn push_extract_block(o: &mut String, filename: Option<&str>) {
    let is_zip = filename
        .map(|f| f.to_ascii_lowercase().ends_with(".zip"))
        .unwrap_or(false);
    o.push_str("# --- extract ---\n");
    o.push_str("if [ -n \"$URL\" ]; then\n");
    o.push_str("    mkdir -p \"$BUILD_DIR\"\n");
    o.push_str("    # Where does this archive extract to? The archive listing is the\n");
    o.push_str("    # ground truth: the first path component that is not \".\" is the\n");
    o.push_str("    # directory the extractor creates — it may differ from the file\n");
    o.push_str("    # stem (e.g. icu4c extracts to `icu`). Fall back to $SRC_DIR.\n");
    if is_zip {
        o.push_str("    command -v unzip >/dev/null 2>&1 || { echo \"!! unzip is required for $FILE\" >&2; exit 1; }\n");
        o.push_str("    TOP=\"$(unzip -Z1 \"$SOURCES_DIR/$FILE\" 2>/dev/null | sed 's|^\\./||' | grep -m1 -v -e '^$' -e '^\\.$' | cut -d/ -f1 || true)\"\n");
    } else {
        o.push_str("    TOP=\"$(tar -tf \"$SOURCES_DIR/$FILE\" 2>/dev/null | sed 's|^\\./||' | grep -m1 -v -e '^$' -e '^\\.$' | cut -d/ -f1 || true)\"\n");
    }
    o.push_str("    case \"$TOP\" in\n");
    o.push_str("        \"\"|.|..|/*) TOP=\"$SRC_DIR\" ;;\n");
    o.push_str("    esac\n");
    o.push_str("    rm -rf \"$BUILD_DIR/$TOP\"\n");
    if is_zip {
        o.push_str("    unzip -q -o \"$SOURCES_DIR/$FILE\" -d \"$BUILD_DIR\"\n");
    } else {
        o.push_str("    tar -xf \"$SOURCES_DIR/$FILE\" -C \"$BUILD_DIR\"\n");
    }
    o.push_str("    cd \"$BUILD_DIR/$TOP\" 2>/dev/null || cd \"$BUILD_DIR\"\n");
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
    if pkg
        .steps
        .iter()
        .any(|s| s.kind == StepKind::Test && !s.manual)
    {
        push_tests_log_vars(&mut o, "$TESTS_LOG_DIR/$PKG-tests.log");
    }
    o.push_str("HERE=\"$(cd \"$(dirname \"${BASH_SOURCE[0]}\")\" && pwd)\"\n");
    push_sandbox_guard(&mut o);
    push_user_group_guard(&mut o);
    // Record failures in the build history too. The EXIT trap also fires on
    // success, so only non-zero exits are recorded (with their exit status).
    push_failure_trap(&mut o, true);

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
    push_extract_block(
        &mut o,
        pkg.download.as_ref().and_then(|d| d.filename.as_deref()),
    );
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
                        push_step(&mut o, step);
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
            // sudo strips the environment, so the root script carries its own guard.
            push_sandbox_guard(&mut r);
            push_user_group_guard(&mut r);
            // The root script identifies itself in the log when it fails; the
            // main script's trap then records the history line (set -e).
            push_failure_trap(&mut r, false);
            if steps.iter().any(|s| s.kind == StepKind::Test) {
                push_tests_log_vars(&mut r, &format!("$TESTS_LOG_DIR/{name}-tests.log"));
            }
            for step in steps {
                r.push_str(&format!("# (root {})\n", step.kind.as_str()));
                push_step(&mut r, step);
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
        // the extraction dir comes from the archive listing at runtime (the
        // file stem is only the fallback)
        assert!(sh.contains("SRC_DIR=\"base-1.0\""));
        assert!(sh.contains("TOP=\"$(tar -tf \"$SOURCES_DIR/$FILE\""));
        assert!(sh.contains("cd \"$BUILD_DIR/$TOP\" 2>/dev/null || cd \"$BUILD_DIR\""));
        assert!(sh.contains("rm -rf \"$BUILD_DIR/$TOP\""));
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
        // the runtime-detected top dir falls back to $SRC_DIR
        assert!(sh.contains("TOP=\"$(tar -tf"));
        assert!(sh.contains("cd \"$BUILD_DIR/$TOP\" 2>/dev/null || cd \"$BUILD_DIR\""));
    }

    #[test]
    fn sandbox_guard_and_failure_trap() {
        let sh = render_package_shell(&plan(), &plan().packages[0]);
        // sandbox mode maps systemctl start/stop to enable/disable
        assert!(sh.contains("BLFS_SANDBOX"));
        assert!(sh.contains("start|restart) shift; command systemctl enable"));
        assert!(sh.contains("stop) shift; command systemctl disable"));
        // failures are recorded in the build history via an EXIT trap that
        // only fires on a non-zero exit status
        assert!(sh.contains(
            "trap '{ st=$?; if [ \"$st\" -ne 0 ]; then echo \"!! ${BASH_SOURCE[0]##*/}: failed (exit $st)\" >&2; fi; if [ \"$SKIP_HISTORY\" = \"0\" ] && [ \"$st\" -ne 0 ]; then echo \"$NAME failed (exit $st)\""
        ));
        // main script + every root script are valid bash
        let mut scripts = vec![sh];
        scripts.extend(
            render_package_root_scripts(&plan(), &plan().packages[0])
                .into_iter()
                .map(|(_, root)| root),
        );
        for script in scripts {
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
    fn root_scripts_carry_the_sandbox_guard() {
        // sudo strips the environment, so root scripts carry their own guard.
        let scripts = render_package_root_scripts(&plan(), &plan().packages[0]);
        assert!(!scripts.is_empty());
        for (_, root) in scripts {
            assert!(root.contains("BLFS_SANDBOX"));
            assert!(root.contains("command systemctl enable"));
        }
    }

    #[test]
    fn user_and_group_scripts_carry_the_idempotency_guard() {
        // `useradd`/`groupadd` fail when the account already exists; the
        // generated wrappers make that a successful fall-through. They must be
        // in the main script AND the root scripts (sudo strips the env).
        let sh = render_package_shell(&plan(), &plan().packages[0]);
        assert!(sh.contains("useradd() {"));
        assert!(sh.contains("command useradd"));
        assert!(sh.contains("getent group"));
        assert!(sh.contains("command groupadd"));
        let scripts = render_package_root_scripts(&plan(), &plan().packages[0]);
        assert!(!scripts.is_empty());
        for (_, root) in scripts {
            assert!(root.contains("useradd() {"));
            assert!(root.contains("groupadd() {"));
        }
    }

    #[test]
    fn useradd_already_exists_falls_through_but_real_errors_abort() {
        // E2E with stubbed `id`/`getent`/`useradd`/`groupadd` on PATH:
        // * account exists -> the script succeeds, the real commands are never
        //   invoked (the wrapper short-circuits);
        // * account missing, creation succeeds -> they are invoked once;
        // * genuine creation error -> the script aborts (set -e still bites).
        let dir = std::env::temp_dir().join(format!("blfs-idem-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = dir.join("calls");
        let log_s = log.to_string_lossy().into_owned();

        // Each stub logs its invocation and exits with the code named by its
        // env var (default: 1 for the existence checks, 0 for creation).
        let write_stub = |name: &str, rc_var: &str, default_rc: &str| {
            let content = format!(
                "#!/bin/sh\necho \"{name} $*\" >> \"{log_s}\"\nexit \"${{{rc_var}:-{default_rc}}}\"\n"
            );
            let path = bin.join(name);
            std::fs::write(&path, content).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        };
        write_stub("id", "STUB_ID_RC", "1");
        write_stub("getent", "STUB_GETENT_RC", "1");
        write_stub("useradd", "STUB_USERADD_RC", "0");
        write_stub("groupadd", "STUB_GROUPADD_RC", "0");

        let mut p = plan();
        p.packages = vec![PackageBuild {
            name: "daemon".into(),
            version: Some("1.0".into()),
            steps: vec![
                BuildStep {
                    revision: None,
                    role: Role::Root,
                    kind: StepKind::Build,
                    command: "groupadd -fg 27 testgrp".into(),
                    manual: false,
                },
                BuildStep {
                    revision: None,
                    role: Role::Root,
                    kind: StepKind::Build,
                    command: "useradd -c \"Test Daemon\" -u 27 -g testgrp -s /bin/false testusr"
                        .into(),
                    manual: false,
                },
            ],
            manual: false,
            download: None,
            extra_downloads: Vec::new(),
            deps: Vec::new(),
        }];
        let roots = render_package_root_scripts(&p, &p.packages[0]);
        assert_eq!(roots.len(), 1, "both root steps go into one script");
        let root_script = roots[0].1.clone();

        let path_with_stubs = format!(
            "{}:{}",
            bin.to_string_lossy(),
            std::env::var("PATH").unwrap_or_default()
        );
        let base_envs = [("PATH", path_with_stubs.as_str())];

        // 1. The account already exists: success, creation commands never run.
        let out = run_script(
            &root_script,
            &[base_envs, [("STUB_ID_RC", "0")], [("STUB_GETENT_RC", "0")]].concat(),
        );
        assert!(out.status.success(), "existing account must fall through");
        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(!calls.contains("useradd"), "{calls}");
        assert!(!calls.contains("groupadd"), "{calls}");

        // 2. The account is missing and creation succeeds: they run once each.
        let _ = std::fs::remove_file(&log);
        let out = run_script(&root_script, &base_envs);
        assert!(out.status.success(), "creation must succeed");
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            calls.matches("groupadd -fg 27 testgrp").count(),
            1,
            "{calls}"
        );
        assert_eq!(calls.matches("useradd -c").count(), 1, "{calls}");

        // 3. A genuine error still aborts the script.
        let _ = std::fs::remove_file(&log);
        let out = run_script(
            &root_script,
            &base_envs
                .into_iter()
                .chain([("STUB_USERADD_RC", "1")])
                .collect::<Vec<_>>(),
        );
        assert!(!out.status.success(), "a real useradd error must abort");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Run a rendered package script (written to a file, as the runner does)
    /// with the given env overrides and return its full output (stdout is
    /// discarded, stderr is captured — the failure marker goes there).
    fn run_script(script: &str, envs: &[(&str, &str)]) -> std::process::Output {
        // Unique per test thread: tests run concurrently in one process.
        let path = std::env::temp_dir().join(format!(
            "blfs-script-{}-{:?}.sh",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::write(&path, script).expect("write script");
        let mut cmd = std::process::Command::new("bash");
        cmd.arg(&path);
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let out = cmd
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .output()
            .expect("bash runs");
        let _ = std::fs::remove_file(&path);
        if !out.status.success() {
            eprintln!("script stderr: {}", String::from_utf8_lossy(&out.stderr));
        }
        out
    }

    #[test]
    fn generated_scripts_record_history_on_success_and_failure() {
        // Issue: successful builds polluted the history with "failed" lines and
        // failing builds gave no information. The EXIT trap must record a
        // failure only on a non-zero exit status.
        let dir = std::env::temp_dir().join(format!("blfs-history-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sources = dir.join("sources");
        std::fs::create_dir_all(sources.join("goodpkg-1.0")).unwrap();
        std::fs::create_dir_all(sources.join("badpkg-1.0")).unwrap();
        let history = dir.join("history");

        let probe = |name: &str, command: &str| PackageBuild {
            name: name.into(),
            version: Some("1.0".into()),
            steps: vec![BuildStep {
                revision: None,
                role: Role::User,
                kind: StepKind::Build,
                command: command.into(),
                manual: false,
            }],
            manual: false,
            download: None,
            extra_downloads: Vec::new(),
            deps: Vec::new(),
        };
        let mut p = plan();
        p.packages = vec![probe("goodpkg", "true"), probe("badpkg", "false")];

        let sources_s = sources.to_string_lossy().into_owned();
        let build_s = dir.join("build").to_string_lossy().into_owned();
        let history_s = history.to_string_lossy().into_owned();
        let envs = [
            ("SOURCES_DIR", sources_s.as_str()),
            ("BUILD_DIR", build_s.as_str()),
            ("HISTORY_FILE", history_s.as_str()),
            ("SKIP_HISTORY", "0"),
        ];
        let out = run_script(&render_package_shell(&p, &p.packages[0]), &envs);
        assert!(out.status.success(), "goodpkg script failed");
        assert!(
            !run_script(&render_package_shell(&p, &p.packages[1]), &envs)
                .status
                .success()
        );

        let hist = std::fs::read_to_string(&history).unwrap();
        assert!(hist.contains("goodpkg-1.0 ok"), "{hist}");
        // A successful build must NOT record a failure ...
        assert!(!hist.contains("goodpkg-1.0 failed"), "{hist}");
        // ... while a failing one does, with its exit status.
        assert!(hist.contains("badpkg-1.0 failed"), "{hist}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_script_names_itself_in_the_log() {
        // Issue: when a script fails, the per-package log did not say WHICH
        // script caused the failure (a package consists of a main script plus
        // root companions, and the log just ended at the failing command).
        // Every generated script now emits `!! <script>: failed (exit N)` on
        // stderr via its EXIT trap — the runner appends stderr to the log.
        let dir = std::env::temp_dir().join(format!("blfs-failmarker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sources = dir.join("sources");
        std::fs::create_dir_all(sources.join("goodpkg-1.0")).unwrap();
        std::fs::create_dir_all(sources.join("badpkg-1.0")).unwrap();

        let probe = |name: &str, command: &str| PackageBuild {
            name: name.into(),
            version: Some("1.0".into()),
            steps: vec![BuildStep {
                revision: None,
                role: Role::User,
                kind: StepKind::Build,
                command: command.into(),
                manual: false,
            }],
            manual: false,
            download: None,
            extra_downloads: Vec::new(),
            deps: Vec::new(),
        };
        let mut p = plan();
        p.packages = vec![probe("goodpkg", "true"), probe("badpkg", "false")];

        let sources_s = sources.to_string_lossy().into_owned();
        let build_s = dir.join("build").to_string_lossy().into_owned();
        let history_s = dir.join("history").to_string_lossy().into_owned();
        let envs = [
            ("SOURCES_DIR", sources_s.as_str()),
            ("BUILD_DIR", build_s.as_str()),
            ("HISTORY_FILE", history_s.as_str()),
            ("SKIP_HISTORY", "1"),
        ];

        // Success: no failure marker anywhere.
        let out = run_script(&render_package_shell(&p, &p.packages[0]), &envs);
        assert!(out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains("failed (exit"), "{stderr}");

        // Failure: the marker names the script file and its exit status.
        // (SKIP_HISTORY=1 must not suppress it — the marker is about the log.)
        let out = run_script(&render_package_shell(&p, &p.packages[1]), &envs);
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(": failed (exit ") && stderr.contains("blfs-script-"),
            "failure marker missing: {stderr}"
        );

        // The root companion script carries the same marker trap (without the
        // history write — sudo strips the environment, the main script records).
        p.packages[0].steps.push(BuildStep {
            revision: None,
            role: Role::Root,
            kind: StepKind::Build,
            command: "false".into(),
            manual: false,
        });
        let roots = render_package_root_scripts(&p, &p.packages[0]);
        assert!(!roots.is_empty());
        for (_, root) in roots {
            assert!(root.contains("!! ${BASH_SOURCE[0]##*/}: failed (exit $st)"));
            // ... and must NOT write to the history file.
            assert!(!root.contains("HISTORY_FILE"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_steps_are_wrapped_nonfatal_with_a_separate_log() {
        let mut p = plan();
        p.packages[0].steps.push(BuildStep {
            revision: None,
            role: Role::User,
            kind: StepKind::Test,
            command: "make check".into(),
            manual: false,
        });
        p.packages[0].steps.push(BuildStep {
            revision: None,
            role: Role::Root,
            kind: StepKind::Test,
            command: "make -C tests test".into(),
            manual: false,
        });
        let sh = render_package_shell(&p, &p.packages[0]);
        // TESTS_LOG plumbing: separate per-package log file, dir overridable.
        assert!(sh.contains("TESTS_LOG_DIR=\"${TESTS_LOG_DIR:-/log}\""));
        assert!(sh.contains("TESTS_LOG=\"${TESTS_LOG:-$TESTS_LOG_DIR/$PKG-tests.log}\""));
        // The user test step is wrapped: output to $TESTS_LOG, failure non-fatal.
        assert!(sh.contains(
            "(\nmake check\n) >>\"$TESTS_LOG\" 2>&1 || echo \"!! tests failed (exit $?) — see $TESTS_LOG\" >&2"
        ));
        // Non-test steps are NOT wrapped.
        assert!(sh.contains("# (build)\nmake &&\nmake check\n"));
        // The root test step is delegated, and the root script carries its own
        // plumbing + wrapping (sudo strips the environment).
        let scripts = render_package_root_scripts(&p, &p.packages[0]);
        assert!(scripts.iter().any(|(_, root)| {
            root.contains("TESTS_LOG=\"${TESTS_LOG:-$TESTS_LOG_DIR/base-tests.log}\"")
                && root.contains("(\nmake -C tests test\n) >>\"$TESTS_LOG\" 2>&1 || echo")
        }));
        // A package without test steps has no TESTS_LOG plumbing at all.
        let sh2 = render_package_shell(&p, &p.packages[1]); // "top": build step only
        assert!(!sh2.contains("TESTS_LOG"));
    }

    #[test]
    fn failing_test_steps_do_not_stop_the_build_and_log_separately() {
        // Test steps (`remap="test"`, gen --tests) are optional: a failing test
        // must not fail the package, and its output goes to a separate log file.
        let dir = std::env::temp_dir().join(format!("blfs-teststeps-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sources = dir.join("sources");
        std::fs::create_dir_all(sources.join("tpkg-1.0")).unwrap();
        let logs = dir.join("logs");
        let history = dir.join("history");
        let marker = dir.join("continued");

        let mut p = plan();
        p.packages[0] = PackageBuild {
            name: "tpkg".into(),
            version: Some("1.0".into()),
            steps: vec![
                BuildStep {
                    revision: None,
                    role: Role::User,
                    kind: StepKind::Build,
                    command: "echo building".into(),
                    manual: false,
                },
                BuildStep {
                    revision: None,
                    role: Role::User,
                    kind: StepKind::Test,
                    command: "echo test-output\nexit 3".into(),
                    manual: false,
                },
                BuildStep {
                    revision: None,
                    role: Role::User,
                    kind: StepKind::Build,
                    command: format!("echo continued > '{}'", marker.display()),
                    manual: false,
                },
            ],
            manual: false,
            download: None,
            extra_downloads: Vec::new(),
            deps: Vec::new(),
        };

        let sources_s = sources.to_string_lossy().into_owned();
        let build_s = dir.join("build").to_string_lossy().into_owned();
        let history_s = history.to_string_lossy().into_owned();
        let logs_s = logs.to_string_lossy().into_owned();
        let envs = [
            ("SOURCES_DIR", sources_s.as_str()),
            ("BUILD_DIR", build_s.as_str()),
            ("HISTORY_FILE", history_s.as_str()),
            ("SKIP_HISTORY", "0"),
            ("TESTS_LOG_DIR", logs_s.as_str()),
        ];
        let out = run_script(&render_package_shell(&p, &p.packages[0]), &envs);
        assert!(
            out.status.success(),
            "a failing test step must not fail the package"
        );

        // The package is recorded as successful ...
        let hist = std::fs::read_to_string(&history).unwrap();
        assert!(hist.contains("tpkg-1.0 ok"), "{hist}");
        assert!(!hist.contains("tpkg-1.0 failed"), "{hist}");
        // ... the test output went to the separate test log ...
        let tlog = std::fs::read_to_string(logs.join("tpkg-tests.log")).unwrap();
        assert!(tlog.contains("test-output"), "{tlog}");
        // ... and the build continued after the failing test.
        assert!(marker.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn top_detection_handles_plain_and_dotslash_archives() {
        // The generated detection pipeline must find the archive's top-level
        // directory even when the tarball prefixes entries with `./` (the
        // common autotools `make dist` style), where a naive
        // `head -1 | cut -d/ -f1` yields `.` and falls back to the (possibly
        // wrong) file stem — the icu4c case.
        let dir = std::env::temp_dir().join(format!("blfs-topdetect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/icu/source")).unwrap();
        std::fs::write(dir.join("src/icu/README"), "hi").unwrap();
        let plain = dir.join("plain.tar");
        let dot = dir.join("dot.tar");
        let src = dir.join("src");
        let tar = |out: &std::path::Path, member: &str| {
            let status = std::process::Command::new("tar")
                .args([
                    "-C",
                    src.to_str().unwrap(),
                    "-cf",
                    out.to_str().unwrap(),
                    member,
                ])
                .status()
                .expect("tar runs");
            assert!(status.success());
        };
        tar(&plain, "icu");
        tar(&dot, ".");

        let detect = |archive: &std::path::Path| -> String {
            // The exact pipeline the generated scripts use.
            let script = format!(
                "tar -tf {} 2>/dev/null | sed 's|^\\./||' | grep -m1 -v -e '^$' -e '^\\.$' | cut -d/ -f1 || true",
                archive.display()
            );
            let out = std::process::Command::new("bash")
                .arg("-c")
                .arg(&script)
                .output()
                .expect("bash runs");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        assert_eq!(detect(&plain), "icu");
        assert_eq!(detect(&dot), "icu");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_download_gets_an_unzip_extract_block() {
        // `.zip` archives (e.g. docbook-xml-4.5.zip) must be extracted with
        // `unzip`, tarballs with `tar`.
        let mut p = plan();
        p.packages[0].download = Some(Download {
            url: Some("https://example.org/docbook-xml-4.5.zip".into()),
            md5sum: None,
            filename: Some("docbook-xml-4.5.zip".into()),
            size: None,
        });
        let sh = render_package_shell(&p, &p.packages[0]);
        assert!(sh.contains("unzip -Z1"), "{sh}");
        assert!(sh.contains("unzip -q -o"), "{sh}");
        assert!(!sh.contains("tar -tf"), "{sh}");

        let mut p = plan();
        p.packages[0].download = Some(Download {
            url: Some("https://example.org/base-1.0.tar.xz".into()),
            md5sum: None,
            filename: Some("base-1.0.tar.xz".into()),
            size: None,
        });
        let sh = render_package_shell(&p, &p.packages[0]);
        assert!(sh.contains("tar -tf"), "{sh}");
        assert!(sh.contains("tar -xf"), "{sh}");
        assert!(!sh.contains("unzip"), "{sh}");
    }

    #[test]
    fn zip_extraction_end_to_end() {
        // A real `.zip` archive in the sources dir is extracted into the
        // build dir and the script's CWD lands in its top-level directory.
        let zip_available = std::process::Command::new("zip")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !zip_available {
            eprintln!("skipping zip e2e: `zip` not available");
            return;
        }
        let dir = std::env::temp_dir().join(format!("blfs-zipe2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/docbook-xml-4.5")).unwrap();
        std::fs::write(dir.join("src/docbook-xml-4.5/README"), "hi").unwrap();
        let status = std::process::Command::new("zip")
            .args(["-q", "-r", "../docbook-xml-4.5.zip", "docbook-xml-4.5"])
            .current_dir(dir.join("src"))
            .status()
            .expect("zip runs");
        assert!(status.success());
        // The archive sits in the sources dir, as the download block expects.
        std::fs::create_dir_all(dir.join("sources")).unwrap();
        std::fs::rename(
            dir.join("docbook-xml-4.5.zip"),
            dir.join("sources").join("docbook-xml-4.5.zip"),
        )
        .unwrap();

        let mut p = plan();
        p.packages[0].name = "DocBook".into();
        p.packages[0].version = None;
        p.packages[0].steps = vec![BuildStep {
            revision: None,
            role: Role::User,
            kind: StepKind::Build,
            command: "pwd > extracted_pwd.txt".into(),
            manual: false,
        }];
        p.packages[0].manual = false;
        p.packages[0].download = Some(Download {
            url: Some("https://example.org/docbook-xml-4.5.zip".into()),
            md5sum: None,
            filename: Some("docbook-xml-4.5.zip".into()),
            size: None,
        });

        let sources_s = dir.join("sources").to_string_lossy().into_owned();
        let build_s = dir.join("build").to_string_lossy().into_owned();
        let history_s = dir.join("history").to_string_lossy().into_owned();
        let envs = [
            ("SOURCES_DIR", sources_s.as_str()),
            ("BUILD_DIR", build_s.as_str()),
            ("HISTORY_FILE", history_s.as_str()),
            ("SKIP_HISTORY", "0"),
        ];
        let out = run_script(&render_package_shell(&p, &p.packages[0]), &envs);
        assert!(out.status.success(), "zip package script failed");
        // Extracted into the build dir, and the step ran inside the top dir.
        assert!(dir.join("build/docbook-xml-4.5/README").is_file());
        assert!(
            dir.join("build/docbook-xml-4.5/extracted_pwd.txt")
                .is_file()
        );
        let _ = std::fs::remove_dir_all(&dir);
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

    #[test]
    fn heredoc_start_line_trailing_and_is_stripped() {
        // The book chains heredoc writes with a trailing `&&` on the heredoc
        // start line (`cat > /etc/nsswitch.conf << "EOF" &&`, see
        // elogind.xml). As the last command of a script that `&&` dangles —
        // bash reports "syntax error: unexpected end of file". The renderer
        // strips it; under `set -euo pipefail` the chaining is redundant.
        let mut p = plan();
        p.packages.push(PackageBuild {
            name: "heredocpkg".into(),
            version: Some("1.0".into()),
            steps: vec![
                // A mid-step `&&` continuation must stay untouched.
                BuildStep {
                    revision: None,
                    role: Role::User,
                    kind: StepKind::Build,
                    command: "./configure --prefix=/usr &&\nmake".into(),
                    manual: false,
                },
                // The book's elogind pattern: the heredoc start line ends
                // with `&&` and the block is the script's last command.
                BuildStep {
                    revision: None,
                    role: Role::Root,
                    kind: StepKind::Build,
                    command: "cat > /etc/nsswitch.conf << \"EOF\" &&\n# Begin /etc/nsswitch.conf\npasswd: files elogind\n# End /etc/nsswitch.conf\nEOF".into(),
                    manual: false,
                },
            ],
            manual: false,
            download: None,
            extra_downloads: Vec::new(),
            deps: Vec::new(),
        });
        let idx = p.packages.len() - 1;
        let sh = render_package_shell(&p, &p.packages[idx]);
        // The dangling `&&` is gone …
        assert!(!sh.contains("<< \"EOF\" &&"), "{sh}");
        // … the mid-step continuation is kept …
        assert!(sh.contains("./configure --prefix=/usr &&\nmake"), "{sh}");
        // … and everything is valid bash.
        check_bash(&sh, "heredoc main");
        let roots = render_package_root_scripts(&p, &p.packages[idx]);
        assert_eq!(roots.len(), 1);
        let (_, root) = &roots[0];
        assert!(!root.contains("<< \"EOF\" &&"), "{root}");
        check_bash(root, "heredoc root");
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
