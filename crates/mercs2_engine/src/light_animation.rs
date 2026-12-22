//! The run of a light's `LightAnimation` row (RtLightAnimation `0x017BFC48`): made when the light's entity completes
//! (`0x0066D860` → `0x004A7A50`), stepped each frame by the dispatcher `0x00675E50` → `0x004A7C70`, its scales written
//! to the light (`0x004A80D0`, `0x004A7F40`). An explosion's flash and a fire's flicker are this.

use mercs2_formats::placement::LightObject;

/// A `LightAnimation` row: ten floats, a least and a most of each of range, cone and intensity, then the seconds at the
/// least, at the most, on the way up and on the way down; and how many times it runs, 0 for ever. A value below 0 is drawn.
pub type Row = ([f32; 10], i32);

#[derive(Clone, Copy, Debug, PartialEq)]
enum At {
    Least,
    Rising,
    Most,
    Falling,
}

/// One light's run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightAnimation {
    /// Range, cone, intensity.
    least: [f32; 3],
    most: [f32; 3],
    at: At,
    /// `+0x1C`: the first rise is not counted as a run.
    first: bool,
    left: f32,
    span: f32,
    /// `+0x28`: the runs left; `None` without an end.
    runs: Option<i32>,
}

/// `0x004A7BA0`: a value below 0 stands for one drawn between 0 and it without its sign.
fn drawn(v: f32, unit: &mut dyn FnMut() -> f32) -> f32 {
    if v < 0.0 { -v * unit() } else { v }
}

/// `0x004A7C00`: the same from `least` up.
fn drawn_above(v: f32, least: f32, unit: &mut dyn FnMut() -> f32) -> f32 {
    if v < 0.0 { least + (-v - least) * unit() } else { v }
}

impl LightAnimation {
    /// `0x004A7A50`; `unit` draws from the game's random state.
    pub fn new(row: &Row, unit: &mut dyn FnMut() -> f32) -> LightAnimation {
        let (f, runs) = row;
        let intensity = drawn(f[4], unit);
        let cone = drawn(f[2], unit);
        let range = drawn(f[0], unit);
        let span = drawn(f[6], unit);
        let runs = match *runs {
            0 => None,
            n if n < 0 => Some((1.0 - n as f32 * unit() + 0.5) as i32),
            n => Some(n),
        };
        LightAnimation { least: [range, cone, intensity], most: [0.0; 3], at: At::Least, first: true, left: span, span, runs }
    }

    /// `0x00675E50`'s step: the time runs down and the next stretch begins; with no runs left it stands as it is.
    pub fn step(&mut self, row: &Row, dt: f32, unit: &mut dyn FnMut() -> f32) {
        if self.runs == Some(0) {
            return;
        }
        self.left -= dt;
        if self.left > 0.0 {
            return;
        }
        let f = &row.0;
        match self.at {
            At::Least => {
                self.at = At::Rising;
                self.left = drawn(f[8], unit);
                for k in 0..3 {
                    self.most[k] = drawn_above(f[2 * k + 1], self.least[k], unit);
                }
                if !self.first && row.1 != 0 {
                    self.runs = self.runs.map(|n| n - 1);
                }
            }
            At::Rising => {
                self.at = At::Most;
                self.left = drawn(f[7], unit);
            }
            At::Most => {
                self.at = At::Falling;
                self.left = drawn(f[9], unit);
                for k in 0..3 {
                    let v = f[2 * k];
                    let to = v.abs().min(self.most[k]);
                    self.least[k] = if v < 0.0 { drawn(-to, unit) } else { to };
                }
            }
            At::Falling => {
                self.at = At::Least;
                self.left = drawn(f[6], unit);
                self.first = false;
            }
        }
        self.span = self.left;
    }

    /// `0x004A7F40`: the scales of range, cone and intensity now. A span equal to zero (the jump table at `0x004A80AC`,
    /// reached by the `jmp` at `0x004A7F5F`) takes whole values without the fraction: `most` at Least and Rising, `least` at
    /// Most and Falling. Otherwise (the table at `0x004A80BC`) Least and Most copy `least` and `most`, and Rising and Falling
    /// blend them by `1 − left/span` and `left/span`, in the exe's operation order.
    pub fn scales(&self) -> [f32; 3] {
        if self.span == 0.0 {
            return match self.at {
                At::Least | At::Rising => self.most,
                At::Most | At::Falling => self.least,
            };
        }
        let part = self.left / self.span;
        let blend = |up: f32| -> [f32; 3] { std::array::from_fn(|k| self.least[k] + (self.most[k] - self.least[k]) * up) };
        match self.at {
            At::Least => self.least,
            At::Most => self.most,
            At::Rising => blend(1.0 - part),
            At::Falling => blend(part),
        }
    }

    /// `0x004A80DA`: `light` with its intensity, both its ranges and a spot's cones scaled.
    pub fn apply(&self, light: LightObject) -> LightObject {
        let [range, cone, intensity] = self.scales();
        let mut out = light;
        out.params[0] *= intensity;
        out.params[1] *= range;
        out.params[2] *= range;
        if out.is_spot() {
            out.params[5] *= cone;
        }
        out
    }
}

/// The exe functions this file ports, against the exe's own bytes: each test reads the vectors file
/// `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`) and feeds the same
/// inputs to the private item that does the function's work (private, so the test lives here).
#[cfg(test)]
mod fn_vectors {
    use super::{At, LightAnimation};
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// Compares one captured float with the port's value, bit for bit, with two named exceptions (the NaN rules of the
    /// brief). A signalling-NaN row (`snan`): both NaN outputs are quieted (top mantissa bit set) before comparing, since
    /// the harness keeps a signalling NaN's bits through `fld m32` where a real x87 quiets it at the load. An invalid
    /// operation gives `0xFFC00000` on x86 and `0x7FC00000` on this arm64 host for the same Rust: exactly that pair compares
    /// equal, nothing else (no other payload, and not the pair the other way round).
    fn same_float(rust: f32, exe_bits: u32, snan: bool) -> bool {
        let (r, e) = if snan {
            let q = |b: u32| if b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 { b | 0x0040_0000 } else { b };
            (q(rust.to_bits()), q(exe_bits))
        } else {
            (rust.to_bits(), exe_bits)
        };
        r == e || (e == 0xFFC0_0000 && r == 0x7FC0_0000)
    }

    /// `0x004A7F40`, `scales` (this file): the three scales now, written to the block at ecx. The state at edx is the
    /// `LightAnimation` the port holds: the least values (+0x00), the most values (+0x0C), the at-state (+0x18: the exe's
    /// 0 least, 1 most, 2 rising, 3 falling, the order of the exe's jump table at 0x4A80BC), left (+0x20) and span (+0x24).
    /// The exe's span == 0 path (the jump table at 0x4A80AC, taken when span is equal to zero) does not use the fraction
    /// `left / span` at all; the port's `scales` is compared on every row the file holds. Every row returns.
    #[test]
    fn fn_004a7f40_scales() {
        let v = load(include_str!("../tests/fn_vectors/004a7f40.vec"), "0x004a7f40");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (376, 0));
        for c in ok {
            let st = &c.inputs[1];
            let fl = |off: usize| f32::from_bits(word(st, off));
            let at = [At::Least, At::Most, At::Rising, At::Falling][word(st, 0x18) as usize];
            let la = LightAnimation {
                least: [fl(0x00), fl(0x04), fl(0x08)],
                most: [fl(0x0C), fl(0x10), fl(0x14)],
                at,
                first: false,
                left: fl(0x20),
                span: fl(0x24),
                runs: None,
            };
            let snan = (0..10).map(|i| word(st, 4 * i)).any(|b| is_snan(b));
            let got = la.scales();
            let out = &c.outputs[0];
            for (i, g) in got.iter().enumerate() {
                assert!(same_float(*g, word(out, 4 * i), snan), "case {} scale {i}: rust {:#010x} exe {:#010x}", c.index, g.to_bits(), word(out, 4 * i));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shipped `Light_rpg` `0x80008BFF`: dark, up in 0.01 s, full for 0.05 s, down in 0.35 s, then dark for good.
    #[test]
    fn the_rockets_light_flashes_once() {
        let row: Row = ([1.0, 1.0, 1.0, 1.0, 0.0, 1.0, 0.01, 0.05, 0.01, 0.35], 1);
        let mut none = || panic!("nothing is drawn");
        let mut a = LightAnimation::new(&row, &mut none);
        assert_eq!(a.scales()[2], 0.0);
        let dt = 0.0025;
        let seen: Vec<f32> = (0..400).map(|_| { a.step(&row, dt, &mut none); a.scales()[2] }).collect();
        assert_eq!(seen.iter().copied().fold(0.0, f32::max), 1.0);
        let at = |t: f32| seen[(t / dt) as usize];
        assert!(at(0.05) == 1.0 && (0.2..0.8).contains(&at(0.25)), "{} {}", at(0.05), at(0.25));
        assert!(seen[200..].iter().all(|&v| v == 0.0), "dark after half a second");
    }

    /// A fire's row (`Light_fire_large` `0x8000803C`) never ends and never passes its bounds.
    #[test]
    fn a_fires_light_goes_on() {
        let row: Row = ([0.9, -1.0, 1.0, 1.0, 2.0, -3.0, -0.1, -0.1, -0.1, -0.1], 0);
        let mut n = 0u32;
        let mut unit = || { n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (n >> 8) as f32 / (1 << 24) as f32 };
        let mut a = LightAnimation::new(&row, &mut unit);
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..2000 {
            a.step(&row, 1.0 / 60.0, &mut unit);
            let [range, cone, intensity] = a.scales();
            assert!((0.89..=1.01).contains(&range) && cone == 1.0 && (1.99..=3.01).contains(&intensity), "{range} {cone} {intensity}");
            seen.insert((intensity * 100.0) as i32);
        }
        assert!(seen.len() > 50, "it flickers");
    }
}
