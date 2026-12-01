//! What a layer holds: its role (`docs/modernization/workshop_pages/level_editor.md`, Layer taxonomy).
//!
//! The rules are data, `data/layer_roles.tsv`. A script's slot decides before a name does: `oiljob008`
//! puts two `_captured` layers in `sDestroyedLayer`. A layer no rule holds of has no role.

use std::collections::{BTreeMap, BTreeSet};

use mercs2_formats::hash::pandemic_hash_m2;

use crate::layers::LayerRow;
use crate::level_scripts::Target;

const RULES: &str = include_str!("../data/layer_roles.tsv");

#[derive(Clone, Debug, PartialEq, Eq)]
enum Match {
    /// A slot's field name.
    Slot(String),
    /// A name pattern, in lower case.
    Name(String),
}

/// The role rules, first that holds first. A rule of no role ends the search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Roles(Vec<(Option<String>, Match)>);

impl Roles {
    /// The rules this build carries.
    pub fn shipped() -> Roles {
        Roles::parse(RULES).unwrap_or_else(|e| panic!("data/layer_roles.tsv: {e}"))
    }

    fn parse(text: &str) -> Result<Roles, String> {
        let mut lines = text.lines().enumerate().filter(|(_, l)| !l.starts_with('#'));
        match lines.next() {
            Some((_, "role\tmatch\tpattern")) => {}
            other => return Err(format!("no header, but {other:?}")),
        }
        let mut rules = Vec::new();
        for (i, l) in lines {
            let (role, rule) = match l.split('\t').collect::<Vec<_>>()[..] {
                [role, "slot", field] => (role, Match::Slot(field.to_string())),
                [role, "name", pattern] => (role, Match::Name(pattern.to_ascii_lowercase())),
                _ => return Err(format!("line {}: {l:?} is not role, slot or name, pattern", i + 1)),
            };
            rules.push((Some(role.to_string()).filter(|r| r != "-"), rule));
        }
        Ok(Roles(rules))
    }

    /// The roles, in the order the rules first name them.
    pub fn names(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for role in self.0.iter().filter_map(|(role, _)| role.as_ref()) {
            if !out.contains(&role.as_str()) {
                out.push(role);
            }
        }
        out
    }

    /// The role of the layer called `name` in `level`, bound to `slots`.
    pub fn role(&self, level: &str, name: &str, slots: &BTreeSet<&str>) -> Option<&str> {
        let (level, name) = (level.to_ascii_lowercase(), name.to_ascii_lowercase());
        let holds = |m: &Match| match m {
            Match::Slot(field) => slots.contains(field.as_str()),
            Match::Name(pattern) => is_match(pattern.replace("{level}", &level).as_bytes(), name.as_bytes()),
        };
        self.0.iter().find(|(_, m)| holds(m)).and_then(|(role, _)| role.as_deref())
    }

    /// The role of each of `rows`, by hash. A row with no role is one no rule holds of, or one with no
    /// name and no slot.
    pub fn of<'r>(&'r self, level: &str, rows: &[LayerRow], targets: &[Target]) -> BTreeMap<u32, Option<&'r str>> {
        let mut slots: BTreeMap<u32, BTreeSet<&str>> = BTreeMap::new();
        for (field, layer) in targets.iter().flat_map(|t| &t.slots) {
            slots.entry(pandemic_hash_m2(layer)).or_default().insert(field);
        }
        let none = BTreeSet::new();
        rows.iter().map(|r| (r.hash, self.role(level, r.name.as_deref().unwrap_or_default(), slots.get(&r.hash).unwrap_or(&none)))).collect()
    }
}

/// Whether `name` is `pattern`: `*` is any run, `?` one character, `#` one digit.
fn is_match(pattern: &[u8], name: &[u8]) -> bool {
    match (pattern.first(), name.first()) {
        (None, None) => true,
        (Some(b'*'), _) => is_match(&pattern[1..], name) || !name.is_empty() && is_match(pattern, &name[1..]),
        (Some(b'#'), Some(c)) if c.is_ascii_digit() => is_match(&pattern[1..], &name[1..]),
        (Some(b'#'), _) => false,
        (Some(b'?'), Some(_)) => is_match(&pattern[1..], &name[1..]),
        (Some(p), Some(c)) if p == c => is_match(&pattern[1..], &name[1..]),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role(name: &str, slots: &[&str]) -> Option<String> {
        Roles::shipped().role("vz", name, &slots.iter().copied().collect()).map(str::to_string)
    }

    #[test]
    fn a_pattern_matches_whole_names() {
        for (p, n, want) in [
            ("a*c", "abbc", true),
            ("a*c", "ac", true),
            ("a*c", "acd", false),
            ("a??", "abc", true),
            ("a??", "ab", false),
            ("a##", "a01", true),
            ("a##", "a0b", false),
            ("a##", "a1", false),
            ("*", "", true),
        ] {
            assert_eq!(is_match(p.as_bytes(), n.as_bytes()), want, "{p} {n}");
        }
    }

    #[test]
    fn a_slot_decides_before_the_name() {
        assert_eq!(role("vz_state_gurjob005_captured", &["sDestroyedLayer"]).as_deref(), Some("Destroyed"));
        assert_eq!(role("vz_state_gurjob005_captured", &[]).as_deref(), Some("Captured"));
        assert_eq!(role("Vz_State_GurJob002_01", &["sDefenseLayer"]).as_deref(), Some("Defenses"));
    }

    /// Both slots of `alljob002`'s staging layers; the verified one has no role of its own.
    #[test]
    fn a_layer_verified_and_staging_is_staging() {
        assert_eq!(role("vz_state_alljob002_01_staging", &["sVerifiedLayer", "sStagingLayer"]).as_deref(), Some("Staging"));
    }

    #[test]
    fn a_name_is_its_levels_and_in_any_case() {
        assert_eq!(role("VZ_LowResTerrain", &[]).as_deref(), Some("Terrain"));
        assert_eq!(role("dlc01_terrain", &[]), None);
        assert_eq!(Roles::shipped().role("dlc01", "dlc01_terrain", &BTreeSet::new()), Some("Terrain"));
        assert_eq!(role("", &[]), None);
    }

    /// `dlc01`'s: a state layer no rule knows is not an area.
    #[test]
    fn a_level_with_other_names_has_the_roles_its_names_say() {
        let of = |name: &str| Roles::shipped().role("dlc01", name, &BTreeSet::new()).map(str::to_string);
        assert_eq!(of("dlc01_state_missionhub"), None);
        assert_eq!(of("dlc01_caicara_foliage").as_deref(), Some("Foliage"));
        assert_eq!(of("dlc01_dlccon004_roads").as_deref(), Some("Roads"));
        assert_eq!(of("dlc01_dlccon004").as_deref(), Some("Mission"));
        assert_eq!(of("dlc01_dlccon002_race").as_deref(), Some("Mission part"));
        assert_eq!(of("dlc01_speedcity").as_deref(), Some("Area"));
    }

    #[test]
    fn a_line_that_is_not_a_rule_is_refused() {
        assert!(Roles::parse("role\tmatch\tpattern\nArea\tregex\tx").unwrap_err().contains("line 2"));
        assert!(Roles::parse("Area\tname\tx").is_err());
    }
}
