# fnky60

<img src="assets/banner.png" alt="fnky60">

A settings app for the **MonsGeek FUN60 (Ultra)** magnetic keyboard on Linux. The official driver is a web app that needs WebHID, which Firefox doesn't have, and MonsGeek doesn't support Linux. fnky60 is a native GTK 4 / libadwaita app for the same settings: lighting, per-key colors, actuation and Rapid Trigger, Snap-Tap, the keymap and macros.

It talks to the keyboard through the libraries of [monsgeek-akko-linux](https://github.com/echtzeit-solutions/monsgeek-akko-linux), pinned to a tested commit. No background service is needed.

Until version 0.4.0 the app was called **fun60**. Installing fnky60 removes the old copy (the installer's copy in `~/.local`, or the pacman package after it asks), and the app moves your settings and backups to the new folders when it starts.

## Screenshots

| Lighting | Key colors |
|---|---|
| <img src="screenshots/lighting.png" width="420" alt="Lighting page with a preview of the wave effect on the keyboard"> | <img src="screenshots/colors.png" width="420" alt="Key colors page with WASD painted red in color slot 1"> |

| Actuation | Keymap |
|---|---|
| <img src="screenshots/actuation.png" width="420" alt="Actuation page with the actuation point on every key and the all-keys sliders"> | <img src="screenshots/keymap.png" width="420" alt="Keymap page with a macro on the backslash key and the key picker"> |

## What it does

| Page | What it does |
|---|---|
| Overview | model, firmware, connection, profile switch, polling rate, backups, restore |
| Lighting | effect, brightness, speed, color, rainbow, with a preview |
| Key colors | paint keys and save them in one of the 5 color slots, show a slot |
| Actuation | actuation, release and Rapid Trigger (on/off and both distances) for all keys or per key, live key travel |
| Snap-Tap | pair keys so only the last pressed of the two counts |
| Keymap | base and Fn layer, any key, media or firmware action; any key can be Fn (and the Fn key something else); back to default |
| Macros | record keys or type text, 8 macros, put a macro on a key |
| Settings | debounce, Windows/macOS mode, WASD swap, anti-mistouch, RT stability, sleep timers, calibration, factory reset, updates, colors (fnky60 pink, your desktop's, or any installed GTK 4 theme), interface size (80–200 % or custom) |

- **Every write is read back** from the keyboard, and the app tells you when a value didn't stick. After a key change the whole key table is compared, so a change to any other key shows up too.
- **The Fn key can't be lost:** at least one key always stays Fn. A change that would leave none is refused, so the Fn layer (profiles, Bluetooth, lighting keys) stays reachable. Restore keeps that rule too.
- **Backups:** once a day for each profile you use, or with "Back up now", to `~/.local/share/fnky60/backups/`. They include the key tables, the 5 color slots and the 8 macros. If the automatic backup can't read a part, the app says which, the file lists it under `missing`, and the backup is tried again a few minutes later; "Back up now" fails instead. Restore compares a backup with the keyboard, lists every difference and writes only those. A factory reset makes a backup first.
- **Calibration:** Settings → Calibrate… walks you through pressing every key all the way down. The keys don't type while it runs.
- **Updates:** at start the app checks this repository's latest release and shows a banner when there's a newer one. "Update now" runs `git pull --ff-only` and `./install.sh` in the folder the app was built from; restart the app afterwards. You can switch the check off on the Settings page.

Not in the app: Dynamic Keystroke (DKS), and firmware updates (left out on purpose).

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/SailorMaya/fnky60/master/install.sh | bash
```

- **On Arch Linux** it makes a pacman package, and pacman asks before it installs anything. It uses the release binary (`fnky60-bin`) when there is one, or builds the app (`fnky60`), which takes a few minutes. The package brings the udev rule the app needs.
- **On other distributions** it puts the latest release binary into `~/.local`, for x86-64 only. It offers to add the udev rule with sudo, and tells you if a library is missing or too old. The binary is built on Arch Linux, so it needs GTK 4.16 and libadwaita 1.7 or newer.

Run it again to update. You need a MonsGeek FUN60 or FUN60 Ultra, over the USB cable. It's tested on a FUN60 Ultra with firmware v306.

**Calibration and live key travel** also read the keyboard's input devices (`/dev/input/event*`). For those, add yourself to the `input` group and log in again: `sudo usermod -aG input "$USER"`. That lets your programs read every input device, which is why the installer only tells you about it.

You can also do it by hand:

### Arch Linux

```sh
mkdir -p fnky60 && cd fnky60
curl -fLO https://raw.githubusercontent.com/SailorMaya/fnky60/master/packaging/aur/fnky60/PKGBUILD
curl -fLO https://raw.githubusercontent.com/SailorMaya/fnky60/master/packaging/aur/fnky60/fnky60.install
makepkg -si
```

### From source

You only need this to change the code: the one-line installer above gets the ready-made app.

Building needs Rust 1.92 or newer, the protobuf compiler (`protoc`), clang, pkg-config, and the development files of GTK 4.16+, libadwaita 1.7+, PipeWire, libpulse, udev and OpenSSL. PipeWire and libpulse are only needed to link the driver library (its audio and screen features, which fnky60 doesn't use); the finished app doesn't load them. `./install.sh` checks all of this first and says what's missing.

```sh
# Arch and CachyOS, EndeavourOS, Manjaro
sudo pacman -S --needed rust protobuf clang pkgconf gtk4 libadwaita pipewire libpulse systemd-libs openssl
# Fedora
sudo dnf install cargo protobuf-compiler clang-devel pkgconf-pkg-config gtk4-devel libadwaita-devel pipewire-devel pulseaudio-libs-devel systemd-devel openssl-devel
# Debian 13, Ubuntu 25.04 or newer (their Rust is too old: get it from https://rustup.rs)
sudo apt install protobuf-compiler clang libclang-dev pkg-config libgtk-4-dev libadwaita-1-dev libpipewire-0.3-dev libpulse-dev libudev-dev libssl-dev
```

Then:

```sh
git clone https://github.com/SailorMaya/fnky60.git
cd fnky60
./install.sh
```

Run from a clone, `install.sh` builds it into `~/.local/bin/fnky60` with a menu entry, and offers to add the udev rule. This copy can update itself ("Update now" in the app). To try it without installing: `cargo run --release`.

The udev rule gives the logged-in user access to the keyboard's hidraw devices (vendor ID 3151):

```
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="3151", TAG+="uaccess"
```

To add it by hand, put that line in `/etc/udev/rules.d/70-fnky60.rules`, run `sudo udevadm control --reload && sudo udevadm trigger` and plug the keyboard in again.

## Troubleshooting

- **"Not connected" at the bottom of the sidebar:** check the udev rule (see [From source](#from-source)), and that `lsusb` shows `3151:5030` (or another `3151:` ID).
- **Values jump or writes fail:** close `iot_driver tui` / `iot_driver serve` and the web driver while the app runs. Two programs talking to the keyboard at once get in each other's way.
- **Open on a given page:** `FNKY60_PAGE=actuation fnky60` (overview, lighting, colors, actuation, snaptap, keymap, macros, settings).
- **Debugging:** debug builds (`cargo run`) also have `FNKY60_DEBUG=1`, which prints events, and `FNKY60_SELFTEST=<mode>`, checks that write only values the keyboard already has (see `self_test` in `src/ui/mod.rs`).

## Keyboard quirks

Things found on the FUN60 Ultra (firmware v306) that the app works around:

- The device database has the wrong matrix positions for the bottom-right keys. The measured ones are RAlt 59, Fn 65, Menu 71, RCtrl 77.
- The firmware keeps only 16 macro slots, and reading slot N returns slot N/2. So the app uses only the even slots 0–14, as Macro 1–8.
- Setting the key mode for all keys at once is ignored, so "all keys" Rapid Trigger goes key by key.

## Releasing

1. Bump `version` in `Cargo.toml`, commit and push.
2. `gh release create vX.Y.Z --notes "..."`. The [Release binary](.github/workflows/release.yml) workflow then builds the binary on Arch Linux and attaches `fnky60-X.Y.Z-x86_64.tar.gz` and its `.sha256` to the release. It stops if the tag and `Cargo.toml` disagree.
3. `packaging/aur/bump.sh X.Y.Z` puts the version and checksums in both PKGBUILDs ([`fnky60`](packaging/aur/fnky60/PKGBUILD) builds the tag, [`fnky60-bin`](packaging/aur/fnky60-bin/PKGBUILD) uses the release binary) and writes their `.SRCINFO`. Commit and push that: the installer reads the PKGBUILDs from here, so this is what makes the new version install. For the AUR, copy a package's folder into its AUR repository (`ssh://aur@aur.archlinux.org/fnky60-bin.git`) and push.

Builds with `FNKY60_PACKAGED=<package name>` set (both packages and the release binaries are) don't offer "Update now": they tell you to run the installer again instead. To test the binary build without a release, run the workflow by hand from the Actions tab; the tarball is kept as an artifact. `packaging/make-release-tarball.sh` does the same build locally.

## Credits

- The keyboard protocol comes from [monsgeek-akko-linux](https://github.com/echtzeit-solutions/monsgeek-akko-linux) by echtzeit-solutions.
- Made by [SailorMaya](https://github.com/SailorMaya) together with [Claude](https://claude.com/claude-code) (Anthropic), which wrote much of the code.

## License

[GPL-3.0-or-later](LICENSE), like the driver libraries it links.
