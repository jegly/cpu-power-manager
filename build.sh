#!/bin/bash
# Builds the app and a .deb package.
set -euo pipefail
cd "$(dirname "$0")"

for tool in cargo pkg-config; do
    command -v "$tool" >/dev/null || { echo "$tool is missing, see README.md" >&2; exit 1; }
done
pkg-config --exists 'gtk4 >= 4.12' 'libadwaita-1 >= 1.5' || {
    echo "GTK or libadwaita is missing: sudo apt install libgtk-4-dev libadwaita-1-dev" >&2
    exit 1
}

cargo test --release
cargo build --release
command -v cargo-deb >/dev/null || cargo install cargo-deb --locked
cargo deb --no-build
echo
echo "Install it with: sudo ./install.sh"
