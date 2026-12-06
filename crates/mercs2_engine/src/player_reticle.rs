//! PlayerReticleUpdate `FUN_006A2620(player, &player+0x124, dt)`, which roster tick A `FUN_006A0770` calls for each
//! player with a character (`0x006A0A56`): the aim point `player+0x124` from the camera's reticle ray, a frame late.
//!
//! 1. The last ray (`player+0x174`, `0x006A2630`..`0x006A27C9`): when its generation is the last flushed one
//!    (`0x006A265C`; the slot read `0x00409760` = `[0x024597F0]` = `0x005F7980` in both captures, the same check, then
//!    the slot copy `0x004097B0`), the aim point is the hit point (`+0x54`) when the result names an object (`+0x6C`
//!    not 0), else the request's end point (`+0x0C`). The handle is cleared either way.
//! 2. A local player whose viewport `+0x30` is negative stops there with `+0x11C` = 0 (`0x006A27DD`..`0x006A27EB`,
//!    `0x006A2C1F` storing the `ecx` cleared at `0x006A27BF`). A remote player (`+0x58`) reads camera owner
//!    `+0x2C + 3`: not ported, an error by name (single play has none).
//! 3. The ray (`0x006A27FC`..`0x006A2AD2`) from camera owner 0's record (`[0x011761B0] + 0x20`, the entry at its
//!    index, [`ReticleCamera`]): the tilt `t = (1 / s) / cos θ · sin θ` with θ from the sine table at index
//!    `trunc((8192 / 2π) · (fov · 0.375) · s + 0.5)` and `s` = `player+0x4F0`; `a = (player+0x118 · near) · t`; the
//!    point `(pos + forward · near) + up · a`; origin `+0x130` = pos, direction `+0x13C` = the point − pos normalised
//!    (`0x00401630`); end = pos + direction · 200 (`[0x00B984A8]`). The start is pos + direction · d with d from
//!    `FUN_006A35A0` ([`start_distance`]). The ray is submitted with mask `0x223F6FDA`, the ignore key expanded
//!    (flag 1), and its handle kept at `+0x174`.
//!
//! 4. The target under the reticle (`[esp+0x18]`, stored at `+0x11C` by both returns `0x006A2BEF` / `0x006A2C21`): the
//!    last ray's hit object, with `+0x120` = 0 (`0x006A2703`); then the screen-space acquisition `FUN_006A2C30`'s
//!    answer, when not 0, replaces it, `+0x120` = 0 when it is another object (`0x006A2ADD`..`0x006A2AEF`).
//! 5. The grapple countdown (`0x006A2AF3`..`0x006A2C1B`): `+0x160 -= dt`; not above 0 (`comiss 0, t; jb`: a NaN
//!    stays) clears `+0x15C` and `+0x160`. No target and no `+0x15C`: done. A seated player (`+0x24`) clears both
//!    (`0x006A2C0D`). Else the character's GrappleParameters row (`0x017BE848`) is read, then its PhysicsActor
//!    (`+0x2F4`, `+0x224`) and the grapple test `FUN_006A2420`: the grapple system, which no stream has ported and the
//!    engine does not hold; reported ([`ReticleTick::grapple`]) and taken as no row (`0x006A2B4A`): both cleared.
//!
//! Hand-offs the caller reports: the hit object's part (`0x00638740`, `0x00649F00`, the PhysicsActor answering 6,
//! `0x00433690`, `0x0041D3C0`, `0x00690D10`; `+0x120` stays the 0 written before it, as that chain answering nothing
//! leaves it), the acquisition (the caller passes its answer, [`ReticleReads::acquired`]) and the grapple target. Not
//! held: `+0x154` (the tilt angle,
//! `atan2(a, near)` through `0x00A74B6C`, MSVCR80's atan2, which the port has not ported; read by unported code
//! only), and the aim-assist sub-object `+0x1B0` (`0x006A2904`, 0 from the constructor and in both captures; its
//! writer is a SecuROM VM thunk), whose path `FUN_006AA500` is not taken.
//!
//! Gate G33 (`docs/reverse_engineer/weapons_damage/gates/gen_g33_reticle.py` in the notes): `FUN_006A2620` and
//! `FUN_006A35A0` run from the exe's bytes on both captures' players, replayed bit for bit by the tests below.

use crate::combat::projectile::{RayJobs, RayRequest};
use mercs2_physics::hkp::x87;

/// `[0x00B984A8]` = 200.0: the ray's length.
const RANGE: f32 = f32::from_bits(0x4348_0000);
/// `[0x00BEAE48]` = 0.375: the fov's share in θ.
const FOV_SHARE: f32 = f32::from_bits(0x3EC0_0000);
/// `[0x00BEA9A8]` = 8192.0 and `[0x00D2FA5C]` = `[0x00D69AC0]` = 2π (`0x40C90FDB`): the sine table's index scale.
const TABLE: f32 = f32::from_bits(0x4600_0000);
const TWO_PI: f32 = f32::from_bits(0x40C9_0FDB);
/// `[0x00BBB99C]` = 0.5: the index rounding.
const HALF: f32 = f32::from_bits(0x3F00_0000);
/// `[0x00B9B664]` = 1.0.
const ONE: f32 = f32::from_bits(0x3F80_0000);
/// `[0x00BEAA2C]` = −0.0: the cosine is `−0 − sine(i − 0x800)`.
const NEG_ZERO: f32 = f32::from_bits(0x8000_0000);
/// `[0x00B92874]` = 2.0: the start distance's default and its answer out of range.
const START_DEFAULT: f32 = f32::from_bits(0x4000_0000);
/// `[0x00B9B724]` = 40.0: the largest start distance kept.
const START_MAX: f32 = f32::from_bits(0x4220_0000);
/// `[0x00B977F8]`: the least cosine the start distance divides by.
const COS_MIN: f32 = f32::from_bits(0x38D1_B717);
/// The reticle ray's layer mask (`0x006A2ABE`).
pub const RETICLE_MASK: u32 = 0x223F_6FDA;

/// Camera owner 0's record at its current index (`[0x011761B0] + 0x20`, entry `+0x70·k`): its world matrix's rows 1, 2
/// and 3 (`+0x20` up, `+0x30` forward, `+0x40` position), `+0x50` near and `+0x58` fov.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReticleCamera {
    pub up: [f32; 3],
    pub forward: [f32; 3],
    pub position: [f32; 3],
    pub near: f32,
    pub fov: f32,
}

/// What the update reads outside the player's reticle block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReticleReads {
    /// `player+0x30`: the viewport, negative for none.
    pub viewport: i32,
    /// `player+0x58`: a remote player.
    pub remote: bool,
    /// `None` while the view is one of the port's tool cameras, which have no record: the ray is not cast
    /// ([`ReticleTick::no_camera`]).
    pub camera: Option<ReticleCamera>,
    /// The character's RuntimePhysicalLink owner, else the character (`0x00648D80` on `0x00DF9160`,
    /// `0x006A2A67`..`0x006A2A98`): the ray's ignore key and the object the start is measured to.
    pub ignore: u32,
    /// GetTransform `0x00665AF0` of `ignore`: its position, `None` when it answers no transform.
    pub position: Option<[f32; 3]>,
    /// The character's RuntimeInventory `+0x08` (0 without a row).
    pub vehicle_weapon: u32,
    /// `player+0x24`, the control source, not 0 (`0x006A2B30`).
    pub seated: bool,
    /// What the acquisition `FUN_006A2C30(player, d)` answers when the ray is submitted (`0x006A2AD8`).
    pub acquired: u32,
    /// The update's `dt` (`[ebp+0x10]`).
    pub dt: f32,
}

/// What a tick reached that the port does not port, for the caller to report.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReticleTick {
    /// The last ray's hit object (`[esp+0x18]` from result `+0x6C`, `0x006A26D4`), 0 for none: retail looks its part
    /// up and makes it the target under the reticle.
    pub hit_object: u32,
    /// The start distance handed to the acquisition `FUN_006A2C30(player, d)` (`0x006A2AD8`), when the ray was submitted.
    pub acquisition: Option<f32>,
    /// The last ray was read but no ray was cast: the view is a port tool camera with no camera owner record.
    pub no_camera: bool,
    /// The grapple target's reads were reached (`0x006A2B39`): the character's GrappleParameters row, its PhysicsActor and
    /// `FUN_006A2420`, taken as no row.
    pub grapple: bool,
}

/// `cvttss2si`.
fn cvtt(x: f32) -> i32 {
    mercs2_core::x86::cvttss2si(x)
}

/// The cosine the table gives at index `i`: `−0 − sine(i − 0x800)`.
fn cosine(i: i32) -> f32 {
    NEG_ZERO - mercs2_core::sine::sine(i.wrapping_sub(0x800) as u32)
}

/// `FUN_006A35A0(eax = object, player, &start, &d)`: the distance along the reticle ray its cast starts at, from the
/// camera `origin` and the ray's `direction` (`player+0x130`, `+0x13C`). `object` 0, or one GetTransform `0x00665AF0`
/// gives no transform (`position` `None`), keeps the default 2.0. Without a vehicle weapon (`vehicle_weapon` 0, the
/// character's RuntimeInventory `+0x08`) the object's position is used (`0x006A373F`); with one, the weapon's muzzle
/// (`0x006A3605`..`0x006A373D`): not ported, an error by name (the port never sets `+0x08`). Then `n` =
/// `0x00401630(direction)`, `c` = the table cosine of `asin(n.y)` (`0x00A74BA6`, MSVCR80's `__libm_sse2_asin`), and
/// above `[0x00B977F8]` d = `fsqrt(dz² + dx²) / c` on the x87 stack, stored as a float. A d below 2.0 or above 40.0
/// becomes 2.0 (`0x006A3817`, `0x006A381C`); a NaN passes both tests and is kept.
pub fn start_distance(origin: [f32; 3], direction: [f32; 3], object: u32, position: Option<[f32; 3]>, vehicle_weapon: u32) -> Result<f32, String> {
    let mut d = START_DEFAULT;
    if object == 0 {
        return Ok(d);
    }
    let Some(p) = position else { return Ok(d) };
    if vehicle_weapon != 0 {
        return Err(format!(
            "FUN_006A35A0 0x006A3605: the reticle ray's start from the vehicle weapon 0x{vehicle_weapon:08X}'s muzzle (0x0051E140, 0x004350E0, 0x00688770) is not ported"
        ));
    }
    let dx = p[0] - origin[0];
    let dz = p[2] - origin[2];
    let n = mercs2_core::d3dx::normalize(direction);
    let angle = mercs2_core::math::libm_sse2_asin(f64::from(n[1])) as f32;
    let c = cosine(cvtt(angle * (TABLE / TWO_PI) + HALF));
    if c > COS_MIN {
        d = x87::st(x87::fdiv(x87::fsqrt(dz * dz + dx * dx), x87::ld(c)));
    }
    if START_DEFAULT > d || d > START_MAX {
        d = START_DEFAULT;
    }
    Ok(d)
}

/// One `FUN_006A2620` on the player's reticle block `r`: the last ray's answer from `jobs`, then this frame's ray
/// submitted to it.
pub fn update(r: &mut mercs2_player::ReticleState, jobs: &mut RayJobs, reads: &ReticleReads) -> Result<ReticleTick, String> {
    let mut tick = ReticleTick::default();
    // `[esp+0x18]`, 0 at `0x006A263A`.
    let mut target = 0u32;
    if r.ray != 0 {
        if let Some((request, hit)) = jobs.slot(r.ray)? {
            match hit.filter(|h| h.owner_guid != 0) {
                Some(h) => {
                    r.aim = h.point.to_array();
                    target = h.owner_guid;
                    r.part = 0;
                    tick.hit_object = h.owner_guid;
                }
                None => r.aim = request.to,
            }
        }
        r.ray = 0;
    }
    if reads.remote {
        return Err("FUN_006A2620 0x006A27D5: a remote player's reticle reads camera owner +0x2C + 3, which the port does not hold".to_string());
    }
    if reads.viewport < 0 {
        r.target = 0;
        return Ok(tick);
    }
    match &reads.camera {
        Some(camera) => {
            let d = cast(r, jobs, reads, camera)?;
            tick.acquisition = Some(d);
            if reads.acquired != 0 {
                if reads.acquired != target {
                    r.part = 0;
                }
                target = reads.acquired;
            }
        }
        None => tick.no_camera = true,
    }
    // The grapple countdown `0x006A2AF3`..`0x006A2B16`.
    let t = r.grapple_time - reads.dt;
    r.grapple_time = t;
    if !(0.0 < t || t.is_nan()) {
        r.grapple = 0;
        r.grapple_time = 0.0;
    }
    if target != 0 || r.grapple != 0 {
        if !reads.seated {
            tick.grapple = true;
        }
        r.grapple_time = 0.0;
        r.grapple = 0;
    }
    r.target = u64::from(target);
    Ok(tick)
}

/// The ray of one update (`0x006A27FC`..`0x006A2AD2`): submitted to `jobs`, its handle at `+0x174`; the start distance
/// handed to the acquisition is answered.
fn cast(r: &mut mercs2_player::ReticleState, jobs: &mut RayJobs, reads: &ReticleReads, camera: &ReticleCamera) -> Result<f32, String> {
    let s = r.scale;
    let i = cvtt(TABLE / TWO_PI * (camera.fov * FOV_SHARE) * s + HALF);
    let t = ONE / s / cosine(i) * mercs2_core::sine::sine(i as u32);
    let near = camera.near;
    let a = r.offset_y * near * t;
    let (p, f, u) = (camera.position, camera.forward, camera.up);
    let point: [f32; 3] = std::array::from_fn(|k| (p[k] + f[k] * near) + u[k] * a);
    r.origin = p;
    r.direction = mercs2_core::d3dx::normalize(std::array::from_fn(|k| point[k] - p[k]));
    let end: [f32; 3] = std::array::from_fn(|k| r.direction[k] * RANGE + p[k]);
    let d = start_distance(r.origin, r.direction, reads.ignore, reads.position, reads.vehicle_weapon)?;
    let from: [f32; 3] = std::array::from_fn(|k| r.origin[k] + r.direction[k] * d);
    r.ray = jobs.submit(RayRequest { from, to: end, mask: RETICLE_MASK, ignore: reads.ignore, ignore_flag: 1, tag: 0 });
    Ok(d)
}

#[cfg(test)]
mod gate {
    //! G33: the exe's `FUN_006A2620` and `FUN_006A35A0` executed in the notes emulator on both captures' players
    //! (`docs/reverse_engineer/weapons_damage/gates/gen_g33_reticle.py`, table sha256 `bd80fa67…`, run to the function's
    //! ret), replayed bit for bit: the aim point, origin, direction, the submitted ray (from, to, its five stack words),
    //! the start distance handed to the acquisition, `+0x11C`, and the target part's `+0x120`, `+0x15C` and `+0x160`.
    use super::*;
    use mercs2_core::glam::Vec3;
    use mercs2_core::{WorldRay, WorldRayHit, WorldRayQuery};

    const TABLE_TSV: &str = include_str!("../gate_data/weapons/g33_reticle.tsv");
    /// The generator's last-ray slot (handle low word 6), and the aim point, origin and direction before every row.
    const SLOT: usize = 5;
    const AIM0: [u32; 3] = [0x4128_0000, 0xC010_0000, 0x4396_0000];
    const ORIGIN0: [u32; 3] = [0x3F80_0000, 0x4000_0000, 0x4040_0000];
    const DIR0: [u32; 3] = [0, 0x3F80_0000, 0];

    fn hex(s: &str) -> u32 {
        u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("hex {s:?}: {e}"))
    }

    fn f(s: &str) -> f32 {
        f32::from_bits(hex(s))
    }

    fn v3(s: &str) -> [f32; 3] {
        let w: Vec<f32> = s.split(',').map(f).collect();
        [w[0], w[1], w[2]]
    }

    fn bits(v: [f32; 3]) -> [u32; 3] {
        v.map(f32::to_bits)
    }

    /// The flushed slot the generator wrote: `to` at `+0x0C`, the point at `+0x54` and the object at `+0x6C`.
    struct Slot(Option<WorldRayHit>);

    impl WorldRayQuery for Slot {
        fn cast_ray(&self, _ray: &WorldRay) -> Result<Option<WorldRayHit>, String> {
            Ok(self.0)
        }
    }

    struct Row<'a> {
        c: Vec<&'a str>,
    }

    impl Row<'_> {
        fn kind(&self) -> &str {
            self.c[1]
        }
        /// The last ray's kind: a target row's (`t…`) without its prefix.
        fn last_kind(&self) -> &str {
            self.c[1].strip_prefix('t').unwrap_or(self.c[1])
        }
    }

    /// The port's answer to a row: aim, origin, direction, the submitted request, the acquisition distance, `+0x11C`, and
    /// `+0x120`, `+0x15C`, `+0x160`'s bits.
    type Answer = ([u32; 3], [u32; 3], [u32; 3], Option<RayRequest>, Option<u32>, u64, [u32; 3]);
    /// A row's camera as a control mutates it.
    type CameraOf<'a> = &'a dyn Fn(&ReticleCamera) -> ReticleCamera;
    /// A control's start distance from the reads, the origin and the direction (`None`: the port's).
    type StartOf<'a> = &'a dyn Fn(&ReticleReads, [f32; 3], [f32; 3]) -> Option<f32>;

    fn port(row: &Row, camera_of: CameraOf, start: StartOf, countdown: Countdown) -> Answer {
        let c = &row.c;
        let mut jobs = RayJobs::default();
        let mut r = mercs2_player::ReticleState {
            offset_y: f(c[4]),
            scale: f(c[5]),
            target: 0xABCD,
            part: hex(c[28]),
            grapple: hex(c[29]),
            grapple_time: f(c[30]),
            aim: AIM0.map(f32::from_bits),
            origin: ORIGIN0.map(f32::from_bits),
            direction: DIR0.map(f32::from_bits),
            ray: 0,
        };
        if row.last_kind() != "none" {
            for k in 0..=SLOT {
                let to = if k == SLOT { v3(c[13]) } else { [0.0; 3] };
                jobs.submit(RayRequest { from: [0.0; 3], to, mask: 0, ignore: 0, ignore_flag: 0, tag: 0 });
            }
            let hit = WorldRayHit {
                point: Vec3::from(v3(c[14])),
                normal: Vec3::Y,
                fraction: 0.5,
                owner_guid: hex(c[15]),
                owner_kind: 0,
                owner_flag_15: false,
                link_index: 0,
                surface: [0, 0],
                surface_flag: 0,
                shape_keys: [0; 8],
            };
            // every slot of the generation answers the same; only slot SLOT is read
            jobs.flush(&Slot(Some(hit)), &mercs2_core::RuntimePhysicalLinks::new(), &crate::combat::NoPhysicsActorRows).unwrap();
            let generation = u32::from(jobs.generation());
            let g = if row.last_kind() == "stale" { generation } else { generation - 1 };
            r.ray = (g << 16) | (SLOT as u32 + 1);
        }
        let camera = camera_of(&ReticleCamera { up: v3(c[6]), forward: v3(c[7]), position: v3(c[8]), near: f(c[9]), fov: f(c[10]) });
        let args: Vec<u32> = if c[22] == "-" { Vec::new() } else { c[22].split(',').map(hex).collect() };
        let ignore = args.get(2).copied().unwrap_or(hex(c[2]));
        let position = (c[12] != "-").then(|| v3(c[12]));
        let reads = ReticleReads {
            viewport: c[3].parse().unwrap(),
            remote: false,
            camera: Some(camera),
            ignore,
            position,
            vehicle_weapon: 0,
            seated: c[26] != "0",
            acquired: hex(c[27]),
            dt: f(c[25]),
        };
        let before = jobs.requests().len();
        let tick = update(&mut r, &mut jobs, &reads).unwrap_or_else(|e| panic!("{e}"));
        countdown(&mut r, &reads);
        // The port takes the grapple reads as no GrappleParameters row (0x006A2C00): every row whose port run reaches them
        // is one whose exe run reached no grapple test 0x006A2420 (the hero's row, if any, ended the walk before it), so
        // the two clear +0x15C / +0x160 alike, which the answer comparison checks.
        assert!(!tick.grapple || c[34] == "-", "row {:?}: the port reached the grapple reads where the exe called 0x006A2420", &c[..3]);
        let mut request = (jobs.requests().len() > before).then(|| *jobs.requests().last().unwrap());
        if let (Some(q), Some(d)) = (request.as_mut(), start(&reads, r.origin, r.direction)) {
            q.from = std::array::from_fn(|k| r.origin[k] + r.direction[k] * d);
        }
        let dist = start(&reads, r.origin, r.direction).or(tick.acquisition).filter(|_| request.is_some());
        assert_eq!(request.is_some(), r.ray != 0, "+0x174 holds the submitted ray's handle");
        (bits(r.aim), bits(r.origin), bits(r.direction), request, dist.map(f32::to_bits), r.target, [r.part, r.grapple, r.grapple_time.to_bits()])
    }

    /// The exe's answer to a row in the port's terms.
    fn exe(row: &Row) -> Answer {
        let c = &row.c;
        let request = (c[19] == "1").then(|| {
            let args: Vec<u32> = c[22].split(',').map(hex).collect();
            assert_eq!((args[0], args[4]), (0, 0), "the submit's first and last words");
            RayRequest { from: v3(c[20]), to: v3(c[21]), mask: args[1], ignore: args[2], ignore_flag: args[3] as u8, tag: 0 }
        });
        let dist = (c[23] != "-").then(|| hex(c[23]));
        let words = |s: &str| v3(s).map(f32::to_bits);
        assert_eq!(c[34], "-", "no row reaches the grapple test 0x006A2420");
        (words(c[16]), words(c[17]), words(c[18]), request, dist, u64::from(hex(c[24])), [hex(c[31]), hex(c[32]), hex(c[33])])
    }

    fn rows() -> Vec<Row<'static>> {
        TABLE_TSV.lines().skip(1).filter(|l| !l.starts_with('#')).map(|l| Row { c: l.split('\t').collect() }).collect()
    }

    fn same(a: &Answer, b: &Answer) -> bool {
        let req = |r: &Option<RayRequest>| r.map(|q| (bits(q.from), bits(q.to), q.mask, q.ignore, q.ignore_flag, q.tag));
        (a.0, a.1, a.2, req(&a.3), a.4, a.5, a.6) == (b.0, b.1, b.2, req(&b.3), b.4, b.5, b.6)
    }

    /// A control's change to the record after the port's update (`None`: the port's).
    type Countdown<'a> = &'a dyn Fn(&mut mercs2_player::ReticleState, &ReticleReads);

    fn as_ported(_: &mut mercs2_player::ReticleState, _: &ReticleReads) {}

    /// Replay every row; returns (rows, rows that differ).
    fn replay(camera_of: CameraOf, start: StartOf) -> (usize, Vec<String>) {
        replay_with(camera_of, start, &as_ported)
    }

    fn replay_with(camera_of: CameraOf, start: StartOf, countdown: Countdown) -> (usize, Vec<String>) {
        let mut bad = Vec::new();
        let rows = rows();
        for (i, row) in rows.iter().enumerate() {
            let (p, x) = (port(row, camera_of, start, countdown), exe(row));
            if !same(&p, &x) {
                bad.push(format!("row {} ({} {} {}): port {p:08X?}, exe {x:08X?}", i + 1, row.c[0], row.kind(), row.c[11]));
            }
        }
        (rows.len(), bad)
    }

    fn as_is(c: &ReticleCamera) -> ReticleCamera {
        *c
    }

    fn ported(_: &ReticleReads, _: [f32; 3], _: [f32; 3]) -> Option<f32> {
        None
    }

    #[test]
    fn the_reticle_update_equals_the_exes_bytes_executed() {
        let (n, bad) = replay(&as_is, &ported);
        assert!(n > 1500, "{n} rows");
        assert!(bad.is_empty(), "{} of {n} rows differ, first: {:#?}", bad.len(), &bad[..bad.len().min(4)]);
        let rows = rows();
        for kind in ["none", "miss", "hit", "stale", "tnone", "tmiss", "thit"] {
            assert!(rows.iter().any(|r| r.kind() == kind), "no {kind} row");
        }
        assert!(rows.iter().any(|r| r.c[23] == "0x40000000" && r.c[11] == "far"), "no row whose start is past 40 m");
        // the target part's cases: a kept NaN countdown, a kept positive one, a part cleared by another acquisition
        assert!(rows.iter().any(|r| r.c[30] == "0x7FC00000" && r.c[33] == "0x7FC00000"), "no row keeping a NaN +0x160");
        assert!(rows.iter().any(|r| r.c[30] == "0x3F000000" && f(r.c[33]) > 0.0), "no row keeping a positive +0x160");
        assert!(rows.iter().any(|r| r.c[28] == "0x00000055" && r.c[31] == "0x00000000" && r.c[1] == "tnone"), "no row clearing +0x120 by the acquisition");
        assert!(rows.iter().any(|r| r.c[28] == "0x00000055" && r.c[31] == "0x00000055"), "no row keeping +0x120");
        println!("[G33] {n} rows of FUN_006A2620 / FUN_006A35A0 replayed bit for bit");
    }

    /// A countdown that clears on a NaN (`+0x160` not above 0 by an ordered compare) disagrees: `comiss 0, t; jb`
    /// keeps a NaN.
    #[test]
    fn a_countdown_clearing_a_nan_disagrees() {
        let clears = |r: &mut mercs2_player::ReticleState, _: &ReticleReads| {
            if r.grapple_time.is_nan() {
                r.grapple_time = 0.0;
                r.grapple = 0;
            }
        };
        let (n, bad) = replay_with(&as_is, &ported, &clears);
        assert!(!bad.is_empty(), "the gate matched a countdown clearing a NaN");
        println!("[G33] negative control (a NaN countdown cleared): {} of {n} rows differ", bad.len());
    }

    /// The acquisition's answer taken without clearing `+0x120` for another object disagrees (`0x006A2AE9`).
    #[test]
    fn an_acquisition_keeping_the_part_disagrees() {
        let keeps = |r: &mut mercs2_player::ReticleState, reads: &ReticleReads| {
            if reads.acquired != 0 && r.part == 0 {
                r.part = 0x55;
            }
        };
        let (n, bad) = replay_with(&as_is, &ported, &keeps);
        assert!(!bad.is_empty(), "the gate matched an acquisition keeping +0x120");
        println!("[G33] negative control (+0x120 kept for another object): {} of {n} rows differ", bad.len());
    }

    /// A start clamped to [2, 40] (what the notes said) disagrees: past 40 m the exe takes 2.0.
    #[test]
    fn a_start_clamped_to_40_disagrees() {
        let clamped = |reads: &ReticleReads, origin: [f32; 3], direction: [f32; 3]| -> Option<f32> {
            let d = start_distance(origin, direction, reads.ignore, reads.position, reads.vehicle_weapon).ok()?;
            let p = reads.position?;
            let n = mercs2_core::d3dx::normalize(direction);
            let angle = mercs2_core::math::libm_sse2_asin(f64::from(n[1])) as f32;
            let c = cosine(cvtt(angle * (TABLE / TWO_PI) + HALF));
            let (dx, dz) = (p[0] - origin[0], p[2] - origin[2]);
            let raw = if c > COS_MIN { x87::st(x87::fdiv(x87::fsqrt(dz * dz + dx * dx), x87::ld(c))) } else { d };
            Some(if raw > START_MAX { START_MAX } else { d })
        };
        let (n, bad) = replay(&as_is, &clamped);
        assert!(!bad.is_empty(), "the gate matched a start clamped to 40 m");
        println!("[G33] negative control (clamp to 40 m): {} of {n} rows differ", bad.len());
    }

    /// The camera's up and forward rows swapped disagree.
    #[test]
    fn swapped_camera_rows_disagree() {
        let swapped = |c: &ReticleCamera| ReticleCamera { up: c.forward, forward: c.up, ..*c };
        let (n, bad) = replay(&swapped, &ported);
        assert!(!bad.is_empty(), "the gate matched swapped camera rows");
        println!("[G33] negative control (up / forward swapped): {} of {n} rows differ", bad.len());
    }

    /// The ray's tilt taken the other way (`− up · a`) disagrees.
    #[test]
    fn a_tilt_the_other_way_disagrees() {
        let flipped = |c: &ReticleCamera| ReticleCamera { up: c.up.map(|v| -v), ..*c };
        let (n, bad) = replay(&flipped, &ported);
        assert!(!bad.is_empty(), "the gate matched the tilt the other way");
        println!("[G33] negative control (tilt reversed): {} of {n} rows differ", bad.len());
    }

    /// A vehicle weapon in the character's RuntimeInventory takes the unported muzzle branch: an error by name.
    #[test]
    fn a_vehicle_weapon_start_is_an_error_by_name() {
        let e = start_distance([0.0; 3], [0.0, 0.0, 1.0], 0x4000_0001, Some([1.0, 0.0, 5.0]), 0x4000_0002).unwrap_err();
        assert!(e.contains("0x006A3605"), "{e}");
        assert_eq!(start_distance([0.0; 3], [0.0, 0.0, 1.0], 0, None, 0x4000_0002), Ok(START_DEFAULT));
    }
}
