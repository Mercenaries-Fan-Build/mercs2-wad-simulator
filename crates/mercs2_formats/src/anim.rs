//! Havok 5.5.0-r1 **animation-clip decoder** — turns a serialized `hkaAnimation`
//! packfile into a sampleable per-bone local pose for the native engine.
//!
//! This is the read side that pairs with [`crate::havok`]: it reuses that
//! module's tested little-endian packfile walker
//! ([`crate::havok::parse_packfile_raw`]) for the section-header / classname / fixup
//! pass, and adds decoders for the *animation* virtual-fixup classes (the
//! collision decoder in `havok.rs` handles the `hkp*Shape` classes). Do not
//! re-implement the walker here.
//!
//! ## Coordinate system / handedness (read this before integrating)
//! Values are returned **verbatim from Havok**, with **no coordinate or
//! handedness conversion applied**:
//! - Havok is **right-handed, +Y up, metres**; rotations are unit quaternions
//!   `(x, y, z, w)`; the reference/local frame is bone-parent-relative.
//! - Mercenaries-2 game space is **left-handed, +Y up** (see
//!   `docs/coordinate_systems.md`, per the modernization charter). The engine
//!   integrator is responsible for the RH→LH conversion (typically negate one
//!   axis of translation and the matching quaternion components, or flip Z).
//! - [`QsTransform`] is Havok's `hkQsTransform`: `translation` and `scale` are
//!   `hkVector4` truncated to xyz (the w lane is ignored), `rotation` is
//!   `hkQuaternion` xyzw. Compose as `parent * (T * R * S)` in Havok convention.
//!
//! ## Supported animation types
//! - `hkaInterleavedUncompressedAnimation` — `m_transforms` is a flat
//!   `hkQsTransform[numFrames * numTracks]` laid out frame-major
//!   (`frame f, track t → transforms[f * numTracks + t]`), sampled as the exe's
//!   `0x9F1830` does (a blend of two frames and a normalise, [`blend_interleaved`]).
//! - `hkaWaveletSkeletalAnimation` — decoded by a transcription of the retail
//!   `LtSampleWave` call tree ([`decode_wavelet`]).
//! - `hkaDeltaCompressedSkeletalAnimation` — decoded by a transcription of the
//!   retail `LtSampleDelta` call tree ([`decode_delta`]).
//! - `hkaSplineCompressedAnimation` — header only; no retail clip uses it. For
//!   such a clip [`AnimClip::sample_local`] returns the neutral pose and
//!   [`AnimClip::decoded`] is `false`.
//!
//! [`AnimClip::sample_local`] equals the exe's `sampleTracks` bit for bit on the
//! wavelet, interleaved and delta animations of the mid-mission capture
//! (`tests/anim_sample_retail.rs`).
//!
//! Layout facts are cross-checked against the golden fixture
//! `tests/fixtures/anim_ks750_le.bin` and against the BE→LE converter's class
//! registry in `crates/ucfx_byteswap/src/havok.rs` (the swap-width oracle).

use crate::havok::{parse_packfile_raw, RawPackfile, HAVOK_MAGIC};

#[inline]
fn u32_le(b: &[u8], o: usize) -> u32 {
    if o + 4 <= b.len() {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    } else {
        0
    }
}

#[inline]
fn i32_le(b: &[u8], o: usize) -> i32 {
    u32_le(b, o) as i32
}

#[inline]
fn f32_le(b: &[u8], o: usize) -> f32 {
    if o + 4 <= b.len() {
        f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    } else {
        0.0
    }
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Havok `hkQsTransform` — a rigid+scale local transform (48 bytes on disk:
/// three `hkVector4`s). `rotation` is a unit quaternion `(x, y, z, w)`. Values
/// are raw Havok (right-handed); see the module header for handedness.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QsTransform {
    pub translation: [f32; 3],
    /// Unit quaternion, `(x, y, z, w)` order.
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

impl QsTransform {
    /// The neutral transform: no translation, identity rotation, unit scale.
    pub const IDENTITY: QsTransform = QsTransform {
        translation: [0.0, 0.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0, 1.0, 1.0],
    };

    /// Read a `hkQsTransform` (48 bytes) at absolute offset `o`.
    fn read(b: &[u8], o: usize) -> QsTransform {
        QsTransform {
            translation: [f32_le(b, o), f32_le(b, o + 4), f32_le(b, o + 8)],
            rotation: [
                f32_le(b, o + 16),
                f32_le(b, o + 20),
                f32_le(b, o + 24),
                f32_le(b, o + 28),
            ],
            scale: [f32_le(b, o + 32), f32_le(b, o + 36), f32_le(b, o + 40)],
        }
    }
}

/// Which serialized Havok animation class the clip came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimType {
    /// `hkaInterleavedUncompressedAnimation` — decoded exactly.
    Interleaved,
    /// `hkaWaveletSkeletalAnimation` — decoded ([`decode_wavelet`]).
    Wavelet,
    /// `hkaDeltaCompressedSkeletalAnimation` — decoded ([`decode_delta`]).
    Delta,
    /// `hkaSplineCompressedAnimation` — header decoded, frames not.
    Spline,
}

/// A decoded animation clip: enough to sample a local per-track pose over time.
#[derive(Debug, Clone)]
pub struct AnimClip {
    /// Source animation class.
    pub anim_type: AnimType,
    /// Clip length in seconds (`hkaAnimation::m_duration`).
    pub duration: f32,
    /// Number of transform tracks (`m_numberOfTransformTracks`).
    pub num_tracks: usize,
    /// Number of key frames / poses. For interleaved this is
    /// `m_transforms.len() / num_tracks`; for compressed it is
    /// `m_numberOfPoses`.
    pub num_frames: usize,
    /// `hkaAnimationBinding::m_transformTrackToBoneIndices`: animation track
    /// index → skeleton bone index. Empty if there is no binding (identity map).
    pub track_to_bone: Vec<i16>,
    /// `true` when the clip's samples are decoded (interleaved, wavelet, delta).
    /// `false` for a spline clip — [`Self::sample_local`] then returns the
    /// neutral pose. Check this before trusting sampled motion.
    pub decoded: bool,
    /// Interleaved clips: the key transforms, frame-major `[frame][track]`
    /// (`num_frames * num_tracks`). Empty for the other classes.
    frames: Vec<QsTransform>,
    /// Wavelet and delta clips: the per-DOF values the exe's sampler blends
    /// before StRecomposeW. `None` for the other classes.
    dofs: Option<DofClip>,
}

// The sampling arithmetic below reproduces the exe's x87 code at the game threads' precision
// control (FCW 0x027F, 53-bit significand: every thread but the display driver's in the
// mid-mission capture): an x87 product or sum there rounds as an f64 operation does, and a
// `fstp dword` is the cast to f32.

/// The x87 `fistp` with the rounding control set to truncate (`fnstcw`, `or 0xC00`, `fldcw`):
/// the value rounded toward zero as a 64-bit integer; a NaN or a value out of range stores the
/// integer indefinite `0x8000_0000_0000_0000`.
fn fistp_truncate(x: f64) -> i64 {
    if x.is_nan() || !(-9.223_372_036_854_775_808e18..9.223_372_036_854_775_808e18).contains(&x) {
        i64::MIN
    } else {
        x.trunc() as i64
    }
}

/// FUN_009f0ee0, the frame and the fraction of `time`: `g = f32((time / duration) * (numPoses - 1))`,
/// frame = `g` truncated (the low dword of the `fistp qword`). A frame above `numPoses - 2`
/// (unsigned: a negative frame too) becomes `numPoses - 2` with fraction 1.0; otherwise the
/// fraction is `f32(g - frame)`. Time is not clamped: a time in (-1, 0) frames extrapolates
/// from frame 0.
fn frame_and_frac(time: f32, duration: f32, num_poses: u32) -> (u32, f32) {
    let last = num_poses.wrapping_sub(1);
    let g = ((f64::from(time) / f64::from(duration)) * f64::from(last)) as f32;
    let frame = fistp_truncate(f64::from(g)) as u32;
    let max = last.wrapping_sub(1);
    if frame > max {
        (max, 1.0)
    } else {
        (frame, (f64::from(g) - f64::from(frame)) as f32)
    }
}

/// FUN_00423eb0, the quaternion normalise the interleaved blend ends with (SSE, single
/// precision): `s = ((x² + y²) + z²) + w²`; `s == 0` scales by zero, otherwise by
/// `f32(1 / sqrt(s))` (x87 `fsqrt` at FUN_00401740, then `fdivr`).
fn normalize_sse(q: [f32; 4]) -> [f32; 4] {
    let s = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    let inv = if s == 0.0 { 0.0 } else { (1.0 / f64::from(s).sqrt()) as f32 };
    q.map(|c| c * inv)
}

/// FUN_009f1570, one track of the interleaved blend of frames `a` and `b` at `frac`, with
/// `w = f32(1 - frac)`: translation and scale `f32(a·w + b·frac)`; the rotation dot product
/// `f32(((ax·bx + ay·by) + az·bz) + aw·bw)` negates `frac` when below zero, each rotation lane is
/// `f32(a·w + f32(b·frac))`, then [`normalize_sse`].
fn blend_interleaved(a: &QsTransform, b: &QsTransform, frac: f32) -> QsTransform {
    let w = f64::from((1.0 - f64::from(frac)) as f32);
    let f = f64::from(frac);
    let lin = |x: f32, y: f32| (f64::from(x) * w + f64::from(y) * f) as f32;
    let (ra, rb) = (a.rotation.map(f64::from), b.rotation.map(f64::from));
    let dot = (((ra[0] * rb[0] + ra[1] * rb[1]) + ra[2] * rb[2]) + ra[3] * rb[3]) as f32;
    let fw = f64::from(if dot < 0.0 { -frac } else { frac });
    let rot = [0, 1, 2, 3].map(|k| (ra[k] * w + f64::from((rb[k] * fw) as f32)) as f32);
    QsTransform {
        translation: [0, 1, 2].map(|k| lin(a.translation[k], b.translation[k])),
        rotation: normalize_sse(rot),
        scale: [0, 1, 2].map(|k| lin(a.scale[k], b.scale[k])),
    }
}

impl AnimClip {
    /// Frame `f`, track `t` (both in range) of an interleaved clip → its stored transform.
    #[inline]
    fn frame(&self, f: usize, t: usize) -> QsTransform {
        self.frames[f * self.num_tracks + t]
    }

    /// The neutral per-track pose (identity) — the honest result for a clip
    /// whose frames could not be decoded.
    fn neutral_pose(&self) -> Vec<QsTransform> {
        vec![QsTransform::IDENTITY; self.num_tracks]
    }

    /// Local per-track pose at `time` seconds, as the exe's `sampleTracks`
    /// (animation vtable `+0xC`) computes it, bit for bit. Returns exactly
    /// [`Self::num_tracks`] transforms.
    ///
    /// * Wavelet (`0x9F5E40`) and delta (`0x9F2EE0`): [`frame_and_frac`], every
    ///   dynamic DOF blended between the two frames, then StRecomposeW once
    ///   ([`DofClip::sample`]).
    /// * Interleaved (`0x9F1830`): at or past the duration the last frame;
    ///   otherwise [`frame_and_frac`] and [`blend_interleaved`] of the two frames.
    ///
    /// For a spline clip this returns the neutral pose — see [`Self::decoded`].
    pub fn sample_local(&self, time: f32) -> Vec<QsTransform> {
        if !self.decoded || self.num_frames == 0 || self.num_tracks == 0 {
            return self.neutral_pose();
        }
        if let Some(d) = &self.dofs {
            return d.sample(time, self.duration, self.num_frames as u32, self.num_tracks);
        }
        // 0x9F186A: `fcomp` of the duration with the time; at or past the duration (ordered) the
        // last frame's transforms are copied.
        let last = self.num_frames - 1;
        if self.duration <= time {
            return (0..self.num_tracks).map(|t| self.frame(last, t)).collect();
        }
        let (f, frac) = frame_and_frac(time, self.duration, self.num_frames as u32);
        let f = f as usize;
        (0..self.num_tracks).map(|t| blend_interleaved(&self.frame(f, t), &self.frame(f + 1, t), frac)).collect()
    }
}

// ── serialized layouts (HK 5.5.0-r1, 32-bit LE) ──────────────────────────────
//
// hkReferencedObject header occupies +0..+7 (vtable ptr @0, memSizeAndFlags u16
// @4, referenceCount u16 @6). hkaAnimation base (verified against the SDK header
// and the BE→LE converter's `HKA_INTERLEAVED_SWAP`, where the first derived
// array — m_transforms — sits at +36):
//   +8  m_type (hkEnum<AnimationType, int>)
//   +12 m_duration (hkReal)
//   +16 m_numberOfTransformTracks (int)
//   +20 m_numberOfFloatTracks (int)
//   +24 m_extractedMotion (ptr)
//   +28 m_annotationTracks (ptr)  +32 m_numAnnotationTracks (int)   -> base ends +36
const OFF_TYPE: usize = 8;
const OFF_DURATION: usize = 12;
const OFF_NUM_TRANSFORM_TRACKS: usize = 16;
// hkaInterleavedUncompressedAnimation derived members:
//   +36 m_transforms.ptr  +40 m_transforms.size  +44 m_transforms.capAndFlags
const OFF_INTERLEAVED_TRANSFORMS_PTR: usize = 36;
const OFF_INTERLEAVED_TRANSFORMS_SIZE: usize = 40;
const QS_TRANSFORM_SIZE: usize = 48;
// hkaWaveletSkeletalAnimation derived members (see module report):
//   +36 m_numberOfPoses (int)
const OFF_WAVELET_NUM_POSES: usize = 36;

/// Read `hkaAnimationBinding::m_transformTrackToBoneIndices` if a binding object
/// is present. In this serialization the binding's first hkArray (an int16
/// array) is at object offset +4 (ptr) / +8 (size); the pointer is relocated by
/// a local fixup.
fn read_binding_track_to_bone(pk: &[u8], raw: &RawPackfile, src: usize) -> Vec<i16> {
    // m_transformTrackToBoneIndices: ptr @ +4, size @ +8 (hkArray, int16 elems).
    let size = i32_le(pk, raw.obj_abs(src) + 8).max(0) as usize;
    if size == 0 || size > 0x0010_0000 {
        return Vec::new();
    }
    let base = match raw.resolve_ptr(src, 4) {
        Some(b) => b,
        None => return Vec::new(),
    };
    (0..size)
        .map(|i| {
            let o = base + i * 2;
            if o + 2 <= pk.len() {
                i16::from_le_bytes([pk[o], pk[o + 1]])
            } else {
                0
            }
        })
        .collect()
}

// ── wavelet decompression — faithful port of the retail engine decoder ───────
//
// This replaces the old `hk_anim/wavelet.py` port (which was WRONG). It is a
// transcription of the retail `Mercenaries2.exe` `LtSampleWave` call-tree,
// symbolized by Ghidra from Havok debug strings in
// `output/_ghidra/all_functions_decomp.txt`:
//   FUN_009f5e40  LtSampleWave            (entry: decompress → interp → recompose)
//   FUN_009fa810  static-mask → DOF counts
//   FUN_009f0ee0  frame-pos → (int frame, interp fraction)
//   FUN_009f5b90  TtdecompressBlockCacheW (one block)
//   FUN_009f54f0  per-DOF dequantize      (drives the three sub-decoders)
//     FUN_009ff120  bitmap sparse-run entropy unpack
//     FUN_009fdd50  quantized-int → float dequant
//     FUN_009fe5b0  inverse-wavelet 8×8 basis (+ lifting passes for bs>8)
//     FUN_009fd810  per-DOF bit-budget
//   FUN_009fb870  StRecomposeW            (assemble hkQsTransform[] output)
//
// The 8×8 inverse-wavelet basis matrix and the scalar constants below were read
// LIVE from the running retail exe (x32dbg) at the .rdata addresses the decomp
// references (base 0x400000, decomp layout 1:1) — they are not present in the
// decomp text. Numeric gate: the live LtSampleWave capture in
// `tests/fixtures/wavelet_live_oracle.md`.
//
// HK550 32-bit ON-DISK layout offsets (from the serialized wavelet struct
// start). These are the on-disk `hkaWaveletSkeletalAnimation` fields; the
// runtime object (see the oracle capture) computes its +0x34..+0x54 section
// offsets from these on-disk indices at deserialize time, but because the
// coefficient/mask data blob is contiguous right after the header and all
// section addressing is index-relative to that blob, we decode directly from
// the on-disk indices below (verified: DOF sum, mask blob, and section layout
// all reconcile with the runtime capture for clip 0x24F8C8E6).
const W_OFF_ANIM_TYPE: usize = 8;
const W_OFF_DURATION: usize = 12;
const W_OFF_NUM_TT: usize = 16;
const W_OFF_NUM_FT: usize = 20;
const W_OFF_NUM_POSES: usize = 36;
const W_OFF_BLOCK_SIZE: usize = 40;
const W_OFF_QFMT: usize = 44; // 20-byte QuantizationFormat
const W_OFF_STATIC_MASK_IDX: usize = 64;
const W_OFF_STATIC_DOFS_IDX: usize = 68;
const W_OFF_BLOCK_INDEX_IDX: usize = 72;
const W_OFF_BLOCK_INDEX_SIZE: usize = 76;
const W_OFF_QUANT_DATA_IDX: usize = 80;
// (+84 quantDataSize, +92 numDataBuffer — present on disk but not needed here.)
const WAVELET_STRUCT_SIZE: usize = 96;

// QuantizationFormat sub-fields (bytes/dwords from W_OFF_QFMT). From the decomp
// reads in FUN_009f5b90/FUN_009f54f0 and confirmed against the on-disk clip.
//   +0 maxBitWidth (u8)   +1 preservedCount (u8)   +4 numD (u32, dynamic DOFs)
//   +8 offsetIdx (u32)    +12 scaleIdx (u32)        +16 bitWidthIdx (u32)
const QFMT_PRESERVED: usize = 1;
const QFMT_NUM_D: usize = 4;
const QFMT_OFFSET_IDX: usize = 8;
const QFMT_SCALE_IDX: usize = 12;
const QFMT_BW_IDX: usize = 16;

// The 8-point inverse-wavelet basis (FUN_009fe5b0). `out = M · coeffs` for a
// blockSize-8 block (the `if (8 < param_2)` lifting loop does not run for bs=8).
// Read live from the running exe: FUN_009fe5b0's `_DAT_00e76f..`/`_DAT_00e77..`
// runtime constants are copied from `DAT_00b6b8f0..0xb6b9ec`; symbolically
// executing the function on the 8 basis vectors yields this matrix.
const INV_WAVELET_8: [[f32; 8]; 8] = [
    [1.0, -0.5, -0.5, 0.0, -0.5, 0.0, 0.0, 0.0],
    [1.0, -0.25, 0.0625, -0.0625, 0.625, -0.125, 0.0, 0.0],
    [1.0, 0.0, 0.625, -0.125, -0.25, -0.25, 0.0, 0.0],
    [1.0, 0.25, 0.1875, -0.1875, -0.125, 0.75, -0.125, 0.0],
    [1.0, 0.5, -0.25, -0.25, 0.0, -0.25, -0.25, 0.0],
    [1.0, 0.5, -0.25, 0.25, 0.0, -0.125, 0.75, -0.125],
    [1.0, 0.5, -0.25, 0.75, 0.0, 0.0, -0.25, -0.25],
    [1.0, 0.5, -0.25, 0.75, 0.0, 0.0, -0.25, 0.75],
];

/// FUN_009fd810 (decomp line ~919799): per-DOF byte budget for one block's
/// packed quant stream. `((blockSize - preserved)*bw + 7) >> 3 + preserved*4`
/// (arithmetic-shift rounding on negative preserved-adjusted values).
#[inline]
fn wv_bit_budget(block_size: usize, bw: u32, preserved: usize) -> usize {
    let v = (block_size as i32 - preserved as i32) * bw as i32 + 7;
    let add = if v < 0 { (v >> 31) & 7 } else { 0 };
    (((v + add) >> 3) as usize) + preserved * 4
}

/// FUN_009ff120 (decomp line ~920668): bitmap sparse-run entropy unpack for one
/// DOF's block. A leading bitmap selects, per coefficient, either a value read
/// from the packed 16-bit-word stream (`bit==0`) or the run-fill value `fill`
/// (`bit!=0`). Returns the unpacked byte stream consumed by [`wv_dequant`].
///
/// This is the general (`bw != 8 && bw != 16`) path; retail Mercs2 wavelet
/// clips use `bw = maxBitWidth` (11 for the gated clip) so the general path is
/// the one that runs. The specialized bw==8/bw==16 paths in the decomp are a
/// byte/word fast copy of the same logic and are not needed here.
fn wv_entropy_unpack(
    blob: &[u8],
    base: usize,
    bw: u32,
    fill: u32,
    preserved: usize,
    budget: usize,
) -> (Vec<u8>, Vec<bool>) {
    let n = ((budget as i32 + preserved as i32 * -4) * 8) / bw as i32;
    let n = n.max(0) as usize;
    let mut out: Vec<u8> = Vec::new();
    let mut is_fill: Vec<bool> = Vec::with_capacity(preserved + n);
    // preserved leading coefficients: copied verbatim (as raw f32 bytes).
    for i in 0..preserved {
        let o = base + i * 4;
        if o + 4 <= blob.len() {
            out.extend_from_slice(&blob[o..o + 4]);
        } else {
            out.extend_from_slice(&[0, 0, 0, 0]);
        }
        is_fill.push(false);
    }
    let rd16 = |p: usize| -> u32 {
        if p + 2 <= blob.len() {
            (blob[p] as u32) | ((blob[p + 1] as u32) << 8)
        } else {
            0
        }
    };
    let mut li = base + preserved * 4; // bitmap byte pointer
    let bm_bytes = (n + 7) >> 3;
    let mut reg = rd16(li + bm_bytes);
    let mut word_ptr = li + bm_bytes + 2;
    let mut avail: u32 = 0x10;
    let mut b_mask: u32 = 1;
    let out_mask: u32 = if bw >= 16 { 0xffff } else { (1u32 << bw) - 1 };
    let mut acc: u32 = 0; // output bit accumulator (param3 in decomp)
    let mut acc_bits: u32 = 0; // bVar5
    let mut obuf: Vec<u8> = Vec::new();
    for _ in 0..n {
        let bit = (li < blob.len()) && (blob[li] as u32 & b_mask) != 0;
        if !bit {
            // present: read `bw` bits from the 16-bit-word stream.
            if avail < bw {
                reg |= rd16(word_ptr) << (avail & 0x1f);
                word_ptr += 2;
                avail += 0x10;
            }
            let val = (reg & 0xffff) & out_mask;
            let next = acc_bits + bw;
            acc |= val << (acc_bits & 0x1f);
            let mut nb = next;
            if nb > 0xf {
                obuf.push((acc & 0xff) as u8);
                obuf.push(((acc >> 8) & 0xff) as u8);
                acc >>= 0x10;
                nb -= 0x10;
            }
            reg >>= bw & 0x1f;
            avail -= bw;
            acc_bits = nb;
            is_fill.push(false);
        } else {
            // run-fill (FUN_009ff120 line ~920802: `param_2[1]` written *unmasked*).
            let next = acc_bits + bw;
            acc |= fill << (acc_bits & 0x1f);
            let mut nb = next;
            if nb > 0xf {
                obuf.push((acc & 0xff) as u8);
                obuf.push(((acc >> 8) & 0xff) as u8);
                acc >>= 0x10;
                nb -= 0x10;
            }
            acc_bits = nb;
            is_fill.push(true);
        }
        b_mask <<= 1;
        if b_mask == 0x100 {
            li += 1;
            b_mask = 1;
        }
    }
    if acc_bits != 0 {
        obuf.push((acc & 0xff) as u8);
        if acc_bits > 7 {
            obuf.push(((acc >> 8) & 0xff) as u8);
        }
    }
    out.extend_from_slice(&obuf);
    (out, is_fill)
}

/// The per-DOF byte-advance of one entropy block = FUN_009ff120's return value
/// `(preserved*0x20 + 7 + bw*present + n) >> 3`, where `present` is the number
/// of *present* (bitmap bit == 0, read-from-stream) codes — NOT all `n`. Only
/// present codes consume stream bits; run-fill codes do not advance the input.
/// (Verified against the live 2.5673 s capture: using `n` here drifts the
/// per-DOF quant pointer.)
#[inline]
fn wv_entropy_advance(block_size: usize, bw: u32, preserved: usize, present: usize) -> usize {
    let n = wv_entropy_n(block_size, bw, preserved);
    (preserved * 0x20 + 7 + (bw as usize) * present + n) >> 3
}

/// Number of non-preserved codes in one block's entropy stream (FUN_009ff120
/// `uVar8 = ((budget - preserved*4) * 8) / bw`).
#[inline]
fn wv_entropy_n(block_size: usize, bw: u32, preserved: usize) -> usize {
    let budget = wv_bit_budget(block_size, bw, preserved);
    (((budget as i32 - preserved as i32 * 4) * 8) / bw as i32).max(0) as usize
}

/// FUN_009fdd50 (decomp line ~919935): quantized-int → float dequant of one
/// DOF's block. `value = ((float)code + 0.5) * (2^-bw * mult) + off`, where
/// `2^-bw` is the `DAT_00b6b808` power-of-two scale table and the 0.5 is the
/// DOUBLE at `0xBEA940` (`0x3FE0000000000000`), loaded by `fld qword [0xBEA940]`
/// at `0x9FDF14`, `0x9FDF97` and `0x9FE0C7` (the bw 8, bw 16 and general paths).
/// `mult` is the clip's per-DOF scale array (obj+0x38), `off` the offset array
/// (obj+0x34). Returns `block_size` wavelet coefficients (still in wavelet
/// space; caller applies the inverse transform).
fn wv_dequant(
    stream: &[u8],
    bw: u32,
    preserved: usize,
    mult: f32,
    off: f32,
    block_size: usize,
) -> Vec<f32> {
    let mut out = vec![0.0f32; block_size];
    for i in 0..preserved {
        out[i] = f32_le(stream, i * 4);
    }
    let scale = mult * 2f32.powi(-(bw as i32)); // DAT_00b6b808[bw] * mult
    let n = block_size - preserved;
    let mut acc: u64 = 0;
    let mut nbits: u32 = 0;
    let mut bp = preserved * 4;
    let mask: u64 = (1u64 << bw) - 1;
    for k in 0..n {
        while nbits < bw && bp < stream.len() {
            acc |= (stream[bp] as u64) << nbits;
            bp += 1;
            nbits += 8;
        }
        let v = (acc & mask) as u32;
        acc >>= bw;
        nbits = nbits.saturating_sub(bw);
        // x87: the product and the sum stay in extended precision, one rounding to f32 at the store.
        out[preserved + k] = ((f64::from(v) + 0.5) * f64::from(scale) + f64::from(off)) as f32;
    }
    out
}

/// FUN_009fe5b0: inverse-wavelet reconstruction of one 8-sample block of a DOF
/// from its wavelet coefficients `c`, in the exe's order (0x9FE8CB..0x9FED60):
/// each output starts as `f32(c0 + M[i][1]·c1)` and then accumulates the
/// columns 2..7 one at a time, `f32(acc + M[i][j]·c_j)` (the product and the sum
/// in x87 precision, the partial sum stored as f32). `M` is [`INV_WAVELET_8`]
/// (the tables the function copies from `0xB6B8F0..0xB6B9EC`). The exe's
/// lifting passes for a block size above 8 (FUN_009fe250 / FUN_009fe180 /
/// FUN_009fe4b0 at 0x9FED65) are not ported: such a block size is an error.
fn wv_inverse(c: &[f32], block_size: usize) -> Result<Vec<f32>, String> {
    if block_size != 8 {
        return Err(format!("wavelet block size {block_size}: only 8 is ported (FUN_009fe5b0 lifts larger blocks)"));
    }
    let mut acc = [0.0f32; 8];
    for (i, a) in acc.iter_mut().enumerate() {
        *a = (f64::from(c[0]) + f64::from(c[1]) * f64::from(INV_WAVELET_8[i][1])) as f32;
    }
    for j in 2..8 {
        for (i, a) in acc.iter_mut().enumerate() {
            *a = (f64::from(c[j]) * f64::from(INV_WAVELET_8[i][j]) + f64::from(*a)) as f32;
        }
    }
    Ok(acc.to_vec())
}

// ============================ FORWARD (ENCODER) ============================
//
// The write side: invert each decode stage so a clip can be rebuilt from source into a native
// wavelet packfile WITHOUT the Havok DLL. Gated against the verified decoder (encode → decode ≈
// source) and, at the packfile level, diffed against AssetCc2's proven-in-retail output.

/// Invert an 8×8 matrix by Gauss–Jordan elimination. Used once to derive the forward wavelet
/// transform from [`INV_WAVELET_8`]; panics if the matrix is singular (it is not).
fn invert8(m: &[[f32; 8]; 8]) -> [[f32; 8]; 8] {
    // Work in f64 for conditioning, then narrow — the basis has exact dyadic entries so this is
    // effectively exact.
    let mut a = [[0f64; 16]; 8];
    for i in 0..8 {
        for j in 0..8 {
            a[i][j] = m[i][j] as f64;
        }
        a[i][8 + i] = 1.0;
    }
    for col in 0..8 {
        // partial pivot
        let mut piv = col;
        for r in (col + 1)..8 {
            if a[r][col].abs() > a[piv][col].abs() {
                piv = r;
            }
        }
        a.swap(col, piv);
        let d = a[col][col];
        assert!(d.abs() > 1e-12, "INV_WAVELET_8 singular");
        for j in 0..16 {
            a[col][j] /= d;
        }
        for r in 0..8 {
            if r != col {
                let f = a[r][col];
                if f != 0.0 {
                    for j in 0..16 {
                        a[r][j] -= f * a[col][j];
                    }
                }
            }
        }
    }
    let mut out = [[0f32; 8]; 8];
    for i in 0..8 {
        for j in 0..8 {
            out[i][j] = a[i][8 + j] as f32;
        }
    }
    out
}

/// The forward 8-point wavelet transform: `coeffs = INV_WAVELET_8⁻¹ · samples`. Exact inverse of
/// [`wv_inverse`] for `block_size == 8` (every retail clip). Cached — the inversion runs once.
pub fn forward_wavelet_8(samples: &[f32; 8]) -> [f32; 8] {
    use std::sync::OnceLock;
    static FWD: OnceLock<[[f32; 8]; 8]> = OnceLock::new();
    let fwd = FWD.get_or_init(|| invert8(&INV_WAVELET_8));
    let mut out = [0f32; 8];
    for (i, oi) in out.iter_mut().enumerate() {
        let mut s = 0.0f32;
        for j in 0..8 {
            s += fwd[i][j] * samples[j];
        }
        *oi = s;
    }
    out
}

/// Forward affine quantize of one DOF's `block_size` wavelet coefficients — the inverse of
/// [`wv_dequant`] (`value = (code + 0.5) · 2^-bw · mult + off`). Chooses `mult` so the coefficient
/// range spans the full `2^bw` codes, `code = round((coeff − min) / scale)` clamped to
/// `[0, 2^bw − 1]`, and returns `off = min − scale / 2` so the decoded grid is `min + code · scale`.
/// `preserved` leading coefficients are kept as raw f32 (retail
/// `preserved = 0`). Returns `(codes, mult, off)`; `mult == 0` for a constant block (all codes 0).
pub fn forward_quantize(coeffs: &[f32], bw: u32, preserved: usize) -> (Vec<u32>, f32, f32) {
    let n = coeffs.len();
    let dyn_coeffs = &coeffs[preserved.min(n)..];
    let mut lo = f32::INFINITY;
    let mut hi = f32::NEG_INFINITY;
    for &c in dyn_coeffs {
        lo = lo.min(c);
        hi = hi.max(c);
    }
    if !lo.is_finite() {
        lo = 0.0;
        hi = 0.0;
    }
    let off = lo;
    let levels = ((1u64 << bw) - 1) as f32; // 2^bw − 1 usable codes
    let range = hi - lo;
    // scale = 2^-bw · mult ; choose mult so range maps onto `levels`.
    let (scale, mult) = if range > 0.0 {
        let scale = range / levels;
        (scale, scale * 2f32.powi(bw as i32))
    } else {
        (1.0, 0.0)
    };
    let maxcode = ((1u64 << bw) - 1) as i64;
    let mut codes = Vec::with_capacity(dyn_coeffs.len());
    for &c in dyn_coeffs {
        let q = (((c - off) / scale).round() as i64).clamp(0, maxcode);
        codes.push(q as u32);
    }
    // `mult == 0` decodes every code to `off`; otherwise the decoder adds half a step.
    let off_coded = if mult == 0.0 { off } else { off - 0.5 * scale };
    (codes, mult, off_coded)
}

/// Pack one block's quantized codes into the raw on-disk entropy blob, ALL-PRESENT — the inverse of
/// [`wv_entropy_unpack`] with an all-zero bitmap (no run-fill). Layout:
/// `[preserved leading f32s][bitmap: (n+7)/8 zero bytes][codes bit-packed LSB-first at bw bits,
/// emitted as u16 LE words]`. All-present is a valid, slightly larger encoding (the run-fill
/// sparsification the decoder supports is a size optimization only) — it is the simplest correct
/// packer and what the encoder emits.
pub fn pack_block_all_present(codes: &[u32], bw: u32, preserved_f32: &[f32]) -> Vec<u8> {
    let n = codes.len();
    let mut out = Vec::new();
    for &f in preserved_f32 {
        out.extend_from_slice(&f.to_le_bytes());
    }
    // all-present bitmap: (n+7)/8 zero bytes (every code read from the word stream).
    let bm_bytes = (n + 7) >> 3;
    out.resize(out.len() + bm_bytes, 0);
    // Bit-pack codes LSB-first into a BYTE-rounded stream. The decoder reads it via 16-bit words
    // (`rd16`) and may over-read the final partial word into the next DOF's bytes, but only consumes
    // the exact bit count — so the on-disk blob is byte-rounded, matching `wv_entropy_advance`
    // (`bitmap n bits + present·bw bits`, byte-rounded). Word-padding here would desync every DOF
    // after the first.
    let mask: u64 = (1u64 << bw) - 1;
    let mut acc: u64 = 0;
    let mut nbits: u32 = 0;
    for &c in codes {
        acc |= (c as u64 & mask) << nbits;
        nbits += bw;
        while nbits >= 8 {
            out.push((acc & 0xff) as u8);
            acc >>= 8;
            nbits -= 8;
        }
    }
    if nbits > 0 {
        out.push((acc & 0xff) as u8);
    }
    out
}

/// Encode one dynamic DOF's per-frame values into per-block all-present entropy blobs plus the
/// SINGLE per-DOF quant descriptor `(mult, off)` the decoder applies to every block. This is the
/// inverse of the per-DOF loop in `decode_wavelet`: forward-transform each `block_size` window,
/// quantize ALL coefficients together (the decoder uses one `mult`/`off` per DOF, not per block),
/// then pack each block. The final block is padded to `block_size` with the last sample. Returns
/// `(per_block_blobs, mult, off)`.
pub fn encode_dof(frames: &[f32], block_size: usize, bw: u32) -> (Vec<Vec<u8>>, f32, f32) {
    assert!(block_size <= 8, "only block_size ≤ 8 is supported (retail is 8)");
    let n_blocks = frames.len().div_ceil(block_size).max(1);
    let last = frames.last().copied().unwrap_or(0.0);
    // Forward-transform each block → the full coefficient stream for this DOF.
    let mut all_coeffs: Vec<f32> = Vec::with_capacity(n_blocks * block_size);
    for b in 0..n_blocks {
        let mut samp = [0f32; 8];
        for (i, s) in samp.iter_mut().enumerate().take(block_size) {
            let fi = b * block_size + i;
            *s = if fi < frames.len() { frames[fi] } else { last };
        }
        let c = forward_wavelet_8(&samp);
        all_coeffs.extend_from_slice(&c[..block_size]);
    }
    // One affine quantizer for the whole DOF (matches the decoder's per-DOF descriptor).
    let (codes, mult, off) = forward_quantize(&all_coeffs, bw, 0);
    let blocks: Vec<Vec<u8>> = (0..n_blocks)
        .map(|b| pack_block_all_present(&codes[b * block_size..(b + 1) * block_size], bw, &[]))
        .collect();
    (blocks, mult, off)
}

/// Encode a whole clip into a native `hkaWaveletSkeletalAnimation` struct + its dataBuffer (the
/// bytes `decode_wavelet` reads) — the top-level wavelet encoder. Uses the simplest valid encoding:
/// every transform track's 10 components (tx,ty,tz, qx,qy,qz,qw, sx,sy,sz) are DYNAMIC and
/// all-present (no static/identity groups, no run-fill), so the StaticMask is uniform and the
/// dof_map is `[0..10]` per track. Constant components fall out for free (a zero-range quantizer
/// emits all-zero codes that dequantize to the constant `off`). Wrap the result in a Havok packfile
/// with [`crate::havok_write::write_packfile`]. Frames are `[frame][track]`.
pub fn encode_wavelet_struct(frames: &[Vec<QsTransform>], duration: f32) -> Vec<u8> {
    let n_poses = frames.len();
    assert!(n_poses > 0, "clip has no frames");
    let n_tt = frames[0].len();
    let block_size = 8usize;
    let bw = 11u32;
    let n_blocks = n_poses.div_ceil(block_size);

    let comp = |t: &QsTransform, ci: usize| -> f32 {
        match ci {
            0..=2 => t.translation[ci],
            3..=6 => t.rotation[ci - 3],
            7..=9 => t.scale[ci - 7],
            _ => 0.0,
        }
    };

    // Per-DOF encode, all 10 components of every track (dof_map order 0..10 per track).
    let mut dof_blocks: Vec<Vec<Vec<u8>>> = Vec::with_capacity(n_tt * 10);
    let mut mult: Vec<f32> = Vec::new();
    let mut addend: Vec<f32> = Vec::new();
    for ti in 0..n_tt {
        for ci in 0..10 {
            let series: Vec<f32> = (0..n_poses).map(|f| comp(&frames[f][ti], ci)).collect();
            let (blocks, m, o) = encode_dof(&series, block_size, bw);
            dof_blocks.push(blocks);
            mult.push(m);
            addend.push(o);
        }
    }
    let num_d = mult.len();

    // quantData is block-major: block b = concat of every DOF's block-b blob, in DOF order.
    let mut quant_data: Vec<u8> = Vec::new();
    let mut block_off: Vec<u32> = Vec::with_capacity(n_blocks);
    for blk in 0..n_blocks {
        block_off.push(quant_data.len() as u32);
        for blocks in &dof_blocks {
            quant_data.extend_from_slice(&blocks[blk]);
        }
    }

    let mask = encode_static_mask(MaskGroup::Mixed, MaskGroup::Mixed, MaskGroup::Mixed, &[true; 10]);

    // dataBuffer layout (all offsets relative to the struct end): masks, then the per-DOF
    // offset/scale/bitWidth arrays, the block index, and finally the quantData.
    let mut db: Vec<u8> = Vec::new();
    let sm_idx = db.len() as u32;
    for _ in 0..n_tt {
        db.extend_from_slice(&mask.to_le_bytes());
    }
    while db.len() % 4 != 0 {
        db.push(0);
    }
    let offset_idx = db.len() as u32;
    for &o in &addend {
        db.extend_from_slice(&o.to_le_bytes());
    }
    let scale_idx = db.len() as u32;
    for &m in &mult {
        db.extend_from_slice(&m.to_le_bytes());
    }
    let bw_idx = db.len() as u32;
    for _ in 0..num_d {
        db.push(bw as u8);
    }
    while db.len() % 4 != 0 {
        db.push(0);
    }
    let bi_idx = db.len() as u32;
    for &bo in &block_off {
        db.extend_from_slice(&bo.to_le_bytes());
    }
    let qd_idx = db.len() as u32;
    db.extend_from_slice(&quant_data);
    let sd_idx = 0u32; // no static DOFs → never read

    // The 96-byte hkaWaveletSkeletalAnimation fixed part.
    let mut s = vec![0u8; WAVELET_STRUCT_SIZE];
    let put32 = |s: &mut [u8], off: usize, v: u32| s[off..off + 4].copy_from_slice(&v.to_le_bytes());
    put32(&mut s, W_OFF_ANIM_TYPE, 3);
    s[W_OFF_DURATION..W_OFF_DURATION + 4].copy_from_slice(&duration.to_le_bytes());
    put32(&mut s, W_OFF_NUM_TT, n_tt as u32);
    // numFloatTracks @20 stays 0.
    put32(&mut s, W_OFF_NUM_POSES, n_poses as u32);
    put32(&mut s, W_OFF_BLOCK_SIZE, block_size as u32);
    let qf = W_OFF_QFMT;
    s[qf] = bw as u8; // maxBitWidth
    s[qf + QFMT_PRESERVED] = 0;
    put32(&mut s, qf + QFMT_NUM_D, num_d as u32);
    put32(&mut s, qf + QFMT_OFFSET_IDX, offset_idx);
    put32(&mut s, qf + QFMT_SCALE_IDX, scale_idx);
    put32(&mut s, qf + QFMT_BW_IDX, bw_idx);
    put32(&mut s, W_OFF_STATIC_MASK_IDX, sm_idx);
    put32(&mut s, W_OFF_STATIC_DOFS_IDX, sd_idx);
    put32(&mut s, W_OFF_BLOCK_INDEX_IDX, bi_idx);
    put32(&mut s, W_OFF_BLOCK_INDEX_SIZE, n_blocks as u32);
    put32(&mut s, W_OFF_QUANT_DATA_IDX, qd_idx);
    put32(&mut s, 84, quant_data.len() as u32); // quantDataSize
    put32(&mut s, 92, db.len() as u32); // numDataBuffer

    let mut out = s;
    out.extend_from_slice(&db);
    out
}

/// Group type in a StaticMask: `Identity` (0,0,0 / identity quat / 1,1,1), `AllStatic` (constant,
/// from the static-DOF array), or `Mixed` (type 0 — each component dynamic-or-static per selector
/// bit). Encoded as the 2-bit field per group: 2=identity, 1=all-static, 0=mixed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MaskGroup {
    Mixed = 0,
    AllStatic = 1,
    Identity = 2,
}

/// Which of the 10 transform components (tx,ty,tz,qx,qy,qz,qw,sx,sy,sz) a track's StaticMask marks
/// DYNAMIC (read from the coefficient buffer). A component is dynamic only when its group is `Mixed`
/// (type 0) AND its selector bit is set. Inverse of [`encode_static_mask`].
pub fn static_mask_dynamic(mask: u16) -> [bool; 10] {
    let mut dyn_ = [false; 10];
    let u = (mask >> 6) as u32;
    if mask & 0x3 == 0 {
        for &(bit, ci) in &POS_SUBS {
            if u & bit != 0 {
                dyn_[ci] = true;
            }
        }
    }
    if (mask >> 2) & 0x3 == 0 {
        for &(bit, ci) in &ROT_SUBS {
            if u & bit != 0 {
                dyn_[ci] = true;
            }
        }
    }
    if (mask >> 4) & 0x3 == 0 {
        for &(bit, ci) in &SCALE_SUBS {
            if u & bit != 0 {
                dyn_[ci] = true;
            }
        }
    }
    dyn_
}

/// Build a track's StaticMask u16 from the three group types and the per-component dynamic flags
/// (only consulted for `Mixed` groups). Inverse of [`static_mask_dynamic`].
pub fn encode_static_mask(
    pos: MaskGroup,
    rot: MaskGroup,
    scale: MaskGroup,
    dynamic: &[bool; 10],
) -> u16 {
    let mut m = (pos as u16) | ((rot as u16) << 2) | ((scale as u16) << 4);
    let mut u = 0u32;
    if pos == MaskGroup::Mixed {
        for &(bit, ci) in &POS_SUBS {
            if dynamic[ci] {
                u |= bit;
            }
        }
    }
    if rot == MaskGroup::Mixed {
        for &(bit, ci) in &ROT_SUBS {
            if dynamic[ci] {
                u |= bit;
            }
        }
    }
    if scale == MaskGroup::Mixed {
        for &(bit, ci) in &SCALE_SUBS {
            if dynamic[ci] {
                u |= bit;
            }
        }
    }
    m |= (u as u16) << 6;
    m
}

/// StRecomposeW (FUN_009fb870, 0x9FB9AF..0x9FBA64) reconstructs the quaternion
/// W from the `±2` sentinel: when the stored W has magnitude 2.0 (the f32 at
/// `0xB6B6B8`), `s = f32((x² + y²) + z²)` (x87 precision), W is
/// `sqrt(f32(1 - s))` (0 when `s > 1`; the sqrt import at `[0xB053AC]`, stored
/// as f32), negated when the sentinel is not above zero.
fn wv_quat_w_sentinel(qx: f32, qy: f32, qz: f32, qw: f32) -> f32 {
    if qw.abs() != 2.0 {
        return qw;
    }
    let (x, y, z) = (f64::from(qx), f64::from(qy), f64::from(qz));
    let s = ((x * x + y * y) + z * z) as f32;
    let r = if s > 1.0 { 0.0 } else { (1.0 - f64::from(s)) as f32 };
    let w = f64::from(r).sqrt() as f32;
    if qw <= 0.0 {
        -w
    } else {
        w
    }
}

/// Locate the wavelet animation struct by scanning for type=3 + plausible
/// duration. Faithful port of `_find_wavelet_struct`.
fn find_wavelet_struct(blob: &[u8]) -> Option<usize> {
    if blob.len() < WAVELET_STRUCT_SIZE {
        return None;
    }
    let limit = (blob.len() - WAVELET_STRUCT_SIZE).min(4096);
    let mut off = 0usize;
    while off < limit {
        let t = u32_le(blob, off + W_OFF_ANIM_TYPE);
        if t != 3 {
            off += 4;
            continue;
        }
        let d = f32_le(blob, off + W_OFF_DURATION);
        if !(d.is_finite() && (0.001..=600.0).contains(&d)) {
            off += 4;
            continue;
        }
        let ntt = u32_le(blob, off + W_OFF_NUM_TT);
        if !(1..=500).contains(&ntt) {
            off += 4;
            continue;
        }
        let bs = u32_le(blob, off + W_OFF_BLOCK_SIZE);
        if !matches!(bs, 2 | 4 | 8 | 16 | 32 | 64) {
            off += 4;
            continue;
        }
        return Some(off);
    }
    None
}

/// A decoded wavelet clip: its header facts and its per-DOF values.
struct WaveletDecoded {
    duration: f32,
    n_tt: usize,
    n_poses: usize,
    dofs: DofClip,
}

/// A wavelet or delta clip in the form the exe's sampler reads it: the tracks'
/// static masks, the static DOF floats, and every dynamic DOF's decoded value
/// for every frame of every block (`blocks · block_size` values per DOF, a
/// block's frames contiguous, as the block buffer the sampler blends from).
#[derive(Debug, Clone)]
struct DofClip {
    masks: Vec<u16>,
    statics: Vec<f32>,
    block_size: usize,
    values: Vec<Vec<f32>>,
}

impl DofClip {
    /// The track masks and the static floats StRecomposeW reads for the clip's
    /// `n_tt` transform tracks; an error when the static array runs past `blob`.
    fn new(blob: &[u8], masks: Vec<u16>, n_tt: usize, sd_base: usize, block_size: usize, values: Vec<Vec<f32>>) -> Result<DofClip, String> {
        let n_static: usize = masks
            .iter()
            .take(n_tt)
            .map(|&m| {
                let (low, u) = (m as u32, (m as u32) >> 6);
                let mut n = 0;
                if low & 3 != 2 {
                    n += POS_SUBS.iter().filter(|(b, _)| u & b == 0).count();
                }
                if (low >> 2) & 3 != 2 {
                    n += ROT_SUBS.iter().filter(|(b, _)| u & b == 0).count();
                }
                if (low >> 4) & 3 != 2 {
                    n += SCALE_SUBS.iter().filter(|(b, _)| u & b == 0).count();
                }
                n
            })
            .sum();
        let bytes = blob.get(sd_base..sd_base + 4 * n_static).ok_or_else(|| format!("{n_static} static DOF floats at 0x{sd_base:X} run past the packfile"))?;
        let statics = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        Ok(DofClip { masks, statics, block_size, values })
    }

    /// LtSampleWave (FUN_009f5e40) / LtSampleDelta (FUN_009f2ee0): the frame and
    /// fraction ([`frame_and_frac`]), `w = f32(1 - frac)`, each dynamic DOF blended
    /// between frames `f` and `f + 1`, then StRecomposeW once on the blend.
    /// Inside a block (0x9F6071 / 0x9F31BF) the blend is `f32(x1·frac + x0·w)`;
    /// when `f` is a block's last frame (0x9F6136 / 0x9F326F) it is first
    /// `f32(x0·w)`, then, from the next block, `f32(x1·frac + that)`.
    fn sample(&self, time: f32, duration: f32, n_poses: u32, n_tt: usize) -> Vec<QsTransform> {
        let (f, frac) = frame_and_frac(time, duration, n_poses);
        let f = f as usize;
        let (fr, w) = (f64::from(frac), f64::from((1.0 - f64::from(frac)) as f32));
        let last_of_block = f % self.block_size + 1 == self.block_size;
        let blend: Vec<f32> = self
            .values
            .iter()
            .map(|v| {
                let (x0, x1) = (f64::from(v[f]), f64::from(v[f + 1]));
                if last_of_block {
                    (x1 * fr + f64::from((x0 * w) as f32)) as f32
                } else {
                    (x1 * fr + x0 * w) as f32
                }
            })
            .collect();
        recompose(&self.masks, n_tt, &self.statics, &blend)
    }
}

/// StRecomposeW (FUN_009fb870) mask-selector layout. The mask u16 has 2-bit
/// *type* fields at bits 0-1 (pos), 2-3 (rot), 4-5 (scale) where 2 = identity,
/// 1 = all-static, 0 = per-sub-bit; and per-component *dynamic* selector bits
/// (tested via `mask>>6`):
///   pos:   x=bit8, y=bit7, z=bit6   (u&4 / u&2 / u&1)
///   rot:   x=bit12,y=bit11,z=bit10,w=bit9  (u&0x40 / u&0x20 / u&0x10 / u&8)
///   scale: x=bit15,y=bit14,z=bit13  (u&0x200 / u&0x100 / u&0x80)
/// Set selector ⇒ dynamic (from the coefficient buffer); clear ⇒ static (from
/// the static-DOF float array). Walking these in order also yields the
/// dynamic-DOF index → (track, component) scatter map.
// Component indices are into the 10-float track tuple
// (tx,ty,tz, qx,qy,qz,qw, sx,sy,sz): pos 0..2, rot 3..6, scale 7..9.
const POS_SUBS: [(u32, usize); 3] = [(4, 0), (2, 1), (1, 2)];
const ROT_SUBS: [(u32, usize); 4] = [(0x40, 3), (0x20, 4), (0x10, 5), (8, 6)];
const SCALE_SUBS: [(u32, usize); 3] = [(0x200, 7), (0x100, 8), (0x80, 9)];

/// Decode a `hkaWaveletSkeletalAnimation` — the LtSampleWave (FUN_009f5e40)
/// call tree: every block of every dynamic DOF decompressed (FUN_009f5b90 ->
/// FUN_009f54f0), kept per DOF for [`DofClip::sample`], which blends two
/// frames and recomposes once, as the exe does.
fn decode_wavelet(blob: &[u8]) -> Result<WaveletDecoded, String> {
    let so = find_wavelet_struct(blob).ok_or("wavelet animation: no wavelet object header found")?;
    let dur = f32_le(blob, so + W_OFF_DURATION);
    let n_tt = u32_le(blob, so + W_OFF_NUM_TT) as usize;
    let n_ft = u32_le(blob, so + W_OFF_NUM_FT) as usize;
    let n_poses = u32_le(blob, so + W_OFF_NUM_POSES) as usize;
    let block_size = u32_le(blob, so + W_OFF_BLOCK_SIZE) as usize;
    if dur <= 0.0 || n_tt == 0 || n_poses == 0 || block_size == 0 {
        return Err(format!("wavelet animation: duration {dur}, {n_tt} tracks, {n_poses} poses, block size {block_size}"));
    }

    // QuantizationFormat.
    let qf = so + W_OFF_QFMT;
    let preserved = *blob.get(qf + QFMT_PRESERVED).ok_or("wavelet animation: header truncated")? as usize;
    let num_d = u32_le(blob, qf + QFMT_NUM_D) as usize;
    let offset_idx = u32_le(blob, qf + QFMT_OFFSET_IDX) as usize;
    let scale_idx = u32_le(blob, qf + QFMT_SCALE_IDX) as usize;
    let bw_idx = u32_le(blob, qf + QFMT_BW_IDX) as usize;

    // Section indices (relative to the data blob right after the header).
    let sm_idx = u32_le(blob, so + W_OFF_STATIC_MASK_IDX) as usize;
    let sd_idx = u32_le(blob, so + W_OFF_STATIC_DOFS_IDX) as usize;
    let bi_idx = u32_le(blob, so + W_OFF_BLOCK_INDEX_IDX) as usize;
    let bi_size = u32_le(blob, so + W_OFF_BLOCK_INDEX_SIZE) as usize;
    let qd_idx = u32_le(blob, so + W_OFF_QUANT_DATA_IDX) as usize;
    let db = so + WAVELET_STRUCT_SIZE;

    // StRecomposeW walks `numTransformTracks + numFloatTracks` mask entries; the
    // live capture's param_3 (=64) is exactly that total for the gated clip.
    let n_masks = n_tt + n_ft;
    let masks: Vec<u16> = (0..n_masks)
        .map(|i| {
            let o = db + sm_idx + i * 2;
            if o + 2 <= blob.len() {
                u16::from_le_bytes([blob[o], blob[o + 1]])
            } else {
                0
            }
        })
        .collect();

    // Per-dynamic-DOF quant descriptors. FUN_009fdd50 uses `*(pbVar7+4)` as the
    // multiplier and `*(pbVar7+8)` as the additive offset; tracing the FUN_009f54f0
    // stack these are the obj+0x38 and obj+0x34 arrays respectively. On disk those
    // map to `scale_idx` (QFMT+12 → multiplier) and `offset_idx` (QFMT+8 → offset).
    // Verified live: with this ordering the 3.3366 s oracle clip decodes 64/64
    // rotation tracks (swapping them gives 19/64).
    let mult: Vec<f32> = (0..num_d)
        .map(|i| f32_le(blob, db + scale_idx + i * 4))
        .collect();
    let addend: Vec<f32> = (0..num_d)
        .map(|i| f32_le(blob, db + offset_idx + i * 4))
        .collect();
    let bw: Vec<u32> = (0..num_d)
        .map(|i| *blob.get(db + bw_idx + i).unwrap_or(&0) as u32)
        .collect();

    // Block index (byte offset of each block's quant data).
    let n_blocks = (n_poses + block_size - 1) / block_size;
    if bi_size < n_blocks {
        return Err(format!("wavelet animation: {n_poses} poses in blocks of {block_size} need {n_blocks} block offsets; the index holds {bi_size}"));
    }
    let block_off: Vec<usize> = (0..n_blocks).map(|i| u32_le(blob, db + bi_idx + i * 4) as usize).collect();
    let qd_base = db + qd_idx;

    if dynamic_dof_count(&masks) != num_d {
        return Err(format!("wavelet animation: the static masks select {} dynamic DOFs; numD is {num_d}", dynamic_dof_count(&masks)));
    }

    // Decompress every block → per-DOF `block_size` reconstructed frame values.
    // FUN_009f54f0 loop (line ~913955): entropy-unpack → dequant → inverse
    // wavelet per DOF, advancing the quant pointer by FUN_009ff120's return.
    let mut values: Vec<Vec<f32>> = vec![Vec::with_capacity(block_off.len() * block_size); num_d];
    for &boff in &block_off {
        let mut p = qd_base + boff;
        for d in 0..num_d {
            let bwd = bw[d];
            // Widths 1 to 16 are the exe's three paths (8, 16, other: gated by
            // `entropy_unpack_matches_the_exe_byte_for_byte`); 0 and above 16 occur in no shipped clip and
            // have no decode, so the clip does not decode.
            if bwd == 0 || bwd > 16 {
                return Err(format!("wavelet animation: DOF {d} has bit width {bwd}"));
            }
            // The run-fill code (0x9F55BF..0x9F5617): `-offset · 2^bw / mult` in x87
            // precision, truncated toward zero (`fistp qword` under `fldcw` with
            // rounding control 0xC00), the low dword kept; `2^bw` itself becomes
            // `2^bw - 1`.
            let ival = 1u32 << bwd;
            let q = (-f64::from(addend[d]) * f64::from(ival)) / f64::from(mult[d]);
            let mut fill = fistp_truncate(q) as u32;
            if fill == ival {
                fill -= 1;
            }

            let budget = wv_bit_budget(block_size, bwd, preserved);
            let (stream, is_fill) = wv_entropy_unpack(blob, p, bwd, fill, preserved, budget);
            let present = is_fill[preserved..].iter().filter(|&&f| !f).count();
            let coeffs = wv_dequant(&stream, bwd, preserved, mult[d], addend[d], block_size);
            values[d].extend(wv_inverse(&coeffs, block_size)?);
            p += wv_entropy_advance(block_size, bwd, preserved, present);
        }
    }

    Ok(WaveletDecoded { duration: dur, n_tt, n_poses, dofs: DofClip::new(blob, masks, n_tt, db + sd_idx, block_size, values)? })
}

/// StRecomposeW (FUN_009fb870), shared by the wavelet and delta samplers: one `hkQsTransform` per
/// track from the tracks' static masks, the static DOF floats in order (`statics`) and the
/// dynamic DOFs' values for this sample (`dynamic`, in DOF order). An identity group writes
/// translation 0, rotation (0, 0, 0, 1), scale 1; a rotation's W goes through
/// [`wv_quat_w_sentinel`].
fn recompose(masks: &[u16], n_tt: usize, statics: &[f32], dynamic: &[f32]) -> Vec<QsTransform> {
    let (mut sc, mut dc) = (0usize, 0usize);
    let mut take = |is_dynamic: bool| -> f32 {
        if is_dynamic {
            dc += 1;
            dynamic[dc - 1]
        } else {
            sc += 1;
            statics[sc - 1]
        }
    };
    let mut out = Vec::with_capacity(n_tt);
    for &m in masks.iter().take(n_tt) {
        let (low, u) = (m as u32, (m as u32) >> 6);
        let mut v = [0.0f32, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0]; // tx,ty,tz, qx,qy,qz,qw, sx,sy,sz
        if low & 3 != 2 {
            for (bit, comp) in POS_SUBS {
                v[comp] = take(u & bit != 0);
            }
        }
        if (low >> 2) & 3 != 2 {
            for (bit, comp) in ROT_SUBS {
                v[comp] = take(u & bit != 0);
            }
            v[6] = wv_quat_w_sentinel(v[3], v[4], v[5], v[6]);
        }
        if (low >> 4) & 3 != 2 {
            for (bit, comp) in SCALE_SUBS {
                v[comp] = take(u & bit != 0);
            }
        }
        out.push(QsTransform { translation: [v[0], v[1], v[2]], rotation: [v[3], v[4], v[5], v[6]], scale: [v[7], v[8], v[9]] });
    }
    out
}

/// The number of dynamic DOFs StRecomposeW reads for `masks`: every selector bit set in a group
/// that is not the identity (type 2).
fn dynamic_dof_count(masks: &[u16]) -> usize {
    masks
        .iter()
        .map(|&m| {
            let (low, u) = (m as u32, (m as u32) >> 6);
            let mut n = 0;
            if low & 3 != 2 {
                n += POS_SUBS.iter().filter(|(b, _)| u & b != 0).count();
            }
            if (low >> 2) & 3 != 2 {
                n += ROT_SUBS.iter().filter(|(b, _)| u & b != 0).count();
            }
            if (low >> 4) & 3 != 2 {
                n += SCALE_SUBS.iter().filter(|(b, _)| u & b != 0).count();
            }
            n
        })
        .sum()
}

// `hkaDeltaCompressedSkeletalAnimation`, offsets from the object (pc-v10: vtable 0x00b6ab8c, sampler
// `LtSampleDelta` FUN_009f2ee0 at slot 4). The data buffer follows the 0x70-byte object.
const D_OFF_NUM_POSES: usize = 0x24;
const D_OFF_BLOCK_SIZE: usize = 0x28;
const D_OFF_PRESERVED: usize = 0x2D;
const D_OFF_NUM_D: usize = 0x30;
const D_OFF_OFFSET_IDX: usize = 0x34;
const D_OFF_SCALE_IDX: usize = 0x38;
const D_OFF_BW_IDX: usize = 0x3C;
const D_OFF_QUANT_IDX: usize = 0x40;
const D_OFF_QUANT_SIZE: usize = 0x44;
const D_OFF_STATIC_MASK_IDX: usize = 0x48;
const D_OFF_STATIC_DOFS_IDX: usize = 0x50;
const D_OFF_TOTAL_BLOCK_SIZE: usize = 0x58;
const D_OFF_LAST_BLOCK_SIZE: usize = 0x5C;
const D_OFF_DATA_SIZE: usize = 0x64;
const DELTA_STRUCT_SIZE: usize = 0x70;

/// Decode a `hkaDeltaCompressedSkeletalAnimation` at object offset `obj` of `blob` into its per-DOF
/// values — the LtSampleDelta call tree (FUN_009f2ee0 → FUN_009f26b0 per block → FUN_009f2090 per DOF):
///
/// * the quantized data is `numPoses / blockSize` blocks of `totalBlockSize` bytes (the last
///   `lastBlockSize`); in a block, each dynamic DOF in order holds `preserved` raw f32s then
///   `count - preserved` codes of its bit width, LSB first, padded to a byte (FUN_009fd810);
/// * the chunk dequantizes through FUN_009fdd50 ([`wv_dequant`]: `(code + 0.5) · 2^-bw · scale[k]
///   + offset[k]`), called at 0x9F2110;
/// * the block's values are a running sum, the first absolute (FUN_009fdbb0, called at 0x9F2117);
/// * [`DofClip::sample`] blends two frames and StRecomposeW ([`recompose`]) builds the transforms,
///   as for wavelet clips (LtSampleDelta 0x9F31BF / 0x9F326F, 0x9FB870 at 0x9F34C6).
///
/// Every block's DOF chunks must add up to its stored size, and the masks' dynamic DOFs to `numD`;
/// a clip that does not is an error saying which.
fn decode_delta(blob: &[u8], obj: usize, duration: f32, n_tt: usize, n_ft: usize) -> Result<WaveletDecoded, String> {
    let rd = |o: usize| -> Result<u32, String> {
        blob.get(obj + o..obj + o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or_else(|| format!("delta header past the packfile at +0x{o:X}"))
    };
    let n_poses = rd(D_OFF_NUM_POSES)? as usize;
    let block_size = rd(D_OFF_BLOCK_SIZE)? as usize;
    let preserved = *blob.get(obj + D_OFF_PRESERVED).ok_or("delta header truncated")? as usize;
    let num_d = rd(D_OFF_NUM_D)? as usize;
    let (offset_idx, scale_idx, bw_idx) = (rd(D_OFF_OFFSET_IDX)? as usize, rd(D_OFF_SCALE_IDX)? as usize, rd(D_OFF_BW_IDX)? as usize);
    let (quant_idx, quant_size) = (rd(D_OFF_QUANT_IDX)? as usize, rd(D_OFF_QUANT_SIZE)? as usize);
    let (sm_idx, sd_idx) = (rd(D_OFF_STATIC_MASK_IDX)? as usize, rd(D_OFF_STATIC_DOFS_IDX)? as usize);
    let (total_block, last_block) = (rd(D_OFF_TOTAL_BLOCK_SIZE)? as usize, rd(D_OFF_LAST_BLOCK_SIZE)? as usize);
    let data_size = rd(D_OFF_DATA_SIZE)? as usize;
    if n_poses == 0 || block_size == 0 {
        return Err(format!("delta clip with {n_poses} poses and block size {block_size}"));
    }
    let db = obj + DELTA_STRUCT_SIZE;
    if db + data_size > blob.len() || quant_idx + quant_size > data_size {
        return Err(format!("delta data ({data_size} B, quantized {quant_idx}+{quant_size}) runs past the packfile"));
    }
    let masks: Vec<u16> = (0..n_tt + n_ft)
        .map(|i| {
            let o = db + sm_idx + i * 2;
            u16::from_le_bytes([blob[o], blob[o + 1]])
        })
        .collect();
    if dynamic_dof_count(&masks) != num_d {
        return Err(format!("the static masks select {} dynamic DOFs; numD is {num_d}", dynamic_dof_count(&masks)));
    }
    let mult: Vec<f32> = (0..num_d).map(|k| f32_le(blob, db + scale_idx + k * 4)).collect();
    let addend: Vec<f32> = (0..num_d).map(|k| f32_le(blob, db + offset_idx + k * 4)).collect();
    let bw: Vec<u32> = (0..num_d).map(|k| blob[db + bw_idx + k] as u32).collect();
    let n_blocks = n_poses.div_ceil(block_size);
    let mut values: Vec<Vec<f32>> = vec![Vec::with_capacity(n_blocks * block_size); num_d];
    for b in 0..n_blocks {
        let count = block_size.min(n_poses - b * block_size);
        let start = db + quant_idx + b * total_block;
        let want = if b + 1 == n_blocks { last_block } else { total_block };
        let mut p = start;
        for k in 0..num_d {
            if bw[k] > 32 || preserved > count {
                return Err(format!("block {b} DOF {k}: bit width {} with {preserved} preserved of {count}", bw[k]));
            }
            let len = wv_bit_budget(count, bw[k], preserved);
            let chunk = blob.get(p..p + len).ok_or_else(|| format!("block {b} DOF {k} runs past the packfile"))?;
            // FUN_009f2090: the dequantiser FUN_009fdd50 (the 0.5 offset of the double at
            // 0xBEA940 included) on the DOF's chunk, then the running sum FUN_009fdbb0.
            let mut sum = 0.0f32;
            for (j, v) in wv_dequant(chunk, bw[k], preserved, mult[k], addend[k], count).into_iter().enumerate() {
                sum = if j == 0 { v } else { v + sum };
                values[k].push(sum);
            }
            // a partial last block: the sampler reads a slot past `count` only for a one-pose
            // clip, and then with fraction 0 (FUN_009f0ee0 gives g = 0)
            values[k].resize((b + 1) * block_size, 0.0);
            p += len;
        }
        if p - start != want {
            return Err(format!("block {b}: the DOF chunks take {} bytes; the block holds {want}", p - start));
        }
    }
    Ok(WaveletDecoded { duration, n_tt, n_poses, dofs: DofClip::new(blob, masks, n_tt, db + sd_idx, block_size, values)? })
}

/// The bytes an animation's `sampleTracks` reads: the wavelet object's data buffer (`+0x58` pointer,
/// `+0x5C` byte count), the delta object's (`+0x60`, `+0x64`), or the interleaved object's transforms
/// (`+0x24` pointer, `+0x28` count of 48-byte `hkQsTransform`s). The serialized buffer follows the
/// wavelet (0x60-byte) and delta (0x70-byte) objects.
pub fn sample_data(packfile: &[u8]) -> Result<&[u8], String> {
    let start = find_sub(packfile, &HAVOK_MAGIC).unwrap_or(0);
    let pk = &packfile[start..];
    let raw = parse_packfile_raw(pk)?;
    for (src, cname) in &raw.vfixups {
        let obj = raw.obj_abs(*src);
        let (off, len) = match cname.as_str() {
            "hkaWaveletSkeletalAnimation" => (obj + WAVELET_STRUCT_SIZE, u32_le(pk, obj + 0x5C) as usize),
            "hkaDeltaCompressedSkeletalAnimation" => (obj + DELTA_STRUCT_SIZE, u32_le(pk, obj + D_OFF_DATA_SIZE) as usize),
            "hkaInterleavedSkeletalAnimation" => {
                let base = raw.resolve_ptr(*src, OFF_INTERLEAVED_TRANSFORMS_PTR).ok_or("interleaved animation: m_transforms pointer not relocated")?;
                (base, i32_le(pk, obj + OFF_INTERLEAVED_TRANSFORMS_SIZE).max(0) as usize * QS_TRANSFORM_SIZE)
            }
            _ => continue,
        };
        return pk.get(off..off + len).ok_or_else(|| format!("{cname}: {len}-byte data buffer at 0x{off:X} runs past the packfile"));
    }
    Err("no wavelet, delta or interleaved animation object in the packfile".into())
}

/// Decode a Havok animation packfile into a sampleable [`AnimClip`].
///
/// `packfile` may start at (or before) the `__classnames__` section table, or at
/// the 8-byte Havok magic; the embedded packfile is located automatically.
pub fn parse_anim(packfile: &[u8]) -> Result<AnimClip, String> {
    // Accept a buffer that has junk before the magic (e.g. a chunk prefix).
    let start = find_sub(packfile, &HAVOK_MAGIC).unwrap_or(0);
    let pk = &packfile[start..];
    let raw = parse_packfile_raw(pk)?;

    // Locate the animation object and (optionally) its binding.
    let mut anim: Option<(usize, AnimType)> = None;
    let mut binding_src: Option<usize> = None;
    for (src, cname) in &raw.vfixups {
        match cname.as_str() {
            "hkaInterleavedUncompressedAnimation" | "hkaInterleavedSkeletalAnimation" => {
                anim = Some((*src, AnimType::Interleaved));
            }
            "hkaWaveletCompressedAnimation"
            | "hkaWaveletCompressedSkeletalAnimation"
            | "hkaWaveletSkeletalAnimation" => {
                anim.get_or_insert((*src, AnimType::Wavelet));
            }
            "hkaDeltaCompressedAnimation"
            | "hkaDeltaCompressedSkeletalAnimation"
            | "hkaDeltaSkeletalAnimation" => {
                anim.get_or_insert((*src, AnimType::Delta));
            }
            "hkaSplineCompressedAnimation" | "hkaSplineSkeletalAnimation" => {
                anim.get_or_insert((*src, AnimType::Spline));
            }
            "hkaAnimationBinding" => binding_src = Some(*src),
            _ => {}
        }
    }
    let (src, anim_type) = anim.ok_or("no hkaAnimation-derived object in packfile")?;
    let obj = raw.obj_abs(src);

    let duration = f32_le(pk, obj + OFF_DURATION);
    let num_tracks = i32_le(pk, obj + OFF_NUM_TRANSFORM_TRACKS).max(0) as usize;
    // m_type is informational; the class name already told us the encoding.
    let _m_type = i32_le(pk, obj + OFF_TYPE);

    let track_to_bone = binding_src
        .map(|b| read_binding_track_to_bone(pk, &raw, b))
        .unwrap_or_default();

    match anim_type {
        AnimType::Interleaved => {
            let total = i32_le(pk, obj + OFF_INTERLEAVED_TRANSFORMS_SIZE).max(0) as usize;
            let base = raw
                .resolve_ptr(src, OFF_INTERLEAVED_TRANSFORMS_PTR)
                .ok_or("interleaved animation: m_transforms pointer not relocated")?;
            if num_tracks == 0 {
                return Err("interleaved animation: zero transform tracks".into());
            }
            let num_frames = total / num_tracks;
            // 0x9F1570 blends frame f with frame f + 1 for every time before the duration
            if num_frames < 2 {
                return Err(format!("interleaved animation: {num_frames} frames; the sampler blends two"));
            }
            let mut frames = Vec::with_capacity(total);
            for i in 0..(num_frames * num_tracks) {
                frames.push(QsTransform::read(pk, base + i * QS_TRANSFORM_SIZE));
            }
            Ok(AnimClip {
                anim_type,
                duration,
                num_tracks,
                num_frames,
                track_to_bone,
                decoded: true,
                frames,
                dofs: None,
            })
        }
        AnimType::Wavelet => {
            let w = decode_wavelet(&pk[obj..])?;
            Ok(AnimClip {
                anim_type,
                duration: w.duration,
                num_tracks: w.n_tt,
                num_frames: w.n_poses,
                track_to_bone,
                decoded: true,
                frames: Vec::new(),
                dofs: Some(w.dofs),
            })
        }
        AnimType::Delta => {
            let n_ft = i32_le(pk, obj + W_OFF_NUM_FT).max(0) as usize;
            let d = decode_delta(pk, obj, duration, num_tracks, n_ft).map_err(|e| format!("delta animation: {e}"))?;
            Ok(AnimClip {
                anim_type,
                duration: d.duration,
                num_tracks: d.n_tt,
                num_frames: d.n_poses,
                track_to_bone,
                decoded: true,
                frames: Vec::new(),
                dofs: Some(d.dofs),
            })
        }
        AnimType::Spline => {
            // Header decoded faithfully; frame reconstruction is not implemented (no retail
            // Mercs2 clip is spline-compressed: `anim_codec_census`) — a header-only clip.
            let num_frames = i32_le(pk, obj + OFF_WAVELET_NUM_POSES).max(0) as usize;
            Ok(AnimClip {
                anim_type,
                duration,
                num_tracks,
                num_frames,
                track_to_bone,
                decoded: false,
                frames: Vec::new(),
                dofs: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The forward transform must EXACTLY invert the decoder's `wv_inverse` for block-8 (every
    /// retail clip). This is the mathematical foundation of the encoder — if it doesn't round-trip
    /// to machine precision, nothing built on it can. Tested across several deterministic blocks.
    #[test]
    fn forward_wavelet_inverts_the_decoder() {
        let blocks: [[f32; 8]; 4] = [
            [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0],
            [1.0, -1.0, 0.5, -0.5, 0.25, -0.25, 0.125, -0.125],
            [3.15, 2.71, -1.41, 0.0, 9.8, -6.0, 0.577, 42.0],
            [-0.001, 0.002, -0.003, 100.0, -100.0, 0.0, 0.5, 0.5],
        ];
        for (bi, samples) in blocks.iter().enumerate() {
            let coeffs = forward_wavelet_8(samples);
            let recovered = wv_inverse(&coeffs, 8).unwrap();
            for i in 0..8 {
                let d = (recovered[i] - samples[i]).abs();
                assert!(
                    d < 1e-4,
                    "block {bi} dof {i}: forward→inverse drift {d:.3e} (got {}, want {})",
                    recovered[i],
                    samples[i]
                );
            }
        }
    }

    /// The full per-DOF codec round-trips within quantization error: samples → forward transform →
    /// forward quantize → (dequant → inverse) ≈ samples, at the retail bit width (11). This is the
    /// encoder's core promise — an authored curve survives the wavelet compression.
    #[test]
    fn wavelet_codec_round_trips_within_quant_error() {
        let bw = 11u32;
        let cases: [[f32; 8]; 3] = [
            [0.10, 0.15, 0.20, 0.18, 0.12, 0.05, -0.10, -0.20],
            [1.0, 1.02, 1.05, 1.03, 0.98, 0.95, 0.9, 0.88],
            [-2.0, -1.5, 0.0, 1.5, 2.0, 1.0, 0.0, -1.0],
        ];
        for (ci, samples) in cases.iter().enumerate() {
            let coeffs = forward_wavelet_8(samples);
            let (codes, mult, off) = forward_quantize(&coeffs, bw, 0);
            // Mirror wv_dequant, then the inverse transform (the decode side).
            let scale = mult * 2f32.powi(-(bw as i32));
            let recon: Vec<f32> = codes.iter().map(|&c| (c as f32 + 0.5) * scale + off).collect();
            let out = wv_inverse(&recon, 8).unwrap();
            for i in 0..8 {
                let d = (out[i] - samples[i]).abs();
                assert!(d < 2e-3, "case {ci} dof {i}: codec drift {d:.3e}");
            }
        }
    }

    /// Gate: `wv_entropy_unpack` and `wv_entropy_advance` give, byte for byte, what the exe's `FUN_009FF120`
    /// gives on the same input (`gate_data/prop_behaviours/wavelet_entropy_G.tsv`: bit widths 3, 5, 8, 10,
    /// 11, 13 and 16, 0 or 1 preserved coefficients, bitmaps with no, some and mostly fill codes; notes
    /// `prop_behaviours/gates/wavelet_entropy_gate.py`).
    #[test]
    fn entropy_unpack_matches_the_exe_byte_for_byte() {
        let table = include_str!("../gate_data/prop_behaviours/wavelet_entropy_G.tsv");
        let unhex = |s: &str| -> Vec<u8> { (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect() };
        let mut rows = 0;
        for line in table.lines().filter(|l| !l.starts_with('#')) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 7, "{line}");
            let (bw, fill, preserved, budget): (u32, u32, usize, usize) = (c[0].parse().unwrap(), c[1].parse().unwrap(), c[2].parse().unwrap(), c[3].parse().unwrap());
            let (input, want, advance) = (unhex(c[4]), unhex(c[5]), c[6].parse::<usize>().unwrap());
            let (got, is_fill) = wv_entropy_unpack(&input, 0, bw, fill, preserved, budget);
            assert_eq!(&want[..got.len()], &got[..], "bw {bw} preserved {preserved}: {line}");
            assert!(want[got.len()..].iter().all(|&b| b == 0), "bw {bw}: the exe wrote bytes past the unpacked stream: {line}");
            let present = is_fill[preserved..].iter().filter(|&&f| !f).count();
            assert_eq!(wv_entropy_advance(8, bw, preserved, present), advance, "bw {bw} preserved {preserved}: advance");
            rows += 1;
        }
        assert_eq!(rows, 63);
    }

    /// Gate: `wv_dequant` gives, bit for bit, what the exe's `FUN_009fdd50` gives on the same stream
    /// (`gate_data/prop_behaviours/wavelet_dequant_G.tsv`, 24 rows over bit widths 3, 5, 8, 11, 13 and
    /// 16 and 0 or 2 preserved coefficients, produced by executing the exe's bytes in the N10 emulator:
    /// notes `prop_behaviours/gates/wavelet_dequant_gate.py`). The code is offset by the double 0.5
    /// at `0xBEA940` before the scale.
    #[test]
    fn dequant_matches_the_exe_bit_for_bit() {
        let table = include_str!("../gate_data/prop_behaviours/wavelet_dequant_G.tsv");
        let mut rows = 0;
        for line in table.lines().filter(|l| !l.starts_with('#')) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 7, "{line}");
            let (bw, preserved, n): (u32, usize, usize) = (c[0].parse().unwrap(), c[1].parse().unwrap(), c[2].parse().unwrap());
            let hex = |s: &str| u32::from_str_radix(s, 16).unwrap();
            let (mult, off) = (f32::from_bits(hex(c[3])), f32::from_bits(hex(c[4])));
            let stream: Vec<u8> = (0..c[5].len() / 2).map(|i| u8::from_str_radix(&c[5][2 * i..2 * i + 2], 16).unwrap()).collect();
            let want: Vec<u32> = c[6].split(' ').map(hex).collect();
            let got = wv_dequant(&stream, bw, preserved, mult, off, n);
            let got: Vec<u32> = got.iter().map(|f| f.to_bits()).collect();
            assert_eq!(got, want, "bw {bw} preserved {preserved}: {line}");
            rows += 1;
        }
        assert_eq!(rows, 24);
    }

    /// The all-present bitstream packer must invert the decoder's entropy stage: pack codes → the
    /// raw blob → `wv_entropy_unpack` → `wv_dequant` recovers exactly those codes. This is the
    /// trickiest encoder piece; gated against the real decode path at the retail bit width 11.
    #[test]
    fn entropy_packer_round_trips_through_the_decoder() {
        let bw = 11u32;
        let block_size = 8usize;
        let cases: [[u32; 8]; 3] = [
            [0, 5, 100, 2047, 1024, 512, 3, 88],
            [2047, 2047, 0, 0, 1, 2046, 1023, 1024],
            [1, 2, 4, 8, 16, 32, 64, 128],
        ];
        for (ci, codes) in cases.iter().enumerate() {
            let mut blob = pack_block_all_present(codes, bw, &[]);
            // The decoder reads via 16-bit words and over-reads the final partial word; in the real
            // block-contiguous layout the next DOF's bytes follow, so pad a standalone blob.
            blob.extend_from_slice(&[0u8; 4]);
            let budget = wv_bit_budget(block_size, bw, 0);
            let (stream, _is_fill) = wv_entropy_unpack(&blob, 0, bw, 0, 0, budget);
            // Decode with mult=1, off=0 so the recovered float IS (code + 0.5) · 2^-bw.
            let out = wv_dequant(&stream, bw, 0, 1.0, 0.0, block_size);
            let scale = 2f32.powi(-(bw as i32));
            for i in 0..block_size {
                let want = (codes[i] as f32 + 0.5) * scale;
                let d = (out[i] - want).abs();
                assert!(
                    d < 1e-6,
                    "case {ci} code {i}: recovered {} want {} (Δ{d:.2e}) — packer/decoder mismatch",
                    out[i],
                    want
                );
            }
        }
    }

    /// THE WAVELET CODEC CAPSTONE: encode a block through all three Rust stages (transform →
    /// quantize → all-present pack), then decode it through the REAL decoder (entropy → dequant →
    /// inverse), and recover the source within quantization error. This proves the complete wavelet
    /// codec works in native Rust with no Havok DLL in the loop.
    #[test]
    fn full_block_codec_round_trips_end_to_end() {
        let bw = 11u32;
        let cases: [[f32; 8]; 3] = [
            [0.10, 0.15, 0.20, 0.18, 0.12, 0.05, -0.10, -0.20],
            [1.0, 1.02, 1.05, 1.03, 0.98, 0.95, 0.9, 0.88],
            [-2.0, -1.5, 0.0, 1.5, 2.0, 1.0, 0.0, -1.0],
        ];
        for (ci, samples) in cases.iter().enumerate() {
            // ENCODE (Rust)
            let coeffs = forward_wavelet_8(samples);
            let (codes, mult, off) = forward_quantize(&coeffs, bw, 0);
            let mut blob = pack_block_all_present(&codes, bw, &[]);
            blob.extend_from_slice(&[0u8; 4]); // standalone-block padding for the decoder's word over-read
            // DECODE (the verified decoder path)
            let budget = wv_bit_budget(8, bw, 0);
            let (stream, _) = wv_entropy_unpack(&blob, 0, bw, 0, 0, budget);
            let recon = wv_dequant(&stream, bw, 0, mult, off, 8);
            let out = wv_inverse(&recon, 8).unwrap();
            for i in 0..8 {
                let d = (out[i] - samples[i]).abs();
                assert!(d < 2e-3, "case {ci} dof {i}: end-to-end codec drift {d:.3e}");
            }
        }
    }

    /// The StaticMask encode/decode pair must invert: build a mask from group types + dynamic
    /// flags, and the decoder's dynamic-DOF reader must recover exactly those flags. Covers all-
    /// dynamic (the simplest encoder target), mixed, and static/identity groups.
    #[test]
    fn static_mask_round_trips() {
        use MaskGroup::*;
        // (pos, rot, scale, dynamic[10]) cases → encode → decode dynamic → must match the Mixed
        // groups' flags exactly (static/identity groups contribute no dynamic DOFs).
        let cases: &[(MaskGroup, MaskGroup, MaskGroup, [bool; 10])] = &[
            // all components dynamic (every group Mixed, all bits set) — the simplest encoding.
            (Mixed, Mixed, Mixed, [true; 10]),
            // rotation-only animated; translation constant, scale identity.
            (
                AllStatic,
                Mixed,
                Identity,
                [false, false, false, true, true, true, true, false, false, false],
            ),
            // mixed within a group: tx,tz dynamic, ty static.
            (
                Mixed,
                AllStatic,
                AllStatic,
                [true, false, true, false, false, false, false, false, false, false],
            ),
        ];
        for (pi, &(p, r, s, dynflags)) in cases.iter().enumerate() {
            let mask = encode_static_mask(p, r, s, &dynflags);
            let decoded = static_mask_dynamic(mask);
            // A component can only be reported dynamic if its group is Mixed; compare on that basis.
            let mut want = [false; 10];
            if p == Mixed {
                for c in 0..3 {
                    want[c] = dynflags[c];
                }
            }
            if r == Mixed {
                for c in 3..7 {
                    want[c] = dynflags[c];
                }
            }
            if s == Mixed {
                for c in 7..10 {
                    want[c] = dynflags[c];
                }
            }
            assert_eq!(decoded, want, "case {pi}: mask 0x{mask:04X} dynamic-DOF mismatch");
        }
    }

    /// A full multi-block DOF must round-trip: `encode_dof` (all blocks, one quantizer) → decode
    /// each block through the real decoder (entropy → dequant with the per-DOF mult/off → inverse)
    /// → recover the per-frame values within quantization error. This is the heart of the full-clip
    /// encode — a whole animated curve rebuilt in native Rust.
    #[test]
    fn full_dof_encode_round_trips() {
        let bw = 11u32;
        let bs = 8usize;
        // 20 frames = 3 blocks (last partial), a smooth-ish animated curve.
        let frames: Vec<f32> = (0..20).map(|i| (i as f32 * 0.3).sin() * 0.5 + 0.1).collect();
        let (blocks, mult, off) = encode_dof(&frames, bs, bw);
        assert_eq!(blocks.len(), 3);
        let budget = wv_bit_budget(bs, bw, 0);
        let mut recovered: Vec<f32> = Vec::new();
        for blob in &blocks {
            let mut b = blob.clone();
            b.extend_from_slice(&[0u8; 4]); // standalone-block padding for the decoder's word over-read
            let (stream, _) = wv_entropy_unpack(&b, 0, bw, 0, 0, budget);
            let coeffs = wv_dequant(&stream, bw, 0, mult, off, bs);
            recovered.extend_from_slice(&wv_inverse(&coeffs, bs).unwrap());
        }
        for i in 0..frames.len() {
            let d = (recovered[i] - frames[i]).abs();
            assert!(d < 3e-3, "frame {i}: DOF round-trip drift {d:.3e}");
        }
    }

    /// THE FULL-CLIP CAPSTONE: encode a whole synthetic clip (multi-track, multi-block, animated +
    /// constant components) into a native wavelet struct+dataBuffer, then decode it straight back
    /// through the REAL `decode_wavelet` and recover every per-frame transform within quant error.
    /// This proves the complete wavelet encoder — a clip built from source in native Rust that the
    /// decoder reads correctly. (The packfile wrapping is separately proven byte-exact.)
    #[test]
    fn full_clip_encode_round_trips_through_decoder() {
        let n_tt = 3usize;
        let n_poses = 20usize;
        let mut frames: Vec<Vec<QsTransform>> = Vec::with_capacity(n_poses);
        for f in 0..n_poses {
            let mut track = Vec::with_capacity(n_tt);
            for t in 0..n_tt {
                let p = f as f32 * 0.12 + t as f32 * 0.7;
                track.push(QsTransform {
                    translation: [p.sin() * 0.5, (p * 1.3).cos() * 0.3, 0.2], // z constant
                    rotation: [(p * 0.2).sin() * 0.1, (p * 0.15).cos() * 0.08, 0.0, 0.99],
                    scale: [1.0, 1.0, 1.0], // constant
                });
            }
            frames.push(track);
        }
        let encoded = encode_wavelet_struct(&frames, 0.66);
        let decoded = decode_wavelet(&encoded).expect("decode the Rust-encoded clip");
        assert_eq!(decoded.n_tt, n_tt);
        assert_eq!(decoded.n_poses, n_poses);
        for f in 0..n_poses {
            // the sampler at pose f's own time (fraction 0)
            let pose = decoded.dofs.sample(0.66 * f as f32 / (n_poses - 1) as f32, 0.66, n_poses as u32, n_tt);
            for t in 0..n_tt {
                let a = &frames[f][t];
                let b = &pose[t];
                for k in 0..3 {
                    assert!(
                        (a.translation[k] - b.translation[k]).abs() < 5e-3,
                        "f{f} t{t} trans[{k}]: {} vs {}",
                        a.translation[k],
                        b.translation[k]
                    );
                    assert!((a.scale[k] - b.scale[k]).abs() < 5e-3, "f{f} t{t} scale[{k}]");
                }
                // Quaternion x,y,z (w is decoder-recomputed via the sentinel path).
                for k in 0..3 {
                    assert!(
                        (a.rotation[k] - b.rotation[k]).abs() < 5e-3,
                        "f{f} t{t} rot[{k}]: {} vs {}",
                        a.rotation[k],
                        b.rotation[k]
                    );
                }
            }
        }
    }

    /// Parse `__classnames__` records (signature, name) — the fixed 30-class set an anim packfile
    /// carries, read from the oracle fixture for the integration test.
    fn parse_cn(body: &[u8]) -> Vec<(u32, String)> {
        let mut out = Vec::new();
        let mut p = 0;
        while p + 4 <= body.len() {
            let sig = u32::from_le_bytes([body[p], body[p + 1], body[p + 2], body[p + 3]]);
            if sig == 0xFFFF_FFFF {
                break;
            }
            p += 5; // sig + 0x09 separator
            let start = p;
            while p < body.len() && body[p] != 0 {
                p += 1;
            }
            out.push((sig, String::from_utf8_lossy(&body[start..p]).into_owned()));
            p += 1;
        }
        out
    }

    /// THE FULL INTEGRATION GATE: compose the encoder + serializer — encode a clip, wrap the wavelet
    /// object in a 48-byte `hkaAnimationContainer` and a full Havok packfile via `write_packfile`
    /// (with the exact oracle fixups) — then decode the WHOLE thing through the public `parse_anim`.
    /// If this passes, `frames → native Rust packfile → parse_anim` works with ZERO DLL in the loop.
    #[test]
    fn full_encode_to_packfile_decodes_via_parse_anim() {
        use crate::havok_write::{write_packfile, DataSection};
        let n_tt = 4usize;
        let n_poses = 24usize;
        let mut frames: Vec<Vec<QsTransform>> = Vec::with_capacity(n_poses);
        for f in 0..n_poses {
            let mut track = Vec::with_capacity(n_tt);
            for t in 0..n_tt {
                let p = f as f32 * 0.1 + t as f32 * 0.5;
                track.push(QsTransform {
                    translation: [p.sin() * 0.4, (p * 1.1).cos() * 0.25, 0.15],
                    rotation: [(p * 0.2).sin() * 0.12, (p * 0.13).cos() * 0.05, 0.0, 0.98],
                    scale: [1.0, 1.0, 1.0],
                });
            }
            frames.push(track);
        }
        let dur = 0.8f32;
        let wavelet = encode_wavelet_struct(&frames, dur);

        // data object body: 48-byte container + 16-byte array storage (all zero except
        // m_animations.m_size@0xC = 1), then the wavelet object @0x40; padded to 16.
        let mut body = vec![0u8; 0x40];
        body[0x0C] = 1;
        body.extend_from_slice(&wavelet);
        while body.len() % 16 != 0 {
            body.push(0);
        }

        let oracle: &[u8] = include_bytes!("../tests/fixtures/havok_anim_orig8720.bin");
        let classes = parse_cn(&oracle[0xD0..0x390]);
        let refs: Vec<(u32, &str)> = classes.iter().map(|(s, n)| (*s, n.as_str())).collect();
        let data = DataSection {
            body,
            local: vec![(0x08, 0x30), (0x98, 0xA0)],
            global: vec![(0x30, 2, 0x40)],
            virt: vec![(0x00, 0, 0x272), (0x40, 0, 0x1B8)],
        };
        let packfile = write_packfile(&refs, 0x272, &data);

        let clip = parse_anim(&packfile).expect("parse_anim must read the Rust-built packfile");
        assert_eq!(clip.num_tracks, n_tt, "track count");
        assert_eq!(clip.num_frames, n_poses, "frame count");
        for f in 0..n_poses {
            let t = dur * f as f32 / (n_poses - 1) as f32;
            let sampled = clip.sample_local(t);
            for tr in 0..n_tt {
                let a = &frames[f][tr];
                let b = &sampled[tr];
                for k in 0..3 {
                    assert!(
                        (a.translation[k] - b.translation[k]).abs() < 1e-2,
                        "f{f} tr{tr} trans[{k}]: {} vs {}",
                        a.translation[k],
                        b.translation[k]
                    );
                    assert!((a.scale[k] - b.scale[k]).abs() < 1e-2, "f{f} tr{tr} scale[{k}]");
                }
            }
        }
    }

    #[inline]
    fn qlen(q: [f32; 4]) -> f32 {
        (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt()
    }

    /// KS-750 motorcycle wavelet fixture (retail PC, LE): one
    /// `hkaWaveletSkeletalAnimation`, 60 transform tracks, ~0.968 s, 30 poses,
    /// blockSize 8, all bit-widths 11. This exercises the real LtSampleWave
    /// decoder end-to-end (header + every block decompressed + assembled). The
    /// numeric oracle lives in the vz.wad gate test below (`wavelet_gate_*`);
    /// here we only assert the structural invariants the honest decoder
    /// guarantees (no `hk_anim/wavelet.py` goldens — that decoder was WRONG).
    #[test]
    fn ks750_anim_wavelet_decodes() {
        let buf: &[u8] = include_bytes!("../tests/fixtures/anim_ks750_le.bin");
        let clip = parse_anim(buf).expect("parse anim");

        assert_eq!(clip.anim_type, AnimType::Wavelet, "wavelet-compressed clip");
        assert!(clip.decoded, "wavelet frames must be reconstructed");
        assert_eq!(clip.num_tracks, 60);
        assert_eq!(clip.num_frames, 30);
        assert!(
            (clip.duration - 0.967_633_4).abs() < 1e-3,
            "duration = {}",
            clip.duration
        );

        // Every reconstructed value is finite (no decode-pointer overrun / NaN), at every pose's time.
        for f in 0..clip.num_frames {
            let pose = clip.sample_local(clip.duration * f as f32 / (clip.num_frames - 1) as f32);
            for (tr, q) in pose.iter().enumerate() {
                for c in q
                    .translation
                    .iter()
                    .chain(q.rotation.iter())
                    .chain(q.scale.iter())
                {
                    assert!(c.is_finite(), "f{f}t{tr} non-finite {c}");
                }
            }
        }

        // sample_local yields one transform per track and is finite everywhere.
        let pose = clip.sample_local(0.0);
        assert_eq!(pose.len(), clip.num_tracks);
        let mid = clip.sample_local(clip.duration * 0.5);
        assert_eq!(mid.len(), clip.num_tracks);
    }

    /// GATE (project lead): decode the exact vz.wad clip captured live
    /// (name-hash 0x24F8C8E6, vz.wad block 3362 — duration 3.3366 s, 101 poses,
    /// 64 transform tracks, blockSize 8, 322 dynamic DOF) and reproduce
    /// `tests/fixtures/wavelet_live_oracle.md`'s param_4 output buffer.
    ///
    /// The capture's `param_2 = 1.496` is a TIME in seconds; FUN_009f0ee0 maps it
    /// to `g = (numPoses-1)*time/duration = 100*1.496/3.3366 = 44.83` → frame 45,
    /// frac ≈ -0.166 (verified against the 2.5673 s live capture, whose
    /// StDecompressW input is reproduced to 246/246 in `wavelet_decompress.rs`).
    ///
    /// Runs only when the clip fixture is present (dumped out-of-band from
    /// vz.wad); otherwise it no-ops so CI without the retail WAD stays green.
    #[test]
    fn wavelet_gate_oracle_clip_frame_1_496() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/oracle_clip.bin"
        );
        let Ok(buf) = std::fs::read(path) else {
            eprintln!("skip: {path} not present (dump from vz.wad block 3362)");
            return;
        };
        let clip = parse_anim(&buf).expect("parse oracle clip");
        assert_eq!(clip.anim_type, AnimType::Wavelet);
        assert!(clip.decoded);
        assert_eq!(clip.num_frames, 101);
        assert_eq!(clip.num_tracks, 64, "64 mask entries (61 xform + 3 float)");
        assert!(
            (clip.duration - 3.3366).abs() < 1e-3,
            "dur = {}",
            clip.duration
        );

        // FUN_009f0ee0 maps time 1.496 s onto the [0, numPoses-1] frame timeline.
        let pose = clip.sample_local(1.496);

        // track 0 — identity.
        let t0 = pose[0];
        assert!(
            t0.translation.iter().all(|c| c.abs() < 1e-3),
            "t0 T {:?}",
            t0.translation
        );
        assert!(
            (t0.rotation[3] - 1.0).abs() < 1e-3 && t0.rotation[..3].iter().all(|c| c.abs() < 1e-3),
            "t0 R {:?}",
            t0.rotation
        );
        assert!(
            t0.scale.iter().all(|s| (s - 1.0).abs() < 1e-3),
            "t0 S {:?}",
            t0.scale
        );

        // Full-buffer check: compare the rotation quaternion of every track to the
        // captured oracle output buffer and report the exact match count. The
        // oracle was captured at frame 45 (time-based); a per-track slerp of the
        // two bracketing decoded frames reproduces the rotations.
        let ob = oracle_output_buffer();
        let mut ok = 0usize;
        let mut mism: Vec<usize> = Vec::new();
        for t in 0..clip.num_tracks {
            let o = t * 48;
            let orr = [
                f32_le(&ob, o + 16),
                f32_le(&ob, o + 20),
                f32_le(&ob, o + 24),
                f32_le(&ob, o + 28),
            ];
            let close = (0..4).all(|i| (pose[t].rotation[i] - orr[i]).abs() < 3e-3);
            if close {
                ok += 1;
            } else {
                mism.push(t);
            }
        }
        eprintln!(
            "oracle-clip rotations: {}/{} tracks within 3e-3; mismatched tracks: {:?}",
            ok, clip.num_tracks, mism
        );
        // Time-based sampling (frame 45) + the corrected mult/addend, entropy
        // advance (present-count), and 0.0 dequant bias reproduce every rotation
        // track of the captured oracle. (The 2.5673 s live capture validates the
        // decoder even more tightly: stage-1 246/246 in wavelet_decompress.rs,
        // stage-2 660/660 in wavelet_recompose.rs.)
        assert_eq!(
            ok, clip.num_tracks,
            "all rotation tracks must match (see stderr)"
        );
    }

    /// The captured `param_4` output buffer (64 × 48-byte hkQsTransform, 3072 B)
    /// from `wavelet_live_oracle.md`, as raw little-endian bytes.
    fn oracle_output_buffer() -> Vec<u8> {
        let md = include_str!("../tests/fixtures/wavelet_live_oracle.md");
        let start = md
            .find("Full raw output buffer")
            .expect("oracle buffer header");
        let after = &md[start..];
        let b = after.find("```").expect("open fence") + 3;
        let e = after[b..].find("```").expect("close fence");
        let hex: String = after[b..b + e]
            .chars()
            .filter(|c| c.is_ascii_hexdigit())
            .collect();
        (0..hex.len() / 2)
            .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
            .collect()
    }

    /// Synthetic interleaved clip: verifies the *decode + sample* path end to
    /// end (this is the path the engine actually consumes for uncompressed
    /// clips). Two frames, two tracks; frame 0 = identity, frame 1 rotated 90°
    /// about Y on track 0 and translated on track 1. Sampling the midpoint must
    /// interpolate.
    #[test]
    fn interleaved_sampling_interpolates() {
        let clip = synthetic_interleaved();
        assert!(clip.decoded);
        assert_eq!(clip.num_tracks, 2);
        assert_eq!(clip.num_frames, 2);

        let f0 = clip.sample_local(0.0);
        assert_eq!(f0[0].rotation, [0.0, 0.0, 0.0, 1.0]);

        let mid = clip.sample_local(clip.duration * 0.5);
        // Track 0 rotation slerps to ~45° about Y: y≈sin(22.5°)=0.3827, w≈0.9239.
        assert!(
            (mid[0].rotation[1] - 0.3827).abs() < 1e-2,
            "y = {}",
            mid[0].rotation[1]
        );
        assert!((qlen(mid[0].rotation) - 1.0).abs() < 1e-3);
        // Track 1 translation lerps halfway.
        assert!(
            (mid[1].translation[0] - 0.5).abs() < 1e-4,
            "tx = {}",
            mid[1].translation[0]
        );
        // Midpoint differs from frame 0.
        assert_ne!(mid[0].rotation, f0[0].rotation);
    }

    /// Build an `AnimClip` directly (bypassing the packfile) to exercise the
    /// interpolation math without needing an interleaved fixture on disk.
    fn synthetic_interleaved() -> AnimClip {
        let s = std::f32::consts::FRAC_1_SQRT_2; // sin/cos 45°
        let ident = QsTransform::IDENTITY;
        let rot_y_90 = QsTransform {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, s, 0.0, s], // 90° about +Y
            scale: [1.0, 1.0, 1.0],
        };
        let trans_x1 = QsTransform {
            translation: [1.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        };
        // frame-major [f0t0, f0t1, f1t0, f1t1]
        let frames = vec![ident, ident, rot_y_90, trans_x1];
        AnimClip {
            anim_type: AnimType::Interleaved,
            duration: 1.0,
            num_tracks: 2,
            num_frames: 2,
            track_to_bone: Vec::new(),
            decoded: true,
            frames,
            dofs: None,
        }
    }
}

// Wavelet-clip perturbation passes (freeze / replace) -- decompressed-block
// in-place edits. Consolidated here from the old anim_patch::perturb module so
// W_OFF_* live in one place. `pub` surface: freeze_clip / replace_clip /
// ZeroedRange (via `mercs2_formats::anim::perturb::*`).
pub mod perturb {
    use super::{u32_le, f32_le, W_OFF_ANIM_TYPE, W_OFF_DURATION, W_OFF_NUM_TT,
                W_OFF_BLOCK_SIZE, W_OFF_QUANT_DATA_IDX, WAVELET_STRUCT_SIZE};

    const W_OFF_QUANT_DATA_SIZE: usize = 84;
    const HAVOK_MAGIC: [u8; 8] = [0x57, 0xe0, 0xe0, 0x57, 0x10, 0xc0, 0xc0, 0x10];

    fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
        if needle.is_empty() || hay.len() < needle.len() { return None; }
        hay.windows(needle.len()).position(|w| w == needle)
    }

    fn find_wavelet_struct_wide(pk: &[u8]) -> Option<usize> {
        if pk.len() < WAVELET_STRUCT_SIZE { return None; }
        let limit = pk.len() - WAVELET_STRUCT_SIZE;
        let mut off = 0usize;
        while off < limit {
            if u32_le(pk, off + W_OFF_ANIM_TYPE) != 3 { off += 4; continue; }
            let d = f32_le(pk, off + W_OFF_DURATION);
            if !(d.is_finite() && (0.001..=600.0).contains(&d)) { off += 4; continue; }
            let ntt = u32_le(pk, off + W_OFF_NUM_TT);
            if !(1..=500).contains(&ntt) { off += 4; continue; }
            let bs = u32_le(pk, off + W_OFF_BLOCK_SIZE);
            if !matches!(bs, 2 | 4 | 8 | 16 | 32 | 64) { off += 4; continue; }
            return Some(off);
        }
        None
    }

    #[derive(Debug, Clone, Copy)]
    pub struct ZeroedRange {
        pub name_hash: u32,
        pub start: usize,
        pub len: usize,
    }

    pub fn freeze_clip(
        block: &mut [u8],
        name_hash: u32,
        havok_offset: usize,
        clip_end: usize,
    ) -> Option<ZeroedRange> {
        if havok_offset >= block.len() { return None; }
        let end = clip_end.min(block.len());
        if end <= havok_offset { return None; }
        let scan_base = find_sub(&block[havok_offset..end], &HAVOK_MAGIC)
            .map(|rel| havok_offset + rel).unwrap_or(havok_offset);
        let pk = &block[scan_base..end];
        let so = find_wavelet_struct_wide(pk)?;
        let qd_idx = u32_le(pk, so + W_OFF_QUANT_DATA_IDX) as usize;
        let qd_size = u32_le(pk, so + W_OFF_QUANT_DATA_SIZE) as usize;
        if qd_size == 0 { return None; }
        let db = so + WAVELET_STRUCT_SIZE;
        let start_abs = scan_base + db + qd_idx;
        let end_abs = start_abs.checked_add(qd_size)?;
        if end_abs > block.len() { return None; }
        for byte in &mut block[start_abs..end_abs] { *byte = 0; }
        Some(ZeroedRange { name_hash, start: start_abs, len: qd_size })
    }

    pub fn replace_clip(
        block: &mut [u8],
        havok_offset: usize,
        clip_end: usize,
        new_pk: &[u8],
    ) -> Result<usize, String> {
        let end = clip_end.min(block.len());
        if havok_offset >= end { return Err("clip region is empty".into()); }
        let region = end - havok_offset;
        if new_pk.len() > region {
            return Err(format!(
                "replacement packfile is {} B but the clip region is only {} B",
                new_pk.len(), region
            ));
        }
        block[havok_offset..havok_offset + new_pk.len()].copy_from_slice(new_pk);
        Ok(new_pk.len())
    }
}
