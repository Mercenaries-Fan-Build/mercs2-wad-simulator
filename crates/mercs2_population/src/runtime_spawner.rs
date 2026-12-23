//! The retail runtime spawner — the 148-byte object `FUN_004E2840` builds from a
//! [`SpawnerRecord`] when the record's owner goes live or a tweak turns its group on — and the helpers
//! every family updater shares (`docs/reverse_engineer/population_spawner/shared_helpers.txt`; layout
//! table in [`docs/reverse_engineer/population_spawner_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/population_spawner_code_map.md) §6). Each field names its retail
//! offset; each helper names its function.

use mercs2_core::d3dx;
use mercs2_core::glam::Vec3;
use mercs2_core::random::Lcg;
use mercs2_formats::spawner_record::SpawnerRecord;
use mercs2_physics::hkp::sse::{add, mul, sub};

use crate::adjust::{SpawnerAdjust, ADJUST_GROUPS};

/// `DAT_00B97EEC`: the percent-to-fraction scale init and the overrides apply to chance bytes.
const PERCENT: f32 = 0.01;

/// `SimpleSpawnerStateEnum`.
pub mod state {
    pub const OFF: u8 = 0;
    pub const ON: u8 = 1;
    pub const ACTIVATE_ON_DEATH: u8 = 2;
    pub const ACTIVATE_ON_DAMAGE: u8 = 3;
    pub const ACTIVATE_ON_SEGMENT_DAMAGE: u8 = 4;
    /// `__internal`: no further spawns.
    pub const DONE: u8 = 5;
}

/// `SimpleSpawnerTypeEnum`.
pub mod spawner_type {
    pub const SINGLE: u8 = 0;
    pub const SPEW: u8 = 1;
    pub const ONCE: u8 = 2;
    pub const SQUAD: u8 = 3;
    pub const SEAT: u8 = 4;
    pub const SEAT_ONCE: u8 = 5;
    pub const PARKING_SPACE: u8 = 6;
}

/// `SpawnerRadiusTypeEnum`.
pub mod radius_type {
    pub const HIBERNATION: u8 = 0;
    pub const CAMERA_2D: u8 = 1;
    pub const CAMERA_3D: u8 = 2;
    pub const PLAYER_2D: u8 = 3;
    pub const PLAYER_3D: u8 = 4;
    pub const INVERSE_HIBERNATION_CAMERA_2D: u8 = 5;
    pub const INVERSE_HIBERNATION_CAMERA_3D: u8 = 6;
}

/// `+0x93` flag bits (init `0x4E28E7..0x4E2944`).
pub mod flags {
    pub const IGNORE_MODEL: u8 = 0x01;
    pub const WINDOW: u8 = 0x02;
    /// Set by the unit-slot check once the unit's model type was checked (`0x4E3A5C`).
    pub const MODEL_TYPE_CHECKED: u8 = 0x04;
    pub const TRAFFIC: u8 = 0x08;
    pub const AI_PATROL: u8 = 0x10;
    pub const PATH: u8 = 0x20;
}

/// A door request `FUN_004E11F0` posts while a cycle is about to end (`FUN_004E57D0`, type 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DoorRequest {
    pub owner: u32,
    pub door: u32,
}

/// `0x2A792A6B`: the door value the Window creator writes so window spawners never post door requests.
pub const NO_DOOR: u32 = 0x2A79_2A6B;

/// `[0xB9B980]` = 20.0: `0x4E0EB0` releases a spawner's unit while this is above the spawner's `+0x58`.
const RELEASE_BELOW: f32 = 20.0;

/// The capacity the respawn array's cap word `[0xDCCAF8]` holds in the image.
pub const RESPAWN_CAP: i32 = 0x100;

/// What the unit-side routines of the retail spawner read and call outside the spawner object: the `RuntimeHealth` pool
/// and the rider table, and the callees `mercs2_population` has no port of.
pub trait SpawnerUnits {
    /// `0x5857E0` on the `RuntimeHealth` pool (`ecx` = `0x17BEF78`, `eax` = the handle): the row's `cur` (`+4`), or
    /// `None` when the pool has no row for the handle.
    fn health_cur(&mut self, handle: u32) -> Option<f32>;
    /// `0x648D80` on the rider table (`esi` = `0xDF8458`, `eax` = -1, `[esp]` = the handle), then the two table reads
    /// `[[0xDF844C] + [[0xDF846C] + idx * 4] * 4]`: the unit's seat key; 0 when `0x648D80` answers below 0.
    fn rider_seat(&mut self, handle: u32) -> i32;
    /// `0x535A30` (cdecl seat key): the seat's exit entrance, 0 for none.
    fn exit_entrance(&mut self, seat: i32) -> u32;
    /// `0x4239F0` (`esi` = the record): post the link event. The record's position is the vector `[0x11766F0..F8]`, zero
    /// in the image (INFERRED that nothing writes it: not every place that takes its address is read); its seat words and
    /// its two bytes are 0.
    fn post_link_event(&mut self, kind: u32, object: u32, target: u32);
    /// The virtual `+0x64` (`0x63F7A0`) of the `RtExhaustionCounter` container `0xDF9710`: remove every bag keyed by the
    /// owner.
    fn erase_exhaustion_bags(&mut self, owner: u32);
    /// A callee the port has no code for, with the words it was given (registers and stack, in the order the doc of the
    /// calling function lists them). The default logs it and does nothing else.
    fn unported(&mut self, va: u32, _args: &[u32]) {
        eprintln!("[unported] 0x{va:08X}");
    }
}

/// `[0xBBC7EC]` = 0.25 and `[0xBEAB38]` = 1.4: the x and y of the offset `0x4E0CA0` rotates by the effect transform (its z is
/// 0, `0x4E0D2F`).
const WINDOW_OFFSET: [f32; 3] = [f32::from_bits(0x3E80_0000), f32::from_bits(0x3FB3_3333), 0.0];
/// `[0xB92874]` = 2.0 and `[0xB9B664]` = 1.0 (`0x4E0D50`, `0x4E0DC8`).
const TWO: f32 = 2.0;
const ONE: f32 = 1.0;
/// `0x9620FEB7`: the effect key `0x4E0CA0` hands the hit-effect call `0x497180` (`0x4E0DF4`).
pub const WINDOW_HIT_EFFECT: u32 = 0x9620_FEB7;

/// The transform the wakeup effect plays at (the 0x20-byte block `0x824790` copies or `0x4E3CD0` fills): the position at
/// `+0x00`, a count word at `+0x0C` that `0x4E0CA0` never reads and the rotation quaternion `(x, y, z, w)` at `+0x10`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectTransform {
    pub position: [f32; 3],
    pub rotation: [f32; 4],
}

/// A transform with its `+0x0C` word: every write of a transform stamps it (`0x824790`: `max_u(dst, src) + 1`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StampedTransform {
    pub at: EffectTransform,
    pub serial: u32,
}

impl StampedTransform {
    /// `0x824790` (`eax` = the destination, `ecx` = `self`): the destination after the copy, when its `+0x0C` was `serial`.
    fn copied_over(self, serial: u32) -> StampedTransform {
        StampedTransform { at: self.at, serial: serial.max(self.serial).wrapping_add(1) }
    }
}

/// What `0x4E3CD0` asks of the owner: each method is one callee of the exe function.
pub trait SpawnOwner {
    /// `0x665AF0` (`edi` = the owner, `esi` = the transform): the owner's transform, `None` when it has none.
    fn owner_frame(&mut self, owner: u32) -> Option<StampedTransform>;
    /// `0x6886A0` (`eax` = the owner, `edi` = the matrix, `[esp]` = the hash): the world matrix of the owner's hardpoint
    /// `hash`, `None` when the exe answers 0.
    fn hardpoint_matrix(&mut self, owner: u32, hash: u32) -> Option<[f32; 16]>;
}

/// How `0x4E3CD0` ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SpawnTransform {
    /// `al` = 0, nothing written: the owner has no transform.
    NoOwner,
    /// `al` = 0, the transform written is the owner's: the owner has no hardpoint of the spawner's name.
    NoHardPoint(StampedTransform),
    /// `al` = 1.
    Built(StampedTransform),
}

/// `0x824EF0` / the middle of `0x824C00`: `v` rotated by the normalised quaternion, through
/// `D3DXQuaternionNormalize`, `D3DXMatrixRotationQuaternion` and `D3DXVec3TransformNormal`.
fn rotated(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let m = d3dx::matrix_rotation_quaternion(d3dx::quaternion_normalize(q));
    let matrix = [m[0][0], m[0][1], m[0][2], 0.0, m[1][0], m[1][1], m[1][2], 0.0, m[2][0], m[2][1], m[2][2], 0.0, 0.0, 0.0, 0.0, 1.0];
    d3dx::vec3_transform_normal(v, &matrix)
}

/// `0x824C00` (`edi` = the frame, `[esp+4]` = the local transform): puts the local position and rotation on the frame.
/// The position moves by the local position rotated by the frame's rotation; the rotation becomes the quaternion
/// product in the exe's order of terms (`0x824C88..0x824D68`).
fn compose(frame: &mut EffectTransform, position: [f32; 3], rotation: [f32; 4]) {
    let moved = rotated(frame.rotation, position);
    for (p, m) in frame.position.iter_mut().zip(moved) {
        *p = add(*p, m);
    }
    let [ax, ay, az, aw] = rotation;
    let [bx, by, bz, bw] = frame.rotation;
    // the first operand of each operation is the instruction's destination, whose NaN it keeps
    frame.rotation = [
        add(sub(add(mul(ax, bw), mul(bx, aw)), mul(bz, ay)), mul(az, by)),
        sub(add(add(mul(bz, ax), mul(ay, bw)), mul(by, aw)), mul(az, bx)),
        add(add(sub(mul(bz, aw), mul(by, ax)), mul(ay, bx)), mul(az, bw)),
        sub(sub(sub(mul(bw, aw), mul(bx, ax)), mul(by, ay)), mul(bz, az)),
    ];
}

/// What `0x4E0CA0` asks of the world outside the spawner.
pub trait WakeupEffects: SpawnOwner {
    /// `0x649440` (`eax` = `0xDF8108`, `ecx` = `0x9FA60C2C`, `[esp]` = the owner): whether the pool holds a row for the owner.
    fn window_marker(&mut self, owner: u32) -> bool;
    /// `0x497180` (stdcall: a zero word's address, the position, the normal, [`WINDOW_HIT_EFFECT`], the owner, 0, 0): the hit
    /// effect at a window. Unported: the default logs it.
    fn hit_effect(&mut self, _position: [f32; 3], _normal: [f32; 3], _owner: u32) {
        eprintln!("[unported] 0x00497180");
    }
    /// `0x6746D0` (stdcall: `[0x1176108]`, the effect key, the transform, 0, 0, 0): play `effect` at the transform.
    /// Unported: the default logs it.
    fn spawn_effect(&mut self, _effect: u32, _at: &EffectTransform) {
        eprintln!("[unported] 0x006746D0");
    }
}

/// What `0x4DF5D0` reads of an owner's model and health rows; each method is one callee of the exe function.
pub trait HardpointNodes {
    /// `0x649F00` (`eax` = the owner): the owner's scene-object row `p` (`RuntimeSceneObject` pool `0xDF9CC4`); `Some(head)`
    /// is `[p]`, `None` when there is no row or `[p]` is 0.
    fn scene_head(&mut self, owner: u32) -> Option<u32>;
    /// `[[head + 4] + 0x10]`: the number of posed nodes.
    fn posed_nodes(&mut self, head: u32) -> i32;
    /// `0x423DC0` (`esi` = the ModelName container `0xDF6C08`, `eax` = the owner) then `0x4352B0` (`eax` = its first word):
    /// the owner's model resource's `+0x14` word; `None` when the resource lookup answers 0.
    fn model_kind(&mut self, owner: u32) -> Option<u16>;
    /// `0x470520` (`ecx` = the model, `[esp]` = the hash): the index of the model's node named `hash`, -1 for none.
    fn find_node(&mut self, owner: u32, hash: u32) -> i32;
    /// The model's node `idx` (`[model + 0x60] + 0xB0 * idx`): the word at `+4` as an i16, its parent.
    fn node_parent(&mut self, owner: u32, idx: i32) -> i16;
    /// The word at `+0` of the model's node `idx`: its name hash.
    fn node_hash(&mut self, owner: u32, idx: i32) -> u32;
    /// `0x6657D0` (`eax` = the owner): the owner's `RuntimeNodeHealth` row's first word, `None` for 0 or no row.
    fn node_health(&mut self, owner: u32) -> Option<u32>;
    /// `0x435140` (`ecx` = the node hash, `eax` = `edi` = the row's word): the word its answer points to, `None` for 0.
    fn node_key(&mut self, row: u32, hash: u32) -> Option<u32>;
}

/// `FUN_004DF5D0` (cdecl `owner`, `hash`): the node-health key for the hardpoint node named `hash` of the owner's model
/// (hardpoint family, `docs/reverse_engineer/population_spawner/hardpoint_family.md` section C). 0 when the owner has no
/// scene-object row or model, or the model's `+0x14` word is not 2 or 4; -1 when the model has no such node, the owner
/// has no node-health row, or no ancestor holds a key. The node's parents are followed up while the parent index is at
/// least the posed-node count; then each ancestor's name hash is asked of the node-health row and the first answer's
/// word is returned. The hardpoint node itself is never asked. The exe also sets bit 0 of the static-init byte
/// `[0x198E17C]` on entry, which nothing reads back. A parent index below 0 reached from a negative posed-node count is
/// an error: the exe reads the node record before the array.
pub fn hardpoint_node_key(world: &mut impl HardpointNodes, owner: u32, hash: u32) -> Result<u32, String> {
    let Some(head) = world.scene_head(owner) else { return Ok(0) };
    let Some(kind) = world.model_kind(owner) else { return Ok(0) };
    if kind != 2 && kind != 4 {
        return Ok(0);
    }
    let idx = world.find_node(owner, hash);
    if idx < 0 {
        return Ok(u32::MAX);
    }
    let posed = world.posed_nodes(head);
    let mut idx = idx;
    let mut parent = i32::from(world.node_parent(owner, idx));
    while parent >= posed {
        idx = parent;
        if idx < 0 {
            return Err(format!("0x4DF686: posed-node count {posed} is negative; the exe reads node {idx}'s record before the node array"));
        }
        parent = i32::from(world.node_parent(owner, idx));
    }
    let Some(row) = world.node_health(owner) else { return Ok(u32::MAX) };
    while parent >= 0 {
        let name = world.node_hash(owner, parent);
        if let Some(key) = world.node_key(row, name) {
            return Ok(key);
        }
        parent = i32::from(world.node_parent(owner, parent));
    }
    Ok(u32::MAX)
}

/// The respawn array `[0xDCC6F0 + 4 * i]` with its count `[0xDCCAF4]` and cap `[0xDCCAF8]`: the spawners
/// `0x4E0EB0` queued, each by its identity (the retail word is the spawner's address).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RespawnArray {
    pub items: Vec<u32>,
    pub cap: i32,
}

impl Default for RespawnArray {
    fn default() -> Self {
        RespawnArray { items: Vec::new(), cap: RESPAWN_CAP }
    }
}

/// `[0xDCC6E8]` in the image: the arrays the free list `0xDCC5E0` holds at most.
pub const UNIT_ARRAY_CAP: i32 = 0x40;

/// The free list of 8-slot unit arrays: `[0xDCC5E0 + 4 * i]` with its count `[0xDCC6E4]` and cap `[0xDCC6E8]`.
/// [`RuntimeSpawner::init`] takes an array from its end for a [`flags::PATH`] spawner and
/// [`RuntimeSpawner::release_full`] puts it back. The default is the list the game starts with: `0x248E865..0x248E8AA`
/// pushes the arrays at `0xED3100`, `0xED3120`, .. `0xED38E0` while the count is below the cap, so it is full and the
/// first array taken is the one at `0xED38E0`. The port holds each array's words, all zero at the start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitArrayList {
    pub free: Vec<[u32; 8]>,
    pub cap: i32,
}

impl Default for UnitArrayList {
    fn default() -> Self {
        UnitArrayList { free: vec![[0; 8]; UNIT_ARRAY_CAP as usize], cap: UNIT_ARRAY_CAP }
    }
}

/// One runtime spawner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RuntimeSpawner {
    /// `+0x00`: the record's local position (Window: offset by (0.35, −0.65, 0.25), `0x4E2B71`).
    pub position: [f32; 3],
    /// `+0x10`: the record's local rotation quaternion.
    pub rotation: [f32; 4],
    /// `+0x20`: the record's SpawnerName.
    pub spawner_name: u32,
    /// `+0x24`: the owner.
    pub owner: u32,
    /// `+0x28`: the record's HardPoint.
    pub hard_point: u32,
    /// `+0x2C`: the unit list.
    pub unit_list: u32,
    /// `+0x30`: the record's Door.
    pub door: u32,
    /// `+0x34`: the record's SquadName.
    pub squad_name: u32,
    /// `+0x38`: for a [`flags::PATH`] spawner, the first word of the owner's `Path` row (`0x4E2965..0x4E29B5`); else
    /// 0 (`0x4E295C`).
    pub path: u32,
    /// `+0x3C`: the record's WakeupEffect.
    pub wakeup_effect: u32,
    /// `+0x44`: for a [`flags::PATH`] spawner, the 8-slot unit array taken off the free list, its slots zeroed
    /// (`0x4E2BB8..0x4E2BEE`); `None` for the others and when the list is empty.
    pub unit_array: Option<[u32; 8]>,
    /// `+0x54`: 0 at init (`0x4E2AD3`). The Window updater reads it as the handle of the window prop (INFERRED name).
    pub window_prop: u32,
    /// `+0x40`: the handle of the unit this spawner spawned, 0 for none (0 at init, `0x4E2AD9`). The name is INFERRED from
    /// `0x4E0F50`, which clears it when the unit's health row or seat no longer answers for it.
    pub unit: u32,
    /// `+0x50`: the handle `0x4E0EB0` moved out of [`Self::unit`] before it let the unit go (0 at init, `0x4E2AD6`);
    /// `0x4E2C10` reads it. INFERRED name.
    pub released_unit: u32,
    /// `+0x58`: a float, 0.0 at init (`0x4E2AEE`); `0x4E0EB0` releases a unit while `20.0` (`[0xB9B980]`) is above it.
    /// What it counts is not read.
    pub unit_timer: f32,
    /// `+0x48`: the node-health key — −1 for whole-object health (IgnoreModel and the NoModel/Path
    /// creators); the Window/Hardpoint creators set it from the HardPoint node.
    pub node_key: i32,
    /// `+0x4C`: the seat key, −1 when none.
    pub seat: i32,
    /// `+0x5C`: the spawn-cycle countdown (0 at init: the first spawn waits no cycle).
    pub cycle: f32,
    /// `+0x60`: the one-shot wakeup countdown.
    pub wakeup: f32,
    /// `+0x64` / `+0x68`: the evaluation throttle and the dt accumulated while throttled.
    pub throttle: f32,
    pub throttle_acc: f32,
    /// `+0x6C`: SecondsPerCycle.
    pub seconds_per_cycle: f32,
    /// `+0x70` / `+0x74`.
    pub escape_radius: f32,
    pub active_radius: f32,
    /// `+0x78` / `+0x7C` / `+0x80`: SkipPercentChance / ChanceNotActive / ChanceToDeactivate × 0.01.
    pub skip_chance: f32,
    pub not_active_chance: f32,
    pub deactivate_chance: f32,
    /// `+0x84`: PathSpacing at init (the Window updater reuses it as its arrival ramp).
    pub ramp: f32,
    /// `+0x88`: SpawnerRadiusType.
    pub radius_type: u8,
    /// `+0x89`: [`state`].
    pub state: u8,
    /// `+0x8A`: [`spawner_type`].
    pub spawner_type: u8,
    /// `+0x8B`: SpawnerGroup.
    pub group: u8,
    /// `+0x8D`: PathCount.
    pub path_count: u8,
    /// `+0x8E`: UnitListWeighting (the `FUN_004E4150` switch selector).
    pub weighting: u8,
    /// `+0x8F` / `+0x90`: MaxSkips / MaxNoSkips, clamped to at most 100.
    pub max_skips: i8,
    pub max_no_skips: i8,
    /// `+0x91` / `+0x92`: the skip and no-skip run counters.
    pub skip_run: i8,
    pub no_skip_run: i8,
    /// `+0x93`: [`flags`].
    pub flags: u8,
}

impl RuntimeSpawner {
    /// `FUN_004E2840`: a runtime spawner for `owner` from `record`. Takes exactly one float draw (the
    /// wakeup countdown), as retail does even when both wakeup bytes are 0 (`0x4E2AF3..0x4E2B58`).
    /// `ai_patrol` is whether the owner carries an `AiPatrol` component (container `0x017BC868`); `path` is the first
    /// word of the owner's `Path` row (`0x6496B0` on `0xDF6C88`), 0 when it has none. A [`flags::PATH`] spawner keeps
    /// `path` and takes its unit array from the end of `arrays` (`[0xDCC6E0]`, 0 in the image, when the list is
    /// empty: no array). The exe's writes to the owner's `AiPatrol` row for such a spawner (`0x532DE0`) are not made,
    /// and are reported.
    pub fn init(
        record: &SpawnerRecord,
        owner: u32,
        ai_patrol: bool,
        path: u32,
        arrays: &mut UnitArrayList,
        rng: &mut Lcg,
    ) -> RuntimeSpawner {
        let byte_pct = |b: u8| f32::from(b as i8) * PERCENT;
        let clamp100 = |b: u8| (b as i8).min(100);
        let mut f = 0u8;
        if record.ignore_model != 0 {
            f |= flags::IGNORE_MODEL;
        }
        if record.window_spawner != 0 {
            f |= flags::WINDOW;
        }
        if record.traffic_spawner != 0 {
            f |= flags::TRAFFIC;
        }
        if (record.path_count as i8) > 0 {
            f |= flags::PATH;
        }
        // Path spawners set AiPatrol unconditionally (0x4E29C4); the others when the owner has one.
        if f & flags::PATH != 0 || ai_patrol {
            f |= flags::AI_PATROL;
        }
        let wakeup = f32::from(record.wakeup_fixed_countdown as i8)
            + rng.next_unit() * f32::from(record.wakeup_random_countdown as i8);
        let mut position = record.position;
        if f & flags::WINDOW != 0 {
            position[0] += 0.35;
            position[1] -= 0.65;
            position[2] += 0.25;
        }
        let whole_object = if f & flags::IGNORE_MODEL != 0 { -1 } else { 0 };
        let is_path = f & flags::PATH != 0;
        if is_path {
            // left out: the add or edit of the owner's `AiPatrol` row
            eprintln!("[unported] 0x00532DE0");
        }
        let unit_array = if is_path { arrays.free.pop().map(|_| [0; 8]) } else { None };
        RuntimeSpawner {
            path: if is_path { path } else { 0 },
            unit_array,
            window_prop: 0,
            position,
            rotation: record.rotation,
            spawner_name: record.spawner_name,
            owner,
            hard_point: record.hard_point,
            unit_list: record.unit_list,
            door: record.door,
            squad_name: record.squad_name,
            wakeup_effect: record.wakeup_effect,
            unit: 0,
            released_unit: 0,
            unit_timer: 0.0,
            node_key: whole_object,
            seat: whole_object,
            cycle: 0.0,
            wakeup,
            throttle: 0.0,
            throttle_acc: 0.0,
            seconds_per_cycle: record.seconds_per_cycle,
            escape_radius: record.escape_radius,
            active_radius: record.active_radius,
            skip_chance: byte_pct(record.skip_percent_chance),
            not_active_chance: byte_pct(record.chance_not_active),
            deactivate_chance: byte_pct(record.chance_to_deactivate),
            ramp: record.path_spacing,
            radius_type: record.radius_type as u8,
            state: record.default_state as u8,
            spawner_type: record.spawner_type as u8,
            group: record.group as u8,
            path_count: record.path_count,
            weighting: record.unit_list_weighting as u8,
            max_skips: clamp100(record.max_skips),
            max_no_skips: clamp100(record.max_no_skips),
            skip_run: 0,
            no_skip_run: 0,
            flags: f,
        }
    }

    /// `FUN_004E35B0` / `FUN_004E3630`: apply the owner's stored tweak for this spawner's group (a
    /// group past 7 is untouched).
    pub fn apply_adjust(&mut self, tw: &SpawnerAdjust) {
        let g = self.group as usize;
        if g >= ADJUST_GROUPS {
            return;
        }
        let b = 1u8 << g;
        if tw.state_mask & b != 0 {
            self.state = tw.state[g];
        }
        if tw.chance_not_active_mask & b != 0 {
            self.not_active_chance = f32::from(tw.chance_not_active[g]) * PERCENT;
        }
        if tw.skip_mask & b != 0 {
            self.skip_chance = f32::from(tw.skip[g]) * PERCENT;
        }
        if tw.seconds_per_cycle_mask & b != 0 {
            self.seconds_per_cycle = tw.seconds_per_cycle[g];
        }
        if tw.spawn_list_mask & b != 0 {
            self.unit_list = tw.spawn_list[g];
        }
    }

    /// `FUN_004E0C00`: the evaluation throttle. Returns `true` while throttled (the caller skips this
    /// spawner this frame). On re-arm it takes one float draw, sets the next interval to
    /// `0.1 + 3 U` and folds the accumulated time into `*dt`.
    pub fn throttle(&mut self, dt: &mut f32, rng: &mut Lcg) -> bool {
        if self.throttle > 0.0 {
            self.throttle -= *dt;
            self.throttle_acc += *dt;
            return true;
        }
        self.throttle = 0.1 + 3.0 * rng.next_unit();
        *dt += self.throttle_acc;
        self.throttle_acc = 0.0;
        false
    }

    /// `FUN_004E11F0`: the spawn-cycle countdown. Returns whether the cycle is still running and the
    /// door request posted while it is within 3 s of its end.
    pub fn cycle_countdown(&mut self, dt: f32) -> (bool, Option<DoorRequest>) {
        let mut door = None;
        if self.cycle > 0.0 {
            self.cycle -= dt;
            if self.cycle < 3.0 && self.door != 0 && self.door != NO_DOOR {
                door = Some(DoorRequest { owner: self.owner, door: self.door });
            }
        }
        (self.cycle > 0.0, door)
    }

    /// `FUN_004E2770`: whether this cycle is skipped. Forced skips and spawns by the run limits first;
    /// then, for a skip chance above 0, one float draw `U` and a skip when `U > chance`.
    pub fn skip_roll(&self, rng: &mut Lcg) -> bool {
        if self.max_no_skips > 0 && self.no_skip_run >= self.max_no_skips {
            return true;
        }
        if self.max_skips > 0 && self.skip_run >= self.max_skips {
            return false;
        }
        self.skip_chance > 0.0 && rng.next_unit() > self.skip_chance
    }

    /// `FUN_004E2800`: a skipped cycle.
    pub fn record_skip(&mut self) {
        self.no_skip_run = 0;
        if self.max_skips > 0 {
            self.skip_run = self.skip_run.wrapping_add(1);
        }
    }

    /// `FUN_004E2820`: a spawning cycle.
    pub fn record_spawn(&mut self) {
        self.skip_run = 0;
        if self.max_no_skips > 0 {
            self.no_skip_run = self.no_skip_run.wrapping_add(1);
        }
    }

    /// `FUN_004E26F0`: whether the spawner stops after this spawn (the caller then sets state 5): the
    /// ChanceToDeactivate roll (one draw when the chance is above 0), else Once / SeatOnce.
    pub fn deactivates_after_spawn(&self, rng: &mut Lcg) -> bool {
        if self.deactivate_chance > 0.0 && self.deactivate_chance > rng.next_unit() {
            return true;
        }
        matches!(self.spawner_type, spawner_type::ONCE | spawner_type::SEAT_ONCE)
    }

    /// `FUN_004E0FB0`: whether the spawner is dormant (does not spawn). `health` is the family's health
    /// argument (Window/Hardpoint: the health score; NoModel/Path: 1.0); `owner_health` is the owner's
    /// whole-object `(cur, max)`, if it has one.
    pub fn is_dormant(&self, health: f32, owner_health: Option<(f32, f32)>) -> bool {
        match self.state {
            state::ACTIVATE_ON_DEATH => health > 0.0,
            state::ACTIVATE_ON_DAMAGE => owner_health.is_some_and(|(cur, max)| cur >= max),
            state::ACTIVATE_ON_SEGMENT_DAMAGE => health == 1.0,
            _ => false,
        }
    }

    /// `FUN_004E0F50` (`edi` = the spawner): whether the spawner has no unit. A unit whose `RuntimeHealth` row has
    /// `cur` at or below 0 (a NaN does not count), or whose rider seat is not [`Self::seat`], is dropped from the
    /// spawner first (`+0x40` = 0). Returns `+0x40 == 0` (in `al`).
    pub fn unit_gone(&mut self, units: &mut impl SpawnerUnits) -> bool {
        if self.unit != 0 {
            let dead = units.health_cur(self.unit).is_some_and(|cur| 0.0 >= cur);
            if dead || units.rider_seat(self.unit) != self.seat {
                self.unit = 0;
            }
        }
        self.unit == 0
    }

    /// `FUN_004E2C10` (`edi` = the spawner): when the released unit `+0x50` still rides a seat with an exit entrance,
    /// posts the kind-4 link event `{unit, entrance}` and clears `+0x50`. Otherwise nothing is written.
    pub fn post_released(&mut self, units: &mut impl SpawnerUnits) {
        if self.released_unit == 0 {
            return;
        }
        let seat = units.rider_seat(self.released_unit);
        if seat == 0 {
            return;
        }
        let entrance = units.exit_entrance(seat);
        if entrance == 0 {
            return;
        }
        units.post_link_event(4, self.released_unit, entrance);
        self.released_unit = 0;
    }

    /// `FUN_004E2650` (`esi` = the spawner): the full release. Removes the owner's exhaustion bags, sets the state to
    /// [`state::OFF`]; drops the unit of a spawner that is no [`flags::WINDOW`] one, despawning it (`0x5087E0`) unless
    /// [`flags::TRAFFIC`]; and takes [`Self::unit_array`] off the spawner, after despawning and zeroing its slots unless
    /// [`flags::TRAFFIC`], and puts it on `arrays` while that holds fewer than its cap (a signed test, `0x4E26CE`).
    /// `0x5087E0` is unported and reported.
    pub fn release_full(&mut self, units: &mut impl SpawnerUnits, arrays: &mut UnitArrayList) {
        units.erase_exhaustion_bags(self.owner);
        self.state = state::OFF;
        let despawn = self.flags & flags::TRAFFIC == 0;
        if self.unit != 0 && self.flags & flags::WINDOW == 0 {
            if despawn {
                units.unported(0x5087E0, &[self.unit]);
            }
            self.unit = 0;
        }
        let Some(mut array) = self.unit_array.take() else { return };
        if despawn {
            for slot in array.iter_mut().filter(|s| **s != 0) {
                units.unported(0x5087E0, &[*slot]);
                *slot = 0;
            }
        }
        if (arrays.free.len() as i32) < arrays.cap {
            arrays.free.push(array);
        }
    }

    /// `FUN_004E0EB0` (`eax` = the spawner, `id` its identity): lets the spawner's unit go and queues the spawner in the
    /// respawn array. A spawner with a unit releases it when `20.0` is above [`Self::unit_timer`] or the seat key is
    /// not -1: `+0x50` takes the handle, [`Self::post_released`] runs, `0x5087E0(unit)` (unported, reported) runs unless
    /// [`flags::TRAFFIC`], and `+0x40` is cleared. Then [`Self::release_full`] runs and the spawner is appended to
    /// `respawn` while its count is below the cap. The exe's null spawner returns before any of this; here the spawner is
    /// always there.
    pub fn release_unit(&mut self, id: u32, units: &mut impl SpawnerUnits, respawn: &mut RespawnArray, arrays: &mut UnitArrayList) {
        if self.unit != 0 && (RELEASE_BELOW > self.unit_timer || self.seat != -1) {
            self.released_unit = self.unit;
            self.post_released(units);
            if self.flags & flags::TRAFFIC == 0 {
                units.unported(0x5087E0, &[self.unit]);
            }
            self.unit = 0;
        }
        self.release_full(units, arrays);
        if (respawn.items.len() as i32) < respawn.cap {
            respawn.items.push(id);
        }
    }

    /// `FUN_004E3CD0` (cdecl `out`, the spawner): where the spawner spawns. `serial` is `out`'s `+0x0C` word on entry. A
    /// [`flags::PATH`] spawner takes the owner's transform; an [`flags::IGNORE_MODEL`] one puts its own local transform
    /// on the owner's; any other puts it on the owner's hardpoint [`Self::hard_point`] (`0x8244D0` of its matrix), and
    /// takes the owner's transform, answering 0, when the owner has no such hardpoint. The composed transform starts as
    /// the identity of `0x42C1E0` with the anchor's rotation, takes the local transform (`0x824C00`), then the anchor's
    /// position is added. The exe's null spawner answers 0; here the spawner is always there.
    pub fn spawn_transform(&self, serial: u32, world: &mut impl SpawnOwner) -> SpawnTransform {
        let Some(owner) = world.owner_frame(self.owner) else { return SpawnTransform::NoOwner };
        if self.flags & flags::PATH != 0 {
            return SpawnTransform::Built(owner.copied_over(serial));
        }
        let anchor = if self.flags & flags::IGNORE_MODEL != 0 {
            owner.at
        } else {
            let Some(m) = world.hardpoint_matrix(self.owner, self.hard_point) else {
                return SpawnTransform::NoHardPoint(owner.copied_over(serial));
            };
            EffectTransform { position: [m[12], m[13], m[14]], rotation: d3dx::matrix_to_quaternion(&m) }
        };
        let mut at = EffectTransform { position: [0.0; 3], rotation: anchor.rotation };
        compose(&mut at, self.position, self.rotation);
        for (p, a) in at.position.iter_mut().zip(anchor.position) {
            *p = add(*p, a);
        }
        // `0x42C1E0` and `0x4E3D71` stamp the word once each.
        SpawnTransform::Built(StampedTransform { at, serial: serial.wrapping_add(2) })
    }

    /// `FUN_004E0CA0` (`eax` = the spawner, `ecx` = `transform`): plays the spawner's effects at `transform`. Nothing
    /// happens for a spawner that is neither a [`flags::WINDOW`] one nor has a [`Self::wakeup_effect`]. With no transform
    /// it takes [`Self::spawn_transform`]'s, whether or not that answered 0; for an owner with no transform the exe goes
    /// on with the unwritten stack block, and here nothing plays and the call `0x4E0CD3` is reported. A window spawner whose owner has no marker row ([`WakeupEffects::window_marker`]) plays the hit effect [`WINDOW_HIT_EFFECT`] at the transform's position
    /// moved by `(0.25, 1.4, 0)` rotated by the normalised rotation (`0x824EF0`: `D3DXQuaternionNormalize`,
    /// `D3DXMatrixRotationQuaternion`, `D3DXVec3TransformNormal`), with the forward axis of the raw rotation as its normal
    /// (`2 / |q|²` times `(qy qw + qx qz, qy qz - qx qw, qw² + qz²) - (0, 0, 1)`); then the wakeup effect plays at the
    /// transform when there is one.
    pub fn play_wakeup_effect(&self, transform: Option<&EffectTransform>, world: &mut impl WakeupEffects) {
        let window = self.flags & flags::WINDOW != 0;
        if !window && self.wakeup_effect == 0 {
            return;
        }
        let built;
        let at = match transform {
            Some(at) => at,
            // the block is unwritten stack before the call, so its word starts from no known value
            None => match self.spawn_transform(0, world) {
                // left out: the effects the exe plays with the unwritten block
                SpawnTransform::NoOwner => {
                    eprintln!("[unported] 0x004E0CD3");
                    return;
                }
                SpawnTransform::NoHardPoint(t) | SpawnTransform::Built(t) => {
                    built = t.at;
                    &built
                }
            },
        };
        if window && !world.window_marker(self.owner) {
            let [qx, qy, qz, qw] = at.rotation;
            let offset = rotated(at.rotation, WINDOW_OFFSET);
            let scale = TWO / (qx * qx + qy * qy + qz * qz + qw * qw);
            let (a, b) = (qw * scale, qz * scale);
            let normal = [qy * a + qx * b, qy * b - qx * a, (qw * a + qz * b) - ONE];
            // `0x4E0DDC`, `0x4E0DEE`, `0x4E0E14`: the block's position is the destination of each sum
            let position = [add(at.position[0], offset[0]), add(at.position[1], offset[1]), add(at.position[2], offset[2])];
            world.hit_effect(position, normal, self.owner);
        }
        if self.wakeup_effect != 0 {
            world.spawn_effect(self.wakeup_effect, at);
        }
    }

    /// `FUN_004E38D0`: whether `pos` is in this spawner's active range of the camera anchors
    /// (`cameras`) or the local players (`players`) by SpawnerRadiusType, against ActiveRadius²;
    /// both comparisons inclusive. With no anchors the minimum distance is 0.
    pub fn in_active_range(&self, pos: Vec3, cameras: &[Vec3], players: &[Vec3]) -> bool {
        let r2 = self.active_radius * self.active_radius;
        // FUN_004E38D0's sums (2D at 0x505D20 / 0x505830: dx^2 + dz^2; 3D at 0x505650 and the 0x50D95B body:
        // (dx^2 + dz^2) + dy^2) and its min (`if (new < cur) cur = new`, the first value is the start): a NaN first
        // anchor stays the minimum, where `f32::min` would skip it. An empty list keeps XMM0 = 0.0 (XORPS at 0x4E38EC).
        let min = |anchors: &[Vec3], flat: bool| {
            anchors
                .iter()
                .map(|a| {
                    let d = *a - pos;
                    if flat {
                        d.x * d.x + d.z * d.z
                    } else {
                        d.x * d.x + d.z * d.z + d.y * d.y
                    }
                })
                .reduce(|m, d| if d < m { d } else { m })
                .unwrap_or(0.0)
        };
        match self.radius_type {
            radius_type::HIBERNATION => true,
            radius_type::CAMERA_2D => r2 >= min(cameras, true),
            radius_type::CAMERA_3D => r2 >= min(cameras, false),
            radius_type::PLAYER_2D => r2 >= min(players, true),
            radius_type::PLAYER_3D => r2 >= min(players, false),
            radius_type::INVERSE_HIBERNATION_CAMERA_2D => min(cameras, true) >= r2,
            radius_type::INVERSE_HIBERNATION_CAMERA_3D => min(cameras, false) >= r2,
            _ => r2 >= 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adjust::TweakValues;

    fn guard_tower() -> SpawnerRecord {
        SpawnerRecord {
            position: [1.0, 2.0, 3.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            spawner_name: 0x24CE_BC21,
            hard_point: 0xEBBF_5043,
            door: 0,
            unit_list: 0x8000_B00D,
            squad_name: 0,
            seconds_per_cycle: 10.0,
            escape_radius: 40.0,
            active_radius: 100.0,
            path_spacing: 0.0,
            wakeup_effect: 0,
            unit_list_weighting: 1,
            radius_type: 1,
            default_state: 1,
            spawner_type: 2,
            group: 3,
            skip_percent_chance: 0,
            max_skips: 0,
            max_no_skips: 0,
            chance_not_active: 0,
            chance_to_deactivate: 0,
            wakeup_fixed_countdown: 0,
            wakeup_random_countdown: 0,
            path_count: 0,
            ignore_model: 0,
            window_spawner: 0,
            traffic_spawner: 0,
        }
    }

    /// `0x248E865..0x248E8AA`: the list the game starts with holds 64 zeroed arrays, its cap.
    #[test]
    fn the_array_list_starts_full() {
        let mut arrays = UnitArrayList::default();
        assert_eq!((arrays.free.len(), arrays.cap), (64, 64), "0xED3100..0xED3900 in steps of 0x20");
        assert!(arrays.free.iter().all(|a| *a == [0; 8]));
        let path = SpawnerRecord { path_count: 1, ..guard_tower() };
        let s = RuntimeSpawner::init(&path, 1, false, 0, &mut arrays, &mut Lcg::new(1));
        assert_eq!((s.unit_array, arrays.free.len()), (Some([0; 8]), 63), "a path spawner takes one");
    }

    /// [`RuntimeSpawner::init`] for an owner with no `Path` row and the list the game starts with.
    fn init(record: &SpawnerRecord, owner: u32, ai_patrol: bool, rng: &mut Lcg) -> RuntimeSpawner {
        RuntimeSpawner::init(record, owner, ai_patrol, 0, &mut UnitArrayList::default(), rng)
    }

    #[test]
    fn init_takes_a_path_spawners_array_and_word() {
        let path = SpawnerRecord { path_count: 1, ..guard_tower() };
        let mut arrays = UnitArrayList { free: vec![[7; 8]], cap: UNIT_ARRAY_CAP };
        let s = RuntimeSpawner::init(&path, 1, false, 0x55, &mut arrays, &mut Lcg::new(1));
        assert_eq!((s.path, s.unit_array, s.window_prop), (0x55, Some([0; 8]), 0), "slots zeroed (0x4E2BB8..0x4E2BEE)");
        assert!(arrays.free.is_empty());
        let s = RuntimeSpawner::init(&path, 1, false, 0x55, &mut arrays, &mut Lcg::new(1));
        assert_eq!(s.unit_array, None, "an empty list gives no array");
        arrays.free.push([0; 8]);
        let s = RuntimeSpawner::init(&guard_tower(), 1, false, 0x55, &mut arrays, &mut Lcg::new(1));
        assert_eq!((s.path, s.unit_array, arrays.free.len()), (0, None, 1), "no path: neither");
    }

    #[test]
    fn init_copies_the_record_and_takes_one_draw() {
        let mut rng = Lcg::new(7);
        let mut expect = rng;
        expect.next_unit();
        let s = init(&guard_tower(), 0x0013_C338, false, &mut rng);
        assert_eq!(rng, expect, "exactly one draw");
        assert_eq!((s.owner, s.unit_list, s.group, s.state, s.spawner_type, s.weighting), (0x0013_C338, 0x8000_B00D, 3, 1, 2, 1));
        assert_eq!((s.seconds_per_cycle, s.escape_radius, s.active_radius), (10.0, 40.0, 100.0));
        assert_eq!((s.cycle, s.wakeup, s.node_key, s.seat, s.flags), (0.0, 0.0, 0, 0, 0));
        assert_eq!((s.unit, s.released_unit, s.unit_timer), (0, 0, 0.0), "+0x40, +0x50 and +0x58 start at 0 (0x4E2AD6..0x4E2AEE)");
    }

    #[test]
    fn init_signs_clamps_and_flags() {
        let r = SpawnerRecord {
            skip_percent_chance: 0xF6, // −10 %
            max_skips: 120,
            max_no_skips: 0xFF, // −1: disabled
            wakeup_fixed_countdown: 4,
            wakeup_random_countdown: 0,
            ignore_model: 1,
            window_spawner: 1,
            path_count: 2,
            ..guard_tower()
        };
        let s = init(&r, 1, false, &mut Lcg::new(1));
        assert!((s.skip_chance + 0.1).abs() < 1e-6);
        assert_eq!((s.max_skips, s.max_no_skips), (100, -1));
        assert_eq!(s.wakeup, 4.0);
        assert_eq!(s.flags, flags::IGNORE_MODEL | flags::WINDOW | flags::PATH | flags::AI_PATROL);
        assert_eq!((s.node_key, s.seat), (-1, -1));
        assert_eq!(s.position, [1.35, 1.35, 3.25]);
    }

    #[test]
    fn throttle_rearms_and_folds_the_accumulated_time() {
        let mut rng = Lcg::new(3);
        let mut s = init(&guard_tower(), 1, false, &mut rng);
        let mut dt = 0.5;
        assert!(!s.throttle(&mut dt, &mut rng), "first evaluation runs");
        assert!((0.1..3.1).contains(&s.throttle));
        let mut held = 0.0;
        loop {
            let mut d = 0.05;
            if !s.throttle(&mut d, &mut rng) {
                assert!((d - (held + 0.05)).abs() < 1e-4, "dt carries everything since the last evaluation");
                break;
            }
            held += 0.05;
        }
    }

    #[test]
    fn cycle_countdown_posts_door_requests_near_the_end() {
        let mut s = init(&SpawnerRecord { door: 0x1234, ..guard_tower() }, 9, false, &mut Lcg::new(1));
        assert_eq!(s.cycle_countdown(1.0), (false, None), "cycle 0: not running, no request");
        s.cycle = 5.0;
        assert_eq!(s.cycle_countdown(1.0), (true, None));
        assert_eq!(s.cycle_countdown(1.5), (true, Some(DoorRequest { owner: 9, door: 0x1234 })));
        s.door = NO_DOOR;
        assert_eq!(s.cycle_countdown(1.0), (true, None));
    }

    #[test]
    fn skip_roll_run_limits_and_chance() {
        let mut rng = Lcg::new(5);
        let mut s = init(&guard_tower(), 1, false, &mut rng);
        let before = rng;
        assert!(!s.skip_roll(&mut rng), "chance 0 never skips");
        assert_eq!(rng, before, "and never draws");
        s.max_no_skips = 2;
        s.record_spawn();
        s.record_spawn();
        assert!(s.skip_roll(&mut rng), "forced skip after MaxNoSkips spawns");
        s.record_skip();
        assert_eq!((s.no_skip_run, s.skip_run), (0, 0), "MaxSkips 0 does not count skips");
        s.skip_chance = 1.0;
        assert!(!s.skip_roll(&mut rng), "U > 1.0 never");
    }

    #[test]
    fn deactivation_and_dormancy() {
        let mut rng = Lcg::new(2);
        let mut s = init(&guard_tower(), 1, false, &mut rng);
        assert!(s.deactivates_after_spawn(&mut rng), "Once");
        s.spawner_type = spawner_type::SINGLE;
        assert!(!s.deactivates_after_spawn(&mut rng));
        s.state = state::ACTIVATE_ON_DEATH;
        assert!(s.is_dormant(0.5, None) && !s.is_dormant(0.0, None));
        s.state = state::ACTIVATE_ON_DAMAGE;
        assert!(s.is_dormant(1.0, Some((200.0, 200.0))) && !s.is_dormant(1.0, Some((150.0, 200.0))) && !s.is_dormant(1.0, None));
        s.state = state::ACTIVATE_ON_SEGMENT_DAMAGE;
        assert!(s.is_dormant(1.0, None) && !s.is_dormant(0.9, None));
    }

    #[test]
    fn active_range_by_radius_type() {
        let mut s = init(&guard_tower(), 1, false, &mut Lcg::new(1));
        let cam = [Vec3::new(0.0, 500.0, 90.0)];
        let p = Vec3::ZERO;
        assert!(s.in_active_range(p, &cam, &[]), "Camera2D ignores height: 90 ≤ 100");
        s.radius_type = radius_type::CAMERA_3D;
        assert!(!s.in_active_range(p, &cam, &[]));
        s.radius_type = radius_type::INVERSE_HIBERNATION_CAMERA_3D;
        assert!(s.in_active_range(p, &cam, &[]));
        s.radius_type = radius_type::PLAYER_2D;
        assert!(s.in_active_range(p, &cam, &[]), "no players → distance 0");
        s.radius_type = radius_type::INVERSE_HIBERNATION_CAMERA_2D;
        assert!(!s.in_active_range(p, &[], &[]), "no cameras → 0 ≥ r² is false");
        s.radius_type = radius_type::HIBERNATION;
        assert!(s.in_active_range(p, &[], &[]));
    }

    #[test]
    fn adjust_overrides_the_groups_fields() {
        let mut s = init(&guard_tower(), 1, false, &mut Lcg::new(1));
        let tw = SpawnerAdjust::from_tweak(
            &TweakValues {
                state: Some(0),
                chance_not_active: Some(30.0),
                chance_skip_given: true,
                seconds_per_cycle: Some(20.0),
                spawn_list: Some(0x8000_B001),
            },
            1 << 3,
        );
        s.apply_adjust(&tw);
        assert_eq!((s.state, s.seconds_per_cycle, s.unit_list), (0, 20.0, 0x8000_B001));
        assert!((s.not_active_chance - 0.3).abs() < 1e-6 && (s.skip_chance - 0.3).abs() < 1e-6);
        let mut other = init(&SpawnerRecord { group: 2, ..guard_tower() }, 1, false, &mut Lcg::new(1));
        other.apply_adjust(&tw);
        assert_eq!(other.state, 1, "another group is untouched");
    }
}
