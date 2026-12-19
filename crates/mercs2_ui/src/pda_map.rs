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
        // `0x60B442..0x60B49B`: no texture, an empty one, a hash of 0 or one of the five is not hoverable.
        let hoverable = texture.as_deref().is_some_and(|t| {
            let h = pandemic_hash_m2(t);
            !t.is_empty() && h != 0 && !UNHOVERABLE.iter().any(|n| pandemic_hash_m2(n) == h)
        });
        self.records.push(PdaBlip {
            name: blip.name.clone(),
            texture,
            x: blip.x,
            z: blip.z,
            stage: [0.0; 2],
            rotation: blip.rotation,
            clips: [None; 2],
            looked_up: false,
            sticky: blip.sticky,
            shown: false,
            hoverable,
        });
    }

    /// `0x60BF60`: `true` when a stored record of that name took the place and rotation (`0x60BEB0`), with nothing for the
    /// movie; `false` otherwise, after adding the blip when it is new. A `marker_mc` blip is never stored.
    pub fn update(&mut self, blip: &PdaBlipFields) -> bool {
        if blip.texture.eq_ignore_ascii_case(MARKER_TEXTURE) {
            return false;
        }
        // `0x60BEB0` answers false at once with no name; the binder always hands one.
        if let Some(r) = self.records.iter_mut().find(|r| r.name == blip.name) {
            r.x = blip.x;
            r.z = blip.z;
            r.rotation = blip.rotation;
            return true;
        }
        self.add(blip);
        false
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
