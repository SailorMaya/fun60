#!/bin/sh
# Point both PKGBUILDs at a release and fill in the checksums and .SRCINFO:
#   fnky60      builds the tagged source
#   fnky60-bin  uses the binary the release workflow attached
# Usage: packaging/aur/bump.sh 0.3.0   (after the release workflow has finished)
set -eu
v=${1:?usage: bump.sh VERSION}
repo=https://github.com/SailorMaya/fnky60
cd "$(dirname "$0")"

set_version() { # PKGBUILD-dir checksum
  old=$(sed -n 's/^pkgver=//p' "$1/PKGBUILD")
  sed -i -e "s/^pkgver=.*/pkgver=$v/" -e "s/^sha256sums=.*/sha256sums=('$2')/" "$1/PKGBUILD"
  [ "$old" = "$v" ] || sed -i "s/^pkgrel=.*/pkgrel=1/" "$1/PKGBUILD"
  (cd "$1" && makepkg --printsrcinfo > .SRCINFO)
  echo "$1 $v: $2"
}

bin=$(curl -fsSL "$repo/releases/download/v$v/fnky60-$v-x86_64.tar.gz.sha256" | cut -d' ' -f1)
[ -n "$bin" ] || { echo "no release binary for v$v yet" >&2; exit 1; }
src=$(curl -fsSL "$repo/archive/refs/tags/v$v.tar.gz" | sha256sum | cut -d' ' -f1)

set_version fnky60 "$src"
set_version fnky60-bin "$bin"
