//! The `Health` component (descriptor `0x017BBF58`, stride 8): `TestFloat`, then the bits
//! `Invincible`, `Unkillable` and `UseNodeHealthInHud` — read by field name through its `schm`, from
//! the placed entities of a block and from the worldentity templates. A key's row is its own, else its
//! template's (`Transform.Parent`): the component lookup `FUN_005857E0` falls back to it (the notes
//! repo's
//! [`havok_contact/n10/buoyancy_action_spec.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/buoyancy_action_spec.md)
//! §3.5, read for the `Buoyancy` container with its flag bit 3 clear). That the `Health` container
//! (descriptor `0x017BBF58`, looked up at `0x50FC64`–`0x50FC83`) takes the same path, and that an own
//! row wins over the template's when both exist, is INFERRED: no read of that container's flags and
//! no captured object carrying both rows has been checked. The TINY slot rule `FUN_0050FBA0` reads `+0` (`0x50FC74`): a slot whose object has no
//! RuntimeHealth and a `TestFloat` of 0.0 is ruined.

use std::collections::{BTreeMap, HashMap};

use crate::hash::pandemic_hash_m2;
use crate::schema::FieldValue;
use crate::worldentity::{Payload, WorldEntity};

/// The `Health` component class.
pub const CLASS: &str = "Health";
/// Its first field, `+0`.
const FIELD: &str = "TestFloat";

/// Every placed entity's own `TestFloat` in a decompressed placement block or a layer container
/// ([`crate::ucfx::placement_containers`]), by entity key. A malformed block, a group whose data does
/// not divide into records, a record without a float `TestFloat`, or a key with two records is an
/// error.
pub fn placed_health(block: &[u8]) -> Result<HashMap<u32, f32>, String> {
    let field = pandemic_hash_m2(FIELD);
    let (containers, issues) = crate::ucfx::placement_containers(block, CLASS);
    if !issues.is_empty() {
        return Err(format!("{CLASS}: the UCFX walk reported {issues:?}"));
    }
    let mut out = HashMap::new();
    for c in &containers {
        for g in crate::schema::parse_comp_groups(c) {
            if g.name.as_deref() != Some(CLASS) {
                continue;
            }
            let schema = g.schema().ok_or_else(|| format!("{CLASS}: a COMP group has no readable schm"))?;
            let Some(data) = g.data.as_deref() else { continue };
            let recs = schema
                .deserialize_records(data)
                .ok_or_else(|| format!("{CLASS}: {} data bytes do not divide into {}-byte records", data.len(), schema.record_stride()))?;
            for r in recs {
                let Some(FieldValue::F32(v)) = r.get(field) else {
                    return Err(format!("{CLASS}: key 0x{:08X} has no float {FIELD}", r.entity_key));
                };
                if out.insert(r.entity_key, v).is_some() {
                    return Err(format!("{CLASS}: entity 0x{:08X} has two records", r.entity_key));
                }
            }
        }
    }
    Ok(out)
}

/// Every worldentity template's `TestFloat`, by template key. A key named by two records, or a record
/// without a float `TestFloat`, is an error.
pub fn template_health(we: &WorldEntity) -> Result<BTreeMap<u32, f32>, String> {
    let field = pandemic_hash_m2(FIELD);
    let mut out = BTreeMap::new();
    for c in we.groups_of(CLASS) {
        for r in &c.records {
            let Payload::Fixed(b) = &r.payload else {
                return Err(format!("{CLASS}: a record of keys {:08X?} is not fixed-size", r.keys));
            };
            let v = match c.schema.read_payload(b).into_iter().find(|(k, _)| *k == field) {
                Some((_, FieldValue::F32(v))) => v,
                other => return Err(format!("{CLASS}: keys {:08X?}: {FIELD} is {other:?}, not a float", r.keys)),
            };
            for &k in &r.keys {
                if out.insert(k, v).is_some() {
                    return Err(format!("{CLASS}: template 0x{k:08X} has two records"));
                }
            }
        }
    }
    Ok(out)
}
