#!/usr/bin/env bash
# Installs fnky60, or updates it:
#
#   curl -fsSL https://raw.githubusercontent.com/SailorMaya/fnky60/master/install.sh | bash
#
# On Arch Linux it makes a pacman package, and pacman asks before it installs
# anything. The package brings the udev rule the app needs. It uses the release
# binary (fnky60-bin) when there is one, or builds the app (fnky60).
# Elsewhere it puts the latest release binary into ~/.local, and offers to add
# the udev rule with sudo.
#
# Run from a clone (./install.sh) it builds that clone into ~/.local instead.
# "Update now" in the app does that.
set -euo pipefail

readonly REPO=https://github.com/SailorMaya/fnky60
readonly RAW=https://raw.githubusercontent.com/SailorMaya/fnky60/master
readonly RULE='SUBSYSTEM=="hidraw", ATTRS{idVendor}=="3151", TAG+="uaccess"'
readonly RULE_FILE=/etc/udev/rules.d/70-fnky60.rules
readonly DESKTOP=io.github.SailorMaya.Fnky60.desktop
# Oldest Rust that builds it: rust-version in Cargo.toml.
readonly RUST_MIN=1.92

fail() {
  echo "$1" >&2
  exit 1
}

# Yes or no from the terminal. The script itself may be coming through the
# standard input, and "Update now" in the app runs it without a terminal: then
# the answer is no.
ask() {
  (: </dev/tty) 2>/dev/null || return 1
  local answer
  printf '%s' "$1" >/dev/tty
  read -r answer </dev/tty || return 1
  case "$answer" in
    "" | [Yy]*) return 0 ;;
    *) return 1 ;;
  esac
}

# Whether a udev rule already gives access to the keyboard's hidraw devices.
has_rule() {
  grep -qsE '^[^#]*(hidraw[^#]*3151|3151[^#]*hidraw)' \
    /etc/udev/rules.d/*.rules /run/udev/rules.d/*.rules /usr/lib/udev/rules.d/*.rules
}

udev_rule() {
  has_rule && return 0
  echo "fnky60 needs a udev rule to talk to the keyboard:"
  echo "  $RULE"
  if ask "Add it as $RULE_FILE now? This uses sudo. [Y/n] "; then
    printf '%s\n' '# fnky60: let the logged-in user talk to MonsGeek keyboards (vendor 3151) over hidraw.' "$RULE" |
      sudo tee "$RULE_FILE" >/dev/null
    sudo udevadm control --reload
    sudo udevadm trigger --subsystem-match=hidraw
    echo "Added. Plug the keyboard in again if the app says \"Not connected\"."
  else
    echo "Skipped. To add it later:"
    echo "  echo '$RULE' | sudo tee $RULE_FILE"
    echo "  sudo udevadm control --reload && sudo udevadm trigger"
  fi
}

input_tip() {
  id -nG | tr ' ' '\n' | grep -qx input && return 0
  echo "Calibration and live key travel also read the keyboard's input devices. For those, run"
  echo "  sudo usermod -aG input \"\$USER\""
  echo "and log in again. That lets your programs read every input device, so it's up to you."
}

path_tip() {
  case ":$PATH:" in
    *":$HOME/.local/bin:"*) ;;
    *) echo "~/.local/bin is not in your PATH yet. Add it, or log in again if your system does that." ;;
  esac
}

# A copy from ./install.sh in ~/.local comes first in PATH and in the app menu.
local_copy_tip() {
  [ -e "$HOME/.local/bin/fnky60" ] || return 0
  echo "An older fnky60 from ./install.sh is still in ~/.local and starts instead of this one. To remove it:"
  echo "  rm ~/.local/bin/fnky60 ~/.local/share/applications/$DESKTOP"
}

# The app was called fun60 before 0.4.0. A copy of it that this script put in
# ~/.local (its menu entry shows that) would stay in the app menu next to the
# new one. Its settings and backups move over when fnky60 starts.
remove_old_name() {
  local apps="$HOME/.local/share/applications"
  [ -e "$apps/io.github.SailorMaya.Fun60.desktop" ] || return 0
  if command -v cargo >/dev/null; then
    cargo uninstall --root "$HOME/.local" fun60 >/dev/null 2>&1 || true
  fi
  rm -f -- "$HOME/.local/bin/fun60" "$apps/io.github.SailorMaya.Fun60.desktop"
  update-desktop-database "$apps" 2>/dev/null || true
  echo "Removed the old fun60 from ~/.local: the app is called fnky60 now."
}

# The command that installs everything the build needs, on this system.
build_deps_command() {
  local id=""
  [ -r /etc/os-release ] && id=$(. /etc/os-release && echo " ${ID:-} ${ID_LIKE:-} ")
  case "$id" in
    *" arch "*) echo "sudo pacman -S --needed rust protobuf clang pkgconf gtk4 libadwaita pipewire libpulse systemd-libs openssl" ;;
    *" debian "* | *" ubuntu "*) echo "sudo apt install protobuf-compiler clang libclang-dev pkg-config libgtk-4-dev libadwaita-1-dev libpipewire-0.3-dev libpulse-dev libudev-dev libssl-dev" ;;
    *" fedora "*) echo "sudo dnf install cargo protobuf-compiler clang-devel pkgconf-pkg-config gtk4-devel libadwaita-devel pipewire-devel pulseaudio-libs-devel systemd-devel openssl-devel" ;;
    *" suse "* | *" opensuse "*) echo "sudo zypper install cargo protobuf-devel clang-devel pkg-config gtk4-devel libadwaita-devel pipewire-devel libpulse-devel libudev-devel libopenssl-devel" ;;
  esac
}

# Stops before cargo starts if something the build needs is missing: cargo's own
# error comes from deep inside a dependency and doesn't say what to install.
check_build_deps() {
  local missing=() lib
  local have
  if ! command -v cargo >/dev/null; then
    missing+=("Rust $RUST_MIN or newer, from your system's packages or https://rustup.rs")
  else
    have=$(cargo --version | cut -d ' ' -f 2)
    if [ "$(printf '%s\n' "$RUST_MIN" "${have%%-*}" | sort -V | head -n 1)" != "$RUST_MIN" ]; then
      missing+=("Rust $RUST_MIN or newer (this has $have): rustup update, or https://rustup.rs")
    fi
  fi
  command -v protoc >/dev/null || missing+=("protobuf compiler (protoc)")
  # Not grep -q: it stops reading early, ldconfig then dies of SIGPIPE and, with
  # pipefail, the check fails even though libclang is there.
  command -v clang >/dev/null || ldconfig -p 2>/dev/null | grep 'libclang[-.0-9]*\.so' >/dev/null || missing+=("clang (libclang)")
  if command -v pkg-config >/dev/null; then
    # Library and the oldest version the build takes (0: any).
    local need
    for need in gtk4:4.16 libadwaita-1:1.7 libpipewire-0.3:0 libpulse:0 libpulse-simple:0 libudev:0 openssl:0; do
      lib=${need%%:*}
      local min=${need#*:}
      if ! pkg-config --exists "$lib"; then
        missing+=("$lib (development files)")
      elif [ "$min" != 0 ] && ! pkg-config --atleast-version="$min" "$lib"; then
        missing+=("$lib $min or newer (this has $(pkg-config --modversion "$lib"))")
      fi
    done
  else
    missing+=("pkg-config")
  fi
  [ ${#missing[@]} -eq 0 ] && return 0
  echo "Building fnky60 needs some things this system doesn't have yet:" >&2
  printf '  %s\n' "${missing[@]}" >&2
  local cmd
  cmd=$(build_deps_command)
  if [ -n "$cmd" ]; then
    echo "To install them:" >&2
    echo "  $cmd" >&2
  else
    echo "See $REPO#from-source for what to install." >&2
  fi
  echo "Or skip building and install the ready-made app instead:" >&2
  fail "  curl -fsSL $RAW/install.sh | bash"
}

from_clone() {
  cd "$1"
  check_build_deps
  cargo install --path . --root "$HOME/.local" --locked
  install -Dm644 "data/$DESKTOP" "$HOME/.local/share/applications/$DESKTOP"
  update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
  remove_old_name
  udev_rule
  input_tip
  # "Update now" shows this last line.
  echo "Installed: ~/.local/bin/fnky60"
}

# Whether the fnky60-bin PKGBUILD points at a release binary that exists.
bin_ready() {
  [ "$(uname -m)" = x86_64 ] || return 1
  local version sum
  version=$(sed -n 's/^pkgver=//p' "$1")
  sum=$(sed -n "s/^sha256sums=('\(.*\)')/\1/p" "$1")
  [ -n "$sum" ] && [ "$sum" != SKIP ] &&
    curl -fsIL -o /dev/null "$REPO/releases/download/v$version/fnky60-$version-x86_64.tar.gz"
}

on_arch() {
  local pkg=fnky60
  curl -fsSL -o bin.PKGBUILD "$RAW/packaging/aur/fnky60-bin/PKGBUILD"
  if bin_ready bin.PKGBUILD; then
    pkg=fnky60-bin
  fi
  mkdir "$pkg" && cd "$pkg"
  curl -fsSLO "$RAW/packaging/aur/$pkg/PKGBUILD"
  curl -fsSLO "$RAW/packaging/aur/$pkg/$pkg.install"

  local new installed
  new=$(sed -n 's/^pkgver=//p' PKGBUILD)-$(sed -n 's/^pkgrel=//p' PKGBUILD)
  installed=$(pacman -Q "$pkg" 2>/dev/null | cut -d ' ' -f 2) || true
  if [ "$installed" = "$new" ]; then
    echo "fnky60 $new is already installed."
  else
    if [ "$pkg" = fnky60 ]; then
      echo "Installing fnky60 $new. Building it takes a few minutes."
    else
      echo "Installing fnky60 $new from the release binary."
    fi
    makepkg --syncdeps --install --clean </dev/tty
  fi
  remove_old_name
  local_copy_tip
  input_tip
}

elsewhere() {
  [ "$(uname -m)" = x86_64 ] || fail "There are only builds for x86-64. To build it yourself: git clone $REPO && cd fnky60 && ./install.sh"
  local tag archive missing
  tag=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$REPO/releases/latest")
  tag=${tag##*/}
  archive="fnky60-${tag#v}-x86_64.tar.gz"
  echo "Downloading $archive"
  if ! curl -fsLO "$REPO/releases/download/$tag/$archive" ||
    ! curl -fsLO "$REPO/releases/download/$tag/$archive.sha256"; then
    fail "Release $tag has no binary yet. To build it yourself: git clone $REPO && cd fnky60 && ./install.sh"
  fi
  sha256sum --check --quiet "$archive.sha256"
  tar -xf "$archive"
  cd "${archive%.tar.gz}"

  # What the binary can't find on this system. Libraries that are too old lack
  # some of its symbols.
  missing=$(ldd -r fnky60 2>&1 | grep -E 'not found|undefined symbol' || true)
  if [ -n "$missing" ]; then
    echo "Nothing was installed, because something is missing or too old:"
    head -n 8 <<<"$missing"
    echo
    echo "fnky60 needs GTK 4.16 and libadwaita 1.7, or newer. The binary is built on Arch Linux."
    fail "To build it on this system instead: git clone $REPO && cd fnky60 && ./install.sh"
  fi
  install -Dm755 fnky60 "$HOME/.local/bin/fnky60"
  install -Dm644 "$DESKTOP" "$HOME/.local/share/applications/$DESKTOP"
  update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
  remove_old_name
  udev_rule
  input_tip
  path_tip
  echo "Installed fnky60 ${tag#v} in ~/.local."
}

# Called at the very end, so that nothing runs if the download of this script
# is cut off.
main() {
  [ "$EUID" -ne 0 ] || fail "Run this as a normal user. It asks for your password if it needs it."

  local self="${BASH_SOURCE[0]:-}" dir
  if [ -n "$self" ] && [ -f "$self" ]; then
    dir=$(cd "$(dirname "$self")" && pwd)
    if grep -qs '^name = "fnky60"' "$dir/Cargo.toml"; then
      from_clone "$dir"
      return
    fi
  fi

  # Not in /tmp, which is often in memory and may be too small for a build.
  local cache="${XDG_CACHE_HOME:-$HOME/.cache}"
  mkdir -p "$cache"
  # Not local: it is still needed when the script ends.
  folder=$(mktemp -d "$cache/fnky60-install.XXXXXX")
  trap 'rm -rf -- "$folder"' EXIT
  cd "$folder"

  if command -v pacman >/dev/null && command -v makepkg >/dev/null; then
    on_arch
  else
    elsewhere
  fi
}

main "$@"
