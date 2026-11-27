//! Reading `gate_data/n13_atmosphere/A_capture.tsv` (written by
//! [`A_tables.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/atmosphere_lighting/gates/A_tables.py)):
//! `#` comment lines, then tab-separated `capture, kind[, slot], words`, the words space-separated as
//! eight hex digits. Kinds:
//!
//! - `L`: the live params `L = [[0xE7ADFC]+0x104]`, 0x1C0 bytes;
//! - `V`: view 1's `+0x260`, `+0x264`, `+0x950..+0x95C` (the light block's shadow range);
//! - `from`, `to`: the blend's buffers `0xDCD420` / `0xDCDFB0`, 0x380 bytes (record at `+0x10`, its
//!   colours as floats at `+0x300..+0x37C`);
//! - `atmo <slot>`, `light <slot>`: atmosphereData (7 rows) and globalLightData rows 0–10 of a ring slot;
//! - `t <slot>`: `live` when the live L built that slot, else the float32 lerp t whose look did;
//! - `t0`: the t that reproduces a mid-blend capture's live L.

use std::collections::HashMap;

pub const CAPTURES: [&str; 5] = ["NG", "CL", "MM", "WI", "MN"];

pub struct Table {
    lines: HashMap<(String, String, String), Vec<String>>,
}

impl Table {
    pub fn load() -> Table {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/n13_atmosphere/A_capture.tsv");
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let mut lines = HashMap::new();
        for l in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
            let f: Vec<&str> = l.split('\t').collect();
            let (key, rest) = match f[1] {
                "atmo" | "light" | "t" => ((f[0].to_string(), f[1].to_string(), f[2].to_string()), f[3]),
                _ => ((f[0].to_string(), f[1].to_string(), String::new()), f[2]),
            };
            assert!(lines.insert(key.clone(), rest.split(' ').map(str::to_string).collect()).is_none(), "{key:?} twice");
        }
        Table { lines }
    }

    /// A line's fields after its key, as written.
    pub fn raw(&self, cap: &str, kind: &str, slot: &str) -> &[String] {
        self.lines.get(&(cap.into(), kind.into(), slot.into())).unwrap_or_else(|| panic!("no {cap} {kind} {slot}"))
    }

    pub fn words(&self, cap: &str, kind: &str, slot: &str) -> Vec<u32> {
        self.raw(cap, kind, slot).iter().map(|s| u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{cap} {kind}: {s:?}: {e}"))).collect()
    }
}

/// The float at byte offset `byte` of a word list.
pub fn f(w: &[u32], byte: usize) -> f32 {
    f32::from_bits(w[byte / 4])
}

pub fn f4(w: &[u32], byte: usize) -> [f32; 4] {
    std::array::from_fn(|i| f(w, byte + 4 * i))
}
