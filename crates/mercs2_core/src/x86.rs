//! x86 instructions whose results the ports reproduce and Rust's `as` casts do not: the truncating float to
//! integer conversions, which give the "integer indefinite" `0x80000000` where Rust saturates (and gives 0 for
//! NaN).

/// `cvttss2si r32, xmm/m32`: truncation toward zero; NaN, an infinity or a value outside the `i32` range gives
/// `i32::MIN` (`0x80000000`).
pub fn cvttss2si(v: f32) -> i32 {
    if v.is_nan() || v >= 2147483648.0 || v < -2147483648.0 {
        i32::MIN
    } else {
        v as i32
    }
}

/// `cvttsd2si r32, xmm/m64` (also `_ftol2_sse` `0x9EE780` on an SSE2 CPU): as [`cvttss2si`] for a double.
pub fn cvttsd2si(v: f64) -> i32 {
    if v.is_nan() || v >= 2147483648.0 || v < -2147483648.0 {
        i32::MIN
    } else {
        v as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Truncation toward zero, and the integer indefinite for NaN, ±infinity and everything at or past 2³¹
    /// (−2³¹ itself converts exactly; the largest f32 below 2³¹ converts).
    #[test]
    fn the_edges_give_the_integer_indefinite() {
        assert_eq!(cvttss2si(-0.5), 0);
        assert_eq!(cvttss2si(-1.5), -1);
        assert_eq!(cvttss2si(2.9), 2);
        assert_eq!(cvttss2si(f32::NAN), i32::MIN);
        assert_eq!(cvttss2si(f32::INFINITY), i32::MIN);
        assert_eq!(cvttss2si(f32::NEG_INFINITY), i32::MIN);
        assert_eq!(cvttss2si(2147483648.0), i32::MIN);
        assert_eq!(cvttss2si(2147483520.0), 2147483520);
        assert_eq!(cvttss2si(-2147483648.0), i32::MIN);
        assert_eq!(cvttss2si(-2147483904.0), i32::MIN);
        assert_eq!(cvttsd2si(-0.5), 0);
        assert_eq!(cvttsd2si(f64::NAN), i32::MIN);
        assert_eq!(cvttsd2si(2147483648.0), i32::MIN);
        assert_eq!(cvttsd2si(2147483647.9), i32::MAX);
        assert_eq!(cvttsd2si(-2147483648.9), i32::MIN);
        assert_eq!(cvttsd2si(-2147483649.0), i32::MIN);
    }
}
