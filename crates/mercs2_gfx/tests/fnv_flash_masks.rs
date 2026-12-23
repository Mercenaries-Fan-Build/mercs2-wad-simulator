//! `0x7E0420`, the display list's draw, against the player's draw list: which children are masked, drawn or skipped.

use std::rc::Rc;

use mercs2_formats::fn_vectors::{End, Vectors};
use mercs2_formats::gfx_def::{Character, Control, Fill, Matrix, MovieDef, Place, Record, Shape};
use mercs2_gfx::stage::{Item, Movie, TIMELINE_DEPTH};

const VECTORS: &str = include_str!("fn_vectors/007e0420.vec");
const IMAGE: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

#[derive(Debug, PartialEq)]
enum Event {
    /// A mask raised for the child at a depth; `None` for a mask that draws nothing.
    Mask(Option<u32>),
    Draw(u32),
}

/// The exe's calls of one case, in order: `0x7DC580` (a mask begins) and a child's Display. A stub's record is its
/// number, its return address, then each argument word with the bytes behind it where the spec asked for them; a
/// child's depth is the word at `+0x18`.
fn exe_events(mut calls: &[u8]) -> Vec<Event> {
    let mut take = |n: usize| {
        let (head, tail) = calls.split_at(n);
        calls = tail;
        head
    };
    let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let count = word(take(4));
    assert!(count <= 16, "a case of three children records at most 16 calls, not {count}");
    let mut events = Vec::new();
    for _ in 0..count {
        let stub = word(take(4));
        take(4);
        match stub {
            // begin_mask(child)
            0 => events.push(Event::Mask(Some(word(&take(4 + 0x28)[4 + 0x18..])))),
            // display(self, context)
            1 => {
                events.push(Event::Draw(word(&take(4 + 0x28)[4 + 0x18..])));
                take(4);
            }
            // get_matrix(self), after(renderer)
            2 | 4 => {
                take(4);
            }
            // set_matrix(renderer, matrix)
            3 => {
                take(8);
            }
            other => panic!("no stub {other}"),
        }
    }
    events
}

/// The port's draw list in the same words: a child is named by its depth, which its matrix carries in `tx`.
fn port_events(items: &[Item]) -> (Vec<Event>, usize) {
    let mut events = Vec::new();
    let mut mask: Option<Option<u32>> = None;
    let mut ends = 0;
    for item in items {
        match item {
            Item::MaskBegin => mask = Some(None),
            Item::MaskEnd => events.push(Event::Mask(mask.take().expect("a mask ends after it begins"))),
            Item::MaskPop(_) => ends += 1,
            Item::Draw(draw) => match &mut mask {
                Some(child) => *child = Some(draw.matrix.tx as u32),
                None => events.push(Event::Draw(draw.matrix.tx as u32)),
            },
        }
    }
    (events, ends)
}

/// Three squares at depths 1, 2 and 3; the first masks up to `clip` when it is not 0.
fn movie(clip: u16) -> Movie {
    let square = Shape {
        bounds: [0, 100, 0, 100],
        fills: vec![Fill::Solid([255; 4])],
        lines: Vec::new(),
        records: vec![
            Record::Style { move_to: Some((0, 0)), fill0: None, fill1: Some(1), line: None, styles: None },
            Record::Line { dx: 100, dy: 0 },
            Record::Line { dx: 0, dy: 100 },
            Record::Line { dx: -100, dy: 0 },
            Record::Line { dx: 0, dy: -100 },
        ],
    };
    let mut def = MovieDef::default();
    def.characters.insert(1, Character::Shape(square));
    let place = |depth: u16| {
        Control::Place(Place {
            depth,
            character: Some(1),
            matrix: Some(Matrix { tx: depth as f32, ..Matrix::IDENTITY }),
            clip_depth: (depth == 1 && clip != 0).then_some(clip),
            ..Place::default()
        })
    };
    def.timeline.frames = vec![vec![place(1), place(2), place(3)]];
    Movie::new(Rc::new(def)).expect("the movie loads")
}

#[test]
fn fn_007e0420_which_children_are_masked_drawn_or_skipped() {
    let vectors = Vectors::parse(VECTORS).expect("vectors");
    assert_eq!(vectors.header("function"), Some("0x007e0420"));
    assert_eq!(vectors.header("image_sha256"), Some(IMAGE));
    let args: Vec<&str> = vectors.header("args").expect("args").split(',').collect();
    let at = |name: &str| args.iter().position(|a| a.split(':').next() == Some(name)).expect("an argument of the spec");
    let children = [at("first"), at("second"), at("third")];
    assert!(!vectors.cases.is_empty());
    for case in &vectors.cases {
        assert_eq!(case.end, End::Returned, "case {}: {}", case.index, case.detail);
        // The third capture is every call in order.
        let exe = exe_events(&case.outputs[2]);
        let first = &case.inputs[children[0]];
        let clip = u16::from_le_bytes([first[0x24], first[0x25]]);
        assert!(clip == 0 || clip == 2, "case {}: clip depth {clip}", case.index);
        let mut movie = movie(clip);
        let root = movie.root;
        for (k, &input) in children.iter().enumerate() {
            let child = movie.clip_mut(root).expect("root").children.get_mut(&(k as i32 + 1 - TIMELINE_DEPTH)).expect("placed");
            child.visible = case.inputs[input][0x78] != 0;
        }
        let (port, ends) = port_events(&movie.draw_of(root).expect("draw"));
        assert_eq!(port, exe, "case {}", case.index);
        // Every mask raised is taken down again; the exe counts them down in its context.
        let raised = exe.iter().filter(|e| matches!(e, Event::Mask(_))).count();
        assert_eq!(ends, raised, "case {}: masks taken down", case.index);
    }
}
