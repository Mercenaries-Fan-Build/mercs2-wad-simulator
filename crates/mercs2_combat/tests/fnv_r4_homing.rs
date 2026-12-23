//! The lock-on pass and the launch against the exe's own bytes (`mercs2_probe fn-vectors`).

use std::cell::RefCell;
use std::collections::HashMap;

use mercs2_combat::components::{HomingSeek, RuntimeHomingProjectile, RuntimeHomingWeapon, WeaponFrame};
use mercs2_combat::homing::{
    best_target_record, clear_ray_word, collect_seekers, collect_targets, fill_target, keep_hold, lock_ray,
    launch_row, lock_pass, lock_weapons, player_of, seek_targets, wire_aim, LockPools, UnwrittenRowWords, AimSourceHost, HomingTargetCache, HomingWeaponRecord, LockEvent, LockEventName, LockHost, LockWeapon, MissileRow, PlacedBox,
    SeekView, TargetRecord, TargetRow, ViewObject, WeaponHold,
};
use mercs2_combat::projectile::{NoPhysicsActorRows, RayJobs, RayRequest, RaySlotExtra};
use mercs2_combat::stats::HomingTarget;
use mercs2_core::glam::Vec3;
use mercs2_formats::fn_vectors::{Case, RecordedCall, Vectors};
use mercs2_core::physics_query::{WorldRay, WorldRayHit, WorldRayQuery};
use mercs2_core::RuntimePhysicalLinks;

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
}

use support::{f32_at, input, load, u32_at};

/// A world whose ray `i` (in submission order) travels `fractions[i]` of its length.
struct Rays(RefCell<std::vec::IntoIter<Option<WorldRayHit>>>);

impl WorldRayQuery for Rays {
    fn cast_ray(&self, _: &WorldRay) -> Result<Option<WorldRayHit>, String> {
        Ok(self.0.borrow_mut().next().expect("a result for every ray"))
    }
}

fn hit(fraction: f32, owner_guid: u32, point: [f32; 3]) -> WorldRayHit {
    WorldRayHit {
        point: Vec3::from(point),
        normal: Vec3::Y,
        fraction,
        owner_guid,
        owner_kind: 0,
        owner_flag_15: false,
        link_index: 0,
        surface: [0; 2],
        surface_flag: 0,
        shape_keys: [0; 8],
    }
}

/// Jobs whose flushed generation is the one before `generation`, holding `rays` with their results.
fn flushed(generation: u16, rays: Vec<(RayRequest, RaySlotExtra, Option<WorldRayHit>)>) -> RayJobs {
    let mut jobs = RayJobs::default();
    let links = RuntimePhysicalLinks::new();
    for _ in 0..generation.wrapping_sub(1) {
        jobs.flush(&Rays(RefCell::new(Vec::new().into_iter())), &links, &NoPhysicsActorRows).expect("an empty flush");
    }
    let mut results = Vec::new();
    for (request, extra, result) in rays {
        jobs.submit_with(request, extra);
        results.push(result);
    }
    jobs.flush(&Rays(RefCell::new(results.into_iter())), &links, &NoPhysicsActorRows).expect("the flush");
    jobs
}

fn request() -> RayRequest {
    RayRequest { from: [0.0; 3], to: [0.0, 0.0, 1.0], mask: 0, ignore: 0, ignore_flag: 0, tag: 0 }
}

/// The fake world of one case. A lookup the case does not fill answers "none".
#[derive(Default)]
struct Fake {
    weapons: HashMap<u32, HomingWeaponRecord>,
    holds: HashMap<u32, WeaponHold>,
    health: HashMap<u32, f32>,
    answers_520ef0: bool,
    vehicle: u32,
    vehicle_locks: bool,
    foot_locks: bool,
    blocked: bool,
    target_rows: HashMap<u32, TargetRow>,
    frames: Vec<u32>,
    placed: HashMap<u32, PlacedBox>,
    compound: Option<[[f32; 3]; 2]>,
    compound_asked: Vec<u32>,
    signatures: HashMap<u32, HomingTarget>,
    round_frames: HashMap<u32, WeaponFrame>,
    player_links: HashMap<u32, u32>,
    others: HashMap<u32, u32>,
    rides: HashMap<u32, u32>,
    byte_cd: bool,
    /// Position and direction [`aim_source`] finds, through the view object.
    aim: ([f32; 3], [f32; 3]),
    events: Vec<LockEvent>,
    machine: Vec<(Vec<LockWeapon>, f32, Vec<TargetRecord>)>,
    /// The aim's position carries the weapon's key in `x`, as the stand-in of `0x0052ED00` writes it.
    keyed_aim: bool,
    signatures_asked: u32,
    /// [`Self::signatures_asked`] as each run of the state machine found it.
    asked_at_machine: Vec<u32>,
    /// The predicates the weapon collection asked, in order, each with its words.
    asked: Vec<(&'static str, Vec<u32>)>,
    /// The view objects asked for, in order.
    views: Vec<u32>,
}

impl Fake {
    fn aim_of(&self, key: u32) -> ([f32; 3], [f32; 3]) {
        let (mut pos, dir) = self.aim;
        if self.keyed_aim {
            pos[0] = f32::from_bits(key);
        }
        (pos, dir)
    }
}

impl AimSourceHost for Fake {
    fn view(&mut self, key: u32) -> Result<Option<([f32; 3], [f32; 3])>, String> {
        self.views.push(key);
        Ok(Some(self.aim_of(key)))
    }
    fn weapon_handle(&mut self, weapon: u32) -> Result<(u32, u32), String> {
        Ok((weapon, 1))
    }
    fn node_matrix(&mut self, key: u32, _: u32) -> Result<Option<[f32; 16]>, String> {
        let (pos, dir) = self.aim_of(key);
        let mut m = [0.0; 16];
        m[8..11].copy_from_slice(&dir);
        m[12..15].copy_from_slice(&pos);
        Ok(Some(m))
    }
    fn transform(&mut self, _: u32) -> Result<Option<([f32; 3], [f32; 4])>, String> {
        Ok(None)
    }
}

impl LockHost for Fake {
    fn weapon_record(&mut self, key: u32) -> Result<Option<HomingWeaponRecord>, String> {
        Ok(self.weapons.get(&key).copied())
    }
    fn weapon_hold(&mut self, key: u32) -> Result<Option<WeaponHold>, String> {
        Ok(self.holds.get(&key).copied())
    }
    fn health(&mut self, owner: u32) -> Result<Option<f32>, String> {
        self.asked.push(("health", vec![owner]));
        Ok(self.health.get(&owner).copied())
    }
    fn owner_answers_520ef0(&mut self, owner: u32) -> Result<bool, String> {
        self.asked.push(("answers", vec![owner]));
        Ok(self.answers_520ef0)
    }
    fn vehicle_of(&mut self, owner: u32) -> Result<u32, String> {
        self.asked.push(("vehicle", vec![owner]));
        Ok(self.vehicle)
    }
    fn vehicle_weapon_locks(&mut self, owner: u32, weapon: u32) -> Result<bool, String> {
        self.asked.push(("vlocks", vec![owner, weapon]));
        Ok(self.vehicle_locks)
    }
    fn foot_weapon_locks(&mut self, owner: u32, word_28: u32, weapon: u32) -> Result<bool, String> {
        self.asked.push(("flocks", vec![owner, word_28, weapon]));
        Ok(self.foot_locks)
    }
    fn owner_blocked(&mut self, owner: u32) -> Result<bool, String> {
        self.asked.push(("blocked", vec![owner]));
        Ok(self.blocked)
    }
    fn target_row(&mut self, guid: u32) -> Result<Option<TargetRow>, String> {
        Ok(self.target_rows.get(&guid).copied())
    }
    fn target_frame_exists(&mut self, key: u32) -> Result<bool, String> {
        Ok(self.frames.contains(&key))
    }
    fn placed_box(&mut self, key: u32) -> Result<Option<PlacedBox>, String> {
        Ok(self.placed.get(&key).copied())
    }
    fn compound_box(&mut self, guid: u32) -> Result<Option<[[f32; 3]; 2]>, String> {
        self.compound_asked.push(guid);
        Ok(self.compound)
    }
    fn signature(&mut self, guid: u32) -> Result<Option<HomingTarget>, String> {
        self.signatures_asked += 1;
        Ok(self.signatures.get(&guid).copied())
    }
    fn round_scene_frame(&mut self, round: u32) -> Result<WeaponFrame, String> {
        self.round_frames.get(&round).copied().ok_or_else(|| format!("no round {round}"))
    }
    fn player_link(&mut self, key: u32) -> Result<u32, String> {
        Ok(self.player_links.get(&key).copied().unwrap_or(0))
    }
    fn other_key(&mut self, guid: u32) -> Result<u32, String> {
        Ok(self.others.get(&guid).copied().unwrap_or(0))
    }
    fn ride(&mut self, key: u32) -> Result<u32, String> {
        Ok(self.rides.get(&key).copied().unwrap_or(0))
    }
    fn world_byte_cd(&mut self) -> Result<bool, String> {
        Ok(self.byte_cd)
    }
    fn lock_event(&mut self, event: LockEvent) -> Result<(), String> {
        self.events.push(event);
        Ok(())
    }
    fn view_object(&mut self, key: u32) -> Result<Option<ViewObject>, String> {
        Err(format!("view object {key}: these cases replace the state machine"))
    }
    fn screen_point(&mut self, _: [f32; 3]) -> Result<[f32; 2], String> {
        Err("a screen point: these cases replace the state machine".to_string())
    }
    fn lock_machine(
        &mut self,
        weapons: &mut [LockWeapon],
        rows: &mut [(u32, RuntimeHomingWeapon)],
        dt: f32,
        targets: &[TargetRecord],
        _: &mut RayJobs,
    ) -> Result<(), String> {
        assert!(weapons.iter().all(|w| w.row < rows.len()), "every record names a lock row");
        self.machine.push((weapons.to_vec(), dt, targets.to_vec()));
        self.asked_at_machine.push(self.signatures_asked);
        Ok(())
    }
}

/// The calls a case's recording stubs received, from its captured output `output`.
fn calls(v: &Vectors, c: &Case, output: usize) -> Vec<RecordedCall> {
    v.calls(c.index as usize, output).expect("recorded calls")
}

fn floats<const N: usize>(b: &[u8], at: usize) -> [f32; N] {
    std::array::from_fn(|i| f32_at(b, at + 4 * i))
}

fn frame_of(b: &[u8], at: usize) -> WeaponFrame {
    WeaponFrame { pos: floats(b, at), stamp: u32_at(b, at + 12), quat: floats(b, at + 16) }
}

fn put(b: &mut [u8], at: usize, words: &[f32]) {
    for (i, w) in words.iter().enumerate() {
        b[at + 4 * i..at + 4 * i + 4].copy_from_slice(&w.to_le_bytes());
    }
}

/// The record's bytes over `start`: every field but the row pointer `+0x48`.
fn record_bytes(start: &[u8], r: &TargetRecord) -> Vec<u8> {
    let mut b = start.to_vec();
    b[0..4].copy_from_slice(&r.guid.to_le_bytes());
    put(&mut b, 0x04, &r.into_target.pos);
    b[0x10..0x14].copy_from_slice(&r.into_target.stamp.to_le_bytes());
    put(&mut b, 0x14, &r.into_target.quat);
    put(&mut b, 0x24, &r.half);
    put(&mut b, 0x30, &r.local_centre);
    put(&mut b, 0x3C, &r.centre);
    b
}

/// Word-for-word equality. The one allowance: an invalid operation gives `0xFFC00000` on x86 and `0x7FC00000` on the
/// arm64 machine the tests run on, so that pair, that way round, is equal.
fn assert_words(exe: &[u8], port: &[u8], what: &str) {
    assert_eq!(exe.len(), port.len(), "{what}");
    for i in (0..exe.len() / 4 * 4).step_by(4) {
        let (e, p) = (u32_at(exe, i), u32_at(port, i));
        if !(e == 0xFFC0_0000 && p == 0x7FC0_0000) {
            assert_eq!(p, e, "{what} +{i:#x}: port {p:#010x}, exe {e:#010x}");
        }
    }
}

const ROW: TargetRow = TargetRow {
    cache: HomingTargetCache { frame_key: 0x6001, model_key: 0x6002, flags: 0 },
    heat: 0.0,
    radar: 0.0,
    grapple: 0.0,
};

#[test]
fn fn_0052e920_fill_target() {
    let v = load(include_str!("fn_vectors/0052e920.vec"), "0x0052e920");
    let (mut filled, mut refused) = (0, 0);
    for c in &v.cases {
        let rec = input(&v, c, "rec");
        let what = format!("case {}", c.index);
        let mut record = TargetRecord {
            guid: u32_at(rec, 0),
            into_target: frame_of(rec, 4),
            half: floats(rec, 0x24),
            local_centre: floats(rec, 0x30),
            centre: floats(rec, 0x3C),
            row: (u32_at(rec, 0x48) != 0).then_some(ROW),
        };
        let mut host = Fake::default();
        // A buffer a case makes NULL has no bytes: no row, no model record, no box block.
        let (row, model, bounds) = (input(&v, c, "row"), input(&v, c, "model"), input(&v, c, "box"));
        if !row.is_empty() && u32_at(row, 0x1C) != 0 {
            let bounds = (u32_at(model, 0x34) != 0).then(|| [floats(bounds, 0x94), floats(bounds, 0xA0)]);
            host.placed.insert(0x6002, PlacedBox { frame: frame_of(model, 0), bounds });
        }
        if u32_at(input(&v, c, "found"), 0) != 0 {
            let b = input(&v, c, "compound");
            host.compound = Some([floats(b, 0), floats(b, 0x0C)]);
        }
        let got = fill_target(&mut record, &mut host).expect("the port runs");
        assert_eq!(u32::from(got), c.output_u32(0) & 0xFF, "{what}: AL");
        assert_words(&c.outputs[1], &record_bytes(rec, &record), &what);
        let asked: Vec<u32> = calls(&v, c, 2).iter().map(|k| k.args[0].word).collect();
        assert_eq!(host.compound_asked, asked, "{what}: the compound lookups");
        if got {
            filled += 1;
        } else {
            refused += 1;
        }
    }
    assert!(filled > 100 && refused >= 3, "{filled} filled, {refused} refused");
}

/// The box of the block at `+0x34` of a model record buffer; `None` when the case made the record or block NULL.
fn model_record(model: &[u8], boxes: &[u8]) -> Option<PlacedBox> {
    if model.is_empty() {
        return None;
    }
    let bounds = (u32_at(model, 0x34) != 0).then(|| [floats(boxes, 0x94), floats(boxes, 0xA0)]);
    Some(PlacedBox { frame: frame_of(model, 0), bounds })
}

#[test]
fn fn_0052dbf0_collect_targets() {
    let v = load(include_str!("fn_vectors/0052dbf0.vec"), "0x0052dbf0");
    let mut most = 0;
    for c in &v.cases {
        let what = format!("case {}", c.index);
        let rows_bytes = input(&v, c, "rows");
        let mut host = Fake::default();
        let models = [("model", "box"), ("model2", "box2"), ("model", "box")];
        let mut rows = Vec::new();
        for ((slot, guid), (model, boxes)) in [(0usize, 0x11u32), (2, 0x33), (3, 0x44)].into_iter().zip(models) {
            let at = slot * 0x30;
            let cache = HomingTargetCache {
                frame_key: u32_at(rows_bytes, at + 4),
                model_key: u32_at(rows_bytes, at + 0x14),
                flags: rows_bytes[at + 0x20],
            };
            let (heat, radar) = (f32_at(rows_bytes, at + 0x24), f32_at(rows_bytes, at + 0x28));
            rows.push((guid, TargetRow { cache, heat, radar, grapple: f32_at(rows_bytes, at + 0x2C) }));
            if u32_at(rows_bytes, at + 0x0C) != 0 {
                host.frames.push(cache.frame_key);
            }
            if u32_at(rows_bytes, at + 0x1C) != 0 {
                if let Some(p) = model_record(input(&v, c, model), input(&v, c, boxes)) {
                    host.placed.insert(cache.model_key, p);
                }
            }
        }
        let least = [f32_at(input(&v, c, "heat"), 0), f32_at(input(&v, c, "radar"), 0)];
        let mut out = [TargetRecord::default(); 4];
        let count = collect_targets(&rows, least, &mut out, &mut host).expect("the port runs");
        assert_eq!(count as u32, c.output_u32(1), "{what}: count");
        let mut port = vec![0u8; 0x130];
        for (i, r) in out.iter().take(count).enumerate() {
            let exe_row = c.outputs[0][i * 0x4C + 0x48..i * 0x4C + 0x4C].to_vec();
            let mut b = record_bytes(&[0; 0x4C], r);
            b[0x48..0x4C].copy_from_slice(&exe_row);
            port[i * 0x4C..(i + 1) * 0x4C].copy_from_slice(&b);
        }
        assert_words(&c.outputs[0], &port, &what);
        most = most.max(count);
    }
    assert_eq!(most, 3);
}

fn missile(row: RuntimeHomingProjectile, seek: HomingSeek, key: u32) -> MissileRow {
    (key, row, seek)
}

fn blank_missile_row() -> RuntimeHomingProjectile {
    RuntimeHomingProjectile {
        round: 0,
        turn_rate: 0.0,
        radius: 0.0,
        lose_angle: 0.0,
        weapon: 0,
        target: 0,
        part: 0,
        aim: [0.0; 3],
        age: 0.0,
        flags: 0,
    }
}

#[test]
fn fn_0052daa0_collect_seekers() {
    let v = load(include_str!("fn_vectors/0052daa0.vec"), "0x0052daa0");
    let mut most = 0;
    for c in &v.cases {
        let what = format!("case {}", c.index);
        let rows = input(&v, c, "rows");
        let mut host = Fake::default();
        let mut missiles = Vec::new();
        for (slot, key, name) in [(0usize, 0x11u32, "rec1"), (2, 0x33, "rec2"), (3, 0x44, "rec3")] {
            let at = slot * 0x60;
            let seek = HomingSeek { record_key: u32_at(rows, at + 0x14), ..HomingSeek::default() };
            let row = RuntimeHomingProjectile { target: u32_at(rows, at + 0x30), ..blank_missile_row() };
            missiles.push(missile(row, seek, key));
            let rec = input(&v, c, name);
            if u32_at(rows, at + 0x1C) != 0 && !rec.is_empty() {
                host.weapons.insert(
                    seek.record_key,
                    HomingWeaponRecord { kind: u32_at(rec, 0), minimum: f32_at(rec, 4), ..Default::default() },
                );
            }
        }
        let mut least = [f32_at(input(&v, c, "heat"), 0), f32_at(input(&v, c, "radar"), 0)];
        let seekers = collect_seekers(&missiles, &mut least, &mut host).expect("the port runs");
        assert_eq!(seekers.len() as u32, c.output_u32(1), "{what}: count");
        for (i, &at) in seekers.iter().enumerate() {
            assert_eq!(missiles[at].0, u32_at(&c.outputs[0], 8 * i), "{what}: pair {i}");
        }
        assert_eq!(least[0].to_bits(), c.output_u32(2), "{what}: the heat minimum");
        assert_eq!(least[1].to_bits(), c.output_u32(3), "{what}: the radar minimum");
        most = most.max(seekers.len());
    }
    assert_eq!(most, 3);
}

/// The value the case's pool holds for `key`: the lookup's slot for `key & 15`, then the slot's value; 0 for none.
fn pool_value(slots: &[u8], values: &[u8], key: u32) -> u32 {
    let slot = u32_at(slots, 4 * (key as usize & 15)) as i32;
    if slot < 0 {
        return 0;
    }
    assert!(slot < 16, "slot {slot}");
    u32_at(values, 4 * slot as usize)
}

#[test]
fn fn_0052e8c0_player_of() {
    let v = load(include_str!("fn_vectors/0052e8c0.vec"), "0x0052e8c0");
    let mut two_lookups = 0;
    for c in &v.cases {
        let what = format!("case {}", c.index);
        let guid = u32_at(input(&v, c, "guid"), 0);
        let other = u32_at(input(&v, c, "other"), 0);
        let mut host = Fake::default();
        for key in [guid, other] {
            let value = pool_value(input(&v, c, "slots"), input(&v, c, "values"), key);
            host.player_links.insert(key, value);
        }
        host.others.insert(guid, other);
        let got = player_of(guid, &mut host).expect("the port runs");
        assert_eq!(got, c.output_u32(0), "{what}");
        two_lookups += u32::from(calls(&v, c, 1).len() == 3);
    }
    assert!(two_lookups > 0);
}

/// The target record at `at` of a case's records, with its row from `rows` at `row_at`.
fn target_record(records: &[u8], at: usize, rows: &[u8], row_at: usize) -> TargetRecord {
    let row = TargetRow { heat: f32_at(rows, row_at + 0x24), radar: f32_at(rows, row_at + 0x28), ..ROW };
    TargetRecord {
        guid: u32_at(records, at),
        into_target: frame_of(records, at + 4),
        half: floats(records, at + 0x24),
        local_centre: floats(records, at + 0x30),
        centre: floats(records, at + 0x3C),
        row: Some(row),
    }
}

/// The `0x30` request bytes the exe hands `0x00409640` for a submitted request.
fn request_bytes(r: &RayRequest, extra: RaySlotExtra) -> Vec<u8> {
    let mut b = vec![0u8; 0x30];
    put(&mut b, 0x00, &r.from);
    put(&mut b, 0x0C, &r.to);
    b[0x18..0x1C].copy_from_slice(&r.mask.to_le_bytes());
    b[0x1C..0x20].copy_from_slice(&r.ignore.to_le_bytes());
    b[0x20..0x24].copy_from_slice(&extra.second_ignore.to_le_bytes());
    b[0x29] = r.ignore_flag;
    b[0x2A] = u8::from(extra.second_ignore != 0);
    b
}

/// The port's submissions against the exe's recorded calls of `0x00409640` (stack: tag, request, word). Only the bytes
/// the exe writes are compared: `+0x00`–`+0x2A`.
fn assert_submissions(rays: &RayJobs, submits: &[&RecordedCall], what: &str) {
    let port: Vec<(u32, Vec<u8>, u32)> =
        rays.submitted().map(|(r, e)| (r.tag, request_bytes(r, e), e.word)).collect();
    assert_eq!(port.len(), submits.len(), "{what}: rays submitted");
    for ((tag, bytes, word), call) in port.iter().zip(submits) {
        assert_eq!(*tag, call.args[0].word, "{what}: the job tag");
        assert_words(&call.args[1].bytes[..0x24], &bytes[..0x24], &format!("{what}: the request"));
        assert_eq!(call.args[1].bytes[0x28..0x2B], bytes[0x28..0x2B], "{what}: the request's flags");
        assert_eq!(*word, call.args[2].word, "{what}: the slot's word");
    }
}

#[test]
fn fn_0052d350_lock_ray() {
    let v = load(include_str!("fn_vectors/0052d350.vec"), "0x0052d350");
    let (mut cast, mut none) = (0, 0);
    for c in &v.cases {
        let what = format!("case {}", c.index);
        let count = u32_at(input(&v, c, "count"), 0);
        assert!(count <= 3, "{what}: {count} records");
        let (records, rows) = (input(&v, c, "records"), input(&v, c, "rows"));
        let records: Vec<TargetRecord> =
            (0..count as usize).map(|i| target_record(records, i * 0x4C, rows, i * 0x30)).collect();
        let (pos, dir) = (input(&v, c, "pos"), input(&v, c, "dir"));
        let view = SeekView {
            pos: floats(pos, 0),
            dir: floats(dir, 0),
            kind: u32_at(input(&v, c, "kind"), 0),
            quality: f32_at(input(&v, c, "quality"), 0),
            range: f32_at(input(&v, c, "range"), 0),
            angle: f32_at(input(&v, c, "angle"), 0),
        };
        let ignore = u32_at(input(&v, c, "ignore"), 0);
        let mut host = Fake { byte_cd: input(&v, c, "world")[0] != 0, ..Fake::default() };
        let mut rays = RayJobs::default();
        let best = best_target_record(&view, &records, ignore).expect("every record has a row");
        let handle = lock_ray(&view, &records, ignore, &mut rays, &mut host).expect("the port runs");
        let submits = calls(&v, c, 0);
        assert_submissions(&rays, &submits.iter().collect::<Vec<_>>(), &what);
        assert_eq!(handle != 0, c.output_u32(4) != 0, "{what}: a handle");
        // What the exe leaves in its callers' quality, range and angle words.
        let left = best.map_or([view.quality, view.range, view.angle], |b| [b.signature, b.distance, b.cosine]);
        for (i, word) in left.iter().enumerate() {
            let mut port = Vec::new();
            port.extend_from_slice(&word.to_le_bytes());
            assert_words(&c.outputs[1 + i], &port, &format!("{what}: output {i}"));
        }
        if handle != 0 {
            cast += 1;
        } else {
            none += 1;
        }
    }
    assert!(cast > 20 && none > 20, "{cast} cast, {none} without a candidate");
}

fn v3(b: &[u8], at: usize) -> [f32; 3] {
    floats(b, at)
}

fn bytes_of(words: &[f32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

#[test]
fn fn_0052e580_wire_aim() {
    let v = load(include_str!("fn_vectors/0052e580.vec"), "0x0052e580");
    let mut met = 0;
    for c in &v.cases {
        let what = format!("case {}", c.index);
        let (owner, weapon) = (u32_at(input(&v, c, "owner"), 0), u32_at(input(&v, c, "weapon"), 0));
        let record =
            HomingWeaponRecord { range: f32_at(input(&v, c, "record"), 0x0C), ..HomingWeaponRecord::default() };
        let row_bytes = input(&v, c, "row");
        let handle = u32_at(row_bytes, 0x38);
        let mut row = RuntimeHomingWeapon {
            weapon_key: weapon,
            aim: v3(row_bytes, 0x28),
            ray: handle,
            ..RuntimeHomingWeapon::default()
        };
        let slot = input(&v, c, "slot");
        let guid = u32_at(slot, 0x6C);
        let last = RayRequest { to: v3(slot, 0x0C), ..request() };
        let result = Some(hit(0.5, guid, v3(slot, 0x54)));
        let mut rays = flushed(1, vec![(last, RaySlotExtra::default(), result)]);
        let aim = input(&v, c, "aimg");
        let mut host = Fake { aim: (v3(aim, 0), v3(aim, 0x0C)), ..Fake::default() };
        host.holds.insert(weapon, WeaponHold { view: 1, ..WeaponHold::default() });
        host.rides.insert(owner, pool_value(input(&v, c, "slots"), input(&v, c, "values"), owner));
        wire_aim(&record, &mut row, owner, weapon, &mut rays, &mut host).expect("the port runs");
        let calls = calls(&v, c, 0);
        let cast = calls.iter().find(|k| k.stub == "cast").expect("a ray");
        let (r, extra) = rays.submitted().next().expect("a ray submitted");
        assert_eq!(extra, RaySlotExtra::default(), "{what}");
        assert_words(&cast.args[0].bytes, &bytes_of(&r.to), &format!("{what}: to"));
        assert_words(&cast.args[1].bytes, &bytes_of(&r.from), &format!("{what}: from"));
        assert_eq!(cast.args[2].word, r.tag, "{what}: tag");
        assert_eq!(cast.args[3].word, r.mask, "{what}: mask");
        assert_eq!(cast.args[4].word, r.ignore, "{what}: ignore");
        assert_eq!((cast.args[5].word, cast.args[6].word), (u32::from(r.ignore_flag), 0), "{what}: flags");
        assert_eq!(row.ray != 0, u32_at(&c.outputs[1], 0x38) != 0, "{what}: a ray handle");
        assert_words(&c.outputs[1][0x28..0x34], &bytes_of(&row.aim), &format!("{what}: the aim point"));
        met += u32::from(handle == 1 && guid != 0);
    }
    assert!(met > 0);
}

/// The exe's event call against the port's: the name's address, then the words.
fn assert_event(call: &RecordedCall, event: &LockEvent, what: &str) {
    let name = match event.name {
        LockEventName::Clear => 0x00BB_39C4,
        LockEventName::Launched => 0x00BB_39D4,
        LockEventName::Start => 0x00BB_3A10,
        LockEventName::Update => 0x00BB_39FC,
        LockEventName::Reticle => 0x00BB_39E4,
    };
    let exe: Vec<u32> = [0, 1, 2, 3, 4, 7].iter().map(|&i| call.args[i].word).collect();
    assert_eq!(exe, [name, event.owner, event.vehicle, event.weapon, event.ammo, event.player], "{what}: event");
    assert_eq!(call.args[5].word, (-1.0f32).to_bits(), "{what}: percent");
}

#[test]
fn fn_0052e4b0_keep_hold() {
    let v = load(include_str!("fn_vectors/0052e4b0.vec"), "0x0052e4b0");
    let (mut ran, mut told) = (0, 0);
    for c in &v.cases {
        let what = format!("case {}", c.index);
        let rec = input(&v, c, "rec");
        let lock = input(&v, c, "lock");
        let weapon = LockWeapon { owner: u32_at(rec, 4), vehicle: u32_at(rec, 8), ..LockWeapon::default() };
        let mut row = RuntimeHomingWeapon {
            hold_target: u32_at(lock, 0x48),
            hold_time: f32_at(lock, 0x4C),
            notified: u32_at(lock, 0x50),
            ..RuntimeHomingWeapon::default()
        };
        let mut host = Fake::default();
        let held = row.hold_target;
        if u32_at(input(&v, c, "found"), 0) != 0 {
            host.target_rows.insert(held, ROW);
        }
        if !input(&v, c, "trow").is_empty() {
            if let Some(p) = model_record(input(&v, c, "model"), input(&v, c, "box")) {
                host.placed.insert(0x6002, p);
            }
        }
        host.player_links.insert(held, pool_value(input(&v, c, "slots"), input(&v, c, "values"), held));
        let mut rows = [(0x21u32, row)];
        keep_hold(f32_at(input(&v, c, "dt"), 0), &weapon, &mut rows, &mut RayJobs::default(), &mut host)
            .expect("the port runs");
        row = rows[0].1;
        assert_eq!(row.hold_target, u32_at(&c.outputs[1], 0x48), "{what}: the held target");
        assert_words(&c.outputs[1][0x4C..0x50], &row.hold_time.to_le_bytes(), &format!("{what}: the time"));
        assert_eq!(row.notified, u32_at(&c.outputs[1], 0x50), "{what}: told");
        let calls = calls(&v, c, 0);
        let events: Vec<&RecordedCall> = calls.iter().filter(|k| k.stub == "event").collect();
        assert_eq!(events.len(), host.events.len(), "{what}: events");
        for (k, e) in events.iter().zip(&host.events) {
            assert_event(k, e, &what);
            told += 1;
        }
        let machine: Vec<&RecordedCall> = calls.iter().filter(|k| k.stub == "machine").collect();
        assert_eq!(machine.len(), host.machine.len(), "{what}: the state machine");
        for (k, (weapons, dt, targets)) in machine.iter().zip(&host.machine) {
            assert_eq!((weapons.len(), targets.len()), (1, 1), "{what}");
            assert_eq!((k.args[1].word, k.args[3].word), (1, 1), "{what}: counts");
            assert_eq!(dt.to_bits(), k.args[0].word, "{what}: dt");
            assert_eq!((weapons[0].owner, weapons[0].vehicle), (weapon.owner, weapon.vehicle), "{what}");
            let exe = &k.args[2].bytes;
            let mut start = exe.clone();
            start[0x10..0x14].fill(0);
            let port = record_bytes(&start, &targets[0]);
            assert_words(&exe[..0x48], &port[..0x48], &format!("{what}: the target record"));
            ran += 1;
        }
    }
    assert!(ran > 3 && told > 0, "{ran} ran, {told} told");
}

/// A `0x2C` weapon record the port listed against the exe's bytes; `+0x24`, the row's address, is not compared.
fn assert_weapon(exe: &[u8], w: &LockWeapon, what: &str) {
    let mut port = exe.to_vec();
    port[0..4].copy_from_slice(&w.weapon.to_le_bytes());
    port[4..8].copy_from_slice(&w.owner.to_le_bytes());
    port[8..12].copy_from_slice(&w.vehicle.to_le_bytes());
    put(&mut port, 0x0C, &w.pos);
    put(&mut port, 0x18, &w.dir);
    assert_words(&exe[..0x24], &port[..0x24], what);
    assert_eq!(exe[0x28], 0, "{what}: +0x28");
}

#[test]
fn fn_0052d7f0_lock_weapons() {
    let v = load(include_str!("fn_vectors/0052d7f0.vec"), "0x0052d7f0");
    let (mut most, mut wired, mut held, mut shared) = (0, 0, 0, 0);
    for c in &v.cases {
        let what = format!("case {}", c.index);
        let rows_bytes = input(&v, c, "rows");
        let aim = input(&v, c, "aimg");
        let mut pos = [0.0; 3];
        pos[1] = f32_at(aim, 4);
        pos[2] = f32_at(aim, 8);
        let dir = [f32_at(aim, 0x0C), 0.0, f32_at(aim, 0x14)];
        let mut host = Fake { aim: (pos, dir), keyed_aim: true, ..Fake::default() };
        host.answers_520ef0 = u32_at(input(&v, c, "answersg"), 0) != 0;
        host.vehicle = u32_at(input(&v, c, "vehicleg"), 0);
        host.vehicle_locks = u32_at(input(&v, c, "vlocksg"), 0) != 0;
        host.foot_locks = u32_at(input(&v, c, "flocksg"), 0) != 0;
        let (bx, ba, bb) = (input(&v, c, "bx"), input(&v, c, "ba"), input(&v, c, "bb"));
        host.blocked = !bx.is_empty() && u32_at(bx, 0) != 0 && !ba.is_empty() && u32_at(ba, 0x1C) != 0 && bb[0x20] != 0;
        host.target_rows.insert(1, ROW);
        let model = PlacedBox {
            frame: WeaponFrame { quat: [0.0, 0.0, 0.0, 1.0], ..WeaponFrame::default() },
            bounds: Some([[-1.0; 3], [1.0; 3]]),
        };
        host.placed.insert(0x6002, model);
        let health_row = input(&v, c, "hrow");
        let mut rows = Vec::new();
        for (slot, key, wrec, rec) in
            [(0usize, 0x11u32, "w0", "rec1"), (2, 0x33, "w2", "rec2"), (3, 0x44, "w3", "rec3")]
        {
            let at = slot * 0x60;
            let row = RuntimeHomingWeapon {
                record_key: key,
                weapon_key: key,
                missiles: u32_at(rows_bytes, at + 0x34),
                hold_target: u32_at(rows_bytes, at + 0x48),
                hold_time: f32_at(rows_bytes, at + 0x4C),
                ..RuntimeHomingWeapon::default()
            };
            rows.push((key, row));
            let r = input(&v, c, rec);
            if !r.is_empty() {
                let record = HomingWeaponRecord { kind: u32_at(r, 0), minimum: f32_at(r, 4), ..Default::default() };
                host.weapons.insert(key, record);
            }
            let w = input(&v, c, wrec);
            if u32_at(rows_bytes, at + 0x1C) != 0 && !w.is_empty() {
                let hold = WeaponHold {
                    owner: u32_at(w, 0x18),
                    view: u32_at(w, 0x1C),
                    flags: w[0x26],
                    word_28: u32_at(w, 0x28),
                    word_30: u16::from_le_bytes([w[0x30], w[0x31]]),
                };
                host.holds.insert(key, hold);
                if u32_at(input(&v, c, "healthg"), 0) != 0 {
                    host.health.insert(hold.owner, f32_at(health_row, 4));
                }
            }
        }
        let before = rows.clone();
        let mut least = [0.0; 2];
        let mut rays = RayJobs::default();
        let dt = f32_at(input(&v, c, "dt"), 0);
        let listed = lock_weapons(dt, &mut rows, &mut least, &mut rays, &mut host).expect("the port runs");
        assert_eq!(listed.len() as u32, c.output_u32(1), "{what}: count");
        for (i, w) in listed.iter().enumerate() {
            assert_weapon(&c.outputs[0][i * 0x2C..(i + 1) * 0x2C], w, &format!("{what}: weapon {i}"));
        }
        assert_eq!(least[0].to_bits(), c.output_u32(2), "{what}: the heat minimum");
        assert_eq!(least[1].to_bits(), c.output_u32(3), "{what}: the radar minimum");
        let calls = calls(&v, c, 4);
        let wires = calls.iter().filter(|k| k.stub == "wire").count();
        assert_eq!(rays.submitted().count(), wires, "{what}: wire-guided aims");
        // The predicates asked and their words, in the exe's order.
        let exe_asked: Vec<(&str, Vec<u32>)> = calls
            .iter()
            .filter_map(|k| {
                let word = |name: &str| k.args.iter().find(|a| a.name == name).map(|a| a.word).expect("an argument");
                match k.stub.as_str() {
                    "health" => Some(("health", vec![word("key")])),
                    "answers" => Some(("answers", vec![word("owner")])),
                    "vehicle" => Some(("vehicle", vec![word("owner")])),
                    "vlocks" => Some(("vlocks", vec![word("owner"), word("weapon")])),
                    "flocks" => Some(("flocks", vec![word("owner"), word("word"), word("weapon")])),
                    "blocked" => Some(("blocked", vec![word("owner")])),
                    _ => None,
                }
            })
            .collect();
        assert_eq!(host.asked, exe_asked, "{what}: the predicates");
        // The aims taken (`0x0052ED00`, and the wire-guided aim in its place), each by its weapon; the port's view
        // objects are the weapons' keys.
        let aimed: Vec<u32> = calls
            .iter()
            .filter(|k| k.stub == "aim" || k.stub == "wire")
            .map(|k| k.args.iter().find(|a| a.name == "weapon").expect("a weapon").word)
            .collect();
        assert_eq!(host.views, aimed, "{what}: the aims");
        // A wire-guided aim's ray ignores its owner: none rides anything here.
        let owners: Vec<u32> = calls
            .iter()
            .filter(|k| k.stub == "wire")
            .map(|k| k.args.iter().find(|a| a.name == "owner").expect("an owner").word)
            .collect();
        assert_eq!(rays.submitted().map(|(r, _)| r.ignore).collect::<Vec<_>>(), owners, "{what}: the wire owners");
        let holds: Vec<&RecordedCall> = calls.iter().filter(|k| k.stub == "hold").collect();
        let ran: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].1.hold_time != before[i].1.hold_time).collect();
        assert_eq!(holds.len(), ran.len(), "{what}: held weapons");
        assert_eq!(holds.len(), host.machine.len(), "{what}: held weapons");
        for (k, (weapons, _, _)) in holds.iter().zip(&host.machine) {
            assert_weapon(&k.args[1].bytes, &weapons[0], &format!("{what}: a held weapon"));
        }
        most = most.max(listed.len());
        wired += wires;
        held += holds.len();
        shared += usize::from(listed.len() > 1 && listed.iter().all(|w| w.pos == listed[0].pos));
    }
    assert!(most == 3 && wired > 0 && held > 0 && shared > 0, "{most} {wired} {held} {shared}");
}

#[test]
fn fn_0052e1f0_seek_targets() {
    let v = load(include_str!("fn_vectors/0052e1f0.vec"), "0x0052e1f0");
    let (mut taken, mut candidates, mut cast) = (0, 0, 0);
    for c in &v.cases {
        let what = format!("case {}", c.index);
        let mut host = Fake::default();
        let sig = input(&v, c, "sig");
        let mut missiles = Vec::new();
        for (key, row, scene, w) in [(0x4001u32, "row0", "scene0", "w0"), (0x4002, "row1", "scene1", "w1")] {
            let r = input(&v, c, row);
            let seek = HomingSeek {
                record_key: u32_at(r, 0x14),
                candidate: u32_at(r, 0x44),
                timer: f32_at(r, 0x48),
                ray: u32_at(r, 0x50),
            };
            let flight = RuntimeHomingProjectile {
                round: u32_at(r, 0x04),
                lose_angle: f32_at(r, 0x28),
                target: u32_at(r, 0x30),
                ..blank_missile_row()
            };
            host.round_frames.insert(flight.round, frame_of(input(&v, c, scene), 0));
            let w = input(&v, c, w);
            if !w.is_empty() {
                let record = HomingWeaponRecord {
                    kind: u32_at(w, 0),
                    minimum: f32_at(w, 4),
                    range: f32_at(w, 0x0C),
                    lock_time: f32_at(w, 0x10),
                    part: 0,
                    // The seeker pass does not read the cone.
                    cone: 0.0,
                };
                host.weapons.insert(seek.record_key, record);
            }
            if u32_at(input(&v, c, "sigg"), 0) != 0 {
                let target = HomingTarget {
                    heat: f32_at(sig, 0),
                    radar: f32_at(sig, 4),
                    grapple: 0.0,
                    needs_driver: false,
                };
                host.signatures.insert(flight.target, target);
            }
            missiles.push(missile(flight, seek, key));
        }
        let (records, rows) = (input(&v, c, "targets"), input(&v, c, "trows"));
        let targets: Vec<TargetRecord> = (0..2).map(|i| target_record(records, i * 0x4C, rows, i * 0x30)).collect();
        let slot = input(&v, c, "slot");
        let extra = RaySlotExtra { word: u32_at(slot, 0x78), second_ignore: 0 };
        let mut rays = flushed(1, vec![(request(), extra, Some(hit(f32_at(slot, 0x60), 1, [0.0; 3])))]);
        let dt = f32_at(input(&v, c, "dt"), 0);
        let before = missiles.clone();
        seek_targets(dt, &mut missiles, &[0, 1], &targets, &mut rays, &mut host).expect("the port runs");
        for (i, (_, row, seek)) in missiles.iter().enumerate() {
            let exe = &c.outputs[1 + i];
            let what = format!("{what}: missile {i}");
            assert_eq!(row.target, u32_at(exe, 0x30), "{what}: the target");
            assert_eq!(seek.candidate, u32_at(exe, 0x44), "{what}: the candidate");
            assert_words(&exe[0x48..0x4C], &seek.timer.to_le_bytes(), &format!("{what}: the timer"));
            // The exe's handle is the stand-in's word; only whether there is a ray is compared.
            assert_eq!(seek.ray != 0, u32_at(exe, 0x50) != 0, "{what}: the ray");
            taken += u32::from(row.target != before[i].1.target);
            candidates += u32::from(seek.candidate != before[i].2.candidate);
        }
        let calls = calls(&v, c, 0);
        let submits: Vec<&RecordedCall> = calls.iter().filter(|k| k.stub == "submit").collect();
        assert_submissions(&rays, &submits, &what);
        cast += submits.len();
    }
    assert!(taken > 0 && candidates > 1 && cast > 40, "{taken} taken, {candidates} candidates, {cast} rays");
}

/// The pass's order and its conditions, on pools of none or one: the exe's vectors replace its five callees by stand-ins
/// that set the three counts, and the port's world is built to give the same counts.
#[test]
fn fn_0052e730_lock_pass() {
    let v = load(include_str!("fn_vectors/0052e730.vec"), "0x0052e730");
    let (mut compared, mut machines, mut seeks) = (0, 0, 0);
    for c in &v.cases {
        let what = format!("case {}", c.index);
        let word = |name: &str| u32_at(input(&v, c, name), 0);
        let [pw, pm, pt, nw, nm, nt] = ["pw", "pm", "pt", "nw", "nm", "nt"].map(word);
        // A count above its pool's size is no state the callees can be in. That rules a row out only where the exe
        // calls them: with no target row, or neither a weapon nor a missile row, it leaves first (`0x0052E7BB`,
        // `0x0052E7CC`) and the counts are not read.
        let leaves = pt == 0 || (pw == 0 && pm == 0);
        if !leaves && (nw > pw || nm > pm) {
            continue;
        }
        if leaves {
            assert!(calls(&v, c, 0).is_empty(), "{what}: nothing is called");
        }
        let dt = f32_at(input(&v, c, "dt"), 0);
        let mut host = Fake { foot_locks: true, ..Fake::default() };
        let row = RuntimeHomingWeapon { record_key: 0x11, weapon_key: 0x11, ..RuntimeHomingWeapon::default() };
        let mut weapons = vec![(0x11u32, row); usize::from(pw != 0)];
        host.weapons.insert(0x11, HomingWeaponRecord { kind: 1, ..HomingWeaponRecord::default() });
        if nw != 0 {
            host.holds.insert(0x11, WeaponHold { owner: 0x501, word_30: 1, ..WeaponHold::default() });
            host.health.insert(0x501, 100.0);
        }
        let flight = RuntimeHomingProjectile { target: 1, round: 0x4001, ..blank_missile_row() };
        // A ray of another generation, so that a seeker looks even on a tick of no time.
        let seek = HomingSeek { record_key: 0x21, ray: 0x0009_0001, ..HomingSeek::default() };
        let mut missiles = vec![missile(flight, seek, 0x4001); usize::from(pm != 0)];
        if nm != 0 {
            host.weapons.insert(0x21, HomingWeaponRecord { kind: 1, ..HomingWeaponRecord::default() });
        }
        host.signatures.insert(1, HomingTarget { heat: 0.5, radar: 0.5, grapple: 0.0, needs_driver: false });
        host.round_frames.insert(0x4001, WeaponFrame { quat: [0.0, 0.0, 0.0, 1.0], ..WeaponFrame::default() });
        let targets = vec![(1u32, TargetRow { heat: 1000.0, radar: 1000.0, ..ROW }); usize::from(pt != 0)];
        if nt != 0 {
            host.frames.push(0x6001);
            let frame = WeaponFrame { quat: [0.0, 0.0, 0.0, 1.0], ..WeaponFrame::default() };
            host.placed.insert(0x6002, PlacedBox { frame, bounds: Some([[-1.0; 3], [1.0; 3]]) });
        }
        let pools = LockPools { weapons: &mut weapons, missiles: &mut missiles, targets: &targets };
        lock_pass(dt, pools, &mut RayJobs::default(), &mut host).expect("the port runs");
        let calls = calls(&v, c, 0);
        let machine: Vec<&RecordedCall> = calls.iter().filter(|k| k.stub == "machine").collect();
        assert_eq!(host.machine.len(), machine.len(), "{what}: the state machine");
        for (k, (w, port_dt, t)) in machine.iter().zip(&host.machine) {
            assert_eq!(port_dt.to_bits(), k.args[0].word, "{what}: dt");
            assert_eq!((w.len() as u32, t.len() as u32), (k.args[1].word, k.args[3].word), "{what}: counts");
            machines += 1;
        }
        let seekers: u32 = calls.iter().filter(|k| k.stub == "seek").map(|k| k.args[3].word).sum();
        assert_eq!(host.signatures_asked, seekers, "{what}: seekers that looked");
        // The exe's order: the state machine (`0x0052E88B`) before the seekers (`0x0052E8AD`).
        let order: Vec<&str> =
            calls.iter().map(|k| k.stub.as_str()).filter(|s| *s == "machine" || *s == "seek").collect();
        assert!(order == [] as [&str; 0] || order == ["machine", "seek"], "{what}: {order:?}");
        assert!(host.asked_at_machine.iter().all(|&n| n == 0), "{what}: a seeker looked before the state machine");
        seeks += seekers;
        compared += 1;
    }
    assert!(compared == 113 && machines > 3 && seeks > 0, "{compared} {machines} {seeks}");
}

#[test]
fn fn_0052d120_launch_row() {
    let v = load(include_str!("fn_vectors/0052d120.vec"), "0x0052d120");
    let (mut guided, mut wired, mut none, mut told, mut unrun) = (0, 0, 0, 0, 0);
    for c in &v.cases {
        let what = format!("case {}", c.index);
        let [owner, weapon, round] = ["owner", "weapon", "round"].map(|n| u32_at(input(&v, c, n), 0));
        // No lock row (`found` 0): the exe adds nothing, and the port's caller has no row to give.
        if u32_at(input(&v, c, "found"), 0) == 0 {
            assert_eq!(calls(&v, c, 0).len(), 1, "{what}: only the lookup");
            unrun += 1;
            continue;
        }
        let bytes = input(&v, c, "lock");
        let mut lock = RuntimeHomingWeapon {
            record_key: u32_at(bytes, 0x04),
            timer: f32_at(bytes, 0x20),
            target: u32_at(bytes, 0x24),
            aim: v3(bytes, 0x28),
            missiles: u32_at(bytes, 0x34),
            turn_rate: f32_at(bytes, 0x3C),
            radius: f32_at(bytes, 0x40),
            lose_angle: f32_at(bytes, 0x44),
            ..RuntimeHomingWeapon::default()
        };
        let mut host = Fake::default();
        let rec = input(&v, c, "rec");
        let record =
            HomingWeaponRecord { kind: u32_at(rec, 0), part: u32_at(rec, 0x14), ..HomingWeaponRecord::default() };
        host.weapons.insert(lock.record_key, record);
        let (slots, values) = (input(&v, c, "slots"), input(&v, c, "values"));
        let other = u32_at(input(&v, c, "otherg"), 0);
        for key in [lock.target, other] {
            host.player_links.insert(key, pool_value(slots, values, key));
        }
        host.others.insert(lock.target, other);
        host.rides.insert(owner, pool_value(slots, values, owner));
        // The harness's stack is cleared: the words the exe leaves unwritten are 0 here.
        // The words the exe leaves to its stack: the emulator's cleared stack holds zeros.
        let unwritten = UnwrittenRowWords { flags: 0, aim: [0.0; 3], ray: 0 };
        let made = launch_row(owner, weapon, round, &mut lock, unwritten, &mut host)
            .expect("the port runs");
        let calls = calls(&v, c, 0);
        let inserts: Vec<&RecordedCall> = calls.iter().filter(|k| k.stub == "insert").collect();
        assert_eq!(inserts.len(), usize::from(made.is_some()), "{what}: a row");
        if let (Some((row, seek)), Some(insert)) = (made, inserts.first()) {
            assert_eq!(insert.args[0].word, round, "{what}: the key");
            let exe = &insert.args[1].bytes;
            let mut port = exe.clone();
            port[0x04..0x08].copy_from_slice(&row.round.to_le_bytes());
            port[0x14..0x18].copy_from_slice(&seek.record_key.to_le_bytes());
            put(&mut port, 0x20, &[row.turn_rate, row.radius, row.lose_angle]);
            port[0x2C..0x30].copy_from_slice(&row.weapon.to_le_bytes());
            port[0x30..0x34].copy_from_slice(&row.target.to_le_bytes());
            port[0x34..0x38].copy_from_slice(&row.part.to_le_bytes());
            put(&mut port, 0x38, &row.aim);
            port[0x44..0x48].copy_from_slice(&seek.candidate.to_le_bytes());
            put(&mut port, 0x48, &[seek.timer, row.age]);
            port[0x50..0x54].copy_from_slice(&seek.ray.to_le_bytes());
            port[0x54] = row.flags;
            assert_words(exe, &port, &format!("{what}: the row"));
            if row.flags & 0x2 != 0 {
                wired += 1;
            } else {
                guided += 1;
            }
        } else {
            none += 1;
        }
        let out = &c.outputs[1];
        assert_words(&out[0x20..0x24], &lock.timer.to_le_bytes(), &format!("{what}: the lock timer"));
        assert_eq!(lock.target, u32_at(out, 0x24), "{what}: the lock target");
        assert_eq!(lock.missiles, u32_at(out, 0x34), "{what}: the missile count");
        let events: Vec<&RecordedCall> = calls.iter().filter(|k| k.stub == "event").collect();
        assert_eq!(events.len(), host.events.len(), "{what}: events");
        for (k, e) in events.iter().zip(&host.events) {
            assert_event(k, e, &what);
            told += 1;
        }
    }
    assert!(guided > 3 && wired > 3 && none > 3 && told > 3, "{guided} {wired} {none} {told}");
    // One row is the exe without a lock row, which the port's item is not called for.
    assert_eq!(unrun, 1);
}

#[test]
fn fn_0052efc0_clear_ray_word() {
    let v = load(include_str!("fn_vectors/0052efc0.vec"), "0x0052efc0");
    for c in &v.cases {
        let gen = input(&v, c, "gen");
        let generation = u16::from_le_bytes([gen[0], gen[1]]);
        // A u16: at most 65535 empty flushes reach it.
        let rays = ["slot1", "slot2"]
            .map(|name| {
                let slot = input(&v, c, name);
                let extra = RaySlotExtra { word: u32_at(slot, 0x78), second_ignore: 0 };
                (request(), extra, Some(hit(f32_at(slot, 0x60), 1, [0.0; 3])))
            })
            .to_vec();
        let jobs = flushed(generation, rays);
        let got = clear_ray_word(&jobs, u32_at(input(&v, c, "handle"), 0)).expect("a filled slot");
        assert_eq!(got, c.output_u32(0), "case {}", c.index);
    }
}
