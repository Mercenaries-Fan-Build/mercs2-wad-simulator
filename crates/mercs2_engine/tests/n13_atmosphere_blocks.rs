//! Gates of `mercs2_engine::atmosphere_regions`'s per-frame derive (`FUN_004654D0`) and constant blocks
//! (`FUN_00465630`), and of its blend (`FUN_004EB2C0`), against the five v1.0 captures, bit for bit.
//! Table `gate_data/n13_atmosphere/A_capture.tsv` (format: `n13_atmosphere/mod.rs`), whose generator
//! requires the section's Python transcription to reproduce every captured value first. NG is
//! mid-blend: its slots and derived fields are one and two frames behind its live L.

mod n13_atmosphere;

use mercs2_engine::atmosphere_regions::{atmosphere_data, derive, lerp, light_block, Derived, ShadowRange};
use mercs2_formats::atmosphere::Atmosphere;
use n13_atmosphere::{f, f4, Table, CAPTURES};

/// The lerp t that built `slot`: `None` when it was the live L.
fn slot_t(t: &Table, cap: &str, slot: &str) -> Option<f32> {
    match t.raw(cap, "t", slot)[0].as_str() {
        "live" => None,
        _ => Some(f32::from_bits(t.words(cap, "t", slot)[0])),
    }
}

/// The look as the live params hold it (atmosphere spec A.1 offsets).
fn from_l(l: &[u32]) -> Atmosphere {
    let mut a = Atmosphere::default();
    a.time = f(l, 0x10);
    a.time_speed = f(l, 0x14);
    a.light_angle = f(l, 0x18);
    a.light_multiplier = f4(l, 0x50);
    a.ambient_color = f4(l, 0x70);
    a.ambient_cube = std::array::from_fn(|k| f4(l, 0x80 + 16 * k));
    a.light_intensity = f(l, 0xE0);
    a.rim_color = f4(l, 0x110);
    a.scatter.henyey_greenstein = f(l, 0x120);
    a.scatter.turbinity = f(l, 0x124);
    a.scatter.inscattering = f(l, 0x128);
    a.scatter.extinction = f(l, 0x12C);
    a.scatter.beta_ray = f(l, 0x130);
    a.scatter.beta_mie = f(l, 0x134);
    a.atmosphere_limit = f(l, 0x138);
    a.atmosphere_force = f(l, 0x13C);
    a.haze_limit = f(l, 0x140);
    a.haze_force = f(l, 0x144);
    a
}

/// `base` with the 47 floats the blend carries taken from a from/to buffer (record at `+0x10`).
fn with_buffer(base: &Atmosphere, b: &[u32]) -> Atmosphere {
    let mut a = base.clone();
    a.light_multiplier = f4(b, 0x18);
    a.light_intensity = f(b, 0x28);
    a.ambient_color = f4(b, 0x300);
    a.ambient_cube = std::array::from_fn(|k| f4(b, 0x310 + 16 * k));
    a.rim_color = f4(b, 0x370);
    a.scatter.henyey_greenstein = f(b, 0x84);
    a.scatter.turbinity = f(b, 0x88);
    a.scatter.inscattering = f(b, 0x8C);
    a.scatter.extinction = f(b, 0x90);
    a.scatter.beta_ray = f(b, 0x94);
    a.scatter.beta_mie = f(b, 0x98);
    a.atmosphere_limit = f(b, 0x9C);
    a.atmosphere_force = f(b, 0xA0);
    a.haze_limit = f(b, 0xA4);
    a.haze_force = f(b, 0xA8);
    a
}

/// The 47 blended floats of a look, in `L` order.
fn blended(a: &Atmosphere) -> Vec<f32> {
    let mut v: Vec<f32> = a.light_multiplier.to_vec();
    v.extend(a.ambient_color);
    a.ambient_cube.iter().for_each(|c| v.extend(c));
    v.push(a.light_intensity);
    v.extend(a.rim_color);
    let s = &a.scatter;
    v.extend([s.henyey_greenstein, s.turbinity, s.inscattering, s.extinction, s.beta_ray, s.beta_mie]);
    v.extend([a.atmosphere_limit, a.atmosphere_force, a.haze_limit, a.haze_force]);
    v
}

fn blended_l(l: &[u32]) -> Vec<f32> {
    blended(&from_l(l))
}

/// The look that built `slot`: the live L, or the blend of the capture's buffers at the slot's t.
fn look(t: &Table, cap: &str, slot: &str) -> Atmosphere {
    let live = from_l(&t.words(cap, "L", ""));
    match slot_t(t, cap, slot) {
        None => live,
        Some(at) => lerp(&with_buffer(&live, &t.words(cap, "from", "")), &with_buffer(&live, &t.words(cap, "to", "")), at),
    }
}

fn shadow_range(t: &Table, cap: &str) -> ShadowRange {
    let v: Vec<f32> = t.words(cap, "V", "").into_iter().map(f32::from_bits).collect();
    ShadowRange { near: v[0], end: v[1], lengths: [v[2], v[3], v[4], v[5]] }
}

/// The derived fields as words in `L` order (`+0x20`, `+0x30`, `+0x40`, `+0xF0`, `+0x148..+0x174`,
/// `+0x1A8`, `+0x1AC`) and their offsets.
fn derived_words(d: &Derived) -> Vec<(usize, u32)> {
    let mut out = Vec::new();
    for (base, v) in [(0x20, d.sun), (0x30, d.shadow_sun), (0x40, d.sun_colour), (0xF0, d.aux)] {
        out.extend(v.iter().enumerate().map(|(i, x)| (base + 4 * i, x.to_bits())));
    }
    for (base, v) in [(0x148, d.beta_ray), (0x154, d.beta_ray_dash), (0x160, d.beta_mie), (0x16C, d.beta_mie_dash)] {
        out.extend(v.iter().enumerate().map(|(i, x)| (base + 4 * i, x.to_bits())));
    }
    out.push((0x1A8, d.zenith.to_bits()));
    out.push((0x1AC, d.azimuth.to_bits()));
    out
}

/// The words of `slot`'s two blocks that the look and the derive differ from, as `(block, index)`.
fn block_misses(t: &Table, cap: &str, slot: &str, a: &Atmosphere) -> Vec<(&'static str, usize)> {
    let d = derive(a);
    let atmo: Vec<u32> = atmosphere_data(a, &d).iter().flatten().map(|x| x.to_bits()).collect();
    let light: Vec<u32> = light_block(a, &d, &shadow_range(t, cap)).iter().flatten().map(|x| x.to_bits()).collect();
    let mut miss = Vec::new();
    for (name, got, want) in [("atmo", atmo, t.words(cap, "atmo", slot)), ("light", light, t.words(cap, "light", slot))] {
        assert_eq!(got.len(), want.len(), "{cap} slot {slot} {name}");
        miss.extend(got.iter().zip(&want).enumerate().filter(|(_, (g, w))| g != w).map(|(i, _)| (name, i)));
    }
    miss
}

/// Gate A2: the derived fields of every capture, bit for bit: the settled captures' from their live L,
/// NG's (one frame behind) from the look of its slot 17.
#[test]
fn the_derive_equals_the_captures() {
    let t = Table::load();
    let mut compared = 0;
    for cap in CAPTURES {
        let l = t.words(cap, "L", "");
        for (off, got) in derived_words(&derive(&look(&t, cap, "17"))) {
            assert_eq!(got, l[off / 4], "{cap} L+0x{off:03X}: got {} want {}", f32::from_bits(got), f32::from_bits(l[off / 4]));
            compared += 1;
        }
    }
    assert_eq!(compared, 5 * 30);
}

/// Gate A3: atmosphereData and globalLightData rows 0–10 of both ring slots of every capture.
#[test]
fn the_blocks_equal_the_captures() {
    let t = Table::load();
    let mut compared = 0;
    for cap in CAPTURES {
        for slot in ["1", "17"] {
            let miss = block_misses(&t, cap, slot, &look(&t, cap, slot));
            assert!(miss.is_empty(), "{cap} slot {slot}: {miss:?}");
            compared += 28 + 44;
        }
    }
    assert_eq!(compared, 5 * 2 * 72);
}

/// The shadow range from the near plane and the shadow base distance the world script sets, 10
/// (`vz/xQ!L.lua:582`; `[0xDFC2F8]+0x2BC0` reads 10 in all five captures, gate_CD), equals every
/// capture's view 1: near, end and the four lengths, bit for bit.
#[test]
fn the_shadow_range_equals_the_captures() {
    let t = Table::load();
    for cap in CAPTURES {
        let want = shadow_range(&t, cap);
        assert_eq!(ShadowRange::from_base(want.near, 10.0), want, "{cap}");
    }
}

/// Gate A1: NG's live L is the blend of its buffers at t0, all 47 floats.
#[test]
fn the_blend_equals_the_live_look() {
    let t = Table::load();
    let live = from_l(&t.words("NG", "L", ""));
    let t0 = f32::from_bits(t.words("NG", "t0", "")[0]);
    let got = lerp(&with_buffer(&live, &t.words("NG", "from", "")), &with_buffer(&live, &t.words("NG", "to", "")), t0);
    let (got, want) = (blended(&got), blended_l(&t.words("NG", "L", "")));
    assert_eq!(got.len(), 47);
    for (i, (g, w)) in got.iter().zip(&want).enumerate() {
        assert_eq!(g.to_bits(), w.to_bits(), "blended float {i}: got {g} want {w}");
    }
    // The settled captures have finished their blend: from = to = the live L.
    for cap in ["CL", "MM", "WI", "MN"] {
        let live = from_l(&t.words(cap, "L", ""));
        assert_eq!(blended(&with_buffer(&live, &t.words(cap, "to", ""))), blended(&live), "{cap}");
    }
}

/// Gate A0 (operation order): the record reader turns a packed colour into floats as
/// `(byte · [0xBAC8BC]) · multiplier` (`FUN_004EAEA0`, then `FUN_004ED6F0`), the constant being f32 1/255
/// — every colour of every capture's to-buffer (`+0x300..+0x37C`) against its packed word and
/// multiplier in the record copy at `+0x10` — and both `(byte / 255) · multiplier` and
/// `byte · (multiplier / 255)` miss.
#[test]
fn the_record_colours_are_byte_times_one_255th_times_the_multiplier() {
    let t = Table::load();
    // (record offset of the packed word, its multiplier's, buffer offset of the floats)
    let mut colours = vec![(0x34, 0x38, 0x300), (0x6C, 0x70, 0x370)];
    colours.extend((0..6).map(|k| (0x3C + 8 * k, 0x40 + 8 * k, 0x310 + 16 * k)));
    let (mut compared, mut divide_misses, mut scale_misses) = (0, 0, 0);
    for cap in CAPTURES {
        let b = t.words(cap, "to", "");
        for &(word, mult, floats) in &colours {
            let m = f(&b, 0x10 + mult);
            let got = mercs2_formats::atmosphere_base::colour(b[(0x10 + word) / 4], m);
            for (i, &byte) in b[(0x10 + word) / 4].to_le_bytes().iter().enumerate() {
                let want = f(&b, floats + 4 * i).to_bits();
                assert_eq!(got[i].to_bits(), want, "{cap} colour at +0x{floats:X} lane {i}");
                divide_misses += usize::from((f32::from(byte) / 255.0 * m).to_bits() != want);
                scale_misses += usize::from((f32::from(byte) * (m / 255.0)).to_bits() != want);
                compared += 1;
            }
        }
    }
    assert_eq!(compared, 5 * 8 * 4);
    assert!(divide_misses > 0 && scale_misses > 0, "another order reproduced every colour too: {divide_misses} {scale_misses}");
}

/// Controls: a wrong time of day, a wrong layer limit, a wrong ambient colour and the live look for
/// NG's stale slot each miss words.
#[test]
fn perturbed_looks_miss_the_captures() {
    let t = Table::load();
    for cap in CAPTURES {
        let a = look(&t, cap, "17");
        let l = t.words(cap, "L", "");
        let late = Atmosphere { time: a.time + 0.01, ..a.clone() };
        assert!(derived_words(&derive(&late)).iter().any(|&(off, w)| w != l[off / 4]), "{cap}: time + 0.01 reproduced the derive");
        let far = Atmosphere { atmosphere_limit: a.atmosphere_limit * 1.001, ..a.clone() };
        assert!(block_misses(&t, cap, "17", &far).iter().any(|m| m.0 == "atmo"), "{cap}: AtmosphereLimit x1.001 reproduced atmosphereData");
        let mut grey = a.clone();
        grey.ambient_color[0] *= 1.001;
        assert!(block_misses(&t, cap, "17", &grey).iter().any(|m| m.0 == "light"), "{cap}: AmbientColor x1.001 reproduced globalLightData");
    }
    let live = from_l(&t.words("NG", "L", ""));
    assert!(!block_misses(&t, "NG", "17", &live).is_empty(), "NG's live look reproduced its stale slot 17");
}
