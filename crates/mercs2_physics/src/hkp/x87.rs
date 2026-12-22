//! The precision rule of the executable's Havok code.
//!
//! The motion virtuals, the integrators and the world step are x87 code. The main thread runs it with
//! the FPU control word `0x027F` (53-bit precision, round to nearest; the thread contexts of the
//! capture `20261103_new-game-first-mission-start`), and the integrator's replay against that capture is
//! bit-exact only under that model (`step_and_integrate.md` §6). On the x87 stack a value keeps that
//! precision through a whole expression and becomes a float only where the code stores one
//! (`fstp dword`).
//!
//! So here an x87 expression is evaluated in `f64`: every `fld dword` is [`ld`] (exact), a `fld qword`
//! constant is an `f64` literal, and every `fstp dword` is [`st`] (round to nearest even). The x87
//! registers keep a 15-bit exponent at 53-bit precision; `f64`'s 11 bits differ from that only for
//! results past ±1e308 or under 1e-308, which no product or sum of floats reaches.
//!
//! The SSE scalar code the motion code calls (the quaternion multiply `0x423F80`, the normalize
//! `0x423EB0`, the point velocity `FUN_00412710`) is plain `f32` ([`super::sse`]). The game's actions
//! mix the two: scalar SSE with x87 runs between a `fld` and its `fstp dword`.

//!
//! Every NaN these helpers give is built from integer bits: Rust leaves the sign and payload of a NaN that a float
//! operation or an `as` cast produces unspecified (RFC 3514), and LLVM's constant folder and arm64's default NaN
//! (positive) both differ from the x87. The host's float result is read only by `is_nan` and when it is a number.

/// The quiet bit of an `f64` NaN (the fraction's top bit).
const QUIET: u64 = 0x0008_0000_0000_0000;

/// The x87 real indefinite at 53 bits: the result of an invalid operation of numbers (sign set).
pub const INDEFINITE: u64 = 0xFFF8_0000_0000_0000;

/// `fld dword`: a float onto the x87 stack, exactly. A NaN keeps its sign and its fraction (moved to the top of the
/// wider fraction) and is quieted, as `fld` quiets a signalling NaN.
#[inline]
pub fn ld(x: f32) -> f64 {
    if x.is_nan() {
        let b = u64::from(x.to_bits());
        f64::from_bits(((b >> 31) << 63) | 0x7FF0_0000_0000_0000 | QUIET | ((b & 0x007F_FFFF) << 29))
    } else {
        f64::from(x)
    }
}

/// `fstp dword`: the x87 value stored as a float, rounded to nearest even. A NaN keeps its sign and the top 23 bits
/// of its fraction (the low bits are dropped), quiet: the indefinite stores as `0xFFC00000`.
#[inline]
pub fn st(x: f64) -> f32 {
    if x.is_nan() {
        let b = x.to_bits() | QUIET;
        f32::from_bits((((b >> 63) as u32) << 31) | 0x7F80_0000 | ((b >> 29) as u32 & 0x007F_FFFF))
    } else {
        x as f32
    }
}

/// The result of one x87 operation on `a` and `b`, by the x87 column of Intel's "Rules for Handling NaNs" (SDM
/// Vol. 1 §4.8.3.5): `r` unless it is a NaN; then the one operand that is a NaN; of two NaNs the one with the
/// larger significand (whatever the signs); with no NaN operand (an invalid operation) the real indefinite, whose
/// sign is set. (SSE takes the first operand instead; this is not SSE's rule.)
///
/// The operands reach here quiet: [`ld`] quiets a signalling NaN as `fld` does. A signalling `f64` operand (none is
/// known in the ported code) is quieted in the result; its fraction's top bit is clear, so "larger significand"
/// already gives the table's "SNaN and QNaN → the QNaN".
///
/// Two NaNs with the same significand and opposite signs (a tie): the SDM states no rule. The exe's vectors, run by the
/// harness's emulator (Unicorn, QEMU's model of the x87; not a processor), keep the NaN whose sign bit is clear,
/// whichever operand it is: `008a81d0.vec` case 297 (`FADD` `0x8A8E14`, positive is the destination),
/// `00893280.vec` case 2 (`FADDP` `0x89331E`, positive is the source), `009470b0.vec` cases 0, 1 and 14 (`FMULP`
/// `0x94715C`, positive is the destination in case 0 and the source in case 1). So the tie keeps the positive one. That
/// is INFERRED for hardware, not proven: a run on a real x86 is still wanted to confirm it. Two equal NaNs are that
/// NaN.
///
/// The result is built from bits: the operand's, quieted, or [`INDEFINITE`]; `r` is returned only as a number.
#[inline]
pub fn nan(r: f64, a: f64, b: f64) -> f64 {
    const FRACTION: u64 = 0x000F_FFFF_FFFF_FFFF;
    if !r.is_nan() {
        return r;
    }
    let (ab, bb) = (a.to_bits(), b.to_bits());
    let bits = match (a.is_nan(), b.is_nan()) {
        (true, false) => ab,
        (false, true) => bb,
        (true, true) => {
            let (fa, fb) = (ab & FRACTION, bb & FRACTION);
            if fa > fb || ab == bb {
                ab
            } else if fb > fa {
                bb
            } else if ab >> 63 == 0 {
                ab
            } else {
                bb
            }
        }
        (false, false) => INDEFINITE,
    };
    f64::from_bits(bits | QUIET)
}

/// `fadd`.
#[inline]
pub fn fadd(a: f64, b: f64) -> f64 {
    nan(a + b, a, b)
}

/// `fsub`: a − b.
#[inline]
pub fn fsub(a: f64, b: f64) -> f64 {
    nan(a - b, a, b)
}

/// `fmul`.
#[inline]
pub fn fmul(a: f64, b: f64) -> f64 {
    nan(a * b, a, b)
}

/// `fdiv`: a / b.
#[inline]
pub fn fdiv(a: f64, b: f64) -> f64 {
    nan(a / b, a, b)
}

/// `FUN_00401740` (`fld dword; fsqrt`): the root on the x87 stack.
#[inline]
pub fn fsqrt(x: f32) -> f64 {
    let x = ld(x);
    nan(x.sqrt(), x, x)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(bits: u64) -> f64 {
        f64::from_bits(bits)
    }

    /// The x87 column of SDM Vol. 1 §4.8.3.5's table: one NaN operand is the result, two give the larger
    /// significand whatever the order and signs, an invalid operation of numbers the real indefinite.
    #[test]
    fn the_documented_nan_cases() {
        let (pos, neg_big) = (0x7FF8_0000_0000_0001, 0xFFF8_0000_0000_0002);
        assert_eq!(fadd(q(pos), 1.0).to_bits(), pos, "a QNaN and a number");
        assert_eq!(fmul(2.0, q(neg_big)).to_bits(), neg_big, "a number and a QNaN");
        assert_eq!(fadd(q(pos), q(neg_big)).to_bits(), neg_big, "the larger significand, second");
        assert_eq!(fsub(q(neg_big), q(pos)).to_bits(), neg_big, "the larger significand, first");
        assert_eq!(fdiv(q(0xFFF8_0000_0000_0000), q(0x7FF8_0000_0000_0003)).to_bits(), 0x7FF8_0000_0000_0003, "the larger significand over the sign");
        assert_eq!(fadd(q(pos), q(pos)).to_bits(), pos, "two equal NaNs");
        assert_eq!(fsub(f64::INFINITY, f64::INFINITY).to_bits(), 0xFFF8_0000_0000_0000, "∞ − ∞: the real indefinite");
        assert_eq!(fmul(0.0, f64::INFINITY).to_bits(), 0xFFF8_0000_0000_0000, "0 · ∞");
        assert_eq!(st(fadd(ld(f32::from_bits(0xFFC0_0000)), 1.0)).to_bits(), 0xFFC0_0000, "the default float NaN through the stack");
    }

    /// Compile-time-constant NaN operands, which LLVM folds in a release build: every result's bits are still the
    /// x87's (a release build of a host-float `ld`/`st` gave 0x7FC00000 for the first row).
    #[test]
    fn constant_nan_operands_keep_the_x87_bits() {
        const DEFAULT_F: f32 = f32::from_bits(0xFFC0_0000);
        const POS_F: f32 = f32::from_bits(0x7FC0_1234);
        const SIGNALLING_F: f32 = f32::from_bits(0xFF80_0001);
        const PAYLOAD: f64 = f64::from_bits(0x7FF8_0000_DEAD_BEEF);
        const NEG_BIG: f64 = f64::from_bits(0xFFFC_0000_0000_0000);
        assert_eq!(st(fadd(ld(DEFAULT_F), 1.0)).to_bits(), 0xFFC0_0000, "the default float NaN through the stack");
        assert_eq!(st(fmul(2.0, ld(POS_F))).to_bits(), 0x7FC0_1234, "a positive payload NaN through the stack");
        assert_eq!(ld(DEFAULT_F).to_bits(), INDEFINITE, "fld dword of the default NaN is the indefinite");
        assert_eq!(ld(POS_F).to_bits(), 0x7FF8_0246_8000_0000, "fld dword keeps the payload at the fraction's top");
        assert_eq!(ld(SIGNALLING_F).to_bits(), 0xFFF8_0000_2000_0000, "fld dword quiets a signalling NaN");
        assert_eq!(st(PAYLOAD).to_bits(), 0x7FC0_0006, "fstp dword drops the fraction's low 29 bits");
        assert_eq!(st(f64::from_bits(INDEFINITE)).to_bits(), 0xFFC0_0000, "fstp dword of the indefinite");
        assert_eq!(fsub(1.0, PAYLOAD).to_bits(), PAYLOAD.to_bits(), "a number and a NaN");
        assert_eq!(fdiv(PAYLOAD, NEG_BIG).to_bits(), NEG_BIG.to_bits(), "the larger significand over the sign");
        assert_eq!(fadd(f64::INFINITY, f64::NEG_INFINITY).to_bits(), INDEFINITE, "∞ + −∞");
        assert_eq!(fdiv(0.0, 0.0).to_bits(), INDEFINITE, "0 / 0");
        assert_eq!(fmul(f64::INFINITY, 0.0).to_bits(), INDEFINITE, "∞ · 0");
        assert_eq!(fsqrt(-1.0).to_bits(), INDEFINITE, "fsqrt of a negative number");
        assert_eq!(fsqrt(DEFAULT_F).to_bits(), INDEFINITE, "fsqrt of the default NaN is that NaN");
        assert_eq!(st(fsqrt(POS_F)).to_bits(), 0x7FC0_1234, "fsqrt of a payload NaN is that NaN");
        assert_eq!(nan(f64::NAN, f64::from_bits(0x7FF0_0000_0000_0001), 1.0).to_bits(), 0x7FF8_0000_0000_0001, "a signalling f64 operand is quieted");
    }

    /// The tie (same significand, opposite signs), which the SDM leaves open: the emulator's vectors keep the NaN with
    /// the sign bit clear, in either operand order.
    #[test]
    fn the_qnan_tie_keeps_the_positive_nan() {
        let (neg, pos) = (0xFFF8_0000_0000_0000, 0x7FF8_0000_0000_0000);
        assert_eq!(fadd(q(neg), q(pos)).to_bits(), pos, "positive second");
        assert_eq!(fmul(q(pos), q(neg)).to_bits(), pos, "positive first");
    }
}
