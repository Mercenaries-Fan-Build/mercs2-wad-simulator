//! The executable's waterline query (pc-v10): the height of the water surface under a point, as the
//! buoyancy action and the boat read it.
//!
//! Spec: [`buoyancy_action_spec.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/buoyancy_action_spec.md)
//! §10, §13, §14 and [`boat/float_spec.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/boat/float_spec.md) §C.2.
//!
//! | Here | Executable |
//! |---|---|
//! | [`static_height`] | `FUN_00481710`: bilinear sample of the watermap object `[0xD6AF84]` |
//! | [`WaveRecord::new`] | `FUN_004800A0`: one wave record from an angle, a length and an amplitude |
//! | [`WaveTable::build`] | `FUN_00480AF0`: the 20 records at `0xD6AD80` and the amplitude sum at `0xD6AF10` |
//! | [`sine`] | the table of 8192 floats at `0xCF2900` |
//! | [`Waterline::query_first`] | `FUN_004803A0`: static height and the first wave record |
//! | [`Waterline::query_full`] | `FUN_00480440` with flag 1: static height and wave records 0..k |
//!
//! All arithmetic is scalar `f32` in the listing's operation order. The two x87 spots are evaluated in
//! `f64` and rounded where the code stores a float: the CRT `floor` behind `FUN_00407840`, and
//! `FUN_004800A0`'s `fsqrt` / `fmul` (`FUN_00401740`).
//!
//! `FUN_00480440` with flag 0 adds `FUN_00481CA0` (a sum over the list at `0xD6AF14`) to the height.
//! That list is not held here, so flag 0 is refused: [`Waterline::query_480440`].

use std::sync::OnceLock;

use crate::watermap::Watermap;

/// `0xBEA9A8`: the sine table's length as a float.
const C_8192: f32 = 8192.0;
/// `0xBBB99C`.
const C_HALF: f32 = 0.5;
/// `0xBEAA2C`: the listing negates with `-0.0 - x`.
const C_NEG_ZERO: f32 = -0.0;
/// `0xB9B664`.
const C_ONE: f32 = 1.0;
/// `0xD69AC0`, `0xD69BA4` and `0xD6AD70`: three `.data` cells that hold the float 2π, in the image and
/// in both captures.
const TWO_PI: f32 = f32::from_bits(0x40C9_0FDB);
/// `0xBEAEE4`: the factor under the root of a record's `omega`.
const C_BEAEE4: f32 = f32::from_bits(0x4112_E148);
/// `0xB98748`: `FUN_00480440` goes on to the next record while that record's amplitude is above this.
const WAVE_MIN_AMPLITUDE: f32 = f32::from_bits(0x3D4C_CCCD);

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

/// `cvttss2si r32, xmm`: truncation toward zero; a NaN or a value outside `i32` gives `0x80000000`.
#[inline]
fn cvttss2si(x: f32) -> i32 {
    if x.is_nan() || !(-2_147_483_648.0..2_147_483_648.0).contains(&x) {
        i32::MIN
    } else {
        x as i32
    }
}

/// `FUN_00407840`: `fld dword; fstp qword; call floor (0xA73A62)`, stored by the caller with
/// `fstp dword`.
#[inline]
fn floor_407840(x: f32) -> f32 {
    f64::from(x).floor() as f32
}

/// The grid dimensions as `FUN_00481710` reads them: `(W, H)` = (`[+0x1C]`, `[+0x18]`).
///
/// The executable's loader `FUN_004811C0` stores the `watr` header word `+4` to `[+0x18]` (`0x481249`)
/// and word `+8` to `[+0x1C]` (`0x48125B`). `FUN_00481710` uses `[+0x1C]` as the x count and the row
/// stride, and `[+0x18]` as the z count. [`Watermap`] names word `+4` its width (x count and row stride)
/// and word `+8` its height, so the two agree on a square grid only; any other grid is refused.
fn grid(map: &Watermap) -> (i32, i32) {
    assert!(
        map.width() == map.height(),
        "waterline: a {}x{} watermap is not square: the executable takes the row stride from the `watr` \
         header word +8 (0x48125B) and `Watermap` takes it from word +4",
        map.width(),
        map.height()
    );
    (map.width() as i32, map.height() as i32)
}

/// `FUN_00481710(point in EAX, map in ECX, out)`: the watermap's height at `(x, z)`, bilinear over the
/// four cells around the point. `None` is the function's false: all four cells are dry and `*out` is
/// not written.
pub fn static_height(map: &Watermap, x: f32, z: f32) -> Option<f32> {
    let (w, h) = grid(map);
    let heights = map.heights();
    let wet = map.wet();

    let inv = C_ONE / map.cell_size(); // 0x481729
    let fx = (x - map.origin_x) * inv; // [+0x30]
    let fz = (z - map.origin_z) * inv; // [+0x38]
    let floor_x = floor_407840(fx);
    let floor_z = floor_407840(fz);
    let i = cvttss2si(fx);
    let j = cvttss2si(fz);
    let px = fx - floor_x;
    let pz = fz - floor_z;

    // 0x4817A1..0x4817E7: signed clamps to [0, n - 1]; the `+ 1` wraps as the `lea` does.
    let clamp = |v: i32, n: i32| if v < 0 { 0 } else if v > n - 1 { n - 1 } else { v };
    let i0 = clamp(i, w);
    let j0 = clamp(j, h);
    let i1 = clamp(i.wrapping_add(1), w);
    let j1 = clamp(j.wrapping_add(1), h);
    let a00 = (w * j0 + i0) as usize;
    let a01 = (w * j0 + i1) as usize;
    let a10 = (w * j1 + i0) as usize;
    let a11 = (w * j1 + i1) as usize;

    if wet[a00] == 0 && wet[a01] == 0 && wet[a10] == 0 && wet[a11] == 0 {
        return None;
    }
    let (h00, h01, h10, h11) = (heights[a00], heights[a01], heights[a10], heights[a11]);
    let top = (h11 - h10) * px + h10;
    let bottom = (h01 - h00) * px + h00;
    Some((top - bottom) * pz + bottom)
}

/// One wave record: 0x14 bytes of the table at `0xD6AD80`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaveRecord {
    /// `+0x00`: the wave number's x component.
    pub kx: f32,
    /// `+0x04`: the wave number's z component.
    pub kz: f32,
    /// `+0x08`: `1.0 / k`, with `k = 2π / length`.
    pub inv_k: f32,
    /// `+0x0C`.
    pub amplitude: f32,
    /// `+0x10`: the phase speed in radians per unit of the water time.
    pub omega: f32,
}

impl WaveRecord {
    /// `FUN_004800A0(record in ESI, angle in XMM1, [esp+4] = length, [esp+8] = amplitude)`.
    pub fn new(angle: f32, length: f32, amplitude: f32) -> Self {
        // 0x4800B4..0x4800CC and 0x4800BC..0x4800EE: the angle's table index, computed twice (the first
        // divides by [0xD69AC0], the second by [0xD69BA4]; both cells hold 2π).
        let index = cvttss2si((C_8192 / TWO_PI) * angle + C_HALF);
        let k = TWO_PI / length; // [0xD6AD70] / [esp+8]
        let kz = (C_NEG_ZERO - sine(index.wrapping_sub(0x800) as u32)) * k;
        let kx = sine(index as u32) * k;
        let inv_k = C_ONE / k;
        // 0x48012F..0x480165: fld dword (inv_k * [0xBEAEE4]); fsqrt; fmul dword k; fstp dword.
        let under_root = inv_k * C_BEAEE4;
        let omega = (f64::from(under_root).sqrt() * f64::from(k)) as f32;
        WaveRecord { kx, kz, inv_k, amplitude, omega }
    }

    /// The record's 0x14 bytes as the table holds them.
    pub fn to_bytes(&self) -> [u8; 0x14] {
        let mut b = [0u8; 0x14];
        for (n, v) in [self.kx, self.kz, self.inv_k, self.amplitude, self.omega].into_iter().enumerate() {
            b[4 * n..4 * n + 4].copy_from_slice(&v.to_le_bytes());
        }
        b
    }
}

/// Number of wave records.
pub const WAVE_RECORDS: usize = 20;

/// The operands of `FUN_00480AF0`'s 20 calls of `FUN_004800A0`, in call order (record 0 first): the
/// angle (`XMM1`), the length (`[esp]`) and the amplitude (`[esp+4]`) as float bits. All `.rdata`; the
/// comment gives the three addresses.
const WAVE_CALLS: [[u32; 3]; WAVE_RECORDS] = [
    [0x3EA3_53F7, 0x4168_51EC, 0x3E14_AF4F], // 0xBEB3EC 0xBEB3E8 0xBEB3F0
    [0xBEF2_2D0F, 0x4143_D70A, 0x3DFA_ACD9], // 0xBEB3E0 0xBEB3DC 0xBEB3E4
    [0xBE98_1062, 0x40D1_47AE, 0x3D85_F06F], // 0xBEB3D4 0xBEB3D0 0xBEB3D8
    [0xBE3F_7CEF, 0x40C1_EB85, 0x3D78_37B4], // 0xBEB3C8 0xBEB3C4 0xBEB3CC
    [0x3F20_8314, 0x40A1_47AE, 0x3D4E_703A], // 0xBEB3BC 0xBEB3B8 0xBEB3C0
    [0x3D61_47A0, 0x4082_8F5C, 0x3D27_1DE6], // 0xBEB3B0 0xBEB3AC 0xBEB3B4
    [0x3E56_041D, 0x406A_3D71, 0x3D15_E9E2], // 0xBEB3A4 0xBEB3A0 0xBEB3A8
    [0xBE28_F5C1, 0x4062_8F5C, 0x3D10_FF97], // 0xBEB398 0xBEB394 0xBEB39C
    [0xBF20_8313, 0x404F_5C2A, 0x3D04_B5DD], // 0xBEB38C 0xBEB388 0xBEB390
    [0xBE07_2B03, 0x4043_D70A, 0x3CFA_ACD9], // 0xBEB380 0xBEB37C 0xBEB384
    [0x3F23_53F9, 0x4034_7AE1, 0x3CE7_03AF], // 0xBEB374 0xBEB370 0xBEB378
    [0xBE81_8938, 0x4021_47AE, 0x3CCE_703A], // 0xBEB368 0xBEB364 0xBEB36C
    [0x3C34_394D, 0x4015_C28F, 0x3CBF_B15B], // 0xBEB35C 0xBEB358 0xBEB360
    [0xBE81_8938, 0x4002_8F5C, 0x3CA7_1DE6], // 0xBEB368 0xBEB350 0xBEB354
    [0xBF7D_70A4, 0x4002_8F5C, 0x3CA7_1DE6], // 0xBEB34C 0xBEB350 0xBEB354
    [0x3F20_8314, 0x3FD7_0A3E, 0x3C89_A027], // 0xBEB3BC 0xBEB344 0xBEB348
    [0xBF53_3334, 0x3FC0_0000, 0x3C75_C28F], // 0xBEB33C 0xB9C650 0xBEB340
    [0xBF0F_9DB2, 0x3FA1_47AE, 0x3C4E_703A], // 0xBEB334 0xBEB330 0xBEB338
    [0x3CB4_394D, 0x3F8A_3D71, 0x3C30_F27C], // 0xBEB328 0xBEB324 0xBEB32C
    [0x3E34_3956, 0x3F75_C28F, 0x3C1D_4951], // 0xBEB31C 0xBEB318 0xBEB320
];

/// The global wave data `FUN_00480AF0` builds: the records at `0xD6AD80` and the float at `0xD6AF10`.
#[derive(Clone, Debug, PartialEq)]
pub struct WaveTable {
    /// `0xD6AD80 + 0x14·k`.
    pub records: [WaveRecord; WAVE_RECORDS],
    /// `[0xD6AF10]`: the sum of the 20 amplitudes. Both queries answer false for a point above the
    /// static height plus this.
    pub offset: f32,
}

impl WaveTable {
    /// `FUN_00480AF0`.
    pub fn build() -> Self {
        let records = WAVE_CALLS.map(|[angle, length, amplitude]| {
            WaveRecord::new(f32::from_bits(angle), f32::from_bits(length), f32::from_bits(amplitude))
        });
        // 0x480E20..0x480E7A: two passes of ten records, each `sum = (((A[n] + sum) + A[n+1]) + ...) + A[n+9]`.
        let mut offset = 0.0f32;
        let mut n = 0;
        while n < WAVE_RECORDS {
            let mut sum = records[n].amplitude + offset;
            for r in &records[n + 1..n + 10] {
                sum += r.amplitude;
            }
            offset = sum;
            n += 10;
        }
        WaveTable { records, offset }
    }

    /// The table built once for the process, as the executable's is.
    pub fn shared() -> &'static WaveTable {
        static TABLE: OnceLock<WaveTable> = OnceLock::new();
        TABLE.get_or_init(WaveTable::build)
    }

    /// One record's term of the surface height: `sine[index] · amplitude`, with
    /// `index = (trunc(((kz·z + kx·x) − omega·t) · (8192 / 2π) + 0.5) − 0x800) & 0x1FFF`
    /// (`0x480180..0x4801E2`, `0x4804C2..0x48050E`). The callers subtract `-0.0 − term` from the height.
    #[inline]
    fn term(record: &WaveRecord, x: f32, z: f32, time: f32) -> f32 {
        let phase = (record.kz * z + record.kx * x) - record.omega * time;
        let scaled = phase * (C_8192 / TWO_PI) + C_HALF; // divides by [0xD69AC0]
        sine(cvttss2si(scaled).wrapping_sub(0x800) as u32) * record.amplitude
    }
}

/// The data the two queries read, and the queries.
#[derive(Clone, Copy, Debug)]
pub struct Waterline<'a> {
    /// The watermap object `[0xD6AF84]`; `None` is a null pointer.
    pub watermap: Option<&'a Watermap>,
    /// The records at `0xD6AD80` and the float at `0xD6AF10`.
    pub waves: &'a WaveTable,
    /// `[0xD6AF80] != 0`: the water object exists, so the wave terms are added.
    pub waves_on: bool,
    /// The water time, `f32 [[0xD6AF80] + 0xCA0]`. Read only when [`waves_on`](Self::waves_on).
    pub time: f32,
}

impl Waterline<'_> {
    /// [`static_height`] on this watermap; `None` with no watermap, as with four dry cells.
    pub fn static_height(&self, x: f32, z: f32) -> Option<f32> {
        static_height(self.watermap?, x, z)
    }

    /// `FUN_004803A0(point in ESI, out in EDI)`: is `p` (x, y, z) at or under the surface made of the
    /// static height and the first wave record. Returns the function's byte and what `*out` holds
    /// afterwards (`None`: not written). `*out` is written before the two height tests, so a false answer
    /// can carry a height.
    pub fn query_first(&self, p: [f32; 3]) -> (bool, Option<f32>) {
        let Some(map) = self.watermap else { return (false, None) };
        let Some(hs) = static_height(map, p[0], p[2]) else { return (false, None) };
        if p[1] > self.waves.offset + hs {
            return (false, Some(hs));
        }
        let mut h = hs;
        if self.waves_on {
            // FUN_00480180 on the record at 0xD6AD80: returns `-0.0 - term`.
            let wave = C_NEG_ZERO - WaveTable::term(&self.waves.records[0], p[0], p[2], self.time);
            h = hs - wave;
        }
        if p[1] > h {
            return (false, Some(h));
        }
        (true, Some(h))
    }

    /// `FUN_00480440(point in ESI, out in EDI, flag = 1)`: as [`query_first`](Self::query_first) with
    /// wave records 0..k: record 0 always, then each next record while its amplitude is above `0.05`
    /// (`0xB98748`), 20 at most.
    pub fn query_full(&self, p: [f32; 3]) -> (bool, Option<f32>) {
        self.query_480440(p, 1)
    }

    /// `FUN_00480440(point in ESI, out in EDI, flag)`. A zero flag makes the executable add
    /// `FUN_00481CA0(point, 0xD6AF14, time)` to the height (`0x480531..0x480550`); the list at `0xD6AF14`
    /// is not held here, so a zero flag panics.
    pub fn query_480440(&self, p: [f32; 3], flag: u8) -> (bool, Option<f32>) {
        assert!(
            flag != 0,
            "FUN_00480440 with flag 0 adds FUN_00481CA0 (0x481CA0) over the list at 0xD6AF14, which the \
             waterline query does not hold"
        );
        let Some(map) = self.watermap else { return (false, None) };
        let Some(hs) = static_height(map, p[0], p[2]) else { return (false, None) };
        if p[1] > self.waves.offset + hs {
            return (false, Some(hs));
        }
        let mut h = hs;
        if self.waves_on {
            for (k, record) in self.waves.records.iter().enumerate() {
                // 0x480515..0x48052F: after a record, go on to the next only while its amplitude is above
                // 0.05 (`comiss; ja`), and stop after the last.
                let above = record.amplitude > WAVE_MIN_AMPLITUDE;
                if k > 0 && !above {
                    break;
                }
                let wave = C_NEG_ZERO - WaveTable::term(record, p[0], p[2], self.time);
                h -= wave;
            }
        }
        if p[1] > h {
            return (false, Some(h));
        }
        (true, Some(h))
    }
}
