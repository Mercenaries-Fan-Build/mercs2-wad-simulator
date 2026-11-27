//! Firing pipeline — the `RuntimeWeapon` per-tick leaf (code map §2/§9 step 2).
//!
//! A trigger-pull becomes a shot here: fire-rate cooldown, magazine/reload gating, and hitscan-vs-
//! projectile dispatch. This is the reimpl of the pooled RuntimeWeapon update inside `FUN_0051cff0`
//! (the exact SecuROM-virtualised leaf math is confirm-live, code map §8.1; the *structure* —
//! `RateOfFire` delay → `iBulletsPerShot` shots → magazine/`iClipSize`/reload — is faithful).
//!
//! Homing launchers defer the actual missile spawn to [`crate::homing`] (only when the lock FSM reports
//! `Locked`), mirroring the exe's split of firing (`FUN_0051cff0`) from launch (`FUN_0052d120`).

use glam::Vec3;
use hecs::{Entity, World};

use mercs2_core::event::{Event, EventArg, EventBus};
use mercs2_core::PhysicsQuery;

use mercs2_core::random::Lcg;

use crate::components::{HomingState, RuntimeProjectile, RuntimeWeapon, RuntimeWeaponProjectile, WeaponFrame};
use mercs2_core::Human;
use crate::events::WEAPON_EVENT;
use crate::impact::Impact;
use crate::stats::FireType;

/// Maximum hitscan range (m). `// CONFIRM-LIVE:` the exe derives this from the weapon/projectile range
/// fields; this is a conventional cap until pinned.
pub const HITSCAN_MAX_RANGE: f32 = 500.0;

/// Reload duration (s). `// CONFIRM-LIVE:` the exe's reload time is animation/`wpn_*`-driven; a fixed
/// stand-in until pinned. Not a fidelity blocker (`DEFERRED.md`).
pub const RELOAD_TIME: f32 = 2.0;

/// `0x00B977F8`: the interval below which the scatter does not decay.
const C_1E4: f32 = f32::from_bits(0x38D1_B717);
/// `0x00BBB99C`.
const C_HALF: f32 = 0.5;
/// `0x00B92874`.
const C_TWO: f32 = 2.0;
/// `0x00B9B664`.
const C_ONE: f32 = 1.0;
/// `0x00BEAA2C`: the listings negate with `-0.0 - x`.
const C_NEG_ZERO: f32 = -0.0;
/// `0x00DFDCA4`.
const C_NEG_HALF: f32 = -0.5;
/// `0x00BEAB18`: the degrees-to-radians factor of the cone (`0x3C8EF34D`, not the exact `π/180`).
const C_CONE_DEG: f32 = f32::from_bits(0x3C8E_F34D);
/// `0x00DF5790`: 2π.
const C_TWO_PI: f32 = f32::from_bits(0x40C9_0FDB);
/// `0x00CF28F4`: the next axis of `FUN_008231D0`'s largest-diagonal branch.
const QUAT_NEXT: [usize; 3] = [1, 2, 0];

/// `FUN_0051A5C0` (`edi` = the RuntimeWeaponProjectile), every fire tick: the scatter decays by
/// `(ScatterPerShot / interval) · (held ? 0.5 : 2.0) · dt` when the interval is above `1e-4`, then is
/// clamped to `[ScatterMin, ScatterMax]`, or to the aim-mode bounds when the weapon is a player's and
/// `aim_mode` (the owner's RTHuman record `+0x3E` bit 0, looked up at `0x0051A6BA`) is set. No
/// WeaponScatter record: nothing changes (`0x0051A5EC`).
pub fn scatter_decay(rwp: &mut RuntimeWeaponProjectile, dt: f32, trigger_held: bool, is_player: bool, aim_mode: bool) {
    let Some(s) = rwp.scatter else { return };
    if rwp.interval > C_1E4 {
        let rate = if trigger_held { C_HALF } else { C_TWO };
        let x = s.per_shot / rwp.interval;
        let x = x * rate;
        let x = x * dt;
        rwp.scatter_cur = rwp.scatter_cur - x;
    }
    let (lo, hi) = if is_player && aim_mode { (s.aim_mode_min, s.aim_mode_max) } else { (s.min, s.max) };
    let cur = rwp.scatter_cur;
    // `comiss lo, cur; ja` then `comiss cur, hi; jbe` (`0x0051A6F0`–`0x0051A6FE`).
    rwp.scatter_cur = if lo > cur {
        lo
    } else if cur > hi {
        hi
    } else {
        cur
    };
}

/// `FUN_00423E60`: `fld dword; fsin` — the x87 sine of a float, stored by the caller as a float.
fn sin_x87(x: f32) -> f32 {
    (x as f64).sin() as f32
}

/// The CRT double cosine `0x00A74BB2` of a float (`cvtps2pd`, then `cvtsd2ss`).
fn cos_crt(x: f32) -> f32 {
    (x as f64).cos() as f32
}

/// A row-major 4×4 matrix as D3DX lays it out.
type Mat = [f32; 16];

/// `FUN_00822240`: rotation about X, rows (1,0,0,0) (0,c,s,0) (0,−s,c,0) (0,0,0,1).
fn rot_x(a: f32) -> Mat {
    let (s, c) = (sin_x87(a), cos_crt(a));
    [1.0, 0.0, 0.0, 0.0, 0.0, c, s, 0.0, 0.0, -s, c, 0.0, 0.0, 0.0, 0.0, 1.0]
}

/// `FUN_00822170`: the rotation about Y built from a literal 0.0 (`fldz`), rows (c,0,−0−s,0) (0,1,0,0)
/// (s,0,c,0) (0,0,0,1).
fn rot_y_zero() -> Mat {
    let (s, c) = (sin_x87(0.0), cos_crt(0.0));
    [c, 0.0, C_NEG_ZERO - s, 0.0, 0.0, 1.0, 0.0, 0.0, s, 0.0, c, 0.0, 0.0, 0.0, 0.0, 1.0]
}

/// `FUN_008220A0`: rotation about Z, rows (c,s,0,0) (−s,c,0,0) (0,0,1,0) (0,0,0,1).
fn rot_z(a: f32) -> Mat {
    let (s, c) = (sin_x87(a), cos_crt(a));
    [c, s, 0.0, 0.0, -s, c, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]
}

/// `D3DXMatrixMultiply` (`0x0096BC94`, d3dx9): `a · b`. Every element the cone builds has at most one
/// non-zero product, so the sum's order cannot change a result.
fn mat_mul(a: &Mat, b: &Mat) -> Mat {
    let mut r = [0.0f32; 16];
    for i in 0..4 {
        for j in 0..4 {
            r[i * 4 + j] = ((a[i * 4] * b[j] + a[i * 4 + 1] * b[4 + j]) + a[i * 4 + 2] * b[8 + j]) + a[i * 4 + 3] * b[12 + j];
        }
    }
    r
}

/// `FUN_00822310(tilt, theta)`: `(RotX(tilt) · RotY(0)) · RotZ(theta)`, then row 3 from `0x01176700`
/// (four zeros in the image).
fn cone_matrix(tilt: f32, theta: f32) -> Mat {
    let mut m = mat_mul(&mat_mul(&rot_x(tilt), &rot_y_zero()), &rot_z(theta));
    m[12..16].copy_from_slice(&[0.0; 4]);
    m
}

/// `FUN_008231D0`: the quaternion (x, y, z, w) of a rotation matrix, in the listing's operation order.
fn mat_to_quat(m: &Mat) -> [f32; 4] {
    let mut q = [0.0f32; 4];
    let t = m[0] + m[5];
    let t = t + m[10];
    if t > 0.0 {
        let s = (t + C_ONE).sqrt();
        q[3] = s * C_HALF;
        let f = C_HALF / s;
        q[0] = C_NEG_ZERO - (m[9] - m[6]) * f;
        q[1] = C_NEG_ZERO - (m[2] - m[8]) * f;
        q[2] = C_NEG_ZERO - (m[4] - m[1]) * f;
    } else {
        let mut i = 0;
        if m[5] > m[0] {
            i = 1;
        }
        if m[10] > m[5 * i] {
            i = 2;
        }
        let j = QUAT_NEXT[i];
        let k = QUAT_NEXT[j];
        let x = m[5 * i] + C_ONE;
        let x = x - m[5 * j];
        let x = x - m[5 * k];
        let s = x.sqrt();
        q[i] = s * C_NEG_HALF;
        let f = C_HALF / s;
        q[3] = (m[j + 4 * k] - m[k + 4 * j]) * f;
        q[j] = C_NEG_ZERO - (m[i + 4 * j] + m[j + 4 * i]) * f;
        q[k] = C_NEG_ZERO - (m[i + 4 * k] + m[k + 4 * i]) * f;
    }
    q
}

/// `FUN_0051E2B0(muzzle, out)` (`edi` = the RuntimeWeaponProjectile), once per round: two draws of the
/// game's random state `DAT_00DFCBAC` (four steps), `tilt = powf(u_a, CenterBias + 1) · (scatter ·
/// 0x3C8EF34D)`, `theta = u_b · 2π`, the cone's quaternion from [`cone_matrix`], then `out = {muzzle
/// position, out.stamp + 2, muzzle.quat ⊗ cone}` (the product written out at `0x0051E3F0`–`0x0051E4E0`)
/// and the bloom `scatter += ScatterPerShot`. `powf` is `FUN_00466010`: the CRT double `pow` of the two
/// floats, rounded to a float.
pub fn shot_cone(rwp: &mut RuntimeWeaponProjectile, rng: &mut Lcg, muzzle: &WeaponFrame, out: &mut WeaponFrame) {
    let center_bias = rwp.scatter.map_or(0.0, |s| s.center_bias);
    let u_a = rng.next_unit();
    let u_b = rng.next_unit();
    let k = rwp.scatter_cur * C_CONE_DEG;
    let theta = u_b * C_TWO_PI;
    let p = ((u_a as f64).powf((center_bias + C_ONE) as f64)) as f32;
    let tilt = p * k;
    let [cx, cy, cz, cw] = mat_to_quat(&cone_matrix(tilt, theta));
    let [mx, my, mz, mw] = muzzle.quat;
    out.pos = muzzle.pos;
    out.stamp = out.stamp.wrapping_add(2);
    let ow = ((cw * mw - cx * mx) - cy * my) - cz * mz;
    let ox = ((cx * mw + cw * mx) - cy * mz) + cz * my;
    let oy = ((cy * mw + cx * mz) + cw * my) - cz * mx;
    let oz = ((cw * mz - cx * my) + cz * mw) + cy * mx;
    out.quat = [ox, oy, oz, ow];
    if let Some(s) = rwp.scatter {
        rwp.scatter_cur = s.per_shot + rwp.scatter_cur;
    }
}

/// A deferred projectile spawn produced by the firing pass (applied after the weapon query is dropped).
struct SpawnProjectile(RuntimeProjectile);

/// Advance every [`RuntimeWeapon`] one fixed step: cool down the fire timer, run reloads, and — when
/// the trigger is down, the cooldown has elapsed, and the magazine is non-empty — fire. Hitscan shots
/// raycast through `physics` and damage the struck entity; projectile weapons (`muzzle_velocity > 0`)
/// spawn a [`RuntimeProjectile`]. Homing launchers only launch when their lock FSM is `Locked` (the
/// missile spawn is [`crate::homing::launch_missile`]).
///
/// Emits `WeaponEvent` per shot. Returns the number of shots fired this tick (for tests/telemetry).
/// Legacy entry point that **discards** the impact FX channel; call [`weapon_firing_system_impacts`]
/// to capture it.
pub fn weapon_firing_system(
    world: &mut World,
    dt: f32,
    bus: &mut EventBus,
    physics: Option<&dyn PhysicsQuery>,
) -> u32 {
    let mut sink = Vec::new();
    weapon_firing_system_impacts(world, dt, bus, physics, &mut sink)
}

/// As [`weapon_firing_system`], but appends a bullet/blood [`Impact`] for each resolved **hitscan**
/// strike (world surface or body) to `impacts`. Projectile and homing shots resolve their impacts in
/// their own flight systems, so nothing is emitted here for them.
pub fn weapon_firing_system_impacts(
    world: &mut World,
    dt: f32,
    bus: &mut EventBus,
    physics: Option<&dyn PhysicsQuery>,
    impacts: &mut Vec<Impact>,
) -> u32 {
    let mut spawns: Vec<SpawnProjectile> = Vec::new();
    let mut hitscans: Vec<(Entity, Vec3, Vec3, f32, crate::damage::DamageKey)> = Vec::new();
    let mut launches: Vec<Entity> = Vec::new(); // homing weapons that fired this tick
    let mut shots_fired = 0u32;

    for (we, w) in world.query::<(Entity, &mut RuntimeWeapon)>().iter() {
        // --- reload in progress ---
        if w.reloading {
            w.reload_timer -= dt;
            if w.reload_timer <= 0.0 {
                finish_reload(w);
            }
            continue;
        }
        // --- fire-rate cooldown ---
        if w.fire_cooldown > 0.0 {
            w.fire_cooldown -= dt;
        }
        // --- trigger release resets the semi/burst latch ---
        if !w.trigger_down {
            w.trigger_latched = false;
            // Auto-reload an empty magazine when the trigger is released (faithful convenience).
            if w.clip_ammo == 0 && w.can_reload() {
                begin_reload(w);
            }
            continue;
        }
        // --- empty magazine: auto-reload, no shot ---
        if w.clip_ammo <= 0 {
            if w.can_reload() {
                begin_reload(w);
            }
            continue;
        }
        // --- fire-mode gating ---
        let ready = w.fire_cooldown <= 0.0;
        let mode_ok = match w.stats.fire_type {
            FireType::Automatic => true,
            FireType::SemiAutomatic | FireType::Burst => !w.trigger_latched,
        };
        if !(ready && mode_ok) {
            continue;
        }

        // --- FIRE ---
        // Homing launcher: only launch when the lock FSM has acquired.
        if w.stats.homing.is_some() {
            if matches!(w.lock, HomingState::Locked { .. }) {
                launches.push(we);
                if !w.infinite_ammo {
                    w.clip_ammo -= 1;
                }
                w.fire_cooldown = w.stats.fire_interval();
                w.trigger_latched = true;
                shots_fired += 1;
                emit_weapon_event(bus, w.owner);
            }
            continue;
        }

        // Conventional gun: fire `iBulletsPerShot` shots.
        let pellets = w.stats.bullets_per_shot.max(1);
        for p in 0..pellets {
            let dir = spread_dir(w.aim_dir, w.stats.scatter_min, p, pellets);
            if w.stats.muzzle_velocity > 0.0 {
                // Projectile weapon.
                spawns.push(SpawnProjectile(RuntimeProjectile {
                    owner: w.owner,
                    pos: w.muzzle,
                    vel: dir * w.stats.muzzle_velocity,
                    gravity: w.stats.projectile_gravity,
                    life: w.stats.projectile_lifetime,
                    damage: w.stats.damage,
                    damage_key: w.stats.damage_key,
                    explosive: w.stats.explosive,
                }));
            } else {
                // Hitscan.
                hitscans.push((w.owner, w.muzzle, dir, w.stats.damage, w.stats.damage_key));
            }
        }
        if !w.infinite_ammo {
            w.clip_ammo -= 1;
        }
        w.fire_cooldown = w.stats.fire_interval();
        w.trigger_latched = true;
        shots_fired += 1;
        emit_weapon_event(bus, w.owner);
    }

    // --- apply deferred effects ---
    for SpawnProjectile(p) in spawns {
        world.spawn((p,));
    }
    for (owner, origin, dir, damage, key) in hitscans {
        if let Some(pq) = physics {
            if let Some(hit) = pq.raycast(origin, dir, HITSCAN_MAX_RANGE) {
                if let Some(victim) = hit.entity {
                    crate::damage::apply_hit(world, bus, victim, Some(owner), damage, key);
                }
                // Impact FX at the strike point: blood on a person (`Human`-bearing), a bullet hole
                // on world geometry / non-human bodies. Emitted for world hits too (entity == None).
                let is_character = hit.entity.map(|v| world.get::<&Human>(v).is_ok()).unwrap_or(false);
                impacts.push(Impact::from_hit(hit.point, hit.normal, dir, is_character));
            }
        }
    }
    // Homing launches (spawns the guided missile via the homing module).
    for we in launches {
        crate::homing::launch_missile(world, bus, we);
    }

    shots_fired
}

/// Begin a reload: latch the state and seed the timer. The rounds move on [`finish_reload`].
pub fn begin_reload(w: &mut RuntimeWeapon) {
    if w.can_reload() {
        w.reloading = true;
        w.reload_timer = RELOAD_TIME;
    }
}

/// Complete a reload: refill the magazine from reserve. `iRoundsPerReload == -1` ⇒ refill the whole
/// clip; otherwise add up to that many rounds (per-round reloads, e.g. shotguns).
fn finish_reload(w: &mut RuntimeWeapon) {
    let need = if w.stats.rounds_per_reload < 0 {
        w.stats.clip_size - w.clip_ammo
    } else {
        w.stats.rounds_per_reload.min(w.stats.clip_size - w.clip_ammo)
    };
    let moved = need.clamp(0, w.reserve_ammo);
    w.clip_ammo += moved;
    w.reserve_ammo -= moved;
    w.reloading = false;
    w.reload_timer = 0.0;
    // If per-round and still not full with rounds left, another reload can be issued next release.
}

/// Deterministic pellet spread: a symmetric fan of half-angle `scatter_deg` across `count` pellets.
/// For `count == 1` this is the aim direction unchanged (no jitter — the skill-weighted RNG spread is a
/// refinement, `DEFERRED.md`).
fn spread_dir(aim: Vec3, scatter_deg: f32, index: i32, count: i32) -> Vec3 {
    if count <= 1 || scatter_deg <= 0.0 {
        return aim.normalize_or_zero();
    }
    // Fan the pellets in the plane spanned by aim × up.
    let up = if aim.normalize_or_zero().dot(Vec3::Y).abs() > 0.99 {
        Vec3::X
    } else {
        Vec3::Y
    };
    let side = aim.cross(up).normalize_or_zero();
    let frac = (index as f32) / ((count - 1) as f32) - 0.5; // -0.5..0.5
    let ang = frac * 2.0 * scatter_deg.to_radians();
    (aim.normalize_or_zero() + side * ang.tan()).normalize_or_zero()
}

fn emit_weapon_event(bus: &mut EventBus, owner: Entity) {
    let mut ev = Event::new(WEAPON_EVENT);
    let _ = ev.try_push(EventArg::Handle(owner.to_bits().get() as u32));
    bus.emit(ev);
}

/// Request that `weapon` (a `RuntimeWeapon` entity) begin reloading now (the engine-side of a Lua/AI
/// reload command). No-op if it can't reload.
pub fn request_reload(world: &mut World, weapon: Entity) {
    if let Ok(mut w) = world.get::<&mut RuntimeWeapon>(weapon) {
        begin_reload(&mut w);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_core::{Health, Human};
    use crate::stats::WeaponStats;
    use mercs2_core::physics_query::RayHit;

    fn hex(s: &str, line: &str) -> u32 {
        u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{line}: {s}: {e}"))
    }

    fn hexf(s: &str, line: &str) -> f32 {
        f32::from_bits(hex(s, line))
    }

    /// The weapons the gate tables were generated from: the `#` lines of `g1_scatter_decay.tsv` (name,
    /// interval, the WeaponScatter record in field order), read from the capture's
    /// RuntimeWeaponProjectile and its WeaponScatter record.
    fn gate_weapons() -> Vec<(String, RuntimeWeaponProjectile)> {
        let table = include_str!("../gate_data/weapons/g1_scatter_decay.tsv");
        let mut out = Vec::new();
        for line in table.lines().filter(|l| l.starts_with('#')) {
            let w: Vec<&str> = line.split_whitespace().collect();
            let field = |key: &str| {
                w.iter().find_map(|t| t.strip_prefix(key)).unwrap_or_else(|| panic!("{line}: no {key}"))
            };
            let s: Vec<f32> = field("scatter=").split(',').map(|v| hexf(v, line)).collect();
            assert_eq!(s.len(), 7, "{line}: WeaponScatter has 7 fields");
            let scatter = crate::stats::WeaponScatter {
                low_skill_scatter: s[0],
                center_bias: s[1],
                aim_mode_min: s[2],
                aim_mode_max: s[3],
                min: s[4],
                max: s[5],
                per_shot: s[6],
            };
            let rwp = RuntimeWeaponProjectile { scatter: Some(scatter), interval: hexf(field("interval="), line), ..Default::default() };
            out.push((w[1].to_string(), rwp));
        }
        assert_eq!(out.len(), 2, "two weapons (MM Assault Rifle, NG Carbine)");
        out
    }

    fn gate_weapon(weapons: &[(String, RuntimeWeaponProjectile)], name: &str, line: &str) -> RuntimeWeaponProjectile {
        weapons.iter().find(|(n, _)| n == name).map(|(_, r)| *r).unwrap_or_else(|| panic!("{line}: unknown weapon {name}"))
    }

    /// Gate G1: [`scatter_decay`] against `FUN_0051A5C0` executed from the exe's bytes on the two
    /// captures' RuntimeWeaponProjectile records (generator `weapons_damage/gates/gen_g1_scatter_decay.py`
    /// in the notes repo), over dt × trigger × aim mode × player × start scatter, bit for bit.
    #[test]
    fn scatter_decay_matches_fun_0051a5c0() {
        let weapons = gate_weapons();
        let table = include_str!("../gate_data/weapons/g1_scatter_decay.tsv");
        let mut rows = 0;
        for line in table.lines().skip(1).filter(|l| !l.starts_with('#')) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 7, "{line}");
            let mut rwp = gate_weapon(&weapons, c[0], line);
            rwp.scatter_cur = hexf(c[5], line);
            scatter_decay(&mut rwp, hexf(c[1], line), c[2] == "1", c[4] == "1", c[3] == "1");
            assert_eq!(rwp.scatter_cur.to_bits(), hex(c[6], line), "{line}");
            rows += 1;
        }
        assert_eq!(rows, 520, "G1 rows");
    }

    /// Gate G2: [`shot_cone`] against `FUN_0051E2B0` executed from the exe's bytes (generator
    /// `weapons_damage/gates/gen_g2_shot_cone.py`): 256 random states × 3 scatters × 3 muzzle quaternions
    /// per weapon; the out frame, the random state after and the scatter after, bit for bit. The muzzle
    /// position is the generator's `(12.5, -3.25, 2048)` and its counter 0; out starts zeroed. Both
    /// weapons author CenterBias 0, so the table covers `powf(u, 1)` only.
    #[test]
    fn shot_cone_matches_fun_0051e2b0() {
        let weapons = gate_weapons();
        let table = include_str!("../gate_data/weapons/g2_shot_cone.tsv");
        let mut rows = 0;
        for line in table.lines().skip(1) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 17, "{line}");
            let mut rwp = gate_weapon(&weapons, c[0], line);
            rwp.scatter_cur = hexf(c[2], line);
            let mut rng = Lcg::new(hex(c[1], line));
            let muzzle = WeaponFrame {
                pos: [12.5, -3.25, 2048.0],
                stamp: 0,
                quat: [hexf(c[3], line), hexf(c[4], line), hexf(c[5], line), hexf(c[6], line)],
            };
            let mut out = WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0; 4] };
            shot_cone(&mut rwp, &mut rng, &muzzle, &mut out);
            let got: Vec<u32> = out.pos.iter().map(|v| v.to_bits()).chain([out.stamp]).chain(out.quat.iter().map(|v| v.to_bits())).collect();
            let want: Vec<u32> = (7..15).map(|i| if i == 10 { c[i].parse().unwrap_or_else(|e| panic!("{line}: {e}")) } else { hex(c[i], line) }).collect();
            assert_eq!(got, want, "{line}");
            assert_eq!(rng.state, hex(c[15], line), "{line}: the random state after");
            assert_eq!(rwp.scatter_cur.to_bits(), hex(c[16], line), "{line}: the scatter after");
            rows += 1;
        }
        assert_eq!(rows, 4608, "G2 rows");
    }

    /// A physics stub that reports a single entity straight ahead at a fixed distance.
    struct HitStub {
        victim: Entity,
        dist: f32,
    }
    impl PhysicsQuery for HitStub {
        fn raycast(&self, origin: Vec3, dir: Vec3, max: f32) -> Option<RayHit> {
            if self.dist <= max {
                Some(RayHit {
                    point: origin + dir * self.dist,
                    normal: -dir,
                    distance: self.dist,
                    entity: Some(self.victim),
                })
            } else {
                None
            }
        }
        fn closest_point(&self, _p: Vec3, _m: f32) -> Option<mercs2_core::physics_query::ClosestPoint> {
            None
        }
        fn move_character(&self, pos: Vec3, delta: Vec3, _r: f32, _h: f32, _s: f32) -> Vec3 {
            pos + delta
        }
    }

    #[test]
    fn rate_of_fire_gates_shots() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let shooter = world.spawn(());
        let mut stats = WeaponStats::default(); // 120 rpm → 0.5s interval, hitscan
        stats.clip_size = 30;
        let mut w = RuntimeWeapon::new(shooter, stats);
        w.trigger_down = true;
        w.aim_dir = Vec3::Z;
        let we = world.spawn((w,));

        // First tick fires once (cooldown was 0); a small dt shouldn't allow a second within 0.5s.
        let n = weapon_firing_system(&mut world, 1.0 / 60.0, &mut bus, None);
        assert_eq!(n, 1);
        assert_eq!(world.get::<&RuntimeWeapon>(we).unwrap().clip_ammo, 29);
        // Immediately again: cooldown not elapsed → no shot.
        let n2 = weapon_firing_system(&mut world, 1.0 / 60.0, &mut bus, None);
        assert_eq!(n2, 0);
        // After 0.5s total the cooldown elapses → fires again.
        let n3 = weapon_firing_system(&mut world, 0.5, &mut bus, None);
        assert_eq!(n3, 1);
        assert_eq!(world.get::<&RuntimeWeapon>(we).unwrap().clip_ammo, 28);
    }

    #[test]
    fn clip_empties_then_auto_reloads() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let shooter = world.spawn(());
        let mut stats = WeaponStats::default();
        stats.clip_size = 2;
        stats.max_ammo_reserve = 10;
        stats.rate_of_fire = 6000.0; // tiny interval so each tick can fire
        let mut w = RuntimeWeapon::new(shooter, stats);
        w.trigger_down = true;
        let we = world.spawn((w,));

        // Fire until empty.
        weapon_firing_system(&mut world, 1.0, &mut bus, None);
        weapon_firing_system(&mut world, 1.0, &mut bus, None);
        assert_eq!(world.get::<&RuntimeWeapon>(we).unwrap().clip_ammo, 0);
        // Next tick with empty clip begins a reload.
        weapon_firing_system(&mut world, 1.0, &mut bus, None);
        assert!(world.get::<&RuntimeWeapon>(we).unwrap().reloading);
        // Advance past the reload; magazine refills from reserve.
        weapon_firing_system(&mut world, RELOAD_TIME + 0.01, &mut bus, None);
        let w2 = world.get::<&RuntimeWeapon>(we).unwrap();
        assert!(!w2.reloading);
        assert_eq!(w2.clip_ammo, 2);
        assert_eq!(w2.reserve_ammo, 8);
    }

    #[test]
    fn hitscan_damages_target_ahead() {
        let mut world = World::new();
        let mut bus = EventBus::new();
        let victim = world.spawn((Health::new(100.0),));
        let shooter = world.spawn(());
        let mut stats = WeaponStats::default();
        stats.damage = 25.0;
        let mut w = RuntimeWeapon::new(shooter, stats);
        w.trigger_down = true;
        w.muzzle = Vec3::ZERO;
        w.aim_dir = Vec3::Z;
        world.spawn((w,));

        let phys = HitStub { victim, dist: 10.0 };
        weapon_firing_system(&mut world, 1.0 / 60.0, &mut bus, Some(&phys));
        assert_eq!(world.get::<&Health>(victim).unwrap().cur, 75.0);
    }

    #[test]
    fn hitscan_emits_blood_impact_on_character() {
        use crate::impact::ImpactKind;
        let mut world = World::new();
        let mut bus = EventBus::new();
        let victim = world.spawn((Human, Health::new(100.0))); // `Human`-bearing ⇒ person ⇒ blood
        let shooter = world.spawn(());
        let mut w = RuntimeWeapon::new(shooter, WeaponStats::default());
        w.trigger_down = true;
        w.muzzle = Vec3::ZERO;
        w.aim_dir = Vec3::Z;
        world.spawn((w,));

        let phys = HitStub { victim, dist: 10.0 };
        let mut impacts = Vec::new();
        weapon_firing_system_impacts(&mut world, 1.0 / 60.0, &mut bus, Some(&phys), &mut impacts);
        assert_eq!(impacts.len(), 1);
        assert_eq!(impacts[0].kind, ImpactKind::Blood);
        // HitStub reports the strike at origin + dir*dist along +Z.
        assert!((impacts[0].position - Vec3::new(0.0, 0.0, 10.0)).length() < 1e-4);
        // Its normal is -dir (facing back at the shooter).
        assert!((impacts[0].normal - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-4);
    }

    /// A damageable **non-human** body (a vehicle: `Health` but no `Human`) sparks a bullet hole, not
    /// blood. The character predicate is `Human`, not "carries a `Health`" — vehicles are health-bearing
    /// since they take damage, and must not bleed.
    #[test]
    fn hitscan_on_a_health_bearing_non_human_is_bullet_not_blood() {
        use crate::impact::ImpactKind;
        let mut world = World::new();
        let mut bus = EventBus::new();
        let car = world.spawn((Health::new(600.0),)); // no `Human` ⇒ not a person
        let shooter = world.spawn(());
        let mut w = RuntimeWeapon::new(shooter, WeaponStats::default());
        w.trigger_down = true;
        w.muzzle = Vec3::ZERO;
        w.aim_dir = Vec3::Z;
        world.spawn((w,));

        let phys = HitStub { victim: car, dist: 10.0 };
        let mut impacts = Vec::new();
        weapon_firing_system_impacts(&mut world, 1.0 / 60.0, &mut bus, Some(&phys), &mut impacts);
        assert_eq!(impacts.len(), 1);
        assert_eq!(impacts[0].kind, ImpactKind::Bullet, "a vehicle does not bleed");
        // It still takes the damage — being a non-human changes the FX, not the damage path.
        assert!(world.get::<&Health>(car).unwrap().cur < 600.0);
    }

    #[test]
    fn hitscan_emits_bullet_impact_on_world() {
        use crate::impact::ImpactKind;
        use mercs2_core::physics_query::ClosestPoint;
        // A physics stub that reports a world hit (entity == None).
        struct WorldWall;
        impl PhysicsQuery for WorldWall {
            fn raycast(&self, origin: Vec3, dir: Vec3, _max: f32) -> Option<RayHit> {
                Some(RayHit { point: origin + dir * 5.0, normal: -dir, distance: 5.0, entity: None })
            }
            fn closest_point(&self, _p: Vec3, _m: f32) -> Option<ClosestPoint> {
                None
            }
            fn move_character(&self, pos: Vec3, delta: Vec3, _r: f32, _h: f32, _s: f32) -> Vec3 {
                pos + delta
            }
        }
        let mut world = World::new();
        let mut bus = EventBus::new();
        let shooter = world.spawn(());
        let mut w = RuntimeWeapon::new(shooter, WeaponStats::default());
        w.trigger_down = true;
        w.aim_dir = Vec3::Z;
        world.spawn((w,));

        let mut impacts = Vec::new();
        weapon_firing_system_impacts(&mut world, 1.0 / 60.0, &mut bus, Some(&WorldWall), &mut impacts);
        assert_eq!(impacts.len(), 1);
        assert_eq!(impacts[0].kind, ImpactKind::Bullet);
    }
}
