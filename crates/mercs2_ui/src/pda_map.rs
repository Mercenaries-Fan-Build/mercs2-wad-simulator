//! The PDA map's blip store `0x17BB288` and the state its per-frame driver (`0x60C080`, in the engine) keeps beside it
//! (`0x17BBA88..0x17BBAF8`). The bindings (`AddPdaMapBlips`, `UpdatePdaBlip`, `RemovePdaBlip`,
//! `RegisterForPdaUpdate`) change it at once; the driver places each record's clips in the map movie.

use std::collections::BTreeMap;

use mercs2_formats::hash::pandemic_hash_m2;

/// `cmp [store+0x800], 0x200` (`0x60B85A`): the records the store holds.
pub const PDA_BLIP_CAPACITY: usize = 0x200;
/// The intern table's entries (`cmp [table+0x1004], 0x200`, `0x24906AD`).
const TEXTURE_ENTRIES: usize = 0x200;
/// The intern table's name pool: the 0x200C-byte table (`0x60CDAB`) is the used count, this pool, the entry count, the
/// absent value and 0x200 values and keys.
const TEXTURE_POOL: usize = 0x1000;
/// The texture `UpdatePdaBlip` never stores and `AddPdaMapBlips` never adds (`0xBBBDDC`, compared with `_stricmp`).
pub const MARKER_TEXTURE: &str = "marker_mc";
/// The textures whose blips the hover never picks (`0x60B478..0x60B494`, by their hashes).
const UNHOVERABLE: [&str; 5] = ["player1_mc", "player2_mc", "marker_mc", "target1_mc", "target2_mc"];

/// One record, `0x60B430` (0x28 bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct PdaBlip {
    /// `+8`: field 1 of the script's table.
    pub name: String,
    /// `+0xC`: the interned texture; `None` when the intern table holds none for it.
    pub texture: Option<String>,
    /// `+0x10`, `+0x14`.
    pub x: f32,
    pub z: f32,
    /// `+0x18`, `+0x1C`: the point the hover measures, set by each placing (`0x60B5E8`).
    pub stage: [f32; 2],
    /// `+0x20`.
    pub rotation: f32,
    /// `+0`, `+4`: the record's clips in `iconsMaster_mc` and `iconsStickyMaster_mc`, as the engine's player names them.
    pub clips: [Option<usize>; 2],
    /// `+0x24`: the clips have been looked up.
    pub looked_up: bool,
    /// `+0x25`: field 13.
    pub sticky: bool,
    /// `+0x26`: the clips were last made visible.
    pub shown: bool,
    /// `+0x27`.
    pub hoverable: bool,
}

impl PdaBlip {
    /// `0x60B430`: a record with the clips not looked up, the texture's hover flag set from its name and `stage` zero. No
    /// texture, an empty one, a hash of 0 or one of the five in `UNHOVERABLE` clears the hover flag (`0x60B442..0x60B49B`).
    pub fn new(name: &str, texture: Option<String>, x: f32, z: f32, rotation: f32, sticky: bool) -> PdaBlip {
        let hoverable = texture.as_deref().is_some_and(|t| {
            let h = pandemic_hash_m2(t);
            !t.is_empty() && h != 0 && !UNHOVERABLE.iter().any(|n| pandemic_hash_m2(n) == h)
        });
        PdaBlip { name: name.to_string(), texture, x, z, stage: [0.0; 2], rotation, clips: [None; 2], looked_up: false, sticky, shown: false, hoverable }
    }
}

/// The fields of a blip the store keeps, from the script's table (`0x5BC8D0`).
#[derive(Clone, Debug, PartialEq)]
pub struct PdaBlipFields {
    pub name: String,
    pub texture: String,
    pub x: f32,
    pub z: f32,
    pub rotation: f32,
    pub sticky: bool,
}

/// The texture-name intern table at `[store+0x804]` (`0x60D0F0`, body `0x2490630`), by the names' hashes.
#[derive(Default)]
struct TextureTable {
    used: usize,
    names: BTreeMap<u32, String>,
}

impl TextureTable {
    /// Intern `name` and answer its hash; an empty name is hash 0 and nothing is added, as is a name the table has no room
    /// for (0x200 entries, or its text and terminator past the pool).
    fn intern(&mut self, name: &str) -> u32 {
        let hash = pandemic_hash_m2(name);
        if hash == 0 || self.names.contains_key(&hash) || self.names.len() >= TEXTURE_ENTRIES {
            return hash;
        }
        let size = name.len() + 1;
        if self.used + size >= TEXTURE_POOL {
            return hash;
        }
        self.used += size;
        self.names.insert(hash, name.to_string());
        hash
    }
}

/// What the driver reads from the map movie each frame (`0x17BBAC4..0x17BBAF4`), in f32 as the exe stores it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PdaMapFrame {
    /// `0x17BBAC4`, `0x17BBAC8`: `insidemap_mc`'s `_x`, `_y`.
    pub inside: [f32; 2],
    /// `0x17BBACC`, `0x17BBAD0`: `map_mc`'s `_xscale` × 0.01, both (the `_yscale` read is not used).
    pub scale: [f32; 2],
    /// `0x17BBAD4`, `0x17BBAD8`: `map_mc`'s `_x`, `_y`.
    pub map: [f32; 2],
    /// `0x17BBADC`, `0x17BBAE0`: the middle of the ranges.
    pub cursor: [f32; 2],
    /// `0x17BBAE4`, `0x17BBAE8`: `icons_mask_mc`'s `_x` and `_x + _width`.
    pub x_range: [f32; 2],
    /// `0x17BBAEC`, `0x17BBAF0`: `icons_mask_mc`'s `_y` and `_y + _height`.
    pub y_range: [f32; 2],
    /// `0x17BBAF4`: the icon header's `_visible`.
    pub header_visible: bool,
}

/// The store and the driver's state.
pub struct PdaMap {
    records: Vec<PdaBlip>,
    /// `[store+0x804]` (`0x17BBA8C`): made by the register, gone after the unregister.
    textures: Option<TextureTable>,
    /// `0x17BBA90`: the widget registered for the update.
    pub widget: Option<u64>,
    /// `0x17BBABC`: 0 off, 1 waiting for the map movie's clips, 2 placing.
    pub state: u32,
    /// `0x17BBA94..0x17BBAAC`: `map_mc`, `insidemap_mc`, `icons_mask_mc`, `iconsMaster_mc`, `iconsStickyMaster_mc`,
    /// `crosshair_mc`, the icon header.
    pub clips: [Option<usize>; 7],
    pub frame: PdaMapFrame,
    /// `0x17BBAF8`: the hovered record, -1 for none.
    pub hovered: i32,
}

/// `0x609450` (the static initialiser's reset): no records, no table, no widget, no clips, state 0, nothing hovered.
impl Default for PdaMap {
    fn default() -> Self {
        PdaMap { records: Vec::new(), textures: None, widget: None, state: 0, clips: [None; 7], frame: PdaMapFrame::default(), hovered: -1 }
    }
}

impl PdaMap {
    pub fn records(&self) -> &[PdaBlip] {
        &self.records
    }

    pub fn records_mut(&mut self) -> &mut [PdaBlip] {
        &mut self.records
    }

    /// `0x60CD90`: an active registration is dropped first; the widget is kept, the state is 1 and the intern table is new.
    pub fn register(&mut self, widget: u64) {
        if self.state != 0 {
            self.unregister();
        }
        self.widget = Some(widget);
        self.state = 1;
        self.textures = Some(TextureTable::default());
    }

    /// `0x60CCF0`: the intern table, the widget, the clips and every record go; nothing is hovered; the state is 0.
    pub fn unregister(&mut self) {
        self.textures = None;
        self.widget = None;
        self.clips = [None; 7];
        self.hovered = -1;
        self.records.clear();
        self.state = 0;
    }

    /// `0x60B840`: a new record, unless no intern table is made yet or the store is full.
    pub fn add(&mut self, blip: &PdaBlipFields) {
        let Some(table) = self.textures.as_mut() else { return };
        if self.records.len() >= PDA_BLIP_CAPACITY {
            return;
        }
        let hash = table.intern(&blip.texture);
        let texture = table.names.get(&hash).cloned();
        self.records.push(PdaBlip::new(&blip.name, texture, blip.x, blip.z, blip.rotation, blip.sticky));
    }

    /// `0x60BF60`: `true` when a stored record of that name took the place and rotation (`move_named`), with nothing for the
    /// movie; `false` otherwise, after adding the blip when it is new. A `marker_mc` blip is never stored.
    pub fn update(&mut self, blip: &PdaBlipFields) -> bool {
        if blip.texture.eq_ignore_ascii_case(MARKER_TEXTURE) {
            return false;
        }
        if self.move_named(Some(&blip.name), blip.x, blip.z, blip.rotation) {
            return true;
        }
        self.add(blip);
        false
    }

    /// `0x60BEB0`: the first record whose name equals `name` takes the place and rotation and the answer is `true`; no
    /// name, or no record of that name, answers `false` and changes nothing.
    pub fn move_named(&mut self, name: Option<&str>, x: f32, z: f32, rotation: f32) -> bool {
        let Some(name) = name else { return false };
        let Some(r) = self.records.iter_mut().find(|r| r.name == name) else { return false };
        r.x = x;
        r.z = z;
        r.rotation = rotation;
        true
    }

    /// `0x60BFF0` (body `0x28DC000`): the first record of that name goes and the rest move down. The hovered index is left
    /// as it is.
    pub fn remove(&mut self, name: &str) {
        if let Some(i) = self.records.iter().position(|r| r.name == name) {
            self.records.remove(i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blip(name: &str, texture: &str) -> PdaBlipFields {
        PdaBlipFields { name: name.into(), texture: texture.into(), x: 1.0, z: 2.0, rotation: 3.0, sticky: true }
    }

    #[test]
    fn the_unhoverable_textures_are_the_exe_hashes() {
        let hashes = UNHOVERABLE.map(pandemic_hash_m2);
        assert_eq!(hashes, [0xF906_6E06, 0x8134_58CB, 0x776F_3DAA, 0xA409_9B6E, 0xD866_3633]);
    }

    #[test]
    fn nothing_is_stored_before_the_register_and_the_store_caps() {
        let mut map = PdaMap::default();
        map.add(&blip("a", "icon_yellow_mc"));
        assert!(map.records().is_empty(), "no intern table before RegisterForPdaUpdate");
        map.register(7);
        for i in 0..PDA_BLIP_CAPACITY + 3 {
            map.add(&blip(&format!("b{i}"), "icon_yellow_mc"));
        }
        assert_eq!(map.records().len(), PDA_BLIP_CAPACITY);
        map.unregister();
        assert!(map.records().is_empty());
        assert_eq!((map.state, map.widget, map.hovered), (0, None, -1));
    }

    #[test]
    fn hoverable_follows_the_texture() {
        let mut map = PdaMap::default();
        map.register(1);
        map.add(&blip("p", "player1_mc"));
        map.add(&blip("e", ""));
        map.add(&blip("y", "icon_yellow_mc"));
        let hover: Vec<bool> = map.records().iter().map(|r| r.hoverable).collect();
        assert_eq!(hover, [false, false, true]);
        assert_eq!(map.records()[1].texture, None, "an empty name is hash 0 and never interned");
    }

    #[test]
    fn update_moves_a_stored_blip_adds_a_new_one_and_never_stores_the_marker() {
        let mut map = PdaMap::default();
        map.register(1);
        assert!(!map.update(&blip("m", "MARKER_MC")));
        assert!(map.records().is_empty());
        assert!(!map.update(&blip("a", "icon_yellow_mc")), "a new name is added and the movie told");
        let mut moved = blip("a", "other");
        moved.x = 9.0;
        assert!(map.update(&moved));
        assert_eq!((map.records().len(), map.records()[0].x, map.records()[0].texture.as_deref()), (1, 9.0, Some("icon_yellow_mc")));
    }

    #[test]
    fn remove_takes_the_first_of_a_name_and_shifts_the_rest() {
        let mut map = PdaMap::default();
        map.register(1);
        for n in ["a", "b", "a", "c"] {
            map.add(&blip(n, "icon_yellow_mc"));
        }
        map.records_mut()[2].clips = [Some(5), Some(6)];
        map.remove("a");
        let names: Vec<&str> = map.records().iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["b", "a", "c"]);
        assert_eq!(map.records()[1].clips, [Some(5), Some(6)], "a record's clips move with it");
        map.remove("zz");
        assert_eq!(map.records().len(), 3);
    }
}

/// The exe's own machine code for `0x60B430`, `0x60B840`, `0x60BEB0` and `0x60BF60`, run by `mercs2_probe fn-vectors` from the
/// specs in `tests/fn_vectors/`, against the items above.
#[cfg(test)]
mod fn_vectors_flash_pda_ui {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file, check it is for `function` and for the image above, and require every row to have returned.
    fn load(text: &str, function: &str, rows: usize) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), rows, "the rows of the vectors file");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}: {}", c.index, c.end, c.detail);
        }
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The UTF-16 string a buffer holds up to its NUL.
    fn wide(b: &[u8]) -> String {
        let units: Vec<u16> = b.chunks(2).map(|p| u16::from_le_bytes([p[0], p[1]])).take_while(|&u| u != 0).collect();
        String::from_utf16(&units).expect("the vectors' names are valid UTF-16")
    }

    /// The ASCII string a buffer holds up to its NUL.
    fn cstr(b: &[u8]) -> String {
        String::from_utf8(b.iter().copied().take_while(|&c| c != 0).collect()).expect("the vectors' textures are ASCII")
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_signalling(bits: u32) -> bool {
        (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0 && (bits & 0x0040_0000) == 0
    }

    /// The signalling-NaN rule (main, 2026-12-21): the harness keeps a signalling NaN's bits through `fld` / `fstp`, and a real
    /// x87 quiets it at the load (Intel's manual, INFERRED here; the port follows the processor). On a row with a
    /// signalling-NaN input, NaN outputs on both sides get the top mantissa bit set before they are compared.
    fn same_bits(snan_row: bool, exe: u32, port: u32) -> bool {
        let quiet = |b: u32| if f32::from_bits(b).is_nan() && snan_row { b | 0x0040_0000 } else { b };
        quiet(exe) == quiet(port)
    }

    fn fields(name: &str, texture: &str, x: u32, z: u32, rotation: u32, sticky: bool) -> PdaBlipFields {
        PdaBlipFields { name: name.into(), texture: texture.into(), x: f32::from_bits(x), z: f32::from_bits(z), rotation: f32::from_bits(rotation), sticky }
    }

    /// Every byte of a 0x28-byte record the exe wrote or left, against the port's record. The pointers at `+8` and `+0xC` are
    /// emulator addresses: the name's is non-zero, the texture's is non-zero exactly when the port holds a texture.
    fn assert_record(case: u32, exe: &[u8], port: &PdaBlip, snan_row: bool) {
        assert_eq!(exe.len(), 0x28, "case {case}: record size");
        assert_eq!(port.clips, [None; 2], "case {case}: clips");
        assert_eq!((word(exe, 0), word(exe, 4)), (0, 0), "case {case}: +0 +4");
        assert_ne!(word(exe, 8), 0, "case {case}: +8 the name pointer");
        assert_eq!(word(exe, 0xC) != 0, port.texture.is_some(), "case {case}: +0xC the texture pointer");
        assert!(same_bits(snan_row, word(exe, 0x10), port.x.to_bits()), "case {case}: x {:#x} vs {:#x}", word(exe, 0x10), port.x.to_bits());
        assert!(same_bits(snan_row, word(exe, 0x14), port.z.to_bits()), "case {case}: z");
        assert_eq!(word(exe, 0x18), port.stage[0].to_bits(), "case {case}: stage x");
        assert_eq!(word(exe, 0x1C), port.stage[1].to_bits(), "case {case}: stage z");
        assert!(same_bits(snan_row, word(exe, 0x20), port.rotation.to_bits()), "case {case}: rotation");
        assert_eq!(exe[0x24] != 0, port.looked_up, "case {case}: +0x24");
        assert_eq!(exe[0x25] != 0, port.sticky, "case {case}: +0x25");
        assert_eq!(exe[0x26] != 0, port.shown, "case {case}: +0x26");
        assert_eq!(exe[0x27] != 0, port.hoverable, "case {case}: +0x27");
        for k in [0x24, 0x25, 0x26, 0x27] {
            assert!(exe[k] <= 1, "case {case}: byte {k:#x} is a flag");
        }
    }

    /// A store of `count` records named `names[i]` with the places in the case's record buffers, as the exe's spec lays it
    /// out; `table_present` false drops the intern table afterwards, as a store before the register.
    fn store_of(c: &Case, recs: usize, names: usize, count: usize, table_present: bool) -> PdaMap {
        let mut map = PdaMap::default();
        map.register(1);
        for i in 0..count {
            let rec = &c.inputs[recs + i];
            map.add(&fields(&wide(&c.inputs[names + i]), "", word(rec, 0x10), word(rec, 0x14), word(rec, 0x20), false));
        }
        if !table_present {
            map.textures = None;
        }
        map
    }

    /// The table's used count and entry count, and its pool, against the port's intern table.
    fn assert_table(case: u32, exe: &[u8], before: &[u8], map: &PdaMap, touched: bool) {
        match (&map.textures, touched) {
            (Some(t), true) => {
                assert_eq!(word(exe, 0) as usize, t.used, "case {case}: table used");
                assert_eq!(word(exe, 0x1004) as usize, t.names.len(), "case {case}: table entries");
                let pool: Vec<u8> = t.names.values().flat_map(|n| n.bytes().chain([0])).collect();
                assert_eq!(&exe[4..4 + t.used], &pool[..], "case {case}: table pool");
            }
            _ => assert_eq!(exe, before, "case {case}: the table is not touched"),
        }
    }

    /// `0x609450`: the globals the exe resets, against `PdaMap::default()`. The exe also writes `0x17BBAB0` (an eighth slot after
    /// the seven clips) and `0x17BBAC0` (`0x17D4`), which the port holds no field for.
    #[test]
    fn fn_00609450_pda_globals_reset_is_the_default_map() {
        let v = load(include_str!("../tests/fn_vectors/00609450.vec"), "0x00609450", 3);
        for c in &v.cases {
            let map = PdaMap::default();
            let count = word(&c.inputs[0], 0x800) as usize;
            assert_eq!(c.output_u32(0), 0x017B_B288, "case {}: the store's address", c.index);
            let g = &c.outputs[1];
            assert_eq!(word(g, 0x800) as usize, map.records.len(), "case {}: count", c.index);
            assert_eq!(word(g, 0x804) != 0, map.textures.is_some(), "case {}: table", c.index);
            assert_eq!(word(g, 0x808) as u64, map.widget.unwrap_or(0), "case {}: widget", c.index);
            for (i, clip) in map.clips.iter().enumerate() {
                assert_eq!(word(g, 0x80C + 4 * i) as usize, clip.unwrap_or(0), "case {}: clip {i}", c.index);
            }
            assert_eq!(word(g, 0x828), 0, "case {}: 0x17BBAB0", c.index);
            assert_eq!(word(g, 0x834), map.state, "case {}: state", c.index);
            assert_eq!(word(g, 0x838), 0x17D4, "case {}: 0x17BBAC0", c.index);
            assert_eq!(word(g, 0x870) as i32, map.hovered, "case {}: hovered", c.index);
            // The exe zeroes the count before it calls the unregister, so that loop has no pass and no slot is cleared; only
            // the table is freed.
            assert!(count <= 2, "case {}: the spec's counts", c.index);
            for i in 0..2 {
                assert_eq!(word(g, 4 * i), word(&c.inputs[0], 4 * i), "case {}: store slot {i}", c.index);
            }
            assert_eq!(word(&c.outputs[2], 0), 1, "case {}: one free, the table", c.index);
        }
    }

    /// `0x60B430`: the record's words and flag bytes.
    #[test]
    fn fn_0060b430_pda_blip_new() {
        let v = load(include_str!("../tests/fn_vectors/0060b430.vec"), "0x0060b430", 14);
        for c in &v.cases {
            let texture = (!c.inputs[1].is_empty()).then(|| cstr(&c.inputs[1]));
            let (x, z, rotation) = (c.input_u32(3), c.input_u32(4), c.input_u32(5));
            let sticky = c.input_u32(6);
            assert!(sticky <= 1, "the port's flag is a bool");
            let blip = PdaBlip::new(&wide(&c.inputs[0]), texture, f32::from_bits(x), f32::from_bits(z), f32::from_bits(rotation), sticky != 0);
            assert_record(c.index, &c.outputs[0], &blip, false);
        }
    }

    /// `0x60BEB0`: the move by name, the answer and the three words.
    #[test]
    fn fn_0060beb0_pda_move_named() {
        let v = load(include_str!("../tests/fn_vectors/0060beb0.vec"), "0x0060beb0", 17);
        for c in &v.cases {
            let count = word(&c.inputs[1], 0x800) as usize;
            let name = (!c.inputs[0].is_empty()).then(|| wide(&c.inputs[0]));
            let mut map = store_of(c, 5, 8, count, true);
            let moved = map.move_named(name.as_deref(), f32::from_bits(c.input_u32(2)), f32::from_bits(c.input_u32(3)), f32::from_bits(c.input_u32(4)));
            assert_eq!(moved, c.output_u32(0) & 0xFF == 1, "case {}: the answer", c.index);
            assert!(c.output_u32(0) & 0xFF <= 1, "case {}: al is a flag", c.index);
            assert_eq!(c.outputs[1], c.inputs[1], "case {}: the store is not written", c.index);
            for i in 0..3 {
                if i < count {
                    assert_record(c.index, &c.outputs[2 + i], &map.records()[i], false);
                    assert_eq!(map.records()[i].name, wide(&c.inputs[8 + i]), "case {}: name {i}", c.index);
                } else {
                    assert_eq!(c.outputs[2 + i], c.inputs[5 + i], "case {}: record {i} past the count is not touched", c.index);
                }
            }
        }
    }

    /// `0x60B840`: the add, the store's count and slot, the record, the intern table and the free of the name on a full store.
    #[test]
    fn fn_0060b840_pda_add() {
        let v = load(include_str!("../tests/fn_vectors/0060b840.vec"), "0x0060b840", 20);
        for c in &v.cases {
            let count = word(&c.inputs[0], 0x800) as usize;
            let table_present = word(&c.inputs[0], 0x804) != 0;
            let (x, z, rotation) = (c.input_u32(3), c.input_u32(4), c.input_u32(5));
            let snan_row = [x, z, rotation].into_iter().any(is_signalling);
            let texture = if c.inputs[2].is_empty() { String::new() } else { cstr(&c.inputs[2]) };
            let mut map = PdaMap::default();
            map.register(1);
            for i in 0..count.min(PDA_BLIP_CAPACITY) {
                map.add(&fields(&format!("p{i}"), "", 0, 0, 0, false));
            }
            if !table_present {
                map.textures = None;
            }
            let before = map.records().len();
            map.add(&fields(&wide(&c.inputs[1]), &texture, x, z, rotation, c.input_u32(6) != 0));
            let added = map.records().len() > before;
            let store = &c.outputs[0];
            assert_eq!(word(store, 0x800) as usize, count + usize::from(added), "case {}: the count", c.index);
            assert_eq!(added, table_present && count < PDA_BLIP_CAPACITY, "case {}: added", c.index);
            for (i, (a, b)) in store.iter().zip(&c.inputs[0]).enumerate() {
                let slot = (4 * count..4 * count + 4).contains(&i) && added;
                if !(slot || (0x800..0x804).contains(&i)) {
                    assert_eq!(a, b, "case {}: store byte {i:#x} is not written", c.index);
                }
            }
            if added {
                assert_ne!(word(store, 4 * count), 0, "case {}: the record's slot", c.index);
                assert_record(c.index, &c.outputs[2], map.records().last().expect("added"), snan_row);
            }
            assert_table(c.index, &c.outputs[1], &c.inputs[7], &map, table_present && count < PDA_BLIP_CAPACITY);
            let freed = word(&c.outputs[3], 0);
            assert_eq!(freed, u32::from(table_present && count >= PDA_BLIP_CAPACITY), "case {}: the name is freed on a full store", c.index);
            if freed == 1 {
                assert_ne!(word(&c.outputs[3], 12), 0, "case {}: the freed pointer is the name", c.index);
            }
        }
    }

    /// `0x60BF60`: the marker check, the move, the add and the answer.
    #[test]
    fn fn_0060bf60_pda_update() {
        let v = load(include_str!("../tests/fn_vectors/0060bf60.vec"), "0x0060bf60", 15);
        for c in &v.cases {
            let count = word(&c.inputs[1], 0x800) as usize;
            let table_present = word(&c.inputs[1], 0x804) != 0;
            let (x, z, rotation) = (c.input_u32(3), c.input_u32(4), c.input_u32(5));
            let snan_row = [x, z, rotation].into_iter().any(is_signalling);
            let texture = cstr(&c.inputs[0]);
            let mut map = store_of(c, 7, 10, count, table_present);
            let blip = fields(&wide(&c.inputs[2]), &texture, x, z, rotation, c.input_u32(6) != 0);
            let moved = map.update(&blip);
            assert_eq!(c.output_u32(0) & 0xFF, u32::from(moved), "case {}: the answer", c.index);
            let added = map.records().len() > count;
            let store = &c.outputs[1];
            assert_eq!(word(store, 0x800) as usize, count + usize::from(added), "case {}: the count", c.index);
            for (i, (a, b)) in store.iter().zip(&c.inputs[1]).enumerate() {
                let slot = (4 * count..4 * count + 4).contains(&i) && added;
                if !(slot || (0x800..0x804).contains(&i)) {
                    assert_eq!(a, b, "case {}: store byte {i:#x} is not written", c.index);
                }
            }
            for i in 0..3 {
                if i < count {
                    assert_record(c.index, &c.outputs[2 + i], &map.records()[i], snan_row);
                } else {
                    assert_eq!(c.outputs[2 + i], c.inputs[7 + i], "case {}: record {i} past the count is not touched", c.index);
                }
            }
            if added {
                assert_ne!(word(store, 4 * count), 0, "case {}: the record's slot", c.index);
                assert_record(c.index, &c.outputs[6], map.records().last().expect("added"), snan_row);
            }
            let interned = table_present && !texture.eq_ignore_ascii_case(MARKER_TEXTURE) && !moved;
            assert_table(c.index, &c.outputs[5], &c.inputs[13], &map, interned);
        }
    }
}
