#!/bin/bash
# Test multiple packages that have additional downloads

set -e

echo "=== Testing packages with additional downloads ==="

# Test a few packages
for pkg in gdm mesa postfix dovecot; do
    echo ""
    echo "--- Testing $pkg ---"
    
    # Generate the package
    if cargo run --bin blfs-dep -- gen "$pkg" --revision systemd --single --sources-dir /tmp/test-sources-$pkg --build-dir /tmp/test-build-$pkg --no-history-check --no-checksums 2>&1 | grep -q "wrote output"; then
        # Find the generated script
        script=$(find output -name "*-$pkg.sh" -type f | head -1)
        
        if [ -n "$script" ] && [ -f "$script" ]; then
            echo "✓ Generated: $script"
            
            # Check if there are multiple FILE variables
            file_count=$(grep -c "^FILE[0-9]*=" "$script" || echo "0")
            echo "  FILE variables: $file_count"
            
            # Check if there's a copy block
            if grep -q "copy source files referenced" "$script"; then
                echo "✓ Copy block present"
                
                # Show what files are being copied
                copy_files=$(grep -A 1 "for f in" "$script" | grep -v "for f in" | grep -v "^--" || true)
                if [ -n "$copy_files" ]; then
                    echo "  Copying: $copy_files"
                fi
            else
                echo "  (no copy block - may not be needed)"
            fi
        else
            echo "✗ Script not found"
        fi
    else
        echo "✗ Generation failed"
    fi
done

echo ""
echo "=== All tests completed ==="