//! The exe's SSE results where the host's differ.
//!
//! The exe runs its float code on x86 SSE. An invalid operation (`inf - inf`, `0 * inf`) with no NaN operand gives the
//! x86 default NaN, `0xFFC00000`; an ARM host gives `0x7FC00000` for the same operation. A NaN operand passes through
//! as it is on both. The port's arithmetic is IEEE, so the sign of a NaN from an invalid operation is the only thing the
//! host decides. [`invalid_op_nan`] sets that sign to the exe's.

/// The result of an arithmetic chain as the exe's SSE gives it. A NaN result with no NaN operand came from an invalid
/// operation, which SSE reports as `0xFFC00000`; any other result, and any result with a NaN operand, is `result`.
pub(crate) fn invalid_op_nan(result: f32, operands: &[f32]) -> f32 {
    if result.is_nan() && !operands.iter().any(|x| x.is_nan()) {
        f32::from_bits(0xFFC0_0000)
    } else {
        result
    }
}
