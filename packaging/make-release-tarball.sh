#!/bin/sh
# Build the release binary and pack it with the files the AUR package fnky60-bin installs.
# Usage: packaging/make-release-tarball.sh [output dir]   (default: dist/)
# Used by .github/workflows/release.yml; run it on an up-to-date Arch system.
set -eu
cd "$(dirname "$0")/.."
out=${1:-dist}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)
name="fnky60-$version-x86_64"
FNKY60_PACKAGED=fnky60-bin cargo build --release --locked
rm -rf "$out/$name"
mkdir -p "$out/$name"
cp target/release/fnky60 data/io.github.SailorMaya.Fnky60.desktop data/70-fnky60.rules LICENSE README.md "$out/$name/"
strip "$out/$name/fnky60"
tar -C "$out" -czf "$out/$name.tar.gz" "$name"
(cd "$out" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
rm -rf "$out/$name"
echo "$out/$name.tar.gz"
