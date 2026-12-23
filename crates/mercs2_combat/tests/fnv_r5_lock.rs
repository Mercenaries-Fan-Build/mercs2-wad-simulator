//! The lock state machine and the builders of its rows against the exe's own bytes (`mercs2_probe fn-vectors`).

use std::cell::RefCell;
use std::collections::HashMap;

use mercs2_combat::components::{RuntimeHomingWeapon, WeaponFrame};
use mercs2_combat::homing::{
    add_lock_row, add_target_row, run_lock_machine, AimSourceHost, HomingRowHost, HomingTargetCache,
    HomingWeaponRecord, LockEvent, LockEventName, LockHost, LockWeapon, PlacedBox, TargetRecord, TargetRow, ViewObject,
    WeaponHold,
};
use mercs2_combat::projectile::{NoPhysicsActorRows, RayJobs, RayRequest, RaySlotExtra};
use mercs2_combat::stats::{HomingProjectileRecord, HomingTarget};
use mercs2_core::glam::Vec3;
use mercs2_core::physics_query::{WorldRay, WorldRayHit, WorldRayQuery};
use mercs2_core::RuntimePhysicalLinks;
use mercs2_formats::fn_vectors::{RecordedCall, Vectors};

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    pub const IMAGE: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("the vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert!(v.header("image_sha256").is_some_and(|h| h.starts_with(IMAGE)), "not the pc-v10 image");
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
        }
        v
    }

    /// Input `name` of a case, found in the header's `args` list (`out` arguments have no input).
    pub fn input<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        let args = v.header("args").expect("an args header");
        let i = args
            .split(',')
            .position(|a| a.split_once(':').is_some_and(|(n, _)| n == name))
            .unwrap_or_else(|| panic!("no argument {name}"));
        &c.inputs[i]
    }

    pub fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
    }

    pub fn f32_at(b: &[u8], at: usize) -> f32 {
        f32::from_bits(u32_at(b, at))
    }

    /// Word-for-word equality. The one allowance: an invalid operation gives `0xFFC00000` on x86 and `0x7FC00000` on
    /// the arm64 machine the tests run on, so that pair, that way round, is equal.
    pub fn assert_word(exe: u32, port: u32, what: &str) {
        if !(exe == 0xFFC0_0000 && port == 0x7FC0_0000) {
            assert_eq!(port, exe, "{what}: port {port:#010x}, exe {exe:#010x}");
        }
    }
}

use support::{assert_word, f32_at, input, load, u32_at};

fn floats<const N: usize>(b: &[u8], at: usize) -> [f32; N] {
    std::array::from_fn(|i| f32_at(b, at + 4 * i))
}

fn frame_of(b: &[u8], at: usize) -> WeaponFrame {
    WeaponFrame { pos: floats(b, at), stamp: u32_at(b, at + 12), quat: floats(b, at + 16) }
}

/// The exe's words at `offsets` of `exe` against the port's.
fn assert_fields(exe: &[u8], port: &[(usize, u32)], what: &str) {
    for &(at, word) in port {
        assert_word(u32_at(exe, at), word, &format!("{what} +{at:#x}"));
    }
}

fn lock_row_fields(row: &RuntimeHomingWeapon) -> Vec<(usize, u32)> {
    let mut fields = vec![
        (0x04, row.record_key),
        (0x14, row.weapon_key),
        (0x20, row.timer.to_bits()),
        (0x24, row.target),
        (0x34, row.missiles),
        (0x38, row.ray),
        (0x3C, row.turn_rate.to_bits()),
        (0x40, row.radius.to_bits()),
        (0x44, row.lose_angle.to_bits()),
        (0x48, row.hold_target),
        (0x4C, row.hold_time.to_bits()),
        (0x50, row.notified),
    ];
    fields.extend(row.aim.iter().enumerate().map(|(i, v)| (0x28 + 4 * i, v.to_bits())));
    fields
}

#[test]
fn fn_0052cab0_built_lock_row() {
    let v = load(include_str!("fn_vectors/0052cab0.vec"), "0x0052cab0");
    for c in &v.cases {
        let weapon = u32_at(input(&v, c, "weapon"), 0);
        let row = RuntimeHomingWeapon::built(weapon);
        assert_fields(&c.outputs[0], &lock_row_fields(&row), &format!("case {}", c.index));
        // The containers whose records the two keys name: `HomingWeapon` and the one that holds the owner.
        let containers = (u32_at(&c.outputs[0], 0x00), u32_at(&c.outputs[0], 0x10));
        assert_eq!(containers, (0x017B_E618, 0x017B_EC08), "case {}: the handles' containers", c.index);
    }
    assert!(v.cases.len() > 20);
}

/// The records one builder case answers with, and what was asked.
#[derive(Default)]
struct Records {
    ammo: u32,
    projectile: Option<HomingProjectileRecord>,
    target: Option<HomingTarget>,
    /// (container, key) in order.
    asked: Vec<(u32, u32)>,
}

impl HomingRowHost for Records {
    fn weapon_ammo(&mut self, weapon: u32) -> Result<u32, String> {
        self.asked.push((0x017B_C778, weapon));
        Ok(self.ammo)
    }
    fn homing_projectile(&mut self, ammo: u32) -> Result<Option<HomingProjectileRecord>, String> {
        self.asked.push((0x017B_E668, ammo));
        Ok(self.projectile)
    }
    fn homing_target(&mut self, guid: u32) -> Result<Option<HomingTarget>, String> {
        self.asked.push((0x017B_E6B8, guid));
        Ok(self.target)
    }
}

fn lookups(calls: &[RecordedCall]) -> Vec<(u32, u32)> {
    calls.iter().filter(|k| k.stub == "row").map(|k| (k.args[0].word, k.args[1].word)).collect()
}

#[test]
fn fn_00669190_add_lock_row() {
    let v = load(include_str!("fn_vectors/00669190.vec"), "0x00669190");
    let (mut added, mut none, mut reported) = (0, 0, 0);
    for c in &v.cases {
        let what = format!("case {}", c.index);
        let weapon = u32_at(input(&v, c, "weapon"), 0);
        let wpb = input(&v, c, "wpb");
        let rec = input(&v, c, "rec");
        let found = input(&v, c, "found2");
        let has = !found.is_empty() && u32_at(found, 0) != 0 && !rec.is_empty();
        let projectile = has.then(|| HomingProjectileRecord {
            turn_speed: f32_at(rec, 0),
            max_angle: f32_at(rec, 4),
            detonation_distance: f32_at(rec, 8),
        });
        let mut host = Records { ammo: u32_at(wpb, 8), projectile, ..Records::default() };
        let row = add_lock_row(weapon, &mut host).expect("the port runs");
        let calls = v.calls(c.index as usize, 0).expect("recorded calls");
        assert_eq!(host.asked, lookups(&calls), "{what}: the lookups");
        let inserts: Vec<&RecordedCall> = calls.iter().filter(|k| k.stub == "insert").collect();
        match row {
            Some(row) => {
                assert_eq!(inserts.len(), 1, "{what}: inserted");
                assert_eq!(inserts[0].args[0].word, weapon, "{what}: the row's key");
                assert_fields(&inserts[0].args[1].bytes, &lock_row_fields(&row), &what);
                added += 1;
            }
            None => {
                assert!(inserts.is_empty(), "{what}: nothing inserted");
                none += 1;
            }
        }
        reported += u32::from(calls.iter().any(|k| k.stub == "report"));
    }
    assert!(added > 30 && none >= 2 && reported > 0, "{added} added, {none} none, {reported} reported");
}

#[test]
fn fn_00669280_add_target_row() {
    let v = load(include_str!("fn_vectors/00669280.vec"), "0x00669280");
    let (mut driver, mut plain, mut reported) = (0, 0, 0);
    for c in &v.cases {
        let what = format!("case {}", c.index);
        let guid = u32_at(input(&v, c, "guid"), 0);
        let rec = input(&v, c, "rec");
        let record = HomingTarget {
            heat: f32_at(rec, 0),
            radar: f32_at(rec, 4),
            grapple: f32_at(rec, 8),
            needs_driver: rec[0x0C] & 1 != 0,
        };
        let mut host = Records { target: Some(record), ..Records::default() };
        // The exe's stack is clear in the emulator: the unwritten bits are 0.
        let row = add_target_row(guid, 0, &mut host).expect("the port runs");
        let calls = v.calls(c.index as usize, 0).expect("recorded calls");
        assert_eq!(host.asked, lookups(&calls), "{what}: the lookup");
        let inserts: Vec<&RecordedCall> = calls.iter().filter(|k| k.stub == "insert").collect();
        assert_eq!(inserts.len(), 1, "{what}: inserted");
        assert_eq!(inserts[0].args[0].word, guid, "{what}: the row's key");
        let bytes = &inserts[0].args[1].bytes;
        let fields = [
            (0x04, row.cache.frame_key),
            (0x14, row.cache.model_key),
            (0x24, row.heat.to_bits()),
            (0x28, row.radar.to_bits()),
            (0x2C, row.grapple.to_bits()),
        ];
        assert_fields(bytes, &fields, &what);
        assert_eq!(row.cache.flags, bytes[0x20], "{what}: the flags");
        // Only the three low bits are the function's.
        let over = add_target_row(guid, 0xFF, &mut host).expect("the port runs");
        assert_eq!(over.cache.flags, 0xF8 | bytes[0x20], "{what}: the unwritten bits");
        if record.needs_driver {
            driver += 1;
        } else {
            plain += 1;
        }
        reported += u32::from(calls.iter().any(|k| k.stub == "report"));
    }
    assert!(driver > 5 && plain > 5 && reported > 0, "{driver} {plain} {reported}");
    let err = add_target_row(7, 0, &mut Records::default()).unwrap_err();
    assert!(err.contains("0x006692A8"), "{err}");
}

/// A world whose ray `i` (in submission order) travels `fractions[i]` of its length.
struct Rays(RefCell<std::vec::IntoIter<Option<WorldRayHit>>>);

impl WorldRayQuery for Rays {
    fn cast_ray(&self, _: &WorldRay) -> Result<Option<WorldRayHit>, String> {
        Ok(self.0.borrow_mut().next().expect("a result for every ray"))
    }
}

/// Jobs of the first generation flushed once: slot `i + 1` has `slots[i]`'s travelled fraction and word.
fn flushed(slots: &[(f32, u32)]) -> RayJobs {
    let mut jobs = RayJobs::default();
    let request = RayRequest { from: [0.0; 3], to: [0.0, 0.0, 1.0], mask: 0, ignore: 0, ignore_flag: 0, tag: 0 };
    let mut results = Vec::new();
    for &(fraction, word) in slots {
        jobs.submit_with(request, RaySlotExtra { word, second_ignore: 0 });
        results.push(Some(WorldRayHit {
            point: Vec3::ZERO,
            normal: Vec3::Y,
            fraction,
            owner_guid: 0,
            owner_kind: 0,
            owner_flag_15: false,
            link_index: 0,
            surface: [0; 2],
            surface_flag: 0,
            shape_keys: [0; 8],
        }));
    }
    jobs.flush(&Rays(RefCell::new(results.into_iter())), &RuntimePhysicalLinks::new(), &NoPhysicsActorRows)
        .expect("the flush");
    jobs
}

/// The fake world of one case of the state machine. What the machine does not ask for is an error.
#[derive(Default)]
struct World {
    records: HashMap<u32, HomingWeaponRecord>,
    holds: HashMap<u32, WeaponHold>,
    player_links: HashMap<u32, u32>,
    other: u32,
    byte_cd: bool,
    view: Option<ViewObject>,
    screen: [f32; 2],
    events: Vec<LockEvent>,
    /// Every call a stand-in of the exe records, in order, as (stub, its first argument): the player lookup, the
    /// other key, the view object, the screen point (no word) and the event (its name's address).
    log: Vec<(&'static str, u32)>,
    projected: Vec<[f32; 3]>,
}

/// The address the exe passes for the event's name.
fn name_address(name: LockEventName) -> u32 {
    match name {
        LockEventName::Clear => 0x00BB_39C4,
        LockEventName::Launched => 0x00BB_39D4,
        LockEventName::Start => 0x00BB_3A10,
        LockEventName::Update => 0x00BB_39FC,
        LockEventName::Reticle => 0x00BB_39E4,
    }
}

fn unasked<T>(what: &str) -> Result<T, String> {
    Err(format!("the state machine does not ask for {what}"))
}

impl AimSourceHost for World {
    fn view(&mut self, _: u32) -> Result<Option<([f32; 3], [f32; 3])>, String> {
        unasked("an aim")
    }
    fn weapon_handle(&mut self, _: u32) -> Result<(u32, u32), String> {
        unasked("a hardpoint")
    }
    fn node_matrix(&mut self, _: u32, _: u32) -> Result<Option<[f32; 16]>, String> {
        unasked("a node")
    }
    fn transform(&mut self, _: u32) -> Result<Option<([f32; 3], [f32; 4])>, String> {
        unasked("a transform")
    }
}

impl LockHost for World {
    fn weapon_record(&mut self, key: u32) -> Result<Option<HomingWeaponRecord>, String> {
        Ok(self.records.get(&key).copied())
    }
    fn weapon_hold(&mut self, key: u32) -> Result<Option<WeaponHold>, String> {
        Ok(self.holds.get(&key).copied())
    }
    fn health(&mut self, _: u32) -> Result<Option<f32>, String> {
        unasked("health")
    }
    fn owner_answers_520ef0(&mut self, _: u32) -> Result<bool, String> {
        unasked("0x520EF0")
    }
    fn vehicle_of(&mut self, _: u32) -> Result<u32, String> {
        unasked("a vehicle")
    }
    fn vehicle_weapon_locks(&mut self, _: u32, _: u32) -> Result<bool, String> {
        unasked("0x527E20")
    }
    fn foot_weapon_locks(&mut self, _: u32, _: u32, _: u32) -> Result<bool, String> {
        unasked("0x527FF0")
    }
    fn owner_blocked(&mut self, _: u32) -> Result<bool, String> {
        unasked("a block")
    }
    fn target_row(&mut self, _: u32) -> Result<Option<TargetRow>, String> {
        unasked("a target row")
    }
    fn target_frame_exists(&mut self, _: u32) -> Result<bool, String> {
        unasked("a target frame")
    }
    fn placed_box(&mut self, _: u32) -> Result<Option<PlacedBox>, String> {
        unasked("a box")
    }
    fn compound_box(&mut self, _: u32) -> Result<Option<[[f32; 3]; 2]>, String> {
        unasked("a box")
    }
    fn signature(&mut self, _: u32) -> Result<Option<HomingTarget>, String> {
        unasked("a signature")
    }
    fn round_scene_frame(&mut self, _: u32) -> Result<WeaponFrame, String> {
        unasked("a round")
    }
    fn player_link(&mut self, key: u32) -> Result<u32, String> {
        self.log.push(("find", key));
        Ok(self.player_links.get(&key).copied().unwrap_or(0))
    }
    fn other_key(&mut self, guid: u32) -> Result<u32, String> {
        self.log.push(("other", guid));
        Ok(self.other)
    }
    fn ride(&mut self, _: u32) -> Result<u32, String> {
        unasked("a ride")
    }
    fn world_byte_cd(&mut self) -> Result<bool, String> {
        Ok(self.byte_cd)
    }
    fn lock_event(&mut self, event: LockEvent) -> Result<(), String> {
        self.log.push(("event", name_address(event.name)));
        self.events.push(event);
        Ok(())
    }
    fn view_object(&mut self, key: u32) -> Result<Option<ViewObject>, String> {
        self.log.push(("view", key));
        Ok(self.view)
    }
    fn screen_point(&mut self, point: [f32; 3]) -> Result<[f32; 2], String> {
        self.log.push(("screen", 0));
        self.projected.push(point);
        Ok(self.screen)
    }
}

/// The value the player pool holds for `key`, as the stand-in of `0x00648D80` answers: the index from `slots`.
fn pool_value(slots: &[u8], values: &[u8], key: u32) -> u32 {
    let slot = u32_at(slots, 4 * (key as usize & 0xF)) as i32;
    if slot < 0 {
        0
    } else {
        u32_at(values, 4 * slot as usize)
    }
}

/// The `0x30` request bytes the exe hands `0x00409640` for a submitted request.
fn request_bytes(r: &RayRequest, extra: RaySlotExtra) -> Vec<u8> {
    let mut b = vec![0u8; 0x30];
    for (i, w) in r.from.iter().chain(&r.to).enumerate() {
        b[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
    }
    b[0x18..0x1C].copy_from_slice(&r.mask.to_le_bytes());
    b[0x1C..0x20].copy_from_slice(&r.ignore.to_le_bytes());
    b[0x20..0x24].copy_from_slice(&extra.second_ignore.to_le_bytes());
    b[0x29] = r.ignore_flag;
    b[0x2A] = u8::from(extra.second_ignore != 0);
    b
}

/// The port's submissions against the exe's recorded calls of `0x00409640` (tag, request, word); only the bytes the
/// exe writes are compared, `+0x00`–`+0x2A`.
fn assert_submissions(rays: &RayJobs, submits: &[&RecordedCall], what: &str) {
    let port: Vec<(u32, Vec<u8>, u32)> =
        rays.submitted().map(|(r, e)| (r.tag, request_bytes(r, e), e.word)).collect();
    assert_eq!(port.len(), submits.len(), "{what}: rays submitted");
    for ((tag, bytes, word), call) in port.iter().zip(submits) {
        assert_eq!(*tag, call.args[0].word, "{what}: the job tag");
        for at in (0..0x24).step_by(4) {
            assert_word(u32_at(&call.args[1].bytes, at), u32_at(bytes, at), &format!("{what}: request +{at:#x}"));
        }
        assert_eq!(call.args[1].bytes[0x28..0x2B], bytes[0x28..0x2B], "{what}: the request's flags");
        assert_eq!(*word, call.args[2].word, "{what}: the slot's word");
    }
}

/// The exe's event call against the port's: the name's address, the words, the percent and the two words of the block.
fn assert_event(call: &RecordedCall, event: &LockEvent, what: &str) {
    let name = name_address(event.name);
    let exe: Vec<u32> = [0, 1, 2, 3, 4, 7].iter().map(|&i| call.args[i].word).collect();
    assert_eq!(exe, [name, event.owner, event.vehicle, event.weapon, event.ammo, event.player], "{what}: event");
    assert_word(call.args[5].word, event.percent.to_bits(), &format!("{what}: percent"));
    for (i, word) in event.point.iter().enumerate() {
        assert_word(u32_at(&call.args[6].bytes, 4 * i), word.to_bits(), &format!("{what}: point {i}"));
    }
}

/// The handle the stand-in of `0x00409640` answers.
const SUBMITTED: u32 = 0x0005_0001;

#[test]
fn fn_0052dce0_run_lock_machine() {
    let v: Vectors = load(include_str!("fn_vectors/0052dce0.vec"), "0x0052dce0");
    let mut names: HashMap<&str, u32> = HashMap::new();
    let (mut cast, mut dropped, mut shared, mut preset) = (0, 0, 0, 0);
    let mut others = 0;
    for c in &v.cases {
        let what = format!("case {}", c.index);
        let count = u32_at(input(&v, c, "n"), 0) as usize;
        assert!((1..=3).contains(&count), "{what}: {count} weapons");
        let records = input(&v, c, "weapons");
        let mut weapons: Vec<LockWeapon> = (0..count)
            .map(|i| {
                let at = i * 0x2C;
                LockWeapon {
                    weapon: u32_at(records, at),
                    owner: u32_at(records, at + 4),
                    vehicle: u32_at(records, at + 8),
                    pos: floats(records, at + 0x0C),
                    dir: floats(records, at + 0x18),
                    row: i,
                    handled: records[at + 0x28] != 0,
                }
            })
            .collect();
        preset += u32::from(weapons.iter().any(|w| w.handled));
        shared += u32::from(count > 1 && weapons.iter().all(|w| w.owner == weapons[0].owner));
        let mut world = World {
            other: u32_at(input(&v, c, "otherg"), 0),
            byte_cd: input(&v, c, "world")[0] != 0,
            screen: floats(input(&v, c, "sx"), 0),
            ..World::default()
        };
        let mut rows = Vec::new();
        for (i, (row, record, hold)) in [("r0", "rec0", "h0"), ("r1", "rec1", "h1"), ("r2", "rec2", "h2")]
            .into_iter()
            .enumerate()
        {
            let b = input(&v, c, row);
            let lock = RuntimeHomingWeapon {
                record_key: u32_at(b, 0x04),
                weapon_key: u32_at(b, 0x14),
                timer: f32_at(b, 0x20),
                target: u32_at(b, 0x24),
                ray: u32_at(b, 0x38),
                notified: u32_at(b, 0x50),
                ..RuntimeHomingWeapon::default()
            };
            let r = input(&v, c, record);
            world.records.insert(
                lock.record_key,
                HomingWeaponRecord {
                    kind: u32_at(r, 0),
                    minimum: f32_at(r, 4),
                    cone: f32_at(r, 8),
                    range: f32_at(r, 0x0C),
                    lock_time: f32_at(r, 0x10),
                    part: 0,
                },
            );
            let view = u32_at(input(&v, c, hold), 0x1C);
            world.holds.insert(lock.weapon_key, WeaponHold { view, ..WeaponHold::default() });
            rows.push((0x21 + i as u32, lock));
        }
        let (slots, values) = (input(&v, c, "slots"), input(&v, c, "values"));
        for guid in [0, 1, 2, 3, world.other] {
            world.player_links.insert(guid, pool_value(slots, values, guid));
        }
        let objp = input(&v, c, "objp");
        let object = input(&v, c, "obj");
        if !objp.is_empty() && u32_at(objp, 0) != 0 {
            world.view = Some(ViewObject { word_30: u32_at(object, 0x30), byte_58: object[0x58] });
        }
        let (trecords, trows) = (input(&v, c, "targets"), input(&v, c, "trows"));
        let targets: Vec<TargetRecord> = (0..2)
            .map(|i| {
                let at = i * 0x4C;
                TargetRecord {
                    guid: u32_at(trecords, at),
                    into_target: frame_of(trecords, at + 4),
                    half: floats(trecords, at + 0x24),
                    local_centre: floats(trecords, at + 0x30),
                    centre: floats(trecords, at + 0x3C),
                    row: Some(TargetRow {
                        cache: HomingTargetCache { frame_key: 0, model_key: 0, flags: 0 },
                        heat: f32_at(trows, i * 0x30 + 0x24),
                        radar: f32_at(trows, i * 0x30 + 0x28),
                        grapple: 0.0,
                    }),
                }
            })
            .collect();
        let ray = input(&v, c, "ray");
        let slot = |i: usize| (f32_at(ray, i * 0x80 + 0x60), u32_at(ray, i * 0x80 + 0x78));
        let mut rays = flushed(&[slot(0), slot(1), slot(2)]);
        let dt = f32_at(input(&v, c, "dt"), 0);
        run_lock_machine(dt, &mut weapons, &mut rows, &targets, &mut rays, &mut world).expect("the port runs");

        let calls = v.calls(c.index as usize, 0).expect("recorded calls");
        let of = |stub: &str| calls.iter().filter(|k| k.stub == stub).collect::<Vec<_>>();
        let events = of("event");
        assert_eq!(events.len(), world.events.len(), "{what}: events {:?}", world.events);
        for (k, e) in events.iter().zip(&world.events) {
            assert_event(k, e, &what);
            let name = match e.name {
                LockEventName::Clear => "clear",
                LockEventName::Start => "start",
                LockEventName::Update => "update",
                LockEventName::Reticle => "reticle",
                LockEventName::Launched => "launched",
            };
            *names.entry(name).or_default() += 1;
        }
        // The lookups and events in the order they are made. The ray submits are not among them: the port queues
        // them in `RayJobs`, whose order among themselves is compared below.
        let made: Vec<(&str, u32)> = calls
            .iter()
            .filter(|k| matches!(k.stub.as_str(), "find" | "other" | "view" | "screen" | "event"))
            .map(|k| (k.stub.as_str(), if k.stub == "screen" { 0 } else { k.args[0].word }))
            .collect();
        assert_eq!(world.log, made, "{what}: the calls in order");
        others += of("other").len();
        // Every other word of the rows and the weapon records is as it was given.
        for (i, name) in ["r0", "r1", "r2"].into_iter().enumerate() {
            let (given, exe) = (input(&v, c, name), &c.outputs[1 + i]);
            for at in (0..0x54).step_by(4).filter(|at| ![0x20, 0x24, 0x38, 0x50].contains(at)) {
                assert_eq!(u32_at(exe, at), u32_at(given, at), "{what}: row {i} +{at:#x} is written");
            }
        }
        for (at, (&given, &exe)) in records.iter().zip(&c.outputs[4]).enumerate() {
            assert!(given == exe || at % 0x2C == 0x28, "{what}: weapon records byte {at:#x} is written");
        }
        let projected = of("screen");
        assert_eq!(world.projected.len(), projected.len(), "{what}: screen points");
        for (k, point) in projected.iter().zip(&world.projected) {
            assert_eq!(k.args[1].word, 1, "{what}: the viewport");
            for (i, word) in point.iter().enumerate() {
                assert_word(u32_at(&k.args[2].bytes, 4 * i), word.to_bits(), &format!("{what}: the point {i}"));
            }
        }
        assert_submissions(&rays, &of("submit"), &what);
        cast += of("submit").len();
        for (i, (_, row)) in rows.iter().enumerate() {
            let exe = &c.outputs[1 + i];
            let what = format!("{what}: row {i}");
            let fields = [(0x20, row.timer.to_bits()), (0x24, row.target), (0x50, row.notified)];
            assert_fields(exe, &fields, &what);
            // The exe's new handle is the stand-in's word; the port's is its own.
            match u32_at(exe, 0x38) {
                SUBMITTED => assert!(row.ray != 0, "{what}: a ray"),
                word => assert_eq!(row.ray, word, "{what}: the ray handle"),
            }
            dropped += u32::from(row.ray == 0 && u32_at(input(&v, c, ["r0", "r1", "r2"][i]), 0x38) != 0);
        }
        for (i, weapon) in weapons.iter().enumerate() {
            assert_eq!(u8::from(weapon.handled), c.outputs[4][i * 0x2C + 0x28], "{what}: weapon {i} +0x28");
        }
    }
    for name in ["clear", "start", "update", "reticle"] {
        assert!(names.get(name).is_some_and(|&n| n > 3), "{name}: {names:?}");
    }
    // A case with the view object's slot empty and a held target seen: no point is asked for.
    assert!(
        v.cases.iter().any(|c| u32_at(input(&v, c, "objp"), 0) == 0),
        "no case has an empty view object"
    );
    assert!(cast > 100 && dropped > 3 && shared > 3 && preset > 0, "{cast} {dropped} {shared} {preset}");
    assert!(others > 0, "no case goes through the other key");
}
