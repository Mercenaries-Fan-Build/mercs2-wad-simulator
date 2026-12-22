//! Template component loaders: the functions registered per component class (the table at `0x651600..0x6546xx`,
//! class name hash + function) that read a class's named fields through the field readers `FUN_00656210` (int),
//! `FUN_00656320` (float), `FUN_00656720` (enum) and `FUN_00656890` (bit field), then seek back to the record
//! (`base 0xEDC6C8 + 0xEDBABC`) and insert the record into the class's container: `FUN_0064A600` (keyed by the entity
//! alone) or `FUN_00649180` (a multi-row container keyed by the entity and one of the record's own words).
//!
//! A [`Loader`] is one such function: the fields it reads in order with their defaults, the record words it builds,
//! and where it stores them. [`Loader::load`] reads through a [`FieldReader`] (the readers' seam) and returns what the
//! exe passes to the container. A loader's container insert (the count and notification that follow `0x64A600`) is
//! the container host's and is not here.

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
            values.push(match f.kind {
                Kind::Int(d) => reader.int(f.name, d) as u32,
                Kind::Float(d) => reader.float(f.name, d).to_bits(),
                Kind::Enum { table, default } => reader.enumeration(f.name, table, default),
                Kind::Bit(d) => reader.bit(f.name, d) as u32,
            });
        }
        reader.seek_record();
        let record = self
            .record
            .iter()
            .map(|w| match *w {
                Word::Field(i) => Cell::Set(values[i]),
                Word::Unwritten => Cell::Unwritten,
                Word::Bit0Cleared => Cell::ClearBit0,
                Word::Bit0Of(i) => Cell::Bit0(values[i] & 1 != 0),
            })
            .collect();
        let (container, key) = match self.store {
            Store::Entity { container } => (container, None),
            Store::Keyed { container, key_field } => (container, Some(values[key_field])),
        };
        Loaded { container, entity, key, record }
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

/// Every loader this module holds.
pub const LOADERS: &[&Loader] = &[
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
