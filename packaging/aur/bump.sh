#!/bin/sh
# Point the fun60-bin PKGBUILD at a release and fill in its checksum and .SRCINFO.
# Usage: packaging/aur/bump.sh 0.3.0   (after the release workflow has attached the tarball)
set -eu
v=${1:?usage: bump.sh VERSION}
cd "$(dirname "$0")/fun60-bin"
url="https://github.com/SailorMaya/fun60/releases/download/v$v/fun60-$v-x86_64.tar.gz.sha256"
sum=$(curl -fsSL "$url" | cut -d' ' -f1)
[ -n "$sum" ] || { echo "no checksum at $url" >&2; exit 1; }
old=$(sed -n 's/^pkgver=//p' PKGBUILD)
sed -i -e "s/^pkgver=.*/pkgver=$v/" -e "s/^sha256sums=.*/sha256sums=('$sum')/" PKGBUILD
[ "$old" = "$v" ] || sed -i "s/^pkgrel=.*/pkgrel=1/" PKGBUILD
makepkg --printsrcinfo > .SRCINFO
echo "fun60-bin $v: $sum"
