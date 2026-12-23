//! Job `ap_facefx_tests`: FaceFX player and actor-runtime exe functions checked against their own bytes. Each
//! `fn_vectors/<va>*.yaml` is run by `mercs2_probe fn-vectors` on `mercs2_unpacked.exe`; the `.vec` file it wrote is
//! read here and fed to the port's own items, and every captured output is compared bit for bit.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The null name's handle the specs poke at `[0x17CF0E0]`.
    pub const NULL_NAME: u32 = 0x017C_F100;

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn dword(b: &[u8], off: usize) -> u64 {
        u64::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3], b[off + 4], b[off + 5], b[off + 6], b[off + 7]])
    }

    pub fn all_returned(cases: &[Case]) {
        for c in cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
        }
    }

    fn is_snan32(w: u32) -> bool {
        (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 && (w & 0x0040_0000) == 0
    }

    /// Whether any of the row's f32 input words is a signalling NaN.
    pub fn snan_row(words: &[u32]) -> bool {
        words.iter().any(|&w| is_snan32(w))
    }

    /// Compare an f32 word of the exe with the port's. The harness's emulator keeps a signalling NaN's bits through
    /// `fld m32`, a processor quiets it (main, 2026-12-21; the port follows the processor): on a row with a signalling
    /// NaN input, the top mantissa bit of every NaN output is set on both sides before comparing. The NaN an invalid
    /// operation gives is `0xFFC00000` on x86 and `0x7FC00000` on the arm64 machine the tests run on (main,
    /// 2026-12-22): that exact pair, the exe's value first, compares equal. Nothing else is loosened.
    pub fn same_f32(snan: bool, what: &str, exe: u32, rust: u32) {
        let quiet = |w: u32| if snan && (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 { w | 0x0040_0000 } else { w };
        let (e, r) = (quiet(exe), quiet(rust));
        if !(e == 0xFFC0_0000 && r == 0x7FC0_0000) {
            assert_eq!(e, r, "{what}");
        }
    }

    /// The name the specs' table gives an address: `N_k` = `0x17CF200 + 0x10 * k` is "n<k>".
    pub fn spec_name(addr: u32) -> String {
        format!("n{}", (addr - 0x017C_F200) / 0x10)
    }
}

use mercs2_anim::facefx::{player_state, FxPlayer};
use mercs2_anim::facefx_actor::{FxActorInstance, FxActorRuntime, UserValue};
use mercs2_formats::facefx::{Actor, Anim, AnimGroup, Node, NodeKind};
use support::{all_returned, dword, load, same_f32, snan_row, spec_name, word, NULL_NAME};

const FN_729320_ADDED: &str = include_str!("fn_vectors/00729320_added.vec");
const FN_727840: &str = include_str!("fn_vectors/00727840.vec");
const FN_726800: &str = include_str!("fn_vectors/00726800.vec");
const FN_726800_NOLIST: &str = include_str!("fn_vectors/00726800_nolist.vec");

const FN_7265B0: &str = include_str!("fn_vectors/007265b0.vec");
const FN_7265B0_NOLIST: &str = include_str!("fn_vectors/007265b0_nolist.vec");

/// The port's player from the 0x40 bytes of the exe's player (at instance `+0x10`); a name is the null (empty) name when
/// its word is 0 or the null handle, else the specs' name for the handle.
fn player_from<'a>(b: &[u8], actor: Option<&'a Actor>) -> FxPlayer<'a> {
    let mut p = FxPlayer::new();
    p.actor = actor;
    p.anim = (word(b, 0x14) != 0).then_some(&ANIM_STUB);
    p.group_name = name_of(word(b, 12));
    p.anim_name = name_of(word(b, 16));
    p.start = f64::from_bits(dword(b, 0x18));
    p.time20 = f64::from_bits(dword(b, 0x20));
    p.time28 = f64::from_bits(dword(b, 0x28));
    p.anim_time = f32::from_bits(word(b, 0x30));
    p.lead_in = f32::from_bits(word(b, 0x34));
    p.started = b[0x38] != 0;
    p.looping = b[0x39] != 0;
    p.flag3a = b[0x3a] != 0;
    p.state = word(b, 0x3c) as i32;
    p
}

/// The player's 0x40 bytes after the call against the port's player, every word. A name word 0 on entry becomes the null
/// handle when the exe compared it (the port holds the empty name either way).
fn same_player_bytes(case: u32, exe: &[u8], input: &[u8], p: &FxPlayer) {
    let at = |what: &str| format!("case {case}: {what}");
    assert_eq!(exe[..8], input[..8], "{}", at("vtable and +4"));
    assert_eq!(word(exe, 8) != 0, p.actor.is_some(), "{}", at("actor"));
    for (off, n, what) in [(12, &p.group_name, "group name"), (16, &p.anim_name, "anim name")] {
        assert_eq!(name_of(word(exe, off)), *n, "{}", at(what));
        if n.is_empty() && word(exe, off) != word(input, off) {
            assert_eq!(word(exe, off), NULL_NAME, "{}", at(what));
        }
        if !n.is_empty() {
            assert_eq!(word(exe, off), word(input, off), "{}", at(what));
        }
    }
    assert_eq!(word(exe, 0x14) != 0, p.anim.is_some(), "{}", at("anim"));
    assert_eq!(dword(exe, 0x18), p.start.to_bits(), "{}", at("start"));
    assert_eq!(dword(exe, 0x20), p.time20.to_bits(), "{}", at("+0x20"));
    assert_eq!(dword(exe, 0x28), p.time28.to_bits(), "{}", at("+0x28"));
    assert_eq!(word(exe, 0x30), p.anim_time.to_bits(), "{}", at("anim time"));
    assert_eq!(word(exe, 0x34), p.lead_in.to_bits(), "{}", at("lead-in"));
    assert_eq!([exe[0x38] != 0, exe[0x39] != 0, exe[0x3a] != 0], [p.started, p.looping, p.flag3a], "{}", at("flags"));
    assert_eq!(word(exe, 0x3c) as i32, p.state, "{}", at("state"));
}

/// The `(eax, ecx)` pairs the `pool_free` stub (0x72DFD0, stub 0) recorded: `u32 count`, then per call `u32 stub index,
/// u32 return address, u32 eax, u32 ecx`.
fn pool_frees(calls: &[u8]) -> Vec<(u32, u32)> {
    (0..word(calls, 0) as usize).map(|i| (word(calls, 4 + 16 * i + 8), word(calls, 4 + 16 * i + 12))).collect()
}

/// 0x7265B0 against the exe: the search of the added list in order by name (the first match), the stop of every registered
/// instance whose player is not stopped, has an actor and plays the group, the unlink, the free of the anim array and of the
/// 0x1C-byte node, the size - 1 and the result byte; every word of the actor, the list nodes, the players. Group nodes
/// hold no anims (the exe's destructor of each anim is a virtual call on the anim's own vtable).
#[test]
fn fn_007265b0_remove_anim_group() {
    let (mut removed, mut refused, mut stopped, mut skipped_state, mut skipped_actor, mut skipped_name) = (0, 0, 0, 0, 0, 0);
    let mut removed_at = [0usize; 3];
    let mut no_instance_list = 0;
    // The second file has a null instance list at `actor+0x70`: the exe allocates the sentinel and visits no instance.
    for (text, listed) in [(FN_7265B0, true), (FN_7265B0_NOLIST, false)] {
    let v = load(text, "0x007265b0");
    all_returned(&v.cases);
    for c in &v.cases {
        let inp = |i: usize| &c.inputs[i];
        let (selfb, namev, sent) = (inp(0), inp(1), inp(2));
        let gs = [inp(3), inp(4), inp(5)];
        let g_addr = [word(sent, 20), word(gs[0], 20), word(gs[1], 20)];
        let name = spec_name(word(namev, 0));
        let actor = empty_actor();
        let listed_groups: Vec<AnimGroup> = gs.iter().map(|g| AnimGroup { name: spec_name(word(g, 4)), anims: vec![] }).collect();
        let mut rt = FxActorRuntime::new(&actor);
        rt.added_groups = listed_groups.iter().collect();
        rt.instances = if listed { vec![0, 1, 2] } else { vec![] };
        let mut insts: Vec<FxActorInstance> = (0..3)
            .map(|k| {
                let b = inp(11 + k);
                let mut i = FxActorInstance::new();
                i.player = player_from(&b[0x10..0x50], (word(b, 0x18) != 0).then_some(&actor));
                i
            })
            .collect();
        let before: Vec<(i32, String)> = insts.iter().map(|i| (i.player.state, i.player.group_name.clone())).collect();
        let at = rt.added_groups.iter().position(|g| g.name == name);
        let got = rt.remove_anim_group(&mut insts, &name);

        let out = |i: usize| &c.outputs[i];
        assert_eq!(out(0)[0], u8::from(got), "case {}: returned", c.index);
        assert_eq!(got, at.is_some());
        // The actor: the size drops by one on a removal, every other word as given.
        for off in (0..132).step_by(4) {
            let (e, i) = (word(out(1), off), word(selfb, off));
            match off {
                108 => assert_eq!(e as usize, rt.added_groups.len(), "case {}: size", c.index),
                112 if !listed => {
                    assert_eq!(e != 0, got, "case {}: the sentinel is created by a removal only", c.index);
                    no_instance_list += usize::from(got);
                }
                _ => assert_eq!(e, i, "case {}: actor word +{off:#x}", c.index),
            }
        }
        // The list in order from the sentinel's next, by name, against the port's.
        let outs = [out(3), out(4), out(5)];
        let mut walk = Vec::new();
        let mut p = word(out(2), 20);
        while p != word(selfb, 104) {
            let k = g_addr.iter().position(|&a| a == p).expect("a node of the list");
            walk.push(spec_name(word(if k == at.unwrap_or(9) { gs[k] } else { outs[k] }, 4)));
            p = word(outs[k], 20);
        }
        assert_eq!(walk, rt.added_groups.iter().map(|g| g.name.clone()).collect::<Vec<_>>(), "case {}: the list", c.index);
        let frees = pool_frees(out(13));
        if let Some(r) = at {
            removed += 1;
            removed_at[r] += 1;
            assert_eq!(word(outs[r], 0), 0x00BD_256C, "case {}: the removed node's vtable", c.index);
            assert_eq!(frees, vec![(word(gs[r], 8), word(gs[r], 12) * 0x58), (g_addr[r], 0x1C)], "case {}: freed blocks", c.index);
        } else {
            refused += 1;
            assert!(frees.is_empty());
            for k in 0..3 {
                assert_eq!(outs[k][..], gs[k][..], "case {}: node {k} untouched", c.index);
            }
        }
        // The players.
        for k in 0..3 {
            let (b_in, b_out) = (inp(11 + k), out(10 + k));
            assert_eq!(b_out[..0x10], b_in[..0x10]);
            assert_eq!(b_out[0x50..], b_in[0x50..]);
            same_player_bytes(c.index, &b_out[0x10..0x50], &b_in[0x10..0x50], &insts[k].player);
            let (state0, ref g0) = before[k];
            if !listed {
                assert_eq!(b_out[..], b_in[..], "case {}: no instance list, no player is touched", c.index);
            } else if at.is_some() && *g0 == name {
                if state0 == player_state::STOPPED {
                    skipped_state += 1;
                } else if word(b_in, 0x18) == 0 {
                    skipped_actor += 1;
                } else {
                    stopped += 1;
                    assert_eq!(insts[k].player.state, player_state::STOPPED);
                }
            } else if at.is_some() {
                skipped_name += 1;
            }
        }
    }
    }
    assert!(removed_at.iter().all(|&n| n > 0) && no_instance_list > 0, "{removed_at:?} {no_instance_list}");
    assert!(refused > 0 && stopped > 0 && skipped_state > 0 && skipped_actor > 0 && skipped_name > 0, "{removed} {refused} {stopped} {skipped_state} {skipped_actor} {skipped_name}");
}

const FN_726430: &str = include_str!("fn_vectors/00726430.vec");

/// The calls a vectors file's `calls` capture holds: `(stub index, eax-or-first argument, second argument)`, in call order.
fn stub_calls(calls: &[u8]) -> Vec<(u32, u32, u32)> {
    (0..word(calls, 0) as usize).map(|i| (word(calls, 4 + 16 * i), word(calls, 4 + 16 * i + 8), word(calls, 4 + 16 * i + 12))).collect()
}

/// 0x726430 against the exe: a name found in the added list, the array (count taken) or the default group refuses; else the
/// group is appended to the added list as a node of the same name (the exe's node: vtable `0xBD250C`, no anims, linked
/// before the sentinel, the size + 1) and its anims are linked to the actor's nodes (`0x72B900(node, actor+0x28)`, a stub
/// here). The anims' copy is not run: the set has no anims (the copy of an anim is `0x72AE50`).
#[test]
fn fn_00726430_add_anim_group() {
    let v = load(FN_726430, "0x00726430");
    all_returned(&v.cases);
    let (mut added, mut in_list, mut in_array, mut in_default) = (0, 0, 0, 0);
    for c in &v.cases {
        let inp = |i: usize| &c.inputs[i];
        let (set, actor_b, sent, g0, g1, groups) = (inp(0), inp(1), inp(2), inp(3), inp(4), inp(5));
        let mut groups_v = vec![AnimGroup { name: name_of(word(actor_b, 0x4c)), anims: vec![] }];
        for i in 0..word(actor_b, 0x64) as usize {
            groups_v.push(AnimGroup { name: spec_name(word(groups, 4 + 0x14 * i)), anims: vec![] });
        }
        let actor = Actor { groups: groups_v, ..empty_actor() };
        let listed_groups = [AnimGroup { name: spec_name(word(g0, 4)), anims: vec![] }, AnimGroup { name: spec_name(word(g1, 4)), anims: vec![] }];
        let group = AnimGroup { name: spec_name(word(set, 0x10)), anims: vec![] };
        let mut rt = FxActorRuntime::new(&actor);
        rt.added_groups = listed_groups.iter().collect();
        let got = rt.add_anim_group(&group);

        let out = |i: usize| &c.outputs[i];
        assert_eq!(out(0)[0], u8::from(got), "case {}: returned", c.index);
        assert_eq!(out(1)[..], set[..], "case {}: the set is untouched", c.index);
        for off in (0..132).step_by(4) {
            let (e, i) = (word(out(2), off), word(actor_b, off));
            match off {
                108 => assert_eq!(e as usize, rt.added_groups.len(), "case {}: size", c.index),
                0x4c if i == 0 => assert!(e == 0 || e == NULL_NAME, "case {}: default name", c.index),
                _ => assert_eq!(e, i, "case {}: actor word +{off:#x}", c.index),
            }
        }
        let calls = stub_calls(out(7));
        let (sent_addr, g0_addr, g1_addr) = (word(actor_b, 104), word(sent, 20), word(g0, 20));
        if got {
            added += 1;
            let node = word(out(3), 24);
            assert_eq!(node, 0x0C00_0000, "case {}: the first block the allocator gives", c.index);
            let n = &out(8)[..0x1C];
            assert_eq!(word(n, 0), 0x00BD_250C, "case {}: node vtable", c.index);
            assert_eq!(spec_name(word(n, 4)), rt.added_groups[2].name, "case {}: node name", c.index);
            assert_eq!(word(n, 4), word(set, 0x10), "case {}: node name handle", c.index);
            assert_eq!([word(n, 8), word(n, 12), word(n, 16)], [0, 0, 0], "case {}: no anims", c.index);
            assert_eq!([word(n, 0x14), word(n, 0x18)], [sent_addr, g1_addr], "case {}: node links", c.index);
            assert_eq!(word(out(5), 20), node, "case {}: old last's next", c.index);
            assert_eq!(word(out(4), 20), g1_addr, "case {}: first node's next", c.index);
            assert_eq!(word(out(3), 20), g0_addr);
            assert_eq!(rt.added_groups.len(), 3);
            assert_eq!(calls.iter().filter(|x| x.0 == 0).map(|x| x.1).collect::<Vec<_>>(), vec![node], "case {}: link call", c.index);
        } else {
            for (k, b) in [(3, sent), (4, g0), (5, g1)] {
                assert_eq!(out(k)[..], b[..], "case {}: list untouched", c.index);
            }
            assert!(calls.is_empty(), "case {}: no calls", c.index);
            let name = &group.name;
            if rt.added_groups.iter().any(|g| g.name == *name) {
                in_list += 1;
            } else if actor.groups[1..].iter().any(|g| g.name == *name) {
                in_array += 1;
            } else {
                assert_eq!(actor.groups[0].name, *name);
                in_default += 1;
            }
        }
        assert_eq!(out(6)[..], groups[..], "case {}: the array is untouched", c.index);
    }
    assert!(added > 0 && in_list > 0 && in_array > 0 && in_default > 0, "{added} {in_list} {in_array} {in_default}");
}

const FN_7274C0: &str = include_str!("fn_vectors/007274c0.vec");

/// 0x7274C0 against the exe: the actor taken once, the old arrays released, the player's actor, the instance registered at the end
/// of the actor's list (a node of 0xC bytes before the sentinel, the size + 1) and a register for each user node in order. The exe's
/// entry list (the nodes of the class `0x7310D0` returns, found through the group table) is empty in every row (the table has no
/// node of that class), as the port leaves it; a row with entries is not compared (`[unported] 0x7274c0`). A null actor is not
/// a value of the port's argument type: that row only checks the exe writes nothing.
#[test]
fn fn_007274c0_set_actor_without_entries() {
    let v = load(FN_7274C0, "0x007274c0");
    all_returned(&v.cases);
    let (mut taken, mut already, mut null_actor, mut with_regs, mut dup_refused) = (0, 0, 0, 0, 0);
    for c in &v.cases {
        let inp = |i: usize| &c.inputs[i];
        let out = |i: usize| &c.outputs[i];
        let (actor_b, inst_b, isent, ln0, unodes) = (inp(0), inp(1), inp(3), inp(4), inp(5));
        let calls = stub_calls(out(7));
        if actor_b.is_empty() {
            null_actor += 1;
            assert_eq!(out(2)[..], inst_b[..], "case {}: a null actor writes nothing", c.index);
            assert!(calls.is_empty());
            continue;
        }
        let ucount = word(actor_b, 128) as usize;
        let actor = empty_actor();
        let mut rt = FxActorRuntime::new(&actor);
        rt.user_nodes = (0..ucount).map(|i| word(unodes, 4 * i) as usize).collect();
        rt.instances = vec![100];
        let mut inst = FxActorInstance::new();
        inst.actor = (word(inst_b, 8) != 0).then_some(&actor);
        inst.player.actor = (word(inst_b, 24) != 0).then_some(&actor);
        inst.nodes = vec![(0, 0.0); word(inst_b, 88) as usize];
        inst.user_values = vec![UserValue::new(0); word(inst_b, 100) as usize];
        let was_set = inst.actor.is_some();
        inst.set_actor(7, &actor, &mut rt);

        let (act_o, inst_o) = (out(1), out(2));
        // The actor and the group table: only the instance list's size changes.
        for off in (0..132).step_by(4) {
            let want = if off == 116 { rt.instances.len() as u32 } else { word(actor_b, off) };
            assert_eq!(word(act_o, off), want, "case {}: actor word +{off:#x}", c.index);
        }
        assert_eq!(out(3)[..], inp(2)[..], "case {}: group table", c.index);
        assert_eq!(out(6)[..], unodes[..], "case {}: user nodes", c.index);
        if was_set {
            already += 1;
            assert_eq!(inst_o[..], inst_b[..], "case {}: already set, nothing written", c.index);
            assert!(calls.is_empty());
            continue;
        }
        taken += 1;
        assert_eq!(word(inst_o, 8) != 0, inst.actor.is_some(), "case {}: actor", c.index);
        assert_eq!(word(inst_o, 24) != 0, inst.player.actor.is_some(), "case {}: player actor", c.index);
        assert_eq!([word(inst_o, 80), word(inst_o, 84), word(inst_o, 88)], [0, 0, inst.nodes.len() as u32], "case {}: entries", c.index);
        let n = inst.user_values.len();
        assert_eq!(word(inst_o, 100) as usize, n, "case {}: register count", c.index);
        assert_eq!(word(inst_o, 92) != 0, n > 0, "case {}: register data", c.index);
        assert_eq!(inst_o[..8], inst_b[..8]);
        assert_eq!(inst_o[12..24], inst_b[12..24]);
        assert_eq!(inst_o[28..80], inst_b[28..80]);
        assert_eq!(word(inst_o, 96) as usize, ucount, "case {}: register capacity is the reserve", c.index);
        // The list: the old node and the new one before the sentinel.
        let (sent_addr, ln0_addr) = (word(actor_b, 112), word(isent, 4));
        let mem = out(8);
        let new_node = word(out(4), 8);
        assert_eq!(rt.instances, vec![100, 7], "case {}: instance list", c.index);
        let nn = &mem[(new_node - 0x0C00_0000) as usize..][..12];
        assert_eq!([word(nn, 4), word(nn, 8)], [sent_addr, ln0_addr], "case {}: new node links", c.index);
        assert_eq!(word(out(5), 4), new_node, "case {}: old last's next", c.index);
        assert_eq!(word(out(5), 0), word(ln0, 0));
        assert_eq!(word(out(4), 4), ln0_addr, "case {}: sentinel next", c.index);
        // The registers.
        if n > 0 {
            with_regs += 1;
            let base = (word(inst_o, 92) - 0x0C00_0000) as usize;
            for (i, r) in inst.user_values.iter().enumerate() {
                let b = &mem[base + 40 * i..][..40];
                assert_eq!(word(b, 0) as usize, r.node, "case {}: register {i} node", c.index);
                for (k, f) in [r.value, r.from, r.to, r.pending, r.out, r.rate, r.pending_rate, r.start].into_iter().enumerate() {
                    assert_eq!(word(b, 4 + 4 * k), f.to_bits(), "case {}: register {i} +{:#x}", c.index, 4 + 4 * k);
                }
                assert_eq!(word(b, 36), r.word24);
            }
        }
        dup_refused += usize::from(n < ucount);
        // The frees: the old entry data (capacity 3 * 8), the old register data (capacity 5 * 0x28) and, when registers are
        // reserved, the reserve's own free of its old (null) block.
        let mut want = vec![(0, word(inst_b, 80), word(inst_b, 84) * 8), (0, word(inst_b, 92), word(inst_b, 96) * 0x28)];
        if ucount > 0 {
            want.push((0, 0, 0));
        }
        assert_eq!(calls, want, "case {}: freed blocks", c.index);
    }
    assert!(taken > 0 && already > 0 && null_actor > 0 && with_regs > 0 && dup_refused > 0, "{taken} {already} {null_actor} {with_regs} {dup_refused}");
}

const FN_7273A0_ACTOR: &str = include_str!("fn_vectors/007273a0_actor.vec");
const FN_7273A0_ACTOR_FIRST: &str = include_str!("fn_vectors/007273a0_actor_first.vec");
const FN_7273A0_ACTOR_LAST: &str = include_str!("fn_vectors/007273a0_actor_last.vec");
const FN_7273A0_ACTOR_NONE: &str = include_str!("fn_vectors/007273a0_actor_none.vec");

/// 0x7273A0 against the exe with an actor: the first list node holding this instance is unlinked and freed (0xC bytes) and
/// the size drops by one; no such node changes nothing in the list; then both arrays are freed with their capacities and
/// zeroed, the vtable words set. (The half without an actor is `fn_007273a0_destructor_without_actor` in
/// `fnv_ap_facefx_actor.rs`.) Names are released through 0x728230, which does nothing while `[0xF79518]` is 0.
#[test]
fn fn_007273a0_destructor_with_actor() {
    let (mut removed, mut kept) = (0, 0);
    let mut removed_at = [0usize; 3];
    // Each file's list nodes that hold this instance (the spec's `ptr` to `self`), in order.
    for (text, holds_self) in [
        (FN_7273A0_ACTOR, [false, true, true]),
        (FN_7273A0_ACTOR_FIRST, [true, false, false]),
        (FN_7273A0_ACTOR_LAST, [false, false, true]),
        (FN_7273A0_ACTOR_NONE, [false, false, false]),
    ] {
    let v = load(text, "0x007273a0");
    all_returned(&v.cases);
    for c in &v.cases {
        let inp = |i: usize| &c.inputs[i];
        let out = |i: usize| &c.outputs[i];
        let (selfb, actor_b, sent) = (inp(0), inp(1), inp(2));
        let nodes_in = [inp(3), inp(4), inp(5)];
        let addrs = [word(sent, 4), word(nodes_in[0], 4), word(nodes_in[1], 4)];
        let sent_addr = word(actor_b, 112);
        let id_of = |k: usize| if holds_self[k] { 7 } else { 100 + k };
        let actor = empty_actor();
        let mut rt = FxActorRuntime::new(&actor);
        rt.instances = (0..3).map(id_of).collect();
        let before = rt.instances.clone();
        let mut inst = FxActorInstance::new();
        inst.actor = Some(&actor);
        inst.nodes = vec![(0, 0.0); word(selfb, 88) as usize];
        inst.user_values = vec![UserValue::new(0); word(selfb, 100) as usize];
        inst.destroy(7, Some(&mut rt));
        let was_removed = rt.instances.len() < before.len();

        // The list: the same walk forwards and backwards, every node's value unchanged.
        let walk = |start: u32, dir: usize| {
            let mut ids = Vec::new();
            let mut p = start;
            while p != sent_addr {
                let k = addrs.iter().position(|&a| a == p).expect("a node of the list");
                ids.push(id_of(k));
                p = word(out(3 + k), dir);
            }
            ids
        };
        assert_eq!(walk(word(out(2), 4), 4), rt.instances, "case {}: the list forwards", c.index);
        let mut back = walk(word(out(2), 8), 8);
        back.reverse();
        assert_eq!(back, rt.instances, "case {}: the list backwards", c.index);
        for (k, n) in nodes_in.iter().enumerate() {
            assert_eq!(word(out(3 + k), 0), word(n, 0), "case {}: node {k} value", c.index);
        }
        for off in (0..132).step_by(4) {
            let want = if off == 116 { word(actor_b, off) - u32::from(was_removed) } else { word(actor_b, off) };
            assert_eq!(word(out(1), off), want, "case {}: actor word +{off:#x}", c.index);
        }
        // This instance after the call.
        let o = out(0);
        assert_eq!(word(o, 0), 0x00BD_256C, "case {}: vtable", c.index);
        assert_eq!(word(o, 0x10), 0x00BD_2484, "case {}: player vtable", c.index);
        assert_eq!([word(o, 0x50), word(o, 0x54), word(o, 0x58)], [0, 0, inst.nodes.len() as u32], "case {}: entries", c.index);
        assert_eq!([word(o, 0x5c), word(o, 0x60), word(o, 0x64)], [0, 0, inst.user_values.len() as u32], "case {}: registers", c.index);
        assert!(inst.player.group_name.is_empty() && inst.player.anim_name.is_empty());
        for off in (0..104).step_by(4) {
            if ![0, 0x10, 0x50, 0x54, 0x58, 0x5c, 0x60, 0x64].contains(&off) {
                assert_eq!(word(o, off), word(selfb, off), "case {}: instance word +{off:#x}", c.index);
            }
        }
        // The frees: the node first, then the registers, then the entries.
        let mut want = Vec::new();
        if was_removed {
            let k = before.iter().position(|id| *id == 7).expect("the first instance is this");
            want.push((0, addrs[k], 0xC));
            removed += 1;
            removed_at[k] += 1;
        } else {
            kept += 1;
        }
        want.push((0, word(selfb, 92), word(selfb, 96) * 0x28));
        want.push((0, word(selfb, 80), word(selfb, 84) * 8));
        assert_eq!(stub_calls(out(6)), want, "case {}: freed blocks", c.index);
    }
    }
    assert!(removed > 0 && kept > 0 && removed_at.iter().all(|&n| n > 0), "{removed} {kept} {removed_at:?}");
}

/// A node of the actor with the given name.
fn node_named(name: String) -> Node {
    Node { class: String::new(), name, min: 0.0, max: 0.0, input_operation: 0, links: vec![], properties: vec![], kind: NodeKind::Delta }
}

/// The port's name for a name handle word of the specs' table: the null name (0 or the null handle) is the empty name.
fn name_of(w: u32) -> String {
    if w == 0 || w == NULL_NAME {
        String::new()
    } else {
        spec_name(w)
    }
}

/// The register of the port from a `0x28`-byte record of the exe, `node` mapped through `idx`.
fn reg_record(b: &[u8], idx: &dyn Fn(u32) -> usize) -> UserValue {
    let f = |off| f32::from_bits(word(b, off));
    UserValue {
        node: idx(word(b, 0)),
        value: f(4),
        from: f(8),
        to: f(12),
        pending: f(16),
        out: f(20),
        rate: f(24),
        pending_rate: f(28),
        start: f(32),
        word24: word(b, 36),
    }
}

/// 0x726800 against the exe: the duplicate scan of the user nodes by name, FindNode over the actor's nodes (the first by
/// name; the null name through a node whose name word is 0), the append, and a register added to every registered instance
/// that lacks one, in list order; the result byte, every word of the actor, the user-node array, the nodes, the list nodes, the
/// instances and their register arrays. A null instance list makes the exe allocate its sentinel (0x72DF00, a bump allocator
/// in the spec): the port keeps `Vec`s, so only the sentinel's presence is compared.
#[test]
fn fn_00726800_add_user_node() {
    let (mut appended, mut dup, mut missing, mut no_list, mut null_name, mut had_reg, mut added_reg) = (0, 0, 0, 0, 0, 0, 0);
    for text in [FN_726800, FN_726800_NOLIST] {
    let v = load(text, "0x00726800");
    all_returned(&v.cases);
    for c in &v.cases {
        let inp = |i: usize| &c.inputs[i];
        let (namev, selfb, nodes_in, unodes_in) = (inp(0), inp(1), inp(2), inp(7));
        let node_addr = [word(nodes_in, 0), word(nodes_in, 4), word(nodes_in, 8), word(nodes_in, 12)];
        let idx = |p: u32| node_addr.iter().position(|&a| a == p).expect("a pointer to one of the four nodes");
        let (arrcount, ucount) = (word(selfb, 52) as usize, word(selfb, 128) as usize);
        let actor = Actor { nodes: (0..arrcount).map(|k| node_named(name_of(word(inp(3 + k), 4)))).collect(), ..empty_actor() };
        let mut rt = FxActorRuntime::new(&actor);
        rt.user_nodes = (0..ucount).map(|i| idx(word(unodes_in, 4 * i))).collect();
        let list_null = word(selfb, 112) == 0;
        // The instance list, in order from the sentinel's next: list node 0 then 1 (inputs 9, 10), instances 11 and 12.
        let mut insts: Vec<FxActorInstance> = Vec::new();
        if !list_null {
            for (ii, regs) in [(11usize, 13usize), (12, 14)] {
                let count = word(inp(ii), 100) as usize;
                let mut inst = FxActorInstance::new();
                inst.user_values = (0..count).map(|r| reg_record(&inp(regs)[40 * r..40 * r + 40], &idx)).collect();
                insts.push(inst);
            }
            rt.instances = vec![0, 1];
        }
        let before: Vec<usize> = insts.iter().map(|i| i.user_values.len()).collect();
        let got = rt.add_user_node(&mut insts, &name_of(word(namev, 0)));

        let out = |i: usize| &c.outputs[i];
        assert_eq!(out(0)[0], u8::from(got), "case {}: returned", c.index);
        // The actor: every word but +0x70 (a created sentinel) and the user-node count.
        for off in (0..132).step_by(4) {
            let (e, i) = (word(out(1), off), word(selfb, off));
            match off {
                112 if list_null => assert_eq!(e != 0, got, "case {}: the sentinel is created by a successful add only", c.index),
                128 => assert_eq!(e as usize, rt.user_nodes.len(), "case {}: user node count", c.index),
                _ => assert_eq!(e, i, "case {}: actor word +{off:#x}", c.index),
            }
        }
        no_list += usize::from(list_null);
        // The user-node array: the node pointers of the port's user nodes; slots past the count as given.
        for (i, &n) in rt.user_nodes.iter().enumerate() {
            assert_eq!(word(out(7), 4 * i), node_addr[n], "case {}: user node {i}", c.index);
        }
        assert_eq!(out(7)[4 * rt.user_nodes.len()..], unodes_in[4 * rt.user_nodes.len()..], "case {}: array past the count", c.index);
        // The nodes: a node of name word 0 that the scan visited has the null name; every other word as given.
        for k in 0..4 {
            let (e, i) = (out(3 + k), inp(3 + k));
            let ew = word(e, 4);
            assert!(ew == word(i, 4) || (word(i, 4) == 0 && ew == NULL_NAME), "case {}: node {k} name word", c.index);
            assert_eq!(e[..4], i[..4]);
            assert_eq!(e[8..], i[8..]);
        }
        assert_eq!(out(2)[..], nodes_in[..], "case {}: the actor's node array", c.index);
        // The list and its nodes stay as they were.
        for k in 8..11 {
            assert_eq!(out(k)[..], inp(k)[..], "case {}: list structure {k}", c.index);
        }
        // The instances: the register count and every record.
        for (n, (ii, regs)) in [(11usize, 13usize), (12, 14)].into_iter().enumerate() {
            let (ei, ii_in) = (out(ii), inp(ii));
            let count_in = word(ii_in, 100) as usize;
            assert_eq!(ei[..100], ii_in[..100], "case {}: instance {n} words before the count", c.index);
            let (e_regs, i_regs) = (out(regs), inp(regs));
            if insts.is_empty() {
                assert_eq!(ei[..], ii_in[..]);
                assert_eq!(e_regs[..], i_regs[..]);
                continue;
            }
            let inst = &insts[n];
            assert_eq!(word(ei, 100) as usize, inst.user_values.len(), "case {}: instance {n} register count", c.index);
            assert_eq!(ei[104..], ii_in[104..]);
            if got && inst.user_values.len() > before[n] {
                added_reg += 1;
            } else if got {
                had_reg += 1;
            }
            assert_eq!(e_regs[..40 * count_in], i_regs[..40 * count_in], "case {}: instance {n} old records", c.index);
            for (r, rec) in inst.user_values.iter().enumerate().skip(count_in) {
                let b = &e_regs[40 * r..40 * r + 40];
                assert_eq!(word(b, 0), node_addr[rec.node], "case {}: new record node", c.index);
                let fields = [rec.value, rec.from, rec.to, rec.pending, rec.out, rec.rate, rec.pending_rate, rec.start];
                for (k, f) in fields.into_iter().enumerate() {
                    same_f32(false, &format!("case {}: new record +{:#x}", c.index, 4 + 4 * k), word(b, 4 + 4 * k), f.to_bits());
                }
                assert_eq!(word(b, 36), rec.word24, "case {}: new record +0x24", c.index);
            }
            let n_old = inst.user_values.len();
            assert_eq!(e_regs[40 * n_old..], i_regs[40 * n_old..], "case {}: records past the count", c.index);
        }
        if got {
            appended += 1;
            null_name += usize::from(word(namev, 0) == NULL_NAME);
        } else if (0..ucount).any(|i| actor.nodes.get(idx(word(unodes_in, 4 * i))).is_some_and(|n| n.name == name_of(word(namev, 0)))) {
            dup += 1;
        } else {
            missing += 1;
        }
    }
    }
    assert!(appended > 0 && dup > 0 && missing > 0 && no_list > 0 && null_name > 0 && had_reg > 0 && added_reg > 0, "{appended} {dup} {missing} {no_list} {null_name} {had_reg} {added_reg}");
}

/// 0x727840 against the exe: every entry's value word is the node's word at `+0x50`, every register's value word is what
/// the node's `+0x18` method returns in `st0` (the node class's GetValue, here the code `fld [ecx+0x50]; ret`), entries
/// first; every other word of the instance, the entries and the registers stays. Counts 0..9 entries (the exe's
/// unrolled-by-four pass and its tail) and 0..4 registers.
#[test]
fn fn_00727840_refresh_nodes() {
    let v = load(FN_727840, "0x00727840");
    all_returned(&v.cases);
    let (mut unrolled, mut tail_only, mut with_regs, mut nan_rows) = (0, 0, 0, 0);
    for c in &v.cases {
        let (input, ents_in, regs_in) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let (n_ents, n_regs) = (word(input, 88) as usize, word(input, 100) as usize);
        let node_bufs = [&c.inputs[3], &c.inputs[4], &c.inputs[5]];
        let node_addr = [word(ents_in, 0), word(ents_in, 8), word(ents_in, 16)];
        let idx = |p: u32| node_addr.iter().position(|&a| a == p).expect("an entry names one of the three nodes");
        let word50 = |k: usize| word(node_bufs[k], 0x50);
        let snan = snan_row(&[word50(0), word50(1), word50(2)]);
        nan_rows += usize::from((0..3).any(|k| f32::from_bits(word50(k)).is_nan()));

        let mut inst = FxActorInstance::new();
        inst.nodes = (0..n_ents).map(|i| (idx(word(ents_in, 8 * i)), f32::from_bits(word(ents_in, 8 * i + 4)))).collect();
        inst.user_values = (0..n_regs)
            .map(|i| {
                let mut r = mercs2_anim::facefx_actor::UserValue::new(idx(word(regs_in, 40 * i)));
                r.value = f32::from_bits(word(regs_in, 40 * i + 4));
                r
            })
            .collect();
        inst.refresh_nodes(|n| f32::from_bits(word50(n)), |n| f32::from_bits(word50(n)));

        let (exe_self, exe_ents, exe_regs) = (&c.outputs[0], &c.outputs[1], &c.outputs[2]);
        assert_eq!(exe_self[..], input[..], "case {}: the instance is untouched", c.index);
        for i in 0..9 {
            let at = |w: &str| format!("case {}: entry {i} {w}", c.index);
            assert_eq!(word(exe_ents, 8 * i), word(ents_in, 8 * i), "{}", at("node"));
            let want = if i < n_ents { inst.nodes[i].1.to_bits() } else { word(ents_in, 8 * i + 4) };
            same_f32(snan, &at("value"), word(exe_ents, 8 * i + 4), want);
        }
        for i in 0..4 {
            let at = |w: &str| format!("case {}: register {i} {w}", c.index);
            let rec = |o: usize| word(exe_regs, 40 * i + o);
            assert_eq!(rec(0), word(regs_in, 40 * i), "{}", at("node"));
            let want = if i < n_regs { inst.user_values[i].value.to_bits() } else { word(regs_in, 40 * i + 4) };
            same_f32(snan, &at("value"), rec(4), want);
            for o in (8..40).step_by(4) {
                assert_eq!(rec(o), word(regs_in, 40 * i + o), "{}", at("other words"));
            }
        }
        unrolled += usize::from(n_ents >= 4);
        tail_only += usize::from(n_ents > 0 && n_ents < 4);
        with_regs += usize::from(n_regs > 0);
    }
    assert!(unrolled > 0 && tail_only > 0 && with_regs > 0 && nan_rows > 0, "{unrolled} {tail_only} {with_regs} {nan_rows}");
}

fn empty_actor() -> Actor {
    Actor { name: String::new(), master_bones: vec![], nodes: vec![], groups: vec![], names: vec![], phoneme_map: None }
}

/// An anim the players point at; only whether it is set is compared.
static ANIM_STUB: Anim = Anim {
    name: String::new(),
    curves: Vec::new(),
    f20: 0.0,
    f24: 0.0,
    bone_weights: Vec::new(),
    s38: String::new(),
    s44: String::new(),
    u50: None,
};

fn anim_named(name: String) -> Anim {
    Anim { name, curves: vec![], f20: 0.0, f24: 0.0, bone_weights: vec![], s38: String::new(), s44: String::new(), u50: None }
}

/// The anims of a group buffer: `count` records of 0x58 bytes whose name handle is at `+4`.
fn anims_of(buf: &[u8], count: u32) -> Vec<Anim> {
    (0..count as usize).map(|j| anim_named(spec_name(word(buf, 4 + 0x58 * j)))).collect()
}

/// 0x729320 against the exe with two groups in the list at `actor+0x68`: the list is searched first (two nodes, the walk
/// to the second), a group found there is final (its missing anim is not looked for elsewhere), a list group of the name
/// of an array or default group wins, and a name in no list node is found in the array, then the default group. The
/// player's every word, the returned byte and the anim pointer are compared. The empty list is `fn_00729320_start` in
/// `fnv_i1_anim_facefx.rs`.
#[test]
fn fn_00729320_start_added_list() {
    let v = load(FN_729320_ADDED, "0x00729320");
    all_returned(&v.cases);
    let (mut from_list, mut from_array, mut from_default, mut missing, mut none) = (0, 0, 0, 0, 0);
    let mut second_node = 0;
    for c in &v.cases {
        // inputs: 0 player, 1 anim name var, 2 group name var, 3 actor, 4 sentinel, 5 / 6 list nodes, 7 array, 8 default's
        // anims, 9 / 10 the array groups' anims, 11 / 12 the list nodes' anims.
        let (input, actor_buf, groups_buf) = (&c.inputs[0], &c.inputs[3], &c.inputs[7]);
        let (node0, node1) = (&c.inputs[5], &c.inputs[6]);
        let (anim_arg, group_arg) = (word(&c.inputs[1], 0), word(&c.inputs[2], 0));
        let mut groups = Vec::new();
        let mut added = Vec::new();
        if word(input, 8) != 0 {
            groups.push(AnimGroup { name: spec_name(word(actor_buf, 0x4c)), anims: anims_of(&c.inputs[8], word(actor_buf, 0x58)) });
            for i in 0..word(actor_buf, 0x64) as usize {
                groups.push(AnimGroup {
                    name: spec_name(word(groups_buf, 4 + 0x14 * i)),
                    anims: anims_of(&c.inputs[9 + i], word(groups_buf, 0x10 + 0x14 * i)),
                });
            }
            added.push(AnimGroup { name: spec_name(word(node0, 4)), anims: anims_of(&c.inputs[11], word(node0, 0x10)) });
            added.push(AnimGroup { name: spec_name(word(node1, 4)), anims: anims_of(&c.inputs[12], word(node1, 0x10)) });
        }
        let actor = Actor { groups, ..empty_actor() };
        let mut p = FxPlayer::new();
        p.actor = (word(input, 8) != 0).then_some(&actor);
        let name = |off| if word(input, off) == 0 || word(input, off) == NULL_NAME { String::new() } else { "name".to_string() };
        p.group_name = name(12);
        p.anim_name = name(16);
        p.start = f64::from_bits(dword(input, 0x18));
        p.time20 = f64::from_bits(dword(input, 0x20));
        p.time28 = f64::from_bits(dword(input, 0x28));
        p.anim_time = f32::from_bits(word(input, 0x30));
        p.lead_in = f32::from_bits(word(input, 0x34));
        p.started = input[0x38] != 0;
        p.looping = input[0x39] != 0;
        p.flag3a = input[0x3a] != 0;
        p.state = word(input, 0x3c) as i32;
        let ok = p.start_in(&spec_name(anim_arg), &spec_name(group_arg), &added);

        let exe = &c.outputs[1];
        assert_eq!(c.output_u32(0) & 0xff, u32::from(ok), "case {}: returned", c.index);
        if word(input, 8) == 0 {
            none += 1;
            assert_eq!(exe[..], input[..], "case {}: no actor, nothing written", c.index);
            continue;
        }
        if ok {
            let anim = p.anim.expect("found");
            // Which group the anim is in, and the address the exe leaves at +0x14.
            let in_added = added.iter().enumerate().find_map(|(g, grp)| grp.anims.iter().position(|x| std::ptr::eq(x, anim)).map(|a| (g, a)));
            let in_actor = actor.groups.iter().enumerate().find_map(|(g, grp)| grp.anims.iter().position(|x| std::ptr::eq(x, anim)).map(|a| (g, a)));
            let base_a;
            let base = match (in_added, in_actor) {
                (Some((g, a)), None) => {
                    from_list += 1;
                    second_node += usize::from(g == 1);
                    base_a = a;
                    word([node0, node1][g], 8)
                }
                (None, Some((0, a))) => {
                    from_default += 1;
                    base_a = a;
                    word(actor_buf, 0x50)
                }
                (None, Some((g, a))) => {
                    from_array += 1;
                    base_a = a;
                    word(groups_buf, 0x14 * (g - 1) + 8)
                }
                _ => panic!("case {}: the anim is in neither or both", c.index),
            };
            assert_eq!(word(exe, 0x14), base + 0x58 * base_a as u32, "case {}: the anim the exe plays", c.index);
            assert_eq!([word(exe, 12), word(exe, 16)], [group_arg, anim_arg], "case {}: names kept", c.index);
            assert_eq!([p.group_name.clone(), p.anim_name.clone()], [spec_name(group_arg), spec_name(anim_arg)]);
        } else {
            missing += 1;
            assert_eq!([word(exe, 12), word(exe, 16), word(exe, 0x14)], [NULL_NAME, NULL_NAME, 0], "case {}: stopped", c.index);
            assert!(p.anim.is_none() && p.group_name.is_empty() && p.anim_name.is_empty());
        }
        assert_eq!(exe[..8], input[..8], "case {}: vtable and +4", c.index);
        assert_eq!(dword(exe, 0x18), p.start.to_bits(), "case {}: +0x18", c.index);
        assert_eq!(dword(exe, 0x20), p.time20.to_bits(), "case {}: +0x20", c.index);
        assert_eq!(dword(exe, 0x28), p.time28.to_bits(), "case {}: +0x28", c.index);
        assert_eq!(word(exe, 0x30), p.anim_time.to_bits(), "case {}: +0x30", c.index);
        assert_eq!(word(exe, 0x34), p.lead_in.to_bits(), "case {}: +0x34", c.index);
        assert_eq!(exe[0x38] != 0, p.started, "case {}: started", c.index);
        assert_eq!(exe[0x39] != 0, p.looping, "case {}: looping", c.index);
        assert_eq!(exe[0x3a] != 0, p.flag3a, "case {}: flag3a", c.index);
        assert_eq!(word(exe, 0x3c) as i32, p.state, "case {}: state", c.index);
        if ok {
            assert!(p.state == player_state::LOOP_START || p.state == player_state::PLAYING);
        }
    }
    assert!(from_list > 0 && second_node > 0 && from_array > 0 && from_default > 0 && missing > 0 && none > 0, "{from_list} {second_node} {from_array} {from_default} {missing} {none}");
}
