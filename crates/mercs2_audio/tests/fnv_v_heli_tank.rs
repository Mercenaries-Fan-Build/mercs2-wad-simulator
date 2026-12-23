//! The tank's and the helicopter's engine models (`vehicle_engine.rs`) against the exe's own bytes: each vectors file in
//! `fn_vectors/` is one function of PC v1.0 run by `mercs2_probe fn-vectors` on the inputs its spec lists.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// A vectors file of `function`, with every row returned.
    pub struct Rows {
        names: Vec<String>,
        pub cases: Vec<Case>,
        pub vectors: Vectors,
    }

    pub fn load(text: &str, function: &str, count: usize) -> Rows {
        let vectors = Vectors::parse(text).expect("a vectors file");
        assert_eq!(vectors.header("function"), Some(function));
        assert_eq!(vectors.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"));
        let args = vectors.header("args").expect("an args line");
        let names = args.split(',').map(|a| a.split(':').next().unwrap_or_default().to_string()).collect();
        assert_eq!(vectors.cases.len(), count, "rows of {function}");
        assert!(vectors.cases.iter().all(|c| c.end == End::Returned), "every row of {function} returned");
        Rows { names, cases: vectors.cases.clone(), vectors }
    }

    impl Rows {
        /// The bytes of the argument `name` in `case`; empty for a null pointer.
        pub fn input<'a>(&self, case: &'a Case, name: &str) -> &'a [u8] {
            let i = self.names.iter().position(|n| n == name).unwrap_or_else(|| panic!("no argument {name}"));
            &case.inputs[i]
        }
    }

    pub fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
    }

    pub fn float(b: &[u8], at: usize) -> f32 {
        f32::from_bits(word(b, at))
    }

    pub fn put(b: &mut [u8], at: usize, value: u32) {
        b[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    pub fn putf(b: &mut [u8], at: usize, value: f32) {
        put(b, at, value.to_bits());
    }
}

use mercs2_audio::vehicle_engine::{
    land, EngineModel, EngineSound, GearState, HeliEngine, HeliMotion, Motion, Reading, SpringState, TankEngine, TankMotion, NO_PARAM, WHEELS,
};
use mercs2_core::random::Lcg;
use mercs2_formats::vehicle_engines::{EngineRecord, Gear};
use support::{float, load, put, putf, word, Rows};

/// A queued message as the exe writes it, without the object, which is the vehicle: order, category (7), parameter, value,
/// sound set, action, third key.
fn record_words(sound: &EngineSound, guid: u32, set: u32) -> [u32; 8] {
    let none = (-1.0f32).to_bits();
    let (order, param, value, action, key) = match *sound {
        EngineSound::Start(action) => (0, 0, none, action, NO_PARAM),
        EngineSound::Stop(action) => (1, 0, none, action, NO_PARAM),
        EngineSound::StartWith { action, key, param, value } => (0, param, value.to_bits(), action, key),
    };
    [order, guid, 7, param, value, set, action, key]
}

/// The queue's count and records against the port's sounds.
fn assert_queue(count: &[u8], records: &[u8], sounds: &[EngineSound], guid: u32, set: u32, case: u32) {
    assert_eq!(word(count, 0) as usize, sounds.len(), "case {case}: messages {sounds:08X?}");
    assert!(sounds.len() * 32 <= records.len(), "case {case}: more messages than the capture holds");
    for (i, sound) in sounds.iter().enumerate() {
        let got = record_words(sound, guid, set);
        for (w, &value) in got.iter().enumerate() {
            assert_eq!(value, word(records, i * 32 + w * 4), "case {case}: message {i} word {w} of {sounds:08X?}");
        }
    }
}

/// An invalid operation (infinity less infinity, the arc sine of an infinity) gives `0xFFC00000` on the x86 the exe was
/// built for and `0x7FC00000` for the same Rust on arm64. That one pair compares equal; no other word does.
fn same_word(port: u32, exe: u32) -> bool {
    port == exe || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
}

fn assert_bytes(port: &[u8], exe: &[u8], case: u32) {
    assert_eq!(port.len(), exe.len(), "case {case}");
    for at in (0..port.len()).step_by(4) {
        assert!(same_word(word(port, at), word(exe, at)), "case {case}: word +{at:#x}: port {:08X}, exe {:08X}", word(port, at), word(exe, at));
    }
}

/// The share of health a vehicle's row gives, when the pool holds its guid (`{max, cur}` at row 1).
fn health(rows: &Rows, c: &mercs2_formats::fn_vectors::Case) -> Option<f32> {
    let held = word(rows.input(c, "hkeys"), 4) == word(rows.input(c, "guid"), 0);
    let row = rows.input(c, "hrows");
    held.then(|| float(row, 12) / float(row, 8))
}

/// The actor's bytes and its action's (all zero with none), when the pool holds the guid and the class is `class`.
fn actor<'a>(rows: &Rows, c: &'a mercs2_formats::fn_vectors::Case, class: u32) -> Option<(&'a [u8], Vec<u8>)> {
    let held = word(rows.input(c, "akeys"), 4) == word(rows.input(c, "guid"), 0);
    let actor = rows.input(c, "actor");
    if !held || word(actor, 0x10) != class {
        return None;
    }
    let mut action = rows.input(c, "action").to_vec();
    assert_eq!(action.is_empty(), word(actor, 0x140) == 0, "case {}: the actor's action pointer", c.index);
    action.resize(0x370, 0);
    Some((actor, action))
}

/// The water on link 0: the links' `+0x50` when there is a link.
fn submerged(rows: &Rows, c: &mercs2_formats::fn_vectors::Case, actor: &[u8]) -> f32 {
    if (word(actor, 0x50) as i32) > 0 {
        float(rows.input(c, "links"), 0x50)
    } else {
        0.0
    }
}

fn gears_at(b: &[u8], at: usize) -> GearState {
    let index = |i: usize| {
        let g = word(b, at + i);
        assert!(g < 3, "gear {g} is outside the record");
        g as usize
    };
    let f = |i: usize| float(b, at + i);
    GearState {
        rpm: f(0x00),
        gear: index(0x04),
        shifting: b[at + 0x08] != 0,
        target: index(0x0C),
        delay: f(0x10),
        left: f(0x14),
        entry_rpm: f(0x18),
        throttle: f(0x1C),
        fast_rpm: f(0x20),
        age: f(0x24),
        slow_rpm: f(0x28),
        load: f(0x2C),
        voiced: b[at + 0x30] != 0,
    }
}

fn put_gears(b: &mut [u8], at: usize, g: &GearState) {
    put(b, at + 0x04, g.gear as u32);
    b[at + 0x08] = u8::from(g.shifting);
    put(b, at + 0x0C, g.target as u32);
    b[at + 0x30] = u8::from(g.voiced);
    for (i, value) in [(0x00, g.rpm), (0x10, g.delay), (0x14, g.left), (0x18, g.entry_rpm), (0x1C, g.throttle), (0x20, g.fast_rpm), (0x24, g.age), (0x28, g.slow_rpm), (0x2C, g.load)] {
        putf(b, at + i, value);
    }
}

/// The engine record of the builder's layout (`0x605B90`): each column of the gears is six words.
fn engine_record(b: &[u8]) -> EngineRecord {
    let count = word(b, 4) as usize;
    assert!(count <= 6, "{count} gears");
    let gear = |i: usize| {
        let f = |column: usize| float(b, column + 4 * i);
        Gear {
            down_exit_rpm: f(0x0C),
            down_entry_rpm: f(0x24),
            up_entry_rpm: f(0x3C),
            up_exit_rpm: f(0x54),
            min_velocity: f(0x6C),
            max_velocity: f(0x84),
            min_delay: f(0x9C),
            max_delay: f(0xB4),
            on_rate: f(0xCC),
            off_rate: f(0xE4),
            brake_rate: f(0xFC),
            shift_rate: f(0x114),
            inertia: f(0x12C),
            inertia_time: f(0x144),
            inertia_power: f(0x15C),
        }
    };
    EngineRecord {
        sound_set: word(b, 0),
        max_rpm: float(b, 8),
        gears: (0..count).map(gear).collect(),
        blend_half_point: float(b, 0x174),
        side_blend_half_point: float(b, 0x178),
        load_transition_time: float(b, 0x17C),
        min_compress: float(b, 0x180),
    }
}

fn wheels_at(b: &[u8], at: usize) -> [f32; WHEELS] {
    std::array::from_fn(|i| float(b, at + 4 * i))
}

/// The tank model's fields over `b`, its 0xA0 bytes.
fn tank_at(b: &[u8]) -> TankEngine {
    let f = |at: usize| float(b, at);
    TankEngine {
        rpm: f(0x04),
        speed: f(0x08),
        load: f(0x10),
        reverse: f(0x14),
        braking: f(0x18),
        occupied: f(0x1C),
        surface: f(0x20),
        health: f(0x24),
        submerged: f(0x2C),
        turning: f(0x34),
        gears: gears_at(b, 0x38),
        springs: wheels_at(b, 0x6C),
        changes: wheels_at(b, 0x84),
        airborne: f(0x9C),
    }
}

fn put_tank(b: &mut [u8], m: &TankEngine) {
    for (at, value) in [(0x04, m.rpm), (0x08, m.speed), (0x10, m.load), (0x14, m.reverse), (0x18, m.braking), (0x1C, m.occupied), (0x20, m.surface), (0x24, m.health), (0x2C, m.submerged), (0x34, m.turning),(0x9C, m.airborne)] {
        putf(b, at, value);
    }
    put_gears(b, 0x38, &m.gears);
    for i in 0..WHEELS {
        putf(b, 0x6C + 4 * i, m.springs[i]);
        putf(b, 0x84 + 4 * i, m.changes[i]);
    }
}

#[test]
fn fn_005fc4f0_tank_update() {
    let rows = load(include_str!("fn_vectors/005fc4f0.vec"), "0x005fc4f0", 153);
    let (mut unread, mut idle, mut heard, mut silenced) = (0, 0, std::collections::BTreeSet::new(), 0);
    assert!(rows.cases.iter().any(|c| rows.input(c, "action").is_empty()), "a row with no action");
    for c in &rows.cases {
        let before = rows.input(c, "self");
        let mut model = tank_at(before);
        let record = engine_record(rows.input(c, "rec"));
        let guid = word(rows.input(c, "guid"), 0);
        let motion = actor(&rows, c, 3).map(|(a, action)| {
            Motion::Tank(TankMotion {
                throttle: float(&action, 0x28),
                turn: float(&action, 0x2C),
                speed_ratio: float(&action, 0x364),
                forward: float(a, 0x14),
                angular_velocity: [float(a, 0x18), float(a, 0x1C), float(a, 0x20)],
                surface: word(a, 0x24),
                submerged: submerged(&rows, c, a),
                probes: std::array::from_fn(|i| float(&action, 0x30 + 0x80 * i)),
            })
        });
        let occupied = word(rows.input(c, "occupied"), 0) & 0xFF != 0;
        unread += u32::from(motion.is_none());
        idle += u32::from(motion.is_some() && !occupied);
        let mut rng = Lcg::new(word(rows.input(c, "rng"), 0));
        let mut sounds = Vec::new();
        model.update(&record, float(rows.input(c, "dt"), 0), Reading { occupied, health: health(&rows, c), motion }, &mut rng, &mut sounds);
        let mut got = before.to_vec();
        put_tank(&mut got, &model);
        assert_bytes(&got, &c.outputs[0], c.index);
        assert_queue(&c.outputs[1], &c.outputs[2], &sounds, guid, record.sound_set, c.index);
        assert_eq!(rng.state, word(&c.outputs[3], 0), "case {}: the random state", c.index);
        silenced += u32::from(motion.is_some() && occupied && !model.gears.voiced);
        heard.extend(sounds.iter().map(|s| (record_words(s, 0, 0)[0], record_words(s, 0, 0)[6])));
    }
    assert!(unread > 0 && idle > 0 && silenced > 0, "{unread} unread, {idle} without the player, {silenced} unvoiced");
    assert_eq!(heard.len(), 9, "water in and out, compressed, landed, shift, throttle off and on each way: {heard:08X?}");
}

/// The helicopter model's fields over `b`, its 0x44 bytes.
fn heli_at(b: &[u8]) -> HeliEngine {
    let f = |at: usize| float(b, at);
    HeliEngine { rpm: f(0x04), speed: f(0x08), occupied: f(0x1C), health: f(0x24), submerged: f(0x2C), pitch: f(0x34), roll: f(0x38), climb: f(0x3C), state: word(b, 0x40) }
}

fn put_heli(b: &mut [u8], m: &HeliEngine) {
    for (at, value) in [(0x04, m.rpm), (0x08, m.speed), (0x1C, m.occupied), (0x24, m.health), (0x2C, m.submerged), (0x34, m.pitch), (0x38, m.roll), (0x3C, m.climb)] {
        putf(b, at, value);
    }
    put(b, 0x40, m.state);
}

#[test]
fn fn_005fbfe0_heli_update() {
    let rows = load(include_str!("fn_vectors/005fbfe0.vec"), "0x005fbfe0", 147);
    let (mut unread, mut held_low, mut held_high, mut heard) = (0, 0, 0, std::collections::BTreeSet::new());
    assert!(rows.cases.iter().any(|c| rows.input(c, "action").is_empty()), "a row with no action");
    for c in &rows.cases {
        let before = rows.input(c, "self");
        let mut model = heli_at(before);
        let set = word(rows.input(c, "rec"), 0);
        let guid = word(rows.input(c, "guid"), 0);
        let found = word(rows.input(c, "bkt"), 4) == 0;
        let motion = actor(&rows, c, 4).map(|(a, action)| {
            let transform = rows.input(c, "recs");
            Motion::Heli(HeliMotion {
                rotor: float(&action, 0x3C),
                forward: float(a, 0x14),
                rotation: found.then(|| std::array::from_fn(|i| float(transform, 0x10 + 4 * i))),
                climb: float(&action, 0x38),
                top_speed: float(&action, 0x70),
                state: word(&action, 0x44),
                submerged: submerged(&rows, c, a),
            })
        });
        let occupied = word(rows.input(c, "occupied"), 0) & 0xFF != 0;
        unread += u32::from(motion.is_none() || !found);
        let read = motion.is_some() && found;
        let mut sounds = Vec::new();
        model.update(Reading { occupied, health: health(&rows, c), motion }, &mut sounds);
        let mut got = before.to_vec();
        put_heli(&mut got, &model);
        assert_bytes(&got, &c.outputs[0], c.index);
        assert_queue(&c.outputs[1], &c.outputs[2], &sounds, guid, set, c.index);
        held_low += u32::from(read && (model.pitch == 0.0 || model.roll == 0.0));
        held_high += u32::from(read && (model.pitch == 1.0 || model.roll == 1.0));
        heard.extend(sounds.iter().map(|s| (record_words(s, 0, 0)[0], record_words(s, 0, 0)[6])));
    }
    assert!(unread > 0 && held_low > 0 && held_high > 0, "{unread} unread, {held_low} held at 0, {held_high} at 1");
    assert_eq!(heard.len(), 4, "water in and out, running and stopped: {heard:08X?}");
}

#[test]
fn fn_00605840_land() {
    let rows = load(include_str!("fn_vectors/00605840.vec"), "0x00605840", 420);
    let mut heard = std::collections::BTreeSet::new();
    for c in &rows.cases {
        let list = rows.input(c, "list");
        let count = word(list, 0) as i32;
        assert!(count <= WHEELS as i32, "case {}: {count} wheels", c.index);
        let count = count.max(0) as usize;
        let shares: Vec<f32> = (0..count).map(|i| float(list, 4 + 4 * i)).collect();
        let before = rows.input(c, "state");
        let (mut springs, mut changes, mut airborne) = (wheels_at(before, 0), wheels_at(before, 0x18), float(before, 0x30));
        let record = rows.input(c, "record");
        let (set, guid) = (word(record, 0), word(rows.input(c, "guid"), 0));
        let mut sounds = Vec::new();
        let state = SpringState { springs: &mut springs, changes: &mut changes, airborne: &mut airborne };
        land(state, &shares, float(record, 0x180), float(rows.input(c, "dt"), 0), &mut sounds);
        let mut got = before.to_vec();
        for i in 0..WHEELS {
            putf(&mut got, 4 * i, springs[i]);
            putf(&mut got, 0x18 + 4 * i, changes[i]);
        }
        putf(&mut got, 0x30, airborne);
        assert_bytes(&got, &c.outputs[0], c.index);
        assert_queue(&c.outputs[1], &c.outputs[2], &sounds, guid, set, c.index);
        heard.extend(sounds.iter().map(|s| record_words(s, 0, 0)[6]));
    }
    assert_eq!(heard.len(), 2, "compressed and landed: {heard:08X?}");
}

/// `answer` against the exe's `eax` on every row; both answers occur.
fn answers(rows: &Rows, answer: impl Fn(&[u8]) -> bool) {
    let mut seen = [0u32; 2];
    for c in &rows.cases {
        let got = answer(rows.input(c, "self"));
        assert_eq!(u32::from(got), c.output_u32(0), "case {}", c.index);
        seen[usize::from(got)] += 1;
    }
    assert!(seen[0] > 0 && seen[1] > 0, "both answers: {seen:?}");
}

/// The tank's slot `+0x4` is the car's and the boat's function, run by `fn_vectors.rs` over the speed at `+0x08`.
#[test]
fn fn_006041b0_tank_may_stop() {
    let rows = load(include_str!("fn_vectors/006041b0.vec"), "0x006041b0", 219);
    answers(&rows, |b| EngineModel::Tank(TankEngine { speed: float(b, 8), ..TankEngine::default() }).may_stop());
}

#[test]
fn fn_00604310_heli_may_stop() {
    let rows = load(include_str!("fn_vectors/00604310.vec"), "0x00604310", 56);
    answers(&rows, |b| EngineModel::Heli(HeliEngine { rpm: float(b, 4), ..HeliEngine::default() }).may_stop());
}

#[test]
fn fn_00604330_heli_stalled() {
    let rows = load(include_str!("fn_vectors/00604330.vec"), "0x00604330", 75);
    answers(&rows, |b| EngineModel::Heli(HeliEngine { submerged: float(b, 0x2C), state: word(b, 0x40), ..HeliEngine::default() }).stalled());
}

#[test]
fn fn_00604440_tank_stalled() {
    let rows = load(include_str!("fn_vectors/00604440.vec"), "0x00604440", 83);
    answers(&rows, |b| EngineModel::Tank(TankEngine { submerged: float(b, 0x2C), airborne: float(b, 0x9C), ..TankEngine::default() }).stalled());
}

#[test]
fn fn_00604350_tank_new() {
    let rows = load(include_str!("fn_vectors/00604350.vec"), "0x00604350", 1);
    for c in &rows.cases {
        // The bytes the constructor leaves alone keep the fill; `+0x0C`, `+0x28`, `+0x30` are its zeros, `+0x00` its table.
        let mut want = [0xCDu8; 0xA0];
        put(&mut want, 0, 0x00BB_B984);
        for at in [0x0C, 0x28, 0x30] {
            put(&mut want, at, 0);
        }
        put_tank(&mut want, &TankEngine::default());
        assert_bytes(&want, &c.outputs[0], c.index);
    }
}

/// The list the exe appends to, which the spec starts as zeros: a word it leaves alone, `u32 count` at `+4`, then
/// `(name, value)` pairs from `+8`. The whole buffer is compared.
fn assert_list(list: &[u8], params: &[(u32, f32)], case: u32) {
    assert!(8 + 8 * params.len() <= list.len(), "case {case}");
    let mut want = vec![0u8; list.len()];
    put(&mut want, 4, params.len() as u32);
    for (i, &(name, value)) in params.iter().enumerate() {
        put(&mut want, 8 + 8 * i, name);
        putf(&mut want, 12 + 8 * i, value);
    }
    assert_bytes(&want, list, case);
}

#[test]
fn fn_005fc480_heli_params() {
    let rows = load(include_str!("fn_vectors/005fc480.vec"), "0x005fc480", 149);
    for c in &rows.cases {
        let model = EngineModel::Heli(heli_at(rows.input(c, "self")));
        assert_list(&c.outputs[0], &model.params(), c.index);
    }
}

#[test]
fn fn_005fc8d0_tank_params() {
    let rows = load(include_str!("fn_vectors/005fc8d0.vec"), "0x005fc8d0", 173);
    for c in &rows.cases {
        let b = rows.input(c, "self");
        let f = |at: usize| float(b, at);
        let model = TankEngine {
            rpm: f(0x04),
            speed: f(0x08),
            load: f(0x10),
            reverse: f(0x14),
            braking: f(0x18),
            occupied: f(0x1C),
            surface: f(0x20),
            health: f(0x24),
            submerged: f(0x2C),
            turning: f(0x34),
            ..TankEngine::default()
        };
        assert_list(&c.outputs[0], &EngineModel::Tank(model).params(), c.index);
    }
}

#[test]
fn fn_006044f0_model_of_a_class() {
    let rows = load(include_str!("fn_vectors/006044f0.vec"), "0x006044f0", 11);
    let stubs = rows.vectors.stubs().expect("the stubs");
    let mut made = Vec::new();
    for c in &rows.cases {
        let held = word(rows.input(c, "keys"), 4) == 1;
        let class = word(rows.input(c, "actor"), 0x10);
        let motion = match class {
            _ if !held => None,
            3 => Some(Motion::Tank(TankMotion::default())),
            4 => Some(Motion::Heli(HeliMotion::default())),
            _ => None,
        };
        let calls = mercs2_formats::fn_vectors::decode_calls(&stubs, &c.outputs[2]).expect("the calls");
        let (model, memory) = (word(&c.outputs[0], 0xC), &c.outputs[1]);
        // The classes of the other two models, which `fn_vectors.rs` and `vehicle_engine.rs` hold, only make one.
        if held && (class == 2 || class == 10) {
            assert_eq!((model, calls.len()), (0x0119_0000, 1), "case {}", c.index);
            continue;
        }
        let Some(motion) = motion else {
            assert_eq!((model, calls.len()), (0x5A5A_5A5A, 0), "case {}: class {class} has no model", c.index);
            continue;
        };
        assert_eq!((model, calls.len()), (0x0119_0000, 1), "case {}", c.index);
        let mut want = [0xCDu8; 0xA0];
        match EngineModel::new(&motion) {
            EngineModel::Tank(tank) => {
                put(&mut want, 0, 0x00BB_B984);
                for at in [0x0C, 0x28, 0x30] {
                    put(&mut want, at, 0);
                }
                put_tank(&mut want, &tank);
                assert_eq!(calls[0].args[0].word, 0xA0, "case {}", c.index);
            }
            EngineModel::Heli(heli) => {
                put(&mut want, 0, 0x00BB_B96C);
                for at in [0x0C, 0x10, 0x14, 0x18, 0x20, 0x28, 0x30] {
                    put(&mut want, at, 0);
                }
                put_heli(&mut want, &heli);
                assert_eq!(calls[0].args[0].word, 0x44, "case {}", c.index);
            }
            other => panic!("case {}: {other:?}", c.index),
        }
        assert_bytes(&want, memory, c.index);
        made.push(class);
    }
    assert_eq!(made, [3, 4]);
}
