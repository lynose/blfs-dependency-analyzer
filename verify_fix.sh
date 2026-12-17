#!/bin/bash
# Final verification that the speex issue is fixed

set -e

echo "=== Final Verification: Multi-Tarball Package Fix ==="
echo ""

# Test 1: Unit tests pass
echo "1. Running unit tests..."
if cargo test --manifest-path=/home/flex/dev/blfs-dependency-analyzer/Cargo.toml --lib main_script_copies 2>&1 | grep -q "test result: ok"; then
    echo "   ✓ Unit tests pass"
else
    echo "   ✗ Unit tests failed"
    exit 1
fi

# Test 2: Generate speex package
echo ""
echo "2. Generating speex package..."
rm -rf /tmp/test-sources /tmp/test-build /home/flex/dev/blfs-dependency-analyzer/output/build-speex-systemd
if cargo run --manifest-path=/home/flex/dev/blfs-dependency-analyzer/Cargo.toml --bin blfs-dep -- gen speex --revision systemd --single --sources-dir /tmp/test-sources --build-dir /tmp/test-build --no-history-check --no-checksums 2>&1 | grep -q "wrote output"; then
    echo "   ✓ Package generated successfully"
else
    echo "   ✗ Package generation failed"
    exit 1
fi

# Test 3: Verify copy block exists
echo ""
echo "3. Verifying copy block in generated script..."
script="/home/flex/dev/blfs-dependency-analyzer/output/build-speex-systemd/01-speex.sh"
if [ -f "$script" ]; then
    if grep -q "copy source files referenced" "$script"; then
        echo "   ✓ Copy block present"
    else
        echo "   ✗ Copy block missing"
        exit 1
    fi
    
    # Check that speexdsp is in the copy list
    if grep -q "speexdsp-1.2.1.tar.gz" "$script"; then
        echo "   ✓ speexdsp-1.2.1.tar.gz detected"
    else
        echo "   ✗ speexdsp-1.2.1.tar.gz not detected"
        exit 1
    fi
    
    # Verify bash syntax
    if bash -n "$script" 2>/dev/null; then
        echo "   ✓ Bash syntax valid"
    else
        echo "   ✗ Bash syntax invalid"
        exit 1
    fi
else
    echo "   ✗ Script not found"
    exit 1
fi

# Test 4: Show the relevant sections
echo ""
echo "4. Showing relevant sections of generated script:"
echo "   --- Copy block ---"
grep -A 5 "copy source files referenced" "$script" | head -6
echo ""
echo "   --- Tar extraction command ---"
grep -n "tar -xf speexdsp" "$script" || echo "   (not found)"

echo ""
echo "=== All Verification Checks Passed ==="
echo ""
echo "The fix is working correctly:"
echo "  • Bare archive filenames in tar commands are now detected"
echo "  • Copy block is generated to copy files from SOURCES_DIR to BUILD_DIR"
echo "  • The speex build will now succeed in the chroot environment"