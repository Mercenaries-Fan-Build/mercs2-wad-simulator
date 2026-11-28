//! The `_CarPhysicsV2` and `_CarWheel` components: a car template's handling record and its wheels,
//! as the executable loads them.
//!
//! `FUN_00654940`'s `info` arm (`0x654BB1`–`0x654C63`) compares a `COMP`'s `info` version with the
//! version its class registered (`FUN_0064EE60`: table `0x017C0B80`, `_CarPhysicsV2` 0x66 at
//! `0x64FF66`, `_CarWheel` 0x51 at `0x64FFCC`). When they match it reads each record through the
//! class's native reader (table `0x017C0B58`): `FUN_00638F80` reads the 0x18C payload bytes as they
//! are and `FUN_0064A600` inserts them into the `_CarPhysicsV2` container (`0x17BC290`) under the
//! template key; `FUN_00639000` reads 0x14 bytes and `FUN_00649180` adds them to the `_CarWheel`
//! container (`0xDF7488`). Otherwise it reads through the class's by-name converter (table
//! `0x017C0B6C`: `FUN_00658F60`, `FUN_006599C0`), which is not ported: such a group is refused. The
//! retail `worldentity` carries version 0x66 and 0x51, and its records are the captured containers'
//! byte for byte.
//!
//! The record is kept as its words and read by offset ([`CarPhysics::f32`]), the way the car's
//! constructors read it; the version-0x66 schema names each offset (`+0x000` `Mass`, `+0x174`
//! `UseIkarugaShape`, …).

use std::collections::BTreeMap;

use crate::worldentity::{Component, Payload, WorldEntity};

/// The `_CarPhysicsV2` component class.
pub const CLASS: &str = "_CarPhysicsV2";
/// The `_CarWheel` component class.
pub const WHEEL_CLASS: &str = "_CarWheel";
/// The `_CarPhysicsV2` version the executable registers (`0x64FF66`).
pub const VERSION: u32 = 0x66;
/// The `_CarWheel` version the executable registers (`0x64FFCC`, `ebp` = 0x51 from `0x64EF76`).
pub const WHEEL_VERSION: u32 = 0x51;
/// The bytes `FUN_00638F80` reads per `_CarPhysicsV2` record.
pub const RECORD_BYTES: usize = 0x18C;
/// The bytes `FUN_00639000` reads per `_CarWheel` record.
pub const WHEEL_RECORD_BYTES: usize = 0x14;

/// One `_CarPhysicsV2` record as the native reader `FUN_00638F80` stores it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CarPhysics {
    pub words: [u32; RECORD_BYTES / 4],
}

impl CarPhysics {
    /// The `f32` at record offset `at`.
    pub fn f32(&self, at: usize) -> f32 {
        f32::from_bits(self.words[at / 4])
    }

    /// The int at record offset `at` (the enum fields `+0x170`, `+0x174`, `+0x178`).
    pub fn i32(&self, at: usize) -> i32 {
        self.words[at / 4] as i32
    }

    /// The three `f32` at record offset `at`.
    pub fn vec3(&self, at: usize) -> [f32; 3] {
        [self.f32(at), self.f32(at + 4), self.f32(at + 8)]
    }
}

/// One `_CarWheel` record as the native reader `FUN_00639000` stores it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CarWheel {
    /// `+0x00` `SuspBone`: a model node's name hash.
    pub susp_bone: u32,
    /// `+0x04` `VisYawBone`.
    pub vis_yaw_bone: u32,
    /// `+0x08` `VisRotBone`.
    pub vis_rot_bone: u32,
    /// `+0x0C` `VisPosBone`.
    pub vis_pos_bone: u32,
    /// `+0x10` `Axle`: the value of `WheelAxleEnum`.
    pub axle: u32,
}

/// The fixed payloads of a group the native reader reads: `version` and `bytes` per record, or an
/// error naming the converter that would read it instead.
pub(crate) fn native_records<'a>(
    c: &'a Component,
    version: u32,
    bytes: usize,
    converter: &str,
) -> Result<impl Iterator<Item = (&'a [u32], &'a [u8])> + 'a, String> {
    if c.version != version {
        return Err(format!(
            "{}: info version {} is not the registered {version}, so the engine reads it through \
             {converter}, which is not ported",
            c.class, c.version
        ));
    }
    let mut out = Vec::with_capacity(c.records.len());
    for r in &c.records {
        match &r.payload {
            Payload::Fixed(b) if b.len() == bytes => out.push((&r.keys[..], &b[..])),
            Payload::Fixed(b) => {
                return Err(format!("{}: a record of keys {:08X?} has {} bytes, the reader reads {bytes}", c.class, r.keys, b.len()))
            }
            _ => return Err(format!("{}: a record of keys {:08X?} is not fixed-size", c.class, r.keys)),
        }
    }
    Ok(out.into_iter())
}

pub(crate) fn words<const N: usize>(b: &[u8]) -> [u32; N] {
    std::array::from_fn(|i| u32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap()))
}

/// Every template's `_CarPhysicsV2` record, by template key. A key with two records is an error:
/// `FUN_0064A600`'s insert of a key it already holds is not ported.
pub fn template_car_physics(we: &WorldEntity) -> Result<BTreeMap<u32, CarPhysics>, String> {
    let mut out = BTreeMap::new();
    for c in we.groups_of(CLASS) {
        for (keys, b) in native_records(c, VERSION, RECORD_BYTES, "FUN_00658F60")? {
            let car = CarPhysics { words: words(b) };
            for &k in keys {
                if out.insert(k, car).is_some() {
                    return Err(format!("{CLASS}: template 0x{k:08X} has two records"));
                }
            }
        }
    }
    Ok(out)
}

/// Every template's `_CarWheel` records, by template key, in record order.
pub fn template_car_wheels(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<CarWheel>>, String> {
    let mut out: BTreeMap<u32, Vec<CarWheel>> = BTreeMap::new();
    for c in we.groups_of(WHEEL_CLASS) {
        for (keys, b) in native_records(c, WHEEL_VERSION, WHEEL_RECORD_BYTES, "FUN_006599C0")? {
            let [susp_bone, vis_yaw_bone, vis_rot_bone, vis_pos_bone, axle] = words(b);
            let wheel = CarWheel { susp_bone, vis_yaw_bone, vis_rot_bone, vis_pos_bone, axle };
            for &k in keys {
                out.entry(k).or_default().push(wheel);
            }
        }
    }
    Ok(out)
}
