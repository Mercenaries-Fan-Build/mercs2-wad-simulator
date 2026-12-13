//! The physics components the owner of a streamed entity is built from, read by field name through
//! each class's `schm`, from the worldentity templates and from the placed entities of a block.
//!
//! - [`PropPhysics`] (`_PropPhysics`, container `0x17BC138`): the row the prop owner's constructor
//!   `0x43CBE0` reads by guid.
//! - [`Buoyancy`] (`Buoyancy`, container `0x17BC5E8`): the five floats the buoyancy action's init
//!   `0x457800` reads by guid (`0x457C8F`).
//! - `PhysicsPropertyGravityScaler` (container `0x17BC0E8`): the one float the common owner setup
//!   `0x431760` reads by guid (`0x4318C4`).
//! - [`BuildingPhysics`] (`_BuildingPhysics`, container `0x17BC408`): the row the static owner's build
//!   slot `0x435E30` reads by guid (`0x435ECA`).
//! - [`Crashable`] (`PhysicsPropertyCrashable`, container `0xDF7408`, several rows a key): the rows the
//!   common owner setup's property writer `0x432060` looks up by guid and row name (`0x649440`).
//! - [`OWNER_COMPONENTS`]: the component classes whose presence gives an entity its owner class.
//!
//! Each of these lookups is `FUN_005857E0`, which falls back to the entity's template
//! (`Transform.Parent`) when the entity has no row of its own. Source: the notes repo's
//! [`havok_contact/n10/buoyancy_action_spec.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/buoyancy_action_spec.md)
//! §3.5 and §3.8.

use std::collections::{BTreeMap, HashMap};

use crate::hash::pandemic_hash_m2;
use crate::schema::FieldValue;
use crate::worldentity::{Payload, WorldEntity};

/// The `_PropPhysics` component class.
pub const PROP_PHYSICS: &str = "_PropPhysics";
/// The `Buoyancy` component class.
pub const BUOYANCY: &str = "Buoyancy";
/// The `PhysicsPropertyGravityScaler` component class.
pub const GRAVITY_SCALER: &str = "PhysicsPropertyGravityScaler";
/// The `PhysicsPropertyFakeContinuous` component class (container `0x17BC048`, one word `TYPE`): the
/// common owner setup's action maker `0x432280` reads it by guid (`0x43228E`); a `TYPE` of 1 gives
/// every link body a fake-continuous action (kind 4, `0x4507E0`), any other value kind 5 (`0x450130`).
pub const FAKE_CONTINUOUS: &str = "PhysicsPropertyFakeContinuous";
/// The `PhysicsDefaultActivator` component class (container `0x17BC4F8`, one byte): the common owner
/// setup `0x431760` reads it by guid (`0x43184E`) and, on a byte other than 0, sets `+0x5A` on every
/// link of the owner.
pub const DEFAULT_ACTIVATOR: &str = "PhysicsDefaultActivator";
/// The `_BuildingPhysics` component class.
pub const BUILDING_PHYSICS: &str = "_BuildingPhysics";
/// The `PhysicsPropertyCrashable` component class.
pub const CRASHABLE: &str = "PhysicsPropertyCrashable";
/// The `PhysicsPropertyUncrushable` component class (container `0x17BC098`): only whether an entity (or its
/// template) carries a row is read, by the owner's vtable `+0xB4` `0x433820` (`0x5857E0` at `0x433835`).
pub const UNCRUSHABLE: &str = "PhysicsPropertyUncrushable";

/// The data classes of the physics components whose Activate builds an owner (the component method
/// vtables from `0xBCC79C`, spec §3.8; each owner constructor reads the row of the class named with a
/// leading underscore where one is listed so).
pub const OWNER_COMPONENTS: [&str; 12] = [
    "_PropPhysics",
    "_BuildingPhysics",
    "_DebrisPhysics",
    "_BoatPhysics",
    "_CarPhysicsV2",
    "_TankPhysics",
    "_HelicopterPhysics",
    "_JetPhysics",
    "_HumanPhysics",
    "Winch",
    "TerrainObject",
    "LowResTerrainObject",
];

/// One `_PropPhysics` row (16 bytes, in stream order).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PropPhysics {
    /// `Mass`: the prop owner's `+0x144`, which CreatePhysics takes as its mass.
    pub mass: f32,
    /// `HasRealPhysics` (an enum word).
    pub has_real_physics: u32,
    pub fake_to_human_mass_ratio: f32,
    pub fake_to_real_mass_ratio: f32,
}

/// One `_BuildingPhysics` row (8 bytes, in stream order).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuildingPhysics {
    /// `DisableCollisionAtFallingSpeed` (`+0x00`).
    pub disable_collision_at_falling_speed: f32,
    /// `UseTerrainLayer` (`+0x04`, an enum word): the static owner's build slot `0x435E30` sets the
    /// layer record's slots `+0x08`..`+0x14` to 1 when it is 1 (`0x435ED3`–`0x435EE4`).
    pub use_terrain_layer: u32,
}

/// One `PhysicsPropertyCrashable` row (12 bytes, in stream order; version 81). A key may carry several, one
/// a body root name.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crashable {
    /// `NAME` (`+0x00`, a hash): the root node name of the bodies the row is for, 0 for the whole entity.
    pub name: u32,
    /// `CrashResistivity` (`+0x04`, an enum word).
    pub resistivity: u32,
    /// `MinMassForCrashing` (`+0x08`).
    pub min_mass_for_crashing: f32,
}

/// One `Buoyancy` row: five floats in stream order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Buoyancy {
    pub buoyancy: f32,
    pub drag: f32,
    pub leak_begin_time: f32,
    pub leak_rate: f32,
    pub titanic_effect: f32,
}

impl Buoyancy {
    /// The row as the action's init takes it: B[0]..B[4].
    pub fn floats(&self) -> [f32; 5] {
        [self.buoyancy, self.drag, self.leak_begin_time, self.leak_rate, self.titanic_effect]
    }
}

/// One record's fields by name.
struct Named<'a> {
    class: &'a str,
    key: u32,
    values: &'a [(u32, FieldValue)],
}

impl Named<'_> {
    fn get(&self, name: &str) -> Result<FieldValue, String> {
        let hash = pandemic_hash_m2(name);
        self.values.iter().find(|(k, _)| *k == hash).map(|(_, v)| *v).ok_or_else(|| format!("{}: key 0x{:08X}: the schema has no field {name}", self.class, self.key))
    }

    fn num(&self, name: &str) -> Result<f32, String> {
        match self.get(name)? {
            FieldValue::F32(v) => Ok(v),
            other => Err(format!("{}: key 0x{:08X}: {name} is {other:?}, not a float", self.class, self.key)),
        }
    }

    fn word(&self, name: &str) -> Result<u32, String> {
        match self.get(name)? {
            FieldValue::U32(v) => Ok(v),
            other => Err(format!("{}: key 0x{:08X}: {name} is {other:?}, not a word", self.class, self.key)),
        }
    }
}

fn prop_physics(f: &Named) -> Result<PropPhysics, String> {
    Ok(PropPhysics { mass: f.num("Mass")?, has_real_physics: f.word("HasRealPhysics")?, fake_to_human_mass_ratio: f.num("FakeToHumanMassRatio")?, fake_to_real_mass_ratio: f.num("FakeToRealMassRatio")? })
}

fn buoyancy(f: &Named) -> Result<Buoyancy, String> {
    Ok(Buoyancy { buoyancy: f.num("Buoyancy")?, drag: f.num("Drag")?, leak_begin_time: f.num("LeakBeginTime")?, leak_rate: f.num("LeakRate")?, titanic_effect: f.num("TitanicEffect")? })
}

fn building_physics(f: &Named) -> Result<BuildingPhysics, String> {
    Ok(BuildingPhysics { disable_collision_at_falling_speed: f.num("DisableCollisionAtFallingSpeed")?, use_terrain_layer: f.word("UseTerrainLayer")? })
}

fn crashable(f: &Named) -> Result<Crashable, String> {
    Ok(Crashable { name: f.word("NAME")?, resistivity: f.word("CrashResistivity")?, min_mass_for_crashing: f.num("MinMassForCrashing")? })
}

fn gravity_scale(f: &Named) -> Result<f32, String> {
    f.num("Scale")
}

fn fake_continuous(f: &Named) -> Result<u32, String> {
    f.word("TYPE")
}

fn default_activate(f: &Named) -> Result<u8, String> {
    match f.get("DefaultActivate")? {
        FieldValue::U8(v) => Ok(v),
        other => Err(format!("{}: key 0x{:08X}: DefaultActivate is {other:?}, not a byte", f.class, f.key)),
    }
}

/// Every placed entity's own row of `class` in a decompressed placement block or a layer container,
/// by entity key, each read by `read`. A malformed block, a group whose data does not divide into
/// records, a field the schema lacks or types otherwise, or a key with two records is an error.
fn placed<T>(block: &[u8], class: &str, read: fn(&Named) -> Result<T, String>) -> Result<HashMap<u32, T>, String> {
    let mut out = HashMap::new();
    for (key, mut rows) in placed_rows(block, class, read)? {
        if rows.len() > 1 {
            return Err(format!("{class}: entity 0x{key:08X} has two records"));
        }
        out.insert(key, rows.remove(0));
    }
    Ok(out)
}

/// Every placed entity's own rows of `class` in a decompressed placement block or a layer container, by entity
/// key, each read by `read`, in data order. A malformed block, a group whose data does not divide into records,
/// or a field the schema lacks or types otherwise is an error.
fn placed_rows<T>(block: &[u8], class: &str, read: fn(&Named) -> Result<T, String>) -> Result<HashMap<u32, Vec<T>>, String> {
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
                let row = read(&Named { class, key: r.entity_key, values: &r.fields })?;
                out.entry(r.entity_key).or_default().push(row);
            }
        }
    }
    Ok(out)
}

/// Every worldentity template's row of `class`, by template key, each read by `read`. A record that
/// is not fixed-size, a field the schema lacks or types otherwise, or a key with two records is an
/// error.
fn templates<T: Copy>(we: &WorldEntity, class: &str, read: fn(&Named) -> Result<T, String>) -> Result<BTreeMap<u32, T>, String> {
    let mut out = BTreeMap::new();
    for (key, rows) in template_rows(we, class, read)? {
        if rows.len() > 1 {
            return Err(format!("{class}: template 0x{key:08X} has two records"));
        }
        out.insert(key, rows[0]);
    }
    Ok(out)
}

/// Every worldentity template's rows of `class`, by template key, each read by `read`, in the records' order. A
/// record that is not fixed-size, or a field the schema lacks or types otherwise, is an error.
fn template_rows<T: Copy>(we: &WorldEntity, class: &str, read: fn(&Named) -> Result<T, String>) -> Result<BTreeMap<u32, Vec<T>>, String> {
    let mut out: BTreeMap<u32, Vec<T>> = BTreeMap::new();
    for c in we.groups_of(class) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{class}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let values = c.schema.read_payload(b);
            for &k in &r.keys {
                let row = read(&Named { class, key: k, values: &values })?;
                out.entry(k).or_default().push(row);
            }
        }
    }
    Ok(out)
}

/// Every placed entity's own `_PropPhysics` row of a block.
pub fn placed_prop_physics(block: &[u8]) -> Result<HashMap<u32, PropPhysics>, String> {
    placed(block, PROP_PHYSICS, prop_physics)
}

/// Every template's `_PropPhysics` row.
pub fn template_prop_physics(we: &WorldEntity) -> Result<BTreeMap<u32, PropPhysics>, String> {
    templates(we, PROP_PHYSICS, prop_physics)
}

/// The `Mass` of every template's `_DebrisPhysics` row (`+0x00`; its `UseCheapPhysics` and `UseLimitedCollision` words
/// have no reader in the port): the debris owner's `+0x140`, which CreatePhysics takes as its mass (`0x00438DF0`).
pub fn template_debris_mass(we: &WorldEntity) -> Result<BTreeMap<u32, f32>, String> {
    templates(we, "_DebrisPhysics", |f| f.num("Mass"))
}

/// Every placed entity's own `Buoyancy` row of a block.
pub fn placed_buoyancy(block: &[u8]) -> Result<HashMap<u32, Buoyancy>, String> {
    placed(block, BUOYANCY, buoyancy)
}

/// Every template's `Buoyancy` row.
pub fn template_buoyancy(we: &WorldEntity) -> Result<BTreeMap<u32, Buoyancy>, String> {
    templates(we, BUOYANCY, buoyancy)
}

/// Every placed entity's own `PhysicsPropertyCrashable` rows of a block, in data order.
pub fn placed_crashable(block: &[u8]) -> Result<HashMap<u32, Vec<Crashable>>, String> {
    placed_rows(block, CRASHABLE, crashable)
}

/// Every template's `PhysicsPropertyCrashable` rows, in the records' order.
pub fn template_crashable(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<Crashable>>, String> {
    template_rows(we, CRASHABLE, crashable)
}

/// Every placed entity's own `_BuildingPhysics` row of a block.
pub fn placed_building_physics(block: &[u8]) -> Result<HashMap<u32, BuildingPhysics>, String> {
    placed(block, BUILDING_PHYSICS, building_physics)
}

/// Every template's `_BuildingPhysics` row.
pub fn template_building_physics(we: &WorldEntity) -> Result<BTreeMap<u32, BuildingPhysics>, String> {
    templates(we, BUILDING_PHYSICS, building_physics)
}

/// Every placed entity's own `PhysicsDefaultActivator` byte of a block.
pub fn placed_default_activator(block: &[u8]) -> Result<HashMap<u32, u8>, String> {
    placed(block, DEFAULT_ACTIVATOR, default_activate)
}

/// Every template's `PhysicsDefaultActivator` byte.
pub fn template_default_activator(we: &WorldEntity) -> Result<BTreeMap<u32, u8>, String> {
    templates(we, DEFAULT_ACTIVATOR, default_activate)
}

/// Every placed entity's own `PhysicsPropertyFakeContinuous` `TYPE` of a block.
pub fn placed_fake_continuous(block: &[u8]) -> Result<HashMap<u32, u32>, String> {
    placed(block, FAKE_CONTINUOUS, fake_continuous)
}

/// Every template's `PhysicsPropertyFakeContinuous` `TYPE`.
pub fn template_fake_continuous(we: &WorldEntity) -> Result<BTreeMap<u32, u32>, String> {
    templates(we, FAKE_CONTINUOUS, fake_continuous)
}

/// Every placed entity's own `PhysicsPropertyGravityScaler` scale of a block.
pub fn placed_gravity_scale(block: &[u8]) -> Result<HashMap<u32, f32>, String> {
    placed(block, GRAVITY_SCALER, gravity_scale)
}

/// Every template's `PhysicsPropertyGravityScaler` scale.
pub fn template_gravity_scale(we: &WorldEntity) -> Result<BTreeMap<u32, f32>, String> {
    templates(we, GRAVITY_SCALER, gravity_scale)
}
