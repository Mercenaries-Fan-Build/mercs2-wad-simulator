//! The `VehiclePart` component (container `0x00DF9010`, a 16-byte record `{NAME, TYPE, PartName, PartData}`)
//! read by field name through its `schm` from the worldentity templates. `TYPE` 1 is a brake lamp, 2 a
//! reverse lamp and 3 a front lamp; those numbers are the part ids of the switch `0x5139D0(part, on)`, whose
//! twin on the Xbox 360 (`FUN_82276610`) sets the enable bit of each node `PartName` names.

use std::collections::BTreeMap;

use crate::hash::pandemic_hash_m2;
use crate::schema::FieldValue;
use crate::worldentity::{Payload, WorldEntity};

/// The `VehiclePart` component class.
pub const CLASS: &str = "VehiclePart";

/// `Vehicle.SetParts`' part name `LightBrake` (`0x8194F448`), the switch's part id 1.
pub const PART_BRAKE: u32 = 1;
/// `LightReverse` (`0xDD45B6C3`), part id 2.
pub const PART_REVERSE: u32 = 2;
/// `LightFront` (`0x713975A4`), part id 3.
pub const PART_FRONT: u32 = 3;

/// `CtrlRotation` (`0xC0793C78`), part id 4: `0x513C00` switches the `BoneCtrlLocalRotation` controllers of the rows of `TYPE` 4.
pub const PART_ROTATION: u32 = 4;

/// One `VehiclePart` row of a template.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VehiclePart {
    pub name: u32,
    pub kind: u32,
    /// The model node (a HIER name hash) the part shows or hides.
    pub node: u32,
    pub data: u32,
}

/// The part id (1 to 3, the lamps) `Vehicle.SetParts` names by its string, `None` for any other name.
pub fn lamp_part_id(name: &str) -> Option<u32> {
    match pandemic_hash_m2(name) {
        0x8194_F448 => Some(PART_BRAKE),
        0xDD45_B6C3 => Some(PART_REVERSE),
        0x7139_75A4 => Some(PART_FRONT),
        _ => None,
    }
}

/// The part id of `CtrlRotation` ([`PART_ROTATION`]), `None` for any other name.
pub fn rotation_part_id(name: &str) -> Option<u32> {
    (pandemic_hash_m2(name) == 0xC079_3C78).then_some(PART_ROTATION)
}

/// Whether `Vehicle.SetParts` (`0x5E9AA0`) takes `name` as a part: the exe's switch maps eight name hashes to the
/// ids 1 to 8 and answers `true` for each; any other name goes to its argument-error tail `0x4B2A50`.
pub fn set_parts_name(name: &str) -> bool {
    matches!(pandemic_hash_m2(name), 0x8194_F448 | 0xDD45_B6C3 | 0x7139_75A4 | 0xC079_3C78 | 0x98F3_790F | 0x4905_C3BD | 0xE91F_1B2F | 0x3273_505D)
}

/// Every template's `VehiclePart` rows, by template key, in container order. A record that is not
/// fixed-size, or a row without one of the four words, is an error.
pub fn template_vehicle_parts(we: &WorldEntity) -> Result<BTreeMap<u32, Vec<VehiclePart>>, String> {
    let word = |values: &[(u32, FieldValue)], name: &str, keys: &[u32]| -> Result<u32, String> {
        match values.iter().find(|(k, _)| *k == pandemic_hash_m2(name)) {
            Some((_, FieldValue::U32(v))) => Ok(*v),
            other => Err(format!("{CLASS}: keys {keys:08X?}: {name} is {other:?}, not a word")),
        }
    };
    let mut out: BTreeMap<u32, Vec<VehiclePart>> = BTreeMap::new();
    for c in we.groups_of(CLASS) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{CLASS}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let values = c.schema.read_payload(b);
            let part = VehiclePart {
                name: word(&values, "NAME", &r.keys)?,
                kind: word(&values, "TYPE", &r.keys)?,
                node: word(&values, "PartName", &r.keys)?,
                data: word(&values, "PartData", &r.keys)?,
            };
            for &k in &r.keys {
                out.entry(k).or_default().push(part);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lamp_names_are_the_switch_ids() {
        assert_eq!(lamp_part_id("LightBrake"), Some(PART_BRAKE));
        assert_eq!(lamp_part_id("LightReverse"), Some(PART_REVERSE));
        assert_eq!(lamp_part_id("LightFront"), Some(PART_FRONT));
        assert_eq!(lamp_part_id("CtrlRotation"), None);
        assert_eq!(rotation_part_id("CtrlRotation"), Some(PART_ROTATION));
    }

    /// `Vehicle.SetParts` answers `true` for the exe's eight names and nothing else (`0x5E9AA0`).
    #[test]
    fn set_parts_answers_true_for_the_eight_names_only() {
        for name in ["LightBrake", "LightReverse", "LightFront", "CtrlRotation"] {
            assert!(set_parts_name(name), "{name}");
        }
        assert!(!set_parts_name("NoSuchPart"));
    }

    #[test]
    fn the_field_names_hash_to_the_retail_schema() {
        for (name, hash) in [("NAME", 0x1DE5_C824u32), ("TYPE", 0x28E1_0525), ("PartName", 0xAB45_283F), ("PartData", 0xCE4A_B1E2)] {
            assert_eq!(pandemic_hash_m2(name), hash, "{name}");
        }
    }
}
