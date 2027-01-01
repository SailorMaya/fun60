#!/bin/sh
# Build and install for the current user (~/.local).
set -e
cd "$(dirname "$0")"
cargo install --path . --root "$HOME/.local" --locked
install -Dm644 data/io.github.SailorMaya.Fun60.desktop "$HOME/.local/share/applications/io.github.SailorMaya.Fun60.desktop"
update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
echo "Installed: ~/.local/bin/fun60"
