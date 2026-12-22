//! The MSVCR80 math entries the game's code calls, ported from the DLL the game ran with so that a port gives the
//! DLL's bits rather than the host libm's. The two differ: on macOS arm64, Rust's `f64::asin` (the host libm) gives
//! another double than the DLL's `__libm_sse2_asin` on 91 of the gate table's finite rows in [−1, 1], `asin(0.5)`
//! among them, where the DLL's is the correctly rounded π/6 and macOS's an ulp below (measured once against
//! `gate_data/msvcr80_math.tsv`; a fact of that one libm, so it is no test here). The gate's controls are the
//! tables an ulp off and x86's NaN rule.
//!
//! `_CIsqrt` (`0x6CD548B0`, thunk `0x9EE730`), the fourth MSVCR80 math entry the car code reaches, is x87 `fsqrt`
//! under the thread's precision with the rounding forced to nearest; its one port is
//! `mercs2_physics::hkp::x87::fsqrt` (53 bits, the main thread's word), not this module.
//!
//! `errno`: the error arms below set `EDOM` and nothing in the exe reads it after these calls. The exe reaches
//! `errno` only through `_errno` (import `0xB05338`, thunks `0x9EE39E` and `0x334009E`), and the image's one call
//! of either thunk is `0x85FF07`, in Lua's file-error helper `0x85FF00` (`"cannot %s %s: %s"` with `strerror`,
//! called only by `luaL_loadfile` `0x85FFB0` after its `fopen` / `ferror` fail). Searched: every operand naming
//! the import (or the SecuROM section's copy `0x23F1BC9`) or a thunk in the whole image's `objdump` listing; a
//! lookup by `GetProcAddress` is not searched. So the port does not hold `errno`.
//!
//! The DLL: the captures' MSVCR80 (mid-mission and flying-winch, loaded at its base `0x6CD00000`; PE TimeDateStamp
//! `0x6090C909`, SizeOfImage `0x9B000`, CheckSum `0x9A683`; the code and tables below are byte-identical in both
//! captures). Each entry's dispatch tests `[0x6CD95944]` (SSE2 present: 1 in the captures), the MXCSR's exception
//! masks (`0x1F80`) and the x87 control word's (`& 0x7F == 0x7F`: the main thread's `0x027F` and the worker's
//! `0x007F` both pass) and takes its SSE2 arm; that arm is what is ported. The x87 arms (taken only with an exception
//! unmasked) are not.
//!
//! The arithmetic is the SSE2 scalar and packed double instructions in the listing's order: IEEE round to nearest
//! even, no flush to zero, which `f64` gives on every target, except for the NaN an operation hands back, which
//! [`sd`] fixes to x86's rule. Gate: the `tests` module against the DLL's own bytes run in the notes emulator
//! (`docs/reverse_engineer/vehicle_bodies/gate/msvcr80_math.py`, table `gate_data/msvcr80_math.tsv`).

/// x86's NaN for a scalar double operation `r = op(a, b)` (`addsd`, `subsd`, `mulsd`, `divsd`, `sqrtsd`): the first
/// operand that is a NaN, quieted (`| 0x0008_0000_0000_0000`), else for an invalid operation of two numbers the
/// default NaN `0xFFF8_0000_0000_0000`.
fn sd(r: f64, a: f64, b: f64) -> f64 {
    if !r.is_nan() {
        return r;
    }
    for v in [a, b] {
        if v.is_nan() {
            return f64::from_bits(v.to_bits() | 0x0008_0000_0000_0000);
        }
    }
    f64::from_bits(DEFAULT_NAN)
}

const DEFAULT_NAN: u64 = 0xFFF8_0000_0000_0000;

fn add(a: f64, b: f64) -> f64 {
    sd(a + b, a, b)
}

fn sub(a: f64, b: f64) -> f64 {
    sd(a - b, a, b)
}

fn mul(a: f64, b: f64) -> f64 {
    sd(a * b, a, b)
}

fn div(a: f64, b: f64) -> f64 {
    sd(a / b, a, b)
}

/// `sqrtsd`: a NaN operand quieted, a negative one the default NaN.
fn sqrt(a: f64) -> f64 {
    if a.is_nan() {
        return sd(a, a, a);
    }
    if a < 0.0 {
        return f64::from_bits(DEFAULT_NAN);
    }
    a.sqrt()
}

fn f(bits: u64) -> f64 {
    f64::from_bits(bits)
}

/// The two asin routines' polynomial coefficients and masks (`__libm_sse2_asin`'s address; `_CIasin`'s twin, the
/// same value, in brackets).
mod k {
    /// `0x6CD69CD0` [`0x6CD7A900`]: lanes of the packed polynomials.
    pub const A: [u64; 2] = [0x3F96_E8BA_2E8B_A2E9, 0x3FB3_3333_3333_3333];
    /// `0x6CD69CE0` [`0x6CD7A910`].
    pub const B: [u64; 2] = [0x3F9F_1C71_C71C_71C7, 0x3FC5_5555_5555_5555];
    /// `0x6CD69CF0` [`0x6CD7A920`].
    pub const C: [u64; 2] = [0x3F91_C4EC_4EC4_EC4F, 0x3FA6_DB6D_B6DB_6DB7];
    /// `[0x6CD7A930]` (`_CIasin`'s near-1 arm only).
    pub const D: [u64; 2] = [0x3F87_A878_7878_7224, 0x3F8C_9999_9999_999A];
    /// `0x6CD69D10` [`0x6CD7A8E8`]: 1/6.
    pub const P1: u64 = 0x3FC5_5555_5555_5555;
    /// `0x6CD69D18` [`0x6CD7A8F0`]: 0.075.
    pub const P2: u64 = 0x3FB3_3333_3333_3333;
    /// `0x6CD69D20` [`0x6CD7A8F8`]: 15/336.
    pub const P3: u64 = 0x3FA6_DB6D_B6DB_6DB7;
    /// `0x6CD69D28` [`0x6CD7A948`]: sign, exponent and six fraction bits.
    pub const CUT: u64 = 0xFFFF_C000_0000_0000;
    /// The `pinsrw xmm5, 0x2000, 2` word: half a step of [`CUT`].
    pub const HALF_STEP: u64 = 0x0000_2000_0000_0000;
    /// `0x6CD6B430` [`0x6CD7A940`].
    pub const ABS: u64 = 0x7FFF_FFFF_FFFF_FFFF;
    /// `0x6CD6B460` [`0x6CD7A8E0`]: the near-1 arm's cut of |x|.
    pub const CUT_ABS: u64 = 0x7FFF_FFC0_0000_0000;
    /// `0x6CD6B440` [`0x6CD7A950`]: 1.0.
    pub const ONE: u64 = 0x3FF0_0000_0000_0000;
    /// `0x6CD6B448`: 0.5.
    pub const HALF: u64 = 0x3FE0_0000_0000_0000;
    /// `[0x6CD7A8D0]`: `_CIasin`'s 27-bit cut.
    pub const CUT27: u64 = 0xFFFF_FFFF_F800_0000;
    /// `0x6CD6B480` [`0x6CD7A8B0`]: π/2 as low and high parts.
    pub const HALF_PI: [u64; 2] = [0x3C91_A626_3314_5C07, 0x3FF9_21FB_5444_2D18];
}

/// The asin tables read from `__libm_sse2_asin`'s pair table base `0x6CD69D30` (`_CIasin`'s `0x6CD791B0`, the same
/// 0x1700 bytes, sha256 `d22dc936…4f92`): 240 pairs (low, high) of 16 bytes, then at `+0xF00` (`0x6CD6AC30` /
/// `0x6CD7A0B0`) 256 doubles. `offset` is the byte offset from the pair table's base the instruction addresses; one
/// outside the 0x1700 bytes is a read past the tables, which no input of the gate reaches.
struct Tables<'a> {
    pairs: &'a [u64; 480],
    singles: &'a [u64; 256],
}

impl Tables<'_> {
    fn read(&self, offset: i64) -> u64 {
        if !(0..0x1700).contains(&offset) || offset % 8 != 0 {
            panic!("MSVCR80 asin: table read at base + 0x{offset:X}, outside the 0x1700 bytes of tables at 0x6CD69D30");
        }
        let k = (offset / 8) as usize;
        if k < 480 {
            self.pairs[k]
        } else {
            self.singles[k - 480]
        }
    }
}

static TABLES: Tables<'static> = Tables { pairs: &ASIN_PAIRS, singles: &ASIN_SINGLES };

/// Byte offset of the single-double table from the pair table.
const SINGLES: i64 = 0xF00;

/// `__libm_sse2_asin` (`0x6CD55320`; the exe calls it through `0xA74BA6`): x in xmm0's low lane, the result there.
/// No error routine: |x| > 1 (∞ too) gives the default NaN 0·∞, a NaN the NaN quieted. The upper lanes the caller
/// leaves reach nothing (gated with them zero and filled).
pub fn libm_sse2_asin(x: f64) -> f64 {
    libm_sse2_asin_with(x, &TABLES)
}

fn libm_sse2_asin_with(x: f64, t: &Tables) -> f64 {
    let xb = x.to_bits();
    let top = (xb >> 44) as u32; // 0x6CD55353 psrlq 0x2C; movd edx
    let mut eax = (top & 0x7FFFF).wrapping_sub(0x3FB00);
    if eax < 0x3BB {
        return asin_table_arm(x, top, Flavour::Sse2, t);
    }
    eax = eax.wrapping_sub(0x3BB); // 0x6CD55443
    if eax < 0x43 {
        return asin_sqrt_arm(x, top, t);
    }
    eax = eax.wrapping_add(0x3BBB); // 0x6CD55569
    if eax < 0x3800 {
        return asin_small_arm(x);
    }
    eax = eax.wrapping_sub(0x3BFE); // 0x6CD555D2
    if eax < 2 {
        return asin_near_one_arm(x);
    }
    eax = eax.wrapping_add(0x3FEFE); // 0x6CD5569B
    if eax >= 0x3FF00 {
        if let Some(r) = asin_outside(x) {
            return r;
        }
    }
    asin_tail(x) // 0x6CD55735
}

/// `_CIasin` (`0x6CD53DD0`; the exe calls it through `0x9EE902`): st0 stored as a double (`fstp qword`, so `x` is the
/// caller's st0 rounded to 53 bits), the SSE2 core `0x6CD5C1DE`, its result loaded back (`fld qword`, exact).
/// Outside [−1, 1] it returns the default NaN and a NaN quieted, as `__libm_sse2_asin`, but through MSVCR80's libm
/// error routine `0x6CD609D6` (codes 0x3D and 0x3F1), which also sets `errno` to `EDOM` (0x21) by the default
/// `_matherr`: that store is not held (the exe never reads `errno` after it; module doc).
pub fn ci_asin(x: f64) -> f64 {
    ci_asin_with(x, &TABLES)
}

fn ci_asin_with(x: f64, t: &Tables) -> f64 {
    let xb = x.to_bits();
    let top = (xb >> 44) as u32; // 0x6CD5C1FE
    let mut eax = (top & 0x7FFFF).wrapping_sub(0x3FB00);
    if eax < 0x3BB {
        return asin_table_arm(x, top, Flavour::Ci, t);
    }
    eax = eax.wrapping_sub(0x3BB); // 0x6CD5C2FE
    if eax < 0x43 {
        return ci_asin_sqrt_arm(x, t);
    }
    eax = eax.wrapping_add(0x3BBB); // 0x6CD5C425
    if eax < 0x3800 {
        return asin_small_arm(x);
    }
    eax = eax.wrapping_sub(0x3BFE); // 0x6CD5C49B
    if eax < 2 {
        return ci_asin_near_one_arm(x);
    }
    eax = eax.wrapping_add(0x3FEFE); // 0x6CD5C5F8
    if eax >= 0x3FF00 {
        if let Some(r) = asin_outside(x) {
            return r;
        }
        // 0x6CD5C6E7: a NaN, x + 0 (the error routine's code 0x3F1 leaves it: x · 0 in its x87 copy).
        return add(x, 0.0);
    }
    asin_tail(x) // 0x6CD5C6FF
}

#[derive(Clone, Copy, PartialEq)]
enum Flavour {
    /// `__libm_sse2_asin`: the table pair's high part takes x's sign by `orpd` (`0x6CD55436`).
    Sse2,
    /// `_CIasin`: by `xorpd` of both lanes (`0x6CD5C2C7`).
    Ci,
}

/// The table arm (`0x6CD55385` / `0x6CD5C230`), |x| in [2⁻⁴, 0.865): c = x cut to its top 18 bits plus half a step,
/// asin(x) = asin(c) (the pair at index `(top & 0xFFFC) − 0xFB00`, high and low part) + a correction from (x² − c²)
/// / (x·t + √(1 − x²)·c) with t the single at that index, and a cubic tail.
fn asin_table_arm(x: f64, top: u32, flavour: Flavour, tables: &Tables) -> f64 {
    let xb = x.to_bits();
    let edx = i64::from((top & 0xFFFF & 0xFFFF_FFFC).wrapping_sub(0xFB00));
    let x2 = mul(x, x);
    let s = sqrt(sub(f(k::ONE), x2));
    let c_bits = (k::CUT & xb) | k::HALF_STEP;
    let c = f(c_bits);
    let t = f(tables.read(SINGLES + edx * 2));
    let (t_lo, t_hi) = (tables.read(edx * 4), tables.read(edx * 4 + 8));
    let x6 = x;
    let x7 = add(x, c);
    let x0 = sub(x, c);
    let x0 = mul(x0, x7);
    let x6 = mul(x6, t);
    let x3 = mul(s, c);
    let x1 = x6;
    let x6 = add(x6, x3);
    let x0 = div(x0, x6);
    let x7 = f(k::P3);
    let x5 = f(k::P1);
    let x1 = sub(x1, x3);
    let sign = c_bits & 0x8000_0000_0000_0000;
    let x3 = x1;
    let x1 = mul(x1, x1);
    let x6 = f(k::P2);
    let x3 = mul(x3, x1);
    let x7 = mul(x7, x1);
    let x5 = mul(x5, x3);
    let lo = t_lo ^ sign;
    let x3 = mul(x3, x1);
    let x6 = add(x6, x7);
    let x6 = mul(x6, x3);
    let x5 = add(x5, f(lo));
    let x6 = add(x6, x5);
    let hi = if flavour == Flavour::Sse2 { t_hi | sign } else { t_hi ^ sign };
    let x0 = add(x0, x6);
    add(x0, f(hi))
}

/// The small arm (`0x6CD55575` / `0x6CD5C431`), 2⁻⁶⁰ ≤ |x| < 2⁻⁴: x + x³·(packed polynomial in x², summed lanes).
fn asin_small_arm(x: f64) -> f64 {
    let x2 = mul(x, x);
    let x6 = [mul(x, x2), mul(x, x2)];
    let x1 = [mul(f(k::A[0]), x2), mul(f(k::A[1]), x2)];
    let x4 = mul(x2, x2);
    let x3 = x6[0];
    let x6_lo = mul(x6[0], x6[0]);
    let x1 = [add(x1[0], f(k::B[0])), add(x1[1], f(k::B[1]))];
    let x4 = [mul(f(k::C[0]), x4), mul(f(k::C[1]), x4)];
    let x6_lo = mul(x6_lo, x3);
    let x1 = [add(x1[0], x4[0]), add(x1[1], x4[1])];
    let x1 = [mul(x1[0], x6_lo), mul(x1[1], x6[1])];
    let r = add(x1[0], x1[1]);
    add(x, r)
}

/// The square-root arm of `__libm_sse2_asin` (`0x6CD55451`), |x| in [0.865, 0.996): through s = √(1 − x²) cut to
/// its top 18 bits plus half a step, π/2 − the table pair at index `(s << 2)[48..64] − 0xFEC0`, a correction and a
/// compensated sum.
fn asin_sqrt_arm(x: f64, top: u32, tables: &Tables) -> f64 {
    let xb = x.to_bits();
    let x2 = mul(x, x);
    let s = sqrt(sub(f(k::ONE), x2));
    let ax = f(xb & k::ABS);
    let t = f(xb & k::CUT_ABS);
    let x1 = sub(ax, t);
    let x7 = mul(t, t);
    let x0 = add(ax, t);
    let x4 = sub(f(k::ONE), x7);
    let x0 = mul(x0, x1);
    let c = f((k::CUT & s.to_bits()) | k::HALF_STEP);
    let w = ((s.to_bits() << 2) >> 48) as u32;
    let edx = i64::from(w.wrapping_sub(0xFEC0) as i32) * 2;
    let x7 = mul(s, f(tables.read(SINGLES + edx * 4)));
    let x6 = mul(t, c);
    let x1 = mul(x1, c);
    let x2 = mul(c, c);
    let x6 = sub(x6, x7);
    let x6 = add(x6, x1);
    let x4 = sub(x4, x2);
    let x7 = add(x7, x7);
    let x4 = sub(x4, x0);
    let x7 = add(x7, x6);
    let x4 = div(x4, x7);
    let x3 = [sub(f(k::HALF_PI[0]), f(tables.read(edx * 8))), sub(f(k::HALF_PI[1]), f(tables.read(edx * 8 + 8)))];
    let x1 = x6;
    let x6 = mul(x6, x6);
    let sign = u64::from((top & 0x80000) >> 4) << 48;
    let x0 = mul(f(k::P3), x6);
    let x1 = mul(x1, x6);
    let x5 = mul(f(k::P1), x1);
    let x1 = mul(x1, x6);
    let x0 = add(x0, f(k::P2));
    let x0 = mul(x0, x1);
    let x5 = add(x5, x3[0]);
    let x0 = add(x0, x5);
    let x5 = x4;
    let x4 = sub(x4, x3[1]);
    let x3 = add(x3[1], x4);
    let x5 = sub(x5, x3);
    let x0 = sub(x0, x5);
    let x0 = sub(x0, x4);
    f(x0.to_bits() | sign)
}

/// `_CIasin`'s square-root arm (`0x6CD5C30C`): `__libm_sse2_asin`'s with an uncompensated last sum (x0 − x4 + the
/// high part, `0x6CD5C40B`).
fn ci_asin_sqrt_arm(x: f64, tables: &Tables) -> f64 {
    let xb = x.to_bits();
    let x2 = mul(x, x);
    let s = sqrt(sub(f(k::ONE), x2));
    let ax = f(xb & k::ABS);
    let t = f(xb & k::CUT_ABS);
    let x1 = sub(ax, t);
    let x7 = mul(t, t);
    let x0 = add(ax, t);
    let x4 = sub(f(k::ONE), x7);
    let x0 = mul(x0, x1);
    let c = f((k::CUT & s.to_bits()) | k::HALF_STEP);
    let w = ((s.to_bits() << 2) >> 48) as u32;
    let edx = i64::from(w.wrapping_sub(0xFEC0) as i32) * 2;
    let x7 = mul(s, f(tables.read(SINGLES + edx * 4)));
    let x6 = mul(t, c);
    let x1 = mul(x1, c);
    let x2 = mul(c, c);
    let x6 = sub(x6, x7);
    let x6 = add(x6, x1);
    let x4 = sub(x4, x2);
    let x7 = add(x7, x7);
    let x4 = sub(x4, x0);
    let x7 = add(x7, x6);
    let x4 = div(x4, x7);
    let x3 = [sub(f(k::HALF_PI[0]), f(tables.read(edx * 8))), sub(f(k::HALF_PI[1]), f(tables.read(edx * 8 + 8)))];
    let x1 = x6;
    let x6 = mul(x6, x6);
    // pmovmskb of xmm7 (x in its low lane), bit 7 = x's sign; `and 0x80; shl 8`.
    let sign = (xb >> 63) << 63;
    let x0 = mul(f(k::P3), x6);
    let x1 = mul(x1, x6);
    let x5 = mul(f(k::P1), x1);
    let x1 = mul(x1, x6);
    let x0 = add(x0, f(k::P2));
    let x0 = mul(x0, x1);
    let x5 = add(x5, x3[0]);
    let x0 = add(x0, x5);
    let x0 = sub(x0, x4);
    let x0 = add(x0, x3[1]);
    f(x0.to_bits() | sign)
}

/// `__libm_sse2_asin`'s near-1 arm (`0x6CD555E0`), |x| in [0.996, 1): h = (1 − |x|)/2, −(polynomial in h · h⁴ · 2√h
/// + 2√h − π/2), x's sign by an `xorpd` of the flipped sign word.
fn asin_near_one_arm(x: f64) -> f64 {
    let xb = x.to_bits();
    let ax = f(xb & k::ABS); // psllq / psrlq 1
    let x3 = sub(f(k::ONE), ax);
    let h = mul(f(k::HALF), x3);
    let r = sqrt(h);
    let x1 = [mul(f(k::A[0]), h), mul(f(k::A[1]), h)];
    let eax = (xb >> 48) as u32;
    let h2 = mul(h, h);
    let x2 = [add(f(k::B[0]), x1[0]), add(f(k::B[1]), x1[1])];
    let x3 = [mul(f(k::C[0]), h2), mul(f(k::C[1]), h2)];
    let x7_lo = mul(h2, h);
    let x2 = [add(x2[0], x3[0]), add(x2[1], x3[1])];
    let x2_lo = mul(x2[0], x7_lo);
    let x2 = [mul(x2_lo, h), mul(x2[1], h)];
    let r2 = add(r, r);
    let pi_hi = f(k::HALF_PI[1]);
    let x4 = sub(r2, pi_hi);
    let x5 = add(pi_hi, x4);
    let x5 = sub(x5, r2);
    let x2 = [mul(x2[0], r2), mul(x2[1], r2)];
    let x5 = add(x5, f(k::HALF_PI[0]));
    let x0 = x2[1];
    let x2_lo = sub(x2[0], x5);
    let x0 = add(x0, x2_lo);
    let flip = u64::from((eax & 0x8000) ^ 0x8000) << 48;
    let x0 = add(x0, x4);
    f(x0.to_bits() ^ flip)
}

/// `_CIasin`'s near-1 arm (`0x6CD5C4A9`), |x| in [0.996, 1): through s = √(1 − x²) with x and s cut to 26 bits
/// for an exact square, π/2 − s − s³·(polynomial in s²) − s¹⁵·(d0·s² + d1) less the cut's correction.
fn ci_asin_near_one_arm(x: f64) -> f64 {
    let xb = x.to_bits();
    let x2 = mul(x, x);
    let s = sqrt(sub(f(k::ONE), x2));
    let eax = (xb >> 48) as u32;
    let xt = f(xb & k::CUT27);
    let st = f(s.to_bits() & k::CUT27);
    let x1 = xt;
    let x0 = sub(x, xt);
    let x7 = mul(xt, xt);
    let x1 = add(x1, x1);
    let x1 = mul(x1, x0);
    let x4 = sub(f(k::ONE), x7);
    let x6 = st;
    let x3 = mul(st, st);
    let x0 = mul(x0, x0);
    let x4 = sub(x4, x1);
    let x6 = sub(x6, s);
    let x5 = add(s, s);
    let x4 = sub(x4, x3);
    let x4 = sub(x4, x0);
    let x5 = add(x5, x6);
    let x3 = add(s, s);
    let x5 = mul(x5, x6);
    let x4 = add(x4, x5);
    let x4 = div(x4, x3);
    let s2 = mul(s, s);
    let x2 = [mul(f(k::A[0]), s2), mul(f(k::A[1]), s2)];
    let s3 = mul(s, s2);
    let sign = u64::from(eax & 0x8000) << 48;
    let x1 = mul(f(k::D[0]), s2);
    let s4 = mul(s2, s2);
    let x5 = [add(f(k::B[0]), x2[0]), add(f(k::B[1]), x2[1])];
    let x6 = mul(s3, s3);
    let x7 = [mul(s4, f(k::C[0])), mul(s4, f(k::C[1]))];
    let x2_lo = mul(s3, x6);
    let x7 = [add(x7[0], x5[0]), add(x7[1], x5[1])];
    let x6 = mul(x6, x2_lo);
    let x7 = [mul(x7[0], x2_lo), mul(x7[1], s3)];
    let x1 = add(x1, f(k::D[1]));
    let x2 = x7[1];
    let x1 = mul(x1, x6);
    let pi_hi = f(k::HALF_PI[1]);
    let x7 = add(x7[0], x2);
    let x2 = s;
    let x3 = sub(s, pi_hi);
    let x0 = add(f(k::HALF_PI[0]), x1);
    let x6 = add(pi_hi, x3);
    let x7 = add(x7, x4);
    let x2 = sub(x2, x6);
    let x0 = sub(x0, x7);
    let x0 = sub(x0, x2);
    let x0 = sub(x0, x3);
    f(x0.to_bits() | sign)
}

/// Both asins past the arms (`0x6CD556AB` / `0x6CD5C608`): |x| = 1 gives ±π/2 (the two parts added, x's sign by
/// `andnpd` / `orpd`); a finite |x| > 1 or ∞ the default NaN (0 · ∞); a NaN `None` (the caller's NaN arm).
fn asin_outside(x: f64) -> Option<f64> {
    let xb = x.to_bits();
    let lo = xb as u32;
    let hi = (xb >> 32) as u32 & 0x7FFF_FFFF;
    if (0x3FF0_0000u32.wrapping_sub(hi) | lo) == 0 {
        let r = add(f(k::HALF_PI[1]), f(k::HALF_PI[0]));
        return Some(f(r.to_bits() | (xb & 0x8000_0000_0000_0000)));
    }
    // sub edx, 1; sbb ecx, 0x7FF00000; jge: (|x| − one bit) against the infinity's bits, signed.
    let borrow = u32::from(lo == 0);
    let ecx = hi.wrapping_sub(0x7FF0_0000).wrapping_sub(borrow);
    if (ecx as i32) >= 0 {
        return None;
    }
    Some(mul(0.0, f64::INFINITY))
}

/// Both asins' last arm (`0x6CD55735` / `0x6CD5C6FF`): a zero, a denormal, |x| < 2⁻⁶⁰ or (for `__libm_sse2_asin`) a
/// NaN: x itself unless its exponent field is 0 or all ones, then x | (0 + x) (a NaN quieted, −0 kept).
fn asin_tail(x: f64) -> f64 {
    let xb = x.to_bits();
    let edx = (((xb >> 48) as u32) & 0x7FF0).wrapping_sub(0x10);
    if edx < 0x7FE0 {
        return x;
    }
    f(xb | add(0.0, x).to_bits())
}

/// `__libm_sse2_atan2` (`0x6CD55D38`; the exe calls it through `0xA74B6C`, which jumps through `[0xB052B4]`): y in xmm0's
/// low lane, x in xmm1's, the result in xmm0's. Inputs whose exponents are both in `0x387..=0x477` run the table
/// reduction ([`atan2_core`]); others are scaled into that range by their exponent difference (`0x6CD56033`), or answered
/// at once: ±0, ±∞, NaN (a NaN operand comes back as it is, unquieted), an exponent difference past `0x800`.
/// The reduction's first step is `rcpss`; this function takes the exact single-precision reciprocal, as the harness's
/// emulator does, where a processor gives its own 12-bit approximation: the coarse ratio `c` it feeds is rounded
/// to four mantissa bits, so a processor's approximation moves `c` to a neighbouring table row only where `y/x` sits at
/// a rounding boundary of that grid.
pub fn libm_sse2_atan2(y: f64, x: f64) -> f64 {
    let (yb, xb) = (y.to_bits(), x.to_bits());
    if atan2_exp16(yb).wrapping_sub(0x3870) > 0xF00 || atan2_exp16(xb).wrapping_sub(0x3870) > 0xF00 {
        return atan2_scaled(y, x);
    }
    atan2_core(y, x, yb, xb)
}

/// The exponent field of a double times 16 (`pextrw eax, xmm0, 3` then `and eax, 0x7FF0`).
fn atan2_exp16(bits: u64) -> u32 {
    ((bits >> 48) as u32) & 0x7FF0
}

/// The words of the atan2 table (`0x6CD6CB60`, `0xBC0` bytes, read from the captures' MSVCR80): `[0, 328)` 164 pairs
/// (head, tail) of atan at the grid of `c` (`0x6CD6CB60`), then the constants named below.
mod at {
    pub const HALF_PI: usize = 328; // 0x6CD6D5A0, head and tail
    pub const PI: usize = 330; // 0x6CD6D5B0
    pub const QUARTER_PI: usize = 332; // 0x6CD6D5C0
    pub const SIGN_MASK: usize = 334; // 0x6CD6D5D0
    pub const ADD: usize = 336; // 0x6CD6D5E0: per sign pair (y, x), two words each
    pub const SIGN: usize = 344; // 0x6CD6D620
    pub const TINY: usize = 352; // 0x6CD6D660
    pub const KEEP: usize = 360; // 0x6CD6D6A0
    pub const C0: usize = 368; // 0x6CD6D6E0
    pub const C1: usize = 369; // 0x6CD6D6E8
    pub const C2: usize = 370; // 0x6CD6D6F0
    pub const C3: usize = 371; // 0x6CD6D6F8
    pub const EXP_CLEAR: usize = 372; // 0x6CD6D700
    pub const TWO54: usize = 373; // 0x6CD6D708
    pub const ONE: usize = 374; // 0x6CD6D710
}

fn atan2_k(i: usize) -> u64 {
    ATAN2_TABLE[i]
}

/// `0x6CD55FC9`: the exponent of y above x's gives ±π/2, x negative ±π, else y / x (the ratio is below the table).
fn atan2_by_exponent(y: f64, x: f64) -> f64 {
    let (yb, xb) = (y.to_bits(), x.to_bits());
    if (atan2_exp16(yb) as i32) > (atan2_exp16(xb) as i32) {
        return f((yb & atan2_k(at::SIGN_MASK)) ^ atan2_k(at::HALF_PI));
    }
    if (xb >> 48) as i32 > 0x7FFF {
        return f((yb & atan2_k(at::SIGN_MASK)) ^ atan2_k(at::PI));
    }
    div(y, x)
}

/// `0x6CD55D7B`: y and x (the original pair, for the by-exponent answer) and their bits as the reduction takes them.
fn atan2_core(oy: f64, ox: f64, yb: u64, xb: u64) -> f64 {
    // c: 1/x by `rcpss` of x's bits with 0x800 added to the top word (`paddw`), shifted by 29 into a double's
    // layout (`psllq`, `paddw` 0x3800), times y, rounded (`paddd` 0x8000 into the high dword) and cut to the top 16 bits.
    let w5 = (xb & 0x0000_FFFF_FFFF_FFFF) | (u64::from(((xb >> 48) as u16).wrapping_add(0x800)) << 48);
    let rcp = (1.0f32 / f32::from_bits((w5 >> 29) as u32)).to_bits();
    let r3 = u64::from(rcp) << 29;
    let r3 = (r3 & 0x0000_FFFF_FFFF_FFFF) | (u64::from(((r3 >> 48) as u16).wrapping_add(0x3800)) << 48);
    let p = mul(f(r3), f(yb)).to_bits();
    let p = (p & 0xFFFF_FFFF) | (u64::from(((p >> 32) as u32).wrapping_add(0x8000)) << 32);
    let raw = f(p & 0x7FFF_0000_0000_0000);
    let coarse = atan2_exp16(p);
    let c = if raw < 32.0 { raw } else { 32.0 };
    let in_range = raw <= 32.0;
    let sign_index = ((yb >> 63) | ((xb >> 63) << 1)) as usize;
    let (ay, ax) = (yb & !(1 << 63), xb & !(1 << 63));
    // The split of |x| at its low 16 bits keeps c·|x| exact enough to subtract from |y|.
    let x_hi = f(ax & !0xFFFF);
    let x_lo = sub(f(ax), x_hi);
    let (m_hi, m_y, m_lo) = (mul(x_hi, c), mul(f(ay), c), mul(x_lo, c));
    let y_in = if in_range { f(ay) } else { f(0) };
    let x_in = if in_range { f(ax) } else { f(0) };
    let num = sub(sub(y_in, m_hi), m_lo);
    let den = add(m_y, x_in);
    let rel = coarse.wrapping_sub(0x3F9E);
    if rel <= 0x461 {
        let r = div(num, den);
        let row = (((c.to_bits() >> 48) as u32).wrapping_sub(0x3F9E) + u32::from(!in_range)) as usize * 2;
        let s = sign_index * 2;
        let sign = [atan2_k(at::SIGN + s), atan2_k(at::SIGN + s + 1)];
        let head = add(f(atan2_k(row) ^ sign[0]), f(atan2_k(at::ADD + s)));
        let tail = add(f(atan2_k(row + 1) ^ sign[1]), f(atan2_k(at::ADD + s + 1)));
        let sr = f(sign[0] ^ r.to_bits());
        let r2 = mul(r, r);
        let a = mul(f(atan2_k(at::C0)), r2);
        let b = add(f(atan2_k(at::C2)), r2);
        let top = add(sr, head);
        let rest = add(add(sub(head, top), sr), tail);
        let a = add(a, f(atan2_k(at::C1)));
        let b = mul(b, r2);
        let sr3 = mul(sr, r2);
        let a = mul(a, sr3);
        let b = add(b, f(atan2_k(at::C3)));
        let a = mul(a, b);
        return add(top, add(a, rest));
    }
    // 0x6CD55F16: c below the grid.
    if rel.wrapping_add(0x3AE) > 0x3AE {
        return atan2_by_exponent(oy, ox);
    }
    let inv = div(f(atan2_k(at::ONE)), x_in);
    let s = sign_index * 2;
    let sign = [atan2_k(at::SIGN + s), atan2_k(at::SIGN + s + 1)];
    let keep = [atan2_k(at::KEEP + s), atan2_k(at::KEEP + s + 1)];
    let n = mul(f(num.to_bits() ^ sign[0]), inv);
    let t = mul(f(ay ^ sign[0]), inv);
    let cs = [f((c.to_bits() ^ sign[0]) & keep[0]), f((c.to_bits() ^ sign[1]) & keep[1])];
    let t2 = mul(t, t);
    let a = mul(f(atan2_k(at::C0)), t2);
    let b = add(f(atan2_k(at::C2)), t2);
    let t3 = mul(t, t2);
    let a = add(a, f(atan2_k(at::C1)));
    let b = mul(b, t2);
    let v0 = add(add(f(atan2_k(at::TINY + s)), n), cs[0]);
    let v1 = add(f(atan2_k(at::TINY + s + 1)), cs[1]);
    let a = mul(a, t3);
    let b = add(b, f(atan2_k(at::C3)));
    let b = mul(b, a);
    add(add(b, v0), v1)
}

/// `0x6CD56033`: an exponent outside `0x387..=0x477` in y or x.
fn atan2_scaled(y: f64, x: f64) -> f64 {
    let (yb, xb) = (y.to_bits(), x.to_bits());
    let (mut ecx, mut eax) = (atan2_exp16(yb), atan2_exp16(xb));
    let sign_of_y = yb & (1 << 63);
    if ecx == 0x7FF0 {
        // 0x6CD560F9: y is ∞ or NaN.
        if yb & 0x000F_FFFF_FFFF_FFFF != 0 {
            return y;
        }
        if eax < 0x7FF0 {
            return f(sign_of_y | atan2_pair_sum(at::HALF_PI).to_bits());
        }
        // 0x6CD56141: x is ∞ or NaN.
        if xb & 0x000F_FFFF_FFFF_FFFF != 0 {
            return x;
        }
        if xb >> 63 == 0 {
            return f(sign_of_y | atan2_pair_sum(at::QUARTER_PI).to_bits());
        }
        // 0x6CD5618C: 3π/4 as the two parts of π/4 and π/2 added, then their sum.
        let head = add(f(atan2_k(at::QUARTER_PI)), f(atan2_k(at::HALF_PI)));
        let tail = add(f(atan2_k(at::QUARTER_PI + 1)), f(atan2_k(at::HALF_PI + 1)));
        return f(sign_of_y | add(head, tail).to_bits());
    }
    if eax == 0x7FF0 {
        // 0x6CD561B1: x is ∞ or NaN, y finite.
        if xb & 0x000F_FFFF_FFFF_FFFF != 0 {
            return x;
        }
        if xb >> 63 == 0 {
            return f(sign_of_y);
        }
        return f(sign_of_y | atan2_pair_sum(at::PI).to_bits());
    }
    let mut edx: u32 = 0x400;
    let (mut yv, mut xv) = (y, x);
    if ecx == 0 {
        // 0x6CD560BA: y is zero or denormal, scaled by 2^54.
        edx = edx.wrapping_sub(0x370);
        yv = mul(y, f(atan2_k(at::TWO54)));
        ecx = atan2_exp16(yv.to_bits());
        if ecx == 0 {
            // 0x6CD56202: y is ±0.
            if xb >> 63 == 0 {
                return yv;
            }
            return f(yv.to_bits() | atan2_pair_sum(at::PI).to_bits());
        }
    }
    if eax == 0 {
        // 0x6CD560DA: x is zero or denormal.
        edx = edx.wrapping_add(0x370);
        xv = mul(x, f(atan2_k(at::TWO54)));
        eax = atan2_exp16(xv.to_bits());
        if eax == 0 {
            // 0x6CD5622B: x is ±0.
            return f((yv.to_bits() & (1 << 63)) | atan2_pair_sum(at::HALF_PI).to_bits());
        }
    }
    edx = edx.wrapping_add(ecx).wrapping_sub(eax);
    if edx > 0x800 {
        return atan2_by_exponent(y, x);
    }
    edx = edx.wrapping_add(0x3BF0);
    let keep = atan2_k(at::EXP_CLEAR);
    let ys = (yv.to_bits() & keep) | (u64::from(edx & 0xFFFF) << 48);
    let xs = (xv.to_bits() & keep) | (atan2_k(at::ONE) & 0xFFFF_0000_0000_0000);
    atan2_core(y, x, ys, xs)
}

/// A table pair's head plus its tail (`pshufd` `0xEE`, `addsd`).
fn atan2_pair_sum(i: usize) -> f64 {
    add(f(atan2_k(i)), f(atan2_k(i + 1)))
}

/// MSVCR80 `floor` (`0x6CD5B3A0`; the exe calls it through `0xA73A62`, from `0x407840`): the double on the stack,
/// the result in st0 (`fld qword`, exact). Positive |x| < 1 gives +0 (`fldz`), negative −1 (−0 for −0); an exponent
/// up to 52 clears the fraction bits (`psrlq` / `psllq` by 0x433 − exponent), a negative one less 1 when that
/// changed it; larger values and ∞ are x. A NaN goes through the libm error routine (code 0x3ED, `errno` = `EDOM`
/// by the default `_matherr`, not held: module doc) and comes back quieted.
pub fn floor(x: f64) -> f64 {
    let xb = x.to_bits();
    let eax = (xb >> 52) as u32; // sign and exponent
    let count = u64::from(0x433u32.wrapping_sub(eax & 0x7FF));
    let trunc = if count >= 64 { 0 } else { (xb >> count) << count };
    if eax & 0x800 == 0 {
        if (eax as i32) < 0x3FF {
            return 0.0;
        }
        if (eax as i32) > 0x432 {
            return floor_large(x);
        }
        return f(trunc);
    }
    if (eax as i32) < 0xBFF {
        // 0x6CD5B49D: cmpltpd against −0, orpd −0, andpd −1.0.
        let below = if x < -0.0 { u64::MAX } else { 0 };
        return f((below | 0x8000_0000_0000_0000) & 0xBFF0_0000_0000_0000);
    }
    if (eax as i32) > 0xC32 {
        return floor_large(x);
    }
    let one = if x < f(trunc) { k::ONE } else { 0 };
    sub(f(trunc), f(one))
}

/// `floor`'s `0x6CD5B433`: x (`ucomisd` ordered), a NaN quieted (the error routine copies it through the x87
/// stack, `0x6CD60B69`).
fn floor_large(x: f64) -> f64 {
    if x.is_nan() {
        return f(x.to_bits() | 0x0008_0000_0000_0000);
    }
    x
}

/// The pair table (`0x6CD69D30`, 0xF00 bytes): (low, high) per index.
static ASIN_PAIRS: [u64; 480] = [
    0x3CE4FACCE3DDA158, 0x3FB022BC0AE53100, 0x3CC53BFC86F52717, 0x3FB062DD26AFC300,
    0x3CEEFC676B1E2C99, 0x3FB0A2FF4A182100, 0x3CE1EE31546582C4, 0x3FB0E32279319D00,
    0x3CE717FC8C7A10FA, 0x3FB12346B8101D00, 0x3CEC61C29F168D56, 0x3FB1636C0AC82400,
    0x3CE0B278D493A30D, 0x3FB1A392756ED200, 0x3CE019EB3576D563, 0x3FB1E3B9FC19E500,
    0x3CE01A4E19FD9730, 0x3FB223E2A2DFBE00, 0x3CD8240822C1C109, 0x3FB2640C6DD76200,
    0x3CE1C61651AF678C, 0x3FB2A43761187C00, 0x3CDC1BBC8FBAE9E8, 0x3FB2E46380BB6100,
    0x3CE9A05F480B300D, 0x3FB32490D0D91000, 0x3CC80F3F201D555D, 0x3FB364BF558B3800,
    0x3CD53FA3F37D7D7C, 0x3FB3A4EF12EC3500, 0x3CE1F2DC089B2B7E, 0x3FB3E5200D171800,
    0x3CCBAD42AF3E3029, 0x3FB425524827A700, 0x3CB3264981C019AB, 0x3FB46585C83A5E00,
    0x3CE8CA128ECA213E, 0x3FB4A5BA916C7300, 0x3CCF717E6263C365, 0x3FB4E5F0A7DBDB00,
    0x3CC280CADCAA9372, 0x3FB526280FA74600, 0x3CD2E1046E9AF65A, 0x3FB56660CCEE2700,
    0x3CC0E26A3704D634, 0x3FB5A69AE3D0B500, 0x3CC35509FFB3692B, 0x3FB5E6D6586FEC00,
    0x3CD73B4B2EEF9F46, 0x3FB627132EED9100, 0x3CE81489C5FC6859, 0x3FB667516B6C3400,
    0x3CE7C2559E2B3BF6, 0x3FB6A791120F3300, 0x3CE5386D099CD0DC, 0x3FB6E7D226FABB00,
    0x3CCCF9AB98F38EEB, 0x3FB72814AE53CC00, 0x3C74DF3DD959141A, 0x3FB76858AC403A00,
    0x3CED6034406EE42C, 0x3FB7A89E24E6B000, 0x3CE705F1EF1CD1DB, 0x3FB7E8E51C6EB600,
    0x3CDFAEDCF03994FE, 0x3FB8292D9700AD00, 0x3CC4BFBB9DAA5C07, 0x3FB8697798C5D600,
    0x3CEF3D11E5E9A1E0, 0x3FB8A9C325E85200, 0x3CA5FF40D81F66FD, 0x3FB8EA1042932A00,
    0x3CEABC77D9C9AD61, 0x3FB92A5EF2F24700, 0x3CE6F73C93286DAF, 0x3FB96AAF3B328100,
    0x3CDE45A050F306A0, 0x3FB9AB011F819800, 0x3CEADCA8832FD63C, 0x3FB9EB54A40E3A00,
    0x3CA9A717BE8F7446, 0x3FBA2BA9CD080800, 0x3CD8507A6269824E, 0x3FBA6C009E9F9200,
    0x3CE658252020FCB0, 0x3FBAAC591D066100, 0x3C9C7D5FBAEC405D, 0x3FBAECB34C6EF600,
    0x3CBC09479A9CBCFB, 0x3FBB2D0F310CCA00, 0x3CEF28A17FE9DC61, 0x3FBB6D6CCF145500,
    0x3CE0913FED095469, 0x3FBBADCC2ABB1100, 0x3CB6FAD72ACFE356, 0x3FBBEE2D48377700,
    0x3CB4465B588D16AD, 0x3FBC2E902BC10600, 0x3CE06E6B15208E58, 0x3FBC6EF4D9904500,
    0x3CE52B8D28A954DB, 0x3FBCAF5B55DEC600, 0x3CE49C06D41B89D6, 0x3FBCEFC3A4E72700,
    0x3CA995B83421756A, 0x3FBD302DCAE51600, 0x3CE1EFA2F7A817D6, 0x3FBD7099CC155100,
    0x3CE28ABF86E5BA05, 0x3FBDB107ACB5AE00, 0x3CEBDC7B98B60287, 0x3FBDF17771051800,
    0x3CC9F098E4A8575F, 0x3FBE31E91D439600, 0x3C01D3FAC6029027, 0x3FBE725CB5B24900,
    0x3C6304CC44AEEDD1, 0x3FBEB2D23E937300, 0x3CEDC1D2D6ABE9C7, 0x3FBEF349BC2A7700,
    0x3CC424276E93A5B2, 0x3FBF33C332BBE000, 0x3CD937FC12A2A77A, 0x3FBF743EA68D5B00,
    0x3CD7D469412D5605, 0x3FBFB4BC1BE5C300, 0x3CE1625444B26007, 0x3FBFF53B970D1E00,
    0x3CE8892E889F1153, 0x3FC02AFF52065400, 0x3CD399E6C452B129, 0x3FC06B84F8E03200,
    0x3CE48BD9D825AC2C, 0x3FC0AC0ED1FE7200, 0x3CDD0A3F14435314, 0x3FC0EC9CEE9E4800,
    0x3CF6E566CC67785A, 0x3FC12D2F6006F000, 0x3CEA23F388F8F708, 0x3FC16DC63789DE00,
    0x3CDF0DAC810677C7, 0x3FC1AE618682E600, 0x3CE1FEC043E0225F, 0x3FC1EF015E586C00,
    0x3CF9A905409CAF8E, 0x3FC22FA5D07B9000, 0x3CF55EF21838A824, 0x3FC2704EEE685D00,
    0x3CFF8F2A58BC1C62, 0x3FC2B0FCC9A5F300, 0x3CBECF5F977D1CA9, 0x3FC2F1AF73C6BA00,
    0x3CF474CA7008BAF7, 0x3FC33266FE688900, 0x3CEE5601B524A2B7, 0x3FC373237B34DE00,
    0x3CD70A67F9C88F55, 0x3FC3B3E4FBE10500, 0x3CEAB3B1771FB799, 0x3FC3F4AB922E4A00,
    0x3CE8F60C5A19A049, 0x3FC435774FEA2A00, 0x3CF590402EFD87ED, 0x3FC4764846EE8000,
    0x3CE7F386E5DB094E, 0x3FC4B71E8921B800, 0x3CF3F6B5BF6A05E3, 0x3FC4F7FA2876FC00,
    0x3CEB2216EE7A98AF, 0x3FC538DB36EE6900, 0x3CFABDBD213F8900, 0x3FC579C1C6953C00,
    0x3CF0E31E6FE1AC47, 0x3FC5BAADE9860800, 0x3CF5F7C8466578C3, 0x3FC5FB9FB1E8E300,
    0x3CE2DA54FFF947D4, 0x3FC63C9731F39D00, 0x3CF91980DA09E656, 0x3FC67D947BE9EE00,
    0x3CC2AC8330E59AA5, 0x3FC6BE97A21DAF00, 0x3CFF834061FDCAD9, 0x3FC6FFA0B6EF0500,
    0x3CC19692A5301CA6, 0x3FC740AFCCCCA000, 0x3CFA1D31E70D14A1, 0x3FC781C4F633E200,
    0x3CE2551A612EA884, 0x3FC7C2E045B12100, 0x3CD2F488A895499D, 0x3FC80401CDDFD100,
    0x3CD1E3B709C7D6F9, 0x3FC84529A16AC000, 0x3CFEC1ACB4FE144F, 0x3FC88657D30C4900,
    0x3CF32965DD309857, 0x3FC8C78C758E8E00, 0x3CC8540AE794A2FE, 0x3FC908C79BCBA900,
    0x3CF8893FA4C1CFD5, 0x3FC94A0958ADE600, 0x3CFC39374F500721, 0x3FC98B51BF2FFE00,
    0x3CF9A458E91D3BF5, 0x3FC9CCA0E25D4A00, 0x3CF2F1D43A653A56, 0x3FCA0DF6D551FE00,
    0x3CCF60DCA86D57EF, 0x3FCA4F53AB3B6200, 0x3CF4A62717645434, 0x3FCA90B777580A00,
    0x3CFC0103DE5980D0, 0x3FCAD2224CF81400, 0x3CF253A9DDF4B964, 0x3FCB13943F7D5F00,
    0x3CF478069D1854B7, 0x3FCB550D625BC600, 0x3CF781237AE75CA3, 0x3FCB968DC9195E00,
    0x3CEABE97130EBC31, 0x3FCBD815874EB100, 0x3CFAB817856177E3, 0x3FCC19A4B0A6F900,
    0x3CFE394E1BF1EAFD, 0x3FCC5B3B58E06100, 0x3CE35D275990BD9A, 0x3FCC9CD993CC4000,
    0x3CEA45EE1CC8AD1A, 0x3FCCDE7F754F5600, 0x3CF45880C3975321, 0x3FCD202D11620F00,
    0x3CF6E107923AB243, 0x3FCD61E27C10C000, 0x3CFB24B0AF3CAE42, 0x3FCDA39FC97BE700,
    0x3CE94755A9EA582B, 0x3FCDE5650DD86D00, 0x3CD7078ADB06553E, 0x3FCE27325D6FE500,
    0x3CEAD949008EA106, 0x3FCE6907CCA0D000, 0x3CE1D6B310D6FD47, 0x3FCEAAE56FDEE000,
    0x3CC16E99CEDADB20, 0x3FCEECCB5BB33900, 0x3CC75EE47C8B09E9, 0x3FCF2EB9A4BCB600,
    0x3CD3AC6A1A6F3E83, 0x3FCF70B05FB02E00, 0x3CF7C199B3F05331, 0x3FCFB2AFA158B800,
    0x3CFC6CC3EA9E931C, 0x3FCFF4B77E97F300, 0x3CF715DCB2782E6F, 0x3FD01B6406332500,
    0x3D007BBD13F8869D, 0x3FD04CF8AD203400, 0x3D06C521567FCB11, 0x3FD08F23CE016200,
    0x3D0967401A01F08D, 0x3FD0D1610F0C1E00, 0x3D097AA4020FE547, 0x3FD113B0C65D8800,
    0x3D0D87369DA09601, 0x3FD156134ADA6F00, 0x3D0562B220F38E4A, 0x3FD19888F4342700,
    0x3CE13EDE7490B52F, 0x3FD1DB121AED7700, 0x3CF8D7D6CC60EB61, 0x3FD21DAF185FA300,
    0x3D0765AE09DD611F, 0x3FD2606046BF9500, 0x3D09661619FA2F12, 0x3FD2A32601231E00,
    0x3CF834546D533595, 0x3FD2E600A3865700, 0x3CB9EFAF1D7AB552, 0x3FD328F08AD12000,
    0x3CF35976B217DEE2, 0x3FD36BF614DCC000, 0x3D0B2EEB0E59E070, 0x3FD3AF11A079A600,
    0x3CF0819827B33885, 0x3FD3F2438D754B00, 0x3D0C7B3C9413FC6A, 0x3FD4358C3CA03200,
    0x3D0964BDC3D70397, 0x3FD478EC0FD41900, 0x3D0CDB89176122E8, 0x3FD4BC6369FA4000,
    0x3D0839F45B8F25A7, 0x3FD4FFF2AF11E200, 0x3CC38D46D310526B, 0x3FD5439A4436D000,
    0x3CEC5FACDC0A9FC5, 0x3FD5875A8FA83500, 0x3D082A056B89A1C8, 0x3FD5CB33F8CF8A00,
    0x3CE62869782B2A8D, 0x3FD60F26E847B100, 0x3D04796C0A72C7CA, 0x3FD65333C7E43A00,
    0x3CFD6A870A03117A, 0x3FD6975B02B8E300, 0x3CE3D9E5812799B1, 0x3FD6DB9D05213B00,
    0x3D08C6939F846807, 0x3FD71FFA3CC87F00, 0x3CE39C133AF39B89, 0x3FD7647318B1AD00,
    0x3D0DB033EC17A30E, 0x3FD7A908093FC100, 0x3CE442BB6D219C7B, 0x3FD7EDB9803E3C00,
    0x3D003298182A0B9A, 0x3FD83287F0E9CF00, 0x3D0F476F79CD4D63, 0x3FD87773CFF95600,
    0x3CF5248BB71E4B38, 0x3FD8BC7D93A70400, 0x3CF4FFA86C03E743, 0x3FD901A5B3B9CF00,
    0x3CDBA4032D968FF1, 0x3FD946ECA98F2700, 0x3CBE7BE1AB8C95C9, 0x3FD98C52F024E800,
    0x3CFDCB4229A88ADC, 0x3FD9D1D904239800, 0x3CD818C3C1EBFAC7, 0x3FDA177F63E8EF00,
    0x3CF7D17EFEA8203F, 0x3FDA5D468F92A500, 0x3D0EE2B526A79DBC, 0x3FDAA32F09099800,
    0x3CC545C014943439, 0x3FDAE939540D3F00, 0x3CFD298F0BCB2A39, 0x3FDB2F65F63F6C00,
    0x3D0F46219C3642FD, 0x3FDB75B577307500, 0x3D0B9096EB994D88, 0x3FDBBC28606BAB00,
    0x3CE912ECB3FFDC91, 0x3FDC02BF3D843400, 0x3D03C102038B704B, 0x3FDC497A9C224700,
    0x3CE23577547DBE24, 0x3FDC905B0C10D400, 0x3CBF6217AE80AADF, 0x3FDCD7611F4B8A00,
    0x3D08B9370246611B, 0x3FDD1E8D6A0D5600, 0x3CFE799A1CAF5494, 0x3FDD65E082DF5200,
    0x3CE065D0EC2D5D4D, 0x3FDDAD5B02A82400, 0x3CF9F7ADEA9EE333, 0x3FDDF4FD84BBE100,
    0x3D0DE46F5A51F49C, 0x3FDE3CC8A6EC6E00, 0x3CDC78F6490A2D31, 0x3FDE84BD099A6600,
    0x3D0BA75DB6AD4905, 0x3FDECCDB4FC68500, 0x3D0E881E78DACBED, 0x3FDF15241F23B300,
    0x3D06D8897A7F6E8B, 0x3FDF5D9820299400, 0x3CF8C568E69982A7, 0x3FDFA637FE27BF00,
    0x3D010F1AC0685D79, 0x3FDFEF0467599500, 0x3CF20E63D153DE0B, 0x3FE01BFF067D6200,
    0x3D01ABDA24B59907, 0x3FE04092D1AE3B00, 0x3D1B2991B98E444F, 0x3FE0653DF0FD9F00,
    0x3CFB5C445DB0513A, 0x3FE08A00C1CAE300, 0x3CED5941CD486E46, 0x3FE0AEDBA3221C00,
    0x3D19B6701042299B, 0x3FE0E651E8522900, 0x3CF1F1BE7BB3F0EC, 0x3FE1309CBF4CDB00,
    0x3CE81DD055B792F1, 0x3FE17B4EE1641300, 0x3D0B31D463D6BBB9, 0x3FE1C66B9FFD6600,
    0x3D14290186B44F69, 0x3FE211F66DB3A500, 0x3D0052F0C90A1E8D, 0x3FE25DF2E05B6C00,
    0x3D10699CC524CC1E, 0x3FE2AA64B32F7700, 0x3D1B8343B81DF8BE, 0x3FE2F74FC9289A00,
    0x3D1BDDE431BC8275, 0x3FE344B82F859A00, 0x3D1D2619BA201205, 0x3FE392A22087B700,
    0x3CF15D0B3143FE69, 0x3FE3E11206694500, 0x3CF1D367143DA658, 0x3FE4300C7E945000,
    0x3D0DE5F1E93B0759, 0x3FE47F965D201D00, 0x3CFEFD6DA9A38A1E, 0x3FE4CFB4B09D1A00,
    0x3CE2798B38E54193, 0x3FE5206CC637E000, 0x3D1CEBE5CE361653, 0x3FE571C42E3D0B00,
    0x3D06DB04D58C602B, 0x3FE5C3C0C108F900, 0x3D10352125D3C782, 0x3FE61668A46FFA00,
    0x3D1CE7C4B779DA7F, 0x3FE669C251AD6900, 0x3D19C6B29937C576, 0x3FE6BDD49BEA0500,
    0x3D123BB8DE524464, 0x3FE712A6B76C6E00, 0x3D14ED23742A1962, 0x3FE7684041897800,
    0x3D04DED0BB1B85F5, 0x3FE7BEA9496D5A00, 0x3D1440EB506FF105, 0x3FE815EA59DAB000,
    0x3D0903BFCFB17FE2, 0x3FE86E0C84010700, 0x3D1BB33F98D0CD75, 0x3FE8C7196B922500,
    0x3D105E272D4D455A, 0x3FE9211B54441000, 0x3D1A3D6ECAC25A3A, 0x3FE97C1D30F5B700,
    0x3D1FA7FCDE4FD007, 0x3FE9D82AB4B5FD00, 0x3D147BD207497D6D, 0x3FEA355065F87F00,
    0x3D140F495A7DFA2B, 0x3FEA939BB451E200, 0x3CF73B63186F5EF5, 0x3FEAF31B11270200,
    0x3CF1E1722FB4750A, 0x3FEB53DE0BCFFC00, 0x3D0C31DDD0CA6985, 0x3FEBB5F571CB0500,
    0x3D1E11D7B6AB862F, 0x3FEC197373BC7B00, 0x3D0D7F17F5265656, 0x3FEC7E6BD023DA00,
    0x3CFD1A09A008995B, 0x3FECE4F404E29B00, 0x3CD5A7FB0D1D4276, 0x3FED4D2388F63600,
    0x3CDBDA21F01193F2, 0x3FEDB714101E0A00, 0x3CE7231177F85F71, 0x3FEE22E1DA97BB00,
    0x3CF9E452A299B1D2, 0x3FEE90AC13B18200, 0x3D1E431FAF3D196B, 0x3FEF009542B71200,
    0x3CF4CA9C5FE08810, 0x3FEF72C3D2C57500, 0x3D1AA68F14D779F2, 0x3FEFE762B7774400,
    0x3CED6E11782C28FC, 0x3FF02F511B223C00, 0x3D2971FC71C1FFC0, 0x3FF06C5C6F8CE900,
    0x3D2654E5A5FB29DE, 0x3FF0AAF261370000, 0x3CF8054C158610DE, 0x3FF0EB367C3FD600,
];

/// The single-double table (`0x6CD6AC30`, 0x800 bytes).
static ASIN_SINGLES: [u64; 256] = [
    0x3FEFEFBB9D85B0FD, 0x3FEFEF395A448F23, 0x3FEFEEB513DAD6C5, 0x3FEFEE2ECA2F8598,
    0x3FEFEDA67D29363E, 0x3FEFED1C2CAE202C, 0x3FEFEC8FD8A41794, 0x3FEFEC0180F08D4D,
    0x3FEFEB7125788EB6, 0x3FEFEADEC620C59F, 0x3FEFEA4A62CD782F, 0x3FEFE9B3FB6288C8,
    0x3FEFE91B8FC375ED, 0x3FEFE8811FD35A28, 0x3FEFE7E4AB74EBEC, 0x3FEFE746328A7D7B,
    0x3FEFE6A5B4F5FCC9, 0x3FEFE6033298F35F, 0x3FEFE55EAB54863E, 0x3FEFE4B81F0975C2,
    0x3FEFE40F8D981D81, 0x3FEFE364F6E07434, 0x3FEFE2B85AC20B8E, 0x3FEFE209B91C1028,
    0x3FEFE15911CD4957, 0x3FEFE0A664B41914, 0x3FEFDFF1B1AE7BD8, 0x3FEFDF3AF89A087C,
    0x3FEFDE823953F017, 0x3FEFDDC773B8FDDE, 0x3FEFDD0AA7A59702, 0x3FEFDC4BD4F5BA8D,
    0x3FEFDB8AFB85013F, 0x3FEFDAC81B2E9D6C, 0x3FEFDA0333CD5AD7, 0x3FEFD93C453B9E8F,
    0x3FEFD8734F5366CA, 0x3FEFD7A851EE4AC4, 0x3FEFD6DB4CE57A92, 0x3FEFD60C4011BF04,
    0x3FEFD53B2B4B797B, 0x3FEFD4680E6AA3C3, 0x3FEFD392E946CFEF, 0x3FEFD2BBBBB7282D,
    0x3FEFD1E285926EA2, 0x3FEFD10746AEFD40, 0x3FEFD029FEE2C59F, 0x3FEFCF4AAE0350D3,
    0x3FEFCE6953E5BF43, 0x3FEFCD85F05EC87F, 0x3FEFCCA08342BB15, 0x3FEFCBB90C657C69,
    0x3FEFCACF8B9A8886, 0x3FEFC9E400B4F1F7, 0x3FEFC8F66B876195, 0x3FEFC806CBE41663,
    0x3FEFC715219CE558, 0x3FEFC6216C833938, 0x3FEFC52BAC681266, 0x3FEFC433E11C06B0,
    0x3FEFC33A0A6F4129, 0x3FEFC23E283181F3, 0x3FEFC1403A321E12, 0x3FEFC040403FFF3E,
    0x3FEFBEBC72814922, 0x3FEFBCB0348A8536, 0x3FEFBA9BC34003F7, 0x3FEFB87F1D04D3A4,
    0x3FEFB65A40353637, 0x3FEFB42D2B269AE4, 0x3FEFB1F7DC279777, 0x3FEFAFBA517FE194,
    0x3FEFAD74897047DC, 0x3FEFAB268232AAF1, 0x3FEFA8D039F9F658, 0x3FEFA671AEF21942,
    0x3FEFA40ADF3FFF2F, 0x3FEFA19BC9018876, 0x3FEF9F246A4D82AC, 0x3FEF9CA4C133A0E7,
    0x3FEF9A1CCBBC73E4, 0x3FEF978C87E9620C, 0x3FEF94F3F3B49F56, 0x3FEF92530D112508,
    0x3FEF8FA9D1EAA956, 0x3FEF8CF8402596DF, 0x3FEF8A3E559F0408, 0x3FEF877C102CAA32,
    0x3FEF84B16D9CDCD0, 0x3FEF81DE6BB68056, 0x3FEF7F0308390106, 0x3FEF7C1F40DC4998,
    0x3FEF79331350B9C1, 0x3FEF763E7D3F1C8C, 0x3FEF73417C489E96, 0x3FEF703C0E06C423,
    0x3FEF6D2E300B5F08, 0x3FEF6A17DFE08474, 0x3FEF66F91B08828F, 0x3FEF63D1DEFDD5EF,
    0x3FEF60A229331EED, 0x3FEF5D69F71316CC, 0x3FEF5A29460084B3, 0x3FEF56E01356328B,
    0x3FEF538E5C66E1A6, 0x3FEF50341E7D3F42, 0x3FEF4CD156DBD8E2, 0x3FEF496602BD107B,
    0x3FEF45F21F531075, 0x3FEF4275A9C7BF7C, 0x3FEF3EF09F3CB431, 0x3FEF3B62FCCB289D,
    0x3FEF37CCBF83ED86, 0x3FEF342DE46F5D88, 0x3FEF3086688D500E, 0x3FEF2CD648D50C0C,
    0x3FEF291D82353A99, 0x3FEF255C1193D949, 0x3FEF2191F3CE2C66, 0x3FEF1DBF25B8B0EA,
    0x3FEF19E3A41F0E4E, 0x3FEF15FF6BC40824, 0x3FEF121279616F80, 0x3FEF0E1CC9A8142A,
    0x3FEF0A1E593FB59C, 0x3FEF061724C6F3CD, 0x3FEF020728D33FC2, 0x3FEEFDEE61F0CBEE,
    0x3FEEF7B8B37939F8, 0x3FEEEF52390D1539, 0x3FEEE6C852E79225, 0x3FEEDE1AE3A3AF46,
    0x3FEED549CD40B9FC, 0x3FEECC54F120186A, 0x3FEEC33C300303B3, 0x3FEEB9FF6A08321F,
    0x3FEEB09E7EA970C1, 0x3FEEA7194CB92C17, 0x3FEE9D6FB25FE740, 0x3FEE93A18D19A137,
    0x3FEE89AEB9B3279F, 0x3FEE7F9714475693, 0x3FEE755A783C44E7, 0x3FEE6AF8C0405C60,
    0x3FEE6071C6475D29, 0x3FEE55C563874C0B, 0x3FEE4AF370754AAE, 0x3FEE3FFBC4C25943,
    0x3FEE34DE375800EB, 0x3FEE299A9E54E61B, 0x3FEE1E30CF09424B, 0x3FEE12A09DF34426,
    0x3FEE06E9DEBB556C, 0x3FEDFB0C643045B7, 0x3FEDEF080043594B, 0x3FEDE2DC84043AF9,
    0x3FEDD689BF9CD040, 0x3FEDCA0F824CEE9F, 0x3FEDBD6D9A65F123, 0x3FEDB0A3D5462D1F,
    0x3FEDA3B1FF5444F3, 0x3FED9697E3FA57CE, 0x3FED89554DA10D2A, 0x3FED7BEA05AA7ACC,
    0x3FED6E55D46CE40F, 0x3FED6098812D510A, 0x3FED52B1D219FC3E, 0x3FED44A18C449556,
    0x3FED3667739C576F, 0x3FED28034AE7F155, 0x3FED1974D3BF3E18, 0x3FED0ABBCE84CC32,
    0x3FECFBD7FA5F3181, 0x3FECECC915322A24, 0x3FECDD8EDB97805B, 0x3FECCE2908D7BB4E,
    0x3FECBE9756E2929A, 0x3FECAED97E47246C, 0x3FEC9EEF362BEBD9, 0x3FEC8ED8344674F1,
    0x3FEC7E942CD2CC10, 0x3FEC6E22D28AA5B5, 0x3FEC5D83D69C3C15, 0x3FEC4CB6E8A0DF7C,
    0x3FEC3BBBB693366C, 0x3FEC2A91ECC52A36, 0x3FEC193935D57CBD, 0x3FEC07B13AA503CA,
    0x3FEBF5F9A24B8648, 0x3FEBE412120C3773, 0x3FEBD1FA2D49CBF1, 0x3FEBBFB1957A2482,
    0x3FEBA3E88E5C39ED, 0x3FEB7E2E7C3ED68E, 0x3FEB57AA912DE205, 0x3FEB3059735C5E90,
    0x3FEB0837A370523A, 0x3FEADF417A62A16D, 0x3FEAB5732734FA47, 0x3FEA8AC8AC79D249,
    0x3FEA5F3DDDAA0225, 0x3FEA32CE5C4305EF, 0x3FEA057594A84FC8, 0x3FE9D72EBAC16DD6,
    0x3FE9A7F4C64DFE16, 0x3FE977C26EE7878A, 0x3FE9469227A84B4B, 0x3FE9145E1A6CF381,
    0x3FE8E12022A5AB3A, 0x3FE8ACD1C7A997F1, 0x3FE8776C367DDA86, 0x3FE840E83AFF1D1D,
    0x3FE8093E385A3700, 0x3FE7D06620BD8524, 0x3FE796576C292765, 0x3FE75B090E40447A,
    0x3FE71E716AF8A794, 0x3FE6E0864A0050D6, 0x3FE6A13CC8A9B946, 0x3FE660894A2751CC,
    0x3FE61E5F65D4D978, 0x3FE5DAB1D341202A, 0x3FE59572539C229B, 0x3FE54E91981B7778,
    0x3FE505FF24D0E46B, 0x3FE4BBA92F53830A, 0x3FE46F7C7879A3BD, 0x3FE4216420369E50,
    0x3FE3D14972795A11, 0x3FE37F13ABA2FBB6, 0x3FE32AA7B2D3FD8F, 0x3FE2D3E7C7DA540A,
    0x3FE27AB321F3DCF1, 0x3FE21EE57BD01FD8, 0x3FE1C0568830AE9D, 0x3FE15ED9491D3888,
    0x3FE0FA3B41AFE8AD, 0x3FE0924377CC95C0, 0x3FE026B137474ACA, 0x3FDF6E75051127BE,
    0x3FDE87142982B1B1, 0x3FDD96799BA6F66D, 0x3FDC9BBC9BB903FA, 0x3FDB95C8D37C8DAA,
    0x3FDA8351E7BE222C, 0x3FD962C20E982FEB, 0x3FD83220FB335650, 0x3FD6EEEE8953BE07,
    0x3FD595E8EDE2700D, 0x3FD422AEBA618156, 0x3FD28F1C6C540FBA, 0x3FD0D21C6AEB7150,
    0x3FCDBA59D10BFE08, 0x3FC92CA4F0107011, 0x3FC389D6226C1299, 0x3FB69AF589B35963,
];

/// `__libm_sse2_atan2`'s table (`0x6CD6CB60`, `0xBC0` bytes): the words of the module `at`.
static ATAN2_TABLE: [u64; 376] = [
    0x3F9DFDCDCA1CBE00, 0x3CBBF1AF541BEEEB, 0x3F9EFD93B1FA8F00, 0x3CAEC28B7C82240F,
    0x3F9FFD55BBA97600, 0x3CA2542779D776DE, 0x3FA0FE66DA9B9480, 0x3CCB774D8C4158A7,
    0x3FA1FE1A5C2EC480, 0x3CA76218247A3F13, 0x3FA2FDC4E3737D80, 0x3CC72E1A1BC72F46,
    0x3FA3FD65F169C980, 0x3CC645C8C29C5918, 0x3FA4FCFD072DFF00, 0x3CCE56D85BEC38D0,
    0x3FA5FC89A5FA3B00, 0x3CB6A576E77E9CFF, 0x3FA6FC0B4F27D580, 0x3CBD84466AC1FA70,
    0x3FA7FB818430DA00, 0x3CB4FCF220E10D62, 0x3FA8FAEBC6B17A80, 0x3CBD35BE8E7991AF,
    0x3FA9FA4998698480, 0x3CC7D322907AF0AC, 0x3FAAF99A7B3DD400, 0x3CB7B4EADFF556F1,
    0x3FABF8DDF139C400, 0x3CC0E7601CB4D580, 0x3FACF8137C90A100, 0x3CCDDE0567596F06,
    0x3FADF73A9F9F1880, 0x3C6F6D7251DF7A1A, 0x3FAEF652DCECA480, 0x3CC6FAC53BA41C56,
    0x3FAFF55BB72CFD80, 0x3CCA71B6593C96E0, 0x3FB0F99EA71D5280, 0x3CC37B7E58044F28,
    0x3FB1F86DBF082D40, 0x3CB8DED447119A21, 0x3FB2F719318A4A80, 0x3CBA027FA2EF3730,
    0x3FB3F59F0E7C5580, 0x3CBD6B1338A177E1, 0x3FB4F3FD677292C0, 0x3CCD9008D3626498,
    0x3FB5F2324FD2D780, 0x3CC93151B4880263, 0x3FB6F03BDCEA4B00, 0x3CA9D81FE35DA0BD,
    0x3FB7EE182602F100, 0x3CAD1824D59F9E13, 0x3FB8EBC54478FB00, 0x3CC41732880CAD25,
    0x3FB9E94153CFDCC0, 0x3CC8B4665C3AD389, 0x3FBAE68A71C72280, 0x3CCC1C014E6910BA,
    0x3FBBE39EBE6F07C0, 0x3C8BEF71E5340B31, 0x3FBCE07C5C3CCA00, 0x3CC91138E6425919,
    0x3FBDDD21701EBA40, 0x3CC7329DFF9AEDFC, 0x3FBED98C21900400, 0x3CCD7B1699E9B4E1,
    0x3FBFD5BA9AAC2F40, 0x3CC6E32C897989F4, 0x3FC0E6ADCCF40880, 0x3C88A39739119CBD,
    0x3FC1E1FAFB043720, 0x3CAB92DE9BAC94C2, 0x3FC2DCBDB2FBA1E0, 0x3CCF31E50E0AAC2A,
    0x3FC3D6EEE8C66260, 0x3CB8B0D1D8674941, 0x3FC4D087A9DA4F00, 0x3CC747CC8FC6B7C6,
    0x3FC5C9811E3EC260, 0x3CB3BEAD534FFBC3, 0x3FC6C1D4898933C0, 0x3CC8DAD56B13F878,
    0x3FC7B97B4BCE5B00, 0x3C91347B0B4F881D, 0x3FC8B06EE2879C20, 0x3CB17739967E7B9E,
    0x3FC9A6A8E96C8620, 0x3CA873D8079ED0D2, 0x3FCA9C231B403260, 0x3CC943A2EFA2732A,
    0x3FCB90D7529260A0, 0x3C9022F621A5C1CB, 0x3FCC84BF8A742E60, 0x3CBB9A908BE5F457,
    0x3FCD77D5DF205720, 0x3CC671923454D166, 0x3FCE6A148E96EC40, 0x3CBAC33591014FBB,
    0x3FCF5B75F92C80C0, 0x3CCD62ADB8F3DEBF, 0x3FD09DC597D86360, 0x3CA2C5C8E721970D,
    0x3FD18BF5A30BF170, 0x3CC04C3291D22C70, 0x3FD278372057EF40, 0x3CB6F88322C92038,
    0x3FD362773707EBC0, 0x3CC79A716AED2634, 0x3FD44AA436C2AF00, 0x3CC35150DE1D5262,
    0x3FD530AD9951CD40, 0x3CC3B6A66DFDDEFE, 0x3FD614840309CFE0, 0x3C99636A3AA3B840,
    0x3FD6F61941E4DEF0, 0x3C81CE2A8C848B74, 0x3FD7D5604B63B3F0, 0x3CBD69C885C2B24A,
    0x3FD8B24D394A1B20, 0x3CB5B6D0BA3748FB, 0x3FD98CD5454D6B10, 0x3CC0CF364C47E854,
    0x3FDA64EEC3CC23F0, 0x3CC96D909F257A40, 0x3FDB3A911DA65C60, 0x3CC8D70C3D8E5282,
    0x3FDC0DB4C94EC9E0, 0x3CCF19F18C7B659E, 0x3FDCDE53432C1350, 0x3C82E982DDF3872A,
    0x3FDDAC670561BB40, 0x3CCED15BF9117B2F, 0x3FDF40DD0B541410, 0x3CBF2E33691E3EAF,
    0x3FE0657E94DB30C8, 0x3CCF1525B504E5B1, 0x3FE1255D9BFBD2A8, 0x3C9ED42511E3F11D,
    0x3FE1E00BABDEFEB0, 0x3CBF9B5C835E1666, 0x3FE2958E59308E30, 0x3C9BD86313CE4FDE,
    0x3FE345F01CCE37B8, 0x3CBA204226F8E220, 0x3FE3F13FB89E96F0, 0x3CC0F67C5A493228,
    0x3FE4978FA3269EE0, 0x3CA2483350FE548B, 0x3FE538F57B890618, 0x3CCAE448B5425ADF,
    0x3FE5D58987169B18, 0x3C60028E4BC5E7CA, 0x3FE66D663923E080, 0x3CCB48AC80A0BA22,
    0x3FE700A7C5784630, 0x3CBE73CB2DA55211, 0x3FE78F6BBD5D3158, 0x3CC9406A08980374,
    0x3FE819D0B7158A48, 0x3CC32044EEB16238, 0x3FE89FF5FF57F1F0, 0x3CCEAA465A1E885E,
    0x3FE921FB54442D18, 0x3C81A62633145C07, 0x3FEA1A25F2C82500, 0x3CC79D2CF27BB9F4,
    0x3FEB034F38649C80, 0x3CCE4177296C907D, 0x3FEBDE70ED439FE0, 0x3CCB2EA54E469FD0,
    0x3FECAC7C57846F98, 0x3CC90DAE13AD18A7, 0x3FED6E57CF4F0AC8, 0x3CAA2711AEA54664,
    0x3FEE24DD44C855D0, 0x3CA7DEB184AACCF6, 0x3FEED0D97C9041C8, 0x3C9ED9D61C4A25B7,
    0x3FEF730BD281F698, 0x3CB9007887AF0CBC, 0x3FF006132E34D614, 0x3CCB6687BF50D1B2,
    0x3FF04E67277A01D4, 0x3CC85C45525B04FB, 0x3FF092CE471853CC, 0x3C8269F9B3E200C2,
    0x3FF0D38F2C5BA09C, 0x3CC485E47B9C8052, 0x3FF110EB007F39F4, 0x3CC5DA9A00F43560,
    0x3FF14B1DD5F90CE0, 0x3CADBDA551EB380C, 0x3FF1825F074030D8, 0x3CAF356E07A87962,
    0x3FF1B6E192EBBE44, 0x3C9B1B466A88828E, 0x3FF21862F3FADE34, 0x3CC2910EC51AD0E9,
    0x3FF270EF55A53A24, 0x3CA2CCA728503D82, 0x3FF2C1A241D66DC0, 0x3CCB0565AB16D51D,
    0x3FF30B6D796A4DA8, 0x3C96254CB03BB199, 0x3FF34F1FBB19EB08, 0x3CB301AF3699EC3B,
    0x3FF38D6A6CE13350, 0x3CC6ED3881757F0A, 0x3FF3C6E650B38044, 0x3CCAD6C766B1CE8E,
    0x3FF3FC176B7A855C, 0x3CCFEBBE5C42C0EF, 0x3FF42D70411F9EC0, 0x3CB25611B6FE2113,
    0x3FF45B54837351A0, 0x3C79E4A72EEDACC4, 0x3FF4861B4CFBE70C, 0x3CCFAA60B0B69B35,
    0x3FF4AE10FC6589A4, 0x3CA627E0BAEC0556, 0x3FF4D378C1999A0C, 0x3CAE37A859C6ABE3,
    0x3FF4F68DEA672614, 0x3CCB269F3E560042, 0x3FF51784FA1544B8, 0x3CBB72470DEA0FFA,
    0x3FF5368C951E9CFC, 0x3CA3485C35BAB308, 0x3FF56F6F33A3E6A4, 0x3CC710489148709E,
    0x3FF5A25052114E60, 0x3C78C2D0C89DE218, 0x3FF5D013C41ADABC, 0x3CB7E0AEE8653757,
    0x3FF5F97315254854, 0x3CC6CEEAE5BC4AE4, 0x3FF61F06C6A92B88, 0x3CAADE0ABD0C5397,
    0x3FF6414D44094C78, 0x3CCC7413EB34718D, 0x3FF660B02C736A04, 0x3CBE5349504CCD5F,
    0x3FF67D8863BC99BC, 0x3CA3242168F0B9B2, 0x3FF698213A9D5050, 0x3CC48CF8DEF5CEC4,
    0x3FF6B0BAE830C06C, 0x3CCD05CA8FA0091F, 0x3FF6C78C7EDEB194, 0x3CB648E6B5883FF8,
    0x3FF6DCC57BB565FC, 0x3CA6B1BCDDC36B8D, 0x3FF6F08F07435FE8, 0x3CCE6A858E8F20FF,
    0x3FF7030CF9403194, 0x3CC71A0F3B4EEF50, 0x3FF7145EAC2088A0, 0x3CCC04B50D099ABF,
    0x3FF7249FAA996A20, 0x3CB6A33079D2031A, 0x3FF7424DE90454D0, 0x3CCD8B145CFA3CB4,
    0x3FF75CBAD2A40BD4, 0x3CB482F22BCD7135, 0x3FF77467E364F600, 0x3CA2012DD8656424,
    0x3FF789BD2C160050, 0x3CCC1755F866A5B5, 0x3FF79D0F3FAD1C90, 0x3CC138727DC4FB7D,
    0x3FF7AEA38C1ACBD0, 0x3CB6207522B9B7A4, 0x3FF7BEB396C56998, 0x3CBD846D2C703B93,
    0x3FF7CD6F6DC59DB4, 0x3C969C1FED612CFC, 0x3FF7DAFF85A63058, 0x3C91EE9BCCA84EB2,
    0x3FF7E7862AA01578, 0x3CCD4E6C15369FAE, 0x3FF7F320A0F9F584, 0x3CC89C6DD9049B28,
    0x3FF7FDE80870C29C, 0x3CCFF7FB944F9B3B, 0x3FF807F2112987C4, 0x3CCA2F1C8E9D918D,
    0x3FF811518CDE39A4, 0x3CC05447FA03EEC9, 0x3FF81A16E43F1908, 0x3CC4329F1998F8A6,
    0x3FF82250768AC528, 0x3CAF0C39B497D282, 0x3FF831516233F560, 0x3CA436C0009D0312,
    0x3FF83EA8EDB40F70, 0x3CC3574074ADFB81, 0x3FF84A99FE251868, 0x3CCA92990C33A178,
    0x3FF8555A2787981C, 0x3CC89784728BB18A, 0x3FF85F14D43D81BC, 0x3CC037F0EE14ED60,
    0x3FF867ED918AB138, 0x3C7CA07933F18E43, 0x3FF87001C35928D0, 0x3CCC968AF3EA4B1B,
    0x3FF87769EB8E9568, 0x3CC85BDDFEE6EBAE, 0x3FF87E3AA32878AC, 0x3CB993C70F110E4C,
    0x3FF884855A158B24, 0x3CB54D73B9F2246F, 0x3FF88A58EC949D14, 0x3C9B07443DD06AD8,
    0x3FF88FC218ACE9D8, 0x3CCBFC41F4FC3D28, 0x3FF894CBDB6BEDF8, 0x3CCFF00257350652,
    0x3FF8997FBB8B19C0, 0x3C97652F3D7700A3, 0x3FF89DE605ACDBB0, 0x3CC43AA751E2A7F8,
    0x3FF8A205FD55873C, 0x3CCD9FBAE7ECADCA, 0x3FF921FB54442D18, 0x3C91A62633145C07,
    0x3FF921FB54442D18, 0x3C91A62633145C07, 0x400921FB54442D18, 0x3CA1A62633145C07,
    0x3FE921FB54442D18, 0x3C81A62633145C07, 0x8000000000000000, 0x8000000000000000,
    0x0000000000000000, 0x0000000000000000, 0x0000000000000000, 0x0000000000000000,
    0x400921FB54442D18, 0x3CA1A62633145C07, 0xC00921FB54442D18, 0xBCA1A62633145C07,
    0x0000000000000000, 0x0000000000000000, 0x8000000000000000, 0x8000000000000000,
    0x8000000000000000, 0x8000000000000000, 0x0000000000000000, 0x0000000000000000,
    0x0000000000000000, 0x0000000000000000, 0x0000000000000000, 0x0000000000000000,
    0x3CA1A62633145C07, 0x400921FB54442D18, 0xBCA1A62633145C07, 0xC00921FB54442D18,
    0x0000000000000000, 0xFFFFFFFFFFFFFFFF, 0x0000000000000000, 0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFFFFFFFFFF, 0x0000000000000000, 0xFFFFFFFFFFFFFFFF, 0x0000000000000000,
    0x3FBC638F779524C9, 0xBFC4BEB38C93153F, 0x3FC62D29E534FA10, 0x4000742DA8A97A2D,
    0x800FFFFFFFFFFFFF, 0x4360000000000000, 0x3FF0000000000000, 0x0000000000000000,
];

#[cfg(test)]
mod tests {
    use super::*;

    /// `msvcr80_math.py`'s table: routine, input bits, output bits, errno, as the DLL's code left them in the
    /// emulator (each row run with the registers zero and filled, equal).
    const GATE: &str = include_str!("../gate_data/msvcr80_math.tsv");

    fn rows() -> Vec<(&'static str, u64, u64, u32)> {
        let mut out = Vec::new();
        for line in GATE.lines().skip(1) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 4, "gate row {line}");
            let h = |s: &str| u64::from_str_radix(s, 16).unwrap_or_else(|e| panic!("gate row {line}: {e}"));
            out.push((c[0], h(c[1]), h(c[2]), h(c[3]) as u32));
        }
        out
    }

    fn port(routine: &str) -> fn(f64) -> f64 {
        match routine {
            "asin" => libm_sse2_asin,
            "ciasin" => ci_asin,
            "floor" => floor,
            other => panic!("gate routine {other}"),
        }
    }

    /// Every row of the DLL's table, bit for bit, and `errno` set (EDOM) exactly where the port's docs say the
    /// error routine runs: `_CIasin` outside [−1, 1] or of a NaN, `floor` of a NaN.
    #[test]
    fn the_ports_are_the_dlls_code() {
        let rows = rows();
        let mut per = std::collections::BTreeMap::new();
        let mut bad = Vec::new();
        for &(r, x, out, errno) in &rows {
            *per.entry(r).or_insert(0usize) += 1;
            let got = port(r)(f64::from_bits(x)).to_bits();
            if got != out {
                bad.push(format!("{r} {x:016X}: port {got:016X}, DLL {out:016X}"));
            }
            let v = f64::from_bits(x);
            let error_arm = match r {
                "ciasin" => v.is_nan() || v.abs() > 1.0,
                "floor" => v.is_nan(),
                _ => false,
            };
            assert_eq!(errno, if error_arm { 0x21 } else { 0 }, "{r} {x:016X}: errno {errno:X}");
        }
        assert!(bad.is_empty(), "{} of {} rows differ:\n{}", bad.len(), rows.len(), bad[..bad.len().min(40)].join("\n"));
        assert_eq!(per.get("asin"), per.get("ciasin"));
        assert!(per["asin"] > 5000 && per["floor"] > 4000, "{per:?}");
    }

    /// Negative control of the tables: one word an ulp up changes rows. Words: the high part of the first pair (the
    /// table arm at index 0) and of pair 0xC0 (the square-root arm near |x| = 0.865), counted over both asins' rows.
    /// (The single at index 0x40 an ulp up changes no row: it only scales the correction's denominator.)
    #[test]
    fn a_table_word_an_ulp_off_fails_rows() {
        let rows = rows();
        let fails = |word: usize| -> usize {
            let (mut pairs, mut singles) = (ASIN_PAIRS, ASIN_SINGLES);
            if word < 480 {
                pairs[word] += 1;
            } else {
                singles[word - 480] += 1;
            }
            let t = Tables { pairs: &pairs, singles: &singles };
            rows.iter()
                .filter(|&&(r, x, out, _)| {
                    let v = f64::from_bits(x);
                    match r {
                        "asin" => libm_sse2_asin_with(v, &t).to_bits() != out,
                        "ciasin" => ci_asin_with(v, &t).to_bits() != out,
                        _ => false,
                    }
                })
                .count()
        };
        assert_eq!([fails(1), fails(2 * 0xC0 + 1), fails(480 + 0x40)], TABLE_ULP_FAILS);
    }

    const TABLE_ULP_FAILS: [usize; 3] = [30, 38, 0];
}
