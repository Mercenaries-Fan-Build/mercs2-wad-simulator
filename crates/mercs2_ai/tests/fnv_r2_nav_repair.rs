//! The lane r2_nav_repair's items against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same
//! inputs to the port's item, and compares what the exe captured bit for bit.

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

mod splice {
    use super::support::word;
    use mercs2_ai::nav::{Route, RouteNode};
    use mercs2_formats::fn_vectors::Case;

    /// A route node from the node buffer the exe was given: its `+0x2C` bits; the links start at 0 in every case.
    fn node(buf: &[u8]) -> RouteNode {
        assert_eq!((word(buf, 0), word(buf, 4)), (0, 0), "a case gives a node links the exe does not read");
        RouteNode { next: None, prev: None, pos: Default::default(), tangent: Default::default(), clearance: 0.0, chord: 0.0, arc: 0.0, dirty: word(buf, 0x2C), g: 0.0, key: 0, cusp: false }
    }

    /// Where a spec put the buffers `check` reads: the argument index of each input, and of each output (a capture).
    pub struct Layout {
        /// A's record (first, last), B's record, A's first node, B's last node, B's first node, the stamp global.
        pub a_rec: usize,
        pub b_rec: usize,
        pub a_node: usize,
        pub b_last: usize,
        pub b_first: usize,
        pub stamp: usize,
        /// The captures after the call: A's record, A's first node, B's last node, B's first node.
        pub out_a_rec: usize,
        pub out_a_node: usize,
        pub out_b_last: usize,
        pub out_b_first: usize,
    }

    /// The vectors of `0x57DEF0` (and of the link inside `0x57A710`). Inputs: the record of A (first, last), the record
    /// of B, the node buffers (A's first, B's last, B's first; with `single` B's one node, named by `b_last`), the stamp
    /// global; outputs: A's record and the node buffers after. A's last is a node of its own in the port when the record
    /// gives one.
    pub fn check(c: &Case, single: bool, lay: &Layout) {
        let (a_rec, b_rec) = (&c.inputs[lay.a_rec], &c.inputs[lay.b_rec]);
        let a_first_addr = word(a_rec, 0);
        let a_last_word = word(a_rec, 4);
        let (b_first_addr, b_last_addr) = (word(b_rec, 0), word(b_rec, 4));
        let (bufs_in, bufs_out): (Vec<&Vec<u8>>, Vec<&Vec<u8>>) = if single {
            (vec![&c.inputs[lay.a_node], &c.inputs[lay.b_last]], vec![&c.outputs[lay.out_a_node], &c.outputs[lay.out_b_last]])
        } else {
            (
                vec![&c.inputs[lay.a_node], &c.inputs[lay.b_last], &c.inputs[lay.b_first]],
                vec![&c.outputs[lay.out_a_node], &c.outputs[lay.out_b_last], &c.outputs[lay.out_b_first]],
            )
        };
        let global = word(&c.inputs[lay.stamp], 0);

        // The port's nodes: 0 = A's first, 1 = A's last (a record word the exe never reads as a node), then B's.
        let mut a = Route::from_pool(vec![node(bufs_in[0]), node(bufs_in[0])], (a_first_addr != 0).then_some(0), (a_last_word != 0).then_some(1));
        a.set_stamp(0, word(bufs_in[0], 0x50));
        // B: its first and its last. In the exe they are two buffers (or one).
        let mut b_pool = Vec::new();
        let (b_first, b_last);
        if single {
            b_pool.push(node(bufs_in[1]));
            b_first = (b_first_addr != 0).then_some(0);
            b_last = (b_last_addr != 0).then_some(0);
        } else {
            // argument order: A's first, B's last, B's first
            b_pool.push(node(bufs_in[2]));
            b_pool.push(node(bufs_in[1]));
            b_first = (b_first_addr != 0).then_some(0);
            b_last = (b_last_addr != 0).then_some(1);
        }
        let mut b = Route::from_pool(b_pool, b_first, b_last);
        if single {
            b.set_stamp(0, word(bufs_in[1], 0x50));
        } else {
            b.set_stamp(0, word(bufs_in[2], 0x50));
            b.set_stamp(1, word(bufs_in[1], 0x50));
        }
        a.prepend(b, global);

        // Port index -> the exe address of that node.
        let addr_of = |i: Option<usize>| -> u32 {
            match i {
                None => 0,
                Some(0) => a_first_addr,
                Some(1) => a_last_word,
                Some(2) if single && b_first_addr == 0 => b_last_addr,
                Some(2) => b_first_addr,
                Some(3) => b_last_addr,
                Some(n) => panic!("node {n}"),
            }
        };
        let rec = &c.outputs[lay.out_a_rec];
        assert_eq!(word(rec, 0), addr_of(a.first()), "case {}: A.first", c.index);
        assert_eq!(word(rec, 4), addr_of(a.last()), "case {}: A.last", c.index);
        let check_buf = |port: usize, before: &[u8], after: &[u8], what: &str| {
            let n = a.node(port);
            assert_eq!(word(after, 0), addr_of(n.next), "case {}: {what}.next", c.index);
            assert_eq!(word(after, 4), addr_of(n.prev), "case {}: {what}.prev", c.index);
            assert_eq!(word(after, 0x2C), n.dirty, "case {}: {what}.dirty", c.index);
            assert_eq!(word(after, 0x50), a.stamp(port), "case {}: {what}.stamp", c.index);
            let mut rest_before = before.to_vec();
            let mut rest_after = after.to_vec();
            for off in [0usize, 4, 0x2C, 0x50] {
                rest_before[off..off + 4].fill(0);
                rest_after[off..off + 4].fill(0);
            }
            assert_eq!(rest_before, rest_after, "case {}: {what} words the exe does not write", c.index);
        };
        // The port's pool: A's first 0, A's last 1, B's first 2, B's last 3 (single: one node, 2).
        check_buf(0, bufs_in[0], bufs_out[0], "A.first node");
        if single {
            check_buf(2, bufs_in[1], bufs_out[1], "B node");
        } else {
            check_buf(3, bufs_in[1], bufs_out[1], "B.last node");
            check_buf(2, bufs_in[2], bufs_out[2], "B.first node");
        }
    }
}

mod floats {
    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    pub fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    fn is_nan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0
    }

    /// Whether the exe's word and the port's agree. A row with a signalling NaN among its float inputs compares with the top
    /// mantissa bit set on every NaN word of both sides: the harness's emulator keeps a signalling NaN through `fld m32`,
    /// the processor quiets it, and the port follows the processor (the lane brief's rule on signalling NaNs). An invalid
    /// operation gives `0xFFC00000` on any x86 processor and `0x7FC00000` on the arm64 machine the tests run on: exactly that
    /// pair is equal (the lane brief's rule on that NaN). Every other word compares bit for bit.
    pub fn same(exe: u32, port: u32, snan_row: bool) -> bool {
        let fix = |b: u32| if snan_row && is_nan(b) { b | 0x0040_0000 } else { b };
        let (exe, port) = (fix(exe), fix(port));
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

mod boxcalls {
    use super::support::word;

    /// A call the box-query stub recorded: the world word and the bytes behind `matrix`, `size`, `list` and `mask`.
    pub struct BoxCall {
        pub ret: u32,
        pub matrix: Vec<u32>,
        pub size: Vec<u32>,
        pub mask: u32,
    }

    /// The `calls` output: `u32 count`, per call `u32 stub index`, `u32 return address`, then per argument of the header's
    /// `# stub:` line its word and, when it has bytes, the bytes behind it (`matrix:64,size:12,world:word,list:12,mask:4`).
    pub fn parse(b: &[u8]) -> Vec<BoxCall> {
        let count = word(b, 0) as usize;
        let mut at = 4;
        let mut out = Vec::new();
        for _ in 0..count {
            assert_eq!(word(b, at), 0, "the one stub");
            let ret = word(b, at + 4);
            at += 8;
            let mut take = |bytes: usize| -> Vec<u32> {
                at += 4;
                let v = (0..bytes / 4).map(|i| word(b, at + 4 * i)).collect();
                at += bytes;
                v
            };
            let matrix = take(64);
            let size = take(12);
            let _world = take(0);
            let _list = take(12);
            let mask = take(4)[0];
            out.push(BoxCall { ret, matrix, size, mask });
        }
        assert_eq!(at, b.len());
        out
    }
}

use mercs2_ai::nav::{blocked_depth, CLEAR_BOX_MASK};
use mercs2_ai::search::{ObjectBox, Struck, WayWorld};
use mercs2_core::glam::{Quat, Vec3};
use mercs2_core::{BoxPenetrations, WorldBox, WorldBoxQuery};
use support::{load, returned, word};

/// The world with nothing in it: the box query lists no owner (the recording stub of the spec does the same) and the box it
/// was asked about is kept.
#[derive(Default)]
struct EmptyWorld {
    asked: Vec<WorldBox>,
}

impl WorldBoxQuery for EmptyWorld {
    fn box_penetrations(&mut self, q: &WorldBox) -> Result<BoxPenetrations, String> {
        self.asked.push(*q);
        Ok(BoxPenetrations { owners: Vec::new(), pairs: 0 })
    }
}

impl WayWorld for EmptyWorld {
    fn sweep(&mut self, _: Vec3, _: Quat, _: Vec3, _: Vec3, _: u32) -> Option<Struck> {
        None
    }
    fn ray(&mut self, _: Vec3, _: Vec3, _: u32, _: u32) -> Option<Struck> {
        None
    }
    fn object(&mut self, _: u32) -> Option<ObjectBox> {
        None
    }
    fn water(&mut self, _: Vec3) -> Option<f32> {
        None
    }
    fn hints(&mut self, _: u32) -> Vec<(u32, Vec3)> {
        Vec::new()
    }
}

/// `0x57B180` with the world's box query stubbed to an empty list (`0057b180.yaml`; the owner loop is `0057b180_world.yaml`):
/// the early return under 1e-4, and for every other row the box handed to the query (the aim frame `0x825540` moved to the
/// box's centre by `D3DXVec3TransformNormal`, the size, the mask) and the float in xmm0 (0, nothing being in the way). Rows
/// the vectors mark as ones where the emulator is not the processor (`sse-two-nans`) are not compared.
#[test]
fn fn_0057b180_clear_box_with_no_owners() {
    let v = load(include_str!("fn_vectors/0057b180.vec"), "0x0057b180");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut early, mut asked, mut identity, mut vertical, mut nan_rows, mut skipped) = (0, 0, 0, 0, 0, 0);
    for c in ok {
        if !v.is_evidence(c.index) {
            skipped += 1;
            continue;
        }
        let f = |buf: &[u8], i: usize| f32::from_bits(word(buf, 4 * i));
        let a = Vec3::new(f(&c.inputs[0], 0), f(&c.inputs[0], 1), f(&c.inputs[0], 2));
        let b = Vec3::new(f(&c.inputs[1], 0), f(&c.inputs[1], 1), f(&c.inputs[1], 2));
        let snan_row = (0..3).any(|i| floats::is_snan(word(&c.inputs[0], 4 * i)) || floats::is_snan(word(&c.inputs[1], 4 * i)));
        let mut world = EmptyWorld::default();
        let mut boxes = EmptyWorld::default();
        let got = blocked_depth(a, b, &mut boxes, &mut world).expect("the empty world answers");
        assert!(floats::same(c.output_u32(0), got.to_bits(), snan_row), "case {}: xmm0 {:#x} port {:#x}", c.index, c.output_u32(0), got.to_bits());
        let calls = boxcalls::parse(&c.outputs[1]);
        assert_eq!(calls.len(), boxes.asked.len(), "case {}: the box query is asked or not", c.index);
        if let (Some(exe), Some(port)) = (calls.first(), boxes.asked.first()) {
            assert_eq!(exe.ret, 0x0057_B2F7, "case {}", c.index);
            assert_eq!(exe.mask, CLEAR_BOX_MASK);
            assert_eq!(port.layer_mask, CLEAR_BOX_MASK);
            let port_matrix: Vec<u32> = port.matrix.iter().flatten().map(|f| f.to_bits()).collect();
            let port_size = [port.size.x.to_bits(), port.size.y.to_bits(), port.size.z.to_bits()];
            for (i, (e, p)) in exe.matrix.iter().zip(&port_matrix).enumerate() {
                assert!(floats::same(*e, *p, snan_row), "case {}: matrix word {i}: exe {e:#x} port {p:#x}", c.index);
            }
            for (i, (e, p)) in exe.size.iter().zip(&port_size).enumerate() {
                assert!(floats::same(*e, *p, snan_row), "case {}: size word {i}: exe {e:#x} port {p:#x}", c.index);
            }
            asked += 1;
            identity += usize::from(port.matrix[0][0] == 1.0 && port.matrix[0][1] == 0.0 && port.matrix[1][1] == 1.0);
            vertical += usize::from(port.matrix[0][0] != 1.0 && port.matrix[2][0].abs() < 0.01 && port.matrix[2][2].abs() < 0.01 && port.matrix[2][1].abs() > 0.99);
            nan_rows += usize::from(port.matrix[2][0].is_nan());
        } else {
            early += 1;
        }
    }
    assert!(early >= 8 && asked >= 100 && identity >= 1 && vertical >= 2 && nan_rows >= 3, "early {early} asked {asked} identity {identity} vertical {vertical} nan {nan_rows}");
    assert_eq!(skipped, v.cases.iter().filter(|c| !v.is_evidence(c.index)).count());
}

/// `0x57DEF0`, the route splice the slot body of `0x57A710` runs: B's nodes go in front of A's. `Route::prepend` takes the
/// two routes (B's nodes move into A's pool) and the stamp global. Compared per case: A's record, and every
/// node's `+0x00` next, `+0x04` prev, `+0x2C` bits and `+0x50` stamp word (a node the route never links stays as it was).
/// The control word of the spec is the main thread's; the function touches no float.
#[test]
fn fn_0057def0_route_splice() {
    let v = load(include_str!("fn_vectors/0057def0.vec"), "0x0057def0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    assert!(ok.len() >= 100, "{} cases", ok.len());
    for c in ok {
        splice::check(c, false, &splice::Layout { a_rec: 0, b_rec: 1, a_node: 2, b_last: 3, b_first: 4, stamp: 5, out_a_rec: 0, out_a_node: 1, out_b_last: 2, out_b_first: 3 });
    }
}

/// `0x57DEF0` with B holding one node (the same node first and last), where the writes to it come in the exe's order.
#[test]
fn fn_0057def0_route_splice_one_node_in_b() {
    let v = load(include_str!("fn_vectors/0057def0_b.vec"), "0x0057def0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    for c in ok {
        splice::check(c, true, &splice::Layout { a_rec: 0, b_rec: 1, a_node: 2, b_last: 3, b_first: 3, stamp: 4, out_a_rec: 0, out_a_node: 1, out_b_last: 2, out_b_first: 2 });
    }
}

/// `0x57A710`, the slot body `0x035C0000` that `0x5588F0` calls with agent `+0x2C4`: the pair {A record, B record}. The link `0x57DEF0`
/// runs as it is; the release `0x57C750` and the free `0x84ACD0` are recording stubs. Compared with `Route::prepend` as for `0x57DEF0`
/// (A's record, the four nodes' words), and: B's `first` is 0 when the release runs (its nodes are not released with it), the release
/// and the free are called once each, in that order, with B's record, and the pair's B word is 0 after. The port has no counterpart of
/// the release and the free: B's nodes moved into the route's pool and the record is dropped.
#[test]
fn fn_0057a710_route_join() {
    let v = load(include_str!("fn_vectors/0057a710.vec"), "0x0057a710");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    // inputs: pair, A's record, B's record, A's first, B's last, B's first, the stamp global; outputs: the same buffers after, then the calls.
    let lay = splice::Layout { a_rec: 1, b_rec: 2, a_node: 3, b_last: 4, b_first: 5, stamp: 6, out_a_rec: 1, out_a_node: 3, out_b_last: 4, out_b_first: 5 };
    for c in ok {
        splice::check(c, false, &lay);
        let pair = &c.outputs[0];
        assert_eq!(word(pair, 0), word(&c.inputs[0], 0), "case {}: the pair's A word is kept", c.index);
        assert_eq!(word(pair, 4), 0, "case {}: pair.B is cleared", c.index);
        let b_rec_after = &c.outputs[2];
        assert_eq!(word(b_rec_after, 0), 0, "case {}: B.first is cleared", c.index);
        assert_eq!(word(b_rec_after, 4), word(&c.inputs[2], 4), "case {}: B.last is kept", c.index);
        // calls: u32 count; per call the stub index, the return address, then the words / bytes of its arguments (`release`: a word and 8
        // bytes; `free`: a word).
        let calls = &c.outputs[6];
        assert_eq!(word(calls, 0), 2, "case {}: the release and the free", c.index);
        assert_eq!((word(calls, 4), word(calls, 8)), (0, 0x035C_0043), "case {}: the release first, from the body", c.index);
        let b_addr = word(&c.inputs[0], 4);
        assert_eq!(word(calls, 12), b_addr, "case {}: the release is handed B's record", c.index);
        assert_eq!(word(calls, 16), 0, "case {}: B.first is 0 when the release runs", c.index);
        assert_eq!(word(calls, 20), word(&c.inputs[2], 4), "case {}: B.last as the release saw it", c.index);
        assert_eq!((word(calls, 24), word(calls, 28)), (1, 0x035C_0055), "case {}: the free second", c.index);
        assert_eq!(word(calls, 32), b_addr, "case {}: the free is handed B's record", c.index);
        assert_eq!(calls.len(), 36);
    }
}

/// What the world holds for one case of `0057b180_world.vec`: the owners the box query lists, and for each of them the place and
/// box the exe's shims for `0x665AF0` / `0x433EB0` gave it (in the order `0x665AF0` is called: the owners with a guid above 0).
struct Yard {
    owners: Vec<mercs2_core::BoxOwner>,
    answers: std::collections::VecDeque<(u32, Option<ObjectBox>)>,
    asked: usize,
    wrong: Option<String>,
}

impl WorldBoxQuery for Yard {
    fn box_penetrations(&mut self, _: &WorldBox) -> Result<BoxPenetrations, String> {
        Ok(BoxPenetrations { owners: self.owners.clone(), pairs: 0 })
    }
}

impl WayWorld for Yard {
    fn sweep(&mut self, _: Vec3, _: Quat, _: Vec3, _: Vec3, _: u32) -> Option<Struck> {
        None
    }
    fn ray(&mut self, _: Vec3, _: Vec3, _: u32, _: u32) -> Option<Struck> {
        None
    }
    fn object(&mut self, guid: u32) -> Option<ObjectBox> {
        self.asked += 1;
        match self.answers.pop_front() {
            Some((g, answer)) if g == guid => answer,
            other => {
                self.wrong = Some(format!("asked for guid {guid:#x}, the exe's next call was for {:?}", other.map(|o| o.0)));
                None
            }
        }
    }
    fn water(&mut self, _: Vec3) -> Option<f32> {
        None
    }
    fn hints(&mut self, _: u32) -> Vec<(u32, Vec3)> {
        Vec::new()
    }
}

/// The world of one case of a spec with the three shims (`0057b180_world.yaml`, `0057a4e0.yaml`): from the buffers the case gave,
/// the list head -> node0 -> node1 (as far as the pointers are not null: the loop stops at a node with no owner), the owners it
/// lists, and the answers of the places in the order `0x665AF0` is called (the owners with a guid above 0, the Nth taking the Nth
/// record of `xf` and the Nth flag of `okf`). Also how many owners were skipped for a guid not above 0, and for no place.
fn yard_of(head: &[u8], node0: &[u8], node1: &[u8], owner0: &[u8], owner1: &[u8], xf: &[u8], okf: &[u8]) -> (Yard, usize, usize) {
    // A buffer the case passed as NULL has no bytes: its words read as 0 (the pointers to it are 0).
    let w = |buf: &[u8], off: usize| if buf.is_empty() { 0 } else { word(buf, off) };
    let f = |buf: &[u8], off: usize| f32::from_bits(word(buf, off));
    let mut listed: Vec<&[u8]> = Vec::new();
    if w(head, 0) != 0 && w(node0, 0) != 0 {
        listed.push(owner0);
        if w(node0, 4) != 0 && w(node1, 0) != 0 {
            listed.push(owner1);
        }
    }
    let (mut owners, mut answers) = (Vec::new(), std::collections::VecDeque::new());
    let (mut guid_skips, mut place_skips) = (0, 0);
    for o in &listed {
        let guid = word(o, 0x10);
        owners.push(mercs2_core::BoxOwner { guid, kind: 0 });
        if (guid as i32) <= 0 {
            guid_skips += 1;
            continue;
        }
        let k = answers.len();
        let has_place = okf[k] != 0;
        let answer = has_place.then(|| ObjectBox {
            pos: Vec3::new(f(xf, 0x20 * k), f(xf, 0x20 * k + 4), f(xf, 0x20 * k + 8)),
            quat: Quat::from_xyzw(f(xf, 0x20 * k + 0x10), f(xf, 0x20 * k + 0x14), f(xf, 0x20 * k + 0x18), f(xf, 0x20 * k + 0x1C)),
            min: Vec3::new(f(o, 0x20), f(o, 0x24), f(o, 0x28)),
            max: Vec3::new(f(o, 0x2C), f(o, 0x30), f(o, 0x34)),
        });
        place_skips += usize::from(!has_place);
        answers.push_back((guid, answer));
    }
    (Yard { owners, answers, asked: 0, wrong: None }, guid_skips, place_skips)
}

/// `0x57B180` with the owner loop run (`0057b180_world.yaml`: the world's three calls are hand-assembled shims that hand the
/// loop the owners the case gives, so the exe's own arithmetic runs): the guid and the place test, the box's corner along the way
/// in the owner's own axes, the running maximum, the clamp, and how many places the loop asked for (the shim's counter). Rows the
/// vectors mark as ones where the emulator is not the processor are not compared. The world's own queries (`0x404630`, `0x665AF0`,
/// `0x433EB0`) are not in this test: the port takes them as [`WorldBoxQuery`] and [`WayWorld::object`].
#[test]
fn fn_0057b180_owner_loop() {
    let v = load(include_str!("fn_vectors/0057b180_world.vec"), "0x0057b180");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let f = |buf: &[u8], off: usize| f32::from_bits(word(buf, off));
    let (mut compared, mut skipped, mut nonzero, mut two, mut none, mut skipped_guid, mut skipped_place, mut raised) = (0, 0, 0, 0, 0, 0, 0, 0);
    for c in ok {
        if !v.is_evidence(c.index) {
            skipped += 1;
            continue;
        }
        let [a, b, _cnt, head, xf, okf, node0, node1, owner0, owner1] = &c.inputs[..] else { panic!("ten inputs") };
        let vec3 = |buf: &[u8]| Vec3::new(f(buf, 0), f(buf, 4), f(buf, 8));
        // A buffer the case passed as NULL has no bytes: its words read as 0 (the pointers to it are 0).
        let w = |buf: &[u8], off: usize| if buf.is_empty() { 0 } else { word(buf, off) };
        let snan_row = [a, b].iter().any(|v| (0..3).any(|i| floats::is_snan(word(v, 4 * i))))
            || (0..16).any(|i| floats::is_snan(word(xf, 4 * i)))
            || [owner0, owner1].iter().any(|o| (0..6).any(|i| floats::is_snan(w(o, 0x20 + 4 * i))));
        let (mut yard, guid_skips, place_skips) = yard_of(head, node0, node1, owner0, owner1, xf, okf);
        skipped_guid += guid_skips;
        skipped_place += place_skips;
        let mut boxes = Yard { owners: yard.owners.clone(), answers: Default::default(), asked: 0, wrong: None };
        let got = blocked_depth(vec3(a), vec3(b), &mut boxes, &mut yard).expect("the yard answers");
        // `boxes` lists the owners and `yard` answers the places: one value, as the exe has one world.
        assert!(yard.wrong.is_none(), "case {}: {:?}", c.index, yard.wrong);
        assert_eq!(yard.asked as u32, c.output_u32(1), "case {}: places asked for", c.index);
        assert_eq!(&c.outputs[2], okf, "case {}: the function does not write the place flags", c.index);
        assert!(floats::same(c.output_u32(0), got.to_bits(), snan_row), "case {}: xmm0 {:#x} port {:#x}", c.index, c.output_u32(0), got.to_bits());
        compared += 1;
        nonzero += usize::from(got != 0.0 && !got.is_nan());
        two += usize::from(yard.asked == 2);
        none += usize::from(yard.owners.is_empty());
        raised += usize::from(got > 0.0);
    }
    assert!(compared >= 500 && nonzero >= 60 && two >= 20 && none >= 2 && skipped_guid >= 5 && skipped_place >= 5 && raised >= 60, "compared {compared} nonzero {nonzero} two {two} none {none} guid {skipped_guid} place {skipped_place} raised {raised}");
    assert_eq!(skipped, v.cases.iter().filter(|c| !v.is_evidence(c.index)).count());
}

/// `0x57A4E0` against the exe's own bytes (`0057a4e0.yaml`): the follower block (look-ahead cursor, target, tangent, offset, tension),
/// four route nodes in a chain, and the owners of the world shims (see `0057b180_world.yaml`). `0x5799C0` and `0x57B180` run as they
/// are. Compared: the return, the cursor pair and the point it writes (or that they stay untouched), and how many places the
/// box loop asked for.
#[test]
fn fn_0057a4e0_repair_goal() {
    use mercs2_ai::nav::{Cursor, Follower, Route, RouteNode};
    let v = load(include_str!("fn_vectors/0057a4e0.vec"), "0x0057a4e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let f = |buf: &[u8], off: usize| f32::from_bits(word(buf, off));
    let (mut compared, mut skipped, mut none, mut target, mut moved, mut ended) = (0, 0, 0, 0, 0, 0);
    for c in ok {
        if !v.is_evidence(c.index) {
            skipped += 1;
            continue;
        }
        let [fol, _point, _pair, _cnt, head, xf, okf, node0, node1, owner0, owner1, n0, n1, n2, n3] = &c.inputs[..] else { panic!("fifteen inputs") };
        let nodes = [n0, n1, n2, n3];
        // The route in the port's form: node i of the exe is pool entry i; a node the case passed as NULL is a zeroed placeholder.
        let pool: Vec<RouteNode> = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let at = |off: usize| if n.is_empty() { 0.0 } else { f(n, off) };
                RouteNode {
                    next: (i < 3 && !n.is_empty() && word(n, 0) != 0).then_some(i + 1),
                    prev: (i > 0 && !n.is_empty() && word(n, 4) != 0).then_some(i - 1),
                    pos: Vec3::new(at(8), at(0xC), at(0x10)),
                    tangent: Vec3::new(at(0x14), at(0x18), at(0x1C)),
                    clearance: 0.0,
                    chord: 0.0,
                    arc: at(0x28),
                    dirty: 0,
                    g: 0.0,
                    key: 0,
                    cusp: !n.is_empty() && n[0x44] != 0,
                }
            })
            .collect();
        let mut route = Route::from_pool(pool, Some(0), Some(3));
        let node_addr = |i: usize| -> u32 {
            // The exe's address of node i: n0's is the follower's look-ahead word, the others the previous node's next word.
            match i {
                0 => word(fol, 0x10),
                _ => word(nodes[i - 1], 0),
            }
        };
        let ahead = Cursor { node: (word(fol, 0x10) != 0).then_some(0), t: f(fol, 0x14) };
        let zero = Cursor { node: None, t: 0.0 };
        let follower = Follower {
            cursor: zero,
            ahead,
            target: Vec3::new(f(fol, 0x18), f(fol, 0x1C), f(fol, 0x20)),
            ahead_tangent: Vec3::new(f(fol, 0x24), f(fol, 0x28), f(fol, 0x2C)),
            next_pos: Vec3::ZERO,
            cursor_tangent: Vec3::ZERO,
            cursor_point: Vec3::ZERO,
            lateral: 0.0,
            distance: 0.0,
            tangent_dot: 0.0,
            target_dot: 0.0,
            reject_time: 0.0,
            cast_distance: 0.0,
            cast_timer: 0.0,
            repair_timer: 0.0,
            blocked: 0,
            ignore: 0,
            goal_entity: 0,
            base: 0.0,
            offset: f(fol, 0x90),
            tension: f(fol, 0x94),
            width: 0.0,
            flags: 0,
        };
        let snan_row = (0x14..0x30).step_by(4).chain([0x90, 0x94]).any(|o| floats::is_snan(word(fol, o)))
            || (0..16).any(|i| floats::is_snan(word(xf, 4 * i)));
        let (mut yard, _, _) = yard_of(head, node0, node1, owner0, owner1, xf, okf);
        let mut boxes = Yard { owners: yard.owners.clone(), answers: Default::default(), asked: 0, wrong: None };
        let route_before = route.clone();
        let got = follower.repair_goal(&mut route, &mut boxes, &mut yard).expect("the yard answers");
        assert!(yard.wrong.is_none(), "case {}: {:?}", c.index, yard.wrong);
        // The follower block and the four nodes after the call (the global 0x1175E28 the stamp bits come from is 0 here): the exe
        // writes none of their words, and the port's route and follower are as they were.
        assert_eq!(&c.outputs[4], fol, "case {}: the exe writes a word of the follower block", c.index);
        for (k, n) in nodes.iter().enumerate() {
            assert_eq!(&c.outputs[5 + k], *n, "case {}: the exe writes a word of node {k}", c.index);
        }
        assert_eq!(route, route_before, "case {}: the route is written", c.index);
        assert_eq!(yard.asked as u32, c.output_u32(3), "case {}: places asked for", c.index);
        let (eax, point, pair) = (c.output_u32(0), &c.outputs[1], &c.outputs[2]);
        assert_eq!(eax & 0xFF, u32::from(got.is_some()), "case {}: al", c.index);
        match got {
            None => {
                none += 1;
                assert!(point.iter().chain(pair.iter()).all(|b| *b == 0xCD), "case {}: the outs are untouched", c.index);
            }
            Some((cursor, p)) => {
                let node = cursor.node.expect("a node");
                assert_eq!(word(pair, 0), node_addr(node), "case {}: cursor node", c.index);
                assert!(floats::same(word(pair, 4), cursor.t.to_bits(), snan_row), "case {}: cursor t exe {:#x} port {:#x}", c.index, word(pair, 4), cursor.t.to_bits());
                for (i, port) in p.to_array().iter().enumerate() {
                    assert!(floats::same(word(point, 4 * i), port.to_bits(), snan_row), "case {}: point {i} exe {:#x} port {:#x}", c.index, word(point, 4 * i), port.to_bits());
                }
                target += usize::from(p == follower.target && cursor == follower.ahead);
                moved += usize::from(cursor != follower.ahead);
                ended += usize::from(node == 3);
            }
        }
        compared += 1;
    }
    assert!(compared >= 250 && none >= 1 && target >= 20 && moved >= 20 && ended >= 5, "compared {compared} none {none} target {target} moved {moved} ended {ended}");
    assert_eq!(skipped, v.cases.iter().filter(|c| !v.is_evidence(c.index)).count());
}
