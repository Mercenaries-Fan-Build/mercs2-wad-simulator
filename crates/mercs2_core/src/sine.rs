//! The executable's sine table at `0xCF2900` (pc-v10), read by the waterline query, the projection,
//! the boat's hull setup and the weapon aim cones.

/// Entries of the sine table.
pub const SINE_TABLE_LEN: usize = 8192;

/// The table at `0xCF2900`: initialised data of the image (`.data`, file offset `0x8F2900`), 8192
/// little-endian floats, entry `i` near `sin(2π·i / 8192)`. No code of the image writes it.
static SINE_TABLE: &[u8; SINE_TABLE_LEN * 4] = include_bytes!("../data/sine_table_cf2900.bin");

/// `[0xCF2900 + 4·(index & 0x1FFF)]`.
#[inline]
pub fn sine(index: u32) -> f32 {
    let o = (index & 0x1FFF) as usize * 4;
    f32::from_le_bytes([SINE_TABLE[o], SINE_TABLE[o + 1], SINE_TABLE[o + 2], SINE_TABLE[o + 3]])
}
