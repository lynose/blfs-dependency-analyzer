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

Generate a build script for one package **and its full build-time dependency
closure**, in dependency order (the target last), from the book's
`<sect2 role="installation">` sections:

- `build-<package>.sh` — a `bash` script (mode `755`), one block per package,
  ready to run inside a chroot / LFS toolchain
- `build-<package>.json` — the same plan as structured data (levels, steps,
  per-package flags)

| Flag | Meaning | Default |
| --- | --- | --- |
| `--revision <sysv\|systemd>` | Which `<screen revision="...">` variant to use; screens without a revision are always kept | `systemd` |
| `--single` | Only the target package, no dependency closure | off |

Behaviour details:

- **Levels**: a dependency enters the closure only if it is *active* under
  `-l/--levels` (default `required,recommended`) and not `runtime`.
- **Assumed present**: LFS base packages that are dependencies but not defined
  in the book (e.g. `binutils`, `gcc`) are listed as a comment block at the top
  of the script — they are not rebuilt.
- **Root steps**: commands from `<screen role="root">` are emitted as-is (a
  chroot is already root); the header defines `SUDO="${SUDO:-}"` so the book's
  `sudo`-prefixed commands still work in a non-root shell.
- **Manual steps**: steps containing unresolved placeholders (`<replaceable>`
  text, unknown entities) are written as comments plus an `echo` reminder,
  since they can't be executed verbatim.

> **Note**: the generated scripts are *output only* — this tool never executes
> them. Run them yourself inside your chroot/sandbox, e.g.
> `bash -n output/build-xorg-server.sh` to just parse-check them locally.

```sh
blfs-dep gen xorg-server
# wrote output/build-xorg-server.sh (12 packages in build order, revision: systemd)
# wrote output/build-xorg-server.json
# note: assuming already installed: binutils, gcc, glibc, …

blfs-dep gen xorg-server --revision sysv
blfs-dep gen xorg-server --single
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
