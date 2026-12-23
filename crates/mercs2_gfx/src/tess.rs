//! Shape records to triangles.
//!
//! A shape's edges carry a fill on each side: `fill0` on the left of travel, `fill1` on the right. A
//! style's region is what those edges enclose, so each style gathers its edges (`fill0`'s reversed),
//! stitches them end to end into closed contours, and those are filled. Strokes run in record order.
//!
//! A stroke covers what GFx's stroker covers (`GStroker`, `0x815C60`): every run is flattened, equal neighbouring points
//! are merged, each segment is laid out between its joins' inside and outside points, and the union of those triangles
//! and of the joins' and caps' fans are drawn as they overlap; where painting twice would show, their union is cut into
//! triangles that do not overlap instead.

use std::collections::HashMap;
use std::sync::Arc;

use lyon_tessellation::geom::QuadraticBezierSegment;
use lyon_tessellation::math::point;
use lyon_tessellation::path::Path;
use lyon_tessellation::{BuffersBuilder, FillOptions, FillTessellator, FillVertex, VertexBuffers};
use mercs2_formats::gfx_def::{Fill, Gradient, GradientKind, Line, Matrix, Morph, Record, Rgba, Shape};

/// Curve flattening tolerance in twips: a twentieth of a pixel at unit scale.
const TOLERANCE: f32 = 1.0;

/// What a [`Part`] paints with.
#[derive(Clone, Debug, PartialEq)]
pub enum Paint {
    Solid(Rgba),
    /// 256 stops; `to_unit` maps twips to the gradient square `[-1, 1]`.
    Gradient { ramp: Vec<Rgba>, kind: GradientKind, to_unit: Matrix, spread: u8, focal: f32 },
    /// `to_pixels` maps twips to pixels of the image `id` names.
    Bitmap { id: u16, to_pixels: Matrix, clamp: bool, smooth: bool },
    /// Text: quads into a font texture, one coordinate per vertex.
    Glyphs { atlas: Arc<str>, color: Rgba, uvs: Vec<[f32; 2]> },
}

/// One paint's triangles, in twips.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub paint: Paint,
    pub vertices: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    /// A line style's triangles (a shape's, a morph's or a drawing's), which the exe draws through a matrix of its own,
    /// shifted against the fills' (`0x809080`, `0x8092C0`..`0x8092E1`).
    pub stroke: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Point(i32, i32);

/// A directed edge; `control` for a quadratic curve.
#[derive(Clone, Copy, Debug)]
struct Edge {
    from: Point,
    control: Option<Point>,
    to: Point,
}

impl Edge {
    fn reversed(self) -> Edge {
        Edge { from: self.to, control: self.control, to: self.from }
    }
}

/// Edges of one style table, between `Style` records that replace it.
struct Layer {
    fills: Vec<Fill>,
    lines: Vec<Line>,
    fill_edges: HashMap<u32, Vec<Edge>>,
    line_edges: HashMap<u32, Vec<Edge>>,
    /// Fill and line styles in the order they first appear, which is their paint order.
    fill_order: Vec<u32>,
    line_order: Vec<u32>,
}

impl Layer {
    fn new(fills: Vec<Fill>, lines: Vec<Line>) -> Layer {
        Layer { fills, lines, fill_edges: HashMap::new(), line_edges: HashMap::new(), fill_order: Vec::new(), line_order: Vec::new() }
    }

    fn fill(&mut self, style: u32, edge: Edge) {
        if !self.fill_edges.contains_key(&style) {
            self.fill_order.push(style);
        }
        self.fill_edges.entry(style).or_default().push(edge);
    }

    fn line(&mut self, style: u32, edge: Edge) {
        if !self.line_edges.contains_key(&style) {
            self.line_order.push(style);
        }
        self.line_edges.entry(style).or_default().push(edge);
    }

    fn finish(mut self, faded: bool, parts: &mut Vec<Part>) -> Result<(), String> {
        self.fill_order.sort_unstable();
        for style in &self.fill_order {
            let fill = self.fills.get(*style as usize - 1).ok_or_else(|| format!("fill style {style} is out of range"))?;
            let contours = stitch(&self.fill_edges[style]);
            parts.push(fill_part(fill, &contours)?);
        }
        for style in &self.line_order {
            let line = self.lines.get(*style as usize - 1).ok_or_else(|| format!("line style {style} is out of range"))?;
            let runs = chain(&self.line_edges[style]);
            parts.push(stroke_part(line, &runs, faded)?);
        }
        Ok(())
    }
}

/// Stitch directed edges end to end, each contour closing when it reaches its start.
fn stitch(edges: &[Edge]) -> Vec<Vec<Edge>> {
    let mut from: HashMap<Point, Vec<usize>> = HashMap::new();
    for (i, e) in edges.iter().enumerate() {
        from.entry(e.from).or_default().push(i);
    }
    let mut used = vec![false; edges.len()];
    let mut contours = Vec::new();
    for first in 0..edges.len() {
        if used[first] {
            continue;
        }
        used[first] = true;
        let mut contour = vec![edges[first]];
        let start = edges[first].from;
        let mut at = edges[first].to;
        while at != start {
            let Some(next) = from.get(&at).and_then(|list| list.iter().copied().find(|i| !used[*i])) else { break };
            used[next] = true;
            contour.push(edges[next]);
            at = edges[next].to;
        }
        contours.push(contour);
    }
    contours
}

/// Join a stroke's edges into runs, in record order.
fn chain(edges: &[Edge]) -> Vec<Vec<Edge>> {
    let mut runs: Vec<Vec<Edge>> = Vec::new();
    for e in edges {
        match runs.last_mut() {
            Some(run) if run.last().is_some_and(|l| l.to == e.from) => run.push(*e),
            _ => runs.push(vec![*e]),
        }
    }
    runs
}

fn path_of(contours: &[Vec<Edge>]) -> Path {
    let mut b = Path::builder();
    for run in contours {
        let p = |q: Point| point(q.0 as f32, q.1 as f32);
        b.begin(p(run[0].from));
        for e in run {
            match e.control {
                Some(c) => {
                    b.quadratic_bezier_to(p(c), p(e.to));
                }
                None => {
                    b.line_to(p(e.to));
                }
            }
        }
        b.end(true);
    }
    b.build()
}

fn fill_part(fill: &Fill, contours: &[Vec<Edge>]) -> Result<Part, String> {
    let mut out: VertexBuffers<[f32; 2], u32> = VertexBuffers::new();
    FillTessellator::new()
        .tessellate_path(
            &path_of(contours),
            &FillOptions::tolerance(TOLERANCE),
            &mut BuffersBuilder::new(&mut out, |v: FillVertex| v.position().to_array()),
        )
        .map_err(|e| format!("fill tessellation: {e:?}"))?;
    Ok(Part { paint: paint_of(fill)?, vertices: out.vertices, indices: out.indices, stroke: false })
}

/// The exe merges a path's points that are this close (`[0xB977F8]`; `0x815C60`, `0x80A0F0`).
const SAME_POINT: f32 = 0.0001;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Join {
    Miter,
    Round,
    Bevel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cap {
    Butt,
    Square,
    Round,
}

/// What GFx's stroker reads of a line style (`0x807F44`..`0x807FCD`).
#[derive(Clone, Copy)]
struct Pen {
    half_width: f32,
    join: Join,
    start_cap: Cap,
    end_cap: Cap,
    /// A miter reaches no further from its corner than this many half widths.
    miter: f32,
    /// The curve tolerance the arcs of round joins and caps are cut for.
    tolerance: f32,
}

impl Pen {
    fn of(line: &Line) -> Pen {
        let cap = |c: u8| match c {
            1 => Cap::Butt,
            2 => Cap::Square,
            _ => Cap::Round,
        };
        let join = match line.join {
            1 => Join::Bevel,
            2 => Join::Miter,
            _ => Join::Round,
        };
        Pen {
            half_width: (line.width as f32).max(1.0) * 0.5,
            join,
            start_cap: cap(line.start_cap),
            end_cap: cap(line.end_cap),
            miter: line.miter,
            tolerance: TOLERANCE,
        }
    }

    /// The equal chords of an arc of `sweep` radians at the half width (`0x8128F7`..`0x812948`, `0x813113`..`0x813148`).
    fn arc_steps(&self, sweep: f32) -> u32 {
        let r = self.half_width;
        let ratio = r / (self.tolerance * 0.25 + r);
        let step = 2.0 * (ratio as f64).acos();
        (sweep as f64 / step) as u32 + 1
    }
}

fn distance(a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    (dy * dy + dx * dx).sqrt()
}

/// The vector across the segment `a -> b`, `half_width` long; the two edges are `a - n` and `a + n`.
fn normal(a: [f32; 2], b: [f32; 2], length: f32, half_width: f32) -> [f32; 2] {
    let inverse = 1.0 / length;
    let across = (b[1] - a[1]) * inverse;
    let along = (a[0] - b[0]) * inverse;
    [across * half_width, along * half_width]
}

/// The points of one run as the stroker keeps them, and whether the run is closed: equal neighbours are one point, and
/// a run that ends where it began is closed when three points are left (`0x80A0F0`).
fn merged(run: impl Iterator<Item = [f32; 2]>) -> (Vec<[f32; 2]>, bool) {
    let mut points: Vec<[f32; 2]> = Vec::new();
    for p in run {
        if points.last().is_none_or(|last| distance(*last, p) > SAME_POINT) {
            points.push(p);
        }
    }
    let returns = |points: &[[f32; 2]]| points.len() > 1 && distance(points[points.len() - 1], points[0]) <= SAME_POINT;
    let mut closed = returns(&points);
    if closed {
        while points.len() > 2 && returns(&points) {
            points.pop();
        }
        closed = points.len() > 2;
    }
    (points, closed)
}

/// A run's curves cut into straight segments, which is what the stroker is given.
fn polyline(run: &[Edge]) -> Vec<[f32; 2]> {
    let p = |q: Point| point(q.0 as f32, q.1 as f32);
    let mut out = vec![p(run[0].from).to_array()];
    for e in run {
        match e.control {
            Some(c) => QuadraticBezierSegment { from: p(e.from), ctrl: p(c), to: p(e.to) }
                .for_each_flattened(TOLERANCE, &mut |segment| out.push(segment.to.to_array())),
            None => out.push(p(e.to).to_array()),
        }
    }
    out
}

/// The round cap at `end` of the segment that leads to `other`: half a circle behind `end` (`0x8127F0`).
fn round_cap(pen: &Pen, end: [f32; 2], other: [f32; 2]) -> Vec<[f32; 2]> {
    let r = pen.half_width;
    let n = normal(end, other, distance(end, other), r);
    let start = (-n[1] as f64).atan2(-n[0] as f64) as f32;
    let sweep = (start + std::f32::consts::PI) - start;
    let steps = pen.arc_steps(sweep);
    let step = sweep / steps as f32;
    let mut out = vec![[end[0] - n[0], end[1] - n[1]]];
    let mut angle = start;
    for _ in 0..steps {
        angle += step;
        out.push([r * (angle as f64).cos() as f32 + end[0], r * (angle as f64).sin() as f32 + end[1]]);
    }
    out
}

/// Where the two edges of a run are at one of its points, as the exe's stroker lays it out.
struct Corner {
    /// The outside points, from the arriving segment's end to the leaving segment's start: one where both end at it.
    outer: Vec<[f32; 2]>,
    /// The inside point both segments end at; `None` where each keeps its own edge's corner.
    inner: Option<[f32; 2]>,
    /// The `-n` side's and the `+n` side's point of the exe's cross-section here, which it tests for twisted segments.
    section: [[f32; 2]; 2],
    /// Whether the path turns towards its `+n` side, which puts the outside on `-n`.
    turns: bool,
    /// The segment leaving a point where the path doubles back counts as twisted.
    doubles_back: bool,
}

/// The corner at `v`, between the edges of the segments `p -> v` and `v -> q` (`0x814720`, `0x814310`, `0x8136C0`,
/// `0x812E20`). The lengths are those of `p -> v`, `v -> q` and the segment leaving `q`; the exe takes the sum of the
/// last two into its tests for parallel lines.
fn join(pen: &Pen, [p, v, q]: [[f32; 2]; 3], [arriving_length, leaving_length, after]: [f32; 3]) -> Corner {
    let w = pen.half_width;
    let lengths = leaving_length + after;
    let n1 = normal(p, v, arriving_length, w);
    let n2 = normal(v, q, leaving_length, w);
    let turns = (q[0] - v[0]) * (v[1] - p[1]) - (v[0] - p[0]) * (q[1] - v[1]) > 0.0;
    let (s1, s2) = if turns { ([-n1[0], -n1[1]], [-n2[0], -n2[1]]) } else { (n1, n2) };
    let o1 = [v[0] + s1[0], v[1] + s1[1]];
    let o2 = [v[0] + s2[0], v[1] + s2[1]];
    // The `-n` edges, whose meeting point the exe computes; it mirrors it through `v` for the `+n` side.
    let a = [p[0] - n1[0], p[1] - n1[1]];
    let b = [v[0] - n1[0], v[1] - n1[1]];
    let c = [v[0] - n2[0], v[1] - n2[1]];
    let d = [q[0] - n2[0], q[1] - n2[1]];
    let next = [d[0] - c[0], d[1] - c[1]];
    let prev = [b[0] - a[0], b[1] - a[1]];
    let cross = next[1] * prev[0] - next[0] * prev[1];
    let mirrored = |x: [f32; 2]| [v[0] - (x[0] - v[0]), v[1] - (x[1] - v[1])];
    let mut doubles_back = false;
    // The outside point of a miter with no limit and how far it is, and the inside point.
    let (tip, inner) = if cross.abs() >= lengths * 0.01 {
        let k = ((a[1] - c[1]) * next[0] - (a[0] - c[0]) * next[1]) / cross;
        let left = [prev[0] * k + a[0], prev[1] * k + a[1]];
        let (outside, inside) = if turns { (left, mirrored(left)) } else { (mirrored(left), left) };
        (Some((outside, distance(v, left))), inside)
    } else {
        // Parallel segments have no meeting point: both sides of the cross-section are the arriving edges' corners,
        // unless the path doubles back, where the outside one is 1024 times the way from the far ends' midpoint
        // through the corner.
        let arriving = if turns { [v[0] + n1[0], v[1] + n1[1]] } else { b };
        if (v[0] - p[0]) * (q[0] - v[0]) + (v[1] - p[1]) * (q[1] - v[1]) > 0.0 {
            (None, arriving)
        } else {
            doubles_back = true;
            let mid = [(p[0] + q[0]) * 0.5, (p[1] + q[1]) * 0.5];
            let tip = [(v[0] - mid[0]) * 1024.0 + v[0], (v[1] - mid[1]) * 1024.0 + v[1]];
            (Some((tip, distance(v, tip))), arriving)
        }
    };
    let outside_point = tip.map_or([v[0] + s1[0], v[1] + s1[1]], |(t, _)| t);
    let section = if turns { [outside_point, inner] } else { [inner, outside_point] };
    let mid = [(n1[0] + n2[0]) * 0.5, (n1[1] + n2[1]) * 0.5];
    let chord = (mid[1] * mid[1] + mid[0] * mid[0]).sqrt();
    // A turn whose arc would stay within a sixteenth of the tolerance of its chord (`[0xBEA9C8]`) gets one point for a
    // bevel, a cut or an arc: the leaving segment's outside edge starts where the arriving one's ends (`0x8136C0`,
    // `0x812E20`). A miter within its limit is its one point whatever the turn.
    let shallow = pen.tolerance * 0.0625 >= w - chord;
    let ends = |mut points: Vec<[f32; 2]>| {
        if shallow {
            points.truncate(1);
        }
        points
    };
    let outer = match pen.join {
        Join::Bevel => ends(vec![o1, o2]),
        Join::Miter => match tip {
            Some((tip, reach)) if reach <= w * pen.miter => vec![tip],
            Some((tip, reach)) => ends(miter_cut(pen, v, [o1, o2], tip, reach, chord)),
            None => ends(vec![o1, o2]),
        },
        Join::Round if shallow => vec![o1],
        Join::Round => {
            let mut at = (s1[1] as f64).atan2(s1[0] as f64) as f32;
            let mut end = (s2[1] as f64).atan2(s2[0] as f64) as f32;
            let sweep = if turns {
                if at < end {
                    end -= std::f32::consts::TAU;
                }
                at - end
            } else {
                if end < at {
                    end += std::f32::consts::TAU;
                }
                end - at
            };
            let steps = pen.arc_steps(sweep);
            let step = sweep / steps as f32;
            let mut arc = vec![o1];
            for _ in 0..steps {
                at = if turns { at - step } else { at + step };
                arc.push([(at as f64).cos() as f32 * w + v[0], (at as f64).sin() as f32 * w + v[1]]);
            }
            arc
        }
    };
    Corner { outer, inner: Some(inner), section, turns, doubles_back }
}

/// The two points of a miter whose unlimited point `tip`, `reach` from the corner `v`, is beyond the limit: a cut
/// across the bisector at exactly the limit's distance (`0x8136C0`). `o` are the outside edges' corners at `v` and
/// `chord` how far the middle between them is from it.
fn miter_cut(pen: &Pen, v: [f32; 2], o: [[f32; 2]; 2], tip: [f32; 2], reach: f32, chord: f32) -> Vec<[f32; 2]> {
    let w = pen.half_width;
    let limit = w * pen.miter;
    let mut beyond = reach - chord;
    if beyond == 0.0 {
        beyond = 1.0;
    }
    let short = limit - chord;
    let again = (short - w) + w;
    let t = (short + if beyond < again { beyond } else { again }) / (beyond * 2.0);
    // The exe takes the meeting point there and back from the corner before it cuts towards it.
    let toward = [(tip[0] - v[0]) + v[0], (tip[1] - v[1]) + v[1]];
    o.iter().map(|o| [(toward[0] - o[0]) * t + o[0], (toward[1] - o[1]) * t + o[1]]).collect()
}

/// Whether the segment between two cross-sections is twisted: the sections are parallel or cross one another
/// (`0x815156`..`0x815279`). Such a segment's inside corners are its own edges', not the joins' inside points.
fn twisted([a, b]: [[f32; 2]; 2], [c, d]: [[f32; 2]; 2], lengths: f32) -> bool {
    let (from, to) = ([b[0] - a[0], b[1] - a[1]], [d[0] - c[0], d[1] - c[1]]);
    let cross = to[1] * from[0] - to[0] * from[1];
    if cross.abs() < lengths * 0.01 {
        return true;
    }
    let gap = [a[0] - c[0], a[1] - c[1]];
    let inverse = 1.0 / cross;
    let s = (gap[1] * to[0] - gap[0] * to[1]) * inverse;
    let t = (gap[1] * from[0] - gap[0] * from[1]) * inverse;
    (0.0..=1.0).contains(&s) && (0.0..=1.0).contains(&t)
}

/// The length of the segment leaving each point of a run, the last point's being the way back to the first.
fn lengths_of(points: &[[f32; 2]]) -> Vec<f32> {
    (0..points.len()).map(|i| distance(points[i], points[(i + 1) % points.len()])).collect()
}

/// A square cap of an open run is its end segment made longer by the half width (`0x815650`), before anything else is
/// built from the points. The exe adds the half width to the segment's stored length rather than measuring again.
fn square_caps(pen: &Pen, points: &mut [[f32; 2]], lengths: &mut [f32]) {
    let (w, count) = (pen.half_width, points.len());
    if pen.start_cap == Cap::Square {
        let (a, b) = (points[0], points[1]);
        let inverse = 1.0 / lengths[0];
        points[0] = [a[0] - (b[0] - a[0]) * inverse * w, a[1] - (b[1] - a[1]) * inverse * w];
        lengths[0] += w;
    }
    if pen.end_cap == Cap::Square {
        let (a, b) = (points[count - 2], points[count - 1]);
        let length = lengths[count - 2];
        points[count - 1] = [((b[0] - a[0]) / length) * w + b[0], ((b[1] - a[1]) / length) * w + b[1]];
        lengths[count - 2] += w;
    }
}

/// The corners of a run: `None` at the two ends of an open one.
fn corners(pen: &Pen, points: &[[f32; 2]], lengths: &[f32], closed: bool) -> Vec<Option<Corner>> {
    let count = points.len();
    (0..count)
        .map(|i| {
            (closed || (i > 0 && i + 1 < count)).then(|| {
                let (before, after) = ((i + count - 1) % count, (i + 1) % count);
                let around = [points[before], points[i], points[after]];
                join(pen, around, [lengths[before], lengths[i], lengths[after]])
            })
        })
        .collect()
}

/// The polygons that cover one run, in the order of the run: two triangles a segment, the joins' fans and the round
/// caps, each a fan from its first point.
fn stroke_outline(pen: &Pen, mut points: Vec<[f32; 2]>, closed: bool, out: &mut Vec<Vec<[f32; 2]>>) {
    let count = points.len();
    if count < 2 {
        return;
    }
    let w = pen.half_width;
    let mut lengths = lengths_of(&points);
    if !closed {
        square_caps(pen, &mut points, &mut lengths);
        if pen.start_cap == Cap::Round {
            out.push(round_cap(pen, points[0], points[1]));
        }
    }
    let corners = corners(pen, &points, &lengths, closed);
    let segments = if closed { count } else { count - 1 };
    // An end of an open run has the two edges' own corners as its cross-section.
    let section = |i: usize, n: [f32; 2]| {
        let v = points[i];
        corners[i].as_ref().map_or([[v[0] - n[0], v[1] - n[1]], [v[0] + n[0], v[1] + n[1]]], |c| c.section)
    };
    let normals: Vec<[f32; 2]> = (0..segments)
        .map(|i| normal(points[i], points[(i + 1) % count], lengths[i], w))
        .collect();
    let twists: Vec<bool> = (0..segments)
        .map(|i| {
            let j = (i + 1) % count;
            // Past the end of an open run the exe makes up a point as far on as the segment before the last one is
            // long (`0x815ACE`..`0x815B61`), and tests the last cross-section against that.
            let beyond = if !closed && j == count - 1 { count - 2 } else { (j + 1) % count };
            let after = lengths[j] + lengths[beyond];
            corners[i].as_ref().is_some_and(|c| c.doubles_back) || twisted(section(i, normals[i]), section(j, normals[i]), after)
        })
        .collect();
    // The inside point both segments at `at` end at, unless one of them is twisted.
    let shared = |corner: &Corner, at: usize| {
        let before = (at + segments - 1) % segments;
        corner.inner.filter(|_| !twists[before] && !twists[at % segments])
    };
    for (i, &n) in normals.iter().enumerate() {
        // A join is a fan over its outside points, from the inside point its segments end at.
        if let Some(corner) = corners[i].as_ref().filter(|c| c.outer.len() > 1) {
            let mut fan = vec![shared(corner, i).unwrap_or(points[i])];
            fan.extend_from_slice(&corner.outer);
            out.push(fan);
        }
        // The segment's corners at the point `at`, `-n` side first; `leaving` at its start.
        let ends = |at: usize, leaving: bool| {
            let v = points[at];
            let mut ends = [[v[0] - n[0], v[1] - n[1]], [v[0] + n[0], v[1] + n[1]]];
            let Some(corner) = &corners[at] else { return ends };
            let outer_side = usize::from(!corner.turns);
            ends[outer_side] = corner.outer[if leaving { corner.outer.len() - 1 } else { 0 }];
            if let Some(inner) = shared(corner, at) {
                ends[1 - outer_side] = inner;
            }
            ends
        };
        let ([low_a, high_a], [low_b, high_b]) = (ends(i, true), ends((i + 1) % count, false));
        out.push(vec![low_a, high_a, high_b]);
        out.push(vec![low_a, high_b, low_b]);
    }
    if !closed && pen.end_cap == Cap::Round {
        out.push(round_cap(pen, points[count - 1], points[count - 2]));
    }
}

/// The polygons as triangles just as they lie, overlapping as the exe's stroker writes them (`0x815C60`).
fn fans(polygons: &[Vec<[f32; 2]>]) -> (Vec<[f32; 2]>, Vec<u32>) {
    let (mut vertices, mut indices) = (Vec::new(), Vec::new());
    for polygon in polygons {
        let first = vertices.len() as u32;
        vertices.extend_from_slice(polygon);
        indices.extend((1..polygon.len() as u32 - 1).flat_map(|i| [first, first + i, first + i + 1]));
    }
    (vertices, indices)
}

/// Whether painting a place twice with this line's paint shows.
fn shows_overlaps(line: &Line) -> bool {
    let partial = |c: &Rgba| c[3] > 0 && c[3] < 255;
    match &line.fill {
        None => partial(&line.color),
        Some(Fill::Solid(color)) => partial(color),
        Some(Fill::Gradient(gradient)) => gradient.stops.iter().any(|(_, color)| partial(color)),
        Some(Fill::Bitmap { .. }) => true,
    }
}

/// A polygon's side that is not level, top end first.
struct Side {
    top: [f64; 2],
    bottom: [f64; 2],
    /// Which way the side crosses a line drawn left to right, once every polygon goes round the same way.
    winding: i32,
}

impl Side {
    fn x_at(&self, y: f64) -> f64 {
        self.top[0] + (self.bottom[0] - self.top[0]) * ((y - self.top[1]) / (self.bottom[1] - self.top[1]))
    }
}

/// The heights at which two of the sides, sorted by top, cross inside both. `false` when more than `pairs` pairs of
/// sides share a height: it has stopped there, and `out` is not all of them.
fn crossings(sides: &[Side], out: &mut Vec<f64>, pairs: usize) -> bool {
    let mut seen = 0;
    for (i, a) in sides.iter().enumerate() {
        let (left, right) = (a.top[0].min(a.bottom[0]), a.top[0].max(a.bottom[0]));
        for b in sides[i + 1..].iter().take_while(|b| b.top[1] < a.bottom[1]) {
            seen += 1;
            if seen > pairs {
                return false;
            }
            if b.top[0].min(b.bottom[0]) >= right || b.top[0].max(b.bottom[0]) <= left {
                continue;
            }
            let d = [a.bottom[0] - a.top[0], a.bottom[1] - a.top[1]];
            let e = [b.bottom[0] - b.top[0], b.bottom[1] - b.top[1]];
            let cross = d[0] * e[1] - d[1] * e[0];
            if cross == 0.0 {
                continue;
            }
            let f = [b.top[0] - a.top[0], b.top[1] - a.top[1]];
            let s = (f[0] * e[1] - f[1] * e[0]) / cross;
            let t = (f[0] * d[1] - f[1] * d[0]) / cross;
            if s > 0.0 && s < 1.0 && t > 0.0 && t < 1.0 {
                out.push(a.top[1] + d[1] * s);
            }
        }
    }
    true
}

/// The most side-and-band visits one sweep makes, about a tenth of a second's worth. The most a shipped line needs
/// is a quarter of it.
const UNION_WORK: usize = 10_000_000;

/// The most pairs of sides one search for crossings looks at. The most a shipped line needs is under a third of it.
const UNION_PAIRS: usize = 20_000_000;

/// The union of each half of the polygons: the places the halves share are painted twice.
fn union_of_halves(polygons: &[Vec<[f32; 2]>]) -> (Vec<[f32; 2]>, Vec<u32>) {
    let (first, second) = polygons.split_at(polygons.len() / 2);
    let (mut vertices, mut indices) = union(first);
    let (more_vertices, more_indices) = union(second);
    let base = vertices.len() as u32;
    vertices.extend(more_vertices);
    indices.extend(more_indices.iter().map(|i| base + i));
    (vertices, indices)
}

/// Spans of one band this close, in twips, are the same side written twice.
const TOUCH: f64 = 1e-6;

/// The union of the polygons as triangles that do not overlap, so that a translucent line is painted once.
///
/// The polygons of a stroke lie on top of one another with sides all but coinciding, which lyon's fill tessellator
/// does not survive: it loses slivers and adds triangles far outside. So the plane is cut into bands at every corner
/// and crossing; inside a band no two sides cross, and what the winding leaves covered is a row of trapezoids. A
/// trapezoid bounded by the same two sides in successive bands is written once.
fn union(polygons: &[Vec<[f32; 2]>]) -> (Vec<[f32; 2]>, Vec<u32>) {
    let mut sides = Vec::new();
    let mut heights = Vec::new();
    for polygon in polygons {
        let ring: Vec<[f64; 2]> = polygon.iter().map(|q| q.map(f64::from)).collect();
        let next = |i: usize| ring[(i + 1) % ring.len()];
        let twice_area: f64 = (0..ring.len())
            .map(|i| {
                let [a, c] = [ring[i], next(i)].map(|q| [q[0] - ring[0][0], q[1] - ring[0][1]]);
                a[0] * c[1] - c[0] * a[1]
            })
            .sum();
        let way = if twice_area < 0.0 { -1 } else { 1 };
        for (i, &a) in ring.iter().enumerate() {
            let b = next(i);
            heights.push(a[1]);
            if a[1] < b[1] {
                sides.push(Side { top: a, bottom: b, winding: way });
            } else if a[1] > b[1] {
                sides.push(Side { top: b, bottom: a, winding: -way });
            }
        }
    }
    sides.sort_by(|a, b| a.top[1].total_cmp(&b.top[1]));
    // A line that lies on itself many times over costs the square of its length to search and to sweep, so past
    // either limit it is united half by half.
    if !crossings(&sides, &mut heights, if polygons.len() > 1 { UNION_PAIRS } else { usize::MAX }) {
        return union_of_halves(polygons);
    }
    heights.sort_by(f64::total_cmp);
    heights.dedup_by(|a, b| *a - *b < 1e-7);
    // The sweep visits every side once for each band it spans.
    let at = |y: f64| heights.partition_point(|h| *h < y);
    let work: usize = sides.iter().map(|s| at(s.bottom[1]) - at(s.top[1])).sum();
    if work > UNION_WORK && polygons.len() > 1 {
        return union_of_halves(polygons);
    }

    let mut trapezoids = Vec::new();
    // The trapezoids still growing, in the order of their sides: the two that bound each, and the height it started
    // at.
    let mut open: Vec<((usize, usize), f64)> = Vec::new();
    let mut growing: Vec<((usize, usize), f64)> = Vec::new();
    let mut covered: Vec<(usize, usize)> = Vec::new();
    let mut active: Vec<(f64, usize)> = Vec::new();
    let mut entering = 0;
    for band in heights.windows(2) {
        let (top, bottom) = (band[0], band[1]);
        let middle = (top + bottom) * 0.5;
        while entering < sides.len() && sides[entering].top[1] < middle {
            active.push((0.0, entering));
            entering += 1;
        }
        active.retain_mut(|(x, side)| {
            *x = sides[*side].x_at(middle);
            sides[*side].bottom[1] > middle
        });
        // Nearly in order already from the band above. Where two sides coincide, the one that opens a polygon comes
        // first (every ring goes the same way round, so a left side winds -1), or the cover would break there.
        active.sort_by(|a, b| a.0.total_cmp(&b.0).then(sides[a.1].winding.cmp(&sides[b.1].winding)).then(a.1.cmp(&b.1)));
        covered.clear();
        let (mut winding, mut left, mut closed_at) = (0, 0, f64::NEG_INFINITY);
        for &(x, side) in &active {
            if winding == 0 {
                // Spans that touch are one span: two trapezoids side by side would be rounded apart into a crack.
                left = match covered.last() {
                    Some(&(from, _)) if x - closed_at <= TOUCH => {
                        covered.pop();
                        from
                    }
                    _ => side,
                };
            }
            winding += sides[side].winding;
            if winding == 0 {
                covered.push((left, side));
                closed_at = x;
            }
        }
        // A span bounded by the same two sides as in the band above goes on growing; the others end here.
        covered.sort_unstable();
        growing.clear();
        let mut before = open.iter().copied().peekable();
        for &span in &covered {
            while let Some((ended, from)) = before.next_if(|(other, _)| *other < span) {
                trapezoids.push((ended, from, top));
            }
            let from = before.next_if(|(other, _)| *other == span).map_or(top, |(_, from)| from);
            growing.push((span, from));
        }
        trapezoids.extend(before.map(|(span, from)| (span, from, top)));
        std::mem::swap(&mut open, &mut growing);
    }
    if let Some(&end) = heights.last() {
        trapezoids.extend(open.into_iter().map(|(span, from)| (span, from, end)));
    }
    triangles(&sides, &trapezoids)
}

/// The trapezoids `(left side, right side), from, to` as triangles. A level edge takes in the corners every other
/// trapezoid has on it: an edge that passed one by would be rounded away from it, leaving a pinhole.
fn triangles(sides: &[Side], trapezoids: &[((usize, usize), f64, f64)]) -> (Vec<[f32; 2]>, Vec<u32>) {
    // The corners at each height, left to right.
    let mut level: HashMap<u64, Vec<f64>> = HashMap::new();
    for &((left, right), from, to) in trapezoids {
        for y in [from, to] {
            level.entry(y.to_bits()).or_default().extend([sides[left].x_at(y), sides[right].x_at(y)]);
        }
    }
    for corners in level.values_mut() {
        corners.sort_by(f64::total_cmp);
        corners.dedup();
    }
    let (mut vertices, mut indices) = (Vec::new(), Vec::new());
    for &((left, right), from, to) in trapezoids {
        let edge = |y: f64| {
            let (low, high) = (sides[left].x_at(y), sides[right].x_at(y));
            let mut edge = vec![low];
            edge.extend(level[&y.to_bits()].iter().copied().filter(|x| *x > low && *x < high));
            edge.push(high);
            edge
        };
        let (upper, lower) = (edge(from), edge(to));
        let base = vertices.len() as u32;
        vertices.extend(upper.iter().map(|x| [*x as f32, from as f32]));
        vertices.extend(lower.iter().rev().map(|x| [*x as f32, to as f32]));
        let below = |j: usize| base + (upper.len() + lower.len() - 1 - j) as u32;
        // Zip the two edges, stepping along whichever has the nearer next corner.
        let (mut i, mut j) = (0, 0);
        while i + 1 < upper.len() || j + 1 < lower.len() {
            if j + 1 == lower.len() || (i + 1 < upper.len() && upper[i + 1] <= lower[j + 1]) {
                indices.extend([base + i as u32, base + i as u32 + 1, below(j)]);
                i += 1;
            } else {
                indices.extend([base + i as u32, below(j + 1), below(j)]);
                j += 1;
            }
        }
    }
    (vertices, indices)
}

fn stroke_part(line: &Line, runs: &[Vec<Edge>], faded: bool) -> Result<Part, String> {
    let pen = Pen::of(line);
    let mut polygons = Vec::new();
    for run in runs {
        let (points, closed) = merged(polyline(run).into_iter());
        stroke_outline(&pen, points, closed, &mut polygons);
    }
    // The exe draws its stroker's triangles as they overlap, except a translucent or faded line more than 1.2 pixels
    // wide on screen, whose outline it tessellates whole (`0x807A83`, `0x808565`). The width on screen is not known
    // here, so the outline is taken for every draw that would show an overlap.
    let (vertices, indices) = if faded || shows_overlaps(line) { union(&polygons) } else { fans(&polygons) };
    let paint = match &line.fill {
        Some(fill) => paint_of(fill)?,
        None => Paint::Solid(line.color),
    };
    Ok(Part { paint, vertices, indices, stroke: true })
}

/// The 256 entries of a gradient's color ramp.
pub fn ramp(stops: &[(u8, Rgba)]) -> Vec<Rgba> {
    (0..=255u32)
        .map(|i| {
            let next = stops.iter().position(|(r, _)| *r as u32 >= i);
            match next {
                None => stops.last().map_or([0; 4], |s| s.1),
                Some(0) => stops[0].1,
                Some(n) => {
                    let (a, b) = (stops[n - 1], stops[n]);
                    let span = (b.0 - a.0) as f32;
                    let t = (i as f32 - a.0 as f32) / span.max(1.0);
                    std::array::from_fn(|k| (a.1[k] as f32 + (b.1[k] as f32 - a.1[k] as f32) * t).round() as u8)
                }
            }
        })
        .collect()
}

fn paint_of(fill: &Fill) -> Result<Paint, String> {
    Ok(match fill {
        Fill::Solid(c) => Paint::Solid(*c),
        Fill::Gradient(Gradient { kind, matrix, spread, stops, focal, .. }) => {
            // The gradient square spans ±16384 twips before its matrix. The fill's matrix is inverted on its own, as
            // `0x7DEE10` does (a singular one keeps an identity linear part and the translation `(-tx, -ty)`,
            // `0x75FC30`), and the square's scale (a power of two, exact) comes after.
            let unsquare = Matrix { a: 1.0 / 16384.0, d: 1.0 / 16384.0, ..Matrix::IDENTITY };
            let to_unit = unsquare.then(&matrix.set_inverse());
            Paint::Gradient { ramp: ramp(stops), kind: *kind, to_unit, spread: *spread, focal: *focal }
        }
        Fill::Bitmap { id, matrix, clamp, smooth } => {
            Paint::Bitmap { id: *id, to_pixels: matrix.set_inverse(), clamp: *clamp, smooth: *smooth }
        }
    })
}

/// A record walker: current point and styles, feeding the layer it builds.
fn walk(records: &[Record], fills: Vec<Fill>, lines: Vec<Line>, faded: bool) -> Result<Vec<Part>, String> {
    let mut parts = Vec::new();
    let mut layer = Layer::new(fills, lines);
    let (mut at, mut fill0, mut fill1, mut line) = (Point(0, 0), 0, 0, 0);
    for record in records {
        match record {
            Record::Style { move_to, fill0: f0, fill1: f1, line: l, styles } => {
                if let Some((fills, lines)) = styles {
                    let done = std::mem::replace(&mut layer, Layer::new(fills.clone(), lines.clone()));
                    done.finish(faded, &mut parts)?;
                    (fill0, fill1, line) = (0, 0, 0);
                }
                if let Some((x, y)) = move_to {
                    at = Point(*x, *y);
                }
                fill0 = f0.unwrap_or(fill0);
                fill1 = f1.unwrap_or(fill1);
                line = l.unwrap_or(line);
            }
            Record::Line { .. } | Record::Curve { .. } => {
                let edge = match record {
                    Record::Line { dx, dy } => Edge { from: at, control: None, to: Point(at.0 + dx, at.1 + dy) },
                    Record::Curve { cx, cy, ax, ay } => {
                        let c = Point(at.0 + cx, at.1 + cy);
                        Edge { from: at, control: Some(c), to: Point(c.0 + ax, c.1 + ay) }
                    }
                    Record::Style { .. } => unreachable!(),
                };
                at = edge.to;
                // An edge with one style on both sides bounds nothing.
                if fill0 != fill1 {
                    if fill0 != 0 {
                        layer.fill(fill0, edge.reversed());
                    }
                    if fill1 != 0 {
                        layer.fill(fill1, edge);
                    }
                }
                if line != 0 {
                    layer.line(line, edge);
                }
            }
        }
    }
    layer.finish(faded, &mut parts)?;
    Ok(parts)
}

/// A shape's triangles for a draw that leaves its colours opaque.
pub fn tessellate(shape: &Shape) -> Result<Vec<Part>, String> {
    walk(&shape.records, shape.fills.clone(), shape.lines.clone(), false)
}

/// A shape's triangles for a draw that fades it: no line paints a place twice.
pub fn tessellate_faded(shape: &Shape) -> Result<Vec<Part>, String> {
    walk(&shape.records, shape.fills.clone(), shape.lines.clone(), true)
}

fn lerp_i(a: i32, b: i32, t: f32) -> i32 {
    (a as f32 + (b - a) as f32 * t).round() as i32
}

fn lerp_color(a: Rgba, b: Rgba, t: f32) -> Rgba {
    std::array::from_fn(|k| (a[k] as f32 + (b[k] as f32 - a[k] as f32) * t).round() as u8)
}

fn lerp_fill(a: &Fill, b: &Fill, t: f32) -> Result<Fill, String> {
    Ok(match (a, b) {
        (Fill::Solid(x), Fill::Solid(y)) => Fill::Solid(lerp_color(*x, *y, t)),
        (Fill::Gradient(x), Fill::Gradient(y)) => Fill::Gradient(Gradient {
            matrix: x.matrix.lerp(&y.matrix, t),
            stops: x
                .stops
                .iter()
                .zip(&y.stops)
                .map(|(s, e)| (lerp_i(s.0 as i32, e.0 as i32, t) as u8, lerp_color(s.1, e.1, t)))
                .collect(),
            focal: x.focal + (y.focal - x.focal) * t,
            ..x.clone()
        }),
        (Fill::Bitmap { id, matrix: m0, clamp, smooth }, Fill::Bitmap { matrix: m1, .. }) => {
            Fill::Bitmap { id: *id, matrix: m0.lerp(m1, t), clamp: *clamp, smooth: *smooth }
        }
        _ => return Err("a morph whose two fills differ in kind".into()),
    })
}

/// An edge of a morph's shape, its points absolute.
#[derive(Clone, Copy)]
struct MorphEdge {
    /// A line's is the point half way along it.
    control: [f32; 2],
    to: [f32; 2],
    straight: bool,
}

/// Edges drawn with one set of styles from one move, as the exe's shape reader keeps them (`0x7F2530`): a style record
/// ends a path, a path with no edge is dropped, and a path that follows another without a move starts at the pen.
struct MorphPath {
    fill0: u32,
    fill1: u32,
    line: u32,
    from: [f32; 2],
    edges: Vec<MorphEdge>,
}

fn morph_paths(records: &[Record]) -> Vec<MorphPath> {
    let mut paths = Vec::new();
    let (mut at, mut fill0, mut fill1, mut line) = ((0i32, 0i32), 0, 0, 0);
    let twips = |p: (i32, i32)| [p.0 as f32, p.1 as f32];
    let mut path = MorphPath { fill0, fill1, line, from: [0.0, 0.0], edges: Vec::new() };
    for record in records {
        match record {
            Record::Style { move_to, fill0: f0, fill1: f1, line: l, .. } => {
                at = move_to.unwrap_or(at);
                fill0 = f0.unwrap_or(fill0);
                fill1 = f1.unwrap_or(fill1);
                line = l.unwrap_or(line);
                let done = std::mem::replace(&mut path, MorphPath { fill0, fill1, line, from: twips(at), edges: Vec::new() });
                if !done.edges.is_empty() {
                    paths.push(done);
                }
            }
            Record::Line { dx, dy } => {
                let control = [*dx as f32 * 0.5 + at.0 as f32, *dy as f32 * 0.5 + at.1 as f32];
                at = (at.0 + dx, at.1 + dy);
                path.edges.push(MorphEdge { control, to: twips(at), straight: true });
            }
            Record::Curve { cx, cy, ax, ay } => {
                let control = (at.0 + cx, at.1 + cy);
                at = (control.0 + ax, control.1 + ay);
                path.edges.push(MorphEdge { control: twips(control), to: twips(at), straight: false });
            }
        }
    }
    if !path.edges.is_empty() {
        paths.push(path);
    }
    paths
}

/// The two shapes of a morph read `t` of the way from one to the other (`0x7FDF30`). The exe pairs edges, not records:
/// each path it draws takes the fewer of what is left of the current start path and of the current end path, so either
/// shape may break its paths where the other does not. A path drawn has the start path's styles and begins between the
/// two current paths' moves, also where one of them is being continued, so there its first edge starts off the pen.
fn morph_between(start: &[MorphPath], end: &[MorphPath], t: f32) -> Vec<MorphPath> {
    let between = |a: [f32; 2], b: [f32; 2]| [(b[0] - a[0]) * t + a[0], (b[1] - a[1]) * t + a[1]];
    let mut out = Vec::new();
    // The path and the edge each shape is at.
    let (mut s, mut used_s, mut e, mut used_e) = (0, 0, 0, 0);
    while let (Some(a), Some(b)) = (start.get(s), end.get(e)) {
        let count = (a.edges.len() - used_s).min(b.edges.len() - used_e);
        let edges = a.edges[used_s..used_s + count]
            .iter()
            .zip(&b.edges[used_e..used_e + count])
            .map(|(x, y)| MorphEdge {
                control: between(x.control, y.control),
                to: between(x.to, y.to),
                straight: x.straight && y.straight,
            })
            .collect();
        out.push(MorphPath { fill0: a.fill0, fill1: a.fill1, line: a.line, from: between(a.from, b.from), edges });
        used_s += count;
        used_e += count;
        if used_s == a.edges.len() {
            (s, used_s) = (s + 1, 0);
        }
        if used_e == b.edges.len() {
            (e, used_e) = (e + 1, 0);
        }
    }
    out
}

/// A morph's shape at `ratio` of 65535, for a draw that leaves its colours opaque.
pub fn tessellate_morph(morph: &Morph, ratio: u16) -> Result<Vec<Part>, String> {
    morph_at(morph, ratio, false)
}

/// A morph's shape at `ratio` of 65535, for a draw that fades it: no line paints a place twice.
pub fn tessellate_morph_faded(morph: &Morph, ratio: u16) -> Result<Vec<Part>, String> {
    morph_at(morph, ratio, true)
}

fn morph_at(morph: &Morph, ratio: u16, faded: bool) -> Result<Vec<Part>, String> {
    let t = ratio as f32 / 65535.0;
    let fills = morph.fills.iter().map(|(a, b)| lerp_fill(a, b, t)).collect::<Result<Vec<_>, _>>()?;
    let lines = morph
        .lines
        .iter()
        .map(|(a, b)| {
            Ok(Line {
                width: lerp_i(a.width as i32, b.width as i32, t) as u16,
                color: lerp_color(a.color, b.color, t),
                fill: match (&a.fill, &b.fill) {
                    (Some(x), Some(y)) => Some(lerp_fill(x, y, t)?),
                    _ => None,
                },
                ..a.clone()
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    // Each point is rounded to the twips the record walker works in, so that edges which meet still do.
    let twips = |p: [f32; 2]| (p[0].round() as i32, p[1].round() as i32);
    let mut records = Vec::new();
    for path in morph_between(&morph_paths(&morph.start), &morph_paths(&morph.end), t) {
        let mut at = twips(path.from);
        records.push(Record::Style {
            move_to: Some(at),
            fill0: Some(path.fill0),
            fill1: Some(path.fill1),
            line: Some(path.line),
            styles: None,
        });
        for edge in path.edges {
            let to = twips(edge.to);
            records.push(if edge.straight {
                Record::Line { dx: to.0 - at.0, dy: to.1 - at.1 }
            } else {
                let control = twips(edge.control);
                Record::Curve { cx: control.0 - at.0, cy: control.1 - at.1, ax: to.0 - control.0, ay: to.1 - control.1 }
            });
            at = to;
        }
    }
    walk(&records, fills, lines, faded)
}

/// The exe's `0x815C60` (all of a line style's paths through GStroker) against [`merged`] and [`stroke_outline`].
#[cfg(test)]
mod fn_vectors_flash_miter {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    use super::*;

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// The sizes the spec gives the exe's lists: path points, and vertices and triangles of two 64-entry blocks.
    const POINTS: usize = 6;
    const ENTRIES: usize = 128;

    type P = [f32; 2];

    fn word(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().expect("a word"))
    }

    fn float(bytes: &[u8], at: usize) -> f32 {
        f32::from_bits(word(bytes, at))
    }

    /// One row: the pen and the run's points from the inputs, the exe's vertices and triangles from the outputs.
    fn row(c: &Case) -> (Pen, Vec<P>, Vec<P>, Vec<[usize; 3]>) {
        // Inputs are the spec's arguments in order: stroker 0, record 4, points 7.
        let (stroker, record, xy) = (&c.inputs[0], &c.inputs[4], &c.inputs[7]);
        let cap = |v: u32| match v {
            0 => Cap::Butt,
            1 => Cap::Square,
            _ => Cap::Round,
        };
        let join = match word(stroker, 0x00) {
            0 => Join::Miter,
            3 => Join::Round,
            4 => Join::Bevel,
            j => panic!("case {}: join {j}", c.index),
        };
        assert_eq!(float(stroker, 0x18).to_bits(), float(stroker, 0x1C).to_bits(), "case {}: one width", c.index);
        let pen = Pen {
            half_width: float(stroker, 0x18),
            join,
            start_cap: cap(word(stroker, 0x04)),
            end_cap: cap(word(stroker, 0x08)),
            miter: float(stroker, 0x0C),
            tolerance: float(stroker, 0x28),
        };
        let n = word(record, 4) as usize;
        assert!(n <= POINTS, "case {}: {n} points", c.index);
        let run = (0..n).map(|i| [float(xy, i * 8), float(xy, i * 8 + 4)]).collect();

        let (state, vertices, triangles) = (&c.outputs[0], &c.outputs[1], &c.outputs[2]);
        let (nv, nt) = (word(state, 0x44) as usize, word(state, 0x58) as usize);
        assert!(nv <= ENTRIES && nt <= ENTRIES, "case {}: {nv} vertices, {nt} triangles", c.index);
        let exe_vertices = (0..nv).map(|i| [float(vertices, i * 12), float(vertices, i * 12 + 4)]).collect();
        let exe_triangles = (0..nt)
            .map(|i| {
                let t = [0, 4, 8].map(|k| word(triangles, i * 12 + k) as usize);
                assert!(t.iter().all(|v| *v < nv), "case {}: triangle {t:?} of {nv} vertices", c.index);
                t
            })
            .collect();
        (pen, run, exe_vertices, exe_triangles)
    }

    /// The records of the paths a row's page holds, as `0x7F2530` writes them (the spec's header has the layout).
    fn page_records(page: &[u8], paths: usize) -> Vec<Record> {
        let int = |at: usize| word(page, at) as i32;
        let mut records = Vec::new();
        let mut at = 8;
        for _ in 0..paths {
            let [head, fill0, fill1, line] = [0, 1, 2, 3].map(|k| page[at + k] as u32);
            records.push(Record::Style {
                move_to: Some((int(at + 4), int(at + 8))),
                fill0: Some(fill0),
                fill1: Some(fill1),
                line: Some(line),
                styles: None,
            });
            let curves = word(page, at + 12);
            at += 16;
            for edge in 0..head >> 4 {
                if curves & (1 << edge) == 0 {
                    records.push(Record::Line { dx: int(at), dy: int(at + 4) });
                    at += 8;
                } else {
                    records.push(Record::Curve { cx: int(at), cy: int(at + 4), ax: int(at + 8), ay: int(at + 12) });
                    at += 16;
                }
            }
        }
        records
    }

    #[test]
    fn fn_007fdf30_a_morph_read_between_its_paths() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/007fdf30.vec")).expect("vectors");
        assert_eq!(v.header("function"), Some("0x007fdf30"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            // Inputs are the spec's arguments in order: character 2, start shape 6, end shape 7, their pages 8 and 9,
            // the output paths 10.
            let ratio = float(&c.inputs[2], 0x20);
            let [start, end] = [(6, 8), (7, 9)].map(|(shape, page)| {
                let paths = word(&c.inputs[shape], 0x38) as usize;
                assert!(paths <= 2, "case {}: {paths} paths", c.index);
                morph_paths(&page_records(&c.inputs[page], paths))
            });
            let ours = morph_between(&start, &end, ratio);
            // The counts the case laid the exe's output paths out with.
            let counts: Vec<usize> = [0x18, 0x3C, 0x60].iter().map(|at| word(&c.inputs[10], *at) as usize).filter(|n| *n > 0).collect();
            assert_eq!(ours.iter().map(|p| p.edges.len()).collect::<Vec<_>>(), counts, "case {}", c.index);
            for (i, path) in ours.iter().enumerate() {
                let record = &c.outputs[0][i * 0x24..];
                let styles = [word(record, 0), word(record, 4), word(record, 8)];
                assert_eq!([path.fill0, path.fill1, path.line], styles, "case {} path {i}: styles", c.index);
                let from = [word(record, 0x0C), word(record, 0x10)];
                assert_eq!(path.from.map(f32::to_bits), from, "case {} path {i}: move", c.index);
                for (j, edge) in path.edges.iter().enumerate() {
                    let exe = [0, 4, 8, 12].map(|k| word(&c.outputs[1 + i], j * 16 + k));
                    let port = [edge.control[0], edge.control[1], edge.to[0], edge.to[1]].map(f32::to_bits);
                    assert_eq!(port, exe, "case {} path {i} edge {j}", c.index);
                }
            }
        }
    }

    fn inside(t: [P; 3], q: [f64; 2]) -> bool {
        let t = t.map(|p| [p[0] as f64, p[1] as f64]);
        let side = |a: [f64; 2], b: [f64; 2]| (b[0] - a[0]) * (q[1] - a[1]) - (b[1] - a[1]) * (q[0] - a[0]);
        let s = [side(t[0], t[1]), side(t[1], t[2]), side(t[2], t[0])];
        s.iter().all(|v| *v > 0.0) || s.iter().all(|v| *v < 0.0)
    }

    /// The covered areas of two sets of triangles, sampled on a grid: a comparison of areas, not of bits. A sample
    /// counts when it and the four points `HAIR` twips around it are all covered by one set only: the two cut the same
    /// edges into different triangles, whose corners are rounded to `f32`. Returns the samples only `a` covers and only
    /// `b` covers.
    fn difference(a: &[[P; 3]], b: &[[P; 3]]) -> [u32; 2] {
        const GRID: u32 = 400;
        const HAIR: f64 = 0.002;
        let mut bounds = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for p in a.iter().chain(b).flatten() {
            bounds = [bounds[0].min(p[0]), bounds[1].min(p[1]), bounds[2].max(p[0]), bounds[3].max(p[1])];
        }
        let covered = |q: [f64; 2]| (a.iter().any(|t| inside(*t, q)), b.iter().any(|t| inside(*t, q)));
        let mut only = [0u32; 2];
        for ix in 0..GRID {
            for iy in 0..GRID {
                let q = [
                    bounds[0] as f64 + (bounds[2] - bounds[0]) as f64 * (ix as f64 + 0.4142) / GRID as f64,
                    bounds[1] as f64 + (bounds[3] - bounds[1]) as f64 * (iy as f64 + 0.7320) / GRID as f64,
                ];
                let (in_a, in_b) = covered(q);
                if in_a == in_b {
                    continue;
                }
                let around = [[HAIR, 0.0], [-HAIR, 0.0], [0.0, HAIR], [0.0, -HAIR]];
                if around.iter().all(|d| covered([q[0] + d[0], q[1] + d[1]]) == (in_a, in_b)) {
                    only[0] += in_a as u32;
                    only[1] += in_b as u32;
                }
            }
        }
        only
    }

    #[test]
    fn fn_00815c60_the_outline_of_a_stroked_path() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/00815c60.vec")).expect("vectors");
        assert_eq!(v.header("function"), Some("0x00815c60"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let mut report = String::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let (pen, run, exe, exe_triangles) = row(c);
            let (mut points, closed) = merged(run.clone().into_iter());
            let mut polygons = Vec::new();
            stroke_outline(&pen, points.clone(), closed, &mut polygons);
            let mut lengths = lengths_of(&points);
            if !closed && points.len() >= 2 {
                square_caps(&pen, &mut points, &mut lengths);
            }
            let ours = union(&polygons);

            let has = |list: &[P], p: P| list.iter().any(|q| q[0] == p[0] && q[1] == p[1]);
            // The outline's own points, bit for bit: every point the port puts on the outside of a join or a cap is one
            // of the exe's vertices.
            let mut outline = Vec::new();
            let count = points.len();
            if count >= 2 {
                for corner in corners(&pen, &points, &lengths, closed).into_iter().flatten() {
                    outline.extend(corner.outer);
                }
            }
            if !closed && count >= 2 {
                if pen.start_cap == Cap::Round {
                    outline.extend(round_cap(&pen, points[0], points[1]));
                }
                if pen.end_cap == Cap::Round {
                    outline.extend(round_cap(&pen, points[count - 1], points[count - 2]));
                }
            }
            let missing: Vec<P> = outline.into_iter().filter(|p| !has(&exe, *p)).collect();

            // The other way, bit for bit: every vertex of the exe's is a corner of the port's polygons, or one of the
            // points of a corner's cross-section (which the exe writes as vertices whether a triangle uses them or not).
            let mut all: Vec<P> = polygons.iter().flatten().copied().collect();
            if count >= 2 {
                for corner in corners(&pen, &points, &lengths, closed).into_iter().flatten() {
                    all.extend(corner.section);
                    all.extend(corner.inner);
                }
            }
            let unknown: Vec<P> = exe.iter().copied().filter(|e| !has(&all, *e)).collect();

            // The covered areas, sampled on a grid: a comparison of areas, not of bits. A sample counts when it and the
            // four points `HAIR` twips around it are all covered by one side only: the two sets cut the same edges into
            // different triangles, whose corners are rounded to `f32`.
            let exe_area: Vec<[P; 3]> = exe_triangles.iter().map(|t| t.map(|i| exe[i])).collect();
            // Both ways the port cuts the polygons into triangles: as they lie, and their union.
            let areas = [fans(&polygons), ours].map(|(vertices, indices)| {
                let area: Vec<[P; 3]> = indices.as_chunks::<3>().0.iter().map(|t| t.map(|i| vertices[i as usize])).collect();
                difference(&exe_area, &area)
            });
            if !missing.is_empty() || !unknown.is_empty() || areas != [[0, 0]; 2] {
                report += &format!(
                    "case {}: exe {} vertices {exe:?} {} triangles; port points not the exe's {missing:?}; exe vertices not the port's {unknown:?}; cells [only exe, only port] as they lie and united {areas:?}\n",
                    c.index,
                    exe.len(),
                    exe_triangles.len(),
                );
            }
        }
        assert!(report.is_empty(), "\n{report}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(fill0: Option<u32>, fill1: Option<u32>) -> Shape {
        Shape {
            bounds: [0, 100, 0, 100],
            fills: vec![Fill::Solid([255, 0, 0, 255])],
            lines: Vec::new(),
            records: vec![
                Record::Style { move_to: Some((0, 0)), fill0, fill1, line: None, styles: None },
                Record::Line { dx: 100, dy: 0 },
                Record::Line { dx: 0, dy: 100 },
                Record::Line { dx: -100, dy: 0 },
                Record::Line { dx: 0, dy: -100 },
            ],
        }
    }

    fn area(part: &Part) -> f32 {
        part.indices
            .chunks_exact(3)
            .map(|t| {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| part.vertices[i as usize]);
                ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs() / 2.0
            })
            .sum()
    }

    #[test]
    fn either_side_of_an_edge_fills_the_same_square() {
        for shape in [square(Some(1), None), square(None, Some(1))] {
            let parts = tessellate(&shape).expect("tessellate");
            assert_eq!(parts.len(), 1);
            assert_eq!(parts[0].paint, Paint::Solid([255, 0, 0, 255]));
            assert!((area(&parts[0]) - 10_000.0).abs() < 1.0, "{}", area(&parts[0]));
        }
    }

    #[test]
    fn edges_written_out_of_order_still_close() {
        let shape = Shape {
            bounds: [0, 100, 0, 100],
            fills: vec![Fill::Solid([1, 2, 3, 255])],
            lines: Vec::new(),
            records: vec![
                Record::Style { move_to: Some((100, 100)), fill0: None, fill1: Some(1), line: None, styles: None },
                Record::Line { dx: -100, dy: 0 },
                Record::Line { dx: 0, dy: -100 },
                Record::Style { move_to: Some((0, 0)), fill0: None, fill1: None, line: None, styles: None },
                Record::Line { dx: 100, dy: 0 },
                Record::Line { dx: 0, dy: 100 },
            ],
        };
        assert!((area(&tessellate(&shape).expect("tessellate")[0]) - 10_000.0).abs() < 1.0);
    }

    #[test]
    fn an_edge_with_one_style_each_side_draws_nothing() {
        assert!(tessellate(&square(Some(1), Some(1))).expect("tessellate").is_empty());
    }

    #[test]
    fn a_hole_is_cut_out_of_its_fill() {
        let mut shape = square(None, Some(1));
        shape.records.push(Record::Style { move_to: Some((25, 25)), fill0: Some(1), fill1: Some(0), line: None, styles: None });
        for (dx, dy) in [(50, 0), (0, 50), (-50, 0), (0, -50)] {
            shape.records.push(Record::Line { dx, dy });
        }
        assert!((area(&tessellate(&shape).expect("tessellate")[0]) - 7_500.0).abs() < 1.0);
    }

    /// Two triangles that share a slanted side, and the same side again from a third polygon on top of one, are covered
    /// by trapezoids that reach right across: no two of them meet along that side.
    #[test]
    fn a_shared_side_does_not_split_the_union() {
        let low = vec![[0.0, 0.0], [70.0, 30.0], [0.0, 30.0]];
        let high = vec![[0.0, 0.0], [70.0, 0.0], [70.0, 30.0]];
        let (vertices, indices) = union(&[low.clone(), high, low]);
        assert_eq!(indices.len(), 6, "{vertices:?}");
        assert_eq!(vertices, [[0.0, 0.0], [70.0, 0.0], [70.0, 30.0], [0.0, 30.0]]);
    }

    /// Two 100 by 20 bars that cross: opaque, their triangles overlap as the exe's do; translucent, the crossing is
    /// painted once.
    #[test]
    fn only_a_translucent_line_is_cut_so_that_nothing_paints_twice() {
        let bars = |alpha| {
            let line = Line { width: 20, color: [9, 9, 9, alpha], start_cap: 1, end_cap: 1, join: 0, miter: 3.0, fill: None, no_close: false };
            let records = vec![
                Record::Style { move_to: Some((0, 50)), fill0: None, fill1: None, line: Some(1), styles: None },
                Record::Line { dx: 100, dy: 0 },
                Record::Style { move_to: Some((50, 0)), fill0: None, fill1: None, line: None, styles: None },
                Record::Line { dx: 0, dy: 100 },
            ];
            let shape = Shape { bounds: [0, 100, 0, 100], fills: Vec::new(), lines: vec![line], records };
            area(&tessellate(&shape).expect("tessellate")[0])
        };
        assert!((bars(255) - 4_000.0).abs() < 1.0, "{}", bars(255));
        assert!((bars(128) - 3_600.0).abs() < 1.0, "{}", bars(128));
    }

    #[test]
    fn a_stroke_covers_its_width() {
        let shape = Shape {
            bounds: [0, 100, 0, 0],
            fills: Vec::new(),
            lines: vec![Line {
                width: 20,
                color: [9, 9, 9, 255],
                start_cap: 1,
                end_cap: 1,
                join: 0,
                miter: 3.0,
                fill: None,
                no_close: false,
            }],
            records: vec![
                Record::Style { move_to: Some((0, 0)), fill0: None, fill1: None, line: Some(1), styles: None },
                Record::Line { dx: 100, dy: 0 },
            ],
        };
        assert!((area(&tessellate(&shape).expect("tessellate")[0]) - 2_000.0).abs() < 1.0);
    }

    /// A shape's and a morph's line parts carry the stroke mark and their fill parts do not (a clip's drawing is a
    /// shape too, tessellated by the same call).
    #[test]
    fn only_line_parts_are_marked_as_strokes() {
        let line = Line { width: 20, color: [9, 9, 9, 255], start_cap: 0, end_cap: 0, join: 0, miter: 3.0, fill: None, no_close: false };
        let mut shape = square(None, Some(1));
        shape.lines = vec![line.clone()];
        if let Record::Style { line, .. } = &mut shape.records[0] {
            *line = Some(1);
        }
        let marks = |parts: Vec<Part>| parts.iter().map(|p| p.stroke).collect::<Vec<_>>();
        assert_eq!(marks(tessellate(&shape).expect("tessellate")), [false, true]);
        let fill = shape.fills[0].clone();
        let morph = Morph { fills: vec![(fill.clone(), fill)], lines: vec![(line.clone(), line)], start: shape.records.clone(), end: shape.records.clone() };
        assert_eq!(marks(tessellate_morph(&morph, 30_000).expect("morph")), [false, true]);
    }

    #[test]
    fn a_ramp_holds_its_ends_and_blends_between() {
        let r = ramp(&[(64, [0, 0, 0, 255]), (192, [255, 255, 255, 255])]);
        assert_eq!(r[0], [0, 0, 0, 255]);
        assert_eq!(r[255], [255, 255, 255, 255]);
        assert_eq!(r[128][0], 128);
    }

    #[test]
    fn a_gradient_maps_its_square_to_the_unit_range() {
        let fill = Fill::Gradient(Gradient {
            kind: GradientKind::Linear,
            matrix: Matrix { a: 0.5, tx: 1000.0, ..Matrix::IDENTITY },
            spread: 0,
            interpolation: 0,
            stops: vec![(0, [0; 4]), (255, [255; 4])],
            focal: 0.0,
        });
        let Paint::Gradient { to_unit, .. } = paint_of(&fill).expect("paint") else { panic!("a gradient") };
        assert_eq!(to_unit.apply(1000.0 + 8192.0, 0.0)[0], 1.0);
        assert_eq!(to_unit.apply(1000.0 - 8192.0, 0.0)[0], -1.0);
    }

    /// `0x7DEE10` inverts a fill's matrix with `GMatrix2D::SetInverse` (`0x75FC30`), which keeps an identity linear part
    /// and the translation `(-tx, -ty)` for a singular matrix; a gradient or bitmap fill with one is painted, not refused.
    #[test]
    fn a_fill_with_a_singular_matrix_is_painted_through_the_exe_inverse() {
        let singular = Matrix { a: 2.0, b: 4.0, c: 1.0, d: 2.0, tx: 30.0, ty: -50.0 };
        let bitmap = Fill::Bitmap { id: 7, matrix: singular, clamp: false, smooth: true };
        let Paint::Bitmap { to_pixels, .. } = paint_of(&bitmap).expect("a bitmap fill") else { panic!("a bitmap") };
        assert_eq!(to_pixels, Matrix { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: -30.0, ty: 50.0 });
        let gradient = Fill::Gradient(Gradient {
            kind: GradientKind::Radial,
            matrix: singular,
            spread: 0,
            interpolation: 0,
            stops: vec![(0, [0; 4]), (255, [255; 4])],
            focal: 0.0,
        });
        let Paint::Gradient { to_unit, .. } = paint_of(&gradient).expect("a gradient fill") else { panic!("a gradient") };
        assert_eq!(to_unit.apply(0.0, 0.0), [-30.0 / 16384.0, 50.0 / 16384.0]);
    }

    #[test]
    fn a_morph_reads_between_its_shapes() {
        let start = square(None, Some(1)).records;
        let end: Vec<Record> = start
            .iter()
            .map(|r| match r {
                Record::Line { dx, dy } => Record::Line { dx: dx * 2, dy: dy * 2 },
                other => other.clone(),
            })
            .collect();
        let fill = Fill::Solid([0, 0, 0, 255]);
        let morph = Morph { fills: vec![(fill.clone(), fill)], lines: Vec::new(), start, end };
        let at = |ratio| area(&tessellate_morph(&morph, ratio).expect("morph")[0]);
        assert!((at(0) - 10_000.0).abs() < 1.0);
        assert!((at(65535) - 40_000.0).abs() < 1.0);
        assert!((at(32768) - 22_500.0).abs() < 200.0, "{}", at(32768));
    }
}
