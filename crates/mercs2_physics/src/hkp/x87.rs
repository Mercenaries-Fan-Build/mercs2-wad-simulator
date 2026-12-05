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

/// `fld dword`: a float onto the x87 stack, exactly.
#[inline]
pub fn ld(x: f32) -> f64 {
    f64::from(x)
}

/// `fstp dword`: the x87 value stored as a float, rounded to nearest even.
#[inline]
pub fn st(x: f64) -> f32 {
    x as f32
}

/// The result of one x87 operation on `a` and `b`, by the x87 column of Intel's "Rules for Handling NaNs" (SDM
/// Vol. 1 §4.8.3.5): `r` unless it is a NaN; then the one operand that is a NaN; of two NaNs the one with the
/// larger significand (whatever the signs); with no NaN operand (an invalid operation) the real indefinite, whose
/// sign is set. (SSE takes the first operand instead; this is not SSE's rule.)
///
/// The operands reach here quiet: [`ld`] quiets a signalling NaN as `fld` does. So the table's "SNaN and QNaN →
/// the QNaN" for a signalling memory operand against a quiet one on the stack is not told apart from two quiet
/// ones (no such case is known in the ported code).
///
/// Two NaNs with the same significand and opposite signs (a tie): the SDM states no rule and no hardware run has
/// shown one, so it panics, a hard error, until a real x86 run settles it (Rosetta's x87 is not trusted). Two
/// equal NaNs are that NaN.
#[inline]
pub fn nan(r: f64, a: f64, b: f64) -> f64 {
    const FRACTION: u64 = 0x000F_FFFF_FFFF_FFFF;
    if !r.is_nan() {
        return r;
    }
    match (a.is_nan(), b.is_nan()) {
        (true, false) => a,
        (false, true) => b,
        (true, true) => {
            let (fa, fb) = (a.to_bits() & FRACTION, b.to_bits() & FRACTION);
            if fa > fb || a.to_bits() == b.to_bits() {
                a
            } else if fb > fa {
                b
            } else {
                panic!("x87 QNaN tie: hardware rule unproven (SDM Vol. 1 §4.8.3.5 states none): operands {:016X} and {:016X}", a.to_bits(), b.to_bits())
            }
        }
        (false, false) => f64::from_bits(0xFFF8_0000_0000_0000),
    }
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
        // black_box keeps the operand a run-time value: a constant NaN expression compiled in release gives 0x7FC00000
        let default_nan = std::hint::black_box(f32::from_bits(0xFFC0_0000));
        assert_eq!(st(fadd(ld(default_nan), 1.0)).to_bits(), 0xFFC0_0000, "the default float NaN through the stack");
    }

    /// The tie (same significand, opposite signs), which the SDM leaves open, is a hard error.
    #[test]
    #[should_panic(expected = "x87 QNaN tie: hardware rule unproven")]
    fn the_qnan_tie_is_a_hard_error() {
        fadd(q(0xFFF8_0000_0000_0000), q(0x7FF8_0000_0000_0000));
    }
}
