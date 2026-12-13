//! The bone weight tables an ActionTable row's `ActionMask` (row `+0x30`) and `LocomotionMask` (row `+0x34`) name, and the
//! mask resolver `0x4E54A0` (Xbox twin `FUN_82412CE0`) that maps the hash to the table. The tables are static data of the exe's
//! `.data` section (file offset = VA - `0x400000`), each `{bone hash, weight}` pair 8 bytes, a zero hash ending it; they are
//! the input of [`crate::graph::Track::set_bone_mask`] (`0x7381D0`). The bytes below are read from the unpacked exe
//! (`game-files/canonical/dumps/mercs2_unpacked.exe`), not typed.

/// `0xD09420`: 10 pairs and the zero hash that ends the table.
pub const MASK_D09420: [(u32, f32); 10] = [
    (0xfaef_b386, f32::from_bits(0x3f80_0000)),
    (0x24c5_009c, f32::from_bits(0x3f80_0000)),
    (0x7685_3d12, f32::from_bits(0x3f80_0000)),
    (0xa76c_9842, f32::from_bits(0x3f80_0000)),
    (0x1226_f58d, f32::from_bits(0x3f80_0000)),
    (0x901f_6d22, f32::from_bits(0x3f80_0000)),
    (0xc229_9ac4, f32::from_bits(0x3f80_0000)),
    (0x0163_705c, f32::from_bits(0x3f80_0000)),
    (0x3120_671b, f32::from_bits(0x3f80_0000)),
    (0x9723_4644, f32::from_bits(0x3f80_0000)),
    // terminator: 00000000 00000000
];

/// `0xD09478`: 48 pairs and the zero hash that ends the table.
pub const MASK_D09478: [(u32, f32); 48] = [
    (0x5ca4_9bd8, f32::from_bits(0x3f80_0000)),
    (0x66a2_6cff, f32::from_bits(0x3f80_0000)),
    (0x4c77_33ed, f32::from_bits(0x3f80_0000)),
    (0xa6ef_dd4f, f32::from_bits(0x3f80_0000)),
    (0xc187_105b, f32::from_bits(0x3f80_0000)),
    (0x705c_4508, f32::from_bits(0x3f80_0000)),
    (0xa3a5_094a, f32::from_bits(0x3f80_0000)),
    (0xb2c9_ce63, f32::from_bits(0x3f80_0000)),
    (0xbefc_09a2, f32::from_bits(0x3f80_0000)),
    (0x0371_9eef, f32::from_bits(0x3f80_0000)),
    (0xeb6f_1b2d, f32::from_bits(0x3f80_0000)),
    (0xfa76_1573, f32::from_bits(0x3f80_0000)),
    (0xca00_61a5, f32::from_bits(0x3f80_0000)),
    (0x67f9_0b9a, f32::from_bits(0x3f80_0000)),
    (0x49fb_1af7, f32::from_bits(0x3f80_0000)),
    (0xa622_1fbb, f32::from_bits(0x3f80_0000)),
    (0x8c24_3564, f32::from_bits(0x3f80_0000)),
    (0xa626_9ce9, f32::from_bits(0x3f80_0000)),
    (0x7f5d_343e, f32::from_bits(0x3f80_0000)),
    (0x2164_ef09, f32::from_bits(0x3f80_0000)),
    (0x0762_8784, f32::from_bits(0x3f80_0000)),
    (0x1ce7_3684, f32::from_bits(0x3f80_0000)),
    (0xb6e4_575b, f32::from_bits(0x3f80_0000)),
    (0x94e1_e33e, f32::from_bits(0x3f80_0000)),
    (0x0cc7_1f3f, f32::from_bits(0x3f80_0000)),
    (0x02c9_4e18, f32::from_bits(0x3f80_0000)),
    (0x2ccb_cecd, f32::from_bits(0x3f80_0000)),
    (0xba8c_a3a8, f32::from_bits(0x3f80_0000)),
    (0x20f6_35d9, f32::from_bits(0x3f80_0000)),
    (0x23f6_f598, f32::from_bits(0x3f80_0000)),
    (0x328c_1f25, f32::from_bits(0x3f80_0000)),
    (0xd34f_7713, f32::from_bits(0x3f80_0000)),
    (0xf450_ed0d, f32::from_bits(0x3f80_0000)),
    (0x248e_1087, f32::from_bits(0x3f80_0000)),
    (0xfa90_0d00, f32::from_bits(0x3f80_0000)),
    (0x2492_8db5, f32::from_bits(0x3f80_0000)),
    (0xe1bb_4731, f32::from_bits(0x3f80_0000)),
    (0x5fb3_bec6, f32::from_bits(0x3f80_0000)),
    (0x81b6_32e3, f32::from_bits(0x3f80_0000)),
    (0x8def_bc44, f32::from_bits(0x3f80_0000)),
    (0x27ec_dd1b, f32::from_bits(0x3f80_0000)),
    (0x05ea_68fe, f32::from_bits(0x3f80_0000)),
    (0x54c6_c05e, f32::from_bits(0x3f80_0000)),
    (0x76cd_b1a9, f32::from_bits(0x3f80_0000)),
    (0x5ccb_4a24, f32::from_bits(0x3f80_0000)),
    (0x163f_93bd, f32::from_bits(0x3f80_0000)),
    (0x9438_0b52, f32::from_bits(0x3f80_0000)),
    (0xb63a_7f6f, f32::from_bits(0x3f80_0000)),
    // terminator: 00000000 00000000
];

/// `0xD09600`: 48 pairs and the zero hash that ends the table.
pub const MASK_D09600: [(u32, f32); 48] = [
    (0x5ca4_9bd8, f32::from_bits(0x3f80_0000)),
    (0x66a2_6cff, f32::from_bits(0x3f80_0000)),
    (0x4c77_33ed, f32::from_bits(0x3f80_0000)),
    (0xa6ef_dd4f, f32::from_bits(0x3f80_0000)),
    (0xc187_105b, f32::from_bits(0x3f80_0000)),
    (0x705c_4508, f32::from_bits(0x3f80_0000)),
    (0xa3a5_094a, f32::from_bits(0x3f80_0000)),
    (0xb2c9_ce63, f32::from_bits(0x3f80_0000)),
    (0xbefc_09a2, f32::from_bits(0x3f80_0000)),
    (0x0371_9eef, f32::from_bits(0x3f80_0000)),
    (0xeb6f_1b2d, f32::from_bits(0x3f80_0000)),
    (0xfa76_1573, f32::from_bits(0x3f80_0000)),
    (0xca00_61a5, f32::from_bits(0x3f80_0000)),
    (0x67f9_0b9a, f32::from_bits(0x3f80_0000)),
    (0x49fb_1af7, f32::from_bits(0x3f80_0000)),
    (0xa622_1fbb, f32::from_bits(0x3f80_0000)),
    (0x8c24_3564, f32::from_bits(0x3f80_0000)),
    (0xa626_9ce9, f32::from_bits(0x3f80_0000)),
    (0x7f5d_343e, f32::from_bits(0x3f80_0000)),
    (0x2164_ef09, f32::from_bits(0x3f80_0000)),
    (0x0762_8784, f32::from_bits(0x3f80_0000)),
    (0x1ce7_3684, f32::from_bits(0x3f80_0000)),
    (0xb6e4_575b, f32::from_bits(0x3f80_0000)),
    (0x94e1_e33e, f32::from_bits(0x3f80_0000)),
    (0x0cc7_1f3f, f32::from_bits(0x3f80_0000)),
    (0x02c9_4e18, f32::from_bits(0x3f80_0000)),
    (0x2ccb_cecd, f32::from_bits(0x3f80_0000)),
    (0xba8c_a3a8, f32::from_bits(0x3f80_0000)),
    (0x20f6_35d9, f32::from_bits(0x3f80_0000)),
    (0x23f6_f598, f32::from_bits(0x3f80_0000)),
    (0x328c_1f25, f32::from_bits(0x3f80_0000)),
    (0xd34f_7713, f32::from_bits(0x3f80_0000)),
    (0xf450_ed0d, f32::from_bits(0x3f80_0000)),
    (0x248e_1087, f32::from_bits(0x3f80_0000)),
    (0xfa90_0d00, f32::from_bits(0x3f80_0000)),
    (0x2492_8db5, f32::from_bits(0x3f80_0000)),
    (0xe1bb_4731, f32::from_bits(0x3f80_0000)),
    (0x5fb3_bec6, f32::from_bits(0x3f80_0000)),
    (0x81b6_32e3, f32::from_bits(0x3f80_0000)),
    (0x8def_bc44, f32::from_bits(0x3f80_0000)),
    (0x27ec_dd1b, f32::from_bits(0x3f80_0000)),
    (0x05ea_68fe, f32::from_bits(0x3f80_0000)),
    (0x54c6_c05e, f32::from_bits(0x3f80_0000)),
    (0x76cd_b1a9, f32::from_bits(0x3f80_0000)),
    (0x5ccb_4a24, f32::from_bits(0x3f80_0000)),
    (0x163f_93bd, f32::from_bits(0x3f80_0000)),
    (0x9438_0b52, f32::from_bits(0x3f80_0000)),
    (0xb63a_7f6f, f32::from_bits(0x3f80_0000)),
    // terminator: 00000000 00000000
];

/// `0xD09788`: 49 pairs and the zero hash that ends the table.
pub const MASK_D09788: [(u32, f32); 49] = [
    (0x5ca4_9bd8, f32::from_bits(0x3f00_0000)),
    (0x66a2_6cff, f32::from_bits(0x3f00_0000)),
    (0x4c77_33ed, f32::from_bits(0x3f80_0000)),
    (0xa6ef_dd4f, f32::from_bits(0x3f80_0000)),
    (0xc187_105b, f32::from_bits(0x3f80_0000)),
    (0x705c_4508, f32::from_bits(0x3f80_0000)),
    (0xa3a5_094a, f32::from_bits(0x3f80_0000)),
    (0xb2c9_ce63, f32::from_bits(0x3f80_0000)),
    (0xbefc_09a2, f32::from_bits(0x3f80_0000)),
    (0x0371_9eef, f32::from_bits(0x3f80_0000)),
    (0xeb6f_1b2d, f32::from_bits(0x3f80_0000)),
    (0xfa76_1573, f32::from_bits(0x3f80_0000)),
    (0xca00_61a5, f32::from_bits(0x3f80_0000)),
    (0x67f9_0b9a, f32::from_bits(0x3f80_0000)),
    (0x49fb_1af7, f32::from_bits(0x3f80_0000)),
    (0xa622_1fbb, f32::from_bits(0x3f80_0000)),
    (0x8c24_3564, f32::from_bits(0x3f80_0000)),
    (0xa626_9ce9, f32::from_bits(0x3f80_0000)),
    (0x7f5d_343e, f32::from_bits(0x3f80_0000)),
    (0x2164_ef09, f32::from_bits(0x3f80_0000)),
    (0x0762_8784, f32::from_bits(0x3f80_0000)),
    (0x1ce7_3684, f32::from_bits(0x3f80_0000)),
    (0xb6e4_575b, f32::from_bits(0x3f80_0000)),
    (0x94e1_e33e, f32::from_bits(0x3f80_0000)),
    (0x0cc7_1f3f, f32::from_bits(0x3f80_0000)),
    (0x02c9_4e18, f32::from_bits(0x3f80_0000)),
    (0x2ccb_cecd, f32::from_bits(0x3f80_0000)),
    (0xba8c_a3a8, f32::from_bits(0x3f80_0000)),
    (0x20f6_35d9, f32::from_bits(0x3f80_0000)),
    (0x23f6_f598, f32::from_bits(0x3f80_0000)),
    (0x328c_1f25, f32::from_bits(0x3f80_0000)),
    (0xd34f_7713, f32::from_bits(0x3f80_0000)),
    (0xf450_ed0d, f32::from_bits(0x3f80_0000)),
    (0x248e_1087, f32::from_bits(0x3f80_0000)),
    (0xfa90_0d00, f32::from_bits(0x3f80_0000)),
    (0x2492_8db5, f32::from_bits(0x3f80_0000)),
    (0xe1bb_4731, f32::from_bits(0x3f80_0000)),
    (0x5fb3_bec6, f32::from_bits(0x3f80_0000)),
    (0x81b6_32e3, f32::from_bits(0x3f80_0000)),
    (0x8def_bc44, f32::from_bits(0x3f80_0000)),
    (0x27ec_dd1b, f32::from_bits(0x3f80_0000)),
    (0x05ea_68fe, f32::from_bits(0x3f80_0000)),
    (0x54c6_c05e, f32::from_bits(0x3f80_0000)),
    (0x76cd_b1a9, f32::from_bits(0x3f80_0000)),
    (0x5ccb_4a24, f32::from_bits(0x3f80_0000)),
    (0x163f_93bd, f32::from_bits(0x3f80_0000)),
    (0x9438_0b52, f32::from_bits(0x3f80_0000)),
    (0xb63a_7f6f, f32::from_bits(0x3f80_0000)),
    (0x24c5_009c, f32::from_bits(0x3f80_0000)),
    // terminator: 00000000 00000000
];

/// `0xD09918`: 22 pairs and the zero hash that ends the table.
pub const MASK_D09918: [(u32, f32); 22] = [
    (0x5ca4_9bd8, f32::from_bits(0x400c_cccd)),
    (0x66a2_6cff, f32::from_bits(0x4019_999a)),
    (0x4c77_33ed, f32::from_bits(0x4000_0000)),
    (0xc187_105b, f32::from_bits(0x3f80_0000)),
    (0x705c_4508, f32::from_bits(0x3f80_0000)),
    (0xa3a5_094a, f32::from_bits(0x3f19_999a)),
    (0xbefc_09a2, f32::from_bits(0x3e99_999a)),
    (0x0371_9eef, f32::from_bits(0x3e99_999a)),
    (0xba8c_a3a8, f32::from_bits(0x3f80_0000)),
    (0x23f6_f598, f32::from_bits(0x3f80_0000)),
    (0x328c_1f25, f32::from_bits(0x3f80_0000)),
    (0xfaef_b386, f32::from_bits(0x3f80_0000)),
    (0x24c5_009c, f32::from_bits(0x3f80_0000)),
    (0xa840_ac45, f32::from_bits(0x3f80_0000)),
    (0x7685_3d12, f32::from_bits(0x3f80_0000)),
    (0xa76c_9842, f32::from_bits(0x3f80_0000)),
    (0x1226_f58d, f32::from_bits(0x3f80_0000)),
    (0x901f_6d22, f32::from_bits(0x3f80_0000)),
    (0xc229_9ac4, f32::from_bits(0x3f80_0000)),
    (0x0163_705c, f32::from_bits(0x3f80_0000)),
    (0x3120_671b, f32::from_bits(0x3f80_0000)),
    (0x9723_4644, f32::from_bits(0x3f80_0000)),
    // terminator: 00000000 00000000
];

/// `pandemic_hash_m2("upperBody")` (the exe holds the string `upperBodyLayer`; the hash is the resolver's case).
pub const UPPER_BODY: u32 = 0x7969_1A2F;
/// The resolver's case `0x2CA54698`; its name is not read.
pub const MASK_2CA54698: u32 = 0x2CA5_4698;
/// `pandemic_hash_m2("lowerBody")`.
pub const LOWER_BODY: u32 = 0xDB9C_23DC;
/// The resolver's case `0x897F6A17`; its name is not read.
pub const MASK_897F6A17: u32 = 0x897F_6A17;
/// The resolver's case `0x7467CD6E`; its name is not read.
pub const MASK_7467CD6E: u32 = 0x7467_CD6E;
/// `pandemic_hash_m2("fullBody")`: the action replaces the whole pose, no table.
pub const FULL_BODY: u32 = 0x8D34_33B6;
/// The sentinel "no mask" of a LocomotionMask: no table, no locomotion track.
pub const NONE: u32 = 0x4FF9_F863;

/// `0x4E54A0`: the table a mask hash names. `fullBody` and the none sentinel have no table (the resolver returns 0 for them);
/// a hash the resolver has no case for is `Err`.
pub fn mask_table(hash: u32) -> Result<Option<&'static [(u32, f32)]>, String> {
    Ok(match hash {
        UPPER_BODY => Some(&MASK_D09478),
        MASK_2CA54698 => Some(&MASK_D09600),
        LOWER_BODY => Some(&MASK_D09420),
        MASK_897F6A17 => Some(&MASK_D09788),
        MASK_7467CD6E => Some(&MASK_D09918),
        FULL_BODY | NONE => None,
        other => return Err(format!("0x4E54A0: mask 0x{other:08X} has no case in the resolver")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_have_the_counts_of_the_resolver() {
        let n = |h| mask_table(h).unwrap().map(<[_]>::len);
        assert_eq!((n(UPPER_BODY), n(MASK_2CA54698), n(LOWER_BODY), n(MASK_897F6A17), n(MASK_7467CD6E)), (Some(48), Some(48), Some(10), Some(49), Some(22)));
        assert_eq!((n(FULL_BODY), n(NONE)), (None, None));
        assert!(mask_table(1).is_err());
    }

    #[test]
    fn the_weights_above_one_are_kept_as_written() {
        let t = mask_table(MASK_7467CD6E).unwrap().unwrap();
        assert!(t.iter().any(|&(_, w)| w == f32::from_bits(0x400c_cccd)));
        assert!(mask_table(UPPER_BODY).unwrap().unwrap().iter().all(|&(h, w)| h != 0 && w == 1.0));
    }
}
