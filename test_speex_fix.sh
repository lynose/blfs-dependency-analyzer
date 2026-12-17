#!/bin/bash
# Test that the speex build script correctly handles extra downloads

set -e

echo "=== Testing speex build script generation ==="

# Generate the speex package
cargo run --bin blfs-dep -- gen speex --revision systemd --single --sources-dir /tmp/test-sources --build-dir /tmp/test-build --no-history-check --no-checksums

echo ""
echo "=== Checking generated script ==="
if [ -f output/build-kf6-frameworks-systemd/120-speex.sh ]; then
    echo "✓ Script generated"
    
    # Check that speexdsp-1.2.1.tar.gz is in the referenced files list
    if grep -q "speexdsp-1.2.1.tar.gz" output/build-kf6-frameworks-systemd/120-speex.sh; then
        echo "✓ speexdsp-1.2.1.tar.gz referenced in script"
    else
        echo "✗ speexdsp-1.2.1.tar.gz NOT referenced"
        exit 1
    fi
    
    # Check that there's a copy block for extra archives
    if grep -q "copy source files referenced" output/build-kf6-frameworks-systemd/120-speex.sh; then
        echo "✓ Copy block present"
    else
        echo "✗ Copy block missing"
        exit 1
    fi
    
    echo ""
    echo "=== Relevant sections ==="
    echo "--- Lines around tar extraction ---"
    grep -n -A 2 -B 2 "tar -xf speexdsp" output/build-kf6-frameworks-systemd/120-speex.sh || echo "(not found)"
    
    echo ""
    echo "--- Lines around copy block ---"
    grep -n -A 5 "copy source files referenced" output/build-kf6-frameworks-systemd/120-speex.sh || echo "(not found)"
    
    echo ""
    echo "✓ All checks passed"
else
    echo "✗ Script not generated"
    exit 1
fi