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
    /// The record's first word as it sits in the record (little-endian), the bits above among the others:
    /// what the exe's readers test with a mask (`test byte [record], 1` in the seat finder `0x028ED000`,
    /// `0x5857E0` on `0x17BD808` then word 0 in the driver lookup `0x5362E0`).
    pub word: u32,
    /// `MinDitchSpeed` (`+0x0C`, the record's fourth word, the bits of a float): `0x53C660`'s kind-2 test is
    /// `|v|^2 > MinDitchSpeed^2` (the schema `we-template 800063DC --class SeatParameters`; `S + 0xC` of
    /// HANDOVER_ENTRANCE_12K section 4). See [`SeatFlags::min_ditch_speed`].
    pub min_ditch_speed_bits: u32,
}

impl SeatFlags {
    /// `MinDitchSpeed`, metres per second.
    pub fn min_ditch_speed(&self) -> f32 {
        f32::from_bits(self.min_ditch_speed_bits)
    }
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
            let first = match &r.payload {
                Payload::Fixed(bytes) => bytes.get(..4),
                _ => None,
            }
            .ok_or_else(|| format!("{PARAMETERS_CLASS}: keys {:08X?}: the record has no first word", r.keys))?;
            let ditch = match &r.payload {
                Payload::Fixed(bytes) => bytes.get(12..16),
                _ => None,
            }
            .ok_or_else(|| format!("{PARAMETERS_CLASS}: keys {:08X?}: the record has no MinDitchSpeed word", r.keys))?;
            let flags = SeatFlags {
                min_ditch_speed_bits: u32::from_le_bytes([ditch[0], ditch[1], ditch[2], ditch[3]]),
                driver: bit("bIsDriverSeat")?,
                gunner: bit("bIsGunnerSeat")?,
                cargo: bit("bIsCargoSeat")?,
                player_usable: bit("bCanPlayerUse")?,
                rider_vulnerable: bit("bIsRiderVulnerable")?,
                word: u32::from_le_bytes([first[0], first[1], first[2], first[3]]),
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

/// One add the archive's container load makes to a two-key link container for a template record: `FUN_00649180(c,
/// owner, attached, sub_key, record)`, in the reader's order ([`WorldEntity::link_adds`]). The container keeps one
/// row per (owner, sub-key): a later add with the same pair rewrites the row's record and keeps its attached key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkSeed {
    pub owner: u32,
    /// The record's keyed first word.
    pub attached: u32,
    pub sub_key: u32,
    /// The container's record: the class's record after its keyed first word.
    pub record: Vec<u32>,
}

fn link_seeds(we: &WorldEntity, class: &str, sub: SubKey, words: usize) -> Result<Vec<LinkSeed>, String> {
    let mut out = Vec::new();
    for a in we.link_adds(class, sub)? {
        if !a.group.keyed {
            return Err(format!("{class}: a group of {} records not keyed by the attached template", a.group.records.len()));
        }
        if a.record.len() != 4 * (1 + words) {
            return Err(format!("{class}: owner 0x{:08X}: a record of {} bytes, not the key and {words} words", a.owner, a.record.len()));
        }
        let record = a.record[4..].as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect();
        out.push(LinkSeed { owner: a.owner, attached: a.secondary, sub_key: a.sub_key, record });
    }
    Ok(out)
}

/// The `RiderLink` container `0xDF8408`'s template adds (the reader `0x63B6B0`: its second key twice, the container
/// having a second index, `[0xDF8410]` bit 1): owner the template, attached and sub-key the rider unit, the 12-byte
/// record. The spawn worker's RiderLink loop (`0x673B3D`) walks a template's rows and spawns a rider for each negative
/// one.
pub fn template_rider_link_seeds(we: &WorldEntity) -> Result<Vec<LinkSeed>, String> {
    link_seeds(we, "RiderLink", SubKey::Secondary, 3)
}

/// The `SeatLink` container `0xDF8188`'s template adds (the reader `0x63B490`): owner the vehicle template, attached
/// the seat template, sub-key the `NAME`, the record `HardPoint`, `NAME`.
pub fn template_seat_link_seeds(we: &WorldEntity) -> Result<Vec<LinkSeed>, String> {
    link_seeds(we, CLASS, SubKey::Word(2), 2)
}

/// The `EquipmentLink` component class (version 0x80, 16 bytes: the keyed `0x54704554` the weapon template, `NAME`,
/// `DockHardpoint`, the byte `bIsEquipped`).
pub const EQUIPMENT_LINK_CLASS: &str = "EquipmentLink";

/// The `EquipmentLink` container `0xDF7A08`'s template adds (flags `0x03`, `+4` id `0x4B`, stride 12; the captures hold
/// only these rows, 585 in the mid-mission and new-game captures alike): owner the template, attached the weapon
/// template, sub-key the `NAME` (word 1), the 12-byte record `NAME`, `DockHardpoint`, `bIsEquipped`. The spawn worker's
/// EquipmentLink loop (`0x673DF7`) walks a template's rows and spawns a weapon for each negative one.
pub fn template_equipment_link_seeds(we: &WorldEntity) -> Result<Vec<LinkSeed>, String> {
    link_seeds(we, EQUIPMENT_LINK_CLASS, SubKey::Word(1), 3)
}

/// The `Rider` component class (container `0xDF8388`, `+4` `0x00820091`, flags `0x01`: one key index and a sub-key,
/// stride 8, first grow `0x400`; name hash `0x03F7D697` = `pandemic_hash_m2("Rider")`).
pub const RIDER_CLASS: &str = "Rider";

/// One `Rider` row: the seat it names (a `SeatLink` `NAME`, the row's sub-key, word 0) and the rider unit it spawns
/// there (word 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rider {
    pub seat: u32,
    pub rider: u32,
}

fn rider_of(b: &[u8]) -> Result<Rider, String> {
    match b {
        [a0, a1, a2, a3, b0, b1, b2, b3] => Ok(Rider { seat: u32::from_le_bytes([*a0, *a1, *a2, *a3]), rider: u32::from_le_bytes([*b0, *b1, *b2, *b3]) }),
        _ => Err(format!("{RIDER_CLASS}: a record of {} bytes, not a seat NAME and a rider unit", b.len())),
    }
}

/// Every template's `Rider` rows, by template key, one per seat `NAME` (the reader `0x63B670` adds each record under
/// its word 0, [`WorldEntity::link_rows`]), in the order the rows were added. The SeatLink loop's lookup `0x649440`
/// finds the row naming a seat.
pub fn template_riders(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<Rider>>, String> {
    if let Some(c) = we.groups_of(RIDER_CLASS).find(|c| c.keyed) {
        return Err(format!("{RIDER_CLASS}: a keyed group of {} records (the reader 0x63B670 takes the record's word 0 as its sub-key)", c.records.len()));
    }
    we.link_rows(RIDER_CLASS, SubKey::Word(0))?
        .into_iter()
        .map(|(k, rows)| Ok((k, rows.into_iter().map(|r| rider_of(r.record)).collect::<Result<Vec<_>, String>>()?)))
        .collect()
}

/// Every placed entity's own `Rider` rows in a decompressed placement block, in record order, by entity key (the
/// captures' container holds such rows: 47 of the mid-mission capture's 961 are placed keys'). A chunk that does not
/// divide into `[u32 key][8-byte record]` is an error.
pub fn placed_riders(block: &[u8]) -> Result<std::collections::HashMap<u32, Vec<Rider>>, String> {
    let mut out: std::collections::HashMap<u32, Vec<Rider>> = std::collections::HashMap::new();
    for c in crate::placement::comp_inventory(block) {
        if c.info_name.as_deref() != Some(RIDER_CLASS) {
            continue;
        }
        let (Some(off), Some(size)) = (c.data_off, c.data_size) else { continue };
        let data = block.get(off..off + size).ok_or_else(|| format!("{RIDER_CLASS}: {size} data bytes at {off} run past the block"))?;
        if data.len() % 12 != 0 {
            return Err(format!("{RIDER_CLASS}: {} data bytes are not whole 12-byte records", data.len()));
        }
        for r in data.as_chunks::<12>().0 {
            let rows = out.entry(u32::from_le_bytes([r[0], r[1], r[2], r[3]])).or_default();
            let rider = rider_of(&r[4..])?;
            match rows.iter_mut().find(|o| o.seat == rider.seat) {
                Some(o) => *o = rider,
                None => rows.push(rider),
            }
        }
    }
    Ok(out)
}
