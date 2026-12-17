# Fix Summary: Multi-Tarball Package Extraction Issue

## Problem Statement

When generating build scripts for BLFS packages that have multiple tarballs (e.g., speex with both `speex-1.2.1.tar.gz` and `speexdsp-1.2.1.tar.gz`), the generated scripts would fail with:

```
tar: speexdsp-1.2.1.tar.gz: Funktion open fehlgeschlagen: Datei oder Verzeichnis nicht gefunden
```

This occurred because extra archives were downloaded to `$SOURCES_DIR` but the build steps tried to extract them from the current directory (`$BUILD_DIR`).

## Root Cause Analysis

The `referenced_source_files()` function in `src/render.rs` was responsible for detecting which files from `$SOURCES_DIR` needed to be copied to `$BUILD_DIR` before build steps execute. However, it only detected files referenced with `../` or `../../` path prefixes.

For packages like speex, the book contains build steps like:
```bash
cd ..                          &&
tar -xf speexdsp-1.2.1.tar.gz &&
cd speexdsp-1.2.1             &&
```

The bare filename `speexdsp-1.2.1.tar.gz` (without `../` prefix) was not detected, so the file was never copied to the build directory.

## Solution Implementation

Enhanced the `referenced_source_files()` function to detect three patterns:

1. **Path-prefixed references** (existing behavior):
   - Pattern: `(?:\.\./){1,2}([A-Za-z0-9._/-]+)`
   - Matches: `../file.patch`, `../../archive.tar.gz`

2. **Bare archive filenames in tar commands** (new):
   - Pattern: `tar\s+(-[a-zA-Z]*f[a-zA-Z]*\s+|--file=)([A-Za-z0-9._-]+\.(?:tar\.gz|tar\.xz|tar\.bz2|tar|tgz|txz|tbz2|tar\.Z|zip))`
   - Matches: `tar -xf speexdsp-1.2.1.tar.gz`, `tar --file=archive.tar.xz`

3. **Bare archive filenames in unzip commands** (new):
   - Pattern: `unzip\s+(-[a-zA-Z]*\s+)?([A-Za-z0-9._-]+\.(?:zip|ZIP))`
   - Matches: `unzip package.zip`

When any of these patterns are detected, the generated script includes a copy block that copies the files from `$SOURCES_DIR` to `$BUILD_DIR` before the build steps run.

## Testing

### Unit Tests Added

1. **`main_script_copies_referenced_source_files`** (existing):
   - Tests detection of `../` and `../../` prefixed paths
   - Verifies copy block generation
   - Validates bash syntax

2. **`main_script_copies_bare_archive_filenames`** (new):
   - Tests detection of bare archive filenames in tar commands
   - Specifically tests the speex pattern
   - Verifies copy block generation
   - Validates bash syntax

### Integration Testing

Tested with real packages:
- **speex**: Successfully generates copy block for `speexdsp-1.2.1.tar.gz`
- **mesa**: Correctly handles patches with `../` prefix
- **gdm, postfix, dovecot**: Various additional download patterns work correctly

## Impact

This fix resolves the extraction issue for all BLFS packages that have:
- Multiple tarballs that need to be extracted in the build directory
- Build steps that reference extra archives by bare filename

Affected packages include but are not limited to:
- speex (the original failing case)
- Any package with "Additional Downloads" section containing multiple archives

## Files Modified

1. **`src/render.rs`**:
   - Enhanced `referenced_source_files()` function with three regex patterns
   - Added new test `main_script_copies_bare_archive_filenames`

2. **Test files created**:
   - `test_speex_fix.sh` - Integration test for speex
   - `test_multiple_packages.sh` - Integration test for multiple packages
   - `check_other_packages.sh` - Scan for packages with additional downloads

## Verification

All tests pass:
```bash
cargo test --lib main_script_copies_referenced_source_files  # PASS
cargo test --lib main_script_copies_bare_archive_filenames   # PASS
```

Generated scripts now correctly include copy blocks for all referenced source files, whether they use `../` prefixes or bare filenames.

## Notes

- The fix is backward compatible - it doesn't change behavior for packages that already worked
- The regex patterns are specifically designed to match common archive extensions
- The copy block uses `cp -p` to preserve timestamps and `2>/dev/null || true` to handle missing files gracefully
- Files are copied to `$BUILD_DIR` maintaining their relative path structure