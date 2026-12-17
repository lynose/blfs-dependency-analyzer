#!/bin/bash
# Scan for packages that might have the bare archive filename pattern

set -e

echo "=== Scanning for packages with bare archive filenames in tar commands ==="
echo ""

cd /home/flex/dev/blfs-dependency-analyzer/blfs-git

# Pattern to match: tar -xf filename.tar.gz (without ../ prefix)
# We're looking for tar commands that extract archives with bare filenames
pattern='tar\s+-[a-zA-Z]*f[a-zA-Z]*\s+[a-zA-Z0-9._-]+\.(tar\.gz|tar\.xz|tar\.bz2|tar|tgz|txz|tbz2|tar\.Z|zip)'

count=0
for xml in $(find . -name "*.xml" -type f); do
    if grep -qE "$pattern" "$xml" 2>/dev/null; then
        pkg=$(basename "$xml" .xml)
        count=$((count + 1))
        
        # Extract the tar commands
        commands=$(grep -E "$pattern" "$xml" | sed 's/.*<userinput>//; s/<\/userinput>.*//' | head -3)
        
        echo "$pkg:"
        echo "$commands" | sed 's/^/  /'
        echo ""
    fi
done

echo "Total packages with bare archive filenames in tar commands: $count"