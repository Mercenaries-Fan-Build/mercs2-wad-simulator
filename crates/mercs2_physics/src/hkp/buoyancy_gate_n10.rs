//! Table gates of the buoyancy action ([`super::buoyancy`], pc-v10 vtable `0xBAA4EC`) against the
//! executable's own bytes and the two captures.
//!
//! **Construction** (`gate_data/n10_buoyancy/construct_{WI,NG}.txt`, generator
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/gate/buoyancy_construct.py>):
//! one row per action object of the captures `20261021_chris-jacobs-flying-winch` (WI, 129) and
//! `20261103_new-game-first-mission-start` (NG, 19). A row's inputs are the captured body's motion
//! type and inertiaAndMassInv, its shape's box (the shape's getAabb executed from the exe's bytes),
//! the `Buoyancy` row the exe's lookup `FUN_005857E0` returns (executed), the owner's type (executed)
//! and the guid; its expected bytes are the captured object's constructed fields, and beside them
//! those of an object the exe's constructor and init build on the same inputs. The port's
//! [`Motion::get_inertia_local`] and [`Motion::mass`] stand where the exe calls the motion's.
//!
//! **applyAction** (`gate_data/n10_buoyancy/apply_*.bin`, generator
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/gate/buoyancy_apply.py>):
//! the exe's `0x458AC0` and every native function it calls, executed step by step on six captured
//! bodies whose pose and velocities are rewritten each step, with the motion's applyForce (vtable
//! `+0x54`) and applyLinearImpulse (`+0x48`) executed too. After each step a hash of the action's
//! fields, `link + 0x50`, the ordered side effects with their argument bits, and the body's two
//! velocities. Stand-ins on both sides: the two water queries (a synthetic surface, [`Surface`]; the
//! queries have their own gate in `mercs2_water`), the wake `FUN_008DDA50` (recorded) and the two event
//! queues (their records recorded). The two D3DX imports are the generator's transcription of the
//! capture's module on the exe's side and [`super::body`]'s port here, for both values of `rcpps(1.0)`
//! (one table each). The emulator the generators import is the notes repo's
//! [`havok_contact/n10/gates/emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/gates/emu.py);
//! the spec is
//! [`havok_contact/n10/buoyancy_action_spec.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/buoyancy_action_spec.md).

use std::cell::Cell;
use std::collections::BTreeMap;

use super::body::RCPPS_ONE_CAPTURE_CPU;
use super::buoyancy::{BuoyancyAction, BuoyancyLink, LinkOwner, ActionBody, BuoyancyWater, RECORDS};
use super::motion::Motion;
use super::shape::Aabb;
use super::world::StepInfo;

const CONSTRUCT_WI: &str = include_str!("gate_data/n10_buoyancy/construct_WI.txt");
const CONSTRUCT_NG: &str = include_str!("gate_data/n10_buoyancy/construct_NG.txt");
const APPLY_SEED7: &[u8] = include_bytes!("gate_data/n10_buoyancy/apply_WI_seed7_rcp3F800000.bin");
const APPLY_SEED21: &[u8] = include_bytes!("gate_data/n10_buoyancy/apply_WI_seed21_rcp3F7FF000.bin");

/// The three cars of the flying-winch capture: their captured records are init results for the box
/// the body had before the car code rewrote its mass and inertia (spec §3.4; `car_box_check.py`), so
/// the captured bytes are not what init gives from the body's present values. The port is held to
/// the exe's init on those present values instead.
const CARS_INITIALISED_BEFORE_TUNING: [u32; 3] = [0x1D74_1800, 0x1E3C_F400, 0x1ED2_E400];

fn f(bits: u32) -> f32 {
    f32::from_bits(bits)
}

/// A motion of `motion_type` with the inverse inertia and mass `inv`.
fn motion(motion_type: u8, inv: [u32; 4]) -> Motion {
    let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
    m.motion_type = motion_type;
    m.inertia_and_mass_inv = inv.map(f);
    m
}

/// The constructed fields of `a` as the generator concatenates them: per record `+0x00`..`+0x0F`,
/// `+0x14`..`+0x1B`, `+0x2C`..`+0x43`; then `+0x2A8`, `+0x2AC`, `+0x2B4`, `+0x2BC`, `+0x2C0` and the
/// byte `+0x2C8`.
fn constructed(a: &BuoyancyAction) -> Vec<u8> {
    let mut out = Vec::new();
    let mut put = |v: f32| out.extend(v.to_bits().to_le_bytes());
    for r in &a.records {
        r.local.into_iter().chain([r.max_quarter, r.buoyancy, r.drag]).chain(r.quarter).chain(r.area).for_each(&mut put);
    }
    out.extend(a.n.to_le_bytes());
    for v in [a.drag_scale, a.sink_time, a.flood_rate, a.flood_falloff] {
        out.extend(v.to_bits().to_le_bytes());
    }
    out.push(u8::from(a.alternate));
    out
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).expect("a hex byte")).collect()
}

/// One row of a construction table.
struct Row {
    action: u32,
    guid: u32,
    motion: Motion,
    aabb: Option<Aabb>,
    component: Option<[f32; 5]>,
    owner_type: Option<i32>,
    counter: u32,
    radius: u32,
    cache: u32,
    dirty: bool,
    fraction_average: u32,
    timer: u32,
    sunk: bool,
    link_fraction: u32,
    com: [f32; 3],
    captured: Vec<u8>,
    executable: Vec<u8>,
}

fn rows(table: &str) -> Vec<Row> {
    table
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| {
            let t: Vec<&str> = l.split(' ').collect();
            assert_eq!(t.len(), 37, "a construction row has 35 words and two byte strings");
            let w: Vec<u32> = t[..35].iter().map(|x| u32::from_str_radix(x, 16).expect("a hex word")).collect();
            let v3 = |i: usize| [f(w[i]), f(w[i + 1]), f(w[i + 2])];
            let v4 = |i: usize| [f(w[i]), f(w[i + 1]), f(w[i + 2]), 0.0];
            Row {
                action: w[0],
                guid: w[2],
                motion: motion(w[3] as u8, [w[4], w[5], w[6], w[7]]),
                aabb: (w[8] != 0).then(|| Aabb { min: v4(9), max: v4(12) }),
                component: (w[15] != 0).then(|| [f(w[16]), f(w[17]), f(w[18]), f(w[19]), f(w[20])]),
                owner_type: (w[21] != 0).then_some(w[22] as i32),
                counter: w[24],
                radius: w[25],
                cache: w[26],
                dirty: w[27] != 0,
                fraction_average: w[28],
                timer: w[29],
                sunk: w[30] != 0,
                link_fraction: w[31],
                com: v3(32),
                captured: unhex(t[35]),
                executable: unhex(t[36]),
            }
        })
        .collect()
}

/// The action the port's constructor and init build on a row's inputs.
fn build(r: &Row) -> BuoyancyAction {
    let mut a = BuoyancyAction::new();
    a.init(r.guid, r.aabb.as_ref(), &r.motion.get_inertia_local(), r.motion.mass(), r.component, r.owner_type);
    a
}

/// Every captured action object rebuilt by the port's constructor and init from the captured inputs
/// is byte-equal to the captured object in its constructed fields: NG 19 of 19, WI 126 of 129, the
/// other three being [`CARS_INITIALISED_BEFORE_TUNING`], which equal the exe's own init on the same
/// inputs. The five WI and four NG actions on fixed bodies are among them, every float of their
/// records the default NaN `0xFFC00000`.
#[test]
fn the_captured_actions_are_rebuilt_byte_for_byte() {
    for (tag, table, total, cars) in [("WI", CONSTRUCT_WI, 129, 3), ("NG", CONSTRUCT_NG, 19, 0)] {
        let rows = rows(table);
        assert_eq!(rows.len(), total, "{tag}");
        let (mut equal, mut seen_cars, mut fixed) = (0, 0, 0);
        for r in &rows {
            let built = constructed(&build(r));
            assert_eq!(built, r.executable, "{tag} action 0x{:08X}: the port against the exe's constructor and init", r.action);
            if CARS_INITIALISED_BEFORE_TUNING.contains(&r.action) {
                assert_ne!(r.captured, r.executable, "{tag} action 0x{:08X} is one of the cars initialised before tuning", r.action);
                seen_cars += 1;
            } else {
                assert_eq!(built, r.captured, "{tag} action 0x{:08X}: the port against the captured object", r.action);
                equal += 1;
            }
            if r.motion.motion_type == super::motion::MOTION_FIXED {
                assert!(built[..12].chunks(4).all(|c| c == 0xFFC0_0000u32.to_le_bytes()), "{tag} action 0x{:08X} on a fixed body", r.action);
                fixed += 1;
            }
        }
        assert_eq!((equal, seen_cars), (total - cars, cars), "{tag}");
        assert_eq!(fixed, if tag == "WI" { 1 } else { 4 }, "{tag}: actions on fixed bodies");
    }
}

/// Neither water nor a query that answers.
struct NoWater;

impl BuoyancyWater for NoWater {
    fn full(&self, _: [f32; 3]) -> Option<f32> {
        None
    }
    fn first(&self, _: [f32; 3]) -> Option<f32> {
        None
    }
}

/// A body for the gates: its motion, its shape's box, the world's gravity, and what the action did
/// to it, in order.
struct Body {
    motion: Motion,
    aabb: Option<Aabb>,
    gravity: [f32; 4],
    effects: Vec<u8>,
    counts: [usize; 3],
}

impl ActionBody for Body {
    fn motion(&self) -> &Motion {
        &self.motion
    }
    fn in_world(&self) -> bool {
        true
    }
    fn gravity(&self) -> [f32; 4] {
        self.gravity
    }
    fn shape_aabb(&self) -> Option<Aabb> {
        self.aabb
    }
    fn wake(&mut self) {
        self.effects.push(b'W');
        self.counts[0] += 1;
    }
    fn apply_force(&mut self, dt: f32, force: [f32; 4], point: [f32; 4]) {
        self.effects.push(b'F');
        self.effects.extend(dt.to_bits().to_le_bytes());
        force.into_iter().chain(point).for_each(|v| self.effects.extend(v.to_bits().to_le_bytes()));
        self.counts[1] += 1;
        self.motion.apply_force_at(dt, force, point);
    }
    fn apply_linear_impulse(&mut self, impulse: [f32; 4]) {
        self.effects.push(b'I');
        impulse.into_iter().for_each(|v| self.effects.extend(v.to_bits().to_le_bytes()));
        self.counts[2] += 1;
        self.motion.apply_linear_impulse(impulse);
    }
}

/// The dry path against the captures: each of the 38 actions of WI that have been stepped (counter
/// other than the guid), rebuilt and stepped twice over no water at its body's captured centre of
/// mass, has the captured radius bit for bit, a clean cache flag, a fraction average and a timer of
/// zero, no latch and a link fraction of 0.0, as the capture holds; its cached height is −1000.0, as
/// the capture's is for the 20 whose centre is over dry cells (the other 18 hold a height of the
/// level's water, which `mercs2_engine`'s retail gate checks against the watermap). Every action that
/// was never stepped (91 in WI, 19 in NG) holds the constructor's radius 0, cache −1000.0 and dirty
/// flag.
#[test]
fn the_stepped_actions_of_the_captures_hold_the_dry_paths_state() {
    let info = StepInfo { start_time: 0.0, end_time: 0.0, delta_time: 1.0 / 60.0, inv_delta_time: 60.0 };
    let (mut stepped, mut dry_cache, mut never) = (0, 0, 0);
    for (tag, table) in [("WI", CONSTRUCT_WI), ("NG", CONSTRUCT_NG)] {
        for r in rows(table) {
            let mut a = build(&r);
            if r.counter == r.guid {
                assert_eq!((a.radius.to_bits(), a.cache_height.to_bits(), a.cache_dirty), (r.radius, r.cache, r.dirty), "{tag} action 0x{:08X}, never stepped", r.action);
                assert_eq!((r.radius, r.cache, r.dirty), (0, (-1000.0f32).to_bits(), true));
                never += 1;
                continue;
            }
            let mut m = r.motion.clone();
            m.com1 = [r.com[0], r.com[1], r.com[2], 0.0];
            let mut body = Body { motion: m, aabb: r.aabb, gravity: [0.0, -9.0, 0.0, 0.0], effects: Vec::new(), counts: [0; 3] };
            let link = BuoyancyLink { owner: r.owner_type.map(|type_id| LinkOwner { guid: r.guid, type_id, flag_15: false, uncrushable: None }) };
            let mut fraction = None;
            for _ in 0..2 {
                fraction = a.apply(&mut body, Some(&link), &NoWater, &info).unwrap_or_else(|e| panic!("{e}")).fraction;
            }
            assert_eq!(a.radius.to_bits(), r.radius, "{tag} action 0x{:08X}: radius", r.action);
            assert_eq!((a.cache_dirty, a.fraction_average.to_bits(), a.timer.to_bits(), a.sunk), (r.dirty, r.fraction_average, r.timer, r.sunk), "{tag} action 0x{:08X}", r.action);
            assert_eq!((r.dirty, r.fraction_average, r.timer, r.sunk), (false, 0, 0, false));
            assert_eq!(fraction.map(f32::to_bits), Some(r.link_fraction), "{tag} action 0x{:08X}: link + 0x50", r.action);
            assert!(body.effects.is_empty(), "{tag} action 0x{:08X}: the dry path touched its body", r.action);
            if r.cache == (-1000.0f32).to_bits() {
                assert_eq!(a.cache_height.to_bits(), r.cache);
                dry_cache += 1;
            }
            stepped += 1;
        }
    }
    assert_eq!((stepped, dry_cache, never), (38, 20, 91 + 19));
}

/// The generator's synthetic surface: water where x > `x0`, at height (`h0` + `a`·x) + `b`·z; from
/// the `exact`-th full query of a step on (when `exact` is not 0), exactly at the query point.
struct Surface {
    h0: f32,
    a: f32,
    b: f32,
    x0: f32,
    exact: u32,
    calls: Cell<u32>,
}

impl Surface {
    fn at(&self, p: [f32; 3]) -> Option<f32> {
        (p[0] > self.x0).then(|| self.h0 + self.a * p[0] + self.b * p[2])
    }
}

impl BuoyancyWater for Surface {
    fn full(&self, p: [f32; 3]) -> Option<f32> {
        let mut h = self.at(p)?;
        self.calls.set(self.calls.get() + 1);
        if self.exact != 0 && self.calls.get() >= self.exact {
            h = p[1];
        }
        (p[1] <= h).then_some(h)
    }
    fn first(&self, p: [f32; 3]) -> Option<f32> {
        let h = self.at(p)?;
        (p[1] <= h).then_some(h)
    }
}

/// A reader of an apply table.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn bytes(&mut self, n: usize) -> &[u8] {
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        a
    }
    fn u8(&mut self) -> u8 {
        self.bytes(1)[0]
    }
    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.bytes(4).try_into().expect("four bytes"))
    }
    fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.bytes(8).try_into().expect("eight bytes"))
    }
    fn f32(&mut self) -> f32 {
        f32::from_bits(self.u32())
    }
    fn v3(&mut self) -> [f32; 3] {
        [self.f32(), self.f32(), self.f32()]
    }
    fn v4(&mut self) -> [f32; 4] {
        [self.f32(), self.f32(), self.f32(), self.f32()]
    }
    fn name(&mut self) -> String {
        let n = usize::from(self.u8());
        String::from_utf8(self.bytes(n).to_vec()).expect("a name")
    }
}

/// FNV-1a 64 of `bytes` from the state `h`.
fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}
const FNV_START: u64 = 0xCBF2_9CE4_8422_2325;

/// The action's fields in the order the generator hashes them.
fn state(a: &BuoyancyAction) -> Vec<u8> {
    let mut out = Vec::new();
    let mut put = |v: f32| out.extend(v.to_bits().to_le_bytes());
    for r in &a.records {
        r.local.into_iter().chain([r.max_quarter, r.fraction, r.buoyancy, r.drag, r.flood]).chain(r.world).chain(r.quarter).chain(r.area).chain(r.velocity).for_each(&mut put);
    }
    out.extend(a.n.to_le_bytes());
    for v in [a.drag_scale, a.fraction_average, a.sink_time, a.timer, a.flood_rate, a.flood_falloff] {
        out.extend(v.to_bits().to_le_bytes());
    }
    out.extend(a.counter.to_le_bytes());
    out.extend([u8::from(a.alternate), u8::from(a.sunk)]);
    out.extend(a.radius.to_bits().to_le_bytes());
    out.extend(a.cache_height.to_bits().to_le_bytes());
    out.push(u8::from(a.cache_dirty));
    out
}

/// The branch and effect counters the generator's header must show reached, each by one case at
/// least: the 21 of spec §15.
const COUNTERS: [&str; 21] = [
    "apply:below-quarter",
    "apply:cheap",
    "apply:deep-sunk",
    "apply:full",
    "apply:sunk-latch",
    "cull:refresh",
    "flood:run",
    "fx:force",
    "fx:impulse",
    "fx:splash",
    "fx:sunkq",
    "fx:wake",
    "pf:depth<=0",
    "pf:dry",
    "pf:flooded",
    "pf:forcecap",
    "pf:speedcap",
    "pf:wet",
    "sample:culled",
    "sample:nowater",
    "splash",
];

/// Replays one apply table: every step's hash equal, and the effect counts the header gives. Returns
/// the steps compared.
fn replay(table: &[u8], rcpps_one: u32, steps_per_case: u32) -> usize {
    let mut t = Reader(table);
    assert_eq!(t.bytes(4), b"N10A");
    assert_eq!(t.u32(), 1, "table version");
    assert_eq!(t.u32(), rcpps_one, "the table's rcpps(1.0)");
    let (cases, steps, _seed) = (t.u32(), t.u32(), t.u32());
    assert_eq!((cases, steps), (6, steps_per_case));
    let counters: BTreeMap<String, u32> = (0..t.u32()).map(|_| (t.name(), t.u32())).collect();
    for c in COUNTERS {
        assert!(counters.get(c).is_some_and(|&n| n > 0), "the table never reaches {c}");
    }
    assert_eq!(counters.len(), COUNTERS.len());
    let (mut compared, mut totals, mut splashes, mut sunk) = (0, [0usize; 3], 0, 0);
    for _ in 0..cases {
        let name = t.name();
        let (_body, guid) = (t.u32(), t.u32());
        let mut m = motion(t.u8(), [t.u32(), t.u32(), t.u32(), t.u32()]);
        let aabb = Aabb { min: [t.f32(), t.f32(), t.f32(), 0.0], max: [t.f32(), t.f32(), t.f32(), 0.0] };
        let has_row = t.u8() != 0;
        let b = [t.f32(), t.f32(), t.f32(), t.f32(), t.f32()];
        assert_eq!(t.u8(), 1, "{name}: every case has an owner");
        let owner = LinkOwner { type_id: t.u32() as i32, guid: t.u32(), flag_15: t.u8() != 0, uncrushable: None };
        let gravity = t.v4();
        m.rotation = [t.v4(), t.v4(), t.v4()];
        m.translation = t.v4();
        m.com1 = t.v4();
        m.linear_velocity = t.v4();
        m.angular_velocity = t.v4();
        let mut a = BuoyancyAction::new();
        a.init(guid, Some(&aabb), &m.get_inertia_local(), m.mass(), has_row.then_some(b), Some(owner.type_id));
        assert_eq!(fnv(FNV_START, &state(&a)), t.u64(), "{name}: after init");
        let mut body = Body { motion: m, aabb: Some(aabb), gravity, effects: Vec::new(), counts: [0; 3] };
        let link = BuoyancyLink { owner: Some(owner) };
        let mut link_fraction = 0.0f32;
        for s in 0..steps {
            let cols = [t.v3(), t.v3(), t.v3()];
            let (pos, com, v, w) = (t.v3(), t.v3(), t.v3(), t.v3());
            for k in 0..3 {
                body.motion.rotation[k][..3].copy_from_slice(&cols[k]);
            }
            body.motion.translation[..3].copy_from_slice(&pos);
            body.motion.com1[..3].copy_from_slice(&com);
            body.motion.linear_velocity[..3].copy_from_slice(&v);
            body.motion.angular_velocity[..3].copy_from_slice(&w);
            let info = StepInfo { start_time: 0.0, end_time: 0.0, delta_time: t.f32(), inv_delta_time: t.f32() };
            let water = Surface { h0: t.f32(), a: t.f32(), b: t.f32(), x0: t.f32(), exact: t.u32(), calls: Cell::new(0) };
            body.effects.clear();
            let effects = a.apply_with(&mut body, Some(&link), &water, &info, rcpps_one).unwrap_or_else(|e| panic!("{name} step {s}: {e}"));
            if let Some(x) = effects.fraction {
                link_fraction = x;
            }
            let mut bytes = state(&a);
            bytes.extend(link_fraction.to_bits().to_le_bytes());
            bytes.extend(&body.effects);
            if let Some(x) = effects.splash {
                bytes.push(b'S');
                bytes.extend(x.owner.to_le_bytes());
                x.velocity.into_iter().chain(x.position).chain(x.quarter).chain([x.mass]).for_each(|v| bytes.extend(v.to_bits().to_le_bytes()));
                splashes += 1;
            }
            if let Some(x) = effects.sunk {
                bytes.push(b'K');
                bytes.extend(x.owner.to_le_bytes());
                bytes.extend([0u8; 8]);
                sunk += 1;
            }
            body.motion.linear_velocity.into_iter().chain(body.motion.angular_velocity).for_each(|v| bytes.extend(v.to_bits().to_le_bytes()));
            assert_eq!(fnv(FNV_START, &bytes), t.u64(), "{name} step {s} (counter {}, fraction {link_fraction}, effects {:?})", a.counter, body.counts);
            compared += 1;
        }
        for k in 0..3 {
            totals[k] += body.counts[k];
        }
    }
    assert!(t.0.is_empty(), "{} bytes of the table are left", t.0.len());
    let n = |k: &str| counters[k] as usize;
    assert_eq!((totals, splashes, sunk), ([n("fx:wake"), n("fx:force"), n("fx:impulse")], n("fx:splash"), n("fx:sunkq")), "effect counts");
    compared
}

/// The whole of applyAction against the exe's bytes with `rcpps(1.0)` exactly 1.0 (the table's value):
/// 9,000 steps on six captured bodies (a hull prop, a list prop, a sphere-inertia prop, a car, a
/// helicopter, a ragdoll part), every step's hash equal, all 21 branch and effect counters reached.
#[test]
fn apply_action_equals_the_executable_step_by_step() {
    assert_eq!(replay(APPLY_SEED7, 0x3F80_0000, 1500), 9000);
}

/// The same with `rcpps(1.0)` = [`RCPPS_ONE_CAPTURE_CPU`], the value the port runs with: 3,000 steps of
/// another seed.
#[test]
fn apply_action_equals_the_executable_under_the_capture_cpu_reciprocal() {
    assert_eq!(RCPPS_ONE_CAPTURE_CPU, 0x3F7F_F000);
    assert_eq!(replay(APPLY_SEED21, RCPPS_ONE_CAPTURE_CPU, 500), 3000);
}

/// The gravity scaler ([`super::gravity_scaler`], vtable `0xBA91C4`) against the exe's bytes and the
/// captures (`gate_data/n10_buoyancy/gravity_scaler_{WI,NG}.txt`, generator
/// <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/gate/gravity_scaler.py>).
/// The 14 captured objects (11 in WI, 3 in NG): each holds `userData` 4 and the scale the port's
/// constructor gives for the `PhysicsPropertyGravityScaler` row the exe's lookup returns for its
/// owner's guid, which is also what the exe's constructor stores for it. Then 1,600 runs of the exe's
/// constructor `0x42EEC0` and applyAction `0x42EF20` on four captured bodies (motion types 4, 2, 5 and
/// the fixed 7) with random scales (some past the clamp), step lengths, gravities and velocities,
/// getMass and the motion's applyLinearImpulse executed too: the stored scale, the wake count, the
/// impulse's bits and the body's two velocities afterwards. The wake `FUN_008DDA50` is recorded on
/// both sides.
#[test]
fn the_gravity_scaler_equals_the_executable() {
    use super::gravity_scaler::{GravityScalerAction, USER_DATA};
    let word = |x: &str| u32::from_str_radix(x, 16).expect("a hex word");
    let (mut captured, mut runs, mut wakes) = (0, 0, 0);
    let mut body: Option<Motion> = None;
    for table in [include_str!("gate_data/n10_buoyancy/gravity_scaler_WI.txt"), include_str!("gate_data/n10_buoyancy/gravity_scaler_NG.txt")] {
        for l in table.lines() {
            let t: Vec<&str> = l.split(' ').collect();
            match t[0] {
                "C" => {
                    let (has_row, row, scale, user_data, built) = (word(t[4]), word(t[5]), word(t[6]), word(t[7]), word(t[8]));
                    assert_eq!((has_row, user_data), (1, USER_DATA), "action {}", t[1]);
                    assert_eq!(GravityScalerAction::new(f(row)).scale.to_bits(), scale, "action {}: the captured scale", t[1]);
                    assert_eq!(built, scale, "action {}: the exe's constructor", t[1]);
                    captured += 1;
                }
                "B" => body = Some(motion(word(t[2]) as u8, [word(t[3]), word(t[4]), word(t[5]), word(t[6])])),
                "S" => {
                    let v = |i: usize| [f(word(t[i])), f(word(t[i + 1])), f(word(t[i + 2])), f(word(t[i + 3]))];
                    let mut m = body.clone().expect("a body row before its runs");
                    m.linear_velocity = v(7);
                    m.angular_velocity = v(11);
                    let mut target = Body { motion: m, aabb: None, gravity: v(3), effects: Vec::new(), counts: [0; 3] };
                    let action = GravityScalerAction::new(f(word(t[1])));
                    assert_eq!(action.scale.to_bits(), word(t[16]), "run {runs}: the stored scale");
                    let dt = f(word(t[2]));
                    action.apply(&mut target, &StepInfo { start_time: 0.0, end_time: 0.0, delta_time: dt, inv_delta_time: 1.0 / dt });
                    assert_eq!(target.counts[0], t[17].parse::<usize>().expect("a count"), "run {runs}: wakes");
                    let impulse: Vec<u8> = target.effects.iter().skip(2).copied().collect();
                    let expected = if t[18] == "-" { Vec::new() } else { unhex(t[18]) };
                    assert_eq!(impulse, expected, "run {runs}: the impulse");
                    let after: Vec<u8> = target.motion.linear_velocity.into_iter().chain(target.motion.angular_velocity).flat_map(|x| x.to_bits().to_le_bytes()).collect();
                    assert_eq!(after, [unhex(t[19]), unhex(t[20])].concat(), "run {runs}: the velocities afterwards");
                    wakes += target.counts[0];
                    runs += 1;
                }
                _ => {}
            }
        }
    }
    assert_eq!((captured, runs), (14, 1600));
    assert!(wakes >= 1100 && wakes < runs, "{wakes} of {runs} runs reach the impulse: the fixed body's do not");
}

#[test]
fn a_step_on_an_action_whose_n_init_did_not_write_is_refused() {
    let info = StepInfo { start_time: 0.0, end_time: 0.0, delta_time: 1.0 / 60.0, inv_delta_time: 60.0 };
    let mut body = Body { motion: motion(4, [1.0f32.to_bits(); 4]), aabb: None, gravity: [0.0; 4], effects: Vec::new(), counts: [0; 3] };
    let mut a = BuoyancyAction::new();
    assert_eq!(a.apply(&mut body, None, &NoWater, &info).unwrap().fraction, None, "n = 0: the constructor's");
    a.n = -1;
    assert_eq!(a.apply(&mut body, None, &NoWater, &info).unwrap().fraction, None, "n = -1: a body without a shape");
    assert_eq!(a.counter, 0, "the counter does not run under n < 1");
    a.n = 3;
    assert!(a.apply(&mut body, None, &NoWater, &info).unwrap_err().contains("0x458AC0"));
    assert_eq!(RECORDS, 8);
}
