//! Table gates of the box, sphere, capsule, convex-translate, convex-transform and transform shapes of
//! [`super::shape`] (and the transform shape of [`super::body`]) against the listing interpreter.
//!
//! Every expected word is what the listing interpreter `x86mini.py` left in memory (or in `eax`) after
//! executing the objdump listing of the function in `mercs2_unpacked.exe` (pc-v10, sha256
//! `8c179a99…bc7ba`; listings `dis_8a8.s` 0x8A8100–0x8AA800, `dis_8cb.s` 0x8CB600–0x8CD700, `d_893280.s`,
//! `objdump -d --x86-asm-syntax=intel`), x87 arithmetic exact-rational and rounded at precision control
//! 53, every `fstp dword` rounded to f32. No expected word comes from a transcription of a function.
//! The generator `gate_tables.py` wrote the inputs, ran the interpreter and wrote the tables, command
//! `python3 -I gate_tables.py` in its folder (`index.txt`); 16,053 rows, and its run compared every row
//! with the transcription `tr.py`, 0 mismatches. The generator, the interpreter, the listings and
//! `compact_tables.py` are in the notes repo's
//! [`havok_contact/n7/gate/shapes/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/tree/main/docs/reverse_engineer/havok_contact/n7/gate/shapes);
//! the spec is
//! [`havok_contact/n5/shapes.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n5/shapes.md).
//!
//! Captured inputs are read from `20261021_chris-jacobs-flying-winch.dmp`: the boxes `0x2947A4B0`,
//! `0x29F974A0`, `0x21C56FC0`, `0x296AE920`; the convex translates `0x1C8DDC70` (root of prop body
//! `0x1D995600`), `0x1CC53A80`, `0x1CD0A370`; the convex transforms `0x1DFA2BE0`, `0x1DFA2C40`; the
//! capsule `0x1CDE9B80`; the hull `0x29C70DA0` (177 vertices) as the child of the synthetic wrappers;
//! and the motion transform of body `0x1D995600` (`+0xE0`). The synthetic objects and the other
//! transforms are the generator's (each file's header).
//!
//! The tables are in `gate_data/n5_shapes/`: `index.txt` as the generator wrote it (each table's
//! function and row count), and each table compacted by the throwaway `compact_tables.py` (run with
//! the generator's 18 tables as its input): every input segment that repeats (a shape's parameters, a
//! 16-word matrix, a child) is replaced by a token `@name`, whose tokens `defs.txt` gives, and the
//! captured hull child by `@hull_29c70da0` (`hull_29c70da0.txt`). Rows, their order and the words after
//! `|` are the generator's; the script re-expanded every row and compared it with the generator's line
//! before writing, and each rewritten file's header names the sha256 of the table it came from.

use super::body::BodyShape;
use super::shape::{set_mul, Aabb, BoxShape, CapsuleShape, Convex, ConvexShape, ConvexTransformShape, ConvexTranslateShape, ConvexVerticesShape, SphereShape, Transform, Vec4};
use super::shape_gate::Gate;
use std::collections::HashMap;

const INDEX: &str = include_str!("gate_data/n5_shapes/index.txt");
/// The named input segments the compacted rows refer to as `@name`.
const NAMED: [(&str, &str); 2] = [("defs.txt", include_str!("gate_data/n5_shapes/defs.txt")), ("hull_29c70da0.txt", include_str!("gate_data/n5_shapes/hull_29c70da0.txt"))];

/// `name tok tok ...` of every non-comment line of the `named` files.
fn named_segments(named: &[(&'static str, &'static str)]) -> HashMap<&'static str, Vec<&'static str>> {
    let mut map = HashMap::new();
    for &(file, text) in named {
        for line in text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
            let mut t = line.split_whitespace();
            let name = t.next().unwrap_or_else(|| panic!("{file}: empty line {line:?}"));
            let tokens: Vec<&str> = t.collect();
            if tokens.is_empty() {
                panic!("{file}: {name} names no tokens");
            }
            if map.insert(name, tokens).is_some() {
                panic!("{file}: {name} defined twice");
            }
        }
    }
    map
}

/// The rows the `index.txt` text `index` gives `file`.
pub(super) fn index_rows(index: &str, file: &str) -> usize {
    for line in index.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
        let cols: Vec<&str> = line.split(" | ").collect();
        if cols.len() != 4 {
            panic!("index.txt: line {line:?} is not `file | function | rows | command`");
        }
        if cols[0] == file {
            return cols[2].parse().unwrap_or_else(|e| panic!("index.txt: rows of {file} {:?}: {e}", cols[2]));
        }
    }
    panic!("index.txt has no row for {file}");
}

/// The input words of one row, read in the order of the file's header.
pub(super) struct Cursor<'a> {
    file: &'static str,
    line: usize,
    tokens: Vec<&'a str>,
    at: usize,
}

impl<'a> Cursor<'a> {
    fn next(&mut self) -> &'a str {
        let t = *self.tokens.get(self.at).unwrap_or_else(|| panic!("{} line {}: the inputs end at token {}", self.file, self.line, self.at));
        self.at += 1;
        t
    }

    pub(super) fn word(&mut self) -> u32 {
        let t = self.next();
        if t.len() != 8 {
            panic!("{} line {}: token {t:?} is not an 8-digit hex word", self.file, self.line);
        }
        u32::from_str_radix(t, 16).unwrap_or_else(|e| panic!("{} line {}: token {t:?}: {e}", self.file, self.line))
    }

    pub(super) fn f(&mut self) -> f32 {
        f32::from_bits(self.word())
    }

    pub(super) fn v4(&mut self) -> Vec4 {
        [self.f(), self.f(), self.f(), self.f()]
    }

    pub(super) fn transform(&mut self) -> Transform {
        let mut t = [0.0f32; 16];
        for x in &mut t {
            *x = self.f();
        }
        t
    }

    /// `n id0..id(n-1)`: the logical u16 ids, one per word.
    fn ids(&mut self) -> Vec<u16> {
        let n = self.word();
        (0..n)
            .map(|_| {
                let w = self.word();
                u16::try_from(w).unwrap_or_else(|_| panic!("{} line {}: id word {w:08X} is not a u16", self.file, self.line))
            })
            .collect()
    }

    /// `BOX r he(4)` or `HULL r nblocks nverts <12 words per block> he(4) center(4)`.
    fn child(&mut self) -> Convex {
        match self.next() {
            "BOX" => Convex::Box(BoxShape { radius: self.f(), half_extents: self.v4() }),
            "HULL" => {
                let radius = self.f();
                let blocks = self.word();
                let num_vertices = self.word() as i32;
                let rotated_vertices = (0..blocks).map(|_| [self.v4(), self.v4(), self.v4()]).collect();
                Convex::Vertices(ConvexVerticesShape { radius, rotated_vertices, num_vertices, aabb_half_extents: self.v4(), aabb_center: self.v4(), plane_equations: Vec::new() })
            }
            other => panic!("{} line {}: child kind {other:?}", self.file, self.line),
        }
    }

    fn done(&self) {
        if self.at != self.tokens.len() {
            panic!("{} line {}: {} input tokens left unread", self.file, self.line, self.tokens.len() - self.at);
        }
    }
}

/// Runs `f` on every row of `text` (file `file`): `f` reads the inputs, `@name` tokens expanded, from
/// the cursor and answers the port's output words, which must equal the row's interpreter words bit for
/// bit. Every line that is not a `#` comment must parse, and the row count must be `index.txt`'s.
fn gate(file: &'static str, text: &str, f: impl FnMut(&mut Cursor) -> Vec<u32>) {
    gate_with(INDEX, &NAMED, file, text, f);
}

/// [`gate`] for a table of another folder: its `index.txt` text and its named-segment files.
pub(super) fn gate_with(index: &str, named: &[(&'static str, &'static str)], file: &'static str, text: &str, mut f: impl FnMut(&mut Cursor) -> Vec<u32>) {
    let named = named_segments(named);
    let mut g = Gate::new(file);
    let mut rows = 0;
    for (k, line) in text.lines().enumerate() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let (left, right) = line.split_once(" | ").unwrap_or_else(|| panic!("{file} line {}: no ` | `", k + 1));
        let interpreter: Vec<u32> = right.split_whitespace().map(|t| u32::from_str_radix(t, 16).unwrap_or_else(|e| panic!("{file} line {}: output {t:?}: {e}", k + 1))).collect();
        let mut tokens = Vec::new();
        for t in left.split_whitespace() {
            match t.strip_prefix('@') {
                Some(name) => tokens.extend(named.get(name).unwrap_or_else(|| panic!("{file} line {}: @{name} is in none of the named-segment files", k + 1)).iter().copied()),
                None => tokens.push(t),
            }
        }
        let mut c = Cursor { file, line: k + 1, tokens, at: 0 };
        let rust = f(&mut c);
        c.done();
        g.row(k + 1, left, &rust, &interpreter);
        rows += 1;
    }
    assert_eq!(rows, index_rows(index, file), "{file}: rows against index.txt");
    g.finish();
}

fn bits(v: Vec4) -> [u32; 4] {
    v.map(f32::to_bits)
}

fn aabb_bits(a: Aabb) -> Vec<u32> {
    bits(a.min).into_iter().chain(bits(a.max)).collect()
}

fn convert_bits(s: &dyn ConvexShape, ids: &[u16]) -> Vec<u32> {
    let mut out = vec![[0.0f32; 4]; ids.len()];
    s.convert_vertex_ids(ids, &mut out);
    out.into_iter().flat_map(bits).collect()
}

fn capsule(c: &mut Cursor) -> CapsuleShape {
    CapsuleShape { radius: c.f(), vertex_a: c.v4(), vertex_b: c.v4() }
}

/// A translate wrapper with the table's translation as the object stores it.
fn translate(t: Vec4, child: Convex) -> Convex {
    Convex::Translate(Box::new(ConvexTranslateShape { radius: child.radius(), child, translation: t }))
}

fn ctransform(l: Transform, child: Convex) -> Convex {
    Convex::Transform(Box::new(ConvexTransformShape::new(child, l)))
}

/// `0x8A8200` (`box_support.txt`).
#[test]
fn box_support() {
    gate("box_support.txt", include_str!("gate_data/n5_shapes/box_support.txt"), |c| {
        let s = Convex::Box(BoxShape { radius: 0.0, half_extents: c.v4() });
        bits(s.support(&c.v4())).to_vec()
    });
}

/// `0x8A8300` (`box_convert.txt`).
#[test]
fn box_convert() {
    gate("box_convert.txt", include_str!("gate_data/n5_shapes/box_convert.txt"), |c| {
        let s = Convex::Box(BoxShape { radius: 0.0, half_extents: c.v4() });
        convert_bits(&s, &c.ids())
    });
}

/// `0x8A81D0` → `0x8A8BC0` (`box_getaabb.txt`).
#[test]
fn box_get_aabb() {
    gate("box_getaabb.txt", include_str!("gate_data/n5_shapes/box_getaabb.txt"), |c| {
        let s = Convex::Box(BoxShape { radius: c.f(), half_extents: c.v4() });
        aabb_bits(s.get_aabb(&c.transform(), c.f()))
    });
}

/// `0x8A9190` (`sphere_support.txt`).
#[test]
fn sphere_support() {
    gate("sphere_support.txt", include_str!("gate_data/n5_shapes/sphere_support.txt"), |c| bits(Convex::Sphere(SphereShape { radius: 0.0 }).support(&c.v4())).to_vec());
}

/// `0x8A91B0` (`sphere_convert.txt`).
#[test]
fn sphere_convert() {
    gate("sphere_convert.txt", include_str!("gate_data/n5_shapes/sphere_convert.txt"), |c| convert_bits(&Convex::Sphere(SphereShape { radius: 0.0 }), &c.ids()));
}

/// `0x8A9220` (`sphere_getaabb.txt`).
#[test]
fn sphere_get_aabb() {
    gate("sphere_getaabb.txt", include_str!("gate_data/n5_shapes/sphere_getaabb.txt"), |c| {
        let s = Convex::Sphere(SphereShape { radius: c.f() });
        aabb_bits(s.get_aabb(&c.transform(), c.f()))
    });
}

/// `0x8A9680` (`capsule_support.txt`).
#[test]
fn capsule_support() {
    gate("capsule_support.txt", include_str!("gate_data/n5_shapes/capsule_support.txt"), |c| {
        let s = Convex::Capsule(capsule(c));
        bits(s.support(&c.v4())).to_vec()
    });
}

/// `0x8A9740` (`capsule_convert.txt`).
#[test]
fn capsule_convert() {
    gate("capsule_convert.txt", include_str!("gate_data/n5_shapes/capsule_convert.txt"), |c| {
        let s = Convex::Capsule(capsule(c));
        convert_bits(&s, &c.ids())
    });
}

/// `0x8A9D70` (`capsule_getaabb.txt`).
#[test]
fn capsule_get_aabb() {
    gate("capsule_getaabb.txt", include_str!("gate_data/n5_shapes/capsule_getaabb.txt"), |c| {
        let s = Convex::Capsule(capsule(c));
        aabb_bits(s.get_aabb(&c.transform(), c.f()))
    });
}

/// `0x8CB820` (`translate_support.txt`).
#[test]
fn translate_support() {
    gate("translate_support.txt", include_str!("gate_data/n5_shapes/translate_support.txt"), |c| {
        let (t, dir) = (c.v4(), c.v4());
        bits(translate(t, c.child()).support(&dir)).to_vec()
    });
}

/// `0x8CB860` (`translate_convert.txt`).
#[test]
fn translate_convert() {
    gate("translate_convert.txt", include_str!("gate_data/n5_shapes/translate_convert.txt"), |c| {
        let (t, ids) = (c.v4(), c.ids());
        convert_bits(&translate(t, c.child()), &ids)
    });
}

/// `0x8CBB60` (`translate_getaabb.txt`).
#[test]
fn translate_get_aabb() {
    gate("translate_getaabb.txt", include_str!("gate_data/n5_shapes/translate_getaabb.txt"), |c| {
        let (t, body, tol) = (c.v4(), c.transform(), c.f());
        aabb_bits(translate(t, c.child()).get_aabb(&body, tol))
    });
}

/// `0x8CCA20` (`ctransform_support.txt`).
#[test]
fn convex_transform_support() {
    gate("ctransform_support.txt", include_str!("gate_data/n5_shapes/ctransform_support.txt"), |c| {
        let (l, dir) = (c.transform(), c.v4());
        bits(ctransform(l, c.child()).support(&dir)).to_vec()
    });
}

/// `0x8CCB50` (`ctransform_convert.txt`).
#[test]
fn convex_transform_convert() {
    gate("ctransform_convert.txt", include_str!("gate_data/n5_shapes/ctransform_convert.txt"), |c| {
        let (l, ids) = (c.transform(), c.ids());
        convert_bits(&ctransform(l, c.child()), &ids)
    });
}

/// `0x8CC4E0` (`ctransform_getaabb.txt`).
#[test]
fn convex_transform_get_aabb() {
    gate("ctransform_getaabb.txt", include_str!("gate_data/n5_shapes/ctransform_getaabb.txt"), |c| {
        let (l, body, tol) = (c.transform(), c.transform(), c.f());
        aabb_bits(ctransform(l, c.child()).get_aabb(&body, tol))
    });
}

/// `0x8CD0D0` (`transform_getaabb.txt`): [`BodyShape::Transform`] around the captured hull.
#[test]
fn transform_get_aabb() {
    gate("transform_getaabb.txt", include_str!("gate_data/n5_shapes/transform_getaabb.txt"), |c| {
        let (body, m, tol) = (c.transform(), c.transform(), c.f());
        let s = BodyShape::Transform { child: Box::new(BodyShape::Convex(c.child())), transform: m };
        aabb_bits(s.get_aabb(&body, tol).unwrap_or_else(|e| panic!("{e}")))
    });
}

/// `FUN_00893280` (`setmul.txt`).
#[test]
fn set_mul_table() {
    gate("setmul.txt", include_str!("gate_data/n5_shapes/setmul.txt"), |c| set_mul(&c.transform(), &c.transform()).map(f32::to_bits).to_vec());
}

/// Vtable `+0x24` of each shape (`nsupport.txt`).
#[test]
fn num_support_vertices() {
    gate("nsupport.txt", include_str!("gate_data/n5_shapes/nsupport.txt"), |c| {
        let s = match c.next() {
            "BOX" => Convex::Box(BoxShape { radius: c.f(), half_extents: c.v4() }),
            "SPHERE" => Convex::Sphere(SphereShape { radius: c.f() }),
            "CAPSULE" => Convex::Capsule(capsule(c)),
            "TRANSLATE" => {
                let t = c.v4();
                translate(t, c.child())
            }
            "CTRANSFORM" => {
                let l = c.transform();
                ctransform(l, c.child())
            }
            other => panic!("nsupport.txt line {}: kind {other:?}", c.line),
        };
        vec![s.num_support_vertices() as u32]
    });
}
