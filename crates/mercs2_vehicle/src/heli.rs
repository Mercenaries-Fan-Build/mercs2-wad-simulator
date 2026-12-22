//! The helicopter actor (vtable `0xBA9858`, 0xE8 bytes): the aircraft owner's Havok action, made by the
//! owner's activate `0x439540` on its first link's body and initialised by `0x453090`. Its applyAction
//! `0x453760` flies the body by servos: a climb impulse that holds the body against gravity, forward and
//! sideways impulses toward the record's speeds, a yaw torque, the pitch and roll set as an angular
//! velocity, and a noise force that makes it sway. Its inputs (`+0x28` climb, `+0x2C` yaw, `+0x30` forward,
//! `+0x34` right) are written by the owner's command handler `0x4396C0`; a helicopter without a driver
//! (`+0x68` = 0) drifts down on inputs of its own (`0x4514A0`).
//!
//! Every function here is the exe's, in its operation order in `f32` (the SSE code), with the addresses
//! cited at each step. Notes of this port: `handoff/parity/ws-heli2/NOTES.md` in the notes repo.

use mercs2_physics::hkp::{ContactListener, Motion};

/// The noise table `0xF81B90` as the captures hold it. The first call of `0x8252D0` fills it from the shared
/// random state `[0xDFCBAC]` (`0x8252DE`–`0x825351`: two LCG steps per entry, a float in [1, 2) from the bits,
/// `(r − 1)·2 − 1`); that state has been drawn from before the call (the image's `0xD36E7EE6` does not give these
/// words), and the 1024 bytes are the same in `20261021_chris-jacobs-mid-mission`,
/// `20261021_chris-jacobs-flying-winch` and `20261103_new-game-first-mission-start`.
const NOISE_TABLE: [u32; 256] = [
    0x3e36_7db0, 0x3f20_dd50, 0xbe90_d888, 0xbf44_5d10, 0xbe88_b768, 0x3c99_8180, 0xbf7d_0650, 0xbd2e_f5c0,
    0x3f5e_3ad0, 0xbf04_ff20, 0xbf1c_1348, 0xbf72_4c54, 0x3f21_6500, 0xbe28_4510, 0x3f26_2848, 0x3f15_d06c,
    0x3f51_d4f0, 0xbf09_08b4, 0xbf33_757c, 0xbdc6_fba0, 0x3d8e_d6e0, 0x3e2d_8020, 0xbf09_e184, 0x3f51_bc88,
    0x3f0e_7468, 0x3f29_5b64, 0x3ec6_2f10, 0x3ed2_5318, 0xbf2b_b4dc, 0xbea6_03d8, 0x3f19_cbb4, 0xbf0e_b0d0,
    0x3e89_5000, 0x3f35_4898, 0x3f2b_bb64, 0x3ed7_0738, 0x3f2a_83f0, 0x3ec2_4160, 0x3f1a_9214, 0xbf3c_8068,
    0x3ede_efa0, 0x3ed8_ae50, 0xbe0b_7f90, 0x3f1c_68c4, 0xbd73_4cc0, 0xbf33_5c78, 0x3c8c_3780, 0x3f3d_c814,
    0x3ee8_d4f0, 0xbf11_5fd0, 0x3aea_5800, 0x3e02_50d0, 0xbf42_1018, 0x3d96_e200, 0x3cb4_3b00, 0xbec7_b380,
    0xbf3c_6fec, 0xbe54_f070, 0x3d8a_e580, 0x3e4d_09d0, 0xbef9_91b0, 0x3f15_a898, 0xbf70_c24c, 0x3f01_1114,
    0xbd09_27c0, 0xbec4_58d0, 0x3f1e_047c, 0xbe67_5a40, 0xbf53_92a8, 0x3f15_627c, 0xbf0b_620c, 0x3f15_8504,
    0x3eea_1ef8, 0x3f33_6de4, 0x3ece_3280, 0xbf5e_7b4c, 0x3f3f_db40, 0xbf2f_1bbc, 0x3d3a_da80, 0xbf57_09d0,
    0x3d3f_f9c0, 0x3e16_ab50, 0x3f7f_bfb4, 0xbef7_e118, 0xbf01_b2d4, 0xbf5a_7950, 0x3f4c_d768, 0xbf2e_9998,
    0x3db2_2d00, 0xbc36_0300, 0xbf12_5a64, 0x3f43_00b0, 0x3c42_8300, 0xbf50_dce0, 0xbf0c_fd88, 0xbee9_6920,
    0x3f18_6c78, 0x3f50_fa7c, 0x3f48_f104, 0x3f6a_1764, 0x3f63_e090, 0x3f68_15b0, 0x3ddc_df40, 0xbf26_6104,
    0x3f61_8164, 0xbf19_3e94, 0x3f5c_514c, 0xbe11_ddb0, 0xbf2e_e9a8, 0xbe5b_2ae0, 0xbdcb_9200, 0x3f65_dce8,
    0x3e2c_2c80, 0x3ea5_2750, 0x3f44_ec5c, 0x3f70_0f7c, 0xbe95_1210, 0x3f69_dfd4, 0xbed3_87f8, 0x3f1f_fd50,
    0x3e64_53c0, 0xbed1_efb0, 0xbedb_20a0, 0x3f16_e99c, 0x3eac_9678, 0x3f1f_ea58, 0x3e3e_6fc0, 0x3f5e_7ab0,
    0xbcbb_0500, 0x3e8a_83f8, 0x3f67_0180, 0xbd23_5100, 0xbd4a_1dc0, 0x3dfd_a840, 0xbecb_e5f8, 0xbf01_b000,
    0x3e1d_3ec0, 0x3de6_9460, 0xbed1_6438, 0x3f08_f000, 0x3ecd_f440, 0xbf63_ea88, 0xbf40_83c8, 0xbefa_0e30,
    0xbddf_6e20, 0xbf54_2660, 0x3e94_fbe0, 0xbe73_a7e0, 0xbf3a_15e8, 0xbf19_9b4c, 0x3f2c_5704, 0x3f36_6bb8,
    0xbf21_81a4, 0xbf11_1478, 0x3dd1_d680, 0x3f2d_750c, 0x3efe_e948, 0x3f0e_815c, 0x3e3e_1250, 0xbf36_dc48,
    0x3ede_3a40, 0x3ee2_4e88, 0xbf4d_4d08, 0xbef0_77e8, 0x3f7d_6720, 0xbefa_7868, 0xbf05_9124, 0xbf0d_e6e0,
    0xbf47_0b0c, 0x3f6c_2294, 0xbf0d_74d8, 0xbf17_bef0, 0xbf3b_f53c, 0x3e40_08d0, 0x3e82_0388, 0xbf71_36ac,
    0x3f49_94ac, 0x3ecf_f848, 0xbf75_0e54, 0xbe11_6ac0, 0x3d91_4ea0, 0xbf5e_6538, 0x3f59_a238, 0xbf3c_d310,
    0xbe8d_fa80, 0x3f5b_4bac, 0xbf60_749c, 0x3f05_295c, 0xbf7e_f54c, 0xbf5e_9838, 0x3f5d_4154, 0x3dcd_ffa0,
    0x3f49_ca4c, 0x3e96_5408, 0x3ecd_0dd8, 0x3f3e_8730, 0xbf5b_84ec, 0x3f57_bfb4, 0xbe62_e9f0, 0x3e0d_e780,
    0xbeee_1360, 0x3ed6_66a8, 0xbe5d_d0f0, 0xbf48_07a8, 0xbeaa_7610, 0x3ed6_fec0, 0xbed4_d0d0, 0x3dbe_9ec0,
    0x3f6e_10b4, 0x3e75_fcb0, 0xbf7f_3aa4, 0xbecf_8fe0, 0x3ef9_63f8, 0xbf5e_01e8, 0xbf17_5c08, 0x3ee9_8d70,
    0xbc9b_9080, 0xbe9a_aac0, 0xbf43_23b4, 0x3de4_1b20, 0x3f5d_8858, 0x3f7f_19c4, 0x3e0d_46b0, 0xbf61_2cb8,
    0x3eb9_6bb8, 0xbf36_3390, 0xbe86_0538, 0xbf47_72ac, 0x3d31_8040, 0x3eca_5610, 0xbf74_f270, 0xbf7f_13b8,
    0xbf76_2ca0, 0xbe9e_fdc0, 0x3ee7_9da8, 0xbf49_6b0c, 0xbe09_5870, 0xbe95_ed58, 0x3ecf_7ed8, 0xbea6_dec8,
    0x3f64_0708, 0xbf1d_1ed8, 0x3f26_7d40, 0xbe22_b220, 0xbf17_fb24, 0x3f6e_1120, 0x3e0f_4c50, 0x3f79_b964,
    0xbf28_a598, 0x3e97_0df0, 0xbee6_9e20, 0xbd5f_d840, 0xbed1_1a10, 0xbf31_e410, 0x3ed8_6710, 0x3f26_dc24,
];

/// The noise table `0xF81B90` ([`NOISE_TABLE`]) as floats.
pub fn noise_table() -> [f32; 256] {
    NOISE_TABLE.map(f32::from_bits)
}

/// `floor` as the exe rounds (`0x453C06`–`0x453C2A`): nearest by adding and subtracting 2^23 with x's sign,
/// one less when that went above x; then `CVTTSS2SI` (`0x453C2A`), which gives `0x80000000` for a NaN or a value
/// outside the i32 range (`as i32` would saturate instead).
fn exe_floor(x: f32) -> i32 {
    let sign = f32::from_bits(x.to_bits() & 0x8000_0000);
    let magic = f32::from_bits(0x4B00_0000 | (x.to_bits() & 0x8000_0000));
    let mut r = x + magic - magic;
    if (r - x) > sign {
        r -= 1.0;
    }
    if r.is_nan() || r >= 2_147_483_648.0 || r < -2_147_483_648.0 {
        i32::MIN
    } else {
        r as i32
    }
}

/// The gradient term of `0x453BE0` at `x`: `((f − 1)·T[i+1] − T[i]·f)·(3 − 2f)·f·f + T[i]·f`, `i` = floor(x).
fn gradient(table: &[f32; 256], x: f32) -> f32 {
    let i = exe_floor(x);
    let f = x - i as f32;
    let g0 = table[(i & 0xFF) as usize] * f;
    let g1 = table[(i.wrapping_add(1) & 0xFF) as usize];
    let s = (3.0 - f * 2.0) * f * f;
    ((f - 1.0) * g1 - g0) * s + g0
}

/// `0x453BE0(x)`: `(gradient + 1)·0.5`.
pub fn noise(table: &[f32; 256], x: f32) -> f32 {
    (gradient(table, x) + 1.0) * 0.5
}

/// `0x453B30(current, factor, dt)`: `current` kept by `factor` every 1/60 s (`[0xBCD278]`) of `dt`, the last
/// part of a step by its share; 0 once `current²` falls under `(factor·1e-5)²`. A `dt` over 16.67 s
/// (`[0xBEAA78]`) answers `current` for a factor over 0.9999 (`[0xBEAA74]`), else 0.
pub fn decay(current: f32, factor: f32, dt: f32) -> f32 {
    let floor = factor * f32::from_bits(0x3727_C5AC);
    if dt > f32::from_bits(0x4185_5556) {
        return if factor > f32::from_bits(0x3F7F_F972) { current } else { 0.0 };
    }
    let step = f32::from_bits(0x3C88_8889);
    let keep = 1.0 - factor;
    let mut c = current;
    let mut t = dt;
    if t > step {
        loop {
            let neg = -0.0 - c;
            if floor * floor > neg * neg {
                return 0.0;
            }
            c = neg * keep + c;
            t -= step;
            if !(t > step) {
                break;
            }
        }
    }
    let share = t * f32::from_bits(0x426F_FFFF);
    ((-0.0 - c) * keep + c) * share + (1.0 - share) * c
}

/// What the action reaches of its body: the motion (`body + 0xD0`), the world's gravity
/// (`[[0x117504C] + 0x23C] + 0x10`), the wake `0x8DDA50`, and the motion slots it calls.
pub trait HeliBody {
    fn motion(&self) -> &Motion;
    fn gravity(&self) -> [f32; 3];
    fn wake(&mut self);
    /// Slot `+0x44`, setAngularVelocity.
    fn set_angular_velocity(&mut self, w: [f32; 4]);
    /// Slot `+0x48`, applyLinearImpulse.
    fn apply_linear_impulse(&mut self, j: [f32; 4]);
    /// Slot `+0x58`, applyForce(dt, force).
    fn apply_force(&mut self, dt: f32, f: [f32; 4]);
    /// Slot `+0x5C`, applyTorque(dt, torque).
    fn apply_torque(&mut self, dt: f32, t: [f32; 4]);
}

/// What one applyAction reads outside the actor and its body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeliStep {
    /// The listener's ground points (`0x40E170` on `+0xD8`): its slots in use.
    pub contacts: i32,
    /// The body's link fraction (`[link + 0x50]`, the buoyancy action's submerged share), `None` without a link.
    pub submerged: Option<f32>,
    /// The owner's byte `+0x15`.
    pub owner_flag_15: bool,
    /// `[0xDFBD84]`.
    pub clock: f32,
}

/// The normalised copy `0x401630` (x87 square root, then `1/len` times each lane); zero for a zero length.
fn normalize(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len == 0.0 {
        return [0.0; 3];
    }
    let inv = 1.0 / len;
    [v[0] * inv, inv * v[1], inv * v[2]]
}

fn clamp01(x: f32) -> f32 {
    if 0.0 > x {
        0.0
    } else if x > 1.0 {
        1.0
    } else {
        x
    }
}

/// `max(-1, min(x, 1))` as the exe tests it (`comiss -1, x; ja`; `comiss x, 1; ja`).
fn clamp11(x: f32) -> f32 {
    if -1.0 > x {
        -1.0
    } else if x > 1.0 {
        1.0
    } else {
        x
    }
}

/// The record words the actor holds at `+0x6C`..`+0xB8` ([`mercs2_formats::heli_physics::HeliPhysics::flight_words`]).
const MAX_ELEVATION_SPEED: usize = 0;
const MAX_FWD_SPEED: usize = 1;
const MAX_RIGHT_SPEED: usize = 2;
const FWD_SPEED_ACC: usize = 3;
const RIGHT_SPEED_ACC: usize = 4;
const MAX_YAW_SPEED: usize = 5;
const YAW_ACC: usize = 6;
const YAW_DAMP: usize = 7;
const MAX_PITCH: usize = 8;
const PITCH_ACCEL: usize = 9;
const MAX_ROLL_FWD: usize = 10;
const MAX_ROLL_SIDE: usize = 11;
const ROLL_ACCEL: usize = 12;
const LOW_SPEED_YAW_SPEED: usize = 13;
const LOW_SPEED_LIMIT: usize = 14;
const HI_SPEED_YAW_LOSS: usize = 15;
const BANK_SPEED_LIMIT: usize = 16;
const MAX_ROLL_BANK: usize = 17;
const BANK_YAW_AMPLIFICATION: usize = 18;
const FWD_SPEED_NO_INPUT_INERTIA: usize = 19;

/// The actor (`0xBA9858`). Fields are named by their offsets.
#[derive(Clone, Debug, PartialEq)]
pub struct HeliActor {
    /// `+0x28` climb, `+0x2C` yaw, `+0x30` forward, `+0x34` right.
    pub inputs: [f32; 4],
    /// `+0x38`: the climb input as it follows `+0x28` + `+0x64`.
    pub climb: f32,
    /// `+0x3C`: the rotor's speed, 0..1.
    pub rotor: f32,
    /// `+0x40`: the spin direction of a hit helicopter (`0x4515E0`).
    pub spin: i32,
    /// `+0x44`: 0 off, 1 flying, 2 destroyed, 3 in water.
    pub state: i32,
    /// `+0x48`: crashing (owner message `0x840FD56A`).
    pub crashing: bool,
    /// `+0x49`: hit and spinning (owner message `0x28AC1A25`).
    pub hit: bool,
    /// `+0x4C`: seconds on the ground, up to 1.
    pub ground_time: f32,
    /// `+0x50`: seconds in the air, up to 1.
    pub air_time: f32,
    /// `+0x54`, `+0x58`: the sway angles (`0x4529E0`).
    pub sway: [f32; 2],
    /// `+0x5C` forward, `+0x60` right, `+0x64` climb: a driverless helicopter's own inputs (`0x4514A0`).
    pub drift: [f32; 3],
    /// `+0x68`: the helicopter has a driver (`0x5362E0`).
    pub has_driver: bool,
    /// `+0x6C`..`+0xB8`.
    pub record: [f32; 20],
    /// `+0xBC`: `KickBack` != 0.
    pub kick_back: bool,
    /// `+0xC0` (0.4, `[0xBA8724]`), `+0xC4`, `+0xC8`, `+0xCC`, `+0xD0`: the sway's rate and scales.
    pub sway_params: [f32; 5],
    /// `+0xDC`: seconds since the hit.
    pub hit_time: f32,
    /// `+0xE0`: the height over which a contact strikes the rotor (100 when no rotor is found).
    pub rotor_height: f32,
    /// `+0xE4`: test whether the body came to rest before each step (`0x453670`).
    pub rest_check: bool,
    /// `+0xE5`.
    pub flag_e5: bool,
    /// The owner's guid (`[[+0xD4] + 0x10]`).
    pub guid: u32,
}

impl HeliActor {
    /// The init `0x453090` with the record `record` (record words 1..20 and `KickBack`, `0x450BF0`), the owner
    /// `guid`, whether it has a driver (`0x5362E0`, `0x453161`–`0x453199`) and whether it stands on the ground
    /// (`0x453503`–`0x4535FA`: the ground cast's answer). The rotor search that sets `+0xE0` (`0x4531C8`–`0x453319`)
    /// is not ported: `+0xE0` is read only by the listener's rotor strike, which is not ported either.
    pub fn new(record: &mercs2_formats::heli_physics::HeliPhysics, guid: u32, has_driver: bool, on_ground: bool) -> HeliActor {
        let mut a = HeliActor {
            inputs: [0.0; 4],
            climb: 0.0,
            rotor: 0.0,
            spin: 0,
            state: 0,
            crashing: false,
            hit: false,
            ground_time: 0.0,
            air_time: 0.0,
            sway: [0.0; 2],
            drift: [0.0; 3],
            has_driver,
            record: record.flight_words(),
            kick_back: record.kick_back != 0,
            sway_params: [f32::from_bits(0x3ECC_CCCD), 1.0, 0.0, 1.0, 0.5],
            hit_time: 0.0,
            rotor_height: 100.0,
            rest_check: false,
            flag_e5: false,
            guid,
        };
        // `0x4535D3`: a helicopter with a driver starts with its rotor at full speed.
        if has_driver {
            a.rotor = 1.0;
        }
        a.ground_time = if on_ground { 1.0 } else { 0.0 };
        a
    }

    /// The owner's `+0x2C` (`0x439670`) when it changes the pilot: the record copied again (`0x450BF0`).
    pub fn set_record(&mut self, record: &mercs2_formats::heli_physics::HeliPhysics) {
        self.record = record.flight_words();
        self.kick_back = record.kick_back != 0;
    }

    /// The owner's message handler `0x4397A0` (`[owner+0x140]` is this actor; the caller checks it exists), message key
    /// at `+4`, its vector at `+8`..`+0x10`. `0x840FD56A` (`0x439841`): crashing, and the rest test on. `0xC43322C3`
    /// (`0x4397F0`): destroyed (`+0x44` 2), `+0xC4` 1.5 (`[0xB9C650]`), `+0xC8` 1.0 (`[0xB9B664]`), `+0xCC` 4.0
    /// (`[0xB97744]`), `+0xC0` 0.5 (`[0xBBB99C]`), the rest test on. `0x28AC1A25` (`0x4397D1`): `0x4515E0` with the
    /// vector. Any other key does nothing. `reference` is the body's motion `+0xF0` (deactivationRefPosition, sample 0).
    pub fn owner_message(&mut self, key: u32, vector: [f32; 3], reference: [f32; 3]) {
        match key {
            0x840F_D56A => {
                self.crashing = true;
                self.rest_check = true;
            }
            0xC433_22C3 => {
                self.state = 2;
                self.sway_params[1] = 1.5;
                self.sway_params[2] = 1.0;
                self.sway_params[3] = 4.0;
                self.sway_params[0] = 0.5;
                self.rest_check = true;
            }
            0x28AC_1A25 => self.start_hit(vector, reference),
            _ => {}
        }
    }

    /// `0x4515E0`: once (`+0x49` not yet set) a hit helicopter takes its spin direction, 1 when the vector's dot with
    /// the reference position (`+0xF8`·z, then `+0xF4`·y added, then `+0xF0`·x added) is not below 0 (NaN too:
    /// `COMISS` and `JBE`, `0x451638`), sets `+0x49`, `+0xC4` and `+0xCC` to 3.0 (`[0xBA8990]`), `+0xC8` 1.0, `+0xC0`
    /// 0.5, the rest test on, and the time since the hit to 0.
    fn start_hit(&mut self, v: [f32; 3], r: [f32; 3]) {
        if self.hit {
            return;
        }
        let dot = (r[2] * v[2] + r[1] * v[1]) + r[0] * v[0];
        self.spin = if 0.0 > dot { 0 } else { 1 };
        self.hit = true;
        self.sway_params[1] = 3.0;
        self.sway_params[3] = 3.0;
        self.sway_params[2] = 1.0;
        self.sway_params[0] = 0.5;
        self.rest_check = true;
        self.hit_time = 0.0;
    }

    /// The command handler `0x4396C0`: `true` when the id is the helicopter's. The caller wakes the body for a
    /// payload other than 0 (`0x4396D8`–`0x4396EF`), before the id is looked at.
    pub fn command(&mut self, id: u32, payload: f32) -> bool {
        match id {
            0xE6FA_6B1B => self.inputs[0] = payload,
            0x30FB_BF64 => self.inputs[1] = payload,
            0x3308_50A1 => self.inputs[2] = payload,
            0x11C7_8A3C => self.inputs[3] = payload,
            0x6C5F_1491 => self.inputs = [0.0; 4],
            _ => return false,
        }
        true
    }

    /// Owner `+0xC8`'s `0x453610`: `+0x68` from the driver lookup. `+0xE5` would be set from the owner's
    /// `+0x158`/`+0x160` (`0x45362A`–`0x453655`), whose writer is not read: the port holds `+0x158` at its ctor
    /// value 0 (`0x4392ED`), so the test (min > 6.5) never passes and `+0xE5` keeps its value.
    pub fn driver_update(&mut self, has_driver: bool) {
        self.has_driver = has_driver;
        if has_driver {
            self.flag_e5 = false;
        }
    }

    /// Slot 8, `0x4391D0`: the body may sleep while the rotor is under `[0xB977F8]` (1e-4).
    pub fn may_sleep(&self) -> bool {
        f32::from_bits(0x38D1_B717) > self.rotor
    }

    /// applyAction `0x453760` for a step of `dt`.
    pub fn apply_action(&mut self, body: &mut dyn HeliBody, step: &HeliStep, table: &[f32; 256], dt: f32) {
        if dt == 0.0 {
            return;
        }
        if self.rest_check {
            self.check_rest(body.motion(), step.contacts);
        }
        self.driverless_inputs(table, step.clock);
        self.spin_rotor(dt);
        self.ground_and_state(step, dt);
        if self.rotor > 0.0 {
            self.attitude(body);
        }
        self.servos(body, dt);
        self.sway(body, table, step.clock, dt);
    }

    /// `0x453670`: with ground points, `+0xE4` stays set while the body moves faster than 5 m/s or turns faster
    /// than 3 rad/s, and clears once it does neither.
    fn check_rest(&mut self, m: &Motion, contacts: i32) {
        if contacts <= 0 {
            return;
        }
        let v = m.linear_velocity;
        let w = m.angular_velocity;
        let moving = f64::from(v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt() > 5.0 || f64::from(w[0] * w[0] + w[1] * w[1] + w[2] * w[2]).sqrt() > 3.0;
        self.rest_check = moving;
    }

    /// `0x4514A0`: a helicopter without a driver that is in the air (or down for at most 0.5 s) drifts: forward
    /// `(n₁ + 1)·0.25`, right `(n₂ − 0.5)·4`, climb `−(n₃ + 1)·0.25`, each clamped to [−1, 1], with the noises at
    /// `clock + 205.642`, `clock·0.25 + 128.245`, `clock·2 + 5.111`. Zero otherwise.
    fn driverless_inputs(&mut self, table: &[f32; 256], clock: f32) {
        if self.has_driver || self.ground_time > 0.5 {
            self.drift = [0.0; 3];
            return;
        }
        let n1 = noise(table, clock + f32::from_bits(0x434D_A45A));
        let fwd = (n1 + 1.0) * 0.25;
        let n2 = noise(table, clock * 0.25 + f32::from_bits(0x4300_3EB8));
        let right = (n2 - 0.5) * 4.0;
        let n3 = noise(table, clock * 2.0 + f32::from_bits(0x40A3_8D50));
        let climb = -0.0 - (n3 + 1.0) * 0.25;
        self.drift = [clamp11(fwd), clamp11(right), clamp11(climb)];
    }

    /// `0x4517B0`: the rotor speed. Crashing or in water it decays by 0.925 per 1/60 s, destroyed by 0.99. Else a
    /// climb input above 0 speeds it up by 0.25/s, and one of exactly 5 sets it to 0.95; with no climb input it
    /// keeps its speed in the air, and after 0.5 s on the ground decays by 0.975 (a descending input), 0.99 (above
    /// 0.1) or 0.95. Clamped to [0, 1].
    fn spin_rotor(&mut self, dt: f32) {
        let decay_by = if self.crashing {
            Some(f32::from_bits(0x3F6C_CCCD))
        } else if self.state == 2 {
            Some(0.99)
        } else if self.state == 3 {
            Some(f32::from_bits(0x3F6C_CCCD))
        } else if self.inputs[0] > 0.0 {
            self.rotor = if self.inputs[0] == 5.0 { 0.95 } else { dt * 0.25 + self.rotor };
            None
        } else if self.ground_time > 0.5 {
            Some(if 0.0 > self.inputs[0] {
                0.975
            } else if self.rotor > 0.1 {
                0.99
            } else {
                0.95
            })
        } else {
            None
        };
        if let Some(f) = decay_by {
            self.rotor = decay(self.rotor, f, dt);
        }
        self.rotor = clamp01(self.rotor);
    }

    /// `0x4516A0`: the state (unless destroyed or in water: 0 with the rotor stopped or the owner's `+0x15` set,
    /// 3 when the link's fraction is over 0.25, else 1), then the ground and air clocks: with ground points the
    /// ground clock runs (to 1) and the air clock is 0, else the other way round.
    fn ground_and_state(&mut self, step: &HeliStep, dt: f32) {
        if self.state != 2 && self.state != 3 {
            self.state = if self.rotor == 0.0 || step.owner_flag_15 {
                0
            } else if step.submerged.is_some_and(|f| f > 0.25) {
                3
            } else {
                1
            };
        }
        if step.contacts > 0 {
            let t = self.ground_time + dt;
            self.ground_time = if 0.0 > t { 0.0 } else if t > 1.0 { 1.0 } else { t };
            self.air_time = 0.0;
        } else {
            let t = dt + self.air_time;
            self.ground_time = 0.0;
            self.air_time = if 0.0 > t || t > 1.0 { if 0.0 > t { 0.0 } else { 1.0 } } else { t };
        }
    }

    /// `0x452540`: the pitch and roll. The angular velocity's x and z become, by the rotor's square, the rates
    /// toward the target pitch and roll about the body's x (`−col0`) and z (`col2`) axes; y is kept.
    fn attitude(&self, body: &mut dyn HeliBody) {
        let r = &self.record;
        let air = clamp01(self.air_time * 4.0);
        let m = body.motion();
        let c0 = m.rotation[0];
        let c2 = m.rotation[2];
        let v = m.linear_velocity;
        let w = m.angular_velocity;
        let ratio = clamp11((v[2] * c2[2] + v[1] * c2[1] + v[0] * c2[0]) / r[MAX_FWD_SPEED]);
        let hspeed = (v[2] * v[2] + v[0] * v[0]).sqrt();
        let len0 = (c0[2] * c0[2] + c0[1] * c0[1] + c0[0] * c0[0]).sqrt();
        let sin_roll = if len0 == 0.0 { 0.0 } else { c0[1] * (1.0 / len0) };
        let roll = f64::from(sin_roll).asin() as f32;
        let yaw_roll = (ratio * 0.75 + 0.25) * r[MAX_ROLL_FWD] * self.inputs[1];
        let side = r[MAX_ROLL_SIDE] * self.inputs[3] * air;
        let span = r[MAX_FWD_SPEED] - r[BANK_SPEED_LIMIT];
        let bank = if span > 0.0 && self.inputs[3] * self.inputs[1] > f32::from_bits(0xB8D1_B717) {
            r[MAX_ROLL_BANK] * clamp01((hspeed - r[BANK_SPEED_LIMIT]) / span)
        } else {
            0.0
        };
        let roll_rate = (((self.inputs[3] * bank * air + side) + yaw_roll) - roll) * r[ROLL_ACCEL];
        let roll_x = c2[0] * roll_rate;
        let roll_z = c2[2] * roll_rate;
        let stick = clamp11(self.drift[0] + self.inputs[2]);
        let from_speed = (-0.0 - r[MAX_PITCH] * ratio) * 0.66;
        let target_pitch = (-0.0 - r[MAX_PITCH] * stick * air) * 0.33 + from_speed;
        let hlen = (c2[2] * c2[2] + c2[0] * c2[0]).sqrt();
        let pitch = if hlen == 0.0 && c2[1] == 0.0 { 0.0 } else { f64::from(c2[1]).atan2(f64::from(hlen)) as f32 };
        let pitch_rate = (target_pitch - pitch) * r[PITCH_ACCEL];
        let r2 = self.rotor * self.rotor;
        let keep = 1.0 - r2;
        let x = ((-0.0 - c0[0]) * pitch_rate + roll_x) * r2 + keep * w[0];
        let y = w[1] * r2 + w[1] * keep;
        let z = ((-0.0 - c0[2]) * pitch_rate + roll_z) * r2 + w[2] * keep;
        body.wake();
        body.set_angular_velocity([x, y, z, 0.0]);
    }

    /// `0x452FE0`: the yaw rate a full yaw input asks for at horizontal speed `s`.
    fn yaw_rate(&self, s: f32) -> f32 {
        let r = &self.record;
        let lsl = r[LOW_SPEED_LIMIT];
        if lsl > s {
            let t = s / lsl;
            return (1.0 - t) * r[LOW_SPEED_YAW_SPEED] + r[MAX_YAW_SPEED] * t;
        }
        let span = r[MAX_FWD_SPEED] - lsl;
        if span > 0.0 {
            let u = (s - lsl) / span;
            let c = if 1.0 > u { u } else { 1.0 };
            return ((1.0 - r[HI_SPEED_YAW_LOSS]) * c + (1.0 - c)) * r[MAX_YAW_SPEED];
        }
        (1.0 - r[HI_SPEED_YAW_LOSS]) * r[MAX_YAW_SPEED]
    }

    /// `0x451CA0`: the servos, unless in water.
    fn servos(&mut self, body: &mut dyn HeliBody, dt: f32) {
        if self.state == 3 {
            return;
        }
        let m = body.motion();
        let c0 = m.rotation[0];
        let c2 = m.rotation[2];
        let pos_y = m.translation[1];
        let v = m.linear_velocity;
        let w = m.angular_velocity;
        let mass = m.mass();
        let g = body.gravity();
        let gravity = (g[0] * g[0] + g[1] * g[1] + g[2] * g[2]).sqrt();
        // The forward and right axes, level (`0x451DD3`–`0x451F11`).
        let fwd = normalize([c2[0], 0.0, c2[2]]);
        let w_len = (w[0] * w[0] + w[2] * w[2] + w[1] * w[1]).sqrt();
        let fwd_speed = (fwd[0] * v[0] + fwd[2] * v[2]) + fwd[1] * v[1];
        let hspeed = (v[0] * v[0] + v[2] * v[2]).sqrt();
        let right = normalize([-0.0 - c0[0], 0.0, -0.0 - c0[2]]);
        let side_speed = (right[0] * v[0] + right[2] * v[2]) + right[1] * v[1];
        let air = clamp01(self.air_time * 4.0);
        // The factors `0x4518A0` may change (`0x451F5A`–`0x451FCF`).
        let mut f = [self.rotor, self.rotor * self.rotor, 1.0, 1.0];
        self.hit_spin(body, dt, &mut f);
        let [yaw_rotor, rotor2, fwd_factor, side_factor] = f;
        if self.ground_time > 0.5 {
            if self.crashing {
                return;
            }
        } else if self.crashing {
            // `0x451FF0`–`0x452144`: a crashing helicopter rolls over.
            let m = body.motion();
            let c2 = m.rotation[2];
            let sign: f32 = if v[0] * c2[0] + v[2] * c2[2] + v[1] * c2[1] > 0.0 { 1.0 } else { -1.0 };
            let k = clamp01(w_len * 0.1);
            let axis = [c2[0] * sign, c2[1] * sign, c2[2] * sign];
            let wn = normalize([w[0], w[1], w[2]]);
            let s = (1.0 - k * self.rotor * self.rotor) * 3.0;
            let t = [(wn[0] + axis[0]) * s * mass, (wn[1] + axis[1]) * s * mass, (wn[2] + axis[2]) * s * mass, 0.0];
            body.wake();
            body.apply_torque(dt, t);
        }
        let r = self.record;
        // Forward (`0x452155`–`0x452232`).
        let in30 = self.inputs[2];
        let k = 1.0 - (1.0 - in30 * in30) * r[FWD_SPEED_NO_INPUT_INERTIA];
        let target = clamp11(self.drift[0] + in30);
        let a = (r[MAX_FWD_SPEED] * target - fwd_speed) * (r[FWD_SPEED_ACC] * k) * mass * dt * self.rotor * air * fwd_factor;
        body.wake();
        body.apply_linear_impulse([a * fwd[0], fwd[1] * a, fwd[2] * a, 0.0]);
        // Right (`0x452234`–`0x4522D9`).
        let target = clamp11(self.drift[1] + self.inputs[3]);
        let a = (r[MAX_RIGHT_SPEED] * target - side_speed) * r[RIGHT_SPEED_ACC] * air * mass * dt * self.rotor * side_factor;
        body.wake();
        body.apply_linear_impulse([a * right[0], right[1] * a, right[2] * a, 0.0]);
        // Yaw (`0x4522DB`–`0x452400`).
        let span = r[MAX_FWD_SPEED] - r[BANK_SPEED_LIMIT];
        let bank = if span > 0.0 && self.inputs[1] * self.inputs[3] > f32::from_bits(0xB8D1_B717) {
            let u = (hspeed - r[BANK_SPEED_LIMIT]) / span;
            r[MAX_ROLL_BANK] * if 0.0 > u { 0.0 } else if u > 1.0 { 1.0 } else { u }
        } else {
            0.0
        };
        let rate = self.yaw_rate(hspeed);
        let want = -0.0 - (rate * self.inputs[1] + r[BANK_YAW_AMPLIFICATION] * bank * self.inputs[3]);
        let err = want - body.motion().angular_velocity[1];
        let size = if 0.0 > want { -0.0 - want } else { want };
        let gain = if f32::from_bits(0x3E4C_CCCD) > size { r[YAW_DAMP] } else { r[YAW_ACC] };
        let t = gain * err * air * yaw_rotor * mass;
        body.wake();
        body.apply_torque(dt, [0.0, t, 0.0, 0.0]);
        // Climb (`0x452402`–`0x452528`): only at full rotor speed, or destroyed.
        if self.rotor != 1.0 && self.state != 2 {
            self.climb = 0.0;
            return;
        }
        let ceiling = 1.0 - clamp01((pos_y - 500.0) * 0.01);
        let lift = ceiling * rotor2;
        let target = clamp11(self.drift[2] + self.inputs[0]);
        let c = (target - self.climb) * dt + self.climb;
        let c = clamp11(c);
        let y = ((r[MAX_ELEVATION_SPEED] * c - v[1]) + 1.0) * self.rotor * lift * gravity * mass * dt;
        self.climb = c;
        body.wake();
        body.apply_linear_impulse([0.0, y, 0.0, 0.0]);
    }

    /// `0x4518A0`: a hit helicopter (`+0x49`) spins about its up axis toward ±4 rad/s, is pushed along its
    /// track, its climb input held at or under 0 and its other inputs faded out over 2 s; it scales the factors
    /// `f` (yaw rotor, rotor², forward, right) the servos use.
    fn hit_spin(&mut self, body: &mut dyn HeliBody, dt: f32, f: &mut [f32; 4]) {
        if !self.hit {
            return;
        }
        let m = body.motion();
        let c0 = m.rotation[0];
        let up = m.rotation[1];
        let v = m.linear_velocity;
        let w = m.angular_velocity;
        let mass = m.mass();
        let track = normalize([v[0], 0.0, v[2]]);
        let hspeed = (v[2] * v[2] + v[0] * v[0]).sqrt();
        let air = clamp01(self.air_time);
        self.hit_time += dt;
        let fade = { let t = self.hit_time * 0.5; if 1.0 > t { t } else { 1.0 } };
        let speed_share = clamp01(hspeed * 0.05);
        if self.inputs[0] > 0.0 {
            self.inputs[0] = 0.0;
        }
        let keep = 1.0 - fade;
        self.inputs[1] *= keep;
        self.inputs[2] *= keep;
        self.inputs[3] *= keep;
        if !(self.ground_time > 0.5) {
            let goal: f32 = if self.spin == 0 { 4.0 } else { -4.0 };
            let s = goal - ((w[2] * up[2] + w[1] * up[1]) + w[0] * up[0]);
            let s = if -4.0 > s { -4.0 } else if s > 4.0 { 4.0 } else { s };
            let s = s * air * dt;
            body.wake();
            body.set_angular_velocity([up[0] * s + w[0], up[1] * s + w[1], up[2] * s + w[2], 0.0]);
            let push = { let p = 20.0 - hspeed; if -10.0 > p { -10.0 } else if p > 10.0 { 10.0 } else { p } };
            let dir = [c0[0] * 0.5 + track[0], track[1], c0[2] * 0.5 + track[2]];
            let k = st_mul(mass, push, dt, air);
            body.wake();
            body.apply_linear_impulse([dir[0] * k, dir[1] * k, dir[2] * k, 0.0]);
        }
        f[0] *= 0.0;
        f[1] *= 1.0 - speed_share;
        f[2] *= keep;
        f[3] *= keep;
    }

    /// `0x4529E0`: the sway angles from two noises each, and (with `[0xDFBD75]` 0, as in the captures) a level
    /// force along the body's right and forward of `mass · +0xD0 · 30` times them.
    fn sway(&mut self, body: &mut dyn HeliBody, table: &[f32; 256], clock: f32, dt: f32) {
        let mut share = clamp01(self.air_time);
        let ground = clamp01(self.ground_time);
        if !(share > 0.0) {
            share = 1.0 - ground;
        }
        let seed = (self.guid ^ 0xC71C_2830).wrapping_mul(0x19660D).wrapping_add(0x3C6E_F35F);
        let next = seed.wrapping_mul(0x19660D).wrapping_add(0x3C6E_F35F);
        let r = f32::from_bits((((next & 0xFFFF_01FF) | (seed >> 16)) >> 9) | 0x3F80_0000);
        let t0 = (r - 1.0) * 60.0 + self.sway_params[0] * clock;
        let b = t0 + f32::from_bits(0x4254_FAE1);
        let n_b = gradient(table, f32::from_bits(0x434D_A45A) - b);
        let n_a = gradient(table, t0 + f32::from_bits(0x42F6_B646));
        let scale = f32::from_bits(0x3C8E_FA35) * 8.0 * self.rotor;
        self.sway[0] = (n_b + n_a) * 0.5 + 1.0 - 1.0;
        self.sway[0] = self.sway[0] * self.sway_params[1] * scale * share;
        let n_c = gradient(table, b + f32::from_bits(0x4337_3C29));
        let n_d = gradient(table, f32::from_bits(0x427D_B53F) - t0);
        self.sway[1] = ((n_c + n_d) * 0.5 + 1.0 - 1.0) * (self.sway_params[3] * 3.0) * scale * share;
        let m = body.motion();
        let k = self.sway_params[4] * 30.0;
        let mass = m.mass();
        let a = mass * k * self.sway[1];
        let bk = self.sway[0] * mass * k;
        let c0 = m.rotation[0];
        let c2 = m.rotation[2];
        let u = normalize([c0[0], 0.0, c0[2]]);
        let w = normalize([c2[0], 0.0, c2[2]]);
        let force = [w[0] * bk + u[0] * a, w[1] * bk + u[1] * a, w[2] * bk + u[2] * a, 0.0];
        body.wake();
        body.apply_force(dt, force);
    }
}

/// `mass · push` (x87 `fmul`) `· dt · air`, stored as a float (`0x451BE3`–`0x451C01`).
fn st_mul(mass: f32, push: f32, dt: f32, air: f32) -> f32 {
    (f64::from(mass) * f64::from(push) * f64::from(dt) * f64::from(air)) as f32
}

/// The helicopter's contact listener (vtables `0xBAA3D8` / `0xBAA3EC`, ctor `0x450C80`): eight point ids
/// (`+0x10`..`+0x1E`, 0xFFFF free) whose count is the actor's ground contact (`0x40E170`). Its callbacks
/// need the other body's mass and owner, which the world holds; so it records the events, and the game
/// decides them after the world's step ([`HeliContactEvent`]), before any actor reads the count again.
#[derive(Clone, Default)]
pub struct HeliContacts {
    pub events: std::sync::Arc<std::sync::Mutex<Vec<HeliContactEvent>>>,
    /// The listener's body (`+0xC`), set once the body is in the world.
    pub body: std::sync::Arc<std::sync::Mutex<Option<usize>>>,
}

/// A recorded callback of [`HeliContacts`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HeliContactEvent {
    /// Confirmed `0x451140`: the point `id`, the other body, the point's normal as seen from the helicopter
    /// (the separating normal, negated when the helicopter is the manager's second body: `0x451194`–`0x4511AA`).
    Confirmed { id: u16, other: usize, normal: [f32; 3], position: [f32; 3] },
    /// Removed `0x451360`.
    Removed { id: u16, body_a: usize, body_b: usize },
    /// Added `0x450CF0` (the rotor strike and the knock-back of people): not ported.
    Added { other: usize },
}

impl ContactListener for HeliContacts {
    fn contact_point_added(&mut self, event: &mut mercs2_physics::hkp::contact::ContactPointAddedEvent<'_>) {
        let me = *self.body.lock().expect("the listener's body lock");
        let other = if Some(event.body_a) == me { event.body_b } else { event.body_a };
        self.events.lock().expect("the listener's event lock").push(HeliContactEvent::Added { other });
    }
    fn contact_point_confirmed(&mut self, event: &mut mercs2_physics::hkp::contact::ContactPointConfirmedEvent<'_>) {
        let me = *self.body.lock().expect("the listener's body lock");
        let (other, sign) = if Some(event.body_a) == me { (event.body_b, 1.0f32) } else { (event.body_a, -1.0f32) };
        let n = event.point.separating_normal;
        let p = event.point.position;
        self.events.lock().expect("the listener's event lock").push(HeliContactEvent::Confirmed {
            id: event.id,
            other,
            normal: [n[0] * sign, n[1] * sign, n[2] * sign],
            position: [p[0], p[1], p[2]],
        });
    }
    fn contact_point_removed(&mut self, event: &mercs2_physics::hkp::contact::ContactPointRemovedEvent<'_>) {
        self.events.lock().expect("the listener's event lock").push(HeliContactEvent::Removed { id: event.id, body_a: event.body_a, body_b: event.body_b });
    }
    fn contact_process(&mut self, _event: &mercs2_physics::hkp::contact::ContactProcessEvent<'_>) {}
}

/// The listener's id slots (`+0x10`..`+0x1E`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeliPointSlots(pub [u16; 8]);

impl Default for HeliPointSlots {
    fn default() -> Self {
        HeliPointSlots([0xFFFF; 8])
    }
}

impl HeliPointSlots {
    /// `0x40E170`: the slots in use.
    pub fn count(&self) -> i32 {
        self.0.iter().filter(|&&s| s != 0xFFFF).count() as i32
    }

    /// `0x496590` (slot of `0x451460`): nothing when `id` is held; else into the first free slot, none when full.
    pub fn add(&mut self, id: u16) {
        if self.0.contains(&id) {
            return;
        }
        if let Some(s) = self.0.iter_mut().find(|s| **s == 0xFFFF) {
            *s = id;
        }
    }

    /// `0x4513CF`–`0x4513F0`: the slot holding `id` freed.
    pub fn remove(&mut self, id: u16) {
        if let Some(s) = self.0.iter_mut().find(|s| **s == id) {
            *s = 0xFFFF;
        }
    }
}

/// The confirmed callback's test (`0x451140`): a point of the helicopter on another body counts as ground
/// when the other is fixed (mass 0) or heavier than 500 (`[0xD2D820]`), is no aircraft (kind 4) and its owner's
/// byte `+0xC4` is clear, and the point's normal from the helicopter is within `acos 0.9` (`[0xBB3E44]`) of the
/// helicopter's up axis. `up` is the body's `col1`.
pub fn counts_as_ground(normal: [f32; 3], up: [f32; 3], other_mass: f32, other_kind: Option<i32>, other_flag_c4: bool) -> bool {
    if other_mass != 0.0 && !(other_mass > 500.0) {
        return false;
    }
    let dot = (normal[2] * up[2] + up[1] * normal[1]) + normal[0] * up[0];
    dot > 0.9 && other_kind != Some(4) && !other_flag_c4
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flying() -> HeliActor {
        let rec = mercs2_formats::heli_physics::HeliPhysics {
            mass: 0.0,
            max_elevation_speed: 20.0,
            max_fwd_speed: 25.0,
            max_right_speed: 25.0,
            fwd_speed_acc: 0.5,
            right_speed_acc: 1.0,
            max_yaw_speed: 4.0,
            yaw_acc: 4.5,
            yaw_damp: 9.0,
            max_pitch: 0.55,
            pitch_accel: 1.0,
            max_roll_fwd: 0.59,
            max_roll_side: 0.4,
            roll_accel: 0.85,
            low_speed_yaw_speed: 5.0,
            low_speed_limit: 10.0,
            hi_speed_yaw_loss: 0.5,
            bank_speed_limit: 25.0,
            max_roll_bank: 0.3,
            bank_yaw_amplification: 3.0,
            fwd_speed_no_input_inertia: 0.6,
            kick_back: 1,
        };
        HeliActor::new(&rec, 1, true, false)
    }

    /// `0x4397A0`'s three keys, read from its instructions (`0x439841`, `0x4397F0`, `0x4397D1`) and `0x4515E0`.
    #[test]
    fn the_owner_message_enters_crash_destroyed_and_hit_spin() {
        let mut a = flying();
        a.owner_message(0x840F_D56A, [1.0, 0.0, 0.0], [0.0; 3]);
        assert!(a.crashing && a.rest_check && !a.hit && a.state == 0);

        let mut a = flying();
        a.owner_message(0xC433_22C3, [1.0, 0.0, 0.0], [0.0; 3]);
        assert_eq!(a.state, 2);
        assert_eq!(a.sway_params, [0.5, 1.5, 1.0, 4.0, 0.5], "+0xC0, +0xC4, +0xC8, +0xCC from [0xBBB99C] [0xB9C650] [0xB9B664] [0xB97744]; +0xD0 stays");
        assert!(a.rest_check && !a.crashing);

        let mut a = flying();
        a.hit_time = 7.0;
        a.owner_message(0x28AC_1A25, [1.0, 0.0, 0.0], [2.0, 5.0, 5.0]);
        assert!(a.hit && a.spin == 1 && a.rest_check && a.hit_time == 0.0);
        assert_eq!(a.sway_params, [0.5, 3.0, 1.0, 3.0, 0.5], "[0xBA8990] is 3.0");
        a.spin = 7;
        a.owner_message(0x28AC_1A25, [-1.0, 0.0, 0.0], [2.0, 5.0, 5.0]);
        assert_eq!(a.spin, 7, "a helicopter already hit (+0x49) is left alone");
        let mut b = flying();
        b.owner_message(0x28AC_1A25, [1.0, 0.0, 0.0], [-2.0, 0.0, 0.0]);
        assert_eq!(b.spin, 0, "a negative dot spins the other way");
        let mut c = flying();
        c.owner_message(0x28AC_1A25, [1.0, 0.0, 0.0], [f32::NAN, 0.0, 0.0]);
        assert_eq!(c.spin, 1, "COMISS unordered takes the JBE");

        let mut d = flying();
        d.owner_message(0x1234_5678, [1.0, 0.0, 0.0], [0.0; 3]);
        assert_eq!(d, flying(), "any other key does nothing");
    }

    /// The sway of the flown helicopter of `20261021_chris-jacobs-flying-winch` (actor `0x1D610B00`, owner guid
    /// `0x000F9A2A`): `+0x54` = `0xBCC80DB8` and `+0x58` = `0x3C79ECD6` from the capture's `[0xDFBD84]` =
    /// `0x44FB1F72`, rotor 1, air clock 1, `+0xC0` 0.4, `+0xC4` 1, `+0xCC` 1.
    #[test]
    fn the_sway_is_the_flying_winch_captures() {
        struct Still(Motion);
        impl HeliBody for Still {
            fn motion(&self) -> &Motion {
                &self.0
            }
            fn gravity(&self) -> [f32; 3] {
                [0.0, -9.81, 0.0]
            }
            fn wake(&mut self) {}
            fn set_angular_velocity(&mut self, _w: [f32; 4]) {}
            fn apply_linear_impulse(&mut self, _j: [f32; 4]) {}
            fn apply_force(&mut self, _dt: f32, _f: [f32; 4]) {}
            fn apply_torque(&mut self, _dt: f32, _t: [f32; 4]) {}
        }
        let rec = mercs2_formats::heli_physics::HeliPhysics {
            mass: 0.0,
            max_elevation_speed: 20.0,
            max_fwd_speed: 25.0,
            max_right_speed: 25.0,
            fwd_speed_acc: 0.5,
            right_speed_acc: 1.0,
            max_yaw_speed: 4.0,
            yaw_acc: 4.5,
            yaw_damp: 9.0,
            max_pitch: 0.55,
            pitch_accel: 1.0,
            max_roll_fwd: 0.59,
            max_roll_side: 0.4,
            roll_accel: 0.85,
            low_speed_yaw_speed: 5.0,
            low_speed_limit: 10.0,
            hi_speed_yaw_loss: 0.5,
            bank_speed_limit: 25.0,
            max_roll_bank: 0.3,
            bank_yaw_amplification: 3.0,
            fwd_speed_no_input_inertia: 0.6,
            kick_back: 1,
        };
        let mut a = HeliActor::new(&rec, 0x000F_9A2A, true, false);
        a.air_time = 1.0;
        let mut body = Still(Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0));
        a.sway(&mut body, &noise_table(), f32::from_bits(0x44FB_1F72), 1.0 / 60.0);
        assert_eq!(a.sway.map(f32::to_bits), [0xBCC8_0DB8, 0x3C79_ECD6]);
    }

    /// `0x453B30` keeps 0.99 per 1/60 s: two whole steps and a share of a third.
    #[test]
    fn the_rotor_decays_by_its_factor_per_sixtieth() {
        let one = decay(1.0, 0.99, 1.0 / 60.0);
        assert!((one - 0.99).abs() < 1e-4, "{one}");
        let two = decay(1.0, 0.99, 2.5 / 60.0);
        assert!((two - 0.99f32.powf(2.5)).abs() < 1e-3, "{two}");
        assert_eq!(decay(0.5, 0.95, 20.0), 0.0);
    }

    /// The listener's eight slots: an id once, freed by id, none past eight.
    #[test]
    fn the_point_slots_hold_eight_ids() {
        let mut s = HeliPointSlots::default();
        for id in 0..10 {
            s.add(id);
            s.add(id);
        }
        assert_eq!(s.count(), 8);
        s.remove(3);
        assert_eq!(s.count(), 7);
        s.add(9);
        assert_eq!(s.0[3], 9);
    }
}

/// The private items of this file against the exe's own bytes: each test reads the vectors file `mercs2_probe fn-vectors`
/// wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same inputs to the port's item and
/// compares every returned row bit for bit.
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above; the cases that returned.
    fn returned_cases(text: &str, function: &str) -> (Vectors, usize) {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let ok = v.cases.iter().filter(|c| c.end == End::Returned).count();
        let other = v.cases.len() - ok;
        (v, other)
    }

    /// The little-endian word at `off` of a captured buffer.
    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan_bits(b: u32) -> bool {
        (b & 0x7F80_0000) == 0x7F80_0000 && (b & 0x007F_FFFF) != 0 && (b & 0x0040_0000) == 0
    }

    /// Whether a row has a signalling-NaN float input. The harness's `fld m32` keeps a signalling NaN's bits, where the real
    /// x87 quiets it at the load (main, 2026-12-21, the brief's signalling-NaN rule; INFERRED from Intel's manual, not run on
    /// hardware). On such a row, `same_f32` sets the top mantissa bit of every NaN on both sides before it compares.
    fn row_has_snan(input_bits: &[u32]) -> bool {
        input_bits.iter().any(|&b| is_snan_bits(b))
    }

    /// The x86 indefinite NaN `0xFFC00000` the exe's SSE makes for an invalid operation; arm64 (this host) makes `0x7FC00000`.
    /// IEEE 754 leaves that sign to the host, so that pair may differ and nothing else. On a row with a signalling-NaN input
    /// (`snan_row`) the top mantissa bit is set on both sides first.
    fn same_f32(rust: f32, exe_bits: u32, snan_row: bool) -> bool {
        const QUIET: u32 = 0x0040_0000;
        let (mut r, mut e) = (rust.to_bits(), exe_bits);
        if snan_row {
            if rust.is_nan() {
                r |= QUIET;
            }
            if f32::from_bits(e).is_nan() {
                e |= QUIET;
            }
        }
        r == e || (e == 0xFFC0_0000 && r == 0x7FC0_0000)
    }

    /// `0x452FE0`, `HeliActor::yaw_rate(s)`: the exe reads the actor in eax and `s` in xmm0; the record words are the actor's
    /// `+0x6C + 4i` (`record[i]`), so the test fills `record` from the case's buffer at those offsets. All 310 returned rows
    /// are compared; the cases reach the three branches of the exe function (the spec's comments name them).
    #[test]
    fn fn_00452fe0_yaw_rate() {
        let (v, other) = returned_cases(include_str!("../tests/fn_vectors/00452fe0.vec"), "0x00452fe0");
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), other), (310, 0));
        for c in ok {
            let buf = &c.inputs[0];
            let mut record = [0.0f32; 20];
            for (i, r) in record.iter_mut().enumerate() {
                *r = f32::from_bits(word(buf, 0x6C + 4 * i));
            }
            let a = HeliActor {
                inputs: [0.0; 4],
                climb: 0.0,
                rotor: 0.0,
                spin: 0,
                state: 0,
                crashing: false,
                hit: false,
                ground_time: 0.0,
                air_time: 0.0,
                sway: [0.0; 2],
                drift: [0.0; 3],
                has_driver: false,
                record,
                kick_back: false,
                sway_params: [0.0; 5],
                hit_time: 0.0,
                rotor_height: 0.0,
                rest_check: false,
                flag_e5: false,
                guid: 0,
            };
            let s = f32::from_bits(c.input_u32(1));
            let got = a.yaw_rate(s);
            let mut inputs: Vec<u32> = (0..20).map(|i| word(buf, 0x6C + 4 * i)).collect();
            inputs.push(c.input_u32(1));
            let snan = row_has_snan(&inputs);
            assert!(same_f32(got, c.output_u32(0), snan), "case {} yaw_rate({s:?}) = {got:?}", c.index);
        }
    }

    /// `0x4517B0`, `HeliActor::spin_rotor(dt)`: the exe reads the crashing byte `+0x48`, the state `+0x44`, the climb `+0x28`,
    /// the ground time `+0x4C` and the rotor `+0x3C`, writes only the rotor `+0x3C` (through the decay `0x453B30`, which the
    /// integration test `fn_00453b30_decay` covers), and returns `ret 4`. The test fills the actor's fields at those offsets,
    /// runs the port's `spin_rotor`, and checks the rotor and that the exe left every other byte of the actor alone. All 292
    /// returned rows are compared; the spec's comments name the case that reaches each branch.
    #[test]
    fn fn_004517b0_spin_rotor() {
        let (v, other) = returned_cases(include_str!("../tests/fn_vectors/004517b0.vec"), "0x004517b0");
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), other), (292, 0));
        for c in ok {
            let (inb, outb) = (&c.inputs[0], &c.outputs[0]);
            let mut a = HeliActor {
                inputs: [0.0; 4],
                climb: 0.0,
                rotor: f32::from_bits(word(inb, 0x3C)),
                spin: 0,
                state: word(inb, 0x44) as i32,
                crashing: inb[0x48] != 0,
                hit: false,
                ground_time: f32::from_bits(word(inb, 0x4C)),
                air_time: 0.0,
                sway: [0.0; 2],
                drift: [0.0; 3],
                has_driver: false,
                record: [0.0; 20],
                kick_back: false,
                sway_params: [0.0; 5],
                hit_time: 0.0,
                rotor_height: 0.0,
                rest_check: false,
                flag_e5: false,
                guid: 0,
            };
            a.inputs[0] = f32::from_bits(word(inb, 0x28));
            let dt = f32::from_bits(c.input_u32(1));
            a.spin_rotor(dt);
            let snan = row_has_snan(&[word(inb, 0x3C), word(inb, 0x28), word(inb, 0x4C), c.input_u32(1)]);
            assert!(same_f32(a.rotor, word(outb, 0x3C), snan), "case {} spin_rotor(dt {dt:?}) rotor = {:?}", c.index, a.rotor);
            assert_eq!(outb[..0x3C], inb[..0x3C], "case {} bytes before the rotor", c.index);
            assert_eq!(outb[0x40..], inb[0x40..], "case {} bytes after the rotor", c.index);
        }
    }

    /// `0x453670`, `HeliActor::check_rest(m, contacts)`. The exe reads the listener at `this+0xD8` and counts its slots
    /// (`+0x10`..`+0x1E`) through `0x451400`, which is `HeliPointSlots::count`; it reads the link at `this+0x18`. When the
    /// int at `link+0x28` is 1 the motion is at `ESI = link+0x10 + sign-extend(byte at link+0x20)` (`0x453684`–`0x453694`),
    /// else at 0 (and the exe faults on it, so no returned row takes that path). Its velocities are at `ESI+0x1A0` (linear)
    /// and `ESI+0x1B0` (angular). The exe writes `this+0xE4` only when the count is above 0, and otherwise keeps the byte.
    /// PART ONLY: the port's `rest_check` is a `bool`, so this test compares the rest byte on the rows where its entry value
    /// is 0 or 1. The one row whose entry byte is 200 with no contacts (the exe keeps 200; the port holds `true`) is
    /// counted and not compared: it is the open difference, named in the handover. All 322 returned rows run; the spec's
    /// comments name the case that reaches each branch.
    #[test]
    fn fn_00453670_check_rest_byte_0_or_1() {
        fn half(b: &[u8], off: usize) -> u16 {
            u16::from_le_bytes([b[off], b[off + 1]])
        }
        fn float(b: &[u8], off: usize) -> f32 {
            f32::from_bits(word(b, off))
        }
        let (v, other) = returned_cases(include_str!("../tests/fn_vectors/00453670.vec"), "0x00453670");
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), other), (322, 0));
        let mut seen = [0usize; 5];
        let mut excluded = 0usize;
        for c in ok {
            let (this_in, this_out) = (&c.inputs[0], &c.outputs[0]);
            let (listener_in, link_in) = (&c.inputs[1], &c.inputs[2]);
            // The exe writes nothing but `this+0xE4`: the listener and the link come back as they went in.
            assert_eq!(&c.outputs[1], listener_in, "case {} listener bytes", c.index);
            assert_eq!(&c.outputs[2], link_in, "case {} link bytes", c.index);

            let slots = HeliPointSlots(std::array::from_fn(|i| half(listener_in, 0x10 + 2 * i)));
            let flag = word(link_in, 0x28) as i32;
            assert_eq!(flag, 1, "case {} the flag is always 1 on a returned row", c.index);
            let esi = 0x10 + i64::from(link_in[0x20] as i8);
            let lin = usize::try_from(esi + 0x1A0).expect("motion inside the link");
            let ang = usize::try_from(esi + 0x1B0).expect("motion inside the link");
            let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
            m.linear_velocity = [float(link_in, lin), float(link_in, lin + 4), float(link_in, lin + 8), 0.0];
            m.angular_velocity = [float(link_in, ang), float(link_in, ang + 4), float(link_in, ang + 8), 0.0];

            let mut a = HeliActor {
                inputs: [0.0; 4],
                climb: 0.0,
                rotor: 0.0,
                spin: 0,
                state: 0,
                crashing: false,
                hit: false,
                ground_time: 0.0,
                air_time: 0.0,
                sway: [0.0; 2],
                drift: [0.0; 3],
                has_driver: false,
                record: [0.0; 20],
                kick_back: false,
                sway_params: [0.0; 5],
                hit_time: 0.0,
                rotor_height: 0.0,
                rest_check: this_in[0xE4] != 0,
                flag_e5: this_in[0xE5] != 0,
                guid: 0,
            };
            a.check_rest(&m, slots.count());
            if this_in[0xE4] > 1 && slots.count() <= 0 {
                excluded += 1;
            } else {
                assert_eq!(u8::from(a.rest_check), this_out[0xE4], "case {} rest byte (count {})", c.index, slots.count());
            }
            assert_eq!(this_out[..0xE4], this_in[..0xE4], "case {} bytes before the rest byte", c.index);
            assert_eq!(this_out[0xE5..], this_in[0xE5..], "case {} bytes after the rest byte", c.index);

            // The branches of the exe function, labelled from the same inputs (the test's own reading of the rule).
            let lin = f64::from(m.linear_velocity[0] * m.linear_velocity[0] + m.linear_velocity[1] * m.linear_velocity[1] + m.linear_velocity[2] * m.linear_velocity[2]).sqrt();
            let ang = f64::from(m.angular_velocity[0] * m.angular_velocity[0] + m.angular_velocity[1] * m.angular_velocity[1] + m.angular_velocity[2] * m.angular_velocity[2]).sqrt();
            let branch = if slots.count() <= 0 {
                if this_in[0xE4] > 1 { 4 } else { 0 }
            } else if lin > 5.0 {
                1
            } else if ang > 3.0 {
                2
            } else {
                3
            };
            seen[branch] += 1;
        }
        for (b, name) in ["count 0 (returns, no write)", "linear speed above 5 (flag 1)", "angular speed above 3 (flag 1)", "still (flag 0)", "count 0 with a byte other than 0 or 1"].iter().enumerate() {
            assert!(seen[b] > 0, "branch not reached: {name}");
        }
        assert_eq!(excluded, seen[4], "the excluded rows are exactly the count-0 rows with a byte above 1");
        assert_eq!(excluded, 1, "the open part is the one explicit case (byte 200)");
    }

    /// `0x4514A0`, `HeliActor::driverless_inputs(table, clock)`. The exe reads the actor in `esi` (its `+0x68` has-driver byte,
    /// `+0x4C` ground time) and the clock global `0xDFBD84`; it writes the drift `+0x5C`, `+0x60`, `+0x64` and nothing else.
    /// The noise table is the global `0xF81B90` (poked by the spec, the port's `NOISE_TABLE`). Three branches of the exe
    /// function are counted (has-driver zero, ground-time zero, computed); the clamps to [-1, 1] must be hit by some row.
    /// All 208 returned rows are compared; the spec's comments name the case that reaches each branch.
    #[test]
    fn fn_004514a0_driverless_inputs() {
        let (v, other) = returned_cases(include_str!("../tests/fn_vectors/004514a0.vec"), "0x004514a0");
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), other), (208, 0));
        let table = noise_table();
        let mut seen = [0usize; 3];
        let mut clamp_hits = [0usize; 2];
        for c in ok {
            let (inb, outb) = (&c.inputs[0], &c.outputs[0]);
            let clock_bits = c.input_u32(1);
            let clock = f32::from_bits(clock_bits);
            let ground = f32::from_bits(word(inb, 0x4C));
            let has_driver = inb[0x68] != 0;
            let mut a = HeliActor {
                inputs: [0.0; 4],
                climb: 0.0,
                rotor: 0.0,
                spin: 0,
                state: 0,
                crashing: false,
                hit: false,
                ground_time: ground,
                air_time: 0.0,
                sway: [0.0; 2],
                drift: [0.0; 3],
                has_driver,
                record: [0.0; 20],
                kick_back: false,
                sway_params: [0.0; 5],
                hit_time: 0.0,
                rotor_height: 0.0,
                rest_check: false,
                flag_e5: false,
                guid: 0,
            };
            a.driverless_inputs(&table, clock);
            let snan = row_has_snan(&[word(inb, 0x4C), clock_bits]);
            for (i, off) in [0x5C, 0x60, 0x64].into_iter().enumerate() {
                assert!(same_f32(a.drift[i], word(outb, off), snan), "case {} drift[{i}] clock {clock:?} = {:?}", c.index, a.drift[i]);
            }
            assert_eq!(outb[..0x5C], inb[..0x5C], "case {} bytes before the drift", c.index);
            assert_eq!(outb[0x68..], inb[0x68..], "case {} bytes after the drift", c.index);
            if has_driver {
                seen[0] += 1;
            } else if ground > 0.5 {
                seen[1] += 1;
            } else {
                seen[2] += 1;
            }
            for d in a.drift {
                if d == -1.0 {
                    clamp_hits[0] += 1;
                } else if d == 1.0 {
                    clamp_hits[1] += 1;
                }
            }
        }
        assert!(seen.iter().all(|&n| n > 0), "a branch is not reached: {seen:?}");
        assert!(clamp_hits.iter().all(|&n| n > 0), "a clamp is not reached: {clamp_hits:?}");
    }
}
