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

/// The result of one x87 operation on `a` and `b`: `r` unless it is a NaN; then the first operand that
/// is a NaN; then the real indefinite, whose sign is set.
#[inline]
pub fn nan(r: f64, a: f64, b: f64) -> f64 {
    if !r.is_nan() {
        r
    } else if a.is_nan() {
        a
    } else if b.is_nan() {
        b
    } else {
        f64::from_bits(0xFFF8_0000_0000_0000)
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
