#!/bin/bash
# Test flashplayer package which has bare archive filename

set -e

echo "=== Testing flashplayer package ==="

# Generate the package
if cargo run --manifest-path=/home/flex/dev/blfs-dependency-analyzer/Cargo.toml --bin blfs-dep -- gen flashplayer --revision systemd --single --sources-dir /tmp/test-flash-sources --build-dir /tmp/test-flash-build --no-history-check --no-checksums 2>&1 | grep -q "wrote output"; then
    echo "✓ Package generated"
    
    # Find the generated script
    script=$(find /home/flex/dev/blfs-dependency-analyzer/output -name "*flashplayer.sh" -type f | head -1)
    
    if [ -n "$script" ] && [ -f "$script" ]; then
        echo "✓ Script found: $script"
        
        # Check if chromium-launcher is in the copy list
        if grep -q "chromium-launcher-5.tar.gz" "$script"; then
            echo "✓ chromium-launcher-5.tar.gz detected"
            
            # Check for copy block
            if grep -q "copy source files referenced" "$script"; then
                echo "✓ Copy block present"
                
                # Show the copy block
                echo ""
                echo "Copy block contents:"
                grep -A 5 "copy source files referenced" "$script" | head -6
            else
                echo "✗ Copy block missing"
            fi
        else
            echo "✗ chromium-launcher-5.tar.gz not detected"
        fi
        
        # Verify bash syntax
        if bash -n "$script" 2>/dev/null; then
            echo "✓ Bash syntax valid"
        else
            echo "✗ Bash syntax invalid"
        fi
    else
        echo "✗ Script not found"
    fi
else
    echo "✗ Generation failed"
fi