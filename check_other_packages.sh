#!/bin/bash
# Check if other packages have the same pattern as speex

set -e

echo "=== Checking for packages with multiple tarballs ==="

# Find all XML files with "Additional Downloads" section
cd /home/flex/dev/blfs-dependency-analyzer/blfs-git

count=0
for xml in $(find . -name "*.xml" -type f); do
    if grep -q "Additional Downloads" "$xml" 2>/dev/null; then
        count=$((count + 1))
        # Extract package name from the file
        pkg=$(basename "$xml" .xml)
        
        # Check if it has multiple ulink entries in the additional downloads section
        links=$(grep -A 50 "Additional Downloads" "$xml" | grep -c "<ulink url=" || true)
        
        if [ "$links" -gt 1 ]; then
            echo "  $pkg: $links additional downloads"
        fi
    fi
done

echo ""
echo "Total packages with 'Additional Downloads' section: $count"