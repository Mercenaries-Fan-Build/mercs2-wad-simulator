//! The game's vertical ground query `FUN_004423A0(x, z, &h, &n)` and the table of terrain cells it
//! casts through (`0xE793A0`, 20 × 20 cells of 400 m, row = z), as the pc-v10 executable runs them.
//!
//! Source: the notes repo's
//! [`havok_contact/n11/raycast_spec.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n11/raycast_spec.md)
//! §1, the listings `n11/disasm/fn_4423A0_ground_query.asm`, `fn_442100_ground_cell_cast.asm` and
//! `fn_441EB0_cell_register.asm`.
//!
//! The query uses no broadphase, world ray cast, filter or collector: the point's cell, and on a miss
//! up to three neighbours, are each cast at with one vertical ray through the cell's root shape
//! ([`super::raycast`]), in the cell body's frame by its translation alone (`FUN_00442100`).
//!
//! A table entry is a cell, which is a body of a terrain owner (vtable `0xBAA0A0`): the owner's slot 72
//! (`FUN_00441EB0`, vtable `+0x120`) builds its bodies (`FUN_0041B0D0`), turns their physics on and then
//! stores each of its links in the slot its root shape's box gives (`FUN_00442030`); the owner's
//! destructor (`0x602E00`) stores 0 in each link's slot the same way. The table is cleared once, when
//! the owner class's first object is constructed (`0x66CEA2`: `memset(0xE793A0, 0, 0x640)`).

use super::raycast::{CastRay, RayInput, RayOutput, RayTrace};
use super::shape::{Aabb, RootShape};
use super::sse::{add, mul, sub};
use super::x87::{fadd, fmul, fsub, ld, st};

/// The cells along each side of the table.
pub const TABLE_SIDE: usize = 20;
/// `f32 [0xBEAE24]` = `0x3B23D70A` (0.0025, not exactly 1/400): a coordinate's cell scale (`0x4423A6`,
/// `0x442089`).
const CELL_SCALE: f32 = f32::from_bits(0x3B23_D70A);
/// The table's index of the cell whose floor index is 0.
const CELL_INDEX_BIAS: i32 = 10;
/// `FUN_00442030`'s slot bias: cx + 20·cz + 210 is the flat index of (cx + 10, cz + 10).
const SLOT_BIAS: i32 = 0xD2;
/// `f32 [0xBBB99C]` = 0.5 (`0x44248E`, `0x442071`).
const HALF: f32 = 0.5;
/// `f32 [0xBA874C]` = 400.0, a cell's side (`0x44249E`).
const CELL_SIDE: f32 = 400.0;
/// `f32 [0xDFDDC8]` = 1000.0 and `[0xBEAAF4]` = −1000.0: the ray's ends over and under the cell's
/// origin (`0x4421AB`, `0x4421C2`); `[0xD2D8BC]` = 2000.0, its length (`0x442260`).
const RAY_TOP: f32 = 1000.0;
const RAY_BOTTOM: f32 = -1000.0;
const RAY_LENGTH: f32 = 2000.0;

/// What `FUN_004423A0` returns and writes: AL, `*h` and `n[0..3]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroundAnswer {
    pub al: bool,
    pub h: f32,
    pub normal: [f32; 3],
}

impl GroundAnswer {
    /// The miss (`0x442791`..`0x4427C4`, `0x4427C5`..`0x4427FB`): AL 0, h = +0.0, n = (+0.0, f32
    /// `[0xB9B664]` 1.0, +0.0).
    pub const MISS: GroundAnswer = GroundAnswer { al: false, h: 0.0, normal: [0.0, 1.0, 0.0] };
}

/// `_ftol2_sse` (`0x9EE780`, its SSE2 path `cvttsd2si`) of a double: the truncation, or `0x80000000`
/// for a NaN and a value outside the i32 range.
fn ftol(v: f64) -> i32 {
    if v.is_nan() || v >= 2_147_483_648.0 || v < -2_147_483_648.0 {
        i32::MIN
    } else {
        v as i32
    }
}

/// `FUN_00407840` (`fld dword; fstp qword; call floor`, MSVCR80 `floor` `0xA73A62`) then `_ftol2_sse`.
fn floor_to_int(p: f32) -> i32 {
    ftol(ld(p).floor())
}

/// The table index of a coordinate (`0x4423A0`..`0x4423F3`): floor(F(v · 0.0025)) + 10, as the
/// unsigned word the exe compares with 19.
fn cell_index(v: f32) -> u32 {
    floor_to_int(mul(v, CELL_SCALE)).wrapping_add(CELL_INDEX_BIAS) as u32
}

/// The table at `0xE793A0`: the cell in each of its 400 slots, `None` for a NULL entry.
#[derive(Clone, Debug, PartialEq)]
pub struct CellTable<C> {
    slots: Vec<Option<C>>,
}

impl<C: Copy> Default for CellTable<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: Copy> CellTable<C> {
    /// The cleared table (`0x66CEA2`).
    pub fn new() -> CellTable<C> {
        CellTable { slots: vec![None; TABLE_SIDE * TABLE_SIDE] }
    }

    /// `FUN_00442030`'s slot of a cell whose root shape's box (`FUN_0041E6A0`, key `0xEEEEFFFF`, flag 1:
    /// the shape's getAabb under the body's transform, tolerance 0) is `aabb`: cx = floor(F(F(F(max.x +
    /// min.x)·0.5)·0.0025)), cz the same of z (SSE, `0x442065`..`0x4420CD`), the flat index cx + 20·cz +
    /// 210 (`0x4420D2`); `None` when it is above 399 unsigned (`cmp eax, 0x18F; ja`) — one test on the
    /// flat index, none per axis.
    pub fn slot_of(aabb: &Aabb) -> Option<usize> {
        let centre = |k: usize| mul(mul(add(aabb.max[k], aabb.min[k]), HALF), CELL_SCALE);
        let cz = floor_to_int(centre(2));
        let cx = floor_to_int(centre(0));
        let index = cx.wrapping_add(cz.wrapping_mul(TABLE_SIDE as i32)).wrapping_add(SLOT_BIAS) as u32;
        (index <= 0x18F).then_some(index as usize)
    }

    /// `FUN_00442030(value)` for a cell whose root shape's box is `aabb`: `value` (the cell, or `None`
    /// for the destructor's 0) stored in its slot. A box outside the table stores nothing.
    pub fn store(&mut self, aabb: &Aabb, value: Option<C>) {
        if let Some(s) = Self::slot_of(aabb) {
            self.slots[s] = value;
        }
    }

    /// The entry of slot `iz · 20 + ix`.
    pub fn at(&self, ix: usize, iz: usize) -> Option<C> {
        self.slots[iz * TABLE_SIDE + ix]
    }

    /// Every non-NULL entry, by slot.
    pub fn entries(&self) -> impl Iterator<Item = (usize, C)> + '_ {
        self.slots.iter().enumerate().filter_map(|(s, c)| c.map(|c| (s, c)))
    }
}

/// What a query did on its way: the cells it cast at, in order (`FUN_00442100`'s entries), and the
/// casts' [`RayTrace`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroundTrace<C> {
    pub cells: Vec<C>,
    pub ray: RayTrace,
}

/// `FUN_00442100(x, z, &h, &n)` on a cell whose root shape (`[[cell+0x34]+0x10]`, `FUN_0041D1C0` with the
/// key `0xEEEEFFFF`) is `root` and whose body's translation (`body+0x110`) is `origin`: one ray in the
/// body's frame by the translation alone, from (lx, 1000, lz) to (lx, −1000, lz) with lx = x − o.x and lz
/// = z − o.z (SSE), filterInfo 0, a fresh output ([`RayOutput::new`]); on a hit h = F(F(o.y −
/// F(fraction·2000)) + 1000) (SSE) and the hit's normal lanes 0..2.
pub fn cell_cast(root: &RootShape, origin: [f32; 3], x: f32, z: f32, trace: Option<&mut RayTrace>) -> Result<Option<(f32, [f32; 3])>, String> {
    let (lx, lz) = (sub(x, origin[0]), sub(z, origin[2]));
    let input = RayInput { from: [lx, RAY_TOP, lz, 0.0], to: [lx, RAY_BOTTOM, lz, 0.0], filter_info: 0, filter: None };
    let mut out = RayOutput::new();
    if !root.cast_ray_traced(&input, &mut out, trace)? {
        return Ok(None);
    }
    let h = add(sub(origin[1], mul(out.hit_fraction, RAY_LENGTH)), RAY_TOP);
    Ok(Some((h, [out.normal[0], out.normal[1], out.normal[2]])))
}

/// `f32 [0xBEAC8C]` = −4096.0: the height `FUN_00442290` takes for a point the ground query misses (`0x4422CD`).
const NO_GROUND_HEIGHT: f32 = -4096.0;

/// What `FUN_00442290` returns and writes: AL, `*height` and `*state`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceAnswer {
    pub al: bool,
    pub height: f32,
    /// `*state`: [`SURFACE_GROUND`], [`SURFACE_WATER`] or [`SURFACE_NONE`].
    pub state: u32,
}

/// `*state` of `FUN_00442290` when the answer is the ground's height (`0x442353`).
pub const SURFACE_GROUND: u32 = 0;
/// `*state` when the answer is the water's height (`0x44231F`).
pub const SURFACE_WATER: u32 = 1;
/// `*state` when neither answers (`0x442374`): AL 0 and height +0.0.
pub const SURFACE_NONE: u32 = 2;

/// The waterline query `FUN_00480440(point, flag)` as [`surface_state`] asks it: `(wet, height)`.
pub type WaterQuery<'a> = dyn FnMut([f32; 3], u8) -> Result<(bool, Option<f32>), String> + 'a;

/// `FUN_00442290(x, z, &height, &state)` (cdecl, AL; `FUN_00439C60` calls it): the surface under (x, z), the ground or
/// the water. `ground(x, z)` is the ground query `FUN_004423A0` ([`ground_query`]); a miss takes −4096.0
/// ([`NO_GROUND_HEIGHT`]) for the ground's height. `water(point, flag)` is the waterline query `FUN_00480440`
/// (`mercs2_water`'s `Waterline::query_480440`, `(wet, height)`) at (x, ground height, z) with flag 0, its height the value the exe
/// reads back from the argument slot it hands the query (`0x4422FD`..`0x442304`). The water answers (state 1) when the
/// query is wet and the ground missed or the water is strictly above it (`0x442316`); else the ground (state 0) when it
/// hit and the query is dry or the ground is strictly above the water (`0x44234A`); else state 2, AL 0, height +0.0. A
/// NaN height is never above the other.
pub fn surface_state(
    ground: &mut dyn FnMut(f32, f32) -> Result<GroundAnswer, String>,
    water: &mut WaterQuery,
    x: f32,
    z: f32,
) -> Result<SurfaceAnswer, String> {
    let g = ground(x, z)?;
    let h = if g.al { g.h } else { NO_GROUND_HEIGHT };
    let w = match water([x, h, z], 0)? {
        (true, Some(w)) => Some(w),
        (true, None) => return Err("0x4422FD: the waterline query answered true without its height".to_string()),
        (false, _) => None,
    };
    if let Some(w) = w {
        if !g.al || w > h {
            return Ok(SurfaceAnswer { al: true, height: w, state: SURFACE_WATER });
        }
    }
    if g.al && w.is_none_or(|w| h > w) {
        return Ok(SurfaceAnswer { al: true, height: h, state: SURFACE_GROUND });
    }
    Ok(SurfaceAnswer { al: false, height: 0.0, state: SURFACE_NONE })
}

/// `FUN_004423A0(x, z, &h, &n)` on `table`, `cell` giving a cell's root shape and its body's
/// translation (`FUN_00442100`'s two reads):
///
/// 1. the point's cell (cx, cz) ([`cell_index`]); outside 0..19 on either axis (unsigned), the miss;
/// 2. a non-NULL entry is cast at; a hit answers;
/// 3. otherwise the neighbours (`0x442483`..`0x442790`): dx = F(x − (icx + 0.5)·400) (x87, icx = cx −
///    10), dz the same; first across the axis the point is farther from the centre on (|dx| > |dz|,
///    ties and NaN to z), then across the other, each by the sign of its d (`0 > d`: −1, else +1), then
///    the diagonal only when neither step left the table; each step whose moved coordinate is in
///    0..19 and whose entry is non-NULL is cast at, and the first hit answers;
/// 4. the miss, [`GroundAnswer::MISS`].
pub fn ground_query<'a, C: Copy>(
    table: &CellTable<C>,
    cell: &dyn Fn(C) -> Result<(&'a RootShape, [f32; 3]), String>,
    x: f32,
    z: f32,
    mut trace: Option<&mut GroundTrace<C>>,
) -> Result<GroundAnswer, String> {
    let (cx, cz) = (cell_index(x), cell_index(z));
    if cx > 19 || cz > 19 {
        return Ok(GroundAnswer::MISS);
    }
    let cast = |ix: i32, iz: i32, trace: &mut Option<&mut GroundTrace<C>>| -> Result<Option<GroundAnswer>, String> {
        let Some(c) = table.at(ix as usize, iz as usize) else { return Ok(None) };
        let ray = match trace.as_deref_mut() {
            Some(t) => {
                t.cells.push(c);
                Some(&mut t.ray)
            }
            None => None,
        };
        let (root, origin) = cell(c)?;
        Ok(cell_cast(root, origin, x, z, ray)?.map(|(h, normal)| GroundAnswer { al: true, h, normal }))
    };
    let (cx, cz) = (cx as i32, cz as i32);
    if let Some(hit) = cast(cx, cz, &mut trace)? {
        return Ok(hit);
    }
    let away = |v: f32, i: i32| st(fsub(ld(v), fmul(fadd(f64::from(i - CELL_INDEX_BIAS), ld(HALF)), ld(CELL_SIDE))));
    let (dx, dz) = (away(x, cx), away(z, cz));
    let x_major = dx.abs() > dz.abs();
    let sign = |d: f32| if 0.0 > d { -1 } else { 1 };
    let (sx, sz) = (sign(dx), sign(dz));
    let outside = |v: i32| !(0..TABLE_SIDE as i32).contains(&v);
    let steps = if x_major { [(cx + sx, cz, cx + sx), (cx, cz + sz, cz + sz)] } else { [(cx, cz + sz, cz + sz), (cx + sx, cz, cx + sx)] };
    let mut left = [false; 2];
    for (k, (ix, iz, moved)) in steps.into_iter().enumerate() {
        left[k] = outside(moved);
        if !left[k] {
            if let Some(hit) = cast(ix, iz, &mut trace)? {
                return Ok(hit);
            }
        }
    }
    if !left[0] && !left[1] {
        if let Some(hit) = cast(cx + sx, cz + sz, &mut trace)? {
            return Ok(hit);
        }
    }
    Ok(GroundAnswer::MISS)
}
