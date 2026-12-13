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

    /// `0x004A7F40`: the scales of range, cone and intensity now.
    pub fn scales(&self) -> [f32; 3] {
        let part = if self.span == 0.0 { 1.0 } else { self.left / self.span };
        let up = match self.at {
            At::Least => 0.0,
            At::Rising => 1.0 - part,
            At::Most => 1.0,
            At::Falling => part,
        };
        std::array::from_fn(|k| self.least[k] + (self.most[k] - self.least[k]) * up)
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
