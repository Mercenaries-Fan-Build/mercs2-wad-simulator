//! The infill functions of `mercs2_engine/src/options.rs` (job `i1_engine_options`), against the exe's own bytes: each
//! test reads the vectors file `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` ->
//! `<va>.vec`: the exe's machine code run in the emulator on the spec's cases), feeds the same inputs to the port's own
//! item and compares every captured output.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned, and how many did not: the exe's `fault`, `limit`, `left` and `badstack` rows.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The adapter record's device id, `[eax + 0x42C]`, of a row of the classifier specs (argument 0).
    pub fn device_id(c: &Case) -> u32 {
        let b = &c.inputs[0];
        u32::from_le_bytes([b[0x42C], b[0x42D], b[0x42E], b[0x42F]])
    }

    /// A packed display mode (`lo` at 0, `hi` at 4) from an argument's bytes.
    pub fn mode(c: &Case, arg: usize) -> mercs2_engine::options::Mode {
        let b = &c.inputs[arg];
        mercs2_engine::options::Mode {
            lo: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            hi: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
        }
    }
}

use support::{device_id, load, returned};

/// One row per case: the port's answer for the row's device id against the exe's `eax` (0 or 1).
fn check_device_list(text: &str, function: &str, rows: usize, port: fn(u32) -> bool) {
    let v = load(text, function);
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (rows, 0));
    let mut hits = 0;
    for c in ok {
        let id = device_id(c);
        let got = port(id) as u32;
        assert_eq!(got, c.output_u32(0), "case {} device {id:#x}", c.index);
        hits += got;
    }
    assert!(hits > 0, "the vectors reach the true branch");
}

macro_rules! device_list {
    ($name:ident, $va:literal, $rows:literal, $port:path) => {
        /// Every returned row compared: the exe's answer for the row's device id (`[adapter + 0x42C]`) against the port's.
        #[test]
        fn $name() {
            check_device_list(include_str!(concat!("fn_vectors/", $va, ".vec")), concat!("0x", $va), $rows, $port);
        }
    };
}

use mercs2_engine::options as o;

device_list!(fn_0074bbf0_any_low, "0074bbf0", 51, o::any_low_0074bbf0);
device_list!(fn_0074bc10_any_low, "0074bc10", 39, o::any_low_0074bc10);
device_list!(fn_0074bc30_any_low, "0074bc30", 43, o::any_low_0074bc30);
device_list!(fn_0074bcf0_ati_low, "0074bcf0", 52, o::ati_low_0074bcf0);
device_list!(fn_0074bd70_ati_low, "0074bd70", 61, o::ati_low_0074bd70);
device_list!(fn_0074be30_ati_low, "0074be30", 43, o::ati_low_0074be30);
device_list!(fn_0074be70_ati_low, "0074be70", 39, o::ati_low_0074be70);
device_list!(fn_0074be90_ati_low, "0074be90", 40, o::ati_low_0074be90);
device_list!(fn_0074bec0_ati_low, "0074bec0", 47, o::ati_low_0074bec0);
device_list!(fn_0074bf20_ati_low, "0074bf20", 47, o::ati_low_0074bf20);
device_list!(fn_0074bf80_ati_low, "0074bf80", 39, o::ati_low_0074bf80);
device_list!(fn_0074bfa0_ati_low, "0074bfa0", 42, o::ati_low_0074bfa0);
device_list!(fn_0074bfe0_ati_low, "0074bfe0", 40, o::ati_low_0074bfe0);
device_list!(fn_0074c010_ati_low, "0074c010", 39, o::ati_low_0074c010);
device_list!(fn_0074c030_ati_low, "0074c030", 41, o::ati_low_0074c030);
device_list!(fn_0074c060_ati_low, "0074c060", 40, o::ati_low_0074c060);
device_list!(fn_0074c090_ati_low, "0074c090", 47, o::ati_low_0074c090);
device_list!(fn_0074c0f0_ati_low, "0074c0f0", 47, o::ati_low_0074c0f0);

/// `0x5C1160`, the exe's choice of the default graphics preset, run from its entry on an adapter record whose vendor
/// (`[adapter + 0x430]`) and device id (`[adapter + 0x434]`) the row sets, through the exe's own `0x5E6820`,
/// `0x5E69C0`, `0x74BC70`, `0x74C380`, `0x74C520` and the classifiers under them; the spec's poke ends the function
/// where it stores the preset. Every returned row (400) compares the preset in `eax` with `default_preset`.
#[test]
fn fn_005c1160_default_preset() {
    let v = load(include_str!("fn_vectors/005c1160.vec"), "0x005c1160");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (400, 0));
    let mut seen = [0usize; 4];
    for c in ok {
        let b = &c.inputs[0];
        let vendor = u32::from_le_bytes([b[0x430], b[0x431], b[0x432], b[0x433]]);
        let device = u32::from_le_bytes([b[0x434], b[0x435], b[0x436], b[0x437]]);
        let card = o::Device { vendor, device, aa_levels: 1, high_shaders: true };
        let got = o::default_preset(&card);
        assert_eq!(got as u32, c.output_u32(0), "case {} vendor {vendor:#x} device {device:#x}", c.index);
        seen[got as usize] += 1;
    }
    assert!(seen[1] > 0 && seen[2] > 0 && seen[3] > 0, "the vectors reach all three presets: {seen:?}");
}

/// `0x5C10C0` (the `LTIVideoSetGamma` binding) run whole with the exe's own number reader, and through it `0x74AE20` /
/// body `0x74AE2C` (the gamma ramp builder): every returned row (31) compares the stored gamma dword, the returned
/// `eax` (0), and the three 256-word ramps the body left on its stack (red, green, blue at `0x0F0EF9E0 + 0x200 * n`)
/// against `video_set_gamma` and `gamma_ramp` of its exponent.
#[test]
fn fn_005c10c0_video_set_gamma_and_fn_0074ae2c_ramp() {
    let v = load(include_str!("fn_vectors/005c10c0.vec"), "0x005c10c0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (31, 0));
    let (mut below, mut above) = (false, false);
    for c in ok {
        let x = f32::from_bits(u32::from_le_bytes([c.inputs[1][0], c.inputs[1][1], c.inputs[1][2], c.inputs[1][3]]));
        let (stored, exponent) = o::video_set_gamma(x);
        assert_eq!(c.output_u32(0), 0, "case {} eax", c.index);
        assert_eq!(c.output_u32(1), stored as u32, "case {} stored gamma for {x}", c.index);
        let ramp = o::gamma_ramp(exponent);
        for channel in 0..3 {
            for (i, want) in ramp.iter().enumerate() {
                let at = channel * 0x200 + i * 2;
                let got = u16::from_le_bytes([c.outputs[2][at], c.outputs[2][at + 1]]);
                assert_eq!(got, *want, "case {} x {x} exponent {exponent} channel {channel} entry {i}", c.index);
            }
        }
        if exponent < 1.0 {
            below = true;
        } else {
            above = true;
        }
    }
    assert!(below && above, "the vectors reach both sides of the exponent test at 0x74AEC5");
}

/// `0x74BB50` and `0x74BA96`: the exe calls `GetPrivateProfileIntA`, `GetPrivateProfileStringA` and
/// `WritePrivateProfileStringA`, which the harness has no model of, so no vectors of the exe exist for them. This
/// checks the port's reading of the instructions against the install's `Mercs2.ini`: a missing key is written, an equal
/// value leaves the file's bytes alone, a different one is replaced.
#[test]
fn ini_set_int_and_set_string_follow_the_exe_listing() {
    let dir = std::env::temp_dir().join(format!("i1_engine_options_ini_{}", std::process::id()));
    std::fs::create_dir_all(dir.join("data")).expect("temp install");
    let vz = dir.join("data").join("vz.wad");
    let vz = vz.to_str().expect("utf-8 path");
    let ini = dir.join("Mercs2.ini");

    o::ini_set_int(vz, "Render", "Gamma", 50).expect("write missing key");
    assert_eq!(std::fs::read_to_string(&ini).expect("ini"), "[Render]\r\nGamma=50\r\n");
    let before = std::fs::read(&ini).expect("ini");
    o::ini_set_int(vz, "Render", "Gamma", 50).expect("equal value");
    assert_eq!(std::fs::read(&ini).expect("ini"), before);
    o::ini_set_int(vz, "Render", "Gamma", 7).expect("other value");
    assert_eq!(std::fs::read_to_string(&ini).expect("ini"), "[Render]\r\nGamma=7\r\n");
    o::ini_set_int(vz, "Render", "Gamma", u32::MAX).expect("negative");
    assert_eq!(std::fs::read_to_string(&ini).expect("ini"), "[Render]\r\nGamma=-1\r\n");

    o::ini_set_string(vz, "Game", "Name", "Mattias").expect("write missing key");
    assert_eq!(std::fs::read_to_string(&ini).expect("ini"), "[Render]\r\nGamma=-1\r\n[Game]\r\nName=Mattias\r\n");
    let before = std::fs::read(&ini).expect("ini");
    o::ini_set_string(vz, "Game", "Name", "Mattias").expect("equal value");
    assert_eq!(std::fs::read(&ini).expect("ini"), before);
    o::ini_set_string(vz, "Game", "Name", "Eva").expect("other value");
    assert_eq!(std::fs::read_to_string(&ini).expect("ini"), "[Render]\r\nGamma=-1\r\n[Game]\r\nName=Eva\r\n");
    std::fs::remove_dir_all(&dir).expect("clean up");
}

/// `0x754800`: the sort comparison of two packed modes. Every returned row (90) compared: 1, -1 or 0.
#[test]
fn fn_00754800_compare_modes() {
    let v = load(include_str!("fn_vectors/00754800.vec"), "0x00754800");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (90, 0));
    let mut seen = [false; 3];
    for c in ok {
        let (a, b) = (support::mode(c, 0), support::mode(c, 1));
        let got = o::compare_modes(a, b);
        assert_eq!(got as u32, c.output_u32(0), "case {} {a:?} against {b:?}", c.index);
        seen[(got + 1) as usize] = true;
    }
    assert_eq!(seen, [true; 3], "the vectors reach all three answers");
}
