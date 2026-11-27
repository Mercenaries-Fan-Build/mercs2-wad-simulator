//! What putting an island to sleep and waking it do to each body's motion: the final energy test
//! `FUN_008EBD70`, the collapse of the swept transform `FUN_008978E0` and the time words
//! `FUN_00896A20`. Sources: the notes repo's
//! [`islands_and_dynamic_pairs.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/islands_and_dynamic_pairs.md)
//! §D.3 and
//! [`n9/time/wake_sleep_callees.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n9/time/wake_sleep_callees.md)
//! §1–§2. The island side (the world's arrays, the listeners, the agents' times) is
//! [`super::havok_world::HavokWorld`]'s.

use super::motion::{quat_to_matrix, Motion};
use super::x87::{ld, st};

/// `qword 0xBEA990`: the cap on the radius in `FUN_008EBD70` (`0x8EBD92`).
const RADIUS_CAP: f64 = 1.0;
/// `qword 0xBEB478` (`0x8EBE31`).
const QUARTER: f64 = 0.25;
/// `qword 0xB59BF8` (`0x8EBE37`): f32(0.01) widened.
const ENERGY_MARGIN: f64 = 0.010_000_000_298_023_224;
/// `qword 0xBEB950`, `0xB149A0`, `0xBEA940`, `0xBEA9F0`: the Newton step of `FUN_008978E0`
/// (`0x8979B7`, `0x8979CD`).
const THREE_QUARTERS: f64 = 0.75;
const EIGHTH: f64 = 0.125;
const HALF: f64 = 0.5;
const THREE_HALVES: f64 = 1.5;
/// `f32 [0xB1499C]`: the interpolation's midpoint (`0x897A0E`).
const HALF_F32: f32 = 0.5;

/// `FUN_00896A20(a, b, ms)` (19 bytes): com0.w = a, com1.w = b. The single add (`0x8D660F`), the
/// batch add (`0x8DA687`) and the activation (`0x6B1E1E`) pass +0.0 twice.
pub fn set_time_words(m: &mut Motion, a: f32, b: f32) {
    m.com0[3] = a;
    m.com1[3] = b;
}

/// `FUN_008EBD70(stepInfo, entities, n, 0xD0)` (`0x8EBD70`–`0x8EBE75`, x87): whether an island of
/// `motions` may be put to sleep. For each motion in order: r = min(objectRadius, 1.0) stored f32
/// (`0x8EBD92`–`0x8EBDB4`: the cap replaces r when r > 1.0, ordered); W = f32(wz² + (wy² + wx²));
/// V = f32(vz² + (vy² + vx²)); E = f32((r·r)·W + V) with r·r not rounded; T = f32(E·0.25 − 0.01);
/// ref = the energy maximum of sample 1 (`+0x10C`) when count 0's low 7 bits ≤ count 1's (unsigned,
/// `0x8EBE45`), else of sample 0 (`+0xFC`); ref < T (ordered) answers false. All pass: true.
pub fn final_energy_test<'a>(motions: impl IntoIterator<Item = &'a Motion>) -> bool {
    for m in motions {
        let r = if ld(m.object_radius) > RADIUS_CAP { RADIUS_CAP } else { ld(m.object_radius) };
        let r = ld(st(r));
        let c1 = (m.deactivation_num_inactive_frames[1] as u8) & 0x7F;
        let c0 = (m.deactivation_num_inactive_frames[0] as u8) & 0x7F;
        let (w, v) = (m.angular_velocity.map(ld), m.linear_velocity.map(ld));
        let ww = ld(st(w[2] * w[2] + (w[1] * w[1] + w[0] * w[0])));
        let vv = ld(st(v[2] * v[2] + (v[1] * v[1] + v[0] * v[0])));
        let e = ld(st((r * r) * ww + vv));
        let t = st(e * QUARTER - ENERGY_MARGIN);
        let reference = if c0 <= c1 { m.deactivation_ref_position[1][3] } else { m.deactivation_ref_position[0][3] };
        if reference < t {
            return false;
        }
    }
    true
}

/// `FUN_008978E0(t, ms)` (949 bytes, x87): the swept transform collapsed at time `t`, as the island
/// deactivation calls it for each body with t = the island's `+0x44` (`0x6B1FB4`).
///
/// - t' = t when com0.w < t (ordered), else com0.w (`0x8978F8`); frac = f32((t' − com0.w)·com1.w).
/// - s = f32(rot1 + rot0) per lane; C = f32(((s.y² + s.x²) + s.z²) + s.w²); y0 = f32(0.75 − 0.125·C);
///   y = f32((1.5 − ((C·0.5)·y0)·y0)·y0); mid = f32(s·y) per lane (`0x897955`–`0x8979ED`).
/// - frac < 0.5 (ordered): g = f32(frac + frac), om = f32(1 − g), q = f32(mid·g + om·rot0); else
///   g = f32((frac + frac) − 1), om = f32(1 − g), q = f32(mid·om + g·rot1) (`0x897A27`, `0x897A80`).
/// - n = f32(((q.y² + q.x²) + q.z²) + q.w²); inv = +0.0 when n = 0 (ordered equal), else
///   f32(1/f32(sqrt(n))) (`0x897B01`); rot1 = f32(q·inv); rot0 = rot1.
/// - com1 = f32(com0·f32(1 − frac) + frac·com1) on four lanes; com0 = com1; com0.w = t';
///   com1.w = +0.0 (`0x897B7F`–`0x897BCD`).
/// - The rotation columns from rot1 (`0x88D070`); the translation = f32(com1 − R·comLocal), its w
///   f32(com1.w − 0.0) (`0x897BF3`..).
///
/// deltaAngle and objectRadius are not written.
pub fn collapse_motion_state(t: f32, m: &mut Motion) {
    let t0 = m.com0[3];
    let t = if t0 < t { t } else { t0 };
    let frac = st((ld(t) - ld(m.com0[3])) * ld(m.com1[3]));
    let (r0, r1) = (m.rot0, m.rot1);
    let s = [0, 1, 2, 3].map(|k| st(ld(r1[k]) + ld(r0[k])));
    let sl = s.map(ld);
    let c = ld(st(((sl[1] * sl[1] + sl[0] * sl[0]) + sl[2] * sl[2]) + sl[3] * sl[3]));
    let y0 = ld(st(THREE_QUARTERS - EIGHTH * c));
    let y = ld(st((THREE_HALVES - ((c * HALF) * y0) * y0) * y0));
    let mid = sl.map(|x| ld(st(x * y)));
    let f = ld(frac);
    let q = if frac < HALF_F32 {
        let g = ld(st(f + f));
        let om = ld(st(1.0 - g));
        [0, 1, 2, 3].map(|k| st(mid[k] * g + om * ld(r0[k])))
    } else {
        let g = ld(st((f + f) - 1.0));
        let om = ld(st(1.0 - g));
        [0, 1, 2, 3].map(|k| st(mid[k] * om + g * ld(r1[k])))
    };
    let ql = q.map(ld);
    let n = st(((ql[1] * ql[1] + ql[0] * ql[0]) + ql[2] * ql[2]) + ql[3] * ql[3]);
    let inv = if n == 0.0 { 0.0 } else { st(1.0 / ld(st(ld(n).sqrt()))) };
    let rot = ql.map(|x| st(x * ld(inv)));
    m.rot1 = rot;
    m.rot0 = rot;
    let omf = ld(st(1.0 - f));
    let com1 = [0, 1, 2, 3].map(|k| st(ld(m.com0[k]) * omf + f * ld(m.com1[k])));
    m.com1 = com1;
    m.com0 = com1;
    m.com0[3] = t;
    m.com1[3] = 0.0;
    transform_from_sweep(m);
}

/// The tail of `FUN_008978E0` (`0x897BE1`–`0x897C90`): the rotation columns from rot1 (`0x88D070`)
/// and the translation f32(com1 − R·comLocal) per lane, R·comLocal as
/// f32((R1·c.y + c.x·R0) + R2·c.z), its w f32(com1.w − 0.0).
pub(crate) fn transform_from_sweep(m: &mut Motion) {
    m.rotation = quat_to_matrix(m.rot1);
    let (r, cl) = (m.rotation.map(|col| col.map(ld)), m.com_local.map(ld));
    let turned = [0, 1, 2].map(|k| st((r[1][k] * cl[1] + cl[0] * r[0][k]) + r[2][k] * cl[2]));
    m.translation = [st(ld(m.com1[0]) - ld(turned[0])), st(ld(m.com1[1]) - ld(turned[1])), st(ld(m.com1[2]) - ld(turned[2])), st(ld(m.com1[3]) - 0.0)];
}
