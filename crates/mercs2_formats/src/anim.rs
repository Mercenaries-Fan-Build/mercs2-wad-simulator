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
        // A one-frame clip: the exe blends frame 0 with the words past the array (frame 1),
        // weighted by frac 0 (g = 0), so any finite value gives frame 0 normalised; zeros
        // stand in for them (a retail overread, catalogued in the notes).
        let next = |t: usize| if f + 1 < self.num_frames { self.frame(f + 1, t) } else { QsTransform { translation: [0.0; 3], rotation: [0.0; 4], scale: [0.0; 3] } };
        (0..self.num_tracks).map(|t| blend_interleaved(&self.frame(f, t), &next(t), frac)).collect()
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
// decomp text. Numeric gate: `tests/anim_sample_retail.rs`.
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
/// (the tables the function copies from `0xB6B8F0..0xB6B9EC`).
///
/// Other block sizes: the 8-wide multiply runs for every size, so a block below 8
/// (or one the doubling loop at 0x9FED65 does not land on exactly) writes past
/// its DOF's slots and, for the last DOF, past the block buffer: an error. A
/// power of two above 8 runs the exe's lifting passes (FUN_009fe250 /
/// FUN_009fe180 / FUN_009fe4b0, from 0x9FED65), which are not ported: an error
/// that says so. No shipped clip has a block size other than 8.
fn wv_inverse(c: &[f32], block_size: usize) -> Result<Vec<f32>, String> {
    if block_size != 8 {
        return Err(if block_size > 8 && block_size.is_power_of_two() {
            format!("wavelet block size {block_size}: the lifting passes of FUN_009fe5b0 (0x9FED65) are not ported")
        } else {
            format!("wavelet block size {block_size}: FUN_009fe5b0's 8-wide inverse writes past the block buffer")
        });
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
///
/// `blob` starts at the animation object, which the exe reads as it is: any
/// duration (0 gives an infinite or NaN `g` in [`frame_and_frac`]) and any track
/// count are sampled. Errors are the cases where the exe faults or reads past
/// its buffers (`docs/fixpack/retail_defects_found_by_port.md` in the notes).
fn decode_wavelet(blob: &[u8]) -> Result<WaveletDecoded, String> {
    let so = 0;
    if blob.len() < WAVELET_STRUCT_SIZE {
        return Err(format!("wavelet animation: {} bytes, the object is {WAVELET_STRUCT_SIZE}", blob.len()));
    }
    let dur = f32_le(blob, so + W_OFF_DURATION);
    let n_tt = u32_le(blob, so + W_OFF_NUM_TT) as usize;
    let n_ft = u32_le(blob, so + W_OFF_NUM_FT) as usize;
    let n_poses = u32_le(blob, so + W_OFF_NUM_POSES) as usize;
    let block_size = u32_le(blob, so + W_OFF_BLOCK_SIZE) as usize;
    // block size 0: `div edi` at 0x9F5C06 (the block of a frame) divides by zero
    if block_size == 0 {
        return Err("wavelet animation: block size 0 (0x9F5C06 divides by it)".into());
    }
    // no poses: FUN_009f0ee0's clamp becomes 0xFFFFFFFE, so a positive time selects a block
    // far past the block index and the data buffer
    if n_poses == 0 {
        return Err("wavelet animation: 0 poses (0x9F0EE0 clamps to frame 0xFFFFFFFE; the block read runs past the data)".into());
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

    // Block index (byte offset of each block's quant data). FUN_009f5b90 reads
    // entry `frame / blockSize` (0x9F5C14) without checking it against the
    // index's stored size (+0x4C): an index shorter than the block count reads
    // the next section's bytes as offsets, inside the data buffer, as here.
    let n_blocks = (n_poses + block_size - 1) / block_size;
    let data_end = db + u32_le(blob, so + 0x5C) as usize;
    let block_off: Vec<usize> = (0..n_blocks)
        .map(|i| {
            let o = db + bi_idx + i * 4;
            if o + 4 > data_end.min(blob.len()) {
                return Err(format!("wavelet animation: block {i}'s offset at data +0x{:X} is past the data buffer ({bi_size} entries stored)", bi_idx + i * 4));
            }
            Ok(u32_le(blob, o) as usize)
        })
        .collect::<Result<_, String>>()?;
    let qd_base = db + qd_idx;

    // StRecomposeW (0x9FB870) takes as many dynamic values as the masks select; more
    // than the numD the sampler decoded reads past the blend buffer. Fewer leave the
    // rest unread.
    if dynamic_dof_count(&masks, n_tt) > num_d {
        return Err(format!("wavelet animation: the static masks select {} dynamic DOFs; numD is {num_d} (StRecomposeW reads past the blend buffer)", dynamic_dof_count(&masks, n_tt)));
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
            // `entropy_unpack_matches_the_exe_byte_for_byte`). Width 0 faults: FUN_009ff120
            // divides by it (`div dword [ebp]` at 0x9FF145). Above 16 the exe's general
            // paths keep a 16-bit mask and byte-wide bit counters (0x9FF188, 0x9FF2BD); that
            // behaviour is not ported. No shipped clip has either.
            if bwd == 0 {
                return Err(format!("wavelet animation: DOF {d} has bit width 0 (FUN_009ff120 divides by it at 0x9FF145)"));
            }
            if bwd > 16 {
                return Err(format!("wavelet animation: DOF {d} has bit width {bwd}: FUN_009ff120 / FUN_009fdd50 above 16 bits are not ported"));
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

/// The number of dynamic DOFs StRecomposeW reads for `masks` (`n_tt` transform tracks, then the
/// float tracks): every selector bit set in a transform group that is not the identity (type 2),
/// and every float track whose mask is 0 (0x9FBB17).
fn dynamic_dof_count(masks: &[u16], n_tt: usize) -> usize {
    let floats = masks.iter().skip(n_tt).filter(|&&m| m == 0).count();
    floats + masks
        .iter()
        .take(n_tt)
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
        .sum::<usize>()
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
const D_OFF_STATIC_MASK_IDX: usize = 0x48;
const D_OFF_STATIC_DOFS_IDX: usize = 0x50;
const D_OFF_TOTAL_BLOCK_SIZE: usize = 0x58;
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
/// Block `b` starts at `b · totalBlockSize` whatever its DOF chunks add up to, as in the exe. Errors
/// are the cases where the exe faults or reads past its buffers.
fn decode_delta(blob: &[u8], obj: usize, duration: f32, n_tt: usize, n_ft: usize) -> Result<WaveletDecoded, String> {
    let rd = |o: usize| -> Result<u32, String> {
        blob.get(obj + o..obj + o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or_else(|| format!("delta header past the packfile at +0x{o:X}"))
    };
    let n_poses = rd(D_OFF_NUM_POSES)? as usize;
    let block_size = rd(D_OFF_BLOCK_SIZE)? as usize;
    let preserved = *blob.get(obj + D_OFF_PRESERVED).ok_or("delta header truncated")? as usize;
    let num_d = rd(D_OFF_NUM_D)? as usize;
    let (offset_idx, scale_idx, bw_idx) = (rd(D_OFF_OFFSET_IDX)? as usize, rd(D_OFF_SCALE_IDX)? as usize, rd(D_OFF_BW_IDX)? as usize);
    let quant_idx = rd(D_OFF_QUANT_IDX)? as usize;
    let (sm_idx, sd_idx) = (rd(D_OFF_STATIC_MASK_IDX)? as usize, rd(D_OFF_STATIC_DOFS_IDX)? as usize);
    let total_block = rd(D_OFF_TOTAL_BLOCK_SIZE)? as usize;
    let data_size = rd(D_OFF_DATA_SIZE)? as usize;
    if n_poses == 0 || block_size == 0 {
        return Err(format!("delta clip with {n_poses} poses and block size {block_size} (FUN_009f0ee0 / the block division fault on it)"));
    }
    let db = obj + DELTA_STRUCT_SIZE;
    if db + data_size > blob.len() {
        return Err(format!("delta data ({data_size} B) runs past the packfile"));
    }
    let masks: Vec<u16> = (0..n_tt + n_ft)
        .map(|i| {
            let o = db + sm_idx + i * 2;
            u16::from_le_bytes([blob[o], blob[o + 1]])
        })
        .collect();
    if dynamic_dof_count(&masks, n_tt) > num_d {
        return Err(format!("the static masks select {} dynamic DOFs; numD is {num_d} (StRecomposeW reads past the blend buffer)", dynamic_dof_count(&masks, n_tt)));
    }
    let mult: Vec<f32> = (0..num_d).map(|k| f32_le(blob, db + scale_idx + k * 4)).collect();
    let addend: Vec<f32> = (0..num_d).map(|k| f32_le(blob, db + offset_idx + k * 4)).collect();
    let bw: Vec<u32> = (0..num_d).map(|k| blob[db + bw_idx + k] as u32).collect();
    let n_blocks = n_poses.div_ceil(block_size);
    let mut values: Vec<Vec<f32>> = vec![Vec::with_capacity(n_blocks * block_size); num_d];
    for b in 0..n_blocks {
        let count = block_size.min(n_poses - b * block_size);
        let mut p = db + quant_idx + b * total_block;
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
    }
    Ok(WaveletDecoded { duration, n_tt, n_poses, dofs: DofClip::new(blob, masks, n_tt, db + sd_idx, block_size, values)? })
}

/// The fields of a `hkaInterleavedUncompressedAnimation` its samplers read (offsets from the object).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InterleavedHeader {
    /// `+0x0C`, the clip length in seconds.
    pub duration: f32,
    /// `+0x10`, `m_numberOfTransformTracks`.
    pub num_transform_tracks: i32,
    /// `+0x14`, `m_numberOfFloatTracks`.
    pub num_float_tracks: i32,
    /// `+0x24`, the address of the transforms array.
    pub transforms: u32,
    /// `+0x28`, the number of `hkQsTransform`s in it.
    pub transform_count: i32,
    /// `+0x2C`, the address of the floats array.
    pub floats: u32,
    /// `+0x30`, the number of floats in it.
    pub float_count: i32,
}

/// What FUN_009f11b0 writes into its structure: `+4` is 0x40; `+0xC` and `+0x10` the frame's
/// transforms (address and byte size, two frames' worth) when there are transform tracks; then the
/// floats part (the aligned address of the frame's floats, the rounded size and the low four bits
/// of the address as a byte) after the transforms part, or at `+0xC` when there are none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InterleavedPoseSpans {
    pub header_size: u32,
    pub transforms: Option<(u32, u32)>,
    pub floats: Option<DeltaBlockSpan>,
}

/// One track of the sampler FUN_009f1270 writes: twelve floats (the `hkQsTransform`'s three vectors
/// with their `w` lanes).
pub type TrackLanes = [f32; 12];

impl InterleavedHeader {
    /// FUN_009f0f80, the number of frames (the animation's vtable slot 7, which FUN_009f0ee0 calls):
    /// the transform count divided by the transform tracks, or, with no transform tracks, the float
    /// count divided by the float tracks (signed `idiv`). `None` where it faults.
    pub fn frame_count(&self) -> Option<i32> {
        if self.num_transform_tracks != 0 {
            self.transform_count.checked_div(self.num_transform_tracks)
        } else {
            self.float_count.checked_div(self.num_float_tracks)
        }
    }

    /// The frame and fraction of `time` ([`frame_and_frac`] over [`Self::frame_count`]).
    fn frame_at(&self, time: f32) -> Option<(u32, f32)> {
        Some(frame_and_frac(time, self.duration, self.frame_count()? as u32))
    }

    /// FUN_009f11b0, where the samples for `time` lie: see [`InterleavedPoseSpans`]. The exe also
    /// writes the object's address at `+0` of the structure. `None` where [`Self::frame_count`] faults.
    pub fn pose_spans(&self, time: f32) -> Option<InterleavedPoseSpans> {
        let (frame, _) = self.frame_at(time)?;
        let frame = frame as i32;
        let mut transforms = None;
        if self.num_transform_tracks > 0 {
            transforms = Some((
                self.num_transform_tracks.wrapping_mul(frame).wrapping_mul(0x30).wrapping_add(self.transforms as i32) as u32,
                (self.num_transform_tracks.wrapping_mul(0x60)) as u32,
            ));
        }
        let mut floats = None;
        if self.num_float_tracks > 0 {
            let at = self.floats.wrapping_add((self.num_float_tracks.wrapping_mul(frame).wrapping_mul(4)) as u32);
            let low = (at & 0xF) as u8;
            floats = Some(DeltaBlockSpan {
                start: at & !0xF,
                size: u32::from(low).wrapping_add(0xF).wrapping_add((self.num_float_tracks as u32).wrapping_mul(8)) & !0xF,
                misalignment: low,
            });
        }
        Some(InterleavedPoseSpans { header_size: 0x40, transforms, floats })
    }

    /// FUN_009f0fd0, the float tracks named by the first `count` of `indices` blended between the two
    /// frames of `time`: `out[i] = f32(v0·w + v1·frac)` with `w = f32(1 - frac)`, `v0` the track's value
    /// in the frame and `v1` in the next. An index below 0 or at or above the float track count leaves
    /// `out[i]` as it is. `floats` is the array at `+0x2C`. `None` where the exe reads or writes past
    /// its buffers (or [`Self::frame_count`] faults).
    pub fn sample_floats(&self, floats: &[f32], time: f32, indices: &[i16], count: u32, out: &mut [f32]) -> Option<()> {
        let (frame, frac) = self.frame_at(time)?;
        let w = f64::from((1.0 - f64::from(frac)) as f32);
        let f = f64::from(frac);
        let n = self.num_float_tracks;
        for i in 0..count as usize {
            let track = i32::from(*indices.get(i)?);
            if track < 0 || track >= n {
                continue;
            }
            // 32-bit address arithmetic: the element index wraps, and so does its byte offset
            let at = n.wrapping_mul(frame as i32).wrapping_add(track);
            let float_at = |e: i32| ((e as u32).wrapping_mul(4) / 4) as usize;
            let v1 = *floats.get(float_at(at.wrapping_add(n)))?;
            let v0 = *floats.get(float_at(at))?;
            *out.get_mut(i)? = (f64::from(v0) * w + f64::from(v1) * f) as f32;
        }
        Some(())
    }

    /// FUN_009f1270, the transform tracks named by the first `count` of `indices` blended between the
    /// two frames of `time` ([`blend_interleaved`] and the two `w` lanes), written to `out[i]`. An index below 0 or at or above
    /// the transform track count leaves `out[i]` as it is. `transforms` is the array at `+0x24`, as floats. `None`
    /// where the exe reads or writes past its buffers (or [`Self::frame_count`] faults).
    pub fn sample_tracks(&self, transforms: &[f32], time: f32, indices: &[i16], count: u32, out: &mut [TrackLanes]) -> Option<()> {
        let (frame, frac) = self.frame_at(time)?;
        let n = self.num_transform_tracks;
        for i in 0..count as usize {
            let track = i32::from(*indices.get(i)?);
            if track < 0 || track >= n {
                continue;
            }
            // 32-bit address arithmetic: the element index wraps, and so does its byte offset (0x30 each)
            let at = n.wrapping_mul(frame as i32).wrapping_add(track);
            let lanes_at = |e: i32| -> Option<TrackLanes> {
                let first = ((e as u32).wrapping_mul(0x30) / 4) as usize;
                transforms.get(first..first.checked_add(12)?)?.try_into().ok()
            };
            let b = lanes_at(at.wrapping_add(n))?;
            let a = lanes_at(at)?;
            // the ten lanes of the transform are [`blend_interleaved`]'s; the two `w` lanes (3 and 11) are
            // the same linear blend `f32(a·w + b·frac)`, `w = f32(1 - frac)`
            let split = |l: &TrackLanes| QsTransform { translation: [l[0], l[1], l[2]], rotation: [l[4], l[5], l[6], l[7]], scale: [l[8], l[9], l[10]] };
            let q = blend_interleaved(&split(&a), &split(&b), frac);
            let w = f64::from((1.0 - f64::from(frac)) as f32);
            let lin_w = |k: usize| (f64::from(a[k]) * w + f64::from(b[k]) * f64::from(frac)) as f32;
            *out.get_mut(i)? = [
                q.translation[0], q.translation[1], q.translation[2], lin_w(3),
                q.rotation[0], q.rotation[1], q.rotation[2], q.rotation[3],
                q.scale[0], q.scale[1], q.scale[2], lin_w(11),
            ];
        }
        Some(())
    }
}

/// FUN_009f1190, how many parts a pose of an interleaved animation has: the header, plus one for
/// transform tracks (`m_numberOfTransformTracks`, +0x10) when there are any, plus one for float
/// tracks (+0x14) when there are any.
pub fn interleaved_pose_part_count(num_transform_tracks: i32, num_float_tracks: i32) -> u32 {
    1 + u32::from(num_transform_tracks > 0) + u32::from(num_float_tracks > 0)
}

/// FUN_009f1250, the byte size of one pose of an interleaved animation: `0x40` for the header,
/// `0x60` per transform track and the float tracks' 4-byte values at 8 bytes each plus 0x1F, rounded
/// down to 16: `((numFloatTracks * 8 + 0x1F) & !0xF) + numTransformTracks * 0x60 + 0x40`
/// (32-bit wrapping).
pub fn interleaved_pose_size(num_transform_tracks: u32, num_float_tracks: u32) -> u32 {
    (num_float_tracks.wrapping_mul(8).wrapping_add(0x1F) & !0xF)
        .wrapping_add(num_transform_tracks.wrapping_mul(0x60))
        .wrapping_add(0x40)
}

/// The fields of a `hkaDeltaCompressedSkeletalAnimation` that locate its blocks in the data buffer
/// (offsets from the object).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeltaBlockLayout {
    /// `+0x24`, the number of poses.
    pub num_poses: u32,
    /// `+0x28`, the poses in one block.
    pub block_size: u32,
    /// `+0x40`, the offset of the quantized data in the data buffer.
    pub quant_idx: u32,
    /// `+0x58`, the byte size of a block.
    pub total_block_size: u32,
    /// `+0x5C`, the byte size of the last block.
    pub last_block_size: u32,
    /// `+0x60`, the address of the data buffer.
    pub data: u32,
}

/// Where a block sits: a 16-byte aligned start, the rounded size and how far the block's own start
/// lies past the aligned one (the three values FUN_009f1f00 writes at `+0`, `+4` and the byte at `+8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeltaBlockSpan {
    pub start: u32,
    pub size: u32,
    pub misalignment: u8,
}

impl DeltaBlockLayout {
    /// FUN_009f1f00, block `index` of `count`: the block starts at
    /// `totalBlockSize * index + data + quantIdx`; the span starts at that rounded down to 16 with
    /// the low four bits as the misalignment, and is `misalignment + size + 15` rounded down to 16 long,
    /// `size` being the last block's size for the last index and the full block's otherwise.
    pub fn block_span(&self, index: u32, count: u32) -> DeltaBlockSpan {
        let at = self.total_block_size.wrapping_mul(index).wrapping_add(self.data).wrapping_add(self.quant_idx);
        let misalignment = (at & 0xF) as u8;
        let size = if index == count.wrapping_sub(1) { self.last_block_size } else { self.total_block_size };
        DeltaBlockSpan {
            start: at & !0xF,
            size: u32::from(misalignment).wrapping_add(size).wrapping_add(0xF) & !0xF,
            misalignment,
        }
    }

    /// The signed `(numPoses - 1 + blockSize) / blockSize` of FUN_009f1f60 and FUN_009f1ff0: the
    /// number of blocks. `None` where `idiv` faults (block size 0, or the quotient overflows).
    fn block_count(&self) -> Option<u32> {
        let n = (self.num_poses as i32).wrapping_sub(1).wrapping_add(self.block_size as i32);
        n.checked_div(self.block_size as i32).map(|q| q as u32)
    }

    /// FUN_009f1ec0, the number of blocks a sample at `time` reads: 4 when its frame is the last of its
    /// block, else 3. `None` where `div` by the block size faults.
    pub fn blocks_read_at(&self, time: f32, duration: f32) -> Option<u32> {
        let (frame, _) = frame_and_frac(time, duration, self.num_poses);
        let rem = frame.checked_rem(self.block_size)?;
        Some(if rem.wrapping_add(1) != self.block_size { 3 } else { 4 })
    }

    /// FUN_009f1ff0, the largest buffer a sample of any frame needs: for every block, the object header
    /// (0x70), the quantized-data offset rounded up to 16, the block's span and, but for the last
    /// block, the next block's span; the largest as a signed 32-bit value. 0 for no blocks, `None` where
    /// the block count's `idiv` faults.
    pub fn max_sample_buffer(&self) -> Option<i32> {
        let count = self.block_count()?;
        let quant = self.quant_idx.wrapping_add(0xF) & !0xF;
        let mut max = 0i32;
        let mut index = 0u32;
        while index < count {
            let mut total = (self.block_span(index, count).size.wrapping_add(quant).wrapping_add(0x70)) as i32;
            if index < count.wrapping_sub(1) {
                total = total.wrapping_add(self.block_span(index + 1, count).size as i32);
            }
            if total > max {
                max = total;
            }
            index += 1;
        }
        Some(max)
    }

    /// FUN_009f1f60, what a sample at `time` reads: the data buffer and the quantized-data offset
    /// rounded up to 16, the span of the block of its frame (`frame / blockSize`) and, when `mode` is
    /// 4, of the block after it (wrapping at the block count). `None` where a division faults. The
    /// exe also writes the object's address at `+0` and 0x70 at `+4` of the structure.
    pub fn sample_spans(&self, time: f32, duration: f32, mode: u32) -> Option<DeltaSampleSpans> {
        let (frame, _) = frame_and_frac(time, duration, self.num_poses);
        let index = frame.checked_div(self.block_size)?;
        let count = self.block_count()?;
        let first = self.block_span(index, count);
        let second = if mode == 4 { Some(self.block_span(index.wrapping_add(1).checked_rem(count)?, count)) } else { None };
        Some(DeltaSampleSpans {
            header_size: 0x70,
            data: self.data,
            quant_start: self.quant_idx.wrapping_add(0xF) & !0xF,
            first,
            second,
        })
    }
}

/// The structure FUN_009f1f60 fills: `+4` 0x70, `+0xC` the data buffer, `+0x10` the aligned
/// quantized-data offset, `+0x18` the first block's span, `+0x24` the second's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeltaSampleSpans {
    pub header_size: u32,
    pub data: u32,
    pub quant_start: u32,
    pub first: DeltaBlockSpan,
    pub second: Option<DeltaBlockSpan>,
}

/// The fields of a `hkaWaveletSkeletalAnimation` (vtable `0xB6AEFC`) that locate its blocks in the data
/// buffer (offsets from the object). The block table, the `u32` array at `data + index_idx` (`+0x48`),
/// is passed to the methods as `offsets`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaveletBlockLayout {
    /// `+0x24`, the number of poses (vtable slot 7, `0x9F4D10`).
    pub num_poses: u32,
    /// `+0x28`, the poses in one block.
    pub block_size: u32,
    /// `+0x4C`, the number of blocks (the length of the block table).
    pub block_count: u32,
    /// `+0x50`, the offset of the blocks in the data buffer.
    pub quant_idx: u32,
    /// `+0x54`, where the last block ends, relative to `quant_idx`.
    pub end_idx: u32,
    /// `+0x58`, the address of the data buffer.
    pub data: u32,
}

impl WaveletBlockLayout {
    /// FUN_009f4d70, block `index`: the block starts at `quantIdx + data + offsets[index]`; the span
    /// starts at that rounded down to 16 with the low four bits as the misalignment, and is
    /// `misalignment + size + 15` rounded down to 16 long, `size` being `endIdx - offsets[index]` for
    /// the last block (`index == blockCount - 1`) and `offsets[index + 1] - offsets[index]` otherwise.
    /// `None` where the table has no entry the exe reads.
    pub fn block_span(&self, index: u32, offsets: &[u32]) -> Option<DeltaBlockSpan> {
        let here = *offsets.get(index as usize)?;
        let at = self.quant_idx.wrapping_add(self.data).wrapping_add(here);
        let misalignment = (at & 0xF) as u8;
        let size = if index == self.block_count.wrapping_sub(1) {
            self.end_idx.wrapping_sub(here)
        } else {
            offsets.get((index as usize).checked_add(1)?)?.wrapping_sub(here)
        };
        Some(DeltaBlockSpan {
            start: at & !0xF,
            size: u32::from(misalignment).wrapping_add(size).wrapping_add(0xF) & !0xF,
            misalignment,
        })
    }

    /// FUN_009f4d30 (vtable slot 8), the number of blocks a sample at `time` reads: 4 when its frame is
    /// the last of its block, else 3. `None` where `div` by the block size faults.
    pub fn blocks_read_at(&self, time: f32, duration: f32) -> Option<u32> {
        let (frame, _) = frame_and_frac(time, duration, self.num_poses);
        let rem = frame.checked_rem(self.block_size)?;
        Some(if rem.wrapping_add(1) != self.block_size { 3 } else { 4 })
    }

    /// FUN_009f4dd0 (vtable slot 9), what a sample at `time` reads, as [`DeltaBlockLayout::sample_spans`]
    /// does for a delta animation but with the header 0x60 long and the block after the first (mode 4)
    /// taken modulo `blockCount`. `None` where a division faults or the table is too short.
    pub fn sample_spans(&self, time: f32, duration: f32, mode: u32, offsets: &[u32]) -> Option<DeltaSampleSpans> {
        let (frame, _) = frame_and_frac(time, duration, self.num_poses);
        let index = frame.checked_div(self.block_size)?;
        let first = self.block_span(index, offsets)?;
        let second = if mode == 4 { Some(self.block_span(index.wrapping_add(1).checked_rem(self.block_count)?, offsets)?) } else { None };
        Some(DeltaSampleSpans {
            header_size: 0x60,
            data: self.data,
            quant_start: self.quant_idx.wrapping_add(0xF) & !0xF,
            first,
            second,
        })
    }

    /// FUN_009f4e50 (vtable slot 10), the largest buffer a sample of any frame needs: for every block,
    /// the object header (0x60), the quantized-data offset rounded up to 16, the block's span and, but
    /// for the last block, the next block's span; the largest as a signed 32-bit value (0 for no
    /// blocks). `None` where the table is too short.
    pub fn max_sample_buffer(&self, offsets: &[u32]) -> Option<i32> {
        let quant = self.quant_idx.wrapping_add(0xF) & !0xF;
        let mut max = 0i32;
        let mut index = 0u32;
        while index < self.block_count {
            let mut total = quant.wrapping_add(self.block_span(index, offsets)?.size).wrapping_add(0x60) as i32;
            if index < self.block_count.wrapping_sub(1) {
                total = total.wrapping_add(self.block_span(index + 1, offsets)?.size as i32);
            }
            if total > max {
                max = total;
            }
            index += 1;
        }
        Some(max)
    }
}

/// FUN_009f4f50 (vtable slot 6 of the wavelet animation), `count` floats of `dst` set to 0, as far
/// as `dst` goes.
pub fn fill_zero_floats(dst: &mut [f32], count: u32) {
    for slot in dst.iter_mut().take(count as usize) {
        *slot = 0.0;
    }
}

/// FUN_009f2660 (delta, vtable slot 5) and FUN_009f5460 (wavelet, vtable slot 5), `count` identity
/// `hkQsTransform`s of 12 floats each (translation `0 0 0 0`, rotation
/// `0 0 0 1`, scale `1 1 1 1`) written to `dst`, as far as `dst` goes.
pub fn fill_identity_transforms(dst: &mut [[f32; 12]], count: u32) {
    const IDENTITY: [f32; 12] = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0];
    for slot in dst.iter_mut().take(count as usize) {
        *slot = IDENTITY;
    }
}

/// What FUN_009fadb0 works out about a wavelet or delta animation's static masks (the `int[14]` it
/// fills; the offset of each field is in its doc).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaskCounts {
    /// `+0x00`, `3 * tracks - identityPos - dynamicPos`: static position floats.
    pub static_pos: i32,
    /// `+0x04`, `4 * tracks - dynamicRot - identityRot`: static rotation floats.
    pub static_rot: i32,
    /// `+0x08`, `3 * tracks - identityScale - dynamicScale`: static scale floats.
    pub static_scale: i32,
    /// `+0x0C`, `floatTracks - dynamicFloats`: static float-track values.
    pub static_float: i32,
    /// `+0x10`, 3 per track whose position group is the identity (`mask & 3 == 2`).
    pub identity_pos: i32,
    /// `+0x14`, 4 per track whose rotation group is the identity (`mask & 0xC == 8`).
    pub identity_rot: i32,
    /// `+0x18`, 3 per track whose scale group is the identity (`mask & 0x30 == 0x20`).
    pub identity_scale: i32,
    /// `+0x1C`, set bits 8, 7, 6 over the masks (FUN_009fa770).
    pub dynamic_pos: i32,
    /// `+0x20`, set bits 12, 11, 10, 9 over the masks (FUN_009fa770).
    pub dynamic_rot: i32,
    /// `+0x24`, set bits 15, 14, 13 over the masks (FUN_009fa770).
    pub dynamic_scale: i32,
    /// `+0x28`, float tracks whose mask is 0 (FUN_009fa810).
    pub dynamic_floats: i32,
    /// `+0x2C`, `10 * tracks`.
    pub slots: u32,
    /// `+0x30`, the float track count.
    pub float_tracks: u32,
    /// `+0x34`, `(floatTracks + slots) / (the four dynamic counts' sum)` as a float, 0 when the sum is 0.
    pub ratio: f32,
}

/// FUN_009fa770, the dynamic position, rotation and scale DOF counts of `masks`: the set bits 8, 7, 6
/// (position), 12, 11, 10, 9 (rotation) and 15, 14, 13 (scale) of each, summed. `None` where `masks`
/// has fewer than `n` entries (the exe reads past its buffer).
pub fn mask_dynamic_counts(masks: &[u16], n: u32) -> Option<[i32; 3]> {
    let mut pos = 0i32;
    let mut rot = 0i32;
    let mut scale = 0i32;
    for i in 0..n as usize {
        let m = u32::from(*masks.get(i)?);
        pos = pos.wrapping_add((((m >> 8) & 1) + ((m >> 7) & 1) + ((m >> 6) & 1)) as i32);
        rot = rot.wrapping_add(((m >> 12) & 1) as i32 + ((m >> 11) & 1) as i32 + ((m >> 10) & 1) as i32 + ((m >> 9) & 1) as i32);
        scale = scale.wrapping_add((m >> 15) as i32 + ((m >> 14) & 1) as i32 + ((m >> 13) & 1) as i32);
    }
    Some([pos, rot, scale])
}

/// FUN_009fa810, [`mask_dynamic_counts`] of the first `n` masks and the number of the `float_tracks`
/// masks after them that are 0. `None` where `masks` has fewer than `n + float_tracks` entries.
pub fn mask_dynamic_counts_with_floats(masks: &[u16], n: u32, float_tracks: u32) -> Option<([i32; 3], i32)> {
    let counts = mask_dynamic_counts(masks, n)?;
    let mut zero = 0i32;
    for i in n as usize..n.wrapping_add(float_tracks) as usize {
        if *masks.get(i)? == 0 {
            zero = zero.wrapping_add(1);
        }
    }
    Some((counts, zero))
}

/// The text at 0xBA8848 the evaluation key is checked against.
pub const EVAL_KEY_TEXT: &[u8] = b"CLIENT.PhAn.Pandemic_CentralTechAndTools";

/// The eight words at 0xB6B84C the evaluation key is checked against.
pub const EVAL_KEY_TABLE: [u32; 8] =
    [0x54EF_E34A, 0x6E45_3245, 0x3226_9FE2, 0x3641_E1EF, 0x159A_9FB2, 0x4F2A_6A81, 0xE227_FEC2, 0x3274_9123];

/// FUN_009fdc80, the Havok evaluation-key check: the text after [`EVAL_KEY_TEXT`]'s second `.` is
/// hashed (`h = h * 23 + c` over its characters after the first, then the terminator, `c` a signed
/// byte), and each table word `t` is tried against `key`. With the key's top bit clear a word matches
/// when `((h ^ t) & 0x7FFFFFFF) == key`. With it set (`now` is FUN_00A06220, the time) a word matches
/// when `e = (key & 0x7FFFFFFF) ^ t` has `now < e < now + 0x209A5AD` (signed). A match sets the flag
/// at 0xE76F04, which `flag` is on entry and the result is on return. When the flag is still clear at
/// the end the exe reports through FUN_0088F440, which is not ported: that is logged once.
pub fn evaluation_key_check(mut flag: u8, key: u32, mut now: impl FnMut() -> i32) -> u8 {
    let text = EVAL_KEY_TEXT;
    let after_second_dot = text
        .iter()
        .position(|&c| c == b'.')
        .and_then(|first| text[first + 1..].iter().position(|&c| c == b'.').map(|second| first + 1 + second + 1));
    let Some(start) = after_second_dot else {
        eprintln!("[unported] 0x0088f440 Havok animation evaluation key report");
        return flag;
    };
    let tail = &text[start..];
    let mut hash = 0i32;
    if !tail.is_empty() {
        for &c in tail[1..].iter().chain(std::iter::once(&0u8)) {
            hash = hash.wrapping_mul(23).wrapping_add(i32::from(c as i8));
        }
    }
    for &word in &EVAL_KEY_TABLE {
        if key & 0x8000_0000 != 0 {
            let e = ((key & 0x7FFF_FFFF) ^ word) as i32;
            let t = now();
            if e > t && e.wrapping_sub(t) < 0x209_A5AD {
                flag = 1;
            }
        } else if key == ((hash as u32 ^ word) & 0x7FFF_FFFF) {
            flag = 1;
        }
    }
    if flag == 0 {
        eprintln!("[unported] 0x0088f440 Havok animation evaluation key report");
    }
    flag
}

/// FUN_009fadb0, [`MaskCounts`] of `n` transform tracks' masks and `float_tracks` float tracks'
/// (the masks array holds the transform tracks' first). `None` where `masks` is shorter than
/// `n + float_tracks`. The unsigned fix-ups add the float at 0xBEA950 (`0x4F800000`, 2^32), so the
/// unsigned value converts exactly.
pub fn mask_counts(masks: &[u16], n: u32, float_tracks: u32) -> Option<MaskCounts> {
    let (mut identity_pos, mut identity_rot, mut identity_scale) = (0i32, 0i32, 0i32);
    for i in 0..n as usize {
        let low = *masks.get(i)? as u8;
        if low & 3 == 2 {
            identity_pos = identity_pos.wrapping_add(3);
        }
        if low & 0xC == 8 {
            identity_rot = identity_rot.wrapping_add(4);
        }
        if low & 0x30 == 0x20 {
            identity_scale = identity_scale.wrapping_add(3);
        }
    }
    let ([dynamic_pos, dynamic_rot, dynamic_scale], dynamic_floats) = mask_dynamic_counts_with_floats(masks, n, float_tracks)?;
    let n3 = (n as i32).wrapping_mul(3);
    let slots = n.wrapping_mul(10);
    let sum = dynamic_floats.wrapping_add(dynamic_scale).wrapping_add(dynamic_rot).wrapping_add(dynamic_pos);
    // x87 at the game's 53-bit precision control: the unsigned operands convert exactly and the
    // quotient is rounded as an f64 division, then stored as a float (0x9FAE98, 0x9FAE9B).
    let ratio = if sum != 0 { (f64::from(float_tracks.wrapping_add(slots)) / f64::from(sum as u32)) as f32 } else { 0.0 };
    Some(MaskCounts {
        static_pos: n3.wrapping_sub(identity_pos).wrapping_sub(dynamic_pos),
        static_rot: (n as i32).wrapping_mul(4).wrapping_sub(dynamic_rot).wrapping_sub(identity_rot),
        static_scale: n3.wrapping_sub(identity_scale).wrapping_sub(dynamic_scale),
        static_float: (float_tracks as i32).wrapping_sub(dynamic_floats),
        identity_pos,
        identity_rot,
        identity_scale,
        dynamic_pos,
        dynamic_rot,
        dynamic_scale,
        dynamic_floats,
        slots,
        float_tracks,
        ratio,
    })
}

/// The fields of a `hkaDeltaCompressedSkeletalAnimation` FUN_009f2220 reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeltaSwapObject {
    /// `+0x10`, the transform track count.
    pub num_transform_tracks: i32,
    /// `+0x14`, the float track count.
    pub num_float_tracks: i32,
    /// `+0x34`, the offset table's offset in the data buffer.
    pub offset_idx: u32,
    /// `+0x38`, the scale table's offset.
    pub scale_idx: u32,
    /// `+0x48`, the static masks' offset; the swap runs only for 4.
    pub static_mask_idx: i32,
    /// `+0x50`, the static DOFs' offset.
    pub static_dofs_idx: u32,
}

fn swap_u32_at(data: &mut [u8], at: usize) -> Option<()> {
    data.get_mut(at..at.checked_add(4)?)?.reverse();
    Some(())
}

/// FUN_009f2220, the byte swap of a delta animation's data buffer after load, in place. When the
/// static-mask offset is 4 and the buffer's first byte is not 0: the `numTransformTracks` 16-bit masks
/// at `+4` are swapped; with the counts of [`mask_counts`] over them, the static DOF floats (static
/// position, rotation and scale counts, from `staticDofsIdx`) and then the offset and scale tables
/// (dynamic position, rotation and scale counts, from `offsetIdx` and `scaleIdx`, element by element
/// in turn) are swapped as 32-bit words. Returns `None` where the exe reads or writes past `data`.
pub fn delta_endian_swap(obj: &DeltaSwapObject, data: &mut [u8]) -> Option<()> {
    if obj.static_mask_idx != 4 || *data.first()? == 0 {
        return Some(());
    }
    for i in 0..obj.num_transform_tracks.max(0) as usize {
        data.get_mut(4 + 2 * i..6 + 2 * i)?.reverse();
    }
    let total = (obj.num_transform_tracks.max(0) as usize).checked_add(obj.num_float_tracks.max(0) as usize)?;
    let masks: Vec<u16> = (0..total)
        .map(|i| data.get(4 + 2 * i..6 + 2 * i).map(|b| u16::from_le_bytes([b[0], b[1]])))
        .collect::<Option<_>>()?;
    let counts = mask_counts(&masks, obj.num_transform_tracks as u32, obj.num_float_tracks as u32)?;
    let statics = counts.static_pos.wrapping_add(counts.static_rot).wrapping_add(counts.static_scale);
    for k in 0..statics.max(0) as usize {
        swap_u32_at(data, (obj.static_dofs_idx as usize).checked_add(4 * k)?)?;
    }
    let dynamics = counts.dynamic_pos.wrapping_add(counts.dynamic_rot).wrapping_add(counts.dynamic_scale);
    if dynamics < 0 {
        return None;
    }
    for k in 0..dynamics as usize {
        swap_u32_at(data, (obj.offset_idx as usize).checked_add(4 * k)?)?;
        swap_u32_at(data, (obj.scale_idx as usize).checked_add(4 * k)?)?;
    }
    Some(())
}

/// The fields of a `hkaWaveletSkeletalAnimation` FUN_009f4fe0 reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaveletSwapObject {
    /// `+0x10`, the transform track count.
    pub num_transform_tracks: i32,
    /// `+0x14`, the float track count.
    pub num_float_tracks: i32,
    /// `+0x34`, the offset table's offset in the data buffer.
    pub offset_idx: u32,
    /// `+0x38`, the scale table's offset.
    pub scale_idx: u32,
    /// `+0x40`, the static masks' offset; the swap runs only for 4.
    pub static_mask_idx: i32,
    /// `+0x44`, the static DOFs' offset.
    pub static_dofs_idx: u32,
    /// `+0x48`, the block table's offset.
    pub block_table_idx: u32,
    /// `+0x4C`, the number of blocks (entries of the block table).
    pub num_blocks: u32,
}

/// FUN_009f4fe0, the byte swap of a wavelet animation's data buffer after load, in place: as
/// [`delta_endian_swap`] (masks, static DOF words, then the offset and scale tables in turn), followed
/// by the `numBlocks` words of the block table at `blockTableIdx`. Returns `None` where the exe reads
/// or writes past `data`.
pub fn wavelet_endian_swap(obj: &WaveletSwapObject, data: &mut [u8]) -> Option<()> {
    if obj.static_mask_idx != 4 || *data.first()? == 0 {
        return Some(());
    }
    for i in 0..obj.num_transform_tracks.max(0) as usize {
        data.get_mut(4 + 2 * i..6 + 2 * i)?.reverse();
    }
    let total = (obj.num_transform_tracks.max(0) as usize).checked_add(obj.num_float_tracks.max(0) as usize)?;
    let masks: Vec<u16> = (0..total)
        .map(|i| data.get(4 + 2 * i..6 + 2 * i).map(|b| u16::from_le_bytes([b[0], b[1]])))
        .collect::<Option<_>>()?;
    let counts = mask_counts(&masks, obj.num_transform_tracks as u32, obj.num_float_tracks as u32)?;
    let statics = counts.static_pos.wrapping_add(counts.static_rot).wrapping_add(counts.static_scale);
    for k in 0..statics.max(0) as usize {
        swap_u32_at(data, (obj.static_dofs_idx as usize).checked_add(4 * k)?)?;
    }
    let dynamics = counts.dynamic_pos.wrapping_add(counts.dynamic_rot).wrapping_add(counts.dynamic_scale);
    if dynamics < 0 {
        return None;
    }
    for k in 0..dynamics as usize {
        swap_u32_at(data, (obj.offset_idx as usize).checked_add(4 * k)?)?;
        swap_u32_at(data, (obj.scale_idx as usize).checked_add(4 * k)?)?;
    }
    for k in 0..obj.num_blocks as usize {
        swap_u32_at(data, (obj.block_table_idx as usize).checked_add(4 * k)?)?;
    }
    Some(())
}

/// The alignment of each of the six spline value kinds, the dwords at `0xB6B550` (FUN_009f6510).
pub const SPLINE_KIND_ALIGN: [u32; 6] = [4, 1, 2, 1, 2, 4];
/// The byte size of each of the six spline value kinds, the dwords at `0xB6B568` (FUN_009f6510).
pub const SPLINE_KIND_SIZE: [u32; 6] = [4, 5, 6, 3, 2, 16];

fn reverse_at(data: &mut [u8], at: u32, len: usize) -> Option<()> {
    let at = at as usize;
    data.get_mut(at..at.checked_add(len)?)?.reverse();
    Some(())
}

/// FUN_009f64f0, the byte swap of one spline value of `kind` at `at`: the routine of the table at
/// `0xCDF5DC` for that kind. Kind 0 (`0xA003A0`) reverses 4 bytes; kind 2 (`0xA003C0`) reverses the
/// three 16-bit words of 6 bytes; kind 5 (`0xA003F0`) reverses the first three 32-bit words of the 16
/// bytes; kinds 1, 3 and 4 (`0xA00390`, `0xA00370`, `0xA00380`) do nothing. `None` where the exe
/// touches bytes outside `data`, and for a kind above 5: the table's entries 6..11 are the six
/// rotation unpackers [`spline_unpack_polar32`] .. [`spline_unpack_uncompressed`] (two arguments, a
/// source and a destination), which this routine calls with one argument, so the destination they
/// write through is the caller's return address, and entries 12 and on are no code of this kind.
pub fn spline_swap_value(kind: u32, data: &mut [u8], at: u32) -> Option<()> {
    match kind {
        0 => reverse_at(data, at, 4),
        1 | 3 | 4 => Some(()),
        2 => {
            for k in 0..3 {
                reverse_at(data, at.wrapping_add(2 * k), 2)?;
            }
            Some(())
        }
        5 => {
            for k in 0..3 {
                reverse_at(data, at.wrapping_add(4 * k), 4)?;
            }
            Some(())
        }
        _ => None,
    }
}

/// FUN_009f7590, one element of `size` bytes at `*cursor`: 2 and 4 byte elements are byte-reversed,
/// any size then moves the cursor on by `size`.
pub fn spline_swap_step(size: u32, data: &mut [u8], cursor: &mut u32) -> Option<()> {
    if size == 2 || size == 4 {
        reverse_at(data, *cursor, size as usize)?;
    }
    *cursor = cursor.wrapping_add(size);
    Some(())
}

/// FUN_009f75f0, the count prefix of a run: with none of the mask's high four bits set it returns -1
/// and leaves the cursor; otherwise the 16-bit count at the cursor is swapped, and the cursor moves to
/// `end of the count + the byte there + count + 3`; the count is returned.
pub fn spline_swap_count_prefix(mask: u8, data: &mut [u8], cursor: &mut u32) -> Option<i32> {
    if mask & 0xF0 == 0 {
        return Some(-1);
    }
    spline_swap_step(2, data, cursor)?;
    let at = *cursor as usize;
    let byte = u32::from(*data.get(at)?);
    let count = u32::from(u16::from_le_bytes([*data.get(at.checked_sub(2)?)?, *data.get(at.checked_sub(1)?)?]));
    *cursor = cursor.wrapping_add(byte).wrapping_add(count).wrapping_add(3);
    Some(count as i32)
}

/// FUN_009f7620, the 32-bit words a mask selects, then `n + 1` repeats of the 16-bit (`flag` set) or
/// 8-bit (`flag` clear) elements. The cursor is first rounded up to 4. For each of the three bits `i`
/// of the mask's low nibble: bit `i + 4` set swaps two words and counts one repeat group, else bit
/// `i` set swaps one word. With repeat groups and `n >= 0`, `n + 1` times each group is swapped as a
/// `step` of 2 bytes (`flag` set) or 1 byte.
pub fn spline_swap_words(mask: u8, n: i32, flag: u32, data: &mut [u8], cursor: &mut u32) -> Option<()> {
    if mask == 0 {
        return Some(());
    }
    *cursor = cursor.wrapping_add(3) & !3;
    let mut groups = 0u32;
    for i in 0..3u32 {
        if mask & (1 << (i + 4)) != 0 {
            spline_swap_step(4, data, cursor)?;
            spline_swap_step(4, data, cursor)?;
            groups += 1;
        } else if mask & (1 << i) != 0 {
            spline_swap_step(4, data, cursor)?;
        }
    }
    if groups != 0 && n >= 0 {
        let size = if flag != 0 { 2 } else { 1 };
        for _ in 0..(n as u32).wrapping_add(1) {
            for _ in 0..groups {
                spline_swap_step(size, data, cursor)?;
            }
        }
    }
    Some(())
}

/// FUN_009f78e0, a run of words: with a mask, the count prefix ([`spline_swap_count_prefix`]), the
/// words ([`spline_swap_words`]) and the cursor rounded up to 4.
pub fn spline_swap_word_run(mask: u8, flag: u32, data: &mut [u8], cursor: &mut u32) -> Option<()> {
    if mask == 0 {
        return Some(());
    }
    let n = spline_swap_count_prefix(mask, data, cursor)?;
    spline_swap_words(mask, n, flag, data, cursor)?;
    *cursor = cursor.wrapping_add(3) & !3;
    Some(())
}

/// FUN_009f6510, the values of `kind` a mask selects: with a mask, the cursor is rounded up to the
/// kind's alignment ([`SPLINE_KIND_ALIGN`]); with a high-nibble bit set, `n + 1` values follow (none
/// for a negative `n`), else one; each is swapped ([`spline_swap_value`]) and the cursor moves by the
/// kind's size ([`SPLINE_KIND_SIZE`]). `None` for a kind above 5: the tables have six entries
/// and the swap table's entries past them are the unpackers described at [`spline_swap_value`].
pub fn spline_swap_typed(mask: u8, n: i32, kind: u32, data: &mut [u8], cursor: &mut u32) -> Option<()> {
    if mask == 0 {
        return Some(());
    }
    let align = *SPLINE_KIND_ALIGN.get(kind as usize)?;
    let size = SPLINE_KIND_SIZE[kind as usize];
    *cursor = cursor.wrapping_add(align).wrapping_sub(1) & !align.wrapping_sub(1);
    if mask & 0xF0 != 0 {
        if n < 0 {
            return Some(());
        }
        for _ in 0..(n as u32).wrapping_add(1) {
            spline_swap_value(kind, data, *cursor)?;
            *cursor = cursor.wrapping_add(size);
        }
    } else {
        spline_swap_value(kind, data, *cursor)?;
        *cursor = cursor.wrapping_add(size);
    }
    Some(())
}

/// FUN_009f7920, a run of values of `kind`: with a mask, the count prefix, the values
/// ([`spline_swap_typed`]) and the cursor rounded up to 4.
pub fn spline_swap_typed_run(mask: u8, kind: u32, data: &mut [u8], cursor: &mut u32) -> Option<()> {
    if mask == 0 {
        return Some(());
    }
    let n = spline_swap_count_prefix(mask, data, cursor)?;
    spline_swap_typed(mask, n, kind, data, cursor)?;
    *cursor = cursor.wrapping_add(3) & !3;
    Some(())
}

/// The fields of a `hkaSplineSkeletalAnimation` (vtable `0xB6B274`) FUN_009f7ad0 reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplineSwapObject {
    /// `+0x10`, the transform track count.
    pub num_transform_tracks: i32,
    /// `+0x14`, the float track count.
    pub num_float_tracks: i32,
    /// `+0x28`, the number of blocks.
    pub num_blocks: i32,
    /// `+0x30`, where a block's value stream starts, relative to the block's start.
    pub stream_idx: u32,
    /// `+0x7C`, whether the data buffer needs swapping (0: nothing is done).
    pub needs_swap: u32,
}

/// FUN_009f7ad0, the byte swap of a spline animation's blocks after load, in place. `data` is the data
/// buffer (the object's `+0x70` pointer) and `block_offsets` the block start table (`+0x40`). Per
/// block: the track headers start at its offset and the value stream at `streamIdx` after it. A
/// transform track has four header bytes `h0..h3`: a run of words (mask `h1`, flag `h0 & 3`, FUN_009f78e0),
/// a run of values (mask `h2`, kind `(h0 >> 2) & 15`, FUN_009f7920) and a run of words (mask `h3`, flag
/// `h0 >> 6`); a float track has one byte `h`: a run of words (mask `h & 0xF9`, flag `(h >> 1) & 3`).
/// `None` where the exe reads or writes outside the buffers, and for a kind above 5 (see
/// [`spline_swap_value`]). The cursor is an
/// offset into `data`: the exe's rounding of an address agrees where the buffer starts 16-aligned.
pub fn spline_endian_swap(obj: &SplineSwapObject, block_offsets: &[u32], data: &mut [u8]) -> Option<()> {
    if obj.needs_swap == 0 {
        return Some(());
    }
    for block in 0..obj.num_blocks.max(0) as usize {
        let start = *block_offsets.get(block)?;
        let mut cursor = obj.stream_idx.wrapping_add(start);
        let mut head = start as usize;
        for _ in 0..obj.num_transform_tracks.max(0) {
            // each header byte is read when its run starts, after the runs before it have swapped
            let h0 = *data.get(head)?;
            let h1 = *data.get(head + 1)?;
            spline_swap_word_run(h1, u32::from(h0 & 3), data, &mut cursor)?;
            let h2 = *data.get(head + 2)?;
            spline_swap_typed_run(h2, u32::from((h0 >> 2) & 0xF), data, &mut cursor)?;
            let h3 = *data.get(head + 3)?;
            spline_swap_word_run(h3, u32::from(h0 >> 6), data, &mut cursor)?;
            head += 4;
        }
        for _ in 0..obj.num_float_tracks.max(0) {
            let h = *data.get(head)?;
            spline_swap_word_run(h & 0xF9, u32::from((h >> 1) & 3), data, &mut cursor)?;
            head += 1;
        }
    }
    Some(())
}

/// `FLD m32; FSTP m32`: the processor quiets a signalling NaN at the load.
fn copy_f32_x87(word: u32) -> u32 {
    (f64::from(f32::from_bits(word)) as f32).to_bits()
}

/// `0x9EE780` (`_ftol2` on an SSE2 machine, `[0x19F9000]` = 1): `cvttsd2si`, which gives `0x80000000` for a
/// NaN or a value outside the `i32` range.
fn ftol2_sse(v: f64) -> i32 {
    if v.is_nan() || v >= 2147483648.0 || v < -2147483648.0 {
        i32::MIN
    } else {
        v as i32
    }
}

fn word_at(data: &[u8], at: usize) -> Option<u32> {
    let b = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// The float the three-component unpackers multiply by: `1 / (float(sqrt 2) * range)`, kept as a float. The
/// exe computes it at the first call and keeps it in a global (`0xE77034`, `0xE7703C`, `0xE7702C`), each from
/// `sqrt(2.0)` (`0xBEAB60`) through `_CIsqrt` and the double `range` (`0xB6BA18` 2047, `0xB6BA20` 16383,
/// `0xB6BA00` 63).
fn spline_component_scale(range: f64) -> f64 {
    let root = f64::from(2.0f64.sqrt() as f32);
    f64::from((1.0 / (root * range)) as f32)
}

/// The tail the 40-bit and 24-bit unpackers share: the three decoded components `a` fill the four lanes
/// except lane `idx` (the first free lane for each in turn), and lane `idx` becomes
/// `sqrt(1 - a0^2 - a1^2 - a2^2 - 0)` (each term an x87 step on the stored floats, the sum stored as a float
/// before the root), negated when `negate`.
fn spline_close_quat_sequential(a: [f32; 3], idx: usize, negate: bool) -> [f32; 4] {
    let mut q = [0.0f32; 4];
    let mut lane = 0;
    for v in a {
        if lane == idx {
            lane += 1;
        }
        q[lane] = v;
        lane += 1;
    }
    let mut s = 1.0 - f64::from(q[0]) * f64::from(q[0]);
    s -= f64::from(q[1]) * f64::from(q[1]);
    s -= f64::from(q[2]) * f64::from(q[2]);
    s -= f64::from(q[3]) * f64::from(q[3]);
    let r = f64::from(s as f32).sqrt() as f32;
    q[idx] = if negate { -r } else { r };
    q
}

/// FUN_009ffef0 (kind 0 of the rotation table `0xCDF5F4`): unpacks the 32-bit word at `src` into a
/// quaternion. Bits 18..27 are a radius `r`, bits 0..17 a triangular index `m`; `a = 1 - (r / 1023)^2`
/// (`0xB6BA08`) is the `w` lane; `n = trunc(sqrt m)`, `x = n / 511 * 0.5 * pi` (`0xB6BA10`, `0xBEA940`,
/// `0xB59660`), `b = 0.5 * (m - n^2) / (2 n) * pi` (0 when `n` is 0), `s = sqrt(1 - a^2)`; the lanes are
/// `s sin x cos b`, `s sin x sin b`, `s cos x`, `a`, each product stored as a float first. Word bits 28,
/// 29, 30 and 31 negate lanes x, y, z and w. `None` where the exe reads outside `src`.
pub fn spline_unpack_polar32(src: &[u8]) -> Option<[f32; 4]> {
    const PI32: f64 = f32::from_bits(0x4049_0FDB) as f64;
    let w = word_at(src, 0)?;
    let r = (w >> 18) & 0x3FF;
    let m = w & 0x3FFFF;
    let q = f64::from(r) / 1023.0;
    let a = (1.0 - q * q) as f32;
    let root = f64::from(m).sqrt() as f32;
    let n = ftol2_sse(f64::from(root));
    let nf = f64::from(n as f32);
    let x = (nf / 511.0 * 0.5 * PI32) as f32;
    let two_n = (nf + nf) as f32;
    let b = if two_n == 0.0 {
        0.0f32
    } else {
        let d = (m as i32).wrapping_sub(n.wrapping_mul(n));
        (0.5 * (f64::from(d) / f64::from(two_n)) * PI32) as f32
    };
    let c = (1.0 - f64::from(a) * f64::from(a)) as f32;
    let s = f64::from(f64::from(c).sqrt() as f32);
    let sin_x = f64::from(f64::from(x).sin() as f32);
    let cos_b = f64::from(f64::from(b).cos() as f32);
    let sin_b = f64::from(f64::from(b).sin() as f32);
    let cos_x = f64::from(f64::from(x).cos() as f32);
    let mut out = [
        (f64::from((cos_b * sin_x) as f32) * s) as f32,
        (f64::from((sin_b * sin_x) as f32) * s) as f32,
        (cos_x * s) as f32,
        a,
    ];
    for (k, lane) in out.iter_mut().enumerate() {
        if w & (0x1000_0000 << k) != 0 {
            *lane = -*lane;
        }
    }
    Some(out)
}

/// FUN_00a000b0 (kind 1): unpacks the 5 bytes at `src`. Three 12-bit components `c0` (byte 0 and the low
/// nibble of byte 1), `c1` (byte 2 and the high nibble of byte 1) and `c2` (byte 3 and the low nibble of
/// byte 4) are `(c - 2047) * K` with `K` = [`spline_component_scale`] of 2047; byte 4 bits 4..5 name the
/// lane `idx` the three skip, which is the root of what is left of 1 ([`spline_close_quat_sequential`]);
/// byte 4 bit 6 negates it. `None` where the exe reads outside `src`.
pub fn spline_unpack_threecomp40(src: &[u8]) -> Option<[f32; 4]> {
    let b = src.get(0..5)?;
    let k = spline_component_scale(2047.0);
    let c0 = i32::from(b[0]) | (i32::from(b[1] & 0xF) << 8);
    let c1 = (i32::from(b[2]) << 4) | i32::from(b[1] >> 4);
    let c2 = i32::from(b[3]) | (i32::from(b[4] & 0xF) << 8);
    let a = [
        (f64::from(c0 - 2047) * k) as f32,
        (f64::from(c1 - 2047) * k) as f32,
        (k * f64::from(c2 - 2047)) as f32,
    ];
    Some(spline_close_quat_sequential(a, usize::from((b[4] >> 4) & 3), b[4] & 0x40 != 0))
}

/// FUN_00a00200 (kind 2): unpacks the three 16-bit words at `src`. Their low 15 bits are the components
/// `(c - 16383) * K` (`K` of 16383); bit 15 of word 0 and of word 1 are the low and high bit of the skipped
/// lane `idx`; bit 15 of word 2 negates the root. The root is `sqrt(1 - s)` where `s` is the sum
/// `((d1^2 + d0^2) + d2^2) + d3^2` stored as a float, and `1 - s` is stored as a float before the root. `None`
/// where the exe reads outside `src`.
pub fn spline_unpack_threecomp48(src: &[u8]) -> Option<[f32; 4]> {
    let w = |k: usize| -> Option<u32> { Some(u32::from(u16::from_le_bytes([*src.get(2 * k)?, *src.get(2 * k + 1)?]))) };
    let (w0, w1, w2) = (w(0)?, w(1)?, w(2)?);
    let k = spline_component_scale(16383.0);
    let idx = (((w1 & 0x8000) | (w0 >> 1)) >> 14) as usize;
    let c = |v: u32| f64::from((v & 0x7FFF) as i32 - 0x3FFF);
    let a = [(c(w0) * k) as f32, (c(w1) * k) as f32, (k * c(w2)) as f32];
    let mut q = [0.0f32; 4];
    let mut lane = 0;
    for v in a {
        if lane == idx {
            lane += 1;
        }
        q[lane] = v;
        lane += 1;
    }
    let d = |i: usize| f64::from(q[i]) * f64::from(q[i]);
    let sum = (((d(1) + d(0)) + d(2)) + d(3)) as f32;
    let rest = (1.0 - f64::from(sum)) as f32;
    let r = f64::from(rest).sqrt() as f32;
    q[idx] = if w2 & 0x8000 != 0 { -r } else { r };
    Some(q)
}

/// FUN_009ffda0 (kind 3): unpacks the 3 bytes at `src`. The low 7 bits of each byte are the components
/// `(c - 63) * K` (`K` of 63); the top bit of byte 0 and of byte 1 are the low and high bit of the skipped
/// lane `idx`; the top bit of byte 2 negates the root ([`spline_close_quat_sequential`]). `None` where the
/// exe reads outside `src`.
pub fn spline_unpack_threecomp24(src: &[u8]) -> Option<[f32; 4]> {
    let b = src.get(0..3)?;
    let k = spline_component_scale(63.0);
    let idx = usize::from((((b[1] & 0x80) | (b[0] >> 1)) >> 6) & 3);
    let c = |v: u8| f64::from(i32::from(v & 0x7F) - 63);
    let a = [(c(b[0]) * k) as f32, (c(b[1]) * k) as f32, (k * c(b[2])) as f32];
    Some(spline_close_quat_sequential(a, idx, b[2] & 0x80 != 0))
}

/// FUN_00423eb0: a quaternion scaled to unit length in place; the factor is 0 when the squared length is
/// exactly 0, else `1 / sqrt(n)` taken on the x87 stack and stored as a float (the squared length is an SSE sum).
fn quat_normalize_423eb0(q: &mut [f32; 4]) {
    let n = ((q[0] * q[0] + q[1] * q[1]) + q[2] * q[2]) + q[3] * q[3];
    let f = if n == 0.0 { 0.0 } else { (1.0 / f64::from(n).sqrt()) as f32 };
    for lane in q.iter_mut() {
        *lane *= f;
    }
}

/// FUN_009ffd00 (kind 4): unpacks the 2 bytes at `src`: its four nibbles, low nibble of byte 0 first, are the
/// lanes `(n - 7) * c` with `c` the double `0xB6BA28` (the float 1/7), then the quaternion is normalised in
/// place by 0x423EB0. `None` where the exe reads outside `src`.
pub fn spline_unpack_straight16(src: &[u8]) -> Option<[f32; 4]> {
    const ONE_SEVENTH: f64 = f32::from_bits(0x3E12_4925) as f64;
    let b = src.get(0..2)?;
    let nib = [b[0] & 0xF, b[0] >> 4, b[1] & 0xF, b[1] >> 4];
    let mut q = nib.map(|n| (f64::from(i32::from(n) - 7) * ONE_SEVENTH) as f32);
    quat_normalize_423eb0(&mut q);
    Some(q)
}

/// FUN_00a00350 (kind 5): the 16 bytes at `src` as four floats, each loaded and stored on the x87 stack (a
/// signalling NaN comes out quiet). `None` where the exe reads outside `src`.
pub fn spline_unpack_uncompressed(src: &[u8]) -> Option<[f32; 4]> {
    let mut q = [0.0f32; 4];
    for (k, lane) in q.iter_mut().enumerate() {
        *lane = f32::from_bits(copy_f32_x87(word_at(src, 4 * k)?));
    }
    Some(q)
}

/// The rotation unpacker of `kind` (the table at `0xCDF5F4`, kinds 0..5), `None` for another kind.
pub fn spline_unpack_rotation(kind: u32, src: &[u8]) -> Option<[f32; 4]> {
    match kind {
        0 => spline_unpack_polar32(src),
        1 => spline_unpack_threecomp40(src),
        2 => spline_unpack_threecomp48(src),
        3 => spline_unpack_threecomp24(src),
        4 => spline_unpack_straight16(src),
        5 => spline_unpack_uncompressed(src),
        _ => None,
    }
}

/// FUN_009f8de0, the span of a byte knot vector `t` falls in: `a` when `t >= knots[a + 1]`, `b` when
/// `t <= knots[0]`, else a bisection between `a + 1` and `b` (mid = `(lo + hi)` halved toward zero) that
/// answers the first `mid` with `knots[mid] <= t < knots[mid + 1]`. `None` where the exe reads outside
/// `knots`; the exe loops for ever on some inputs, which this also answers `None` after 4096 steps.
pub fn spline_knot_span(a: i32, b: i32, t: u8, knots: &[u8]) -> Option<i32> {
    let at = |i: i32| -> Option<u8> { knots.get(usize::try_from(i).ok()?).copied() };
    if t >= at(a.wrapping_add(1))? {
        return Some(a);
    }
    if t <= at(0)? {
        return Some(b);
    }
    let mut upper = a.wrapping_add(1);
    let mut lower = b;
    let mut mid = upper.wrapping_add(lower);
    for _ in 0..4096 {
        mid = (mid - (mid >> 31)) >> 1;
        let here = at(mid)?;
        if t < here {
            upper = mid;
            mid = upper.wrapping_add(lower);
            continue;
        }
        if t < at(mid.wrapping_add(1))? {
            return Some(mid);
        }
        lower = mid;
        mid = upper.wrapping_add(lower);
    }
    None
}

/// What FUN_009f8ef0 reads off the stream ahead of the knot values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplineKnotRead {
    /// The 16-bit word at the cursor (`*param_2`).
    pub count: u32,
    /// The byte after it (`*param_3`).
    pub degree: u32,
    /// The span [`spline_knot_span`] found.
    pub span: i32,
}

/// FUN_009f8ef0, a spline's knots read off the stream at `*cursor`: a 16-bit count `a`, a byte `n`, then
/// `a + n + 1` knot bytes; the span of `t` is [`spline_knot_span`] over them; `2n` floats
/// `knot[span + 1 + k - n] * scale` are written to `out`, and the cursor ends after the knots (`+ 2`
/// bytes more than their number). `None` where the exe reads or writes outside the buffers.
pub fn spline_read_knots(data: &[u8], cursor: &mut u32, t: u8, scale: f32, out: &mut [f32]) -> Option<SplineKnotRead> {
    let at = *cursor as usize;
    let count = u32::from(u16::from_le_bytes([*data.get(at)?, *data.get(at + 1)?]));
    let degree = u32::from(*data.get(at + 2)?);
    let base = at + 3;
    let span = spline_knot_span(count as i32, degree as i32, t, data.get(base..)?)?;
    for k in 0..(degree as i32 * 2).max(0) {
        let from = (base as i64) - i64::from(degree) + i64::from(k) + i64::from(span) + 1;
        let byte = *data.get(usize::try_from(from).ok()?)?;
        *out.get_mut(k as usize)? = (f64::from(byte) * f64::from(scale)) as f32;
    }
    *cursor = (base as u32).wrapping_add(count).wrapping_add(degree).wrapping_add(2);
    Some(SplineKnotRead { count, degree, span })
}

/// FUN_009f8f90, `last + 1` rotations of `kind` off the stream: the cursor is rounded up to the kind's
/// alignment ([`SPLINE_KIND_ALIGN`]), element `j` of `0..=last` is unpacked ([`spline_unpack_rotation`]) from
/// `cursor + (full - last + j) * size` into `out[j]`, and the cursor moves on by `(count + 1) * size`
/// ([`SPLINE_KIND_SIZE`]) whether or not `last` was negative. `None` for a kind above 5 and where the exe
/// reads outside `data` or writes outside `out`.
pub fn spline_unpack_run(data: &[u8], cursor: &mut u32, kind: u32, count: i32, last: i32, full: i32, out: &mut [[f32; 4]]) -> Option<()> {
    let align = *SPLINE_KIND_ALIGN.get(kind as usize)?;
    let size = SPLINE_KIND_SIZE[kind as usize];
    *cursor = cursor.wrapping_add(align).wrapping_sub(1) & !align.wrapping_sub(1);
    if last >= 0 {
        let mut from = cursor.wrapping_add((full.wrapping_sub(last) as u32).wrapping_mul(size));
        for slot in out.get_mut(..=last as usize)? {
            *slot = spline_unpack_rotation(kind, data.get(from as usize..)?)?;
            from = from.wrapping_add(size);
        }
    }
    *cursor = cursor.wrapping_add(((count as u32).wrapping_add(1)).wrapping_mul(size));
    Some(())
}

/// The fields of a `hkaSplineSkeletalAnimation` (vtable `0xB6B274`) the sampling functions read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplineSampleObject {
    /// `+0x10`, the transform track count.
    pub num_transform_tracks: i32,
    /// `+0x14`, the float track count.
    pub num_float_tracks: i32,
    /// `+0x28`, the number of blocks.
    pub num_blocks: i32,
    /// `+0x2C`, the number of frames of a block.
    pub num_frames: i32,
    /// `+0x30`, where a block's value stream starts, relative to the block's start.
    pub stream_idx: u32,
    /// `+0x34`, the duration of a block.
    pub block_duration: f32,
    /// `+0x38`, the blocks per unit time.
    pub frame_scale: f32,
    /// `+0x3C`, the factor the knot bytes are multiplied by ([`spline_read_knots`]'s `scale`).
    pub knot_scale: f32,
    /// `+0x4C`, the address of the second table.
    pub second_addr: u32,
    /// `+0x70`, the address of the data buffer.
    pub data_addr: u32,
    /// `+0x74`, the data buffer's size.
    pub data_size: i32,
}

/// What FUN_009fa6e0 works out for a time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplineBlockTime {
    /// The block the time falls in, clamped to `0 ..= numBlocks - 1`.
    pub block: i32,
    /// The time inside the block, a float.
    pub local: f32,
    /// The frame within the block, truncated to a byte.
    pub frame: u8,
}

/// FUN_009fa6e0 (thiscall, `ret 0x10`): `block = clamp(ftol2(time * frameScale), 0, numBlocks - 1)`
/// (`0x9EE780`), `local = time - blockDuration * block` stored as a float, and
/// `frame = byte(trunc(local * frameScale * (numFrames - 1)))` (`fistp` with the control word's rounding
/// set to truncation).
pub fn spline_block_time(obj: &SplineSampleObject, time: f32) -> SplineBlockTime {
    let t = f64::from(time);
    let first = ftol2_sse(t * f64::from(obj.frame_scale));
    let first = if first <= 0 { 0 } else { first };
    let last = obj.num_blocks.wrapping_sub(1);
    let block = if first >= last { last } else { first };
    let local = (t - f64::from(obj.block_duration) * f64::from(block)) as f32;
    let frames = f64::from(local) * f64::from(obj.frame_scale) * f64::from(obj.num_frames.wrapping_sub(1));
    SplineBlockTime { block, local, frame: ftol2_sse(frames) as u8 }
}

/// One span the stream reads of a spline animation: where it starts (16-aligned), how many bytes, and how
/// far the real start lies past the aligned one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplineSpan {
    pub start: u32,
    pub size: u32,
    pub misalignment: u8,
}

/// The two spans FUN_009f9040 hands the stream for a time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplineSampleSpans {
    pub first: SplineSpan,
    pub second: SplineSpan,
}

/// FUN_009f9040 (thiscall, `ret 0xC`): the structure the streaming read of a sample at `time` takes, after
/// [`spline_block_time`] names the block. The first span is the block's bytes: `data_addr + offsets[block]`
/// aligned down to 16, its size the block's length (to the next block's offset, or `data_size` for the
/// last) rounded up to 16 plus the misalignment, rounded up to 16 again. The second is the 4-byte entry at
/// `second_addr + 4 * block`, size `(misalignment + 0x13) & !0xF`. The exe also writes the object's address and
/// `0x80` at `+0` and `+4`. `None` where the exe reads outside `offsets`.
pub fn spline_sample_spans(obj: &SplineSampleObject, offsets: &[u32], time: f32) -> Option<SplineSampleSpans> {
    let block = spline_block_time(obj, time).block;
    let slot = usize::try_from(block).ok()?;
    let end = if block == obj.num_blocks.wrapping_sub(1) { obj.data_size as u32 } else { *offsets.get(slot.checked_add(1)?)? };
    let start = *offsets.get(slot)?;
    let length = end.wrapping_sub(start).wrapping_add(0xF) & !0xF;
    let addr = obj.data_addr.wrapping_add(start);
    let first_mis = (addr & 0xF) as u8;
    let second_addr = obj.second_addr.wrapping_add((slot as u32).wrapping_mul(4));
    let second_mis = (second_addr & 0xF) as u8;
    Some(SplineSampleSpans {
        first: SplineSpan {
            start: addr & !0xF,
            size: u32::from(first_mis).wrapping_add(length).wrapping_add(0xF) & !0xF,
            misalignment: first_mis,
        },
        second: SplineSpan { start: second_addr & !0xF, size: u32::from(second_mis).wrapping_add(0x13) & !0xF, misalignment: second_mis },
    })
}

/// FUN_009f90f0 (fastcall, `this` in ecx): the largest buffer a block read needs: the largest block length
/// (each block's offset to the next, the last to `data_size`; never below 0) rounded up to 16, plus `0x90`.
pub fn spline_max_block_buffer(offsets: &[u32], data_size: i32) -> i32 {
    let mut largest = 0i32;
    let mut next = data_size;
    for &offset in offsets.iter().rev() {
        let length = next.wrapping_sub(offset as i32);
        if largest <= length {
            largest = length;
        }
        next = offset as i32;
    }
    (largest.wrapping_add(0xF) & !0xF).wrapping_add(0x90)
}

/// FUN_009fa660, the value of each of a track's four lanes for a mask (low nibble `m`, high nibble `h`): a lane
/// whose `m` bit is set takes the value from `statics`; a lane with neither its `m` nor its `h` bit set takes
/// `defaults`; a lane with only its `h` bit set (it is animated) is left as it was in `out`. Each copy is a
/// float load and store (a signalling NaN comes out quiet).
pub fn spline_merge_static_lanes(mask: u8, statics: [u32; 4], defaults: [u32; 4], out: &mut [u32; 4]) {
    let none = !u32::from(mask);
    let neither = ((none as i32) >> 4) as u32 & none & 0xF;
    for lane in 0..4 {
        if mask & (1 << lane) != 0 {
            out[lane] = copy_f32_x87(statics[lane]);
        } else if neither & (1 << lane) != 0 {
            out[lane] = copy_f32_x87(defaults[lane]);
        }
    }
}

/// FUN_009f98b0 (the degree-1 entry of the table `0xCDF60C`): the linear blend of two 4-float control points
/// `ctrl[0..4]` and `ctrl[4..8]` at the parameter `t` between the two knot values `knots[0]`, `knots[1]`:
/// with `a = t - k0` and `b = k1 - t` stored as floats, `u = a * float(1 / (a + b))` and `v = 1 - u`, each
/// stored as a float, lane `i` is `ctrl[i] * v + ctrl[4 + i] * u`, stored as a float.
pub fn spline_blend_linear(t: f32, knots: [f32; 2], ctrl: &[f32; 8]) -> [f32; 4] {
    let a = f64::from((f64::from(t) - f64::from(knots[0])) as f32);
    let b = f64::from((f64::from(knots[1]) - f64::from(t)) as f32);
    let inv = (1.0 / (a + b)) as f32;
    let u = (f64::from(inv) * a) as f32;
    let v = (1.0 - f64::from(u)) as f32;
    let (u, v) = (f64::from(u), f64::from(v));
    let c = |i: usize| f64::from(ctrl[i]);
    [(c(4) * u + v * c(0)) as f32, (c(1) * v + c(5) * u) as f32, (c(2) * v + c(6) * u) as f32, (v * c(3) + c(7) * u) as f32]
}

/// FUN_009f9130 (the degree 2 and 3 entries of the table `0xCDF60C`): the basis functions of the `degree + 1`
/// control points at the parameter `t`, Cox-de Boor with a float stored after each step, and the blend of the
/// control points `ctrl[4 * k ..][..4]` by them. `knots` holds the `2 * degree` floats [`spline_read_knots`]
/// wrote: `left[j] = t - knots[degree - j]` and `right[j] = knots[degree - 1 + j] - t` for `j` in
/// `1..=degree`; each step is `temp = float(N[r] / (right[r + 1] + left[j - r]))`,
/// `N[r] = float(right[r + 1] * temp + saved)`, `saved = float(temp * left[j - r])`, and `N[j] = saved`. The
/// exe keeps these in one stack frame (`left` from `+0x40`, `N` from `+0x30`, `right` from `+0x20`), so for a
/// degree of 4 `right[4]` is `N[0]`'s cell; the cells here are the same. Lane `i` of the result is
/// the sum over the basis functions in order, each `float(ctrl[4k + i] * N[k] + sum)`. `None` where the
/// exe reads outside `knots` or `ctrl`, or past its frame (degree 6 and up).
pub fn spline_basis_blend(t: f32, degree: i32, knots: &[f32], ctrl: &[f32]) -> Option<[f32; 4]> {
    // the frame's float cells at `esp + 4 * i`
    let mut m = [0.0f32; 20];
    const NEW: usize = 0x30 / 4;
    const RIGHT: usize = 0x20 / 4;
    const LEFT: usize = 0x40 / 4;
    *m.get_mut(NEW)? = 1.0;
    let n = degree;
    for j in 1..=n.max(0) as usize {
        let at = (n as usize).checked_sub(j)?;
        *m.get_mut(LEFT + j)? = (f64::from(t) - f64::from(*knots.get(at)?)) as f32;
        *m.get_mut(RIGHT + j)? = (f64::from(*knots.get(n as usize - 1 + j)?) - f64::from(t)) as f32;
        let mut saved = 0.0f32;
        for r in 0..j {
            let basis = *m.get(NEW + r)?;
            let right = *m.get(RIGHT + r + 1)?;
            let left = *m.get(LEFT + j - r)?;
            let temp = (f64::from(basis) / (f64::from(right) + f64::from(left))) as f32;
            *m.get_mut(NEW + r)? = (f64::from(right) * f64::from(temp) + f64::from(saved)) as f32;
            saved = (f64::from(temp) * f64::from(left)) as f32;
        }
        *m.get_mut(NEW + j)? = saved;
    }
    let mut sums = [0.0f32; 4];
    for k in 0..=n.max(-1) {
        let basis = *m.get(NEW + usize::try_from(k).ok()?)?;
        for (i, sum) in sums.iter_mut().enumerate() {
            let c = *ctrl.get(4 * k as usize + i)?;
            *sum = (f64::from(c) * f64::from(basis) + f64::from(*sum)) as f32;
        }
    }
    Some(sums)
}

/// The evaluator the table `0xCDF60C` holds for a degree: 1 is [`spline_blend_linear`] (FUN_009f98b0), 2 and
/// 3 are [`spline_basis_blend`] (FUN_009f9130); entry 0 is null and the entries past 3 are not code, so those
/// are `None`. `knots` is the `2 * degree` floats [`spline_read_knots`] wrote, `ctrl` the control points.
pub fn spline_evaluate(u: f32, degree: u32, knots: &[f32; 6], ctrl: &[[f32; 4]; 4]) -> Option<[f32; 4]> {
    let flat: Vec<f32> = ctrl.iter().flatten().copied().collect();
    match degree {
        1 => Some(spline_blend_linear(u, [knots[0], knots[1]], flat[..8].try_into().ok()?)),
        2 | 3 => spline_basis_blend(u, degree as i32, &knots[..2 * degree as usize], &flat),
        _ => None,
    }
}

/// FUN_009f9940: one rotation track's value at `u`. With a high-nibble bit in `mask`, the knots and the control
/// points follow in the stream ([`spline_read_knots`] with `frame` and `scale`, [`spline_unpack_run`] of `kind`) and
/// the result is [`spline_evaluate`] of them; with only low-nibble bits, one rotation of `kind` is unpacked at the
/// cursor (rounded up to the kind's alignment) and the cursor moves by its size; with neither, the identity
/// `(0, 0, 0, 1)`. `None` where the exe reads outside `data` or calls a table entry that is not code.
pub fn spline_sample_rotation(data: &[u8], cursor: &mut u32, frame: u8, scale: f32, u: f32, mask: u8, kind: u32) -> Option<[f32; 4]> {
    if mask & 0xF0 != 0 {
        let mut knots = [0.0f32; 6];
        let read = spline_read_knots(data, cursor, frame, scale, &mut knots)?;
        let mut ctrl = [[0.0f32; 4]; 4];
        spline_unpack_run(data, cursor, kind, read.count as i32, read.degree as i32, read.span, &mut ctrl)?;
        return spline_evaluate(u, read.degree, &knots, &ctrl);
    }
    if mask & 0xF == 0 {
        return Some([0.0, 0.0, 0.0, 1.0]);
    }
    let align = *SPLINE_KIND_ALIGN.get(kind as usize)?;
    *cursor = cursor.wrapping_add(align).wrapping_sub(1) & !align.wrapping_sub(1);
    let q = spline_unpack_rotation(kind, data.get(*cursor as usize..)?)?;
    *cursor = cursor.wrapping_add(SPLINE_KIND_SIZE[kind as usize]);
    Some(q)
}

/// The byte size of one stored component by quantisation, the dwords at `0xB6B670` (FUN_009f9a20).
const SPLINE_COMPONENT_SIZE: [u32; 8] = [1, 2, 8, 4, 2, 1, 0, 1];
/// The number of animated lanes by the three range bits of a mask, the dwords at `0xB6B688` (FUN_009f9a20).
const SPLINE_RANGE_LANES: [u32; 8] = [0, 1, 1, 2, 1, 2, 2, 3];

/// What describes one track's sample to FUN_009f9a20: the frame byte and the knot scale ([`spline_read_knots`]'s `t`
/// and `scale`), the parameter `u`, the track's mask byte and its quantisation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplineTrackArgs {
    pub frame: u8,
    pub scale: f32,
    pub u: f32,
    pub mask: u8,
    pub quant: u32,
}

/// FUN_009f9a20: one translation, scale or float track's value (4 lanes as float words) at `u`, written to `out`.
/// A track's `mask` has a low nibble (lane `i` static: its value follows in the stream) and a high nibble (lane
/// `i` animated between a low and a high float that follow, its control points stored as bytes (`quant` 0) or
/// 16-bit words in the stream, scaled `low + (high - low) * raw / 255` or `/ 65535`). Lanes with neither bit take
/// `defaults`. With no high-nibble bit the result is [`spline_merge_static_lanes`] of the statics read; otherwise
/// the knots and `degree + 1` control points are read ([`spline_read_knots`], [`spline_evaluate`]) and `out` is the
/// evaluation. The cursor is rounded up to 4 first (and to 2 before the packed values) and ends after the
/// `count + 1` stored points. `None` where the exe reads outside `data`, calls a table entry that is not code, or
/// reads the uninitialised fourth lane (a mask with bit 3 or bit 7 set).
pub fn spline_sample_vector(data: &[u8], cursor: &mut u32, track: &SplineTrackArgs, defaults: [u32; 4], out: &mut [u32; 4]) -> Option<()> {
    let SplineTrackArgs { frame, scale, u, mask, quant } = *track;
    if mask & 0x88 != 0 {
        return None;
    }
    let mut knots = [0.0f32; 6];
    let (mut count, mut degree, mut span) = (0u32, 0u32, 0i32);
    if mask & 0xF0 != 0 {
        let read = spline_read_knots(data, cursor, frame, scale, &mut knots)?;
        (count, degree, span) = (read.count, read.degree, read.span);
    }
    *cursor = cursor.wrapping_add(3) & !3;
    let (mut statics, mut low, mut high) = ([0u32; 4], [0u32; 3], [0u32; 3]);
    for lane in 0..3 {
        if mask & (1 << lane) != 0 {
            statics[lane] = copy_f32_x87(word_at(data, *cursor as usize)?);
            *cursor = cursor.wrapping_add(4);
        } else if mask & (0x10 << lane) != 0 {
            low[lane] = copy_f32_x87(word_at(data, *cursor as usize)?);
            *cursor = cursor.wrapping_add(4);
            high[lane] = copy_f32_x87(word_at(data, *cursor as usize)?);
            *cursor = cursor.wrapping_add(4);
        }
    }
    if mask & 0xF0 == 0 {
        spline_merge_static_lanes(mask, statics, defaults, out);
        return Some(());
    }
    let component = *SPLINE_COMPONENT_SIZE.get(quant as usize)?;
    *cursor = cursor.wrapping_add(1) & !1;
    let animated = SPLINE_RANGE_LANES[usize::from((mask >> 4) & 7)];
    let mut at = (span.wrapping_sub(degree as i32) as u32).wrapping_mul(component).wrapping_mul(animated).wrapping_add(*cursor);
    let neither = {
        let none = !u32::from(mask);
        ((none as i32) >> 4) as u32 & none & 0xF
    };
    let mut ctrl = [[0.0f32; 4]; 4];
    for point in ctrl.iter_mut().take(degree as usize + 1) {
        for lane in 0..3 {
            if mask & (0x10 << lane) == 0 {
                continue;
            }
            let (raw, whole) = if quant == 0 {
                (f64::from(*data.get(at as usize)?), 255.0)
            } else {
                let b = data.get(at as usize..(at as usize).checked_add(2)?)?;
                (f64::from(u16::from_le_bytes([b[0], b[1]])), 65535.0)
            };
            at = at.wrapping_add(if quant == 0 { 1 } else { 2 });
            let (lo, hi) = (f64::from(f32::from_bits(low[lane])), f64::from(f32::from_bits(high[lane])));
            point[lane] = ((hi - lo) * (raw / whole) + lo) as f32;
        }
        for lane in 0..4 {
            if mask & (1 << lane) != 0 {
                point[lane] = f32::from_bits(statics[lane]);
            } else if neither & (1 << lane) != 0 {
                point[lane] = f32::from_bits(copy_f32_x87(defaults[lane]));
            }
        }
    }
    let q = spline_evaluate(u, degree, &knots, &ctrl)?;
    *cursor = cursor.wrapping_add((count.wrapping_add(1)).wrapping_mul(component).wrapping_mul(animated));
    *out = q.map(f32::to_bits);
    Some(())
}

/// The defaults of a translation track, the four floats at `0xBF65E0`.
pub const SPLINE_TRANSLATION_DEFAULT: [u32; 4] = [0, 0, 0, 0];
/// The defaults of a scale track, the four floats at `0xBF6600` (1, 1, 1, 0).
pub const SPLINE_SCALE_DEFAULT: [u32; 4] = [0x3F80_0000, 0x3F80_0000, 0x3F80_0000, 0];

/// FUN_009f9eb0 (thiscall, `ret 0x18`), a rotation track: [`spline_sample_rotation`] with the object's `+0x3C` as
/// `scale`, then the cursor rounded up to 4.
pub fn spline_sample_rotation_track(data: &[u8], cursor: &mut u32, knot_scale: f32, u: f32, frame: u8, mask: u8, kind: u32) -> Option<[f32; 4]> {
    let q = spline_sample_rotation(data, cursor, frame, knot_scale, u, mask, kind)?;
    *cursor = cursor.wrapping_add(3) & !3;
    Some(q)
}

/// FUN_009f9f00 and FUN_009f9fb0 (thiscall, `ret 0x18`), a translation or a scale track (`defaults` are
/// [`SPLINE_TRANSLATION_DEFAULT`] and [`SPLINE_SCALE_DEFAULT`]): with a zero `mask` byte the defaults are the
/// value, else [`spline_sample_vector`] with the object's `+0x3C` as `scale`; the cursor is then rounded up to 4.
pub fn spline_sample_vector_track(data: &[u8], cursor: &mut u32, track: &SplineTrackArgs, defaults: [u32; 4]) -> Option<[u32; 4]> {
    let copied = defaults.map(copy_f32_x87);
    let out = if track.mask == 0 {
        copied
    } else {
        let mut out = [0u32; 4];
        spline_sample_vector(data, cursor, track, copied, &mut out)?;
        out
    };
    *cursor = cursor.wrapping_add(3) & !3;
    Some(out)
}

/// FUN_009fa060 (thiscall, `ret 0x18`), a float track: with a zero `mask` byte the value is 0, else lane 0 of
/// [`spline_sample_vector`] over zero defaults; the cursor is then rounded up to 4.
pub fn spline_sample_float_track(data: &[u8], cursor: &mut u32, knot_scale: f32, u: f32, frame: u8, mask: u8, quant: u32) -> Option<u32> {
    let value = if mask == 0 {
        0
    } else {
        let mut local = [0u32; 4];
        spline_sample_vector(data, cursor, &SplineTrackArgs { frame, scale: knot_scale, u, mask, quant }, [0; 4], &mut local)?;
        copy_f32_x87(local[0])
    };
    *cursor = cursor.wrapping_add(3) & !3;
    Some(value)
}

/// FUN_009fa270 (thiscall, vtable slot 4 of `0xB6B274`, the profiler's start and end marks left out): the
/// local pose of the first `num_tracks` transform tracks and `num_floats` float tracks at `time`. The block and
/// the time inside it are [`spline_block_time`]'s; the block's bytes start at `streams.offsets[block]` in `data` with
/// four header bytes per transform track `h0..h3` (a translation track of mask `h1` and quantisation `h0 & 3`, a
/// rotation track of mask `h2` and kind `(h0 >> 2) & 15`, a scale track of mask `h3` and quantisation `h0 >> 6`),
/// their values in one stream from `stream_idx` on; the float tracks' header bytes follow the transform
/// headers (mask `b & 0xF9`, quantisation `(b >> 1) & 3`) and their values are a second stream at
/// `streams.streams[block]` after the block start (the table at `+0x4C`). Each transform is 12 floats: translation,
/// rotation, scale.
/// `None` where the exe reads outside the buffers or calls a table entry that is not code.
pub fn spline_sample_tracks(
    obj: &SplineSampleObject,
    streams: &SplineStreams,
    time: f32,
    num_tracks: u32,
    transforms: &mut [[f32; 12]],
    num_floats: u32,
    floats: &mut [f32],
) -> Option<()> {
    if floats.len() < num_floats as usize || transforms.len() < num_tracks as usize {
        return None;
    }
    let data = streams.data;
    let at = spline_block_time(obj, time);
    let block = usize::try_from(at.block).ok()?;
    let start = *streams.offsets.get(block)?;
    let mut head = start as usize;
    let mut cursor = start.wrapping_add(obj.stream_idx);
    for slot in transforms.iter_mut().take(num_tracks as usize) {
        let h = data.get(head..head.checked_add(4)?)?;
        *slot = spline_sample_transform(data, &mut cursor, obj.knot_scale, &at, h)?;
        head += 4;
    }
    let mut cursor = (*streams.streams.get(block)?).wrapping_add(start);
    let first = (start as usize).checked_add((obj.num_transform_tracks as u32 as usize).checked_mul(4)?)?;
    for (k, slot) in floats.iter_mut().take(num_floats as usize).enumerate() {
        let b = *data.get(first.checked_add(k)?)?;
        *slot = f32::from_bits(spline_sample_float_track(data, &mut cursor, obj.knot_scale, at.local, at.frame, b & 0xF9, u32::from((b >> 1) & 3))?);
    }
    Some(())
}

/// The tables and the data buffer the sampling functions read: the block offsets (`+0x40`), the stream offsets
/// (`+0x4C`, `+0x58` or `+0x64` by function) and the data buffer (`+0x70`).
#[derive(Debug, Clone, Copy)]
pub struct SplineStreams<'a> {
    pub offsets: &'a [u32],
    pub streams: &'a [u32],
    pub data: &'a [u8],
}

/// The three tracks of one transform (translation, rotation, scale) from its four header bytes `h`, in the order
/// FUN_009fa270 and FUN_009fa430 call 0x9F9F00, 0x9F9EB0 and 0x9F9FB0.
fn spline_sample_transform(data: &[u8], cursor: &mut u32, knot_scale: f32, at: &SplineBlockTime, h: &[u8]) -> Option<[f32; 12]> {
    let track = |mask: u8, quant: u32| SplineTrackArgs { frame: at.frame, scale: knot_scale, u: at.local, mask, quant };
    let tr = spline_sample_vector_track(data, cursor, &track(h[1], u32::from(h[0] & 3)), SPLINE_TRANSLATION_DEFAULT)?;
    let rot = spline_sample_rotation_track(data, cursor, knot_scale, at.local, at.frame, h[2], u32::from((h[0] >> 2) & 0xF))?;
    let sc = spline_sample_vector_track(data, cursor, &track(h[3], u32::from(h[0] >> 6)), SPLINE_SCALE_DEFAULT)?;
    let mut out = [0.0f32; 12];
    for i in 0..4 {
        out[i] = f32::from_bits(tr[i]);
        out[4 + i] = rot[i];
        out[8 + i] = f32::from_bits(sc[i]);
    }
    Some(out)
}

/// FUN_009fa430 (thiscall, vtable slot 5): the transform tracks listed in `tracks` (16-bit indices) at `time`. A
/// negative index or one at or past `num_transform_tracks` gives 12 zero floats; else the track's header bytes
/// are at `offsets[block] + 4 * index` and its values at `track_streams[numTracks * block + index]` after the
/// block start (the table at `+0x58`), written as [`spline_sample_tracks`] does.
pub fn spline_sample_listed_tracks(
    obj: &SplineSampleObject,
    streams: &SplineStreams,
    time: f32,
    tracks: &[i16],
    transforms: &mut [[f32; 12]],
) -> Option<()> {
    let SplineStreams { offsets, streams: track_streams, data } = *streams;
    let at = spline_block_time(obj, time);
    let block = usize::try_from(at.block).ok()?;
    let start = *offsets.get(block)?;
    for (k, &index) in tracks.iter().enumerate() {
        let slot = transforms.get_mut(k)?;
        if index < 0 || i32::from(index) >= obj.num_transform_tracks {
            *slot = [0.0; 12];
            continue;
        }
        let head = (start as usize).checked_add(4 * index as usize)?;
        let h = data.get(head..head.checked_add(4)?)?;
        let slot_index = (obj.num_transform_tracks as usize).checked_mul(block)?.checked_add(index as usize)?;
        let mut cursor = (*track_streams.get(slot_index)?).wrapping_add(start);
        *slot = spline_sample_transform(data, &mut cursor, obj.knot_scale, &at, h)?;
    }
    Some(())
}

/// FUN_009fa580 (thiscall, vtable slot 6): the float tracks listed in `tracks` at `time`; an index outside
/// `0..num_float_tracks` gives 0, else the mask byte is at `offsets[block] + 4 * numTransformTracks + index` and
/// the values at `track_streams[numFloatTracks * block + index]` after the block start (the table at `+0x64`).
pub fn spline_sample_listed_floats(
    obj: &SplineSampleObject,
    streams: &SplineStreams,
    time: f32,
    tracks: &[i16],
    floats: &mut [f32],
) -> Option<()> {
    let SplineStreams { offsets, streams: track_streams, data } = *streams;
    let at = spline_block_time(obj, time);
    let block = usize::try_from(at.block).ok()?;
    let start = *offsets.get(block)?;
    for (k, &index) in tracks.iter().enumerate() {
        let slot = floats.get_mut(k)?;
        if index < 0 || i32::from(index) >= obj.num_float_tracks {
            *slot = 0.0;
            continue;
        }
        let slot_index = (obj.num_float_tracks as usize).checked_mul(block)?.checked_add(index as usize)?;
        let mut cursor = (*track_streams.get(slot_index)?).wrapping_add(start);
        let b_at = (start as usize).checked_add((obj.num_transform_tracks as u32 as usize).checked_mul(4)?)?.checked_add(index as usize)?;
        let b = *data.get(b_at)?;
        *slot = f32::from_bits(spline_sample_float_track(data, &mut cursor, obj.knot_scale, at.local, at.frame, b & 0xF9, u32::from((b >> 1) & 3))?);
    }
    Some(())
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
            // FUN_009f0f80: frames = transforms / tracks, or with no transform track floats /
            // float tracks (`idiv` at 0x9F0F94: no track of either kind divides by zero)
            let num_frames = if num_tracks != 0 {
                total / num_tracks
            } else {
                let n_ft = i32_le(pk, obj + W_OFF_NUM_FT).max(0) as usize;
                if n_ft == 0 {
                    return Err("interleaved animation: no transform or float track (0x9F0F94 divides by zero)".into());
                }
                i32_le(pk, obj + 0x30).max(0) as usize / n_ft
            };
            // no frame: 0x9F1830 copies frame -1 at or past the duration (a read before the array)
            if num_frames == 0 {
                return Err("interleaved animation: 0 frames (0x9F1830 reads frame -1)".into());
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

    /// FUN_009f1270 (`InterleavedHeader::sample_tracks`, verified bit for bit against the exe by
    /// `fnv_i1_formats_anim`) and the eager interleaved sampler (`AnimClip::sample_local`, FUN_009f1830)
    /// give the same bits for the same clip and time before the clip's duration.
    #[test]
    fn interleaved_subset_sampler_matches_sample_local() {
        let (nt, nf) = (5usize, 7usize);
        let mut s = 0x1234_5678u32;
        let mut rnd = || {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (s >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
        };
        let frames: Vec<QsTransform> = (0..nt * nf)
            .map(|_| QsTransform {
                translation: [rnd() * 9.0, rnd() * 9.0, rnd() * 9.0],
                rotation: [rnd(), rnd(), rnd(), rnd()],
                scale: [1.0 + rnd() * 0.3, 1.0 + rnd() * 0.3, 1.0 + rnd() * 0.3],
            })
            .collect();
        let clip = AnimClip { anim_type: AnimType::Interleaved, duration: 1.7, num_tracks: nt, num_frames: nf, track_to_bone: Vec::new(), decoded: true, frames: frames.clone(), dofs: None };
        let flat: Vec<f32> = frames
            .iter()
            .flat_map(|q| {
                let (t, r, c) = (q.translation, q.rotation, q.scale);
                [t[0], t[1], t[2], 0.0, r[0], r[1], r[2], r[3], c[0], c[1], c[2], 0.0]
            })
            .collect();
        let h = InterleavedHeader { duration: 1.7, num_transform_tracks: nt as i32, num_float_tracks: 0, transforms: 0, transform_count: (nt * nf) as i32, floats: 0, float_count: 0 };
        let indices: Vec<i16> = (0..nt as i16).collect();
        for k in 0..400 {
            let time = 1.7 * (k as f32) / 400.0;
            let want = clip.sample_local(time);
            let mut out = vec![[0.0f32; 12]; nt];
            h.sample_tracks(&flat, time, &indices, nt as u32, &mut out).expect("in range");
            for (t, q) in want.iter().enumerate() {
                let o = out[t];
                let got = [o[0], o[1], o[2], o[4], o[5], o[6], o[7], o[8], o[9], o[10]];
                let exp = [q.translation[0], q.translation[1], q.translation[2], q.rotation[0], q.rotation[1], q.rotation[2], q.rotation[3], q.scale[0], q.scale[1], q.scale[2]];
                for (g, e) in got.iter().zip(exp) {
                    assert_eq!(g.to_bits(), e.to_bits(), "time {time} track {t}");
                }
            }
        }
    }

    #[test]
    fn exe_mask_counts_agree_with_decoder_on_canonical_masks() {
        let (mut diff_dyn, mut diff_canon, mut diff_static) = (0u32, 0u32, 0u32);
        for m in 0..=u16::MAX {
            let d = mask_dynamic_counts(&[m], 1).unwrap();
            let exe_dyn = (d[0] + d[1] + d[2]) as usize;
            let port_dyn = dynamic_dof_count(&[m], 1);
            let c = mask_counts(&[m], 1, 0).unwrap();
            let exe_static = (c.static_pos + c.static_rot + c.static_scale) as usize;
            let (low, u) = (m as u32, (m as u32) >> 6);
            let mut n = 0;
            if low & 3 != 2 { n += POS_SUBS.iter().filter(|(b, _)| u & b == 0).count(); }
            if (low >> 2) & 3 != 2 { n += ROT_SUBS.iter().filter(|(b, _)| u & b == 0).count(); }
            if (low >> 4) & 3 != 2 { n += SCALE_SUBS.iter().filter(|(b, _)| u & b == 0).count(); }
            if exe_dyn != port_dyn { diff_dyn += 1; }
            if exe_static != n { diff_static += 1; }
            let canon = (0..3).all(|g| { let ty = (low >> (2 * g)) & 3; ty == 0 || (ty <= 2 && match g { 0 => u & 7, 1 => u & 0x78, _ => u & 0x380 } == 0) });
            if canon && (exe_dyn != port_dyn || exe_static != n) { diff_canon += 1; }
        }
        // Masks whose identity and all-static groups carry no selector bits (what `encode_static_mask`
        // writes): the exe's counts (FUN_009fadb0) equal the decoder's. Other masks differ (34911 of 65536:
        // `diff_dyn`, `diff_static`), since the exe counts selector bits whatever the group type.
        assert_eq!(diff_canon, 0);
        assert!(diff_dyn > 0 && diff_dyn == diff_static);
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

/// The exe's bit budget, FUN_009fd810, against the vectors the exe returned (`tests/fn_vectors/009fd810.vec`).
#[cfg(test)]
mod fn_vectors {
    use super::wv_bit_budget;
    use crate::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The inputs are `s0` (the count, a 4-byte int) and `s1` (the 16-byte buffer whose byte 0 is the bit width
    /// and byte 1 the preserved count). The result is `eax`. Every row must have returned.
    #[test]
    fn fn_009fd810_wv_bit_budget() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/009fd810.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x009fd810"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let count = c.input_u32(0) as usize;
            let (bw, preserved) = (c.inputs[1][0] as u32, c.inputs[1][1] as usize);
            assert_eq!(wv_bit_budget(count, bw, preserved) as u32, c.output_u32(0), "case {}: count {count:#x}, bw {bw}, preserved {preserved}", c.index);
        }
    }
}

/// Every shipped delta and wavelet clip's static masks, counted by the exe's FUN_009fadb0 and by the decoder.
#[cfg(all(test, feature = "retail"))]
mod retail_masks {
    use super::*;
    use crate::animgroup::parse_animgroup;
    use crate::ffcs::load_ffcs_archive;
    use crate::sges::decompress_block;
    use crate::types::TYPE_ID_ANIMATION;
    use std::path::Path;

    /// The decoder's static count of one transform mask: the non-identity groups' selector bits that are clear.
    fn decoder_static_count(m: u16) -> usize {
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
    }

    #[test]
    fn shipped_clips_mask_counts_exe_vs_decoder() {
        let wad = crate::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
        let mut file = std::fs::File::open(&wad).unwrap_or_else(|e| panic!("{}: {e}", wad.display()));
        let size = file.metadata().unwrap().len();
        let archive = load_ffcs_archive(&mut file, size).unwrap_or_else(|e| panic!("{}: {e}", wad.display()));
        let mut blocks: Vec<u16> = archive.aset.iter().filter(|a| a.type_id == TYPE_ID_ANIMATION).map(|a| a.block_index()).collect();
        blocks.sort_unstable();
        blocks.dedup();
        let (mut clips, mut objects, mut masks_read, mut float_masks) = (0usize, 0usize, 0usize, 0usize);
        let (mut delta_n, mut wavelet_n) = (0usize, 0usize);
        let mut differing: Vec<String> = Vec::new();
        let mut differing_clips = std::collections::BTreeSet::new();
        for b in blocks {
            let data = decompress_block(&mut file, &archive.indx, b).unwrap_or_else(|e| panic!("block {b}: {e}"));
            let group = parse_animgroup(&data).unwrap_or_else(|e| panic!("block {b}: {e}"));
            for c in group.clips.iter().filter(|c| c.havok_len != 0) {
                clips += 1;
                let pk_all = c.packfile(&data).unwrap_or_else(|e| panic!("block {b} clip 0x{:08X}: {e}", c.name_hash));
                let start = find_sub(pk_all, &HAVOK_MAGIC).unwrap_or(0);
                let pk = &pk_all[start..];
                let raw = parse_packfile_raw(pk).unwrap_or_else(|e| panic!("clip 0x{:08X}: {e}", c.name_hash));
                for (src, cname) in &raw.vfixups {
                    let (db, sm_idx_off, is_delta) = match cname.as_str() {
                        "hkaWaveletSkeletalAnimation" => (WAVELET_STRUCT_SIZE, W_OFF_STATIC_MASK_IDX, false),
                        "hkaDeltaCompressedSkeletalAnimation" => (DELTA_STRUCT_SIZE, D_OFF_STATIC_MASK_IDX, true),
                        _ => continue,
                    };
                    let obj = raw.obj_abs(*src);
                    let n_tt = u32_le(pk, obj + W_OFF_NUM_TT) as usize;
                    let n_ft = u32_le(pk, obj + W_OFF_NUM_FT) as usize;
                    let at = obj + db + u32_le(pk, obj + sm_idx_off) as usize;
                    let ms: Vec<u16> = (0..n_tt + n_ft)
                        .map(|i| {
                            let o = at + 2 * i;
                            u16::from_le_bytes([pk[o], pk[o + 1]])
                        })
                        .collect();
                    objects += 1;
                    if is_delta {
                        delta_n += 1;
                    } else {
                        wavelet_n += 1;
                    }
                    masks_read += n_tt;
                    float_masks += n_ft;
                    let counts = mask_counts(&ms, n_tt as u32, n_ft as u32).expect("masks cover the tracks");
                    for (i, &m) in ms.iter().take(n_tt).enumerate() {
                        let d = mask_dynamic_counts(&[m], 1).unwrap();
                        let exe_dyn = (d[0] + d[1] + d[2]) as usize;
                        let one = mask_counts(&[m], 1, 0).unwrap();
                        let exe_static = (one.static_pos + one.static_rot + one.static_scale) as usize;
                        if exe_dyn != dynamic_dof_count(&[m], 1) || exe_static != decoder_static_count(m) {
                            differing_clips.insert(c.name_hash);
                            differing.push(format!(
                                "clip 0x{:08X} {} track {i} mask 0x{m:04X}: exe dynamic {exe_dyn} static {exe_static}, decoder dynamic {} static {}",
                                c.name_hash,
                                if is_delta { "delta" } else { "wavelet" },
                                dynamic_dof_count(&[m], 1),
                                decoder_static_count(m)
                            ));
                        }
                    }
                    let exe_total_dyn = (counts.dynamic_pos + counts.dynamic_rot + counts.dynamic_scale + counts.dynamic_floats) as usize;
                    let port_total_dyn = dynamic_dof_count(&ms, n_tt);
                    if exe_total_dyn != port_total_dyn {
                        differing_clips.insert(c.name_hash);
                    }
                }
            }
        }
        println!(
            "mask counts: {clips} clips, {objects} animation objects ({delta_n} delta, {wavelet_n} wavelet; the masks are one array per animation object, not per block), {masks_read} transform masks, {float_masks} float masks, {} differing masks in {} clips",
            differing.len(),
            differing_clips.len()
        );
        for l in &differing {
            println!("DIFF {l}");
        }
        assert!(clips > 0 && objects > 0 && masks_read > 0 && delta_n > 0 && wavelet_n > 0, "the test read nothing");
        assert!(differing.is_empty() && differing_clips.is_empty(), "{} masks differ", differing.len());
    }
}
