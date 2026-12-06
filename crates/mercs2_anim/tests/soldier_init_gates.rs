//! Gate A9: `mercs2_anim::soldier::LandMovement::init` (Init `0x73B550`) and the lookup cache `LookupCache` (`0x740880`)
//! against the exe's bytes run in the notes emulator
//! ([`a9_soldier_init_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a9_soldier_init_emu.py)):
//! the activation's controller build `0x689790` → stance dispatch `0x689B90` → the soldier pool `0x68BFB0` → Init, on the
//! mid-mission capture's twelve live soldiers and its hero (stance read as Upright), each case under four fills of the
//! memory the exe reads unwritten (allocations, the stack below the call, the uninitialised slot at `0x74876E`; the entry
//! stack shifted 0, 4, 8, 12 bytes): a word's mask is the bits equal in all four runs.
//!
//! Cases: `recycled` (the pool's free-list head, which still holds its last owner's state) and `fresh` (an empty free
//! list: the constructor `0x73A130` builds the node), each with the cache as captured (`hit`) and with every record's key
//! zeroed (`miss`: 29 lookups `0x743CD0` draw from the game LCG in `0x7409B0`'s order); the hero also with no inventory
//! record (`bare`) and with the class `0xD48C7D34` (`d48c`). `gate_data/a9/a9_soldier_init.tsv` (sha256 `9af71477…9e5151bb83b7`).
//! A constructed case, the hero with RTHuman `+0x3C` bit `0x20` set before the build (`recycled_hit_aim`, the generator run
//! with `--only 40005398 --cases recycled_hit_aim`): `gate_data/a9/a9_soldier_init_aim.tsv` (sha256 `6ceb34a5…e4ffc3a`).
//!
//! Per case: every node word the port models equals the exe's under the mask; every word Init changed (recycled) or the
//! build defined (fresh) is modelled, node plumbing, or [`UNMODELLED`]; the blend track arrays and the three MoveAim masks;
//! the key rewrite and record key; the cache's order and refilled record; the LCG after; the RTHuman `+0x3C` word after.

use std::collections::{BTreeMap, HashMap};

use mercs2_anim::foot_placement::EntityTransform;
use mercs2_anim::graph::{AnimAsset, Blend, BoneTable, ClipLookup, SamplerClip, Track};
use mercs2_anim::soldier::{
    track_fields, CacheRecord, LandMovement, LookupCache, SoldierInit, BLENDS, CACHE_RECORDS, FIELDS, FIELDS_BASE, FOOT, GLOBAL_SRT,
    HANDLES, HANDLE_TABLE, HAND_FIXUP, RESULT, SAMPLERS, SUBTRACTS,
};
use mercs2_core::random::Lcg;
use mercs2_formats::anim_select::LookupRow;

/// The 34 cases of the capture.
const TABLE: &str = "a9_soldier_init.tsv";
/// The hero's constructed case `recycled_hit_aim` alone (`--only 40005398 --cases recycled_hit_aim`).
const AIM_TABLE: &str = "a9_soldier_init_aim.tsv";

const CACHE_FIRST: u32 = 0xF7_9528;
const CACHE_STRIDE: u32 = 0x168;

/// Words Init changes that the port does not hold, with the reason.
const UNMODELLED: &[(u32, &str)] = &[
    // Foot Placement's two leg solvers (0x9EF650 objects): Init releases the old ones (0x744DB9) and builds new ones
    // (0x744E68, 0x744F1C); the port keeps their bones (`FootPlacement::leg_bones`, gated by A1b/A3), not the objects.
    (0x14C4 + 0x68, "Foot Placement leg solver 0"),
    (0x14C4 + 0x6C, "Foot Placement leg solver 1"),
];

#[derive(Clone, Debug, PartialEq)]
enum W {
    Num(u32, u32),
    Sym(String),
    Undefined,
}

fn word(s: &str) -> W {
    if s == "U" {
        return W::Undefined;
    }
    let (v, m) = s.split_once('/').map_or((s, None), |(v, m)| (v, Some(m)));
    if v.len() != 8 || v.contains('+') || v.contains('.') {
        assert!(m.is_none(), "{s}: a symbol with a mask");
        return W::Sym(v.to_string());
    }
    W::Num(hex(v), m.map_or(u32::MAX, hex))
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn f(s: &str) -> f32 {
    f32::from_bits(hex(s))
}

struct Gate {
    rows: Vec<Vec<String>>,
}

impl Gate {
    fn load(name: &str) -> Gate {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/a9").join(name);
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let rows = text.lines().filter(|l| !l.starts_with('#') && !l.starts_with("kind\t")).map(|l| l.split('\t').map(str::to_string).collect()).collect();
        Gate { rows }
    }

    fn all(&self, kind: &str, key: &str, case: &str) -> Vec<&Vec<String>> {
        self.rows.iter().filter(|r| r[0] == kind && r[1] == key && r[2] == case).collect()
    }

    fn one(&self, kind: &str, key: &str, case: &str) -> &Vec<String> {
        let v = self.all(kind, key, case);
        assert_eq!(v.len(), 1, "{kind} {key} {case}");
        v[0]
    }

    fn cases(&self) -> Vec<(String, String)> {
        self.rows.iter().filter(|r| r[0] == "in").map(|r| (r[1].clone(), r[2].clone())).collect()
    }
}

/// `(place, offset) -> word`: place -1 is the node, k the track array of blend k.
type Words = BTreeMap<(i32, u32), W>;

fn full(words: &str) -> Vec<W> {
    words.split(',').map(word).collect()
}

fn diff(base: &Words, place: i32, row: &str) -> Words {
    let mut w = base.clone();
    if row.is_empty() {
        return w;
    }
    for item in row.split(',') {
        let (off, v) = item.split_once('=').unwrap();
        w.insert((place, hex(off)), word(v));
    }
    w
}

fn sym(s: String) -> W {
    W::Sym(s)
}

fn num(v: u32) -> W {
    W::Num(v, u32::MAX)
}

fn b(x: f32) -> W {
    num(x.to_bits())
}

/// The port's words of `n`.
fn modelled(n: &LandMovement) -> Words {
    let mut w = Words::new();
    let mut put = |place: i32, off: u32, v: W| {
        w.insert((place, off), v);
    };
    put(-1, 0x28, sym(format!("N+{:X}", RESULT.0)));
    put(-1, 0x2C, num(n.guid));
    put(-1, 0x30, num(n.mode as u32));
    put(-1, 0x38, num(n.idle_state as u32));
    for k in 0..FIELDS {
        put(-1, FIELDS_BASE + 4 * k as u32, b(n.f[k]));
    }
    put(-1, 0x15EC, num(u32::from_le_bytes([n.b[0], n.b[1], n.b[2], n.b[3]])));
    put(-1, 0x15F0, num(u32::from_le_bytes([n.b[4], n.b[5], n.b[6], n.b[7]])));
    put(-1, 0x1600, num(u32::from(n.pooled)));
    for (s, off) in n.samplers.iter().zip(SAMPLERS) {
        put(-1, off + 0x28, s.clip.as_ref().map_or(num(0), |c| sym(format!("C{:08X}", c.hash))));
        put(-1, off + 0x30, b(s.time));
        put(-1, off + 0x34, b(s.rate));
        put(-1, off + 0x38, b(s.inv_rate));
        put(-1, off + 0x3C, num(u32::from(s.bones.is_some())));
        put(-1, off + 0x40, num(u32::from(s.flags)));
        put(-1, off + 0x44, num(s.owner));
        put(-1, off + 0x48, num(s.handle));
    }
    for (k, (spec, bl)) in BLENDS.iter().zip(&n.blends).enumerate() {
        let k = k as i32;
        let max = bl.slots().len() as u32;
        let single = bl.single().map_or(0xFF, |s| s as u32);
        put(-1, spec.offset + 0x28, sym(format!("A{k}+4")));
        put(-1, spec.offset + 0x6C, num(max | (bl.active().len() as u32) << 8 | single << 16));
        for (i, &slot) in bl.active().iter().enumerate() {
            put(-1, spec.offset + 0x2C + 4 * i as u32, sym(format!("A{k}+{:X}", 4 + 0x24 * slot)));
        }
        put(k, 0, num(max));
        for (j, t) in bl.slots().iter().enumerate() {
            let base = 4 + 0x24 * j as u32;
            put(k, base + 4, t.source.map_or(num(0), |s| sym(format!("N+{s:X}"))));
            put(k, base + 8, b(t.progress));
            put(k, base + 0xC, b(t.rate));
            put(k, base + 0x10, b(t.eased));
            put(k, base + 0x14, b(t.weight));
            put(k, base + 0x18, t.mask.as_ref().map_or(num(0), |_| sym(format!("M{k}.{j}"))));
            // the mask count word +0x1C and the flags byte +0x1E; the byte +0x1F is not held (0 from the constructor, a
            // recycled node's own value after Init: Init does not write it)
            put(k, base + 0x1C, W::Num(t.mask.as_ref().map_or(0, |m| m.len() as u32 & 0xFFFF) | u32::from(t.flags) << 16, 0x00FF_FFFF));
        }
    }
    for (word, blend, slot) in track_fields() {
        let k = BLENDS.iter().position(|s| s.offset == blend).unwrap();
        put(-1, word, sym(format!("A{k}+{:X}", 4 + 0x24 * slot)));
    }
    for (off, [a, c]) in SUBTRACTS.iter().copied().chain([HAND_FIXUP, FOOT]) {
        put(-1, off + 0x2C, sym(format!("N+{a:X}")));
        put(-1, off + 0x34, sym(format!("N+{c:X}")));
    }
    put(-1, RESULT.0 + 0x2C, sym(format!("N+{:X}", RESULT.1)));
    let h = &n.hand_fixup;
    let hb = HAND_FIXUP.0;
    for k in 0..4u32 {
        put(-1, hb + 0x38 + 4 * k, num(h.bones_38[k as usize]));
    }
    put(-1, hb + 0x48, num(h.w48[0]));
    put(-1, hb + 0x4C, num(h.w48[1]));
    put(-1, hb + 0x50, num(h.w50[0]));
    put(-1, hb + 0x54, num(h.w50[1]));
    put(-1, hb + 0x58, b(h.twist[0]));
    put(-1, hb + 0x5C, b(h.twist[1]));
    for (i, blk) in h.blocks.iter().enumerate() {
        let o = hb + 0x60 + 0x40 * i as u32;
        put(-1, o, num(u32::from(blk.bones[0]) | u32::from(blk.bones[1]) << 16));
        put(-1, o + 4, num(u32::from(blk.bones[2])));
        for k in 0..4 {
            put(-1, o + 0x10 + 4 * k, b(blk.v10[k as usize]));
            put(-1, o + 0x30 + 4 * k, b(blk.v30[k as usize]));
        }
        put(-1, o + 0x20, b(blk.f20));
        for k in 0..3 {
            put(-1, o + 0x24 + 4 * k, b(blk.v24[k as usize]));
        }
    }
    put(-1, hb + 0xE0, num(u32::from(h.b_e0)));
    for k in 0..3u32 {
        put(-1, hb + 0xE4 + 4 * k, b(h.v_e4[k as usize]));
        put(-1, hb + 0x190 + 4 * k, b(h.v_190[k as usize]));
    }
    put(-1, hb + 0xF0, num(h.counter_f0));
    put(-1, hb + 0x19C, num(h.counter_19c));
    for k in 0..4u32 {
        put(-1, hb + 0xF4 + 4 * k, b(h.q_f4[k as usize]));
        put(-1, hb + 0x1A0 + 4 * k, b(h.q_1a0[k as usize]));
    }
    put(-1, hb + 0x1B0, num(u32::from(h.b_1b0[0]) | u32::from(h.b_1b0[1]) << 8));
    let g = &n.global_srt;
    let gb = GLOBAL_SRT.0;
    put(-1, gb + 0x28, num(g.bone as u32));
    put(-1, gb + 0x2C, b(g.yaw));
    put(-1, gb + 0x30, b(g.lean));
    put(-1, gb + 0x34, b(g.y_offset));
    put(-1, gb + 0x3C, sym(format!("N+{:X}", GLOBAL_SRT.1)));
    for k in 0..3u32 {
        put(-1, gb + 0x40 + 4 * k, b(g.saved_translation[k as usize]));
    }
    put(-1, gb + 0x4C, num(g.counter));
    for k in 0..4u32 {
        put(-1, gb + 0x50 + 4 * k, b(g.saved_rotation[k as usize]));
    }
    let f = &n.foot;
    let fb = FOOT.0;
    put(-1, fb + 0x38, num(f.entity));
    put(-1, fb + 0x3C, b(f.offset));
    put(-1, fb + 0x40, b(f.target));
    for k in 0..3u32 {
        put(-1, fb + 0x44 + 4 * k, b(f.position[k as usize]));
    }
    put(-1, fb + 0x50, num(f.stamp));
    for k in 0..4u32 {
        put(-1, fb + 0x54 + 4 * k, b(f.orientation[k as usize]));
    }
    put(-1, fb + 0x64, num(u32::from(f.started) | u32::from(f.enabled) << 8));
    w
}

/// The node words the port holds as graph structure: every sub-node's vtable, type byte, flag words, output port list and
/// owner pointer, the port record heads, the blends' names, the controller-list link `+0x15F4`; each track's owner `+0x20`
/// (gate A8 holds them).
fn plumbing(place: i32, off: u32) -> bool {
    if place >= 0 {
        return off >= 4 && (off - 4) % 0x24 == 0x20;
    }
    let mut bases: Vec<u32> = vec![0];
    bases.extend(SAMPLERS);
    bases.extend(BLENDS.iter().map(|b| b.offset));
    bases.extend(SUBTRACTS.iter().map(|s| s.0));
    bases.extend([HAND_FIXUP.0, GLOBAL_SRT.0, FOOT.0, RESULT.0]);
    if bases.iter().any(|&b| [b, b + 4, b + 8, b + 0xC, b + 0x10, b + 0x14, b + 0x18, b + 0x1C, b + 0x24].contains(&off)) {
        return true;
    }
    if BLENDS.iter().any(|b| b.offset + 0x70 == off) || SAMPLERS.iter().any(|&s| s + 0x4C == off) {
        return true;
    }
    if SUBTRACTS.iter().map(|s| s.0).chain([HAND_FIXUP.0, FOOT.0]).any(|o| off == o + 0x28 || off == o + 0x30) {
        return true;
    }
    [GLOBAL_SRT.0 + 0x38, RESULT.0 + 0x28, 0x15F4, 0x15F8, 0x15FC].contains(&off) || UNMODELLED.iter().any(|u| u.0 == off)
}

fn num_of(w: &Words, place: i32, off: u32) -> u32 {
    match w.get(&(place, off)) {
        Some(W::Num(v, _)) => *v,
        other => panic!("({place}, +0x{off:X}): {other:?} is not a number"),
    }
}

fn fl(w: &Words, place: i32, off: u32) -> f32 {
    f32::from_bits(num_of(w, place, off))
}

fn clip_of(hash: u32) -> SamplerClip {
    SamplerClip { hash, duration: 0.0, root_speed: 0.0, events: Vec::new(), track_bones: Vec::new() }
}

/// A node holding the words `w` (the recycled node as Init finds it).
fn node_from(w: &Words) -> LandMovement {
    let mut n = LandMovement::new(0).unwrap();
    n.guid = num_of(w, -1, 0x2C);
    n.mode = num_of(w, -1, 0x30) as i32;
    n.idle_state = num_of(w, -1, 0x38) as i32;
    for k in 0..FIELDS {
        n.f[k] = fl(w, -1, FIELDS_BASE + 4 * k as u32);
    }
    let lo = num_of(w, -1, 0x15EC).to_le_bytes();
    let hi = num_of(w, -1, 0x15F0).to_le_bytes();
    n.b = [lo[0], lo[1], lo[2], lo[3], hi[0], hi[1], hi[2], hi[3]];
    n.pooled = num_of(w, -1, 0x1600) & 0xFF != 0;
    for (s, off) in n.samplers.iter_mut().zip(SAMPLERS) {
        s.clip = match &w[&(-1, off + 0x28)] {
            W::Sym(c) => Some(clip_of(hex(&c[1..]))),
            W::Num(0, _) => None,
            other => panic!("sampler +0x{off:X} asset {other:?}"),
        };
        s.time = fl(w, -1, off + 0x30);
        s.rate = fl(w, -1, off + 0x34);
        s.inv_rate = fl(w, -1, off + 0x38);
        s.bones = (num_of(w, -1, off + 0x3C) != 0).then(Vec::new);
        s.flags = num_of(w, -1, off + 0x40) as u8;
        s.owner = num_of(w, -1, off + 0x44);
        s.handle = num_of(w, -1, off + 0x48);
    }
    for (k, spec) in BLENDS.iter().enumerate() {
        let place = k as i32;
        let packed = num_of(w, -1, spec.offset + 0x6C);
        let max = (packed & 0xFF) as usize;
        let count = (packed >> 8 & 0xFF) as usize;
        let single = packed >> 16 & 0xFF;
        let active = (0..count)
            .map(|i| match &w[&(-1, spec.offset + 0x2C + 4 * i as u32)] {
                W::Sym(s) => (hex(s.split_once('+').unwrap().1) as usize - 4) / 0x24,
                other => panic!("{} active {i}: {other:?}", spec.name),
            })
            .collect();
        let slots = (0..max)
            .map(|j| {
                let base = 4 + 0x24 * j as u32;
                let source = match &w[&(place, base + 4)] {
                    W::Sym(s) => Some(hex(s.strip_prefix("N+").unwrap())),
                    _ => None,
                };
                let w1c = num_of(w, place, base + 0x1C);
                let mask = match &w[&(place, base + 0x18)] {
                    W::Num(0, _) => None,
                    _ => Some(vec![0.0; (w1c & 0xFFFF) as usize]),
                };
                Track {
                    source,
                    progress: fl(w, place, base + 8),
                    rate: fl(w, place, base + 0xC),
                    eased: fl(w, place, base + 0x10),
                    weight: fl(w, place, base + 0x14),
                    mask,
                    flags: (w1c >> 16) as u8,
                    owner: num_of(w, place, base + 0x20),
                }
            })
            .collect();
        n.blends[k] = Blend::from_state(slots, active, (single != 0xFF).then_some(single as usize), 0).unwrap();
    }
    let hb = HAND_FIXUP.0;
    let h = &mut n.hand_fixup;
    for k in 0..4u32 {
        h.bones_38[k as usize] = num_of(w, -1, hb + 0x38 + 4 * k);
    }
    h.w48 = [num_of(w, -1, hb + 0x48), num_of(w, -1, hb + 0x4C)];
    h.w50 = [num_of(w, -1, hb + 0x50), num_of(w, -1, hb + 0x54)];
    h.twist = [fl(w, -1, hb + 0x58), fl(w, -1, hb + 0x5C)];
    for (i, blk) in h.blocks.iter_mut().enumerate() {
        let o = hb + 0x60 + 0x40 * i as u32;
        let w0 = num_of(w, -1, o);
        blk.bones = [w0 as u16, (w0 >> 16) as u16, num_of(w, -1, o + 4) as u16];
        for k in 0..4 {
            blk.v10[k as usize] = fl(w, -1, o + 0x10 + 4 * k);
            blk.v30[k as usize] = fl(w, -1, o + 0x30 + 4 * k);
        }
        blk.f20 = fl(w, -1, o + 0x20);
        for k in 0..3 {
            blk.v24[k as usize] = fl(w, -1, o + 0x24 + 4 * k);
        }
    }
    h.b_e0 = num_of(w, -1, hb + 0xE0) as u8;
    for k in 0..3u32 {
        h.v_e4[k as usize] = fl(w, -1, hb + 0xE4 + 4 * k);
        h.v_190[k as usize] = fl(w, -1, hb + 0x190 + 4 * k);
    }
    h.counter_f0 = num_of(w, -1, hb + 0xF0);
    h.counter_19c = num_of(w, -1, hb + 0x19C);
    for k in 0..4u32 {
        h.q_f4[k as usize] = fl(w, -1, hb + 0xF4 + 4 * k);
        h.q_1a0[k as usize] = fl(w, -1, hb + 0x1A0 + 4 * k);
    }
    let w1b0 = num_of(w, -1, hb + 0x1B0);
    h.b_1b0 = [w1b0 as u8, (w1b0 >> 8) as u8];
    let gb = GLOBAL_SRT.0;
    let g = &mut n.global_srt;
    g.bone = num_of(w, -1, gb + 0x28) as usize;
    g.yaw = fl(w, -1, gb + 0x2C);
    g.lean = fl(w, -1, gb + 0x30);
    g.y_offset = fl(w, -1, gb + 0x34);
    for k in 0..3u32 {
        g.saved_translation[k as usize] = fl(w, -1, gb + 0x40 + 4 * k);
    }
    g.counter = num_of(w, -1, gb + 0x4C);
    for k in 0..4u32 {
        g.saved_rotation[k as usize] = fl(w, -1, gb + 0x50 + 4 * k);
    }
    let fb = FOOT.0;
    let ft = &mut n.foot;
    ft.entity = num_of(w, -1, fb + 0x38);
    ft.offset = fl(w, -1, fb + 0x3C);
    ft.target = fl(w, -1, fb + 0x40);
    for k in 0..3u32 {
        ft.position[k as usize] = fl(w, -1, fb + 0x44 + 4 * k);
    }
    ft.stamp = num_of(w, -1, fb + 0x50);
    for k in 0..4u32 {
        ft.orientation[k as usize] = fl(w, -1, fb + 0x54 + 4 * k);
    }
    let w64 = num_of(w, -1, fb + 0x64);
    ft.started = w64 & 0xFF != 0;
    ft.enabled = w64 >> 8 & 0xFF != 0;
    n
}

/// The cache as a gate row set holds it (`cache` rows of `kind`).
fn cache_from(g: &Gate, kind: &str) -> LookupCache {
    let values: Vec<u32> = g.rows.iter().filter(|r| r[0] == "set").map(|r| hex(&r[4])).collect();
    let mut c = LookupCache::new(values).unwrap();
    let rows = g.all("cache", "-", kind);
    assert_eq!(rows.len(), CACHE_RECORDS, "{kind}");
    c.order = rows.iter().map(|r| ((hex(r[4].split(',').next().unwrap()) - CACHE_FIRST) / CACHE_STRIDE) as usize).collect();
    for r in rows {
        let w: Vec<u32> = r[4].split(',').map(hex).collect();
        let k = ((w[0] - CACHE_FIRST) / CACHE_STRIDE) as usize;
        let mut rec = CacheRecord { key: w[1], lookups: c.records[k].lookups };
        if w.len() > 2 {
            for i in 0..29 {
                rec.lookups[i] = ClipLookup { clip: w[2 + 3 * i], min: f32::from_bits(w[3 + 3 * i]), max: f32::from_bits(w[4 + 3 * i]) };
            }
        }
        c.records[k] = rec;
    }
    c
}

struct Run {
    words: Words,
    node: LandMovement,
    cache: LookupCache,
    lcg: u32,
    rt: u16,
    queried: Vec<u32>,
}

/// Init on the case's node as the port runs it; `tamper` changes the node before Init (negative controls).
fn run(g: &Gate, key: &str, case: &str, tamper: &dyn Fn(&mut LandMovement)) -> Result<Run, String> {
    let inp = g.one("in", key, case);
    let i: Vec<&str> = inp[4].split(',').collect();
    let skel = i[1];
    let sk: Vec<&str> = g.one("skel", skel, "-")[4].split(',').collect();
    let bone_count: usize = sk[2].parse().unwrap();
    let (hashes, values): (Vec<u32>, Vec<u32>) = g.one("bone", skel, "-")[4]
        .split(',')
        .map(|p| {
            let (h, v) = p.split_once(':').unwrap();
            (hex(h), hex(v))
        })
        .unzip();
    assert_eq!(hashes.len(), sk[0].parse::<usize>().unwrap());
    let bones = BoneTable::new(hashes, values, hex(sk[1])).unwrap();
    let mut refq = vec![[0.0f32; 4]; bone_count];
    for r in g.all("refq", skel, "-") {
        let q: Vec<f32> = r[4].split(',').map(f).collect();
        refq[r[3].parse::<usize>().unwrap()] = [q[0], q[1], q[2], q[3]];
    }
    let phys: HashMap<u32, f32> = g.all("phys", key, "-").iter().map(|r| (hex(&r[3]), f(&r[4]))).collect();
    let rec28: HashMap<u32, f32> = g.all("rec28", key, "-").iter().map(|r| (hex(&r[3]), f(&r[4]))).collect();
    let xf: Vec<u32> = g.one("xf", key, "-")[4].split(',').map(hex).collect();
    let kw: Vec<&str> = g.one("keyw", key, case)[4].split(';').collect();
    let built: Vec<u32> = kw[0].split(',').map(hex).collect();
    let rewritten: Vec<u32> = kw[1].split(',').map(hex).collect();
    let record = hex(kw[2]);
    assert_eq!(hex(i[2]), HANDLE_TABLE, "{key} {case}: table");
    let input = SoldierInit {
        guid: hex(key),
        bones: &bones,
        bone_count,
        reference_rotations: &refq,
        handles: &HANDLES,
        table: HANDLE_TABLE,
        key: built.clone().try_into().unwrap(),
        is_player: i[0] == "1",
        primary_class: if hex(i[3]) == 0 { mercs2_formats::anim_select::EQUIPMENT_BARE } else { hex(i[4]) },
        transform: EntityTransform {
            position: [f32::from_bits(xf[0]), f32::from_bits(xf[1]), f32::from_bits(xf[2])],
            stamp: xf[3],
            orientation: [f32::from_bits(xf[4]), f32::from_bits(xf[5]), f32::from_bits(xf[6]), f32::from_bits(xf[7])],
        },
        physics: [phys[&0x20], phys[&0x24], phys[&0x28], phys[&0x2C], phys[&0x40], phys[&0x44], phys[&0x54]],
        animation_system: [rec28[&0x28], rec28[&0x2C], rec28[&0x30]],
    };
    let kind = case.split('_').nth(1).unwrap();
    let mut cache = cache_from(g, kind);
    assert_eq!(cache.rewrite(input.key).to_vec(), rewritten, "{key} {case}: the key rewrite 0x740C10");
    assert_eq!(LookupCache::record_key(&cache.rewrite(input.key), HANDLE_TABLE), record, "{key} {case}: the record key 0x7408C0");

    let looks = g.all("look", key, case);
    let rows: HashMap<u32, Option<LookupRow>> = looks
        .iter()
        .map(|r| {
            let w: Vec<&str> = r[4].split(',').collect();
            let handle = hex(w[0]);
            let row = (w[6] == "1").then(|| LookupRow {
                handle,
                character: 0,
                gender: 0,
                primary_equipment_class: 0,
                primary_equipment_name: 0,
                in_use_equipment_class: 0,
                in_use_equipment_name: 0,
                clips: w[10..].iter().map(|c| hex(c)).collect(),
                min_time_scale: f(w[8]),
                max_time_scale: f(w[9]),
            });
            if let Some(row) = &row {
                assert_eq!(row.clips.len(), w[7].parse::<usize>().unwrap());
            }
            (handle, row)
        })
        .collect();
    let types: HashMap<u32, u16> = g.rows.iter().filter(|r| r[0] == "atype").map(|r| (hex(&r[3]), u16::from_str_radix(&r[4], 16).unwrap())).collect();

    let (mut node, base) = if case.starts_with("recycled") {
        let mut pre: Words = full(&g.one("pre", "-", "recycled")[4]).into_iter().enumerate().map(|(k, v)| ((-1, 4 * k as u32), v)).collect();
        for r in g.all("apre", "-", "recycled") {
            let k: i32 = r[3].parse().unwrap();
            for (j, v) in full(&r[4]).into_iter().enumerate() {
                pre.insert((k, 4 * j as u32), v);
            }
        }
        (node_from(&pre), pre)
    } else {
        let mut n = LandMovement::new(0)?;
        n.pooled = true;
        (n, Words::new())
    };
    tamper(&mut node);
    let lcg = g.one("lcg", key, case)[4].split(',').map(hex).collect::<Vec<_>>();
    let rth = g.one("rth", key, case)[4].split(',').map(hex).collect::<Vec<_>>();
    let mut rng = Lcg::new(lcg[0]);
    // the gate's word is after the whole 0x689790: the stance dispatch first clears bits 8 and 15 (`and word [eax+0x3C],
    // 0x7EFF` at 0x689BAF, mercs2_engine spawn.rs `human_animation_complete`), then Init clears 0x20 (0x7405C2). No captured
    // human holds 0x20 before; the constructed case `recycled_hit_aim` (a9_soldier_init_aim.tsv) sets it first.
    let mut rt = (rth[0] as u16) & 0x7EFF;
    let mut queried = Vec::new();
    node.init(
        &input,
        &mut cache,
        |handle, k| {
            assert_eq!(k.to_vec(), rewritten, "the query's key");
            queried.push(handle);
            rows.get(&handle).unwrap_or_else(|| panic!("{key} {case}: handle 0x{handle:08X} queried, the exe did not")).clone()
        },
        |clip| types.get(&clip).map(|&kind| AnimAsset { kind, clip: clip_of(clip) }),
        &mut rng,
        &mut rt,
    )?;

    let nrow = g.one("node", key, case);
    let mut words = if nrow[3] == "full" {
        full(&nrow[4]).into_iter().enumerate().map(|(k, v)| ((-1, 4 * k as u32), v)).collect()
    } else {
        diff(&base, -1, &nrow[4])
    };
    for r in g.all("alloc", key, case) {
        let (k, how) = r[3].split_once(':').unwrap();
        let k: i32 = k.parse().unwrap();
        if how == "full" {
            for (j, v) in full(&r[4]).into_iter().enumerate() {
                words.insert((k, 4 * j as u32), v);
            }
        } else {
            words = diff(&words, k, &r[4]);
        }
    }
    Ok(Run { words, node, cache, lcg: rng.state, rt, queried })
}

/// Every modelled word against the exe's, and every word Init changed / defined that nothing covers.
fn compare(g: &Gate, case: &str, run: &Run) -> (Vec<String>, Vec<String>) {
    let model = modelled(&run.node);
    let mut wrong = Vec::new();
    for (k, v) in &model {
        let ok = match (v, run.words.get(k)) {
            (_, None) => {
                wrong.push(format!("{k:?}: modelled, not in the gate"));
                continue;
            }
            (_, Some(W::Undefined)) => true,
            (W::Num(a, pm), Some(W::Num(c, m))) => a & m & pm == c & m & pm,
            (a, Some(c)) => a == c,
        };
        if !ok {
            wrong.push(format!("{k:?}: port {v:?}, exe {:?}", run.words[k]));
        }
    }
    let base: Option<Words> = case.starts_with("recycled").then(|| {
        let mut pre: Words = full(&g.one("pre", "-", "recycled")[4]).into_iter().enumerate().map(|(k, v)| ((-1, 4 * k as u32), v)).collect();
        for r in g.all("apre", "-", "recycled") {
            let k: i32 = r[3].parse().unwrap();
            for (j, v) in full(&r[4]).into_iter().enumerate() {
                pre.insert((k, 4 * j as u32), v);
            }
        }
        pre
    });
    let mut uncovered = Vec::new();
    for (k, v) in &run.words {
        if model.contains_key(k) || plumbing(k.0, k.1) || matches!(v, W::Undefined | W::Num(_, 0)) {
            continue;
        }
        if let Some(pre) = &base {
            if pre.get(k) == Some(v) {
                continue;
            }
        } else if (k.0 < 0 && SAMPLERS.iter().any(|&s| k.1 == s + 0x4C || k.1 == s + 0x2C)) || (k.0 >= 0 && k.1 >= 4 && (k.1 - 4) % 0x24 == 0) {
            // a fresh node's constructor words Init does not write (the recycled cases show it): the samplers' `+0x4C`
            // byte and `+0x2C` word (0 from `0x743F20`), the tracks' pose pointer `+0x00` (gate A8 holds the constructor)
            continue;
        }
        uncovered.push(format!("{k:?}: {v:?}"));
    }
    (wrong, uncovered)
}

fn check(g: &Gate, key: &str, case: &str) -> Result<(usize, usize), String> {
    let run = run(g, key, case, &|_| {})?;
    let (wrong, uncovered) = compare(g, case, &run);
    if !wrong.is_empty() || !uncovered.is_empty() {
        return Err(format!(
            "{key} {case}: {} words differ:\n{}\n{} changed words not modelled:\n{}",
            wrong.len(),
            wrong.join("\n"),
            uncovered.len(),
            uncovered.join("\n")
        ));
    }
    let lcg: Vec<u32> = g.one("lcg", key, case)[4].split(',').map(hex).collect();
    if run.lcg != lcg[1] {
        return Err(format!("{key} {case}: LCG 0x{:08X}, exe 0x{:08X}", run.lcg, lcg[1]));
    }
    let rth: Vec<u32> = g.one("rth", key, case)[4].split(',').map(hex).collect();
    if u32::from(run.rt) != rth[1] & 0xFFFF {
        return Err(format!("{key} {case}: RTHuman +0x3C 0x{:04X}, exe 0x{:08X}", run.rt, rth[1]));
    }
    let looks = g.all("look", key, case);
    let handles: Vec<u32> = looks.iter().map(|r| hex(r[4].split(',').next().unwrap())).collect();
    if run.queried != handles {
        return Err(format!("{key} {case}: queried {:08X?}, exe {handles:08X?}", run.queried));
    }
    let order: Vec<u32> = g.one("corder", key, case)[4].split(',').map(hex).collect();
    let port_order: Vec<u32> = run.cache.order.iter().map(|&r| CACHE_FIRST + CACHE_STRIDE * r as u32).collect();
    if port_order != order {
        return Err(format!("{key} {case}: cache order differs"));
    }
    for r in g.all("crec", key, case) {
        let w: Vec<u32> = r[4].split(',').map(hex).collect();
        let rec = &run.cache.records[((w[0] - CACHE_FIRST) / CACHE_STRIDE) as usize];
        let port: Vec<u32> = std::iter::once(rec.key).chain(rec.lookups.iter().flat_map(|l| [l.clip, l.min.to_bits(), l.max.to_bits()])).collect();
        if port != w[1..] {
            return Err(format!("{key} {case}: cache record 0x{:08X} differs", w[0]));
        }
    }
    let masks = g.all("mask", key, case);
    for r in &masks {
        let (k, t) = r[3].split_once('.').unwrap();
        let (k, t): (usize, usize) = (k.parse().unwrap(), t.parse().unwrap());
        let v: Vec<u32> = r[4].split(',').map(hex).collect();
        let m = run.node.blends[k].slots()[t].mask.as_ref().ok_or(format!("{key} {case}: track {k}.{t} has no mask"))?;
        if m.len() != v[0] as usize {
            return Err(format!("{key} {case}: mask {k}.{t} of {}, exe {}", m.len(), v[0]));
        }
        // the entries past the skeleton's bone count are the last owner's (Init does not write them): compared as far as Init writes
        let skel = g.one("in", key, case)[4].split(',').nth(1).unwrap();
        let n = g.one("skel", skel, "-")[4].split(',').nth(2).unwrap().parse::<usize>().unwrap();
        let port: Vec<u32> = m[..n].iter().map(|x| x.to_bits()).collect();
        if port != v[1..=n] {
            return Err(format!("{key} {case}: mask {k}.{t} differs"));
        }
    }
    Ok((modelled(&run.node).len(), masks.len()))
}

#[test]
fn soldier_init_matches_fun_0073b550_on_every_case() {
    let g = Gate::load(TABLE);
    let cases = g.cases();
    assert_eq!(cases.len(), 34, "13 humans x 2 recycled cases, 3 x 2 fresh, the hero's two constructed cases");
    let mut errors = Vec::new();
    for (key, case) in &cases {
        if let Err(e) = check(&g, key, case) {
            errors.push(e);
        }
    }
    assert!(errors.is_empty(), "{} of {} cases differ:\n{}", errors.len(), cases.len(), errors.join("\n\n"));
    println!("A9: {} cases of Init 0x73B550 equal the exe's", cases.len());
}

/// Negative control: a hit taken as a miss (the record key off by one bit) refills the tail record instead of moving the
/// hit to the head: the cache order then differs from the exe's.
#[test]
fn the_gate_rejects_a_hit_taken_as_a_miss() {
    let g = Gate::load(TABLE);
    let (key, case) = ("0x400408AA", "recycled_hit");
    let record = hex(g.one("keyw", key, case)[4].split(';').nth(2).unwrap());
    let mut cache = cache_from(&g, "hit");
    cache.fetch(record ^ 1, || Ok([ClipLookup::NONE; 29])).unwrap();
    let order: Vec<u32> = g.one("corder", key, case)[4].split(',').map(hex).collect();
    let port: Vec<u32> = cache.order.iter().map(|&r| CACHE_FIRST + CACHE_STRIDE * r as u32).collect();
    assert_ne!(port, order, "a miss leaves the hit case's order");
    let mut right = cache_from(&g, "hit");
    right.fetch(record, || panic!("the hit case's key misses")).unwrap();
    let port: Vec<u32> = right.order.iter().map(|&r| CACHE_FIRST + CACHE_STRIDE * r as u32).collect();
    assert_eq!(port, order);
}

/// Negative control: a fresh node in place of the recycled one (the last owner's state dropped) fails the recycled case.
#[test]
fn the_gate_rejects_a_fresh_node_for_a_recycled_one() {
    let g = Gate::load(TABLE);
    let (key, case) = ("0x400408AA", "recycled_hit");
    let run = run(&g, key, case, &|n| *n = LandMovement::new(0).unwrap()).unwrap();
    let (wrong, _) = compare(&g, case, &run);
    assert!(!wrong.is_empty(), "a fresh node passes the recycled case");
}

/// The constructed case: the hero's RTHuman `+0x3C` holds the aim bit `0x20` before the build (the generator sets it; no
/// captured human holds it), and the exe's word after has it clear (`0x740560`, `and word [eax+0x3C], 0xFFDF` at
/// `0x7405C2`). The whole case is checked as the captured ones are; a port that left the bit set would differ.
#[test]
fn soldier_init_clears_the_aim_bit_0x20() {
    let g = Gate::load(AIM_TABLE);
    let (key, case) = ("0x40005398", "recycled_hit_aim");
    assert_eq!(g.cases(), vec![(key.to_string(), case.to_string())]);
    let rth: Vec<u32> = g.one("rth", key, case)[4].split(',').map(hex).collect();
    assert_eq!((rth[0] & 0x20, rth[1] & 0x20), (0x20, 0), "the exe's word holds the bit before and not after");
    check(&g, key, case).unwrap();
    // negative control: the bit kept through Init is not the exe's word
    let mut kept = run(&g, key, case, &|_| {}).unwrap();
    kept.rt |= 0x20;
    assert_ne!(u32::from(kept.rt), rth[1] & 0xFFFF);
}

/// The key set `0x17CF828` built from the shipped AnimationLookup by `0x740D50`'s walk ([`LookupCache::of_lookup`]) equals the
/// mid-mission capture's, slot for slot (the gate's `set` rows: the 33 values and where the probe put them; every other slot
/// empty). Negative control: the rows walked last to first put the values in other slots.
///
/// Game-gated, built by the `retail` feature: reads the `vz.wad` named by the repo-root `.mercs2-local.toml` and fails if it
/// is absent (run with `cargo xtask retail-test`).
#[cfg(feature = "retail")]
#[test]
fn the_key_set_from_the_shipped_lookup_equals_the_capture() {
    use mercs2_anim::soldier::KEY_SET_SLOTS;
    use mercs2_formats::anim_select::{AnimSelector, ANIMLOOKUP};
    use mercs2_formats::ffcs::load_ffcs_archive;
    use mercs2_formats::sges::decompress_block;

    let path = mercs2_formats::game_paths::local_config_vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
    let mut f = std::fs::File::open(&path).unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
    let size = f.metadata().unwrap().len();
    let arch = load_ffcs_archive(&mut f, size).expect("ffcs archive");
    let rows: Vec<_> = arch.aset.iter().filter(|a| a.asset_hash == ANIMLOOKUP).collect();
    assert_eq!(rows.len(), 1, "one ASET row for the AnimationLookup in {}", path.display());
    assert!(rows[0].is_single_block());
    let dec = decompress_block(&mut f, &arch.indx, rows[0].block_index()).unwrap_or_else(|e| panic!("{e}"));
    let selector = AnimSelector::from_resident_block(&dec).unwrap().expect("the block carries the AnimationLookup");

    let g = Gate::load(TABLE);
    let mut captured = [0u32; KEY_SET_SLOTS];
    for r in g.rows.iter().filter(|r| r[0] == "set") {
        captured[r[3].parse::<usize>().unwrap()] = hex(&r[4]);
    }
    assert_eq!(captured.iter().filter(|&&v| v != 0).count(), 33);
    let cache = LookupCache::of_lookup(&selector).unwrap();
    assert_eq!(cache.key_values.len(), 33);
    assert_eq!(cache.key_set_slots(), captured, "the key set 0x17CF828");

    let mut reversed = selector.lookup_key_cells();
    reversed.reverse();
    assert_ne!(LookupCache::new(reversed).unwrap().key_set_slots(), captured, "the walk's order shows in the slots");
}
