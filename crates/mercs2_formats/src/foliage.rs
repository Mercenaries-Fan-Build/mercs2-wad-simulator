//! **Tree foliage** (`foliage`, UCFX `type_hash` `0x34612F86`, ASET `type_id` 20): the one chunk that
//! places every tree of a level. A species is a world template, a billboard, and a quadtree of positions.
//!
//! # Container layout
//!
//! One leaf row, `tree`, holding `{u32 version, u32 species_count}` and then the species back to back:
//!
//! ```text
//! u32 template            world template key                                        batch +0x6d0
//! u32 atlas_columns, u32 atlas_rows   billboard tiles                               batch +0x6e4/+0x6e8
//! f32 authored_range      entity range; the loader stores 0.75 of it                batch +0x6d4
//! u8  flag                                                                          batch +0x6ec
//! f32 × 3                                                                           batch +0x6f0..
//! u32 × 25                billboard basis; word 24 is its view count                batch +0x650..+0x6b0
//! u32 × 2                                                                           batch +0x6dc/+0x6e0
//! u32 vertex_count, u32 index_count
//! vertex_count × 20 B     {f32 × 3, f32 × 2}       present when both counts are non-zero
//! index_count × u16                                present when both counts are non-zero
//! material                modelled billboard's     present when both counts are non-zero
//! material                billboard's
//! u32 bit_bytes, bytes    the quadtree's bit stream, padded to 4
//! u32 bit_count
//! f32 × 6                 root box
//! u32 × 8                 root node
//! u32 × 63, u32 × 3, u32 × 21    the tree's per-level tables
//! ```
//!
//! The order is the retail loader's: `FUN_004a0c40` reads everything up to the materials, and
//! `FUN_004a01e0` the tree.
//!
//! # The position tree
//!
//! A balanced binary tree packed into the bit stream in depth-first order, read through `FUN_0049fd70`
//! (one split) and `FUN_0049f700` (one leaf). Bits run most-significant first in little-endian `u32`s.
//!
//! A split at depth `d` is one quantized plane: `axis = axes[d]`, `q = read(leaf_words[axis])`, and with
//! `step = extent[axis] / (2^width − 1)` the first child's `max[axis]` is `min[axis] + (q + 1)·step` and
//! the second's `min[axis]` is `min[axis] + q·step`, so the children overlap by one step. The first
//! child follows the split in the stream. The second follows the first's whole subtree, which is why a
//! node carries the counts that size it, split between its children with the odd one going to the first
//! or second as [`Tree::leaves`] shows:
//!
//! ```text
//! root[1]  leaves under the node
//! root[2]  of those, leaves on the shallower of the two leaf levels
//! root[3]  splits on the last split level
//! root[4]  bits of the splits above that level
//! root[5..8]  bits of a deep leaf, of a shallow leaf, of a last-level split
//! ```
//!
//! A node is a leaf when `root[3] + root[4]` have reached 0. A leaf is
//! `{4 bits flags, x, y, z, 4 bits yaw}`, with `x`, `y` and `z` as wide as `levels` says for its depth,
//! quantized to the box the splits above it left: `min + v · extent / (2^width − 1)`. `FUN_004a2ce0`
//! counts the leaves, and retail's `+0x00` holds that count plus 1.
//!
//! Every position and yaw of the 112 tree entities in two retail captures is a leaf of its species
//! (`mercs2_probe foliage-check`), within 0.3 mm.
//!
//! # The two precisions
//!
//! `FUN_0049f700` and `FUN_0049fd70` sum a position in the x87, whose control word belongs to the thread, so
//! the exe holds two positions of a tree that can differ in the last bit of an f32. The billboard strips are
//! built on the worker thread ([`Precision::Single`]); the entity a tree becomes, and its range test, on the
//! main thread ([`Precision::Double`]).
//!
//! # Drawing
//!
//! A tree within [`Species::range`] of a viewer is an entity of [`Species::template`] (`FUN_004a2ef0`).
//! The rest are `PgBillboardTreeVP`: each of the species' [`Species::views`] is a quad turned about +Y to
//! face the camera, and the view angle less the tree's yaw picks two neighbouring atlas tiles to blend.

use crate::terrainmesh::{decode_material, f32_at, leaf, parse_tree, u16_at, u32_at, Material};
use crate::texture::MtrlMaterial;

/// UCFX `type_hash` of the `foliage` chunk.
pub const TYPE_HASH: u32 = 0x3461_2F86;

/// `FUN_004a0c40`'s scale on the authored range.
const RANGE_SCALE: f32 = 0.75;
const BASIS_WORDS: usize = 25;

/// A decoded `foliage` chunk.
#[derive(Debug, Clone, PartialEq)]
pub struct Foliage {
    pub version: u32,
    pub species: Vec<Species>,
}

/// One tree species.
#[derive(Debug, Clone, PartialEq)]
pub struct Species {
    /// World template of the entity a tree in range becomes.
    pub template: u32,
    /// Billboard atlas tiles, across and down.
    pub atlas: [u32; 2],
    /// The range as stored; [`Self::range`] is what the game uses.
    pub authored_range: f32,
    pub flag: u8,
    pub params: [f32; 3],
    pub basis: [u32; BASIS_WORDS],
    pub tail_words: [u32; 2],
    /// The modelled billboard, when the species has one.
    pub modelled: Option<Modelled>,
    pub material: Material,
    pub tree: Tree,
}

/// A species' billboard mesh: 20-byte vertices, indices, and its material.
#[derive(Debug, Clone, PartialEq)]
pub struct Modelled {
    pub vertices: Vec<[f32; 5]>,
    pub indices: Vec<u16>,
    pub material: Material,
}

/// A species' position tree exactly as stored.
#[derive(Debug, Clone, PartialEq)]
pub struct Tree {
    pub bits: Vec<u8>,
    pub bit_count: u32,
    pub root_min: [f32; 3],
    pub root_max: [f32; 3],
    pub root: [u32; 8],
    pub levels: Vec<u32>,
    pub leaf_words: [u32; 3],
    pub axes: Vec<u32>,
}

impl Species {
    /// Distance at which a tree is a full entity rather than a billboard.
    pub fn range(&self) -> f32 {
        self.authored_range * RANGE_SCALE
    }

    /// The billboard's quads. Up to 3: `basis` holds 3 rectangles `{x0, y0, x1, y1}` of offsets, then 3
    /// of texture coordinates `{u1, v0, u0, v1}`, then their count.
    pub fn views(&self) -> Vec<BillboardView> {
        let word = |i: usize| f32::from_bits(self.basis[i]);
        (0..self.basis[BASIS_WORDS - 1] as usize)
            .map(|k| {
                let [x0, y0, x1, y1] = [0, 1, 2, 3].map(|i| word(k * 4 + i));
                let [u1, v0, u0, v1] = [0, 1, 2, 3].map(|i| word(12 + k * 4 + i));
                BillboardView {
                    corners: [[x0, y1], [x0, y0], [x1, y0], [x1, y1]],
                    uvs: [[u0, v1], [u0, v0], [u1, v0], [u1, v1]],
                }
            })
            .collect()
    }

    /// The billboard's material as the renderer's material record.
    pub fn billboard_material(&self) -> MtrlMaterial {
        let m = &self.material;
        let mut preamble = vec![f32::from_bits(m.word_0)];
        preamble.extend_from_slice(&m.params);
        MtrlMaterial { textures: m.textures.clone(), flags: m.flags, preamble, shader_key: m.tail[0], surface_key: 0 }
    }
}

/// One tree of a species.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Leaf {
    pub position: [f32; 3],
    /// The leaf's 4 flag bits as stored: 2 on every retail tree. `FUN_0049f700`'s mask tests them, and
    /// `FUN_0049f900` rewrites them as a tree changes state.
    pub flags: u8,
    /// Yaw as a fraction of a turn, in 15ths: `value / 15`. A tree's entity rotates by this about +Y
    /// (retail: 0.7333 is the quaternion `(0, 0.743, 0, -0.669)`, 264°), and it is the fraction
    /// `PgBillboardTreeVP` subtracts from the view angle.
    pub yaw: f32,
}

/// One billboard quad of a species: a corner's offset (across, up) and its texture coordinate within an
/// atlas tile, as `FUN_004a24a0` builds `vCornerPosOffset` and `vCornerTexCoords`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BillboardView {
    pub corners: [[f32; 2]; 4],
    pub uvs: [[f32; 2]; 4],
}

/// `1 / (2^width − 1)`, the `.rdata` table at `0xB9C538` (entry 0 is 0.0).
fn step_of(width: u32) -> f32 {
    match (1u64 << width) - 1 {
        0 => 0.0,
        span => 1.0 / span as f32,
    }
}

/// `FUN_0049FA60`: the box `{min, max}` against four planes: `1` when all four classes are `+1`, `-1` when any is
/// `-1` (the second term wins when both hold), else `0`. A plane is 8 floats `{nx, ny, nz, d, |nx|, |ny|, |nz|, unused}`; the box's half
/// size is `(max - min) * 0.5` (`[0xBBB99C]`) and its centre is `min` plus that. Per plane `s = ((nz*cz + ny*cy) +
/// cx*nx) + d` and `r = ((|nz|*hz + |ny|*hy) + hx*|nx|)`; the plane's class is `(r < s) - (s + r < 0)`. The result
/// is `(all four classes positive) - (any class negative)`, as the exe's mask of the four words gives it.
pub fn box_frustum_class(bounds: &[f32; 6], planes: &[[f32; 8]; 4]) -> i32 {
    let h = [0, 1, 2].map(|k| (bounds[3 + k] - bounds[k]) * 0.5);
    let c = [0, 1, 2].map(|k| bounds[k] + h[k]);
    let class = planes.map(|p| {
        let s = ((p[2] * c[2] + p[1] * c[1]) + c[0] * p[0]) + p[3];
        let r = (p[6] * h[2] + p[5] * h[1]) + h[0] * p[4];
        (r < s) as i32 - (s + r < 0.0) as i32
    });
    let all = class.iter().fold(-1i32, |a, &k| a & k.wrapping_neg());
    let any = class.iter().fold(0i32, |a, &k| a | k);
    (all < 0) as i32 - (any < 0) as i32
}

/// `FUN_004A2E70`: whether any of the first `count` points (16 bytes each, `x y z` first) lies within the species'
/// squared range of `pos`. Per point, in single precision, `d2 = ((dz*dz) + (dy*dy)) + (dx*dx)` with each delta
/// `point - pos`; the point counts when `radius_sq > d2` (an ordered compare: false when either side is a NaN). A
/// `count` of 0 or less tests nothing.
pub fn any_point_within_radius_sq(pos: [f32; 3], radius_sq: f32, points: &[[f32; 4]], count: i32) -> bool {
    let n = usize::try_from(count).unwrap_or(0).min(points.len());
    points[..n].iter().any(|p| {
        let (dz, dy, dx) = (p[2] - pos[2], p[1] - pos[1], p[0] - pos[0]);
        radius_sq > (dz * dz + dy * dy) + dx * dx
    })
}

/// `FUN_004A4470`: an IEEE half to the bits of an f32 (the exe also stores them at `0x00E90AF8` and returns them in
/// `xmm0`). Zero keeps its sign; a subnormal is normalised (its mantissa shifted up until bit 10 is set, the exponent
/// lowered once per shift); an exponent of 31 is an infinity (mantissa 0) or a NaN with the quiet bits `0x3FC00` set
/// before the shift; anything else is `((sign << 18 | mantissa) << 13) | ((exponent + 0x70) << 23)`.
pub fn half_to_f32_bits(half: u16) -> u32 {
    let h = u32::from(half);
    let (sign, mut exp, mut man) = (h >> 15, (h >> 10) & 0x1f, h & 0x3ff);
    if exp == 0 {
        if man == 0 {
            return sign << 31;
        }
        loop {
            man += man;
            exp = exp.wrapping_sub(1);
            if man & 0x400 != 0 {
                break;
            }
        }
        exp = exp.wrapping_add(1);
        man &= !0x400;
    } else if exp == 0x1f {
        if man == 0 {
            return sign << 31 | 0x7f80_0000;
        }
        return (sign << 18 | man | 0x3fc00) << 13;
    }
    (sign << 18 | man) << 13 | exp.wrapping_add(0x70) << 23
}

/// `FUN_004A4530`: the bits of an f32 to an IEEE half, as the exe leaves it in `ax` (the upper half of `eax` is not part
/// of the result). With `e` the biased exponent less `0x70` and `m` the 23-bit mantissa: `e < -10` gives 0 (the sign is
/// dropped); `e` in `-10..=0` shifts `m | 0x800000` right by `1 - e` (arithmetic) and rounds on bit 12 by adding
/// `0x2000`; an exponent field of 255 gives an infinity (`m == 0`) or a NaN whose low bit is set when the 10 kept
/// mantissa bits are 0; otherwise `m` is rounded the same way (a carry out of bit 23 clears `m` and raises `e`), `e > 30`
/// gives an infinity, and the half is `(m >> 13) | (e << 10) | sign`.
pub fn f32_bits_to_half(x: u32) -> u16 {
    let sign = (x >> 16) & 0x8000;
    let mut e = ((x >> 23) & 0xff) as i32 - 0x70;
    let mut m = x & 0x7f_ffff;
    if e <= 0 {
        if e < -10 {
            return 0;
        }
        m |= 0x80_0000;
        m >>= (1 - e) as u32;
        if m & 0x1000 != 0 {
            m += 0x2000;
        }
        return ((m >> 13) | sign) as u16;
    }
    if e == 0x8f {
        if m == 0 {
            return (sign | 0x7c00) as u16;
        }
        let kept = m >> 13;
        return (kept | u32::from(kept == 0) | sign | 0x7c00) as u16;
    }
    if m & 0x1000 != 0 {
        m += 0x2000;
        if m & 0x80_0000 != 0 {
            m = 0;
            e += 1;
        }
    }
    if e > 0x1e {
        return (sign | 0x7c00) as u16;
    }
    ((m >> 13) | ((e as u32) << 10) | sign) as u16
}

/// `FUN_0049F900`: writes the 4-bit field at `bit` of a tree's bit stream (little-endian `u32` words, the first of the pair the
/// high half of the 64-bit window, as [`Tree::read`] joins them). With `shift = 0x3C - (bit & 31)` the field's mask is `0xF <<
/// shift` and the window is `value << shift`; the two words become `(word & !mask) | window`. `value` is not masked, so
/// bits above the low four land in the window as they do in the exe. A second word past the end of `bits` is read as 0
/// (as [`Tree::read`] reads it) and is an error only when the write would change it.
pub fn write_tree_flags(bits: &mut [u8], bit: u32, value: u32) -> Result<(), String> {
    let i = (bit >> 5) as usize * 4;
    let shift = 0x3c - (bit & 31);
    let (mask, window) = (0xf_u64 << shift, u64::from(value) << shift);
    let hi = bits.get(i..i + 4).ok_or_else(|| format!("bit {bit} is past the {} bytes of the stream", bits.len()))?;
    let hi = u32::from_le_bytes([hi[0], hi[1], hi[2], hi[3]]);
    let lo = bits.get(i + 4..i + 8).map_or(0, |w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
    let new_hi = hi & !((mask >> 32) as u32) | (window >> 32) as u32;
    let new_lo = lo & !(mask as u32) | window as u32;
    if new_lo != lo {
        let len = bits.len();
        bits.get_mut(i + 4..i + 8).ok_or_else(|| format!("bit {bit}: the low word is past the {len} bytes of the stream"))?.copy_from_slice(&new_lo.to_le_bytes());
    }
    bits[i..i + 4].copy_from_slice(&new_hi.to_le_bytes());
    Ok(())
}

/// `FUN_004A42B0`: a flag word with bit 0 clear whose bits under `mask` are exactly `2`, where `mask` is the global word at
/// `0x02460724` (a SecuROM-region data word; `0x1E` in the retail captures).
pub fn flag_word_masks_to_two(flags: u32, mask: u32) -> bool {
    flags & 1 == 0 && flags & mask == 2
}

/// The x87 precision the position sums run in: that of the thread running `FUN_0049f700` and `FUN_0049fd70`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Precision {
    /// Control word `0x007F`, a 24-bit mantissa: the worker thread, which builds the billboard strips
    /// (`0x4A18B0` -> `0x49FF10` -> `0x4A0090`).
    Single,
    /// Control word `0x027F`, a 53-bit mantissa: the main thread, which turns billboards into entities
    /// (`0x4A28F0`).
    Double,
}

impl Precision {
    /// `(max - min) * step`, the `FSUB` and `FMUL` of a leaf's position, left on the x87 stack.
    fn range(self, min: f32, max: f32, step: f32) -> f64 {
        match self {
            Precision::Single => f64::from((max - min) * step),
            Precision::Double => (f64::from(max) - f64::from(min)) * f64::from(step),
        }
    }

    /// `FILD n; FMUL scale; FADD base; FSTP m32`. `n` is loaded exactly, so each of the product and the sum
    /// rounds once, to this precision.
    fn scale_add(self, n: u32, scale: f64, base: f32) -> f32 {
        let product = f64::from(n) * scale;
        match self {
            Precision::Single => product as f32 + base,
            Precision::Double => (product + f64::from(base)) as f32,
        }
    }
}

/// A node on the way down, the 0x30-byte frame the exe walks with: its box (`min` at `+0x00`, `max` at `+0x0C`), its depth
/// (`+0x18`), the counts that size its subtree (`leaves` `+0x1C`, `shallow_leaves` `+0x20`, `last_splits` `+0x24`,
/// `upper_bits` `+0x28`), and where its first bit is (`+0x2C`). The tree object holds the root frame in its first 0x30 bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cursor {
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub depth: u32,
    pub leaves: u32,
    pub shallow_leaves: u32,
    pub last_splits: u32,
    pub upper_bits: u32,
    pub bit: u32,
}

impl Cursor {
    /// A node with no splits under it: `last_splits + upper_bits` is 0 (`0x49FF70`, `0x4A00F0`).
    pub fn is_leaf(&self) -> bool {
        self.last_splits.wrapping_add(self.upper_bits) == 0
    }
}

impl Tree {
    /// `width` bits at `bit`, as `FUN_0049f700` reads a field: most significant first, from two
    /// consecutive little-endian words.
    fn read(&self, bit: u32, width: u32) -> Result<u32, String> {
        if width > 32 || bit.checked_add(width).is_none_or(|end| end > self.bit_count) {
            return Err(format!("{width} bits at {bit} run past the {} of the tree", self.bit_count));
        }
        let word = |i: usize| -> u32 {
            match self.bits.get(i * 4..i * 4 + 4) {
                Some(w) => u32::from_le_bytes([w[0], w[1], w[2], w[3]]),
                None => 0,
            }
        };
        let i = (bit >> 5) as usize;
        let joined = (word(i) as u64) << 32 | word(i + 1) as u64;
        Ok((joined >> (64 - (bit & 31) - width)) as u32 & 1u32.wrapping_shl(width).wrapping_sub(1))
    }

    /// The bits of a subtree with these counts, as `FUN_0049fd70` skips it.
    fn subtree_bits(&self, leaves: u32, shallow_leaves: u32, last_splits: u32, upper_bits: u32) -> u32 {
        let [deep, shallow, split] = [self.root[5], self.root[6], self.root[7]];
        shallow
            .wrapping_mul(shallow_leaves)
            .wrapping_add(split.wrapping_mul(last_splits))
            .wrapping_add(deep.wrapping_mul(leaves.wrapping_sub(shallow_leaves)))
            .wrapping_add(upper_bits)
    }

    /// `FUN_0049FD70`: the two children of a split node. The axis is `axes[depth]` and the split is one `leaf_words[axis]`-bit
    /// plane `q` read at the node's first bit. With `step = (max - min) * step_of(width)` in single precision (`0x49F5B0`'s
    /// SSE), the first child's `max[axis]` is `min + (q + 1) * step` and the second's `min[axis]` is `min + q * step`, each
    /// summed in the x87 (`FILD`, `FMUL`, `FADD`) at `precision` and stored as an f32. The
    /// counts follow `0x49FDB1..0x49FEFB`: leaves go `(n + 1) >> 1` / `n >> 1`, shallow leaves `n >> 1` / `(n + 1) >> 1`, last
    /// splits `(n + 1) >> 1` (zero when `upper_bits` is 0) / `n >> 1`, upper bits `(n - width) >> 1` (zero when 0), all in
    /// 32-bit wrapping arithmetic; the first child starts `width` bits on and the second after the first's whole subtree.
    pub fn split(&self, c: &Cursor, precision: Precision) -> Result<(Cursor, Cursor), String> {
        let axis = *self.axes.get(c.depth as usize).ok_or_else(|| format!("no axis at depth {}", c.depth))? as usize;
        let width = *self.leaf_words.get(axis).ok_or_else(|| format!("axis {axis}"))?;
        let q = self.read(c.bit, width)?;
        let (min, step) = (c.min.get(axis).copied().ok_or_else(|| format!("axis {axis}"))?, (c.max[axis] - c.min[axis]) * step_of(width));
        let (mut first, mut second) = (*c, *c);
        first.max[axis] = precision.scale_add(q.wrapping_add(1), f64::from(step), min);
        second.min[axis] = precision.scale_add(q, f64::from(step), min);
        let (upper_bits, first_splits) = if c.upper_bits != 0 {
            (c.upper_bits.wrapping_sub(width) >> 1, c.last_splits.wrapping_add(1) >> 1)
        } else {
            (0, 0)
        };
        first.leaves = c.leaves.wrapping_add(1) >> 1;
        first.shallow_leaves = c.shallow_leaves >> 1;
        first.last_splits = first_splits;
        second.leaves = c.leaves >> 1;
        second.shallow_leaves = c.shallow_leaves.wrapping_add(1) >> 1;
        second.last_splits = c.last_splits >> 1;
        first.upper_bits = upper_bits;
        second.upper_bits = upper_bits;
        first.depth = c.depth.wrapping_add(1);
        second.depth = first.depth;
        first.bit = c.bit.wrapping_add(width);
        second.bit = first.bit.wrapping_add(self.subtree_bits(first.leaves, first.shallow_leaves, first.last_splits, upper_bits));
        Ok((first, second))
    }

    /// `FUN_0049F700`: the leaf record at the frame's first bit: 4 flag bits, then `x`, `y`, `z` as wide as the depth's three
    /// `levels` entries, then 4 yaw bits. A position is `f32(((max - min) * step_of(width)) * v + min)` evaluated in the x87
    /// (`FSUB`, `FMUL`, `FILD`, `FMUL`, `FADD`, `v` unsigned) at `precision`; the yaw is `value *
    /// step_of(4)` in single precision (`0xB9C548`). The exe returns whether `flags & mask` is non-zero and writes the rest
    /// to a 16-byte record `{x, y, z, yaw}`; here it is the [`Leaf`].
    pub fn leaf_at(&self, c: &Cursor, precision: Precision) -> Result<Leaf, String> {
        let flags = self.read(c.bit, 4)?;
        let mut bit = c.bit.wrapping_add(4);
        let mut position = [0.0; 3];
        for (k, p) in position.iter_mut().enumerate() {
            let width = *self.levels.get(c.depth as usize * 3 + k).ok_or_else(|| format!("no level {}", c.depth))?;
            let v = self.read(bit, width)?;
            *p = precision.scale_add(v, precision.range(c.min[k], c.max[k], step_of(width)), c.min[k]);
            bit = bit.wrapping_add(width);
        }
        let yaw = self.read(bit, 4)? as f32 * step_of(4);
        Ok(Leaf { position, flags: flags as u8, yaw })
    }

    fn walk(&self, c: Cursor, precision: Precision, out: &mut Vec<Leaf>) -> Result<(), String> {
        if c.is_leaf() {
            out.push(self.leaf_at(&c, precision)?);
            return Ok(());
        }
        let (first, second) = self.split(&c, precision)?;
        self.walk(first, precision, out)?;
        self.walk(second, precision, out)
    }

    /// Every tree of the species, in stream order, where its billboard draws ([`Precision::Single`]).
    pub fn leaves(&self) -> Result<Vec<Leaf>, String> {
        self.leaves_with(Precision::Single)
    }

    /// Every tree of the species, in stream order, at the positions `precision` gives.
    pub fn leaves_with(&self, precision: Precision) -> Result<Vec<Leaf>, String> {
        let mut out = Vec::with_capacity(self.root[1] as usize);
        let root = Cursor {
            min: self.root_min,
            max: self.root_max,
            depth: 0,
            leaves: self.root[1],
            shallow_leaves: self.root[2],
            last_splits: self.root[3],
            upper_bits: self.root[4],
            bit: 0,
        };
        self.walk(root, precision, &mut out)?;
        if out.len() != self.root[1] as usize {
            return Err(format!("{} leaves, the root says {}", out.len(), self.root[1]));
        }
        let held = self.subtree_bits(root.leaves, root.shallow_leaves, root.last_splits, root.upper_bits);
        if held != self.bit_count {
            return Err(format!("the root sizes {held} bits, the stream holds {}", self.bit_count));
        }
        Ok(out)
    }
}

/// The flag bits a leaf needs to be drawn: `FUN_0049F700` is called with this mask by `0x49FF10` and `0x4A0090`.
pub const DRAWN_LEAF_FLAG: u32 = 2;

/// `1.0`, `[0xB9B664]`, added to the yaw by the second vertex of a leaf's strip.
const STRIP_STEP_A: f32 = 1.0;
/// `2.0`, `[0xB92874]`, added by the third.
const STRIP_STEP_B: f32 = 2.0;

impl Tree {
    /// One leaf's six strip vertices at `out[at..at + 6]`, `{x, y, z, w}` each, with `w` the leaf's yaw for the first two, then
    /// `a = w + 1`, `b = a + 2`, `c = b - 1` (single precision) for the third, fourth, and the last two (`0x49FFD8..0x4A006E`,
    /// `0x4A012B..0x4A01C1`). Nothing is written when the leaf's flags do not meet [`DRAWN_LEAF_FLAG`] or when `at > limit`;
    /// the return is the next vertex index.
    fn emit_leaf(&self, c: &Cursor, precision: Precision, out: &mut [[f32; 4]], at: usize, limit: usize) -> Result<usize, String> {
        let leaf = self.leaf_at(c, precision)?;
        if u32::from(leaf.flags) & DRAWN_LEAF_FLAG == 0 || at > limit {
            return Ok(at);
        }
        let [x, y, z] = leaf.position;
        let w = leaf.yaw;
        let a = w + STRIP_STEP_A;
        let b = a + STRIP_STEP_B;
        let cc = b - STRIP_STEP_A;
        let len = out.len();
        let quad = out.get_mut(at..at + 6).ok_or_else(|| format!("a leaf at vertex {at} does not fit the {len} vertices"))?;
        for (v, w) in quad.iter_mut().zip([w, w, a, b, cc, cc]) {
            *v = [x, y, z, w];
        }
        Ok(at + 6)
    }

    /// `FUN_004A0090` (`planes` is `None`) and `FUN_0049FF10` (`planes` is `Some`): the strip vertices of every drawn leaf under
    /// `root`, first child before second, starting at vertex `start`; returns the vertex after the last one written. A leaf
    /// is written only while the next vertex is not past `limit`. With planes, a split node's box is classified by
    /// [`box_frustum_class`]: wholly inside (`1`) draws the whole subtree without further tests (`0x4A0090`), straddling
    /// (`0`) is split and walked, wholly outside (`-1`) is skipped; a leaf is read without a box test. `precision` is that of
    /// the running thread: [`Precision::Single`] where the game draws.
    pub fn emit_leaf_strips(
        &self,
        root: &Cursor,
        precision: Precision,
        planes: Option<&[[f32; 8]; 4]>,
        out: &mut [[f32; 4]],
        start: usize,
        limit: usize,
    ) -> Result<usize, String> {
        let mut at = start;
        let mut stack = vec![*root];
        while let Some(c) = stack.pop() {
            if c.is_leaf() {
                at = self.emit_leaf(&c, precision, out, at, limit)?;
                continue;
            }
            if let Some(p) = planes {
                let class = box_frustum_class(&[c.min[0], c.min[1], c.min[2], c.max[0], c.max[1], c.max[2]], p);
                if class > 0 {
                    at = self.emit_leaf_strips(&c, precision, None, out, at, limit)?;
                    continue;
                }
                if class < 0 {
                    continue;
                }
            }
            let (first, second) = self.split(&c, precision)?;
            stack.push(second);
            stack.push(first);
        }
        Ok(at)
    }

    /// `FUN_004A2D80` (`mask` as given) and `FUN_004A2C10` (`mask` is 4): clears the `mask` bits of every leaf's 4 flag bits
    /// under `root`, writing `flags & !mask & 0xF` back through [`write_tree_flags`], first child before second. The split's
    /// boxes are not read, so no precision changes the result.
    pub fn clear_leaf_flags(&mut self, root: &Cursor, mask: u32) -> Result<(), String> {
        let mut stack = vec![*root];
        while let Some(c) = stack.pop() {
            if c.is_leaf() {
                let flags = self.read(c.bit, 4)?;
                write_tree_flags(&mut self.bits, c.bit, flags & !mask & 0xf)?;
                continue;
            }
            let (first, second) = self.split(&c, Precision::Double)?;
            stack.push(second);
            stack.push(first);
        }
        Ok(())
    }
}

/// A read position in a `tree` body.
struct Stream<'a> {
    b: &'a [u8],
    p: usize,
}

impl Stream<'_> {
    fn need(&self, n: usize, what: &str) -> Result<(), String> {
        if self.p + n > self.b.len() {
            return Err(format!("{what} runs past the body at {}", self.p));
        }
        Ok(())
    }

    fn u32(&mut self, what: &str) -> Result<u32, String> {
        self.need(4, what)?;
        self.p += 4;
        Ok(u32_at(self.b, self.p - 4))
    }

    fn f32(&mut self, what: &str) -> Result<f32, String> {
        self.need(4, what)?;
        self.p += 4;
        Ok(f32_at(self.b, self.p - 4))
    }

    fn u32s<const N: usize>(&mut self, what: &str) -> Result<[u32; N], String> {
        let mut out = [0; N];
        for v in &mut out {
            *v = self.u32(what)?;
        }
        Ok(out)
    }

    fn material(&mut self, ctx: &str) -> Result<Material, String> {
        let (material, end) = decode_material(self.b, self.p, ctx)?;
        self.p = end;
        Ok(material)
    }

    fn species(&mut self) -> Result<Species, String> {
        let template = self.u32("template")?;
        let atlas = self.u32s::<2>("atlas")?;
        let authored_range = self.f32("range")?;
        self.need(1, "flag")?;
        let flag = self.b[self.p];
        self.p += 1;
        let params = [self.f32("params")?, self.f32("params")?, self.f32("params")?];
        let basis = self.u32s::<BASIS_WORDS>("basis")?;
        let tail_words = self.u32s::<2>("tail words")?;
        let vertex_count = self.u32("vertex count")? as usize;
        let index_count = self.u32("index count")? as usize;
        let modelled = if vertex_count != 0 && index_count != 0 {
            self.need(vertex_count * 20 + index_count * 2, "billboard mesh")?;
            let vertices = (0..vertex_count)
                .map(|v| std::array::from_fn(|k| f32_at(self.b, self.p + v * 20 + k * 4)))
                .collect();
            self.p += vertex_count * 20;
            let indices = (0..index_count).map(|i| u16_at(self.b, self.p + i * 2)).collect();
            self.p += index_count * 2;
            Some(Modelled { vertices, indices, material: self.material("modelled billboard")? })
        } else {
            None
        };
        let material = self.material("billboard")?;
        let tree = self.tree()?;
        Ok(Species {
            template,
            atlas,
            authored_range,
            flag,
            params,
            basis,
            tail_words,
            modelled,
            material,
            tree,
        })
    }

    fn tree(&mut self) -> Result<Tree, String> {
        let byte_count = self.u32("bit stream length")? as usize;
        self.need(byte_count, "bit stream")?;
        let bits = self.b[self.p..self.p + byte_count].to_vec();
        self.p += byte_count;
        let bit_count = self.u32("bit count")?;
        let root_min = [self.f32("root box")?, self.f32("root box")?, self.f32("root box")?];
        let root_max = [self.f32("root box")?, self.f32("root box")?, self.f32("root box")?];
        let root = self.u32s::<8>("root node")?;
        let levels = self.u32s::<63>("level table")?.to_vec();
        let leaf_words = self.u32s::<3>("leaf table")?;
        let axes = self.u32s::<21>("axis table")?.to_vec();
        Ok(Tree { bits, bit_count, root_min, root_max, root, levels, leaf_words, axes })
    }
}

impl Foliage {
    /// Parse a whole `foliage` container.
    pub fn decode(container: &[u8]) -> Result<Foliage, String> {
        let roots = parse_tree(container)?;
        let [root] = roots.as_slice() else {
            return Err(format!("foliage: {} root rows, expected 1", roots.len()));
        };
        let mut s = Stream { b: leaf(root, "foliage")?, p: 0 };
        let version = s.u32("version")?;
        let count = s.u32("species count")?;
        let species = (0..count)
            .map(|i| s.species().map_err(|e| format!("species {i}: {e}")))
            .collect::<Result<Vec<_>, _>>()?;
        if s.p != s.b.len() {
            return Err(format!("foliage: {} bytes after the last species", s.b.len() - s.p));
        }
        Ok(Foliage { version, species })
    }
}
