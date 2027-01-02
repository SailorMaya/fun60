//! Physical layout of the FUN60 (61 keys, ANSI 60%).
//!
//! `name` is the key's name in the device database's matrix table, which is how a
//! drawn key is matched to its matrix position. On the magnetic FUN60, Fn is a
//! magnetic key with a position of its own (see `device::fix_key_names`).

pub struct KeyDef {
    pub label: &'static str,
    pub name: &'static str,
    /// Width in key units (1u = a letter key).
    pub width: f64,
}

const fn k(label: &'static str, name: &'static str, width: f64) -> KeyDef {
    KeyDef { label, name, width }
}

pub const ROW_UNITS: f64 = 15.0;

pub const ROWS: [&[KeyDef]; 5] = [
    &[
        k("Esc", "Esc", 1.0),
        k("1", "1", 1.0),
        k("2", "2", 1.0),
        k("3", "3", 1.0),
        k("4", "4", 1.0),
        k("5", "5", 1.0),
        k("6", "6", 1.0),
        k("7", "7", 1.0),
        k("8", "8", 1.0),
        k("9", "9", 1.0),
        k("0", "0", 1.0),
        k("-", "-", 1.0),
        k("=", "=", 1.0),
        k("Backspace", "Backspace", 2.0),
    ],
    &[
        k("Tab", "Tab", 1.5),
        k("Q", "Q", 1.0),
        k("W", "W", 1.0),
        k("E", "E", 1.0),
        k("R", "R", 1.0),
        k("T", "T", 1.0),
        k("Y", "Y", 1.0),
        k("U", "U", 1.0),
        k("I", "I", 1.0),
        k("O", "O", 1.0),
        k("P", "P", 1.0),
        k("[", "[", 1.0),
        k("]", "]", 1.0),
        k("\\", "\\", 1.5),
    ],
    &[
        k("Caps", "CapsLock", 1.75),
        k("A", "A", 1.0),
        k("S", "S", 1.0),
        k("D", "D", 1.0),
        k("F", "F", 1.0),
        k("G", "G", 1.0),
        k("H", "H", 1.0),
        k("J", "J", 1.0),
        k("K", "K", 1.0),
        k("L", "L", 1.0),
        k(";", ";", 1.0),
        k("'", "'", 1.0),
        k("Enter", "Enter", 2.25),
    ],
    &[
        k("Shift", "LShift", 2.25),
        k("Z", "Z", 1.0),
        k("X", "X", 1.0),
        k("C", "C", 1.0),
        k("V", "V", 1.0),
        k("B", "B", 1.0),
        k("N", "N", 1.0),
        k("M", "M", 1.0),
        k(",", ",", 1.0),
        k(".", ".", 1.0),
        k("/", "/", 1.0),
        k("Shift", "RShift", 2.75),
    ],
    &[
        k("Ctrl", "LCtrl", 1.25),
        k("Win", "LMeta", 1.25),
        k("Alt", "LAlt", 1.25),
        k("Space", "Space", 6.25),
        k("Alt", "RAlt", 1.25),
        k("Fn", "Fn", 1.25),
        k("Menu", "Application", 1.25),
        k("Ctrl", "RCtrl", 1.25),
    ],
];

/// One drawn key, flattened, with its matrix position if the keyboard has one.
pub struct PlacedKey {
    pub def: &'static KeyDef,
    pub row: usize,
    /// Left edge in key units.
    pub x: f64,
    pub pos: Option<u8>,
}

pub fn place(key_names: &[String]) -> Vec<PlacedKey> {
    let mut out = Vec::new();
    for (row, keys) in ROWS.iter().enumerate() {
        let mut x = 0.0;
        for def in keys.iter() {
            let pos = key_names.iter().position(|n| n == def.name).map(|p| p as u8);
            out.push(PlacedKey { def, row, x, pos });
            x += def.width;
        }
    }
    out
}
