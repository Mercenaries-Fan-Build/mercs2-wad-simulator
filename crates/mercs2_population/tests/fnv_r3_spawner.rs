//! The exe's own bytes against the port's public items of `mercs2_population`, for the functions of job `r3_spawner`: how
//! the game builds its spawners. Each test reads the vectors file `mercs2_probe fn-vectors` wrote for one exe function
//! (`tests/fn_vectors/<va>*.yaml` -> `*.vec`), feeds every row's inputs to the port's item and compares every captured
//! output bit for bit.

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

    /// Every row of the file, after checking that each of them returned.
    pub fn rows(v: &Vectors) -> &[Case] {
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row of the exe run returned");
        assert!(!v.cases.is_empty());
        &v.cases
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The little-endian f32 at `off` of a captured buffer.
    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// Whether the word is a signalling NaN.
    pub fn signalling(w: u32) -> bool {
        w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0
    }

    /// Whether an f32 the exe wrote and one the port computed are the same, under the two allowances of main's brief
    /// (BRIEF_LANE.md): an invalid operation gives `0xFFC00000` on any x86 processor and `0x7FC00000` on the arm64
    /// machine the tests run on; and on a row whose inputs hold a signalling NaN (`quiet`), where the emulator keeps the
    /// bits a processor quiets, both NaNs are compared quieted.
    pub fn same_f32(exe: u32, port: u32, quiet: bool) -> bool {
        let q = |w: u32| if quiet && f32::from_bits(w).is_nan() { w | 0x0040_0000 } else { w };
        q(exe) == q(port) || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

use mercs2_population::runtime_spawner::{EffectTransform, RuntimeSpawner, SpawnOwner, SpawnTransform, StampedTransform};
use support::{float, load, rows, same_f32, signalling, word};

/// The RuntimeSpawner block the exe's functions take (0x94 bytes), mapped to the port's fields.
fn spawner_of(b: &[u8]) -> RuntimeSpawner {
    RuntimeSpawner {
        position: [float(b, 0x00), float(b, 0x04), float(b, 0x08)],
        rotation: [float(b, 0x10), float(b, 0x14), float(b, 0x18), float(b, 0x1C)],
        spawner_name: word(b, 0x20),
        owner: word(b, 0x24),
        hard_point: word(b, 0x28),
        unit_list: word(b, 0x2C),
        door: word(b, 0x30),
        squad_name: word(b, 0x34),
        wakeup_effect: word(b, 0x3C),
        unit: word(b, 0x40),
        released_unit: word(b, 0x50),
        unit_timer: float(b, 0x58),
        node_key: word(b, 0x48) as i32,
        seat: word(b, 0x4C) as i32,
        cycle: float(b, 0x5C),
        wakeup: float(b, 0x60),
        throttle: float(b, 0x64),
        throttle_acc: float(b, 0x68),
        seconds_per_cycle: float(b, 0x6C),
        escape_radius: float(b, 0x70),
        active_radius: float(b, 0x74),
        skip_chance: float(b, 0x78),
        not_active_chance: float(b, 0x7C),
        deactivate_chance: float(b, 0x80),
        ramp: float(b, 0x84),
        radius_type: b[0x88],
        state: b[0x89],
        spawner_type: b[0x8A],
        group: b[0x8B],
        path_count: b[0x8D],
        weighting: b[0x8E],
        max_skips: b[0x8F] as i8,
        max_no_skips: b[0x90] as i8,
        skip_run: b[0x91] as i8,
        no_skip_run: b[0x92] as i8,
        flags: b[0x93],
    }
}

/// The words of a 0x20-byte transform block as the port's answer writes it over `before`.
fn transform_words(t: &StampedTransform, before: &[u8]) -> [u32; 8] {
    let mut w: [u32; 8] = std::array::from_fn(|i| word(before, 4 * i));
    let EffectTransform { position, rotation } = t.at;
    for i in 0..3 {
        w[i] = position[i].to_bits();
    }
    w[3] = t.serial;
    for i in 0..4 {
        w[4 + i] = rotation[i].to_bits();
    }
    w
}

/// What the spec's two routines answer: the owner transform of `base` and the hardpoint matrix of `hp`; and the words
/// they record.
struct Owner<'a> {
    base: &'a [u8],
    hp: &'a [u8],
    log: [u32; 3],
}

impl SpawnOwner for Owner<'_> {
    fn owner_frame(&mut self, owner: u32) -> Option<StampedTransform> {
        self.log[0] = owner;
        (self.base[0] != 0).then(|| {
            let f = |off| float(self.base, off);
            StampedTransform {
                at: EffectTransform { position: [f(0x04), f(0x08), f(0x0C)], rotation: [f(0x14), f(0x18), f(0x1C), f(0x20)] },
                serial: word(self.base, 0x10),
            }
        })
    }
    fn hardpoint_matrix(&mut self, owner: u32, hash: u32) -> Option<[f32; 16]> {
        self.log[1] = owner;
        self.log[2] = hash;
        (word(self.hp, 0) != 0).then(|| std::array::from_fn(|i| float(self.hp, 4 + 4 * i)))
    }
}

/// `FUN_004E3CD0` with `0x665AF0` and `0x6886A0` answered from the case: `RuntimeSpawner::spawn_transform` on every row of
/// `004e3cd0.vec`: `al`, the whole transform block, and which of the two callees were asked with what.
#[test]
fn fn_004e3cd0_spawn_transform() {
    let v = load(include_str!("fn_vectors/004e3cd0.vec"), "0x004e3cd0");
    let (mut no_owner, mut path, mut ignore, mut missing, mut built) = (0, 0, 0, 0, 0);
    let mut payloads = 0;
    for c in rows(&v) {
        let (out, block, base, hp) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3]);
        let s = spawner_of(block);
        let mut world = Owner { base, hp, log: [0; 3] };
        let got = s.spawn_transform(word(out, 0x0C), &mut world);
        let (al, words) = match got {
            SpawnTransform::NoOwner => (0, std::array::from_fn(|i| word(out, 4 * i))),
            SpawnTransform::NoHardPoint(t) => (0, transform_words(&t, out)),
            SpawnTransform::Built(t) => (1, transform_words(&t, out)),
        };
        assert_eq!(c.output_u32(0) & 0xFF, al, "case {}: al", c.index);
        let quiet = out.chunks(4).chain(block[..0x20].chunks(4)).chain(base[4..].chunks(4)).chain(hp[4..].chunks(4)).any(|b| signalling(word(b, 0)));
        for (i, w) in words.iter().enumerate() {
            let exe = word(&c.outputs[1], 4 * i);
            // the word at +0x0C is an integer
            let same = if i == 3 { exe == *w } else { same_f32(exe, *w, quiet) };
            // Not compared bit for bit: a signalling NaN in the local position times a matrix of NaNs. The exe's
            // `D3DXVec3TransformNormal` keeps the matrix's NaN, `mercs2_core::d3dx::vec3_transform_normal` the
            // vector's. Both sides must still be NaN, and only the position words take this path.
            if !same && i < 3 && block[..12].chunks(4).any(|b| signalling(word(b, 0))) && f32::from_bits(exe).is_nan() {
                assert!(f32::from_bits(*w).is_nan(), "case {}: transform word {i}: exe {exe:#010x} port {w:#010x}", c.index);
                payloads += 1;
                continue;
            }
            assert!(same, "case {}: transform word {i}: exe {exe:#010x} port {w:#010x}", c.index);
        }
        for (i, w) in world.log.iter().enumerate() {
            assert_eq!(word(&c.outputs[2], 4 * i), *w, "case {}: callee word {i}", c.index);
        }
        assert_eq!(c.outputs[3], *block, "case {}: the spawner is not written", c.index);
        match got {
            SpawnTransform::NoOwner => no_owner += 1,
            SpawnTransform::NoHardPoint(_) => missing += 1,
            SpawnTransform::Built(_) if s.flags & 0x20 != 0 => path += 1,
            SpawnTransform::Built(_) if s.flags & 0x01 != 0 => ignore += 1,
            SpawnTransform::Built(_) => built += 1,
        }
    }
    assert!(payloads <= 3, "NaN words compared by NaN-ness only: {payloads}");
    assert!(no_owner > 0 && path > 0 && ignore > 0 && missing > 0 && built > 0, "{no_owner} {path} {ignore} {missing} {built}");
}
