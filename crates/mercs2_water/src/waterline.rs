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
//! | [`Waterline::query_480440`] with flag 0 | `FUN_00480440` with flag 0: as flag 1, plus the ripple sum |
//! | [`Ripples`] | the ripple list at `0xD6AF14`: [`Ripples::sum`] `FUN_00481CA0`, [`Ripples::add`] `FUN_00481B30`, [`Ripples::expire`] `FUN_00481C40`, [`Ripples::clear`] `FUN_00481BF0` |
//!
//! All arithmetic is scalar `f32` in the listing's operation order. The two x87 spots are evaluated in
//! `f64` and rounded where the code stores a float: the CRT `floor` behind `FUN_00407840`, and
//! `FUN_004800A0`'s `fsqrt` / `fmul` (`FUN_00401740`). The ripple sum's x87 steps (`fsqrt`, the speed·age
//! product and difference) are taken at the calling thread's precision ([`X87Pc`]): in `f32` at 24 bits
//! (the Direct3D thread, FCW `0x007F`) and in `f64` at 53 bits (the main thread, FCW `0x027F`); 1 of 844
//! and 2 of 257 nonzero sums of the captures' lists differ between the two
//! (ripple spec [`reads2_spec.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/water_surface/reads2/reads2_spec.md) §1).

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
/// `0xBA8990`: the numerator of the water shaders' `OOWavelengthScale`.
const C_WAVELENGTH_SCALE: f32 = 3.0;
/// `0xBEAEE4`: the factor under the root of a record's `omega`.
const C_BEAEE4: f32 = f32::from_bits(0x4112_E148);
/// `0xB98748`: `FUN_00480440` goes on to the next record while that record's amplitude is above this.
const WAVE_MIN_AMPLITUDE: f32 = f32::from_bits(0x3D4C_CCCD);

/// The table at `0xCF2900` and its lookup live in `mercs2_core::sine`.
pub use mercs2_core::sine::{sine, SINE_TABLE_LEN};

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
        // 0x4800FE `subss xmm0,[table]` from -0.0, then 0x480107 `mulss xmm0,xmm1` by k.
        let kz = mulss(C_NEG_ZERO - sine(index.wrapping_sub(0x800) as u32), k);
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

    /// The `Waves` block of the water vertex shaders, `FUN_00488500` (called at `0x48770A` and `0x487F1F`) with the
    /// water time `time` = `[[0xD6AF80] + 0xCA0]`: five groups of six rows, group `g` = records `4g..4g+3`, one
    /// per lane, rows `kx`, `kz`, `1/k`, `OOWavelengthScale`, `amplitude`, `omega · time`. The scale is
    /// `(1 / (2π / (1 / (1/k)))) · 3` in the listing's order (`1.0` at `0xB9B664`, 2π at `0xD6B3A0`, `3.0` at
    /// `0xBA8990`).
    pub fn vs_block(&self, time: f32) -> [[f32; 4]; 30] {
        let mut block = [[0.0f32; 4]; 30];
        for g in 0..WAVE_RECORDS / 4 {
            for (lane, r) in self.records[4 * g..4 * g + 4].iter().enumerate() {
                block[6 * g][lane] = r.kx;
                block[6 * g + 1][lane] = r.kz;
                block[6 * g + 2][lane] = r.inv_k;
                block[6 * g + 3][lane] = (C_ONE / (TWO_PI / (C_ONE / r.inv_k))) * C_WAVELENGTH_SCALE;
                block[6 * g + 4][lane] = r.amplitude;
                block[6 * g + 5][lane] = r.omega * time;
            }
        }
        block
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

/// `-0.0 − x` as the callers of `FUN_00480180` take it (`subss` from `0xBEAA2C`): `mercs2_core::d3dx::neg_zero_minus`.
use mercs2_core::d3dx::neg_zero_minus;

/// `mulss dest,src` as `0x480107` takes it (`mulss xmm0,xmm1`, destination `xmm0` = `-0.0 - s`, source `xmm1` = k):
/// when an operand is a NaN the instruction returns it, the destination's if both are, with its sign; otherwise the product.
#[inline]
fn mulss(dest: f32, src: f32) -> f32 {
    if dest.is_nan() {
        dest
    } else if src.is_nan() {
        src
    } else {
        dest * src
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
    /// The ripple list at `0xD6AF14`, which only the flag-0 query reads.
    pub ripples: &'a Ripples,
    /// The x87 precision control of the thread that makes the query ([`Ripples::sum`] reads it).
    pub pc: X87Pc,
}

/// The x87 precision control word's precision field of the thread that runs a caller. The thread that
/// submits to Direct3D (the Pimp worker, which runs the render jobs) has FCW `0x007F`: 24 bits. Every other
/// thread, the main thread among them, has FCW `0x027F`: 53 bits (thread contexts of the five captures,
/// [`A_fpctx.txt`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_distance/gates/A_fpctx.txt)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum X87Pc {
    /// FCW `0x007F`: the render driver's two flag-0 queries (`0x466F35`, `0x467837`).
    Bits24,
    /// FCW `0x027F`: the main thread. HumanPhysics (`FUN_004284A0`) runs there: its step is the Pimp job
    /// `0x9826FA52` (handler `0x429540`), which `FUN_00429A90` enqueues on the ring `0xFF4650`, and only
    /// the main thread (cpu 0) drains that ring.
    Bits53,
}

/// One element of the ripple list (0x2C bytes, `FUN_0084AC20(0x2C, 1)`): a one-period sine ring
/// expanding from `(x, z)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ripple {
    /// `+0x04`, `+0x08`, `+0x0C`.
    pub x: f32,
    pub y: f32,
    pub z: f32,
    /// `+0x10`: the water clock `[0x11759FC]` when it was added.
    pub t0: f32,
    /// `+0x14`.
    pub amplitude: f32,
    /// `+0x18`: metres per second the ring travels.
    pub speed: f32,
    /// `+0x1C`: seconds until [`Ripples::expire`] drops it.
    pub life: f32,
}

/// `0xB9285C` and `0xBEACDC`: the ring's half-width bounds ±π (float bits `0x40490FDB`).
const C_PI: f32 = f32::from_bits(0x4049_0FDB);
const C_NEG_PI: f32 = f32::from_bits(0xC049_0FDB);
/// `0xBEB4AC`: `0.8 / 255`, the layer-2 weight of a new ripple's amplitude.
const C_LAYER2_SCALE: f32 = f32::from_bits(0x3B4D_9A67);
/// `0xB9854C`: the amplitude's floor share.
const C_LAYER2_BIAS: f32 = f32::from_bits(0x3E4C_CCCD);

/// The intrusive list at `0xD6AF14` (also `[W+0xC90]`), in list order: [`add`](Self::add) appends at
/// the tail, and [`sum`](Self::sum) walks from the head, so the order is the executable's summation order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ripples {
    pub list: Vec<Ripple>,
}

impl Ripples {
    /// `FUN_00481CA0(point in EAX, list, time)`: `Σ (1 − age/life)·amplitude·sine[trunc(d·8192/2π + 0.5) &
    /// 0x1FFF]` over the elements with `|d| < π`, `d = √(dx² + dz²) − speed·age`, `age = time − t0`. The
    /// index has no `−0x800` (a sine, where the wave records take a cosine), and the weight is not clamped:
    /// an element older than its life and not yet expired adds with a negative weight.
    ///
    /// `d` is x87 arithmetic (`FUN_00401740`'s `fsqrt`, `fmul` by the age, `fsubp`), each step rounded at
    /// the thread's precision `pc`: in `f32` at 24 bits; at 53 bits in `f64`, with the `|d| < π` test on
    /// the unrounded `f64` (`fcomi`) and on the stored float (`comiss`).
    pub fn sum(&self, x: f32, z: f32, time: f32, pc: X87Pc) -> f32 {
        let mut s = 0.0f32;
        for e in &self.list {
            let dz = e.z - z;
            let dx = e.x - x;
            let r2 = dz * dz + dx * dx;
            let age = time - e.t0;
            let (d, below_pi) = match pc {
                X87Pc::Bits24 => {
                    let d = r2.sqrt() - e.speed * age;
                    (d, C_PI > d)
                }
                X87Pc::Bits53 => {
                    let wide = f64::from(r2).sqrt() - f64::from(e.speed) * f64::from(age);
                    (wide as f32, f64::from(C_PI) > wide)
                }
            };
            if below_pi && d > C_NEG_PI {
                let w = (C_ONE - age / e.life) * e.amplitude;
                // Divides by `[0xD69BA4]`, a `.data` 2π.
                let index = cvttss2si((C_8192 / TWO_PI) * d + C_HALF);
                s = std::ops::Add::add(w * sine(index as u32), s);
            }
        }
        s
    }

    /// `FUN_00481B30(pos in EDI, list in ESI; t0, amp_scale, speed, life)`: append a ripple at `pos` whose
    /// amplitude is `(layer2(pos)·0.8/255 + 0.2)·amp_scale`, `layer2` the bilinear of the watermap's
    /// Layer 2 ([`layer2_sample`]). The executable adds nothing when its watermap pointer `[0x1175A00]` is
    /// null; with no watermap this returns `false` and adds nothing.
    pub fn add(&mut self, map: Option<&Watermap>, pos: [f32; 3], t0: f32, amp_scale: f32, speed: f32, life: f32) -> bool {
        let Some(map) = map else { return false };
        let amplitude = (layer2_sample(map, pos[0], pos[2]) * C_LAYER2_SCALE + C_LAYER2_BIAS) * amp_scale;
        self.list.push(Ripple { x: pos[0], y: pos[1], z: pos[2], t0, amplitude, speed, life });
        true
    }

    /// `FUN_00481C40(list, time)`, each frame from `FUN_00466B80` (`0x466BE0`): drop every element with
    /// `time − t0 ≥ life` (`comiss`: an unordered comparison keeps the element).
    pub fn expire(&mut self, time: f32) {
        self.list.retain(|e| !matches!((time - e.t0).partial_cmp(&e.life), Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)));
    }

    /// `FUN_00481BF0`: empty the list (level teardown, `0x4BBCD6`).
    pub fn clear(&mut self) {
        self.list.clear();
    }
}

/// `FUN_00481880(point in EAX, map in ECX)`: the bilinear of the watermap's Layer 2 (u8, `[map+0x44]`)
/// under `(x, z)`, with [`static_height`]'s index and fraction rules; the corner differences are taken
/// in integers before the conversion. In `[0, 255]`.
pub fn layer2_sample(map: &Watermap, x: f32, z: f32) -> f32 {
    let (w, h) = grid(map);
    let layer2 = map.layer2().unwrap_or_else(|| {
        panic!("FUN_00481880 reads the watermap's Layer 2 ([+0x44]); this watermap was built without it")
    });
    let inv = C_ONE / map.cell_size();
    let fx = (x - map.origin_x) * inv;
    let fz = (z - map.origin_z) * inv;
    let px = fx - floor_407840(fx);
    let pz = fz - floor_407840(fz);
    let i = cvttss2si(fx);
    let j = cvttss2si(fz);
    let clamp = |v: i32, n: i32| if v < 0 { 0 } else if v > n - 1 { n - 1 } else { v };
    let (i0, j0, i1, j1) = (clamp(i, w), clamp(j, h), clamp(i.wrapping_add(1), w), clamp(j.wrapping_add(1), h));
    let at = |i: i32, j: i32| i32::from(layer2[(w * j + i) as usize]);
    let (a00, a01, a10, a11) = (at(i0, j0), at(i1, j0), at(i0, j1), at(i1, j1));
    let top = (a01 - a00) as f32 * px + a00 as f32;
    let bottom = (a11 - a10) as f32 * px + a10 as f32;
    (bottom - top) * pz + top
}

/// `FUN_004819C0(point in EAX, map in ECX)` (called at `0x487045` by the reflection pass `FUN_00486FA0`): the
/// bilinear of the watermap's coarse height grid (u16, `[map+0x4C]`) under `(x, z)`, in metres: each corner is
/// `value · [+0x54] + [+0x50]` ([`WatrTail::coarse_scale`], [`WatrTail::coarse_bias`]). The grid's cell is
/// `[+0x2C]` ([`WatrTail::coarse_cell`]) and its origin the map's own (`[+0x30]`, `[+0x38]`). The x index is
/// clamped to `[+0x24] − 1` and is the row stride; the z index is clamped to `[+0x20] − 1`: the header's word
/// `+32` ([`WatrTail::coarse_height`]) counts x and word `+28` ([`WatrTail::coarse_width`]) counts z, as
/// [`static_height`]'s grid does. `None`: the map has no coarse grid, or a clamped corner lies outside the
/// array (the executable reads past it; the grid counts of a loaded map keep every corner inside).
pub fn coarse_height_sample(map: &Watermap, x: f32, z: f32) -> Option<f32> {
    let tail = map.tail()?;
    let (nx, nz) = (tail.coarse_height as i32, tail.coarse_width as i32);
    let inv = C_ONE / tail.coarse_cell; // 0x4819D9
    let fx = (x - map.origin_x) * inv; // [+0x30]
    let fz = (z - map.origin_z) * inv; // [+0x38]
    let px = fx - floor_407840(fx);
    let pz = fz - floor_407840(fz);
    let (i, j) = (cvttss2si(fx), cvttss2si(fz));
    // 0x481A4F..0x481A9B: signed clamps to [0, n - 1]; the `+ 1` wraps as the `lea` does.
    let clamp = |v: i32, n: i32| if v < 0 { 0 } else if v > n - 1 { n - 1 } else { v };
    let (i0, j0, i1, j1) = (clamp(i, nx), clamp(j, nz), clamp(i.wrapping_add(1), nx), clamp(j.wrapping_add(1), nz));
    let corner = |i: i32, j: i32| -> Option<f32> {
        let k = usize::try_from(nx.wrapping_mul(j).wrapping_add(i)).ok()?;
        Some(f32::from(*tail.coarse.get(k)?) * tail.coarse_scale + tail.coarse_bias)
    };
    let (v00, v01, v10, v11) = (corner(i0, j0)?, corner(i1, j0)?, corner(i0, j1)?, corner(i1, j1)?);
    let a = (v01 - v00) * px + v00;
    let b = (v11 - v10) * px + v10;
    Some((b - a) * pz + a)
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
            let wave = neg_zero_minus(WaveTable::term(&self.waves.records[0], p[0], p[2], self.time));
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

    /// `FUN_00480440(point in ESI, out in EDI, flag)`. A zero flag adds `FUN_00481CA0(point, 0xD6AF14,
    /// time)` ([`Ripples::sum`]) to the wave-summed height before the final test (`0x480531..0x480550`),
    /// under the same `[0xD6AF80] != 0` as the waves. The swimmer (`FUN_004284A0`, HumanPhysics), the
    /// camera-under-water test (`0x467837`) and the camera's water timers (`0x714BDE`) pass 0.
    pub fn query_480440(&self, p: [f32; 3], flag: u8) -> (bool, Option<f32>) {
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
                let wave = neg_zero_minus(WaveTable::term(record, p[0], p[2], self.time));
                h -= wave;
            }
            if flag == 0 {
                h = std::ops::Add::add(self.ripples.sum(p[0], p[2], self.time, self.pc), h);
            }
        }
        if p[1] > h {
            return (false, Some(h));
        }
        (true, Some(h))
    }
}

#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// The image the vectors were run on: the `image_sha256` header of every file below.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check that its header names this function and this image.
    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("the vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        v
    }

    /// A signalling single: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_signalling_nan_bits(bits: u32) -> bool {
        (bits >> 23) & 0xFF == 0xFF && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// The signalling-NaN rule (main, 2026-12-21): the harness keeps a signalling NaN's bits through `fld`,
    /// whereas the processor quiets it at the load (the invalid exception is masked in the game), so the
    /// port's result for such a row carries the top mantissa bit. Applied to the NaN outputs of a row only
    /// when one of that row's float inputs is a signalling NaN, on both sides.
    fn quiet_if_signalling_row(row_has_signalling_input: bool, bits: u32) -> u32 {
        if row_has_signalling_input && (bits >> 23) & 0xFF == 0xFF && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// The invalid-operation NaN (main, 2026-12-22): x86 gives `0xFFC00000`, this arm64 machine gives
    /// `0x7FC00000` for the same Rust. The two compare equal only as that pair.
    fn same_invalid_op_nan(exe: u32, port: u32) -> bool {
        exe == 0xFFC0_0000 && port == 0x7FC0_0000
    }

    fn f32_at(b: &[u8], o: usize) -> f32 {
        f32::from_le_bytes(b[o..o + 4].try_into().expect("four bytes"))
    }

    /// `FUN_00480180`: the wave record term, returned as `-0.0 - term` (the callers' `C_NEG_ZERO - term`).
    /// Inputs: the point `this` (x at +0, z at +4), the record `in` (kx +0, kz +4, amplitude +0xC,
    /// omega +0x10), the time (stack). Output: xmm0.
    #[test]
    fn fn_00480180_wave_term() {
        let v = load(include_str!("../tests/fn_vectors/00480180.vec"), "0x00480180");
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let p = &c.inputs[0];
            let r = &c.inputs[1];
            let (x, z) = (f32_at(p, 0), f32_at(p, 4));
            let rec = WaveRecord { kx: f32_at(r, 0), kz: f32_at(r, 4), inv_k: 0.0, amplitude: f32_at(r, 0xC), omega: f32_at(r, 0x10) };
            let t = c.input_f32(2);
            let row_snan = [x, z, rec.kx, rec.kz, rec.amplitude, rec.omega, t].iter().any(|f| is_signalling_nan_bits(f.to_bits()));
            let port = neg_zero_minus(WaveTable::term(&rec, x, z, t)).to_bits();
            let exe = c.output_u32(0);
            if same_invalid_op_nan(exe, port) {
                continue;
            }
            assert_eq!(quiet_if_signalling_row(row_snan, port), quiet_if_signalling_row(row_snan, exe), "case {}", c.index);
        }
    }
}
