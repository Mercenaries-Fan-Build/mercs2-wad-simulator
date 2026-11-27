//! Retail gates of agent #10 ([`super::convex_agent`]) and the manifold ([`super::manifold`]) against
//! the winch capture `20261021_chris-jacobs-flying-winch.dmp` (pc-v10): every contact-manager point of
//! the capture, the stored separating normals the capture lets the GSK reproduce, and the 17 top-level
//! hull-vs-hull creates. Spec: the notes repo's [`docs/reverse_engineer/havok_contact/n5/gate.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n5/gate.md)
//! §3–§5 and `convex_convex.md` §2, §5.
//!
//! The data is in `gate_data/winch_narrowphase/`, written by the extractor `extract_b1.py` (the
//! notes' `n5/gate/extract.py` and `extract_top.py` readers, `ASDF_PYTHON_VERSION=3.12.9 python3 -I
//! extract_b1.py <n5/gate> <out>`) straight from the capture's memory, each file's header naming its
//! fields:
//! - `entries.txt`: the 63 agent3 #10 child entries (command 4) with contact points and the two
//!   point-less entries of the separating-normal gate, found as `n5/gate.md` §1 walks the bodies
//!   (body word `0x00B58A2C`, world `0x20007800`, collisionEntries, top entries, child streams; a
//!   command-3 ancestor swaps A and B as `FUN_0090C140` does), with each entry's cache, manifold,
//!   stored separating normal and, per manifold point, the 8 words of the manager point its id selects
//!   (idTable `[mgr + 0x20]`, point at `[mgr + 0x3C] + 0x30 + 0x20·k`). Those words are the expected
//!   values: captured memory, not a replay.
//! - `shapes.txt`: each shape once by address (a triangle by its `WpMeshShape16` and key, its vertices
//!   built as getChildShape `0x725600` does, by the extractor).
//! - `motions.txt`: each motion state once by address, the step's deltaTime and the tolerance.
//! - `tops.txt`: the 17 top-level #10 entries (`04 0a .. 80`, created and never processed).

use super::contact::ContactPoint;
use super::convex_agent::{create, process, AgentInput, ConvexAgent, ShapeB};
use super::gsk::{get_closest_point, GskCache};
use super::input::{CollisionInput, ContactMgr, ProcessOutput, QualityInputs};
use super::manifold::{refresh, Manifold, ManifoldPoint, VertexBuffer};
use super::motion::{quat_to_matrix, Motion};
use super::narrowphase::{linear_tim_info, mirror_flipped_point, plane_distance};
use super::shape::{a_inverse_times_b, inverse, BoxShape, Convex, ConvexTranslateShape, ConvexVerticesShape, Transform, TriangleShape, Vec4, WELDING_TYPE_NONE};
use super::world::StepInfo;
use super::x87::{ld, st};
use std::collections::HashMap;

const SHAPES: &str = include_str!("gate_data/winch_narrowphase/shapes.txt");
const MOTIONS: &str = include_str!("gate_data/winch_narrowphase/motions.txt");
const ENTRIES: &str = include_str!("gate_data/winch_narrowphase/entries.txt");
const TOPS: &str = include_str!("gate_data/winch_narrowphase/tops.txt");

fn w(s: &str) -> u32 {
    u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("hex word {s}: {e}"))
}

fn f(s: &str) -> f32 {
    f32::from_bits(w(s))
}

fn v4(t: &[&str]) -> Vec4 {
    [f(t[0]), f(t[1]), f(t[2]), f(t[3])]
}

fn bytes(s: &str) -> Vec<u8> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap_or_else(|e| panic!("hex bytes {s}: {e}"))).collect()
}

fn lines(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()).map(|l| l.split_whitespace().collect())
}

/// A captured shape: a convex, or a triangle of a collection.
enum Shape {
    Convex(Convex),
    Triangle(TriangleShape),
}

impl Shape {
    fn b(&self) -> ShapeB<'_> {
        match self {
            Shape::Convex(c) => ShapeB::Convex(c),
            Shape::Triangle(t) => ShapeB::Triangle(t),
        }
    }

    fn convex(&self) -> &Convex {
        match self {
            Shape::Convex(c) => c,
            Shape::Triangle(_) => panic!("a triangle on side A"),
        }
    }
}

fn build_shape(defs: &HashMap<&str, Vec<&str>>, r: &str) -> Shape {
    let t = defs.get(r).unwrap_or_else(|| panic!("shape {r} not in shapes.txt"));
    match t[0] {
        "HULL" => {
            let nb: usize = t[12].parse().unwrap();
            assert_eq!(t.len(), 13 + 12 * nb, "{r}: block words");
            let blocks = (0..nb).map(|b| [0, 1, 2].map(|row| [0, 1, 2, 3].map(|k| f(t[13 + 12 * b + 4 * row + k])))).collect();
            Shape::Convex(Convex::Vertices(ConvexVerticesShape { radius: f(t[2]), aabb_half_extents: v4(&t[4..8]), aabb_center: v4(&t[8..12]), rotated_vertices: blocks, num_vertices: t[3].parse().unwrap(), plane_equations: Vec::new() }))
        }
        "BOX" => Shape::Convex(Convex::Box(BoxShape { radius: f(t[2]), half_extents: v4(&t[3..7]) })),
        "XLATE" => {
            let Shape::Convex(child) = build_shape(defs, t[7]) else { panic!("{r}: a translate of a triangle") };
            let translation = v4(&t[3..7]);
            // The ctor 0x8CBAF0 copies the child's radius and zeroes the translation's w: the captured
            // wrapper holds both.
            let s = ConvexTranslateShape::new(child, translation);
            assert_eq!(s.radius.to_bits(), w(t[2]), "{r}: the translate's +0x10 is the child's radius");
            assert_eq!(translation[3].to_bits(), 0, "{r}: translation.w");
            Shape::Convex(Convex::Translate(Box::new(s)))
        }
        "TRI" => Shape::Triangle(TriangleShape { radius: f(t[2]), welding_info: 0, welding_type: WELDING_TYPE_NONE, is_extruded: t[19] == "1", vertices: [v4(&t[3..7]), v4(&t[7..11]), v4(&t[11..15])], extrusion: v4(&t[15..19]) }),
        k => panic!("{r}: shape kind {k}"),
    }
}

/// The capture's shapes, motion states (41 words from the cdBody's motion pointer), deltaTime and
/// tolerance.
struct Capture {
    shapes: HashMap<String, Shape>,
    motions: HashMap<String, Vec<u32>>,
    dt: f32,
    tolerance: f32,
}

impl Capture {
    fn load() -> Capture {
        let defs: HashMap<&str, Vec<&str>> = lines(SHAPES).map(|t| (t[1], t)).collect();
        let shapes = defs.keys().map(|r| (r.to_string(), build_shape(&defs, r))).collect();
        let (mut motions, mut dt, mut tolerance) = (HashMap::new(), None, None);
        for t in lines(MOTIONS) {
            match t[0] {
                "DT" => dt = Some(f(t[1])),
                "TOL" => tolerance = Some(f(t[1])),
                "MOT" => {
                    assert_eq!(t.len(), 2 + 41, "motion {}", t[1]);
                    motions.insert(t[1].to_string(), t[2..].iter().map(|s| w(s)).collect());
                }
                k => panic!("motions.txt: line kind {k}"),
            }
        }
        Capture { shapes, motions, dt: dt.expect("DT line"), tolerance: tolerance.expect("TOL line") }
    }

    fn shape(&self, r: &str) -> &Shape {
        self.shapes.get(r).unwrap_or_else(|| panic!("shape {r}"))
    }

    fn words(&self, m: &str) -> &[u32] {
        self.motions.get(m).unwrap_or_else(|| panic!("motion {m}"))
    }

    /// The captured motion-state transform (`+0x00`..`+0x3C`).
    fn transform(&self, m: &str) -> Transform {
        let mw = self.words(m);
        std::array::from_fn(|k| f32::from_bits(mw[k]))
    }

    fn lane(&self, m: &str, off: usize) -> Vec4 {
        let mw = self.words(m);
        std::array::from_fn(|k| f32::from_bits(mw[off / 4 + k]))
    }

    /// The motion as `linear_tim_info` reads it: com0 `+0x40`, com1 `+0x50`, deltaAngle `+0x90`,
    /// objectRadius `+0xA0` (the motion state sits at the motion's `+0x10`).
    fn motion(&self, m: &str) -> Motion {
        let mut b = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
        b.com0 = self.lane(m, 0x40);
        b.com1 = self.lane(m, 0x50);
        b.delta_angle = self.lane(m, 0x90);
        b.object_radius = f32::from_bits(self.words(m)[0xA0 / 4]);
        b
    }

    /// The integrator's transform from a swept transform (`0x8ED893`..`0x8ED943`, as
    /// `integrate.rs`): R = quatToMatrix `0x88D070` of `rot`, t = f32(com − R·comLocal), t.w =
    /// f32(com.w − 0). S2's replay rebuilds the start-of-step transform T0 this way from rot0 and
    /// com0.
    fn rebuild(&self, m: &str, rot_off: usize, com_off: usize) -> Transform {
        let mut b = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
        b.rotation = quat_to_matrix(self.lane(m, rot_off));
        b.com_local = self.lane(m, 0x80);
        let com = self.lane(m, com_off);
        let r = b.rotated_com_local();
        let mut t = [0.0f32; 16];
        for c in 0..3 {
            t[4 * c..4 * c + 4].copy_from_slice(&b.rotation[c]);
        }
        for k in 0..3 {
            t[12 + k] = st(ld(com[k]) - ld(r[k]));
        }
        t[15] = st(ld(com[3]) - 0.0);
        t
    }

    /// T1 rebuilt from rot1 `+0x70` and com1 `+0x50`, checked against the captured transform, and T0
    /// from rot0 `+0x60` and com0 `+0x40`.
    fn t0(&self, m: &str) -> Transform {
        let t1 = self.rebuild(m, 0x70, 0x50);
        assert_eq!(t1.map(f32::to_bits), self.transform(m).map(f32::to_bits), "{m}: the rebuild from rot1 and com1 is the captured transform");
        self.rebuild(m, 0x60, 0x40)
    }
}

/// One captured #10 child entry (`entries.txt`).
struct Entry<'a> {
    addr: &'a str,
    flipped: bool,
    a: &'a str,
    b: &'a str,
    ma: &'a str,
    mb: &'a str,
    ta: &'a str,
    tb: &'a str,
    /// The contact manager `[top + 8]`.
    mgr: &'a str,
    cache: GskCache,
    sep: Vec4,
    manifold: Manifold,
    /// (id, the captured manager point's 8 words).
    points: Vec<(u16, [u32; 8])>,
}

fn entries() -> Vec<Entry<'static>> {
    ENTRIES
        .lines()
        .filter(|l| l.starts_with("E "))
        .map(|l| {
            let mut parts = l.split(" | ");
            let t: Vec<&str> = parts.next().unwrap().split_whitespace().collect();
            let key = |k: &str| t.iter().position(|&x| x == k).unwrap_or_else(|| panic!("{}: field {k}", t[1])) + 1;
            let c = bytes(t[key("cache")]);
            let cache = GskCache {
                vertex_ids: [0, 1, 2, 3].map(|i| u16::from_le_bytes([c[2 * i], c[2 * i + 1]])),
                dim_a: c[8],
                dim_b: c[9],
                max_dims: c[10],
                flags: c[11],
            };
            let m = bytes(t[key("man")]);
            let (na, nb, np) = (m[0], m[1], usize::from(m[2]));
            let mpoints = (0..np).map(|i| {
                let p = &m[4 + 8 * i..];
                ManifoldPoint { dim_a: p[0], dim_b: p[1], contact_point_id: u16::from_le_bytes([p[2], p[3]]), vertices: [p[4], p[5], p[6], p[7]] }
            });
            let ti = 4 + 8 * np;
            let n = usize::from(na) + usize::from(nb);
            assert_eq!(m.len(), ti + 2 * n, "{}: manifold bytes", t[1]);
            let ids = (0..n).map(|i| u16::from_le_bytes([m[ti + 2 * i], m[ti + 2 * i + 1]])).collect();
            let manifold = Manifold { num_a: na, num_b: nb, points: mpoints.collect(), ids };
            let points: Vec<(u16, [u32; 8])> = parts
                .map(|p| {
                    let q: Vec<&str> = p.split_whitespace().collect();
                    (w(q[0]) as u16, std::array::from_fn(|k| w(q[2 + k])))
                })
                .collect();
            assert_eq!(points.len(), np, "{}: manager points", t[1]);
            Entry {
                addr: t[1],
                flipped: t[key("flip")] == "1",
                a: t[key("a")],
                b: t[key("b")],
                ma: t[key("ma")],
                mb: t[key("mb")],
                ta: t[key("ta")],
                tb: t[key("tb")],
                mgr: t[key("mgr")],
                cache,
                sep: v4(&t[key("sep")..key("sep") + 4]),
                manifold,
                points,
            }
        })
        .collect()
}

fn entry<'a>(all: &'a [Entry<'static>], addr: &str) -> &'a Entry<'static> {
    all.iter().find(|e| e.addr == addr).unwrap_or_else(|| panic!("entry {addr}"))
}

fn words(p: &ContactPoint) -> [u32; 8] {
    [p.position[0], p.position[1], p.position[2], p.position[3], p.separating_normal[0], p.separating_normal[1], p.separating_normal[2], p.separating_normal[3]].map(f32::to_bits)
}

/// A manager that refuses additions (a refresh adds none) and records removals.
struct Mgr {
    removed: Vec<u16>,
}

impl ContactMgr for Mgr {
    fn add_contact_point(&mut self, p: &ContactPoint) -> u16 {
        panic!("addContactPoint {:08x?} from a replay that only re-emits points", words(p));
    }

    fn remove_contact_point(&mut self, id: u16) {
        self.removed.push(id);
    }
}

fn collision_input(tolerance: f32) -> CollisionInput {
    CollisionInput { tolerance, aabb32_offset_low: [0.0; 4], aabb32_offset_high: [0.0; 4], aabb32_scale: [0.0; 4], step_info: StepInfo { start_time: 0.0, end_time: 0.0, delta_time: 0.0, inv_delta_time: 0.0 }, flag68: 0 }
}

/// The agent's aTb: the top entry's `FUN_008933D0`(A, B), and under a flipped (command 3) ancestor
/// `FUN_0090C140`'s rigid inverse of it (`FUN_008931E0`, `0x90C140`..`0x90C186`).
fn agent_a_t_b(e: &Entry, top_a: &Transform, top_b: &Transform) -> Transform {
    let t = a_inverse_times_b(top_a, top_b);
    if e.flipped {
        inverse(&t)
    } else {
        t
    }
}

/// The entry whose captured step ran the full path: its point 0, id 7, is that step's GSK point
/// (`n5/gate.md` §3).
const FULL_PATH_ENTRY: &str = "1d2c1090";

/// Gate: all 166 manager points of the capture (20 managers), every word bit-exact. For each entry
/// with points: the port's vertex buffer (`VertexBuffer::build`: A's and B's ids through their
/// convertVertexIds, the cdBodies' motion transforms) and `refresh` from point 0 on the entry's stored
/// normal, the refresh-only path of `FUN_00901510`; under a flipped ancestor each emitted point then
/// goes through [`mirror_flipped_point`] as `FUN_0090CF30` does (`0x90D4BD`). Entry `1d2c1090` runs
/// [`process`] on the full path instead (dT1 = quality `+0x0C`, which only selects the branch): the
/// GSK at the captured transform with the inverted aTb, the match, the refresh of the others from
/// index 1, and the GSK point under point 0's id. Each emitted point is compared with the captured
/// manager point of its id.
///
/// Counts pinned: 72 translate(box)-triangle points (box ids through the box `0x8A8300` and translate
/// `0x8CB860` conversions), 58 hull-triangle, 36 hull-triangle under a flipped parent (35 refreshed,
/// 1 GSK point).
#[test]
fn every_manager_point_of_the_winch_capture() {
    let cap = Capture::load();
    let qi = QualityInputs::opening_level().info0();
    let input = collision_input(cap.tolerance);
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut gsk_points = 0;
    let mut managers = std::collections::HashSet::new();
    for e in entries().iter().filter(|e| !e.points.is_empty()) {
        let (a, b) = (cap.shape(e.a).convex(), cap.shape(e.b));
        let (ta, tb) = (cap.transform(e.ma), cap.transform(e.mb));
        let mut output = ProcessOutput::default();
        let mut mgr = Mgr { removed: Vec::new() };
        if e.addr == FULL_PATH_ENTRY {
            let atb = agent_a_t_b(e, &cap.transform(e.ta), &cap.transform(e.tb));
            let inp = AgentInput { shape_a: a, shape_b: b.b(), world_from_a: &ta, world_from_b: &tb, a_t_b: &atb, input: &input, quality: &qi, dist_at_t1: qi.manifold_tim_distance };
            let mut agent = ConvexAgent { cache: e.cache, manifold: e.manifold.clone() };
            let mut sep = e.sep;
            process(&inp, &mut agent, &mut sep, &mut output, &mut mgr);
            assert_eq!(sep.map(f32::to_bits), e.sep.map(f32::to_bits), "{}: the GSK writes the captured sep", e.addr);
            gsk_points += 1;
        } else {
            let mut man = e.manifold.clone();
            let buf = VertexBuffer::build(&man, a, &ta, b.b().shape(), &tb, cap.tolerance, e.sep);
            refresh(&mut man, &buf, 0, &mut output, &mut mgr);
        }
        assert!(mgr.removed.is_empty(), "{}: removed {:?}", e.addr, mgr.removed);
        assert_eq!(output.points.len(), e.points.len(), "{}: points emitted", e.addr);
        for (id, expect) in &e.points {
            let p = output.points.iter().find(|p| p.id == u32::from(*id)).unwrap_or_else(|| panic!("{}: id {id:#x} not emitted", e.addr));
            let mut cp = p.point;
            if e.flipped {
                mirror_flipped_point(&mut cp);
            }
            assert_eq!(words(&cp), *expect, "{}: manager point id {id:#x}", e.addr);
        }
        managers.insert(e.mgr);
        let kind = match (a, b, e.flipped) {
            (Convex::Translate(_), Shape::Triangle(_), false) => "translate(box)-triangle",
            (Convex::Vertices(_), Shape::Triangle(_), false) => "hull-triangle",
            (Convex::Vertices(_), Shape::Triangle(_), true) => "hull-triangle flipped",
            _ => panic!("{}: an unexpected pair kind", e.addr),
        };
        *counts.entry(kind).or_default() += e.points.len();
    }
    assert_eq!(gsk_points, 1);
    assert_eq!(managers.len(), 20);
    assert_eq!(counts.get("translate(box)-triangle"), Some(&72));
    assert_eq!(counts.get("hull-triangle"), Some(&58));
    assert_eq!(counts.get("hull-triangle flipped"), Some(&36));
    assert_eq!(counts.values().sum::<usize>(), 166);
}

/// The GSK `get_closest_point` from the entry's captured cache at the agent's transforms.
fn gsk_sep(cap: &Capture, e: &Entry, ta: &Transform, top_a: &Transform, top_b: &Transform) -> Vec4 {
    let atb = agent_a_t_b(e, top_a, top_b);
    let (mut cache, mut sep, mut point) = (e.cache, [0.0f32; 4], [0.0f32; 4]);
    get_closest_point(cap.shape(e.a).convex(), cap.shape(e.b).b().shape(), &atb, ta, cap.tolerance, &mut cache, &mut sep, &mut point);
    sep
}

/// The agent's A transform and the top entry's two at T1 (captured) or T0 (rebuilt from the swept
/// transform, each motion's rebuild of T1 checked against the capture first).
fn transforms(cap: &Capture, e: &Entry, t0: bool) -> [Transform; 3] {
    let t = |m: &str| if t0 { cap.t0(m) } else { cap.transform(m) };
    [t(e.ma), t(e.ta), t(e.tb)]
}

/// Gate: the stored separating normals the capture lets the port's GSK reproduce (`n5/gate.md` §4),
/// all four words bit-exact unless stated:
/// - `1e35c270` at T0: sep.xyz from the GSK and sep.w through the 1n PLANE test
///   ([`plane_distance`]) with the top entry's linearTimInfo ([`linear_tim_info`] of the two captured
///   motions and the step's deltaTime);
/// - `1d2c1090` (flipped) at T1 with the inverted aTb;
/// - `1d953c10`, `1d953c70`, `1d953ca0` at T1 and at T0;
/// - `1d2c6ed0` (flipped): xyz only, at T1 and T0. Its sep.w (`0xBBEF24B1`) was written by a step whose
///   dT1 is not in the capture (the GSK's w is `0xBB2EE558`), so the w word is not determined by it.
#[test]
fn the_stored_separating_normals_of_the_winch_capture() {
    let cap = Capture::load();
    let all = entries();
    let e = entry(&all, "1e35c270");
    let [ta, tta, ttb] = transforms(&cap, e, true);
    let s = gsk_sep(&cap, e, &ta, &tta, &ttb);
    let lin = linear_tim_info(&cap.motion(e.ta), &cap.motion(e.tb), cap.dt);
    assert_eq!(s[..3].iter().map(|x| x.to_bits()).collect::<Vec<_>>(), e.sep[..3].iter().map(|x| x.to_bits()).collect::<Vec<_>>(), "1e35c270 T0 xyz");
    assert_eq!(plane_distance(&s, &lin).to_bits(), e.sep[3].to_bits(), "1e35c270 T0 w through the plane test");

    let e = entry(&all, "1d2c1090");
    assert!(e.flipped);
    let [ta, tta, ttb] = transforms(&cap, e, false);
    assert_eq!(gsk_sep(&cap, e, &ta, &tta, &ttb).map(f32::to_bits), e.sep.map(f32::to_bits), "1d2c1090 T1");

    for addr in ["1d953c10", "1d953c70", "1d953ca0"] {
        let e = entry(&all, addr);
        for t0 in [false, true] {
            let [ta, tta, ttb] = transforms(&cap, e, t0);
            assert_eq!(gsk_sep(&cap, e, &ta, &tta, &ttb).map(f32::to_bits), e.sep.map(f32::to_bits), "{addr} t0 {t0}");
        }
    }

    let e = entry(&all, "1d2c6ed0");
    assert!(e.flipped);
    for t0 in [false, true] {
        let [ta, tta, ttb] = transforms(&cap, e, t0);
        let s = gsk_sep(&cap, e, &ta, &tta, &ttb);
        assert_eq!(s[..3].iter().map(|x| x.to_bits()).collect::<Vec<_>>(), e.sep[..3].iter().map(|x| x.to_bits()).collect::<Vec<_>>(), "1d2c6ed0 t0 {t0} xyz");
    }
}

/// Gate: the 17 top-level hull-vs-hull entries (`n5/gate.md` §5): created by `FUN_009090C0` (header
/// `04 0a .. 80`, time −1.0, sep 0) and never processed, so their cache is the create's. The port's
/// [`create`] (`0x901380` → `0x92A8F0` for a non-triangle B) at the captured transforms, aTb =
/// `FUN_008933D0`(A, B), gives the captured 12 cache bytes and the zero manifold dword in 17 of 17.
#[test]
fn the_top_level_hull_creates_of_the_winch_capture() {
    let cap = Capture::load();
    let qi = QualityInputs::opening_level().info0();
    let input = collision_input(cap.tolerance);
    let mut n = 0;
    for t in lines(TOPS) {
        let key = |k: &str| t.iter().position(|&x| x == k).unwrap_or_else(|| panic!("{}: field {k}", t[1])) + 1;
        assert_eq!(t[key("hdr")], "040a0080", "{}", t[1]);
        assert_eq!(w(t[key("time")]), 0xBF80_0000, "{}", t[1]);
        assert!(t[key("sep")..key("sep") + 4].iter().all(|s| w(s) == 0), "{}", t[1]);
        let (a, b) = (cap.shape(t[key("a")]).convex(), cap.shape(t[key("b")]));
        let (ta, tb) = (cap.transform(t[key("ma")]), cap.transform(t[key("mb")]));
        let atb = a_inverse_times_b(&ta, &tb);
        let inp = AgentInput { shape_a: a, shape_b: b.b(), world_from_a: &ta, world_from_b: &tb, a_t_b: &atb, input: &input, quality: &qi, dist_at_t1: 0.0 };
        let agent = create(&inp);
        let c = agent.cache;
        let v = c.vertex_ids;
        let got = [v[0] as u8, (v[0] >> 8) as u8, v[1] as u8, (v[1] >> 8) as u8, v[2] as u8, (v[2] >> 8) as u8, v[3] as u8, (v[3] >> 8) as u8, c.dim_a, c.dim_b, c.max_dims, c.flags];
        assert_eq!(got.to_vec(), bytes(t[key("cache")]), "{}: cache", t[1]);
        assert_eq!(w(t[key("man")]), 0, "{}: manifold dword", t[1]);
        assert_eq!(agent.manifold, Manifold::empty(), "{}", t[1]);
        n += 1;
    }
    assert_eq!(n, 17);
}
