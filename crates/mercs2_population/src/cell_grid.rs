//! New file (one reason): the cell grid is its own global state (`[0xDCEC18..0xDCF030)`) with its own writer, decay and
//! clock, read by the spawn and written by the AI agents' update.
//!
//! The population's cell grid `[0xDCEC30]`: 32 × 32 bytes over the world, each cell `span / 32` wide, raised where AI
//! agents stand (the writer `0x028D2000`) and halved every `period` ticks of the 10 Hz counter; the ambient spawn
//! refuses a point whose cell is non-zero (`0x50B021`). Gate P25 runs every function here from the exe's bytes on the
//! mid-mission capture, the one capture whose grid holds non-zero cells (`tests/cell_grid_gate.rs`).
//!
//! - the start `0x5013CF..0x501445` (in `FUN_00501280`, the level start) — [`CellGrid::start`];
//! - the cell `0x4E0650` — [`CellGrid::cell`]; the nine cells `0x4E0550` — [`CellGrid::nine`];
//! - the raise `0x4E06E0` — [`CellGrid::raise`]; the writer `0x50A080` → `[0x245DE34]` = `0x028D2000` (plain x86 in
//!   `.securom`) — [`CellGrid::write`];
//! - the decay `0x4E0510` — [`CellGrid::decay`] (each dword by [`crate::density::decay_spawn_history`]);
//! - the population tick's step `0x502547..0x50256F` — [`CellGrid::tick`], after the 10 Hz counter `0x4DF000`
//!   ([`TenHz::step`]).

use crate::density::decay_spawn_history;

/// Cells: 32 × 32 bytes.
pub const CELLS: usize = 0x400;
/// The writer's raise amount (`0x28D2033`: `mov edx, 0x40`).
pub const WRITE_RAISE: i32 = 0x40;
/// `[0xBEAAA0]`: the grid's cells per side as a float.
pub const CELLS_PER_SIDE: f32 = 32.0;
/// `[0xDCEC24]` as the start writes it: the decay's dword count.
pub const DECAY_DWORDS: i32 = 0x100;

/// The three hashed tunables the level start reads (`0x4C3EC9..0x4C3F7B`): `0xD234CF9E` → `[0xD1E420]` (the grid is
/// used), `0x1629EBFF` → `[0xD1E424]` (the decay period, 0..100), `0x93F4E0AD` → `[0xD1E428]` (the span).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridTunables {
    pub enabled: u32,
    pub period: i32,
    pub span: f32,
}

impl GridTunables {
    /// The image's words, which all five captures hold too (1, 20, 1151.0).
    pub const IMAGE: GridTunables = GridTunables { enabled: 1, period: 20, span: 1151.0 };
}

/// `[0xDCEC18..0xDCF030)`: the span `+0x18`, the scale `+0x1C` (`32 / span`), the offset `+0x20` (`span · [0xDFDDC8]`),
/// the decay's dword count `+0x24`, the decay period `+0x28`, its counter `+0x2C`, the cells `+0x30`; and `[0xD1E420]`,
/// which every function here tests.
#[derive(Clone, Debug, PartialEq)]
pub struct CellGrid {
    pub enabled: u32,
    pub span: f32,
    pub scale: f32,
    pub offset: f32,
    pub dwords: i32,
    pub period: i32,
    pub counter: i32,
    pub bytes: [u8; CELLS],
}

impl Default for CellGrid {
    /// The image's words: span, scale, offset, dwords 0, period 2, counter 0, every cell 0; `[0xD1E420]` 1.
    fn default() -> CellGrid {
        CellGrid { enabled: 1, span: 0.0, scale: 0.0, offset: 0.0, dwords: 0, period: 2, counter: 0, bytes: [0; CELLS] }
    }
}

/// MSVCR80's `floor` of an f32 widened to double (`0x407840`), then `_ftol2_sse` (`0x9EE780`, `cvttsd2si`: a NaN, an
/// infinity or a value outside the i32 range gives `0x80000000`).
pub fn floor_to_int(v: f32) -> i32 {
    let f = f64::from(v).floor();
    if f.is_finite() && f > -2147483649.0 && f < 2147483648.0 {
        f as i32
    } else {
        i32::MIN
    }
}

impl CellGrid {
    /// The start `0x5013CF..0x501445`: with `[0xD1E420]`, every cell 0 (`memset`), the span, the scale `32 / span`
    /// (`divss`), the offset `span · thousand` (`[0xDFDDC8]`), the dword count 0x100, the counter 0 and the period, 0
    /// when negative (`setl; sub; and`). Without it the grid is left as it is (`0x501447` calls `0x4D75A0`, not the
    /// grid's).
    pub fn start(&mut self, t: &GridTunables, thousand: f32) {
        self.enabled = t.enabled;
        if t.enabled == 0 {
            return;
        }
        self.bytes = [0; CELLS];
        self.span = t.span;
        self.scale = CELLS_PER_SIDE / t.span;
        self.offset = t.span * thousand;
        self.dwords = DECAY_DWORDS;
        self.counter = 0;
        self.period = if t.period < 0 { 0 } else { t.period };
    }

    /// One coordinate's index before the wrap: a negative or NaN coordinate takes the offset first (`comiss; jae`,
    /// `comiss; jb`), then `floor(f32(c · scale))`.
    fn axis(&self, c: f32) -> i32 {
        let c = if c >= 0.0 { c } else { self.offset + c };
        floor_to_int(c * self.scale)
    }

    /// The cell `0x4E0650` of `point` (x and z): `(ix & 31) << 5 | (iz & 31)`.
    pub fn cell(&self, point: [f32; 3]) -> u32 {
        let (ix, iz) = (self.axis(point[0]), self.axis(point[2]));
        ((ix as u32 & 31) << 5) | (iz as u32 & 31)
    }

    /// The nine cells `0x4E0550` around `point`: the centre, then `(x−1, z−1)`, `(x, z−1)`, `(x+1, z−1)`, `(x−1, z)`,
    /// `(x+1, z)`, `(x−1, z+1)`, `(x, z+1)`, `(x+1, z+1)`, each index wrapped `& 31` (`0x4E05D2..0x4E0643`).
    pub fn nine(&self, point: [f32; 3]) -> [u32; 9] {
        let (ix, iz) = (self.axis(point[0]), self.axis(point[2]));
        let c = |dx: i32, dz: i32| ((ix.wrapping_add(dx) as u32 & 31) << 5) | (iz.wrapping_add(dz) as u32 & 31);
        [c(0, 0), c(-1, -1), c(0, -1), c(1, -1), c(-1, 0), c(1, 0), c(-1, 1), c(0, 1), c(1, 1)]
    }

    /// One cell's add (`0x4E06E8..0x4E0710`): the byte plus `amount` (32-bit, wrapping), 0xFF from 0xFF up (`cmp; jl`,
    /// signed), 0 below 0 (`setl; sub; and`).
    fn add(&mut self, cell: u32, amount: i32) {
        let v = i32::from(self.bytes[cell as usize]).wrapping_add(amount);
        self.bytes[cell as usize] = if v >= 0xFF {
            0xFF
        } else if v < 0 {
            0
        } else {
            v as u8
        };
    }

    /// The raise `0x4E06E0`: the centre by `amount`, the eight around it by `amount >> 1` (`sar`).
    pub fn raise(&mut self, nine: &[u32; 9], amount: i32) {
        self.add(nine[0], amount);
        for &c in &nine[1..] {
            self.add(c, amount >> 1);
        }
    }

    /// The writer `0x028D2000` (`eax` = points, the count on the stack): with `[0xD1E420]` and a count above 0, each
    /// point's nine cells raised by [`WRITE_RAISE`].
    pub fn write(&mut self, points: &[[f32; 3]]) {
        if self.enabled == 0 {
            return;
        }
        for &p in points {
            let nine = self.nine(p);
            self.raise(&nine, WRITE_RAISE);
        }
    }

    /// The decay `0x4E0510`: the counter 0, then each of the first `dwords` dwords halved byte by byte (`sar 1`,
    /// `& 0x7F7F7F7F`). The start's 0x100 covers the grid; a count past it would run off the grid in the exe, an error
    /// here.
    pub fn decay(&mut self) -> Result<(), String> {
        self.counter = 0;
        if self.dwords > DECAY_DWORDS {
            return Err(format!("0x004E0520: [0xDCEC24] = {} dwords; the grid holds {DECAY_DWORDS}", self.dwords));
        }
        for d in 0..self.dwords.max(0) as usize {
            let w = u32::from_le_bytes([self.bytes[4 * d], self.bytes[4 * d + 1], self.bytes[4 * d + 2], self.bytes[4 * d + 3]]);
            self.bytes[4 * d..4 * d + 4].copy_from_slice(&decay_spawn_history(w).to_le_bytes());
        }
        Ok(())
    }

    /// The population tick's step `0x502547..0x50256F`, after [`TenHz::step`]: with `[0xD1E420]` and the 10 Hz counter
    /// moved this frame (`before` → `after`), the grid's counter + 1 and, at the period (`cmp; jl`, signed), the decay.
    pub fn tick(&mut self, before: u32, after: u32) -> Result<(), String> {
        if self.enabled == 0 || after == before {
            return Ok(());
        }
        self.counter = self.counter.wrapping_add(1);
        if self.counter >= self.period {
            self.decay()?;
        }
        Ok(())
    }

    /// The spawn's test `0x50B014..0x50B021`: the cell of `point` is taken (its byte is non-zero).
    pub fn blocked(&self, point: [f32; 3]) -> bool {
        self.bytes[self.cell(point) as usize] != 0
    }
}

/// The 10 Hz counter `0x4DF000`: the accumulator `[0x11766EC]`, the tick count `[0x11766E4]` and `[0x11766E8]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TenHz {
    pub acc: f32,
    pub ticks: u32,
    pub lagged: u32,
}

impl Default for TenHz {
    /// The image's words: all 0.
    fn default() -> TenHz {
        TenHz { acc: 0.0, ticks: 0, lagged: 0 }
    }
}

impl TenHz {
    /// `0x4DF000(xmm0 = dt)`: nothing when `0 >= dt` (`comiss; jae`: a NaN goes on). Else `x = (acc + dt) · 10`
    /// (`[0xB9C174]`), its floor by the SSE round trick (`± 2^23` add and subtract, then 1 off where the round went
    /// up: `cmpnless` against the sign), the ticks + `cvttss2si(floor)`, the accumulator less `floor · 0.1`
    /// (`[0xB92B58]`), and `[0x11766E8]` = the ticks − `ftol(floor(lag))` (`lag` = `[0xDFDDCC]`, −10.0 in the image
    /// and the captures).
    pub fn step(&mut self, dt: f32, lag: f32) {
        if 0.0 >= dt {
            return;
        }
        let acc = self.acc + dt;
        let x = acc * 10.0;
        let s = f32::from_bits(0x4B00_0000 | (x.to_bits() & 0x8000_0000));
        let sign = f32::from_bits(x.to_bits() & 0x8000_0000);
        let mut r = (x + s) - s;
        let up = r - x;
        // cmpnless: the 1.0 comes off unless `up <= sign` holds (so also when unordered)
        match up.partial_cmp(&sign) {
            Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal) => {}
            _ => r -= 1.0,
        }
        let whole = if r.is_finite() && r > -2147483649.0 && r < 2147483648.0 { r as i32 } else { i32::MIN };
        self.ticks = self.ticks.wrapping_add(whole as u32);
        self.acc = acc - r * f32::from_bits(0x3DCC_CCCD);
        self.lagged = self.ticks.wrapping_sub(floor_to_int(lag) as u32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started() -> CellGrid {
        let mut g = CellGrid::default();
        g.start(&GridTunables::IMAGE, 1000.0);
        g
    }

    /// Hand-worked at the image's span: a cell is 35.97 m; x 40 is cell column 1, z −1 wraps through the offset to the
    /// last row; NaN takes index 0x80000000, which wraps to 0.
    #[test]
    fn the_cell_wraps_negative_coordinates_through_the_offset() {
        let g = started();
        assert_eq!(g.cell([40.0, 0.0, 1.0]), 1 << 5);
        assert_eq!(g.cell([0.0, 0.0, -1.0]), floor_to_int((1151000.0f32 - 1.0) * g.scale) as u32 & 31);
        assert_eq!(g.cell([f32::NAN, 0.0, f32::NAN]), 0);
        assert_eq!(g.nine([40.0, 0.0, 1.0])[1], 31, "x−1, z−1 from (1, 0) wraps z to 31: (0 << 5) | 31");
    }

    #[test]
    fn the_raise_saturates_and_floors_at_zero() {
        let mut g = started();
        let nine = g.nine([40.0, 0.0, 40.0]);
        g.raise(&nine, 0x40);
        assert_eq!((g.bytes[nine[0] as usize], g.bytes[nine[1] as usize]), (0x40, 0x20));
        g.raise(&nine, 0x200);
        assert_eq!((g.bytes[nine[0] as usize], g.bytes[nine[8] as usize]), (0xFF, 0xFF));
        g.raise(&nine, -0x200);
        assert_eq!((g.bytes[nine[0] as usize], g.bytes[nine[8] as usize]), (0, 0));
    }

    #[test]
    fn the_tick_decays_at_the_period_only_when_the_counter_moved() {
        let mut g = started();
        g.bytes[0] = 0x80;
        for _ in 0..19 {
            g.tick(1, 2).unwrap();
        }
        g.tick(2, 2).unwrap();
        assert_eq!((g.counter, g.bytes[0]), (19, 0x80), "no move, no count");
        g.tick(2, 3).unwrap();
        assert_eq!((g.counter, g.bytes[0]), (0, 0x40), "the 20th move halves");
    }

    #[test]
    fn ten_hz_counts_whole_tenths_and_keeps_the_rest() {
        let mut t = TenHz::default();
        t.step(0.25, -10.0);
        assert_eq!(t.ticks, 2);
        assert_eq!(t.lagged, 12);
        t.step(0.0, -10.0);
        assert_eq!(t.ticks, 2, "dt 0 does nothing");
    }
}
