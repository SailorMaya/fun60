# FUN60

A GTK 4 / libadwaita settings app for the MonsGeek FUN60 (Ultra) magnetic keyboard on Linux.

It talks to the keyboard through the libraries of
[monsgeek-akko-linux](https://github.com/echtzeit-solutions/monsgeek-akko-linux) (GPL-3.0),
pinned to a tested commit in `Cargo.toml`. No background server is needed.

## Status

| Page | What it does |
|---|---|
| Overview | model, firmware, connection, profile switch, polling rate, backups, restore |
| Lighting | effect, brightness, speed, color, rainbow, with a preview |
| Key colors | paint keys and save them in one of the 5 color slots, show a slot |
| Actuation | actuation/release for all keys, Rapid Trigger, per-key actuation, live key travel |
| Snap-Tap | pair keys so only the last pressed of the two counts |
| Keymap | base and Fn layer, any key, media or firmware action; back to the keycap |
| Macros | record keys or type text, 50 slots, put a macro on a key |
| Settings | debounce, Windows/macOS mode, WASD swap, anti-mistouch, RT stability, sleep timers, factory reset |

Every write is read back from the keyboard; the app says when a value didn't stick.
After a key change the whole key table is compared, so a change to any other key shows up.
The Fn key can't be changed on the base layer, so the Fn layer can't be lost.

Backups (automatic once a day, or "Back up now") go to `~/.local/share/fun60/backups/`
and include the key tables, the 5 color slots and the 50 macros. Restore compares a
backup with the keyboard, lists every difference and writes only those. A factory
reset makes a backup first.

Not in the app (yet): calibration, Dynamic Keystroke, per-key Rapid Trigger distances.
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

`FUN60_PAGE=actuation fun60` opens on a given page. Debug builds also have
`FUN60_DEBUG=1` (print events) and `FUN60_SELFTEST=<mode>` checks that write
values the keyboard already has (see `self_test` in `src/ui/mod.rs`).

## License

GPL-3.0-or-later, as the driver libraries it links.
