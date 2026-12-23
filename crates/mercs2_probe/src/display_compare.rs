//! `gfx-display-compare`: the exe's `GFxMovieRoot::Display` (`0x007CAD70`) against the port's draw list, for one movie
//! in the state a memory capture holds.
//!
//! Usage:
//!   mercs2_probe gfx-display-compare <exe.vec> <capture.dmp> <movie.gfx> <0xMovieRoot>
//!   mercs2_probe gfx-display-compare --self-test <exe.vec> <capture.dmp> <movie.gfx> <0xMovieRoot>
//!   mercs2_probe gfx-display-compare --write-corrupted <dir> <exe.vec>
//!
//! `<exe.vec>` is what `fn-vectors` wrote for `0x007CAD70` with the renderer's methods (vtable `0x00BAD188`) as
//! recording stubs named `rXX` (`XX` the vtable offset), `r14` recording 28 bytes behind its viewport, `r1c` 24 behind
//! its matrix and `r24` 32 behind its colour transform, and `slot6d5640` standing for a shape instance's blend mode.
//!
//! Two comparisons are made. First every recorded call, in order and argument by argument, against the calls the exe's
//! display walk makes for the objects and mesh sets the capture holds ([`Walk`]). That side is built from the dump's
//! words with this file's own arithmetic, nothing of the port's, so it says that the recording is whole, not anything
//! about the port. A call that is added, missing, moved or changed there ends the run with exit 1. Then the port's draw
//! list against those calls: each draw's matrix, colour and the area it covers ([`cover`]).
//!
//! The port's side is the player (`mercs2_gfx`) loaded with `<movie.gfx>`, then given what the capture's live objects
//! hold: each object's matrix, colour transform, visibility and blend mode, each clip a script made, and each drawing
//! API path. Every placement is written, whatever the port held, so no placement value is evidence that the port loads
//! it. Each compared item carries where the port's value comes from ([`Source`]), decided by what is written and what
//! the capture's objects hold, not by what the port held or drew.
//!
//! `--self-test` damages the port's list in memory and fails unless every damage is reported. `--write-corrupted`
//! writes copies of `<exe.vec>`, each with one edit to the recorded calls.
//!
//! Exit: 0 the recording is the reference's and every compared item agrees, 1 it is not or one differs (`--self-test`:
//! a damage went unreported), 2 the comparison could not be made.

use crate::dump::{Capture, Mem};
use mercs2_engine::gfx::avm::Player;
use mercs2_engine::gfx::stage::{Child, ClipId, Draw, Drawing, Item, Movie, Node};
use mercs2_engine::gfx::tess::Paint;
use mercs2_formats::fn_vectors::{encode_hex, End, Vectors};
use mercs2_formats::gfx_def::{Character, Cxform, Fill, Line, Matrix, MovieDef};
use rayon::prelude::*;
use std::collections::HashMap;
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
/// Bounds on what a capture or a vectors file may make this tool walk or size.
const MAX_CHILDREN: u32 = 1024;
const MAX_NEST: usize = 16;
const MAX_EDGES: u32 = 4096;
const MAX_VERTICES: u32 = 0xFFFF;
const MAX_INDICES: u32 = 0x3_0000;
const MAX_STYLES: u32 = 4096;
const MAX_CALLS: usize = 4096;
/// The most cells a side of a coverage grid, and the cells a grid has per tolerance when the shape is small.
const MAX_SIDE: f32 = 8192.0;
const CELLS_PER_TOLERANCE: f32 = 8.0;
const IDENTITY: [f32; 6] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];

pub fn run(args: &[String]) -> i32 {
    let compare = |vec: &str, dmp: &str, movie: &str, root: &str, self_test: bool| {
        u32::from_str_radix(root.trim_start_matches("0x"), 16)
            .map_err(|e| format!("movie root {root:?}: {e}"))
            .and_then(|root| compare(Path::new(vec), Path::new(dmp), Path::new(movie), root, self_test))
    };
    let outcome = match args {
        [flag, dir, vec] if flag == "--write-corrupted" => write_corrupted(Path::new(vec), Path::new(dir)).map(|()| 0),
        [flag, vec, dmp, movie, root] if flag == "--self-test" => compare(vec, dmp, movie, root, true),
        [vec, dmp, movie, root] => compare(vec, dmp, movie, root, false),
        _ => Err("usage: mercs2_probe gfx-display-compare [--self-test] <exe.vec> <capture.dmp> <movie.gfx> <0xMovieRoot> | \
                  --write-corrupted <dir> <exe.vec>"
            .to_string()),
    };
    outcome.unwrap_or_else(|e| {
        eprintln!("gfx-display-compare: could not compare: {e}");
        2
    })
}

// ---------------------------------------------------------------- the report

/// Where the port's side of a compared item comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    /// (a) The port's player computes it from the movie file: no value behind it was written.
    Player,
    /// (b) The port composes it from values of which some were written from the dump.
    Composed,
    /// (c) A written value passed through, or what the tool itself built from the dump.
    Dump,
    /// (d) Identity or a default in every object behind it in the capture.
    Identity,
}

impl Source {
    const ALL: [(Source, &'static str); 4] = [
        (Source::Player, "(a) computed by the port from the movie file"),
        (Source::Composed, "(b) composed by the port from values written from the dump"),
        (Source::Dump, "(c) a written value passed through, or built by the tool"),
        (Source::Identity, "(d) identity or default in the capture"),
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

struct Judged {
    source: Source,
    same: bool,
    name: String,
    detail: String,
    /// For a coverage item, the cells beyond the allowed distance, both sides together.
    beyond: usize,
    /// The same answer at half the allowed distance, which is what the exe's curve flattening explains.
    same_at_half: bool,
}

/// Differences whose cause has been read, by a part of the item's name. They are differences all the same.
const KNOWN: [(&str, &str); 2] = [
    ("stroke matrix translation", "the exe adds 5.0 / pixel scale to a stroke matrix (0x80916D, 0x8092C0); the port has one matrix"),
    ("(fill style with no exe triangle)", "the exe's mesh record for this style holds 0 indices; why is inferred, not read"),
];

/// What the counts do not say, printed under them.
const LIMITS: [&str; 4] = [
    "every placement (matrix, colour transform, visibility, blend), the zone clip and its drawing are written into the port from the dump: a port that loads a placement wrongly passes",
    "a coverage item that agrees does so only to the allowed distance, about 1 screen pixel on this frame's roads",
    "one frame of one movie: no Advance, text, gradient, bitmap or pixel",
    "this does not show that the port's player covers the exe's",
];

#[derive(Default)]
struct Report {
    items: Vec<Judged>,
    calls: Vec<String>,
    unmatched: Vec<String>,
    skipped: Vec<String>,
    info: Vec<String>,
}

impl Report {
    fn check(&mut self, source: Source, same: bool, name: String, detail: String) {
        self.items.push(Judged { source, same, name, detail, beyond: 0, same_at_half: same });
    }

    /// `beyond` is the cells past the allowed distance and past half of it.
    fn check_cover(&mut self, source: Source, (beyond, past_half): (usize, usize), name: String, detail: String) {
        self.items.push(Judged { source, same: beyond == 0, name, detail, beyond, same_at_half: past_half == 0 });
    }

    fn differs(&self) -> bool {
        !self.unmatched.is_empty() || self.items.iter().any(|i| !i.same)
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
        let mut known = 0;
        for item in &self.items {
            println!("{} ({}) {}: {}", if item.same { "equal    " } else { "DIFFERENT" }, item.source.letter(), item.name, item.detail);
            if let Some((_, why)) = KNOWN.iter().find(|k| !item.same && item.name.contains(k.0)) {
                known += 1;
                println!("              known: {why}");
            }
        }
        for line in &self.skipped {
            println!("SKIPPED   {line}");
        }
        println!("[gfx-display-compare] unmatched calls {}", self.unmatched.len());
        for (source, what) in Source::ALL {
            let of = |same| self.items.iter().filter(|i| i.source == source && i.same == same).count();
            println!("[gfx-display-compare] {what}: equal {} different {}", of(true), of(false));
        }
        let evidence = |same| self.items.iter().filter(|i| i.source == Source::Player && i.same == same).count();
        println!(
            "[gfx-display-compare] EVIDENCE ABOUT THE PORT, (a) only: equal {} different {}; different of all kinds {} (known cause {known}); skipped and named {}",
            evidence(true),
            evidence(false),
            self.items.iter().filter(|i| !i.same).count(),
            self.skipped.len()
        );
        let at_half = |same| self.items.iter().filter(|i| i.source == Source::Player && i.same_at_half == same).count();
        println!(
            "[gfx-display-compare] the same at half the allowed distance, which is what the exe's curve flattening explains: (a) equal {} different {}",
            at_half(true),
            at_half(false)
        );
        for limit in LIMITS {
            println!("[gfx-display-compare] LIMIT: {limit}");
        }
        i32::from(self.differs())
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

/// One object on the way down to something that draws: the placement the capture holds, which [`put`] writes into
/// the port's object whatever the port held. So no value of a placement is evidence that the port loads it.
#[derive(Clone, Copy)]
struct Link {
    matrix: [f32; 6],
    cxform: [f32; 8],
    blend: u32,
}

/// Where a value of a chain comes from, given which links hold something other than identity or a default for it:
/// none, one written value passed through, or several the port composes.
fn written_source(chain: &[Link], holds: impl Fn(&Link) -> bool) -> Source {
    match chain.iter().filter(|l| holds(l)).count() {
        0 => Source::Identity,
        1 => Source::Dump,
        _ => Source::Composed,
    }
}

fn linear_source(chain: &[Link]) -> Source {
    written_source(chain, |l| [l.matrix[0], l.matrix[1], l.matrix[3], l.matrix[4]] != [1.0, 0.0, 0.0, 1.0])
}

/// Each link's own translation, and the linear parts above it that scale it.
fn translation_source(chain: &[Link]) -> Source {
    let moves = |l: &Link| [l.matrix[2], l.matrix[5]] != [0.0, 0.0];
    let scaled = chain.iter().enumerate().any(|(i, l)| {
        moves(l) && chain[..i].iter().any(|p| [p.matrix[0], p.matrix[1], p.matrix[3], p.matrix[4]] != [1.0, 0.0, 0.0, 1.0])
    });
    if scaled {
        Source::Composed
    } else {
        written_source(chain, moves)
    }
}

#[derive(Default)]
struct Put {
    objects: u32,
    already: u32,
    written: Vec<String>,
    made: u32,
    drawings: u32,
    hidden: Vec<Vec<i32>>,
    /// Where the port's clips do not hold what the capture's do.
    problems: Vec<String>,
    /// Each thing that draws, by the depths down to it: the clip and depth of a shape, or a clip's drawing.
    leaves: Vec<Leafed>,
}

#[derive(Clone)]
struct Leafed {
    path: Vec<i32>,
    chain: Vec<Link>,
    leaf: Leaf,
}

#[derive(Clone, Copy)]
enum Leaf {
    Shape { clip: ClipId, depth: i32, character: u16 },
    Drawing { clip: ClipId },
}

fn child_of(movie: &mut Movie, clip: ClipId, depth: i32) -> Result<&mut Child, String> {
    movie.clip_mut(clip)?.children.get_mut(&depth).ok_or_else(|| format!("clip {clip} has no child at depth {depth}"))
}

/// Where a clip stands: the depths down to it and the objects they are.
#[derive(Clone, Default)]
struct Place {
    path: Vec<i32>,
    chain: Vec<Link>,
}

/// Write `want`'s children and drawing into the port's `clip`, which must be the same clip.
fn put(mem: &Mem, movie: &mut Movie, def: &MovieDef, clip: ClipId, want: &Obj, at: &Place, out: &mut Put) -> Result<(), String> {
    if want.drawing != 0 {
        let read = drawing_path(mem, want.drawing)?;
        movie.clip_mut(clip)?.drawing = Some(draw_path(&read));
        out.drawings += 1;
        if want.visible {
            out.leaves.push(Leafed { path: at.path.clone(), chain: at.chain.clone(), leaf: Leaf::Drawing { clip } });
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
                out.problems.push(format!("{:?}: the capture has character {} at depth {depth}, the port's clip nothing", at.path, obj.character));
                continue;
            }
            movie.empty_child(clip, "", depth)?;
            out.made += 1;
        }
        let child = child_of(movie, clip, depth)?;
        if obj.character < 0x1_0000 && u32::from(child.character) != obj.character {
            out.problems.push(format!("{:?} depth {depth}: the capture has character {}, the port {}", at.path, obj.character, child.character));
            continue;
        }
        if child.clip_depth != obj.clip_depth {
            out.problems.push(format!("{:?} depth {depth}: clip depth {} in the capture, {} in the port", at.path, obj.clip_depth, child.clip_depth));
        }
        let matrix = matrix_of(obj.matrix);
        let cxform = cxform_of(obj.cxform);
        let blend = u8::try_from(obj.blend).map_err(|_| format!("object 0x{:08X}: blend mode {}", obj.va, obj.blend))?;
        let (held, set) = (matrix_bits(&child.matrix), matrix_bits(&matrix));
        let link = Link { matrix: obj.matrix, cxform: obj.cxform, blend: obj.blend };
        let mut changed = Vec::new();
        if held != set {
            changed.push(format!("matrix {:?} -> {:?}", floats_of(held), floats_of(set)));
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
        let mut here = at.clone();
        here.path.push(depth);
        here.chain.push(link);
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
                    out.hidden.push(here.path);
                }
            }
            (Node::Shape, false) => {
                let character = u16::try_from(obj.character).map_err(|_| format!("shape character {}", obj.character))?;
                shape_is_the_captures(mem, def, character, obj.va)?;
                out.leaves.push(Leafed { path: here.path, chain: here.chain, leaf: Leaf::Shape { clip, depth, character } });
            }
            (node, _) => out.problems.push(format!("{:?}: the port holds {node:?} where the capture holds object 0x{:08X}", here.path, obj.va)),
        }
    }
    let extra: Vec<i32> = movie.clip(clip)?.children.keys().copied().filter(|d| !listed.contains(d)).collect();
    if !extra.is_empty() {
        out.problems.push(format!("{:?}: the port's clip holds depths {extra:?} that the capture does not", at.path));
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

type Tri = [[f32; 2]; 3];

/// One draw (the exe's mesh record or stroke record, the port's part), in the shape's own twips.
#[derive(Clone, Default)]
struct Piece {
    argb: u32,
    tris: Vec<Tri>,
}

/// What one object draws on the exe's side.
#[derive(Default)]
struct Group {
    path: Vec<i32>,
    character: Option<u16>,
    matrices: Vec<(bool, [u32; 6])>,
    cxform: [u32; 8],
    blend: u8,
    /// In draw order; a mesh record with no index is a piece with no triangle.
    pieces: Vec<(bool, Piece)>,
    /// The exe's mesh set, the factor `0x8093B0` computes for it and the flattening tolerance it was built with.
    set: u32,
    scale: f32,
    tolerance: f32,
}

impl Group {
    fn name(&self) -> String {
        name_of(&self.path, self.character)
    }
}

fn name_of(path: &[i32], character: Option<u16>) -> String {
    let what = character.map_or("drawing".to_string(), |c| format!("shape {c}"));
    format!("{what} at {path:?}")
}

enum Event {
    MaskBegin,
    MaskEnd,
    MaskOff,
    Group(Group),
}

/// What the port draws for one object.
#[derive(Clone)]
struct PortGroup {
    /// `None` for a draw no object of the capture accounts for.
    path: Option<Vec<i32>>,
    character: Option<u16>,
    matrix: [u32; 6],
    cxform: [u32; 8],
    blend: u8,
    pieces: Vec<Piece>,
}

#[derive(Clone)]
enum PortEvent {
    MaskBegin,
    MaskEnd,
    MaskOff,
    Group(PortGroup),
}

fn kind(e: &Event) -> String {
    match e {
        Event::MaskBegin => "mask begin".into(),
        Event::MaskEnd => "mask end".into(),
        Event::MaskOff => "mask off".into(),
        Event::Group(g) => g.name(),
    }
}

fn port_kind(e: &PortEvent) -> String {
    match e {
        PortEvent::MaskBegin => "mask begin".into(),
        PortEvent::MaskEnd => "mask end".into(),
        PortEvent::MaskOff => "mask off".into(),
        PortEvent::Group(g) => g.path.as_ref().map_or("a draw of no object".into(), |p| name_of(p, g.character)),
    }
}

// ---------------------------------------------------------------- the reference: the exe's walk over the capture

/// `0x77CD90`: a child's matrix under its parent's, both `[a c tx b d ty]`.
fn compose(p: [f32; 6], c: [f32; 6]) -> [f32; 6] {
    [
        c[0] * p[0] + c[3] * p[1],
        c[1] * p[0] + c[4] * p[1],
        c[2] * p[0] + c[5] * p[1] + p[2],
        c[0] * p[3] + c[3] * p[4],
        c[1] * p[3] + c[4] * p[4],
        c[2] * p[3] + c[5] * p[4] + p[5],
    ]
}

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
    fn list(&mut self, children: &[Obj], world: [f32; 6], cxform: [f32; 8], mode: u8, path: &[i32]) -> Result<(), String> {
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

    fn visit(&mut self, obj: &Obj, parent: [f32; 6], over: [f32; 8], mode: u8, path: &[i32], masking: bool) -> Result<(), String> {
        let world = compose(parent, obj.matrix);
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
    fn set(&mut self, shape: u32, w: [f32; 6], cxform: [f32; 8], mode: u8, path: &[i32], character: Option<u16>) -> Result<(), String> {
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
        let fill = [
            w[0] * k + w[1] * 0.0,
            w[1] * k + w[0] * 0.0,
            w[0] * 0.0 + w[1] * 0.0 + w[2],
            w[3] * k + w[4] * 0.0,
            w[4] * k + w[3] * 0.0,
            w[3] * 0.0 + w[4] * 0.0 + w[5],
        ];
        // `0x80916D`: strokes move by 5.0 over the pixel scale.
        let offset = 5.0 / self.pixel;
        let stroke = [fill[0], fill[1], fill[2] + offset, fill[3], fill[4], fill[5] + offset];
        let bytes = |m: &[f32]| (None, m.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
        let mut group = Group {
            path: path.to_vec(),
            character,
            cxform: cxform.map(f32::to_bits),
            blend: mode,
            set,
            scale: k,
            // `0x7F4A10` flattens a curve with `[0x00BBC7EC]` (0.25) of the word it was given, which `0x7F3CA3` and
            // `0x7F3D17` also store at `set+0x08`.
            tolerance: f32_at(mem, set + 0x08)? * f32_at(mem, 0x00BB_C7EC)?,
            ..Group::default()
        };
        if !(group.tolerance > 0.0 && group.tolerance.is_finite()) {
            return Err(format!("set 0x{set:08X}: flattening tolerance {}", group.tolerance));
        }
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
                let argb = mem.u32(fill_styles + 0x2C * style + 8)?;
                let tris = self.mesh(mesh, (buffer.0, range.0, range.1), argb, k)?;
                group.pieces.push((false, Piece { argb, tris }));
            }
            if lines == 0 {
                continue;
            }
            self.method("r1c", 0x0080_92E9, vec![bytes(&stroke)])?;
            if !group.matrices.contains(&(true, stroke.map(f32::to_bits))) {
                group.matrices.push((true, stroke.map(f32::to_bits)));
            }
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
                let argb = mem.u32(line_styles + 0x18 * style + 8)?;
                let buffer = (mem.u32(record + 0x44)?, mem.u32(record + 0x3C)?);
                let mut tris = Vec::new();
                if buffer.1 != 0 {
                    let format = mem.u32(mem.u32(record + 0x48)?)?;
                    self.method("r30", 0x0080_8C47, vec![word(buffer.0), word(buffer.1), word(format), STACK])?;
                    tris = self.mesh(mem.u32(record + 0x24)?, (buffer.0, 0, buffer.1), argb, k)?;
                }
                group.pieces.push((true, Piece { argb, tris }));
            }
            fresh = true;
        }
        self.method("r30", 0x0080_938E, vec![word(0), word(0), word(0), word(0)])?;
        self.method("r34", 0x0080_939B, vec![word(0), word(0), word(0), word(0)])?;
        self.events.push(Event::Group(group));
        Ok(())
    }

    /// `0x807390`: one mesh record (`+0x14` indices, `+0x18` of them) over `count` of the vertices from `base`. Draws
    /// nothing when it has no index. Its triangles, scaled back to the shape's twips by `k`.
    fn mesh(&mut self, mesh: u32, (vertices, base, count): (u32, u32, u32), colour: u32, k: f32) -> Result<Vec<Tri>, String> {
        let mem = self.mem;
        let indices = bounded(mem, mesh + 0x18, MAX_INDICES)?;
        if indices == 0 {
            return Ok(Vec::new());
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
        let bytes = mem.read(vertices + 4 * base, 4 * count as usize)?;
        let mut corners = Vec::new();
        for &i in mem.read(list, 2 * indices as usize)?.as_chunks::<2>().0 {
            let i = usize::from(u16::from_le_bytes(i));
            let v = bytes.get(4 * i..4 * i + 4).ok_or_else(|| format!("mesh 0x{mesh:08X}: an index past its vertices"))?;
            corners.push([f32::from(i16::from_le_bytes([v[0], v[1]])) * k, f32::from(i16::from_le_bytes([v[2], v[3]])) * k]);
        }
        Ok(corners.as_chunks::<3>().0.to_vec())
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

/// A draw's parts as triangles; a paint that is not solid gets the colour 0, which no exe draw here has.
fn pieces(d: &Draw) -> Result<Vec<Piece>, String> {
    d.parts
        .iter()
        .map(|part| {
            let argb = match part.paint {
                Paint::Solid([r, g, b, a]) => u32::from_le_bytes([b, g, r, a]),
                _ => 0,
            };
            let at = |i: &u32| part.vertices.get(*i as usize).copied().ok_or("an index past the port's vertices");
            let tris: Result<Vec<Tri>, &str> = part.indices.as_chunks::<3>().0.iter().map(|[a, b, c]| Ok([at(a)?, at(b)?, at(c)?])).collect();
            Ok(Piece { argb, tris: tris? })
        })
        .collect()
}

/// The port's draw list, each draw given to the object whose hiding takes it away.
fn port_events(movie: &mut Movie, leaves: &[Leafed]) -> Result<Vec<PortEvent>, String> {
    let root = movie.root;
    let full = movie.draw_of(root)?;
    let all = draws(&full);
    let mut owner: Vec<Option<usize>> = vec![None; all.len()];
    for (n, leafed) in leaves.iter().enumerate() {
        let less = match leafed.leaf {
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
        // An object the port draws nothing for owns nothing: the comparison finds it missing.
        if less.len() < all.len() {
            let at = (0..less.len()).find(|&i| !same_draw(all[i], less[i])).unwrap_or(less.len());
            owner[at] = Some(n);
        }
    }
    let mut events = Vec::new();
    let mut next = 0;
    for item in &full {
        match item {
            Item::MaskBegin => events.push(PortEvent::MaskBegin),
            Item::MaskEnd => events.push(PortEvent::MaskEnd),
            Item::MaskPop(_) => events.push(PortEvent::MaskOff),
            Item::Draw(d) => {
                let leafed = owner[next].map(|n| &leaves[n]);
                next += 1;
                events.push(PortEvent::Group(PortGroup {
                    path: leafed.map(|l| l.path.clone()),
                    character: leafed.and_then(|l| if let Leaf::Shape { character, .. } = l.leaf { Some(character) } else { None }),
                    matrix: matrix_bits(&d.matrix),
                    cxform: cxform_bits(&d.cxform),
                    blend: d.blend,
                    pieces: pieces(d)?,
                }));
            }
        }
    }
    Ok(events)
}

// ---------------------------------------------------------------- the area two triangle sets cover

/// A grid of cells, one bit each; a cell is covered when its centre is in a triangle.
struct Grid {
    width: usize,
    height: usize,
    stride: usize,
    bits: Vec<u64>,
}

impl Grid {
    fn raster(tris: &[Tri], origin: [f32; 2], cell: f32, width: usize, height: usize) -> Grid {
        let stride = width.div_ceil(64);
        let mut grid = Grid { width, height, stride, bits: vec![0; stride * height] };
        for t in tris {
            // Vertices in cell units, a cell's centre at a whole number.
            let p = t.map(|[x, y]| [f64::from(x - origin[0]) / f64::from(cell) - 0.5, f64::from(y - origin[1]) / f64::from(cell) - 0.5]);
            let low = p.iter().map(|p| p[1]).fold(f64::MAX, f64::min).ceil().max(0.0) as usize;
            let high = p.iter().map(|p| p[1]).fold(f64::MIN, f64::max).floor();
            if high < 0.0 {
                continue;
            }
            for row in low..=(high as usize).min(height.saturating_sub(1)) {
                let y = row as f64;
                let (mut x0, mut x1) = (f64::MAX, f64::MIN);
                for (u, v) in [(p[0], p[1]), (p[1], p[2]), (p[2], p[0])] {
                    if (u[1] - y) * (v[1] - y) > 0.0 {
                        continue;
                    }
                    let ends = if u[1] == v[1] { [u[0], v[0]] } else { [u[0] + (v[0] - u[0]) * (y - u[1]) / (v[1] - u[1]); 2] };
                    for x in ends {
                        (x0, x1) = (x0.min(x), x1.max(x));
                    }
                }
                let (from, to) = (x0.ceil().max(0.0), x1.floor().min(width as f64 - 1.0));
                if from <= to {
                    grid.set(row, from as usize, to as usize);
                }
            }
        }
        grid
    }

    fn set(&mut self, row: usize, from: usize, to: usize) {
        for word in from / 64..=to / 64 {
            let mut mask = u64::MAX;
            if word == from / 64 {
                mask &= u64::MAX << (from % 64);
            }
            if word == to / 64 {
                mask &= u64::MAX >> (63 - to % 64);
            }
            self.bits[row * self.stride + word] |= mask;
        }
    }

    fn has(&self, x: usize, y: usize) -> bool {
        self.bits[y * self.stride + x / 64] >> (x % 64) & 1 != 0
    }

    /// The cells covered here and not in `other`.
    fn only(&self, other: &Grid) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for (i, (a, b)) in self.bits.iter().zip(&other.bits).enumerate() {
            let mut left = a & !b;
            while left != 0 {
                out.push(((i % self.stride) * 64 + left.trailing_zeros() as usize, i / self.stride));
                left &= left - 1;
            }
        }
        out
    }

    /// The exact distance, in cells, from each of `cells` (in row order) to the nearest cell whose coverage is
    /// `covered`: the two-pass transform of Meijster, Roerdink and Hesselink. Infinite when there is none.
    fn distances(&self, covered: bool, cells: &[(usize, usize)]) -> Vec<f32> {
        if cells.is_empty() {
            return Vec::new();
        }
        let (w, h) = (self.width, self.height);
        // Down and up each column: the distance to the nearest such cell of the column.
        let mut column = vec![u16::MAX; w * h];
        for x in 0..w {
            let mut run = u16::MAX;
            for y in 0..h {
                run = if self.has(x, y) == covered { 0 } else { run.saturating_add(1) };
                column[y * w + x] = run;
            }
            let mut run = u16::MAX;
            for y in (0..h).rev() {
                run = if self.has(x, y) == covered { 0 } else { run.saturating_add(1) };
                column[y * w + x] = column[y * w + x].min(run);
            }
        }
        // Along each asked row: the lower envelope of the parabolas (x - site)^2 + column(site)^2.
        let mut out = Vec::with_capacity(cells.len());
        let (mut sites, mut starts): (Vec<usize>, Vec<f64>) = (Vec::new(), Vec::new());
        let (mut row, mut next) = (usize::MAX, 0);
        for &(x, y) in cells {
            let height = |i: usize| f64::from(column[y * w + i]).powi(2);
            if y != row {
                (row, next) = (y, 0);
                sites.clear();
                starts.clear();
                for i in (0..w).filter(|&i| column[y * w + i] != u16::MAX) {
                    let mut from = f64::MIN;
                    while let Some(&j) = sites.last() {
                        from = (height(i) - height(j) + (i * i) as f64 - (j * j) as f64) / (2.0 * (i - j) as f64);
                        if from > starts[starts.len() - 1] {
                            break;
                        }
                        sites.pop();
                        starts.pop();
                        from = f64::MIN;
                    }
                    sites.push(i);
                    starts.push(from);
                }
            }
            while next + 1 < sites.len() && starts[next + 1] <= x as f64 {
                next += 1;
            }
            out.push(sites.get(next).map_or(f32::INFINITY, |&s| ((x as f64 - s as f64).powi(2) + height(s)).sqrt() as f32));
        }
        out
    }
}

/// How two triangle sets cover the same ground.
#[derive(Clone, Copy)]
struct Cover {
    cell: f32,
    /// For the exe's cells and then the port's: all of them, those the other set lacks, and of those the ones farther
    /// than the tolerance from the other set or from their own set's outline; the farthest from each, in twips.
    sides: [Side; 2],
}

#[derive(Clone, Copy)]
struct Side {
    cells: usize,
    only: usize,
    beyond: usize,
    beyond_half: usize,
    from_other: f32,
    from_outline: f32,
}

/// Rasterize both sets on one grid over their joint box. Two flattenings of one outline within `tolerance` of its
/// curves differ only in cells within `tolerance` of both outlines: a cell only one set covers is allowed when it is
/// that near the other set and that near its own set's outline, and counted as beyond otherwise. So a missing
/// triangle deep inside a set is beyond however small it is, unless it is within `tolerance` of covered cells and of
/// the outline both.
fn cover(exe: &[Tri], port: &[Tri], tolerance: f32) -> Result<Cover, String> {
    let points = || exe.iter().chain(port).flatten();
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for p in points() {
        for i in 0..2 {
            (lo[i], hi[i]) = (lo[i].min(p[i]), hi[i].max(p[i]));
        }
    }
    let extent = (hi[0] - lo[0]).max(hi[1] - lo[1]);
    if !extent.is_finite() || extent < 0.0 {
        return Err("a draw with no finite point".into());
    }
    let cell = (tolerance / CELLS_PER_TOLERANCE).max(extent / MAX_SIDE);
    // A margin wider than the tolerance, so that every set has cells outside it.
    let margin = (tolerance / cell).ceil() as usize + 2;
    let origin = [lo[0] - margin as f32 * cell, lo[1] - margin as f32 * cell];
    let size = |i: usize| ((hi[i] - lo[i]) / cell).ceil() as usize + 2 * margin + 1;
    let (width, height) = (size(0), size(1));
    if width.max(height) > MAX_SIDE as usize + 2 * margin + 2 {
        return Err(format!("a grid of {width} by {height} cells is past the bound"));
    }
    let grids = [exe, port].map(|tris| Grid::raster(tris, origin, cell, width, height));
    let sides = [(0, 1), (1, 0)].map(|(mine, theirs)| {
        let only = grids[mine].only(&grids[theirs]);
        let other = grids[theirs].distances(true, &only);
        let outline = grids[mine].distances(false, &only);
        let far = |d: &[f32]| d.iter().fold(0.0f32, |m, &d| m.max(d)) * cell;
        let beyond = |allowed: f32| other.iter().zip(&outline).filter(|(&a, &b)| a * cell > allowed || b * cell > allowed).count();
        Side {
            cells: grids[mine].bits.iter().map(|w| w.count_ones() as usize).sum(),
            only: only.len(),
            beyond: beyond(tolerance),
            beyond_half: beyond(tolerance / 2.0),
            from_other: far(&other),
            from_outline: far(&outline),
        }
    });
    Ok(Cover { cell, sides })
}

/// Covers already computed, by the exe's piece and the port's triangles: the self test compares many times.
#[derive(Default)]
struct Covers(HashMap<(usize, usize, u64), Result<Cover, String>>);

fn key_of(group: usize, piece: usize, tris: &[Tri]) -> (usize, usize, u64) {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for v in tris.iter().flatten().flatten() {
        v.to_bits().hash(&mut h);
    }
    (group, piece, h.finish())
}

// ---------------------------------------------------------------- the comparison

/// What the port's list is compared against.
struct Exe {
    events: Vec<Event>,
    /// Each object's chain, by its path and character.
    chains: Vec<(Vec<i32>, Option<u16>, Vec<Link>)>,
    /// `0x7CAD70`'s frame rectangle (`root+0x88`) and background (`root+0xD8`), and the file's as the port reads them.
    frame: [u32; 4],
    stage: [u32; 4],
    background: u32,
    ours_background: Option<u32>,
    /// Screen pixels a twip of the movie's frame.
    screen: f32,
}

/// `port's linear part * k` in the exe's order: each term is `x * k + y * 0.0`.
fn scaled(port: [u32; 6], k: f32) -> [u32; 6] {
    let [a, c, tx, b, d, ty] = floats_of(port);
    [a * k + c * 0.0, c * k + a * 0.0, tx, b * k + d * 0.0, d * k + b * 0.0, ty].map(f32::to_bits)
}

fn compare_matrices(report: &mut Report, exe: &Group, port: &PortGroup, chain: &[Link], screen: f32) {
    let name = exe.name();
    for (stroke, what) in [(false, "fill"), (true, "stroke")] {
        let theirs: Vec<[u32; 6]> = exe.matrices.iter().filter(|m| m.0 == stroke).map(|m| m.1).collect();
        let Some(&first) = theirs.first() else { continue };
        let at = floats_of(first);
        let ours = floats_of(port.matrix);
        report.check(
            translation_source(chain),
            theirs.iter().all(|m| [m[2], m[5]] == [port.matrix[2], port.matrix[5]]),
            format!("{name}: {what} matrix translation"),
            format!(
                "bit for bit; exe [{}, {}] port [{}, {}], exe minus port [{}, {}] screen pixels",
                at[2],
                at[5],
                ours[2],
                ours[5],
                (at[2] - ours[2]) * screen,
                (at[5] - ours[5]) * screen
            ),
        );
        let linear = [0, 1, 3, 4];
        report.check(
            linear_source(chain),
            theirs.iter().all(|&m| linear.map(|i| m[i]) == linear.map(|i| scaled(port.matrix, exe.scale)[i])),
            format!("{name}: {what} matrix linear part"),
            format!(
                "bit for bit, port's times {} (0x8093B0, set 0x{:08X}); exe {:?} port {:?}",
                exe.scale,
                exe.set,
                linear.map(|i| at[i]),
                linear.map(|i| ours[i])
            ),
        );
    }
}

/// The exe's pieces against the port's, by their place in draw order.
fn compare_pieces(report: &mut Report, covers: &mut Covers, index: usize, exe: &Group, port: &PortGroup) {
    let name = exe.name();
    let shape = exe.character.is_some();
    let colours = |v: Vec<u32>| v.chunk_by(|a, b| a == b).map(|run| format!("{:08x} x{}", run[0], run.len())).collect::<Vec<_>>().join(", ");
    let theirs: Vec<u32> = exe.pieces.iter().map(|p| p.1.argb).collect();
    let ours: Vec<u32> = port.pieces.iter().map(|p| p.argb).collect();
    report.check(
        if shape { Source::Player } else { Source::Dump },
        theirs == ours,
        format!("{name}: draws and their colours in order"),
        format!("exe {} [{}], port {} [{}]", theirs.len(), colours(theirs.clone()), ours.len(), colours(ours.clone())),
    );
    // What the drawing draws is the path the tool read from the dump, tessellated by the port.
    let source = if shape { Source::Player } else { Source::Composed };
    let empty = Piece::default();
    let none = (false, Piece::default());
    let count = exe.pieces.len().max(port.pieces.len());
    let pairs: Vec<(&(bool, Piece), &Piece)> =
        (0..count).map(|i| (exe.pieces.get(i).unwrap_or(&none), port.pieces.get(i).unwrap_or(&empty))).collect();
    let keys: Vec<_> = pairs.iter().enumerate().map(|(i, (_, p))| key_of(index, i, &p.tris)).collect();
    let fresh: Vec<_> = pairs
        .iter()
        .zip(&keys)
        .filter(|((e, p), key)| !e.1.tris.is_empty() && !p.tris.is_empty() && !covers.0.contains_key(key))
        .map(|((e, p), key)| (*key, e.1.tris.as_slice(), p.tris.as_slice()))
        .collect();
    let computed: Vec<_> = fresh.par_iter().map(|&(key, e, p)| (key, cover(e, p, exe.tolerance))).collect();
    covers.0.extend(computed);
    for (i, ((stroke, e), p)) in pairs.iter().map(|(e, p)| ((e.0, &e.1), *p)).enumerate() {
        let what = if stroke { "stroke" } else { "fill" };
        let label = format!("{name}: draw {i} coverage ({what})");
        if e.tris.is_empty() || p.tris.is_empty() {
            let label = if e.tris.is_empty() && !p.tris.is_empty() && i < exe.pieces.len() && !stroke {
                format!("{label} (fill style with no exe triangle)")
            } else {
                label
            };
            report.check(
                source,
                e.tris.is_empty() && p.tris.is_empty(),
                label,
                format!("{:08x}: exe {} triangles, port {}", e.argb, e.tris.len(), p.tris.len()),
            );
            continue;
        }
        match &covers.0[&keys[i]] {
            Ok(c) => {
                let side = |s: &Side| {
                    format!(
                        "{} of {} cells alone, {} beyond (farthest {:.1} from the other set, {:.1} from its own outline)",
                        s.only, s.cells, s.beyond, s.from_other, s.from_outline
                    )
                };
                let half: usize = c.sides.iter().map(|s| s.beyond_half).sum();
                report.check_cover(
                    source,
                    (c.sides.iter().map(|s| s.beyond).sum(), half),
                    label,
                    format!(
                        "{:08x}: cell {:.2} twips, allowed {:.2} (set+0x08 x 0.25, the exe's test on a curve's control point; \
                         the curve is at most half as far, so flattening justifies {:.2}: {half} cells beyond that); exe {}; port {}",
                        e.argb,
                        c.cell,
                        exe.tolerance,
                        exe.tolerance / 2.0,
                        side(&c.sides[0]),
                        side(&c.sides[1])
                    ),
                );
            }
            Err(why) => report.check(source, false, label, why.clone()),
        }
    }
}

/// Every comparable item of the port's list against the exe's.
fn compare_port(report: &mut Report, covers: &mut Covers, exe: &Exe, port: &[PortEvent]) {
    let [x0, x1, y0, y1] = floats_of(exe.frame);
    report.check(
        Source::Player,
        exe.frame == exe.stage,
        "BeginDisplay frame rectangle".into(),
        format!("exe [{x0}, {x1}, {y0}, {y1}] port {:?}", floats_of(exe.stage)),
    );
    report.check(
        Source::Player,
        exe.ours_background == Some(exe.background & 0x00FF_FFFF),
        "background colour, red green blue".into(),
        format!("exe {:08x} port {:?}", exe.background, exe.ours_background),
    );
    let drawing = |name: &str| name.starts_with("drawing");
    let exe_order: Vec<String> = exe.events.iter().map(kind).collect();
    let port_order: Vec<String> = port.iter().map(port_kind).collect();
    let files = |v: &[String]| v.iter().filter(|n| !drawing(n)).cloned().collect::<Vec<_>>();
    // Depths and clip depths are the file's, but which objects are visible was written.
    report.check(
        Source::Composed,
        files(&exe_order) == files(&port_order),
        "order of masks and the file's drawn objects".into(),
        format!("exe {:?} port {:?}", files(&exe_order), files(&port_order)),
    );
    report.check(
        Source::Dump,
        exe_order == port_order,
        "order with the drawing the tool made in it".into(),
        format!("exe {} steps, port {}", exe_order.len(), port_order.len()),
    );

    for (index, event) in exe.events.iter().enumerate() {
        let Event::Group(group) = event else { continue };
        let theirs = port.iter().find_map(|e| match e {
            PortEvent::Group(p) if p.path.as_ref() == Some(&group.path) && p.character == group.character => Some(p),
            _ => None,
        });
        let chain = exe.chains.iter().find(|c| c.0 == group.path && c.1 == group.character).map(|c| &c.2);
        let (Some(theirs), Some(chain)) = (theirs, chain) else {
            report.check(Source::Player, false, format!("{}: drawn", group.name()), "the exe draws it, the port does not".into());
            continue;
        };
        compare_matrices(report, group, theirs, chain, exe.screen);
        report.check(
            written_source(chain, |l| l.cxform != [1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0]),
            group.cxform == theirs.cxform,
            format!("{}: colour transform", group.name()),
            format!("eight words, add in 0..255; exe {:?} port {:?}", floats_of(group.cxform), floats_of(theirs.cxform)),
        );
        report.check(
            written_source(chain, |l| l.blend != 0),
            group.blend == theirs.blend,
            format!("{}: blend mode in force", group.name()),
            format!("exe {} port {}", group.blend, theirs.blend),
        );
        compare_pieces(report, covers, index, group, theirs);
    }
    for event in port {
        let PortEvent::Group(group) = event else { continue };
        let drawn = |e: &Event| matches!(e, Event::Group(x) if group.path.as_ref() == Some(&x.path) && x.character == group.character);
        if !exe.events.iter().any(drawn) {
            report.check(Source::Player, false, port_kind(event), "the port draws it, the exe does not".into());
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
        "r58" => "compared: each draw's colour, in order",
        "r30" | "r34" | "r3c" => "compared as the area each draw covers; not comparable as calls, the tessellators differ",
        "r28" => "not comparable as a call, the draw list has no push: the mode in force is compared per object",
        "r2c" => "not comparable, the draw list has no pop",
        "r44" | "r48" => "not comparable, state calls with no argument and nothing like them in the draw list",
        "r18" => "not comparable, the draw list has no end of frame",
        "slot6d5640" => "not a renderer call: a shape instance's blend mode query",
        _ => "no counterpart known",
    }
}

fn compare(vec: &Path, dmp: &Path, movie: &Path, root: u32, self_test: bool) -> Result<i32, String> {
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
    if level.matrix != IDENTITY || !level.visible || level.drawing != 0 {
        return Err("the level's own transform is not the identity, which the port's draw_of assumes".into());
    }

    let mut report = Report::default();
    let renderer = recorded.iter().find(|c| c.name == "r28").map(|c| c.word(0)).ok_or("no call names the renderer")??;
    if mem.u32(renderer)? != VT_RENDERER {
        return Err(format!("0x{renderer:08X} is not the renderer"));
    }
    let pixel = f32_at(&mem, root + 0x6C)?;
    let background = mem.u32(root + 0xD8)?;
    let viewport = mem.read(root + 0x38, 28)?;
    // `0x7CAE3F`..`0x7CAE6C`: the frame rectangle BeginDisplay is given, `x0 x1 y0 y1` from `+0x88`, `+0x90`, `+0x8C`,
    // `+0x94`.
    let frame = [mem.u32(root + 0x88)?, mem.u32(root + 0x90)?, mem.u32(root + 0x8C)?, mem.u32(root + 0x94)?];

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
    let [x0, x1, y0, y1] = frame;
    let begin_args = vec![word(background), (Some(root + 0x38), viewport.clone()), word(x0), word(x1), word(y0), word(y1)];
    walk.method("r14", 0x007C_AE82, begin_args)?;
    let identity_cxform = [1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0];
    walk.list(&level.children, level.matrix, identity_cxform, 0, &[])?;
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
        return Ok(report.print());
    }
    // From here the recording and the reference are the same calls, argument for argument.

    report.skipped.push("the draws the port repeats to take a mask down: the exe draws nothing there".into());
    report.skipped.push(format!("background alpha: the exe passes {:02x}, set by its host; the file has none", background >> 24));
    let view = |at: usize| i32::from_le_bytes([viewport[at], viewport[at + 1], viewport[at + 2], viewport[at + 3]]);
    report.skipped.push(format!(
        "viewport: the player's draw list has none, the engine's widget places it. exe left {} top {} width {} height {}",
        view(8),
        view(12),
        view(16),
        view(20)
    ));

    let mut player = Player::new(Movie::new(def.clone())?)?;
    let root_clip = player.movie.root;
    let mut state = Put::default();
    put(&mem, &mut player.movie, &def, root_clip, &level, &Place::default(), &mut state)?;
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
    for line in &state.problems {
        report.check(Source::Player, false, "the port's clips hold what the capture's do".into(), line.clone());
    }
    if !player.missing.is_empty() {
        report.info.push(format!("the port's load left methods missing: {:?}", player.missing));
    }

    let port = port_events(&mut player.movie, &state.leaves)?;
    let [sx0, sx1, sy0, sy1] = def.stage.map(|v| (v as f32).to_bits());
    let exe = Exe {
        events: walk.events,
        chains: state
            .leaves
            .iter()
            .map(|l| (l.path.clone(), if let Leaf::Shape { character, .. } = l.leaf { Some(character) } else { None }, l.chain.clone()))
            .collect(),
        frame,
        stage: [sx0, sx1, sy0, sy1],
        background,
        ours_background: def.background.map(|[r, g, b, _]| u32::from_le_bytes([b, g, r, 0])),
        screen: view(16) as f32 / (f32::from_bits(x1) - f32::from_bits(x0)),
    };
    let mut covers = Covers::default();
    let fixed = report.items.len();
    compare_port(&mut report, &mut covers, &exe, &port);
    for event in &exe.events {
        let Event::Group(g) = event else { continue };
        report.skipped.push(format!("{}: draw and triangle counts, the two tessellators differ: exe {} draws {} triangles", g.name(), g.pieces.len(), g.pieces.iter().map(|p| p.1.tris.len()).sum::<usize>()));
    }
    if self_test {
        return self_test_port(&mut covers, &exe, &port, &report.items[fixed..]);
    }
    Ok(report.print())
}

// ---------------------------------------------------------------- the self test

fn group_mut(port: &mut [PortEvent], character: Option<u16>) -> Result<&mut PortGroup, String> {
    port.iter_mut()
        .find_map(|e| match e {
            PortEvent::Group(g) if g.character == character => Some(g),
            _ => None,
        })
        .ok_or_else(|| format!("the port draws no {character:?} to damage"))
}

/// Shape 4's first draw, the road fill.
fn road_fill(p: &mut [PortEvent]) -> Result<&mut Vec<Tri>, String> {
    Ok(&mut group_mut(p, Some(4))?.pieces.first_mut().ok_or("no road fill")?.tris)
}

fn moved(tris: &mut [Tri], dx: f32) {
    for v in tris.iter_mut().flatten() {
        v[0] += dx;
    }
}

fn box_of(tris: &[Tri]) -> [f32; 4] {
    tris.iter().flatten().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, &[x, y]| {
        [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]
    })
}

fn size_of(t: &Tri) -> f32 {
    ((t[1][0] - t[0][0]) * (t[2][1] - t[0][1]) - (t[1][1] - t[0][1]) * (t[2][0] - t[0][0])).abs()
}

type Damage = fn(&mut Vec<PortEvent>) -> Result<(), String>;

/// Damage to the port's list of the MINIMAP frame: shape 4 is the roads, shape 1 the mask.
const DAMAGES: [(&str, Damage); 17] = [
    ("drop a draw", |p| {
        let at = p.iter().rposition(|e| matches!(e, PortEvent::Group(_))).ok_or("no draw")?;
        p.remove(at);
        Ok(())
    }),
    ("swap two outlines", |p| {
        let g = group_mut(p, Some(4))?;
        let n = g.pieces.len();
        g.pieces.swap(n - 1, n - 2);
        Ok(())
    }),
    ("reverse the outlines' order", |p| {
        group_mut(p, Some(4))?.pieces[2..].reverse();
        Ok(())
    }),
    ("empty the outlines", |p| {
        group_mut(p, Some(4))?.pieces[2..].iter_mut().for_each(|x| x.tris.clear());
        Ok(())
    }),
    ("drop 33 outlines", |p| {
        group_mut(p, Some(4))?.pieces.truncate(4);
        Ok(())
    }),
    ("shift the outlines 5000 twips", |p| {
        group_mut(p, Some(4))?.pieces[2..].iter_mut().for_each(|x| moved(&mut x.tris, 5000.0));
        Ok(())
    }),
    ("shift one outline 5000 twips", |p| {
        let g = group_mut(p, Some(4))?;
        let n = g.pieces.len();
        moved(&mut g.pieces[n - 1].tris, 5000.0);
        Ok(())
    }),
    ("mirror the road fill in its box", |p| {
        let tris = road_fill(p)?;
        let [x0, _, x1, _] = box_of(tris);
        tris.iter_mut().flatten().for_each(|v| v[0] = x0 + x1 - v[0]);
        Ok(())
    }),
    ("replace the road fill by two triangles of its box", |p| {
        let tris = road_fill(p)?;
        let [x0, y0, x1, y1] = box_of(tris);
        *tris = vec![[[x0, y0], [x1, y0], [x1, y1]], [[x0, y0], [x1, y1], [x0, y1]]];
        Ok(())
    }),
    ("drop every third road fill triangle", |p| {
        let mut n = 0;
        road_fill(p)?.retain(|_| {
            n += 1;
            n % 3 != 0
        });
        Ok(())
    }),
    ("drop the 2959 smallest road fill triangles", |p| {
        let tris = road_fill(p)?;
        tris.sort_by(|a, b| size_of(b).total_cmp(&size_of(a)));
        tris.truncate(tris.len().saturating_sub(2959));
        Ok(())
    }),
    ("empty the drawing's outline", |p| {
        group_mut(p, None)?.pieces[1].tris.clear();
        Ok(())
    }),
    ("one bit in the mask's matrix a", |p| {
        group_mut(p, Some(1))?.matrix[0] ^= 1;
        Ok(())
    }),
    ("one bit in the roads' matrix tx", |p| {
        group_mut(p, Some(4))?.matrix[2] ^= 1;
        Ok(())
    }),
    ("move the mask 1 twip", |p| {
        let g = group_mut(p, Some(1))?;
        g.matrix[2] = (f32::from_bits(g.matrix[2]) + 1.0).to_bits();
        Ok(())
    }),
    ("move the mask's triangles 100 twips", |p| {
        group_mut(p, Some(1))?.pieces.iter_mut().for_each(|x| moved(&mut x.tris, 100.0));
        Ok(())
    }),
    ("change the roads' fill colour", |p| {
        group_mut(p, Some(4))?.pieces[0].argb ^= 1;
        Ok(())
    }),
];

/// A damage is reported when an item that agreed, or did not exist, now differs, or a coverage item that already
/// differed now has more cells beyond the allowed distance. A changed wording of an old difference does not count.
fn self_test_port(covers: &mut Covers, exe: &Exe, port: &[PortEvent], baseline: &[Judged]) -> Result<i32, String> {
    let mut unreported = 0;
    for (name, damage) in DAMAGES {
        let mut damaged = port.to_vec();
        damage(&mut damaged)?;
        let mut report = Report::default();
        compare_port(&mut report, covers, exe, &damaged);
        let new: Vec<&Judged> = report
            .items
            .iter()
            .filter(|i| !i.same && !baseline.iter().any(|b| !b.same && b.name == i.name && b.beyond >= i.beyond))
            .collect();
        unreported += usize::from(new.is_empty());
        println!(
            "[self-test] {name}: {}",
            new.first().map_or("NOT REPORTED".to_string(), |first| {
                let evidence = new.iter().filter(|i| i.source == Source::Player).count();
                format!(
                    "reported by {} items ({evidence} of them (a)), {} cells beyond, first: ({}) {}",
                    new.len(),
                    new.iter().map(|i| i.beyond).sum::<usize>(),
                    first.source.letter(),
                    first.name
                )
            })
        );
    }
    println!("[self-test] {} damages, {unreported} not reported", DAMAGES.len());
    Ok(i32::from(unreported != 0))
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
    let copies = edits(&recorded)?;
    println!("{} copies", copies.len());
    for (name, copy) in copies {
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
