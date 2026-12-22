//! Exe functions of the audio crate's infill list `i2_audio_01` against the exe's own bytes: each test reads the vectors
//! file `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the
//! same inputs to the port's item that does the function's work, and compares every captured output bit for bit.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
}

use support::{load, returned};

/// `0x5FABE0`: with the gate byte non-zero the value reaches the sound object's `+0x30`, the player's `+0x15C`, and the
/// player's change byte `+0x15D` becomes 1; with the gate zero nothing is written. The port's
/// [`write_pause_bytes`](mercs2_audio::engine::write_pause_bytes) runs on the exe's two buffers; each is compared whole.
#[test]
fn fn_005fabe0_write_pause_bytes() {
    use mercs2_audio::engine::write_pause_bytes;
    let v = load(include_str!("fn_vectors/005fabe0.vec"), "0x005fabe0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut on, mut off) = (0, 0);
    for c in ok {
        let value = c.inputs[0][0];
        let gate = c.inputs[2][0];
        let mut sound = c.inputs[1].clone();
        let mut player = c.inputs[3].clone();
        let (mut sp, mut pp, mut pc) = (sound[0x30], player[0x15C], player[0x15D]);
        write_pause_bytes(gate != 0, value, &mut sp, &mut pp, &mut pc);
        sound[0x30] = sp;
        player[0x15C] = pp;
        player[0x15D] = pc;
        assert_eq!(c.outputs[0], sound, "case {} sound object", c.index);
        assert_eq!(c.outputs[1], player, "case {} player", c.index);
        if gate != 0 {
            on += 1;
        } else {
            off += 1;
        }
    }
    assert!(on > 0 && off > 0, "both branches: {on} on, {off} off");
}

/// `0x5FB6D0` (its body `0x5FB6D5`, through the splice `0x4B1126`): the material's whole number turned to a float and
/// multiplied by the scale at `[0x198E184]`, which the first call sets to 0.2 with the guard at `[0x198E188]`. With the guard
/// clear the port's [`surface_level`](mercs2_audio::vehicle_engine::surface_level) is the whole answer and the guard and scale the exe left
/// are compared; with the guard set the exe uses the scale it was given and the port's [`surface_steps`](mercs2_audio::vehicle_engine::surface_steps)
/// times that scale is compared.
#[test]
fn fn_005fb6d0_surface_level() {
    use mercs2_audio::vehicle_engine::{surface_level, surface_steps};
    let v = load(include_str!("fn_vectors/005fb6d0.vec"), "0x005fb6d0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut fresh, mut set) = (0, 0);
    for c in ok {
        let material = support::word(&c.inputs[0], 0);
        let guard = support::word(&c.inputs[1], 0);
        let scale = f32::from_bits(support::word(&c.inputs[2], 0));
        let (want_x, want_guard, want_scale) = (c.output_u32(0), c.output_u32(1), c.output_u32(2));
        if guard & 1 == 0 {
            assert_eq!(surface_level(material).to_bits(), want_x, "case {} material {material:08X}", c.index);
            assert_eq!(want_guard, guard | 1, "case {} guard", c.index);
            assert_eq!(want_scale, 0.2f32.to_bits(), "case {} scale", c.index);
            fresh += 1;
        } else {
            assert_eq!((surface_steps(material) * scale).to_bits(), want_x, "case {} material {material:08X}", c.index);
            assert_eq!((want_guard, want_scale), (guard, scale.to_bits()), "case {} state unchanged", c.index);
            set += 1;
        }
    }
    assert!(fresh > 0 && set > 0, "{fresh} fresh, {set} set");
}

/// `0x82DDC0`: the entry-position count of the first MusicMarkers record whose hash is the cue's, 0 when none. The table
/// the exe read (its bytes, as the spec built them) goes through the port's own parser, and
/// [`MusicMarkers::entry_count`](mercs2_audio::decks::MusicMarkers::entry_count) answers for the same hash.
#[test]
fn fn_0082ddc0_entry_count() {
    use mercs2_audio::decks::MusicMarkers;
    let v = load(include_str!("fn_vectors/0082ddc0.vec"), "0x0082ddc0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut found, mut missing, mut empty) = (0, 0, 0);
    for c in ok {
        let hash = support::word(&c.inputs[1], 0);
        let table = &c.inputs[2];
        let markers = MusicMarkers::parse(table).expect("the spec's table parses");
        let got = markers.entry_count(hash);
        assert_eq!(got, c.output_u32(0), "case {} hash {hash:08X} n {}", c.index, support::word(table, 4));
        if support::word(table, 4) == 0 {
            empty += 1;
        } else if c.output_u32(0) > 0 {
            found += 1;
        } else {
            missing += 1;
        }
    }
    assert!(found > 0 && missing > 0 && empty > 0, "{found} found, {missing} missing or zero-entry, {empty} empty tables");
}
