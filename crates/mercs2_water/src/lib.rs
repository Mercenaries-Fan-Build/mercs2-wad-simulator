//! `mercs2_water` — Water: the engine-owned water *mechanism*.
//!
//! **Code map:** [`docs/reverse_engineer/water_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/water_code_map.md) (the sky/decal/water PC code maps), with
//! `docs/watermap_format.md` for the static watermap layout and `vehicle_code_map.md` §3/§5 for the
//! boat buoyancy tunables. **Scope:** the water-and-swimming scope
//! ([[water-and-swimming-scope]]).
//!
//! This crate implements the parts of the water system the **engine owns as compiled logic**, not the
//! render pass:
//!
//! - [`watermap`] — the static watermap ([`Watermap`], type `0x4D7D30C4`): a height field + wet mask
//!   over a 257×257 / 32 m grid, with the world XZ → wet/height query (`FUN_00480440`'s engine-owned
//!   job, code map §4/§5).
//! - [`waterline`] — the executable's waterline query ([`Waterline`]): `FUN_00481710`'s bilinear static
//!   height, the 20 global wave records `FUN_00480AF0` builds, the sine table `0xCF2900`, the ripple
//!   list at `0xD6AF14` ([`Ripples`]), and the queries `FUN_004803A0` and `FUN_00480440` (flags 1 and 0),
//!   in the listing's `f32` operation order.
//! - [`swim`] — the TPS character swim-state FSM ([`SwimState`] / [`Swimmer`]), depth-driven off the
//!   swimmer's waterline query (`FUN_004284A0`: `FUN_00480440` with flag 0). Thresholds are
//!   gameplay-derived (the executable's HumanPhysics holds none) — see [`swim`].
//! - [`zone`] — the [`AiWaterZone`] reflection component (`0xdf6533de`), the AI water-type tag.
//!
//! At the root, [`WaterWorld`] bundles what is world-global (the loaded [`Watermap`] + the
//! [`SwimConfig`]) and drives the per-fixed-step swim update over the ECS `World`; per-entity water
//! state lives on the [`Swimmer`] component. A floating rigid body's buoyancy is the game's buoyancy
//! action (`mercs2_physics::hkp::buoyancy`), which asks [`Waterline`]'s two queries.
//!
//! **Render seam.** [`grid::build_grid`] is the CPU side of that seam: the projected grid's
//! `SubDivParams` and `WakeWorldUV` (`FUN_00486390`), with [`Watermap::static_maps`] (the HeightMap and
//! ClipMap), [`Watermap::height_scaling_params`] and [`WaveTable::vs_block`] (the vertex shaders'
//! constants). `mercs2_engine`'s water render node consumes them; no GPU or `wgpu` dependency exists
//! here.
//!
//! **Deliberately NOT built (data / render-time / confirm-live per the code map):**
//! - The **water render pass** (wake→occlusion→reflection→surface, the ping-pong `pHeightS`/`pNormalS`/
//!   `pFoamMas` sim RTs, the reflection mirror-matrix, `PgWater*` shaders, `OWater::LOD` tessellation
//!   banding) — code map §1–§3. That is the seam handled against `mercs2_engine`, which takes the wave
//!   records from [`WaveTable`] and the time from [`WaterWorld::waterline`].
//! - The **exact `FUN_00480440` return packing** (height-vs-boolean) — a SecuROM-island thunk, code map
//!   §5 confirm-live; we expose both facts ([`watermap::WaterSample`]) and let the caller pick.
//! - **`AiWaterZoneEnum` member names** — the table exists but is not itemised (ai_code_map §4); the
//!   zone value is carried raw.
//! - Motion-blur — the code map notes it is **ABSENT on PC**; nothing here fabricates it.

pub mod grid;
pub mod swim;
pub mod waterline;
pub mod watermap;
pub mod zone;

pub use swim::{update_swim_state, Swimmer};
/// The swim FSM re-exported from its home in `mercs2_core::swim`. It moved there so `mercs2_player`'s
/// on-foot controller can share the classification without a leaf→leaf edge; this re-export keeps
/// `mercs2_water::{SwimState, SwimConfig}` working for existing consumers.
pub use mercs2_core::{SwimConfig, SwimState};
pub use waterline::{Ripple, Ripples, WaveRecord, WaveTable, Waterline, X87Pc};
pub use watermap::{
    StaticMaps, Watermap, WaterSample, WatermapError, CELL_SIZE_M, GRID_DIM, HEIGHT_MIN_M, OPEN_WATER_SURFACE_M,
    WATERMAP_HASH,
};
pub use zone::{AiWaterZone, AI_WATER_ZONE_HASH, AI_WATER_ZONE_STRIDE};

use mercs2_core::World;

/// The host-owned water mechanism: the loaded static [`Watermap`] + the swim [`SwimConfig`]. This is
/// the world-global water state the sim holds — the analogue of `mercs2_ai::AiWorld`. Per-entity water
/// state ([`Swimmer`], [`Buoyancy`]) lives on ECS components in the `World`; this bundles what is
/// world-global and drives the per-entity swim update each fixed step.
///
/// Idles until a watermap is loaded and water-capable entities exist (the same data-driven idling the
/// AI/vehicle systems use — no watermap ⇒ [`tick`](Self::tick) is a no-op).
#[derive(Default)]
pub struct WaterWorld {
    /// The loaded static watermap (`None` until a world with water is streamed in).
    pub watermap: Option<Watermap>,
    /// Swim-FSM thresholds (gameplay-derived defaults; see [`swim`]).
    pub swim_config: SwimConfig,
    /// The ripple list at `0xD6AF14` (the flag-0 term of the waterline query). Its writers are the
    /// water-contact and wake code of the bodies that disturb the water ([`Ripples::add`]).
    pub ripples: Ripples,
    /// The executable's water clock `[0x11759FC]`: zero at start, and `FUN_00466B80(.., dt)` adds its
    /// `dt` to it (`0x466BBA`). Advanced by [`advance_waterline_clock`](Self::advance_waterline_clock).
    waterline_clock: f32,
    /// The water object's time `[[0xD6AF80] + 0xCA0]`, which the waterline queries read: the clock as
    /// `FUN_004861F0` last stored it.
    waterline_time: f32,
}

impl WaterWorld {
    pub fn new() -> Self {
        WaterWorld::default()
    }

    /// Load (or replace) the static watermap.
    pub fn set_watermap(&mut self, watermap: Watermap) {
        self.watermap = Some(watermap);
    }

    /// `FUN_00466B80`'s clock step (`0x466BAA..0x466BD1`): `[0x11759FC] += dt` as a float add, and with
    /// the water object and the watermap both present the sum is stored as the water object's time
    /// (`FUN_004861F0`, `+0xCA0`); then, at `0x466BE0`, the ripple list drops the elements whose life is
    /// over ([`Ripples::expire`] on the clock). The caller supplies `dt` and the place in the frame: in
    /// the executable it is the float the frame job `0xE4FBF71F` (`FUN_0046A2F0`) receives.
    pub fn advance_waterline_clock(&mut self, dt: f32) {
        self.waterline_clock += dt;
        if self.watermap.is_some() {
            self.waterline_time = self.waterline_clock;
        }
        self.ripples.expire(self.waterline_clock);
    }

    /// The executable's water clock `[0x11759FC]`: the `t0` of a ripple added now.
    pub fn waterline_clock(&self) -> f32 {
        self.waterline_clock
    }

    /// The executable's waterline query (`FUN_004803A0`, `FUN_00480440`) over the loaded watermap, the
    /// global wave records, the ripple list and the water object's time. The water object exists
    /// whenever a watermap is loaded (the watermap's loader calls `FUN_00480290` at `0x48151D`), so the
    /// wave terms are on. The queries it answers run on the main thread (x87 precision 53): the swimmer's
    /// is HumanPhysics `FUN_004284A0`, whose step the main thread drains from ring `0xFF4650`.
    pub fn waterline(&self) -> Waterline<'_> {
        Waterline {
            watermap: self.watermap.as_ref(),
            waves: WaveTable::shared(),
            waves_on: true,
            time: self.waterline_time,
            ripples: &self.ripples,
            pc: X87Pc::Bits53,
        }
    }

    /// The water at a world XZ — `None` until a watermap is loaded. Over water, the surface height is
    /// the swimmer's: `FUN_00480440` with flag 0 (static height, wave records, ripples) from below the
    /// surface; a dry cell keeps the watermap's sentinel.
    pub fn sample(&self, x: f32, z: f32) -> Option<WaterSample> {
        self.watermap.as_ref().map(|w| {
            let mut s = w.sample(x, z);
            if s.is_water {
                let (_, h) = self.waterline().query_480440([x, BELOW_ANY_SURFACE, z], 0);
                s.surface_height = h.expect("FUN_00480440 writes the height of a wet point under the surface");
            }
            s
        })
    }

    /// Is this world XZ over water? (`false` with no watermap.)
    pub fn is_water(&self, x: f32, z: f32) -> bool {
        self.watermap.as_ref().is_some_and(|w| w.is_water(x, z))
    }

    /// Water-surface height at this XZ where it is water (`None` over land / no watermap): the
    /// swimmer's flag-0 waterline (see [`sample`](Self::sample)).
    pub fn water_surface_height(&self, x: f32, z: f32) -> Option<f32> {
        self.sample(x, z).filter(|s| s.is_water).map(|s| s.surface_height)
    }

    /// Per-fixed-step water update: advance every [`Swimmer`]'s FSM against its waterline
    /// (`FUN_004284A0`'s flag-0 query at its position). No-op until a watermap is loaded. Returns the
    /// number of swimmers updated.
    pub fn tick(&mut self, world: &mut World, _dt: f32) -> usize {
        if self.watermap.is_none() {
            return 0;
        }
        update_swim_state(world, &self.waterline(), &self.swim_config)
    }
}

/// A height under every water surface of the map (the lowest Layer-0 height is −50 m): a query point
/// there gets the full surface height back (`FUN_00480440` returns true with `*out` written).
const BELOW_ANY_SURFACE: f32 = -1000.0;

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_core::glam::Vec3;
    use mercs2_core::Transform;

    /// Before a watermap is loaded, every query is empty and `tick` is a no-op (data-driven idle).
    #[test]
    fn idles_without_a_watermap() {
        let mut world = World::new();
        let e = world.spawn((Swimmer::new(), Transform::from_translation(Vec3::new(0.0, -5.0, 0.0))));
        let mut ww = WaterWorld::new();
        assert!(!ww.is_water(0.0, 0.0));
        assert_eq!(ww.sample(0.0, 0.0), None);
        assert_eq!(ww.water_surface_height(0.0, 0.0), None);
        assert_eq!(ww.tick(&mut world, 0.0), 0);
        assert_eq!(world.get::<&Swimmer>(e).unwrap().state, SwimState::OnLand);
    }

    /// End-to-end: load a wet watermap, and `tick` drives a submerged character into the Submerged
    /// state while the water query reports the surface height.
    #[test]
    fn loaded_watermap_drives_swim_and_query() {
        let mut world = World::new();
        let e = world.spawn((
            Swimmer::new(),
            Transform::from_translation(Vec3::new(0.0, -50.0, 0.0)),
        ));
        let mut ww = WaterWorld::new();
        ww.set_watermap(Watermap::uniform(GRID_DIM, CELL_SIZE_M, OPEN_WATER_SURFACE_M, true));

        // The character's feet at -50 sit 14 m under the -36 m open-water surface → deeply submerged.
        assert_eq!(ww.tick(&mut world, 0.0), 1);
        assert_eq!(world.get::<&Swimmer>(e).unwrap().state, SwimState::Submerged);
        assert!(ww.is_water(0.0, 0.0));
        // The surface is the swimmer's waterline: the static −36 m plus the wave records at the water
        // time (here 0) and the ripples (none), as `FUN_00480440` with flag 0 answers from below.
        let (under, h) = ww.waterline().query_480440([0.0, -1000.0, 0.0], 0);
        assert!(under);
        assert_eq!(ww.water_surface_height(0.0, 0.0), h);
        assert!((h.unwrap() - OPEN_WATER_SURFACE_M).abs() <= WaveTable::shared().offset, "within the amplitude sum of −36 m");
    }

    /// A ripple added under the swimmer's position is in the surface the world reports, and the clock
    /// step drops it once its life is over (`FUN_00466B80`: `0x466BBA` then `0x466BE0`).
    #[test]
    fn ripples_join_the_surface_and_expire_with_the_clock() {
        let mut ww = WaterWorld::new();
        ww.set_watermap(Watermap::uniform(GRID_DIM, CELL_SIZE_M, OPEN_WATER_SURFACE_M, true));
        ww.advance_waterline_clock(1.0);
        let before = ww.water_surface_height(0.0, 0.0).unwrap();
        ww.ripples.list.push(Ripple { x: 1.0, y: -36.0, z: 0.0, t0: 0.5, amplitude: 0.3, speed: 4.0, life: 4.0 });
        let with = ww.water_surface_height(0.0, 0.0).unwrap();
        assert_eq!(with, ww.ripples.sum(0.0, 0.0, 1.0, X87Pc::Bits53) + before);
        assert_ne!(with, before);
        ww.advance_waterline_clock(3.5);
        assert_eq!(ww.ripples.list.len(), 0, "age 4.0 ≥ life 4.0");
    }
}
