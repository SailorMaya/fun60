# FUN60

A GTK 4 / libadwaita settings app for the MonsGeek FUN60 (Ultra) magnetic keyboard on Linux.

It talks to the keyboard through the libraries of
[monsgeek-akko-linux](https://github.com/echtzeit-solutions/monsgeek-akko-linux) (GPL-3.0),
pinned to a tested commit in `Cargo.toml`. No background server is needed.

## Status

| Page | State |
|---|---|
| Overview | model, firmware, connection, profile switch, polling rate, backups |
| Lighting | effect, brightness, speed, color, rainbow, with a preview |
| Actuation | actuation/release for all keys, Rapid Trigger, per-key actuation, live key travel |
| Settings | debounce, Windows/macOS mode, WASD swap, anti-mistouch, RT stability; sleep (read only) |
| Keymap | not yet |

Every write is read back from the keyboard; the app says when a value didn't stick.
All settings are backed up automatically once a day to `~/.local/share/fun60/backups/`.

Firmware updates are left out on purpose.

## Build

    cargo build --release
    ./target/release/fun60

Or `./install.sh` to install `fun60` and a menu entry into ~/.local.

Needs gtk4, libadwaita, hidapi, protobuf (protoc), alsa-lib, pipewire and clang to build,
plus a udev rule that gives your user access to the keyboard's hidraw devices
(VID 3151), for example:

    SUBSYSTEM=="hidraw", ATTRS{idVendor}=="3151", TAG+="uaccess"

Close `iot_driver tui` / `iot_driver serve` while the app runs: two programs
talking to the keyboard at once get in each other's way.

`FUN60_PAGE=actuation fun60` opens on a given page.

## License

GPL-3.0-or-later, as the driver libraries it links.
