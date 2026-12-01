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
# parsed 1303 packages → output/graph.json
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

Generate a **folder of per-package build scripts + a parallel orchestrator**
for one package and its full build-time dependency closure (target last), from
the book's `<sect2 role="installation">` sections. Each package gets its own
self-contained script so they can be built **in parallel**, plus an orchestrator
that starts a package as soon as its dependencies are done.

Written to `output/build-<package>-<revision>/`:

```
output/build-xorg-server-systemd/
├── build.sh            # parallel orchestrator (reads manifest.txt)
├── manifest.txt        # pkg | deps | script | manual — one line per package
├── plan.json           # the full build plan as structured data
├── 01-libpng.sh        # one self-contained script per package (build order)
├── 02-freetype2.sh
├── …
└── 247-xorg-server.sh
```

**Per-package script** (`NN-<pkg>.sh`, mode `755`) does, in order:

1. **build-history** check — skips the package if `NAME ok` is already in the
   history file (unless `SKIP_HISTORY=1` / generated with `--no-history-check`);
2. **download** the source archive into `$SOURCES_DIR` + **MD5 verification** —
   if the file already exists it is checksummed first; on a mismatch it is
   re-downloaded **once** and re-checked (verification off with `--no-checksums`,
   for books without checksums such as *Gaming Linux from Scratch*);
3. **extract** into `$BUILD_DIR` and `cd` in;
4. the book's installation steps — `role="root"` steps run under `$SUDO`
   (single-line commands are prefixed, multi-line `for`/`if`/`while` blocks are
   wrapped in `$SUDO bash <<'BLFS_ROOT' …`);
5. **record** `NAME ok` in the history file.

**Orchestrator** (`build.sh`) reads `manifest.txt`, tracks which packages are
ready (all their in-closure build-time deps done), and runs them concurrently,
distributing a budget of `nproc * (1 + OVERCOMMIT/100)` build jobs across the
ready packages — minimum **2 jobs** per package, and a **lone** ready package
gets **all** the budget. Each job is launched with `MAKEFLAGS="-j$t"` and
`NINJAJOBS="$t"` so the package's own `make`/`ninja` pick up the job count.

| Flag | Meaning | Default |
| --- | --- | --- |
| `--revision <sysv\|systemd>` | Which `<screen revision="...">` variant to use; screens without a revision are always kept | `systemd` |
| `--single` | Only the target package, no dependency closure | off |
| `--sources-dir <dir>` | Directory source archives are downloaded to | `/sources` |
| `--build-dir <dir>` | Directory archives are extracted and built in | `/build` |
| `--no-checksums` | Skip MD5 verification of downloaded archives | off (checksums on) |
| `--no-history-check` | Don't skip packages already in the build history | off (check on) |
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
  they can't be executed verbatim.

> **Sibling files (`../patch`, …).** The book references patches and extra
> archives relative to the extracted directory (`../foo.patch`). Because
> extraction happens in `$BUILD_DIR`, those sibling files must be present in
> `$BUILD_DIR`. The classic all-in-one LFS layout (tarballs, patches and build
> all in `/sources`) is the simplest fit: generate with
> `--build-dir /sources`.

> **Note**: the generated scripts are *output only* — this tool never executes
> them. Run them yourself inside your chroot/sandbox; to just parse-check
> locally: `bash -n output/build-xorg-server-systemd/build.sh`.

```sh
blfs-dep gen xorg-server
# wrote output/build-xorg-server-systemd (247 packages in build order, revision: systemd)
# note: assuming already installed: binutils, gcc, glibc, …

blfs-dep gen xorg-server --revision sysv          # output/build-xorg-server-sysv/
blfs-dep gen xorg-server --single                 # target only
blfs-dep gen xorg-server --build-dir /sources     # classic all-in-/sources layout
blfs-dep gen xorg-server --no-checksums           # book without MD5s (e.g. GLaFS)

# …then, inside the chroot/sandbox:
#   cd output/build-xorg-server-systemd && ./build.sh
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
| `build-<package>.sh` | `gen` | Build script (shell) for the package closure |
| `build-<package>.json` | `gen` | Build plan (JSON) for the package closure |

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
cargo test                 # 62 tests (models, entities, parser, graph, viz, build, render, CLI)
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
