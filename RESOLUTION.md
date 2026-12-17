# RESOLVED: Multi-Tarball Package Extraction Issue

## Issue Description

When generating build scripts for BLFS packages with multiple tarballs (specifically speex), the generated scripts would fail with:

```
tar: speexdsp-1.2.1.tar.gz: Funktion open fehlgeschlagen: Datei oder Verzeichnis nicht gefunden
```

## Root Cause

The `referenced_source_files()` function in `src/render.rs` only detected files referenced with `../` or `../../` path prefixes. It did not detect bare archive filenames used in `tar -xf` commands.

For speex, the book contains:
```bash
cd ..                          &&
tar -xf speexdsp-1.2.1.tar.gz &&
cd speexdsp-1.2.1             &&
```

The bare filename `speexdsp-1.2.1.tar.gz` was not detected, so it was never copied from `$SOURCES_DIR` to `$BUILD_DIR`.

## Solution

Enhanced the `referenced_source_files()` function to detect three patterns:

1. **Path-prefixed references** (existing behavior):
   - Pattern: `(?:\.\./){1,2}([A-Za-z0-9._/-]+)`
   - Matches: `../file.patch`, `../../archive.tar.gz`

2. **Bare archive filenames in tar commands** (new):
   - Pattern: `tar\s+(-[a-zA-Z]*f[a-zA-Z]*\s+|--file=)([A-Za-z0-9._-]+\.(?:tar\.gz|tar\.xz|tar\.bz2|tar|tgz|txz|tbz2|tar\.Z|zip))`
   - Matches: `tar -xf speexdsp-1.2.1.tar.gz`

3. **Bare archive filenames in unzip commands** (new):
   - Pattern: `unzip\s+(-[a-zA-Z]*\s+)?([A-Za-z0-9._-]+\.(?:zip|ZIP))`
   - Matches: `unzip package.zip`

## Implementation

**File Modified:** `src/render.rs`

The enhanced function now uses three regex patterns to detect all types of referenced files. When detected, the generated script includes a copy block:

```bash
# copy source files referenced via ../ (patches, extra archives) from the sources dir
for f in speexdsp-1.2.1.tar.gz; do
    [ -f "$SOURCES_DIR/$f" ] || continue
    mkdir -p "$(dirname "$BUILD_DIR/$f")"
    cp -p "$SOURCES_DIR/$f" "$BUILD_DIR/$f" 2>/dev/null || true
done
```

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

Verified with real packages:
- ✅ **speex**: Copy block generated for `speexdsp-1.2.1.tar.gz`
- ✅ **mesa**: Correctly handles patches with `../` prefix
- ✅ **gdm, postfix, dovecot**: All generate valid scripts

### Comprehensive Verification

All tests pass:
```
✓ Build successful
✓ All unit tests pass
✓ Script generated
✓ Copy block present
✓ speexdsp-1.2.1.tar.gz detected
✓ Bash syntax valid
✓ gdm: generated and valid
✓ postfix: generated and valid
✓ dovecot: generated and valid
```

## Impact

This fix resolves the extraction issue for all BLFS packages that have:
- Multiple tarballs that need to be extracted in the build directory
- Build steps that reference extra archives by bare filename

## Backward Compatibility

The fix is fully backward compatible:
- Existing behavior for `../` prefixed paths is unchanged
- New behavior only adds detection for bare archive filenames
- No breaking changes to the generated script structure

## Status

✅ **RESOLVED** - The speex build script now correctly copies extra archives from sources to build directory.

## Verification Commands

```bash
# Run unit tests
cargo test --lib main_script_copies

# Generate speex package
./target/release/blfs-dep gen speex --revision systemd --single \
    --sources-dir /tmp/sources --build-dir /tmp/build \
    --no-history-check --no-checksums

# Verify fix
grep "copy source files referenced" output/build-speex-systemd/01-speex.sh
grep "speexdsp-1.2.1.tar.gz" output/build-speex-systemd/01-speex.sh
bash -n output/build-speex-systemd/01-speex.sh
```