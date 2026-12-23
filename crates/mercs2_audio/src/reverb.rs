//! The EAX reverb layer of the exe's audio system object (the DirectSound device `FUN_00831B10` makes).
//!
//! The exe asks the sound card's `IKsPropertySet` which EAX version it supports (`0x832030`), then fills a
//! table of 26 environment presets, one function per version (`0x832470` EAX 2, `0x8325A0` EAX 3, `0x832710`
//! EAX 4, `0x832A80` EAX 5): each writes its defaults over the table row, asks the card for the values it
//! really has, copies the active row into the object's three preset blocks and tells the card. `0x830840`
//! selects a listener's environment and refreshes the blocks from the table.
//!
//! Every call into the card goes through [`EaxPlatform`]: the item returns or records what it would set; no
//! device is opened here. The table is [`PresetTable`] (the exe's `0xCF1330`, 0xB0 bytes a row); the object is
//! [`EaxObject`], its fields cited by offset from the object's base.
//!
//! The items are `pub` and called by nothing in the port: the mixer reads none of these blocks.

/// A GUID as 16 bytes.
pub type Guid = [u8; 16];

/// Rows of the preset table (`0x832470` and the others loop `0xCF1338..0xCF2518` in steps of `0xB0`).
pub const PRESET_COUNT: usize = 26;
/// Dwords of an EAX 2 row's values (`0x38` bytes at row `+8`).
pub const V2_WORDS: usize = 14;
/// Dwords of an EAX 3 to 5 row's values (`0x70` bytes at row `+0x40`).
pub const V3_WORDS: usize = 28;

/// `0xB6A800`, the null GUID: the effect-slot GUIDs the object leaves unused.
pub const GUID_NULL: Guid = [0; 16];
/// `0xB6A700` (EAX 5 support query, property 1).
pub const GUID_B6A700: Guid = [0xF0, 0x82, 0xDF, 0x5E, 0xA7, 0x24, 0x38, 0x4F, 0x8E, 0x64, 0x2F, 0x09, 0xCA, 0x05, 0xDE, 0xE1];
/// `0xB6A710` (EAX 5 support query; the effect slot GUID `+0x41C` of `0x832A80`).
pub const GUID_B6A710: Guid = [0xAA, 0x0E, 0xEB, 0xE2, 0x06, 0xE8, 0xE7, 0x45, 0x9F, 0x86, 0x06, 0xC1, 0x57, 0x1A, 0x6F, 0xA3];
/// `0xB6A720` (EAX 5 support query; the effect slot GUID `+0x3FC` of `0x832A80`).
pub const GUID_B6A720: Guid = [0x52, 0x52, 0x0F, 0x3C, 0x34, 0x98, 0xF0, 0x46, 0xA1, 0xD8, 0x5B, 0x95, 0xC4, 0xA0, 0x0A, 0x30];
/// `0xB6A730` (EAX 5 support query; the effect slot GUID `+0x3DC` of `0x832A80`).
pub const GUID_B6A730: Guid = [0xCA, 0x7A, 0x5F, 0x8F, 0x08, 0x96, 0x65, 0x49, 0x81, 0x37, 0x82, 0x13, 0xC7, 0xB9, 0xD9, 0xDE];
/// `0xB6A740` (EAX 5 support query; the effect slot GUID `+0x3BC` of `0x832A80`).
pub const GUID_B6A740: Guid = [0x0F, 0x59, 0xF9, 0x91, 0x88, 0xC3, 0x7A, 0x40, 0x84, 0xB0, 0x1B, 0xAE, 0x0E, 0xF7, 0x1A, 0xBC];
/// `0xB6A750` (the EAX 5 property set: the support query, the version property, the active effect property).
pub const GUID_B6A750: Guid = [0x37, 0x34, 0xE1, 0x57, 0x32, 0xB9, 0xB2, 0x4A, 0xB8, 0xBD, 0x52, 0x66, 0xC1, 0xA8, 0x87, 0xEE];
/// `0xB6A760` (the key `0x832710` and `0x832A80` pass to the effect GUID lookup for the object's `+0x3AC`).
pub const GUID_B6A760: Guid = [0xE0, 0x4C, 0xF9, 0x65, 0x93, 0x97, 0xD3, 0x11, 0x93, 0x9D, 0x00, 0xC0, 0xF0, 0x2D, 0xD6, 0xF0];
/// `0xB6A770` (the key `0x832710` passes to the effect GUID lookup for the object's `+0x39C`).
pub const GUID_B6A770: Guid = [0xE0, 0x4C, 0x5A, 0x97, 0x7E, 0xAC, 0xD2, 0x11, 0x88, 0xDD, 0x00, 0xA0, 0x24, 0xD1, 0x3C, 0xE1];
/// `0xB6A780` (the effect slot GUID `+0x3EC` of `0x832710`).
pub const GUID_B6A780: Guid = [0xE0, 0x6F, 0x6D, 0xDE, 0x79, 0xAC, 0xD2, 0x11, 0x88, 0xDD, 0x00, 0xA0, 0x24, 0xD1, 0x3C, 0xE1];
/// `0xB6A790` (the effect slot GUID `+0x3CC` of `0x832710`; the key `0x832A80` passes to the effect GUID lookup).
pub const GUID_B6A790: Guid = [0x8F, 0x5C, 0xF9, 0x0C, 0xCC, 0xA3, 0x49, 0x48, 0xB0, 0xB6, 0x83, 0x2E, 0xCC, 0x18, 0x22, 0xDF];
/// `0xB6A7A0` (EAX 4 support query, property 1).
pub const GUID_B6A7A0: Guid = [0x23, 0xB8, 0x86, 0x1B, 0xDF, 0x22, 0xAE, 0x4E, 0x8B, 0x3C, 0x12, 0x78, 0xCE, 0x54, 0x42, 0x27];
/// `0xB6A7B0` (EAX 4 support query; the effect slot GUID `+0x41C` of `0x832710`).
pub const GUID_B6A7B0: Guid = [0xEA, 0x08, 0xFF, 0xEF, 0xD8, 0xC7, 0xAB, 0x44, 0x93, 0xAD, 0x6D, 0xBD, 0x5F, 0x91, 0x00, 0x64];
/// `0xB6A7C0` (EAX 4 support query; the effect slot GUID `+0x3FC` of `0x832710`).
pub const GUID_B6A7C0: Guid = [0x88, 0x3B, 0x43, 0x1D, 0xF6, 0xF0, 0x37, 0x46, 0x91, 0x9F, 0x60, 0xE7, 0xE0, 0x6B, 0x5E, 0xDD];
/// `0xB6A7D0` (EAX 4 support query).
pub const GUID_B6A7D0: Guid = [0x96, 0x0E, 0xC0, 0x08, 0xBE, 0x74, 0x91, 0x44, 0x93, 0xAA, 0xE8, 0xAD, 0x35, 0xA4, 0x91, 0x17];
/// `0xB6A7E0` (EAX 4 support query; the effect GUID `0x832710` puts at the object's `+0x38C`).
pub const GUID_B6A7E0: Guid = [0x1E, 0x9F, 0xD7, 0xC4, 0xAC, 0xF1, 0x6B, 0x43, 0xA8, 0x1D, 0xA7, 0x38, 0xE7, 0x04, 0x54, 0x69];
/// `0xB6A7F0` (the EAX 4 property set: the support query and the active effect property).
pub const GUID_B6A7F0: Guid = [0xAD, 0x70, 0x48, 0x1D, 0xEF, 0x0D, 0xC0, 0x43, 0xA4, 0x0C, 0x52, 0x36, 0x32, 0x29, 0x63, 0x42];
/// `0xB6A810` (EAX 3 support query).
pub const GUID_B6A810: Guid = [0x81, 0x68, 0xFA, 0xA8, 0x76, 0xB4, 0xD3, 0x11, 0xBD, 0xB9, 0x00, 0xC0, 0xF0, 0x2D, 0xDF, 0x87];
/// `0xB6A820` (the EAX 3 listener property set the object keeps at `+0x38C` after `0x8325A0`).
pub const GUID_B6A820: Guid = [0x82, 0x68, 0xFA, 0xA8, 0x76, 0xB4, 0xD3, 0x11, 0xBD, 0xB9, 0x00, 0xC0, 0xF0, 0x2D, 0xDF, 0x87];
/// `0xB6A830` (EAX 2 support query).
pub const GUID_B6A830: Guid = [0xA7, 0xA6, 0x06, 0x03, 0x24, 0xB2, 0xD2, 0x11, 0x99, 0xE5, 0x00, 0x00, 0xE8, 0xD8, 0xC7, 0x22];
/// `0xB6A840` (the EAX 2 listener property set the object keeps at `+0x38C` after `0x832470`).
pub const GUID_B6A840: Guid = [0xA8, 0xA6, 0x06, 0x03, 0x24, 0xB2, 0xD2, 0x11, 0x99, 0xE5, 0x00, 0x00, 0xE8, 0xD8, 0xC7, 0x22];
/// `0xB70308`, the interface id of the second query in `0x832030`.
pub const IID_B70308: Guid = [0x49, 0xA4, 0x25, 0x68, 0x24, 0x75, 0x82, 0x4D, 0x92, 0x0F, 0x50, 0xE3, 0x6A, 0xB3, 0xAB, 0x1E];
/// `0xB702F8`, the interface id of the third query in `0x832030`.
pub const IID_B702F8: Guid = [0x86, 0xFA, 0x9A, 0x27, 0x81, 0x49, 0xCE, 0x11, 0xA5, 0x21, 0x00, 0x20, 0xAF, 0x0B, 0xE5, 0x60];
/// `0xB702E8`, the interface id of the property set query in `0x832030`.
pub const IID_B702E8: Guid = [0x30, 0xAC, 0xEF, 0x31, 0x5C, 0x51, 0xD0, 0x11, 0xA9, 0xAA, 0x00, 0xAA, 0x00, 0x61, 0xBE, 0x93];

/// The dword at row `+4` of each row of the exe's table (`0xCF1334 + 0xB0 * n`): the environment id the fill functions send
/// to the card. It is the first dword of the row's default values.
pub const PRESET_IDS: [u32; PRESET_COUNT] = [0, 17, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 26];

/// The default values of the 26 rows, 28 dwords each (`0x19FA000..0x19FAB60`, `0x70` bytes a row): what `0x8325A0`, `0x832710`
/// and `0x832A80` write over a row before they ask the card.
#[rustfmt::skip]
pub const PRESET_DEFAULTS: [[u32; V3_WORDS]; PRESET_COUNT] = [
    [0x00000000, 0x40F00000, 0x3F800000, 0xFFFFFC18, 0xFFFFFF9C, 0x00000000, 0x3FBEB852, 0x3F547AE1, 0x3F800000, 0xFFFFF5D6, 0x3BE56042, 0x00000000, 0x00000000, 0x00000000, 0x000000C8, 0x3C343958, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x00000011, 0x42C80000, 0x3E8A3D71, 0xFFFFFC18, 0xFFFFF63C, 0x00000000, 0x3FBEB852, 0x3E570A3D, 0x3F800000, 0xFFFFF524, 0x3E99999A, 0x00000000, 0x00000000, 0x00000000, 0xFFFFFA66, 0x3DCCCCCD, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x3F800000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000001F],
    [0x00000000, 0x40F00000, 0x3F800000, 0xFFFFFC18, 0xFFFFFF9C, 0x00000000, 0x3FBEB852, 0x3F547AE1, 0x3F800000, 0xFFFFF5D6, 0x3BE56042, 0x00000000, 0x00000000, 0x00000000, 0x000000C8, 0x3C343958, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x00000001, 0x3FB33333, 0x3F800000, 0xFFFFFC18, 0xFFFFE890, 0x00000000, 0x3E2E147B, 0x3DCCCCCD, 0x3F800000, 0xFFFFFB4C, 0x3A83126F, 0x00000000, 0x00000000, 0x00000000, 0x000000CF, 0x3B03126F, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x00000002, 0x3FF33333, 0x3F800000, 0xFFFFFC18, 0xFFFFFE3A, 0x00000000, 0x3ECCCCCD, 0x3F547AE1, 0x3F800000, 0xFFFFF992, 0x3B03126F, 0x00000000, 0x00000000, 0x00000000, 0x00000035, 0x3B449BA6, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x00000003, 0x3FB33333, 0x3F800000, 0xFFFFFC18, 0xFFFFFB50, 0x00000000, 0x3FBEB852, 0x3F0A3D71, 0x3F800000, 0xFFFFFE8E, 0x3BE56042, 0x00000000, 0x00000000, 0x00000000, 0x00000406, 0x3C343958, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x00000004, 0x40200000, 0x3F800000, 0xFFFFFC18, 0xFFFFE890, 0x00000000, 0x3F000000, 0x3DCCCCCD, 0x3F800000, 0xFFFFFAA0, 0x3B449BA6, 0x00000000, 0x00000000, 0x00000000, 0xFFFFFBB0, 0x3B83126F, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x00000005, 0x4139999A, 0x3F800000, 0xFFFFFC18, 0xFFFFFED4, 0x00000000, 0x4013D70A, 0x3F23D70A, 0x3F800000, 0xFFFFFD39, 0x3C449BA6, 0x00000000, 0x00000000, 0x00000000, 0x00000053, 0x3C8B4396, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x00000006, 0x41ACCCCD, 0x3F800000, 0xFFFFFC18, 0xFFFFFE24, 0x00000000, 0x408A3D71, 0x3F170A3D, 0x3F800000, 0xFFFFFCEB, 0x3CA3D70A, 0x00000000, 0x00000000, 0x00000000, 0xFFFFFEDF, 0x3CF5C28F, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x00000007, 0x419CCCCD, 0x3F800000, 0xFFFFFC18, 0xFFFFFE0C, 0x00000000, 0x407AE148, 0x3F333333, 0x3F800000, 0xFFFFFB32, 0x3CA3D70A, 0x00000000, 0x00000000, 0x00000000, 0xFFFFFFFE, 0x3CED9168, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x00000008, 0x4169999A, 0x3F800000, 0xFFFFFC18, 0x00000000, 0x00000000, 0x403A3D71, 0x3FA66666, 0x3F800000, 0xFFFFFDA6, 0x3C75C28F, 0x00000000, 0x00000000, 0x00000000, 0xFFFFFED2, 0x3CB43958, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000001F],
    [0x00000009, 0x4210CCCD, 0x3F800000, 0xFFFFFC18, 0xFFFFFD46, 0x00000000, 0x40E7AE14, 0x3EA8F5C3, 0x3F800000, 0xFFFFFB72, 0x3CA3D70A, 0x00000000, 0x00000000, 0x00000000, 0x00000010, 0x3CF5C28F, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x0000000A, 0x42493333, 0x3F800000, 0xFFFFFC18, 0xFFFFFC18, 0x00000000, 0x4120CCCD, 0x3E6B851F, 0x3F800000, 0xFFFFFDA6, 0x3CA3D70A, 0x00000000, 0x00000000, 0x00000000, 0x000000C6, 0x3CF5C28F, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x0000000C, 0x3FE66666, 0x3F800000, 0xFFFFFC18, 0xFFFFFED4, 0x00000000, 0x3FBEB852, 0x3F170A3D, 0x3F800000, 0xFFFFFB3D, 0x3BE56042, 0x00000000, 0x00000000, 0x00000000, 0x000001B9, 0x3C343958, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x0000000C, 0x3FE66666, 0x3F800000, 0xFFFFFC18, 0xFFFFFED4, 0x00000000, 0x3FBEB852, 0x3F170A3D, 0x3F800000, 0xFFFFFB3D, 0x3BE56042, 0x00000000, 0x00000000, 0x00000000, 0x000001B9, 0x3C343958, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x0000000D, 0x41580000, 0x3F800000, 0xFFFFFC18, 0xFFFFFF13, 0x00000000, 0x402CCCCD, 0x3F4A3D71, 0x3F800000, 0xFFFFFB42, 0x3C54FDF4, 0x00000000, 0x00000000, 0x00000000, 0x0000018B, 0x3CA3D70A, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x0000000E, 0x40F00000, 0x3E99999A, 0xFFFFFC18, 0xFFFFFEF2, 0x00000000, 0x3FBEB852, 0x3F5C28F6, 0x3F800000, 0xFFFFFB4C, 0x3BE56042, 0x00000000, 0x00000000, 0x00000000, 0xFFFFFFFC, 0x3C343958, 0x00000000, 0x00000000, 0x00000000, 0x3E000000, 0x3F733333, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x0000000F, 0x42180000, 0x3E99999A, 0xFFFFFC18, 0xFFFFF31C, 0x00000000, 0x3FBEB852, 0x3F0A3D71, 0x3F800000, 0xFFFFF600, 0x3E25E354, 0x00000000, 0x00000000, 0x00000000, 0xFFFFFF1B, 0x3DB43958, 0x00000000, 0x00000000, 0x00000000, 0x3E000000, 0x3F800000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x00000010, 0x40F00000, 0x3F000000, 0xFFFFFC18, 0xFFFFFCE0, 0x00000000, 0x3FBEB852, 0x3F2B851F, 0x3F800000, 0xFFFFF71F, 0x3BE56042, 0x00000000, 0x00000000, 0x00000000, 0xFFFFF965, 0x3C343958, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x00000011, 0x42C80000, 0x3E8A3D71, 0xFFFFFC18, 0xFFFFF63C, 0x00000000, 0x3FBEB852, 0x3E570A3D, 0x3F800000, 0xFFFFF524, 0x3E99999A, 0x00000000, 0x00000000, 0x00000000, 0xFFFFFA66, 0x3DCCCCCD, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x3F800000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000001F],
    [0x00000012, 0x418C0000, 0x3F800000, 0xFFFFFC18, 0xFFFFFC18, 0x00000000, 0x3FBEB852, 0x3F547AE1, 0x3F800000, 0xFFFFD8F0, 0x3D79DB23, 0x00000000, 0x00000000, 0x00000000, 0x000001F4, 0x3CCCCCCD, 0x00000000, 0x00000000, 0x00000000, 0x3E000000, 0x3F333333, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x00000013, 0x422A0000, 0x3E570A3D, 0xFFFFFC18, 0xFFFFF830, 0x00000000, 0x3FBEB852, 0x3F000000, 0x3F800000, 0xFFFFF65E, 0x3E374BC7, 0x00000000, 0x00000000, 0x00000000, 0xFFFFF87A, 0x3DCCCCCD, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x3F800000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x00000014, 0x4104CCCD, 0x3F800000, 0xFFFFFC18, 0x00000000, 0x00000000, 0x3FD33333, 0x3FC00000, 0x3F800000, 0xFFFFFAAD, 0x3C03126F, 0x00000000, 0x00000000, 0x00000000, 0xFFFFFB7F, 0x3C449BA6, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000001F],
    [0x00000015, 0x3FD9999A, 0x3F4CCCCD, 0xFFFFFC18, 0xFFFFFC18, 0x00000000, 0x4033D70A, 0x3E0F5C29, 0x3F800000, 0x000001AD, 0x3C656042, 0x00000000, 0x00000000, 0x00000000, 0x000003FF, 0x3CAC0831, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3E800000, 0x00000000, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x00000016, 0x3FE66666, 0x3F800000, 0xFFFFFC18, 0xFFFFF060, 0x00000000, 0x3FBEB852, 0x3DCCCCCD, 0x3F800000, 0xFFFFFE3F, 0x3BE56042, 0x00000000, 0x00000000, 0x00000000, 0x000006A4, 0x3C343958, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3F970A3D, 0x3EB22D0E, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
    [0x0000001A, 0x3FE66666, 0x3F800000, 0xFFFFFC18, 0xFFFFF060, 0x00000000, 0x3FBEB852, 0x3DCCCCCD, 0x3F800000, 0xFFFFFE3F, 0x3BE56042, 0x00000000, 0x00000000, 0x00000000, 0x000006A4, 0x3C343958, 0x00000000, 0x00000000, 0x00000000, 0x3E800000, 0x00000000, 0x3F970A3D, 0x3EB22D0E, 0xC0A00000, 0x459C4000, 0x437A0000, 0x00000000, 0x0000003F],
];

/// `0xB9B664`: the level the fill functions set the listener's `+0x70` to.
const LEVEL_ONE: u32 = 0x3F80_0000;
/// The `0x14`-byte block `0x832710` sets on the effect GUID at `+0x39C` (property 1): `0xB9854C`, `-2600`, `0xBEAB2C`,
/// `0xBEAB70`, `0xD2D820`.
const V4_EFFECT_BLOCK: [u32; 5] = [0x3E4C_CCCD, 0xFFFF_F5D8, 0x45DA_C000, 0x449C_4000, 0x43FA_0000];
/// The `0x28`-byte block `0x832A80` sets on the effect GUID at `+0x3AC` (property 1): `-1800`, `0xB984AC`, `1800`, `0xD2D8BC`,
/// `0xB9B664`, `1800`, `0xD2D8BC`, `0xB9B664`, `1800`, `0xBEAB6C`.
const V5_EFFECT_BLOCK: [u32; 10] = [0xFFFF_F8F8, 0x4248_0000, 0x0000_0708, 0x44FA_0000, 0x3F80_0000, 0x0000_0708, 0x44FA_0000, 0x3F80_0000, 0x0000_0708, 0x457A_0000];

/// One row of the exe's preset table, `0xB0` bytes at `0xCF1330 + 0xB0 * n`. The row's first dword is a vtable pointer the
/// functions here never touch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresetRow {
    /// Row `+4`: the environment id sent to the card.
    pub id: u32,
    /// Row `+8`, `0x38` bytes: the EAX 2 values `0x832470` reads back from the card.
    pub v2: [u32; V2_WORDS],
    /// Row `+0x40`, `0x70` bytes: the EAX 3 to 5 values (`0xCF1370 + 0xB0 * n`).
    pub v3: [u32; V3_WORDS],
}

/// The exe's table of 26 environment presets (`0xCF1330`, `0xB0` bytes a row).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetTable {
    /// The rows in table order.
    pub rows: [PresetRow; PRESET_COUNT],
}

impl PresetTable {
    /// The table as the exe's image holds it: the ids of [`PRESET_IDS`], every value zero.
    pub fn exe_image() -> Self {
        let mut rows = [PresetRow { id: 0, v2: [0; V2_WORDS], v3: [0; V3_WORDS] }; PRESET_COUNT];
        for (row, id) in rows.iter_mut().zip(PRESET_IDS) {
            row.id = id;
        }
        PresetTable { rows }
    }
}

/// One listener's reverb state, the `0x60` bytes at `object + 0x70 + 0x60 * n` (`0x830840` indexes them by its fourth argument).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ListenerEnv {
    /// `+0x70`: the blend level (the fill functions set it to 1.0, a changed environment to 0.0).
    pub level: f32,
    /// `+0x74`: the selected preset row.
    pub preset: i32,
    /// `+0x78`: 1 when the environment changed with a zero flag byte, else 0.
    pub fade_up: u8,
    /// `+0x79`: the flag byte the environment was selected with.
    pub flag: u8,
}

/// The audio system object the EAX functions work on (`this` of `0x830840`, `ESI` / the argument of the fill functions).
/// Each field is cited by its offset from the object's base. Listener blocks are `0x60` bytes apart from `+0x70`; the object
/// holds four before `+0x200`.
#[derive(Clone, Debug, PartialEq)]
pub struct EaxObject {
    /// `+0x70 + 0x60 * n`: listeners 0 to 3.
    pub listeners: [ListenerEnv; 4],
    /// `+0x200`.
    pub b200: u8,
    /// `+0x201`: `0x832030` does nothing without it.
    pub b201: u8,
    /// `+0x202`: set by `0x832030` when the property set is EAX 2 or later.
    pub b202: u8,
    /// `+0x204`: the EAX version `0x832030` found (2 to 5, or -1).
    pub version: i32,
    /// `+0x208`: set with `+0x202`.
    pub b208: u8,
    /// `+0x209`: set when the version is 3 or later.
    pub b209: u8,
    /// `+0x20A`: set when the version is 4 or later.
    pub b20a: u8,
    /// `+0x20C`.
    pub b20c: u8,
    /// `+0x210`.
    pub i210: i32,
    /// `+0x215`: `0x832030` fills the presets only with it set; without it `0x832E10` runs.
    pub b215: u8,
    /// `+0x220`, `0x70` bytes: the active preset's values.
    pub current: [u32; V3_WORDS],
    /// `+0x290`, `0x70` bytes: the values before the last environment change.
    pub from: [u32; V3_WORDS],
    /// `+0x300`, `0x70` bytes: the values of the preset the last change selected.
    pub to: [u32; V3_WORDS],
    /// `+0x370`: the `IDirectSound` object.
    pub direct_sound: u32,
    /// `+0x37C`: the buffer `0x832030` creates.
    pub primary_buffer: u32,
    /// `+0x380`: the buffer's second interface.
    pub buffer_380: u32,
    /// `+0x384`: the buffer's third interface.
    pub buffer_384: u32,
    /// `+0x388`: the `IKsPropertySet`; zero when the card has none.
    pub property_set: u32,
    /// `+0x38C`: the property set GUID the fill functions send their values to.
    pub guid_38c: Guid,
    /// `+0x39C`: the effect GUID `0x832710` looks up.
    pub guid_39c: Guid,
    /// `+0x3AC`: the effect GUID `0x832A80` looks up.
    pub guid_3ac: Guid,
    /// `+0x3BC`, eight GUIDs of 16 bytes: the effect slots the fill functions of EAX 4 and 5 name.
    pub effect_guids: [Guid; 8],
}

impl Default for EaxObject {
    fn default() -> Self {
        EaxObject {
            listeners: [ListenerEnv::default(); 4],
            b200: 0,
            b201: 0,
            b202: 0,
            version: 0,
            b208: 0,
            b209: 0,
            b20a: 0,
            b20c: 0,
            i210: 0,
            b215: 0,
            current: [0; V3_WORDS],
            from: [0; V3_WORDS],
            to: [0; V3_WORDS],
            direct_sound: 0,
            primary_buffer: 0,
            buffer_380: 0,
            buffer_384: 0,
            property_set: 0,
            guid_38c: GUID_NULL,
            guid_39c: GUID_NULL,
            guid_3ac: GUID_NULL,
            effect_guids: [GUID_NULL; 8],
        }
    }
}

/// A `WAVEFORMATEX` (`0x12` bytes), as `0x832030` builds it on its stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaveFormat {
    /// `+0`.
    pub tag: u16,
    /// `+2`.
    pub channels: u16,
    /// `+4`.
    pub samples_per_sec: u32,
    /// `+8`.
    pub avg_bytes_per_sec: u32,
    /// `+0xC`.
    pub block_align: u16,
    /// `+0xE`.
    pub bits_per_sample: u16,
    /// `+0x10`.
    pub extra_bytes: u16,
}

impl WaveFormat {
    /// The structure's bytes, little-endian.
    pub fn to_bytes(&self) -> [u8; 0x12] {
        let mut b = [0u8; 0x12];
        b[0..2].copy_from_slice(&self.tag.to_le_bytes());
        b[2..4].copy_from_slice(&self.channels.to_le_bytes());
        b[4..8].copy_from_slice(&self.samples_per_sec.to_le_bytes());
        b[8..12].copy_from_slice(&self.avg_bytes_per_sec.to_le_bytes());
        b[12..14].copy_from_slice(&self.block_align.to_le_bytes());
        b[14..16].copy_from_slice(&self.bits_per_sample.to_le_bytes());
        b[16..18].copy_from_slice(&self.extra_bytes.to_le_bytes());
        b
    }
}

/// A `DSBUFFERDESC` (`0x24` bytes), as `0x832030` builds it on its stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferDesc {
    /// `+0`.
    pub size: u32,
    /// `+4`.
    pub flags: u32,
    /// `+8`.
    pub buffer_bytes: u32,
    /// `+0xC`.
    pub reserved: u32,
    /// `+0x10` points here.
    pub format: WaveFormat,
    /// `+0x14`, 16 bytes.
    pub algorithm_3d: Guid,
}

impl BufferDesc {
    /// The structure's bytes, little-endian, with `format_ptr` as the format pointer (the exe's is the address of its stack copy).
    pub fn to_bytes(&self, format_ptr: u32) -> [u8; 0x24] {
        let mut b = [0u8; 0x24];
        b[0..4].copy_from_slice(&self.size.to_le_bytes());
        b[4..8].copy_from_slice(&self.flags.to_le_bytes());
        b[8..12].copy_from_slice(&self.buffer_bytes.to_le_bytes());
        b[12..16].copy_from_slice(&self.reserved.to_le_bytes());
        b[16..20].copy_from_slice(&format_ptr.to_le_bytes());
        b[20..36].copy_from_slice(&self.algorithm_3d);
        b
    }
}

/// What the EAX functions ask of the sound card and of the callees the port lacks. Each method says which exe call it is; the
/// `this` words are the exe's COM object pointers (the object's `+0x370`..`+0x388` fields).
pub trait EaxPlatform {
    /// `IKsPropertySet::Set` (vtable `+0x10`) with no instance data: `prop` of the property set `guid` is set to `data`.
    /// Returns the `HRESULT`.
    fn property_set_set(&mut self, this: u32, guid: &Guid, prop: u32, data: &[u8]) -> i32;
    /// `IKsPropertySet::Get` (vtable `+0xC`) with no instance data: the card writes up to `out.len()` bytes into `out`. Returns
    /// the `HRESULT` and the byte count the card reports.
    fn property_get(&mut self, this: u32, guid: &Guid, prop: u32, out: &mut [u8]) -> (i32, u32);
    /// `0x831F60`: whether `hr` is a success (`hr >= 0`). On a failure the exe, when the object has a property set, gets
    /// 4 bytes of property 6 of [`GUID_B6A750`] and, when that fails too, of [`GUID_B6A7F0`], uses neither answer and returns
    /// false. It writes nothing in the object.
    fn hresult_ok(&mut self, obj: &EaxObject, hr: i32) -> bool;
    /// `0x831FE0`: whether the property set supports `prop` of `guid` for both get and set (`IKsPropertySet::QuerySupport`
    /// succeeds and the support word's low two bits are `3`); false when the object has no property set. It writes nothing in
    /// the object.
    fn query_support(&mut self, obj: &EaxObject, guid: &Guid, prop: u32) -> bool;
    /// `0x832E10`, all of which an implementer does. With a property set: at version 3 or later, when `+0x38C` is not the null
    /// GUID, property 2 of it is set to a zero dword; at version 2, property `0xB` of it is set to a zero dword; then for each
    /// effect slot `n` in 0..4 whose `+0x3CC + 0x20 * n` is not null, property 1 of the GUID at `+0x3BC + 0x20 * n` is set to a
    /// zero dword; the property set is released and `+0x388` cleared. Then each of `+0x384`, `+0x380` and `+0x37C` that is not
    /// zero is released and cleared. It writes no other field. The results of the property 2 and property `0xB` Sets go to
    /// `0x831F60` (its answer unused; on a failure it makes its Gets); those of the property 1 Sets are not looked at.
    fn teardown(&mut self, obj: &mut EaxObject);
    /// `IDirectSound::CreateSoundBuffer` (vtable `+0xC`): returns the `HRESULT`. `out` is the object's `+0x37C` itself: what
    /// the callee stores there stays, whatever the `HRESULT`.
    fn create_sound_buffer(&mut self, direct_sound: u32, desc: &BufferDesc, out: &mut u32) -> i32;
    /// `IUnknown::QueryInterface` (vtable `+0`): returns the `HRESULT`. `out` is the object's field itself, as in
    /// [`create_sound_buffer`](Self::create_sound_buffer).
    fn query_interface(&mut self, this: u32, iid: &Guid, out: &mut u32) -> i32;
}

fn words_to_bytes(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn bytes_to_words<const N: usize>(b: &[u8]) -> [u32; N] {
    let mut w = [0u32; N];
    let (chunks, _) = b.as_chunks::<4>();
    for (dst, chunk) in w.iter_mut().zip(chunks) {
        *dst = u32::from_le_bytes(*chunk);
    }
    w
}

/// `0x830510`: whether a GUID differs from the null GUID at `0xB6A800` (the compare is `[0x245D804]` = 16 bytes).
fn guid_set(g: &Guid) -> bool {
    *g != GUID_NULL
}

impl EaxObject {
    /// `0x8305D0`: the output sample rate: 44100 when `+0x200`, `+0x20C`, `+0x202` and `+0x215` are all set, or `+0x210` is at
    /// least 1; otherwise 22050.
    fn output_sample_rate(&self) -> u32 {
        if (self.b200 != 0 && self.b20c != 0 && self.b202 != 0 && self.b215 != 0) || self.i210 >= 1 {
            0xAC44
        } else {
            0x5622
        }
    }

    /// The row of `table` that `preset` names, or none (a line is logged) when it is outside the table: the exe reads the
    /// bytes after the table then.
    fn preset_row(table: &PresetTable, preset: i32, at: u32) -> Option<&PresetRow> {
        let row = usize::try_from(preset).ok().and_then(|i| table.rows.get(i));
        if row.is_none() {
            println!("[unported] 0x{at:08X} preset row outside the table");
        }
        row
    }

    /// The tail every fill function shares: the three blocks take the active row's values, the level is set to 1.0 and the flags
    /// clear.
    fn reset_listener_zero(&mut self) {
        self.listeners[0].level = f32::from_bits(LEVEL_ONE);
        self.listeners[0].fade_up = 0;
        self.listeners[0].flag = 0;
    }

    /// The loop `0x8325A0`, `0x832710` and `0x832A80` share: every row takes its defaults, then the card is told the row's id
    /// (property 2) and, when that succeeds, asked for the row's values (property 1); a reply of `0x70` bytes replaces the row's
    /// values.
    ///
    /// One `0x70`-byte buffer takes every row's answer and is not cleared between rows (only the byte count is, at `0x83263E`,
    /// `0x8328D8` and `0x832C58`), so a row whose Get writes fewer bytes than it reports takes the rest from earlier Gets,
    /// rejected ones included. A byte no Get of this call has written is uninitialised stack in the exe and zero here: a row
    /// copied while such a byte remains is the one case that differs.
    fn read_back_v3(&self, table: &mut PresetTable, p: &mut dyn EaxPlatform) {
        let guid = self.guid_38c;
        let mut out = [0u8; 0x70];
        for (row, defaults) in table.rows.iter_mut().zip(PRESET_DEFAULTS.iter()) {
            let id = row.id;
            row.v3 = *defaults;
            let hr = p.property_set_set(self.property_set, &guid, 2, &id.to_le_bytes());
            if p.hresult_ok(self, hr) {
                let (hr, len) = p.property_get(self.property_set, &guid, 1, &mut out);
                if p.hresult_ok(self, hr) && len == 0x70 {
                    row.v3 = bytes_to_words(&out);
                }
            }
        }
    }

    /// The step after the loop in `0x8325A0`, `0x832710` and `0x832A80`: the three blocks take listener 0's row, the level and
    /// flags reset, and the card is told the block (property 1 of `+0x38C`). Returns whether that call succeeded. With
    /// listener 0's preset outside the table only the level and flags reset: the blocks are left as they are, nothing is sent
    /// and the answer is `None`.
    fn apply_active_v3(&mut self, table: &PresetTable, at: u32, p: &mut dyn EaxPlatform) -> Option<bool> {
        let row = Self::preset_row(table, self.listeners[0].preset, at);
        if let Some(row) = row {
            self.current = row.v3;
            self.from = row.v3;
            self.to = row.v3;
        }
        self.reset_listener_zero();
        row?;
        let hr = p.property_set_set(self.property_set, &self.guid_38c, 1, &words_to_bytes(&self.current));
        Some(p.hresult_ok(self, hr))
    }

    /// `0x832FC0`: the effect GUID of a free effect slot that holds, or takes, the effect `key`. A null `key` gives the null
    /// GUID. The four slots are tried in order; slot `n` is the effect GUID at `+0x3BC + 0x20 * n` and the key it was taken for
    /// at `+0x3CC + 0x20 * n`. A slot with a null effect GUID, or already taken, is passed over. Property `0x10004` of the
    /// slot's effect GUID (4 bytes, `0xFFFFFFFF` before the call) and property `0x10002` (16 bytes, null before the call) are
    /// read; a failed read passes the slot over. A state of 1 takes the slot only when the GUID read is `key`; a state of 0
    /// sets property `0x10002` to `key` and takes it when that succeeds; any other state takes it as it is. A taken slot
    /// records `key` and its effect GUID is returned; with none taken the answer is the null GUID.
    pub fn effect_guid(&mut self, key: &Guid, p: &mut dyn EaxPlatform) -> Guid {
        // `0x82A9C0`.
        if !guid_set(key) {
            return GUID_NULL;
        }
        for slot in 0..4 {
            let effect = self.effect_guids[2 * slot];
            // `0x830470` (the slot GUID is null) and `0x830510` (the slot is taken).
            if !guid_set(&effect) || guid_set(&self.effect_guids[2 * slot + 1]) {
                continue;
            }
            let mut state = 0xFFFF_FFFFu32.to_le_bytes();
            let (hr, _len) = p.property_get(self.property_set, &effect, 0x1_0004, &mut state);
            if !p.hresult_ok(self, hr) {
                continue;
            }
            let mut loaded = GUID_NULL;
            let (hr, _len) = p.property_get(self.property_set, &effect, 0x1_0002, &mut loaded);
            if !p.hresult_ok(self, hr) {
                continue;
            }
            match u32::from_le_bytes(state) {
                1 => {
                    if loaded != *key {
                        continue;
                    }
                }
                0 => {
                    let hr = p.property_set_set(self.property_set, &effect, 0x1_0002, key);
                    if !p.hresult_ok(self, hr) {
                        continue;
                    }
                }
                _ => {}
            }
            self.effect_guids[2 * slot + 1] = *key;
            return effect;
        }
        GUID_NULL
    }

    /// `0x832470`: fills the table with the EAX 2 values. The object's GUID becomes `0xB6A840`. For each row the card is told the
    /// row's id (property `0xB`) and asked for the row's `0x38` bytes (property 1), which replace the row's values whatever the
    /// card answers. The first 14 dwords of the three blocks take listener 0's row, the level becomes 1.0, and the blocks go to
    /// the card (property 1). Returns whether that last call succeeded. With listener 0's preset outside the table the blocks
    /// are left as they are, that last call is not made and the answer is `None`.
    ///
    /// One buffer takes every row's answer and is not cleared between rows (the buffer is at `ESP+0x18`; only the byte count is
    /// zeroed, at `0x8324E9`), so a byte a row's Get leaves alone keeps what an earlier Get wrote. A byte no Get of this call has
    /// written yet, as when the first Get fails without writing, is uninitialised stack in the exe and zero here: a row copied
    /// while such a byte remains is the one case that differs.
    pub fn fill_presets_v2(&mut self, table: &mut PresetTable, p: &mut dyn EaxPlatform) -> Option<bool> {
        self.guid_38c = GUID_B6A840;
        let guid = self.guid_38c;
        let mut out = [0u8; 0x38];
        for row in table.rows.iter_mut() {
            let id = row.id;
            let hr = p.property_set_set(self.property_set, &guid, 0xB, &id.to_le_bytes());
            p.hresult_ok(self, hr);
            let (hr, _len) = p.property_get(self.property_set, &guid, 1, &mut out);
            p.hresult_ok(self, hr);
            row.v2 = bytes_to_words(&out);
        }
        let row = Self::preset_row(table, self.listeners[0].preset, 0x0083_2470);
        if let Some(row) = row {
            self.current[..V2_WORDS].copy_from_slice(&row.v2);
            self.from[..V2_WORDS].copy_from_slice(&row.v2);
            self.to[..V2_WORDS].copy_from_slice(&row.v2);
        }
        self.reset_listener_zero();
        row?;
        let hr = p.property_set_set(self.property_set, &self.guid_38c, 1, &words_to_bytes(&self.current[..V2_WORDS]));
        Some(p.hresult_ok(self, hr))
    }

    /// `0x8325A0`: fills the table with the EAX 3 values. The object's GUID becomes `0xB6A820`; every row takes its
    /// defaults and what the card answers for its id (the loop `0x832710` and `0x832A80` share), and listener 0's row goes
    /// into the three blocks and to the card. Returns whether that last
    /// call succeeded; `None` when listener 0's preset is outside the table and the blocks were neither copied nor sent.
    pub fn fill_presets_v3(&mut self, table: &mut PresetTable, p: &mut dyn EaxPlatform) -> Option<bool> {
        self.guid_38c = GUID_B6A820;
        self.read_back_v3(table, p);
        self.apply_active_v3(table, 0x0083_25A0, p)
    }

    /// `0x832710`: fills the table with the EAX 4 values. The effect slot GUIDs are set (`+0x3BC`..`+0x43C`), the object's GUID
    /// becomes `0xB6A7E0` and the card is told it as the active effect (property 2 of `0xB6A7F0`). The rows are filled as
    /// in `0x8325A0`; when the final block call fails the function returns false. Otherwise the effect GUID for key `0xB6A770` is
    /// looked up ([`effect_guid`](Self::effect_guid)) into `+0x39C` and, when it is not null, the card is told its property
    /// `0x10005` (zero) and property 1 (the five-dword block [`V4_EFFECT_BLOCK`]). Returns true. With listener 0's preset
    /// outside the table the final block call is not made, so nothing that depends on its result is done: `None`.
    pub fn fill_presets_v4(&mut self, table: &mut PresetTable, p: &mut dyn EaxPlatform) -> Option<bool> {
        self.effect_guids = [GUID_NULL, GUID_B6A790, GUID_NULL, GUID_B6A780, GUID_B6A7C0, GUID_NULL, GUID_B6A7B0, GUID_NULL];
        self.guid_38c = GUID_B6A7E0;
        let hr = p.property_set_set(self.property_set, &GUID_B6A7F0, 2, &self.guid_38c);
        p.hresult_ok(self, hr);
        self.read_back_v3(table, p);
        if !self.apply_active_v3(table, 0x0083_2710, p)? {
            return Some(false);
        }
        self.guid_39c = self.effect_guid(&GUID_B6A770, p);
        if guid_set(&self.guid_39c) {
            let hr = p.property_set_set(self.property_set, &self.guid_39c, 0x10005, &0u32.to_le_bytes());
            p.hresult_ok(self, hr);
            let hr = p.property_set_set(self.property_set, &self.guid_39c, 1, &words_to_bytes(&V4_EFFECT_BLOCK));
            p.hresult_ok(self, hr);
        }
        Some(true)
    }

    /// `0x832A80`: fills the table with the EAX 5 values. The effect slot GUIDs are set, the effect GUID for key `0xB6A790` is
    /// looked up into `+0x38C` and, when it is not null, the card is told it as the active effect (property 2 of `0xB6A750`), the
    /// rows are filled as in `0x8325A0` and listener 0's row goes into the three blocks and to the card; the results are not
    /// checked. The effect GUID for key `0xB6A760` is looked up into `+0x3AC` and, when it is not null, the card is told its
    /// property `0x10005` (zero) and property 1 (the ten-dword block [`V5_EFFECT_BLOCK`]). Returns true. With listener 0's
    /// preset outside the table when the table is filled, the blocks are neither copied nor sent, the rest is done and the
    /// answer is `None`.
    pub fn fill_presets_v5(&mut self, table: &mut PresetTable, p: &mut dyn EaxPlatform) -> Option<bool> {
        self.effect_guids = [GUID_B6A740, GUID_NULL, GUID_B6A730, GUID_NULL, GUID_B6A720, GUID_NULL, GUID_B6A710, GUID_NULL];
        self.guid_38c = self.effect_guid(&GUID_B6A790, p);
        let mut block_sent = true;
        if guid_set(&self.guid_38c) {
            let hr = p.property_set_set(self.property_set, &GUID_B6A750, 2, &self.guid_38c);
            p.hresult_ok(self, hr);
            self.read_back_v3(table, p);
            block_sent = self.apply_active_v3(table, 0x0083_2A80, p).is_some();
        }
        self.guid_3ac = self.effect_guid(&GUID_B6A760, p);
        if guid_set(&self.guid_3ac) {
            let hr = p.property_set_set(self.property_set, &self.guid_3ac, 0x10005, &0u32.to_le_bytes());
            p.hresult_ok(self, hr);
            let hr = p.property_set_set(self.property_set, &self.guid_3ac, 1, &words_to_bytes(&V5_EFFECT_BLOCK));
            p.hresult_ok(self, hr);
        }
        block_sent.then_some(true)
    }

    /// `0x830840`: selects environment `env` for listener `listener` (the `0x60`-byte block at `+0x70`). Returns false for an `env`
    /// outside `0..preset_count` (`[0x1176408]`). A changed environment sets the listener's `+0x74` to `env`, `+0x78` to
    /// `flag == 0`, `+0x70` to 0.0 and `+0x79` to `flag`. With a property set, version 3 or later copies the active block
    /// (`+0x220`, 28 dwords) to `+0x290` and the row's values to `+0x300`; version 2 does the same for 14 dwords of the EAX 2
    /// values. Returns true.
    ///
    /// `None` means a step the exe makes was left out. For a listener of 4 or more the exe writes its block past the object's
    /// four, which the object here does not hold: nothing is done. For an `env` below `preset_count` but outside the table,
    /// with a property set and version 2 or later, the listener and `+0x290` are written and `+0x300` is left as it is (without
    /// those the exe reads no row, and the answer is true).
    pub fn select_environment(&mut self, table: &PresetTable, preset_count: i32, env: i32, flag: u8, listener: usize) -> Option<bool> {
        if env < 0 || preset_count <= env {
            return Some(false);
        }
        let Some(l) = self.listeners.get_mut(listener) else {
            println!("[unported] 0x00830840 listener block outside the object's four");
            return None;
        };
        if l.preset != env {
            l.preset = env;
            l.fade_up = u8::from(flag == 0);
            l.level = 0.0;
            l.flag = flag;
        }
        let preset = l.preset;
        if self.property_set != 0 {
            if self.version >= 3 {
                self.from = self.current;
                self.to = Self::preset_row(table, preset, 0x0083_0840)?.v3;
            } else if self.version == 2 {
                let mut head = [0u32; V2_WORDS];
                head.copy_from_slice(&self.current[..V2_WORDS]);
                self.from[..V2_WORDS].copy_from_slice(&head);
                self.to[..V2_WORDS].copy_from_slice(&Self::preset_row(table, preset, 0x0083_0840)?.v2);
            }
        }
        Some(true)
    }

    /// `0x832030`: makes the sound buffer and finds the card's EAX version. Returns false without `+0x370` (the `IDirectSound`) or
    /// `+0x201`. A 16-bit mono buffer of 64 bytes at the output rate is created (`+0x37C`), its second interface (`+0x380`,
    /// `0xB70308`), third (`+0x384`, `0xB702F8`) and the property set (`+0x388`, `0xB702E8`) are queried; a failed call returns
    /// false. The support queries then give the version (`+0x204`): 5 when the EAX 5 queries pass and the card takes property 8
    /// of `0xB6A750`, else 4, 3, 2, or -1. `+0x209`, `+0x202`, `+0x208` and `+0x20A` are set from it. With `+0x215` set and a
    /// version of 2 or later the fill function of that version runs and its result is returned; otherwise `0x832E10` runs and
    /// `+0x202` is returned. `None` when the fill function answers `None`.
    pub fn setup(&mut self, table: &mut PresetTable, p: &mut dyn EaxPlatform) -> Option<bool> {
        let ds = self.direct_sound;
        if ds == 0 || self.b201 == 0 {
            return Some(false);
        }
        let rate = self.output_sample_rate();
        let format = WaveFormat {
            tag: 1,
            channels: 1,
            samples_per_sec: rate,
            avg_bytes_per_sec: rate.wrapping_add(rate),
            block_align: 2,
            bits_per_sample: 0x10,
            extra_bytes: 0,
        };
        let desc = BufferDesc { size: 0x24, flags: 0x8016, buffer_bytes: 0x40, reserved: 0, format, algorithm_3d: GUID_NULL };
        if p.create_sound_buffer(ds, &desc, &mut self.primary_buffer) < 0 {
            return Some(false);
        }
        if p.query_interface(self.primary_buffer, &IID_B70308, &mut self.buffer_380) < 0 {
            return Some(false);
        }
        if p.query_interface(self.buffer_380, &IID_B702F8, &mut self.buffer_384) < 0 {
            return Some(false);
        }
        if p.query_interface(self.buffer_384, &IID_B702E8, &mut self.property_set) < 0 {
            return Some(false);
        }

        let v2 = p.query_support(self, &GUID_B6A840, 1) && p.query_support(self, &GUID_B6A830, 1);
        let v3 = p.query_support(self, &GUID_B6A820, 1) && p.query_support(self, &GUID_B6A810, 1);
        let v4 = p.query_support(self, &GUID_B6A7F0, 1)
            && p.query_support(self, &GUID_B6A7E0, 0x10001)
            && p.query_support(self, &GUID_B6A7D0, 0x10001)
            && p.query_support(self, &GUID_B6A7C0, 0x10001)
            && p.query_support(self, &GUID_B6A7B0, 0x10001)
            && p.query_support(self, &GUID_B6A7A0, 1);
        let v5_support = p.query_support(self, &GUID_B6A750, 1)
            && p.query_support(self, &GUID_B6A740, 0x10001)
            && p.query_support(self, &GUID_B6A730, 0x10001)
            && p.query_support(self, &GUID_B6A720, 0x10001)
            && p.query_support(self, &GUID_B6A710, 0x10001)
            && p.query_support(self, &GUID_B6A700, 1);
        let v5 = v5_support && {
            let mut data = [0u8; 8];
            data[0..4].copy_from_slice(&6u32.to_le_bytes());
            data[4..8].copy_from_slice(&2u32.to_le_bytes());
            let hr = p.property_set_set(self.property_set, &GUID_B6A750, 8, &data);
            p.hresult_ok(self, hr)
        };
        self.version = if v5 {
            5
        } else if v4 {
            4
        } else if v3 {
            3
        } else if v2 {
            2
        } else {
            -1
        };
        let at_least_2 = u8::from(self.version >= 2);
        self.b209 = u8::from(self.version >= 3);
        self.b202 = at_least_2;
        self.b208 = at_least_2;
        self.b20a = u8::from(self.version >= 4);
        if self.b215 == 0 || at_least_2 == 0 {
            p.teardown(self);
            return Some(self.b202 != 0);
        }
        match self.version {
            5.. => self.fill_presets_v5(table, p),
            4 => self.fill_presets_v4(table, p),
            3 => self.fill_presets_v3(table, p),
            _ => self.fill_presets_v2(table, p),
        }
    }
}
