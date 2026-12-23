//! FaceFX evaluation: an actor's face graph driven by an anim's curves, solved into local
//! transforms for its face bones — the PC solve `FUN_00686ce0` and the SDK code it calls.
//!
//! | Step | PC v1.0 | PS3 v1.00 |
//! |---|---|---|
//! | curve value at `t` (Hermite / linear) | `0x7341a0` | `0x892e68` |
//! | curve → node by exact name (`FxAnim::Link`, `FindNode`) | `0x72afb0`, `0x72d2c0` | — |
//! | node value (`GetValue`, vtable `+0x18`) | `0x729b80` | `0x89d3b8` |
//! | `linear` link function | `0x731950` | `0x8a15d0` |
//! | bone-pose contributions (master bone list link) | `0x72ea80` | — |
//! | per-bone blend and the pose write | `0x686ce0` | — |
//!
//! A curve whose name is no node of the actor is evaluated and its value goes nowhere, as in the
//! game (`FindNode` returns null and the write-back is skipped). The game also feeds nodes "user
//! values" from its registers (`0x7276f0`); nothing here sets a register, so no node has one.
//!
//! The output is the face bone's LOCAL transform in the clip's (Havok) space, replacing whatever
//! the body clip gives that bone: the game writes it over the bone's slot of the local pose buffer
//! with X mirrored (`0x6877de`–`0x68784d`).

use crate::facefx_graph::{FaceGraphState, NodeWords};
use crate::pose::acos_41f160;
use mercs2_core::d3dx::neg_zero_minus;
use mercs2_formats::anim::QsTransform;
use mercs2_formats::facefx::{Actor, Anim, AnimGroup, Curve, NodeKind};

/// `FLT_EPSILON` (`[0xbeaac0]`): a pose node lighter than this adds nothing.
const EPSILON: f32 = 1.192_092_9e-7;
/// Above this quaternion dot product the blend is a plain lerp (`[0xbead70]`).
const SLERP_BELOW: f32 = 0.55;

/// A quaternion in FaceFX's `w, x, y, z` order.
type Quat = [f32; 4];

/// The segment cache of a curve (`curve+0x18`): the key index the last search ended on, `u32::MAX`
/// (`-1`) from the loader (`0x734100`).
pub const NO_SEGMENT: u32 = u32::MAX;

/// A curve's value at `t` (`0x7341a0`, `esi` the curve, `xmm1` = `t`, the value in `xmm0`), and the
/// cache the exe keeps at `curve+0x18`.
///
/// No key: 0. `t` at or before the first key (an ordered compare): the first key's value. `t` at or
/// after the last key, or one key: the last key's value. Else the search for the segment `i` with
/// `time[i] <= t < time[i+1]` starts at the cached index when `t >= time[cache]` and at 0 otherwise,
/// walks up the keys and, finding no window (a NaN `t`, keys out of order), takes the last segment
/// (keys `n-2`, `n-1`). The index it ends on is stored in `cache`. Every compare is an unordered
/// `comiss`, so a NaN `t` takes none of the early returns and the arithmetic on the last segment
/// returns the NaN. Interpolation 0 is Hermite, 1 linear, any other 0. For keys in non-decreasing
/// order the value does not depend on `cache`; for keys out of order it does.
///
/// A `cache` that is no key index (the loader's `-1`) starts the search at 0.
pub fn curve_evaluate(c: &Curve, t: f32, cache: &mut u32) -> f32 {
    let k = &c.keys;
    let n = k.len();
    if n == 0 {
        return 0.0;
    }
    if k[0].time() >= t {
        return k[0].value();
    }
    if t >= k[n - 1].time() {
        return k[n - 1].value();
    }
    if n == 1 {
        return k[0].value();
    }
    let last = n - 1;
    let mut i = match k.get(*cache as usize) {
        Some(cached) if t >= cached.time() => *cache as usize,
        _ => 0,
    };
    while i < last && !(t >= k[i].time() && k[i + 1].time() > t) {
        i += 1;
    }
    *cache = i as u32;
    let seg = if i == last { last - 1 } else { i };
    let ([t0, v0, _, out0], [t1, v1, in1, _]) = (k[seg].0, k[seg + 1].0);
    match c.interpolation {
        0 => {
            let dt = t1 - t0;
            let s = (t - t0) / dt;
            let (m0, m1) = (out0 * dt, in1 * dt);
            // `0x734314`-`0x734320`: the incoming slope is added before the outgoing one.
            let a = 2.0 * v0 - 2.0 * v1 + m1 + m0;
            let b = 3.0 * v1 - 3.0 * v0 - 2.0 * m0 - m1;
            ((a * s + b) * s + m0) * s + v0
        }
        1 => (t - t0) / (t1 - t0) * (v1 - v0) + v0,
        _ => 0.0,
    }
}

/// A curve's value at `t` (`0x7341a0`) with the segment cache at its loader value: [`curve_evaluate`].
/// Always `Ok`; the signature keeps the earlier callers compiling.
pub fn curve_value(c: &Curve, t: f32) -> Result<f32, String> {
    let mut cache = NO_SEGMENT;
    Ok(curve_evaluate(c, t, &mut cache))
}

/// Whether anim time `t` is within the anim (`0x72af60`, its first test): `comiss t, [anim+0x1c];
/// jbe` falls through to the evaluation for `t <= end` and for a NaN `t`, and returns 0 only for
/// `t > end`.
pub fn anim_in_range(anim: &Anim, t: f32) -> bool {
    t.partial_cmp(&anim.bounds().1) != Some(std::cmp::Ordering::Greater)
}

/// `FxAnim::Evaluate` (`0x72af60`): returns false at once past the anim's end, else evaluates every
/// curve at `t` (`0x7341a0`, [`curve_value`]) and hands curve `i`'s value to `sink`, where the exe
/// writes it to the curve's node (`[curve+0x20]+0x10`), and returns true.
pub fn evaluate_anim(anim: &Anim, t: f32, mut sink: impl FnMut(usize, f32)) -> Result<bool, String> {
    if !anim_in_range(anim, t) {
        return Ok(false);
    }
    for (i, c) in anim.curves.iter().enumerate() {
        sink(i, curve_value(c, t)?);
    }
    Ok(true)
}

/// `[0xBEAFA4]`: the default of the anim's float at `+0x20` (`0.16`).
pub const DEFAULT_F20: f32 = f32::from_bits(0x3E23_D70A);
/// `[0xBEB588]`: the default of the anim's float at `+0x24` (`0.22`).
pub const DEFAULT_F24: f32 = f32::from_bits(0x3E61_47AE);
/// `[0xB9B664]`: the default end time at `+0x1C` (`1.0`).
const DEFAULT_END: f32 = 1.0;

/// The exe's anim object (`0x58` bytes, vtable `0xBD24FC`, base class vtable `0xBD2674`). The parsed form is
/// [`Anim`]; the start and end times and the link flag sit beside it here. The interned-name handle at `+4` of every
/// SDK object is a [`String`] (the null name `[0x17CF0E0]` is the empty string); a handle's reference count has no
/// counterpart.
///
/// Offsets: `+0x04` name handle ([`Anim::name`]), `+0x08` word (0 from the constructor), `+0x0C` curve array
/// (data, capacity, count; [`Anim::curves`]), `+0x18` start time, `+0x1C` end time, `+0x20` / `+0x24`
/// ([`Anim::f20`] / [`Anim::f24`]), `+0x28` bone-weight array (data, capacity, count; [`Anim::bone_weights`]), `+0x34` the
/// link flag (a byte), `+0x38` and `+0x44` two FxStrings (data, capacity, length; [`Anim::s38`] / [`Anim::s44`]),
/// `+0x50` [`Anim::u50`] (`0xFFFFFFFF` is `None`), `+0x54` a word (0 from the constructor).
#[derive(Debug, Clone, PartialEq)]
pub struct FxAnimObject {
    /// The parsed fields the object holds.
    pub anim: Anim,
    /// `+0x18`.
    pub start: f32,
    /// `+0x1C`.
    pub end: f32,
    /// `+0x34`: set once the anim's curves are bound to the face graph's nodes.
    pub linked: bool,
    /// `+0x08`.
    pub word8: u32,
    /// `+0x54`.
    pub word54: u32,
}

impl FxAnimObject {
    /// The anim constructor `0x72AD90`: no curves, no weights, empty names, start 0, end `1.0`, the floats at `+0x20` /
    /// `+0x24` at their defaults, not linked, `+0x50` unset.
    pub fn new() -> FxAnimObject {
        FxAnimObject {
            anim: Anim {
                name: String::new(),
                curves: Vec::new(),
                f20: DEFAULT_F20,
                f24: DEFAULT_F24,
                bone_weights: Vec::new(),
                s38: String::new(),
                s44: String::new(),
                u50: None,
            },
            start: 0.0,
            end: DEFAULT_END,
            linked: false,
            word8: 0,
            word54: 0,
        }
    }

    /// The anim copy constructor `0x72AE50`: the name (`0x728160`), the word at `+8`, the curve array (`0x72BB10`), the
    /// floats at `+0x18`, `+0x1C`, `+0x20`, `+0x24`, the bone-weight array (`0x72BB80`), the link flag, the two FxStrings
    /// at `+0x38` / `+0x44` (`0x728DC0`), `+0x50` and `+0x54` of `self`. The exe moves the four floats through the x87
    /// stack, which quiets a signalling NaN; the copy here keeps the bits.
    pub fn duplicate(&self) -> FxAnimObject {
        FxAnimObject {
            anim: Anim {
                name: self.anim.name.clone(),
                curves: self.anim.curves.clone(),
                f20: self.anim.f20,
                f24: self.anim.f24,
                bone_weights: self.anim.bone_weights.clone(),
                s38: self.anim.s38.clone(),
                s44: self.anim.s44.clone(),
                u50: self.anim.u50,
            },
            start: self.start,
            end: self.end,
            linked: self.linked,
            word8: self.word8,
            word54: self.word54,
        }
    }
}

impl Default for FxAnimObject {
    fn default() -> FxAnimObject {
        FxAnimObject::new()
    }
}

/// The anim group the exe allocates (`0x72AC90`: `new` of `0x14` bytes through `0x72DF00`, then the constructor): the
/// null name at `+4` and an empty anim array at `+8` (data, capacity, count). The exe's result is null when the
/// allocation fails; an allocation here cannot.
pub fn new_anim_group() -> AnimGroup {
    AnimGroup { name: String::new(), anims: Vec::new() }
}

struct Link {
    input: usize,
    params: Vec<f32>,
}

/// Which `GetValue` (vtable `+0x18`) a node's class has.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Evaluation {
    /// `0x729B80`: the base class's, which the bone-pose, combiner and target nodes keep.
    Links,
    /// `0x731220`: `FxDeltaNode`.
    Delta,
    /// `0x7348A0`: `FxCurrentTimeNode`.
    CurrentTime,
}

struct Node {
    min: f32,
    max: f32,
    sum: bool,
    links: Vec<Link>,
    evaluation: Evaluation,
}

/// One bone-pose node's hold on a master bone (`0x72ea80`): its offset from the reference pose and
/// its absolute rotation.
struct Contribution {
    pose: usize,
    d_pos: [f32; 3],
    rot: Quat,
    d_scale: [f32; 3],
}

struct FaceBone {
    name: String,
    pos: [f32; 3],
    rot: Quat,
    scale: [f32; 3],
    /// `+0x30`: the reference rotation conjugated, `-0.0 - v` on x, y, z (the loader, `0x72f0d1`-`0x72f0fc`).
    conj: Quat,
    contributions: Vec<Contribution>,
}

/// An actor ready to solve: its graph, with each link's input resolved, and its master bones with
/// their contributions.
pub struct FaceRig {
    names: Vec<String>,
    nodes: Vec<Node>,
    /// The bone-pose nodes, in face-graph order: the weight array's order.
    poses: Vec<usize>,
    bones: Vec<FaceBone>,
}

/// An anim bound to a rig: each curve with the node it writes, if the actor has one of its name.
pub struct BoundAnim<'a> {
    pub anim: &'a Anim,
    targets: Vec<Option<usize>>,
}

impl<'a> BoundAnim<'a> {
    /// Curves that drive a node, and curves whose name is no node of the actor.
    pub fn bound_and_unbound(&self) -> (Vec<&'a str>, Vec<&'a str>) {
        let names = |bound: bool| {
            self.anim.curves.iter().zip(&self.targets).filter(|(_, t)| t.is_some() == bound).map(|(c, _)| c.name.as_str()).collect()
        };
        (names(true), names(false))
    }
}

/// A face bone's solved local transform, by its name.
#[derive(Debug, Clone, PartialEq)]
pub struct FaceBonePose {
    pub name: String,
    pub local: QsTransform,
}

impl FaceRig {
    pub fn new(actor: &Actor) -> Result<FaceRig, String> {
        let names: Vec<String> = actor.nodes.iter().map(|n| n.name.clone()).collect();
        let find = |n: &str| names.iter().position(|m| m == n);
        let mut nodes = Vec::with_capacity(actor.nodes.len());
        for n in &actor.nodes {
            let sum = match n.input_operation {
                0 => true,
                1 => false,
                op => return Err(format!("node {:?}: input operation {op} is neither sum (0) nor multiply (1)", n.name)),
            };
            let mut links = Vec::new();
            for l in &n.links {
                // Only `linear` is spelled in the retail archives; another function's name is not
                // guessed.
                if l.function != "linear" {
                    return Err(format!("node {:?}: link function {:?} is not evaluated", n.name, l.function));
                }
                let input = find(&l.input).ok_or_else(|| format!("node {:?}: link from {:?}, no such node", n.name, l.input))?;
                links.push(Link { input, params: l.params.clone() });
            }
            let evaluation = match n.kind {
                NodeKind::Delta => Evaluation::Delta,
                NodeKind::CurrentTime => Evaluation::CurrentTime,
                NodeKind::BonePose(_) | NodeKind::Combiner | NodeKind::GenericTarget | NodeKind::MorphTarget => Evaluation::Links,
            };
            nodes.push(Node { min: n.min, max: n.max, sum, links, evaluation });
        }
        let poses: Vec<usize> =
            actor.nodes.iter().enumerate().filter(|(_, n)| matches!(n.kind, NodeKind::BonePose(_))).map(|(i, _)| i).collect();
        let bones = actor
            .master_bones
            .iter()
            .map(|m| {
                let b = &m.bone;
                let contributions = poses
                    .iter()
                    .enumerate()
                    .flat_map(|(k, &ni)| {
                        let NodeKind::BonePose(pb) = &actor.nodes[ni].kind else { unreachable!() };
                        pb.iter().filter(|p| p.name == b.name).map(move |p| Contribution {
                            pose: k,
                            d_pos: [p.position[0] - b.position[0], p.position[1] - b.position[1], p.position[2] - b.position[2]],
                            rot: p.rotation,
                            d_scale: [p.scale[0] - b.scale[0], p.scale[1] - b.scale[1], p.scale[2] - b.scale[2]],
                        })
                    })
                    .collect();
                let r = b.rotation;
                let conj = [r[0], neg_zero_minus(r[1]), neg_zero_minus(r[2]), neg_zero_minus(r[3])];
                FaceBone { name: b.name.clone(), pos: b.position, rot: b.rotation, scale: b.scale, conj, contributions }
            })
            .collect();
        Ok(FaceRig { names, nodes, poses, bones })
    }

    /// The face bones' names, in master-bone order.
    pub fn bone_names(&self) -> impl Iterator<Item = &str> {
        self.bones.iter().map(|b| b.name.as_str())
    }

    /// Bind `anim`'s curves to this actor's nodes by exact name: the work of `FxAnim::Link` (`0x72afb0`),
    /// which gives each curve the node `FindNode` (`0x72d2c0`) returns, the first node of the container
    /// whose name equals the curve's, or none. The exe keeps the result in the curve (`+0x20`); this
    /// returns it, so a binding is made at each use.
    pub fn bind<'a>(&self, anim: &'a Anim) -> BoundAnim<'a> {
        let targets = anim.curves.iter().map(|c| self.names.iter().position(|n| *n == c.name)).collect();
        BoundAnim { anim, targets }
    }

    /// The bone-pose nodes' names, in face-graph order.
    pub fn pose_names(&self) -> impl Iterator<Item = &str> {
        self.poses.iter().map(|&n| self.names[n].as_str())
    }

    /// The words of this rig's nodes as a new actor holds them.
    fn new_words(&self) -> Vec<NodeWords> {
        vec![NodeWords::new(); self.nodes.len()]
    }

    /// Solve the face at anim time `t` (seconds) on new node words. Past the anim's end ([`Anim::bounds`]) nothing
    /// is evaluated (`0x72af60`), so no node has a track value and, the retail graphs holding only bone-pose and
    /// combiner nodes, the bones sit at the reference pose.
    pub fn solve(&self, bound: &BoundAnim, t: f32) -> Result<Vec<FaceBonePose>, String> {
        let mut words = self.new_words();
        evaluate_anim(bound.anim, t, |i, v| {
            if let Some(n) = bound.targets[i] {
                words[n].track = v;
            }
        })?;
        Ok(self.solve_words(&mut words))
    }

    /// Solve the face from an actor's graph as [`FxPlayer::update_graph`] left it. `graph` is the state of the actor
    /// this rig was made from.
    pub fn solve_state(&self, graph: &mut FaceGraphState) -> Vec<FaceBonePose> {
        self.solve_words(&mut graph.nodes)
    }

    /// Node `node`'s `GetValue` (vtable `+0x18`) on `graph`'s words, the state of the actor this rig was made from;
    /// none when the rig has no such node.
    pub fn node_value(&self, node: usize, graph: &mut FaceGraphState) -> Option<f32> {
        (node < self.nodes.len() && graph.nodes.len() == self.nodes.len()).then(|| self.value(node, &mut graph.nodes))
    }

    /// Solve the face with node `name`'s track at 1 and every other track unset: one pose at full
    /// weight (and whatever it drives through the graph's links).
    pub fn hold(&self, name: &str) -> Result<Vec<FaceBonePose>, String> {
        let n = self.names.iter().position(|m| m == name).ok_or_else(|| format!("no node {name:?}"))?;
        let mut words = self.new_words();
        words[n].track = 1.0;
        Ok(self.solve_words(&mut words))
    }

    /// The pose weights are the bone-pose nodes' values in face-graph order (`0x686ce0`), then each bone is blended.
    fn solve_words(&self, words: &mut [NodeWords]) -> Vec<FaceBonePose> {
        let weights: Vec<f32> = self.poses.iter().map(|&n| self.value(n, words)).collect();
        self.bones.iter().map(|b| FaceBonePose { name: b.name.clone(), local: blend(b, &weights) }).collect()
    }

    /// The face bones at the reference pose (every node 0): what the solve gives past an anim's end.
    pub fn reference_pose(&self) -> Vec<FaceBonePose> {
        let weights = vec![0.0; self.poses.len()];
        self.bones.iter().map(|b| FaceBonePose { name: b.name.clone(), local: blend(b, &weights) }).collect()
    }

    /// What a link's `linear` function (`0x731950`) leaves in `st0` for input value `x`: with two parameters
    /// `x * p0 + p1`, with one `x * p0`, else `x`. Its result is not rounded to f32 before the caller uses it, so it is
    /// an f64 here, for the 53-bit control word: the pose work of `0x686ce0` is taken to run at it, not on the 24-bit
    /// device thread `0x876400` (inferred, not read from a caller of `0x686ce0`).
    fn link_value(&self, l: &Link, words: &mut [NodeWords]) -> f64 {
        let x = f64::from(self.value(l.input, words));
        match *l.params.as_slice() {
            [p0, p1] => x * f64::from(p0) + f64::from(p1),
            [p0] => x * f64::from(p0),
            _ => x,
        }
    }

    /// A node's `GetValue` (vtable `+0x18`): the value at `+0x0C` when set, else the class's evaluation, which sets
    /// it. A word is unset when it equals [`UNSET_TIME_F32`] (a NaN is set).
    fn value(&self, n: usize, words: &mut [NodeWords]) -> f32 {
        let node = &self.nodes[n];
        match node.evaluation {
            Evaluation::Links => self.link_node_value(n, words),
            Evaluation::Delta => {
                // `0x731220`: only the first link; no clamp, and neither the track nor the user value.
                if words[n].value == UNSET_TIME_F32 {
                    if let Some(l) = node.links.first() {
                        let y = self.link_value(l, words) as f32;
                        let w = &mut words[n];
                        w.value = if w.previous == UNSET_TIME_F32 { 0.0 } else { y - w.previous };
                        w.previous = y;
                    }
                }
                let w = &mut words[n];
                if w.value == UNSET_TIME_F32 {
                    w.value = 0.0;
                }
                w.value
            }
            Evaluation::CurrentTime => {
                // `0x7348a0`: the track value joined by the user value; no links and no clamp.
                let w = &mut words[n];
                if w.value == UNSET_TIME_F32 {
                    w.value = w.track;
                    if w.user != UNSET_TIME_F32 {
                        match w.user_op {
                            0 => w.value = w.user + w.track,
                            1 => w.value = w.user * w.track,
                            2 => w.value = w.user,
                            _ => {}
                        }
                    }
                }
                if w.value == UNSET_TIME_F32 {
                    w.value = 0.0;
                }
                w.value
            }
        }
    }

    /// `0x729b80`: the links' sum or product plus the track value, or the track value alone without links; the user
    /// value joins it; then the clamp to the node's range. A node with neither links, track nor user value is 0,
    /// unclamped. A link whose function has the correction flag (function `+0x20`, `0x733de0`) does not occur: the
    /// only function read is `linear`.
    fn link_node_value(&self, n: usize, words: &mut [NodeWords]) -> f32 {
        if words[n].value != UNSET_TIME_F32 {
            return words[n].value;
        }
        let node = &self.nodes[n];
        if node.links.is_empty() {
            let w = &mut words[n];
            if w.track != UNSET_TIME_F32 {
                w.value = w.track;
            }
            if w.user != UNSET_TIME_F32 {
                if w.value == UNSET_TIME_F32 {
                    w.value = if w.user_op == 0 { 0.0 } else { 1.0 };
                }
                // `0x729d5c` / `0x729d63`: the user value is the instruction's destination operand.
                let base = w.value;
                match w.user_op {
                    0 => w.value = w.user + base,
                    1 => w.value = w.user * base,
                    2 => w.value = w.user,
                    _ => {}
                }
            }
        } else {
            // `0x729c27` / `0x729c56`: `acc` is rounded to f32 once per link, after the add or multiply.
            let mut acc: f32 = if node.sum { 0.0 } else { 1.0 };
            for l in &node.links {
                let y = self.link_value(l, words);
                acc = if node.sum { (y + f64::from(acc)) as f32 } else { (y * f64::from(acc)) as f32 };
            }
            let w = &mut words[n];
            // `0x729cb1`, `0x729cda` / `0x729ce0`: the track, then the user value, are the destination operands.
            let tracked = if w.track != UNSET_TIME_F32 { w.track + acc } else { acc };
            w.value = if w.user == UNSET_TIME_F32 {
                tracked
            } else {
                match w.user_op {
                    0 => w.user + tracked,
                    1 => w.user * tracked,
                    2 => w.user,
                    _ => tracked,
                }
            };
        }
        let w = &mut words[n];
        if w.value == UNSET_TIME_F32 {
            w.value = 0.0;
            return 0.0;
        }
        // `0x729d88`-`0x729da7`: two `comiss`, each keeping the value only when the compare is ordered and true.
        let v = if node.max >= w.value { w.value } else { node.max };
        w.value = if v >= node.min { v } else { node.min };
        w.value
    }
}

/// The slerp of `0x686ce0` (`0x68725c`-`0x687328`) from the running rotation `r` to the pose's `q` by `w`, their dot
/// being `d`. `theta` is `_CIacos` (`0x41f160`) stored as a float and each sine is `fsin` (`0x423e60`) of a float
/// argument: `inv` = `1 / sin theta` and the factor of `r`, `sin((1 - w) theta) inv`, are stored as floats; the factor
/// of `q`, `sin(w theta) inv`, stays in the 53-bit register. Each lane is `r * sb + q * sa`, stored as a float.
fn slerp(q: Quat, r: Quat, w: f32, d: f32) -> Quat {
    let theta = acos_41f160(d) as f32;
    let inv = (1.0 / f64::from(theta).sin()) as f32;
    let sb = (f64::from(((1.0 - f64::from(w)) * f64::from(theta)) as f32).sin() * f64::from(inv)) as f32;
    let sa = f64::from((f64::from(theta) * f64::from(w)) as f32).sin() * f64::from(inv);
    std::array::from_fn(|i| (f64::from(r[i]) * f64::from(sb) + f64::from(q[i]) * sa) as f32)
}

/// One master bone's pose under the pose weights (`0x686ce0`, `0x686efa`-`0x687662`), every operation in scalar SSE
/// `f32` but the slerp and the root: position and scale add each contribution's offset by its weight; the rotation
/// composes each contribution's turn from the reference, slerped by its weight (lerped above a dot of 0.55; an
/// unordered dot slerps); then it is made unit length once, unless its squared length is within `FLT_EPSILON` of 1.
/// A contribution is passed over when its weight is strictly within `FLT_EPSILON` of 0.
fn blend(b: &FaceBone, weights: &[f32]) -> QsTransform {
    let (mut pos, mut scale) = (b.pos, b.scale);
    let c = b.conj;
    let mut a = b.rot;
    let mut r = b.rot;
    for co in &b.contributions {
        let w = weights[co.pose];
        if EPSILON > w && w > -EPSILON {
            continue;
        }
        for i in 0..3 {
            pos[i] += w * co.d_pos[i];
            scale[i] += w * co.d_scale[i];
        }
        let q = co.rot;
        let diff: Quat = std::array::from_fn(|i| r[i] - q[i]);
        let sum: Quat = std::array::from_fn(|i| q[i] + r[i]);
        // `0x6870a3`-`0x68712b`: the squares are summed in the order w, z, y, x.
        let square = |v: Quat| ((v[0] * v[0] + v[3] * v[3]) + v[2] * v[2]) + v[1] * v[1];
        if square(diff) > square(sum) {
            r = r.map(neg_zero_minus);
        }
        // `0x68718d`-`0x6871bd`: z, y, w, x.
        let d = ((q[3] * r[3] + q[2] * r[2]) + q[0] * r[0]) + q[1] * r[1];
        let s: Quat = if d > SLERP_BELOW {
            let k = 1.0 - w;
            std::array::from_fn(|i| q[i] * w + r[i] * k)
        } else {
            slerp(q, r, w, d)
        };
        // `t` = conj(reference) * `s` (`0x687332`-`0x687432`), then `a` * `t` (`0x687414`-`0x68753e`).
        let t = [
            ((c[0] * s[0] - c[1] * s[1]) - c[2] * s[2]) - c[3] * s[3],
            ((c[2] * s[3] + c[0] * s[1]) + c[1] * s[0]) - c[3] * s[2],
            ((c[0] * s[2] - c[1] * s[3]) + c[3] * s[1]) + c[2] * s[0],
            ((c[1] * s[2] + c[0] * s[3]) - c[2] * s[1]) + c[3] * s[0],
        ];
        a = [
            ((t[0] * a[0] - t[1] * a[1]) - t[2] * a[2]) - t[3] * a[3],
            ((t[3] * a[2] + t[0] * a[1]) + t[1] * a[0]) - t[2] * a[3],
            ((t[2] * a[0] - t[3] * a[1]) + t[1] * a[3]) + t[0] * a[2],
            ((t[2] * a[1] + t[3] * a[0]) - t[1] * a[2]) + t[0] * a[3],
        ];
    }
    // `0x687591`-`0x6875b5`: x, y, z, w.
    let len2 = ((a[1] * a[1] + a[2] * a[2]) + a[3] * a[3]) + a[0] * a[0];
    let off = len2 - 1.0;
    if !(EPSILON > off && off > -EPSILON) {
        // `0x401740` (`fld; fsqrt`): compared with `FLT_EPSILON` as the register value, divided into 1 as a float.
        let len = f64::from(len2).sqrt();
        a = if f64::from(EPSILON) > len {
            [1.0, 0.0, 0.0, 0.0]
        } else {
            let k = 1.0 / (len as f32);
            a.map(|v| v * k)
        };
    }
    // The pose buffer takes X mirrored (`0x687684`-`0x6876c6`, `-0.0 - v`): (−x, y, z) and the rotation as
    // (x, y, z, w) = (−x, y, z, −w).
    QsTransform {
        translation: [neg_zero_minus(pos[0]), pos[1], pos[2]],
        rotation: [neg_zero_minus(a[1]), a[2], a[3], neg_zero_minus(a[0])],
        scale,
    }
}

/// The "unset" f64 time (`[0xbd7bf0]`, -2^31).
pub const UNSET_TIME: f64 = -2147483648.0;
/// The "unset" f32 time (`[0xb97814]`, -2^31).
pub const UNSET_TIME_F32: f32 = -2147483648.0;
/// The band around [`UNSET_TIME`] inside which a start time counts as unset: `[0xbeaa68]` is +2^-23
/// and `[0xbeaa60]` is its negative (both f64).
const UNSET_BAND: f64 = 1.192_092_895_507_812_5e-7;

/// The state word of a [`FxPlayer`] (`+0x3c`).
pub mod player_state {
    /// Start with a looping player: the next update makes it [`PLAYING`].
    pub const LOOP_START: i32 = 0;
    /// Looping player past its start frame: the next update makes it [`PLAYING`] and, if the loop flag
    /// is clear, marks it started.
    pub const AFTER_START: i32 = 1;
    /// Playing: the update advances the anim clock.
    pub const PLAYING: i32 = 2;
    /// A looping anim ran past its end: the next update makes it [`STOPPED`].
    pub const ENDING: i32 = 3;
    /// Not playing (the constructor's and Stop's state).
    pub const STOPPED: i32 = 4;
}

/// The FaceFX animation player (`vtable 0xBD2484`; constructor `0x728e10`, destructor `0x728e90`):
/// plays one anim of an actor's groups. Each field names its offset in the exe's object.
#[derive(Debug, Clone, PartialEq)]
pub struct FxPlayer<'a> {
    /// `+0x08`: the actor the anim belongs to; every function of the player tests it against null.
    pub actor: Option<&'a Actor>,
    /// `+0x0c`: the playing anim's group name; empty is the null name (`[0x17cf0e0]`).
    pub group_name: String,
    /// `+0x10`: the playing anim's name; empty is the null name.
    pub anim_name: String,
    /// `+0x14`: the playing anim.
    pub anim: Option<&'a Anim>,
    /// `+0x18` (f64): the clock time at which the anim's time is 0, [`UNSET_TIME`] until the first update.
    pub start: f64,
    /// `+0x20` (f64): [`UNSET_TIME`] from the constructor and Stop; no function of the player reads it.
    pub time20: f64,
    /// `+0x28` (f64): [`UNSET_TIME`] from the constructor and Stop; no function of the player reads it.
    pub time28: f64,
    /// `+0x30` (f32): the anim time the last update set, [`UNSET_TIME_F32`] when not playing.
    pub anim_time: f32,
    /// `+0x34` (f32): the lead-in, the distance before time 0 that the anim's start lies (|start| for an
    /// anim that starts before 0 while `flag3a` is clear).
    pub lead_in: f32,
    /// `+0x38`: the first non-negative anim time has been seen.
    pub started: bool,
    /// `+0x39`: the anim loops (set by the owner, read by Start's state choice and the update).
    pub looping: bool,
    /// `+0x3a`: while set the lead-in stays 0; cleared by Start and Stop.
    pub flag3a: bool,
    /// `+0x3c`: one of [`player_state`].
    pub state: i32,
}

impl<'a> FxPlayer<'a> {
    /// The constructor (`0x728e10`, `this` in `eax`): no actor, both names the null name, every time
    /// unset, all flags clear, state [`player_state::STOPPED`].
    pub fn new() -> FxPlayer<'a> {
        FxPlayer {
            actor: None,
            group_name: String::new(),
            anim_name: String::new(),
            anim: None,
            start: UNSET_TIME,
            time20: UNSET_TIME,
            time28: UNSET_TIME,
            anim_time: UNSET_TIME_F32,
            lead_in: UNSET_TIME_F32,
            started: false,
            looping: false,
            flag3a: false,
            state: player_state::STOPPED,
        }
    }

    /// Stop (`0x7295b0`, the guard, then the tail `0x7295bb` reached through the hop at `0x4f831e`,
    /// `this` in `esi`): with an actor, both names become the null name, the anim goes, the times are
    /// unset, `started` and `flag3a` clear (`looping` stays) and the state is [`player_state::STOPPED`].
    pub fn stop(&mut self) {
        if self.actor.is_none() {
            return;
        }
        self.group_name.clear();
        self.anim_name.clear();
        self.start = UNSET_TIME;
        self.time20 = UNSET_TIME;
        self.time28 = UNSET_TIME;
        self.anim = None;
        self.anim_time = UNSET_TIME_F32;
        self.lead_in = UNSET_TIME_F32;
        self.started = false;
        self.flag3a = false;
        self.state = player_state::STOPPED;
    }

    /// Start (`0x729320`) of an actor that has no groups added at run time: [`FxPlayer::start_in`] with an
    /// empty added list (the list at `actor+0x68` empty).
    pub fn start(&mut self, anim_name: &str, group_name: &str) -> bool {
        self.start_in(anim_name, group_name, std::iter::empty())
    }

    /// Start (`0x729320`, `stdcall(this, anim name, group name)`): stops the player, finds the group
    /// by name — the groups added at run time (`added`, the list at `actor+0x68`: first match), then the
    /// actor's array of groups (`+0x5C`), then the default group (`+0x4C`, which is `groups[0]`) — and the
    /// anim by name in it (first match), and plays it: both names are kept, `flag3a` is cleared and the
    /// state is [`player_state::LOOP_START`] for a looping player, else [`player_state::PLAYING`]. Returns
    /// false when there is no actor or no such group or anim (then the anim is none).
    ///
    /// Not here: `FxAnim::Link` (`0x72afb0`) of an anim not yet linked, which the port does per solve
    /// ([`FaceRig::bind`]).
    pub fn start_in(&mut self, anim_name: &str, group_name: &str, added: impl IntoIterator<Item = &'a AnimGroup>) -> bool {
        let Some(actor) = self.actor else { return false };
        self.stop();
        let group = added
            .into_iter()
            .find(|g| g.name == group_name)
            .or_else(|| actor.groups.iter().skip(1).find(|g| g.name == group_name))
            .or_else(|| actor.groups.first().filter(|g| g.name == group_name));
        self.anim = group.and_then(|g| g.anims.iter().find(|a| a.name == anim_name));
        if self.anim.is_none() {
            return false;
        }
        self.group_name = group_name.to_owned();
        self.anim_name = anim_name.to_owned();
        self.flag3a = false;
        self.state = if self.looping { player_state::LOOP_START } else { player_state::PLAYING };
        true
    }

    /// The update (`0x728ec0`, `stdcall(this, f32 anim_time, f64 clock)`, returns the state): advances
    /// the player's state machine and returns `state` as it leaves (a started anim returns 1).
    ///
    /// `anim_time` below 0 means the anim follows the clock; otherwise it is the time to show. A
    /// non-NaN `anim_time` below 0 on a playing anim whose time has passed its end ends the play:
    /// state [`player_state::ENDING`] for a looping player, else Stop.
    ///
    /// This form is for a caller that holds no [`FaceGraphState`]: the three blocks the exe runs on the actor's face
    /// graph before the state switch, and the curve values it writes to the nodes, are left out. The whole function
    /// is [`FxPlayer::update_graph`].
    pub fn update(&mut self, anim_time: f32, clock: f64) -> i32 {
        let (Some(_), Some(anim)) = (self.actor, self.anim) else { return self.state };
        self.step(anim, anim_time, clock, anim_in_range)
    }

    /// The update (`0x728ec0`) on the actor's face graph. `graph` holds the words of the player's actor and `rig` is
    /// that actor's rig.
    ///
    /// With an actor and an anim, whatever the state: every node's value, track and user words become unset
    /// ([`FaceGraphState::reset_nodes`]), the bones take the anim's weights
    /// ([`FaceGraphState::set_bone_weights`]) and the current-time nodes take the clock
    /// ([`FaceGraphState::set_time`]). Then the state machine of [`FxPlayer::update`]; while playing, each curve's
    /// value at the anim time is the track value of the node it is bound to (`0x72af60`, [`evaluate_anim`]).
    pub fn update_graph(&mut self, graph: &mut FaceGraphState, rig: &FaceRig, anim_time: f32, clock: f64) -> i32 {
        let (Some(actor), Some(anim)) = (self.actor, self.anim) else { return self.state };
        graph.reset_nodes();
        graph.set_bone_weights(actor, &anim.bone_weights);
        graph.set_time(clock);
        let bound = rig.bind(anim);
        self.step(anim, anim_time, clock, |anim, t| {
            let evaluated = evaluate_anim(anim, t, |i, v| {
                if let Some(w) = bound.targets[i].and_then(|n| graph.nodes.get_mut(n)) {
                    w.track = v;
                }
            });
            matches!(evaluated, Ok(true))
        })
    }

    /// The state switch of `0x728ec0` (`0x7291a0` on). `evaluate` is `0x72af60` at the anim time: false past the end.
    fn step(&mut self, anim: &'a Anim, anim_time: f32, clock: f64, evaluate: impl FnOnce(&Anim, f32) -> bool) -> i32 {
        match self.state {
            player_state::PLAYING => {
                let band = self.start - UNSET_TIME;
                if UNSET_BAND > band && band > -UNSET_BAND {
                    let start = anim.bounds().0;
                    self.lead_in = if 0.0f32 > start && !self.flag3a { start.abs() } else { 0.0 };
                    self.start = clock;
                }
                if 0.0f32 > anim_time {
                    self.anim_time = (clock - self.start) as f32 - self.lead_in;
                } else {
                    self.anim_time = anim_time;
                    self.start = clock - f64::from(anim_time) - f64::from(self.lead_in);
                }
                let in_range = evaluate(anim, self.anim_time);
                if !in_range && 0.0f32 > anim_time {
                    if self.looping {
                        self.state = player_state::ENDING;
                    } else {
                        self.stop();
                    }
                }
                if !self.started && self.anim_time >= 0.0 {
                    self.started = true;
                    return 1;
                }
                self.state
            }
            player_state::AFTER_START => {
                self.state = player_state::PLAYING;
                if self.looping {
                    return player_state::PLAYING;
                }
                self.started = true;
                1
            }
            player_state::STOPPED => self.state,
            player_state::LOOP_START => {
                self.state = player_state::PLAYING;
                player_state::PLAYING
            }
            player_state::ENDING => {
                self.state = player_state::STOPPED;
                player_state::STOPPED
            }
            other => other,
        }
    }
}

impl Default for FxPlayer<'_> {
    fn default() -> Self {
        FxPlayer::new()
    }
}

#[cfg(all(test, feature = "retail"))]
mod retail_tests {
    use mercs2_formats::types::{TYPE_HASH_FACEFX_ACTOR, TYPE_HASH_MODEL};

    /// The chunk of `name` with type `ty` from retail `vz.wad`: every ASET row of the name names a
    /// block, and the first of those holding the chunk gives it.
    fn chunk(name: &str, ty: u32) -> Vec<u8> {
        let path = mercs2_formats::game_paths::local_config_vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
            .unwrap_or_else(|e| panic!("{e}"));
        let mut f = std::fs::File::open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let size = f.metadata().unwrap().len();
        let arch = mercs2_formats::ffcs::load_ffcs_archive(&mut f, size).unwrap_or_else(|e| panic!("{e}"));
        let h = mercs2_formats::hash::pandemic_hash_m2(name);
        for row in arch.aset.iter().filter(|a| a.asset_hash == h) {
            let block = mercs2_formats::sges::decompress_block(&mut f, &arch.indx, row.block_index()).unwrap_or_else(|e| panic!("{e}"));
            let spans = mercs2_formats::ucfx::block_chunk_spans(&block).unwrap_or_else(|e| panic!("{e}"));
            if let Some((_, span)) = spans.into_iter().find(|(e, _)| e.name_hash == h && e.type_hash == ty) {
                return block[span].to_vec();
            }
        }
        panic!("{name}: no chunk of type 0x{ty:08X} in {}", path.display())
    }

    /// With every pose at 0, the solve gives each of Mattias's 20 face bones its model's own HIER
    /// local (`+16`): the mirror the game applies on the write lands the FaceFX reference pose in
    /// the space the body clips are sampled in.
    #[test]
    fn the_reference_pose_is_the_models_face_bones() {
        let actor = mercs2_formats::facefx::parse_actor_container(&chunk("pmc_hum_mattias", TYPE_HASH_FACEFX_ACTOR))
            .unwrap_or_else(|e| panic!("{e}"));
        let hier = mercs2_formats::orchestrator::parse_hier(&chunk("pmc_hum_mattias", TYPE_HASH_MODEL));
        let rig = super::FaceRig::new(&actor.root).unwrap_or_else(|e| panic!("{e}"));
        let rest = rig.reference_pose();
        assert_eq!(rest.len(), 20);
        for p in rest {
            let h = mercs2_formats::hash::pandemic_hash_m2(&p.name);
            let n = hier.iter().find(|n| n.hash == h).unwrap_or_else(|| panic!("{} is not in the model's HIER", p.name));
            let m: [[f32; 4]; 4] = std::array::from_fn(|r| std::array::from_fn(|c| n.local[r * 4 + c]));
            let q = crate::pose::mat_to_qs(&m);
            let near = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5);
            assert!(near(&p.local.translation, &q.translation), "{}: {:?} vs {:?}", p.name, p.local.translation, q.translation);
            assert!(near(&p.local.rotation, &q.rotation), "{}: {:?} vs {:?}", p.name, p.local.rotation, q.rotation);
        }
    }

    /// `Mattias.Greeting01` of his job-briefing set moves his jaw while it plays (sampled at 30 Hz)
    /// and leaves every face bone at the reference pose past its end. His jaw poses are small (the
    /// widest turns the jaw about 0.11 rad at full weight) and this line's curves stay under 0.85,
    /// so it turns the jaw about 0.04 rad at most; 0.02 is "moved", not noise.
    #[test]
    fn a_briefing_line_moves_the_jaw_and_ends_at_rest() {
        use mercs2_formats::types::TYPE_HASH_FACEFX_ANIMSET;
        let actor = mercs2_formats::facefx::parse_actor_container(&chunk("pmc_hum_mattias", TYPE_HASH_FACEFX_ACTOR))
            .unwrap_or_else(|e| panic!("{e}"));
        let set = mercs2_formats::facefx::parse_animset_container(&chunk("Global_Job_Briefing_Mattias", TYPE_HASH_FACEFX_ANIMSET))
            .unwrap_or_else(|e| panic!("{e}"));
        let anim = set.root.group.anims.iter().find(|a| a.name == "Mattias.Greeting01").expect("Mattias.Greeting01");
        let rig = super::FaceRig::new(&actor.root).unwrap_or_else(|e| panic!("{e}"));
        let bound = rig.bind(anim);
        let rest = rig.reference_pose();
        let jaw = rest.iter().position(|p| p.name == "bone_jaw").expect("bone_jaw");
        let end = anim.bounds().1;
        let mut most = 0.0f32;
        for i in 0..=(end * 30.0) as usize {
            let pose = rig.solve(&bound, i as f32 / 30.0).unwrap_or_else(|e| panic!("{e}"));
            let (a, b) = (pose[jaw].local.rotation, rest[jaw].local.rotation);
            let d = (a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]).abs().min(1.0);
            most = most.max(2.0 * d.acos());
        }
        assert!(most > 0.02, "the jaw turns at most {most} rad over {end} s");
        assert_eq!(rig.solve(&bound, end + 0.1).unwrap_or_else(|e| panic!("{e}")), rest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_formats::facefx::{Bone, Key, MasterBone, Node as FxNode};

    fn bone(name: &str, pos: [f32; 3], rot: Quat) -> Bone {
        Bone { name: name.into(), position: pos, rotation: rot, scale: [1.0; 3] }
    }

    fn node(name: &str, kind: NodeKind) -> FxNode {
        FxNode { class: String::new(), name: name.into(), min: 0.0, max: 1.0, input_operation: 0, links: vec![], properties: vec![], kind }
    }

    /// A jaw whose "Open" pose drops it 1 along Y and turns it 90° about X.
    fn actor() -> Actor {
        let h = std::f32::consts::FRAC_1_SQRT_2;
        Actor {
            name: "A".into(),
            master_bones: vec![MasterBone { bone: bone("jaw", [1.0, 2.0, 3.0], [1.0, 0.0, 0.0, 0.0]), index: 0, weight: Some(1.0) }],
            nodes: vec![node("Open", NodeKind::BonePose(vec![bone("jaw", [1.0, 1.0, 3.0], [h, h, 0.0, 0.0])]))],
            groups: vec![],
            names: vec![],
            phoneme_map: None,
        }
    }

    fn anim(name: &str, keys: &[[f32; 4]]) -> Anim {
        Anim {
            name: "anim".into(),
            curves: vec![Curve { name: name.into(), interpolation: 0, keys: keys.iter().map(|k| Key(*k)).collect() }],
            f20: 0.0,
            f24: 0.0,
            bone_weights: vec![],
            s38: String::new(),
            s44: String::new(),
            u50: None,
        }
    }

    #[test]
    fn hermite_with_flat_slopes_eases_between_keys_and_holds_outside() {
        let c = &anim("x", &[[0.0, 0.0, 0.0, 0.0], [2.0, 1.0, 0.0, 0.0]]).curves[0];
        assert_eq!(curve_value(c, -1.0).unwrap(), 0.0);
        assert_eq!(curve_value(c, 1.0).unwrap(), 0.5);
        assert_eq!(curve_value(c, 0.5).unwrap(), 0.15625);
        assert_eq!(curve_value(c, 3.0).unwrap(), 1.0);
    }

    #[test]
    fn a_full_weight_pose_is_the_pose_mirrored_into_the_clip_space() {
        let a = actor();
        let rig = FaceRig::new(&a).unwrap();
        let an = anim("Open", &[[0.0, 1.0, 0.0, 0.0]]);
        let bound = rig.bind(&an);
        let p = &rig.solve(&bound, 0.0).unwrap()[0].local;
        assert_eq!(p.translation, [-1.0, 1.0, 3.0]);
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let want = [-h, 0.0, 0.0, -h];
        assert!(p.rotation.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-6), "{:?}", p.rotation);
        assert_eq!(rig.hold("Open").unwrap()[0].local, *p);
        assert_eq!(rig.pose_names().collect::<Vec<_>>(), ["Open"]);
    }

    #[test]
    fn half_weight_turns_halfway_and_past_the_end_is_the_reference_pose() {
        let a = actor();
        let rig = FaceRig::new(&a).unwrap();
        let an = anim("Open", &[[0.0, 0.5, 0.0, 0.0]]);
        let bound = rig.bind(&an);
        let p = &rig.solve(&bound, 0.0).unwrap()[0].local;
        assert_eq!(p.translation, [-1.0, 1.5, 3.0]);
        let (c, s) = ((std::f32::consts::PI / 8.0).cos(), (std::f32::consts::PI / 8.0).sin());
        let want = [-s, 0.0, 0.0, -c];
        assert!(p.rotation.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-6), "{:?}", p.rotation);
        let rest = &rig.solve(&bound, 2.0).unwrap()[0].local;
        assert_eq!((rest.translation, rest.rotation), ([-1.0, 2.0, 3.0], [-0.0, 0.0, 0.0, -1.0]));
    }

    #[test]
    fn a_curve_with_no_node_drives_nothing() {
        let a = actor();
        let rig = FaceRig::new(&a).unwrap();
        let an = anim("Gaze Eye Yaw", &[[0.0, 1.0, 0.0, 0.0]]);
        let bound = rig.bind(&an);
        assert_eq!(bound.bound_and_unbound(), (vec![], vec!["Gaze Eye Yaw"]));
        assert_eq!(rig.solve(&bound, 0.0).unwrap()[0].local.translation, [-1.0, 2.0, 3.0]);
    }

    #[test]
    fn a_linked_node_takes_its_input_through_the_linear_function() {
        let mut a = actor();
        a.nodes[0].links.push(mercs2_formats::facefx::Link { input: "Driver".into(), function: "linear".into(), params: vec![0.5, 0.25] });
        a.nodes.push(node("Driver", NodeKind::Combiner));
        let rig = FaceRig::new(&a).unwrap();
        // Open = 0.5 · Driver(1.0) + 0.25 = 0.75 → the jaw drops 0.75.
        let an = anim("Driver", &[[0.0, 1.0, 0.0, 0.0]]);
        let p = &rig.solve(&rig.bind(&an), 0.0).unwrap()[0].local;
        assert_eq!(p.translation, [-1.0, 1.25, 3.0]);
        a.nodes[0].links[0].function = "quadratic".into();
        assert!(FaceRig::new(&a).err().unwrap().contains("\"quadratic\" is not evaluated"));
    }
}

/// The face graph's link step (`0x72d310`) against the exe: [`FaceRig::new`] gives each link the node the exe stores at
/// `link+0x0C`.
#[cfg(test)]
mod fn_vectors_ap_facefx_graph2 {
    use super::*;
    use mercs2_formats::facefx::{Link as FxLink, Node as FxNode};
    use mercs2_formats::fn_vectors::{End, Vectors};

    const FN_72D310: &str = include_str!("../tests/fn_vectors/0072d310.vec");
    /// `mercs2_unpacked.exe`, the image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// The null name's handle (`[0x17cf0e0]`).
    const NULL_HANDLE: u32 = 0x017C_F100;

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The name a handle of the spec stands for: `0x17CF200 + 0x10 * k` is "n<k>", except `N5`, which holds `N0`'s
    /// interned name; 0 and the null handle are the null name, "".
    fn name_of(handle: u32) -> String {
        match handle {
            0 | NULL_HANDLE => String::new(),
            0x017C_F250 => "n0".into(),
            h => format!("n{}", (h - 0x017C_F200) / 0x10),
        }
    }

    /// 0x72D310 against the exe: each link takes the first node of the graph whose name equals its own, and its name
    /// becomes that node's. For a name no node has, the exe gives the link the null name and leaves its node word,
    /// where the port refuses the actor. The output lists the exe builds (node `+0x34`) are not kept by the port and
    /// are not compared.
    #[test]
    fn fn_0072d310_link_inputs() {
        let v = Vectors::parse(FN_72D310).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0072d310"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let (mut resolved, mut missing, mut first_of_equal, mut beyond) = (0, 0, 0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
            let count = word(&c.inputs[0], 12) as usize;
            assert!(count <= 3, "case {}: node count {count}", c.index);
            let nodes_in: [&Vec<u8>; 3] = [&c.inputs[3], &c.inputs[4], &c.inputs[5]];
            let links_in: [&Vec<u8>; 2] = [&c.inputs[6], &c.inputs[7]];
            let addrs = &c.inputs[8];
            let link_count = |k: usize| word(nodes_in[k], 0x30) as usize;
            let nodes: Vec<FxNode> = (0..count)
                .map(|k| {
                    assert!(link_count(k) <= 2, "case {}: link count", c.index);
                    FxNode {
                        class: String::new(),
                        name: name_of(word(nodes_in[k], 4)),
                        min: 0.0,
                        max: 1.0,
                        input_operation: 0,
                        links: (0..link_count(k))
                            .map(|i| FxLink { input: name_of(word(links_in[k], 0x28 * i + 8)), function: "linear".into(), params: vec![] })
                            .collect(),
                        properties: vec![],
                        kind: NodeKind::Combiner,
                    }
                })
                .collect();
            let all_found = nodes.iter().all(|n| n.links.iter().all(|l| nodes.iter().any(|m| m.name == l.input)));
            let actor = Actor { name: String::new(), master_bones: vec![], nodes, groups: vec![], names: vec![], phoneme_map: None };
            let rig = FaceRig::new(&actor);
            assert_eq!(rig.is_ok(), all_found, "case {}: the port refuses exactly a missing input", c.index);

            for (k, links) in links_in.iter().enumerate() {
                let out = &c.outputs[3 + k];
                let used = if k < count { link_count(k) } else { 0 };
                for i in 0..links.len() / 0x28 {
                    let at = 0x28 * i;
                    if i >= used {
                        assert_eq!(out[at..at + 0x28], links[at..at + 0x28], "case {}: node {k} link {i} unused", c.index);
                        continue;
                    }
                    let input = &actor.nodes[k].links[i].input;
                    let exe_name = word(out, at + 8);
                    let found = actor.nodes.iter().position(|m| m.name == *input);
                    match found {
                        Some(n) => {
                            resolved += 1;
                            first_of_equal += usize::from(actor.nodes[n + 1..].iter().any(|m| m.name == *input));
                            assert_eq!(word(out, at + 0x0C), word(addrs, 4 * n), "case {}: node {k} link {i} takes node {n}", c.index);
                            assert_eq!(name_of(exe_name), actor.nodes[n].name, "case {}: node {k} link {i} name", c.index);
                            if let Ok(rig) = &rig {
                                assert_eq!(rig.nodes[k].links[i].input, n, "case {}: the port's link", c.index);
                            }
                        }
                        None => {
                            missing += 1;
                            beyond += usize::from(count < 3);
                            assert_eq!(exe_name, NULL_HANDLE, "case {}: node {k} link {i}: the null name", c.index);
                            assert_eq!(out[at + 0x0C..at + 0x10], links[at + 0x0C..at + 0x10], "case {}: node word kept", c.index);
                        }
                    }
                    assert_eq!(out[at..at + 8], links[at..at + 8], "case {}: link +0", c.index);
                    assert_eq!(out[at + 0x10..at + 0x28], links[at + 0x10..at + 0x28], "case {}: link +0x10", c.index);
                }
            }
        }
        assert!(resolved > 0 && missing > 0 && first_of_equal > 0 && beyond > 0, "{resolved} {missing} {first_of_equal} {beyond}");
    }
}

/// `FxAnim::Link` (`0x72afb0`) against the exe: [`FaceRig::bind`] gives each curve the node the exe stores at `curve+0x20`.
#[cfg(test)]
mod fn_vectors_ap_facefx_curve {
    use super::*;
    use mercs2_formats::facefx::{Key, Node as FxNode};
    use mercs2_formats::fn_vectors::{End, Vectors};

    const FN_72AFB0: &str = include_str!("../tests/fn_vectors/0072afb0.vec");
    /// `mercs2_unpacked.exe`, the image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// The null name's handle (`[0x17cf0e0]`): a node whose name variable is 0 is given it.
    const NULL_HANDLE: u32 = 0x017C_F100;

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The name a handle of the spec's table stands for: `N_k` = `0x17CF200 + 0x10 * k` is "n<k>", except `N5`
    /// (`0x17CF250`), which holds the interned name of `N0`; 0 and the null handle are the null name, "".
    fn name_of(handle: u32) -> String {
        match handle {
            0 | NULL_HANDLE => String::new(),
            0x017C_F250 => "n0".into(),
            h => format!("n{}", (h - 0x017C_F200) / 0x10),
        }
    }

    fn node(name: String) -> FxNode {
        FxNode { class: String::new(), name, min: 0.0, max: 1.0, input_operation: 0, links: vec![], properties: vec![], kind: NodeKind::Delta }
    }

    /// 0x72AFB0 against the exe: curve `i` is bound to the first node of the container (within its count) whose name equals the
    /// curve's, and to none when there is none; the exe stores that node (or 0) at `curve+0x20`, sets the anim's byte `+0x34`
    /// (also with no curves) and gives a nameless node the null name. The port binds without storing: the rows compare which
    /// node each curve takes and that the exe's other words are as the spec's inputs have them.
    #[test]
    fn fn_0072afb0_link_is_bind() {
        let v = Vectors::parse(FN_72AFB0).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0072afb0"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let (mut bound_rows, mut unbound_rows, mut first_of_equal, mut null_named, mut no_curves) = (0, 0, 0, 0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
            let (anim_in, container, curves_in, nodes_in) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3]);
            let (anim_out, curves_out) = (&c.outputs[0], &c.outputs[1]);
            let (ncurves, count) = (word(anim_in, 20) as usize, word(container, 12) as usize);
            let node_inputs: Vec<&Vec<u8>> = (0..4).map(|k| &c.inputs[4 + k]).collect();
            let node_outputs: Vec<&Vec<u8>> = (0..4).map(|k| &c.outputs[2 + k]).collect();

            let actor = Actor {
                name: String::new(),
                master_bones: vec![],
                nodes: (0..count).map(|k| node(name_of(word(node_inputs[k], 4)))).collect(),
                groups: vec![],
                names: vec![],
                phoneme_map: None,
            };
            let rig = FaceRig::new(&actor).expect("a graph of unlinked nodes");
            let anim = Anim {
                name: String::new(),
                curves: (0..ncurves)
                    .map(|i| Curve { name: name_of(word(curves_in, 36 * i + 4)), interpolation: 0, keys: Vec::<Key>::new() })
                    .collect(),
                f20: 0.0,
                f24: 0.0,
                bone_weights: vec![],
                s38: String::new(),
                s44: String::new(),
                u50: None,
            };
            let bound = rig.bind(&anim);
            assert_eq!(bound.targets.len(), ncurves, "case {}", c.index);

            for i in 0..ncurves {
                let exe_node = word(&curves_out[36 * i..], 0x20);
                let want = (0..count).find(|&k| word(nodes_in, 4 * k) == exe_node);
                assert_eq!(bound.targets[i], want, "case {}: curve {i} ({:?}) takes this node", c.index, anim.curves[i].name);
                if let Some(first) = want {
                    bound_rows += 1;
                    let same = |k: usize| actor.nodes[k].name == anim.curves[i].name;
                    first_of_equal += usize::from((first + 1..count).any(same));
                } else {
                    assert_eq!(exe_node, 0, "case {}: curve {i}: the exe stores 0 when no node matches", c.index);
                    unbound_rows += 1;
                }
            }
            // The words the exe leaves alone and the byte it sets.
            assert_eq!(anim_out[0x34], 1, "case {}: linked", c.index);
            assert_eq!(anim_out[..0x34], anim_in[..0x34], "case {}: the anim before +0x34", c.index);
            assert_eq!(anim_out[0x35..], anim_in[0x35..], "case {}: the anim after +0x34", c.index);
            for i in 0..3 {
                let at = 36 * i;
                if i < ncurves {
                    assert_eq!(curves_out[at..at + 0x20], curves_in[at..at + 0x20], "case {}: curve {i} before +0x20", c.index);
                } else {
                    assert_eq!(curves_out[at..at + 36], curves_in[at..at + 36], "case {}: curve {i} beyond the count", c.index);
                }
            }
            for k in 0..4 {
                let (before, after) = (node_inputs[k], node_outputs[k]);
                assert_eq!(after[..4], before[..4], "case {}: node {k} +0..4", c.index);
                assert_eq!(after[8..], before[8..], "case {}: node {k} +8..", c.index);
                // The exe's loop gives the null name to a nameless node that it looks at: the nodes in the count up to the
                // first match of each curve; the port has the name "" for it already.
                let was = word(before, 4);
                let now = word(after, 4);
                assert!(now == was || (was == 0 && now == NULL_HANDLE), "case {}: node {k} name {was:#x} -> {now:#x}", c.index);
                null_named += usize::from(now != was);
            }
            no_curves += usize::from(ncurves == 0);
        }
        assert!(bound_rows > 0 && unbound_rows > 0 && first_of_equal > 0 && null_named > 0 && no_curves > 0);
    }
}

/// The face component's pose (`0x686ce0`) against the exe. The test is here because it builds a [`FaceRig`] from the
/// exe's own master-bone and contribution records.
#[cfg(test)]
mod fn_vectors_ap_face_component {
    use super::*;
    use crate::facefx_actor::UserValue;
    use crate::facefx_component::{FaceActor, FaceComponent};
    use crate::facefx_actor::FxActorRuntime;
    use crate::graph::BonePose;
    use crate::pose::HkaPose;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const FN_686CE0: &str = include_str!("../tests/fn_vectors/00686ce0.vec");
    /// `mercs2_unpacked.exe`, the image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    fn floats<const N: usize>(b: &[u8], off: usize) -> [f32; N] {
        std::array::from_fn(|i| float(b, off + 4 * i))
    }

    fn records(b: &[u8]) -> Vec<BonePose> {
        (0..5)
            .map(|i| BonePose { translation: floats(b, 48 * i), rotation: floats(b, 48 * i + 16), scale: floats(b, 48 * i + 32) })
            .collect()
    }

    /// The NaN an invalid operation gives is `0xFFC00000` on an x86 and `0x7FC00000` on the arm64 the tests run on
    /// (`BRIEF_LANE.md`): where the exe's word is the first and the port's the second, the port's is read as the
    /// exe's. A record composed under a zero scale meets it.
    fn x86_nan(exe: u32, port: u32) -> u32 {
        if exe == 0xFFC0_0000 && port == 0x7FC0_0000 {
            exe
        } else {
            port
        }
    }

    fn same_records(case: u32, what: &str, exe: &[u8], port: &[BonePose]) {
        for (i, p) in port.iter().enumerate() {
            let want: Vec<u32> = (0..12).map(|k| word(exe, 48 * i + 4 * k)).collect();
            let got: Vec<u32> = p
                .translation
                .iter()
                .chain(&p.rotation)
                .chain(&p.scale)
                .zip(&want)
                .map(|(v, &e)| x86_nan(e, v.to_bits()))
                .collect();
            assert_eq!(got, want, "case {case}: {what} record {i}");
        }
    }

    #[test]
    fn fn_00686ce0_pose() {
        let v = Vectors::parse(FN_686CE0).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00686ce0"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let (mut posed, mut early_model, mut early_stopped, mut skipped_bone, mut slerped, mut lerped, mut followed) =
            (0, 0, 0, 0, 0, 0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
            let [this, _, pose_in, _, parents, local, model, flags, map, _, _, _, weights_in, n0, n1, n2, _, regs, bones, cons0, cons1] =
                &c.inputs[..]
            else {
                panic!("case {}: {} inputs", c.index, c.inputs.len())
            };
            let nodes_in = [n0, n1, n2];

            let actor = Actor { name: String::new(), master_bones: vec![], nodes: vec![], groups: vec![], names: vec![], phoneme_map: None };
            let rig = FaceRig {
                names: vec!["n0".into(), "n1".into(), "n2".into()],
                nodes: nodes_in
                    .iter()
                    .map(|n| Node { min: float(n, 0x14), max: float(n, 0x18), sum: true, links: vec![], evaluation: Evaluation::Links })
                    .collect(),
                poses: vec![0, 1, 2],
                bones: (0..3)
                    .map(|i| {
                        let b = &bones[88 * i..88 * (i + 1)];
                        let list = [cons0, cons1, cons0][i];
                        let count = word(b, 0x54) as usize;
                        assert!(count <= 3, "case {}: contribution count {count}", c.index);
                        FaceBone {
                            name: format!("b{i}"),
                            pos: floats(b, 8),
                            rot: floats(b, 0x14),
                            scale: floats(b, 0x24),
                            conj: floats(b, 0x30),
                            contributions: (0..count)
                                .map(|k| {
                                    let e = &list[52 * k..52 * (k + 1)];
                                    let pose = word(e, 0) as usize;
                                    assert!(pose < 3, "case {}: weight index {pose}", c.index);
                                    Contribution { pose, d_pos: floats(e, 0x0C), rot: floats(e, 0x18), d_scale: floats(e, 0x28) }
                                })
                                .collect(),
                        }
                    })
                    .collect(),
            };
            let graph = FaceGraphState {
                nodes: nodes_in
                    .iter()
                    .map(|n| NodeWords {
                        value: float(n, 0x0C),
                        track: float(n, 0x10),
                        user: float(n, 0x1C),
                        user_op: word(n, 0x20) as i32,
                        previous: float(n, 0x50),
                    })
                    .collect(),
                bones: vec![],
                time_nodes: vec![],
            };
            let mut face = FaceActor { runtime: FxActorRuntime::new(&actor), rig, graph };

            let mut comp = FaceComponent::without_actor();
            comp.instance.actor = Some(&actor);
            comp.instance.active = this[0x24] != 0;
            comp.instance.player.state = word(this, 0x64) as i32;
            let nregs = word(this, 0x7C) as usize;
            assert!(nregs <= 3, "case {}: register count {nregs}", c.index);
            comp.instance.user_values = (0..nregs)
                .map(|i| {
                    let r = &regs[40 * i..40 * (i + 1)];
                    let mut u = UserValue::new(i);
                    u.value = float(r, 4);
                    u.out = float(r, 20);
                    u.word24 = word(r, 36);
                    u
                })
                .collect();
            comp.bone_map = (0..3).map(|i| word(map, 4 * i) as i32).collect();
            comp.model = word(this, 0x88);

            let mut pose = HkaPose {
                parents: (0..5).map(|i| u16::from_le_bytes([parents[2 * i], parents[2 * i + 1]]) as i16).collect(),
                local: records(local),
                model: records(model),
                flags: (0..5).map(|i| word(flags, 4 * i)).collect(),
                model_in_sync: pose_in[0x28] != 0,
                local_in_sync: pose_in[0x29] != 0,
            };
            let flags_in = pose.flags.clone();

            comp.write_pose(&mut face, &mut pose).unwrap_or_else(|e| panic!("case {}: {e}", c.index));

            let [pose_out, local_out, model_out, flags_out, weights_out, regs_out, m0, m1, m2, this_out] = &c.outputs[..] else {
                panic!("case {}: {} outputs", c.index, c.outputs.len())
            };
            assert_eq!(this_out, this, "case {}: the component is not written", c.index);
            same_records(c.index, "local", local_out, &pose.local);
            same_records(c.index, "model", model_out, &pose.model);
            for (i, f) in pose.flags.iter().enumerate() {
                assert_eq!(*f, word(flags_out, 4 * i), "case {}: flags of bone {i}", c.index);
            }
            assert_eq!(u8::from(pose.model_in_sync), pose_out[0x28], "case {}: +0x28", c.index);
            assert_eq!(u8::from(pose.local_in_sync), pose_out[0x29], "case {}: +0x29", c.index);
            for (i, (w, exe)) in face.graph.nodes.iter().zip([m0, m1, m2]).enumerate() {
                let got = [w.value.to_bits(), w.track.to_bits(), w.user.to_bits(), w.user_op as u32, w.previous.to_bits()];
                let want = [word(exe, 0x0C), word(exe, 0x10), word(exe, 0x1C), word(exe, 0x20), word(exe, 0x50)];
                assert_eq!(got, want, "case {}: node {i} words", c.index);
            }
            for (i, u) in comp.instance.user_values.iter().enumerate() {
                assert_eq!(u.value.to_bits(), word(regs_out, 40 * i + 4), "case {}: register {i} value", c.index);
            }
            assert_eq!(regs_out[40 * nregs..], regs[40 * nregs..], "case {}: registers past the count", c.index);

            let stopped = comp.instance.player.state == 4 && !comp.instance.active;
            if comp.model == 0 || stopped {
                early_model += usize::from(comp.model == 0);
                early_stopped += usize::from(stopped);
                assert_eq!(weights_out, weights_in, "case {}: weights", c.index);
                continue;
            }
            posed += 1;
            for i in 0..3 {
                assert_eq!(face.graph.nodes[i].value.to_bits(), word(weights_out, 4 * i), "case {}: weight {i}", c.index);
            }
            skipped_bone += comp.bone_map.iter().filter(|&&m| m < 0).count();
            followed += usize::from(pose.local.iter().zip(records(local)).enumerate().any(|(i, (a, b))| {
                *a != b && !comp.bone_map.contains(&(i as i32)) && flags_in[i] & HkaPose::LOCAL_DIRTY != 0
            }));
            for b in &face.rig.bones {
                for co in &b.contributions {
                    let dot: f32 = co.rot.iter().zip(b.rot).map(|(x, y)| x * y).sum();
                    slerped += usize::from(dot.abs() <= SLERP_BELOW);
                    lerped += usize::from(dot.abs() > SLERP_BELOW);
                }
            }
        }
        let reached = (posed, early_model, early_stopped, skipped_bone, slerped, lerped, followed);
        assert!(
            posed > 0 && early_model > 0 && early_stopped > 0 && skipped_bone > 0 && slerped > 0 && lerped > 0 && followed > 0,
            "{reached:?}"
        );
    }
}
