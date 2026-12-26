//! `0x005CF6C0` (`FUN_005cf6c0`, 198 bytes), "is an object inside a region" (`Object.InsideBoundary` `0x005CF790`,
//! `Object.OutsideBoundary` `0x005CF880`), against the exe's own bytes: `mercs2_probe fn-vectors` ran the function for each
//! spec `tests/fn_vectors/005cf6c0_<scenario>.yaml`, with the pool lookup `0x5857E0`, the class lookup `0x45F050`, the kind
//! test `0x441810` and the polygon test `0x45EBB0` recorded stubs. Each row is compared with
//! `mercs2_script::boundary::region_holds`: the answer (`al`) and the questions asked of the pools, in order.
//!
//! The polygon and kind tests are stubs in the exe's run; the port's own (`lineregion_contains`) answer in the test from a
//! shape of the stubbed kind, round the object's place or away from it as the stub's answer says.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

use std::cell::RefCell;

use mercs2_formats::fn_vectors::{Case, End, Vectors};
use mercs2_formats::lineregion::LineShape;
use mercs2_script::boundary::{region_holds, BoundaryWorld, RosterSlot};

/// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

fn word_at(block: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
}

fn place_at(block: &[u8]) -> [f32; 3] {
    [0, 4, 8].map(|off| f32::from_bits(word_at(block, off)))
}

/// What the stubs of one scenario answer: which pool has the row, the record the class lookup finds (its shape's kind, `2`
/// accepted by `0x441810`) and the polygon test's answer.
#[derive(Clone, Copy)]
struct Scenario {
    sphere: bool,
    circle: bool,
    line: bool,
    kind: Option<u16>,
    inside: bool,
}

/// The port's world over one row's inputs, recording the questions as `(pool 0 sphere, 1 circle, 2 line | 3 class lookup, key or word)`.
struct World {
    scenario: Scenario,
    /// The word the pool row holds (a radius's bits, or an asset's name hash).
    word: u32,
    object: [f32; 3],
    asked: RefCell<Vec<(u8, u32)>>,
}

impl BoundaryWorld for World {
    fn transform(&self, _guid: u64) -> Option<[f32; 3]> {
        None
    }
    fn roster_slot(&self, _slot: u32) -> Option<RosterSlot> {
        None
    }
    fn region_shape(&self, _region: u64) -> Option<LineShape> {
        None
    }
    fn sphere_radius(&self, region: u64) -> Option<f32> {
        self.asked.borrow_mut().push((0, region as u32));
        self.scenario.sphere.then(|| f32::from_bits(self.word))
    }
    fn circle_radius(&self, region: u64) -> Option<f32> {
        self.asked.borrow_mut().push((1, region as u32));
        self.scenario.circle.then(|| f32::from_bits(self.word))
    }
    fn line_region_row(&self, region: u64) -> Option<u32> {
        self.asked.borrow_mut().push((2, region as u32));
        self.scenario.line.then_some(self.word)
    }
    fn line_region_asset(&self, word: u32) -> Option<LineShape> {
        self.asked.borrow_mut().push((3, word));
        let kind = self.scenario.kind?;
        let x = if self.scenario.inside { self.object[0] } else { self.object[0] + 1000.0 };
        let z = self.object[2];
        let square = [[x - 1.0, z - 1.0], [x + 1.0, z - 1.0], [x + 1.0, z + 1.0], [x - 1.0, z + 1.0]];
        Some(LineShape::place(kind, &square, 0.0, 0.0))
    }
}

/// The exe's questions in a row's recorded calls, in the port's terms; the kind and polygon calls are counted, and the
/// polygon call's point must be the object's place.
fn exe_calls(calls: &[u8], object: &[u8], case: &Case) -> (Vec<(u8, u32)>, usize, usize) {
    let count = word_at(calls, 0) as usize;
    let (mut at, mut asked, mut kinds, mut polys) = (4, Vec::new(), 0, 0);
    for _ in 0..count {
        match word_at(calls, at) {
            0 => {
                let pool = match word_at(calls, at + 8) {
                    0x017b_da38 => 0,
                    0x017b_dc18 => 1,
                    0x017b_dc68 => 2,
                    other => panic!("an unknown pool {other:#x}, case {}", case.index),
                };
                asked.push((pool, word_at(calls, at + 12)));
                at += 16;
            }
            1 => {
                assert_eq!(word_at(calls, at + 16), 0x6310_807f, "the class tag of the lookup, case {}", case.index);
                asked.push((3, word_at(calls, at + 12)));
                at += 20;
            }
            2 => {
                kinds += 1;
                at += 12;
            }
            _ => {
                assert_eq!(&calls[at + 16..at + 28], object, "the polygon test's point, case {}", case.index);
                polys += 1;
                at += 28;
            }
        }
    }
    assert_eq!(at, calls.len(), "the recorded calls' layout, case {}", case.index);
    (asked, kinds, polys)
}

/// Every row of one scenario's vectors against `region_holds`. Returns how many rows answered inside and outside.
fn run(text: &str, scenario: Scenario) -> (usize, usize) {
    let v = Vectors::parse(text).expect("vectors file parses");
    assert_eq!(v.header("function"), Some("0x005cf6c0"), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    assert!(!v.cases.is_empty(), "the vectors file has cases");
    let (mut yes, mut no) = (0, 0);
    for c in &v.cases {
        assert_eq!(c.end, End::Returned, "case {}", c.index);
        // inputs: key, region, object, word; outputs: eax, calls.
        let key = word_at(&c.inputs[0], 0);
        let object = place_at(&c.inputs[2]);
        let w = World { scenario, word: word_at(&c.inputs[3], 0), object, asked: RefCell::new(Vec::new()) };
        let port = region_holds(&w, u64::from(key), place_at(&c.inputs[1]), object);
        let al = word_at(&c.outputs[0], 0) as u8;
        assert_eq!(u8::from(port), al, "the answer, case {}", c.index);
        let (asked, kinds, polys) = exe_calls(&c.outputs[1], &c.inputs[2], c);
        assert_eq!(*w.asked.borrow(), asked, "the pools asked, in order, case {}", c.index);
        assert_eq!(kinds, usize::from(scenario.kind.is_some()), "the kind test's calls, case {}", c.index);
        assert_eq!(polys, usize::from(scenario.kind == Some(2)), "the polygon test's calls, case {}", c.index);
        if port {
            yes += 1;
        } else {
            no += 1;
        }
    }
    (yes, no)
}

const NONE: Scenario = Scenario { sphere: false, circle: false, line: false, kind: None, inside: false };

#[test]
fn fn_005cf6c0_sphere_row() {
    let (yes, no) = run(include_str!("fn_vectors/005cf6c0_sphere.vec"), Scenario { sphere: true, ..NONE });
    assert!(yes > 0 && no > 0, "both answers are covered: {yes} inside, {no} outside");
}

#[test]
fn fn_005cf6c0_circle_row() {
    let (yes, no) = run(include_str!("fn_vectors/005cf6c0_circle.vec"), Scenario { circle: true, ..NONE });
    assert!(yes > 0 && no > 0, "both answers are covered: {yes} inside, {no} outside");
}

#[test]
fn fn_005cf6c0_no_row() {
    assert_eq!(run(include_str!("fn_vectors/005cf6c0_none.vec"), NONE).0, 0);
}

#[test]
fn fn_005cf6c0_line_row_without_asset() {
    assert_eq!(run(include_str!("fn_vectors/005cf6c0_noasset.vec"), Scenario { line: true, ..NONE }).0, 0);
}

#[test]
fn fn_005cf6c0_line_row_of_a_refused_kind() {
    assert_eq!(run(include_str!("fn_vectors/005cf6c0_kind.vec"), Scenario { line: true, kind: Some(3), ..NONE }).0, 0);
}

#[test]
fn fn_005cf6c0_line_row_polygon_inside() {
    let (yes, no) = run(include_str!("fn_vectors/005cf6c0_inside.vec"), Scenario { line: true, kind: Some(2), inside: true, ..NONE });
    assert!(yes > 0 && no == 0, "the polygon answers inside on every row: {yes} inside, {no} outside");
}

#[test]
fn fn_005cf6c0_line_row_polygon_outside() {
    assert_eq!(run(include_str!("fn_vectors/005cf6c0_outside.vec"), Scenario { line: true, kind: Some(2), ..NONE }).0, 0);
}
