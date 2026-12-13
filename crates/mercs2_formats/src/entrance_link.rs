//! A vehicle template's entrances: its `EntranceLink` records, each naming an entrance template, the model node
//! the entrance hangs from and the entrance's name, and the entrance templates' `EntranceParameters`. The spawn
//! worker `FUN_00673070` spawns one entrance object per record (its EntranceLink loop, `0x673786`), and the
//! player's entrance list reads the parameters.
//!
//! `EntranceLink` (version 0x80, 12 bytes, `mercs2_probe we-template --class EntranceLink`): `+0` the entrance
//! template (field `0x54704554`, its name not known; the record's keyed first word, the container `0xDF8208`'s
//! second key), `+4` `HardPoint`, `+8` `NAME`. The container keeps one row per `NAME` (the reader `0x63B540`
//! adds each record under word 2, [`WorldEntity::link_rows`]); its 8-byte row is `HardPoint, NAME`.
//!
//! `EntranceParameters` (version 0x93, 28 bytes): `+0` `UseDistance`, `+4` `UseCapsuleHeight`, `+8`
//! `ActivationBufferDistance` (f32), `+0x0C` `AlternateEntranceLink`, `+0x10` `DoorName`, `+0x14` `HijackScript`
//! (hashes), `+0x18` bits 0..5 `bHijackOnly`, `bBoarding`, `bLadder`, `bLongSearchDistance`, `bUseDive`,
//! `bSpeedMatchOnExit` (the class's `schm`, as `mercs2_probe we-template --class EntranceParameters` prints it).

use std::collections::BTreeMap;

use crate::worldentity::{Payload, SubKey, WorldEntity};

/// The `EntranceLink` component class.
pub const CLASS: &str = "EntranceLink";
/// The `EntranceParameters` component class.
pub const PARAMETERS_CLASS: &str = "EntranceParameters";
const RECORD: usize = 12;
const PARAMETERS_RECORD: usize = 28;
/// The `EntranceToSeat` component class.
pub const TO_SEAT_CLASS: &str = "EntranceToSeat";
const TO_SEAT_RECORD: usize = 12;

/// One entrance of a vehicle template.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntranceLink {
    /// The entrance template. The spawn worker skips a record whose child is not negative (`jge 0x673AF9` at
    /// `0x673817`): 15 shipped records name 0.
    pub child: u32,
    /// `HardPoint`: the model node the entrance hangs from.
    pub hard_point: u32,
    /// `NAME`.
    pub name: u32,
}

/// An entrance template's `EntranceParameters` record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntranceParameters {
    /// `+0` `UseDistance`.
    pub use_distance: f32,
    /// `+4` `UseCapsuleHeight`.
    pub use_capsule_height: f32,
    /// `+8` `ActivationBufferDistance`.
    pub activation_buffer_distance: f32,
    /// `+0x0C` `AlternateEntranceLink`.
    pub alternate_entrance_link: u32,
    /// `+0x10` `DoorName`.
    pub door_name: u32,
    /// `+0x14` `HijackScript`.
    pub hijack_script: u32,
    /// `+0x18`: bit 0 `bHijackOnly`, 1 `bBoarding`, 2 `bLadder`, 3 `bLongSearchDistance`, 4 `bUseDive`, 5
    /// `bSpeedMatchOnExit`.
    pub flags: u32,
}

fn words<const N: usize>(b: &[u8]) -> [u32; N] {
    std::array::from_fn(|i| u32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]))
}

/// Every template's entrances, by template key, one per `NAME` as the container `0xDF8208` keeps them (a later
/// record with the same `NAME` rewrites the row and keeps its child), in the order the rows were added. An error
/// for a record of another shape or a group not keyed by the child.
pub fn template_entrance_links(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<EntranceLink>>, String> {
    if let Some(c) = we.groups_of(CLASS).find(|c| !c.keyed) {
        return Err(format!("{CLASS}: a group of {} records not keyed by the child", c.records.len()));
    }
    let mut out = BTreeMap::new();
    for (k, rows) in we.link_rows(CLASS, SubKey::Word(2))? {
        let links = rows
            .into_iter()
            .map(|r| {
                if r.record.len() != RECORD {
                    return Err(format!("{CLASS}: template 0x{k:08X}: a record of {} bytes, not {RECORD}", r.record.len()));
                }
                let [_, hard_point, name] = words::<3>(r.record);
                Ok(EntranceLink { child: r.secondary, hard_point, name })
            })
            .collect::<Result<Vec<_>, String>>()?;
        out.insert(k, links);
    }
    Ok(out)
}

/// Every template's `EntranceParameters`, by template key. A key with two records, or a record of another
/// size, is an error.
pub fn template_entrance_parameters(we: &WorldEntity) -> Result<BTreeMap<u32, EntranceParameters>, String> {
    let mut out = BTreeMap::new();
    for c in we.groups_of(PARAMETERS_CLASS) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{PARAMETERS_CLASS}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            if b.len() != PARAMETERS_RECORD {
                return Err(format!("{PARAMETERS_CLASS}: keys {:08X?}: a record of {} bytes, not {PARAMETERS_RECORD}", r.keys, b.len()));
            }
            let w = words::<7>(b);
            let p = EntranceParameters {
                use_distance: f32::from_bits(w[0]),
                use_capsule_height: f32::from_bits(w[1]),
                activation_buffer_distance: f32::from_bits(w[2]),
                alternate_entrance_link: w[3],
                door_name: w[4],
                hijack_script: w[5],
                flags: w[6],
            };
            for &k in &r.keys {
                if out.insert(k, p).is_some() {
                    return Err(format!("{PARAMETERS_CLASS}: template 0x{k:08X} has two records"));
                }
            }
        }
    }
    Ok(out)
}

/// One `EntranceToSeat` row of a seat template (version 0x81, 12 bytes; the container `0xDF8288` keeps a seat's rows in
/// order): `+0` `EntranceLinkName`, `+4` bit 0 `CanEnter`, bit 1 `CanExit`, `+8` `EntranceDirection`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntranceToSeat {
    /// `EntranceLinkName`: the `NAME` of an `EntranceLink` row of the vehicle.
    pub name: u32,
    /// `+4` bit 0.
    pub can_enter: bool,
    /// `+4` bit 1.
    pub can_exit: bool,
    /// `+8` `EntranceDirection`.
    pub direction: u32,
}

/// Every seat template's `EntranceToSeat` rows, by seat template key, in the archive's order. A record of another
/// size is an error.
pub fn template_entrance_to_seat(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<EntranceToSeat>>, String> {
    let mut out: BTreeMap<u32, Vec<EntranceToSeat>> = BTreeMap::new();
    for c in we.groups_of(TO_SEAT_CLASS) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{TO_SEAT_CLASS}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            if b.len() != TO_SEAT_RECORD {
                return Err(format!("{TO_SEAT_CLASS}: keys {:08X?}: a record of {} bytes, not {TO_SEAT_RECORD}", r.keys, b.len()));
            }
            let w = words::<3>(b);
            let row = EntranceToSeat { name: w[0], can_enter: w[1] & 1 != 0, can_exit: w[1] & 2 != 0, direction: w[2] };
            for &k in &r.keys {
                out.entry(k).or_default().push(row);
            }
        }
    }
    Ok(out)
}
