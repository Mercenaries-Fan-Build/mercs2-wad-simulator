//! `gfx-display-compare`: the exe's `GFxMovieRoot::Display` (`0x007CAD70`) against the port's draw list, for one movie
//! in the state a memory capture holds.
//!
//! Usage:
//!   mercs2_probe gfx-display-compare <exe.vec> <capture.dmp> <movie.gfx> <0xMovieRoot>
//!   mercs2_probe gfx-display-compare --write-corrupted <dir> <exe.vec>
//!
//! `<exe.vec>` is what `fn-vectors` wrote for `0x007CAD70` with the renderer's methods (vtable `0x00BAD188`) as
//! recording stubs named `rXX` (`XX` the vtable offset), `r14` recording 28 bytes behind its viewport, `r1c` 24 behind
//! its matrix and `r24` 32 behind its colour transform, and `slot6d5640` standing for a shape instance's blend mode.
//!
//! Two comparisons are made. First every recorded call, in order and argument by argument, against the calls the exe's
//! display walk makes for the objects and mesh sets the capture holds ([`Walk`]): both sides are the dump, so this says
//! that the recording is whole, not anything about the port. A call that is added, missing, moved or changed there ends
//! the run with exit 1. Then the port's draw list against those calls.
//!
//! The port's side is the player (`mercs2_gfx`) loaded with `<movie.gfx>`, then given what the capture's live objects
//! hold: each object's matrix, colour transform, visibility and blend mode, each clip a script made, and each drawing
//! API path. So each compared item carries where the port's value came from ([`Source`]), and only what the player
//! computed from the movie file is counted as evidence about the port.
//!
//! `--write-corrupted` writes copies of `<exe.vec>`, each with one edit to the recorded calls, to show what the
//! comparison notices.
//!
//! Exit: 0 the recording is the reference's and every compared item agrees, 1 it is not or one differs, 2 the
//! comparison could not be made.

use crate::dump::{Capture, Mem};
use mercs2_engine::gfx::avm::Player;
use mercs2_engine::gfx::stage::{Child, ClipId, Draw, Drawing, Item, Movie, Node};
use mercs2_engine::gfx::tess::{Paint, Part};
use mercs2_formats::fn_vectors::{encode_hex, End, Vectors};
use mercs2_formats::gfx_def::{Character, Cxform, Fill, Line, Matrix, MovieDef, Record};
use std::path::Path;
use std::rc::Rc;

const DISPLAY: &str = "0x007cad70";
/// GFxMovieRoot, GFxSprite, the generic character a shape is instanced as, and PgScaleform.
const VT_ROOT: u32 = 0x00BD_F1C8;
const VT_SPRITE: u32 = 0x00BD_B410;
const VT_SHAPE: u32 = 0x00BD_9FD8;
const VT_RENDERER: u32 = 0x00BA_D188;
/// What the exe adds to a script depth (`+0x18`); the port's depths are the script's own.
const DEPTH_BIAS: i32 = 16384;
/// The port's flattening tolerance, twips (`mercs2_gfx/src/tess.rs:19`).
const PORT_TOLERANCE: f32 = 1.0;
/// Bounds on what a capture or a vectors file may make this tool walk or size.
const MAX_CHILDREN: u32 = 1024;
const MAX_NEST: usize = 16;
const MAX_EDGES: u32 = 4096;
const MAX_VERTICES: u32 = 0xFFFF;
const MAX_INDICES: u32 = 0x3_0000;
const MAX_STYLES: u32 = 4096;
const MAX_CALLS: usize = 4096;

pub fn run(args: &[String]) -> i32 {
    let outcome = match args {
        [flag, dir, vec] if flag == "--write-corrupted" => write_corrupted(Path::new(vec), Path::new(dir)).map(|()| 0),
        [vec, dmp, movie, root] => u32::from_str_radix(root.trim_start_matches("0x"), 16)
            .map_err(|e| format!("movie root {root:?}: {e}"))
            .and_then(|root| compare(Path::new(vec), Path::new(dmp), Path::new(movie), root))
            .map(|report| report.print()),
        _ => Err("usage: mercs2_probe gfx-display-compare <exe.vec> <capture.dmp> <movie.gfx> <0xMovieRoot> | \
                  --write-corrupted <dir> <exe.vec>"
            .to_string()),
    };
    outcome.unwrap_or_else(|e| {
        eprintln!("gfx-display-compare: could not compare: {e}");
        2
    })
}

// ---------------------------------------------------------------- the report

/// Where the port's side of a compared item came from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    /// (a) The port's player computed it from the movie file.
    Player,
    /// (b) The port composed it from values written in from the dump.
    Composed,
    /// (c) The dump on both sides, or what the tool itself built from the dump.
    Dump,
    /// (d) Identity, a default or a one-element list on both sides: it could not have differed here.
    Identity,
}

impl Source {
    const ALL: [(Source, &'static str); 4] = [
        (Source::Player, "(a) computed by the port from the movie file"),
        (Source::Composed, "(b) composed by the port from values written from the dump"),
        (Source::Dump, "(c) dump on both sides or built by the tool"),
        (Source::Identity, "(d) identity or default on both sides"),
    ];

    fn letter(self) -> char {
        match self {
            Source::Player => 'a',
            Source::Composed => 'b',
            Source::Dump => 'c',
            Source::Identity => 'd',
        }
    }
}

#[derive(Default)]
struct Report {
    items: Vec<(Source, bool, String)>,
    calls: Vec<String>,
    unmatched: Vec<String>,
    skipped: Vec<String>,
    info: Vec<String>,
}

impl Report {
    fn check(&mut self, source: Source, same: bool, name: String, detail: String) {
        self.items.push((source, same, if same { name } else { format!("{name}: {detail}") }));
    }

    fn print(&self) -> i32 {
        for line in &self.info {
            println!("info      {line}");
        }
        for line in &self.calls {
            println!("calls     {line}");
        }
        for line in &self.unmatched {
            println!("UNMATCHED {line}");
        }
        for (source, same, line) in &self.items {
            println!("{} ({}) {line}", if *same { "equal    " } else { "DIFFERENT" }, source.letter());
        }
        for line in &self.skipped {
            println!("SKIPPED   {line}");
        }
        println!("[gfx-display-compare] unmatched calls {}", self.unmatched.len());
        for (source, what) in Source::ALL {
            let of = |same| self.items.iter().filter(|i| i.0 == source && i.1 == same).count();
            println!("[gfx-display-compare] {what}: equal {} different {}", of(true), of(false));
        }
        let evidence = |same| self.items.iter().filter(|i| i.0 == Source::Player && i.1 == same).count();
        println!(
            "[gfx-display-compare] EVIDENCE ABOUT THE PORT, (a) only: equal {} different {}; skipped and named {}",
            evidence(true),
            evidence(false),
            self.skipped.len()
        );
        i32::from(!self.unmatched.is_empty() || self.items.iter().any(|i| !i.1))
    }
}

// ---------------------------------------------------------------- the capture's live objects

struct Obj {
    va: u32,
    sprite: bool,
    character: u32,
    depth: i32,
    clip_depth: u16,
    cxform: [f32; 8],
    matrix: [f32; 6],
    visible: bool,
    blend: u32,
    drawing: u32,
    children: Vec<Obj>,
}

fn f32_at(mem: &Mem, va: u32) -> Result<f32, String> {
    Ok(f32::from_bits(mem.u32(va)?))
}

fn floats<const N: usize>(mem: &Mem, va: u32) -> Result<[f32; N], String> {
    let mut out = [0.0; N];
    for (i, v) in out.iter_mut().enumerate() {
        *v = f32_at(mem, va + 4 * i as u32)?;
    }
    Ok(out)
}

/// `count` read from the capture, refused past `limit`.
fn bounded(mem: &Mem, va: u32, limit: u32) -> Result<u32, String> {
    let count = mem.u32(va)?;
    if count > limit {
        return Err(format!("the count {count} at 0x{va:08X} is past {limit}"));
    }
    Ok(count)
}

fn object(mem: &Mem, va: u32, parent: u32, nest: usize) -> Result<Obj, String> {
    if nest > MAX_NEST {
        return Err(format!("display lists nest past {MAX_NEST} at 0x{va:08X}"));
    }
    let sprite = match mem.u32(va)? {
        VT_SPRITE => true,
        VT_SHAPE => false,
        other => return Err(format!("object 0x{va:08X} has vtable 0x{other:08X}: neither a sprite nor a shape, not read")),
    };
    let up = mem.u32(va + 0x28)?;
    if up != parent {
        return Err(format!("object 0x{va:08X} names parent 0x{up:08X}, listed under 0x{parent:08X}"));
    }
    let mut out = Obj {
        va,
        sprite,
        character: mem.u32(va + 0x14)?,
        depth: mem.u32(va + 0x18)? as i32,
        clip_depth: mem.u16(va + 0x24)?,
        cxform: floats(mem, va + 0x2C)?,
        matrix: floats(mem, va + 0x4C)?,
        // A shape instance is always visible (`0x772570`) and has blend mode 0 (`0x6D5640`); a sprite keeps both.
        visible: true,
        blend: 0,
        drawing: 0,
        children: Vec::new(),
    };
    if sprite {
        out.blend = mem.u32(va + 0x74)?;
        out.visible = mem.u8(va + 0x78)? != 0;
        out.drawing = mem.u32(va + 0x18C)?;
        let mask = mem.u32(va + 0x190)?;
        if mask != 0 {
            return Err(format!("sprite 0x{va:08X} has a setMask clip 0x{mask:08X}, which this tool does not read"));
        }
        let data = mem.u32(va + 0xA0)?;
        for i in 0..bounded(mem, va + 0xA4, MAX_CHILDREN)? {
            out.children.push(object(mem, mem.u32(data + 8 * i + 4)?, va, nest + 1)?);
        }
    }
    Ok(out)
}

/// The exe's 2x3 layout `[a c tx; b d ty]` as the port's matrix.
fn matrix_of(m: [f32; 6]) -> Matrix {
    Matrix { a: m[0], c: m[1], tx: m[2], b: m[3], d: m[4], ty: m[5] }
}

fn matrix_bits(m: &Matrix) -> [u32; 6] {
    [m.a, m.c, m.tx, m.b, m.d, m.ty].map(f32::to_bits)
}

/// The exe's colour transform `[mul, add]` per channel, add in 0..255, as the port's, add in 0..1.
fn cxform_of(c: [f32; 8]) -> Cxform {
    Cxform { mul: [c[0], c[2], c[4], c[6]], add: [c[1], c[3], c[5], c[7]].map(|a| a / 255.0) }
}

/// The port's colour transform in the exe's words.
fn cxform_bits(c: &Cxform) -> [u32; 8] {
    let mut out = [0; 8];
    for k in 0..4 {
        out[2 * k] = c.mul[k].to_bits();
        out[2 * k + 1] = (c.add[k] * 255.0).to_bits();
    }
    out
}

fn floats_of<const N: usize>(words: [u32; N]) -> [f32; N] {
    words.map(f32::from_bits)
}

// ---------------------------------------------------------------- the drawing API's path

struct DrawnPath {
    fill: [u8; 4],
    line: [u8; 4],
    width: u16,
    points: Vec<(i32, i32)>,
}

fn rgba(word: u32) -> [u8; 4] {
    let [b, g, r, a] = word.to_le_bytes();
    [r, g, b, a]
}

/// The one filled, stroked, straight-edged path of the drawing context at `ctx`: the shape at `ctx+0x10` (fill styles
/// `+0x10`, line styles `+0x1C`, bounds `+0x48`) and the open path's edges at `ctx+0x30` (20 bytes: control and anchor
/// steps) from the point at `ctx+0x28`. Anything else is refused, and the path's bounds must be the shape's.
fn drawing_path(mem: &Mem, ctx: u32) -> Result<DrawnPath, String> {
    let shape = mem.u32(ctx + 0x10)?;
    let (fills, fill_count) = (mem.u32(shape + 0x10)?, mem.u32(shape + 0x14)?);
    let (lines, line_count) = (mem.u32(shape + 0x1C)?, mem.u32(shape + 0x20)?);
    if fill_count != 1 || line_count != 1 {
        return Err(format!("drawing 0x{ctx:08X} has {fill_count} fill and {line_count} line styles: only one of each is read"));
    }
    if mem.u8(fills + 4)? != 0 {
        return Err(format!("drawing 0x{ctx:08X}: a fill that is not solid"));
    }
    let start = (mem.u32(ctx + 0x28)? as i32, mem.u32(ctx + 0x2C)? as i32);
    let edges = mem.u32(ctx + 0x30)?;
    let mut at = start;
    let mut points = vec![start];
    for i in 0..bounded(mem, ctx + 0x34, MAX_EDGES)? {
        let e = edges + 20 * i;
        let [cx, cy, ax, ay] = [0, 4, 8, 12].map(|o| mem.u32(e + o).map(|w| w as i32));
        let (cx, cy, ax, ay) = (cx?, cy?, ax?, ay?);
        if (cx, cy) != (ax, ay) {
            return Err(format!("drawing 0x{ctx:08X}: edge {i} is a curve, which this tool does not read"));
        }
        at = (at.0.wrapping_add(ax), at.1.wrapping_add(ay));
        points.push(at);
    }
    if at != start {
        return Err(format!("drawing 0x{ctx:08X}: the path ends at {at:?}, not at its start {start:?}"));
    }
    let bounds: [f32; 4] = floats(mem, shape + 0x48)?;
    let of = |pick: fn(&(i32, i32)) -> i32| points.iter().map(pick);
    let got = [of(|p| p.0).min(), of(|p| p.1).min(), of(|p| p.0).max(), of(|p| p.1).max()].map(|v| v.unwrap_or(0) as f32);
    if got != bounds {
        return Err(format!("drawing 0x{ctx:08X}: the path read spans {got:?}, its shape {bounds:?}"));
    }
    Ok(DrawnPath { fill: rgba(mem.u32(fills + 8)?), line: rgba(mem.u32(lines + 8)?), width: mem.u16(lines + 4)?, points })
}

fn draw_path(path: &DrawnPath) -> Drawing {
    let mut d = Drawing::default();
    d.line_style(Some(Line { width: path.width, color: path.line, start_cap: 0, end_cap: 0, join: 0, miter: 3.0, fill: None, no_close: false }));
    d.move_to(path.points[0]);
    d.begin_fill(Fill::Solid(path.fill));
    for &p in &path.points[1..] {
        d.line_to(p);
    }
    d.end_fill();
    d
}

// ---------------------------------------------------------------- putting the port into the capture's state

#[derive(Default)]
struct Put {
    objects: u32,
    already: u32,
    written: Vec<String>,
    /// The matrices that were written over another value, or into a clip the tool made.
    matrices: Vec<[u32; 6]>,
    made: u32,
    drawings: u32,
    hidden: Vec<Vec<i32>>,
    /// Each thing that draws, by the depths down to it: the clip and depth of a shape, or a clip's drawing.
    leaves: Vec<(Vec<i32>, Leaf)>,
}

#[derive(Clone, Copy)]
enum Leaf {
    Shape { clip: ClipId, depth: i32, character: u16 },
    Drawing { clip: ClipId },
}

fn child_of(movie: &mut Movie, clip: ClipId, depth: i32) -> Result<&mut Child, String> {
    movie.clip_mut(clip)?.children.get_mut(&depth).ok_or_else(|| format!("clip {clip} has no child at depth {depth}"))
}

/// Write `want`'s children and drawing into the port's `clip`, which must be the same clip.
fn put(mem: &Mem, movie: &mut Movie, def: &MovieDef, clip: ClipId, want: &Obj, path: &[i32], out: &mut Put) -> Result<(), String> {
    if want.drawing != 0 {
        let read = drawing_path(mem, want.drawing)?;
        movie.clip_mut(clip)?.drawing = Some(draw_path(&read));
        out.drawings += 1;
        if want.visible {
            out.leaves.push((path.to_vec(), Leaf::Drawing { clip }));
        }
    }
    let mut listed = Vec::new();
    for obj in &want.children {
        let depth = obj.depth - DEPTH_BIAS;
        listed.push(depth);
        out.objects += 1;
        let made = !movie.clip(clip)?.children.contains_key(&depth);
        if made {
            // `createEmptyMovieClip` numbers its characters from 0x10000 up.
            if !obj.sprite || obj.character < 0x1_0000 {
                return Err(format!("object 0x{:08X} (character {}) is not in the port's clip at depth {depth}", obj.va, obj.character));
            }
            movie.empty_child(clip, "", depth)?;
            out.made += 1;
        }
        let child = child_of(movie, clip, depth)?;
        if obj.character < 0x1_0000 && u32::from(child.character) != obj.character {
            return Err(format!("depth {depth}: the capture has character {}, the port {}", obj.character, child.character));
        }
        if child.clip_depth != obj.clip_depth {
            return Err(format!("depth {depth}: clip depth {} in the capture, {} in the port", obj.clip_depth, child.clip_depth));
        }
        let matrix = matrix_of(obj.matrix);
        let cxform = cxform_of(obj.cxform);
        let blend = u8::try_from(obj.blend).map_err(|_| format!("object 0x{:08X}: blend mode {}", obj.va, obj.blend))?;
        let mut changed = Vec::new();
        if matrix_bits(&child.matrix) != matrix_bits(&matrix) {
            changed.push(format!("matrix {:?} -> {:?}", [child.matrix.a, child.matrix.d, child.matrix.tx, child.matrix.ty], [matrix.a, matrix.d, matrix.tx, matrix.ty]));
        }
        if made || matrix_bits(&child.matrix) != matrix_bits(&matrix) {
            out.matrices.push(matrix_bits(&matrix));
        }
        if cxform_bits(&child.cxform) != cxform_bits(&cxform) {
            changed.push("colour transform".to_string());
        }
        if child.visible != obj.visible {
            changed.push(format!("visible {} -> {}", child.visible, obj.visible));
        }
        if child.blend != blend {
            changed.push(format!("blend {} -> {blend}", child.blend));
        }
        if !changed.is_empty() {
            out.written.push(format!("object 0x{:08X} depth {depth}: {}", obj.va, changed.join(", ")));
        } else if !made {
            out.already += 1;
        }
        child.matrix = matrix;
        child.cxform = cxform;
        child.visible = obj.visible;
        child.blend = blend;
        let node = child.node.clone();
        let mut here = path.to_vec();
        here.push(depth);
        match (node, obj.sprite) {
            (Node::Clip(id), true) => {
                if let Some(Character::Sprite(line)) = u16::try_from(obj.character).ok().and_then(|c| def.characters.get(&c)) {
                    if line.frames.len() > 1 {
                        return Err(format!("character {} has {} frames and this tool does not read the current one", obj.character, line.frames.len()));
                    }
                }
                if obj.visible {
                    put(mem, movie, def, id, obj, &here, out)?;
                } else {
                    // Neither side draws what is under a hidden clip, so its insides are not read.
                    out.hidden.push(here);
                }
            }
            (Node::Shape, false) => {
                let character = u16::try_from(obj.character).map_err(|_| format!("shape character {}", obj.character))?;
                shape_is_the_captures(mem, def, character, obj.va)?;
                out.leaves.push((here, Leaf::Shape { clip, depth, character }));
            }
            (node, _) => return Err(format!("depth {depth}: the port holds {node:?} where the capture holds object 0x{:08X}", obj.va)),
        }
    }
    let extra: Vec<i32> = movie.clip(clip)?.children.keys().copied().filter(|d| !listed.contains(d)).collect();
    if !extra.is_empty() {
        return Err(format!("the port's clip {clip} holds depths {extra:?} that the capture does not"));
    }
    Ok(())
}

/// The shape definition behind the instance at `va` (`+0x78`, bounds floats at `+0x48`) has the file's bounds.
fn shape_is_the_captures(mem: &Mem, def: &MovieDef, character: u16, va: u32) -> Result<(), String> {
    let Some(Character::Shape(shape)) = def.characters.get(&character) else {
        return Err(format!("character {character} is a shape in the capture and not in the file"));
    };
    let live: [f32; 4] = floats(mem, mem.u32(va + 0x78)? + 0x48)?;
    let [x0, x1, y0, y1] = shape.bounds.map(|v| v as f32);
    if live != [x0, y0, x1, y1] {
        return Err(format!("shape {character}: bounds {live:?} in the capture, {:?} in the file: not the same movie", [x0, y0, x1, y1]));
    }
    Ok(())
}

// ---------------------------------------------------------------- the recorded calls

/// One renderer call: the stub's index and name, where it returns to, and each argument (a word and the bytes behind
/// it). In a reference call a word that is an address of the emulator's stack is `None`.
#[derive(Clone)]
struct Call {
    stub: u32,
    name: String,
    ret: u32,
    args: Vec<(Option<u32>, Vec<u8>)>,
}

impl Call {
    fn word(&self, i: usize) -> Result<u32, String> {
        self.args.get(i).and_then(|a| a.0).ok_or_else(|| format!("{} has no argument {i}", self.name))
    }

    fn describe(&self) -> String {
        let args: Vec<String> = self
            .args
            .iter()
            .map(|(w, b)| match (w, b.is_empty()) {
                (_, false) => format!("[{}]", encode_hex(b)),
                (Some(w), true) => format!("{w:08x}"),
                (None, true) => "stack".to_string(),
            })
            .collect();
        format!("{} from 0x{:08X} ({})", self.name, self.ret, args.join(" "))
    }

    /// Whether the recorded call `got` is this reference call.
    fn is(&self, got: &Call) -> bool {
        self.name == got.name
            && self.ret == got.ret
            && self.args.len() == got.args.len()
            && self.args.iter().zip(&got.args).all(|(want, got)| (want.0.is_none() || want.0 == got.0) && want.1 == got.1)
    }
}

/// The stubs a vectors file declares: each one's name and the bytes each argument records.
fn stubs(vectors: &Vectors) -> Result<Vec<(String, Vec<usize>)>, String> {
    let mut stubs = Vec::new();
    for (key, value) in &vectors.header {
        if key != "stub" {
            continue;
        }
        let mut parts = value.split(' ');
        let (Some(_), Some(name), Some(_), Some(args)) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
            return Err(format!("stub header {value:?}"));
        };
        let mut sizes = Vec::new();
        for arg in args.trim_start_matches("args=").split(',').filter(|a| !a.is_empty()) {
            let (_, size) = arg.split_once(':').ok_or_else(|| format!("stub argument {arg:?}"))?;
            sizes.push(if size == "word" { 0 } else { size.parse::<usize>().map_err(|e| format!("{arg:?}: {e}"))? });
        }
        stubs.push((name.to_string(), sizes));
    }
    Ok(stubs)
}

fn calls(vectors: &Vectors) -> Result<Vec<Call>, String> {
    let stubs = stubs(vectors)?;
    let case = vectors.cases.first().ok_or("the vectors file has no case")?;
    if case.end != End::Returned {
        return Err(format!("the exe run ended {}: {}", case.end.name(), case.detail));
    }
    let bytes = case.outputs.first().ok_or("the case has no output")?;
    let mut at = 0usize;
    let mut take = |n: usize| -> Result<&[u8], String> {
        let end = at.checked_add(n).ok_or("a recorded size overflows")?;
        let part = bytes.get(at..end).ok_or_else(|| "the recorded calls end early".to_string())?;
        at = end;
        Ok(part)
    };
    let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let count = word(take(4)?) as usize;
    if count > MAX_CALLS {
        return Err(format!("{count} recorded calls, past {MAX_CALLS}"));
    }
    let mut out = Vec::new();
    for _ in 0..count {
        let stub = word(take(4)?);
        let ret = word(take(4)?);
        let (name, sizes) = stubs.get(stub as usize).ok_or_else(|| format!("call of stub {stub}"))?;
        let mut args = Vec::new();
        for &size in sizes {
            let value = word(take(4)?);
            args.push((Some(value), take(size)?.to_vec()));
        }
        out.push(Call { stub, name: name.clone(), ret, args });
    }
    Ok(out)
}

/// The longest run of calls the reference and the recording share, in order: which of each are left over.
fn unmatched(want: &[Call], got: &[Call]) -> (Vec<usize>, Vec<usize>) {
    let (n, m) = (want.len(), got.len());
    let mut len = vec![0u32; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            len[at(i, j)] = if want[i].is(&got[j]) { len[at(i + 1, j + 1)] + 1 } else { len[at(i + 1, j)].max(len[at(i, j + 1)]) };
        }
    }
    let (mut i, mut j) = (0, 0);
    let (mut missing, mut extra) = (Vec::new(), Vec::new());
    while i < n || j < m {
        if i < n && j < m && want[i].is(&got[j]) && len[at(i, j)] == len[at(i + 1, j + 1)] + 1 {
            (i, j) = (i + 1, j + 1);
        } else if j == m || (i < n && len[at(i + 1, j)] >= len[at(i, j + 1)]) {
            missing.push(i);
            i += 1;
        } else {
            extra.push(j);
            j += 1;
        }
    }
    (missing, extra)
}

// ---------------------------------------------------------------- what one object draws, on either side

/// `[xmin, ymin, xmax, ymax]`.
type Box2 = [f32; 4];
type Tri = [[f32; 2]; 3];

fn box_of(tris: &[Tri]) -> Option<Box2> {
    let mut points = tris.iter().flatten();
    let &[x, y] = points.next()?;
    Some(points.fold([x, y, x, y], |b, &[x, y]| [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]))
}

fn area_of(tris: &[Tri]) -> f64 {
    tris.iter()
        .map(|&[a, b, c]| {
            let d = |p: [f32; 2]| [f64::from(p[0]) - f64::from(a[0]), f64::from(p[1]) - f64::from(a[1])];
            let (b, c) = (d(b), d(c));
            (b[0] * c[1] - b[1] * c[0]).abs() / 2.0
        })
        .sum::<f64>()
        + 0.0
}

/// The length of the edges only one triangle has: the outline of a triangulation.
fn outline_of(tris: &[Tri]) -> f64 {
    let mut edges = std::collections::HashMap::new();
    for t in tris {
        for (p, q) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            let (p, q) = (p.map(f32::to_bits), q.map(f32::to_bits));
            *edges.entry(if p < q { (p, q) } else { (q, p) }).or_insert(0u32) += 1;
        }
    }
    edges
        .iter()
        .filter(|(_, &n)| n == 1)
        .map(|(&(p, q), _)| {
            let (p, q) = (p.map(f32::from_bits), q.map(f32::from_bits));
            f64::from(q[0] - p[0]).hypot(f64::from(q[1] - p[1]))
        })
        .sum()
}

fn inside(p: [f32; 2], tris: &[Tri]) -> bool {
    tris.iter().any(|&[a, b, c]| {
        let side = |u: [f32; 2], v: [f32; 2]| {
            (f64::from(v[0] - u[0])) * f64::from(p[1] - u[1]) - (f64::from(v[1] - u[1])) * f64::from(p[0] - u[0])
        };
        let (x, y, z) = (side(a, b), side(b, c), side(c, a));
        (x >= 0.0 && y >= 0.0 && z >= 0.0) || (x <= 0.0 && y <= 0.0 && z <= 0.0)
    })
}

/// One style's triangles, in the shape's own twips.
struct Style {
    stroke: bool,
    argb: u32,
    tris: Vec<Tri>,
}

/// What one object draws, on either side.
#[derive(Default)]
struct Group {
    path: Vec<i32>,
    character: Option<u16>,
    /// Draw calls on the exe's side; tessellated parts on the port's.
    batches: u32,
    triangles: u64,
    matrices: Vec<(bool, [u32; 6])>,
    cxforms: Vec<[u32; 8]>,
    blends: Vec<u8>,
    /// In the order each is first drawn.
    styles: Vec<Style>,
    /// The exe's styles that have a mesh record with no index: nothing is drawn for them.
    empty: Vec<u32>,
    /// The exe's mesh set, and the factor `0x8093B0` computes for it.
    set: u32,
    scale: f32,
    /// The port's parts, for finding the same object's draw before the state was written.
    mesh: usize,
}

impl Group {
    fn style(&mut self, stroke: bool, argb: u32) -> &mut Vec<Tri> {
        let at = match self.styles.iter().position(|s| (s.stroke, s.argb) == (stroke, argb)) {
            Some(at) => at,
            None => {
                self.styles.push(Style { stroke, argb, tris: Vec::new() });
                self.styles.len() - 1
            }
        };
        &mut self.styles[at].tris
    }

    fn find(&self, stroke: bool, argb: u32) -> &[Tri] {
        self.styles.iter().find(|s| (s.stroke, s.argb) == (stroke, argb)).map_or(&[], |s| &s.tris)
    }

    fn name(&self) -> String {
        let what = self.character.map_or("drawing".to_string(), |c| format!("shape {c}"));
        format!("{what} at {:?}", self.path)
    }

    /// The matrix that takes the shape's own twips to the movie's frame for the fills or strokes.
    fn placed(&self, stroke: bool) -> Option<Matrix> {
        self.matrices.iter().find(|m| m.0 == stroke).map(|m| matrix_of(floats_of(m.1)))
    }
}

fn once<T: PartialEq>(list: &mut Vec<T>, v: T) {
    if !list.contains(&v) {
        list.push(v);
    }
}

enum Event {
    MaskBegin,
    MaskEnd,
    MaskOff,
    Group(Group),
}

fn kind(e: &Event) -> String {
    match e {
        Event::MaskBegin => "mask begin".into(),
        Event::MaskEnd => "mask end".into(),
        Event::MaskOff => "mask off".into(),
        Event::Group(g) => g.name(),
    }
}

// ---------------------------------------------------------------- the reference: the exe's walk over the capture

/// The calls `Display` makes for the objects and cached mesh sets the capture holds, and what each object draws.
struct Walk<'a> {
    mem: &'a Mem<'a>,
    /// Every vertex buffer the recording names: which of a shape's cached mesh sets was drawn.
    named: Vec<u32>,
    renderer: u32,
    /// `root+0x6C`, the display context's pixel scale (`0x7CADC9`).
    pixel: f32,
    stubs: Vec<(String, Vec<usize>)>,
    calls: Vec<Call>,
    events: Vec<Event>,
    /// Factors in mesh sets that are not the computed one.
    wrong_scales: Vec<String>,
}

fn word(w: u32) -> (Option<u32>, Vec<u8>) {
    (Some(w), Vec::new())
}

const STACK: (Option<u32>, Vec<u8>) = (None, Vec::new());

impl Walk<'_> {
    fn call(&mut self, name: &str, ret: u32, args: Vec<(Option<u32>, Vec<u8>)>) -> Result<(), String> {
        let stub = self.stubs.iter().position(|s| s.0 == name).ok_or_else(|| format!("the spec has no stub {name}"))?;
        self.calls.push(Call { stub: stub as u32, name: name.to_string(), ret, args });
        Ok(())
    }

    /// A call of a renderer method: the renderer is its first argument when the stub records one.
    fn method(&mut self, name: &str, ret: u32, mut args: Vec<(Option<u32>, Vec<u8>)>) -> Result<(), String> {
        let declared = self.stubs.iter().find(|s| s.0 == name).map_or(0, |s| s.1.len());
        if declared != 0 {
            args.insert(0, word(self.renderer));
        }
        self.call(name, ret, args)
    }

    /// `0x007E0420`: a display list, its invisible objects skipped before their clip depth is looked at.
    fn list(&mut self, children: &[Obj], world: Matrix, cxform: [f32; 8], mode: u8, path: &[i32]) -> Result<(), String> {
        let mut mask: Option<i32> = None;
        for child in children.iter().filter(|c| c.visible) {
            if mask.is_some_and(|end| child.depth > end) {
                mask = None;
                self.method("r70", 0x007E_04AB, Vec::new())?;
                self.events.push(Event::MaskOff);
            }
            if child.clip_depth != 0 {
                if mask.is_some() || !child.sprite {
                    return Err(format!("object 0x{:08X}: a nested mask or a mask that is a shape, not modelled", child.va));
                }
                self.method("r68", 0x007D_C59E, vec![word(0)])?;
                self.events.push(Event::MaskBegin);
                self.visit(child, world, cxform, mode, path, true)?;
                self.method("r6c", 0x007D_C5EB, Vec::new())?;
                self.events.push(Event::MaskEnd);
                mask = Some(i32::from(child.clip_depth));
            } else {
                self.visit(child, world, cxform, mode, path, false)?;
            }
        }
        if mask.is_some() {
            self.method("r70", 0x007E_0592, Vec::new())?;
            self.events.push(Event::MaskOff);
        }
        Ok(())
    }

    fn visit(&mut self, obj: &Obj, parent: Matrix, over: [f32; 8], mode: u8, path: &[i32], masking: bool) -> Result<(), String> {
        let world = parent.then(&matrix_of(obj.matrix));
        let mut cxform = [0.0; 8];
        for k in 0..4 {
            cxform[2 * k] = over[2 * k] * obj.cxform[2 * k];
            cxform[2 * k + 1] = over[2 * k] * obj.cxform[2 * k + 1] + over[2 * k + 1];
        }
        // `0x7918A8`..`0x79188D`: a sprite with no alpha returns early.
        if obj.sprite && obj.cxform[6].abs() < 0.001 && obj.cxform[7].abs() < 1.0 {
            return Err(format!("sprite 0x{:08X} has no alpha, which this tool does not model", obj.va));
        }
        let blend = u8::try_from(obj.blend).map_err(|_| format!("object 0x{:08X}: blend mode {}", obj.va, obj.blend))?;
        // A mode above 2 is the one in force for what is under it (`0x4AF70D`).
        let mode = if blend > 2 { blend } else { mode };
        let mut here = path.to_vec();
        here.push(obj.depth - DEPTH_BIAS);
        if !obj.sprite {
            self.call("slot6d5640", 0x007E_0542, vec![word(obj.va)])?;
        }
        let pushed = if masking { 0x007D_C5CB } else { 0x007E_054A };
        self.method("r28", pushed, vec![word(obj.blend)])?;
        if obj.sprite {
            if obj.drawing != 0 {
                let shape = self.mem.u32(obj.drawing + 0x10)?;
                self.set(shape, world, cxform, mode, &here, None)?;
            }
            self.list(&obj.children, world, cxform, mode, &here)?;
        } else {
            self.call("slot6d5640", 0x007F_3A2E, vec![word(obj.va)])?;
            let shape = self.mem.u32(obj.va + 0x78)?;
            let character = u16::try_from(obj.character).map_err(|_| format!("shape character {}", obj.character))?;
            self.set(shape, world, cxform, mode, &here, Some(character))?;
        }
        self.method("r2c", if masking { 0x007D_C5DE } else { 0x007E_055D }, Vec::new())
    }

    /// The factor `0x8093B0` gives a mesh set of the shape at `shape`: its largest absolute bound `m` plus a margin
    /// (`2 * shape+0x6C + 70`, at least 2000) spans 32766 units of a vertex.
    fn factor(&self, shape: u32) -> Result<f32, String> {
        let bounds: [f32; 4] = floats(self.mem, shape + 0x48)?;
        let m = bounds.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        if m < f32::from_bits(0x3C23_D70A) {
            return Ok(1.0);
        }
        let margin = (f32_at(self.mem, shape + 0x6C)? * 2.0 + 70.0).max(2000.0);
        Ok(1.0 / (32766.0 / (margin + m)))
    }

    /// `GFxMeshSet::Display` (`0x809080`) over the set of `shape` (`shape+0x70`, `+0x74` of them) that was drawn.
    fn set(&mut self, shape: u32, world: Matrix, cxform: [f32; 8], mode: u8, path: &[i32], character: Option<u16>) -> Result<(), String> {
        let mem = self.mem;
        let cached = mem.u32(shape + 0x70)?;
        let mut drawn = Vec::new();
        for i in 0..bounded(mem, shape + 0x74, MAX_CHILDREN)? {
            let set = mem.u32(cached + 4 * i)?;
            if self.named.contains(&mem.u32(set + 0x3C)?) {
                drawn.push(set);
            }
        }
        let [set] = drawn[..] else {
            return Err(format!("shape 0x{shape:08X} at {path:?}: {} of its mesh sets are named by the calls, not one", drawn.len()));
        };
        let k = self.factor(shape)?;
        if mem.u32(set + 0x10)? != k.to_bits() {
            self.wrong_scales.push(format!("set 0x{set:08X} holds {} where 0x8093B0 gives {k}", f32_at(mem, set + 0x10)?));
        }
        // `0x8090BD`: the world matrix over `diag(k)`, each term `x * k + y * [0x00B9B690]`, which is 0.
        let w = world;
        let fill = [
            w.a * k + w.c * 0.0,
            w.c * k + w.a * 0.0,
            w.a * 0.0 + w.c * 0.0 + w.tx,
            w.b * k + w.d * 0.0,
            w.d * k + w.b * 0.0,
            w.b * 0.0 + w.d * 0.0 + w.ty,
        ];
        // `0x80916D`: strokes move by 5.0 over the pixel scale.
        let offset = 5.0 / self.pixel;
        let stroke = [fill[0], fill[1], fill[2] + offset, fill[3], fill[4], fill[5] + offset];
        let bytes = |m: &[f32]| (None, m.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
        let mut group = Group {
            path: path.to_vec(),
            character,
            cxforms: vec![cxform.map(f32::to_bits)],
            blends: vec![mode],
            set,
            scale: k,
            ..Group::default()
        };
        self.method("r24", 0x0080_914E, vec![bytes(&cxform)])?;

        let (fill_styles, fill_count) = (mem.u32(shape + 0x10)?, bounded(mem, shape + 0x14, MAX_STYLES)?);
        let (line_styles, line_count) = (mem.u32(shape + 0x1C)?, bounded(mem, shape + 0x20, MAX_STYLES)?);
        let (meshes, mesh_count) = (mem.u32(set + 0x1C)?, bounded(mem, set + 0x20, MAX_STYLES)?);
        let (strokes, stroke_count) = (mem.u32(set + 0x28)?, bounded(mem, set + 0x2C, MAX_STYLES)?);
        let layers = mem.u32(set + 0x4C)?;
        let (mut fresh, mut mesh_at, mut stroke_at) = (true, 0, 0);
        for layer in 0..bounded(mem, set + 0x50, MAX_STYLES)? {
            let entry = layers + 0x10 * layer;
            let (fills, lines) = (bounded(mem, entry, MAX_STYLES)?, bounded(mem, entry + 4, MAX_STYLES)?);
            let buffer = (mem.u32(set + 0x3C)?, mem.u32(set + 0x34)?);
            if fresh {
                if buffer.1 != 0 {
                    let format = mem.u32(mem.u32(set + 0x40)?)?;
                    self.method("r30", 0x0080_91E7, vec![word(buffer.0), word(buffer.1), word(format), STACK])?;
                } else if mem.u32(set + 0x44)? == self.renderer {
                    self.method("r30", 0x0080_91E7, vec![word(0), word(0), word(0), STACK])?;
                }
                self.method("r1c", 0x0080_91F5, vec![bytes(&fill)])?;
                group.matrices.retain(|m| m.1 != fill.map(f32::to_bits));
                group.matrices.push((false, fill.map(f32::to_bits)));
                fresh = false;
            }
            // A layer's fill meshes index its own run of the set's vertices: `+8` the first, `+0xC` how many (`0x809233`).
            let range = (mem.u32(entry + 8)?, mem.u32(entry + 0xC)?);
            for _ in 0..fills {
                if mesh_at >= mesh_count {
                    break;
                }
                let mesh = meshes + 0x28 * mesh_at;
                mesh_at += 1;
                let style = mem.u32(mesh + 4)?;
                if style >= fill_count {
                    return Err(format!("mesh 0x{mesh:08X} names fill style {style} of {fill_count}"));
                }
                let colour = mem.u32(fill_styles + 0x2C * style + 8)?;
                if !self.mesh(mesh, (buffer.0, range.0, range.1), colour, false, k, &mut group)? {
                    once(&mut group.empty, colour);
                }
            }
            if lines == 0 {
                continue;
            }
            self.method("r1c", 0x0080_92E9, vec![bytes(&stroke)])?;
            once(&mut group.matrices, (true, stroke.map(f32::to_bits)));
            for _ in 0..lines {
                if stroke_at >= stroke_count {
                    break;
                }
                let record = strokes + 0x54 * stroke_at;
                stroke_at += 1;
                let style = mem.u32(record)?;
                if style >= line_count {
                    return Err(format!("stroke 0x{record:08X} names line style {style} of {line_count}"));
                }
                let buffer = (mem.u32(record + 0x44)?, mem.u32(record + 0x3C)?);
                if buffer.1 == 0 {
                    continue;
                }
                let format = mem.u32(mem.u32(record + 0x48)?)?;
                self.method("r30", 0x0080_8C47, vec![word(buffer.0), word(buffer.1), word(format), STACK])?;
                let colour = mem.u32(line_styles + 0x18 * style + 8)?;
                self.mesh(mem.u32(record + 0x24)?, (buffer.0, 0, buffer.1), colour, true, k, &mut group)?;
            }
            fresh = true;
        }
        self.method("r30", 0x0080_938E, vec![word(0), word(0), word(0), word(0)])?;
        self.method("r34", 0x0080_939B, vec![word(0), word(0), word(0), word(0)])?;
        self.events.push(Event::Group(group));
        Ok(())
    }

    /// `0x807390`: one mesh record (`+0x14` indices, `+0x18` of them) over `count` of the vertices from `base`. Draws
    /// nothing and says so when it has no index.
    fn mesh(&mut self, mesh: u32, (vertices, base, count): (u32, u32, u32), colour: u32, stroke: bool, k: f32, group: &mut Group) -> Result<bool, String> {
        let mem = self.mem;
        let indices = bounded(mem, mesh + 0x18, MAX_INDICES)?;
        if indices == 0 {
            return Ok(false);
        }
        if count > MAX_VERTICES || base > MAX_VERTICES {
            return Err(format!("mesh 0x{mesh:08X}: {count} vertices from {base}"));
        }
        let list = mem.u32(mesh + 0x14)?;
        self.method("r44", 0x0080_73B9, Vec::new())?;
        self.method("r58", 0x007D_EDA4, vec![word(colour)])?;
        self.method("r34", 0x0080_74AC, vec![word(list), word(indices), word(1), STACK])?;
        self.method("r3c", 0x0080_74D2, vec![word(base), word(0), word(count), word(0), word(indices / 3)])?;
        self.method("r48", 0x0080_74DB, Vec::new())?;
        group.batches += 1;
        group.triangles += u64::from(indices / 3);
        let bytes = mem.read(vertices + 4 * base, 4 * count as usize)?;
        let mut corners = Vec::new();
        for &i in mem.read(list, 2 * indices as usize)?.as_chunks::<2>().0 {
            let i = usize::from(u16::from_le_bytes(i));
            let v = bytes.get(4 * i..4 * i + 4).ok_or_else(|| format!("mesh 0x{mesh:08X}: an index past its vertices"))?;
            corners.push([f32::from(i16::from_le_bytes([v[0], v[1]])) * k, f32::from(i16::from_le_bytes([v[2], v[3]])) * k]);
        }
        group.style(stroke, colour).extend_from_slice(corners.as_chunks::<3>().0);
        Ok(true)
    }
}

// ---------------------------------------------------------------- the port's draw list

fn same_draw(a: &Draw, b: &Draw) -> bool {
    a.matrix == b.matrix
        && a.cxform == b.cxform
        && a.blend == b.blend
        && a.parts.len() == b.parts.len()
        && a.parts.iter().zip(b.parts.iter()).all(|(p, q)| p.vertices == q.vertices && p.indices == q.indices)
}

fn draws(items: &[Item]) -> Vec<&Draw> {
    items.iter().filter_map(|i| if let Item::Draw(d) = i { Some(d) } else { None }).collect()
}

fn part_tris(part: &Part) -> Result<Vec<Tri>, String> {
    let at = |i: &u32| part.vertices.get(*i as usize).copied().ok_or("an index past the port's vertices");
    part.indices.as_chunks::<3>().0.iter().map(|[a, b, c]| Ok([at(a)?, at(b)?, at(c)?])).collect()
}

/// Which draw each leaf is: the one that goes when the leaf is hidden.
fn port_events(movie: &mut Movie, def: &MovieDef, leaves: &[(Vec<i32>, Leaf)]) -> Result<Vec<Event>, String> {
    let root = movie.root;
    let full = movie.draw_of(root)?;
    let all = draws(&full);
    let mut owner: Vec<Option<usize>> = vec![None; all.len()];
    for (n, (path, leaf)) in leaves.iter().enumerate() {
        let less = match *leaf {
            Leaf::Shape { clip, depth, .. } => {
                child_of(movie, clip, depth)?.visible = false;
                let less = movie.draw_of(root);
                child_of(movie, clip, depth)?.visible = true;
                less?
            }
            Leaf::Drawing { clip } => {
                let kept = movie.clip_mut(clip)?.drawing.take();
                let less = movie.draw_of(root);
                movie.clip_mut(clip)?.drawing = kept;
                less?
            }
        };
        let less = draws(&less);
        if less.len() + 1 != all.len() {
            return Err(format!("hiding the object at {path:?} takes {} draws from the port's list, not one", all.len() as isize - less.len() as isize));
        }
        let at = (0..less.len()).find(|&i| !same_draw(all[i], less[i])).unwrap_or(less.len());
        owner[at] = Some(n);
    }
    let mut events = Vec::new();
    let mut next = 0;
    for item in &full {
        match item {
            Item::MaskBegin => events.push(Event::MaskBegin),
            Item::MaskEnd => events.push(Event::MaskEnd),
            Item::MaskPop(_) => events.push(Event::MaskOff),
            Item::Draw(d) => {
                let (path, leaf) = owner[next].map(|n| &leaves[n]).ok_or_else(|| format!("the port's draw {next} belongs to no object of the capture"))?;
                next += 1;
                let character = match *leaf {
                    Leaf::Shape { character, .. } => Some(character),
                    Leaf::Drawing { .. } => None,
                };
                // A part does not say whether it is a fill or a line: the shape's style colours say it here.
                let argb = |c: [u8; 4]| u32::from_le_bytes([c[2], c[1], c[0], c[3]]);
                let (fills, lines): (Vec<u32>, Vec<u32>) = match character.and_then(|c| def.characters.get(&c)) {
                    Some(Character::Shape(s)) => {
                        // The shape's first style arrays and every one a record brings in.
                        let brought = s.records.iter().filter_map(|r| if let Record::Style { styles: Some(a), .. } = r { Some(a) } else { None });
                        let (mut fills, mut lines) = (s.fills.clone(), s.lines.clone());
                        for (f, l) in brought {
                            fills.extend_from_slice(f);
                            lines.extend_from_slice(l);
                        }
                        (
                            fills.iter().filter_map(|f| if let Fill::Solid(c) = f { Some(argb(*c)) } else { None }).collect(),
                            lines.iter().map(|l| argb(l.color)).collect(),
                        )
                    }
                    _ => (Vec::new(), Vec::new()),
                };
                if fills.iter().any(|c| lines.contains(c)) {
                    return Err(format!("{path:?}: a colour is both a fill and a line, so a part's kind cannot be told"));
                }
                let mut group = Group { path: path.clone(), character, mesh: d.parts.as_ptr() as usize, ..Group::default() };
                group.matrices.push((false, matrix_bits(&d.matrix)));
                group.cxforms.push(cxform_bits(&d.cxform));
                group.blends.push(d.blend);
                for (n, part) in d.parts.iter().enumerate() {
                    let Paint::Solid([r, g, b, a]) = part.paint else {
                        return Err(format!("{}: a paint that is not solid: {:?}", group.name(), part.paint));
                    };
                    let argb = argb([r, g, b, a]);
                    // A drawing is one fill part and then one line part.
                    let stroke = if character.is_none() { n > 0 } else { lines.contains(&argb) };
                    let tris = part_tris(part)?;
                    group.batches += 1;
                    group.triangles += tris.len() as u64;
                    group.style(stroke, argb).extend(tris);
                }
                events.push(Event::Group(group));
            }
        }
    }
    Ok(events)
}

// ---------------------------------------------------------------- the comparison

/// What the port held before anything was written into it, to tell a value it computed from one it was given.
struct Before {
    /// Each draw's parts and matrix words.
    draws: Vec<(usize, [u32; 6])>,
    written: Vec<[u32; 6]>,
}

impl Before {
    /// Where the words `at` of the port's matrix came from, given that the exe's are `exe` when the port's earlier
    /// words are passed through `adjust`.
    fn source(&self, port: &Group, ours: [u32; 6], at: &[usize], exe: &[u32], adjust: impl Fn([u32; 6]) -> [u32; 6]) -> Source {
        let pick = |m: [u32; 6]| at.iter().map(|&i| m[i]).collect::<Vec<u32>>();
        if self.draws.iter().any(|d| d.0 == port.mesh && pick(adjust(d.1)) == exe) {
            Source::Player
        } else if self.written.iter().any(|&w| pick(w) == pick(ours)) {
            Source::Dump
        } else {
            Source::Composed
        }
    }
}

/// `port's linear part * k` in the exe's order: each term is `x * k + y * 0.0`.
fn scaled(port: [u32; 6], k: f32) -> [u32; 6] {
    let [a, c, tx, b, d, ty] = floats_of(port);
    [a * k + c * 0.0, c * k + a * 0.0, tx, b * k + d * 0.0, d * k + b * 0.0, ty].map(f32::to_bits)
}

fn compare_matrices(report: &mut Report, before: &Before, exe: &Group, port: &Group, pixel: f32) {
    let name = exe.name();
    let Some(&(_, ours)) = port.matrices.first() else {
        report.check(Source::Player, false, format!("{name}: matrix"), "the port's draw has none".into());
        return;
    };
    for (stroke, what) in [(false, "fill"), (true, "stroke")] {
        let theirs: Vec<[u32; 6]> = exe.matrices.iter().filter(|m| m.0 == stroke).map(|m| m.1).collect();
        let Some(&first) = theirs.first() else { continue };
        let at = floats_of(first);
        let port_at = floats_of(ours);
        // A stroke's translation is judged by the source of the fill's: the port has one matrix for both.
        let fill_at = exe.matrices.iter().find(|m| !m.0).map_or(first, |m| m.1);
        report.check(
            before.source(port, ours, &[2, 5], &[fill_at[2], fill_at[5]], |m| m),
            theirs.iter().all(|m| [m[2], m[5]] == [ours[2], ours[5]]),
            format!("{name}: {what} matrix translation, bit for bit"),
            format!(
                "exe [{}, {}] port [{}, {}]: exe minus port [{}, {}] twips = [{}, {}] screen pixels",
                at[2],
                at[5],
                port_at[2],
                port_at[5],
                at[2] - port_at[2],
                at[5] - port_at[5],
                (at[2] - port_at[2]) * pixel,
                (at[5] - port_at[5]) * pixel
            ),
        );
        let linear = [0, 1, 3, 4];
        report.check(
            before.source(port, ours, &linear, &linear.map(|i| first[i]), |m| scaled(m, exe.scale)),
            theirs.iter().all(|&m| linear.map(|i| m[i]) == linear.map(|i| scaled(ours, exe.scale)[i])),
            format!("{name}: {what} matrix linear part = port's times {} (0x8093B0, set 0x{:08X}), bit for bit", exe.scale, exe.set),
            format!("exe {:?} port {:?}", theirs.iter().map(|&m| floats_of(m)).collect::<Vec<_>>(), port_at),
        );
    }
}

/// Each fill's covered area and bounding box in the shape's own twips. The bounds: a vertex of the exe's is a whole
/// number of `k` twips, so up to `k` off the outline, and the port's chords are up to 1 twip off the curve
/// (`tess.rs:19`); an outline that far off changes a box edge by that much and an area by that times its length. The
/// exe's own flattening tolerance has not been read and is not in the bound.
fn compare_fills(report: &mut Report, exe: &Group, port: &Group, source: Source) {
    let name = exe.name();
    let bound = exe.scale + PORT_TOLERANCE;
    let mut colours: Vec<u32> = Vec::new();
    for s in exe.styles.iter().chain(&port.styles).filter(|s| !s.stroke) {
        once(&mut colours, s.argb);
    }
    for argb in colours {
        let (e, p) = (exe.find(false, argb), port.find(false, argb));
        let (ea, pa) = (area_of(e), area_of(p));
        let allowed = outline_of(p) * f64::from(bound);
        report.check(
            source,
            !e.is_empty() && !p.is_empty() && (ea - pa).abs() <= allowed,
            format!("{name}: fill {argb:08x} covered area: exe {ea:.0} port {pa:.0} square twips, difference {:.0} of {allowed:.0} allowed (outline x {bound:.3})", (ea - pa).abs()),
            format!("exe {} triangles, port {}", e.len(), p.len()),
        );
        let (eb, pb) = (box_of(e), box_of(p));
        let worst = eb.zip(pb).map(|(e, p)| (0..4).map(|i| (e[i] - p[i]).abs()).fold(0.0f32, f32::max));
        report.check(
            source,
            worst.is_some_and(|w| w <= bound),
            format!("{name}: fill {argb:08x} bounding box: exe {eb:?} port {pb:?}, largest edge difference {worst:?} of {bound:.3} twips allowed"),
            "outside the bound".into(),
        );
    }
}

fn argb_list(g: &Group) -> Vec<String> {
    g.styles.iter().map(|s| format!("{}{:08x}", if s.stroke { "line " } else { "fill " }, s.argb)).collect()
}

fn compare_groups(report: &mut Report, before: &Before, exe: &Group, port: &Group, pixel: f32) {
    let name = exe.name();
    // What the drawing draws is the path the tool read from the dump; a shape's triangles are the player's.
    let from_file = if exe.character.is_some() { Source::Player } else { Source::Dump };
    compare_matrices(report, before, exe, port, pixel);
    let identity_cxform = vec![cxform_bits(&Cxform::IDENTITY)];
    report.check(
        if exe.cxforms == identity_cxform && port.cxforms == identity_cxform { Source::Identity } else { from_file },
        exe.cxforms == port.cxforms,
        format!("{name}: colour transform, eight words bit for bit (add in 0..255)"),
        format!(
            "exe {:?} port {:?}",
            exe.cxforms.iter().map(|&m| floats_of(m)).collect::<Vec<_>>(),
            port.cxforms.iter().map(|&m| floats_of(m)).collect::<Vec<_>>()
        ),
    );
    report.check(
        if exe.blends == [0] && port.blends == [0] { Source::Identity } else { from_file },
        exe.blends == port.blends,
        format!("{name}: blend mode in force"),
        format!("exe {:?} port {:?}", exe.blends, port.blends),
    );
    let order: Vec<(bool, u32)> = exe.styles.iter().map(|s| (s.stroke, s.argb)).collect();
    let theirs: Vec<(bool, u32)> = port.styles.iter().map(|s| (s.stroke, s.argb)).collect();
    let sorted = |v: &[(bool, u32)]| {
        let mut v = v.to_vec();
        v.sort_unstable();
        v
    };
    report.check(
        from_file,
        sorted(&order) == sorted(&theirs),
        format!("{name}: set of drawn fill and line colours"),
        format!("exe {:?} port {:?}", argb_list(exe), argb_list(port)),
    );
    report.check(
        if order.len() < 2 && theirs.len() < 2 { Source::Identity } else { from_file },
        order == theirs,
        format!("{name}: order the colours are first drawn in"),
        format!("exe {:?} port {:?}", argb_list(exe), argb_list(port)),
    );
    compare_fills(report, exe, port, if exe.character.is_some() { Source::Player } else { Source::Composed });
    report.skipped.push(format!(
        "{name}: draw and triangle counts, the two tessellators differ: exe {} draws {} triangles (the reference's counts, matched call by call), port {} parts {} triangles",
        exe.batches, exe.triangles, port.batches, port.triangles
    ));
    for style in exe.styles.iter().filter(|s| s.stroke) {
        let on_frame = |g: &Group, tris: &[Tri]| {
            let m = g.placed(true).or_else(|| g.placed(false))?;
            // The exe's matrix takes its vertex units; these triangles are already in the shape's twips.
            let m = if g.scale == 0.0 { m } else { Matrix { a: m.a / g.scale, b: m.b / g.scale, c: m.c / g.scale, d: m.d / g.scale, ..m } };
            box_of(&tris.iter().map(|t| t.map(|[x, y]| m.apply(x, y))).collect::<Vec<_>>())
        };
        let (e, p) = (on_frame(exe, &style.tris), on_frame(port, port.find(true, style.argb)));
        let worst = e.zip(p).map(|(e, p)| (0..4).map(|i| (e[i] - p[i]).abs()).fold(0.0f32, f32::max));
        report.skipped.push(format!(
            "{name}: stroke {:08x} geometry, width, caps and joins not judged; box on the movie's frame: exe {e:?} port {p:?}, largest edge difference {worst:?} twips = {:?} screen pixels",
            style.argb,
            worst.map(|w| w * pixel)
        ));
    }
    // What a part with no counterpart covers, and who draws there.
    for style in port.styles.iter().filter(|s| !s.stroke && exe.find(false, s.argb).is_empty()) {
        let centres: Vec<[f32; 2]> =
            style.tris.iter().map(|t| [(t[0][0] + t[1][0] + t[2][0]) / 3.0, (t[0][1] + t[1][1] + t[2][1]) / 3.0]).collect();
        let covered = |g: &Group| {
            g.styles
                .iter()
                .filter(|s| !s.stroke && s.argb != style.argb)
                .map(|s| format!("{:08x}: {}", s.argb, centres.iter().filter(|&&c| inside(c, &s.tris)).count()))
                .collect::<Vec<_>>()
        };
        report.info.push(format!(
            "{name}: port-only fill {:08x}: {} triangles, {:.0} square twips, box {:?}; the exe holds a mesh with no index for it: {}; of their centres inside the exe's fills {:?}, inside the port's other fills {:?}",
            style.argb,
            style.tris.len(),
            area_of(&style.tris),
            box_of(&style.tris),
            exe.empty.contains(&style.argb),
            covered(exe),
            covered(port)
        ));
        if style.tris.len() <= 8 {
            report.info.push(format!("{name}: port-only fill {:08x} triangles, shape twips: {:?}", style.argb, style.tris));
        }
    }
}

/// What the port's draw list has for each renderer method.
fn counterpart(name: &str) -> &'static str {
    match name {
        "r14" => "compared: frame rectangle and background; viewport not comparable, the draw list has none",
        "r68" | "r6c" | "r70" => "compared: the mask items and their place",
        "r1c" => "compared: each object's matrix",
        "r24" => "compared: each object's colour transform",
        "r58" => "compared: each object's colours and their order",
        "r3c" => "compared through geometry for fills (area, box); not comparable as a call, the tessellators differ",
        "r28" => "not comparable as a call, the draw list has no push: the mode in force is compared per object",
        "r2c" => "not comparable, the draw list has no pop",
        "r30" | "r34" => "not comparable as a call, a port part holds its own buffers: read for the fill geometry",
        "r44" | "r48" => "not comparable, state calls with no argument and nothing like them in the draw list",
        "r18" => "not comparable, the draw list has no end of frame",
        "slot6d5640" => "not a renderer call: a shape instance's blend mode query",
        _ => "no counterpart known",
    }
}

fn compare(vec: &Path, dmp: &Path, movie: &Path, root: u32) -> Result<Report, String> {
    let text = std::fs::read_to_string(vec).map_err(|e| format!("{}: {e}", vec.display()))?;
    let vectors = Vectors::parse(&text)?;
    if vectors.header("function") != Some(DISPLAY) {
        return Err(format!("{}: not vectors of {DISPLAY}", vec.display()));
    }
    let label = dmp.file_stem().and_then(|s| s.to_str()).and_then(|s| s.split_once('_')).map(|s| s.1).ok_or("capture name")?;
    let map = vectors.header("dump_map").ok_or("the vectors file maps no dump")?;
    if !map.split(' ').any(|w| w.strip_prefix("dump=") == Some(label)) {
        return Err(format!("the exe side ran on another capture than {label}: {map}"));
    }
    let args = vectors.header("args").ok_or("no args header")?;
    let case = vectors.cases.first().ok_or("no case")?;
    if let Some(input) = case.inputs.get(1) {
        // `root:ptr->heap+N`: the pointer the run was given.
        let given = input.get(..4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        if given.is_some_and(|g| g != root) {
            return Err(format!("the exe run displayed 0x{:08X}, not 0x{root:08X} ({args})", given.unwrap_or(0)));
        }
    }
    let recorded = calls(&vectors)?;

    let capture = Capture::open(dmp)?;
    let mem = capture.mem()?;
    if mem.u32(root)? != VT_ROOT {
        return Err(format!("0x{root:08X} is not a GFxMovieRoot"));
    }
    if mem.u32(root + 0x1C)? != 1 {
        return Err("the movie has more or less than one level".into());
    }
    let level_va = mem.u32(mem.u32(root + 0x18)? + 4)?;
    let level = object(&mem, level_va, 0, 0)?;

    let bytes = std::fs::read(movie).map_err(|e| format!("{}: {e}", movie.display()))?;
    let def = Rc::new(MovieDef::read(&bytes)?);
    if def.timeline.frames.len() != 1 {
        return Err("the root has more than one frame and this tool does not read the current one".into());
    }
    if level.matrix.map(f32::to_bits) != matrix_bits(&Matrix::IDENTITY) || !level.visible || level.drawing != 0 {
        return Err("the level's own transform is not the identity, which the port's draw_of assumes".into());
    }

    let mut report = Report::default();
    let begin = recorded.iter().find(|c| c.name == "r14");
    let renderer = recorded.iter().find(|c| c.name == "r28").map(|c| c.word(0)).ok_or("no call names the renderer")??;
    if mem.u32(renderer)? != VT_RENDERER {
        return Err(format!("0x{renderer:08X} is not the renderer"));
    }
    let pixel = f32_at(&mem, root + 0x6C)?;
    let background = mem.u32(root + 0xD8)?;
    let viewport = mem.read(root + 0x38, 28)?;
    let stage = def.stage.map(|v| v as f32);
    let [x0, x1, y0, y1] = stage.map(f32::to_bits);

    // The reference.
    let mut walk = Walk {
        mem: &mem,
        named: recorded.iter().filter(|c| c.name == "r30").filter_map(|c| c.word(1).ok()).filter(|&p| p != 0).collect(),
        renderer,
        pixel,
        stubs: stubs(&vectors)?,
        calls: Vec::new(),
        events: Vec::new(),
        wrong_scales: Vec::new(),
    };
    let begin_args = vec![word(background), (Some(root + 0x38), viewport.clone()), word(x0), word(x1), word(y0), word(y1)];
    walk.method("r14", 0x007C_AE82, begin_args)?;
    let identity = [1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0];
    walk.list(&level.children, matrix_of(level.matrix), identity, 0, &[])?;
    walk.method("r18", 0x007C_AEC4, Vec::new())?;

    let (missing, extra) = unmatched(&walk.calls, &recorded);
    let mut names: Vec<&str> = walk.calls.iter().chain(&recorded).map(|c| c.name.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    for name in names {
        let count = |list: &[Call]| list.iter().filter(|c| c.name == name).count();
        let left = |list: &[Call], at: &[usize]| at.iter().filter(|&&i| list[i].name == name).count();
        report.calls.push(format!(
            "{name:<10} recorded {:>3} reference {:>3} unmatched {} : {}",
            count(&recorded),
            count(&walk.calls),
            left(&recorded, &extra) + left(&walk.calls, &missing),
            counterpart(name)
        ));
    }
    let renderer_calls = |list: &[Call]| list.iter().filter(|c| c.name != "slot6d5640").count();
    report.calls.push(format!(
        "total: {} renderer calls recorded, {} in the reference; {} other stub calls",
        renderer_calls(&recorded),
        renderer_calls(&walk.calls),
        recorded.len() - renderer_calls(&recorded)
    ));
    for &i in &extra {
        report.unmatched.push(format!("recorded call {i} is not the reference's: {}", recorded[i].describe()));
    }
    for &i in &missing {
        report.unmatched.push(format!("reference call {i} was not recorded: {}", walk.calls[i].describe()));
    }
    for line in &walk.wrong_scales {
        report.unmatched.push(line.clone());
    }
    if !report.unmatched.is_empty() {
        report.skipped.push("the whole comparison with the port: the recording is not the exe's run over this capture".into());
        return Ok(report);
    }
    // From here the recording and the reference are the same calls, argument for argument.

    let begin = begin.ok_or("no BeginDisplay")?;
    report.check(
        Source::Player,
        [3, 4, 5, 6].map(|i| begin.word(i).map(f32::from_bits)) == stage.map(Ok),
        "BeginDisplay frame rectangle against the file's stage".into(),
        format!("port {stage:?}"),
    );
    let ours = def.background.map(|[r, g, b, _]| u32::from_le_bytes([b, g, r, 0]));
    report.check(
        Source::Player,
        ours == Some(background & 0x00FF_FFFF),
        "background colour, red green blue".into(),
        format!("exe {background:08x} port {ours:?}"),
    );
    report.skipped.push(format!("background alpha: the exe passes {:02x}, set by its host; the file has none", background >> 24));
    let view = |at: usize| i32::from_le_bytes([viewport[at], viewport[at + 1], viewport[at + 2], viewport[at + 3]]);
    report.skipped.push(format!(
        "viewport: the player's draw list has none, the engine's widget places it. exe left {} top {} width {} height {}",
        view(8),
        view(12),
        view(16),
        view(20)
    ));
    let screen = view(16) as f32 / (stage[1] - stage[0]);

    let mut player = Player::new(Movie::new(def.clone())?)?;
    let root_clip = player.movie.root;
    // The meshes are cached in the movie, so a shape's parts are at the same address before and after the write.
    let held = player.movie.draw_of(root_clip)?;
    let held: Vec<(usize, [u32; 6])> = draws(&held).iter().map(|d| (d.parts.as_ptr() as usize, matrix_bits(&d.matrix))).collect();
    let mut state = Put::default();
    put(&mem, &mut player.movie, &def, root_clip, &level, &[], &mut state)?;
    report.info.push(format!(
        "state: {} objects in the capture; the port held {} of them already, {} were written, {} clips made, {} drawings read",
        state.objects,
        state.already,
        state.written.len(),
        state.made,
        state.drawings
    ));
    for line in &state.written {
        report.info.push(format!("state written: {line}"));
    }
    for path in &state.hidden {
        report.skipped.push(format!("the insides of the hidden clip at {path:?}: neither side draws them"));
    }
    if !player.missing.is_empty() {
        report.info.push(format!("the port's load left methods missing: {:?}", player.missing));
    }
    let before = Before { draws: held, written: state.matrices.clone() };

    let port = port_events(&mut player.movie, &def, &state.leaves)?;
    let exe = walk.events;
    let file_only = |events: &[Event]| {
        events.iter().filter(|e| !matches!(e, Event::Group(g) if g.character.is_none())).map(kind).collect::<Vec<_>>()
    };
    let shape = |events: &[Event]| events.iter().map(kind).collect::<Vec<_>>();
    report.check(
        Source::Player,
        file_only(&exe) == file_only(&port),
        format!("order of masks and the file's drawn objects ({} steps)", file_only(&exe).len()),
        format!("exe {:?} port {:?}", file_only(&exe), file_only(&port)),
    );
    report.check(
        Source::Dump,
        shape(&exe) == shape(&port),
        format!("order with the drawing the tool made in it ({} steps)", shape(&exe).len()),
        format!("exe {:?} port {:?}", shape(&exe), shape(&port)),
    );
    for event in &exe {
        let Event::Group(group) = event else { continue };
        match port.iter().find_map(|e| match e {
            Event::Group(p) if p.path == group.path && p.character == group.character => Some(p),
            _ => None,
        }) {
            Some(theirs) => compare_groups(&mut report, &before, group, theirs, screen),
            None => report.check(Source::Player, false, group.name(), "the exe draws it, the port does not".into()),
        }
    }
    for event in &port {
        let Event::Group(group) = event else { continue };
        if !exe.iter().any(|e| matches!(e, Event::Group(x) if x.path == group.path && x.character == group.character)) {
            report.check(Source::Player, false, group.name(), "the port draws it, the exe does not".into());
        }
    }
    Ok(report)
}

// ---------------------------------------------------------------- edited copies

/// The calls of each mesh draw: from its `r44` to its `r48`.
fn draw_spans(calls: &[Call]) -> Vec<(usize, usize, u32)> {
    let mut out = Vec::new();
    let (mut start, mut colour) = (0, 0);
    for (i, c) in calls.iter().enumerate() {
        match c.name.as_str() {
            "r44" => start = i,
            "r58" => colour = c.word(1).unwrap_or(0),
            "r48" => out.push((start, i + 1, colour)),
            _ => {}
        }
    }
    out
}

fn nth(calls: &[Call], name: &str, n: usize) -> Result<usize, String> {
    calls.iter().enumerate().filter(|c| c.1.name == name).nth(n).map(|c| c.0).ok_or_else(|| format!("no {name} number {n}"))
}

fn flip(calls: &mut [Call], at: usize, arg: usize, byte: usize) -> Result<(), String> {
    let (word, bytes) = calls.get_mut(at).and_then(|c| c.args.get_mut(arg)).ok_or("no argument to edit")?;
    if bytes.is_empty() {
        *word.as_mut().ok_or("no word to edit")? ^= 1 << (8 * byte);
    } else {
        *bytes.get_mut(byte).ok_or("no byte to edit")? ^= 1;
    }
    Ok(())
}

fn flip_in(calls: &mut [Call], name: &str, arg: usize, byte: usize) -> Result<(), String> {
    let at = nth(calls, name, 0)?;
    flip(calls, at, arg, byte)
}

/// Each edit by name, applied to a copy of the recorded calls.
fn edits(calls: &[Call]) -> Result<Vec<(String, Vec<Call>)>, String> {
    let spans = draw_spans(calls);
    let last = *spans.last().ok_or("no draw to edit")?;
    let last_r3c = nth(calls, "r3c", spans.len() - 1)?;
    let mut out: Vec<(String, Vec<Call>)> = Vec::new();
    let mut add = |name: &str, edit: &dyn Fn(&mut Vec<Call>) -> Result<(), String>| -> Result<(), String> {
        let mut copy = calls.to_vec();
        edit(&mut copy)?;
        out.push((name.to_string(), copy));
        Ok(())
    };
    let remove = |c: &mut Vec<Call>, at: usize| {
        c.remove(at);
        Ok(())
    };
    add("remove_one_draw_call", &|c| remove(c, last_r3c))?;
    add("remove_one_draw", &|c| {
        c.drain(last.0..last.1);
        Ok(())
    })?;
    add("duplicate_one_draw", &|c| {
        let copy = c[last.0..last.1].to_vec();
        c.splice(last.1..last.1, copy);
        Ok(())
    })?;
    add("remove_all_but_one_draw_per_colour", &|c| {
        // The first three draws are the mask and the drawing; the rest are shape 4's.
        let mut kept = Vec::new();
        let mut doomed = Vec::new();
        for s in spans.iter().skip(3) {
            if kept.contains(&s.2) {
                doomed.push((s.0, s.1));
            } else {
                kept.push(s.2);
            }
        }
        // From the end, so that the earlier spans keep their places.
        for (from, to) in doomed.into_iter().rev() {
            c.drain(from..to);
        }
        Ok(())
    })?;
    add("swap_two_draws_of_one_colour", &|c| {
        let pair = spans
            .iter()
            .enumerate()
            .find_map(|(i, a)| spans.iter().skip(i + 1).find(|b| b.2 == a.2 && a.1 - a.0 == b.1 - b.0).map(|b| (*a, *b)))
            .ok_or("no two draws of one colour")?;
        let (a, b) = pair;
        for i in 0..a.1 - a.0 {
            c.swap(a.0 + i, b.0 + i);
        }
        Ok(())
    })?;
    add("change_min_index", &|c| flip(c, last_r3c, 2, 0))?;
    add("change_vertex_count", &|c| flip(c, last_r3c, 3, 0))?;
    add("change_triangle_count", &|c| flip(c, last_r3c, 5, 0))?;
    add("draw_past_index_buffer", &|c| flip(c, last_r3c, 5, 3))?;
    add("remove_first_colour_transform", &|c| remove(c, nth(c, "r24", 0)?))?;
    add("remove_second_colour_transform", &|c| remove(c, nth(c, "r24", 1)?))?;
    add("remove_repeated_matrices", &|c| {
        let mut seen: Vec<Vec<u8>> = Vec::new();
        let before = c.len();
        c.retain(|x| {
            let Some((_, bytes)) = x.args.get(1).filter(|_| x.name == "r1c") else { return true };
            let first = !seen.contains(bytes);
            if first {
                seen.push(bytes.clone());
            }
            first
        });
        if c.len() == before {
            return Err("no matrix is set twice".into());
        }
        Ok(())
    })?;
    add("remove_end_of_frame", &|c| remove(c, nth(c, "r18", 0)?))?;
    add("remove_state_calls", &|c| {
        c.retain(|x| x.name != "r44" && x.name != "r48");
        Ok(())
    })?;
    add("change_mask_begin_argument", &|c| flip_in(c, "r68", 1, 0))?;
    add("remove_mask_off", &|c| remove(c, nth(c, "r70", 0)?))?;
    add("remove_blend_pop", &|c| remove(c, nth(c, "r2c", 0)?))?;
    add("blend_mode_1", &|c| flip_in(c, "r28", 1, 0))?;
    for (i, word) in ["a", "c", "tx", "b", "d", "ty"].iter().enumerate() {
        add(&format!("one_bit_in_matrix_{word}"), &|c| flip_in(c, "r1c", 1, 4 * i))?;
    }
    add("one_bit_in_colour_transform", &|c| flip_in(c, "r24", 1, 0))?;
    add("one_bit_in_colour", &|c| flip_in(c, "r58", 1, 0))?;
    add("one_bit_in_frame_bound", &|c| flip_in(c, "r14", 4, 0))?;
    add("one_bit_in_viewport", &|c| flip_in(c, "r14", 2, 8))?;
    add("one_bit_in_background", &|c| flip_in(c, "r14", 1, 0))?;
    add("blend_mode_8", &|c| {
        let at = nth(c, "r28", 0)?;
        *c[at].args[1].0.as_mut().ok_or("no word")? = 8;
        Ok(())
    })?;
    Ok(out)
}

fn write_corrupted(vec: &Path, dir: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(vec).map_err(|e| format!("{}: {e}", vec.display()))?;
    let vectors = Vectors::parse(&text)?;
    let recorded = calls(&vectors)?;
    let eax = vectors.cases.first().and_then(|c| c.outputs.get(1)).ok_or("the case has no second output")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for (name, copy) in edits(&recorded)? {
        let mut bytes = (copy.len() as u32).to_le_bytes().to_vec();
        for call in &copy {
            bytes.extend(call.stub.to_le_bytes());
            bytes.extend(call.ret.to_le_bytes());
            for (word, behind) in &call.args {
                bytes.extend(word.ok_or("a recorded call has every word")?.to_le_bytes());
                bytes.extend(behind);
            }
        }
        let mut out = String::new();
        for line in text.lines() {
            if line.starts_with('#') {
                out.push_str(line);
            } else {
                let mut fields: Vec<&str> = line.split('\t').collect();
                let outputs = format!("{},{}", encode_hex(&bytes), encode_hex(eax));
                *fields.last_mut().ok_or("an empty row")? = &outputs;
                out.push_str(&fields.join("\t"));
            }
            out.push('\n');
        }
        let path = dir.join(format!("{name}.vec"));
        std::fs::write(&path, out).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("{name}: {} calls", copy.len());
    }
    Ok(())
}
