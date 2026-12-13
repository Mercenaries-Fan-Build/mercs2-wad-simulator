//! The component records the exe's bone-controller builder `FUN_00683D70` and the AnimationResponse
//! activation complete `0x668F60` read, from the worldentity templates and from the placed entities of
//! a block. Each is read by schema field-name hash; an entity may carry several records of one class
//! (the UH-1 Huey template has four `Door`s).
//!
//! - [`DoorRecord`] (`Door`, container `0xDF7588`, 40 bytes): one `PgDoorBoneController` (vtable
//!   `0xBCD5B0`, ctor `FUN_00683390`) per record.
//! - [`DoorCouplingRecord`] (`DoorCoupling`, container `0xDF7608`, 16 bytes): the ctor's coupled-door
//!   walk.
//! - [`AnimationResponseRecord`] (`AnimationResponse`, container `0xDF7A88`, 20 bytes): the clip a
//!   message starts (`FUN_00693BB0`).
//!
//! Spec: the notes repo's
//! [`prop_behaviours/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/prop_behaviours/README.md)
//! §2 and [`gates.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/prop_behaviours/gates.md).

use std::collections::{BTreeMap, HashMap};

use crate::hash::pandemic_hash_m2;
use crate::schema::FieldValue;
use crate::worldentity::{Payload, WorldEntity};

/// The `Door` component class.
pub const DOOR: &str = "Door";
/// The `DoorCoupling` component class.
pub const DOOR_COUPLING: &str = "DoorCoupling";
/// The `AnimationResponse` component class.
pub const ANIMATION_RESPONSE: &str = "AnimationResponse";

/// The component classes an entity's `BoneControllerRuntime` is built from, in the order the builder
/// `FUN_00683D70` reads them (`0x683D70..0x685A3E`), followed by the classes whose activation complete
/// builds the runtime without a builder block of their own (`npc_actors/activation.md` §1.1):
///
/// | class | container | builder block |
/// |---|---|---|
/// | `BoneCtrlLookAt` | `0xDF6F08` | vt `0xBCD6D0`, 0x20 B |
/// | `BoneCtrlRotationCopy` | `0xDF6F88` | vt `0xBCD718`, 0x3C B |
/// | `BoneCtrlLocalRotation` | `0xDF7108` | vt `0xBCD640`, 0x48 B |
/// | `BoneCtrlLocalTranslation` | `0xDF7188` | vt `0xBCD688`, 0x48 B |
/// | `BoneCtrlStrapOn` | `0xDF7288` | `FUN_00677420`, 0x15C B |
/// | `BoneCtrlTentacle` | `0xDF7208` | `FUN_00678ED0`, 0x90 B |
/// | `Door` | `0xDF7588` | `FUN_00683390`, 0x4C B |
/// | `BoneCtrlJostle` | `0xDF7308` | `FUN_0068D310` |
/// | `BoneCtrlWind` | `0xDF7388` | `FUN_0067F870`, 0xA0 B |
/// | `_CarPhysicsV2` | `0x17BC278` | vt `0xBCD490`, 0x268 B (`0x685592`) |
/// | `_BoatPhysics` | `0x17BC1D8` | vt `0xBCD4D8`, 0x2C B, when the record's `+0xE0` is not 0 (`0x6857EE`) |
/// | `BoneCtrlPhysicsActor` | `0x17BBFA8` | `FUN_006823F0`, 0x3C B (`FUN_005857E0` lookup at `0x685850`) |
/// | `Rotor` | `0xDF6E88` | vt `0xBCD5F8`, 0x2C B (`0x685921`) |
/// | `BoneCtrlFakeWheel` | `0xDF7008` | 0x34 B |
/// | `Turret` | — | none; activation listener 44 completes with `0x668A30` |
/// | `VehicleAnimationSet` | — | none; activation listener 43 completes with `0x668A30` |
/// | `AnimationResponse` | `0xDF7A88` | none; its complete `0x668F60` adds the animation controller (`FUN_00693BB0`) |
pub const BUILDER_CLASSES: [&str; 17] = [
    "BoneCtrlLookAt",
    "BoneCtrlRotationCopy",
    "BoneCtrlLocalRotation",
    "BoneCtrlLocalTranslation",
    "BoneCtrlStrapOn",
    "BoneCtrlTentacle",
    DOOR,
    "BoneCtrlJostle",
    "BoneCtrlWind",
    "_CarPhysicsV2",
    "_BoatPhysics",
    "BoneCtrlPhysicsActor",
    "Rotor",
    "BoneCtrlFakeWheel",
    "Turret",
    "VehicleAnimationSet",
    ANIMATION_RESPONSE,
];

/// The [`BUILDER_CLASSES`] bits of the component classes `classes` (bit k = `BUILDER_CLASSES[k]`).
pub fn class_mask<'a>(classes: impl Iterator<Item = &'a str>) -> u32 {
    let mut mask = 0;
    for c in classes {
        if let Some(k) = BUILDER_CLASSES.iter().position(|x| *x == c) {
            mask |= 1 << k;
        }
    }
    mask
}

/// The [`BUILDER_CLASSES`] a mask names, in builder order.
pub fn mask_classes(mask: u32) -> Vec<&'static str> {
    BUILDER_CLASSES.iter().enumerate().filter(|(k, _)| mask >> k & 1 == 1).map(|(_, c)| *c).collect()
}

/// Every placed entity's own [`BUILDER_CLASSES`] mask in a decompressed placement block or a layer
/// container, for the entities with any.
pub fn placed_class_masks(block: &[u8]) -> Result<HashMap<u32, u32>, String> {
    let keys = crate::placement::component_keys_of(block, &BUILDER_CLASSES)?;
    let mut out: HashMap<u32, u32> = HashMap::new();
    for (k, set) in keys.iter().enumerate() {
        for &e in set {
            *out.entry(e).or_insert(0) |= 1 << k;
        }
    }
    Ok(out)
}

/// `Door` `+0x24`: a word the builder passes to the ctor as `!= 0` (`FUN_00683D70`, the `FUN_00683390`
/// call), which then posts the door's own open message (`0x6834BC`). Its name is not cracked; the
/// schema names it by this hash only.
pub const DOOR_START_OPEN_FIELD: u32 = 0x6F62_468B;

/// One `Door` record (version 81, 40 bytes), as `FUN_00683D70` passes it to `FUN_00683390`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DoorRecord {
    /// `+0x00` `TYPE`: bit 0 makes a sliding door (`+0x48` bit 0); `0` alone has `OpenAngle` in degrees.
    pub kind: u32,
    /// `+0x04` `NAME`: the door name the open/close messages carry.
    pub name: u32,
    /// `+0x08` `DoorBoneName`: the HIER node it poses.
    pub node: u32,
    /// `+0x0C` `AxisOfRotation` (or of travel for a sliding door).
    pub axis: [f32; 3],
    /// `+0x18` `OpenAngle`: degrees when `kind == 0`, else as stored (metres for a sliding door).
    pub open_angle: f32,
    /// `+0x1C` `TimeToOpen`.
    pub time_to_open: f32,
    /// `+0x20` `TimeToClose`.
    pub time_to_close: f32,
    /// `+0x24` (field [`DOOR_START_OPEN_FIELD`]): non-zero opens the door when it is built.
    pub start_open: u32,
}

/// One `DoorCoupling` record (version 81, 16 bytes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DoorCouplingRecord {
    /// `+0x00` `PrimaryDoorName`.
    pub primary: u32,
    /// `+0x04` `SecondaryDoorName`.
    pub secondary: u32,
    /// `+0x08` `PrimaryCloseDelay`.
    pub primary_close_delay: f32,
    /// `+0x0C` `SecondaryOpenDelay`.
    pub secondary_open_delay: f32,
}

/// One `AnimationResponse` record (version 82, 20 bytes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimationResponseRecord {
    /// `+0x00` `NAME`.
    pub name: u32,
    /// `+0x04` `MessageType`.
    pub message_type: u32,
    /// `+0x08` `Message`: the state or message that starts the clip (`"default"` = `0xBA71C11C` at
    /// activation, `0x668F60`).
    pub message: u32,
    /// `+0x0C` `AnimaitonName` (the schema's spelling): the `animation` asset.
    pub animation: u32,
    /// `+0x10` `Loop` (an enum word).
    pub looped: u32,
}

/// The `BoneCtrlLocalRotation` component class.
pub const LOCAL_ROTATION: &str = "BoneCtrlLocalRotation";

/// One `BoneCtrlLocalRotation` record (version 82, 36 bytes), as `FUN_00683D70` passes it to the
/// controller's ctor (vtable `0xBCD640`, `0x684348..0x6843DC`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalRotationRecord {
    /// `+0x00` `NAME`: the controller's `+0x18`, the word `CtrlRotation` (`0x513C00`) matches against the
    /// `VehiclePart` row's node.
    pub name: u32,
    /// `+0x04` `ControlledBone`: the controller's `+0x1C`, the HIER node its pose turns (`0x67E82A`).
    pub bone: u32,
    /// `+0x08` `LocalAxis`.
    pub axis: [f32; 3],
    /// `+0x14` `RotationSpeed` (radians per second): the controller's `+0x2C`.
    pub speed: f32,
    /// `+0x18` `RotationAcceleration`: the controller's `+0x34`.
    pub acceleration: f32,
    /// `+0x1C` `RotationDeceleration`: the controller's `+0x38`.
    pub deceleration: f32,
    /// `+0x20` `Priority`: the controller's `+0x3C`, answered by slot 7.
    pub priority: u32,
}

/// The records one entity's bone controllers and clip responses are built from: per class, the
/// entity's own records when it has any, else its template's. That is what the builder's iterator
/// `FUN_006499F0(container, 1, 1)` yields. PROVEN for `Door` by the NG capture: spotlight
/// `0x000CC784` carries its own 45-degree Door and its runtime holds that one Door, not the
/// template's 60-degree one beside it. INFERRED for the other classes, which use the same iterator.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EntityRecords {
    /// The [`BUILDER_CLASSES`] the entity or its template carries a record of ([`class_mask`]).
    pub classes: u32,
    pub doors: Vec<DoorRecord>,
    pub door_couplings: Vec<DoorCouplingRecord>,
    pub animation_responses: Vec<AnimationResponseRecord>,
    pub local_rotations: Vec<LocalRotationRecord>,
}

impl EntityRecords {
    /// Whether the entity or its template carries a record of `class` (one of [`BUILDER_CLASSES`]).
    pub fn carries(&self, class: &str) -> bool {
        class_mask(std::iter::once(class)) & self.classes != 0
    }
}

/// An entity's own records of one block, per class; `None` for a class it carries none of.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OwnRecords {
    /// The [`BUILDER_CLASSES`] the entity carries a record of itself.
    pub classes: u32,
    pub doors: Option<Vec<DoorRecord>>,
    pub door_couplings: Option<Vec<DoorCouplingRecord>>,
    pub animation_responses: Option<Vec<AnimationResponseRecord>>,
    pub local_rotations: Option<Vec<LocalRotationRecord>>,
}

impl OwnRecords {
    /// Whether the entity carries none of the classes.
    pub fn is_empty(&self) -> bool {
        self.classes == 0 && self.doors.is_none() && self.door_couplings.is_none() && self.animation_responses.is_none() && self.local_rotations.is_none()
    }

    /// Own records over a template's ([`EntityRecords`]); the classes of both.
    pub fn over(
        &self,
        classes: u32,
        doors: Option<&Vec<DoorRecord>>,
        door_couplings: Option<&Vec<DoorCouplingRecord>>,
        animation_responses: Option<&Vec<AnimationResponseRecord>>,
        local_rotations: Option<&Vec<LocalRotationRecord>>,
    ) -> EntityRecords {
        EntityRecords {
            classes: self.classes | classes,
            doors: self.doors.clone().or_else(|| doors.cloned()).unwrap_or_default(),
            door_couplings: self.door_couplings.clone().or_else(|| door_couplings.cloned()).unwrap_or_default(),
            animation_responses: self.animation_responses.clone().or_else(|| animation_responses.cloned()).unwrap_or_default(),
            local_rotations: self.local_rotations.clone().or_else(|| local_rotations.cloned()).unwrap_or_default(),
        }
    }
}

/// Every placed entity's own records of a block, by entity key (only entities with any).
pub fn placed_own_records(block: &[u8]) -> Result<HashMap<u32, OwnRecords>, String> {
    let mut out: HashMap<u32, OwnRecords> = HashMap::new();
    for (k, mask) in placed_class_masks(block)? {
        out.entry(k).or_default().classes = mask;
    }
    for (k, v) in placed_doors(block)? {
        out.entry(k).or_default().doors = Some(v);
    }
    for (k, v) in placed_door_couplings(block)? {
        out.entry(k).or_default().door_couplings = Some(v);
    }
    for (k, v) in placed_animation_responses(block)? {
        out.entry(k).or_default().animation_responses = Some(v);
    }
    for (k, v) in placed_local_rotations(block)? {
        out.entry(k).or_default().local_rotations = Some(v);
    }
    Ok(out)
}

/// `pandemic_hash_m2("default")`: the `Message` an AnimationResponse starts at activation (`0x668F60`).
pub const MESSAGE_DEFAULT: u32 = 0xBA71_C11C;

/// One record's fields by name hash.
struct Fields<'a> {
    class: &'a str,
    key: u32,
    values: &'a [(u32, FieldValue)],
}

impl Fields<'_> {
    fn get(&self, hash: u32, name: &str) -> Result<FieldValue, String> {
        self.values.iter().find(|(k, _)| *k == hash).map(|(_, v)| *v).ok_or_else(|| format!("{}: key 0x{:08X}: the schema has no field {name}", self.class, self.key))
    }
    fn word(&self, name: &str) -> Result<u32, String> {
        self.word_hash(pandemic_hash_m2(name), name)
    }
    fn word_hash(&self, hash: u32, name: &str) -> Result<u32, String> {
        match self.get(hash, name)? {
            FieldValue::U32(v) => Ok(v),
            other => Err(format!("{}: key 0x{:08X}: {name} is {other:?}, not a word", self.class, self.key)),
        }
    }
    fn num(&self, name: &str) -> Result<f32, String> {
        match self.get(pandemic_hash_m2(name), name)? {
            FieldValue::F32(v) => Ok(v),
            other => Err(format!("{}: key 0x{:08X}: {name} is {other:?}, not a float", self.class, self.key)),
        }
    }
    fn vec3(&self, name: &str) -> Result<[f32; 3], String> {
        match self.get(pandemic_hash_m2(name), name)? {
            FieldValue::Vec3(v) => Ok(v),
            other => Err(format!("{}: key 0x{:08X}: {name} is {other:?}, not a vector", self.class, self.key)),
        }
    }
}

fn door(f: &Fields) -> Result<DoorRecord, String> {
    Ok(DoorRecord {
        kind: f.word("TYPE")?,
        name: f.word("NAME")?,
        node: f.word("DoorBoneName")?,
        axis: f.vec3("AxisOfRotation")?,
        open_angle: f.num("OpenAngle")?,
        time_to_open: f.num("TimeToOpen")?,
        time_to_close: f.num("TimeToClose")?,
        start_open: f.word_hash(DOOR_START_OPEN_FIELD, "+0x24 (0x6F62468B)")?,
    })
}

fn door_coupling(f: &Fields) -> Result<DoorCouplingRecord, String> {
    Ok(DoorCouplingRecord {
        primary: f.word("PrimaryDoorName")?,
        secondary: f.word("SecondaryDoorName")?,
        primary_close_delay: f.num("PrimaryCloseDelay")?,
        secondary_open_delay: f.num("SecondaryOpenDelay")?,
    })
}

fn animation_response(f: &Fields) -> Result<AnimationResponseRecord, String> {
    Ok(AnimationResponseRecord {
        name: f.word("NAME")?,
        message_type: f.word("MessageType")?,
        message: f.word("Message")?,
        animation: f.word("AnimaitonName")?,
        looped: f.word("Loop")?,
    })
}

fn local_rotation(f: &Fields) -> Result<LocalRotationRecord, String> {
    Ok(LocalRotationRecord {
        name: f.word("NAME")?,
        bone: f.word("ControlledBone")?,
        axis: f.vec3("LocalAxis")?,
        speed: f.num("RotationSpeed")?,
        acceleration: f.num("RotationAcceleration")?,
        deceleration: f.num("RotationDeceleration")?,
        priority: f.word("Priority")?,
    })
}

/// Every template's records of `class`, by template key, in container order.
fn templates<T>(we: &WorldEntity, class: &str, read: fn(&Fields) -> Result<T, String>) -> Result<BTreeMap<u32, Vec<T>>, String>
where
    T: Copy,
{
    let mut out: BTreeMap<u32, Vec<T>> = BTreeMap::new();
    for c in we.groups_of(class) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{class}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let values = c.schema.read_payload(b);
            for &k in &r.keys {
                out.entry(k).or_default().push(read(&Fields { class, key: k, values: &values })?);
            }
        }
    }
    Ok(out)
}

/// Every placed entity's own records of `class` in a decompressed placement block or a layer
/// container, by entity key, in data order.
fn placed<T>(block: &[u8], class: &str, read: fn(&Fields) -> Result<T, String>) -> Result<HashMap<u32, Vec<T>>, String> {
    let (containers, issues) = crate::ucfx::placement_containers(block, class);
    if !issues.is_empty() {
        return Err(format!("{class}: the UCFX walk reported {issues:?}"));
    }
    let mut out: HashMap<u32, Vec<T>> = HashMap::new();
    for c in &containers {
        for g in crate::schema::parse_comp_groups(c) {
            if g.name.as_deref() != Some(class) {
                continue;
            }
            let schema = g.schema().ok_or_else(|| format!("{class}: a COMP group has no readable schm"))?;
            let Some(data) = g.data.as_deref() else { continue };
            let recs = schema.deserialize_records(data).ok_or_else(|| format!("{class}: {} data bytes do not divide into {}-byte records", data.len(), schema.record_stride()))?;
            for r in recs {
                out.entry(r.entity_key).or_default().push(read(&Fields { class, key: r.entity_key, values: &r.fields })?);
            }
        }
    }
    Ok(out)
}

/// Every template's `Door` records.
pub fn template_doors(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<DoorRecord>>, String> {
    templates(we, DOOR, door)
}

/// Every placed entity's own `Door` records of a block.
pub fn placed_doors(block: &[u8]) -> Result<HashMap<u32, Vec<DoorRecord>>, String> {
    placed(block, DOOR, door)
}

/// Every template's `DoorCoupling` records.
pub fn template_door_couplings(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<DoorCouplingRecord>>, String> {
    templates(we, DOOR_COUPLING, door_coupling)
}

/// Every placed entity's own `DoorCoupling` records of a block.
pub fn placed_door_couplings(block: &[u8]) -> Result<HashMap<u32, Vec<DoorCouplingRecord>>, String> {
    placed(block, DOOR_COUPLING, door_coupling)
}

/// Every template's `AnimationResponse` records.
pub fn template_animation_responses(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<AnimationResponseRecord>>, String> {
    templates(we, ANIMATION_RESPONSE, animation_response)
}

/// Every placed entity's own `AnimationResponse` records of a block.
pub fn placed_animation_responses(block: &[u8]) -> Result<HashMap<u32, Vec<AnimationResponseRecord>>, String> {
    placed(block, ANIMATION_RESPONSE, animation_response)
}

/// Every template's `BoneCtrlLocalRotation` records.
pub fn template_local_rotations(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<LocalRotationRecord>>, String> {
    templates(we, LOCAL_ROTATION, local_rotation)
}

/// Every placed entity's own `BoneCtrlLocalRotation` records of a block.
pub fn placed_local_rotations(block: &[u8]) -> Result<HashMap<u32, Vec<LocalRotationRecord>>, String> {
    placed(block, LOCAL_ROTATION, local_rotation)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The schema names the decoders look up are the ones the retail `schm` carries
    /// (`mercs2_probe we-template --class Door|DoorCoupling|AnimationResponse`).
    #[test]
    fn field_names_hash_to_the_retail_schema() {
        for (name, hash) in [
            ("TYPE", 0x28E1_0525u32),
            ("NAME", 0x1DE5_C824),
            ("DoorBoneName", 0x2CC9_3C3E),
            ("AxisOfRotation", 0x135D_3F8F),
            ("OpenAngle", 0x1D5E_F36A),
            ("TimeToOpen", 0x7F16_D9E1),
            ("TimeToClose", 0x2C52_A0E3),
            ("PrimaryDoorName", 0xB2BB_2364),
            ("SecondaryDoorName", 0xFA43_469C),
            ("PrimaryCloseDelay", 0xF582_91A4),
            ("SecondaryOpenDelay", 0x5B10_525E),
            ("MessageType", 0xF3DB_B1B2),
            ("Message", 0xF703_DC4A),
            ("AnimaitonName", 0x1567_C45A),
            ("Loop", 0xA0AE_BE53),
            ("ControlledBone", 0x7103_ABF5),
            ("LocalAxis", 0xB8AD_35F9),
            ("RotationSpeed", 0x4D2D_FFB0),
            ("RotationAcceleration", 0xCA44_FFB3),
            ("RotationDeceleration", 0x3447_372E),
            ("Priority", 0x8751_9019),
            ("default", MESSAGE_DEFAULT),
        ] {
            assert_eq!(pandemic_hash_m2(name), hash, "{name}");
        }
    }
}
