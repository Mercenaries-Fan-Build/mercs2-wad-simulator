//! Template component loaders: the functions registered per component class (the table at `0x651600..0x6546xx`,
//! class name hash + function) that read a class's named fields through the field readers `FUN_00656210` (int),
//! `FUN_00656320` (float), `FUN_00656720` (enum), `FUN_00656890` (bit field) and `FUN_00656610` (three floats), then
//! seek back to the record
//! (`base 0xEDC6C8 + 0xEDBABC`) and insert the record into the class's container: `FUN_0064A600` (keyed by the entity
//! alone) or `FUN_00649180` (a multi-row container keyed by the entity and one of the record's own words).
//!
//! A [`Loader`] is one such function: the fields it reads in order with their defaults, the record words it builds,
//! and where it stores them. [`Loader::load`] reads through a [`FieldReader`] (the readers' seam) and returns what the
//! exe passes to the container; [`Loader::after_insert`] is what the loader does after the insert. Every loader returns
//! [`LOADED`].

use crate::template_records::{Call, State, POOL_COUNTER_AT, POOL_ID_BELOW};

/// What every loader returns in `eax`.
pub const LOADED: u32 = 1;

/// What one named-field read asks of the reader.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// `FUN_00656210(default)`.
    Int(i32),
    /// `FUN_00656320(default)`.
    Float(f32),
    /// `FUN_00656720(table, default)`: `default` is the name of the table's entry the field takes when absent.
    Enum { table: &'static str, default: Option<&'static str> },
    /// `FUN_00656890(default)`: one bit of the field's word.
    Bit(i32),
    /// `FUN_00656610(default)`: three floats. A null default pointer answers zeros.
    Vec3([f32; 3]),
}

/// One field a loader reads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Field {
    pub name: &'static str,
    pub kind: Kind,
}

/// One 32-bit word of the record the loader builds on its stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Word {
    /// The value the loader read at this index of its fields.
    Field(usize),
    /// One axis (0, 1, 2) of the vector read at this index of its fields.
    Axis(usize, usize),
    /// A stack word the loader never writes.
    Unwritten,
    /// A stack word the loader clears bit 0 of (`and [esp+..], 0xFFFFFFFE`) and otherwise never writes.
    Bit0Cleared,
    /// A stack word whose bit 0 the loader replaces with bit 0 of the field's value (`xor/and 1/xor`) and otherwise never writes.
    Bit0Of(usize),
}

/// Where the loader's record goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Store {
    /// `FUN_0064A600` with `edi` = the container at this address: the entity alone is the key.
    Entity { container: u32 },
    /// `FUN_00649180(container, entity, 0, key, record)`: `key` is the value read at this index of the fields.
    Keyed { container: u32, key_field: usize },
}

/// A loader function of the exe.
#[derive(Clone, Copy, Debug)]
pub struct Loader {
    /// The function's address.
    pub va: u32,
    /// The component class that registers it.
    pub class: &'static str,
    pub fields: &'static [Field],
    pub record: &'static [Word],
    pub store: Store,
}

/// The field readers of the exe, as a loader sees them. Each reads the named field of the class's field table
/// (an absent field answers its default) and seeks the stream to the field's offset first.
pub trait FieldReader {
    /// `FUN_00656210`.
    fn int(&mut self, name: &str, default: i32) -> i32;
    /// `FUN_00656320`.
    fn float(&mut self, name: &str, default: f32) -> f32;
    /// `FUN_00656720`.
    fn enumeration(&mut self, name: &str, table: &str, default: Option<&str>) -> u32;
    /// `FUN_00656890`.
    fn bit(&mut self, name: &str, default: i32) -> i32;
    /// `FUN_00656610`: a field whose table entry has type 10 is read; any other, or none, answers the default without a
    /// seek.
    fn vec3(&mut self, name: &str, default: [f32; 3]) -> [f32; 3];
    /// The seek every loader ends its reads with: to `0xEDC6C8 + 0xEDBABC`, the start of the record.
    fn seek_record(&mut self);
}

/// One word of a record as the loader leaves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cell {
    /// The word is this value.
    Set(u32),
    /// The loader never writes the word: it is whatever the stack held.
    Unwritten,
    /// Only bit 0 is the loader's: clear.
    ClearBit0,
    /// Only bit 0 is the loader's: this value.
    Bit0(bool),
}

/// What a loader hands the container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loaded {
    pub container: u32,
    pub entity: u32,
    /// The key word of a [`Store::Keyed`] insert.
    pub key: Option<u32>,
    /// The record's words.
    pub record: Vec<Cell>,
}

impl Loader {
    /// Run the loader for `entity`: every field in order, the seek back to the record, and the record words.
    pub fn load(&self, entity: u32, reader: &mut dyn FieldReader) -> Loaded {
        let mut values = Vec::with_capacity(self.fields.len());
        for f in self.fields {
            let word = |w: u32| [w, 0, 0];
            values.push(match f.kind {
                Kind::Int(d) => word(reader.int(f.name, d) as u32),
                Kind::Float(d) => word(reader.float(f.name, d).to_bits()),
                Kind::Enum { table, default } => word(reader.enumeration(f.name, table, default)),
                Kind::Bit(d) => word(reader.bit(f.name, d) as u32),
                Kind::Vec3(d) => reader.vec3(f.name, d).map(f32::to_bits),
            });
        }
        reader.seek_record();
        let record = self
            .record
            .iter()
            .map(|w| match *w {
                Word::Field(i) => Cell::Set(values[i][0]),
                Word::Axis(i, axis) => Cell::Set(values[i][axis]),
                Word::Unwritten => Cell::Unwritten,
                Word::Bit0Cleared => Cell::ClearBit0,
                Word::Bit0Of(i) => Cell::Bit0(values[i][0] & 1 != 0),
            })
            .collect();
        let (container, key) = match self.store {
            Store::Entity { container } => (container, None),
            Store::Keyed { container, key_field } => (container, Some(values[key_field][0])),
        };
        Loaded { container, entity, key, record }
    }

    /// What the loader does once its insert has returned. After `FUN_0064A600`, when the insert added a key
    /// ([`State::grew`]: the container's count word at `+0x04` changed): one is added to the container's counter at
    /// `+0x30`, and, when `DAT_00CFB58A` is set, `FUN_00665590(entity, (short) word at container - 0x14)` is called.
    /// A replaced key, and every `FUN_00649180` loader, does neither. The calls are returned for the caller to make.
    pub fn after_insert(&self, entity: u32, state: State) -> Vec<Call> {
        let mut calls = Vec::new();
        if let Store::Entity { container } = self.store {
            if state.grew {
                calls.push(Call::Count { at: container + POOL_COUNTER_AT });
                if state.notify {
                    calls.push(Call::Notify { key: entity, id_at: container - POOL_ID_BELOW });
                }
            }
        }
        calls
    }
}

const fn int(name: &'static str, default: i32) -> Field {
    Field { name, kind: Kind::Int(default) }
}

const fn float(name: &'static str, default: f32) -> Field {
    Field { name, kind: Kind::Float(default) }
}

const fn enumeration(name: &'static str, table: &'static str) -> Field {
    Field { name, kind: Kind::Enum { table, default: None } }
}

const fn boolean(name: &'static str, default: &'static str) -> Field {
    Field { name, kind: Kind::Enum { table: "BoolEnum", default: Some(default) } }
}

const fn vec3(name: &'static str, default: [f32; 3]) -> Field {
    Field { name, kind: Kind::Vec3(default) }
}

/// An `eScreenEffect<N>Type` field: table `ScreenEffectType`, default the entry named at `0xBCB9D0`.
const fn screen_effect(name: &'static str) -> Field {
    Field { name, kind: Kind::Enum { table: "ScreenEffectType", default: Some("SCREEN_EFFECT_ADDITIVE") } }
}

/// An `AmbientEffect<N>Type` field: table `AmbientEffectType`, default the entry named at `0xBC7610`.
const fn ambient_effect(name: &'static str) -> Field {
    Field { name, kind: Kind::Enum { table: "AmbientEffectType", default: Some("AMBIENT_EFFECT_TOP") } }
}

/// The record that holds field `i` at word `i`.
const fn in_order<const N: usize>() -> [Word; N] {
    let mut words = [Word::Field(0); N];
    let mut i = 0;
    while i < N {
        words[i] = Word::Field(i);
        i += 1;
    }
    words
}

/// `0x0065ECB0`, class `ControllerPlayer`: `TimeForAimState` (default the float at `0xB92874`, 2.0), `DamageJitterModifier`
/// (1.0), `BrawnModifier` (int 1) -> a 12-byte record, container `0x17BCF10`.
pub const CONTROLLER_PLAYER: Loader = Loader {
    va: 0x0065_ECB0,
    class: "ControllerPlayer",
    fields: &[float("TimeForAimState", 2.0), float("DamageJitterModifier", 1.0), int("BrawnModifier", 1)],
    record: &[Word::Field(0), Word::Field(1), Word::Field(2)],
    store: Store::Entity { container: 0x017B_CF10 },
};

/// `0x0065ED70`, class `ControllerVehicle`: `UnusedData` -> a 4-byte record, container `0x17BCF60`.
pub const CONTROLLER_VEHICLE: Loader = Loader {
    va: 0x0065_ED70,
    class: "ControllerVehicle",
    fields: &[int("UnusedData", 0)],
    record: &[Word::Field(0)],
    store: Store::Entity { container: 0x017B_CF60 },
};

/// `0x0065EE00`, class `ControllerCar`: `UnusedData` -> a 4-byte record, container `0x17BCFB0`.
pub const CONTROLLER_CAR: Loader = Loader {
    va: 0x0065_EE00,
    class: "ControllerCar",
    fields: &[int("UnusedData", 0)],
    record: &[Word::Field(0)],
    store: Store::Entity { container: 0x017B_CFB0 },
};

/// `0x0065EE90`, class `ControllerBoat`: `UnusedData` -> a 4-byte record, container `0x17BD000`.
pub const CONTROLLER_BOAT: Loader = Loader {
    va: 0x0065_EE90,
    class: "ControllerBoat",
    fields: &[int("UnusedData", 0)],
    record: &[Word::Field(0)],
    store: Store::Entity { container: 0x017B_D000 },
};

/// `0x0065EF20`, class `ControllerTank`: `UnusedData` -> a 4-byte record, container `0x17BD050`.
pub const CONTROLLER_TANK: Loader = Loader {
    va: 0x0065_EF20,
    class: "ControllerTank",
    fields: &[int("UnusedData", 0)],
    record: &[Word::Field(0)],
    store: Store::Entity { container: 0x017B_D050 },
};

/// `0x0065EFB0`, class `ControllerTurret`: `TurretName`, `ControlType` (enum `TurretControlTypeEnum`) -> an 8-byte
/// record, container `0xDF7D08`, keyed by `TurretName`.
pub const CONTROLLER_TURRET: Loader = Loader {
    va: 0x0065_EFB0,
    class: "ControllerTurret",
    fields: &[int("TurretName", 0), enumeration("ControlType", "TurretControlTypeEnum")],
    record: &[Word::Field(0), Word::Field(1)],
    store: Store::Keyed { container: 0x00DF_7D08, key_field: 0 },
};

/// `0x0065F030`, class `WeaponCoupling`: `PrimaryWeaponName`, `SlaveWeaponName`, `Type` (enum `WeaponCouplingTypeEnum`) ->
/// a 12-byte record, container `0xDF7E08`, keyed by `PrimaryWeaponName`.
pub const WEAPON_COUPLING: Loader = Loader {
    va: 0x0065_F030,
    class: "WeaponCoupling",
    fields: &[int("PrimaryWeaponName", 0), int("SlaveWeaponName", 0), enumeration("Type", "WeaponCouplingTypeEnum")],
    record: &[Word::Field(0), Word::Field(1), Word::Field(2)],
    store: Store::Keyed { container: 0x00DF_7E08, key_field: 0 },
};

/// `0x0065F0C0`, class `TurretCoupling`: `PrimaryTurretName`, `SlaveTurretName`, `Type` (enum `TurretCouplingTypeEnum`) ->
/// a 12-byte record, container `0xDF7E88`, keyed by `PrimaryTurretName`.
pub const TURRET_COUPLING: Loader = Loader {
    va: 0x0065_F0C0,
    class: "TurretCoupling",
    fields: &[int("PrimaryTurretName", 0), int("SlaveTurretName", 0), enumeration("Type", "TurretCouplingTypeEnum")],
    record: &[Word::Field(0), Word::Field(1), Word::Field(2)],
    store: Store::Keyed { container: 0x00DF_7E88, key_field: 0 },
};

/// `0x0065F150`, class `ControllerWeapon`: `WeaponName`, `TurretName` -> an 8-byte record, container `0xDF7D88`, keyed by
/// `WeaponName`.
pub const CONTROLLER_WEAPON: Loader = Loader {
    va: 0x0065_F150,
    class: "ControllerWeapon",
    fields: &[int("WeaponName", 0), int("TurretName", 0)],
    record: &[Word::Field(0), Word::Field(1)],
    store: Store::Keyed { container: 0x00DF_7D88, key_field: 0 },
};

/// `0x0065F1D0`, class `ControllerHelicopter`: `UnusedData` -> a 4-byte record, container `0x17BD0F0`.
pub const CONTROLLER_HELICOPTER: Loader = Loader {
    va: 0x0065_F1D0,
    class: "ControllerHelicopter",
    fields: &[int("UnusedData", 0)],
    record: &[Word::Field(0)],
    store: Store::Entity { container: 0x017B_D0F0 },
};

/// `0x0065F260`, class `ControllerLW`: `ScriptName` -> a 4-byte record, container `0x17BD0A0`.
pub const CONTROLLER_LW: Loader = Loader {
    va: 0x0065_F260,
    class: "ControllerLW",
    fields: &[int("ScriptName", 0)],
    record: &[Word::Field(0)],
    store: Store::Entity { container: 0x017B_D0A0 },
};

/// `0x0065F2F0`, class `ControllerLadder`: `UnusedData` -> a 4-byte record, container `0x17BD140`.
pub const CONTROLLER_LADDER: Loader = Loader {
    va: 0x0065_F2F0,
    class: "ControllerLadder",
    fields: &[int("UnusedData", 0)],
    record: &[Word::Field(0)],
    store: Store::Entity { container: 0x017B_D140 },
};

/// `0x00661190`, class `ParticleEmitter`: `Nozzle`, `Physics`, `Sprite` (ints), `ParticlesPerSecond` (float 0.0) -> a
/// 16-byte record, container `0x17BDE10`.
pub const PARTICLE_EMITTER: Loader = Loader {
    va: 0x0066_1190,
    class: "ParticleEmitter",
    fields: &[int("Nozzle", 0), int("Physics", 0), int("Sprite", 0), float("ParticlesPerSecond", 0.0)],
    record: &[Word::Field(0), Word::Field(1), Word::Field(2), Word::Field(3)],
    store: Store::Entity { container: 0x017B_DE10 },
};

/// `0x00661260`, class `HumanInventory`: `PrimaryWeaponGuid`, `DockRightGuid`, `SecondaryWeaponGuid` (ints) -> a 28-byte
/// record, container `0x17BDE60`: the guids at words 0, 3 and 4, word 6 with bit 0 cleared, words 1, 2 and 5 unwritten.
pub const HUMAN_INVENTORY: Loader = Loader {
    va: 0x0066_1260,
    class: "HumanInventory",
    fields: &[int("PrimaryWeaponGuid", 0), int("DockRightGuid", 0), int("SecondaryWeaponGuid", 0)],
    record: &[
        Word::Field(0),
        Word::Unwritten,
        Word::Unwritten,
        Word::Field(1),
        Word::Field(2),
        Word::Unwritten,
        Word::Bit0Cleared,
    ],
    store: Store::Entity { container: 0x017B_DE60 },
};

/// `0x00661320`, class `ObjectMaterial`: `Material` (enum `MaterialTypeEnum`) -> a 4-byte record, container `0x17BDEB0`.
pub const OBJECT_MATERIAL: Loader = Loader {
    va: 0x0066_1320,
    class: "ObjectMaterial",
    fields: &[enumeration("Material", "MaterialTypeEnum")],
    record: &[Word::Field(0)],
    store: Store::Entity { container: 0x017B_DEB0 },
};

/// `0x006613B0`, class `MaterialMapping`: `Material` (enum `MaterialTypeEnum`), `MaterialMapping` (int) -> an 8-byte record,
/// container `0xDF8610`, keyed by `Material`.
pub const MATERIAL_MAPPING: Loader = Loader {
    va: 0x0066_13B0,
    class: "MaterialMapping",
    fields: &[enumeration("Material", "MaterialTypeEnum"), int("MaterialMapping", 0)],
    record: &[Word::Field(0), Word::Field(1)],
    store: Store::Keyed { container: 0x00DF_8610, key_field: 0 },
};

/// `0x00661430`, class `ModifierKey`: `Name` (int), `ModifierKey` (enum `ModifierKeyEnum`) -> an 8-byte record, container
/// `0xDF8690`, keyed by `Name`.
pub const MODIFIER_KEY: Loader = Loader {
    va: 0x0066_1430,
    class: "ModifierKey",
    fields: &[int("Name", 0), enumeration("ModifierKey", "ModifierKeyEnum")],
    record: &[Word::Field(0), Word::Field(1)],
    store: Store::Keyed { container: 0x00DF_8690, key_field: 0 },
};

/// `0x006614B0`, class `ParticleKey`: `Name` (int), `ParticleKey` (enum `ParticleKeyEnum`) -> an 8-byte record, container
/// `0xDF8710`, keyed by `Name`.
pub const PARTICLE_KEY: Loader = Loader {
    va: 0x0066_14B0,
    class: "ParticleKey",
    fields: &[int("Name", 0), enumeration("ParticleKey", "ParticleKeyEnum")],
    record: &[Word::Field(0), Word::Field(1)],
    store: Store::Keyed { container: 0x00DF_8710, key_field: 0 },
};

/// `0x00661530`, class `SoundKey`: `Name` (int), `SoundKey` (enum `SoundKeyEnum`) -> an 8-byte record, container
/// `0xDF8790`, keyed by `Name`.
pub const SOUND_KEY: Loader = Loader {
    va: 0x0066_1530,
    class: "SoundKey",
    fields: &[int("Name", 0), enumeration("SoundKey", "SoundKeyEnum")],
    record: &[Word::Field(0), Word::Field(1)],
    store: Store::Keyed { container: 0x00DF_8790, key_field: 0 },
};

/// `0x006615B0`, class `SoundRuinKey`: `RuinKey` (enum `SoundKeyEnum`) -> a 4-byte record, container `0x17BDF00`.
pub const SOUND_RUIN_KEY: Loader = Loader {
    va: 0x0066_15B0,
    class: "SoundRuinKey",
    fields: &[enumeration("RuinKey", "SoundKeyEnum")],
    record: &[Word::Field(0)],
    store: Store::Entity { container: 0x017B_DF00 },
};

/// `0x00664F30`, class `SpeedLimit`: `Minimum`, `Maximum`, `ForAtLeast` (floats 0.0) -> a 12-byte record, container
/// `0x17BE900`.
pub const SPEED_LIMIT: Loader = Loader {
    va: 0x0066_4F30,
    class: "SpeedLimit",
    fields: &[float("Minimum", 0.0), float("Maximum", 0.0), float("ForAtLeast", 0.0)],
    record: &[Word::Field(0), Word::Field(1), Word::Field(2)],
    store: Store::Entity { container: 0x017B_E900 },
};

/// `0x006650D0`, class `MassiveComponent`: `MassiveEnabled` (enum `BoolEnum`, default the entry named at `0xBC6074`,
/// `False`) -> a 4-byte record, container `0x17BE950`.
pub const MASSIVE_COMPONENT: Loader = Loader {
    va: 0x0066_50D0,
    class: "MassiveComponent",
    fields: &[boolean("MassiveEnabled", "False")],
    record: &[Word::Field(0)],
    store: Store::Entity { container: 0x017B_E950 },
};

/// `0x00661EF0`, class `TreeFoliage`: `Name`, `HpName`, `TexName` (ints), `Density`, `Size` (floats), `Region` (int),
/// `NormalVariance`, `TangentVariance` (floats), all default 0 -> a 32-byte record, container `0xDF8990`, keyed by `Name`.
pub const TREE_FOLIAGE: Loader = Loader {
    va: 0x0066_1EF0,
    class: "TreeFoliage",
    fields: &[
        int("Name", 0),
        int("HpName", 0),
        int("TexName", 0),
        float("Density", 0.0),
        float("Size", 0.0),
        int("Region", 0),
        float("NormalVariance", 0.0),
        float("TangentVariance", 0.0),
    ],
    record: &[
        Word::Field(0),
        Word::Field(1),
        Word::Field(2),
        Word::Field(3),
        Word::Field(4),
        Word::Field(5),
        Word::Field(6),
        Word::Field(7),
    ],
    store: Store::Keyed { container: 0x00DF_8990, key_field: 0 },
};

/// `0x00662120`, class `ScrubObject`: `Scrub Asset` (int) -> a 4-byte record, container `0x17BEA40`.
pub const SCRUB_OBJECT: Loader = Loader {
    va: 0x0066_2120,
    class: "ScrubObject",
    fields: &[int("Scrub Asset", 0)],
    record: &[Word::Field(0)],
    store: Store::Entity { container: 0x017B_EA40 },
};

/// `0x006621B0`, class `LowResTerrainObject`: `LowResTerrainAsset`, `HighResTerrainPatchObjectID` (ints) -> an 8-byte
/// record, container `0x17BEB80`.
pub const LOW_RES_TERRAIN_OBJECT: Loader = Loader {
    va: 0x0066_21B0,
    class: "LowResTerrainObject",
    fields: &[int("LowResTerrainAsset", 0), int("HighResTerrainPatchObjectID", 0)],
    record: &[Word::Field(0), Word::Field(1)],
    store: Store::Entity { container: 0x017B_EB80 },
};

/// `0x00662250`, class `TinyGeometryObject`: `Unused` (float, default 1.0 from `fld1`) -> a 4-byte record, container
/// `0x17BC470`.
pub const TINY_GEOMETRY_OBJECT: Loader = Loader {
    va: 0x0066_2250,
    class: "TinyGeometryObject",
    fields: &[float("Unused", 1.0)],
    record: &[Word::Field(0)],
    store: Store::Entity { container: 0x017B_C470 },
};

/// `0x00662A60`, class `ObjectHint`: `Type` (enum `ObjectTypeHintEnum`), `Elevation` (`ElevationHintEnum`), `Armor`
/// (`ArmorHintEnum`) -> a 12-byte record, container `0x17BE310`.
pub const OBJECT_HINT: Loader = Loader {
    va: 0x0066_2A60,
    class: "ObjectHint",
    fields: &[
        enumeration("Type", "ObjectTypeHintEnum"),
        enumeration("Elevation", "ElevationHintEnum"),
        enumeration("Armor", "ArmorHintEnum"),
    ],
    record: &[Word::Field(0), Word::Field(1), Word::Field(2)],
    store: Store::Entity { container: 0x017B_E310 },
};

/// `0x00662B20`, class `RedEffectComponent`: fourteen fields (`Name`; the floats `ParticlesPerSecond`, `ParticlesPerMeter`,
/// `ParticlesPerSqMeter`, `VelocityScale`, `Duration`, `DurationVar`; ints `AutoDelete`, `UseInvisibleNodes`; enums
/// `EmissionShape` (`EmissionShapeEnum`), `EmissionDuration` (`EmissionControlEnum`); floats `BoxLowerExtension`,
/// `BoxUpperLimit`; int `Priority`) -> a 56-byte record, container `0x17BE3B0`. The record stores `ParticlesPerSqMeter`
/// (read fourth) at word 7, after `DurationVar`.
pub const RED_EFFECT_COMPONENT: Loader = Loader {
    va: 0x0066_2B20,
    class: "RedEffectComponent",
    fields: &[
        int("Name", 0),
        float("ParticlesPerSecond", 0.0),
        float("ParticlesPerMeter", 0.0),
        float("ParticlesPerSqMeter", 0.0),
        float("VelocityScale", 0.0),
        float("Duration", 0.0),
        float("DurationVar", 0.0),
        int("AutoDelete", 0),
        int("UseInvisibleNodes", 0),
        enumeration("EmissionShape", "EmissionShapeEnum"),
        enumeration("EmissionDuration", "EmissionControlEnum"),
        float("BoxLowerExtension", 0.0),
        float("BoxUpperLimit", 0.0),
        int("Priority", 0),
    ],
    record: &[
        Word::Field(0),
        Word::Field(1),
        Word::Field(2),
        Word::Field(4),
        Word::Field(5),
        Word::Field(6),
        Word::Field(7),
        Word::Field(3),
        Word::Field(8),
        Word::Field(9),
        Word::Field(10),
        Word::Field(11),
        Word::Field(12),
        Word::Field(13),
    ],
    store: Store::Entity { container: 0x017B_E3B0 },
};

/// `0x00662CC0`, class `RedEffectTweak`: `Name` (int), `ParticlesPerSqMeterScale` (float, default 1.0) -> an 8-byte record,
/// container `0xDF8A10`, keyed by `Name`.
pub const RED_EFFECT_TWEAK: Loader = Loader {
    va: 0x0066_2CC0,
    class: "RedEffectTweak",
    fields: &[int("Name", 0), float("ParticlesPerSqMeterScale", 1.0)],
    record: &[Word::Field(0), Word::Field(1)],
    store: Store::Keyed { container: 0x00DF_8A10, key_field: 0 },
};

/// `0x00662D40`, class `EffectTemplate`: reads no field; inserts a 4-byte record it never writes, container `0x17BE400`.
pub const EFFECT_TEMPLATE: Loader = Loader {
    va: 0x0066_2D40,
    class: "EffectTemplate",
    fields: &[],
    record: &[Word::Unwritten],
    store: Store::Entity { container: 0x017B_E400 },
};

/// `0x00662DC0`, class `EffectModel`: `PType`, `Model` (ints), `FaceCamera` (enum `BoolEnum`) -> a 12-byte record,
/// container `0xDF8A90`, keyed by `PType`.
pub const EFFECT_MODEL: Loader = Loader {
    va: 0x0066_2DC0,
    class: "EffectModel",
    fields: &[int("PType", 0), int("Model", 0), enumeration("FaceCamera", "BoolEnum")],
    record: &[Word::Field(0), Word::Field(1), Word::Field(2)],
    store: Store::Keyed { container: 0x00DF_8A90, key_field: 0 },
};

/// `0x00662E50`, class `EffectAiOccluder`: `Unused` (int) -> a 4-byte record, container `0x17BE450`.
pub const EFFECT_AI_OCCLUDER: Loader = Loader {
    va: 0x0066_2E50,
    class: "EffectAiOccluder",
    fields: &[int("Unused", 0)],
    record: &[Word::Field(0)],
    store: Store::Entity { container: 0x017B_E450 },
};

/// `0x00662EE0`, class `LightAnimation`: ten floats (`MinFalloffScale`, `MaxFalloffScale`, `MinAngleScale`,
/// `MaxAngleScale`, `MinIntensityScale`, `MaxIntensityScale`, `MinPeriod`, `MaxPeriod`, `MinToMaxPeriod`,
/// `MaxToMinPeriod`) and `Loop` (int) -> a 44-byte record, container `0x17BE4A0`.
pub const LIGHT_ANIMATION: Loader = Loader {
    va: 0x0066_2EE0,
    class: "LightAnimation",
    fields: &[
        float("MinFalloffScale", 0.0),
        float("MaxFalloffScale", 0.0),
        float("MinAngleScale", 0.0),
        float("MaxAngleScale", 0.0),
        float("MinIntensityScale", 0.0),
        float("MaxIntensityScale", 0.0),
        float("MinPeriod", 0.0),
        float("MaxPeriod", 0.0),
        float("MinToMaxPeriod", 0.0),
        float("MaxToMinPeriod", 0.0),
        int("Loop", 0),
    ],
    record: &[
        Word::Field(0),
        Word::Field(1),
        Word::Field(2),
        Word::Field(3),
        Word::Field(4),
        Word::Field(5),
        Word::Field(6),
        Word::Field(7),
        Word::Field(8),
        Word::Field(9),
        Word::Field(10),
    ],
    store: Store::Entity { container: 0x017B_E4A0 },
};

/// `0x006631F0`, class `ColorAnimation`: `Start`, `End`, `Duration` (floats) -> a 12-byte record, container `0x17BE540`.
pub const COLOR_ANIMATION: Loader = Loader {
    va: 0x0066_31F0,
    class: "ColorAnimation",
    fields: &[float("Start", 0.0), float("End", 0.0), float("Duration", 0.0)],
    record: &[Word::Field(0), Word::Field(1), Word::Field(2)],
    store: Store::Entity { container: 0x017B_E540 },
};

/// `0x006632B0`, class `ScaleAnimation`: `Start`, `End`, `Duration` (floats), `Autodelete` (enum `BoolEnum`) -> a 16-byte
/// record, container `0x17BE590`.
pub const SCALE_ANIMATION: Loader = Loader {
    va: 0x0066_32B0,
    class: "ScaleAnimation",
    fields: &[float("Start", 0.0), float("End", 0.0), float("Duration", 0.0), enumeration("Autodelete", "BoolEnum")],
    record: &[Word::Field(0), Word::Field(1), Word::Field(2), Word::Field(3)],
    store: Store::Entity { container: 0x017B_E590 },
};

/// `0x00663390`, class `Sticky`: `UnusedData` (int) -> a 4-byte record, container `0x17BE5E0`.
pub const STICKY: Loader = Loader {
    va: 0x0066_3390,
    class: "Sticky",
    fields: &[int("UnusedData", 0)],
    record: &[Word::Field(0)],
    store: Store::Entity { container: 0x017B_E5E0 },
};

/// `0x00663420`, class `OSMParameter`: `Name`, `iRemappingValue` (ints) -> an 8-byte record, container `0xDF8B10`, keyed by `Name`.
pub const OSM_PARAMETER: Loader = Loader {
    va: 0x0066_3420,
    class: "OSMParameter",
    fields: &[int("Name", 0), int("iRemappingValue", 0)],
    record: &[Word::Field(0), Word::Field(1)],
    store: Store::Keyed { container: 0x00DF_8B10, key_field: 0 },
};

/// `0x006634A0`, class `OSMStateParameter`: `Name`, `uiStateName` (ints) -> an 8-byte record, container `0xDF8B90`, keyed by `Name`.
pub const OSM_STATE_PARAMETER: Loader = Loader {
    va: 0x0066_34A0,
    class: "OSMStateParameter",
    fields: &[int("Name", 0), int("uiStateName", 0)],
    record: &[Word::Field(0), Word::Field(1)],
    store: Store::Keyed { container: 0x00DF_8B90, key_field: 0 },
};

/// `0x00663520`, class `DamageChunks`: `Name`, `ModelName`, `NodeNameOuter`, `MinOuter`, `MaxOuter` (ints), `RadiusOuter`
/// (float), `NodeNameInner`, `MinInner`, `MaxInner` (ints), `RadiusInner` (float) -> a 40-byte record, container
/// `0xDF8C90`, keyed by `Name`.
pub const DAMAGE_CHUNKS: Loader = Loader {
    va: 0x0066_3520,
    class: "DamageChunks",
    fields: &[
        int("Name", 0),
        int("ModelName", 0),
        int("NodeNameOuter", 0),
        int("MinOuter", 0),
        int("MaxOuter", 0),
        float("RadiusOuter", 0.0),
        int("NodeNameInner", 0),
        int("MinInner", 0),
        int("MaxInner", 0),
        float("RadiusInner", 0.0),
    ],
    record: &[
        Word::Field(0),
        Word::Field(1),
        Word::Field(2),
        Word::Field(3),
        Word::Field(4),
        Word::Field(5),
        Word::Field(6),
        Word::Field(7),
        Word::Field(8),
        Word::Field(9),
    ],
    store: Store::Keyed { container: 0x00DF_8C90, key_field: 0 },
};

/// `0x00663630`, class `BuildingCollapseAnim`: `Name` (int), `Type` (enum `BuildingCollapseAnimType`), `SinkAccel`,
/// `SinkSpeedMax`, `LeanAngleMax`, `LeanAngleMin` (floats) -> a 24-byte record, container `0xDF8D10`, keyed by `Name`;
/// `LeanAngleMin` (read last) is stored before `LeanAngleMax`.
pub const BUILDING_COLLAPSE_ANIM: Loader = Loader {
    va: 0x0066_3630,
    class: "BuildingCollapseAnim",
    fields: &[
        int("Name", 0),
        enumeration("Type", "BuildingCollapseAnimType"),
        float("SinkAccel", 0.0),
        float("SinkSpeedMax", 0.0),
        float("LeanAngleMax", 0.0),
        float("LeanAngleMin", 0.0),
    ],
    record: &[Word::Field(0), Word::Field(1), Word::Field(2), Word::Field(3), Word::Field(5), Word::Field(4)],
    store: Store::Keyed { container: 0x00DF_8D10, key_field: 0 },
};

/// `0x00663700`, class `ModelMixerProfile`: `ProfileHash` (int) -> a 4-byte record, container `0x17BE720`.
pub const MODEL_MIXER_PROFILE: Loader = Loader {
    va: 0x0066_3700,
    class: "ModelMixerProfile",
    fields: &[int("ProfileHash", 0)],
    record: &[Word::Field(0)],
    store: Store::Entity { container: 0x017B_E720 },
};

/// `0x00663790`, class `MaterialEmitter`: `Name`, `EmitterName` (ints) -> an 8-byte record, container `0xDF8D90`, keyed by `Name`.
pub const MATERIAL_EMITTER: Loader = Loader {
    va: 0x0066_3790,
    class: "MaterialEmitter",
    fields: &[int("Name", 0), int("EmitterName", 0)],
    record: &[Word::Field(0), Word::Field(1)],
    store: Store::Keyed { container: 0x00DF_8D90, key_field: 0 },
};

/// `0x00663810`, class `Carryable`: reads no field; inserts a 4-byte record it never writes, container `0x17BE770`.
pub const CARRYABLE: Loader = Loader {
    va: 0x0066_3810,
    class: "Carryable",
    fields: &[],
    record: &[Word::Unwritten],
    store: Store::Entity { container: 0x017B_E770 },
};

/// `0x00664A00`, class `DisableDecals`: reads no field; inserts a 4-byte record it never writes, container `0x17BE7C0`.
pub const DISABLE_DECALS: Loader = Loader {
    va: 0x0066_4A00,
    class: "DisableDecals",
    fields: &[],
    record: &[Word::Unwritten],
    store: Store::Entity { container: 0x017B_E7C0 },
};

/// `0x00664A80`, class `Disable3DDecals`: reads no field; inserts a 4-byte record it never writes, container `0x17BE810`.
pub const DISABLE_3D_DECALS: Loader = Loader {
    va: 0x0066_4A80,
    class: "Disable3DDecals",
    fields: &[],
    record: &[Word::Unwritten],
    store: Store::Entity { container: 0x017B_E810 },
};

/// `0x00664B00`, class `DisableMaterialEffect`: `Name` (int), `DisableDecal`, `Disable3DDecal`, `DisableImpact` (enums
/// `BoolEnum`, default `True`, the entry named at `0xBC607C`), `Strict` (`BoolEnum`, default `False`) -> a 20-byte record,
/// container `0xDF8E90`, keyed by `Name`.
pub const DISABLE_MATERIAL_EFFECT: Loader = Loader {
    va: 0x0066_4B00,
    class: "DisableMaterialEffect",
    fields: &[
        int("Name", 0),
        boolean("DisableDecal", "True"),
        boolean("Disable3DDecal", "True"),
        boolean("DisableImpact", "True"),
        boolean("Strict", "False"),
    ],
    record: &[Word::Field(0), Word::Field(1), Word::Field(2), Word::Field(3), Word::Field(4)],
    store: Store::Keyed { container: 0x00DF_8E90, key_field: 0 },
};

/// `0x00664BD0`, class `DisableDamageEffect`: the fields of `DisableMaterialEffect` -> a 20-byte record, container
/// `0xDF8F10`, keyed by `Name`.
pub const DISABLE_DAMAGE_EFFECT: Loader = Loader {
    va: 0x0066_4BD0,
    class: "DisableDamageEffect",
    fields: &[
        int("Name", 0),
        boolean("DisableDecal", "True"),
        boolean("Disable3DDecal", "True"),
        boolean("DisableImpact", "True"),
        boolean("Strict", "False"),
    ],
    record: &[Word::Field(0), Word::Field(1), Word::Field(2), Word::Field(3), Word::Field(4)],
    store: Store::Keyed { container: 0x00DF_8F10, key_field: 0 },
};

/// `0x00664CA0`, class `GrappleParameters`: `Enabled` (enum `BoolEnum`, default `True`), `MinDistance` (3.0, `0xBA8990`),
/// `MaxDistance` (50.0, `0xB984AC`), `ReelSpeed` (12.0, `0xDFDB4C`), `SlowdownDistance` (10.0, `0xB9C174`),
/// `SlowdownSpeed` (2.0, `0xB92874`), `BailTime` (10.0, `0xB9C174`) -> a 28-byte record, container `0x17BE860`.
pub const GRAPPLE_PARAMETERS: Loader = Loader {
    va: 0x0066_4CA0,
    class: "GrappleParameters",
    fields: &[
        boolean("Enabled", "True"),
        float("MinDistance", 3.0),
        float("MaxDistance", 50.0),
        float("ReelSpeed", 12.0),
        float("SlowdownDistance", 10.0),
        float("SlowdownSpeed", 2.0),
        float("BailTime", 10.0),
    ],
    record: &[
        Word::Field(0),
        Word::Field(1),
        Word::Field(2),
        Word::Field(3),
        Word::Field(4),
        Word::Field(5),
        Word::Field(6),
    ],
    store: Store::Entity { container: 0x017B_E860 },
};

/// `0x00664DD0`, class `Ribbon`: `Model`, `MaterialNode`, `Color0`, `Color1` (ints), `Life`, `Length`, `Width`, `Frequency`,
/// `Duration`, `MinimumSpeed` (floats), `DisabledAtStart` (enum `BoolEnum`, default `False`) -> a 44-byte record,
/// container `0x17BE8B0`.
pub const RIBBON: Loader = Loader {
    va: 0x0066_4DD0,
    class: "Ribbon",
    fields: &[
        int("Model", 0),
        int("MaterialNode", 0),
        int("Color0", 0),
        int("Color1", 0),
        float("Life", 0.0),
        float("Length", 0.0),
        float("Width", 0.0),
        float("Frequency", 0.0),
        float("Duration", 0.0),
        float("MinimumSpeed", 0.0),
        boolean("DisabledAtStart", "False"),
    ],
    record: &[
        Word::Field(0),
        Word::Field(1),
        Word::Field(2),
        Word::Field(3),
        Word::Field(4),
        Word::Field(5),
        Word::Field(6),
        Word::Field(7),
        Word::Field(8),
        Word::Field(9),
        Word::Field(10),
    ],
    store: Store::Entity { container: 0x017B_E8B0 },
};

/// `0x00664FF0`, class `EffectVelocityControl`: `EffectName`, `HardPointName`, `Name` (ints), `MinVelocity` (float 1.0),
/// `MaxVelocity` (10.0, `0xB9C174`), `ShowOnlyInWater` (bit, default 1) -> a 24-byte record, container `0xDF8F90`, keyed
/// by `Name`: the bit goes into bit 0 of word 5, whose other bits are never written.
pub const EFFECT_VELOCITY_CONTROL: Loader = Loader {
    va: 0x0066_4FF0,
    class: "EffectVelocityControl",
    fields: &[
        int("EffectName", 0),
        int("HardPointName", 0),
        int("Name", 0),
        float("MinVelocity", 1.0),
        float("MaxVelocity", 10.0),
        Field { name: "ShowOnlyInWater", kind: Kind::Bit(1) },
    ],
    record: &[Word::Field(0), Word::Field(1), Word::Field(2), Word::Field(3), Word::Field(4), Word::Bit0Of(5)],
    store: Store::Keyed { container: 0x00DF_8F90, key_field: 2 },
};

/// `0x00661FE0`, class `BlobShadow`: `Texture` (int), `Translation` (vector, null default: zeros), `Scale` (vector, default
/// three times the float at `0xB9B664`, 1.0), `ScaleRelativeToBBox` (int 1), `Darkness` (float 1.0) -> a 36-byte record,
/// container `0x17BE220`.
pub const BLOB_SHADOW: Loader = Loader {
    va: 0x0066_1FE0,
    class: "BlobShadow",
    fields: &[
        int("Texture", 0),
        vec3("Translation", [0.0; 3]),
        vec3("Scale", [1.0; 3]),
        int("ScaleRelativeToBBox", 1),
        float("Darkness", 1.0),
    ],
    record: &[
        Word::Field(0),
        Word::Axis(1, 0),
        Word::Axis(1, 1),
        Word::Axis(1, 2),
        Word::Axis(2, 0),
        Word::Axis(2, 1),
        Word::Axis(2, 2),
        Word::Field(3),
        Word::Field(4),
    ],
    store: Store::Entity { container: 0x017B_E220 },
};

/// `0x00663050`, class `FlareObject`: `Color Mod`, `Brightness Pow`, `Min Size`, `Max Size` (vectors, null default: zeros),
/// `Min Dist`, `Max Dist`, `Rotation` (floats 0.0), `Texture` (int) -> a 64-byte record, container `0x17BE4F0`.
pub const FLARE_OBJECT: Loader = Loader {
    va: 0x0066_3050,
    class: "FlareObject",
    fields: &[
        vec3("Color Mod", [0.0; 3]),
        vec3("Brightness Pow", [0.0; 3]),
        vec3("Min Size", [0.0; 3]),
        vec3("Max Size", [0.0; 3]),
        float("Min Dist", 0.0),
        float("Max Dist", 0.0),
        float("Rotation", 0.0),
        int("Texture", 0),
    ],
    record: &[
        Word::Axis(0, 0),
        Word::Axis(0, 1),
        Word::Axis(0, 2),
        Word::Axis(1, 0),
        Word::Axis(1, 1),
        Word::Axis(1, 2),
        Word::Axis(2, 0),
        Word::Axis(2, 1),
        Word::Axis(2, 2),
        Word::Axis(3, 0),
        Word::Axis(3, 1),
        Word::Axis(3, 2),
        Word::Field(4),
        Word::Field(5),
        Word::Field(6),
        Word::Field(7),
    ],
    store: Store::Entity { container: 0x017B_E4F0 },
};

/// The fields `0x00663890` reads, in its order; field `i` is word `i` of the record. A default given as a float constant
/// of the exe is cited at its line.
pub const ATMOSPHERE_BASE_FIELDS: [Field; 185] = [
    int("Name", 0),
    float("InterpolateTime", 0.0),
    float("LightMultiplier_X", 0.0),
    float("LightMultiplier_Y", 0.0),
    float("LightMultiplier_Z", 0.0),
    float("LightMultiplier_W", 0.0),
    float("LightIntensity", 0.0),
    float("LightTime", 0.0),
    float("LightTimeSpeed", 0.0),
    float("SunEmissiveColor_X", 0.0),
    float("SunEmissiveColor_Y", 0.0),
    float("SunEmissiveColor_Z", 0.0),
    float("SunEmissiveColor_W", 0.0),
    int("AmbientColor", 0),
    float("AmbientColorMultiplier", 0.0),
    int("AmbientCube0", 0),
    float("AmbientCube0Multiplier", 0.0),
    int("AmbientCube1", 0),
    float("AmbientCube1Multiplier", 0.0),
    int("AmbientCube2", 0),
    float("AmbientCube2Multiplier", 0.0),
    int("AmbientCube3", 0),
    float("AmbientCube3Multiplier", 0.0),
    int("AmbientCube4", 0),
    float("AmbientCube4Multiplier", 0.0),
    int("AmbientCube5", 0),
    float("AmbientCube5Multiplier", 0.0),
    int("RimColor", 0),
    float("RimColorMultiplier", 0.0),
    float("ScatterHGg", 0.0),
    float("ScatterTurbinity", 0.0),
    float("ScatterInscatteringMultiplier", 0.0),
    float("ScatterExtinctionMultiplier", 0.0),
    float("ScatterBetaRayMultiplier", 0.0),
    float("ScatterBetaMieMultiplier", 0.0),
    float("AtmosphereLimit", 0.0),
    float("AtmosphereForce", 0.0),
    float("HazeLimit", 0.0),
    float("HazeForce", 0.0),
    int("Water0_Index1", 0),
    int("Water0_Index2", 85),
    int("Water0_Color1", 4_144_921),
    int("Water0_Color2", 1_431_844_633),
    int("Water1_Index1", 85),
    int("Water1_Index2", 170),
    int("Water1_Color1", 1_431_844_633),
    int("Water1_Color2", 2_857_578_265_u32 as i32),
    int("Water2_Index1", 170),
    int("Water2_Index2", 255),
    int("Water2_Color1", 2_857_578_265_u32 as i32),
    int("Water2_Color2", 4_283_180_569_u32 as i32),
    int("Gradient0_Index1", 0),
    int("Gradient0_Index2", 0),
    int("Gradient0_Color1", 0),
    int("Gradient0_Color2", 0),
    int("Gradient1_Index1", 0),
    int("Gradient1_Index2", 0),
    int("Gradient1_Color1", 0),
    int("Gradient1_Color2", 0),
    int("Gradient2_Index1", 0),
    int("Gradient2_Index2", 0),
    int("Gradient2_Color1", 0),
    int("Gradient2_Color2", 0),
    int("Gradient3_Index1", 0),
    int("Gradient3_Index2", 0),
    int("Gradient3_Color1", 0),
    int("Gradient3_Color2", 0),
    int("Gradient4_Index1", 0),
    int("Gradient4_Index2", 0),
    int("Gradient4_Color1", 0),
    int("Gradient4_Color2", 0),
    float("BloomBlurRadius", 0.0),
    float("BloomThreshold", 0.0),
    float("BloomMultiplier", 0.0),
    float("BloomAmount", 0.0),
    float("BloomTargetLuminance", 0.0),
    float("BloomAdaptiveLuminancePercent", 0.0),
    float("BloomAdaptiveLuminanceScale", 0.0),
    float("BloomAdaptiveLuminanceMin", 0.01),        // 0xB97EEC
    float("BloomAdaptiveLuminanceMax", 1.4),         // 0xBEAB38
    float("BloomAdaptiveLuminanceMinKeyScale", 2.5), // 0xBBB7B4
    float("BloomAdaptiveLuminanceMaxKeyScale", 0.85), // 0xBB3B5C
    float("BloomContastLimit", 0.0),
    float("BloomContastMultiplier", 0.0),
    float("BloomGrainyOpacity", 0.0),
    float("AshParticlesPerSecond", 0.0),
    int("AmbientSound", 0),
    float("WindDirection_X", 1.0),
    float("WindDirection_Y", 0.0),
    float("WindForce", 0.02), // 0xBBB9D0
    float("ScreenEffect0Speed", 0.0),
    float("ScreenEffect0Density", 0.0),
    float("ScreenEffect0DirX", 0.0),
    float("ScreenEffect0DirY", 0.0),
    int("ScreenEffect0Texture", 0),
    int("ScreenEffect0Color", 0),
    screen_effect("eScreenEffect0Type"),
    float("ScreenEffect1Speed", 0.0),
    float("ScreenEffect1Density", 0.0),
    float("ScreenEffect1DirX", 0.0),
    float("ScreenEffect1DirY", 0.0),
    int("ScreenEffect1Texture", 0),
    int("ScreenEffect1Color", 0),
    screen_effect("eScreenEffect1Type"),
    float("ScreenEffect2Speed", 0.0),
    float("ScreenEffect2Density", 0.0),
    float("ScreenEffect2DirX", 0.0),
    float("ScreenEffect2DirY", 0.0),
    int("ScreenEffect2Texture", 0),
    int("ScreenEffect2Color", 0),
    screen_effect("eScreenEffect2Type"),
    float("ScreenEffect3Speed", 0.0),
    float("ScreenEffect3Density", 0.0),
    float("ScreenEffect3DirX", 0.0),
    float("ScreenEffect3DirY", 0.0),
    int("ScreenEffect3Texture", 0),
    int("ScreenEffect3Color", 0),
    screen_effect("eScreenEffect3Type"),
    float("ScreenEffect4Speed", 0.0),
    float("ScreenEffect4Density", 0.0),
    float("ScreenEffect4DirX", 0.0),
    float("ScreenEffect4DirY", 0.0),
    int("ScreenEffect4Texture", 0),
    int("ScreenEffect4Color", 0),
    screen_effect("eScreenEffect4Type"),
    float("ScreenEffect5Speed", 0.0),
    float("ScreenEffect5Density", 0.0),
    float("ScreenEffect5DirX", 0.0),
    float("ScreenEffect5DirY", 0.0),
    int("ScreenEffect5Texture", 0),
    int("ScreenEffect5Color", 0),
    screen_effect("eScreenEffect5Type"),
    float("ScreenEffect6Speed", 0.0),
    float("ScreenEffect6Density", 0.0),
    float("ScreenEffect6DirX", 0.0),
    float("ScreenEffect6DirY", 0.0),
    int("ScreenEffect6Texture", 0),
    int("ScreenEffect6Color", 0),
    screen_effect("eScreenEffect6Type"),
    float("Coverage", 0.0),
    float("Thickness", 0.0),
    float("Shape", 0.0),
    float("PhaseK", 0.0),
    float("PhaseScale", 0.0),
    float("DarknessK", 0.0),
    float("ShadowK", 0.0),
    float("Tone_R", 0.0),
    float("Tone_G", 0.0),
    float("Tone_B", 0.0),
    float("LightBlend", 0.0),
    float("OpacitySrcMin", 0.0),
    float("OpacitySrcMax", 0.0),
    float("OpacityDstMin", 0.0),
    float("OpacityDstMax", 0.0),
    float("Scroll_U", 0.0),
    float("Scroll_V", 0.0),
    float("Layer1_Scale", 0.0),
    float("Layer2_Scale", 0.0),
    float("Layer3_Scale", 0.0),
    float("Layer4_Scale", 0.0),
    ambient_effect("AmbientEffect0Type"),
    int("AmbientEffect0Name", 0),
    float("AmbientEffect0Radius", 0.0),
    float("AmbientEffect0Height", 0.0),
    float("AmbientEffect0Variance", 0.0),
    ambient_effect("AmbientEffect1Type"),
    int("AmbientEffect1Name", 0),
    float("AmbientEffect1Radius", 0.0),
    float("AmbientEffect1Height", 0.0),
    float("AmbientEffect1Variance", 0.0),
    ambient_effect("AmbientEffect2Type"),
    int("AmbientEffect2Name", 0),
    float("AmbientEffect2Radius", 0.0),
    float("AmbientEffect2Height", 0.0),
    float("AmbientEffect2Variance", 0.0),
    ambient_effect("AmbientEffect3Type"),
    int("AmbientEffect3Name", 0),
    float("AmbientEffect3Radius", 0.0),
    float("AmbientEffect3Height", 0.0),
    float("AmbientEffect3Variance", 0.0),
    ambient_effect("AmbientEffect4Type"),
    int("AmbientEffect4Name", 0),
    float("AmbientEffect4Radius", 0.0),
    float("AmbientEffect4Height", 0.0),
    float("AmbientEffect4Variance", 0.0),
];

/// `0x00663890`, class `AtmosphereBase`: the 185 fields of [`ATMOSPHERE_BASE_FIELDS`] -> a 740-byte record, one word per
/// field in read order, container `0xDF8E10`, keyed by `Name`.
pub const ATMOSPHERE_BASE: Loader = Loader {
    va: 0x0066_3890,
    class: "AtmosphereBase",
    fields: &ATMOSPHERE_BASE_FIELDS,
    record: &in_order::<185>(),
    store: Store::Keyed { container: 0x00DF_8E10, key_field: 0 },
};

/// Every loader this module holds.
pub const LOADERS: &[&Loader] = &[
    &EFFECT_VELOCITY_CONTROL,
    &BLOB_SHADOW,
    &FLARE_OBJECT,
    &ATMOSPHERE_BASE,
    &TREE_FOLIAGE,
    &SCRUB_OBJECT,
    &LOW_RES_TERRAIN_OBJECT,
    &TINY_GEOMETRY_OBJECT,
    &OBJECT_HINT,
    &RED_EFFECT_COMPONENT,
    &RED_EFFECT_TWEAK,
    &EFFECT_TEMPLATE,
    &EFFECT_MODEL,
    &EFFECT_AI_OCCLUDER,
    &LIGHT_ANIMATION,
    &COLOR_ANIMATION,
    &SCALE_ANIMATION,
    &STICKY,
    &OSM_PARAMETER,
    &OSM_STATE_PARAMETER,
    &DAMAGE_CHUNKS,
    &BUILDING_COLLAPSE_ANIM,
    &MODEL_MIXER_PROFILE,
    &MATERIAL_EMITTER,
    &CARRYABLE,
    &DISABLE_DECALS,
    &DISABLE_3D_DECALS,
    &DISABLE_MATERIAL_EFFECT,
    &DISABLE_DAMAGE_EFFECT,
    &GRAPPLE_PARAMETERS,
    &RIBBON,
    &CONTROLLER_PLAYER,
    &CONTROLLER_VEHICLE,
    &CONTROLLER_CAR,
    &CONTROLLER_BOAT,
    &CONTROLLER_TANK,
    &CONTROLLER_TURRET,
    &WEAPON_COUPLING,
    &TURRET_COUPLING,
    &CONTROLLER_WEAPON,
    &CONTROLLER_HELICOPTER,
    &CONTROLLER_LW,
    &CONTROLLER_LADDER,
    &PARTICLE_EMITTER,
    &HUMAN_INVENTORY,
    &OBJECT_MATERIAL,
    &MATERIAL_MAPPING,
    &MODIFIER_KEY,
    &PARTICLE_KEY,
    &SOUND_KEY,
    &SOUND_RUIN_KEY,
    &SPEED_LIMIT,
    &MASSIVE_COMPONENT,
];
