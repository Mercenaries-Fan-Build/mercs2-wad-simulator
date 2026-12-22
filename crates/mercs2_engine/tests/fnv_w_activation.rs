//! The activation listener slots of `game_world.rs` (`ListenerPools` steps) against the exe's own bytes: each test reads the
//! vectors file `mercs2_probe fn-vectors` wrote for the slot's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), gives the
//! port's step the inputs the exe's run had, and compares what the exe did: the calls its recording stubs received (`0x5E0580`
//! removals, the callees the port does not have) and every word it wrote.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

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

    /// One call a recording stub received: the stub's address and its argument words, in call order.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Call {
        pub at: u32,
        pub name: String,
        pub words: Vec<u32>,
    }

    /// The calls of output `output` of `case`: the header's `# stub: <index> <name> at=0x<va> args=<name>:word,..` lines give each
    /// stub's address and word count; the output is `u32 count`, then per call `u32 stub index`, `u32 return address` and the
    /// stub's argument words.
    pub fn calls(v: &Vectors, case: &Case, output: usize) -> Vec<Call> {
        let stubs: Vec<(String, u32, usize)> = v
            .header
            .iter()
            .filter(|(k, _)| k == "stub")
            .map(|(_, line)| {
                let f: Vec<&str> = line.split(' ').collect();
                let at = u32::from_str_radix(f[2].strip_prefix("at=0x").expect("at="), 16).expect("hex address");
                let args = f[3].strip_prefix("args=").expect("args=");
                assert!(args.split(',').all(|a| a.ends_with(":word")), "the test reads word arguments only: {line}");
                (f[1].to_string(), at, args.split(',').filter(|a| !a.is_empty()).count())
            })
            .collect();
        let b = &case.outputs[output];
        let word = |i: usize| u32::from_le_bytes(b[4 * i..4 * i + 4].try_into().expect("a word"));
        let (n, mut at) = (word(0) as usize, 1);
        // Each record is at least the stub index and the return address: the count is bounded before the list grows.
        assert!(n <= b.len() / 8, "case {}: {n} calls do not fit the output", case.index);
        let mut out = Vec::new();
        for _ in 0..n {
            let (name, va, count) = stubs[word(at) as usize].clone();
            let words = (0..count).map(|i| word(at + 2 + i)).collect();
            at += 2 + count;
            out.push(Call { at: va, name, words });
        }
        assert_eq!(4 * at, b.len(), "case {}: the calls output has bytes the decoder did not read", case.index);
        out
    }
}

use mercs2_engine::game_world::{self, listener_pool as pool, HomingProjectileRow, ListenerPools};
use mercs2_formats::fn_vectors::Case;
use std::collections::{HashMap, HashSet};
use support::{calls, load, returned, Call};

/// What a slot did to its host.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    Remove { pool: u32, key: u32 },
    Call { callee: u32, args: Vec<u32> },
}

/// A host holding the rows a case gave it and recording every change the slot makes.
#[derive(Default)]
struct Host {
    /// Containers that hold a row for each of these keys.
    rows: HashMap<u32, HashSet<u32>>,
    projectiles: HashMap<u32, HomingProjectileRow>,
    weapon_counts: HashMap<u32, u32>,
    /// The row words of `0x5857E0`, by container and key.
    row_words: HashMap<(u32, u32), u32>,
    events: Vec<Event>,
}

impl ListenerPools for Host {
    fn has_row(&self, pool: u32, key: u32) -> Result<bool, String> {
        Ok(self.rows.get(&pool).is_some_and(|k| k.contains(&key)))
    }
    fn row_word(&self, pool: u32, key: u32) -> Result<Option<u32>, String> {
        Ok(self.row_words.get(&(pool, key)).copied())
    }
    fn remove_row(&mut self, pool: u32, key: u32) -> Result<(), String> {
        self.events.push(Event::Remove { pool, key });
        Ok(())
    }
    fn homing_projectile_row(&self, key: u32) -> Result<Option<HomingProjectileRow>, String> {
        Ok(self.projectiles.get(&key).copied())
    }
    fn homing_weapon_count_down(&mut self, weapon: u32) -> Result<(), String> {
        if let Some(c) = self.weapon_counts.get_mut(&weapon) {
            *c = c.wrapping_sub(1);
        }
        Ok(())
    }
    fn call_unported(&mut self, callee: u32, args: &[u32]) -> Result<(), String> {
        self.events.push(Event::Call { callee, args: args.to_vec() });
        Ok(())
    }
}

/// The events the exe's stubs recorded, in the port's terms: `remove` is `0x5E0580` (`eax` = key, then the container word),
/// any other stub is a call to its address with its words.
fn exe_events(calls: &[Call]) -> Vec<Event> {
    calls
        .iter()
        .map(|c| match c.name.as_str() {
            "remove" => Event::Remove { pool: c.words[1], key: c.words[0] },
            _ => Event::Call { callee: c.at, args: c.words.clone() },
        })
        .collect()
}

/// Keys the spec-built containers hold rows for.
const SPEC_KEYS: [u32; 3] = [1, 2, 3];

/// Run `step` on every returned case of `v` against a host `setup` builds, and compare the events with the exe's. Returns
/// (cases compared, cases in which the exe made at least one call).
fn run_cases(
    v: &mercs2_formats::fn_vectors::Vectors,
    calls_output: usize,
    setup: impl Fn(&Case) -> Host,
    step: impl Fn(&mut Host, u32) -> Result<(), String>,
    after: impl Fn(&Case, &Host),
) -> (usize, usize) {
    let (ok, other) = returned(v);
    assert_eq!(other, 0, "every case returns");
    let mut with_calls = 0;
    for c in &ok {
        let key = c.input_u32(0);
        let exe = exe_events(&calls(v, c, calls_output));
        let mut host = setup(c);
        step(&mut host, key).unwrap_or_else(|e| panic!("case {}: {e}", c.index));
        assert_eq!(host.events, exe, "case {} key {key:#x}: the port's calls differ from the exe's", c.index);
        after(c, &host);
        with_calls += usize::from(!exe.is_empty());
    }
    (ok.len(), with_calls)
}

fn no_setup(_: &Case) -> Host {
    Host::default()
}

fn nothing_after(_: &Case, _: &Host) {}

/// A host with a row of each of [`SPEC_KEYS`] in `container`, as the spec-built container holds.
fn with_rows(container: u32) -> Host {
    let mut h = Host::default();
    h.rows.insert(container, SPEC_KEYS.into_iter().collect());
    h
}

/// One slot that removes one container's row of the key on every call.
fn removal(vectors: &str, function: &str, container: u32, step: fn(&mut Host, u32) -> Result<(), String>) {
    let v = load(vectors, function);
    let (n, calling) = run_cases(&v, 0, no_setup, step, nothing_after);
    assert_eq!((n, calling), (25, 25), "every case removes one row");
    for c in &v.cases {
        let calls = calls(&v, c, 0);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].words[1], container, "case {}: the container word the exe pushed", c.index);
    }
}

/// `0x667AE0`: the RuntimeVelocity row of the key goes (listener row 30, `+0x1C`).
#[test]
fn fn_00667ae0_velocity_deactivate() {
    removal(include_str!("fn_vectors/00667ae0.vec"), "0x00667ae0", pool::RUNTIME_VELOCITY, game_world::velocity_deactivate::<Host>);
}

/// `0x669250`: the RuntimeHomingWeapon row of the key goes (listener row 32, `+0x1C`).
#[test]
fn fn_00669250_homing_weapon_deactivate() {
    removal(include_str!("fn_vectors/00669250.vec"), "0x00669250", pool::RUNTIME_HOMING_WEAPON, game_world::homing_weapon_deactivate::<Host>);
}

/// `0x669330`: the RuntimeHomingTarget row of the key goes (listener row 34, `+0x1C`).
#[test]
fn fn_00669330_homing_target_deactivate() {
    removal(include_str!("fn_vectors/00669330.vec"), "0x00669330", pool::RUNTIME_HOMING_TARGET, game_world::homing_target_deactivate::<Host>);
}

/// `0x66AA40`: the RuntimeSeatPlayerUsable row of the key goes (listener row 37, `+0x1C`).
#[test]
fn fn_0066aa40_seat_player_usable_deactivate() {
    removal(include_str!("fn_vectors/0066aa40.vec"), "0x0066aa40", pool::RUNTIME_SEAT_PLAYER_USABLE, game_world::seat_player_usable_deactivate::<Host>);
}

/// `0x66AE00`: the RuntimeTimer row of the key goes (listener row 39, `+0x1C`).
#[test]
fn fn_0066ae00_timer_deactivate() {
    removal(include_str!("fn_vectors/0066ae00.vec"), "0x0066ae00", pool::RUNTIME_TIMER, game_world::timer_deactivate::<Host>);
}

/// `0x66AE90`: the RuntimeExplosion row of the key goes (listener row 40, `+0x1C`).
#[test]
fn fn_0066ae90_explosion_deactivate() {
    removal(include_str!("fn_vectors/0066ae90.vec"), "0x0066ae90", pool::RUNTIME_EXPLOSION, game_world::explosion_deactivate::<Host>);
}

/// A slot that tests a container for the key and then makes one call or removal: the spec-built container holds the keys
/// 1..3, the cases are keys 0..7 and the generated ones.
fn presence(vectors: &str, function: &str, container: u32, step: fn(&mut Host, u32) -> Result<(), String>) {
    let v = load(vectors, function);
    let (n, calling) = run_cases(&v, 0, |_| with_rows(container), step, nothing_after);
    assert_eq!(n, 38);
    // the exe made a call exactly for the keys the container holds
    let expected = v.cases.iter().filter(|c| SPEC_KEYS.contains(&c.input_u32(0))).count();
    assert_eq!(calling, expected, "calls only for keys with a row");
    assert!(calling > 0 && calling < n);
}

/// `0x66B910`: with a SocialUse row of the key, the RtLivingWorld row of the key goes (listener row 28, `+0x1C`).
#[test]
fn fn_0066b910_living_world_deactivate() {
    presence(include_str!("fn_vectors/0066b910.vec"), "0x0066b910", pool::SOCIAL_USE, game_world::living_world_deactivate::<Host>);
    // the removal names RtLivingWorld
    let v = load(include_str!("fn_vectors/0066b910.vec"), "0x0066b910");
    for c in v.cases.iter().filter(|c| SPEC_KEYS.contains(&c.input_u32(0))) {
        assert_eq!(calls(&v, c, 0)[0].words[1], pool::RT_LIVING_WORLD);
    }
}

/// `0x66B620`: with a SkirmishZone row of the key, `0x4DD9A0` with the row in `eax` and the key (listener row 75,
/// `+0x0C`). The host holds the rows where the spec's container has them: the first block's address (the `blockptrs`
/// input's first word) plus the spec's stride `0x20` times the key's index in the key array, which is the key.
#[test]
fn fn_0066b620_skirmish_zone_begin() {
    let v = load(include_str!("fn_vectors/0066b620.vec"), "0x0066b620");
    let setup = |c: &Case| {
        let rows = u32::from_le_bytes(c.inputs[3][..4].try_into().expect("a word"));
        let mut h = Host::default();
        h.row_words.extend(SPEC_KEYS.map(|k| ((pool::SKIRMISH_ZONE, k), rows + 0x20 * k)));
        h
    };
    let (n, calling) = run_cases(&v, 0, setup, game_world::skirmish_zone_begin::<Host>, nothing_after);
    assert_eq!(n, 38);
    let expected = v.cases.iter().filter(|c| SPEC_KEYS.contains(&c.input_u32(0))).count();
    assert_eq!(calling, expected, "calls only for keys with a row");
    assert!(calling > 0 && calling < n);
}

/// `0x66BEE0`: with a row of the key in container `0x17BDA38`, `0x636D90(0, key)` (listener row 55, `+0x1C`).
#[test]
fn fn_0066bee0_pool_17bda38_deactivate() {
    presence(include_str!("fn_vectors/0066bee0.vec"), "0x0066bee0", pool::POOL_17BDA38, game_world::pool_17bda38_deactivate::<Host>);
}

/// `0x66BF40`: with a row of the key in container `0x17BDC18`, `0x636D90(1, key)` (listener row 56, `+0x1C`).
#[test]
fn fn_0066bf40_pool_17bdc18_deactivate() {
    presence(include_str!("fn_vectors/0066bf40.vec"), "0x0066bf40", pool::POOL_17BDC18, game_world::pool_17bdc18_deactivate::<Host>);
}

/// `0x669360`: a RuntimeHomingProjectile row of the key with bit 1 of its `+0x54` lowers the `+0x34` word of the
/// RuntimeHomingWeapon row of its `+0x2C`; then the projectile row goes (listener row 33, `+0x1C`). The spec-built containers
/// hold keys 1..3 (projectile stride `0x58`, weapon stride `0x54`); the exe's two row buffers are compared whole.
#[test]
fn fn_00669360_homing_projectile_deactivate() {
    let v = load(include_str!("fn_vectors/00669360.vec"), "0x00669360");
    let word = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().expect("a word"));
    // inputs: key, pcont, pkeys, pblocks, prows, wcont, wkeys, wblocks, wrows; outputs: prows, wrows, calls
    let setup = |c: &Case| {
        let (prows, wrows) = (&c.inputs[4], &c.inputs[8]);
        let mut h = Host::default();
        for k in SPEC_KEYS {
            let base = k as usize * 0x58;
            h.projectiles.insert(k, HomingProjectileRow { flags: prows[base + 0x54], weapon: word(prows, base + 0x2C) });
            h.weapon_counts.insert(k, word(wrows, k as usize * 0x54 + 0x34));
        }
        h
    };
    let after = |c: &Case, h: &Host| {
        let (wrows_in, wrows_out) = (&c.inputs[8], &c.outputs[1]);
        assert_eq!(c.outputs[0], c.inputs[4], "case {}: the exe leaves the projectile rows alone", c.index);
        for (i, (a, b)) in wrows_in.iter().zip(wrows_out.iter()).enumerate() {
            let count_word = SPEC_KEYS.iter().any(|&k| (k as usize * 0x54 + 0x34..k as usize * 0x54 + 0x38).contains(&i));
            if !count_word {
                assert_eq!(a, b, "case {} byte {i:#x}: the exe writes only the count words", c.index);
            }
        }
        for k in SPEC_KEYS {
            assert_eq!(h.weapon_counts[&k], word(wrows_out, k as usize * 0x54 + 0x34), "case {} weapon {k} count", c.index);
        }
    };
    let (n, _) = run_cases(&v, 2, setup, game_world::homing_projectile_deactivate::<Host>, after);
    assert_eq!(n, 76);
    // the cases reach a decrement, and a projectile row whose bit 1 is clear
    let lowered = v.cases.iter().filter(|c| c.inputs[8] != c.outputs[1]).count();
    assert!(lowered >= 5, "{lowered} cases lowered a count");
    assert!(v.cases.iter().any(|c| SPEC_KEYS.contains(&c.input_u32(0)) && c.inputs[8] == c.outputs[1]));
}
