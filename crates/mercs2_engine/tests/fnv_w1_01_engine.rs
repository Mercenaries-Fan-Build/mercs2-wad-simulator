//! The engine crate's havok.rs functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the
//! exe's machine code run in the emulator on the spec's cases) and feeds the same inputs to the port's own
//! item, comparing every captured output bit for bit.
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
}

use mercs2_engine::havok::{CarActor, CarBikeTuning, CarContactListener, CarGearbox};

/// A car actor whose only field the tested item reads is `age` (`+0x26C`); every other field holds its
/// zero value, which the item does not read.
fn actor_with_age(age: f32) -> CarActor {
    CarActor {
        wheels: Vec::new(),
        steer_input: 0.0,
        throttle: 0.0,
        brake: 0.0,
        handbrake: 0.0,
        handbrake_ramp: 0.0,
        donut_steer: 0.0,
        donut_time: 0.0,
        donut_ramp: 0.0,
        gearbox: CarGearbox {
            clutch: 0.0,
            gear: 0,
            drive: 0.0,
            rpm: 0.0,
            torques: [0.0; 16],
            count: 0,
            ratios: [0.0; 6],
            upshift_rpm: 0.0,
            downshift_rpm: 0.0,
            min_rpm: 0.0,
            opt_rpm: 0.0,
            max_rpm: 0.0,
            slip_rpm: 0.0,
            clutch_delay: 0.0,
            primary: 0.0,
            shares: [0.0; 16],
            engine_torque: 0.0,
            torque_factors: [0.0; 2],
        },
        reverse_max_speed: 0.0,
        donut_side_power: 0.0,
        donut_boost: 0.0,
        reverse_timer: 0.0,
        steer_speed: 0.0,
        steering_inertia: 0.0,
        steer_no_input_inertia: 0.0,
        steer_diff_sign_inertia: 0.0,
        max_steer_angle: 0.0,
        high_speed_steer_loss: [0.0; 3],
        susp_steer_sway_amp: 0.0,
        hi_speed_grip: 0.0,
        low_speed_steer_speed: 0.0,
        low_speed_limit: 0.0,
        pit_wheel_friction: [0.0; 2],
        pit_defence: 0.0,
        pit_blend_span: 0.0,
        moving_forward: 0,
        volume: 0.0,
        speed_ratio: 0.0,
        speed_kmh: 0.0,
        slope_factor: 0.0,
        max_speed: 0.0,
        slope_end: 0.0,
        slope_range: 0.0,
        age,
        timer: 0.0,
        listener: CarContactListener { owner_flag_40: false, pit_attack: 0.0, points: 0 },
        cast_index: -1,
        can_crush: false,
        pitch_input: 0.0,
        handbrake_charge: 0.0,
        low_speed_steer: 0.0,
        linear_dampening: 0.0,
        ang_dampening: [0.0; 3],
        handbrake_extra_boost: 0.0,
        gravity_factor: 0.0,
        low_speed_steer_boost: 0.0,
        bike: CarBikeTuning::default(),
        bike_steer: 0.0,
    }
}

/// `0x449440`: the car actor's may-sleep answer (`CarActor::may_sleep`). Input 0 is the actor's buffer, whose
/// `+0x26C` word is the age; input 1 is `eax` on entry, which the spec generates (its upper bits survive, since
/// the function writes `al` alone). The exe answers 1 for an age of 1.0 or above (and for NaN, `jbe`
/// taken on the unordered compare) and 0 below it; both answers are reached in the vectors. The output is a
/// bool, so the signalling-NaN rule of the lane brief has no float output to adjust here.
#[test]
fn fn_00449440_may_sleep() {
    let v = support::load(include_str!("fn_vectors/00449440.vec"), "0x00449440");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 232);
    let (mut yes, mut no) = (0, 0);
    for c in ok {
        let age = f32::from_bits(u32::from_le_bytes(c.inputs[0][0x26C..0x270].try_into().expect("the age is 4 bytes")));
        let rust = actor_with_age(age).may_sleep();
        // The function writes `al` alone, so `eax` keeps the bits above it that the case passed in (input 1).
        let eax_in = c.input_u32(1);
        assert_eq!(c.output_u32(0), (eax_in & 0xFFFF_FF00) | u32::from(rust), "case {} age {:#010x} eax {:#010x}", c.index, age.to_bits(), eax_in);
        if rust {
            yes += 1;
        } else {
            no += 1;
        }
    }
    assert!(yes > 0 && no > 0, "both answers must be reached: yes {yes}, no {no}");
}
