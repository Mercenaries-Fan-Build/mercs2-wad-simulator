//! Native Havok-5.5 **MOPP** (Memory-Optimized Partial Polytope) bytecode compiler — the
//! `hkpMoppCode` BV-tree that accelerates static-world collision.
//!
//! Two halves:
//! - [`decode`] — walk an existing MOPP `m_data` buffer and recover every leaf shape-key (triangle
//!   index), "FindAll" semantics: geometry tests stripped, visit every node, emit every leaf. This
//!   mirrors the `hctFilterPhysics.dll` OBB/KDop virtual-machine switch, byte-for-byte on the
//!   dispatch table. Proven against the retail reference MOPP (901/901 bytes consumed, 0 errors,
//!   76 contiguous keys `[0..=76]`).
//! - [`encode`] — build our OWN valid MOPP over a triangle soup (axis-aligned median-split BVH) that
//!   [`decode`] reads back with 100 % byte coverage and the exact input triangle-index set. This is
//!   the native replacement for the walled HCT/DCC bake ([`terrain_collision_regeneration.md`]) —
//!   regenerate collision for new geometry without the Havok toolchain.
//!
//! Full opcode table + `hkpMoppCode` struct + quantization: `docs/reverse_engineer/mopp_bytecode_format.md`.
//! **All operands are big-endian.** Buffers extracted by [`crate::havok`] are raw u8 (no unscramble);
//! only the stale `output/_scratch/old_mopp.bin` dump needs [`unreverse_u32`].
//!
//! [`query_aabb`] is the pc-v10 exe's AABB query (`FUN_00A12380` → `FUN_00A49960` → `FUN_00A48E10`)
//! transcribed: the same integer machine, the same key set in the same order, for every opcode.
//!
//! Encoder scope: the split-plane *coordinates* are **spatially conservative** and geometry-gated. A
//! MOPP node is a Bounding-Interval-Hierarchy split — two planes on one axis: the inline (LEFT) child's
//! UPPER bound (`code[+1]`) and the offset (RIGHT) child's LOWER bound (`code[+2]`). [`encode`]
//! quantizes those bounds OUTWARD (upper→up, lower→down) so a query can never miss a boundary triangle;
//! the no-miss gates below prove `query_aabb(encode(mesh)) ⊇ {tris overlapping the query}` on synthetic
//! and real `WpMeshShape16` data. A node re-anchors (`0x01–0x04`), cuts (`0x26–0x28`) and raises its key
//! base (`0x09–0x0b`) ahead of its split, and holds nothing retail's own codes do not, bar the two
//! differences the format doc lists under "What Havok's own codes hold". Only axis splits are emitted
//! (`0x10–0x12` / `0x23–0x25`); the encoder does not emit the diagonal splits (`0x13–0x1c`). See
//! `docs/reverse_engineer/mopp_bytecode_format.md`.

use crate::havok::{self, HAVOK_MAGIC};

/// Big-endian read of `n` (≤4) bytes at `o` — MOPP operands are big-endian.
#[inline]
fn be(code: &[u8], o: usize, n: usize) -> u32 {
    let mut v = 0u32;
    for i in 0..n {
        v = (v << 8) | code[o + i] as u32;
    }
    v
}

#[inline]
fn u32_le(b: &[u8], o: usize) -> u32 {
    if o + 4 <= b.len() {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    } else {
        0
    }
}

#[inline]
fn f32_le(b: &[u8], o: usize) -> f32 {
    if o + 4 <= b.len() {
        f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    } else {
        0.0
    }
}

/// The result of walking a MOPP tree.
#[derive(Debug, Clone)]
pub struct Decoded {
    /// Leaf shape keys (triangle indices), in pre-order walk order (may repeat if the source tree
    /// references a triangle from more than one leaf; a well-formed mesh MOPP visits each once).
    pub keys: Vec<u32>,
    /// Number of DISTINCT bytes the walk touched — equals `code.len()` for a fully-covered tree.
    pub consumed: usize,
    /// `Some(msg)` if an INVALID opcode or an out-of-bounds branch was hit; `None` on a clean walk.
    pub error: Option<String>,
}

impl Decoded {
    /// The distinct, sorted key set with the inclusive range and any interior gaps — the shape of the
    /// "contiguous in-range" check the validation tests make.
    pub fn key_summary(&self) -> (Vec<u32>, Option<(u32, u32)>, Vec<u32>) {
        let mut ks = self.keys.clone();
        ks.sort_unstable();
        ks.dedup();
        if ks.is_empty() {
            return (ks, None, Vec::new());
        }
        let (lo, hi) = (ks[0], *ks.last().unwrap());
        let missing: Vec<u32> = (lo..=hi).filter(|k| ks.binary_search(k).is_err()).collect();
        (ks, Some((lo, hi)), missing)
    }
}

/// Walk a MOPP `m_data` bytecode buffer and emit every leaf shape-key.
///
/// Recursion is an explicit `(pc, key_base)` stack (a split pushes its RIGHT child, then continues its
/// LEFT child inline — pre-order). The dispatch mirrors the HCT VM switch exactly; see the opcode
/// table in the module docs. A clean tree yields `error = None` and `consumed == code.len()`.
pub fn decode(code: &[u8]) -> Decoded {
    walk(code, false).0
}

/// Bytes of a chunk of a [`decode_chunked`] MOPP.
const CHUNK: usize = 512;

/// [`decode`] of a PS3 MOPP: 512-byte chunks padded with `0xCD`, joined by opcode `0x0C`, a jump to the
/// chunk numbered by its BE16 operand, with the walk's key base unchanged. Four of the retail PC exe's
/// 14 walkers follow that jump (AabbCast `0x928E00`, Obb `0xA48E10` — the query VM [`query_aabb`]
/// transcribes, its case at `0xA491E8` —, LongRay `0xA49B10`, Modify `0xA4DB70`, pc-v10); the other ten
/// take it for an unknown command, so a PC body never holds this form:
/// [`crate::phy2_moppswap::rebake_phy2_mopps`] replaces it.
pub fn decode_chunked(code: &[u8]) -> Decoded {
    walk(code, true).0
}

/// One instruction a walk of a code reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    /// Where the instruction starts.
    pub pc: usize,
    pub op: u8,
    /// The shift its byte operands are read at: [`ROOT_SHIFT`] at the root, lowered by each re-anchor
    /// above it.
    pub shift: i32,
    /// The opcode the walk came to it from, and whether as that split's offset child. `None` at the
    /// root.
    pub after: Option<(u8, bool)>,
    /// How many splits it lies under.
    pub depth: usize,
}

/// Every instruction [`decode`] reaches, in its order, and the error it stopped at, if any. With an
/// error, the last step is the instruction that raised it.
pub fn steps(code: &[u8]) -> (Vec<Step>, Option<String>) {
    let (decoded, steps) = walk(code, false);
    (steps, decoded.error)
}

/// [`steps`] of a code [`decode_chunked`] reads.
pub fn steps_chunked(code: &[u8]) -> (Vec<Step>, Option<String>) {
    let (decoded, steps) = walk(code, true);
    (steps, decoded.error)
}

/// A branch a walk has yet to take.
struct Pending {
    pc: usize,
    kb: u32,
    shift: i32,
    after: Option<(u8, bool)>,
    depth: usize,
}

fn walk(code: &[u8], chunked: bool) -> (Decoded, Vec<Step>) {
    let mut keys = Vec::new();
    let mut steps = Vec::new();
    let mut consumed = vec![false; code.len()];
    let mut error: Option<String> = None;

    let mut stack = vec![Pending { pc: 0, kb: 0, shift: ROOT_SHIFT as i32, after: None, depth: 0 }];

    'outer: while let Some(Pending { mut pc, mut kb, mut shift, mut after, mut depth }) = stack.pop() {
        loop {
            if pc >= code.len() {
                error = Some(format!("pc out of bounds @ {pc}"));
                break 'outer;
            }
            let op = code[pc];
            steps.push(Step { pc, op, shift, after, depth });
            after = Some((op, false));
            // Bounds-check the operand span before reading it; mark it consumed.
            macro_rules! need {
                ($n:expr) => {{
                    if pc + $n > code.len() {
                        error = Some(format!("operand OOB for 0x{op:02x} @ {pc} (need {})", $n));
                        break 'outer;
                    }
                    for i in pc..pc + $n {
                        consumed[i] = true;
                    }
                }};
            }
            match op {
                0x00 => {
                    need!(1);
                    break;
                } // RETURN — end this branch
                0x01..=0x04 => {
                    need!(4);
                    shift -= op as i32;
                    pc += 4;
                } // REANCHOR + rescale (unary, continue)
                0x05 => {
                    need!(2);
                    pc += code[pc + 1] as usize + 2;
                } // JUMP8
                0x06 => {
                    need!(3);
                    pc += code[pc + 1] as usize * 256 + code[pc + 2] as usize + 3;
                } // JUMP16
                0x07 => {
                    need!(4);
                    pc += be(code, pc + 1, 2) as usize * 256 + code[pc + 3] as usize + 4;
                } // JUMP24
                0x09 => {
                    need!(2);
                    kb = kb.wrapping_add(code[pc + 1] as u32);
                    pc += 2;
                } // key_base += u8
                0x0a => {
                    need!(3);
                    kb = kb.wrapping_add(be(code, pc + 1, 2));
                    pc += 3;
                } // key_base += BE16
                0x0b => {
                    need!(5);
                    kb = be(code, pc + 1, 4);
                    pc += 5;
                } // key_base = BE32 (absolute)
                0x0c if chunked => {
                    need!(3);
                    pc = be(code, pc + 1, 2) as usize * CHUNK;
                } // JUMP to a chunk
                0x10..=0x1c => {
                    // SPLIT (axis 0x10–0x12; 26-DOP 0x13–0x1c share this layout): hdr 4, RIGHT @ +code[+3].
                    need!(4);
                    depth += 1;
                    stack.push(Pending { pc: pc + 4 + code[pc + 3] as usize, kb, shift, after: Some((op, true)), depth });
                    pc += 4;
                }
                0x20..=0x22 => {
                    // SPLIT (compressed 1-value axis): hdr 3, RIGHT @ +code[+2].
                    need!(3);
                    depth += 1;
                    stack.push(Pending { pc: pc + 3 + code[pc + 2] as usize, kb, shift, after: Some((op, true)), depth });
                    pc += 3;
                }
                0x23..=0x25 => {
                    // SPLIT with 16-bit child offsets: hdr 7, LEFT @ +7+BE16[3], RIGHT @ +7+BE16[5].
                    need!(7);
                    let loff = be(code, pc + 3, 2) as usize;
                    let roff = be(code, pc + 5, 2) as usize;
                    depth += 1;
                    stack.push(Pending { pc: pc + 7 + roff, kb, shift, after: Some((op, true)), depth });
                    pc += 7 + loff;
                }
                0x26..=0x28 => {
                    need!(3);
                    pc += 3;
                } // unary CUT (2-byte coords)
                0x29..=0x2b => {
                    need!(7);
                    pc += 7;
                } // unary CUT (BE24 coords)
                0x30..=0x4f => {
                    need!(1);
                    keys.push(kb.wrapping_add(op as u32 - 0x30));
                    break;
                } // TERMINAL small
                0x50 => {
                    need!(2);
                    keys.push(kb.wrapping_add(code[pc + 1] as u32));
                    break;
                } // TERMINAL +u8
                0x51 => {
                    need!(3);
                    keys.push(kb.wrapping_add(be(code, pc + 1, 2)));
                    break;
                } // TERMINAL +BE16
                0x52 => {
                    need!(4);
                    keys.push(kb.wrapping_add(be(code, pc + 1, 3)));
                    break;
                } // TERMINAL +BE24
                0x53 => {
                    need!(5);
                    keys.push(kb.wrapping_add(be(code, pc + 1, 4)));
                    break;
                } // TERMINAL +BE32
                0x60..=0x63 => {
                    need!(2);
                    pc += 2;
                } // set property = u8
                0x64..=0x67 => {
                    need!(3);
                    pc += 3;
                } // set property = BE16
                0x68..=0x6b => {
                    need!(5);
                    pc += 5;
                } // set property = BE32
                _ => {
                    error = Some(format!("unknown command 0x{op:02x} @ {pc}"));
                    break 'outer;
                }
            }
        }
    }

    let decoded = Decoded {
        keys,
        consumed: consumed.iter().filter(|&&b| b).count(),
        error,
    };
    (decoded, steps)
}

/// Undo the legacy blind-u32 byteswap: un-reverse every aligned 4-byte word.
///
/// Needed ONLY for the stale `output/_scratch/old_mopp.bin` dump, which predates the reader fix that
/// stores MOPP `m_data` as raw u8. A buffer extracted by the current [`crate::havok`] reader (or
/// [`extract_mopp_buffers`]) is already raw and must NOT be un-reversed.
pub fn unreverse_u32(raw: &[u8]) -> Vec<u8> {
    let mut b = raw.to_vec();
    let n = raw.len() - raw.len() % 4;
    let mut i = 0;
    while i < n {
        b.swap(i, i + 3);
        b.swap(i + 1, i + 2);
        i += 4;
    }
    b
}

/// Pull every `hkpMoppCode` `m_data` bytecode buffer out of a decompressed WAD block / packfile buffer.
///
/// Additive over the [`crate::havok`] reader: for each embedded Havok packfile it walks the virtual
/// fixups, and for every `hkpMoppCode` object reads the `m_data` hkArray (`ptr @ obj+32`,
/// `count(u32) @ obj+36` — the layout the byteswap converter's `HKP_MOPP_CODE_ARRAYS` pins) and
/// returns the raw u8 slice. These decode directly (no [`unreverse_u32`]).
pub fn extract_mopp_buffers(buf: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while let Some(rel) = buf[at..]
        .windows(HAVOK_MAGIC.len())
        .position(|w| w == HAVOK_MAGIC)
    {
        let off = at + rel;
        let pk = &buf[off..];
        match havok::parse_packfile_raw(pk) {
            Ok(raw) => {
                for (src, cname) in &raw.vfixups {
                    if cname != "hkpMoppCode" {
                        continue;
                    }
                    // m_data hkArray: ptr @ +32 (local fixup), count @ +36 (inline u32).
                    if let Some(ptr) = raw.resolve_ptr(*src, 32) {
                        let count = u32_le(pk, raw.data_pk + src + 36) as usize;
                        if count > 0 && ptr + count <= pk.len() {
                            out.push(pk[ptr..ptr + count].to_vec());
                        }
                    }
                }
                at = off + raw.size.max(8);
            }
            Err(_) => at = off + 8,
        }
    }
    out
}

/// Like [`extract_mopp_buffers`] but also recovers each MOPP's [`MoppInfo`] quantization frame — the
/// `hkpMoppCode::CodeInfo m_info` (a `hkVector4 m_offset`) that [`query_aabb`] quantizes a query with.
/// On this 32-bit Havok 5.5 layout `m_info` sits at `obj+16` (offset.xyz @ `+16/+20/+24`, and lane 3 @
/// `+28`), immediately before the `m_data` hkArray (`ptr @ +32`, `count @ +36`) the reader already pins.
///
/// **Lane 3 is integer units per world unit** (retail: ~`4e4`–`2e6`, e.g. 41 613.285 for a 400 m
/// terrain cell), kept bit-for-bit in [`MoppInfo::ints_per_unit`].
pub fn extract_mopp_with_info(buf: &[u8]) -> Vec<(Vec<u8>, MoppInfo)> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while let Some(rel) = buf[at..]
        .windows(HAVOK_MAGIC.len())
        .position(|w| w == HAVOK_MAGIC)
    {
        let off = at + rel;
        let pk = &buf[off..];
        match havok::parse_packfile_raw(pk) {
            Ok(raw) => {
                for (src, cname) in &raw.vfixups {
                    if cname != "hkpMoppCode" {
                        continue;
                    }
                    if let Some(ptr) = raw.resolve_ptr(*src, 32) {
                        let obj = raw.data_pk + src;
                        let count = u32_le(pk, obj + 36) as usize;
                        if count > 0 && ptr + count <= pk.len() {
                            let info = MoppInfo {
                                offset: [
                                    f32_le(pk, obj + 16),
                                    f32_le(pk, obj + 20),
                                    f32_le(pk, obj + 24),
                                ],
                                ints_per_unit: f32_le(pk, obj + 28),
                            };
                            out.push((pk[ptr..ptr + count].to_vec(), info));
                        }
                    }
                }
                at = off + raw.size.max(8);
            }
            Err(_) => at = off + 8,
        }
    }
    out
}

// ─────────────────────────── ENCODER (Phase 3) ───────────────────────────

/// The `hkpMoppCode::CodeInfo` quantization frame (`hkpMoppCode+0x10..+0x1C`): `int_coord =
/// (world_coord - offset) * ints_per_unit` per axis, the product the pc-v10 query VM forms in
/// `FUN_00A49960` (`fsub [code+0x10+4k]; fmul [code+0x1C]`).
///
/// The [`decode`] path recovers triangle indices WITHOUT this frame; it is what a serializer needs to
/// write the full `hkpMoppCode` struct (`m_offset = [offset.x, offset.y, offset.z, ints_per_unit]`) and
/// what [`query_aabb`] quantizes a query with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoppInfo {
    /// AABB-min origin of the integer frame, per axis (`m_offset.xyz`).
    pub offset: [f32; 3],
    /// Integer units per world unit (`m_offset.w`, the f32 at `hkpMoppCode+0x1C`), stored as read: the VM
    /// multiplies by it, so its exact bits decide every quantized bound.
    pub ints_per_unit: f32,
}

/// Build a valid MOPP `m_data` buffer over a triangle soup, plus its [`MoppInfo`] quantization frame.
///
/// The leaf shape-key emitted for triangle `t` is exactly `t` (its index into `tris`), so
/// `decode(encode(tris, verts).0)` recovers the input triangle-index set. Structure: an axis-aligned
/// median-split BVH; internal nodes are axis splits (`0x10–0x12`, or `0x23–0x25` when the inline
/// subtree exceeds 255 bytes), leaves are [`leaf`]s.
///
/// The smaller child is always placed inline and the larger at the encoded offset, which bounds every
/// offset by half the tree size. Past 65,535 bytes the offset child is reached through a JUMP24
/// trampoline (see `push_split`), so trees up to 16 MiB encode; a whole retail terrain cell (17–30 k
/// triangles, 200+ KiB of bytecode) needs it.
///
/// `verts` is used only to compute split axes and the [`MoppInfo`] frame; a triangle index that is out
/// of range of `verts` still encodes (its centroid falls back to the origin) — the decoder is
/// geometry-agnostic. Returns an empty-tree `[0x00]` for zero triangles.
pub fn encode(tris: &[[u32; 3]], verts: &[[f32; 3]]) -> (Vec<u8>, MoppInfo) {
    let keys: Vec<u32> = (0..tris.len() as u32).collect();
    encode_keyed(tris, verts, &keys)
}

/// The lowest shift a frame of ours goes to. The 4,380 codes of retail `vz.wad` re-anchor no lower.
const MIN_SHIFT: u32 = 7;

/// The shortest terminal Havok's own codes use that emits `key` over a key base of 0. The 4,380 codes
/// of retail `vz.wad` hold no `0x52` (a BE24 operand): a key past 16 bits is a `0x53` there.
fn leaf(key: u32) -> Vec<u8> {
    let [a, b, c, d] = key.to_be_bytes();
    match key {
        0..=0x1F => vec![0x30 + d],
        0x20..=0xFF => vec![0x50, d],
        0x100..=0xFFFF => vec![0x51, c, d],
        _ => vec![0x53, a, b, c, d],
    }
}

/// [`encode`] where triangle `t` emits `keys[t]`: a mesh of several subparts keys a triangle by its
/// subpart and its place there, not by its place in the mesh.
pub fn encode_keyed(tris: &[[u32; 3]], verts: &[[f32; 3]], keys: &[u32]) -> (Vec<u8>, MoppInfo) {
    encode_keyed_tuned(tris, verts, keys, Tuning::default())
}

/// [`encode_keyed`] under a [`Tuning`] other than the default.
pub fn encode_keyed_tuned(tris: &[[u32; 3]], verts: &[[f32; 3]], keys: &[u32], tuning: Tuning) -> (Vec<u8>, MoppInfo) {
    // A vertex of a triangle. Out-of-range indices fall back to the origin — the decoder is
    // geometry-agnostic, and real meshes never carry them.
    let vc = |i: u32| -> [f32; 3] { verts.get(i as usize).copied().unwrap_or([0.0; 3]) };
    // Quantization frame from the AABB of the vertices the triangles use (uniform scale on the widest
    // axis). A pool shared with other meshes holds vertices this code never reaches, and a frame over
    // them would spend its 24 bits on space the mesh does not fill.
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for v in tris.iter().flatten().map(|&i| vc(i)) {
        for k in 0..3 {
            lo[k] = lo[k].min(v[k]);
            hi[k] = hi[k].max(v[k]);
        }
    }
    if tris.is_empty() {
        lo = [0.0; 3];
        hi = [0.0; 3];
    }
    let extent = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    let max_ext = extent.iter().cloned().fold(0.0f32, f32::max);
    // The engine walks the tree at a FIXED root operand shift of 16 (PROVEN — see [`ROOT_SHIFT`]), so a
    // root byte split operand `b` means `plane_int = b << 16` and `world = plane_int*scale + offset`.
    // Divide the widest extent by `ROOT_INT_MAX` (`0xFF << 16`) so the AABB-max face maps to exactly
    // `int = 0xFF0000` (byte operand `0xFF`) — representable as an *upper* bound (`code[+1]`), the whole
    // mesh enclosed in `int ∈ [0, ROOT_INT_MAX]`. This is Havok's own frame choice, reproduced: retail's
    // 4 floor MOPPs each hold `scale ≈ ext_max/0xFF0000`. Floor avoids a zero/degenerate scale.
    let scale = (max_ext / ROOT_INT_MAX).max(1e-9);
    let info = MoppInfo { offset: lo, ints_per_unit: 1.0 / scale };

    if tris.is_empty() {
        return (vec![0x00], info);
    }

    // Each triangle's box in the integer frame the walkers hold a query in (`int = (world - offset) /
    // scale`, 24 bits at the root), rounded outward, and its centroid.
    struct Tri {
        lo: [i64; 3],
        hi: [i64; 3],
        c: [f32; 3],
    }
    let int = |w: f32, k: usize| (w - info.offset[k]) as f64 / scale as f64;
    let tri: Vec<Tri> = tris
        .iter()
        .map(|t| {
            let (a, b, c) = (vc(t[0]), vc(t[1]), vc(t[2]));
            let (mut l, mut h) = ([i64::MAX; 3], [i64::MIN; 3]);
            for v in [a, b, c] {
                for k in 0..3 {
                    l[k] = l[k].min((int(v[k], k).floor() as i64).clamp(0, ROOT_INT));
                    h[k] = h[k].max((int(v[k], k).ceil() as i64).clamp(0, ROOT_INT));
                }
            }
            Tri {
                lo: l,
                hi: h,
                c: [
                    (a[0] + b[0] + c[0]) / 3.0,
                    (a[1] + b[1] + c[1]) / 3.0,
                    (a[2] + b[2] + c[2]) / 3.0,
                ],
            }
        })
        .collect();

    /// A branch's frame: a byte operand `b` on axis `k` is the plane `origin[k] + (b << shift)` of the
    /// root's integer frame. The root's is origin 0 at [`ROOT_SHIFT`]; a re-anchor of `op` (`0x01–0x04`)
    /// with bytes `b` moves the origin to those planes and lowers the shift by `op`. The retail walkers
    /// do exactly this (OBB `0xA49203`, long ray `0xA4A765`, pc-v10), so a node's operands stay bytes
    /// while its planes get finer.
    #[derive(Clone, Copy)]
    struct Frame {
        origin: [i64; 3],
        shift: u32,
    }
    impl Frame {
        /// The operand of the last plane at or below `v`.
        fn below(&self, v: i64, k: usize) -> i64 {
            (v - self.origin[k]) >> self.shift
        }
        /// The operand of the first plane at or above `v`.
        fn above(&self, v: i64, k: usize) -> i64 {
            (v - self.origin[k] + (1i64 << self.shift) - 1) >> self.shift
        }
        fn plane(&self, b: i64, k: usize) -> i64 {
            self.origin[k] + (b << self.shift)
        }
    }

    /// What a walk holds where it enters a node: its frame, its key base, and the box `[blo, bhi]` the
    /// node's ancestors' planes leave it.
    #[derive(Clone, Copy)]
    struct Branch {
        frame: Frame,
        base: u32,
        blo: [i64; 3],
        bhi: [i64; 3],
    }

    // The code of the triangles `idx`, for a walk that enters it as `at`.
    //
    // A node re-anchors once where a frame of its own corner holds it at a finer shift, then cuts each axis
    // its box is slack on (`0x26–0x28`: the walk goes on only where the query reaches `[code[+1],
    // code[+2]]`), then is a leaf or a split. A split is a Bounding-Interval-Hierarchy node: the half
    // lower on the axis goes inline, where `code[+1]` bounds it above; the upper half goes at the
    // offset, where `code[+2]` bounds it below. The other way round each plane would bound a half on
    // the side its parent already bounds, and the split would prune nothing.
    //
    // An upper bound is the first plane at or above the box, a lower bound the last at or below. The
    // walkers hold a query a unit wider than it is on each side, so a query that touches a box on a
    // plane still reaches it.
    fn emit(idx: &mut [usize], tri: &[Tri], keys: &[u32], tuning: Tuning, at: Branch) -> Vec<u8> {
        let Branch { mut frame, mut base, mut blo, mut bhi } = at;
        let (mut nlo, mut nhi) = ([i64::MAX; 3], [i64::MIN; 3]);
        for &i in idx.iter() {
            for k in 0..3 {
                nlo[k] = nlo[k].min(tri[i].lo[k]);
                nhi[k] = nhi[k].max(tri[i].hi[k]);
            }
        }
        let mut out = Vec::new();
        // One re-anchor to a node, and none below `MIN_SHIFT`: retail's codes hold no re-anchor that
        // follows another.
        if idx.len() > 1 && frame.shift > MIN_SHIFT {
            let b = [frame.below(nlo[0], 0), frame.below(nlo[1], 1), frame.below(nlo[2], 2)];
            let corner = [frame.plane(b[0], 0), frame.plane(b[1], 1), frame.plane(b[2], 2)];
            let span = (0..3).map(|k| nhi[k] - corner[k]).max().unwrap();
            let op = (1..=4.min(frame.shift - MIN_SHIFT)).take_while(|o| span <= 255i64 << (frame.shift - o)).last().unwrap_or(0);
            if op >= tuning.reanchor_min_bits {
                out.extend_from_slice(&[op as u8, b[0] as u8, b[1] as u8, b[2] as u8]);
                frame = Frame { origin: corner, shift: frame.shift - op };
            }
        }
        for k in 0..3 {
            let (mut c1, mut c2) = (frame.below(nlo[k], k), frame.above(nhi[k], k));
            // A node flat on a plane: keep the cut a plane wide. None of retail's 7.5 million cuts has
            // its bounds on one plane.
            if c1 == c2 {
                if c2 < 0xFF {
                    c2 += 1;
                } else {
                    c1 -= 1;
                }
            }
            let (p1, p2) = (frame.plane(c1, k), frame.plane(c2, k));
            let gain = (p1 - blo[k]).max(0) + (bhi[k] - p2).max(0);
            if tuning.cut_min_gain < 1.0 && gain as f64 > tuning.cut_min_gain * (bhi[k] - blo[k]) as f64 {
                out.extend_from_slice(&[0x26 + k as u8, c1 as u8, c2 as u8]);
                blo[k] = blo[k].max(p1);
                bhi[k] = bhi[k].min(p2);
            }
        }
        // Raise the key base to the node's lowest key where that shortens its terminals by more than
        // the op costs: a terminal adds its operand to the base (`0x09` and `0x0a` add to it, `0x0b`
        // sets it), and a mesh of several subparts keys a triangle past 24 bits.
        let low = idx.iter().map(|&i| keys[i]).min().unwrap();
        let saved: usize = idx.iter().map(|&i| leaf(keys[i] - base).len() - leaf(keys[i] - low).len()).sum();
        let raise: Vec<u8> = match low - base {
            0 => Vec::new(),
            d @ 1..=0xFF => vec![0x09, d as u8],
            d @ 0x100..=0xFFFF => vec![0x0a, (d >> 8) as u8, d as u8],
            _ => [&[0x0b][..], &low.to_be_bytes()].concat(),
        };
        if saved > raise.len() {
            out.extend_from_slice(&raise);
            base = low;
        }
        if idx.len() == 1 {
            out.extend_from_slice(&leaf(keys[idx[0]] - base));
            return out;
        }

        // Split axis = widest centroid spread; median split keeps the tree balanced.
        let (mut clo, mut chi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for &i in idx.iter() {
            for k in 0..3 {
                clo[k] = clo[k].min(tri[i].c[k]);
                chi[k] = chi[k].max(tri[i].c[k]);
            }
        }
        let axis = (0..3)
            .max_by(|&a, &b| (chi[a] - clo[a]).partial_cmp(&(chi[b] - clo[b])).unwrap())
            .unwrap();
        idx.sort_by(|&a, &b| tri[a].c[axis].partial_cmp(&tri[b].c[axis]).unwrap());
        let mid = idx.len() / 2;
        let (left, right) = idx.split_at_mut(mid);
        let lmax = frame.above(left.iter().map(|&i| tri[i].hi[axis]).max().unwrap(), axis);
        let rmin = frame.below(right.iter().map(|&i| tri[i].lo[axis]).min().unwrap(), axis);
        let (mut lhi, mut rlo) = (bhi, blo);
        lhi[axis] = lhi[axis].min(frame.plane(lmax, axis));
        rlo[axis] = rlo[axis].max(frame.plane(rmin, axis));
        let first = emit(left, tri, keys, tuning, Branch { frame, base, blo, bhi: lhi });
        let second = emit(right, tri, keys, tuning, Branch { frame, base, blo: rlo, bhi });
        push_split(&mut out, axis as u8, lmax as u8, rmin as u8, &first, &second);
        out
    }

    let mut idx: Vec<usize> = (0..tris.len()).collect();
    let root = Branch { frame: Frame { origin: [0; 3], shift: ROOT_SHIFT }, base: 0, blo: [0; 3], bhi: [ROOT_INT; 3] };
    let code = emit(&mut idx, &tri, keys, tuning, root);
    (code, info)
}

/// Build a valid MOPP `m_data` buffer that yields **every** shape key `[0..n_tris)` for ANY query —
/// an *always-visit-both* binary tree. Needs **no vertex positions**: only the triangle count.
///
/// This is the "universal collision" MOPP the in-game proof stands on — swap it into a real cell and
/// every triangle becomes a broadphase candidate for every query, so if the game's own collision is
/// running our bytecode, the whole cell collides. It is also the cleanest possible offline gate: the
/// key set is fixed by `n_tris` alone, independent of any geometry frame.
///
/// Structure: a balanced binary tree whose internal nodes are axis-0 splits with the plane operands
/// pinned to the frame extremes — `Lmax = 0xFF` (inline child's upper bound = top of the byte frame)
/// and `Rmin = 0x00` (offset child's lower bound = bottom). Under any paired [`MoppInfo`] whose frame
/// brackets the query, both slab tests `qmin ≤ Lmax` and `qmax ≥ Rmin` hold, so [`query_aabb`] prunes
/// nothing; [`decode`]'s FindAll walk visits both children unconditionally regardless of the frame, so
/// `decode(encode_return_all(n)).keys == 0..n` always. Leaves are the [`leaf`]s [`encode`] emits. The smaller subtree is
/// placed inline so the child offset stays ≤ half the tree (u8 form `0x10`, or the BE16 form `0x23`
/// once an inline subtree exceeds 255 bytes). Returns `[0x00]` (empty tree) for `n_tris == 0`.
pub fn encode_return_all(n_tris: u32) -> Vec<u8> {
    if n_tris == 0 {
        return vec![0x00];
    }
    // Emit the subtree covering triangle indices `[lo, hi)` (hi > lo) into `out`.
    fn emit(lo: u32, hi: u32, out: &mut Vec<u8>) {
        if hi - lo == 1 {
            out.extend_from_slice(&leaf(lo));
            return;
        }
        let mid = lo + (hi - lo) / 2;
        let mut left = Vec::new();
        emit(lo, mid, &mut left);
        let mut right = Vec::new();
        emit(mid, hi, &mut right);
        // Smaller subtree inline (offset 0) so the offset field stays ≤ half the tree.
        let (first, second) = if left.len() <= right.len() {
            (left, right)
        } else {
            (right, left)
        };
        // Axis-0 split with Lmax = 0xFF, Rmin = 0x00.
        push_split(out, 0, 0xFF, 0x00, &first, &second);
    }
    let mut out = Vec::new();
    emit(0, n_tris, &mut out);
    out
}

/// Append one axis split whose inline (LEFT) child is `first` and offset (RIGHT) child is `second`.
///
/// The child offset is the size of `first`, and the engine gives it at most 16 bits. Every one of the 14
/// MOPP virtual machines in retail `Mercenaries2.exe` reads it that way; e.g. the OBB walker
/// `FUN_00a48e10` (Ghidra decomp of the unpacked exe):
///
/// * `0x10–0x12`: RIGHT at `pc + 4 + code[+3]` — one byte;
/// * `0x23–0x25`: LEFT at `pc + 7 + BE16(code[+3..+5])`, RIGHT at `pc + 7 + BE16(code[+5..+7])` — two bytes;
/// * `0x07` (JUMP24): `pc + 4 + BE24(code[+1..+4])` — the only three-byte offset in the instruction set.
///
/// So a split whose inline child exceeds 65,535 bytes points its RIGHT offset at a JUMP24 trampoline
/// laid immediately after the header, and moves the inline child past it:
///
/// ```text
/// [0x23+axis, Lmax, Rmin, 00 04, 00 00] [07 BE24(len(first))] [first …] [second …]
///   LEFT  = pc + 7 + 4 → first        RIGHT = pc + 7 → JUMP24 → pc + 11 + len(first) → second
/// ```
///
/// Panics if `first` exceeds the 24-bit jump range (16 MiB) — no retail instruction reaches further.
fn push_split(out: &mut Vec<u8>, axis: u8, lmax: u8, rmin: u8, first: &[u8], second: &[u8]) {
    let off = first.len();
    if off <= 0xFF {
        out.extend_from_slice(&[0x10 + axis, lmax, rmin, off as u8]);
    } else if off <= 0xFFFF {
        out.extend_from_slice(&[0x23 + axis, lmax, rmin, 0, 0, (off >> 8) as u8, off as u8]);
    } else {
        assert!(
            off <= 0xFF_FFFF,
            "MOPP subtree of {off} bytes is past the 24-bit JUMP24 range; the tree cannot address it"
        );
        out.extend_from_slice(&[0x23 + axis, lmax, rmin, 0, 4, 0, 0]);
        out.extend_from_slice(&[0x07, (off >> 16) as u8, (off >> 8) as u8, off as u8]);
    }
    out.extend_from_slice(first);
    out.extend_from_slice(second);
}

/// Record every leaf's reconstructed node box (`key`, `blo`, `bhi`) by walking the tree exactly as
/// [`query_aabb`] does but WITHOUT any query pruning — the box captured at a terminal is the
/// intersection of all the cut/split half-spaces on the path from the root to that leaf. Used by the
/// real-MOPP semantics gate: a query placed inside a leaf's own box must reach that leaf (a
/// pruning-correctness theorem — every ancestor box encloses the leaf box, so the walk cannot prune
/// it). Exercises the real reanchor/cut/26-DOP opcodes the encoder never emits. Boxes are in the frame
/// implied by `info` + `root_shift`. Test-only support for the real-MOPP semantics gate, so it is
/// built with the game-gated tests (the `retail` feature).
#[cfg(all(test, feature = "retail"))]
pub(crate) fn leaf_boxes(
    code: &[u8],
    info: &MoppInfo,
    root_shift: u32,
) -> Vec<(u32, [f32; 3], [f32; 3])> {
    let mut out = Vec::new();
    if code.is_empty() {
        return out;
    }
    let scale = 1.0 / info.ints_per_unit as f64;
    let offv = info.offset;
    let plane = |opd: i64, origin_a: i64, shift: u32, axis: usize| -> f32 {
        ((((opd << shift) + origin_a) as f64) * scale + offv[axis] as f64) as f32
    };
    let abs_coord = |v: u32, axis: usize| -> f32 { ((v as f64) * scale + offv[axis] as f64) as f32 };
    #[derive(Clone)]
    struct Frame {
        pc: usize,
        origin: [i64; 3],
        shift: u32,
        kb: u32,
        blo: [f32; 3],
        bhi: [f32; 3],
    }
    let inf = f32::INFINITY;
    let mut stack = vec![Frame {
        pc: 0,
        origin: [0; 3],
        shift: root_shift,
        kb: 0,
        blo: [-inf; 3],
        bhi: [inf; 3],
    }];
    let mut steps = 0usize;
    while let Some(mut fr) = stack.pop() {
        loop {
            steps += 1;
            if steps > 100_000_000 || fr.pc >= code.len() {
                break;
            }
            let op = code[fr.pc];
            macro_rules! need {
                ($n:expr) => {
                    if fr.pc + $n > code.len() {
                        break;
                    }
                };
            }
            match op {
                0x00 => break,
                0x01..=0x04 => {
                    need!(4);
                    let s = fr.shift;
                    for k in 0..3 {
                        fr.origin[k] += (code[fr.pc + 1 + k] as i64) << s;
                    }
                    fr.shift = fr.shift.saturating_sub(op as u32);
                    fr.pc += 4;
                }
                0x05 => {
                    need!(2);
                    fr.pc += code[fr.pc + 1] as usize + 2;
                }
                0x06 => {
                    need!(3);
                    fr.pc += code[fr.pc + 1] as usize * 256 + code[fr.pc + 2] as usize + 3;
                }
                0x07 => {
                    need!(4);
                    fr.pc += be(code, fr.pc + 1, 2) as usize * 256 + code[fr.pc + 3] as usize + 4;
                }
                0x09 => {
                    need!(2);
                    fr.kb = fr.kb.wrapping_add(code[fr.pc + 1] as u32);
                    fr.pc += 2;
                }
                0x0a => {
                    need!(3);
                    fr.kb = fr.kb.wrapping_add(be(code, fr.pc + 1, 2));
                    fr.pc += 3;
                }
                0x0b => {
                    need!(5);
                    fr.kb = be(code, fr.pc + 1, 4);
                    fr.pc += 5;
                }
                0x0c => {
                    // Jump to a chunk, as the retail walkers' case 12 does (OBB `0xA491E8`, long ray
                    // `0xA4A74A`, pc-v10): `pc = m_data + BE16(+1) * 512`.
                    need!(3);
                    fr.pc = be(code, fr.pc + 1, 2) as usize * CHUNK;
                }
                0x10..=0x12 => {
                    need!(4);
                    let axis = (op - 0x10) as usize;
                    let lmax = plane(code[fr.pc + 1] as i64, fr.origin[axis], fr.shift, axis);
                    let rmin = plane(code[fr.pc + 2] as i64, fr.origin[axis], fr.shift, axis);
                    let rpc = fr.pc + 4 + code[fr.pc + 3] as usize;
                    let mut rblo = fr.blo;
                    rblo[axis] = rblo[axis].max(rmin);
                    stack.push(Frame { pc: rpc, blo: rblo, ..fr.clone() });
                    fr.bhi[axis] = fr.bhi[axis].min(lmax);
                    fr.pc += 4;
                }
                0x13..=0x1c => {
                    need!(4);
                    let rpc = fr.pc + 4 + code[fr.pc + 3] as usize;
                    stack.push(Frame { pc: rpc, ..fr.clone() });
                    fr.pc += 4;
                }
                0x20..=0x22 => {
                    need!(3);
                    let axis = (op - 0x20) as usize;
                    let v = code[fr.pc + 1] as i64;
                    let lmax = plane(v + 1, fr.origin[axis], fr.shift, axis);
                    let rmin = plane(v, fr.origin[axis], fr.shift, axis);
                    let rpc = fr.pc + 3 + code[fr.pc + 2] as usize;
                    let mut rblo = fr.blo;
                    rblo[axis] = rblo[axis].max(rmin);
                    stack.push(Frame { pc: rpc, blo: rblo, ..fr.clone() });
                    fr.bhi[axis] = fr.bhi[axis].min(lmax);
                    fr.pc += 3;
                }
                0x23..=0x25 => {
                    need!(7);
                    let axis = (op - 0x23) as usize;
                    let lmax = plane(code[fr.pc + 1] as i64, fr.origin[axis], fr.shift, axis);
                    let rmin = plane(code[fr.pc + 2] as i64, fr.origin[axis], fr.shift, axis);
                    let loff = be(code, fr.pc + 3, 2) as usize;
                    let roff = be(code, fr.pc + 5, 2) as usize;
                    let rpc = fr.pc + 7 + roff;
                    let mut rblo = fr.blo;
                    rblo[axis] = rblo[axis].max(rmin);
                    stack.push(Frame { pc: rpc, blo: rblo, ..fr.clone() });
                    fr.bhi[axis] = fr.bhi[axis].min(lmax);
                    fr.pc += 7 + loff;
                }
                0x26..=0x28 => {
                    need!(3);
                    let axis = (op - 0x26) as usize;
                    fr.blo[axis] = plane(code[fr.pc + 1] as i64, fr.origin[axis], fr.shift, axis);
                    fr.bhi[axis] = plane(code[fr.pc + 2] as i64, fr.origin[axis], fr.shift, axis);
                    fr.pc += 3;
                }
                0x29..=0x2b => {
                    need!(7);
                    let axis = (op - 0x29) as usize;
                    fr.blo[axis] = abs_coord(be(code, fr.pc + 1, 3), axis);
                    fr.bhi[axis] = abs_coord(be(code, fr.pc + 4, 3), axis);
                    fr.pc += 7;
                }
                0x30..=0x4f => {
                    out.push((fr.kb.wrapping_add(op as u32 - 0x30), fr.blo, fr.bhi));
                    break;
                }
                0x50 => {
                    need!(2);
                    out.push((fr.kb.wrapping_add(code[fr.pc + 1] as u32), fr.blo, fr.bhi));
                    break;
                }
                0x51 => {
                    need!(3);
                    out.push((fr.kb.wrapping_add(be(code, fr.pc + 1, 2)), fr.blo, fr.bhi));
                    break;
                }
                0x52 => {
                    need!(4);
                    out.push((fr.kb.wrapping_add(be(code, fr.pc + 1, 3)), fr.blo, fr.bhi));
                    break;
                }
                0x53 => {
                    need!(5);
                    out.push((fr.kb.wrapping_add(be(code, fr.pc + 1, 4)), fr.blo, fr.bhi));
                    break;
                }
                0x60..=0x63 => {
                    need!(2);
                    fr.pc += 2;
                }
                0x64..=0x67 => {
                    need!(3);
                    fr.pc += 3;
                }
                0x68..=0x6b => {
                    need!(5);
                    fr.pc += 5;
                }
                _ => break,
            }
        }
    }
    out
}

/// Root integer-frame shift: at the tree root a byte split operand occupies bits `[16..24)` of a
/// **24-bit** frame, so `plane_int = operand << 16`. **PROVEN = 16 by the retail oracle**
/// (`diag_retail_floor_root_shift_oracle`): every one of the PMC-HQ floor `0x39AF17DC`'s 4 baked
/// MOPPs — each with a *different* `m_info.scale` (5.0e-7 … 2.1e-6) — is no-miss over its own real
/// triangles at shift 16 and ONLY 16, with clean far-box pruning; every other shift misses ~all
/// triangles. So the engine walks with a **fixed** root operand shift of 16 (`0x10 - p3root`,
/// p3root = 0) and Havok's compiler chose each mesh's `scale = ext_max / 0xFF0000` so the far face
/// maps to byte operand `0xFF` (`0xFF << 16`). REANCHOR ops (`0x01–0x04`) refine sub-cells by adding
/// to the origin and *decreasing* the shift; [`encode`] does not emit them (it stays at root
/// precision). The pc-v10 query VM builds its root state with the same shift (`FUN_00A49960`
/// `movsx word [vm+0x22]` @ `0xA49A4F` = `qmin >> 16`), which [`query_aabb`] reproduces.
///
/// ⚠ Historically pinned to 8, which made `query_aabb`/`encode` internally self-consistent (the
/// FindAll + leaf-box gates passed because both sides used the same wrong shift) but off by 256× vs
/// the engine — the root cause of the spatial-MOPP fall-through and of the long-"blocked" absolute
/// cross-check (`docs/reverse_engineer/mopp_bytecode_format.md` "Still open").
pub(crate) const ROOT_SHIFT: u32 = 16;

/// The largest integer a root byte operand addresses: `0xFF << ROOT_SHIFT`. [`encode`] picks the
/// frame `scale = ext_max / ROOT_INT_MAX` so the AABB-max face lands exactly on byte operand `0xFF`,
/// representable as an *upper* bound (`code[+1]`) — the whole mesh fits in `int ∈ [0, ROOT_INT_MAX]`.
pub(crate) const ROOT_INT_MAX: f32 = (0xFFu32 << 16) as f32; // 16_711_680
/// [`ROOT_INT_MAX`] as the integer the encoder's boxes are held in.
const ROOT_INT: i64 = 0xFF << 16;

/// What [`encode`] spends a code's bytes on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tuning {
    /// The fewest bits of shift a re-anchor must gain to be emitted (4 bytes). Past 4, none is.
    pub reanchor_min_bits: u32,
    /// The share of a node's inherited extent on an axis a cut must remove to be emitted (3 bytes). At
    /// 1, none is.
    pub cut_min_gain: f64,
}

impl Default for Tuning {
    fn default() -> Self {
        Self { reanchor_min_bits: 2, cut_min_gain: 0.15 }
    }
}

impl Tuning {
    /// The tunings to try in turn for a code that has to fit a length: the default, then three that cut
    /// less, then one with neither cuts nor re-anchors, which is the shortest code [`encode`] makes. The
    /// ones between are not in order of length: a cut left out at a node can cost more in the cuts its
    /// descendants then make.
    pub const TO_FIT: [Tuning; 5] = [
        Tuning { reanchor_min_bits: 2, cut_min_gain: 0.15 },
        Tuning { reanchor_min_bits: 2, cut_min_gain: 0.3 },
        Tuning { reanchor_min_bits: 2, cut_min_gain: 0.5 },
        Tuning { reanchor_min_bits: 2, cut_min_gain: 1.0 },
        Tuning { reanchor_min_bits: 5, cut_min_gain: 1.0 },
    ];
}

/// The pc-v10 MOPP AABB query: the shape keys the exe's `hkpMoppBvTreeShape::queryAabb` returns for a
/// query box `[qmin, qmax]` in the MOPP's local frame, in the exe's order (depth-first, pre-order, the
/// inline / "lo" child of every two-child split enumerated before the offset child).
///
/// A transcription of the exe's integer machine, not a geometric walk:
/// * `FUN_00A12380` (`hkpMoppBvTreeShape` vtable `0xB6C588` slot 11; slot 10 `FUN_00A12800` has the same
///   clamp) clamps the query to the shape's `codeInfoCopy` (shape `+0x20..+0x2C`). The finish
///   constructor `FUN_00A0CC30` and the constructor `FUN_00A125A0` copy that field from
///   `hkpMoppCode+0x10..+0x1C`, which is `info`; every retail `hkpMoppBvTreeShape` ships it zeroed, so it
///   is always the code's own frame.
/// * `FUN_00A49960` quantizes the clamped box once (`qmin = fistp(..) - 1`, `qmax = fistp(..) + 1`) and
///   builds the root state `L = qmin >> 16`, `H = (qmax >> 16) + 1`, chunk mask = `data[0] == 0x0D`.
/// * `FUN_00A48E10` runs the bytecode with signed 32-bit integer compares; the handler of each opcode is
///   cited where it is implemented below.
///
/// Spec: [`havok_contact/n1/mopp/mopp_vm.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n1/mopp/mopp_vm.md) in the notes repo (§2.2–2.5).
///
/// Not modelled: the one-time Havok keycode gate `FUN_00A3EA60(4)` at `0xA48E1C` (the shipped game
/// passes it), and slot 10's fixed-capacity output buffer (the caller `FUN_00907EF0` handles overflow).
///
/// Errors (each is a case the exe does not complete or this port does not cover):
/// * an invalid opcode (`0x08, 0x0E, 0x0F, 0x1D–0x1F, 0x2C–0x2F, 0x54–0x5F, > 0x6B`) — the exe reports
///   it (`hkpMoppObbVirtualMachine.cpp` line 450, `0xA49404`) and re-dispatches the same byte;
/// * a pc or operand past the end of `code`;
/// * a NaN query bound — slot 11 keeps a NaN bound and slot 10 replaces it with the frame, so the
///   result depends on which slot called.
pub fn query_aabb(code: &[u8], info: &MoppInfo, qmin: [f32; 3], qmax: [f32; 3]) -> Result<Vec<u32>, String> {
    query_aabb_steps(code, info, qmin, qmax).map(|(keys, _)| keys)
}

/// [`query_aabb`] and the count of opcodes the walk ran to answer: what a code costs to walk, where its
/// candidates are what it costs to test. Every instruction the VM dispatches counts once, in every
/// invocation of `FUN_00A48E10`.
pub fn query_aabb_steps(
    code: &[u8],
    info: &MoppInfo,
    qmin: [f32; 3],
    qmax: [f32; 3],
) -> Result<(Vec<u32>, usize), String> {
    if let Some(v) = qmin.iter().chain(&qmax).find(|v| v.is_nan()) {
        return Err(format!("MOPP query bound {v} is NaN: [{qmin:?}, {qmax:?}]"));
    }
    let (cmin, cmax) = clamp_to_code_frame(info, qmin, qmax);
    let mut vm = QueryVm { code, qmin: [0; 3], qmax: [0; 3], chunk_mask: 0, keys: Vec::new(), steps: 0 };
    // FUN_00A49960 @0xA49986..0xA49A40: per axis, min then max.
    for k in 0..3 {
        vm.qmin[k] = fistp(quantize(cmin[k], info.offset[k], info.ints_per_unit)).wrapping_sub(1);
        vm.qmax[k] = fistp(quantize(cmax[k], info.offset[k], info.ints_per_unit)).wrapping_add(1);
    }
    run_quantized(vm, code)
}

/// The tail both set-ups share: the root state from the quantized bounds in `vm` and the VM run
/// (`FUN_00A49960` @`0xA49A4F..0xA49AC0`; `FUN_00A495C0` @`0xA498C4..0xA4994D`).
fn run_quantized(mut vm: QueryVm<'_>, code: &[u8]) -> Result<(Vec<u32>, usize), String> {
    let root = QueryState {
        h: vm.qmax.map(|q| (q >> 16).wrapping_add(1)), // @0xA49A5B..0xA49A83
        l: vm.qmin.map(|q| q >> 16),                   // @0xA49A4F, 0xA49A66, 0xA49A7C
        off: [0; 3],
        prim: 0,
        shift: 0,
    };
    // `cmp byte [data], 0x0D; setne; sub 1` @0xA49AA4..0xA49AC0.
    vm.chunk_mask = match code.first() {
        Some(0x0D) => u32::MAX,
        Some(_) => 0,
        None => return Err("MOPP code is empty".into()),
    };
    vm.run(root, 0, 0)?;
    Ok((vm.keys, vm.steps))
}

/// `FUN_00A495C0`: the integer bounds of an oriented box in the MOPP's frame, `(qmin, qmax)` as it stores them at
/// `this+0x20` and `this+0x10`. The box is the extent `half` taken through the 3x4 transform (`rows` and
/// `translation`, at `+0x00/+0x10/+0x20` and `+0x30` of the block) and grown by `radius`. Per axis `j`, each
/// product `rows[k][j] * half[k]` is stored as an f32 and made positive; `e = ((|rows[1][j]*half[1]| +
/// |rows[0][j]*half[0]|) + |rows[2][j]*half[2]|) + radius`; the centre is `c = translation[j] - info.offset[j]`; the
/// bounds are `fistp((c + e) * ints_per_unit) + 1` and `fistp((-e + c) * ints_per_unit) - 1`, every step rounded to f32,
/// `fistp` as [`query_aabb`]'s.
pub fn obb_query_bounds(info: &MoppInfo, rows: &[[f32; 3]; 3], translation: [f32; 3], half: [f32; 3], radius: f32) -> ([i32; 3], [i32; 3]) {
    let (mut qmin, mut qmax) = ([0i32; 3], [0i32; 3]);
    for j in 0..3 {
        let term = |k: usize| (rows[k][j] * half[k]).abs();
        let e = ((term(1) + term(0)) + term(2)) + radius;
        let c = translation[j] - info.offset[j];
        qmax[j] = fistp((c + e) * info.ints_per_unit).wrapping_add(1);
        qmin[j] = fistp((-e + c) * info.ints_per_unit).wrapping_sub(1);
    }
    (qmin, qmax)
}

/// `FUN_00A495C0` as the MOPP query: [`query_aabb`] for an oriented box ([`obb_query_bounds`]). The keys the VM
/// returns, as the AABB query returns them.
pub fn query_obb(code: &[u8], info: &MoppInfo, rows: &[[f32; 3]; 3], translation: [f32; 3], half: [f32; 3], radius: f32) -> Result<Vec<u32>, String> {
    let (qmin, qmax) = obb_query_bounds(info, rows, translation, half, radius);
    let vm = QueryVm { code, qmin, qmax, chunk_mask: 0, keys: Vec::new(), steps: 0 };
    run_quantized(vm, code).map(|(keys, _)| keys)
}

/// `FUN_00A12380` @`0xA1238C..0xA12490`: bound the query's min from below by the frame origin and its
/// max from above by `origin + 2^24 / ints_per_unit` (the 24-bit integer frame; `fdivr qword [0xB6D490]`
/// = 2^24). Neither bound is clamped from the other side, and min ≤ max is not checked.
fn clamp_to_code_frame(info: &MoppInfo, qmin: [f32; 3], qmax: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let ext = x87_round_f32(16_777_216.0 / info.ints_per_unit as f64);
    let mut cmin = qmin;
    let mut cmax = qmax;
    for k in 0..3 {
        let lim = x87_round_f32(info.offset[k] as f64 + ext as f64);
        if qmin[k] < info.offset[k] {
            cmin[k] = info.offset[k];
        }
        if qmax[k] > lim {
            cmax[k] = lim;
        }
    }
    (cmin, cmax)
}

/// `FUN_00A49960` @`0xA49986..0xA49990`: `fld x; fsub off; fmul ints_per_unit; fstp dword`.
fn quantize(x: f32, off: f32, ints_per_unit: f32) -> f32 {
    x87_round_f32((x as f64 - off as f64) * ints_per_unit as f64)
}

/// The x87 precision model of the thread that runs the query: every intermediate rounded to 53 bits
/// (precision control 53, round to nearest), then one rounding to f32 at the `fstp dword`.
///
/// Spec: [`havok_contact/manifold_arithmetic.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/manifold_arithmetic.md) §6 in the notes repo. PROVEN there: the narrowphase job
/// `FUN_008FDA80` that runs this query executes only on the Pimp cpu-0 (main-loop) thread, whose
/// captured control word is `0x027F` (PC=53, RC nearest); every `fldcw` in `.text` changes the rounding
/// mode only; a captured contact point replays bit-exactly at PC=53 and PC=64 and not at PC=24, so the
/// step runs at PC >= 53. INFERRED: 53 rather than 64. Measured on the captured terrain MOPP: the PC=24
/// and PC=53 models quantize different bounds on 13,156 of 20,000 random queries and return a
/// different key sequence on none. This function and its callers' `f64` arithmetic are the only place
/// the model lives.
fn x87_round_f32(v: f64) -> f32 {
    v as f32
}

/// `fistp dword` under round-to-nearest-even: a value outside the i32 range (or NaN) stores the
/// integer indefinite `0x80000000`.
fn fistp(t: f32) -> i32 {
    let r = t.round_ties_even();
    if r >= -2_147_483_648.0 && r < 2_147_483_648.0 {
        r as i32
    } else {
        i32::MIN
    }
}

/// One instruction of the pc-v10 MOPP bytecode, as both of the executable's virtual machines decode
/// it: the AABB query VM `FUN_00A48E10` ([`query_aabb`]) and the ray VM `FUN_00A49B10`
/// (`mercs2_physics::hkp::raycast`). The two dispatch tables send every opcode to handlers that read
/// the same operands (the ray VM's index table at `0xA4AC24`, notes repo
/// [`havok_contact/n11/raycast_spec.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n11/raycast_spec.md) §2.3; the query VM's, [`havok_contact/n1/mopp/mopp_vm.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n1/mopp/mopp_vm.md) §2.3).
/// Operands are big-endian; a child or jump target is the absolute pc in the code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Instruction {
    /// `0x00`: the invocation returns.
    Return,
    /// `0x01..=0x04`: rescale by `1 << shift` about the byte offsets `offset` (x, y, z).
    Rescale { shift: u8, offset: [u8; 3] },
    /// `0x05`, `0x06`, `0x07`: continue at `target` (pc + 2 + u8, pc + 3 + BE16, pc + 4 + BE24).
    Jump { target: usize },
    /// `0x09` (u8), `0x0A` (BE16): add to the primitive offset.
    AddPrimitive(u32),
    /// `0x0B` (BE32): set the primitive offset.
    SetPrimitive(u32),
    /// `0x0C` (BE16): continue at `chunk · 512`; the chunk becomes the invocation's.
    JumpChunk { chunk: u32 },
    /// `0x0D`: the 5-byte chunk header, no effect when executed.
    ChunkHeader,
    /// `0x10..=0x12` (inline child at pc + 4, offset child at pc + 4 + u8) and `0x23..=0x25` (pc + 7 +
    /// BE16 each): a split on `axis`, `lo` the inline child's upper plane, `hi` the offset child's lower.
    Split { axis: usize, lo: u8, hi: u8, inline: usize, offset: usize },
    /// `0x13..=0x1C`: a diagonal split (`op` the opcode); inline child at pc + 4, offset at pc + 4 + u8.
    Diagonal { op: u8, lo: u8, hi: u8, inline: usize, offset: usize },
    /// `0x20..=0x22`: a split on `axis` by one plane value; inline child at pc + 3, offset at pc + 3 + u8.
    SplitOne { axis: usize, value: u8, inline: usize, offset: usize },
    /// `0x26..=0x28`: a cut on `axis` by two byte bounds.
    Cut { axis: usize, lo: u8, hi: u8 },
    /// `0x29..=0x2B`: a cut on `axis` by two BE24 bounds.
    Cut24 { axis: usize, lo: u32, hi: u32 },
    /// `0x30..=0x4F` (op − 0x30), `0x50`..`0x53` (u8, BE16, BE24, BE32): a terminal's value.
    Terminal(u32),
    /// `0x60..=0x63` (u8), `0x64..=0x67` (BE16), `0x68..=0x6B` (BE32): property `op & 3` set.
    Property { slot: u8, value: u32 },
    /// Every other byte, which both dispatch tables send to their error handler (`0xA49404` in the
    /// query VM, `0xA4A9FA` in the ray VM), each of which reports it and re-dispatches the same byte.
    Invalid(u8),
}

/// The instruction at `pc` of `code` and the pc after its operands. A pc or an operand past the end
/// of the code is an error.
pub fn instruction(code: &[u8], pc: usize) -> Result<(Instruction, usize), String> {
    let byte = |at: usize| code.get(at).copied().ok_or_else(|| format!("MOPP pc {at} is past the end of the {}-byte code", code.len()));
    let be = |at: usize, n: usize| -> Result<u32, String> {
        let mut v = 0u32;
        for i in 0..n {
            v = (v << 8) | byte(at + i)? as u32;
        }
        Ok(v)
    };
    let op = byte(pc)?;
    Ok(match op {
        0x00 => (Instruction::Return, pc + 1),
        0x01..=0x04 => (Instruction::Rescale { shift: op, offset: [byte(pc + 1)?, byte(pc + 2)?, byte(pc + 3)?] }, pc + 4),
        0x05 => (Instruction::Jump { target: pc + 2 + byte(pc + 1)? as usize }, pc + 2),
        0x06 => (Instruction::Jump { target: pc + 3 + be(pc + 1, 2)? as usize }, pc + 3),
        0x07 => (Instruction::Jump { target: pc + 4 + be(pc + 1, 3)? as usize }, pc + 4),
        0x09 => (Instruction::AddPrimitive(byte(pc + 1)? as u32), pc + 2),
        0x0A => (Instruction::AddPrimitive(be(pc + 1, 2)?), pc + 3),
        0x0B => (Instruction::SetPrimitive(be(pc + 1, 4)?), pc + 5),
        0x0C => (Instruction::JumpChunk { chunk: be(pc + 1, 2)? }, pc + 3),
        0x0D => (Instruction::ChunkHeader, pc + 5),
        0x10..=0x12 => {
            let (lo, hi, off) = (byte(pc + 1)?, byte(pc + 2)?, byte(pc + 3)? as usize);
            (Instruction::Split { axis: (op - 0x10) as usize, lo, hi, inline: pc + 4, offset: pc + 4 + off }, pc + 4)
        }
        0x13..=0x1C => {
            let (lo, hi, off) = (byte(pc + 1)?, byte(pc + 2)?, byte(pc + 3)? as usize);
            (Instruction::Diagonal { op, lo, hi, inline: pc + 4, offset: pc + 4 + off }, pc + 4)
        }
        0x20..=0x22 => {
            let (value, off) = (byte(pc + 1)?, byte(pc + 2)? as usize);
            (Instruction::SplitOne { axis: (op - 0x20) as usize, value, inline: pc + 3, offset: pc + 3 + off }, pc + 3)
        }
        0x23..=0x25 => {
            let (lo, hi) = (byte(pc + 1)?, byte(pc + 2)?);
            let (lo_off, hi_off) = (be(pc + 3, 2)? as usize, be(pc + 5, 2)? as usize);
            (Instruction::Split { axis: (op - 0x23) as usize, lo, hi, inline: pc + 7 + lo_off, offset: pc + 7 + hi_off }, pc + 7)
        }
        0x26..=0x28 => (Instruction::Cut { axis: (op - 0x26) as usize, lo: byte(pc + 1)?, hi: byte(pc + 2)? }, pc + 3),
        0x29..=0x2B => (Instruction::Cut24 { axis: (op - 0x29) as usize, lo: be(pc + 1, 3)?, hi: be(pc + 4, 3)? }, pc + 7),
        0x30..=0x4F => (Instruction::Terminal((op - 0x30) as u32), pc + 1),
        0x50..=0x53 => {
            let n = (op - 0x4F) as usize;
            (Instruction::Terminal(be(pc + 1, n)?), pc + 1 + n)
        }
        0x60..=0x63 => (Instruction::Property { slot: op & 3, value: byte(pc + 1)? as u32 }, pc + 2),
        0x64..=0x67 => (Instruction::Property { slot: op & 3, value: be(pc + 1, 2)? }, pc + 3),
        0x68..=0x6B => (Instruction::Property { slot: op & 3, value: be(pc + 1, 4)? }, pc + 5),
        _ => (Instruction::Invalid(op), pc + 1),
    })
}

/// The VM object `FUN_00A49960` builds (`ecx` of `FUN_00A48E10`): `+0x10 qmax`, `+0x20 qmin`, `+0x30
/// code`, `+0x34 chunk mask`, `+0x00` the output array.
struct QueryVm<'a> {
    code: &'a [u8],
    qmin: [i32; 3],
    qmax: [i32; 3],
    chunk_mask: u32,
    keys: Vec<u32>,
    /// The instructions dispatched so far ([`query_aabb_steps`]).
    steps: usize,
}

/// The per-invocation state of `FUN_00A48E10` (`+0x00 H`, `+0x10 L`, `+0x20 off`, `+0x2C primOffset`,
/// `+0x30 shift`); the properties at `+0x34..` are written but never read by this VM.
#[derive(Clone, Copy)]
struct QueryState {
    h: [i32; 3],
    l: [i32; 3],
    off: [i32; 3],
    prim: u32,
    shift: i32,
}

impl QueryVm<'_> {
    /// One invocation of `FUN_00A48E10(state, pc, chunkId)`: walks until a RETURN, a terminal or a
    /// failed test ends this subtree. `recurse` is its self-call @`0xA49025` / `0xA4909E` / `0xA49121`.
    /// The operands are [`instruction`]'s.
    fn run(&mut self, mut s: QueryState, mut pc: usize, mut chunk: u32) -> Result<(), String> {
        loop {
            let (ins, next) = instruction(self.code, pc)?;
            self.steps += 1;
            match ins {
                // table index 0 → 0xA494B7
                Instruction::Return => return Ok(()),
                // 0xA49203: rescale. off = (b + off) << n; shift += n; bounds re-read from the globals.
                Instruction::Rescale { shift, offset } => {
                    let n = shift as u32;
                    let ns = s.shift.wrapping_add(shift as i32);
                    let sh = 16i32.wrapping_sub(ns) as u32; // `sar` count is `& 31`
                    let mut moved = s;
                    for k in 0..3 {
                        let noff = (offset[k] as i32).wrapping_add(s.off[k]).wrapping_shl(n);
                        moved.off[k] = noff;
                        moved.l[k] = self.qmin[k].wrapping_shr(sh).wrapping_sub(noff);
                        moved.h[k] = self.qmax[k].wrapping_shr(sh).wrapping_sub(noff).wrapping_add(1);
                    }
                    moved.shift = ns;
                    s = moved;
                    pc = next;
                }
                // 0xA491A3, 0xA491B1, 0xA491C8
                Instruction::Jump { target } => pc = target,
                // 0xA492B9, 0xA492E4
                Instruction::AddPrimitive(v) => {
                    s.prim = s.prim.wrapping_add(v);
                    pc = next;
                }
                // 0xA49318
                Instruction::SetPrimitive(v) => {
                    s.prim = v;
                    pc = next;
                }
                // 0xA491E8: jump to chunk BE16 (512-byte chunks); the chunk id is this invocation's and
                // is what its recursions inherit.
                Instruction::JumpChunk { chunk: c } => {
                    chunk = c;
                    pc = (c as usize) << 9;
                }
                Instruction::ChunkHeader => pc = next, // 0xA49356
                // 0xA49033 (0x10..0x12) and 0xA490A8 (0x23..0x25): axis split.
                Instruction::Split { axis: a, lo, hi, inline, offset } => {
                    let (b1, b2) = (lo as i32, hi as i32);
                    if s.h[a] > b2 {
                        if s.l[a] < b1 {
                            self.run(s, inline, chunk)?;
                        }
                        pc = offset;
                        continue;
                    }
                    if s.l[a] >= b1 {
                        return Ok(());
                    }
                    pc = inline;
                }
                // 0xA48E6A..0xA48FED → common tail 0xA48FF0: diagonal split.
                Instruction::Diagonal { op, lo, hi, inline, offset } => {
                    let (hc, lc, r, t) = diagonal(op, &s, lo as i32, hi as i32);
                    if hc > r {
                        if lc < t {
                            self.run(s, inline, chunk)?;
                        }
                        pc = offset;
                        continue;
                    }
                    if lc < t {
                        pc = inline;
                        continue;
                    }
                    return Ok(());
                }
                // 0xA49071: one-value axis split.
                Instruction::SplitOne { axis: a, value, inline, offset } => {
                    let v = value as i32;
                    if s.h[a] <= v {
                        pc = inline;
                        continue;
                    }
                    pc = offset;
                    if s.l[a] > v {
                        continue;
                    }
                    self.run(s, inline, chunk)?;
                }
                // 0xA4912B: cut on the state's bounds.
                Instruction::Cut { axis: a, lo, hi } => {
                    if s.h[a] < lo as i32 || s.l[a] >= hi as i32 {
                        return Ok(());
                    }
                    pc = next;
                }
                // 0xA49155: BE24 cut on the VM's full-resolution query bounds, not the state.
                Instruction::Cut24 { axis: a, lo, hi } => {
                    if self.qmax[a] < lo as i32 || self.qmin[a] > hi as i32 {
                        return Ok(());
                    }
                    pc = next;
                }
                // 0xA49478..0xA494B5: terminal, key = (mask & chunk << 8) | (prim + v); no re-indexing.
                Instruction::Terminal(v) => {
                    self.keys.push((self.chunk_mask & (chunk << 8)) | s.prim.wrapping_add(v));
                    return Ok(());
                }
                // 0xA4935E / 0xA4936E / 0xA49387: property writes, never read by this VM.
                Instruction::Property { .. } => pc = next,
                Instruction::Invalid(op) => {
                    return Err(format!(
                        "MOPP opcode 0x{op:02x} at pc {pc} is invalid in the pc-v10 query VM (FUN_00A48E10 \
                         reports it at 0xA49404 and re-dispatches it)"
                    ))
                }
            }
        }
    }
}

/// The diagonal-split terms `(Hc, Lc, R, T)` of opcodes `0x13–0x1C` (handlers `0xA48E6A`, `0xA48E8B`,
/// `0xA48EB6`, `0xA48ED6`, `0xA48F00`, `0xA48F20`, `0xA48F44`, `0xA48F6C`, `0xA48F97`, `0xA48FC2`): the
/// offset child is taken iff `Hc > R`, the inline child iff `Lc < T`.
fn diagonal(op: u8, s: &QueryState, b1: i32, b2: i32) -> (i32, i32, i32, i32) {
    let (h, l) = (s.h, s.l);
    let (x, y, z) = (0, 1, 2);
    let two = |b: i32| b.wrapping_mul(2);
    let two_m = |b: i32| b.wrapping_mul(2).wrapping_sub(0xFF);
    let three = |b: i32, c: i32| b.wrapping_sub(c).wrapping_mul(3);
    match op {
        0x13 => (h[z].wrapping_add(h[y]), l[z].wrapping_add(l[y]), two(b2), two(b1)),
        0x14 => (h[y].wrapping_sub(l[z]), l[y].wrapping_sub(h[z]), two_m(b2), two_m(b1)),
        0x15 => (h[z].wrapping_add(h[x]), l[z].wrapping_add(l[x]), two(b2), two(b1)),
        0x16 => (h[x].wrapping_sub(l[z]), l[x].wrapping_sub(h[z]), two_m(b2), two_m(b1)),
        0x17 => (h[y].wrapping_add(h[x]), l[y].wrapping_add(l[x]), two(b2), two(b1)),
        0x18 => (h[x].wrapping_sub(l[y]), l[x].wrapping_sub(h[y]), two_m(b2), two_m(b1)),
        0x19 => (
            h[z].wrapping_add(h[y]).wrapping_add(h[x]),
            l[z].wrapping_add(l[y]).wrapping_add(l[x]),
            three(b2, 0),
            three(b1, 0),
        ),
        0x1A => (
            h[y].wrapping_sub(l[z]).wrapping_add(h[x]),
            l[y].wrapping_sub(h[z]).wrapping_add(l[x]),
            three(b2, 0x55),
            three(b1, 0x55),
        ),
        0x1B => (
            h[z].wrapping_sub(l[y]).wrapping_add(h[x]),
            l[z].wrapping_sub(h[y]).wrapping_add(l[x]),
            three(b2, 0x55),
            three(b1, 0x55),
        ),
        0x1C => (
            h[x].wrapping_sub(l[z]).wrapping_sub(l[y]),
            l[x].wrapping_sub(h[z]).wrapping_sub(h[y]),
            three(b2, 0xAA),
            three(b1, 0xAA),
        ),
        _ => unreachable!("diagonal() is dispatched only for opcodes 0x13..=0x1C, not 0x{op:02x}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The vendored 901-byte retail reference MOPP (`m_data`), in its stale u32-scrambled form. After
    /// [`unreverse_u32`] it must decode with **901/901 bytes consumed, 0 errors, 76 distinct keys in
    /// `[0..=76]` (only key 32 absent)** — the exact fingerprint that proved the opcode table.
    #[test]
    fn old_mopp_reference_decodes_76_contiguous_keys() {
        let scrambled = include_bytes!("../tests/fixtures/mopp_old_scrambled.bin");
        assert_eq!(scrambled.len(), 901);
        let code = unreverse_u32(scrambled);

        let d = decode(&code);
        assert!(d.error.is_none(), "clean walk expected, got {:?}", d.error);
        assert_eq!(d.consumed, code.len(), "100% byte coverage");

        let (ks, range, missing) = d.key_summary();
        assert_eq!(ks.len(), 76, "76 distinct shape keys");
        assert_eq!(range, Some((0, 76)), "contiguous range [0..=76]");
        assert_eq!(missing, vec![32], "only key 32 absent (degenerate/culled tri)");
    }

    /// A scrambled buffer must NOT decode cleanly without un-reversal — guards against the raw-vs-
    /// scrambled confusion the reader-fix history is a monument to.
    #[test]
    fn scrambled_without_unreverse_is_not_a_clean_walk() {
        let scrambled = include_bytes!("../tests/fixtures/mopp_old_scrambled.bin");
        let d = decode(scrambled);
        assert!(
            d.error.is_some() || d.consumed != scrambled.len(),
            "scrambled buffer unexpectedly decoded clean"
        );
    }

    // ── encoder round-trip gate ──

    fn roundtrip_recovers_set(tris: &[[u32; 3]], verts: &[[f32; 3]]) {
        let (code, _info) = encode(tris, verts);
        let d = decode(&code);
        assert!(d.error.is_none(), "encoded MOPP must decode clean: {:?}", d.error);
        assert_eq!(d.consumed, code.len(), "encoded MOPP must be 100% covered");

        let mut got = d.keys.clone();
        got.sort_unstable();
        let want: Vec<u32> = (0..tris.len() as u32).collect();
        assert_eq!(got, want, "decode(encode) must recover every triangle index exactly once");
    }

    #[test]
    fn roundtrip_quad() {
        // Two triangles of a unit quad.
        let verts = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 0.0, 1.0], [0.0, 0.0, 1.0]];
        let tris = vec![[0u32, 1, 2], [0, 2, 3]];
        roundtrip_recovers_set(&tris, &verts);
    }

    #[test]
    fn roundtrip_box() {
        // 8 corners, 12 triangles (a closed box).
        let verts = vec![
            [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [1.0, 1.0, 1.0], [0.0, 1.0, 1.0],
        ];
        let tris = vec![
            [0u32, 1, 2], [0, 2, 3], [4, 6, 5], [4, 7, 6],
            [0, 4, 5], [0, 5, 1], [1, 5, 6], [1, 6, 2],
            [2, 6, 7], [2, 7, 3], [3, 7, 4], [3, 4, 0],
        ];
        roundtrip_recovers_set(&tris, &verts);
    }

    #[test]
    fn roundtrip_random_soup_2k() {
        // ~2k pseudo-random triangles over a shared vertex cloud — forces deep trees and the BE16
        // (0x23) offset form (left subtrees exceed 255 bytes near the root).
        let mut state = 0x1234_5678_9abc_def0u64;
        let mut rng = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let nv = 512usize;
        let verts: Vec<[f32; 3]> = (0..nv)
            .map(|_| {
                [
                    (rng() % 1000) as f32 * 0.1,
                    (rng() % 1000) as f32 * 0.1,
                    (rng() % 1000) as f32 * 0.1,
                ]
            })
            .collect();
        let ntri = 2000usize;
        let tris: Vec<[u32; 3]> = (0..ntri)
            .map(|_| {
                [
                    (rng() as usize % nv) as u32,
                    (rng() as usize % nv) as u32,
                    (rng() as usize % nv) as u32,
                ]
            })
            .collect();

        let (code, _info) = encode(&tris, &verts);
        // Confirm the big-offset form actually got exercised.
        assert!(
            code.windows(1).any(|w| (0x23..=0x25).contains(&w[0])),
            "2k-tri tree should use at least one 16-bit-offset split"
        );
        roundtrip_recovers_set(&tris, &verts);
    }

    #[test]
    fn encode_empty_is_a_single_return() {
        let (code, _info) = encode(&[], &[]);
        assert_eq!(code, vec![0x00]);
        assert!(decode(&code).keys.is_empty());
    }

    /// A subpart's triangles key past 24 bits, and every terminal width reads back.
    #[test]
    fn encode_keyed_emits_each_triangle_its_key() {
        let verts: Vec<[f32; 3]> = (0..7).map(|i| [i as f32, (i % 2) as f32, 0.0]).collect();
        let tris: Vec<[u32; 3]> = (0..5).map(|i| [i, i + 1, i + 2]).collect();
        let keys = [0x1F, 0x20, 0x100, 0x1_0000, 0x0200_0127];
        let (code, _) = encode_keyed(&tris, &verts, &keys);
        let d = decode(&code);
        assert_eq!(d.error, None);
        assert_eq!(d.consumed, code.len());
        let mut got = d.keys;
        got.sort_unstable();
        assert_eq!(got, keys);
    }

    /// A chunk jump keeps the walk's key base, and only the chunked walk knows it: no PC code holds one.
    #[test]
    fn a_chunked_code_is_walked_across_its_jumps() {
        let mut code = vec![0xCDu8; 1024];
        code[..3].copy_from_slice(&[0x09, 0x20, 0x10]);
        code[3..6].copy_from_slice(&[0x80, 0x70, 0x03]);
        code[6..9].copy_from_slice(&[0x0C, 0x00, 0x01]);
        code[9] = 0x31;
        code[512] = 0x32;
        let d = decode_chunked(&code);
        assert_eq!(d.error, None);
        let mut got = d.keys;
        got.sort_unstable();
        assert_eq!(got, [0x21, 0x22]);
        assert!(decode(&code).error.is_some());
    }

    /// The tunings a code is fitted with start at the default and end at the shortest code, on a mesh of
    /// several subparts' keys; every one walks to the mesh's keys.
    #[test]
    fn the_fitting_tunings_start_at_the_default_and_end_at_the_shortest() {
        assert_eq!(Tuning::TO_FIT[0], Tuning::default());
        let n = 24u32;
        let verts: Vec<[f32; 3]> = (0..n * n).map(|i| [(i % n) as f32 * 1.7, ((i * 37) % 11) as f32 * 0.4, (i / n) as f32 * 2.3]).collect();
        let mut tris = Vec::new();
        for z in 0..n - 1 {
            for x in 0..n - 1 {
                let a = z * n + x;
                tris.push([a, a + 1, a + n]);
                tris.push([a + 1, a + n + 1, a + n]);
            }
        }
        let keys: Vec<u32> = (0..tris.len() as u32).map(|t| ((t % 3) << 24) | (t / 3)).collect();
        let mut want = keys.clone();
        want.sort_unstable();
        let mut lengths = Vec::new();
        for tuning in Tuning::TO_FIT {
            let (code, _) = encode_keyed_tuned(&tris, &verts, &keys, tuning);
            let d = decode(&code);
            assert!(d.error.is_none() && d.consumed == code.len(), "{tuning:?}: {:?}", d.error);
            let mut got = d.keys;
            got.sort_unstable();
            assert_eq!(got, want, "{tuning:?}");
            lengths.push(code.len());
        }
        assert_eq!(lengths.iter().min(), lengths.last(), "{lengths:?}");
    }

    /// A code of ours holds nothing retail's codes do not: no `0x52` terminal, no re-anchor straight
    /// after a re-anchor, no frame below [`MIN_SHIFT`], no cut with both bounds on one plane. The mesh
    /// asks for each: keys past 16 bits, a floor flat on the frame's lowest plane, and a cluster a
    /// hundred-thousandth of the frame wide.
    #[test]
    fn a_code_stays_inside_what_retail_codes_hold() {
        let n = 20u32;
        let mut verts: Vec<[f32; 3]> = (0..n * n).map(|i| [(i % n) as f32 * 50.0, 0.0, (i / n) as f32 * 50.0]).collect();
        let mut tris = Vec::new();
        for z in 0..n - 1 {
            for x in 0..n - 1 {
                let a = z * n + x;
                tris.push([a, a + 1, a + n]);
                tris.push([a + 1, a + n + 1, a + n]);
            }
        }
        for i in 0..64u32 {
            let base = verts.len() as u32;
            let at = [400.0 + (i % 8) as f32 * 0.001, 30.0 + (i / 8) as f32 * 0.001, 400.0];
            verts.extend([at, [at[0] + 0.0008, at[1], at[2]], [at[0], at[1] + 0.0008, at[2] + 0.0008]]);
            tris.push([base, base + 1, base + 2]);
        }
        let keys: Vec<u32> = (0..tris.len() as u32).map(|t| ((t % 2) << 20) | t).collect();
        for tuning in Tuning::TO_FIT {
            let (code, _) = encode_keyed_tuned(&tris, &verts, &keys, tuning);
            let (steps, error) = steps(&code);
            assert_eq!(error, None, "{tuning:?}");
            let mut got: Vec<u32> = decode(&code).keys;
            got.sort_unstable();
            let mut want = keys.clone();
            want.sort_unstable();
            assert_eq!(got, want, "{tuning:?}");
            for s in &steps {
                assert_ne!(s.op, 0x52, "{tuning:?}: a 0x52 terminal at {}", s.pc);
                assert!(s.shift >= MIN_SHIFT as i32, "{tuning:?}: shift {} at {}", s.shift, s.pc);
                if (0x01..=0x04).contains(&s.op) {
                    assert!(!matches!(s.after, Some((0x01..=0x04, _))), "{tuning:?}: a re-anchor after a re-anchor at {}", s.pc);
                }
                if (0x26..=0x28).contains(&s.op) {
                    assert!(code[s.pc + 1] < code[s.pc + 2], "{tuning:?}: a cut of no width at {}", s.pc);
                }
            }
            // A re-anchor is 1 to 4 bits, so a tuning that asks for 5 has none.
            let reanchors = steps.iter().any(|s| (0x01..=0x04).contains(&s.op));
            assert_eq!(reanchors, tuning.reanchor_min_bits <= 4, "{tuning:?}: the mesh was to draw re-anchors");
            assert!(steps.iter().any(|s| s.op == 0x53), "{tuning:?}: the mesh was to draw keys past 16 bits");
        }
    }

    /// The query walk follows a chunk jump with its box and key base: the split's inline child, bounded
    /// above at byte `0x80`, is the leaf in the second chunk.
    #[test]
    fn a_query_follows_a_chunk_jump() {
        let mut code = vec![0xCDu8; 1024];
        code[..3].copy_from_slice(&[0x09, 0x20, 0x10]);
        code[3..6].copy_from_slice(&[0x80, 0x70, 0x03]);
        code[6..9].copy_from_slice(&[0x0C, 0x00, 0x01]);
        code[9] = 0x31;
        code[512] = 0x32;
        // One byte of the root frame is one metre: the planes are at x = 128 (inline max) and 112 (offset min).
        let info = MoppInfo { offset: [0.0; 3], ints_per_unit: (1u32 << ROOT_SHIFT) as f32 };
        let at = |x: f32| {
            let mut k = query_aabb(&code, &info, [x, 0.0, 0.0], [x, 0.0, 0.0]).unwrap_or_else(|e| panic!("x = {x}: {e}"));
            k.sort_unstable();
            k
        };
        assert_eq!(at(50.0), [0x22]);
        assert_eq!(at(120.0), [0x21, 0x22]);
        assert_eq!(at(200.0), [0x21]);
    }

    // ── return-all (universal-collision) MOPP gate ──

    /// `encode_return_all(n)` must decode to EXACTLY the key set `[0..n)` — 100% byte coverage, no
    /// error, each key once — for a spread of sizes (small, the u8→BE16 offset crossover, and a large
    /// tree that forces the 0x23 form near the root), and `query_aabb` under any in-frame box (plus
    /// all-space) must return every one of the n keys (the tree prunes nothing).
    #[test]
    fn return_all_decodes_to_full_range_and_query_returns_everything() {
        // Return-all pins split planes to the frame extremes (Lmax=0xFF, Rmin=0x00), which are
        // shift-INVARIANT, so it returns every key under ANY frame/box — including the 24-bit
        // ROOT_SHIFT=16 frame (int [0, 0xFF0000] → world [0, 16711680] per axis at scale 1.0).
        let info = MoppInfo { offset: [0.0; 3], ints_per_unit: 1.0 };
        let inf = f32::INFINITY;
        for &n in &[1u32, 2, 3, 5, 76, 255, 256, 1000, 5000] {
            let code = encode_return_all(n);
            let d = decode(&code);
            assert!(d.error.is_none(), "n={n}: return-all must decode clean: {:?}", d.error);
            assert_eq!(d.consumed, code.len(), "n={n}: 100% byte coverage");
            let mut got = d.keys.clone();
            got.sort_unstable();
            let want: Vec<u32> = (0..n).collect();
            assert_eq!(got, want, "n={n}: decode(return-all) must be exactly [0..n)");

            // query_aabb returns all n for boxes across the frame + all-space.
            for (qmin, qmax) in [
                ([-inf; 3], [inf; 3]),
                ([0.0; 3], [65280.0; 3]),
                ([100.0, 200.0, 300.0], [40000.0, 50000.0, 60000.0]),
                ([1.0; 3], [2.0; 3]),
            ] {
                let mut q = query_aabb(&code, &info, qmin, qmax).expect("query");
                q.sort_unstable();
                q.dedup();
                assert_eq!(q, want, "n={n}: query_aabb([{qmin:?},{qmax:?}]) must return all keys");
            }
        }
    }

    /// The u8-offset form (`0x10`) is used for small trees; a large tree MUST exercise the BE16-offset
    /// form (`0x23`) once an inline subtree exceeds 255 bytes — guards the offset-width crossover.
    #[test]
    fn return_all_uses_be16_offset_form_for_large_trees() {
        let small = encode_return_all(8);
        assert!(small.windows(1).all(|w| w[0] != 0x23), "small tree should not need BE16 offsets");
        let big = encode_return_all(2000);
        assert!(
            big.windows(1).any(|w| w[0] == 0x23),
            "a 2000-leaf return-all tree must use at least one 0x23 (BE16-offset) split"
        );
        // Still a perfect [0..2000) round-trip.
        let mut got = decode(&big).keys;
        got.sort_unstable();
        assert_eq!(got, (0..2000u32).collect::<Vec<_>>());
    }

    #[test]
    fn return_all_zero_is_empty_tree() {
        let code = encode_return_all(0);
        assert_eq!(code, vec![0x00]);
        assert!(decode(&code).keys.is_empty());
    }

    #[test]
    fn moppinfo_frame_covers_the_vertex_aabb() {
        let verts = vec![[-5.0, 2.0, 0.0], [10.0, 2.0, 3.0], [0.0, -1.0, 40.0]];
        let tris = vec![[0u32, 1, 2]];
        let (_code, info) = encode(&tris, &verts);
        assert_eq!(info.offset, [-5.0, -1.0, 0.0], "offset = AABB min");
        // Every vertex must dequantize back inside the 24-bit root frame [offset, offset + scale*0xFF0000]
        // per axis (root byte operand `0xFF` at ROOT_SHIFT=16 → int 0xFF0000).
        let hi = [
            info.offset[0] + ROOT_INT_MAX / info.ints_per_unit,
            info.offset[1] + ROOT_INT_MAX / info.ints_per_unit,
            info.offset[2] + ROOT_INT_MAX / info.ints_per_unit,
        ];
        for v in &verts {
            for k in 0..3 {
                assert!(v[k] >= info.offset[k] - 1e-3 && v[k] <= hi[k] + 1e-3);
            }
        }
    }

    // ── GEOMETRIC QUERY GATES (P3.5): conservative, no-miss, semantics cross-check ──

    /// A tiny xorshift PRNG for reproducible query generation.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn f01(&mut self) -> f32 {
            (self.next() >> 11) as f32 / (1u64 << 53) as f32
        }
    }

    /// The world AABB of one triangle (over its 3 verts), origin-fallback for out-of-range indices.
    fn tri_aabb(t: &[u32; 3], verts: &[[f32; 3]]) -> ([f32; 3], [f32; 3]) {
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for &i in t {
            let v = verts.get(i as usize).copied().unwrap_or([0.0; 3]);
            for k in 0..3 {
                lo[k] = lo[k].min(v[k]);
                hi[k] = hi[k].max(v[k]);
            }
        }
        (lo, hi)
    }

    fn aabb_overlap(alo: &[f32; 3], ahi: &[f32; 3], blo: &[f32; 3], bhi: &[f32; 3]) -> bool {
        (0..3).all(|k| alo[k] <= bhi[k] && ahi[k] >= blo[k])
    }

    /// Run many random query AABBs over `tris`/`verts`; for each, assert `query_aabb(encode(...))` is a
    /// SUPERSET of the brute-force overlap set (zero misses). Returns (mean over-inclusion ratio =
    /// candidates/true-overlaps, mean candidate-fraction = candidates/total-tris).
    fn no_miss_gate(tris: &[[u32; 3]], verts: &[[f32; 3]], seed: u64, nq: usize, label: &str) -> (f64, f64) {
        let (code, info) = encode(tris, verts);
        // Mesh AABB for query placement.
        let (mut mlo, mut mhi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for v in verts {
            for k in 0..3 {
                mlo[k] = mlo[k].min(v[k]);
                mhi[k] = mhi[k].max(v[k]);
            }
        }
        if verts.is_empty() {
            mlo = [0.0; 3];
            mhi = [1.0; 3];
        }
        let ext = [mhi[0] - mlo[0], mhi[1] - mlo[1], mhi[2] - mlo[2]];

        let mut rng = Rng(seed);
        let mut sum_ratio = 0.0f64;
        let mut ratio_n = 0usize;
        let mut sum_frac = 0.0f64;
        for _ in 0..nq {
            // Random center (allowed slightly outside the mesh) + random half-size up to ~30% extent.
            let mut c = [0.0f32; 3];
            let mut h = [0.0f32; 3];
            for k in 0..3 {
                c[k] = mlo[k] + (rng.f01() * 1.2 - 0.1) * ext[k].max(1e-3);
                h[k] = (0.005 + rng.f01() * 0.30) * ext[k].max(1e-3);
            }
            let qmin = [c[0] - h[0], c[1] - h[1], c[2] - h[2]];
            let qmax = [c[0] + h[0], c[1] + h[1], c[2] + h[2]];

            // Brute-force ground truth.
            let mut truth: Vec<u32> = Vec::new();
            for (ti, t) in tris.iter().enumerate() {
                let (tlo, thi) = tri_aabb(t, verts);
                if aabb_overlap(&tlo, &thi, &qmin, &qmax) {
                    truth.push(ti as u32);
                }
            }
            let mut cand = query_aabb(&code, &info, qmin, qmax).expect("query");
            cand.sort_unstable();
            cand.dedup();
            let candset: std::collections::HashSet<u32> = cand.iter().copied().collect();
            for k in &truth {
                assert!(
                    candset.contains(k),
                    "{label}: MISS — triangle {k} overlaps query [{qmin:?},{qmax:?}] but query_aabb \
                     did not return it ({} candidates, {} true overlaps)",
                    cand.len(),
                    truth.len()
                );
            }
            if !truth.is_empty() {
                sum_ratio += cand.len() as f64 / truth.len() as f64;
                ratio_n += 1;
            }
            sum_frac += cand.len() as f64 / tris.len().max(1) as f64;
        }
        let mean_ratio = if ratio_n > 0 { sum_ratio / ratio_n as f64 } else { 0.0 };
        let mean_frac = sum_frac / nq as f64;
        eprintln!(
            "{label}: {} tris, {nq} queries — ZERO misses; mean over-inclusion {mean_ratio:.2}x \
             (candidates/true-overlap), mean candidate-fraction {mean_frac:.3} of all tris",
            tris.len()
        );
        (mean_ratio, mean_frac)
    }

    #[test]
    fn query_no_miss_quad() {
        let verts = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 0.0, 1.0], [0.0, 0.0, 1.0]];
        let tris = vec![[0u32, 1, 2], [0, 2, 3]];
        no_miss_gate(&tris, &verts, 0xA1, 2000, "quad");
    }

    #[test]
    fn query_no_miss_box() {
        let verts = vec![
            [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [1.0, 1.0, 1.0], [0.0, 1.0, 1.0],
        ];
        let tris = vec![
            [0u32, 1, 2], [0, 2, 3], [4, 6, 5], [4, 7, 6],
            [0, 4, 5], [0, 5, 1], [1, 5, 6], [1, 6, 2],
            [2, 6, 7], [2, 7, 3], [3, 7, 4], [3, 4, 0],
        ];
        no_miss_gate(&tris, &verts, 0xB0, 2000, "box");
    }

    /// A tree over 128 KiB puts child offsets past the 16-bit field of the `0x23–0x25` split: the whole
    /// terrain cell `0xA241BC0C` (16,995 collision triangles) already needs it. Both encoders must still
    /// yield every key exactly once, walk every byte, and (spatial) miss nothing.
    #[test]
    fn a_tree_past_64k_offsets_still_walks_every_key() {
        let n = 220u32;
        let verts: Vec<[f32; 3]> = (0..=n)
            .flat_map(|z| (0..=n).map(move |x| [x as f32, ((x * 7 + z * 3) % 11) as f32 * 0.3, z as f32]))
            .collect();
        let w = n + 1;
        let tris: Vec<[u32; 3]> = (0..n)
            .flat_map(|z| {
                (0..n).flat_map(move |x| {
                    let a = z * w + x;
                    [[a, a + w, a + 1], [a + 1, a + w, a + w + 1]]
                })
            })
            .collect();
        let (code, info) = encode(&tris, &verts);
        assert!(code.len() > 0x2_0000, "the tree ({} B) must be large enough to need wide offsets", code.len());
        for (label, buf) in [("spatial", code.clone()), ("return-all", encode_return_all(tris.len() as u32))] {
            let d = decode(&buf);
            assert!(d.error.is_none(), "{label}: {:?}", d.error);
            assert_eq!(d.consumed, buf.len(), "{label}: bytes not reached");
            let mut keys = d.keys;
            keys.sort_unstable();
            assert!(
                keys.iter().copied().eq(0..tris.len() as u32),
                "{label}: {} keys, not 0..{} once each",
                keys.len(),
                tris.len()
            );
        }
        for (k, t) in tris.iter().enumerate().step_by(97) {
            let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
            for &v in t {
                for a in 0..3 {
                    lo[a] = lo[a].min(verts[v as usize][a]);
                    hi[a] = hi[a].max(verts[v as usize][a]);
                }
            }
            assert!(query_aabb(&code, &info, lo, hi).expect("query").contains(&(k as u32)), "query misses triangle {k}");
        }
    }

    #[test]
    fn query_no_miss_random_soup_2k() {
        // Compact vertex cloud so triangles are reasonably sized (real-ish spatial coherence).
        let mut rng = Rng(0x1234_5678_9abc_def0);
        let nv = 400usize;
        let verts: Vec<[f32; 3]> = (0..nv)
            .map(|_| [rng.f01() * 100.0, rng.f01() * 20.0, rng.f01() * 100.0])
            .collect();
        // Each triangle is a small local cluster (pick a base vert + two nearby offsets) so its AABB is
        // small — a soup of giant triangles would legitimately force ~100% inclusion and prove nothing.
        let ntri = 2000usize;
        let tris: Vec<[u32; 3]> = (0..ntri)
            .map(|_| {
                let a = (rng.next() as usize % nv) as u32;
                let b = (rng.next() as usize % nv) as u32;
                let c = (rng.next() as usize % nv) as u32;
                [a, b, c]
            })
            .collect();
        let (ratio, frac) = no_miss_gate(&tris, &verts, 0xC0, 3000, "soup2k");
        // Sanity: a small query must not drag in essentially every triangle.
        assert!(frac < 0.9, "over-inclusion fraction {frac:.3} implies query_aabb barely prunes");
        let _ = ratio;
    }

    // ── pc-v10 query VM, opcode by opcode ──
    //
    // Hand-built code under the frame offset 0, 1 integer unit per world unit, so a world coordinate `x`
    // quantizes to `qmin = x - 1`, `qmax = x + 1` and the root state is `L = qmin >> 16`, `H = (qmax >> 16)
    // + 1`. Every expected key list was derived by hand from <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n1/mopp/mopp_vm.md> §2.2–2.4 and
    // agrees with that spec's emulator `pcvm.py` (quantizer on the same PC=53 model) on every case.

    const UNIT: MoppInfo = MoppInfo { offset: [0.0; 3], ints_per_unit: 1.0 };

    fn q(code: &[u8], qmin: [f32; 3], qmax: [f32; 3]) -> Vec<u32> {
        query_aabb(code, &UNIT, qmin, qmax).unwrap_or_else(|e| panic!("query {code:02x?}: {e}"))
    }

    /// CUT `0x26–0x28` (`0xA4912B`): keep iff `H >= b1` and `L < b2`. `H == b1` keeps, `L == b2` prunes.
    #[test]
    fn cut_keeps_its_lower_operand_cell_and_prunes_its_upper() {
        for a in 0..3 {
            let code = [0x26 + a as u8, 2, 5, 0x30];
            let mut p = [0.0f32; 3];
            p[a] = 100_000.0; // H = (100001 >> 16) + 1 = 2 = b1
            assert_eq!(q(&code, p, p), [0], "0x{:02x}: H == b1 keeps", 0x26 + a);
            p[a] = 50_000.0; // H = 1 < b1
            assert_eq!(q(&code, p, p), Vec::<u32>::new(), "0x{:02x}: H < b1 prunes", 0x26 + a);
            p[a] = 327_681.0; // L = 327680 >> 16 = 5 = b2
            assert_eq!(q(&code, p, p), Vec::<u32>::new(), "0x{:02x}: L == b2 prunes", 0x26 + a);
        }
    }

    /// Diagonal splits `0x13–0x1C` at the state `H = (2, 3, 4)`, `L = (1, 2, 3)`: per opcode, an operand
    /// pair that takes the inline child only, the offset child only, both (inline first), and neither.
    #[test]
    fn diagonal_splits_prune_by_their_plane_sums() {
        let p = [70_000.0f32, 140_000.0, 210_000.0];
        // (op, (b1, b2) inline only, (b1, b2) offset only); Hc/Lc/R/T per the spec table:
        let table: [(u8, (u8, u8), (u8, u8)); 10] = [
            (0x13, (3, 4), (2, 3)),       // Hc = Hz+Hy = 7,  Lc = 5,  R = 2·b2,        T = 2·b1
            (0x14, (127, 128), (126, 127)), // Hc = Hy-Lz = 0,  Lc = -2, R = 2·b2-255,    T = 2·b1-255
            (0x15, (3, 3), (2, 2)),       // Hc = Hz+Hx = 6,  Lc = 4
            (0x16, (127, 127), (126, 126)), // Hc = Hx-Lz = -1, Lc = -3
            (0x17, (2, 3), (1, 2)),       // Hc = Hy+Hx = 5,  Lc = 3
            (0x18, (127, 128), (126, 127)), // Hc = Hx-Ly = 0,  Lc = -2
            (0x19, (3, 3), (2, 2)),       // Hc = 9, Lc = 6,  R = 3·b2,               T = 3·b1
            (0x1A, (85, 86), (84, 85)),   // Hc = Hy-Lz+Hx = 2, Lc = -1, R = 3·(b2-0x55), T = 3·(b1-0x55)
            (0x1B, (86, 87), (85, 86)),   // Hc = Hz-Ly+Hx = 4, Lc = 1
            (0x1C, (169, 169), (167, 168)), // Hc = Hx-Lz-Ly = -3, Lc = -6, R = 3·(b2-0xAA), T = 3·(b1-0xAA)
        ];
        for (op, inl, off) in table {
            assert_eq!(q(&[op, inl.0, inl.1, 1, 0x30, 0x31], p, p), [0], "0x{op:02x}: inline only");
            assert_eq!(q(&[op, off.0, off.1, 1, 0x30, 0x31], p, p), [1], "0x{op:02x}: offset only");
            assert_eq!(q(&[op, inl.0, off.1, 1, 0x30, 0x31], p, p), [0, 1], "0x{op:02x}: both, inline first");
            assert_eq!(q(&[op, off.0, inl.1, 1, 0x30, 0x31], p, p), Vec::<u32>::new(), "0x{op:02x}: neither");
        }
    }

    /// Axis splits: `0x10` (`0xA49033`) inline iff `L < b1`, offset iff `H > b2`; `0x20` (`0xA49071`)
    /// inline iff `H <= v` or `L <= v`, offset iff `H > v`; `0x23` (`0xA490A8`) visits its "lo" child first.
    #[test]
    fn axis_splits_test_the_widened_integer_bounds() {
        assert_eq!(q(&[0x10, 1, 1, 1, 0x30, 0x31], [65_537.0; 3], [65_537.0; 3]), [1]);
        assert_eq!(q(&[0x10, 1, 1, 1, 0x30, 0x31], [65_536.0; 3], [65_536.0; 3]), [0, 1]);
        assert_eq!(q(&[0x20, 1, 1, 0x30, 0x31], [131_082.0; 3], [131_082.0; 3]), [1]);
        assert_eq!(q(&[0x20, 1, 1, 0x30, 0x31], [65_536.0; 3], [65_536.0; 3]), [0, 1]);
        assert_eq!(q(&[0x20, 1, 1, 0x30, 0x31], [0.0; 3], [0.0; 3]), [0]);
        assert_eq!(q(&[0x23, 1, 1, 0, 1, 0, 2, 0x30, 0x31, 0x32], [65_536.0; 3], [65_536.0; 3]), [1, 2]);
    }

    /// REANCHOR `0x01` (`0xA49203`): `off = (b + off) << 1`, the bounds re-read from the global ints at
    /// shift `16 - 1`. With `b.x = 1` the node starts at x = 65536 in cells of 32768.
    #[test]
    fn reanchor_rescales_the_bounds_from_the_global_ints() {
        let code = [0x01, 1, 0, 0, 0x26, 1, 1, 0x30];
        assert_eq!(q(&code, [70_000.0, 0.0, 0.0], [70_000.0, 0.0, 0.0]), [0]); // L = 0, H = 1
        assert_eq!(q(&code, [100_000.0, 0.0, 0.0], [100_000.0, 0.0, 0.0]), Vec::<u32>::new()); // L = 1
        assert_eq!(q(&code, [60_000.0, 0.0, 0.0], [60_000.0, 0.0, 0.0]), Vec::<u32>::new()); // H = 0
    }

    /// CUT24 `0x29–0x2B` (`0xA49155`) compares the VM's full-resolution `qmin`/`qmax`, ±1 widened.
    #[test]
    fn cut24_compares_the_global_query_ints() {
        let info = MoppInfo { offset: [0.0; 3], ints_per_unit: 65_536.0 };
        let code = [0x29, 0x00, 0x03, 0xE8, 0x00, 0x07, 0xD0, 0x30]; // x in [1000, 2000]
        let at = |x: f32| [x / 65_536.0, 1500.0 / 65_536.0, 1500.0 / 65_536.0];
        assert_eq!(query_aabb(&code, &info, at(997.0), at(997.0)), Ok(vec![])); // qmax = 998 < 1000
        assert_eq!(query_aabb(&code, &info, at(999.0), at(999.0)), Ok(vec![0])); // qmax = 1000
    }

    /// `0x0C` (`0xA491E8`) jumps to the 512-byte chunk its BE16 names; `data[0] == 0x0D` turns on the chunk
    /// mask, so terminals OR in `chunk << 8` (`0xA4947B`); `0x0D` (`0xA49356`) is otherwise a 5-byte skip.
    #[test]
    fn chunk_jump_and_chunk_mask() {
        let mut code = vec![0u8; 1024];
        code[0..3].copy_from_slice(&[0x0C, 0x00, 0x01]);
        code[512] = 0x31;
        assert_eq!(q(&code, [0.0; 3], [1.0; 3]), [1]);
        let mut code = vec![0u8; 1536];
        code[0..8].copy_from_slice(&[0x0D, 0, 0, 0, 0, 0x0C, 0x00, 0x02]);
        code[1024..1027].copy_from_slice(&[0x09, 0x05, 0x33]);
        assert_eq!(q(&code, [0.0; 3], [1.0; 3]), [0x208]);
        assert_eq!(q(&[0x0D, 9, 9, 9, 9, 0x32], [0.0; 3], [1.0; 3]), [2]);
    }

    /// Terminal keys `prim + v` after `0x0B` (set), `0x0A` and `0x09` (add); `0x53` carries a BE32.
    #[test]
    fn terminal_key_is_the_primitive_offset_plus_its_operand() {
        let code = [0x0B, 0x01, 0x02, 0x03, 0x04, 0x0A, 0x01, 0x00, 0x09, 0x05, 0x53, 0, 0, 0, 1];
        assert_eq!(q(&code, [0.0; 3], [1.0; 3]), [0x0102_040A]);
    }

    /// `FUN_00A12380` clamps min up to the frame origin before quantizing: z min −100000 becomes 0, so
    /// `L.z = -1` (not −2) and the diagonal `0x1A` sees `Hc = 3`, not 4. A min far below the frame would
    /// otherwise `fistp` to the integer indefinite and wrap `L` to 32767.
    #[test]
    fn query_is_clamped_to_the_code_frame_before_quantizing() {
        assert_eq!(q(&[0x1A, 85, 86, 1, 0x30, 0x31], [0.0, 0.0, -100_000.0], [0.0; 3]), [0]);
        assert_eq!(q(&[0x26, 0, 255, 0x30], [-3e9, 0.0, 0.0], [10.0; 3]), [0]);
    }

    /// `fistp` outside the i32 range stores `0x80000000`; `qmax = 0x80000000 + 1` then gives `H < 0`.
    #[test]
    fn fistp_overflow_is_the_integer_indefinite() {
        assert_eq!(fistp(3e9), i32::MIN);
        assert_eq!(fistp(-3e9), i32::MIN);
        assert_eq!(fistp(f32::NAN), i32::MIN);
        assert_eq!(fistp(2.5), 2);
        assert_eq!(fistp(-2.5), -2);
        assert_eq!(q(&[0x26, 0, 255, 0x30], [0.0; 3], [-3e9, 0.0, 0.0]), Vec::<u32>::new());
    }

    /// Every opcode the exe's dispatch table sends to its INVALID handler is a hard error naming it, as
    /// is running off the end of the code and a NaN query bound.
    #[test]
    fn invalid_opcodes_and_truncated_code_are_errors() {
        let invalid = [0x08u8, 0x0E, 0x0F, 0x1D, 0x1E, 0x1F, 0x2C, 0x2D, 0x2E, 0x2F, 0x54, 0x5F, 0x6C, 0xFF];
        for op in invalid {
            let e = query_aabb(&[op], &UNIT, [0.0; 3], [1.0; 3]).expect_err("invalid opcode");
            assert!(e.contains(&format!("0x{op:02x}")), "{e}");
        }
        assert!(query_aabb(&[0x26, 0], &UNIT, [0.0; 3], [1.0; 3]).is_err());
        assert!(query_aabb(&[0x09, 1], &UNIT, [0.0; 3], [1.0; 3]).is_err());
        assert!(query_aabb(&[], &UNIT, [0.0; 3], [1.0; 3]).is_err());
        assert!(query_aabb(&[0x30], &UNIT, [f32::NAN, 0.0, 0.0], [1.0; 3]).is_err());
    }

    /// Game-gated live validation: built by the `retail` feature, reads the `vz.wad` named by the
    /// repo-root `.mercs2-local.toml`, and fails if it is absent.
    #[cfg(feature = "retail")]
    mod retail {
        use super::*;

        /// The retail `vz.wad`, opened, with its FFCS tables.
        fn open_vz_wad() -> (std::fs::File, crate::ffcs::FfcsArchive) {
            let path = crate::game_paths::local_config_vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
                .unwrap_or_else(|e| panic!("{e}"));
            let mut f = std::fs::File::open(&path).unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
            let size = f.metadata().expect("stat vz.wad").len();
            let arch = crate::ffcs::load_ffcs_archive(&mut f, size).expect("ffcs archive");
            (f, arch)
        }

        /// Extract several REAL `hkpMoppCode` buffers from retail `vz.wad` terrain/building blocks and
        /// decode each: 100 % byte coverage, 0 errors, keys contiguous-ish and in range. Every terrain
        /// cell ships a baked MOPP wrapping its `WpMeshShape16`, so these blocks are dense with them.
        #[test]
        fn real_mopp_buffers_decode_clean_from_vz_wad_if_present() {
            use crate::sges::decompress_block;
            let (mut f, arch) = open_vz_wad();

            let mut total_buffers = 0usize;
            let mut total_keys = 0usize;
            let mut contiguous = 0usize; // buffers whose keys are a single perfect [0..N-1] run
            for &blk in &[767u16, 826, 3185] {
                let dec = decompress_block(&mut f, &arch.indx, blk)
                    .unwrap_or_else(|e| panic!("decompress block {blk}: {e}"));
                let buffers = extract_mopp_buffers(&dec);
                for (i, code) in buffers.iter().enumerate() {
                    let d = decode(code);
                    // The two rock-solid structural proofs, true for EVERY real MOPP: the whole tree is
                    // reachable and every opcode is valid.
                    assert!(
                        d.error.is_none(),
                        "block {blk} mopp[{i}] ({} B) decode error: {:?}",
                        code.len(),
                        d.error
                    );
                    assert_eq!(
                        d.consumed,
                        code.len(),
                        "block {blk} mopp[{i}]: {}/{} bytes covered (tree must be fully walked)",
                        d.consumed,
                        code.len()
                    );
                    assert!(!d.keys.is_empty(), "block {blk} mopp[{i}]: no leaf keys");
                    // A well-formed BV-tree visits each leaf exactly once → all shape keys distinct.
                    let (ks, range, missing) = d.key_summary();
                    assert_eq!(
                        ks.len(),
                        d.keys.len(),
                        "block {blk} mopp[{i}]: {} leaves but only {} distinct keys (duplicate leaf visit)",
                        d.keys.len(),
                        ks.len()
                    );
                    // Single-subpart meshes (buildings) yield a perfect contiguous triangle range
                    // [0..N-1]; multi-subpart terrain cells offset each subpart's keys by a per-subpart
                    // base (Havok `subpartBase + triIndex`), so they are dense per-subpart, not globally.
                    let (lo, _hi) = range.unwrap();
                    assert_eq!(lo, 0, "block {blk} mopp[{i}]: shape keys must be zero-based, start at {lo}");
                    if missing.is_empty() {
                        contiguous += 1;
                    }
                    total_keys += ks.len();
                }
                total_buffers += buffers.len();
            }
            assert!(
                total_buffers > 0,
                "vz.wad present but no hkpMoppCode buffers extracted from blocks 767/826/3185"
            );
            // The strong "contiguous in-range keys" proof: the single-subpart building MOPPs decode to a
            // clean [0..N-1] triangle range. Retail block 767 alone carries dozens.
            assert!(
                contiguous >= 20,
                "expected many single-subpart MOPPs to decode to a contiguous [0..N-1] range, got {contiguous}"
            );
            eprintln!(
                "real MOPP validation: {total_buffers} buffers decoded clean (100% coverage, distinct keys), \
                 {contiguous} perfectly contiguous [0..N-1], {total_keys} total shape keys"
            );
        }

        /// Take a REAL `WpMeshShape16`'s triangles, encode a fresh MOPP over them, and decode it back:
        /// every source triangle index appears exactly once, 100 % byte coverage. Closes the loop the
        /// native encoder exists for. Fails when `vz.wad` is absent.
        #[test]
        fn encode_real_wpmesh16_triangles_roundtrips_from_vz_wad_if_present() {
            use crate::havok::{find_packfiles, MeshShape, Shape};
            use crate::sges::decompress_block;
            let (mut f, arch) = open_vz_wad();
            let dec = decompress_block(&mut f, &arch.indx, 767).expect("decompress block 767");

            // Smallest non-trivial decoded mesh in the block — keeps the tree modest and the test fast.
            let mesh: MeshShape = find_packfiles(&dec)
                .into_iter()
                .flat_map(|(_off, pf)| pf.shapes.into_iter())
                .filter_map(|s| match s {
                    Shape::Mesh(m) if !m.is_empty() => Some(m),
                    _ => None,
                })
                .min_by_key(|m| m.num_triangles())
                .expect("block 767 must carry a decoded WpMeshShape16");

            let (verts, tris) = mesh.soup();

            let (code, info) = encode(&tris, &verts);
            assert!(info.ints_per_unit > 0.0);
            let d = decode(&code);
            assert!(d.error.is_none(), "encoded real-mesh MOPP decode error: {:?}", d.error);
            assert_eq!(d.consumed, code.len(), "encoded real-mesh MOPP must be 100% covered");

            let mut got = d.keys.clone();
            got.sort_unstable();
            let want: Vec<u32> = (0..tris.len() as u32).collect();
            assert_eq!(got, want, "every source triangle index recovered exactly once");
            eprintln!(
                "encode_real_wpmesh16: {} tris → {} B MOPP, decoded back to {} keys",
                tris.len(),
                code.len(),
                d.keys.len()
            );
        }

        /// WAD-gated: encode a MOPP over a REAL `WpMeshShape16` and prove `query_aabb` never misses an
        /// overlapping triangle across many random query AABBs. Fails when `vz.wad` is absent.
        #[test]
        fn query_no_miss_real_wpmesh16_from_vz_wad_if_present() {
            use crate::havok::{find_packfiles, Shape};
            use crate::sges::decompress_block;
            let (mut f, arch) = open_vz_wad();
            let dec = decompress_block(&mut f, &arch.indx, 767).expect("decompress block 767");

            // A handful of the smaller decoded meshes — enough to exercise real geometry, fast.
            let mut meshes: Vec<_> = find_packfiles(&dec)
                .into_iter()
                .flat_map(|(_o, pf)| pf.shapes.into_iter())
                .filter_map(|s| match s {
                    Shape::Mesh(m) if m.num_triangles() >= 4 => Some(m),
                    _ => None,
                })
                .collect();
            meshes.sort_by_key(|m| m.num_triangles());
            assert!(!meshes.is_empty(), "block 767 must carry a decoded WpMeshShape16");

            let mut checked = 0usize;
            for m in meshes.iter().take(5) {
                let (verts, tris) = m.soup();
                no_miss_gate(&tris, &verts, 0xD0 + checked as u64, 1500, "real-wpmesh16");
                checked += 1;
            }
            assert!(checked > 0, "no real meshes exercised");
        }

        /// WAD-gated SEMANTICS CROSS-CHECK (part 1 — FindAll equivalence). Walk each REAL `hkpMoppCode`
        /// from `vz.wad` with [`query_aabb`] under an ALL-SPACE query (`[-∞, +∞]`): nothing can be pruned,
        /// so it must return EXACTLY the same shape-key multiset as the independently-proven [`decode`]
        /// (which is validated against the 76-key retail reference). This proves `query_aabb`'s traversal —
        /// its handling of REANCHOR (`0x01–0x04`), JUMPs, CUTs, and the 26-DOP splits (`0x13–0x1c`) that
        /// the encoder never emits — is byte-correct on real bytecode. Fails when `vz.wad` is absent.
        #[test]
        fn query_aabb_matches_decode_findall_on_real_mopps_if_present() {
            use crate::sges::decompress_block;
            let (mut f, arch) = open_vz_wad();
            let inf = f32::INFINITY;
            let mut checked = 0usize;
            for &blk in &[767u16, 826, 3185] {
                let dec = decompress_block(&mut f, &arch.indx, blk)
                    .unwrap_or_else(|e| panic!("decompress block {blk}: {e}"));
                for (code, info) in extract_mopp_with_info(&dec) {
                    let mut want = decode(&code).keys;
                    want.sort_unstable();
                    let mut got = query_aabb(&code, &info, [-inf; 3], [inf; 3]).expect("query");
                    got.sort_unstable();
                    assert_eq!(
                        got, want,
                        "block {blk}: query_aabb(all-space) must equal decode() FindAll on real bytecode \
                         ({} B, {} keys)",
                        code.len(),
                        want.len()
                    );
                    checked += 1;
                }
            }
            assert!(checked > 0, "vz.wad present but no real MOPP buffers found for FindAll check");
            eprintln!("query_aabb_findall: {checked} real MOPPs — all-space walk == decode() FindAll");
        }

        /// WAD-gated SEMANTICS CROSS-CHECK (part 2 — pruning correctness on real geometry). For each REAL
        /// MOPP, reconstruct every leaf's node box from the real bytecode ([`leaf_boxes`]) and, for the
        /// fully-bounded leaves, query with that whole box: [`query_aabb`] MUST return that leaf's key.
        /// This is the pruning theorem — the leaf's geometry lies inside its box and inside every
        /// ancestor's bound, so a query covering the box can never be pruned — verified against Havok's
        /// OWN cut/split/reanchor stream (not our encoder's). A MISS would mean a node bound that fails
        /// to nest (a non-conservative prune).
        ///
        /// The query is the box, not a point in it: [`leaf_boxes`] carries the axis bounds only, and the
        /// executable also prunes on the diagonal splits (`0x13`–`0x1C`), so a point of the box can lie
        /// outside the leaf's diagonal slab and is rightly dropped (block 767's MOPP 7 drops key 111 at
        /// its box centre in the executable's machine too). Fails when `vz.wad` is absent.
        #[test]
        fn query_aabb_reaches_every_leaf_box_on_real_mopps_if_present() {
            use crate::sges::decompress_block;
            let (mut f, arch) = open_vz_wad();
            let mut mopps = 0usize;
            let mut leaves_tested = 0usize;
            for &blk in &[767u16, 826, 3185] {
                let dec = decompress_block(&mut f, &arch.indx, blk)
                    .unwrap_or_else(|e| panic!("decompress block {blk}: {e}"));
                for (mi, (code, info)) in extract_mopp_with_info(&dec).into_iter().enumerate() {
                    assert!(
                        info.ints_per_unit.is_finite() && info.ints_per_unit != 0.0,
                        "block {blk} mopp[{mi}]: m_info lane 3 {} is not a usable quantization scale",
                        info.ints_per_unit
                    );
                    let boxes = leaf_boxes(&code, &info, ROOT_SHIFT);
                    let mut this_mopp_tested = 0usize;
                    for (key, blo, bhi) in &boxes {
                        // Only fully-bounded, non-degenerate leaf boxes make a decisive query.
                        if !(0..3).all(|k| blo[k].is_finite() && bhi[k].is_finite() && bhi[k] > blo[k]) {
                            continue;
                        }
                        let cand: std::collections::HashSet<u32> =
                            query_aabb(&code, &info, *blo, *bhi).expect("query").into_iter().collect();
                        assert!(
                            cand.contains(key),
                            "block {blk}: leaf key {key} unreachable by a query of its own box \
                             [{blo:?},{bhi:?}] — pruning drops a leaf it must keep",
                        );
                        leaves_tested += 1;
                        this_mopp_tested += 1;
                        if this_mopp_tested >= 64 {
                            break; // cap per-MOPP work; the property is uniform across leaves
                        }
                    }
                    if this_mopp_tested > 0 {
                        mopps += 1;
                    }
                }
            }
            assert!(
                leaves_tested > 0,
                "vz.wad present but no fully-bounded real MOPP leaf boxes found to test reachability"
            );
            eprintln!(
                "query_aabb_leafbox: {leaves_tested} real leaf boxes across {mopps} MOPPs — every leaf \
                 reachable inside its own reconstructed box (pruning is nesting-correct)"
            );
        }
    }
}
