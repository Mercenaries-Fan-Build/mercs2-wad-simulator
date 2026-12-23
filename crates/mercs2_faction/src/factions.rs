//! The eight faction identities + the recovered initial-relation policy (code map §3).
//!
//! `mrxfactionmanager.lua` keys the relation matrix by faction **GUID**
//! (`tFactionData.uGuid = Pg.GetGuidByName(sFactionTemplate)`). The crate is otherwise GUID-agnostic
//! (`u32` keys), but the eight template names, their abbreviations, the mutable-attitude gate, and the
//! initial relations are recovered policy, so we pin them here.

use mercs2_formats::hash::pandemic_hash_m2;

/// The eight faction templates (`_tFactions :66`), in the [`crate::components::Suspect`] slot order
/// (8 factions × 1 dword). Abbreviations: All=Allied, Chi=China, Civ=Civ, Gur=Guerilla, Oil=OC,
/// Pir=Pirate, Pmc=PMC, Vza=VZ.
pub const FACTION_TEMPLATES: [&str; 8] =
    ["Allied", "China", "Civ", "Guerilla", "OC", "Pirate", "PMC", "VZ"];

/// The three-letter abbreviations paired with [`FACTION_TEMPLATES`] (same order).
pub const FACTION_ABBREVS: [&str; 8] = ["All", "Chi", "Civ", "Gur", "Oil", "Pir", "Pmc", "Vza"];

/// The **mutable-attitude** factions (`CanAttitudeBeMutable :512`): only these get a HUD meter and can
/// change their attitude toward the PMC. Civ / PMC / VZ are fixed.
pub const DYNAMIC_FACTIONS: [&str; 5] = ["Allied", "China", "Guerilla", "OC", "Pirate"];

/// Whether a faction template has a mutable attitude (a meter + can change vs the PMC).
pub fn is_dynamic(template: &str) -> bool {
    DYNAMIC_FACTIONS.iter().any(|t| t.eq_ignore_ascii_case(template))
}

/// The faction GUID key for a template name. The engine resolves this via `Pg.GetGuidByName`, a
/// name-registry lookup; the m2 hash of the template name is the faithful hashing primitive behind
/// that registry, so we use it as the GUID key here.
///
/// **Honesty:** `Pg.GetGuidByName` may return a registry *handle* rather than the raw m2 hash (the
/// name registry's value bit-31 can flag a template handle). If the game supplies real GUIDs, feed
/// those to [`crate::FactionWorld`] instead — this helper is the standalone default.
pub fn faction_guid(template: &str) -> u32 {
    pandemic_hash_m2(template)
}

/// The self-relation every faction holds toward itself (`:73` etc.) — `+100`.
pub const SELF_RELATION: i32 = 100;

/// The nine factions of the co-op relation table, by the index `FUN_006FC3A0` turns into a name (jump table `0x006FC47C`,
/// strings `0x00BB1390`..`0x00BB13B8` and `0x00BD1A84`..`0x00BD1A8C`). The eight of [`FACTION_TEMPLATES`] with `Police`
/// ahead of `VZ`.
pub const RELATION_TABLE_FACTIONS: [&str; 9] = ["Allied", "China", "Civ", "Guerilla", "OC", "Pirate", "PMC", "Police", "VZ"];

/// The relations of the table: each faction toward the eight others.
pub const RELATION_TABLE_LEN: usize = 9 * 8;

/// The Lua module and function a client calls once the table is applied (`0x006F8B8D`..`0x006F8B9D`: the module hash
/// `0xB2CEC5F5`, the name at `0x00BD187C`).
pub const CACHED_RELATIONS_MODULE: &str = "MrxFactionManager";
pub const CACHED_RELATIONS_CALL: &str = "NetInitializeClientFactionRelations";

/// The value as `fld m32` / `fstp m32` hand it on (`0x006F8B04`, `0x006F8B0E`): a signalling NaN comes out quiet.
fn fld_fstp(v: f32) -> f32 {
    if v.is_nan() {
        f32::from_bits(v.to_bits() | 0x0040_0000)
    } else {
        v
    }
}

/// `FUN_006F8AE0`, the worker of `Net.ApplyCachedFactionRelations`: on a client (`[0x00DFBD77] != 0`), sets every relation
/// of the table the host sent (`0x00F77EE8`, row per faction, the faction's own column left out) through `set(from, to,
/// value)` (`0x00588270`), in row order, then has `call(module, function)` run [`CACHED_RELATIONS_CALL`] (`0x005A0CC0`,
/// one `nil` argument). Off a client it does nothing.
pub fn apply_cached_relations(
    client: bool,
    table: &[f32; RELATION_TABLE_LEN],
    mut set: impl FnMut(&'static str, &'static str, f32),
    call: impl FnOnce(&'static str, &'static str),
) {
    if !client {
        return;
    }
    let pairs = RELATION_TABLE_FACTIONS
        .iter()
        .flat_map(|&from| RELATION_TABLE_FACTIONS.iter().filter(move |&&to| to != from).map(move |&to| (from, to)));
    for ((from, to), &value) in pairs.zip(table) {
        set(from, to, fld_fstp(value));
    }
    call(CACHED_RELATIONS_MODULE, CACHED_RELATIONS_CALL);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eight_templates_and_abbrevs_aligned() {
        assert_eq!(FACTION_TEMPLATES.len(), 8);
        assert_eq!(FACTION_ABBREVS.len(), 8);
        assert_eq!(FACTION_TEMPLATES[6], "PMC");
        assert_eq!(FACTION_ABBREVS[6], "Pmc");
    }

    #[test]
    fn dynamic_gate() {
        assert!(is_dynamic("Allied"));
        assert!(is_dynamic("oc")); // case-insensitive
        assert!(!is_dynamic("Civ"));
        assert!(!is_dynamic("PMC"));
        assert!(!is_dynamic("VZ"));
    }

    #[test]
    fn guids_are_distinct_and_stable() {
        let guids: Vec<u32> = FACTION_TEMPLATES.iter().map(|t| faction_guid(t)).collect();
        for (i, a) in guids.iter().enumerate() {
            for (j, b) in guids.iter().enumerate() {
                if i != j {
                    assert_ne!(a, b, "faction guids must be distinct");
                }
            }
        }
        assert_eq!(faction_guid("PMC"), pandemic_hash_m2("PMC"));
    }
}
