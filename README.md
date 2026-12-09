# BLFS Dependency Analyzer

A Rust tool that parses the [Beyond Linux From Scratch](https://www.blfs.org) book
(DocBook XML, checked out as `blfs-git/`) and analyzes package dependencies.

Dependencies are extracted from each package section (`<sect1 id="...">`):
every `<xref>`/`<link>` inside a `<para role="required|recommended|optional">`
becomes a dependency edge with

- **level** — `required`, `recommended` or `optional` (the `role` attribute),
- **runtime** — `xref role="runtime"` means the package is only needed at
  runtime, not for the build itself,
- **revision** — dependencies scoped to a `<phrase revision="sysv|systemd">`
  variant,
- **version** — resolved from the book's `.ent` entity files
  (including nested entity references like `&libepoxy-minor;.10` → `1.5.10`).

## Book corner cases

- **sect2-level packages**: the Perl and Python module pages (and a few Xorg
  helpers like `libevdev`/`libinput`) document their package as
  `<sect2 id="...">` inside a chapter instead of a `<sect1>` — these are
  captured as packages too, with their dependencies and installation steps.
- **`<xi:include>`**: the Perl-module pages keep their installation
  instructions in a shared `xincludes/perl-standard-install.xml`; includes
  inside installation sections are followed (depth-limited), so those steps
  become part of the package script.
- **Markup-valued entities**: BLFS hides whole build commands in entities
  whose value is a `<screen>` block (e.g. `&build-wheel;` for the Python
  modules); they are expanded before parsing so the command becomes a step.
- **Perl-module downloads**: those pages define `my-download-http`/
  `my-md5sum` in their file-local DOCTYPE instead of the
  `{pkg}-download-http` naming convention; a file defining exactly one
  package gets its download info from them.
- **Self-referential placeholder entities** (`<!ENTITY x "&x;">`) never
  shadow the real values defined in the book's `.ent` files, and MD5 values
  that are not 32 hex digits are treated as absent (no fake verification).
- **`template/` scaffolding is skipped**: the book's template pages document
  placeholder dependencies (`BLFS_DEPENDENCY`, …) for contributors; like
  `archive/`, they are not part of the current book and are not parsed
  (the files themselves are left untouched).
- **Extraction directory**: the tarball root need not be `{name}-{version}`
  (icu4c extracts to `icu`, Perl modules to `Archive-Zip-1.68`, Python modules
  to a lower-cased `pyyaml-6.0.4`, upstream tarballs like `httpd-2.4.71` keep
  their own name). Generated scripts therefore detect the extraction directory
  **at runtime** from the archive listing itself (`tar -tf …` — the first path
  component that is not `./`), and `cd` into it, falling back to the directory
  derived from the download filename. Download filenames ending in `.zip` are
  extracted with `unzip` instead (the same runtime detection uses
  `unzip -Z1`).
- **Entity-prefix mismatch**: a few pages name their DOCTYPE entities with a
  different prefix than the section id (`libyaml` uses `yaml-*`, `Links` uses
  `links-*`, `java` uses `javabin-*`, `Mako` uses lower-case `mako-*`). The
  parser derives candidate prefixes from each file's own DOCTYPE entity names,
  so version/URL/MD5 lookups fall back to them (exact match first, then
  case-insensitive).
- **Family download entities**: some pages have no main download entity at all
  — they only list per-architecture binaries (`javabin-download-binary-x64`,
  `…-aarch64`) or omit the `-http` suffix entirely (`make-ca-download`). When
  a package's direct lookups come up empty, the parser falls back to a
  *family lookup*: among all entities of that file, values whose name starts
  with a known prefix and contains the `download`/`md5sum` marker must be a
  valid archive URL / 32-hex MD5; if all such candidates agree on one value it
  is used, otherwise (genuinely different per-architecture URLs, e.g. the
  `openjdk` source page) the lookup stays unresolved rather than guessing.
  "Docs"-entity values (`pam-docs-download`) are rejected because the segment
  between prefix and marker disqualifies them. XML comments are stripped before
  entity scanning, so commented-out (retired) entity declarations are inert.

- **Additional Downloads**: the book's "Additional Downloads" sections list
  extra archives (optional documentation, patch files) with inconsistent
  entity naming; their `<ulink url>` values are captured as `extra_downloads`
  and downloaded alongside the main source archive (MD5-verified when the
  book provides one).
- **Configuration Information**: `<sect3><title>Configuration Information</title>`
  sections hold real configuration commands in `<userinput>` screens; they are
  captured as `config`-kind steps (user steps inline, root steps in the root
  companion script). `<screen><literal>` examples are not steps and stay out.
- **Parameter entities** (`<!ENTITY % relnum "11.3">`) are resolved too —
  BLFS patch URLs reference `%relnum;` inside their values.
- **Build history**: the history file path is a `gen` parameter
  (`--history-file`, default `/var/lib/blfs-build-history`). The runner
  checks it **once at startup** and creates it (via `$SUDO`, owned by the
  current user) when the location is not user-writable; if that fails, the
  runner stops before building anything. Successes are recorded as `NAME ok`;
  a failing script records `NAME failed (exit N)` (EXIT trap — only on a
  non-zero exit status), so failures are visible in the history too. When a
  package fails, no new jobs are started; already-running jobs are allowed to
  finish, and the run then ends, reporting the failed package and its blocked
  dependents.
- **Blacklist**: `gen --blacklist <file>` skips packages listed in a plain text
  file (one name per line, blank lines and `#` comments ignored, names are
  matched case-insensitively). A blacklisted dependency counts as *present*, so
  its dependents are still generated and built; blacklisting the target itself is
  an error.
- **Step kinds**: `<screen remap="test">` marks test-only commands — they are
  optional and **off by default**; `gen --tests` includes them, each wrapped in
  a subshell whose output goes to a separate `<pkg>-tests.log` (directory:
  `$TESTS_LOG_DIR`, default `/log`; the runner's `--log-dir` lands there too)
  and a failing test never stops the build. `<screen remap="doc">` marks
  documentation-only commands; `gen --no-doc` drops every `doc`-kind step from
  the generated scripts.

## Getting started

The BLFS book itself is **not** part of this repository. It is tracked as a
git submodule at `blfs-git/`, pinned to a specific upstream commit
(branch `trunk` of <https://git.linuxfromscratch.org/blfs.git>).

```sh
# clone including the book:
git clone --recurse-submodules <this repository>

cd blfs-dependency-analyzer
cargo build --release

# … or, if you cloned without --recurse-submodules:
git submodule update --init
```

Update the book to the latest upstream `trunk` when desired:

```sh
git submodule update --remote --merge blfs-git
```

## Build

```sh
cargo build --release
# binary: target/release/blfs-dep
```

## Project layout

```
src/
├── lib.rs      # library root: models, entities, parser, graph, viz
├── models.rs   # Level, Dependency, Package, DepNode (data model + serde)
├── entities.rs # .ent / DOCTYPE entity loading, nested version resolution
├── parser.rs   # DocBook XML → packages + dependencies (quick-xml)
├── graph.rs    # DependencyGraph: lookups, trees, JSON output
├── viz.rs      # ASCII tree + Mermaid renderers
├── build.rs    # BuildPlan: dependency closure + installation steps
├── render.rs   # Shell + JSON build-script renderers
├── runner.rs   # parallel build orchestrator (reads plan.json, spawns scripts)
└── main.rs     # blfs-dep CLI (clap)
examples/peek.rs # dev helper: quickly dump one package's section
```

## Usage

All commands accept:

| Flag | Meaning | Default |
| --- | --- | --- |
| `--book <dir>` | Path to the BLFS book (DocBook XML) | `blfs-git` |
| `-o, --out <dir>` | Directory generated files are written to | `output` |
| `-l, --levels <list>` | Which dependency levels are active: any of `required`, `recommended`, `optional` (comma separated) | `required,recommended` |

### `blfs-dep parse`

Parse the whole book and write the complete dependency graph as JSON
(`output/graph.json`): all packages, their dependencies (name, level,
runtime, revision, version) and the list of unresolved targets.

```sh
blfs-dep parse
# parsed 1182 packages → output/graph.json
```

### `blfs-dep deps <package>`

Print the direct dependencies of one package (table on stdout) and write
`<package>.deps.json`.

```sh
blfs-dep deps xorg-server
# PACKAGE                      LEVEL        RUNTIME      REVISION
# libxcvt (0.1.3)              required     no           -
# xkeyboard-config (2.49)      required     yes          -
# dbus (1.16.4)                recommended  no           sysv
# systemd (262.2)              recommended  yes          systemd
```

### `blfs-dep tree <package>`

Render the full (transitive) dependency tree of one package as an ASCII
tree on stdout, plus machine-readable files:

- `<package>.tree.txt` — ASCII tree
- `<package>.tree.json` — nested JSON tree
- `<package>.mmd` — Mermaid flowchart of the package's subtree

Each package is expanded only once (first occurrence keeps its subtree);
later references are marked `(cycle)`, so shared dependencies and real
cycles can't cause infinite or exponential growth.

```sh
blfs-dep tree xorg-server
```

### `blfs-dep graph`

Write the Mermaid visualization of the **entire** book's dependency graph
to `output/graph.mmd` (arrow styles: `==>` required, `-->` recommended,
`-.->` optional). Use together with `parse` for the JSON data.

### `blfs-dep gen <package>`

Generate a **folder of per-package build scripts** for one package and its full
build-time dependency closure (target last), from the book's
`<sect2 role="installation">` sections. Each package gets its own self-contained
**main** script so they can be built **in parallel**; runs of `role="root"`
steps are split into companion **root** scripts (invoked via `$SUDO`) so no root
command needs a heredoc or `$SUDO` prefix. A separate `blfs-dep run <folder>`
subcommand builds the folder in parallel (see below).

| Flag | Meaning | Default |
| --- | --- | --- |
| `--revision <sysv\|systemd>` | Which `<screen revision="...">` variant to use; screens without a revision are always kept | `systemd` |
| `--single` | Only the target package, no dependency closure | off |
| `--sources-dir <dir>` | Directory source archives are downloaded to | `/sources` |
| `--build-dir <dir>` | Directory archives are extracted and built in | `/build` |
| `--no-checksums` | Skip MD5 verification of downloaded archives | off (checksums on) |
| `--no-history-check` | Don't skip packages already in the build history | off (check on) |
| `--history-file <path>` | Path of the build-history file the scripts record successes in | `/var/lib/blfs-build-history` |
| `--no-doc` | Drop documentation-only steps (`<screen remap="doc">`, e.g. `make man -C docs`) from the scripts | off |
| `--tests` | Include test steps (`<screen remap="test">`, e.g. `make check`); they are optional, output goes to a separate `<pkg>-tests.log` and failures don't stop the build | off (tests excluded) |
| `--blacklist <file>` | Text file of package names (one per line, `#` comments allowed) to skip; blacklisted dependencies count as present | off |
| `--overcommit <pct>` | Extra build jobs over the core count, in percent | `20` |

Behaviour details:

- **Levels**: a dependency enters the closure only if it is *active* under
  `-l/--levels` (default `required,recommended`) and not `runtime`.
- **Assumed present**: LFS base packages that are dependencies but not defined
  in the book (e.g. `binutils`, `gcc`, `libevdev`) are reported on stdout — they
  are not rebuilt. The orchestrator still schedules around them (they are not
  in the closure, so they don't block).
- **Root steps**: commands from `<screen role="root">` run under
  `SUDO="${SUDO:-}"` (empty when you're already root, as in a chroot).
- **Manual steps**: steps containing unresolved placeholders (`<replaceable>`
  text, unknown entities) are written as comments plus an `echo` reminder, since
  they can't be executed verbatim. A `<replaceable>` body that is itself a shell
  expression (e.g. `$(nproc)`) needs no substitution and runs as-is.

Written to `output/build-<package>-<revision>/`:

```
output/build-xorg-server-systemd/
├── manifest.txt             # pkg | deps | script | manual — one line per package
├── plan.json                # the full build plan as structured data
├── 01-libpng.sh             # one main script per package (build order)
├── 01-libpng-r1.root.sh     # companion root script (one per run of root steps)
├── 02-freetype2.sh
├── …
└── 247-xorg-server.sh
```

**Per-package main script** (`NN-<pkg>.sh`, mode `755`) does, in order:

1. **build-history** check — skips the package if `NAME ok` is already in the
   history file (unless `SKIP_HISTORY=1` / generated with `--no-history-check`);
2. **download** the source archive into `$SOURCES_DIR` + **MD5 verification** —
   if the file already exists it is checksummed first; on a mismatch it is
   re-downloaded **once** and re-checked (verification off with `--no-checksums`,
   for books without checksums such as *Gaming Linux from Scratch*);
3. **extract** into `$BUILD_DIR` and `cd` in, then **copy** any `../`-referenced
   files (patches, extra archives) from `$SOURCES_DIR` into `$BUILD_DIR` so the
   book's relative references resolve (the sources dir is left untouched);
4. the book's installation steps — user steps run inline, and each run of
   `role="root"` steps is delegated to a companion `NN-<pkg>-rN.root.sh` via
   `$SUDO bash "$HERE/…"` (the CWD is inherited, so interleaved user/root
   sequences keep their order);
5. **record** `NAME ok` in the history file.

**Companion root scripts** (`NN-<pkg>-rN.root.sh`, mode `755`) hold one run of
consecutive `role="root"` steps, verbatim — multi-line `for`/`if`/`while` blocks
carry over unchanged, with **no** `$SUDO` prefix and **no** heredoc. They are
launched by the main script via `$SUDO bash "$HERE/<script>"`.

### `blfs-dep run <folder>`

Build a `gen` folder's packages **in parallel**, inside the chroot/sandbox.
The runner is implemented in Rust: it reads `plan.json`, starts each package as
soon as all of its in-closure build-time dependencies are done (a *build queue*),
and distributes a budget of `nproc * (1 + overcommit/100)` build jobs (minimum
**2**) across the ready packages — a **lone** ready package takes the **whole**
budget, and the split is recomputed every round so a single unblocked package
gets all the cores. Each job is launched with `MAKEFLAGS="-j<n>"` and
`NINJAJOBS="<n>"` so the package's own `make`/`ninja` pick up the job count.
Manual packages are skipped, and when a package fails no new jobs are started —
already-running jobs are allowed to finish, then the run ends with the failed
package and its blocked dependents (reported as *stuck*) listed. The terminal
stays readable: only `START`/`OK`/`FAIL` lines are printed (all script output
goes to the per-package logs), and while jobs are in
flight a heartbeat line every 60 s lists the running packages and how long they
have been running — a hung script shows up there instead of a silently dead
runner.

> **This executes the generated scripts — run it only inside the target
> chroot/sandbox**, never on the host.

| Flag | Meaning | Default |
| --- | --- | --- |
| `--sandbox` | Map `systemctl start\|restart` → `enable` and `stop` → `disable` in the scripts (`BLFS_SANDBOX=1`); a chroot has no running systemd, but `enable` works offline | off |
| `--log-dir <dir>` | Directory the per-package build logs go to (`<log-dir>/<pkg>.log`, appended — script stdout+stderr land there, the terminal only shows START/OK/FAIL; test logs from `gen --tests` go to `<log-dir>/<pkg>-tests.log`) | `/log` |

> **Sibling files (`../patch`, …).** The book references patches and extra
> archives relative to the extracted directory (`../foo.patch`). Because
> extraction happens in `$BUILD_DIR`, the main script copies any
> `../`-referenced files from `$SOURCES_DIR` into `$BUILD_DIR` before the
> build steps (only files that actually exist are copied, so it is safe for
> books whose patches live elsewhere). `$SOURCES_DIR` is left untouched — it
> may be a network mount or archive.

> **Note**: the generated scripts are *output only* — this tool never executes
> them. Build inside the chroot/sandbox with `blfs-dep run <folder>`; to just
> parse-check locally: `bash -n output/build-xorg-server-systemd/*.sh`.

```sh
blfs-dep gen xorg-server
# wrote output/build-xorg-server-systemd (247 packages in build order, revision: systemd)
#   247 main scripts, 180 root scripts, manifest.txt, plan.json
# note: assuming already installed: binutils, gcc, glibc, …

blfs-dep gen xorg-server --revision sysv          # output/build-xorg-server-sysv/
blfs-dep gen xorg-server --single                 # target only
blfs-dep gen xorg-server --no-checksums           # book without MD5s (e.g. GLaFS)

# …then, inside the chroot/sandbox:
#   blfs-dep run output/build-xorg-server-systemd
```

## Output files

All generated files are written to the `-o/--out` directory (default `output/`,
created if missing):

| File | From | Format |
| --- | --- | --- |
| `graph.json` | `parse` | Full graph: levels, packages, dependencies, unresolved targets |
| `<package>.deps.json` | `deps` | Direct dependencies of one package |
| `<package>.tree.txt` | `tree` | ASCII dependency tree |
| `<package>.tree.json` | `tree` | Nested JSON dependency tree |
| `<package>.mmd` | `tree` | Mermaid flowchart of one package's subtree |
| `graph.mmd` | `graph` | Mermaid flowchart of the whole book |
| `build-<package>-<revision>/` | `gen` | Folder: per-package main + root scripts, `manifest.txt`, `plan.json` |

The JSON files are plain, stable data (lowercase level names, `null`/absent
fields for missing values) — easy to consume with `jq`, Python, or your own
Rust code:

```sh
jq '.packages[] | select(.name == "dbus")' output/graph.json
jq '[.dependencies[].package]' output/xorg-server.deps.json
```

## Rendering the Mermaid output

`*.mmd` files are standard [Mermaid](https://mermaid.js.org) flowcharts:

- `==>` required · `-->` recommended · `-.->` optional
- edge labels carry `runtime` and `revision` info (e.g. `"recommended, runtime, systemd"`)
- shared/cyclic packages appear once, as leaf nodes

Render them at <https://mermaid.live> (paste the file), or locally:

```sh
npx -y @mermaid-js/mermaid-cli mmdc -i output/graph.mmd -o output/graph.svg
```

Note: `graph.mmd` for the whole book is large (~1300 packages); for focused
views use `blfs-dep tree <package>` instead.

## Filtering by level

`-l/--levels` controls which edges are considered active in every command:

```sh
blfs-dep deps xorg-server -l required            # required edges only
blfs-dep tree dbus -l required,recommended
```

## Programmatic use

The library exposes the same functionality for embedding:

```rust
use blfs_dependency_analyzer::{parser, graph::DependencyGraph};
use blfs_dependency_analyzer::models::Level;

let packages = parser::parse_book(std::path::Path::new("blfs-git"))?;
let graph = DependencyGraph::new(packages, vec![Level::Required, Level::Recommended]);

let deps = graph.get_deps_by_package_name("xorg-server");
let tree = graph.full_dep_tree("xorg-server");
let dependents = graph.dependents_of("dbus");
graph.write_json(std::path::Path::new("output"))?;
```

## Development

```sh
cargo test                 # 118 tests (models, entities, parser, graph, viz, build, render, runner, CLI)
cargo clippy --all-targets # lint
```

Tests are self-contained: parser/book tests write throwaway XML + `.ent` files
into per-process temp directories, and graph/viz tests build small in-memory
graphs (cycles, diamonds, 64-deep chains, case sensitivity, dedup, …).

`examples/peek.rs` is a small dev helper that dumps the raw XML events
(`sect1`/`para`/`xref`/`title` + attributes) of one file, useful while working
on the parser:

```sh
cargo run --example peek -- blfs-git/x/installing/xorg-server.xml
```
