//! The executable's sine table at `0xCF2900` (pc-v10), read by the waterline query, the projection,
//! the boat's hull setup and the weapon aim cones.

/// Entries of the sine table.
pub const SINE_TABLE_LEN: usize = 8192;

/// The table at `0xCF2900`: initialised data of the image (`.data`, file offset `0x8F2900`), 8192
/// little-endian floats, entry `i` near `sin(2π·i / 8192)`. No code of the image writes it.
static SINE_TABLE: &[u8; SINE_TABLE_LEN * 4] = include_bytes!("../data/sine_table_cf2900.bin");

/// 2π as an f32 (`0x40C90FDB`): the divisor of the table size in `FUN_0040B470`.
const TWO_PI_BITS: u32 = 0x40C9_0FDB;

/// `FUN_0040B470(axis, angle)`: the quaternion (x, y, z, w) of a rotation of `angle` radians about `axis`,
/// from the sine table. With k = f32(8192) / f32(2π), x = ((k·angle) + 1) · 0.5 and i = the truncation of x
/// (`cvttss2si`; a value outside the i32 range gives `i32::MIN`), the table gives s = sine(i), the sine of
/// half the angle, and w = −0 − sine(i − 0x800), its cosine. The result is (axis·s, w).
pub fn axis_angle(axis: [f32; 3], angle: f32) -> [f32; 4] {
    let k = 8192.0f32 / f32::from_bits(TWO_PI_BITS);
    let x = ((k * angle) + 1.0) * 0.5;
    let i = if x.is_finite() && x > -2147483648.0 && x < 2147483648.0 { x as i32 } else { i32::MIN };
    let s = sine(i as u32);
    let w = (-0.0f32) - sine(i.wrapping_sub(0x800) as u32);
    [axis[0] * s, axis[1] * s, axis[2] * s, w]
}

/// `[0xCF2900 + 4·(index & 0x1FFF)]`.
#[inline]
pub fn sine(index: u32) -> f32 {
    let o = (index & 0x1FFF) as usize * 4;
    f32::from_le_bytes([SINE_TABLE[o], SINE_TABLE[o + 1], SINE_TABLE[o + 2], SINE_TABLE[o + 3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zero angle is the identity rotation (index 0, w = -sine(-0x800) = 1); a quarter turn about +X
    /// reads the table at 0x400 (the sine of 45 degrees) for x and at 0x400 - 0x800 for w.
    #[test]
    fn axis_angle_reads_the_table() {
        assert_eq!(axis_angle([1.0, 0.0, 0.0], 0.0), [0.0, 0.0, 0.0, 1.0]);
        let q = axis_angle([1.0, 0.0, 0.0], std::f32::consts::FRAC_PI_2);
        assert_eq!(q[0], sine(0x400));
        assert_eq!(q[3], -sine(0x400u32.wrapping_sub(0x800)));
        assert!((q[0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3 && (q[3] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3, "{q:?}");
    }
}
