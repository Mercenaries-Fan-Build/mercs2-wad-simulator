//! Tests of the light-object functions of cluster `render_c034` against the exe's own bytes (`tests/fn_vectors/`).

use mercs2_engine::scene::{LightViewState, PointLightNode, SpotLightNode};
use mercs2_formats::fn_vectors::{End, Vectors};

mod support {
    use super::*;

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn f(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    pub fn put(b: &mut [u8], off: usize, v: f32) {
        b[off..off + 4].copy_from_slice(&v.to_bits().to_le_bytes());
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    pub fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// Whether any 4-byte word of the object is a signalling NaN (the row is then a signalling-NaN row).
    pub fn has_snan(b: &[u8]) -> bool {
        (0..b.len() / 4).any(|i| is_snan(word(b, i * 4)))
    }

    /// Compares one word with the port's, bit for bit, with the brief's two named exceptions: on a signalling-NaN row both
    /// NaNs are quieted (the harness keeps a signalling NaN's bits through `fld m32`, a processor quiets it), and an
    /// invalid operation's `0xFFC00000` on x86 equals the `0x7FC00000` this arm64 host gives for the same Rust (exactly
    /// that pair, nothing else).
    pub fn same_word(rust: u32, exe: u32, snan: bool) -> bool {
        let q = |b: u32| if snan && b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 { b | 0x0040_0000 } else { b };
        q(rust) == q(exe) || (exe == 0xFFC0_0000 && rust == 0x7FC0_0000)
    }

    pub fn state_from(this: &[u8], clamp_off: usize) -> LightViewState {
        LightViewState {
            fade_clamp: this[clamp_off] >> 7 & 1 == 1,
            changed_views: u16::from_le_bytes([this[0x16], this[0x17]]),
            distance: [f(this, 0x18), f(this, 0x1C), f(this, 0x20)],
            fade: [f(this, 0x24), f(this, 0x28), f(this, 0x2C)],
            fade_start: f(this, 0x1B0),
            fade_span: f(this, 0x1B4),
            colour: [f(this, 0x1E4), f(this, 0x1E8), f(this, 0x1EC)],
            intensity: f(this, 0x1F0),
            range_near: f(this, 0x200),
            range_far: f(this, 0x204),
            range_third: f(this, 0x208),
            position: [f(this, 0x70), f(this, 0x74), f(this, 0x78)],
        }
    }

    /// Writes the state's arrays and mask back into the object image.
    pub fn state_into(this: &mut [u8], s: &LightViewState) {
        this[0x16..0x18].copy_from_slice(&s.changed_views.to_le_bytes());
        for v in 0..3 {
            put(this, 0x18 + v * 4, s.distance[v]);
            put(this, 0x24 + v * 4, s.fade[v]);
        }
    }

    pub fn camera(case: &mercs2_formats::fn_vectors::Case, view: usize) -> [f32; 3] {
        let c = &case.inputs[1 + view];
        [f(c, 0), f(c, 4), f(c, 8)]
    }

    /// Compares the whole object, word by word, with the exe's `out:ecx`; returns the number of differing words.
    pub fn diff_words(expected: &[u8], exe: &[u8], snan: bool) -> Vec<usize> {
        assert_eq!(expected.len(), exe.len());
        (0..exe.len() / 4).filter(|&i| !same_word(word(expected, i * 4), word(exe, i * 4), snan)).map(|i| i * 4).collect()
    }
}

use support::*;

/// `0x004A6690`: the light list's re-add of a node. The four nodes are the pointers the manager's first entries hold (n0, n1, n2
/// and the node itself in ecx); the list's entries `0..count` and its count are compared, and each node's slot word (`+0x1F4`).
/// The words of the list past its count are stale in the exe and not part of the list: not compared. 14 of 14 rows.
#[test]
fn fn_004a6690_light_list_readd() {
    use mercs2_engine::scene::{LightList, LIGHT_LIST_CAPACITY};
    use std::collections::BTreeMap;
    let v = load(include_str!("fn_vectors/004a6690.vec"), "0x004a6690");
    assert_eq!(v.cases.len(), 14);
    for c in &v.cases {
        assert_eq!(c.end, End::Returned, "case {}", c.index);
        let (this, n0, n1, n2, mgr) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3], &c.inputs[4]);
        let handles = [word(mgr, 0), word(mgr, 4), word(mgr, 8), word(mgr, 12)];
        let mut slots: BTreeMap<u32, i32> = BTreeMap::new();
        for (h, b) in handles.iter().zip([n0, n1, n2, this]) {
            slots.insert(*h, word(b, 0x1F4) as i32);
        }
        let mut list = LightList {
            entries: std::array::from_fn(|i| word(mgr, i * 4)),
            count: word(mgr, 0x2000) as i32,
        };
        assert!(list.readd(handles[3], &mut slots), "case {}", c.index);
        let out = &c.outputs;
        let count = word(&out[0], 0x2000) as i32;
        assert_eq!(list.count, count, "case {} count", c.index);
        for i in 0..(count as usize).min(LIGHT_LIST_CAPACITY) {
            assert_eq!(list.entries[i], word(&out[0], i * 4), "case {} entry {}", c.index, i);
        }
        for (k, h) in handles.iter().enumerate() {
            let exe_slot = word(&out[[2usize, 3, 4, 1][k]], 0x1F4) as i32;
            assert_eq!(slots[h], exe_slot, "case {} node {} slot", c.index, k);
        }
    }
}

/// One recorded stub call of the vectors file's `calls` output: the stub's index and its argument words (a stub declared with
/// `bytes` has the pointed-to bytes after its word).
struct StubCall {
    stub: u32,
    words: Vec<u32>,
    bytes: Vec<u8>,
}

/// Decodes the `calls` capture of `004a66f0.vec` (`# stub:` lines there: 0 boxes 4 words, 1 pack one word and 64 bytes,
/// 2 getdata 4 words): `u32 count`, then per call `u32 stub index, u32 return address` and the arguments.
fn decode_calls(b: &[u8]) -> Vec<StubCall> {
    let mut at = 4;
    let mut out = Vec::new();
    // Twelve lights give at most twelve box tests, twelve queries and one packet.
    assert!(word(b, 0) <= 25, "call count {} of the capture", word(b, 0));
    for _ in 0..word(b, 0) {
        let stub = word(b, at);
        at += 8;
        let (n, extra) = match stub {
            0 | 2 => (4, 0),
            1 => (1, 64),
            other => panic!("unknown stub {other}"),
        };
        let words = (0..n).map(|i| word(b, at + i * 4)).collect();
        at += n * 4;
        let bytes = b[at..at + extra].to_vec();
        at += extra;
        out.push(StubCall { stub, words, bytes });
    }
    assert_eq!(at, b.len(), "calls capture fully decoded");
    out
}

/// `0x004A66F0`: one draw's light choice and ring row, with `0x4A5DC0` (the box-against-box test, an answer list), `0x4A6B60`
/// (recorded, not run) and the query's `GetData` (an answer list) replaced by stubs. Compared per row: the result (AX), the
/// ring head after, which lights the box test was asked about and in which order, the pointers and counts the packet
/// builder was given (placeholder nodes `0x144C840` / `0x144CA80` for unfilled slots), whether it was called at all, the
/// number of `GetData` calls, and the last-visible-frame word of the first four lights. Not covered, and the row is
/// `ported-part`: an `S_OK` with pixels above 0 (the stub cannot write the pixel count the exe then tests), the packet's own
/// words (the builder is stubbed here and tested by `fn_004a6b60_draw_light_packet`), the ring row's memory. 24 of 24 rows.
#[test]
fn fn_004a66f0_draw_light_choice_part() {
    check_draw_light_choice(include_str!("fn_vectors/004a66f0.vec"), "0x004a66f0", 24, 0, false);
}

/// `0x004A68F0` (its code is the slot body at `0x544248` and `0x4A68FC..0x4A6B50`): the same choice with the sphere test, the
/// centre of the drawn object's bounding sphere (`eax`) put through `D3DXVec3TransformCoord` with the object's matrix (the
/// port's `mercs2_core::d3dx`, `w` is exactly 1 in every row). Same comparisons and the same parts not covered as
/// `0x004A66F0`; the sphere test is `light_reaches_sphere`. 21 of 21 rows.
#[test]
fn fn_004a68f0_draw_light_choice_with_sphere_part() {
    check_draw_light_choice(include_str!("fn_vectors/004a68f0.vec"), "0x004a68f0", 21, 1, true);
}

/// The comparisons of both choice functions. `shift` is 1 where the spec has the drawn object's sphere before the manager;
/// `spheres` runs the sphere test.
fn check_draw_light_choice(text: &str, function: &str, rows: usize, shift: usize, spheres: bool) {
    use mercs2_engine::scene::{pick_draw_lights, take_draw_light_row, light_reaches_sphere, DrawLightCandidate, QueryAnswer};
    const BOXES_MEET: [u32; 24] = [1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 1, 0, 1, 1, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1];
    let v = load(text, function);
    assert_eq!(v.cases.len(), rows);
    let mut packs = 0;
    for c in &v.cases {
        assert_eq!(c.end, End::Returned, "case {}", c.index);
        let mgr = &c.inputs[shift];
        let count = word(mgr, 0x2004) as usize;
        assert!(count <= 12, "the specs hold twelve light nodes, the row says {count}");
        let addr: Vec<u32> = (0..count).map(|i| word(mgr, 0x1000 + 4 * i)).collect();
        let mut lights: Vec<DrawLightCandidate> = (0..count)
            .map(|i| {
                let n = &c.inputs[12 + shift + i];
                let q = word(n, 0x1C4 + 4 * u16::from_le_bytes([n[0x1C0], n[0x1C1]]) as usize);
                DrawLightCandidate {query: (q != 0xFFFF).then_some(q), last_visible_frame: word(n, 0x1D0), kind: word(n, 0x1E0) as i32 }
            })
            .collect();
        let frame = word(&c.inputs[3 + shift], 0);
        let enabled = word(&c.inputs[4 + shift], 0x5E4) >> 4 & 1 == 1;
        let sphere = if spheres {
            let local = &c.inputs[0];
            let m: [f32; 16] = std::array::from_fn(|i| f(&c.inputs[2], i * 4));
            let centre = mercs2_core::d3dx::vec3_transform_coord([f(local, 0), f(local, 4), f(local, 8)], &m, mercs2_core::d3dx::RCPPS_ONE_CAPTURE_CPU)
                .expect("w is 1");
            Some((centre, f(local, 12)))
        } else {
            None
        };
        let reaches = |i: usize| match sphere {
            Some((centre, radius)) => {
                let n = &c.inputs[12 + shift + i];
                light_reaches_sphere([f(n, 0x70), f(n, 0x74), f(n, 0x78)], f(n, 0x90), centre, radius)
            }
            None => true,
        };
        let (mut asked, mut tested) = (0usize, Vec::new());
        let pick = pick_draw_lights(
            &mut lights,
            frame,
            enabled,
            |_| {
                // the spec's answer list: not ready on a case's odd calls, S_OK with 0 pixels on its even ones
                asked += 1;
                if asked % 2 == 1 { QueryAnswer::NotReady } else { QueryAnswer::Pixels(0) }
            },
            reaches,
            |i| {
                let r = BOXES_MEET[tested.len()] != 0;
                tested.push(i);
                r
            },
        );
        let mut head = u16::from_le_bytes([c.inputs[10 + shift][0], c.inputs[10 + shift][1]]);
        let (result, built) = take_draw_light_row(&pick, &mut head);
        assert_eq!(c.output_u32(0) & 0xFFFF, result as u32, "case {} result", c.index);
        assert_eq!(u16::from_le_bytes([c.outputs[1][0], c.outputs[1][1]]), head, "case {} head", c.index);
        let calls = decode_calls(&c.outputs[2]);
        let boxes: Vec<usize> = calls
            .iter()
            .filter(|k| k.stub == 0)
            .map(|k| addr.iter().position(|a| a + 0x94 == k.words[3]).expect("a light's address"))
            .collect();
        assert_eq!(boxes, tested, "case {} box test order", c.index);
        assert_eq!(calls.iter().filter(|k| k.stub == 2).count(), asked, "case {} GetData calls", c.index);
        let pack: Vec<&StubCall> = calls.iter().filter(|k| k.stub == 1).collect();
        assert_eq!(pack.len(), built as usize, "case {} packet builder called", c.index);
        if let Some(p) = pack.first() {
            packs += 1;
            let mut want = vec![0x0144_C840u32; 8];
            want.extend([0x0144_CA80u32; 4]);
            for (k, &i) in pick.points.iter().enumerate() {
                want[k] = addr[i];
            }
            for (k, &i) in pick.spots.iter().enumerate() {
                want[8 + k] = addr[i];
            }
            want.push(pick.points.len() as u32);
            want.push(pick.spots.len() as u32);
            let got: Vec<u32> = (0..14).map(|i| word(&p.bytes, i * 4)).collect();
            assert_eq!(got, want, "case {} packet builder arguments", c.index);
            assert_eq!(p.bytes[0x38], 1, "case {} flag byte", c.index);
        }
        for (i, light) in lights.iter().enumerate().take(4) {
            assert_eq!(word(&c.outputs[3 + i], 0x1D0), light.last_visible_frame, "case {} light {} frame", c.index, i);
        }
    }
    assert!(packs >= 8, "rows that reach the packet builder: {packs}");
}

/// `0x004A6B60`: one draw's light packet. The twelve nodes' bytes are raw random words (no float rule needed: words are
/// copied); the whole 0x2F0-byte caller block is compared, the packet at +0x40, the zeroed byte at +0x38 and every untouched
/// word. 15 of 15 rows.
#[test]
fn fn_004a6b60_draw_light_packet() {
    use mercs2_engine::scene::DrawLightPacket;
    let v = load(include_str!("fn_vectors/004a6b60.vec"), "0x004a6b60");
    assert_eq!(v.cases.len(), 15);
    for c in &v.cases {
        assert_eq!(c.end, End::Returned, "case {}", c.index);
        let blk = &c.inputs[12];
        let points: [[f32; 12]; 8] = std::array::from_fn(|k| std::array::from_fn(|i| f(&c.inputs[k], 0x210 + i * 4)));
        let spots: [[f32; 16]; 4] = std::array::from_fn(|k| std::array::from_fn(|i| f(&c.inputs[8 + k], 0x220 + i * 4)));
        let (np, ns) = (word(blk, 0x30) as i32, word(blk, 0x34) as i32);
        let p = DrawLightPacket::pack(points, spots, np, ns).expect("counts inside the table");
        let mut expected = blk.clone();
        let mut at = 0x40;
        for rec in &p.points {
            for w in rec {
                put(&mut expected, at, *w);
                at += 4;
            }
        }
        for rec in &p.spots {
            for w in rec {
                put(&mut expected, at, *w);
                at += 4;
            }
        }
        for w in p.point_mask.iter().chain(p.spot_mask.iter()) {
            expected[at..at + 4].copy_from_slice(&w.to_le_bytes());
            at += 4;
        }
        expected[at..at + 4].copy_from_slice(&p.class.to_le_bytes());
        expected[0x38] = 0;
        let bad = diff_words(&expected, &c.outputs[0], false);
        assert!(bad.is_empty(), "case {}: words differ at {:x?}", c.index, bad);
    }
}

/// `0x004A71B0`: the point light's per-view update, every returned row, the whole 0x240-byte node compared word for word
/// (the distance and fade arrays, the changed mask, the record). The spec ran at `fpu_cw` 0x007F, the worker thread's,
/// the only thread that runs it; its rows include the zero-span and non-finite ones. Every row of the file returned.
#[test]
fn fn_004a71b0_point_light_view_update() {
    let v = load(include_str!("fn_vectors/004a71b0.vec"), "0x004a71b0");
    let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
    assert_eq!(ok.len(), v.cases.len(), "every row returns");
    assert!(ok.len() > 100);
    for c in ok {
        let view = u16::from_le_bytes([c.inputs[0][0], c.inputs[0][1]]) as usize;
        let this = &c.inputs[4];
        let mut expected = this.clone();
        let mut node = PointLightNode {
            state: state_from(this, 0x10),
            record: std::array::from_fn(|i| f(this, 0x210 + i * 4)),
        };
        assert!(node.update_view(camera(c, view), view));
        state_into(&mut expected, &node.state);
        for (i, w) in node.record.iter().enumerate() {
            put(&mut expected, 0x210 + i * 4, *w);
        }
        let snan = has_snan(this) || (0..3).any(|k| has_snan(&c.inputs[1 + k]));
        let bad = diff_words(&expected, &c.outputs[0], snan);
        assert!(bad.is_empty(), "case {}: words differ at {:x?}", c.index, bad);
    }
}

/// `0x004A7770`: the spot light's per-view update, every returned row, the whole 0x260-byte node compared word for word.
/// The cone angles are bounded to -8..8 in the spec, where msvcr80's cosine and the host's `f64::cos` agree; every row of
/// the file returned.
#[test]
fn fn_004a7770_spot_light_view_update() {
    let v = load(include_str!("fn_vectors/004a7770.vec"), "0x004a7770");
    let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
    assert_eq!(ok.len(), v.cases.len(), "every row returns");
    assert!(ok.len() > 100);
    for c in ok {
        let view = u16::from_le_bytes([c.inputs[0][0], c.inputs[0][1]]) as usize;
        let this = &c.inputs[4];
        let mut expected = this.clone();
        let mut node = SpotLightNode {
            state: state_from(this, 0x10),
            axis: [f(this, 0x60), f(this, 0x64), f(this, 0x68)],
            cone_inner: f(this, 0x20C),
            cone_outer: f(this, 0x210),
            record: std::array::from_fn(|i| f(this, 0x220 + i * 4)),
        };
        assert!(node.update_view(camera(c, view), view));
        state_into(&mut expected, &node.state);
        for (i, w) in node.record.iter().enumerate() {
            put(&mut expected, 0x220 + i * 4, *w);
        }
        let snan = has_snan(this) || (0..3).any(|k| has_snan(&c.inputs[1 + k]));
        let bad = diff_words(&expected, &c.outputs[0], snan);
        assert!(bad.is_empty(), "case {}: words differ at {:x?}", c.index, bad);
    }
}
