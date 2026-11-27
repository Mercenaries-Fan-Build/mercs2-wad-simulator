//! `hkUFloat8`: a byte that stands for a float through a table of 256.
//!
//! A motion keeps its velocity limits as two such bytes (`hkpMotion` `+0xBC` maxLinearVelocity,
//! `+0xBD` maxAngularVelocity); `FUN_008D5790` and the integrators read them through the table at
//! `0xB13380`.

/// The 256 floats at `0xB13380` of pc-v10 (`mercs2_unpacked.exe`, file offset `0x713380`), as their
/// bit patterns: 0 at index 0, rising to 1,000,002 at index 255.
const BITS: [u32; 256] = [
    0x00000000, 0x3C23D70A, 0x3CA3D70A, 0x3CF5C28F, 0x3D23D70A, 0x3D4CCCCD, 0x3D75C28F, 0x3D8F5C29, // 0..7
    0x3D99999A, 0x3DA3D70A, 0x3DAE147B, 0x3DBA5E35, 0x3DC8B439, 0x3DD4FDF4, 0x3DE353F8, 0x3DF3B646, // 8..15
    0x3E020C4A, 0x3E0B4396, 0x3E147AE1, 0x3E1EB852, 0x3E29FBE7, 0x3E353F7D, 0x3E428F5C, 0x3E4FDF3B, // 16..23
    0x3E5E353F, 0x3E6C8B44, 0x3E7CED91, 0x3E872B02, 0x3E90624E, 0x3E9A9FBE, 0x3EA56042, 0x3EB0A3D7, // 24..31
    0x3EBC6A7F, 0x3EC9BA5E, 0x3ED78D50, 0x3EE66666, 0x3EF645A2, 0x3F039581, 0x3F0C8B44, 0x3F1645A2, // 32..39
    0x3F208312, 0x3F2B851F, 0x3F374BC7, 0x3F43D70A, 0x3F516873, 0x3F5FBE77, 0x3F6F1AA0, 0x3F7F7CEE, // 40..47
    0x3F889375, 0x3F91EB85, 0x3F9BE76D, 0x3FA6A7F0, 0x3FB20C4A, 0x3FBE5604, 0x3FCB645A, 0x3FD95810, // 48..55
    0x3FE851EC, 0x3FF83127, 0x40049BA6, 0x400DC28F, 0x40177CEE, 0x4021DB23, 0x402CFDF4, 0x4038E560, // 56..63
    0x40459168, 0x405322D1, 0x4061A9FC, 0x407126E9, 0x4080DD2F, 0x4089BA5E, 0x40932B02, 0x409D47AE, // 64..71
    0x40A81893, 0x40B39DB2, 0x40BFF7CF, 0x40CD26E9, 0x40DB3B64, 0x40EA4DD3, 0x40FA6666, 0x4105CAC1, // 72..79
    0x410EFDF4, 0x4118D0E5, 0x41235C29, 0x412E8F5C, 0x413A8F5C, 0x41475C29, 0x4154F5C3, 0x4163AE14, // 80..87
    0x41733333, 0x41820000, 0x418AF5C3, 0x41947AE1, 0x419EA3D7, 0x41A9999A, 0x41B53333, 0x41C1AE14, // 88..95
    0x41CEF5C3, 0x41DD3333, 0x41EC6666, 0x41FC8F5C, 0x4206F5C3, 0x42103D71, 0x421A28F6, 0x4224B852, // 96..103
    0x42300A3D, 0x423C28F6, 0x4249147B, 0x4256E148, 0x4265A3D7, 0x42756666, 0x428323D7, 0x428C23D7, // 104..111
    0x4295C28F, 0x42A00F5C, 0x42AB0A3D, 0x42B6CCCD, 0x42C35C29, 0x42D0CCCD, 0x42DF3333, 0x42EE6666, // 112..119
    0x42FECCCD, 0x43083333, 0x43118000, 0x431B8000, 0x43263333, 0x4331999A, 0x433DCCCD, 0x434ACCCD, // 120..127
    0x4358CCCD, 0x4367B333, 0x4377999A, 0x43844CCD, 0x438D599A, 0x4397199A, 0x43A17333, 0x43AC8CCD, // 128..135
    0x43B86666, 0x43C50CCD, 0x43D2999A, 0x43E10CCD, 0x43F08CCD, 0x44008666, 0x4409599A, 0x4412CCCD, // 136..143
    0x441CE000, 0x4427A666, 0x44332666, 0x443F799A, 0x444CA000, 0x445AACCD, 0x4469B333, 0x4479C000, // 144..151
    0x44858000, 0x448EA000, 0x44986000, 0x44A2E000, 0x44AE2000, 0x44BA0000, 0x44C6C000, 0x44D48000, // 152..159
    0x44E30000, 0x44F2A000, 0x4501A000, 0x450A9000, 0x45141000, 0x451E4000, 0x45292000, 0x4534C000, // 160..167
    0x45412000, 0x454E7000, 0x455CA000, 0x456BC000, 0x457BF000, 0x4586A000, 0x458FE000, 0x4599C000, // 168..175
    0x45A45000, 0x45AF9800, 0x45BBA800, 0x45C89000, 0x45D65000, 0x45E50800, 0x45F4C800, 0x4602CC00, // 176..183
    0x460BC800, 0x46156000, 0x461FA400, 0x462A9C00, 0x46365400, 0x4642D800, 0x46503C00, 0x465E8800, // 184..191
    0x466DD000, 0x467E2800, 0x4687CE00, 0x46912200, 0x469B1A00, 0x46A5C200, 0x46B12400, 0x46BD4E00, // 192..199
    0x46CA5000, 0x46D83400, 0x46E70E00, 0x46F6EE00, 0x4703F200, 0x470D0200, 0x4716B100, 0x47210B00, // 200..207
    0x472C1B00, 0x4737ED00, 0x47448F00, 0x47520F00, 0x47607D00, 0x476FE800, 0x47803180, 0x4788FF80, // 208..215
    0x47926880, 0x479C7700, 0x47A73600, 0x47B2B280, 0x47BEF880, 0x47CC1680, 0x47DA1B00, 0x47E91600, // 216..223
    0x47F91900, 0x48051A80, 0x480E3F00, 0x48180400, 0x48227500, 0x482D9DC0, 0x48398A80, 0x48464900, // 224..231
    0x4853E7C0, 0x486275C0, 0x487203C0, 0x488151C0, 0x488A33A0, 0x4893B1C0, 0x489DD6C0, 0x48A8AE20, // 232..239
    0x48B44440, 0x48C0A600, 0x48CDE180, 0x48DC05A0, 0x48EB2280, 0x48FB4900, 0x490645C0, 0x490F7ED0, // 240..247
    0x49195A00, 0x4923E280, 0x492F2430, 0x493B2BE0, 0x49480710, 0x4955C450, 0x49647320, 0x49742420, // 248..255
];

/// The float a `hkUFloat8` byte stands for (`0xB13380[index]`).
pub fn value(index: u8) -> f32 {
    f32::from_bits(BITS[usize::from(index)])
}

/// The byte for a float (`FUN_0043D080`, thiscall on the destination byte; its first compare is
/// SecuROM-spliced at `0x43D08B`, the stolen instruction `cmp edi, [0xB13580]`, i.e. against
/// table entry 128). The search compares the float's bit pattern as a signed integer: the half
/// (0..128 when x ≤ T[128], else 128..256), six halvings that keep `lo` when x > T[mid], then
/// mid = (lo + hi)/2, plus one when x > T[mid]. Index 0 is never tested, so 0.0 and every negative
/// float give 1; past T[255] the index is 256, which the byte store wraps to 0.
pub fn encode(x: f32) -> u8 {
    let x = x.to_bits() as i32;
    let t = |i: usize| BITS[i] as i32;
    let (mut lo, mut hi) = if x <= t(128) { (0, 128) } else { (128, 256) };
    for _ in 0..6 {
        let mid = (lo + hi) / 2;
        if x > t(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let mid = (lo + hi) / 2;
    let index = if x > t(mid) { mid + 1 } else { mid };
    index as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The opening boat's limits (body `0x1EBB8000` `+0x18C`, `+0x18D` in the capture
    /// `20261103_new-game-first-mission-start`) are 136.2 m/s and 9.551 rad/s, and the table rises
    /// from 0 at every step.
    #[test]
    fn the_boats_limits_and_the_tables_order() {
        assert_eq!(value(0x79), 136.2);
        assert_eq!(value(0x51), 9.551);
        assert_eq!(value(0), 0.0);
        assert!(BITS.windows(2).all(|w| f32::from_bits(w[0]) < f32::from_bits(w[1])));
        assert_eq!(value(255), 1_000_002.0);
    }

    /// Every table entry from 1 up encodes to its own index; 0.0 and a negative float give 1, and a
    /// float past the last entry wraps to 0 (the emulated results of `0x43D080` for 0.0, −1.0 and
    /// `0x52000000`).
    #[test]
    fn the_encoder_inverts_the_table() {
        for i in 1..=255u8 {
            assert_eq!(encode(value(i)), i, "{i}");
        }
        assert_eq!(encode(0.0), 1);
        assert_eq!(encode(-1.0), 1);
        assert_eq!(encode(f32::from_bits(0x5200_0000)), 0);
    }
}
