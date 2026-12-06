//! A vehicle template's seats: its `SeatLink` records, each naming a seat template, the model node
//! the rider is attached at and the seat's name, with the seat template's `SeatParameters` flags and
//! the control it carries. All read by field name through each class's `schm`.
//!
//! A seated rider's SceneObject is its vehicle's transform at the seat's node: in the capture
//! `20261103_new-game-first-mission-start` the hero (`0x40004E98`) sits at the opening boat's
//! (`0x000B378F`, template `Speed Boat`) origin moved by (-0.650, -0.011, -2.000) in the boat's
//! frame with the boat's rotation, and the boat model's node `0xD6EBE292` — the `HardPoint` of the
//! `SeatLink` whose seat is `Vehicle Seat (Cigarette) (Driver)` — is at (-0.65, 0.00, -2.00).

use std::collections::{BTreeMap, BTreeSet};

use crate::hash::pandemic_hash_m2;
use crate::schema::FieldValue;
use crate::worldentity::{Component, Payload, SubKey, WorldEntity};

/// The `SeatLink` component class.
pub const CLASS: &str = "SeatLink";
/// The `SeatParameters` component class.
pub const PARAMETERS_CLASS: &str = "SeatParameters";
/// `SeatLink`'s first field, whose name is not known: the seat's template key (`0x54704554` in the
/// class's `schm`).
pub const SEAT_FIELD: u32 = 0x5470_4554;

/// The classes whose record on a seat template makes the seat a control seat: the player's control
/// source is a `SeatLink` key whose entity carries one, and `GetControlBindingType` (`0x005DD430`)
/// probes these six containers with it, in this order.
pub const CONTROLLER_CLASSES: [&str; 6] =
    ["ControllerCar", "ControllerTank", "ControllerHelicopter", "ControllerLW", "ControllerBoat", "ControllerLadder"];

/// One seat of a vehicle template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seat {
    /// The seat's template.
    pub template: u32,
    /// `HardPoint`: the model node a rider is attached at.
    pub hard_point: u32,
    /// `NAME`.
    pub name: u32,
    /// The seat template's `SeatParameters` flags; `None` for a seat template without the record
    /// (`JetTest`'s `0x80006619`, which no record names).
    pub flags: Option<SeatFlags>,
    /// The [`CONTROLLER_CLASSES`] record the seat template carries, if any.
    pub controller: Option<&'static str>,
}

impl Seat {
    /// Whether the seat is one a seat type names, as `Vehicle.Enter` and `Vehicle.GetSeatByType`
    /// test it (`0x005E8060`, `0x005E72D0`): the type's first character, lower-cased, selects a test
    /// of the seat's `SeatParameters` flags — `d` `bIsDriverSeat`, `g` `bIsGunnerSeat`, `c`
    /// `bIsCargoSeat`, `p` none of the three. Any other character names no seat. A seat without
    /// `SeatParameters` passes no test here: what the executable reads for it is not known.
    pub fn is_of_type(&self, kind: &str) -> bool {
        let Some(kind) = kind.bytes().next().map(|b| b.to_ascii_lowercase()) else { return false };
        self.flags.is_some_and(|f| match kind {
            b'd' => f.driver,
            b'g' => f.gunner,
            b'c' => f.cargo,
            b'p' => !f.driver && !f.gunner && !f.cargo,
            _ => false,
        })
    }
}

/// The seat of `seats` a seat type names: the first, in `SeatLink` record order, that
/// [`Seat::is_of_type`] passes.
pub fn seat_of_type<'a>(seats: &'a [Seat], kind: &str) -> Option<&'a Seat> {
    seats.iter().find(|s| s.is_of_type(kind))
}

/// The one-bit fields of a `SeatParameters` record this crate's readers use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SeatFlags {
    /// `bIsDriverSeat`.
    pub driver: bool,
    /// `bIsGunnerSeat`.
    pub gunner: bool,
    /// `bIsCargoSeat`.
    pub cargo: bool,
    /// `bCanPlayerUse`.
    pub player_usable: bool,
    /// `bIsRiderVulnerable` (bit 8 of the record's first word): a human rider keeps its physics, its
    /// phantom in the Havok world, while seated (`test dword [record], 0x100` at `0x53A592`,
    /// `0x535103`, `0x540FCE`, `0x66A383`).
    pub rider_vulnerable: bool,
}

/// A fixed-size record's fields, `(field-name hash, value)` in schema order.
fn fields(c: &Component, payload: &Payload, keys: &[u32]) -> Result<Vec<(u32, FieldValue)>, String> {
    let Payload::Fixed(b) = payload else {
        return Err(format!("{}: a record of keys {keys:08X?} is not fixed-size", c.class));
    };
    Ok(c.schema.read_payload(b))
}

fn word(class: &str, keys: &[u32], values: &[(u32, FieldValue)], field: u32, name: &str) -> Result<u32, String> {
    match values.iter().find(|(k, _)| *k == field) {
        Some((_, FieldValue::U32(v))) | Some((_, FieldValue::Bits(v))) => Ok(*v),
        other => Err(format!("{class}: keys {keys:08X?}: {name} is {other:?}, not a word")),
    }
}

/// Every seat template's `SeatParameters` flags, by template key. A key with two records is an
/// error.
pub fn template_seat_flags(we: &WorldEntity) -> Result<BTreeMap<u32, SeatFlags>, String> {
    let mut out = BTreeMap::new();
    for c in we.groups_of(PARAMETERS_CLASS) {
        for r in &c.records {
            let values = fields(c, &r.payload, &r.keys)?;
            let bit = |name: &str| word(PARAMETERS_CLASS, &r.keys, &values, pandemic_hash_m2(name), name).map(|v| v != 0);
            let flags = SeatFlags {
                driver: bit("bIsDriverSeat")?,
                gunner: bit("bIsGunnerSeat")?,
                cargo: bit("bIsCargoSeat")?,
                player_usable: bit("bCanPlayerUse")?,
                rider_vulnerable: bit("bIsRiderVulnerable")?,
            };
            for &k in &r.keys {
                if out.insert(k, flags).is_some() {
                    return Err(format!("{PARAMETERS_CLASS}: template 0x{k:08X} has two records"));
                }
            }
        }
    }
    Ok(out)
}

/// Every template's seats, by template key, one per `NAME` in the order the container adds them. A seat
/// template that carries two controller records is an error.
pub fn template_seats(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<Seat>>, String> {
    let flags = template_seat_flags(we)?;
    let mut controllers: BTreeMap<u32, &'static str> = BTreeMap::new();
    for class in CONTROLLER_CLASSES {
        let keys: BTreeSet<u32> = we.groups_of(class).flat_map(|c| c.keys()).collect();
        for k in keys {
            if let Some(other) = controllers.insert(k, class) {
                return Err(format!("seat template 0x{k:08X} carries both {other} and {class}"));
            }
        }
    }
    let (hard_point, name) = (pandemic_hash_m2("HardPoint"), pandemic_hash_m2("NAME"));
    if let Some(c) = we.groups_of(CLASS).find(|c| !c.keyed) {
        return Err(format!("{CLASS}: a group of {} records not keyed by the seat template (the reader 0x63B490 reads 8 bytes after it)", c.records.len()));
    }
    // One row per (vehicle, NAME), the later record's fields under the first record's seat
    // ([`WorldEntity::link_rows`], container `0xDF8188`).
    let mut out: BTreeMap<u32, Vec<Seat>> = BTreeMap::new();
    for (k, rows) in we.link_rows(CLASS, SubKey::Word(2))? {
        let mut seats = Vec::with_capacity(rows.len());
        for row in rows {
            let template = row.secondary;
            let values = row.group.schema.read_payload(row.record);
            let keys = [k];
            word(CLASS, &keys, &values, SEAT_FIELD, "the seat template")?;
            seats.push(Seat {
                template,
                hard_point: word(CLASS, &keys, &values, hard_point, "HardPoint")?,
                name: word(CLASS, &keys, &values, name, "NAME")?,
                flags: flags.get(&template).copied(),
                controller: controllers.get(&template).copied(),
            });
        }
        out.insert(k, seats);
    }
    Ok(out)
}

/// Every template's `RiderLink` rows, by template key: each row's second key (the rider unit), one row per second
/// key as the container `0xDF8408` keeps them (the reader `0x63B6B0` adds each record under its second key,
/// [`WorldEntity::link_rows`]), in the order the rows were added. The spawn worker's RiderLink loop (`0x673B3D`)
/// spawns a rider for each negative one.
pub fn template_rider_links(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<u32>>, String> {
    Ok(we.link_rows("RiderLink", SubKey::Secondary)?.into_iter().map(|(k, rows)| (k, rows.into_iter().map(|r| r.secondary).collect())).collect())
}
