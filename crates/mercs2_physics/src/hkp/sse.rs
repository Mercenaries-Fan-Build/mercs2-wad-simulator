//! Scalar SSE arithmetic as the executable's CPU gives it.
//!
//! `addss`, `subss`, `mulss` and `divss` round to nearest even, which `f32` arithmetic does on every
//! target. What a target's own arithmetic does not fix is the NaN an operation hands back: x86 gives
//! the first operand that is a NaN, quieted, and for an invalid operation of two numbers (0·∞, ∞ − ∞,
//! 0/0) the default NaN `0xFFC00000`, whose sign is set. The game actions' arithmetic goes through
//! these four so that a NaN has the executable's bits wherever the port is built.

/// The result of one SSE scalar operation on `a` and `b`: `r` unless it is a NaN; then the first
/// operand that is a NaN, quieted; then the default NaN `0xFFC00000` of an invalid operation.
#[inline]
pub fn nan(r: f32, a: f32, b: f32) -> f32 {
    if !r.is_nan() {
        r
    } else if a.is_nan() {
        f32::from_bits(a.to_bits() | 0x0040_0000)
    } else if b.is_nan() {
        f32::from_bits(b.to_bits() | 0x0040_0000)
    } else {
        f32::from_bits(0xFFC0_0000)
    }
}

/// `addss`.
#[inline]
pub fn add(a: f32, b: f32) -> f32 {
    nan(a + b, a, b)
}

/// `subss`.
#[inline]
pub fn sub(a: f32, b: f32) -> f32 {
    nan(a - b, a, b)
}

/// `mulss`.
#[inline]
pub fn mul(a: f32, b: f32) -> f32 {
    nan(a * b, a, b)
}

/// `divss`.
#[inline]
pub fn div(a: f32, b: f32) -> f32 {
    nan(a / b, a, b)
}
