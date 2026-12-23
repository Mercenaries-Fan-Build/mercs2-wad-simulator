//! The reactor's items against the exe's own bytes: each test reads the vectors file that `mercs2_probe fn-vectors` wrote
//! for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same inputs to the port's item, and
//! compares what the exe captured bit for bit.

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

    /// The addresses the harness gives the pool buffers (`inout` and `heap` arguments, in declaration order): the first at
    /// `0x0E000100`, each next one `size + 0x100` on, rounded up to 16 (`run_case` in `fn_vectors.rs`).
    pub fn pool(sizes: &[usize]) -> Vec<u32> {
        let mut next = 0x0E00_0100u32;
        sizes
            .iter()
            .map(|s| {
                let at = next;
                next = (next + *s as u32 + 0x100 + 0xF) & !0xF;
                at
            })
            .collect()
    }
}

use mercs2_ai::reactor::{gather, Actor, Behaviour, Behaviours, Drained, Gathered, HitRows, Reactor, WeaponEvent};
use support::{load, pool, returned, word};

/// The behaviours of the person in a `0x59B4E0`-shaped case: container keys `k`, values `v` and miss word `c + 0x8C`, pointing to
/// the behaviours at the pool addresses `at` (their `+0x70` and `+0x74` words in `f`).
fn behaviours(k: &[u8], v: &[u8], c: &[u8], at: &[u32], f: [&[u8]; 2]) -> Behaviours {
    let to = |w: u32| at.iter().position(|a| *a == w);
    Behaviours {
        keys: (0..8).map(|i| word(k, 4 * i)).collect(),
        values: (0..8).map(|i| to(word(v, 4 * i))).collect(),
        missing: to(word(c, 0x8C)),
        all: f.iter().map(|b| Behaviour { at_70: word(b, 0x70), at_74: word(b, 0x74), ..Behaviour::default() }).collect(),
    }
}

/// The positions of the guids 1..=4 in the position world of the specs `0059b3f0.yaml` and its kin: the 0x20-byte records of `recs`
/// (x, y, z at `+0`, `+4`, `+8` of record `guid`); any other guid is not in the exe's map, so `0x665AF0` answers false.
fn world_positions(recs: &[u8]) -> impl Fn(u32) -> Option<[f32; 3]> + '_ {
    move |guid| {
        if !(1..=4).contains(&guid) {
            return None;
        }
        let o = 0x20 * guid as usize;
        Some([f32::from_bits(word(recs, o)), f32::from_bits(word(recs, o + 4)), f32::from_bits(word(recs, o + 8))])
    }
}

/// A reactor of the first `count` of the three actors (guids 1..=3) of the position world, each with the one behaviour `f` that
/// his container answers for every name (all keys 0, the miss word pointing to it).
fn world_reactor(count: i32, f: [&[u8]; 3], clock: u32, cooldown: u32) -> Reactor {
    let actors = (0..count.clamp(0, 3) as usize)
        .map(|i| Actor {
            guid: i as u32 + 1,
            behaviours: Behaviours {
                keys: vec![0; 8],
                values: vec![None; 8],
                missing: Some(0),
                all: vec![Behaviour { at_70: word(f[i], 0x70), at_74: word(f[i], 0x74), ..Behaviour::default() }],
            },
            ..Actor::default()
        })
        .collect();
    Reactor { actors, clock: f32::from_bits(clock), cooldown: f32::from_bits(cooldown), ..Reactor::default() }
}

/// `0x59B3F0`: `Reactor::flee_within` alarms every actor whose ground distance to the point is inside the radius, unless the clock is
/// past the cooldown without force. The positions come from the exe's own `0x665AF0` over a guid map laid out by the spec. Compared:
/// the cooldown word and the +0x70 word of each actor's behaviour.
#[test]
fn fn_0059b3f0_flee_within() {
    let v = load(include_str!("fn_vectors/0059b3f0.vec"), "0x0059b3f0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut alarmed, mut quiet, mut gated) = (0, 0, 0);
    for c in ok {
        let at = [f32::from_bits(word(&c.inputs[0], 0)), f32::from_bits(word(&c.inputs[0], 4)), f32::from_bits(word(&c.inputs[0], 8))];
        let radius = f32::from_bits(word(&c.inputs[1], 0));
        let force = word(&c.inputs[2], 0) & 0xFF != 0;
        let count = word(&c.inputs[8], 0) as i32;
        let mut r = world_reactor(count, [&c.inputs[3], &c.inputs[4], &c.inputs[5]], word(&c.inputs[6], 0), word(&c.inputs[7], 0));
        let positions = world_positions(&c.inputs[17]);
        r.flee_within(at, radius, force, &positions);
        assert_eq!(r.cooldown.to_bits(), word(&c.outputs[0], 0), "cooldown of case {}", c.index);
        let mut any = false;
        for (i, a) in r.actors.iter().enumerate() {
            assert_eq!(a.behaviours.all[0].at_70, word(&c.outputs[1 + i], 0x70), "actor {i} of case {}", c.index);
            any |= a.behaviours.all[0].at_70 != 0;
        }
        if any {
            alarmed += 1;
        } else if !force && r.clock > r.cooldown {
            gated += 1;
        } else {
            quiet += 1;
        }
    }
    assert!(alarmed > 0 && quiet > 0 && gated > 0, "alarmed {alarmed} quiet {quiet} gated {gated}");
}

/// `0x59BE00`, the whole: three people at three places, one damage message in the damage queue's slot (the exe's own pop and
/// compactor run over the queue memory the spec lays out), the root run, then each person's record (his "Flee" behaviour's byte
/// word) and the cooldown compared with the port's `Reactor::react` over the same table and message. Reached: the damage queue's
/// strong blows (radius pass through `0x59B3F0` and `0x59B4E0`). Not reached by this test: the hit ring (`0x59BA60`, its own
/// test is `fn_0059ba60_hit`), the weapon event queue (its own test is `fn_0059bc30_gunfire`), and, logged `[unported]` by
/// the port, the destroy queue (`0x4B2690`,
/// `0x431480`), the struck person's "FakeDead" behaviour (`0x5981A0`) and the attacker arm (`0x432740` and what it leads to). The
/// gate quirk of the attacker arm (slot `+0x14` against the amount) changes only calls this test cannot see, so it is open.
#[test]
fn fn_0059be00_react_damage() {
    let v = load(include_str!("fn_vectors/0059be00.vec"), "0x0059be00");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let flee = mercs2_formats::hash::pandemic_hash_m2("Flee");
    let (mut alarmed, mut quiet, mut reached_arm, mut skipped_arm, mut clients) = (0, 0, 0, 0, 0);
    for c in ok {
        let slot: [u8; 64] = c.inputs[4][..64].try_into().expect("a 64-byte slot");
        let mut r = Reactor {
            actors: (0..3)
                .map(|i| Actor {
                    guid: i as u32 + 1,
                    behaviours: Behaviours {
                        keys: (0..8).map(|k| if k == 1 { flee } else { 0 }).collect(),
                        values: (0..8).map(|k| (k == 1).then_some(0)).collect(),
                        missing: None,
                        all: vec![Behaviour { at_70: word(&c.inputs[i], 0x70), ..Behaviour::default() }],
                    },
                    ..Actor::default()
                })
                .collect(),
            clock: f32::from_bits(word(&c.inputs[10], 0)),
            cooldown: f32::from_bits(word(&c.inputs[11], 0)),
            ..Reactor::default()
        };
        let positions = world_positions(&c.inputs[21]);
        r.client = c.inputs[3][0] != 0;
        let none = |_| None;
        let rows = HitRows { projectile_74: &none, weapon_18: &none };
        let reacted = r.react(&Drained { hits: &[], weapon: &[], damage: &[slot], destroyed: &[] }, rows, &positions);
        // The attacker arm's call of 0x432740 is not captured from the exe (its effect on the empty object pool is not visible), so
        // its row is checked against the instruction bytes: `comiss [0xDFD67C]=2.0, amount; jbe skip` at 0x59C08C (the amount, +8,
        // on both paths), for a struck person (guid 1..3), and nothing at all on a client (`cmp [0xDFBD77],0 ; jnz` at 0x59BE0C).
        let amount = f32::from_le_bytes([slot[8], slot[9], slot[10], slot[11]]);
        let struck = u32::from_le_bytes([slot[0], slot[1], slot[2], slot[3]]);
        let arm = !r.client && (1..=3).contains(&struck) && 2.0 > amount;
        assert_eq!(reacted.attacker_arm.len(), arm as usize, "attacker arm of case {}", c.index);
        if arm {
            reached_arm += 1;
        } else if (1..=3).contains(&struck) && !r.client {
            skipped_arm += 1;
        }
        clients += r.client as usize;
        assert_eq!(r.cooldown.to_bits(), word(&c.outputs[0], 0), "cooldown of case {}", c.index);
        let mut n = 0;
        for (i, a) in r.actors.iter().enumerate() {
            assert_eq!(a.behaviours.all[0].at_70, word(&c.outputs[1 + i], 0x70), "person {i} of case {}", c.index);
            n += (a.behaviours.all[0].at_70 != 0) as usize;
        }
        if n > 0 {
            alarmed += 1;
        } else {
            quiet += 1;
        }
    }
    assert!(alarmed > 0 && quiet > 0, "alarmed {alarmed} quiet {quiet}");
    assert!(reached_arm > 0 && skipped_arm > 0 && clients > 0, "arm {reached_arm} skipped {skipped_arm} clients {clients}");
}

/// `0x59B0E0`: `gather` walks a list of entities and appends those within 7 m (in space) of the point, with the float of each one's
/// row in the pool `0x17BC228` (0.0 for none). The list node walk, the position (`0x665AF0`) and the row (`0x5857E0`) are the exe's
/// own code over the layouts of the spec. Compared: the count and both arrays, all 16 words each. Not reached: a node whose
/// `next` is null (the list ends at a node whose obj is 0).
#[test]
fn fn_0059b0e0_gather() {
    let v = load(include_str!("fn_vectors/0059b0e0.vec"), "0x0059b0e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut appended, mut none, mut zero_row) = (0, 0, 0);
    for c in ok {
        let at = [f32::from_bits(word(&c.inputs[2], 0)), f32::from_bits(word(&c.inputs[2], 4)), f32::from_bits(word(&c.inputs[2], 8))];
        let most = word(&c.inputs[5], 0) as usize;
        let skip = word(&c.inputs[6], 0);
        let list: Vec<u32> = (0..4).map(|i| word(&c.inputs[24 + i], 0x10)).collect();
        let positions = world_positions(&c.inputs[15]);
        let rrecs = &c.inputs[18];
        let row = |guid: u32| if (1..=3).contains(&guid) { Some(f32::from_bits(word(rrecs, 0x20 * guid as usize + 4))) } else { None };
        let mut count = word(&c.inputs[1], 0) as usize;
        let start = count;
        let mut guids = [0xCDCD_CDCDu32; 16];
        let mut values = [f32::from_bits(0xCDCD_CDCD); 16];
        gather(&list, at, skip, most, &mut Gathered { count: &mut count, guids: &mut guids, values: &mut values }, &positions, &row);
        assert_eq!(count as u32, word(&c.outputs[0], 0), "count of case {}", c.index);
        for i in 0..16 {
            assert_eq!(guids[i], word(&c.outputs[1], 4 * i), "guid {i} of case {}", c.index);
            assert_eq!(values[i].to_bits(), word(&c.outputs[2], 4 * i), "float {i} of case {}", c.index);
        }
        if count > start {
            appended += 1;
            zero_row += (guids[start..count].iter().any(|g| row(*g).is_none())) as usize;
        } else {
            none += 1;
        }
    }
    assert!(appended > 0 && none > 0 && zero_row > 0, "appended {appended} none {none} zero_row {zero_row}");
}

/// `0x59AFF0`: `Reactor::near` lists, up to 16, the actors other than `skip` within 2 m (in space) of the point; the exe answers the
/// count in `eax` and fills the out array (64 bytes, started at 0xCD). Compared: the count and all 16 words. The table holds up to 20
/// actors cycling the three records, so the cap of 16 is reached by the cases with a count above it.
#[test]
fn fn_0059aff0_near() {
    let v = load(include_str!("fn_vectors/0059aff0.vec"), "0x0059aff0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut capped, mut some, mut none) = (0, 0, 0);
    for c in ok {
        let at = [f32::from_bits(word(&c.inputs[0], 0)), f32::from_bits(word(&c.inputs[0], 4)), f32::from_bits(word(&c.inputs[0], 8))];
        let skip = word(&c.inputs[2], 0);
        let count = word(&c.inputs[3], 0) as i32;
        let actors = (0..count.clamp(0, 20) as u32).map(|i| Actor { guid: i % 3 + 1, ..Actor::default() }).collect();
        let r = Reactor { actors, ..Reactor::default() };
        let mut out = [0xCDCD_CDCDu32; 16];
        let positions = world_positions(&c.inputs[12]);
        let n = r.near(at, &mut out, skip, &positions);
        assert_eq!(n as u32, word(&c.outputs[0], 0), "count of case {}", c.index);
        for (i, w) in out.iter().enumerate() {
            assert_eq!(*w, word(&c.outputs[1], 4 * i), "out[{i}] of case {}", c.index);
        }
        match n {
            0 => none += 1,
            16 => capped += 1,
            _ => some += 1,
        }
    }
    assert!(capped > 0 && some > 0 && none > 0, "capped {capped} some {some} none {none}");
}

/// `0x59B2A0`: `Reactor::watch_panic` wakes the "WatchPanic" behaviour of every actor within 30 m (ground) of the param guid's
/// position: `0x5991F0`'s two generator steps and `+0x70`, `+0x74`. Compared: the generator word and both behaviour words of each
/// actor. The generator is the exe's own `0x5991F0`, so this also checks `Lcg::next_unit` and `wake_delay`.
#[test]
fn fn_0059b2a0_watch_panic() {
    let v = load(include_str!("fn_vectors/0059b2a0.vec"), "0x0059b2a0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut woken, mut quiet) = (0, 0);
    for c in ok {
        let param = word(&c.inputs[0], 0);
        let count = word(&c.inputs[6], 0) as i32;
        let mut r = world_reactor(count, [&c.inputs[1], &c.inputs[2], &c.inputs[3]], word(&c.inputs[5], 0), 0);
        for (i, a) in r.actors.iter_mut().enumerate() {
            if word(&c.inputs[19 + i], 0x8C) == 0 {
                a.behaviours.missing = None;
            }
        }
        let mut rng = mercs2_core::random::Lcg::new(word(&c.inputs[4], 0));
        let positions = world_positions(&c.inputs[15]);
        r.watch_panic(param, &positions, &mut rng);
        assert_eq!(rng.state, word(&c.outputs[0], 0), "generator of case {}", c.index);
        let mut n = 0;
        for (i, a) in r.actors.iter().enumerate() {
            let b = &a.behaviours.all[0];
            assert_eq!((b.at_70, b.at_74), (word(&c.outputs[1 + i], 0x70), word(&c.outputs[1 + i], 0x74)), "actor {i} of case {}", c.index);
            n += (b.at_74 != 0) as usize;
        }
        if n > 0 {
            woken += 1;
        } else {
            quiet += 1;
        }
    }
    assert!(woken > 0 && quiet > 0, "woken {woken} quiet {quiet}");
}

/// `0x59BC30`: `Reactor::gunfire` alarms every actor within 20 m (ground) of the weapon, stamps the cooldown and posts. Compared: the
/// cooldown word, each actor's +0x70 word, and that one post was made per alarmed actor. Not compared: the post's own words, which
/// `0x4F10D0` takes (the exe's call ran, but what it did with them is not captured), so the function is `ported-part`.
#[test]
fn fn_0059bc30_gunfire() {
    let v = load(include_str!("fn_vectors/0059bc30.vec"), "0x0059bc30");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut alarmed, mut quiet) = (0, 0);
    for c in ok {
        let event = WeaponEvent { weapon: word(&c.inputs[0], 0), hash: word(&c.inputs[0], 4) };
        let count = word(&c.inputs[6], 0) as i32;
        let mut r = world_reactor(count, [&c.inputs[1], &c.inputs[2], &c.inputs[3]], word(&c.inputs[4], 0), word(&c.inputs[5], 0));
        let positions = world_positions(&c.inputs[15]);
        let posts = r.gunfire(&event, &positions);
        assert!(posts.iter().all(|p| !p.at_2d_bit0), "bit 0 of +0x2D is cleared (0x59BD82), case {}", c.index);
        assert_eq!(r.cooldown.to_bits(), word(&c.outputs[0], 0), "cooldown of case {}", c.index);
        let mut n = 0;
        for (i, a) in r.actors.iter().enumerate() {
            assert_eq!(a.behaviours.all[0].at_70, word(&c.outputs[1 + i], 0x70), "actor {i} of case {}", c.index);
            n += (a.behaviours.all[0].at_70 != 0) as usize;
        }
        assert_eq!(posts.len(), n, "posts of case {}", c.index);
        if n > 0 {
            alarmed += 1;
        } else {
            quiet += 1;
        }
    }
    assert!(alarmed > 0 && quiet > 0, "alarmed {alarmed} quiet {quiet}");
}

/// `0x59B4E0`: `Reactor::alarm` sets the byte `+0x70` of the "Flee" behaviour the container answers, and with a flag whose low byte
/// is not 0 the cooldown; compared: the cooldown word and both behaviours' two words after the call. The probe (`0x8242B0`) and the
/// hash (`0x824270`) run as the exe's own code.
#[test]
fn fn_0059b4e0_alarm() {
    let v = load(include_str!("fn_vectors/0059b4e0.vec"), "0x0059b4e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let at = pool(&[0x80, 0x80, 0x98, 0x98, 0x90, 0x90, 0x20, 0x20, 0x20, 0x20]);
    let (mut set, mut unset, mut stamped) = (0, 0, 0);
    for c in ok {
        let index = word(&c.inputs[0], 0) as usize;
        let flag = word(&c.inputs[1], 0);
        let f = [&c.inputs[2][..], &c.inputs[3][..]];
        let actors = (0..2)
            .map(|i| Actor {
                behaviours: behaviours(&c.inputs[12 + i], &c.inputs[14 + i], &c.inputs[10 + i], &at[..2], f),
                ..Actor::default()
            })
            .collect();
        let mut r = Reactor { actors, clock: f32::from_bits(word(&c.inputs[4], 0)), cooldown: f32::from_bits(word(&c.inputs[5], 0)), ..Reactor::default() };
        r.alarm(index, flag & 0xFF != 0);
        assert_eq!(r.cooldown.to_bits(), word(&c.outputs[0], 0), "cooldown of case {}", c.index);
        let all = &r.actors[index].behaviours.all;
        for (i, b) in all.iter().enumerate() {
            assert_eq!((b.at_70, b.at_74), (word(&c.outputs[1 + i], 0x70), word(&c.outputs[1 + i], 0x74)), "behaviour {i} of case {}", c.index);
        }
        if all.iter().zip(f).any(|(b, f)| b.at_70 != word(f, 0x70)) {
            set += 1;
        } else {
            unset += 1;
        }
        if flag & 0xFF != 0 {
            stamped += 1;
        }
    }
    assert!(set > 0 && unset > 0 && stamped > 0, "set {set} unset {unset} stamped {stamped}");
}

/// `0x59B550`: `Reactor::pend` puts the guid in the first free word of the list; the whole 128 bytes after the call are compared.
#[test]
fn fn_0059b550_pend() {
    let v = load(include_str!("fn_vectors/0059b550.vec"), "0x0059b550");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut stored, mut dropped) = (0, 0);
    for c in ok {
        let guid = word(&c.inputs[0], 0);
        let mut r = Reactor::default();
        for (i, s) in r.pending.iter_mut().enumerate() {
            *s = word(&c.inputs[1], 4 * i);
        }
        let before = r.pending;
        r.pend(guid);
        for (i, s) in r.pending.iter().enumerate() {
            assert_eq!(*s, word(&c.outputs[0], 4 * i), "slot {i} of case {}", c.index);
        }
        if r.pending == before {
            dropped += 1;
        } else {
            stored += 1;
        }
    }
    assert!(stored > 0 && dropped > 0);
}

/// `0x59B270`: `Reactor::find` answers the index of the first actor with the guid; the exe answers that actor's address, which
/// is the word of the table input at `4 * index` (0 for none). The vectors hold 98 cases, all `returned`.
#[test]
fn fn_0059b270_find() {
    let v = load(include_str!("fn_vectors/0059b270.vec"), "0x0059b270");
    let (ok, other) = returned(&v);
    assert_eq!(other, 0);
    assert!(!ok.is_empty());
    let (mut hits, mut misses) = (0, 0);
    for c in ok {
        let guid = word(&c.inputs[1], 0);
        let count = word(&c.inputs[2], 0) as i32;
        let table = &c.inputs[3];
        let actors: Vec<Actor> = (0..count.clamp(0, 4) as usize)
            .map(|i| Actor { guid: word(&c.inputs[4 + i], 0x70), ..Actor::default() })
            .collect();
        let r = Reactor { actors, ..Reactor::default() };
        let exe = word(&c.outputs[0], 0);
        let port = match r.find(guid) {
            Some(i) => word(table, 4 * i),
            None => 0,
        };
        assert_eq!(exe, port, "guid {guid} count {count}");
        if exe == 0 {
            misses += 1;
        } else {
            hits += 1;
        }
    }
    assert!(hits > 0 && misses > 0);
}
