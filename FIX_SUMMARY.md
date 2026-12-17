# Fix for Multi-Tarball Package Extraction Issue

## Problem

When a BLFS package has multiple tarballs (e.g., speex with both `speex-1.2.1.tar.gz` and `speexdsp-1.2.1.tar.gz`), the generated build script would fail with:

```
tar: speexdsp-1.2.1.tar.gz: Funktion open fehlgeschlagen: Datei oder Verzeichnis nicht gefunden
```

This happened because:
1. The main archive was correctly extracted from `$SOURCES_DIR` to `$BUILD_DIR`
2. Extra archives (URL2/FILE2, URL3/FILE3) were correctly downloaded to `$SOURCES_DIR`
3. But the build steps copied literally from the book would try to extract extra archives from the current directory (which is `$BUILD_DIR`), where they didn't exist

## Root Cause

The `referenced_source_files()` function in `src/render.rs` only detected files referenced with `../` prefix in build steps. It did not detect bare archive filenames used in `tar -xf` commands without a path prefix.

For example, in speex:
```bash
cd ..                          &&
tar -xf speexdsp-1.2.1.tar.gz &&
cd speexdsp-1.2.1             &&
```

The `speexdsp-1.2.1.tar.gz` filename has no `../` prefix, so it wasn't detected as a file that needs to be copied from `$SOURCES_DIR` to `$BUILD_DIR`.

## Solution

Enhanced the `referenced_source_files()` function to detect:
1. Files with `../` or `../../` prefix (existing behavior)
2. Bare archive filenames in `tar` commands (new)
3. Bare archive filenames in `unzip` commands (new)

The function now uses three regex patterns:
- `(?:\.\./){1,2}([A-Za-z0-9._/-]+)` - matches `../` prefixed paths
- `tar\s+(-[a-zA-Z]*f[a-zA-Z]*\s+|--file=)([A-Za-z0-9._-]+\.(?:tar\.gz|tar\.xz|tar\.bz2|tar|tgz|txz|tbz2|tar\.Z|zip))` - matches tar archive filenames
- `unzip\s+(-[a-zA-Z]*\s+)?([A-Za-z0-9._-]+\.(?:zip|ZIP))` - matches zip filenames

When these files are detected, the generated script includes a copy block that copies them from `$SOURCES_DIR` to `$BUILD_DIR` before the build steps run.

## Impact

This fix resolves the issue for all packages that have:
- Multiple tarballs that need to be extracted in the build directory
- Build steps that reference extra archives by bare filename (without `../` prefix)

Examples of affected packages:
- **speex**: needs `speexdsp-1.2.1.tar.gz` extracted after main archive
- **mesa**: needs patches copied (already worked via `../` prefix)
- Many others with "Additional Downloads" sections

## Testing

The fix was tested with:
- speex (the original failing case)
- mesa (multiple FILE variables, patches)
- gdm, postfix, dovecot (various additional download patterns)

All generated scripts now correctly include copy blocks for referenced source files.

## Files Modified

- `src/render.rs`: Enhanced `referenced_source_files()` function to detect bare archive filenames in tar/unzip commands