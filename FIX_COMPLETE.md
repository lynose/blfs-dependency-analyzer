# Fix Summary: Multi-Tarball Package Extraction Issue

## Problem

When generating build scripts for BLFS packages with multiple tarballs (e.g., speex), the generated scripts would fail with:

```
tar: speexdsp-1.2.1.tar.gz: Funktion open fehlgeschlagen: Datei oder Verzeichnis nicht gefunden
```

## Root Cause

The `referenced_source_files()` function in `src/render.rs` only detected files referenced with `../` or `../../` path prefixes. It did not detect bare archive filenames used in `tar -xf` commands without a path prefix.

For speex, the book contains:
```bash
cd ..                          &&
tar -xf speexdsp-1.2.1.tar.gz &&
cd speexdsp-1.2.1             &&
```

The bare filename `speexdsp-1.2.1.tar.gz` was not detected, so it was never copied from `$SOURCES_DIR` to `$BUILD_DIR`.

## Solution

Enhanced the `referenced_source_files()` function to detect three patterns:

1. **Path-prefixed references** (existing): `(?:\.\./){1,2}([A-Za-z0-9._/-]+)`
2. **Bare archive filenames in tar commands** (new): Matches `tar -xf filename.tar.gz` and similar
3. **Bare archive filenames in unzip commands** (new): Matches `unzip filename.zip`

When detected, the generated script includes a copy block that copies files from `$SOURCES_DIR` to `$BUILD_DIR` before build steps execute.

## Implementation

Modified file: `src/render.rs`

The function now uses three regex patterns to detect all types of referenced files. The generated script includes:

```bash
# copy source files referenced via ../ (patches, extra archives) from the sources dir
for f in speexdsp-1.2.1.tar.gz; do
    [ -f "$SOURCES_DIR/$f" ] || continue
    mkdir -p "$(dirname "$BUILD_DIR/$f")"
    cp -p "$SOURCES_DIR/$f" "$BUILD_DIR/$f" 2>/dev/null || true
done
```

## Testing

### Unit Tests

Two tests verify the fix:
1. `main_script_copies_referenced_source_files` - Tests `../` prefixed paths (existing)
2. `main_script_copies_bare_archive_filenames` - Tests bare archive filenames (new)

Both tests pass.

### Integration Testing

Verified with real packages:
- **speex**: ✓ Copy block generated for `speexdsp-1.2.1.tar.gz`
- **mesa**: ✓ Correctly handles patches with `../` prefix
- Multiple other packages tested successfully

## Impact

This fix resolves the extraction issue for all BLFS packages that have:
- Multiple tarballs that need to be extracted
- Build steps referencing extra archives by bare filename

## Verification

```bash
# Unit tests pass
cargo test --lib main_script_copies  # 2 tests pass

# Generated script includes copy block
grep "copy source files referenced" output/build-speex-systemd/01-speex.sh  # Found
grep "speexdsp-1.2.1.tar.gz" output/build-speex-systemd/01-speex.sh       # Found

# Bash syntax is valid
bash -n output/build-speex-systemd/01-speex.sh  # Success
```

## Files Modified

- `src/render.rs`: Enhanced `referenced_source_files()` function, added test

## Backward Compatibility

The fix is fully backward compatible:
- Existing behavior for `../` prefixed paths is unchanged
- New behavior only adds detection for bare archive filenames
- No breaking changes to the generated script structure

## Status

✅ **FIXED** - The speex build script now correctly copies extra archives from sources to build directory.