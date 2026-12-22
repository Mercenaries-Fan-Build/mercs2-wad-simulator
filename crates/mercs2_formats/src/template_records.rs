//! The fixed-size template component records the executable's native readers `FUN_00639120` …
//! `FUN_0063A850` load, one reader per component class.
//!
//! `FUN_0064EE60` registers each class with three tables: its native reader (table `0x017C0B58`),
//! the `info` version the reader belongs to (table `0x017C0B80`) and a by-name converter that reads
//! any other version (table `0x017C0B6C`). `FUN_00654940`'s `info` arm calls the native reader once
//! per record as `reader(key, stream, second)`; the reader pulls the record's bytes from the
//! stream's read slot (`vtable + 0x14`, `read(buffer, size, 0)`) and stores them in one of two
//! containers:
//!
//! * [`Store::Pool`]: the paged pool `FUN_0064A600` inserts into, keyed by template key
//!   (`FUN_0064A600(key, record)` with `edi` = the container). When the insert added a key (the
//!   container's count word at `+0x04` changed) the reader adds one to the container's counter at
//!   `+0x30` and, when `DAT_00CFB58A` is set, calls `FUN_00665590(key, (short) word at
//!   container - 0x14)`.
//! * [`Store::Table`]: the keyed table `FUN_00649180(container, key, second, hash, record)`, where
//!   `hash` is the record dword at [`Store::Table::hash_at`] and `second` is the reader's third
//!   argument for the two classes that take one (`SquadUnitLink`, `EquipmentLink`), else 0.
//!
//! A class's group is read by this reader only when its `info` version is the registered one; the
//! worldentity group's records are the bytes the reader stores ([`group_records`]).

use crate::car_physics::native_records;
use crate::worldentity::WorldEntity;

/// `DAT_00CFB58A`: the notify switch `FUN_00654940` clears for the load and sets once the load's
/// containers are filled.
pub const NOTIFY_SWITCH: u32 = 0x00CF_B58A;
/// A pool container's count word, its distance from the container.
pub const POOL_COUNT_AT: u32 = 0x04;
/// A pool container's counter the readers add one to, its distance from the container.
pub const POOL_COUNTER_AT: u32 = 0x30;
/// The class id word a reader passes to `FUN_00665590`, its distance below a pool container.
pub const POOL_ID_BELOW: u32 = 0x14;

/// Where a native reader stores the record it read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Store {
    /// `FUN_0064A600` into the pool at `container`.
    Pool { container: u32 },
    /// `FUN_00649180` into the table at `container`; `hash_at` is the record offset of the dword
    /// passed as its hash, `second` whether the reader forwards its third argument.
    Table { container: u32, hash_at: usize, second: bool },
}

/// One component class's native reader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reader {
    /// The reader's address.
    pub va: u32,
    /// The component class.
    pub class: &'static str,
    /// The `info` version the class registers.
    pub version: u32,
    /// The bytes the reader reads per record.
    pub bytes: usize,
    /// The by-name converter that reads any other version.
    pub converter: u32,
    pub store: Store,
}

/// A call a native reader makes after it has read its record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// `FUN_0064A600(key, record)` with `edi` = `container`.
    Upsert { container: u32, key: u32, record: Vec<u8> },
    /// `add dword ptr [at], 1`: the pool's counter.
    Count { at: u32 },
    /// `FUN_00665590(key, (short) word at id_at)`.
    Notify { key: u32, id_at: u32 },
    /// `FUN_00649180(container, key, second, hash, record)`.
    TableInsert { container: u32, key: u32, second: u32, hash: u32, record: Vec<u8> },
}

/// What a reader finds in the engine when it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    /// The pool's insert added a key (the container's count word changed).
    pub grew: bool,
    /// `DAT_00CFB58A` is not zero.
    pub notify: bool,
}

impl Reader {
    /// The calls the reader at [`Self::va`] makes for one record: it reads [`Self::bytes`] bytes
    /// from the front of `stream` and stores them under `key`. `second` is its third argument.
    pub fn read(&self, key: u32, second: u32, stream: &[u8], state: State) -> Result<Vec<Call>, String> {
        let record = stream
            .get(..self.bytes)
            .ok_or_else(|| format!("{}: the stream holds {} bytes, the reader reads {}", self.class, stream.len(), self.bytes))?
            .to_vec();
        Ok(match self.store {
            Store::Pool { container } => {
                let mut calls = vec![Call::Upsert { container, key, record }];
                if state.grew {
                    calls.push(Call::Count { at: container + POOL_COUNTER_AT });
                    if state.notify {
                        calls.push(Call::Notify { key, id_at: container - POOL_ID_BELOW });
                    }
                }
                calls
            }
            Store::Table { container, hash_at, second: forwards } => {
                let hash = u32::from_le_bytes(
                    record
                        .get(hash_at..hash_at + 4)
                        .ok_or_else(|| format!("{}: the record has no dword at {hash_at}", self.class))?
                        .try_into()
                        .map_err(|_| format!("{}: the hash dword is not 4 bytes", self.class))?,
                );
                let second = if forwards { second } else { 0 };
                vec![Call::TableInsert { container, key, second, hash, record }]
            }
        })
    }
}

/// The readers `FUN_0064EE60` registers for the classes `FUN_00639120` … `FUN_0063A850` read, by
/// address.
pub const READERS: &[Reader] = &[
    Reader { va: 0x00639120, class: "_HelicopterPhysicsAi", version: 0x55, bytes: 0x54, converter: 0x0065A120, store: Store::Pool { container: 0x017BC380 } },
    Reader { va: 0x00639190, class: "_JetPhysics", version: 0x51, bytes: 0x4, converter: 0x00659DF0, store: Store::Pool { container: 0x017BC3D0 } },
    Reader { va: 0x00639200, class: "_BuildingPhysics", version: 0x52, bytes: 0x8, converter: 0x0065A3A0, store: Store::Pool { container: 0x017BC420 } },
    Reader { va: 0x00639270, class: "TinyGeometryObject", version: 0x50, bytes: 0x4, converter: 0x00662250, store: Store::Pool { container: 0x017BC470 } },
    Reader { va: 0x006392E0, class: "_CollapsePhysics", version: 0x4F, bytes: 0x4, converter: 0x0065FDA0, store: Store::Pool { container: 0x017BC4C0 } },
    Reader { va: 0x006394F0, class: "PoweredGate", version: 0x1, bytes: 0xC, converter: 0x0065A850, store: Store::Table { container: 0x00DF7688, hash_at: 0, second: false } },
    Reader { va: 0x00639530, class: "ConnectPoint", version: 0x50, bytes: 0x8, converter: 0x0065AAC0, store: Store::Table { container: 0x00DF7708, hash_at: 0, second: false } },
    Reader { va: 0x00639570, class: "Rope", version: 0x4F, bytes: 0x1C, converter: 0x0065ABD0, store: Store::Pool { container: 0x017BC5B0 } },
    Reader { va: 0x006395E0, class: "Buoyancy", version: 0x4F, bytes: 0x14, converter: 0x0065ACF0, store: Store::Pool { container: 0x017BC600 } },
    Reader { va: 0x00639650, class: "ExplosionFudge", version: 0x4F, bytes: 0x4, converter: 0x0065AB40, store: Store::Pool { container: 0x017BC650 } },
    Reader { va: 0x006396C0, class: "WeaponEffects", version: 0x4F, bytes: 0x10, converter: 0x0065C860, store: Store::Pool { container: 0x017BC6A0 } },
    Reader { va: 0x00639730, class: "WeaponRecoilVehicle", version: 0x50, bytes: 0x8, converter: 0x0065C930, store: Store::Pool { container: 0x017BC6F0 } },
    Reader { va: 0x006397A0, class: "WeaponBarrel", version: 0x4F, bytes: 0x4, converter: 0x0065C9E0, store: Store::Pool { container: 0x017BC740 } },
    Reader { va: 0x00639810, class: "WeaponProjectileBase", version: 0x5A, bytes: 0x28, converter: 0x0065CA70, store: Store::Pool { container: 0x017BC790 } },
    Reader { va: 0x00639880, class: "WeaponScatter", version: 0x51, bytes: 0x1C, converter: 0x0065CC50, store: Store::Pool { container: 0x017BC7E0 } },
    Reader { va: 0x006398F0, class: "AiSkill", version: 0x51, bytes: 0x4, converter: 0x0065CD80, store: Store::Pool { container: 0x017BC830 } },
    Reader { va: 0x00639960, class: "AiPatrol", version: 0x6, bytes: 0x18, converter: 0x0065CE20, store: Store::Pool { container: 0x017BC880 } },
    Reader { va: 0x006399D0, class: "AiHelicopter", version: 0x55, bytes: 0x24, converter: 0x0065CF30, store: Store::Pool { container: 0x017BC8D0 } },
    Reader { va: 0x00639A40, class: "AiDriving", version: 0x1, bytes: 0x8, converter: 0x0065D090, store: Store::Pool { container: 0x017BC920 } },
    Reader { va: 0x00639AB0, class: "Squad", version: 0x1, bytes: 0x4, converter: 0x0065D140, store: Store::Pool { container: 0x017BC970 } },
    Reader { va: 0x00639B20, class: "SquadUnitLink", version: 0x1, bytes: 0x4, converter: 0x0065D230, store: Store::Table { container: 0x00DF7788, hash_at: 0, second: true } },
    Reader { va: 0x00639B70, class: "SquadSource", version: 0x8, bytes: 0x4, converter: 0x0065D1D0, store: Store::Table { container: 0x00DF7808, hash_at: 0, second: false } },
    Reader { va: 0x00639BB0, class: "WeaponThrown", version: 0x55, bytes: 0x34, converter: 0x0065D290, store: Store::Pool { container: 0x017BC9C0 } },
    Reader { va: 0x00639C20, class: "WeaponTrigger", version: 0x4F, bytes: 0x8, converter: 0x0065D440, store: Store::Pool { container: 0x017BCA10 } },
    Reader { va: 0x00639C90, class: "WeaponUI", version: 0x50, bytes: 0x18, converter: 0x0065D4F0, store: Store::Pool { container: 0x017BCA60 } },
    Reader { va: 0x00639D00, class: "WeaponScope", version: 0x4F, bytes: 0x14, converter: 0x0065D5F0, store: Store::Pool { container: 0x017BCAB0 } },
    Reader { va: 0x00639D70, class: "Explosive", version: 0x53, bytes: 0x24, converter: 0x0065D6E0, store: Store::Pool { container: 0x017BCB00 } },
    Reader { va: 0x00639DE0, class: "ControllerVelocity", version: 0x4F, bytes: 0x18, converter: 0x0065D820, store: Store::Pool { container: 0x017BCB50 } },
    Reader { va: 0x00639E50, class: "ProjectilePhysics", version: 0x57, bytes: 0x28, converter: 0x0065DC00, store: Store::Pool { container: 0x017BCBA0 } },
    Reader { va: 0x00639EC0, class: "FlightNoise", version: 0x50, bytes: 0x18, converter: 0x0065DD50, store: Store::Pool { container: 0x017BCBF0 } },
    Reader { va: 0x00639F30, class: "TriggerOnTimer", version: 0x4F, bytes: 0x8, converter: 0x0065DE50, store: Store::Pool { container: 0x017BCC40 } },
    Reader { va: 0x00639FA0, class: "SpawnOnDeath", version: 0x51, bytes: 0x10, converter: 0x0065DF00, store: Store::Table { container: 0x00DF7888, hash_at: 0, second: false } },
    Reader { va: 0x00639FE0, class: "TimerResponse", version: 0x50, bytes: 0xC, converter: 0x0065DFB0, store: Store::Pool { container: 0x017BCC90 } },
    Reader { va: 0x0063A050, class: "Pickup", version: 0x52, bytes: 0x1C, converter: 0x0065E070, store: Store::Table { container: 0x00DF7908, hash_at: 8, second: false } },
    Reader { va: 0x0063A090, class: "HumanAnimationSystem", version: 0x52, bytes: 0x34, converter: 0x0065ADE0, store: Store::Pool { container: 0x017BCCE0 } },
    Reader { va: 0x0063A100, class: "HumanAnimationSet", version: 0x50, bytes: 0x8, converter: 0x0065AF90, store: Store::Pool { container: 0x017BCD30 } },
    Reader { va: 0x0063A170, class: "VehicleAnimationSet", version: 0x4F, bytes: 0x8, converter: 0x0065B030, store: Store::Pool { container: 0x017BCD80 } },
    Reader { va: 0x0063A250, class: "EquipmentDock", version: 0x52, bytes: 0x1C, converter: 0x0065B1F0, store: Store::Table { container: 0x00DF7988, hash_at: 8, second: false } },
    Reader { va: 0x0063A290, class: "EquipmentLink", version: 0x50, bytes: 0xC, converter: 0x0065B2D0, store: Store::Table { container: 0x00DF7A08, hash_at: 0, second: true } },
    Reader { va: 0x0063A2E0, class: "AnimationResponse", version: 0x52, bytes: 0x14, converter: 0x0065B370, store: Store::Table { container: 0x00DF7A88, hash_at: 0, second: false } },
    Reader { va: 0x0063A320, class: "CameraCarPreset", version: 0x51, bytes: 0x50, converter: 0x0065E1D0, store: Store::Pool { container: 0x017BCE20 } },
    Reader { va: 0x0063A390, class: "CameraCarPresetLink", version: 0x4F, bytes: 0x8, converter: 0x0065E150, store: Store::Table { container: 0x00DF7B08, hash_at: 0, second: false } },
    Reader { va: 0x0063A3D0, class: "CameraHelicopter", version: 0x5C, bytes: 0x50, converter: 0x0065E400, store: Store::Table { container: 0x00DF7B88, hash_at: 0, second: false } },
    Reader { va: 0x0063A410, class: "CameraTurret", version: 0x5D, bytes: 0x60, converter: 0x0065E600, store: Store::Table { container: 0x00DF7C08, hash_at: 0, second: false } },
    Reader { va: 0x0063A450, class: "CameraTank", version: 0x5C, bytes: 0x40, converter: 0x0065E860, store: Store::Table { container: 0x00DF7C88, hash_at: 0, second: false } },
    Reader { va: 0x0063A490, class: "CameraShake", version: 0x4F, bytes: 0x10, converter: 0x0065EA10, store: Store::Pool { container: 0x017BCE70 } },
    Reader { va: 0x0063A500, class: "HumanCameraModifier", version: 0x52, bytes: 0x38, converter: 0x0065EAF0, store: Store::Pool { container: 0x017BCEC0 } },
    Reader { va: 0x0063A570, class: "ControllerPlayer", version: 0x51, bytes: 0xC, converter: 0x0065ECB0, store: Store::Pool { container: 0x017BCF10 } },
    Reader { va: 0x0063A5E0, class: "ControllerVehicle", version: 0x4F, bytes: 0x4, converter: 0x0065ED70, store: Store::Pool { container: 0x017BCF60 } },
    Reader { va: 0x0063A650, class: "ControllerCar", version: 0x4F, bytes: 0x4, converter: 0x0065EE00, store: Store::Pool { container: 0x017BCFB0 } },
    Reader { va: 0x0063A6C0, class: "ControllerBoat", version: 0x4F, bytes: 0x4, converter: 0x0065EE90, store: Store::Pool { container: 0x017BD000 } },
    Reader { va: 0x0063A730, class: "ControllerTank", version: 0x50, bytes: 0x4, converter: 0x0065EF20, store: Store::Pool { container: 0x017BD050 } },
    Reader { va: 0x0063A7A0, class: "ControllerLW", version: 0x4F, bytes: 0x4, converter: 0x0065F260, store: Store::Pool { container: 0x017BD0A0 } },
    Reader { va: 0x0063A810, class: "ControllerTurret", version: 0x50, bytes: 0x8, converter: 0x0065EFB0, store: Store::Table { container: 0x00DF7D08, hash_at: 0, second: false } },
    Reader { va: 0x0063A850, class: "ControllerWeapon", version: 0x52, bytes: 0xC, converter: 0x0065F150, store: Store::Table { container: 0x00DF7D88, hash_at: 0, second: false } },
];

/// The reader at `va`.
pub fn reader_at(va: u32) -> Option<&'static Reader> {
    READERS.iter().find(|r| r.va == va)
}

/// One worldentity record: the template keys it serves and the bytes the reader stores.
pub type KeyedRecord<'a> = (&'a [u32], &'a [u8]);

/// The records of `reader`'s class the worldentity carries, each with the template keys it serves:
/// the bytes the reader stores. A group whose `info` version is not the reader's is an error
/// naming the converter that would read it instead, which is not ported.
pub fn group_records<'a>(we: &'a WorldEntity, reader: &Reader) -> Result<Vec<KeyedRecord<'a>>, String> {
    let mut out = Vec::new();
    for c in we.groups_of(reader.class) {
        let converter = format!("FUN_{:08X}", reader.converter);
        out.extend(native_records(c, reader.version, reader.bytes, &converter)?);
    }
    Ok(out)
}
