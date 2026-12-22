//! `gfx-display-compare`: the exe's `GFxMovieRoot::Display` (`0x007CAD70`) against the port's draw list, for one movie
//! in the state a memory capture holds.
//!
//! Usage:
//!   mercs2_probe gfx-display-compare <exe.vec> <capture.dmp> <movie.gfx> <0xMovieRoot>
//!
//! `<exe.vec>` is what `fn-vectors` wrote for `0x007CAD70` with the renderer's methods (vtable `0x00BAD188`) as
//! recording stubs named `rXX` (`XX` the vtable offset), `r14` recording 28 bytes behind its viewport, `r1c` 24 behind
//! its matrix and `r24` 32 behind its colour transform, and `slot6d5640` standing for a shape instance's blend mode.
//!
//! The port's side is the player (`mercs2_gfx`) loaded with `<movie.gfx>`, then given what the capture's live objects
//! hold: each object's matrix, colour transform, visibility and blend mode, each clip a script made, and each drawing
//! API path. So an equal matrix says that the port composes a clip chain as the exe does, not that the port's scripts
//! or host would have set those values; the report counts how many the port already held before they were written.
//!
//! Exit: 0 every compared item agrees, 1 at least one differs, 2 the comparison could not be made.

use crate::dump::{Capture, Mem};
use mercs2_engine::gfx::avm::Player;
use mercs2_engine::gfx::stage::{Child, ClipId, Drawing, Draw, Item, Movie, Node};
use mercs2_engine::gfx::tess::Paint;
use mercs2_formats::fn_vectors::{End, Vectors};
use mercs2_formats::gfx_def::{Character, Cxform, Fill, Line, Matrix, MovieDef};
use std::path::Path;
use std::rc::Rc;

const DISPLAY: &str = "0x007cad70";
/// GFxMovieRoot, GFxSprite and the generic character a shape is instanced as.
const VT_ROOT: u32 = 0x00BD_F1C8;
const VT_SPRITE: u32 = 0x00BD_B410;
const VT_SHAPE: u32 = 0x00BD_9FD8;
/// What the exe adds to a script depth (`+0x18`); the port's depths are the script's own.
const DEPTH_BIAS: i32 = 16384;
/// Bounds on what a capture may make this tool walk or size.
const MAX_CHILDREN: u32 = 1024;
const MAX_NEST: usize = 16;
const MAX_EDGES: u32 = 4096;
const MAX_VERTICES: u32 = 0xFFFF;
const MAX_INDICES: u32 = 0x3_0000;

pub fn run(args: &[String]) -> i32 {
    let [vec, dmp, movie, root] = args else {
        eprintln!("gfx-display-compare: usage: mercs2_probe gfx-display-compare <exe.vec> <capture.dmp> <movie.gfx> <0xMovieRoot>");
        return 2;
    };
    let root = match u32::from_str_radix(root.trim_start_matches("0x"), 16) {
        Ok(va) => va,
        Err(e) => {
            eprintln!("gfx-display-compare: movie root {root:?}: {e}");
            return 2;
        }
    };
    match compare(Path::new(vec), Path::new(dmp), Path::new(movie), root) {
        Ok(report) => report.print(),
        Err(e) => {
            eprintln!("gfx-display-compare: could not compare: {e}");
            2
        }
    }
}

#[derive(Default)]
struct Report {
    equal: Vec<String>,
    different: Vec<String>,
    skipped: Vec<String>,
    info: Vec<String>,
}

impl Report {
    fn check(&mut self, same: bool, name: String, detail: String) {
        if same {
            self.equal.push(name);
        } else {
            self.different.push(format!("{name}: {detail}"));
        }
    }

    fn print(&self) -> i32 {
        for line in &self.info {
            println!("info      {line}");
        }
        for line in &self.equal {
            println!("equal     {line}");
        }
        for line in &self.different {
            println!("DIFFERENT {line}");
        }
        for line in &self.skipped {
            println!("SKIPPED   {line}");
        }
        println!(
            "[gfx-display-compare] compared {} equal {} different {} skipped {}",
            self.equal.len() + self.different.len(),
            self.equal.len(),
            self.different.len(),
            self.skipped.len()
        );
        i32::from(!self.different.is_empty())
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
        let (data, count) = (mem.u32(va + 0xA0)?, mem.u32(va + 0xA4)?);
        if count > MAX_CHILDREN {
            return Err(format!("sprite 0x{va:08X} lists {count} children"));
        }
        for i in 0..count {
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

// ---------------------------------------------------------------- the drawing API's path

struct DrawnPath {
    fill: [u8; 4],
    line: [u8; 4],
    width: u16,
    points: Vec<(i32, i32)>,
}

fn argb(word: u32) -> [u8; 4] {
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
    let (edges, count) = (mem.u32(ctx + 0x30)?, mem.u32(ctx + 0x34)?);
    if count > MAX_EDGES {
        return Err(format!("drawing 0x{ctx:08X} has {count} edges"));
    }
    let mut at = start;
    let mut points = vec![start];
    for i in 0..count {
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
    Ok(DrawnPath { fill: argb(mem.u32(fills + 8)?), line: argb(mem.u32(lines + 8)?), width: mem.u16(lines + 4)?, points })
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
    let drawn = want.drawing != 0;
    if drawn {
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
        if !movie.clip(clip)?.children.contains_key(&depth) {
            // `createEmptyMovieClip` numbers its characters from 0x10000 up.
            if !obj.sprite || obj.character < 0x1_0000 {
                return Err(format!("object 0x{:08X} (character {}) is not in the port's clip at depth {depth}", obj.va, obj.character));
            }
            movie.empty_child(clip, "", depth)?;
            out.made += 1;
        }
        let child = child_of(movie, clip, depth)?;
        if obj.character < 0x1_0000 &&u32::from(child.character) != obj.character {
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
        if cxform_bits(&child.cxform) != cxform_bits(&cxform) {
            changed.push("colour transform".to_string());
        }
        if child.visible != obj.visible {
            changed.push(format!("visible {} -> {}", child.visible, obj.visible));
        }
        if child.blend != blend {
            changed.push(format!("blend {} -> {blend}", child.blend));
        }
        if changed.is_empty() {
            out.already += 1;
        } else {
            out.written.push(format!("object 0x{:08X} depth {depth}: {}", obj.va, changed.join(", ")));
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

// ---------------------------------------------------------------- the two draw lists

/// One recorded call: the stub's name, where it returns to, and each argument (a word and the bytes behind it).
struct Call {
    name: String,
    ret: u32,
    args: Vec<(u32, Vec<u8>)>,
}

fn calls(vectors: &Vectors) -> Result<Vec<Call>, String> {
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
    let case = vectors.cases.first().ok_or("the vectors file has no case")?;
    if case.end != End::Returned {
        return Err(format!("the exe run ended {}: {}", case.end.name(), case.detail));
    }
    let bytes = case.outputs.first().ok_or("the case has no output")?;
    let mut at = 0usize;
    let mut take = |n: usize| -> Result<&[u8], String> {
        let part = bytes.get(at..at + n).ok_or_else(|| "the recorded calls end early".to_string())?;
        at += n;
        Ok(part)
    };
    let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let count = word(take(4)?);
    let mut out = Vec::new();
    for _ in 0..count {
        let index = word(take(4)?) as usize;
        let ret = word(take(4)?);
        let (name, sizes) = stubs.get(index).ok_or_else(|| format!("call of stub {index}"))?;
        let mut args = Vec::new();
        for &size in sizes {
            let value = word(take(4)?);
            args.push((value, take(size)?.to_vec()));
        }
        out.push(Call { name: name.clone(), ret, args });
    }
    Ok(out)
}

impl Call {
    fn word(&self, i: usize) -> Result<u32, String> {
        self.args.get(i).map(|a| a.0).ok_or_else(|| format!("{} has no argument {i}", self.name))
    }

    fn words<const N: usize>(&self, i: usize) -> Result<[u32; N], String> {
        let bytes = self.args.get(i).map(|a| &a.1).filter(|b| b.len() == 4 * N);
        let bytes = bytes.ok_or_else(|| format!("{} argument {i} does not record {} bytes: run the spec that does", self.name, 4 * N))?;
        let mut out = [0; N];
        for (v, &b) in out.iter_mut().zip(bytes.as_chunks::<4>().0) {
            *v = u32::from_le_bytes(b);
        }
        Ok(out)
    }
}

/// `[xmin, ymin, xmax, ymax]` in the movie's frame, twips.
type Box2 = [f32; 4];

fn grow(b: &mut Option<Box2>, x: f32, y: f32) {
    let v = b.get_or_insert([x, y, x, y]);
    *v = [v[0].min(x), v[1].min(y), v[2].max(x), v[3].max(y)];
}

/// What one object draws, on either side.
#[derive(Default)]
struct Group {
    path: Vec<i32>,
    character: Option<u16>,
    /// Draw calls on the exe's side; tessellated parts on the port's.
    batches: u32,
    triangles: u64,
    /// The exe's words `[a c tx b d ty]`, and whether they were set for a mesh set's strokes.
    matrices: Vec<(bool, [u32; 6])>,
    cxforms: Vec<[u32; 8]>,
    blends: Vec<u8>,
    /// The exe's vertex buffer for fills, address and vertex count, and the mesh set holding it with its factor.
    fill_buffer: Option<(u32, u32)>,
    scale: Option<(u32, f32)>,
    /// Colour as ARGB, in the order each is first drawn, with the box of what is drawn in it.
    colours: Vec<(u32, Option<Box2>)>,
}

impl Group {
    fn colour(&mut self, argb: u32) -> &mut Option<Box2> {
        let at = match self.colours.iter().position(|c| c.0 == argb) {
            Some(at) => at,
            None => {
                self.colours.push((argb, None));
                self.colours.len() - 1
            }
        };
        &mut self.colours[at].1
    }

    fn name(&self) -> String {
        let what = self.character.map_or("drawing".to_string(), |c| format!("shape {c}"));
        format!("{what} at {:?}", self.path)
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

/// The objects a `Display` visits, in the order it pushes their blend modes.
fn visits<'a>(obj: &'a Obj, path: &[i32], out: &mut Vec<(&'a Obj, Vec<i32>)>) {
    for child in obj.children.iter().filter(|c| c.visible) {
        let mut here = path.to_vec();
        here.push(child.depth - DEPTH_BIAS);
        out.push((child, here.clone()));
        visits(child, &here, out);
    }
}

fn exe_events(mem: &Mem, calls: &[Call], level: &Obj) -> Result<(Vec<Event>, u32), String> {
    let mut order = Vec::new();
    visits(level, &[], &mut order);
    let mut order = order.into_iter();
    let mut stack: Vec<(&Obj, Vec<i32>, u32)> = Vec::new();
    let mut events = Vec::new();
    let (mut matrix, mut cxform, mut colour, mut vertices) = (None, None, None, None);
    let (mut instance, mut pushes, mut indices) = (None, 0u32, None);
    for call in calls {
        match call.name.as_str() {
            "r68" => events.push(Event::MaskBegin),
            "r6c" => events.push(Event::MaskEnd),
            "r70" => events.push(Event::MaskOff),
            // `0x7E0542` returns from the blend-mode query made to push; the shape asks again inside its `Display`.
            "slot6d5640" if call.ret == 0x007E_0542 => instance = Some(call.word(0)?),
            "slot6d5640" => {}
            "r28" => {
                let (obj, path) = order.next().ok_or("more blend pushes than visible objects")?;
                if !obj.sprite && instance.is_some_and(|va| va != obj.va) {
                    return Err(format!("the exe pushed for object 0x{:08X}, the capture's next is 0x{:08X}", instance.unwrap_or(0), obj.va));
                }
                instance = None;
                pushes += 1;
                stack.push((obj, path, call.word(1)?));
            }
            "r2c" => {
                stack.pop().ok_or("a blend pop with nothing pushed")?;
            }
            "r1c" => {
                // `GFxMeshSet::Display` (`0x809080`) sets a matrix before its fills and one before its strokes.
                let stroke = match call.ret {
                    0x0080_91F5 => false,
                    0x0080_92E9 => true,
                    other => return Err(format!("a matrix set from 0x{other:08X}, which this tool does not know")),
                };
                matrix = Some((stroke, call.words::<6>(1)?));
            }
            "r24" => cxform = Some(call.words::<8>(1)?),
            "r58" => colour = Some(call.word(1)?),
            "r30" => {
                let (at, count, format) = (call.word(1)?, call.word(2)?, call.word(3)?);
                if at != 0 {
                    if format != 1 || count > MAX_VERTICES {
                        return Err(format!("vertex data of format {format}, {count} vertices"));
                    }
                    vertices = Some((at, count));
                }
            }
            "r34" => {
                let (at, count, format) = (call.word(1)?, call.word(2)?, call.word(3)?);
                if at != 0 {
                    if format != 1 || count > MAX_INDICES {
                        return Err(format!("index data of format {format}, {count} indices"));
                    }
                    indices = Some((at, count));
                }
            }
            "r3c" => {
                let (obj, path, _) = stack.last().ok_or("a draw with no object pushed")?;
                let (Some(m), Some(c), Some(argb), Some((at, count))) = (matrix, cxform, colour, vertices) else {
                    return Err("a draw before its matrix, colour transform, colour and vertices".into());
                };
                // `DrawIndexedTriList(base, min, vertices, first index, triangles)`.
                let (base, used, first, tris) = (call.word(1)?, call.word(3)?, call.word(4)?, call.word(5)?);
                let Some((list, listed)) = indices else { return Err("a draw before its indices".into()) };
                let end = tris.checked_mul(3).and_then(|n| n.checked_add(first)).filter(|&n| n <= listed);
                let Some(end) = end.filter(|_| base == 0 && used <= count) else {
                    return Err(format!("a draw of {tris} triangles from index {first} over {listed} indices and {count} vertices"));
                };
                if !matches!(events.last(), Some(Event::Group(g)) if g.path == *path) {
                    let character = if obj.sprite { None } else { u16::try_from(obj.character).ok() };
                    events.push(Event::Group(Group { path: path.clone(), character, ..Group::default() }));
                }
                let Some(Event::Group(group)) = events.last_mut() else { return Err("no group".into()) };
                group.batches += 1;
                group.triangles += u64::from(tris);
                if !m.0 {
                    group.fill_buffer.get_or_insert((at, count));
                }
                once(&mut group.matrices, m);
                once(&mut group.cxforms, c);
                // A mode above 2 is the one in force for what is under it (`0x4AF70D`).
                once(&mut group.blends, stack.iter().rev().map(|s| s.2).find(|&b| b > 2).unwrap_or(0) as u8);
                let bytes = mem.read(at, 4 * count as usize)?;
                let drawn = mem.read(list + 2 * first, 2 * (end - first) as usize)?;
                let bounds = group.colour(argb);
                for &i in drawn.as_chunks::<2>().0 {
                    let i = usize::from(u16::from_le_bytes(i));
                    let v = bytes.get(4 * i..4 * i + 4).ok_or("an index past the exe's vertices")?;
                    let (x, y) = (f32::from(i16::from_le_bytes([v[0], v[1]])), f32::from(i16::from_le_bytes([v[2], v[3]])));
                    let [x, y] = matrix_of(floats_of(m.1)).apply(x, y);
                    grow(bounds, x, y);
                }
            }
            // State calls with no arguments around each draw, and the frame's two ends.
            "r14" | "r18" | "r44" | "r48" => {}
            other => return Err(format!("the exe called renderer method {other}, which this tool does not read")),
        }
    }
    if !stack.is_empty() || order.next().is_some() {
        return Err("the exe's blend pushes and pops do not cover the capture's visible objects".into());
    }
    Ok((events, pushes))
}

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

/// Which draw each leaf is: the one that goes when the leaf is hidden.
fn port_events(movie: &mut Movie, leaves: &[(Vec<i32>, Leaf)]) -> Result<Vec<Event>, String> {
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
                let mut group = Group { path: path.clone(), character, ..Group::default() };
                group.matrices.push((false, matrix_bits(&d.matrix)));
                group.cxforms.push(cxform_bits(&d.cxform));
                group.blends.push(d.blend);
                for part in d.parts.iter() {
                    let Paint::Solid([r, g, b, a]) = part.paint else {
                        return Err(format!("{}: a paint that is not solid: {:?}", group.name(), part.paint));
                    };
                    group.batches += 1;
                    group.triangles += part.indices.len() as u64 / 3;
                    let bounds = group.colour(u32::from_le_bytes([b, g, r, a]));
                    for &i in &part.indices {
                        let [x, y] = *part.vertices.get(i as usize).ok_or("an index past the port's vertices")?;
                        let [x, y] = d.matrix.apply(x, y);
                        grow(bounds, x, y);
                    }
                }
                events.push(Event::Group(group));
            }
        }
    }
    Ok(events)
}

// ---------------------------------------------------------------- the comparison

fn floats_of<const N: usize>(words: [u32; N]) -> [f32; N] {
    words.map(f32::from_bits)
}

fn colour_list(g: &Group) -> Vec<String> {
    g.colours.iter().map(|c| format!("{:08x}", c.0)).collect()
}

/// Each group's mesh set factor, read from the capture. `GFxMeshSet::Display` (`0x809080`) hands the renderer the
/// set's fill vertices from `+0x3C`, `+0x34` of them, and multiplies the set's `+0x10` into the matrix it gives for
/// them: a set is where the capture holds the drawn buffer's address with its vertex count beside it.
fn mesh_scales(mem: &Mem, events: &mut [Event]) -> Result<(), String> {
    let buffers: Vec<(u32, u32)> =
        events.iter().filter_map(|e| if let Event::Group(g) = e { g.fill_buffer } else { None }).collect();
    let found = mem.find_u32(&buffers.iter().map(|b| b.0).collect::<Vec<_>>());
    for event in events {
        let Event::Group(group) = event else { continue };
        let Some((vertices, count)) = group.fill_buffer else { continue };
        let mut scales = Vec::new();
        for &(at, value) in &found {
            let set = at.wrapping_sub(0x3C);
            // A hit with no captured set around it is not a set.
            if value == vertices && mem.u32(set + 0x34) == Ok(count) {
                scales.push((set, mem.u32(set + 0x10)?));
            }
        }
        let [(set, scale)] = scales[..] else {
            return Err(format!("{}: {} mesh sets hold the vertex buffer 0x{vertices:08X}, not one", group.name(), scales.len()));
        };
        group.scale = Some((set, f32::from_bits(scale)));
    }
    Ok(())
}

/// `port's linear part * k` in the exe's order: `[0x00B9B690]` is 0.0 and each term is `x * k + y * 0.0`.
fn scaled(port: [u32; 6], k: f32) -> [u32; 4] {
    let [a, c, _, b, d, _] = floats_of(port);
    [a * k + c * 0.0, c * k + a * 0.0, b * k + d * 0.0, d * k + b * 0.0].map(f32::to_bits)
}

fn compare_matrices(report: &mut Report, name: &str, exe: &Group, port: &Group, pixel: f32) {
    let Some(&(_, ours)) = port.matrices.first() else {
        report.different.push(format!("{name}: the port's draw has no matrix"));
        return;
    };
    for (stroke, what) in [(false, "fill"), (true, "stroke")] {
        let theirs: Vec<[u32; 6]> = exe.matrices.iter().filter(|m| m.0 == stroke).map(|m| m.1).collect();
        if theirs.is_empty() {
            continue;
        }
        let at: Vec<[f32; 2]> = theirs.iter().map(|m| [f32::from_bits(m[2]), f32::from_bits(m[5])]).collect();
        let port_at = [f32::from_bits(ours[2]), f32::from_bits(ours[5])];
        report.check(
            theirs.iter().all(|m| [m[2], m[5]] == [ours[2], ours[5]]),
            format!("{name}: {what} matrix translation, bit for bit"),
            format!(
                "exe {at:?} port {port_at:?}: exe minus port [{}, {}] twips = [{}, {}] screen pixels",
                at[0][0] - port_at[0],
                at[0][1] - port_at[1],
                (at[0][0] - port_at[0]) * pixel,
                (at[0][1] - port_at[1]) * pixel
            ),
        );
        let Some((set, k)) = exe.scale else {
            report.skipped.push(format!("{name}: {what} matrix linear part, no fill buffer to find the mesh set by"));
            continue;
        };
        report.check(
            theirs.iter().all(|&m| [m[0], m[1], m[3], m[4]] == scaled(ours, k)),
            format!("{name}: {what} matrix linear part = port's times the factor {k} of mesh set 0x{set:08X}, bit for bit"),
            format!("exe {:?} port {:?}", theirs.iter().map(|&m| floats_of(m)).collect::<Vec<_>>(), floats_of(ours)),
        );
    }
}

fn compare_groups(report: &mut Report, exe: &Group, port: &Group, pixel: f32) {
    let name = exe.name();
    compare_matrices(report, &name, exe, port, pixel);
    report.check(
        exe.cxforms == port.cxforms,
        format!("{name}: colour transform, eight words bit for bit (add in 0..255)"),
        format!(
            "exe {:?} port {:?}",
            exe.cxforms.iter().map(|&m| floats_of(m)).collect::<Vec<_>>(),
            port.cxforms.iter().map(|&m| floats_of(m)).collect::<Vec<_>>()
        ),
    );
    report.check(exe.blends == port.blends, format!("{name}: blend mode in force"), format!("exe {:?} port {:?}", exe.blends, port.blends));
    let set = |g: &Group| {
        let mut c: Vec<u32> = g.colours.iter().map(|c| c.0).collect();
        c.sort_unstable();
        c
    };
    report.check(set(exe) == set(port), format!("{name}: set of fill and line colours"), format!("exe {:?} port {:?}", colour_list(exe), colour_list(port)));
    report.check(
        colour_list(exe) == colour_list(port),
        format!("{name}: order the colours are first drawn in"),
        format!("exe {:?} port {:?}", colour_list(exe), colour_list(port)),
    );
    report.skipped.push(format!(
        "{name}: batches and triangles, the two tessellators differ: exe {} draws {} triangles, port {} parts {} triangles",
        exe.batches, exe.triangles, port.batches, port.triangles
    ));
    for (argb, bounds) in &exe.colours {
        let theirs = port.colours.iter().find(|c| c.0 == *argb).and_then(|c| c.1);
        let detail = match (bounds, theirs) {
            (Some(e), Some(p)) => {
                let worst = (0..4).map(|i| (e[i] - p[i]).abs()).fold(0.0f32, f32::max);
                format!("exe {e:?} port {p:?}, largest edge difference {worst} twips = {} screen pixels", worst * pixel)
            }
            _ => format!("exe {bounds:?} port {theirs:?}"),
        };
        report.skipped.push(format!(
            "{name}: bounding box on the movie's frame of colour {argb:08x}, measured and not judged: {detail}"
        ));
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
    let calls = calls(&vectors)?;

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

    let mut report = Report::default();
    let begin = calls.first().filter(|c| c.name == "r14").ok_or("the first call is not BeginDisplay")?;
    let frame = [3, 4, 5, 6].map(|i| begin.word(i).map(f32::from_bits));
    let [x0, x1, y0, y1] = frame;
    let frame = [x0?, x1?, y0?, y1?];
    let frame_width = frame[1] - frame[0];
    let stage = def.stage.map(|v| v as f32);
    report.check(frame == stage, "BeginDisplay frame rectangle against the file's stage".into(), format!("exe {frame:?} port {stage:?}"));
    let background = begin.word(1)?;
    let ours = def.background.map(|[r, g, b, _]| u32::from_le_bytes([b, g, r, 0]));
    report.check(
        ours == Some(background & 0x00FF_FFFF),
        "background colour, red green blue".into(),
        format!("exe {background:08x} port {ours:?}"),
    );
    report.skipped.push(format!("background alpha: the exe passes {:02x}, set by its host; the file has none", background >> 24));
    let viewport = begin.words::<7>(2)?;
    report.skipped.push(format!(
        "viewport: the player's draw list has none, the engine's widget places it. exe left {} top {} width {} height {}",
        viewport[2] as i32, viewport[3] as i32, viewport[4] as i32, viewport[5] as i32
    ));

    let mut player = Player::new(Movie::new(def.clone())?)?;
    let root_clip = player.movie.root;
    if level.matrix.map(f32::to_bits) != matrix_bits(&Matrix::IDENTITY) || !level.visible {
        return Err("the level's own transform is not the identity, which the port's draw_of assumes".into());
    }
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

    let (mut exe, pushes) = exe_events(&mem, &calls, &level)?;
    mesh_scales(&mem, &mut exe)?;
    let port = port_events(&mut player.movie, &state.leaves)?;
    let shape = |events: &[Event]| events.iter().map(kind).collect::<Vec<_>>();
    report.check(
        shape(&exe) == shape(&port),
        format!("order of masks and drawn objects ({} steps)", exe.len()),
        format!("exe {:?} port {:?}", shape(&exe), shape(&port)),
    );
    for event in &exe {
        let Event::Group(group) = event else { continue };
        match port.iter().find_map(|e| match e {
            Event::Group(p) if p.path == group.path && p.character == group.character => Some(p),
            _ => None,
        }) {
            Some(theirs) => compare_groups(&mut report, group, theirs, viewport[4] as i32 as f32 / frame_width),
            None => report.different.push(format!("{}: the exe draws it, the port does not", group.name())),
        }
    }
    for event in &port {
        let Event::Group(group) = event else { continue };
        if !exe.iter().any(|e| matches!(e, Event::Group(x) if x.path == group.path && x.character == group.character)) {
            report.different.push(format!("{}: the port draws it, the exe does not", group.name()));
        }
    }
    report.skipped.push(format!("{pushes} blend push and pop pairs as calls: the port's draw list has none, the mode in force is compared per object"));
    report.skipped.push("vertex and index buffer calls (r30, r34, r44, r48): no counterpart in the port's draw list".into());
    report.skipped.push("triangles: the exe's tessellator against lyon".into());
    Ok(report)
}
