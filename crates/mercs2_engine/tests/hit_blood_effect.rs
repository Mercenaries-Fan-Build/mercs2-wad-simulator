//! The effect a body hit starts, `global_impact_blood` (template `global_particle_impact_blood`, effect `0xD0187C80`), plays in the
//! sim as its shipped bytes say (HANDOVER_FXLOOK_2 section 1).
//!
//! What the bytes say, read by `fx_probe global_impact_blood`: two emitters, each a burst (`rate` 360 for 2 frames of 60 Hz, 0 from
//! frame 3), `life` 0.08 s, `speed` 5 +- 3.5 m/s, `size` 0.03 / 0.021 m, one `TEXT` frame (`0xE93145B6`, a 16 x 16 white soft dot of
//! the `vfx` atlas), `COLR` grey (195 and 120, alpha 165 fading to 0 over the last third of the life), the sign of the `COLR` binary16
//! positive (an alpha sprite), gravity 10 m/s^2 and drag. So the hit sprays a few dozen grey dots 3 cm wide that live a tenth of a second
//! and reach half a metre; at a frame time of 0.12 s the same burst is one frame of sprites, no higher.
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root `.mercs2-local.toml`, and fails when it is
//! absent.

use glam::{Quat, Vec3};
use mercs2_engine::fx_sim::{EffectSim, Starter};
use mercs2_engine::game_world::{load_effect, load_fx_atlas};
use mercs2_engine::wad;
use mercs2_formats::fxdict::FxRect;
use mercs2_formats::hash::pandemic_hash_m2;
use std::collections::HashMap;

const BLOOD_FRAME: u32 = 0xE931_45B6;

fn open_vz_wad() -> wad::Wad {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    wad::open(path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display()))).unwrap_or_else(|e| panic!("open {}: {e}", path.display()))
}

#[test]
fn the_blood_effect_is_a_short_grey_spray_of_small_dots() {
    let mut w = open_vz_wad();
    let (atlas, rects) = load_fx_atlas(&mut w).expect("the atlas");
    let rects: HashMap<u32, FxRect> = rects.into_iter().map(|r| (r.key, r)).collect();
    let frame = rects.get(&BLOOD_FRAME).unwrap_or_else(|| panic!("the fxdict holds the blood sprite's frame 0x{BLOOD_FRAME:08X}"));
    assert_eq!((frame.w * atlas.width as f32, frame.h * atlas.height as f32), (16.0, 16.0), "a 16 x 16 pixel frame");

    let fx = load_effect(&mut w, pandemic_hash_m2("global_impact_blood")).expect("parse").expect("the effect loads");
    assert_eq!(fx.emitters.len(), 2);
    for e in &fx.emitters {
        assert_eq!(e.particle.text.frames, [BLOOD_FRAME]);
        let grey = |k: &mercs2_formats::fxdict::ColrKey| k.rgba[0] == k.rgba[1] && k.rgba[1] == k.rgba[2];
        assert!(e.particle.colr.keys.iter().all(grey), "every COLR key is grey");
        assert!(e.particle.colr.keys.iter().all(|k| k.half_bits == 0x3C00), "binary16 +1.0: an alpha sprite, not additive");
    }
    assert_eq!(fx.emitters[0].particle.colr.keys[0].rgba, [0xC3, 0xC3, 0xC3, 0xA5]);
    assert_eq!(fx.emitters[1].particle.colr.keys[0].rgba, [0x78, 0x78, 0x78, 0xA5]);

    // The burst at frame times from 60 Hz to 8 Hz: the spray stays within 0.7 m, its sprites 5 cm, and it is gone within 0.2 s.
    for dt in [1.0f32 / 60.0, 1.0 / 30.0, 0.05, 0.08, 0.12] {
        let mut sim = EffectSim::new(&fx, &rects, Starter { duration: 10.0, per_metre: 0.0 }, Vec3::ZERO, Quat::IDENTITY, 7).expect("runs");
        let (mut highest, mut biggest, mut last_seen) = (f32::MIN, 0.0f32, 0.0f32);
        for _ in 0..90 {
            sim.step(dt);
            sim.sprites(Vec3::X, Vec3::Y, Vec3::Z, |s| {
                highest = highest.max(s.pos[1]);
                biggest = biggest.max(s.size);
                last_seen = sim.time();
            });
        }
        println!("dt {dt:.4}: highest sprite {highest:.2} m, biggest {biggest:.3} m, last seen at {last_seen:.2} s");
        assert!(highest < 0.7, "dt {dt}: the spray reaches {highest} m");
        assert!(biggest < 0.05, "dt {dt}: a sprite is {biggest} m");
        assert!(last_seen < 0.2 + dt, "dt {dt}: sprites seen until {last_seen} s");
    }
}
