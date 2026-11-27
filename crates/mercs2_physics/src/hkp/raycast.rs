//! The shape ray cast (vtable `+0x20`, castRay) of the shapes a terrain cell's collidable holds, as the
//! pc-v10 executable runs it: the game's list shape `0x8C89B0` (vtable `0xBA8C44`),
//! `hkpMoppBvTreeShape` `0xA12640` with the ray VM's entry `0xA4AC90` and the ray VM `0xA49B10`, and
//! `hkpTriangleShape` `0x8ABD80`, which the VM casts against each triangle `WpMeshShape16`'s
//! getChildShape `0x725600` builds for a terminal's key ([`TriangleShape::try_of_key`]).
//!
//! Source: the notes repo's
//! [`havok_contact/n11/raycast_spec.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n11/raycast_spec.md)
//! §2 and its transcription `n11/transcriptions/raycast.py`, each function read again in the listings
//! `n11/disasm/` at the addresses cited. The arithmetic follows [`super::x87`]: an x87 expression in
//! `f64`, rounded to `f32` where the exe stores a float ([`st`]).
//!
//! The key protocol (spec §2.0): a container increments the output's shapeKeyIndex before it casts at
//! a child and decrements it after; on a hit it writes its own key at the index, and a leaf writes
//! `0xFFFFFFFF` there. Every container passes one output to all of its children, so the output's
//! hitFraction is the closest hit so far and the triangle accepts only a hit strictly closer than it.
//!
//! No rayShapeCollectionFilter is ported: [`RayInput`] has none, which is the case the ground query
//! `0x442100` builds (`+0x24` = NULL); the list's and the VM's filter calls (`0x8C8A50`..`0x8C8AB6`,
//! `0xA4AADE`..`0xA4AAF6`) and the collector route (`0xA12740`, vtable `+0x10`) are not ported. The
//! castRay of every other shape type is an error naming its function ([`CastRay`] for [`Convex`]).
//!
//! The ray VM's first instructions (`0xA49B1C`) ask the Havok keycode check `FUN_00A3EA60(4)` once,
//! caching its answer in the byte `0xE78B7D`, and return without a hit when it answers 0. The port
//! treats the check as passed (the user's decision; the byte holds 1 in both captures,
//! `20261103_new-game-first-mission-start` and `20261021_chris-jacobs-flying-winch`).

use super::shape::{ChildShape, Convex, ListShape, MoppBvTreeShape, RootShape, TriangleShape, Vec4};
use super::x87::{fadd, fdiv, fmul, fsub, ld, st};
use mercs2_formats::havok::MeshShape;
use mercs2_formats::mopp::{instruction, Instruction};

/// The key a leaf writes at the output's index (`0x8AC217`), and shapeKeys[0] of a fresh output
/// (`0x4421E8`).
pub const NO_KEY: u32 = 0xFFFF_FFFF;
/// `f64 [0xB570B8]` (`00 00 00 e0 e2 36 1a bf`) = −9.999999747378752e−05: the triangle's edge tolerance
/// per unit |n|² (`0x8ABF71`).
const TRIANGLE_EDGE_TOLERANCE: f64 = f64::from_bits(0xBF1A_36E2_E000_0000);
/// `f32 [0xBEAA2C]` = −0.0: the w lane of a flipped triangle normal (`0x8AC1A3`).
const NEG_ZERO: f32 = -0.0;
/// `f64 [0xB5A728]` = 2⁻¹⁶: the root frame's scale per codeInfo unit (`0xA4ACD8`).
const ROOT_SCALE: f64 = 1.0 / 65536.0;
/// `f64 [0xBEA990]` = 1.0: the one-plane split's offset between its two planes (`0xA49E29`).
const ONE_BEA990: f64 = 1.0;
/// `f64 [0xBEA968]` = 0.0: the product tests of the triangle (`0x8ABEC6`) and the VM's clips.
const ZERO_BEA968: f64 = 0.0;
/// The number of shapeKeys of an output (`+0x20`..`+0x3F`).
const KEY_SLOTS: usize = 8;

/// `hkpShapeRayCastInput` (0x30 bytes): `+0x00` from, `+0x10` to, `+0x20` filterInfo; `+0x24`, the
/// rayShapeCollectionFilter, is NULL (the module docs). The w lanes are carried and interpolated by
/// the VM and decide nothing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayInput {
    pub from: Vec4,
    pub to: Vec4,
    pub filter_info: u32,
}

/// `hkpShapeRayCastOutput`: `+0x00` normal, `+0x10` hitFraction, `+0x20` shapeKeys, `+0x40`
/// shapeKeyIndex. `+0x14` extraInfo is written by no function of this path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayOutput {
    pub normal: Vec4,
    pub hit_fraction: f32,
    pub shape_keys: [u32; KEY_SLOTS],
    pub shape_key_index: i32,
}

impl RayOutput {
    /// The output `0x442100` builds (`0x4421D8`..`0x4421F4`): hitFraction f32 `[0xB9B664]` = 1.0,
    /// shapeKeys[0] = `0xFFFFFFFF`, shapeKeyIndex 0. The exe leaves the normal and shapeKeys[1..8]
    /// uninitialised; here they are 0, which a hit overwrites and a miss leaves unread.
    pub fn new() -> RayOutput {
        let mut shape_keys = [0; KEY_SLOTS];
        shape_keys[0] = NO_KEY;
        RayOutput { normal: [0.0; 4], hit_fraction: 1.0, shape_keys, shape_key_index: 0 }
    }

    /// The key slot at the index, which the exe addresses unchecked (`[out + 4·idx + 0x20]`).
    fn key_at_index(&mut self, writer: &str) -> Result<&mut u32, String> {
        let i = self.shape_key_index;
        usize::try_from(i).ok().and_then(|i| self.shape_keys.get_mut(i)).ok_or_else(|| format!("{writer} writes shapeKeys[{i}], outside the output's {KEY_SLOTS} keys"))
    }
}

impl Default for RayOutput {
    fn default() -> Self {
        Self::new()
    }
}

/// What a cast did on its way, in order: the opcode of each VM dispatch (`0xA49B5B`), the key of each
/// getChildShape call (`0xA4AAD3`), and the number of triangle castRay calls (`0x8ABD80`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RayTrace {
    pub ops: Vec<u8>,
    pub keys: Vec<u32>,
    pub triangles: usize,
}

/// castRay (vtable `+0x20`, thiscall `(hkBool*, input, output)`, `ret 0xC`): whether the ray hit,
/// with the output written on a hit as the module docs say. `trace` records what [`RayTrace`] holds.
pub trait CastRay {
    fn cast_ray_traced(&self, input: &RayInput, output: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String>;
}

/// The castRay of `shape`.
pub fn cast_ray<S: CastRay + ?Sized>(shape: &S, input: &RayInput, output: &mut RayOutput) -> Result<bool, String> {
    shape.cast_ray_traced(input, output, None)
}

impl CastRay for RootShape {
    fn cast_ray_traced(&self, input: &RayInput, output: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String> {
        match self {
            RootShape::List(l) => l.cast_ray_traced(input, output, trace),
            RootShape::Convex(c) => c.cast_ray_traced(input, output, trace),
        }
    }
}

impl CastRay for ChildShape {
    fn cast_ray_traced(&self, input: &RayInput, output: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String> {
        match self {
            ChildShape::Mopp(m) => m.cast_ray_traced(input, output, trace),
            ChildShape::Convex(c) => c.cast_ray_traced(input, output, trace),
        }
    }
}

impl CastRay for Convex {
    /// Not ported: an error naming the shape's castRay (vtable `+0x20`, spec §2.7).
    fn cast_ray_traced(&self, _: &RayInput, _: &mut RayOutput, _: Option<&mut RayTrace>) -> Result<bool, String> {
        let (vtable, function) = match self {
            Convex::Vertices(_) => (0x00B5_78FC, 0x008B_B7F0),
            Convex::Box(_) => (0x00B5_6F44, 0x008A_8740),
            Convex::Sphere(_) => (0x00B5_6F9C, 0x008A_92E0),
            Convex::Capsule(_) => (0x00B5_701C, 0x008A_9FE0),
            Convex::Translate(_) => (0x00B5_84B4, 0x008C_BC60),
            Convex::Transform(_) => (0x00B5_8594, 0x008C_C670),
        };
        Err(format!("{} castRay (vtable 0x{vtable:08X} slot +0x20 = 0x{function:08X}) is not ported", self.class_name()))
    }
}

impl CastRay for ListShape {
    /// `0x8C89B0`: ++idx; for each child i in order whose container isChildEnabled (`0x417620`,
    /// [`ListShape::is_child_enabled`]) answers yes, the child's castRay with the same input and output,
    /// a hit making i the best; --idx; a best of not −1 is written at the index.
    fn cast_ray_traced(&self, input: &RayInput, output: &mut RayOutput, mut trace: Option<&mut RayTrace>) -> Result<bool, String> {
        output.shape_key_index += 1;
        let mut best: i32 = -1;
        for (i, child) in self.children.iter().enumerate() {
            if !self.is_child_enabled(i as u32) {
                continue;
            }
            if child.shape.cast_ray_traced(input, output, trace.as_deref_mut())? {
                best = i as i32;
            }
        }
        output.shape_key_index -= 1;
        if best != -1 {
            *output.key_at_index("the list castRay 0x8C89B0")? = best as u32;
        }
        Ok(best != -1)
    }
}

impl CastRay for TriangleShape {
    fn cast_ray_traced(&self, input: &RayInput, output: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String> {
        triangle_cast_ray(&self.vertices, input, output, trace)
    }
}

/// `hkpTriangleShape` castRay `0x8ABD80` on the vertices A, B, C (`+0x20`, `+0x30`, `+0x40`; the only
/// fields it reads), spec §2.5. Both faces hit and the normal faces the ray's start; an edge test
/// passes down to a negative tolerance proportional to |n|²; a hit must be strictly closer than the
/// output's hitFraction; a ray in the triangle's plane, a degenerate triangle and any NaN miss. A miss
/// leaves the output untouched.
///
/// Every select here chooses between two values that are not the compared operands (the normal or its
/// negation by the sign of the start's distance, 0 or the inverse length by |n|² == 0), so none is a
/// minimum or maximum the compiler can fold; the gate's rows with a start on the plane (a fraction of
/// −0.0) and flipped normals (w = −0.0) hold the signs.
pub fn triangle_cast_ray(v: &[Vec4; 3], input: &RayInput, out: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String> {
    if let Some(t) = trace {
        t.triangles += 1;
    }
    let (a, b, c) = (v[0], v[1], v[2]);
    let (f, t) = (input.from, input.to);
    let l = |x: f32| ld(x);
    // 0x8ABDBF..0x8ABDE0: the edges.
    let e1 = [0, 1, 2].map(|k| st(fsub(l(b[k]), l(a[k]))));
    let e2 = [0, 1, 2].map(|k| st(fsub(l(c[k]), l(a[k]))));
    // 0x8ABDFE..0x8ABE42: n = e2 × e1 in the exe's operand order.
    let nx = st(fsub(fmul(l(e2[2]), l(e1[1])), fmul(l(e2[1]), l(e1[2]))));
    let ny = st(fsub(fmul(l(e1[2]), l(e2[0])), fmul(l(e2[2]), l(e1[0]))));
    let nz = st(fsub(fmul(l(e1[0]), l(e2[1])), fmul(l(e2[0]), l(e1[1]))));
    // 0x8ABE46..0x8ABEB2: the plane distances of the start and the end.
    let da = st(fadd(fadd(fmul(l(a[1]), l(ny)), fmul(l(nx), l(a[0]))), fmul(l(nz), l(a[2]))));
    let dot_f = st(fadd(fadd(fmul(l(ny), l(f[1])), fmul(l(f[0]), l(nx))), fmul(l(nz), l(f[2]))));
    let dist_f = st(fsub(l(dot_f), l(da)));
    let dot_t = st(fadd(fadd(fmul(l(t[1]), l(ny)), fmul(l(t[0]), l(nx))), fmul(l(t[2]), l(nz))));
    let dist_t = st(fsub(l(dot_t), l(da)));
    // 0x8ABEC6: the product unrounded against f64 0.0; `test ah, 1` — below 0 or unordered goes on.
    let prod = fmul(l(dist_t), l(dist_f));
    if !(prod < ZERO_BEA968 || prod.is_nan()) {
        // 0x8ABED7: a start off the plane (or NaN) misses; 0x8ABEE0: an end on the plane misses.
        if dist_f != 0.0 {
            return Ok(false);
        }
        if dist_t == 0.0 {
            return Ok(false);
        }
    }
    // 0x8ABF28..0x8ABF39: the difference stored, then the quotient.
    let tt = st(fdiv(l(dist_f), l(st(fsub(l(dist_f), l(dist_t))))));
    // 0x8ABF41: `fcomp; test ah, 0x41; jne` — only a strictly smaller fraction goes on.
    if !(out.hit_fraction > tt) {
        return Ok(false);
    }
    // 0x8ABF51..0x8ABF77: |n|² and the edge tolerance.
    let len2 = st(fadd(fadd(fmul(l(nx), l(nx)), fmul(l(ny), l(ny))), fmul(l(nz), l(nz))));
    let tol = st(fmul(l(len2), TRIANGLE_EDGE_TOLERANCE));
    // 0x8ABF7B..0x8ABFB8: the point on the plane.
    let u = st(fsub(1.0, l(tt)));
    let p = [0, 1, 2].map(|k| st(fadd(fmul(l(f[k]), l(u)), fmul(l(t[k]), l(tt)))));
    let ra = [0, 1, 2].map(|k| st(fsub(l(a[k]), l(p[k]))));
    let rb = [0, 1, 2].map(|k| st(fsub(l(b[k]), l(p[k]))));
    let edge = |cx: f32, cy: f32, cz: f32| st(fadd(fadd(fmul(l(cx), l(nx)), fmul(l(cy), l(ny))), fmul(l(cz), l(nz))));
    // 0x8AC006..0x8AC066: edge AB; `fcompp; test ah, 0x41; jp` — tol ≤ d goes on, NaN misses.
    let d1 = edge(
        st(fsub(fmul(l(rb[2]), l(ra[1])), fmul(l(rb[1]), l(ra[2])))),
        st(fsub(fmul(l(ra[2]), l(rb[0])), fmul(l(rb[2]), l(ra[0])))),
        st(fsub(fmul(l(rb[1]), l(ra[0])), fmul(l(ra[1]), l(rb[0])))),
    );
    if !(tol <= d1) {
        return Ok(false);
    }
    // 0x8AC077..0x8AC0F6: edge BC.
    let rc = [0, 1, 2].map(|k| st(fsub(l(c[k]), l(p[k]))));
    let d2 = edge(
        st(fsub(fmul(l(rc[2]), l(rb[1])), fmul(l(rc[1]), l(rb[2])))),
        st(fsub(fmul(l(rb[2]), l(rc[0])), fmul(l(rc[2]), l(rb[0])))),
        st(fsub(fmul(l(rc[1]), l(rb[0])), fmul(l(rb[1]), l(rc[0])))),
    );
    if !(tol <= d2) {
        return Ok(false);
    }
    // 0x8AC107..0x8AC161: edge CA.
    let d3 = edge(
        st(fsub(fmul(l(rc[1]), l(ra[2])), fmul(l(rc[2]), l(ra[1])))),
        st(fsub(fmul(l(rc[2]), l(ra[0])), fmul(l(ra[2]), l(rc[0])))),
        st(fsub(fmul(l(rc[0]), l(ra[1])), fmul(l(rc[1]), l(ra[0])))),
    );
    if !(tol <= d3) {
        return Ok(false);
    }
    out.hit_fraction = tt; // 0x8AC172
    // 0x8AC175: `fldz; fcom dist_f; test ah, 5; jp` — the normal as it is when 0 < dist_f, else
    // negated (`fchs`) with w = f32 [0xBEAA2C]; an unordered dist_f negates.
    let n = if 0.0 < dist_f { [nx, ny, nz, 0.0] } else { [-nx, -ny, -nz, NEG_ZERO] };
    // 0x8AC1AC..0x8AC1EE: L2 = (n1·n1 + n0·n0) + n2·n2 (`fld [+4]; fld [+0]; fld [+8]`: the first
    // product formed is n0·n0, added to n1·n1, then n2·n2); 0 gives the inverse 0 (`fucom; test ah,
    // 0x44; jnp`), anything else (NaN too) 1/F(_CIsqrt(L2)).
    let l2 = st(fadd(fadd(fmul(l(n[0]), l(n[0])), fmul(l(n[1]), l(n[1]))), fmul(l(n[2]), l(n[2]))));
    let inv = if l2 == 0.0 { 0.0 } else { st(fdiv(1.0, l(st(super::x87::fsqrt(l2))))) };
    // 0x8AC1F7..0x8AC214: the four lanes scaled, the key at the index.
    out.normal = n.map(|x| st(fmul(l(inv), l(x))));
    *out.key_at_index("the triangle castRay 0x8ABD80")? = NO_KEY;
    Ok(true)
}

impl CastRay for MoppBvTreeShape {
    /// `0xA12640`: ++idx; the ray VM over the code with the shape's codeInfoCopy (`+0x20`, which the
    /// constructors `FUN_00A0CC30` / `FUN_00A125A0` copy from `hkpMoppCode+0x10`, [`MoppBvTreeShape::info`])
    /// and the child collection; --idx; a hit writes key 0 at the index.
    fn cast_ray_traced(&self, input: &RayInput, output: &mut RayOutput, mut trace: Option<&mut RayTrace>) -> Result<bool, String> {
        output.shape_key_index += 1;
        let hit = RayVm::cast(self, input, output, &mut trace)?;
        output.shape_key_index -= 1;
        if hit {
            *output.key_at_index("the MOPP castRay 0xA12640")? = 0;
        }
        Ok(hit)
    }
}

/// The ray VM object `0xA4AC90` builds (`ecx` of `0xA49B10`): `+0x10` the code and its codeInfo,
/// `+0x14` 1/codeInfo.w, `+0x20` the input, `+0x50` the hit byte, `+0x54` the VM's own hitFraction,
/// `+0x64` the container, `+0x68` the chunk mask.
struct RayVm<'a> {
    info: [f32; 4],
    code: &'a [u8],
    mesh: &'a MeshShape,
    input: &'a RayInput,
    inv_w: f32,
    hf: f32,
    hit: bool,
    mask: u32,
}

/// One invocation's frame (0x20 bytes): `+0x00` offset, `+0x14` scale, `+0x18` primitive offset. Its
/// `+0x10` shift and `+0x1C` property are written and never read by a ray.
#[derive(Clone, Copy)]
struct Frame {
    off: [f32; 4],
    scale: f32,
    prim: u32,
}

impl<'a> RayVm<'a> {
    /// `0xA4AC90`: the VM's hitFraction 1.0 (`0xA4ACA1`, not the output's), 1/w (`fld1; fdivrp`), the
    /// root frame (offset 0, scale F(w·2⁻¹⁶)), the chunk mask (`data[0] == 0x0D`), and the root segment
    /// r[k] = F(F(from[k] − info[k])·scale), r[4+k] the same of `to`, unclamped; then `0xA49B10`.
    fn cast(shape: &'a MoppBvTreeShape, input: &'a RayInput, out: &mut RayOutput, trace: &mut Option<&mut RayTrace>) -> Result<bool, String> {
        let info = [shape.info.offset[0], shape.info.offset[1], shape.info.offset[2], shape.info.ints_per_unit];
        let mask = match shape.code.first() {
            Some(0x0D) => u32::MAX,
            Some(_) => 0,
            None => return Err("hkpMoppBvTreeShape castRay 0xA12640 on an empty hkpMoppCode".into()),
        };
        let mut vm = RayVm { info, code: &shape.code, mesh: &shape.mesh, input, inv_w: st(fdiv(1.0, ld(info[3]))), hf: 1.0, hit: false, mask };
        let scale = st(fmul(ld(info[3]), ROOT_SCALE));
        let mut seg = [0.0f32; 8];
        for k in 0..4 {
            seg[k] = st(fmul(ld(st(fsub(ld(input.from[k]), ld(info[k])))), ld(scale)));
            seg[4 + k] = st(fmul(ld(st(fsub(ld(input.to[k]), ld(info[k])))), ld(scale)));
        }
        vm.run(out, trace, Frame { off: [0.0; 4], scale, prim: 0 }, 0, seg, 0)?;
        Ok(vm.hit)
    }

    /// `0xA4A0DD` / `0xA4A326`: the segment's end pulled back to the VM's hitFraction, from the
    /// original input, in frame `q`.
    fn reclip(&self, seg: &mut [f32; 8], q: &Frame) {
        let hf = self.hf;
        let u = st(fsub(1.0, ld(hf)));
        for k in 0..4 {
            let p = st(fadd(fmul(ld(hf), ld(self.input.to[k])), fmul(ld(u), ld(self.input.from[k]))));
            let v = st(fmul(ld(st(fsub(ld(p), ld(self.info[k])))), ld(q.scale)));
            seg[4 + k] = st(fsub(ld(v), ld(q.off[k])));
        }
    }

    /// One invocation of `0xA49B10(frame, pc, segment, chunk)` (spec §2.3): runs until a RETURN, a
    /// terminal or a test that leaves nothing; a child visited first is a recursion, the other the
    /// continuation of this invocation.
    fn run(&mut self, out: &mut RayOutput, trace: &mut Option<&mut RayTrace>, mut q: Frame, mut pc: usize, mut seg: [f32; 8], mut chunk: u32) -> Result<(), String> {
        loop {
            let (ins, next) = instruction(self.code, pc)?;
            if let Some(t) = trace.as_deref_mut() {
                t.ops.push(self.code[pc]);
            }
            // A split's planes, the segment's coordinate along its direction at the start and the end,
            // its axis (none for a diagonal) and its two children.
            let (b1, b2, vf, vt, axis, lo_pc, hi_pc) = match ins {
                Instruction::Return => return Ok(()),
                // 0xA4A765
                Instruction::Rescale { shift, offset } => {
                    let b = [f64::from(offset[0]), f64::from(offset[1]), f64::from(offset[2]), 0.0];
                    let m = f64::from(1u32 << shift);
                    for k in 0..4 {
                        seg[k] = st(fsub(ld(seg[k]), b[k]));
                        seg[4 + k] = st(fsub(ld(seg[4 + k]), b[k]));
                    }
                    for s in &mut seg {
                        *s = st(fmul(m, ld(*s)));
                    }
                    let off = [0, 1, 2, 3].map(|k| st(fmul(ld(st(fadd(b[k], ld(q.off[k])))), m)));
                    q = Frame { off, scale: st(fmul(m, ld(q.scale))), prim: q.prim };
                    pc = next;
                    continue;
                }
                // 0xA4A708, 0xA4A715, 0xA4A72B
                Instruction::Jump { target } => {
                    pc = target;
                    continue;
                }
                // 0xA4A8BF, 0xA4A8F1, 0xA4A92C (the frame copied first, 0xA49AD0)
                Instruction::AddPrimitive(v) => {
                    q.prim = q.prim.wrapping_add(v);
                    pc = next;
                    continue;
                }
                Instruction::SetPrimitive(v) => {
                    q.prim = v;
                    pc = next;
                    continue;
                }
                // 0xA4A74A: the chunk argument rewritten.
                Instruction::JumpChunk { chunk: c } => {
                    chunk = c;
                    pc = (c as usize) << 9;
                    continue;
                }
                // 0xA4A971
                Instruction::ChunkHeader | Instruction::Property { .. } => {
                    pc = next;
                    continue;
                }
                // 0xA49EA4 (0x10..0x12) and 0xA49E4F (0x23..0x25)
                Instruction::Split { axis, lo, hi, inline, offset } => (f32::from(lo), f32::from(hi), seg[axis], seg[4 + axis], Some(axis), inline, offset),
                // 0xA49E03: B2 the byte, B1 = F(1.0 + B2).
                Instruction::SplitOne { axis, value, inline, offset } => {
                    let b2 = f32::from(value);
                    (st(fadd(ONE_BEA990, ld(b2))), b2, seg[axis], seg[4 + axis], Some(axis), inline, offset)
                }
                // 0xA49B7D..0xA49DB9: the direction's coordinate of the start and the end.
                Instruction::Diagonal { op, lo, hi, inline, offset } => {
                    let along = |p: &[f32]| -> f32 {
                        let (x, y, z) = (ld(p[0]), ld(p[1]), ld(p[2]));
                        match op {
                            0x13 => st(fadd(z, y)),
                            0x14 => st(fsub(y, z)),
                            0x15 => st(fadd(z, x)),
                            0x16 => st(fsub(x, z)),
                            0x17 => st(fadd(y, x)),
                            0x18 => st(fsub(x, y)),
                            0x19 => st(fadd(fadd(y, x), z)),
                            0x1A => st(fsub(fadd(y, x), z)),
                            0x1B => st(fadd(fsub(x, y), z)),
                            _ => st(fsub(fsub(x, y), z)),
                        }
                    };
                    let plane = |b: u8| -> f32 {
                        let b = i32::from(b);
                        (match op {
                            0x13 | 0x15 | 0x17 => 2 * b,
                            0x14 | 0x16 | 0x18 => 2 * b - 255,
                            0x19 => 3 * b,
                            0x1A | 0x1B => 3 * (b - 0x55),
                            _ => 3 * (b - 0xAA),
                        }) as f32
                    };
                    (plane(lo), plane(hi), along(&seg[0..3]), along(&seg[4..7]), None, inline, offset)
                }
                // 0xA4A4BE (0x26..0x28) and 0xA4A43E (0x29..0x2B): the cut.
                Instruction::Cut { axis, lo, hi } => {
                    if !self.cut(&mut seg, axis, f32::from(lo), f32::from(hi)) {
                        return Ok(());
                    }
                    pc = next;
                    continue;
                }
                Instruction::Cut24 { axis, lo, hi } => {
                    let bound = |v: u32| st(fsub(ld(st(fmul(ld(st(fmul(f64::from(v), ld(self.inv_w)))), ld(q.scale)))), ld(q.off[axis])));
                    if !self.cut(&mut seg, axis, bound(lo), bound(hi)) {
                        return Ok(());
                    }
                    pc = next;
                    continue;
                }
                // 0xA4AAAD..0xA4AB97: the terminal's key, its triangle cast with the original input
                // and the shared output.
                Instruction::Terminal(v) => {
                    let key = (self.mask & (chunk << 8)) | q.prim.wrapping_add(v);
                    if let Some(t) = trace.as_deref_mut() {
                        t.keys.push(key);
                    }
                    let triangle = TriangleShape::try_of_key(self.mesh, key)?;
                    out.shape_key_index += 1;
                    let r = triangle_cast_ray(&triangle.vertices, self.input, out, trace.as_deref_mut())?;
                    out.shape_key_index -= 1;
                    if r {
                        self.hit = true;
                        self.hf = out.hit_fraction;
                        *out.key_at_index("the ray VM 0xA49B10")? = key;
                    }
                    return Ok(());
                }
                Instruction::Invalid(op) => {
                    return Err(format!("MOPP opcode 0x{op:02x} at pc {pc}: the ray VM 0xA49B10 sends it to its error handler 0xA4A9FA, which reports it and re-dispatches the same byte"));
                }
            };
            // 0xA49EF5..0xA4A43C: a segment wholly below the offset child's plane takes the inline
            // child only, one wholly above the inline child's plane the offset child only.
            if vt < b2 && vf < b2 {
                pc = lo_pc;
                continue;
            }
            if b1 < vf && b1 < vt {
                pc = hi_pc;
                continue;
            }
            let (df1, df2, dt1, dt2) = (st(fsub(ld(vf), ld(b1))), st(fsub(ld(vf), ld(b2))), st(fsub(ld(vt), ld(b1))), st(fsub(ld(vt), ld(b2))));
            // A clip of `seg`'s end (into `l`) or start where the product of the distances is below 0:
            // t = F(d_from / (d_from − d_to)) with the difference unrounded (0xA49FCD..0xA49FD1).
            let fraction = |d_from: f32, d_to: f32| st(fdiv(ld(d_from), fsub(ld(d_from), ld(d_to))));
            let mut l = seg;
            if dt1 > df1 {
                // Rising along the split: the inline child first.
                if fmul(ld(dt1), ld(df1)) < ZERO_BEA968 {
                    let t = fraction(df1, dt1);
                    let u = st(fsub(1.0, ld(t)));
                    for k in 0..4 {
                        l[4 + k] = st(fadd(fmul(ld(t), ld(seg[4 + k])), fmul(ld(u), ld(seg[k]))));
                    }
                }
                self.run(out, trace, q, lo_pc, l, chunk)?;
                if fmul(ld(dt2), ld(df2)) < ZERO_BEA968 {
                    let t = fraction(df2, dt2);
                    let u = st(fsub(1.0, ld(t)));
                    for k in 0..4 {
                        seg[k] = st(fadd(fmul(ld(seg[4 + k]), ld(t)), fmul(ld(u), ld(seg[k]))));
                    }
                }
                // 0xA4A0CD, 0xA4A1DB: after any hit the end is pulled back, and an axis split skips
                // its second child when the shortened segment no longer reaches its plane.
                if 1.0 > self.hf {
                    self.reclip(&mut seg, &q);
                    if axis.is_some_and(|a| b2 > seg[4 + a]) {
                        return Ok(());
                    }
                }
                pc = hi_pc;
            } else {
                // Falling or level: the offset child first.
                if fmul(ld(dt2), ld(df2)) < ZERO_BEA968 {
                    let t = fraction(df2, dt2);
                    let u = st(fsub(1.0, ld(t)));
                    for k in 0..4 {
                        l[4 + k] = st(fadd(fmul(ld(t), ld(seg[4 + k])), fmul(ld(u), ld(seg[k]))));
                    }
                }
                self.run(out, trace, q, hi_pc, l, chunk)?;
                if fmul(ld(dt1), ld(df1)) < ZERO_BEA968 {
                    let t = fraction(df1, dt1);
                    let u = st(fsub(1.0, ld(t)));
                    for k in 0..4 {
                        seg[k] = st(fadd(fmul(ld(u), ld(seg[k])), fmul(ld(t), ld(seg[4 + k]))));
                    }
                }
                // 0xA4A316, 0xA4A41A
                if 1.0 > self.hf {
                    self.reclip(&mut seg, &q);
                    if axis.is_some_and(|a| b1 < seg[4 + a]) {
                        return Ok(());
                    }
                }
                pc = lo_pc;
            }
        }
    }

    /// The cut `0xA4A4E0`..`0xA4A700` on `axis` between `lo` and `hi`: false when the segment lies
    /// wholly outside (the invocation returns); else the segment clipped to the slab, each clip
    /// interpolating the segment as it was before either (`0xA4A5D4`, `0xA4A695`).
    fn cut(&self, seg: &mut [f32; 8], axis: usize, lo: f32, hi: f32) -> bool {
        let (vf, vt) = (seg[axis], seg[4 + axis]);
        let ascending = if vt > vf {
            if lo > vt || hi < vf {
                return false;
            }
            true
        } else {
            if lo > vf || hi < vt {
                return false;
            }
            false
        };
        let s = *seg;
        let clip = |seg: &mut [f32; 8], d_from: f32, d_to: f32, base: usize| {
            if fmul(ld(d_to), ld(d_from)) < ZERO_BEA968 {
                let t = st(fdiv(ld(d_from), fsub(ld(d_from), ld(d_to))));
                let u = st(fsub(1.0, ld(t)));
                for k in 0..4 {
                    seg[base + k] = st(fadd(fmul(ld(t), ld(s[4 + k])), fmul(ld(u), ld(s[k]))));
                }
            }
        };
        clip(seg, st(fsub(ld(vf), ld(hi))), st(fsub(ld(vt), ld(hi))), if ascending { 4 } else { 0 });
        clip(seg, st(fsub(ld(vf), ld(lo))), st(fsub(ld(vt), ld(lo))), if ascending { 0 } else { 4 });
        true
    }
}
