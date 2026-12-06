//! Gate A8 (constructor): `mercs2_anim::soldier::LandMovement::new` against the exe's `0x73A130` run in the notes emulator
//! ([`a8_soldier_ctor_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a8_soldier_ctor_emu.py))
//! on node memory filled with 0x00 and with 0xFF: `gate_data/a8/a8_soldier_ctor.tsv` holds every word of the node and of the
//! eleven blend track arrays, pointers written as `N+off` (into the node), `Ak+off` (allocation k) and `OWNER`, with the mask of
//! the bits the constructor defines. The script also checks the 28 never-owned nodes of the new-game capture's soldier pool
//! against it (0 differences).
//!
//! Every defined word must be one the port models (equal under the mask), node plumbing the port holds as graph edges
//! (vtables, type bytes, flag words, output port lists, port counts, owner pointers, port record heads, blend names), or one
//! of [`UNMODELLED`], each with its reason.

use std::collections::BTreeMap;

use mercs2_anim::soldier::{track_fields, LandMovement, BLENDS, FOOT, GLOBAL_SRT, HAND_FIXUP, RESULT, SAMPLERS, SUBTRACTS};

const OWNER: u32 = 0x7000_0010;

/// Defined words the port does not hold, with the reason.
const UNMODELLED: &[(u32, &str)] = &[
    // GlobalSRT +0x4C: `add [eax+0x4C], 1` (0x7443CF) on unzeroed memory (catalog #88), the w lane after the saved translation
    // x y z; nothing in the port reads it.
    (0x1464 + 0x4C, "GlobalSRT +0x4C counter"),
    // Foot Placement +0x68 / +0x6C: the two leg solvers (0x9EF650 objects), null from the constructor (0x744BF5); Init
    // 0x744C20 releases any old ones and builds them (0x744E68, 0x744F1C). The port keeps the solvers' bones
    // (`FootPlacement::leg_bones`) and builds `ik::FootPlacementIkSolver` from them.
    (0x14C4 + 0x68, "Foot Placement leg solver 0"),
    (0x14C4 + 0x6C, "Foot Placement leg solver 1"),
];

#[derive(Clone, Debug, PartialEq)]
enum W {
    Num(u32),
    Sym(String),
}

type Words = BTreeMap<(i32, u32), (W, u32)>;

fn parse(v: &str) -> W {
    if let Some(h) = v.strip_prefix("0x") {
        W::Num(u32::from_str_radix(h, 16).unwrap())
    } else {
        W::Sym(v.to_string())
    }
}

/// `(where, offset) -> (value, mask)`: where is -1 for the node, k for allocation k.
fn gate() -> Words {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/a8/a8_soldier_ctor.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut w = Words::new();
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.starts_with("kind")) {
        let f: Vec<&str> = line.split('\t').collect();
        let place = match f[0] {
            "node" => -1,
            "alloc" => f[1].parse().unwrap(),
            "size" => continue,
            k => panic!("row kind {k}"),
        };
        let off = u32::from_str_radix(f[2], 16).unwrap();
        let mask = u32::from_str_radix(f[4].trim_start_matches("0x"), 16).unwrap();
        w.insert((place, off), (parse(f[3]), mask));
    }
    w
}

fn sym(s: String) -> W {
    W::Sym(s)
}

fn b(x: f32) -> W {
    W::Num(x.to_bits())
}

/// The port's words of a node it built with owner [`OWNER`].
fn modelled(n: &LandMovement) -> Words {
    let mut w = Words::new();
    let mut put = |place: i32, off: u32, v: W| {
        w.insert((place, off), (v, 0));
    };
    put(-1, 0x28, sym(format!("N+{:X}", RESULT.0)));
    put(-1, 0x2C, W::Num(n.guid));
    put(-1, 0x1600, W::Num(u32::from(n.pooled)));
    for (s, off) in n.samplers.iter().zip(SAMPLERS) {
        put(-1, off + 0x28, W::Num(s.clip.as_ref().map_or(0, |c| c.hash)));
        put(-1, off + 0x2C, W::Num(s.track_map.len() as u32));
        put(-1, off + 0x30, b(s.time));
        put(-1, off + 0x34, b(s.rate));
        put(-1, off + 0x38, b(s.inv_rate));
        put(-1, off + 0x3C, W::Num(u32::from(s.bones.is_some())));
        put(-1, off + 0x40, W::Num(u32::from(s.flags)));
        put(-1, off + 0x44, W::Num(s.owner));
        put(-1, off + 0x48, W::Num(s.handle));
    }
    for (k, (spec, bl)) in BLENDS.iter().zip(&n.blends).enumerate() {
        let k = k as i32;
        let max = bl.slots().len() as u32;
        let single = bl.single().map_or(0xFF, |s| s as u32);
        put(-1, spec.offset + 0x28, sym(format!("A{k}+4")));
        put(-1, spec.offset + 0x6C, W::Num(max | (bl.active().len() as u32) << 8 | single << 16));
        for (i, &slot) in bl.active().iter().enumerate() {
            put(-1, spec.offset + 0x2C + 4 * i as u32, sym(format!("A{k}+{:X}", 4 + 0x24 * slot)));
        }
        put(k, 0, W::Num(max));
        for (j, t) in bl.slots().iter().enumerate() {
            let base = 4 + 0x24 * j as u32;
            put(k, base + 4, t.source.map_or(W::Num(0), |s| sym(format!("N+{s:X}"))));
            put(k, base + 8, b(t.progress));
            put(k, base + 0xC, b(t.rate));
            put(k, base + 0x10, b(t.eased));
            put(k, base + 0x14, b(t.weight));
            put(k, base + 0x18, W::Num(u32::from(t.mask.is_some())));
            put(k, base + 0x1C, W::Num(u32::from(t.flags) << 16));
            put(k, base + 0x20, if t.owner == OWNER { sym("OWNER".into()) } else { W::Num(t.owner) });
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
    put(-1, hb + 0x48, W::Num(h.w48[0]));
    put(-1, hb + 0x4C, W::Num(h.w48[1]));
    for (i, blk) in h.blocks.iter().enumerate() {
        let o = hb + 0x60 + 0x40 * i as u32;
        put(-1, o, W::Num(u32::from(blk.bones[0]) | u32::from(blk.bones[1]) << 16));
        put(-1, o + 4, W::Num(u32::from(blk.bones[2])));
        for k in 0..4 {
            put(-1, o + 0x10 + 4 * k, b(blk.v10[k as usize]));
            put(-1, o + 0x30 + 4 * k, b(blk.v30[k as usize]));
        }
        put(-1, o + 0x20, b(blk.f20));
        for k in 0..3 {
            put(-1, o + 0x24 + 4 * k, b(blk.v24[k as usize]));
        }
    }
    put(-1, hb + 0xE0, W::Num(u32::from(h.b_e0)));
    for k in 0..3u32 {
        put(-1, hb + 0xE4 + 4 * k, b(h.v_e4[k as usize]));
        put(-1, hb + 0x190 + 4 * k, b(h.v_190[k as usize]));
    }
    put(-1, hb + 0xF0, W::Num(h.counter_f0));
    put(-1, hb + 0x19C, W::Num(h.counter_19c));
    for k in 0..4u32 {
        put(-1, hb + 0xF4 + 4 * k, b(h.q_f4[k as usize]));
        put(-1, hb + 0x1A0 + 4 * k, b(h.q_1a0[k as usize]));
    }
    put(-1, hb + 0x1B0, W::Num(u32::from(h.b_1b0[0]) | u32::from(h.b_1b0[1]) << 8));
    let g = &n.global_srt;
    let gb = GLOBAL_SRT.0;
    put(-1, gb + 0x28, W::Num(g.bone as u32));
    put(-1, gb + 0x2C, b(g.yaw));
    put(-1, gb + 0x30, b(g.lean));
    put(-1, gb + 0x34, b(g.y_offset));
    put(-1, gb + 0x3C, sym(format!("N+{:X}", GLOBAL_SRT.1)));
    for k in 0..3u32 {
        put(-1, gb + 0x40 + 4 * k, b(g.saved_translation[k as usize]));
    }
    for k in 0..4u32 {
        put(-1, gb + 0x50 + 4 * k, b(g.saved_rotation[k as usize]));
    }
    let f = &n.foot;
    let fb = FOOT.0;
    put(-1, fb + 0x38, W::Num(f.entity));
    put(-1, fb + 0x3C, b(f.offset));
    put(-1, fb + 0x40, b(f.target));
    for k in 0..3u32 {
        put(-1, fb + 0x44 + 4 * k, b(f.position[k as usize]));
    }
    put(-1, fb + 0x50, W::Num(f.stamp));
    for k in 0..4u32 {
        put(-1, fb + 0x54 + 4 * k, b(f.orientation[k as usize]));
    }
    put(-1, fb + 0x64, W::Num(u32::from(f.started) | u32::from(f.enabled) << 8));
    w
}

/// The node words the port holds as graph structure rather than values: every sub-node's vtable, type byte, flag word, output
/// port list, port count and owner pointer; the port record heads; the blends' names; the controller-list link `+0x15F4`.
fn plumbing() -> Vec<u32> {
    let mut bases: Vec<u32> = vec![0];
    bases.extend(SAMPLERS);
    bases.extend(BLENDS.iter().map(|b| b.offset));
    bases.extend(SUBTRACTS.iter().map(|s| s.0));
    bases.extend([HAND_FIXUP.0, GLOBAL_SRT.0, FOOT.0, RESULT.0]);
    let mut p: Vec<u32> = bases.iter().flat_map(|&b| [b, b + 4, b + 8, b + 0xC, b + 0x10, b + 0x14, b + 0x18, b + 0x1C, b + 0x24]).collect();
    p.extend(BLENDS.iter().map(|b| b.offset + 0x70));
    for off in SUBTRACTS.iter().map(|s| s.0).chain([HAND_FIXUP.0, FOOT.0]) {
        p.extend([off + 0x28, off + 0x30]);
    }
    p.extend([GLOBAL_SRT.0 + 0x38, RESULT.0 + 0x28, 0x15F4, 0x15F8, 0x15FC]);
    p
}

/// The words where the port and the exe differ, and the defined words the port neither models nor holds as plumbing.
fn compare(n: &LandMovement, gate: &Words) -> (Vec<String>, Vec<String>) {
    let model = modelled(n);
    let plumbing = plumbing();
    let mut wrong = Vec::new();
    for (key, (v, _)) in &model {
        let Some((g, mask)) = gate.get(key) else {
            wrong.push(format!("{key:?}: modelled, not in the gate"));
            continue;
        };
        let ok = match (v, g) {
            (W::Num(a), W::Num(c)) => a & mask == c & mask,
            (a, c) => a == c,
        };
        if !ok {
            wrong.push(format!("{key:?}: port {v:?}, exe {g:?} mask {mask:08X}"));
        }
    }
    let mut uncovered = Vec::new();
    for (key, (g, mask)) in gate {
        if *mask == 0 || model.contains_key(key) {
            continue;
        }
        let (place, off) = *key;
        let track_word = place >= 0 && (off == 0 || (off - 4) % 0x24 == 0);
        if track_word || (place < 0 && (plumbing.contains(&off) || UNMODELLED.iter().any(|u| u.0 == off))) {
            continue;
        }
        if place < 0 && SAMPLERS.iter().any(|&s| off == s + 0x4C) {
            // the sampler's +0x4C byte, 0 from both constructors (0x73A1DE-style inline stores, 0x743F73), not read by the port
            if let W::Num(0) = g {
                continue;
            }
        }
        uncovered.push(format!("{key:?}: {g:?} mask {mask:08X}"));
    }
    (wrong, uncovered)
}

#[test]
fn the_soldier_node_constructor_matches_fun_0073a130() {
    let gate = gate();
    let n = LandMovement::new(OWNER).unwrap();
    let (wrong, uncovered) = compare(&n, &gate);
    assert!(wrong.is_empty(), "{} words differ:\n{}", wrong.len(), wrong.join("\n"));
    assert!(uncovered.is_empty(), "{} defined words not modelled:\n{}", uncovered.len(), uncovered.join("\n"));
    let defined = gate.values().filter(|(_, m)| *m != 0).count();
    println!("A8 ctor: {} modelled words equal the exe's; {defined} defined words covered", modelled(&n).len());
}

/// Negative control: the mode-1 track of the aim blend on slot 0 instead of slot 1 (`0x73B30F` writes the track `+0x1048`).
#[test]
fn the_gate_rejects_the_aim_blend_mode_on_the_wrong_track() {
    let gate = gate();
    let mut n = LandMovement::new(OWNER).unwrap();
    let aim = BLENDS.iter().position(|b| b.offset == 0xFD0).unwrap();
    let slots = n.blends[aim].slots_mut();
    slots[1].flags &= 0xF8;
    slots[0].flags = (slots[0].flags & 0xF9) | 1;
    let (wrong, _) = compare(&n, &gate);
    assert_eq!(wrong.len(), 2, "{wrong:?}");
}

/// Negative control: a sampler whose wrapped bit is set as the inline constructor's `or bl, 3` would keep it without the
/// `and bl, 0xFB` (`0x743F2F`).
#[test]
fn the_gate_rejects_a_sampler_flag_left_wrapped() {
    let gate = gate();
    let mut n = LandMovement::new(OWNER).unwrap();
    n.samplers[0].flags |= 4;
    let (wrong, _) = compare(&n, &gate);
    assert_eq!(wrong.len(), 1, "{wrong:?}");
}
