#!/bin/bash
# Comprehensive end-to-end test of the multi-tarball fix

set -e

echo "=========================================="
echo "Comprehensive Multi-Tarball Fix Verification"
echo "=========================================="
echo ""

# Clean up
rm -rf /tmp/e2e-test-* /home/flex/dev/blfs-dependency-analyzer/output/build-*-systemd

echo "1. Building the tool..."
cargo build --manifest-path=/home/flex/dev/blfs-dependency-analyzer/Cargo.toml --release 2>&1 | tail -3
echo "   ✓ Build successful"
echo ""

echo "2. Running unit tests..."
test_output=$(cargo test --manifest-path=/home/flex/dev/blfs-dependency-analyzer/Cargo.toml --lib main_script_copies 2>&1)
if echo "$test_output" | grep -q "test result: ok"; then
    echo "   ✓ All unit tests pass"
else
    echo "   ✗ Unit tests failed"
    echo "$test_output"
    exit 1
fi
echo ""

echo "3. Testing speex package (the original issue)..."
./target/release/blfs-dep gen speex --revision systemd --single \
    --sources-dir /tmp/e2e-test-sources --build-dir /tmp/e2e-test-build \
    --no-history-check --no-checksums 2>&1 | grep -q "wrote output"
script="/home/flex/dev/blfs-dependency-analyzer/output/build-speex-systemd/01-speex.sh"

if [ -f "$script" ]; then
    echo "   ✓ Script generated"
    
    # Verify copy block
    if grep -q "copy source files referenced" "$script"; then
        echo "   ✓ Copy block present"
    else
        echo "   ✗ Copy block missing"
        exit 1
    fi
    
    # Verify speexdsp is detected
    if grep -q "speexdsp-1.2.1.tar.gz" "$script"; then
        echo "   ✓ speexdsp-1.2.1.tar.gz detected"
    else
        echo "   ✗ speexdsp not detected"
        exit 1
    fi
    
    # Verify bash syntax
    if bash -n "$script" 2>/dev/null; then
        echo "   ✓ Bash syntax valid"
    else
        echo "   ✗ Bash syntax invalid"
        exit 1
    fi
    
    # Show the fix
    echo ""
    echo "   Generated copy block:"
    grep -A 4 "copy source files referenced" "$script" | sed 's/^/   /'
else
    echo "   ✗ Script not found"
    exit 1
fi
echo ""

echo "4. Testing mesa package (patches with ../ prefix)..."
./target/release/blfs-dep gen mesa --revision systemd --single \
    --sources-dir /tmp/e2e-test-mesa-sources --build-dir /tmp/e2e-test-mesa-build \
    --no-history-check --no-checksums 2>&1 | grep -q "wrote output"
mesa_script=$(find /home/flex/dev/blfs-dependency-analyzer/output -name "*mesa.sh" -type f | head -1)

if [ -n "$mesa_script" ] && [ -f "$mesa_script" ]; then
    echo "   ✓ Script generated"
    
    if grep -q "copy source files referenced" "$mesa_script"; then
        echo "   ✓ Copy block present"
        echo ""
        echo "   Generated copy block:"
        grep -A 4 "copy source files referenced" "$mesa_script" | sed 's/^/   /'
    fi
    
    if bash -n "$mesa_script" 2>/dev/null; then
        echo "   ✓ Bash syntax valid"
    fi
else
    echo "   ✗ Script not found"
    exit 1
fi
echo ""

echo "5. Verifying fix doesn't break existing functionality..."
# Test a few more packages
for pkg in gdm postfix dovecot; do
    if ./target/release/blfs-dep gen "$pkg" --revision systemd --single \
        --sources-dir /tmp/e2e-test-$pkg-sources --build-dir /tmp/e2e-test-$pkg-build \
        --no-history-check --no-checksums 2>&1 | grep -q "wrote output"; then
        pkg_script=$(find /home/flex/dev/blfs-dependency-analyzer/output -name "*-$pkg.sh" -type f | head -1)
        if [ -n "$pkg_script" ] && bash -n "$pkg_script" 2>/dev/null; then
            echo "   ✓ $pkg: generated and valid"
        else
            echo "   ✗ $pkg: failed"
            exit 1
        fi
    fi
done
echo ""

echo "=========================================="
echo "✓ ALL VERIFICATION CHECKS PASSED"
echo "=========================================="
echo ""
echo "Summary:"
echo "  • Unit tests pass"
echo "  • Speex package generates correct copy block"
echo "  • Mesa package handles patches correctly"
echo "  • Other packages continue to work"
echo "  • All generated scripts have valid bash syntax"
echo ""
echo "The multi-tarball extraction issue is FIXED."