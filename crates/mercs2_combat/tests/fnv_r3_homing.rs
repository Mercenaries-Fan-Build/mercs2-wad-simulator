//! The guided missile's functions against the exe's own bytes (`mercs2_probe fn-vectors`).

use mercs2_combat::components::{RuntimeHomingProjectile, WeaponFrame};
use mercs2_combat::homing::{aim_point, aim_source, step_missile, AimSourceHost, HomingHost, HomingTargetCache};
use mercs2_combat::projectile::point_in_play;
use mercs2_combat::round_spawn::KillRecord;
use mercs2_core::hibernation::{Viewer, MAX_VIEWERS};
use mercs2_combat::stats::{HomingStats, HomingTarget};

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    pub const IMAGE: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("the vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert!(v.header("image_sha256").is_some_and(|h| h.starts_with(IMAGE)), "not the pc-v10 image");
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
        }
        v
    }

    /// Input `name` of a case, found in the header's `args` list (`out` arguments have no input).
    pub fn input<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        let args = v.header("args").expect("an args header");
        let i = args
            .split(',')
            .position(|a| a.split_once(':').is_some_and(|(n, _)| n == name))
            .unwrap_or_else(|| panic!("no argument {name}"));
        &c.inputs[i]
    }

    pub fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
    }

    pub fn f32_at(b: &[u8], at: usize) -> f32 {
        f32::from_bits(u32_at(b, at))
    }

    pub fn floats<const N: usize>(b: &[u8], at: usize) -> [f32; N] {
        std::array::from_fn(|i| f32_at(b, at + 4 * i))
    }

    /// Word-for-word equality. The one allowance: an invalid operation gives `0xFFC00000` on x86 and
    /// `0x7FC00000` on the arm64 machine the tests run on, so that pair, that way round, is equal.
    pub fn assert_words(exe: &[u8], port: &[u8], what: &str) {
        assert_eq!(exe.len(), port.len(), "{what}");
        for i in (0..exe.len()).step_by(4) {
            let (e, p) = (u32_at(exe, i), u32_at(port, i));
            if !(e == 0xFFC0_0000 && p == 0x7FC0_0000) {
                assert_eq!(p, e, "{what} +{i:#x}: port {p:#010x}, exe {e:#010x}");
            }
        }
    }
}

use support::{assert_words, f32_at, floats, input, load, u32_at};

fn frame_of(b: &[u8], at: usize) -> WeaponFrame {
    WeaponFrame { pos: floats(b, at), stamp: u32_at(b, at + 12), quat: floats(b, at + 16) }
}

fn frame_bytes(f: &WeaponFrame) -> Vec<u8> {
    let mut b = Vec::new();
    f.pos.iter().for_each(|x| b.extend_from_slice(&x.to_le_bytes()));
    b.extend_from_slice(&f.stamp.to_le_bytes());
    f.quat.iter().for_each(|x| b.extend_from_slice(&x.to_le_bytes()));
    b
}

fn row_of(b: &[u8]) -> RuntimeHomingProjectile {
    RuntimeHomingProjectile {
        round: u32_at(b, 0x04),
        turn_rate: f32_at(b, 0x20),
        radius: f32_at(b, 0x24),
        lose_angle: f32_at(b, 0x28),
        weapon: u32_at(b, 0x2C),
        target: u32_at(b, 0x30),
        part: u32_at(b, 0x34),
        aim: floats(b, 0x38),
        age: f32_at(b, 0x4C),
        flags: b[0x54],
    }
}

/// The fake world of one case, as the spec lays it out.
struct Host {
    round: WeaponFrame,
    target_frame: WeaponFrame,
    bounds: [[f32; 3]; 2],
    has_box: bool,
    has_record: bool,
    weapon_row: Option<[f32; 3]>,
    count: u32,
    cache: Option<HomingTargetCache>,
    idx_found: bool,
    node: Option<[f32; 3]>,
    named: u32,
    kills: Vec<KillRecord>,
    releases: Vec<u32>,
    /// The spec's `asked` words: the call sequence, its value at the kill and at the release, and the keys given to
    /// the weapon's row, the target's row, the target's record and the box lookups.
    asked: [u32; 7],
}

impl HomingHost for Host {
    fn round_frame(&mut self, round: u32) -> Result<&mut WeaponFrame, String> {
        assert_eq!(round, 0x4001);
        Ok(&mut self.round)
    }
    fn weapon_aim(&mut self, weapon: u32) -> Result<Option<[f32; 3]>, String> {
        self.asked[3] = weapon;
        Ok(self.weapon_row)
    }
    fn weapon_missile_lost(&mut self, weapon: u32) -> Result<(), String> {
        assert_eq!(weapon, 0x5001);
        self.count = self.count.wrapping_sub(1);
        Ok(())
    }
    fn target_cache(&mut self, target: u32) -> Result<Option<HomingTargetCache>, String> {
        self.asked[4] = target;
        Ok(self.cache)
    }
    fn target_box(&mut self, key: u32) -> Result<Option<[[f32; 3]; 2]>, String> {
        let (expected, found) = match self.cache {
            Some(c) => (c.model_key, true),
            None => (7, self.idx_found),
        };
        assert_eq!(key, expected);
        if self.cache.is_none() {
            self.asked[6] = key;
        }
        Ok((found && self.has_box).then_some(self.bounds))
    }
    fn target_frame(&mut self, key: u32) -> Result<Option<WeaponFrame>, String> {
        let (expected, found) = match self.cache {
            Some(c) => (c.frame_key, true),
            None => (7, self.has_record),
        };
        assert_eq!(key, expected);
        if self.cache.is_none() {
            self.asked[5] = key;
        }
        Ok(found.then_some(self.target_frame))
    }
    fn part_position(&mut self, _key: u32, _frame: &WeaponFrame, name: u32) -> Result<Option<[f32; 3]>, String> {
        self.named = name;
        Ok(self.node)
    }
    fn kill(&mut self, record: KillRecord) -> Result<(), String> {
        self.asked[0] += 1;
        self.asked[1] = self.asked[0];
        self.kills.push(record);
        Ok(())
    }
    fn release(&mut self, round: u32) -> Result<(), String> {
        self.asked[0] += 1;
        self.asked[2] = self.asked[0];
        self.releases.push(round);
        Ok(())
    }
}

/// The fake launcher of one `0x52ED00` case.
struct Launcher {
    view: Option<([f32; 3], [f32; 3])>,
    handle: (u32, u32),
    node: Option<[f32; 16]>,
    xform: Option<([f32; 3], [f32; 4])>,
    /// The spec's `asked` words: the weapon given to the record lookup, the view key, the node name and the weapon
    /// given to the transform lookup.
    asked: [u32; 4],
}

impl AimSourceHost for Launcher {
    fn view(&mut self, key: u32) -> Result<Option<([f32; 3], [f32; 3])>, String> {
        self.asked[1] = key;
        Ok(self.view)
    }
    fn weapon_handle(&mut self, weapon: u32) -> Result<(u32, u32), String> {
        self.asked[0] = weapon;
        Ok(self.handle)
    }
    fn node_matrix(&mut self, key: u32, name: u32) -> Result<Option<[f32; 16]>, String> {
        assert_eq!(key, self.handle.0);
        self.asked[2] = name;
        Ok(self.node)
    }
    fn transform(&mut self, weapon: u32) -> Result<Option<([f32; 3], [f32; 4])>, String> {
        self.asked[3] = weapon;
        Ok(self.xform)
    }
}

#[test]
fn fn_0052ed00_aim_source() {
    let v = load(include_str!("fn_vectors/0052ed00.vec"), "0x0052ed00");
    for c in &v.cases {
        let get = |name: &str| input(&v, c, name);
        let (answers, node, xform, rwp, object) = (get("answers"), get("node"), get("xform"), get("rwp"), get("object"));
        // The probe's hit reads the pool's one entry, its miss the default entry at 0x00DF9C0C.
        let entry = if u32_at(answers, 0) == 0 { get("entry") } else { get("fallback") };
        let mut matrix = [0.0f32; 16];
        matrix[8..12].copy_from_slice(&floats::<4>(node, 0));
        matrix[12..16].copy_from_slice(&floats::<4>(node, 16));
        let mut host = Launcher {
            view: (u32_at(entry, 0) != 0).then(|| (floats(object, 0x130), floats(object, 0x13C))),
            handle: (u32_at(rwp, 0x04), u32_at(rwp, 0x34)),
            node: (u32_at(answers, 4) != 0).then_some(matrix),
            xform: (u32_at(answers, 8) != 0).then(|| (floats(xform, 0), floats(xform, 16))),
            asked: [0; 4],
        };
        let (pos, dir) = aim_source(&mut host, u32_at(get("record"), 0x1C), u32_at(get("weapon"), 0)).expect("it answers");
        let bytes = |p: [f32; 3]| p.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        assert_words(&c.outputs[0], &bytes(pos), &format!("case {} position", c.index));
        assert_words(&c.outputs[1], &bytes(dir), &format!("case {} direction", c.index));
        let asked: Vec<u8> = host.asked.iter().flat_map(|x| x.to_le_bytes()).collect();
        assert_words(&c.outputs[2], &asked, &format!("case {} lookups asked", c.index));
    }
}

/// The field `value` of a loader case, held when the word `has` is 1.
fn held(fields: &[u8], has: usize, value: usize) -> Option<f32> {
    (u32_at(fields, has) != 0).then(|| f32_at(fields, value))
}

#[test]
fn fn_0065db10_homing_target_record() {
    let v = load(include_str!("fn_vectors/0065db10.vec"), "0x0065db10");
    for c in &v.cases {
        let f = input(&v, c, "fields");
        let driver = (u32_at(f, 0x18) != 0).then(|| u32_at(f, 0x1C) != 0);
        let t = HomingTarget::from_fields(held(f, 0x00, 0x04), held(f, 0x08, 0x0C), held(f, 0x10, 0x14), driver);
        let exe = &c.outputs[0];
        let port: Vec<u8> = [t.heat, t.radar, t.grapple].iter().flat_map(|x| x.to_le_bytes()).collect();
        assert_words(&exe[..12], &port, &format!("case {}", c.index));
        // The exe's flag byte keeps stack bytes above bit 0.
        assert_eq!(exe[12] & 1 != 0, t.needs_driver, "case {} NeedsDriver", c.index);
    }
}

/// `0x65DA40`'s record is `{TurnSpeed, MaxAngle, DetonationDistance}`; `HomingStats` holds the first and last, and
/// this compares their defaults (the case that holds no field).
#[test]
fn fn_0065da40_turn_speed_and_detonation_distance_defaults() {
    let v = load(include_str!("fn_vectors/0065da40.vec"), "0x0065da40");
    let mut checked = 0;
    for c in &v.cases {
        let f = input(&v, c, "fields");
        if [0x00, 0x08, 0x10].iter().all(|&at| u32_at(f, at) == 0) {
            let d = HomingStats::default();
            assert_eq!(u32_at(&c.outputs[0], 0), d.turn_speed.to_bits(), "case {} TurnSpeed", c.index);
            assert_eq!(u32_at(&c.outputs[0], 8), d.detonation_distance.to_bits(), "case {} DetonationDistance", c.index);
            checked += 1;
        }
    }
    assert!(checked > 0);
}

#[test]
fn fn_0052f320_point_in_play() {
    let v = load(include_str!("fn_vectors/0052f320.vec"), "0x0052f320");
    for c in &v.cases {
        let get = |name: &str| input(&v, c, name);
        let p: [f32; 3] = floats(get("p"), 0);
        let (table, joined) = (get("viewers"), get("joined"));
        let viewers: [Option<Viewer>; MAX_VIEWERS] = std::array::from_fn(|i| {
            (joined[i] != 0).then(|| Viewer { position: floats(table, 12 * i), local: true })
        });
        // The exe's answer is al.
        assert_eq!(c.outputs[0][0] != 0, point_in_play(p, f32_at(get("radius"), 0), &viewers), "case {}", c.index);
    }
}

/// `aim_point` on every row of a `0x52EAB0` vectors file; `cached` says the case goes through the target's row.
fn check_aim_point(text: &str, cached: bool) {
    let v = load(text, "0x0052eab0");
    let (mut part, mut boxed, mut above, mut none) = (0, 0, 0, 0);
    for c in &v.cases {
        let get = |name: &str| input(&v, c, name);
        let (node, model_row, bx) = (get("node"), get("model_row"), get("box"));
        let mut host = Host {
            // the aim point reads no round
            round: WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0; 4] },
            target_frame: frame_of(get("tframe"), 0),
            bounds: [floats(bx, 0x94), floats(bx, 0xA0)],
            has_box: u32_at(model_row, 0x34) != 0,
            has_record: cached || u32_at(get("framep"), 0) != 0,
            weapon_row: None,
            count: 0,
            cache: cached.then(|| {
                let row = get("cache");
                HomingTargetCache { frame_key: u32_at(row, 0x04), model_key: u32_at(row, 0x14), flags: 0 }
            }),
            idx_found: cached || u32_at(get("idx"), 0) == 0,
            node: (u32_at(node, 0) != 0).then(|| floats(node, 4)),
            named: 0,
            kills: Vec::new(),
            releases: Vec::new(),
            asked: [0; 7],
        };
        let cache = host.cache;
        let point = aim_point(&mut host, cache, u32_at(get("target"), 0), u32_at(get("part"), 0)).expect("it answers");
        let what = format!("case {}", c.index);
        assert_eq!(c.outputs[0][0] != 0, point.is_some(), "{what} al");
        // The exe zeroes the out point before anything else.
        let bytes: Vec<u8> = point.unwrap_or([0.0; 3]).iter().flat_map(|x| x.to_le_bytes()).collect();
        assert_words(&c.outputs[1], &bytes, &format!("{what} point"));
        assert_eq!(u32_at(&c.outputs[2], 0), host.named, "{what} part name asked");
        match point {
            None => none += 1,
            Some(_) if host.named != 0 && host.node.is_some() => part += 1,
            Some(_) if host.has_box && host.idx_found => boxed += 1,
            Some(_) => above += 1,
        }
    }
    assert!(part > 0 && boxed > 0, "{part} {boxed} {above} {none}");
    assert!(cached || (above > 0 && none > 0), "{part} {boxed} {above} {none}");
}

#[test]
fn fn_0052eab0_aim_point() {
    check_aim_point(include_str!("fn_vectors/0052eab0.vec"), false);
}

#[test]
fn fn_0052eab0_cache_aim_point_through_the_target_row() {
    check_aim_point(include_str!("fn_vectors/0052eab0_cache.vec"), true);
}

#[test]
fn fn_0052cbb0_step_missile() {
    let v = load(include_str!("fn_vectors/0052cbb0.vec"), "0x0052cbb0");
    let (mut killed, mut released, mut turned, mut lost) = (0, 0, 0, 0);
    for c in &v.cases {
        let get = |name: &str| input(&v, c, name);
        let row_in = get("row");
        let (node, cache, lock, model_row, bx) = (get("node"), get("cache"), get("lock_row"), get("model_row"), get("box"));
        let mut host = Host {
            round: frame_of(get("round_rec"), 0x40),
            target_frame: frame_of(get("tframe"), 0),
            bounds: [floats(bx, 0x94), floats(bx, 0xA0)],
            has_box: u32_at(model_row, 0x34) != 0,
            has_record: u32_at(get("framep"), 0) != 0,
            weapon_row: (u32_at(get("lockp"), 0) != 0).then(|| floats(lock, 0x28)),
            count: u32_at(lock, 0x34),
            cache: (u32_at(get("cachep"), 0) != 0).then(|| HomingTargetCache {
                frame_key: u32_at(cache, 0x04),
                model_key: u32_at(cache, 0x14),
                flags: cache[0x20],
            }),
            idx_found: u32_at(get("idx"), 0) == 0,
            node: (u32_at(node, 0) != 0).then(|| floats(node, 4)),
            named: 0,
            kills: Vec::new(),
            releases: Vec::new(),
            asked: [0; 7],
        };
        let before = host.round;
        let mut row = row_of(row_in);
        step_missile(&mut row, u32_at(get("key"), 0), f32_at(get("dt"), 0), &mut host).expect("the step runs");

        let what = format!("case {}", c.index);
        let mut bytes = row_in.to_vec();
        for (i, x) in row.aim.iter().enumerate() {
            bytes[0x38 + 4 * i..0x3C + 4 * i].copy_from_slice(&x.to_le_bytes());
        }
        bytes[0x4C..0x50].copy_from_slice(&row.age.to_le_bytes());
        assert_words(&c.outputs[0], &bytes, &format!("{what} row"));
        assert_words(&c.outputs[1], &frame_bytes(&host.round), &format!("{what} round frame"));
        assert_eq!(u32_at(&c.outputs[2], 0), host.count, "{what} weapon row +0x34");
        assert_eq!(u32_at(&c.outputs[3], 0) as usize, host.kills.len(), "{what} kills");
        assert_eq!(u32_at(&c.outputs[3], 4) as usize, host.releases.len(), "{what} releases");
        if let Some(k) = host.kills.first() {
            let exe = &c.outputs[4];
            assert_eq!(
                (u32_at(exe, 0), u32_at(exe, 4), u32_at(exe, 8), exe[12], exe[13]),
                (k.guid, k.word4, k.word8, k.byte_c, k.byte_d),
                "{what} kill record"
            );
        }
        if let Some(&key) = host.releases.first() {
            assert_eq!((u32_at(&c.outputs[5], 0), u32_at(&c.outputs[5], 4)), (key, 0x017B_F6F8), "{what} release");
        }
        assert_eq!(u32_at(&c.outputs[6], 0), host.named, "{what} part name asked");
        let asked: Vec<u8> = host.asked.iter().flat_map(|x| x.to_le_bytes()).collect();
        assert_words(&c.outputs[7], &asked, &format!("{what} call order and lookup keys"));
        killed += host.kills.len();
        released += host.releases.len();
        turned += usize::from(host.round != before);
        lost += usize::from(host.count != u32_at(lock, 0x34));
    }
    assert!(killed > 0 && released > 0 && turned > 0 && lost > 0, "{killed} {released} {turned} {lost}");
}
