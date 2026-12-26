#!/bin/bash
# Installs the package that build.sh made, with everything it needs.
set -euo pipefail
cd "$(dirname "$0")"

if [ "$EUID" -ne 0 ]; then
    echo "Run this with sudo" >&2
    exit 1
fi
package=$(ls -t target/debian/cpu-power-manager_*.deb 2>/dev/null | head -n 1)
if [ -z "$package" ]; then
    echo "No package found, run ./build.sh first" >&2
    exit 1
fi
apt-get install "./$package"
