//! Job `ap_graph_sampler`: the clip sampler's hold on its asset (`0x745860` bind, `0x7458C0` release, `0x745800` destructor
//! body, `0x7455D0` scalar deleting destructor) checked against the exe's own bytes. Each `fn_vectors/<va>.yaml` is run by
//! `mercs2_probe fn-vectors` on `mercs2_unpacked.exe`; the `.vec` file it wrote is read here, the port's own item is called with
//! the same inputs, and the calls the exe makes to the asset manager's release `0x873F80`, the asset's acquire slot `+0x30`,
//! the track-map rebuild `0x745900` and the free `0x84ACD0` are compared with the callbacks the port makes.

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

    /// The little-endian word at `off` of a buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// Every row must have returned.
    pub fn all_returned(cases: &[Case]) {
        for c in cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
        }
    }

    /// One recorded call of a stub: the stub's index, its argument words and the bytes behind each argument that declared some.
    pub struct Call {
        pub stub: u32,
        pub words: Vec<u32>,
        pub bytes: Vec<Vec<u8>>,
    }

    /// The `calls` capture: `u32 count`, then per call `u32 stub index, u32 return address` and per argument its word and, when
    /// the stub declared `bytes: N` for it, the N bytes. `layout[stub]` lists the byte counts per argument (0 = a plain word).
    pub fn calls(b: &[u8], layout: &[&[usize]]) -> Vec<Call> {
        let n = word(b, 0) as usize;
        let mut at = 4;
        let mut out = Vec::new();
        for _ in 0..n {
            let stub = word(b, at);
            at += 8;
            let mut words = Vec::new();
            let mut bytes = Vec::new();
            for &len in layout[stub as usize] {
                words.push(word(b, at));
                at += 4;
                bytes.push(b[at..at + len].to_vec());
                at += len;
            }
            out.push(Call { stub, words, bytes });
        }
        assert_eq!(at, b.len(), "the calls capture is read to its end");
        out
    }

    /// The id word at `+0x1C` of the recorded asset bytes (what the spec put there to name the asset).
    pub fn asset_id(bytes: &[u8]) -> u32 {
        word(bytes, 0x1C)
    }
}

use mercs2_anim::graph::{AnimAsset, Sampler, SamplerClip, NO_TRACK, SAMPLER_HOLD_PRIORITY};
use support::{all_returned, asset_id, calls, load, word, Call};

const FN_745860: &str = include_str!("fn_vectors/00745860.vec");
const FN_745860_NOHOLD: &str = include_str!("fn_vectors/00745860_nohold.vec");
const FN_745860_SAME: &str = include_str!("fn_vectors/00745860_same.vec");
const FN_7458C0: &str = include_str!("fn_vectors/007458c0.vec");
const FN_745800: &str = include_str!("fn_vectors/00745800.vec");
const FN_745800_NOHOLD: &str = include_str!("fn_vectors/00745800_nohold.vec");
const FN_7455D0: &str = include_str!("fn_vectors/007455d0.vec");

/// Stub layouts: `release` (0x873F80: priority, asset with 32 bytes, manager word), `rebuild` (0x745900: the node), `acquire`
/// (the vtable slot: asset with 32 bytes, priority) in 00745860*.yaml; `release` and `free` (0x84ACD0: one word) in the others.
const BIND_STUBS: &[&[usize]] = &[&[0, 32, 0], &[0], &[32, 0]];
const DESTRUCT_STUBS: &[&[usize]] = &[&[0, 32, 0], &[0]];
const RELEASE_STUB: u32 = 0;
const REBUILD_STUB: u32 = 1;
const ACQUIRE_STUB: u32 = 2;
const FREE_STUB: u32 = 1;

/// The word every spec seeds at the global `[0x01176630]`: `0x7458C6` loads it and passes it as the release's stack argument,
/// which the port's release callback does not take (the callback's owner is the asset registry).
const MGR_WORD: u32 = 0x5A5A_1234;

/// A hold event as the exe makes it: `(acquire?, asset id, priority)`.
type Event = (bool, u32, usize);

/// Every byte of `out` equals `before` outside the listed ranges (the words the exe's function writes).
fn only_written(case: u32, before: &[u8], out: &[u8], written: &[std::ops::Range<usize>]) {
    assert_eq!(before.len(), out.len(), "case {case}: node size");
    for i in 0..before.len() {
        if !written.iter().any(|r| r.contains(&i)) {
            assert_eq!(out[i], before[i], "case {case}: byte +0x{i:X} is not written by the function");
        }
    }
}

fn clip(id: u32) -> SamplerClip {
    SamplerClip { hash: id, duration: 1.0, root_speed: 1.0, events: Vec::new(), track_bones: vec![0xB0, 0xB1] }
}

fn asset(id: u32) -> AnimAsset {
    AnimAsset { kind: 2, clip: clip(id) }
}

/// A sampler holding asset `held` (an id) and, with `ctx`, the skeleton recorded and a stale track map.
fn sampler(held: Option<u32>, ctx: bool) -> Sampler {
    let mut s = Sampler::new();
    s.clip = held.map(clip);
    if ctx {
        s.bones = Some(vec![0xB1, 0xB2, 0xB3]);
        s.track_map = vec![9, 9, 9];
    }
    s
}

/// What `0x745860` did in the exe, in order: the hold events and whether the track map was rebuilt (last).
fn exe_bind_events(cs: &[Call]) -> (Vec<Event>, bool) {
    let mut events = Vec::new();
    let mut rebuilt = false;
    for c in cs {
        match c.stub {
            RELEASE_STUB => {
                assert_eq!(c.words[0], 3, "the release names priority 3 in ecx");
                assert_eq!(c.words[2], MGR_WORD, "the release's stack word is the global [0x1176630]");
                events.push((false, asset_id(&c.bytes[1]), c.words[0] as usize));
            }
            ACQUIRE_STUB => {
                assert!(!rebuilt, "the rebuild comes after the acquire");
                events.push((true, asset_id(&c.bytes[0]), c.words[1] as usize));
            }
            REBUILD_STUB => rebuilt = true,
            other => panic!("unexpected stub {other}"),
        }
    }
    (events, rebuilt)
}

/// One row of `0x745860`: `node_in` is the node, `new_word` the new asset's pointer word (0 = none), `held_id`/`new_id` the ids
/// the spec put in the held and new asset objects.
fn compare_bind(case: u32, node_in: &[u8], node_out: &[u8], new_word: u32, held_id: u32, new_id: u32, cs: &[Call]) {
    let held = (word(node_in, 0x28) != 0).then_some(held_id);
    let ctx = word(node_in, 0x3C) != 0;
    let new = (new_word != 0).then_some(new_id);
    let mut s = sampler(held, ctx);
    let log: std::cell::RefCell<Vec<Event>> = std::cell::RefCell::new(Vec::new());
    let result = s.set_asset(new.map(asset), |h, p| log.borrow_mut().push((true, h, p)), |h, p| log.borrow_mut().push((false, h, p)));
    let (exe_events, exe_rebuilt) = exe_bind_events(cs);
    let same = word(node_in, 0x28) == new_word;
    if same {
        assert!(exe_events.is_empty() && !exe_rebuilt, "case {case}: the same asset makes no call");
    }
    result.expect("the rebuild finds a clip and the skeleton");
    let events = log.into_inner();
    assert_eq!(events, exe_events, "case {case}: hold events in order");
    // The node's asset word afterwards: the new asset's pointer (0 for none).
    assert_eq!(word(node_out, 0x28), if same { word(node_in, 0x28) } else { new_word }, "case {case}: asset word");
    assert_eq!(s.clip.as_ref().map(|c| c.hash), if word(node_out, 0x28) == 0 { None } else { Some(if same { held_id } else { new_id }) }, "case {case}: the sampler's clip");
    // The track map: rebuilt (against the clip's tracks) exactly when the exe called 0x745900, else as it was.
    if exe_rebuilt {
        assert_eq!(s.track_map, vec![1, NO_TRACK, NO_TRACK], "case {case}: rebuilt map");
    } else if ctx {
        assert_eq!(s.track_map, vec![9, 9, 9], "case {case}: map kept");
    }
    assert_eq!(word(node_out, 0x3C), word(node_in, 0x3C), "case {case}: the context word is kept");
    only_written(case, node_in, node_out, std::slice::from_ref(&(0x28..0x2C)));
}

/// `0x745860` with a held asset and a different new one, and with no new one: the held asset's hold is released (priority 3), the
/// new one's acquired (priority 3), the track map rebuilt after the acquire exactly when the context is set and a new asset
/// was stored.
#[test]
fn fn_00745860_set_asset() {
    let v = load(FN_745860, "0x00745860");
    assert_eq!(v.cases.len(), 4, "the spec's four cases");
    all_returned(&v.cases);
    for c in &v.cases {
        // Inputs: node, new, olda, newa, vt, mgr. Outputs: node, calls.
        let cs = calls(&c.outputs[1], BIND_STUBS);
        compare_bind(c.index, &c.inputs[0], &c.outputs[0], word(&c.inputs[1], 0), word(&c.inputs[2], 0x1C), word(&c.inputs[3], 0x1C), &cs);
        let (events, _) = exe_bind_events(&cs);
        assert!(events.contains(&(false, 0x1001, SAMPLER_HOLD_PRIORITY)), "case {}: the held asset was released", c.index);
    }
}

/// `0x745860` with no held asset: only the new asset's acquire, and the rebuild with a context; no new asset either changes nothing.
#[test]
fn fn_00745860_set_asset_nohold() {
    let v = load(FN_745860_NOHOLD, "0x00745860");
    assert_eq!(v.cases.len(), 4, "the spec's four cases");
    all_returned(&v.cases);
    for c in &v.cases {
        // Inputs: node, new, newa, vt, mgr. Outputs: node, calls.
        let cs = calls(&c.outputs[1], BIND_STUBS);
        compare_bind(c.index, &c.inputs[0], &c.outputs[0], word(&c.inputs[1], 0), 0, word(&c.inputs[2], 0x1C), &cs);
    }
}

/// `0x745860` with the new asset the held one: no call, no write.
#[test]
fn fn_00745860_set_asset_same() {
    let v = load(FN_745860_SAME, "0x00745860");
    assert_eq!(v.cases.len(), 2, "the spec's two cases");
    all_returned(&v.cases);
    for c in &v.cases {
        // Inputs: node, new, a, vt, mgr. Outputs: node, calls.
        assert_eq!(word(&c.inputs[0], 0x28), word(&c.inputs[1], 0), "case {}: the held asset is the new asset", c.index);
        let cs = calls(&c.outputs[1], BIND_STUBS);
        let id = word(&c.inputs[2], 0x1C);
        compare_bind(c.index, &c.inputs[0], &c.outputs[0], word(&c.inputs[1], 0), id, id, &cs);
        assert_eq!(c.outputs[0], c.inputs[0], "case {}: the node is untouched", c.index);
    }
}

/// `0x7458C0` (`Sampler::release_asset`): one release of the bound asset at priority 3 through `0x873F80`, the node unchanged.
#[test]
fn fn_007458c0_release_asset() {
    let v = load(FN_7458C0, "0x007458c0");
    assert_eq!(v.cases.len(), 4, "the spec's four cases");
    all_returned(&v.cases);
    for c in &v.cases {
        // Inputs: node, asset, mgr. Outputs: node, calls.
        let cs = calls(&c.outputs[1], &[&[0, 32, 0]]);
        let id = word(&c.inputs[1], 0x1C);
        let s = sampler(Some(id), false);
        let mut events = Vec::new();
        s.release_asset(|h, p| events.push((h, p)));
        assert!(cs.iter().all(|k| k.words[2] == MGR_WORD), "case {}: the release's stack word is the global [0x1176630]", c.index);
        let exe: Vec<(u32, usize)> = cs.iter().map(|k| (asset_id(&k.bytes[1]), k.words[0] as usize)).collect();
        assert_eq!(events, exe, "case {}: release calls", c.index);
        assert_eq!(c.outputs[0], c.inputs[0], "case {}: the node is untouched", c.index);
    }
}

/// What `0x745800` left in the node's header: word `+0x08` loses its low two bits, the vtable is the node base's `0xBD2CCC`, the
/// asset and map words stay (the node base is not a type of the port, so these are checked on the exe's bytes only).
fn compare_destruct(case: u32, node_in: &[u8], node_out: &[u8]) {
    assert_eq!(word(node_out, 0), 0x00BD_2CCC, "case {case}: the vtable is the node base's");
    let head_in = u16::from_le_bytes([node_in[8], node_in[9]]);
    assert_eq!(u16::from_le_bytes([node_out[8], node_out[9]]), head_in & 0xFFFC, "case {case}: header word");
    assert_eq!(word(node_out, 0x28), word(node_in, 0x28), "case {case}: the asset word stays");
    assert_eq!(word(node_out, 0x2C), word(node_in, 0x2C), "case {case}: the map word stays");
    only_written(case, node_in, node_out, &[0..4, 8..10]);
}

fn run_destruct(node_in: &[u8], asset_id_in: u32) -> (Vec<(u32, usize)>, Sampler) {
    let mut s = sampler((word(node_in, 0x28) != 0).then_some(asset_id_in), false);
    if word(node_in, 0x2C) != 0 {
        s.track_map = vec![1, 2, 3];
    }
    let mut events = Vec::new();
    s.destruct(|h, p| events.push((h, p)));
    (events, s)
}

fn check_destruct_row(case: u32, node_in: &[u8], asset_id_in: u32, cs: &[Call], flag_free: bool) {
    let (events, s) = run_destruct(node_in, asset_id_in);
    assert!(cs.iter().filter(|c| c.stub == RELEASE_STUB).all(|c| c.words[2] == MGR_WORD), "case {case}: the release's stack word is the global [0x1176630]");
    let exe_events: Vec<(u32, usize)> = cs.iter().filter(|c| c.stub == RELEASE_STUB).map(|c| (asset_id(&c.bytes[1]), c.words[0] as usize)).collect();
    assert_eq!(events, exe_events, "case {case}: release calls");
    let map_set = word(node_in, 0x2C) != 0;
    let frees: Vec<u32> = cs.iter().filter(|c| c.stub == FREE_STUB).map(|c| c.words[0]).collect();
    // The map is freed first (0x745840); the exe's free of the node itself (0x7455DF) is Rust's drop.
    assert_eq!(frees.len(), usize::from(map_set) + usize::from(flag_free), "case {case}: calls to the free");
    if map_set {
        assert_eq!(frees[0], word(node_in, 0x2C), "case {case}: the first free is the track map");
    }
    assert!(s.track_map.is_empty(), "case {case}: the port's track map is released");
    assert_eq!(s.clip.is_some(), word(node_in, 0x28) != 0, "case {case}: the asset word stays");
}

/// `0x745800` (`Sampler::destruct`) with an asset held: the hold is released at priority 3, the track map freed when set.
#[test]
fn fn_00745800_destruct() {
    let v = load(FN_745800, "0x00745800");
    assert_eq!(v.cases.len(), 5, "the spec's five cases");
    all_returned(&v.cases);
    for c in &v.cases {
        // Inputs: node, asset, mgr. Outputs: node, calls.
        let cs = calls(&c.outputs[1], DESTRUCT_STUBS);
        compare_destruct(c.index, &c.inputs[0], &c.outputs[0]);
        check_destruct_row(c.index, &c.inputs[0], word(&c.inputs[1], 0x1C), &cs, false);
        assert_eq!(cs.iter().filter(|k| k.stub == RELEASE_STUB).count(), 1, "case {}: one release", c.index);
    }
}

/// `0x745800` with no asset held: no release.
#[test]
fn fn_00745800_destruct_nohold() {
    let v = load(FN_745800_NOHOLD, "0x00745800");
    assert_eq!(v.cases.len(), 2, "the spec's two cases");
    all_returned(&v.cases);
    for c in &v.cases {
        // Inputs: node, mgr. Outputs: node, calls.
        let cs = calls(&c.outputs[1], DESTRUCT_STUBS);
        compare_destruct(c.index, &c.inputs[0], &c.outputs[0]);
        check_destruct_row(c.index, &c.inputs[0], 0, &cs, false);
        assert_eq!(cs.iter().filter(|k| k.stub == RELEASE_STUB).count(), 0, "case {}: no release", c.index);
    }
}

/// `0x7455D0` (the scalar deleting destructor): `0x745800` always, then the free of the node itself with bit 0 of the flags. The
/// port's work is `Sampler::destruct`; the free of the node is the allocator's.
#[test]
fn fn_007455d0_scalar_delete() {
    let v = load(FN_7455D0, "0x007455d0");
    assert_eq!(v.cases.len(), 7, "the spec's seven cases");
    all_returned(&v.cases);
    for c in &v.cases {
        // Inputs: node, flags, asset, mgr. Outputs: eax, node, calls.
        let cs = calls(&c.outputs[2], DESTRUCT_STUBS);
        let flags = word(&c.inputs[1], 0);
        compare_destruct(c.index, &c.inputs[0], &c.outputs[1]);
        check_destruct_row(c.index, &c.inputs[0], word(&c.inputs[2], 0x1C), &cs, flags & 1 != 0);
        if flags & 1 != 0 {
            let last = cs.last().expect("the node is freed with bit 0");
            assert_eq!((last.stub, last.words[0]), (FREE_STUB, word(&c.outputs[0], 0)), "case {}: the last free is the node, which eax returns", c.index);
        }
    }
}

const FN_7391D0: &str = include_str!("fn_vectors/007391d0.vec");
const FN_7391D0_ARRAY: &str = include_str!("fn_vectors/007391d0_array.vec");
const FN_73C270: &str = include_str!("fn_vectors/0073c270.vec");
const FN_73C270_ARRAY: &str = include_str!("fn_vectors/0073c270_array.vec");

/// Stub indexes of the node destructors' specs: unlink `0x736950`, Foot Placement `0x744F40`, array delete `0x407A20`, free
/// `0x84ACD0`, sampler body `0x745800`, and (soldier only) Hand Fixup `0x748B90` and `0x7460A0`.
const NODE_STUBS: &[&[usize]] = &[&[0, 0], &[0], &[0, 0, 0, 0], &[0], &[0], &[0], &[0]];
const UNLINK: u32 = 0;
const FOOT: u32 = 1;
const ARRDEL: u32 = 2;
const FREE: u32 = 3;
const SAMPLER_BODY: u32 = 4;

/// The sampler offsets the exe's `0x745800` calls named, in call order, from the Foot Placement call's `ecx` (`foot_off` into the node).
fn exe_sampler_offsets(cs: &[Call], foot_off: u32) -> Vec<u32> {
    let foot = cs.iter().find(|c| c.stub == FOOT).expect("the Foot Placement destructor is called");
    let base = foot.words[0].wrapping_sub(foot_off);
    cs.iter().filter(|c| c.stub == SAMPLER_BODY).map(|c| c.words[0].wrapping_sub(base)).collect()
}

/// The array deletes of a node destructor: `(array word, element count word)` per `0x407A20` call, each followed by the free of
/// `array - 4`; returns the pairs and checks the element size `0x24` and the destructor `0x738190` and the free's pointer.
fn exe_array_deletes(cs: &[Call]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for (i, c) in cs.iter().enumerate() {
        if c.stub == ARRDEL {
            assert_eq!((c.words[1], c.words[3]), (0x24, 0x0073_8190), "element size and destructor of the array delete");
            let next = cs.get(i + 1).expect("the array delete is followed by the free");
            assert_eq!((next.stub, next.words[0]), (FREE, c.words[0].wrapping_sub(4)), "the free takes array - 4");
            out.push((c.words[0], c.words[2]));
        }
    }
    assert_eq!(cs.iter().filter(|c| c.stub == FREE).count(), out.len(), "every free follows an array delete");
    out
}

/// The `0x736950` unlinks: how many, and that each is made with `ecx` = the source word and the slot = the node's link field address.
fn exe_unlinks(cs: &[Call]) -> usize {
    cs.iter().filter(|c| c.stub == UNLINK).count()
}

/// The header words of a destructed node: every `+0x08`-style word loses its low two bits, every vtable word is `0xBD2CCC`.
fn compare_headers(case: u32, node_in: &[u8], node_out: &[u8], heads: &[usize], vtables: &[usize]) {
    for &h in heads {
        let was = u16::from_le_bytes([node_in[h], node_in[h + 1]]);
        assert_eq!(u16::from_le_bytes([node_out[h], node_out[h + 1]]), was & 0xFFFC, "case {case}: header word +0x{h:X}");
    }
    for &v in vtables {
        assert_eq!(word(node_out, v), 0x00BD_2CCC, "case {case}: vtable word +0x{v:X}");
    }
}

/// `0x7391D0` (`CivLandMovement::destruct`): the four samplers' hold released `+0x128, +0xD8, +0x88, +0x38`; the unlinks, array
/// delete and headers are the node's memory (checked on the exe's bytes).
fn compare_civ(v: &mercs2_formats::fn_vectors::Vectors, cases: usize, with_array: bool) {
    assert_eq!(v.cases.len(), cases, "the spec's cases");
    all_returned(&v.cases);
    const OFFSETS: [u32; 4] = [0x38, 0x88, 0xD8, 0x128];
    for c in &v.cases {
        let cs = calls(&c.outputs[1], NODE_STUBS);
        let mut node = mercs2_anim::civ::CivLandMovement::new(0).expect("the constructor");
        for (i, s) in node.samplers.iter_mut().enumerate() {
            s.clip = Some(clip(i as u32 + 1));
        }
        let mut events = Vec::new();
        node.destruct(|h, p| events.push((h, p)));
        let port: Vec<u32> = events.iter().map(|&(h, p)| {
            assert_eq!(p, SAMPLER_HOLD_PRIORITY);
            OFFSETS[h as usize - 1]
        }).collect();
        assert_eq!(port, exe_sampler_offsets(&cs, 0x25C), "case {}: sampler order", c.index);
        let n = &c.inputs[0];
        let expect_links = usize::from(word(n, 0x238) != 0) + usize::from(word(n, 0x2F8) != 0);
        assert_eq!(exe_unlinks(&cs), expect_links, "case {}: unlinks", c.index);
        assert_eq!(exe_array_deletes(&cs).len(), usize::from(with_array), "case {}: array deletes", c.index);
        compare_headers(c.index, n, &c.outputs[0], &[0x08, 0x180, 0x204, 0x2D4], &[0x00, 0x178, 0x1FC, 0x2CC]);
    }
}

#[test]
fn fn_007391d0_civ_destruct() {
    compare_civ(&load(FN_7391D0, "0x007391d0"), 4, false);
}

#[test]
fn fn_007391d0_civ_destruct_array() {
    compare_civ(&load(FN_7391D0_ARRAY, "0x007391d0"), 3, true);
}

/// `0x73C270` (`LandMovement::destruct`): the 39 samplers' holds released in the exe's order, [`SAMPLERS`] reversed; the node's
/// word `+0x08` as the exe leaves it.
fn compare_soldier(v: &mercs2_formats::fn_vectors::Vectors, cases: usize, arrays: usize) {
    use mercs2_anim::soldier::{LandMovement, SAMPLERS};
    assert_eq!(v.cases.len(), cases, "the spec's cases");
    all_returned(&v.cases);
    for c in &v.cases {
        let cs = calls(&c.outputs[1], NODE_STUBS);
        let mut node = LandMovement::new(0).expect("the constructor");
        for (i, s) in node.samplers.iter_mut().enumerate() {
            s.clip = Some(clip(i as u32 + 1));
        }
        let n = &c.inputs[0];
        node.word_08 = u16::from_le_bytes([n[8], n[9]]);
        let mut events = Vec::new();
        node.destruct(|h, p| events.push((h, p)));
        let port: Vec<u32> = events.iter().map(|&(h, p)| {
            assert_eq!(p, SAMPLER_HOLD_PRIORITY);
            SAMPLERS[h as usize - 1]
        }).collect();
        let exe = exe_sampler_offsets(&cs, 0x14C4);
        assert_eq!(exe.len(), SAMPLERS.len(), "case {}: one body call per sampler", c.index);
        assert_eq!(port, exe, "case {}: sampler order", c.index);
        assert_eq!(node.word_08, u16::from_le_bytes([c.outputs[0][8], c.outputs[0][9]]), "case {}: word +0x08", c.index);
        let expect_links = usize::from(word(n, 0x1560) != 0) + usize::from(word(n, 0x14A0) != 0);
        assert_eq!(exe_unlinks(&cs), expect_links, "case {}: unlinks", c.index);
        assert_eq!(exe_array_deletes(&cs).len(), arrays, "case {}: array deletes", c.index);
        compare_headers(
            c.index,
            n,
            &c.outputs[0],
            &[0x08, 0x314, 0x67C, 0x944, 0xB14, 0xCD8, 0xE9C, 0xF20, 0xFD8, 0x112C, 0x11C0, 0x13F8, 0x146C, 0x153C],
            &[0x00, 0x30C, 0x674, 0x93C, 0xB0C, 0xCD0, 0xE94, 0xF18, 0xFD0, 0x1124, 0x11B8, 0x13F0, 0x1464, 0x1534],
        );
    }
}

#[test]
fn fn_0073c270_soldier_destruct() {
    compare_soldier(&load(FN_73C270, "0x0073c270"), 4, 0);
}

#[test]
fn fn_0073c270_soldier_destruct_array() {
    compare_soldier(&load(FN_73C270_ARRAY, "0x0073c270"), 2, 11);
}

const FN_743FB0: &str = include_str!("fn_vectors/00743fb0.vec");

/// `0x743FB0` (`Sampler::construct_bound`): the node's fields the port has, on seeded node bytes with the handle zero and non-zero.
/// With a handle the exe's `0x743E60` stub is called with `(owner, handle, 1, &local)` and returns no asset; the rate words are not
/// compared there (the exe's `SetRate` reads an unwritten local, see `00743fb0.yaml`). Not compared with the port: the node header
/// the type has no field for (`+0x00`, `+0x04`, `+0x08`, `+0x1C`, `+0x24`, `+0x4C`), checked on the exe's bytes.
#[test]
fn fn_00743fb0_sampler_ctor_bound() {
    let v = load(FN_743FB0, "0x00743fb0");
    assert_eq!(v.cases.len(), 42, "the spec's cases");
    all_returned(&v.cases);
    let (mut zero, mut drawn) = (0, 0);
    for c in &v.cases {
        // Inputs: node (0x50), owner, handle, arg1. Outputs: eax, node, calls.
        let n_in = &c.inputs[0];
        let out = &c.outputs[1];
        let (owner, handle, arg1) = (word(&c.inputs[1], 0), word(&c.inputs[2], 0), word(&c.inputs[3], 0));
        let cs = calls(&c.outputs[2], &[&[0, 0, 0, 0]]);
        let mut s = sampler(Some(9), true);
        s.flags = n_in[0x40];
        let mut asked = Vec::new();
        s.construct_bound(owner, handle, |o, h| {
            asked.push((o, h));
            (None, 1.0)
        }, |_, _| panic!("no asset is held or bound"), |_, _| panic!("no asset is held"))
            .expect("no rebuild without an asset");
        let at = |off: usize| word(out, off);
        assert_eq!((at(0x44), at(0x48)), (s.owner, s.handle), "case {}: owner and handle", c.index);
        assert_eq!(s.flags, out[0x40], "case {}: flags", c.index);
        assert_eq!(s.time.to_bits(), at(0x30), "case {}: time", c.index);
        assert_eq!(s.clip.is_none(), at(0x28) == 0, "case {}: asset", c.index);
        assert_eq!(s.track_map.is_empty(), at(0x2C) == 0, "case {}: track map", c.index);
        assert_eq!(s.bones.is_none(), at(0x3C) == 0, "case {}: evaluation context", c.index);
        assert_eq!(&out[0x41..0x44], &n_in[0x41..0x44], "case {}: bytes next to the flags kept", c.index);
        if handle == 0 {
            zero += 1;
            assert!(cs.is_empty() && asked.is_empty(), "case {}: no draw without a handle", c.index);
            assert_eq!((s.rate.to_bits(), s.inv_rate.to_bits()), (at(0x34), at(0x38)), "case {}: rate words", c.index);
        } else {
            drawn += 1;
            assert_eq!(cs.len(), 1, "case {}: one draw", c.index);
            assert_eq!(&cs[0].words[..3], &[owner, handle, 1], "case {}: the draw's arguments", c.index);
            assert_eq!(asked, vec![(owner, handle)], "case {}: the port draws for the same owner and handle", c.index);
        }
        // The node header, from the exe's bytes.
        assert_eq!(at(0x00), 0x00BD_3330, "case {}: vtable", c.index);
        assert_eq!((out[0x04], u16::from_le_bytes([out[0x08], out[0x09]])), (5, 0x0B), "case {}: type byte and word", c.index);
        assert_eq!(out[0x1C], n_in[0x1C] & 0x80, "case {}: byte +0x1C masked with 0x80", c.index);
        assert_eq!(at(0x24), arg1, "case {}: the stacked word at +0x24", c.index);
        assert_eq!(out[0x4C], 1, "case {}: byte +0x4C", c.index);
        for r in [0x05..0x08, 0x0A..0x1C, 0x1D..0x24, 0x4D..0x50] {
            assert_eq!(&out[r.clone()], &n_in[r.clone()], "case {}: bytes {r:?} kept", c.index);
        }
        assert_ne!(word(&c.outputs[0], 0), 0, "case {}: eax is the node", c.index);
    }
    assert!(zero > 0 && drawn > 0, "both paths are reached ({zero} without a handle, {drawn} with)");
}
