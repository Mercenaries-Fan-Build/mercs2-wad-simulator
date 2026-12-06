//! A population unit's asset bundle — the assets the population lists request, release and wait for when
//! they load a unit (PC v1.0, `mercs2_population::lists`).
//!
//! **The map** (`0x16E8B00` keys / `0x16E8300` bundles, 0x200 slots, `FUN_008242B0` probe). The first lookup
//! (`0x4FBC70` with `[0x1175D1C]` == 0) builds it whole (`0x5011A0` -> `[0x245DF14]` = `0x4E9A20`): the rows of
//! the `PopulationList` container `0xDF8590` in dense order give their record's first word (the unit); every
//! distinct non-zero one (a local 0x200-slot set, `0x50B250`) goes, in first-seen order, to `0x4E98F0` ->
//! `[0x2459540]` = `0x247EB40`, which allocates one 0x14-byte bundle per unit (`[0x1175D1C]`, count
//! `[0x1175D90]`), fills bundle i from unit i (`0x4E9A10` -> `[0x245E370]` = `0x632E10`) and inserts unit i
//! into the map (`0x4EA9A0`). A unit the map lacks later gets its own (`0x4E99A0`, at most 0x40, `[0x1175D20]`);
//! in vanilla every listed unit is in the first build ([`first_build_units`]).
//!
//! **The bundle** (`0x632E10(bundle, unit)`): `+0x10` the count and `+8` the references `{key, type}`, gathered
//! by `0x4E9C00(unit, buf, 100)` ([`BundleSource::gather`]), then, when more than one, sorted ascending by (type,
//! key) unsigned (`0x4EAB20` -> `[0x2459F9C]` = `0x2489CA0`, compares `+4` then `+0`) and stripped of repeats by
//! [`exe_dedup`] (`0x4EAC40` -> `[0x245A100]` = `0x248BC80`, compares both words), which drops more than repeats
//! (retail defect #58: with a plain removal of repeats instead, 5 shipped bundles would differ, and 8 with one in the
//! linked-unit pass below). `+0xC` = whether the unit carries the
//! `Label` `0x2B8D1FDF` (`0x649440` on `0xDF8108`); when it does and its `ModelName` is non-zero, `+0` / `+4` =
//! `{model, 0x5B724250}` (`0x6330E3`), which the request asks for at priority 1 before the references
//! (`0x4E9570` -> `0x873F20`).
//!
//! **The references** (`0x4E9C00`, recursive, `cap` the room left): the unit's `ModelName` when non-zero
//! (`{model, 0x5B724250}`, `0x4E9C48`); then, when it has a `HumanAnimationSystem` record (`0x5857E0` on
//! `0x17BCCC8`), its word `+4` as a `HumanStateTable` (`0xECE70371`) and its word `+0` as an `animationtable`
//! (`0x207359C7`), both with no zero check, and its word `+8` as a `facefxactor` (`0x1CF649BB`) when non-zero;
//! then the units linked from it — the secondary key (`+0x60`) of its `PhysicalLink` (`0xDF6D88`), `RiderLink`
//! (`0xDF8408`), `SeatLink` (`0xDF8188`) and `EntranceLink` (`0xDF8208`) rows and the record word `+4` of its
//! `Rider` rows (`0xDF8388`), 0 and -1 skipped, at most 0x80, sorted as signed words (`0x4EACC0` -> `[0x245E5B4]`
//! = `0x533C90`) and stripped by [`exe_dedup`] (`0x4EADB0` -> `[0x245F6FC]` = `0x59C7A0`, the same code on words) —
//! each gathered the same way after it, into the room left. A record's secondary key is its first word when the
//! class's `COMP` info marks it keyed ([`Component::keyed`]), else 0. A container keeps one row per owner and
//! sub-key ([`WorldEntity::link_rows`], the add `FUN_00649180` read): `NAME` (record word `+8`) for `PhysicalLink`,
//! `SeatLink` and `EntranceLink`, the secondary key for `RiderLink`, the seat hash (word `+0`) for `Rider`. A later
//! record with the same sub-key rewrites the row and keeps its secondary key, so an owner with two records naming the
//! same `NAME` links one unit (gate P5's emulator child lists: three shipped units differ without it).
//!
//! Gate P5 (`mercs2_engine/tests/unit_bundle_retail.rs`): the first build's order, map slots, head words, label flags
//! and references equal both captures' map (equal in both); every gather equals, in order, what `0x4E9C00` wrote when
//! the notes emulator ran it on the mid-mission capture's containers (`gates/p5_unit_bundles_emu.py`).

use std::collections::{BTreeMap, BTreeSet};

use crate::model_name::template_model_names;
use crate::types::{TYPE_HASH_ANIM_STATE_MACHINE, TYPE_HASH_FACEFX_ACTOR, TYPE_HASH_MODEL, TYPE_HASH_STANCE};
use crate::worldentity::{Component, Payload, SubKey, WorldEntity};

/// `0x632E10` passes 100 as the room for a unit's references (`0x632E5A`).
pub const MAX_REFERENCES: usize = 100;
/// `0x4E9C00` collects at most 0x80 linked units (`0x4E9D17`).
pub const MAX_LINKED: usize = 0x80;
/// The label that gives a bundle its `+0` model (`0x632F99`).
pub const MODEL_LABEL: u32 = 0x2B8D_1FDF;
/// The classes whose rows link a unit to the units gathered after it, in `0x4E9C00`'s order, and whether the
/// linked unit is the row's secondary key (`false`: the record's word `+4`, `Rider`).
pub const LINK_CLASSES: [(&str, bool); 5] =
    [("PhysicalLink", true), ("RiderLink", true), ("SeatLink", true), ("EntranceLink", true), ("Rider", false)];
/// The sub-key each of [`LINK_CLASSES`]' readers passes the add `FUN_00649180` ([`SubKey`]).
const LINK_SUB_KEYS: [SubKey; 5] = [SubKey::Word(2), SubKey::Secondary, SubKey::Word(2), SubKey::Word(2), SubKey::Word(0)];

/// One asset a bundle names: `{key, type}` as the exe holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetRef {
    pub key: u32,
    pub type_hash: u32,
}

/// A unit's bundle as `0x632E10` fills it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitBundle {
    /// `+0` / `+4`: the unit's model when it carries [`MODEL_LABEL`] and has one.
    pub head: Option<AssetRef>,
    /// `+0xC`: whether the unit carries [`MODEL_LABEL`].
    pub labelled: bool,
    /// `+8` / `+0x10`: the references, sorted by (type, key) and without repeats.
    pub refs: Vec<AssetRef>,
}

/// The template records the bundle reads, by unit.
#[derive(Clone, Debug, Default)]
pub struct BundleSource {
    models: BTreeMap<u32, u32>,
    animation: BTreeMap<u32, [u32; 3]>,
    links: BTreeMap<u32, Vec<u32>>,
    labels: BTreeMap<u32, BTreeSet<u32>>,
}

fn word(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]])
}

fn fixed<'a>(c: &Component, p: &'a Payload, keys: &[u32], min: usize) -> Result<&'a [u8], String> {
    match p {
        Payload::Fixed(b) if b.len() >= min => Ok(b),
        p => Err(format!("{}: keys {keys:08X?}: payload {p:?} is not a fixed record of at least {min} bytes", c.class)),
    }
}

/// The words of each template's `HumanAnimationSystem` record (container `0x17BCCC8`, `0x34` bytes): `+0` its
/// `animationtable`, `+4` its `HumanStateTable`, `+8` its `facefxactor`, …, `+0x28` / `+0x2C` / `+0x30` what the soldier
/// node's Init `0x73B550` reads (node `+0x1598` / `+0x159C` / `+0x15A0`). An error for a record of another shape or a key
/// with two records.
pub fn human_animation_system_records(we: &WorldEntity) -> Result<BTreeMap<u32, [u32; 13]>, String> {
    let mut out = BTreeMap::new();
    for c in we.groups_of("HumanAnimationSystem") {
        for r in &c.records {
            let b = fixed(c, &r.payload, &r.keys, 0x34)?;
            let words: [u32; 13] = std::array::from_fn(|i| word(b, i));
            for &k in &r.keys {
                if out.insert(k, words).is_some() {
                    return Err(format!("HumanAnimationSystem: unit 0x{k:08X} has two records"));
                }
            }
        }
    }
    Ok(out)
}

impl BundleSource {
    /// Read the records from the template container. An error for a record of another shape or a unit with two
    /// `HumanAnimationSystem` records.
    pub fn from_worldentity(we: &WorldEntity) -> Result<BundleSource, String> {
        let models = template_model_names(we)?;
        let animation = human_animation_system_records(we)?.into_iter().map(|(k, w)| (k, [w[0], w[1], w[2]])).collect();
        let mut links: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for ((class, secondary), sub) in LINK_CLASSES.into_iter().zip(LINK_SUB_KEYS) {
            // the rows the class's container keeps ([`WorldEntity::link_rows`]; see the module docs)
            for (k, rows) in we.link_rows(class, sub)? {
                let list = links.entry(k).or_default();
                for r in rows {
                    let min = if secondary { 12 } else { 8 };
                    if r.record.len() < min {
                        return Err(format!("{class}: template 0x{k:08X}: a record of {} bytes, not at least {min}", r.record.len()));
                    }
                    list.push(if secondary { r.secondary } else { word(r.record, 1) });
                }
            }
        }
        let mut labels: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        for c in we.groups_of("Label") {
            for r in &c.records {
                let b = fixed(c, &r.payload, &r.keys, 4)?;
                for &k in &r.keys {
                    labels.entry(k).or_default().insert(word(b, 0));
                }
            }
        }
        Ok(BundleSource { models, animation, links, labels })
    }

    /// The bundle `0x632E10` builds for `unit`.
    pub fn bundle(&self, unit: u32) -> Result<UnitBundle, String> {
        let mut refs = self.gather(unit)?;
        if refs.len() > 1 {
            refs.sort_by_key(|r| (r.type_hash, r.key));
            exe_dedup(&mut refs);
        }
        let labelled = self.labels.get(&unit).is_some_and(|l| l.contains(&MODEL_LABEL));
        let head = match self.models.get(&unit).copied().unwrap_or(0) {
            m if labelled && m != 0 => Some(AssetRef { key: m, type_hash: TYPE_HASH_MODEL }),
            _ => None,
        };
        Ok(UnitBundle { head, labelled, refs })
    }

    /// What `0x4E9C00(unit, buf, 100)` writes, in its order, before the sort.
    pub fn gather(&self, unit: u32) -> Result<Vec<AssetRef>, String> {
        let mut refs = Vec::new();
        self.references(unit, MAX_REFERENCES, &mut Vec::new(), &mut refs)?;
        Ok(refs)
    }

    /// `0x4E9C00(unit, out, cap)`: append `unit`'s references, stopping when `cap` are written, then its linked
    /// units' into the room left (a linked unit gets no call once none is left, `0x4EA0B3`). The linked units are
    /// sorted as signed words (`0x533C90`) and de-duplicated by [`exe_dedup`] (`0x59C7A0`). Errors: more than 0x80
    /// linked units (the exe keeps the first 0x80 in its containers' index order, which the port does not have) and
    /// a unit linked back into its own chain (retail recurses until the stack runs out).
    fn references(&self, unit: u32, cap: usize, path: &mut Vec<u32>, out: &mut Vec<AssetRef>) -> Result<(), String> {
        if unit == 0 || unit == u32::MAX {
            return Ok(());
        }
        if path.contains(&unit) {
            return Err(format!("0x4E9C00: unit 0x{unit:08X} links back into its own chain {path:08X?}; retail recurses until the stack runs out"));
        }
        let start = out.len();
        let mut own = Vec::new();
        if let Some(&m) = self.models.get(&unit).filter(|&&m| m != 0) {
            own.push(AssetRef { key: m, type_hash: TYPE_HASH_MODEL });
        }
        if let Some(&[table, state, face]) = self.animation.get(&unit) {
            own.push(AssetRef { key: state, type_hash: TYPE_HASH_ANIM_STATE_MACHINE });
            own.push(AssetRef { key: table, type_hash: TYPE_HASH_STANCE });
            if face != 0 {
                own.push(AssetRef { key: face, type_hash: TYPE_HASH_FACEFX_ACTOR });
            }
        }
        // each write is followed by `cmp count, cap; jge return` (0x4E9C4F, 0x4E9C87, 0x4E9CA6, 0x4E9CC3)
        if own.len() >= cap {
            out.extend_from_slice(&own[..cap]);
            return Ok(());
        }
        out.extend_from_slice(&own);
        let mut linked: Vec<u32> = self.links.get(&unit).into_iter().flatten().copied().filter(|&k| k != 0 && k != u32::MAX).collect();
        if linked.len() > MAX_LINKED {
            return Err(format!("0x4E9C00: unit 0x{unit:08X} links {} units; the exe keeps the first {MAX_LINKED} in its containers' index order", linked.len()));
        }
        if linked.len() > 1 {
            linked.sort_unstable_by_key(|&k| k as i32);
            exe_dedup(&mut linked);
        }
        path.push(unit);
        for k in linked {
            let room = cap - (out.len() - start);
            if room == 0 {
                break;
            }
            self.references(k, room, path, out)?;
        }
        path.pop();
        Ok(())
    }
}

/// The exe's removal of repeats from a sorted array (`0x248BC80` for the references, `0x59C7A0` for the linked
/// units; the same code). It finds the first element equal to the one before it at `d`, then copies each element
/// that differs from the last one it kept, starting its scan at `d + 2`: the element at `d + 1` is never looked
/// at, so it is dropped even when it is no repeat. An array of at most one element, or with no repeat, stays as it is.
pub fn exe_dedup<T: PartialEq + Copy>(a: &mut Vec<T>) {
    let n = a.len();
    if n <= 1 {
        return;
    }
    let Some(d) = (1..n).find(|&i| a[i] == a[i - 1]) else { return };
    let (mut kept, mut last, mut i) = (d, d, d + 1);
    while i < n && i != n - 1 {
        i += 1;
        if a[i] == a[last] {
            continue;
        }
        a[kept] = a[i];
        kept += 1;
        last = i;
    }
    a.truncate(kept);
}

/// The units of the map's first build (`0x4E9A20`), in bundle order: every distinct non-zero unit of the
/// `PopulationList` records, in data order. An error for a record that is not `{UnitId, ProbabilityWeight}`.
pub fn first_build_units(we: &WorldEntity) -> Result<Vec<u32>, String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for c in we.groups_of("PopulationList") {
        for r in &c.records {
            let unit = match &r.payload {
                Payload::Fixed(b) if b.len() == 8 => word(b, 0),
                p => return Err(format!("PopulationList: payload {p:?} is not {{UnitId, ProbabilityWeight}}")),
            };
            if !r.keys.is_empty() && unit != 0 && seen.insert(unit) {
                out.push(unit);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dedup(v: &[u32]) -> Vec<u32> {
        let mut v = v.to_vec();
        exe_dedup(&mut v);
        v
    }

    /// `0x248BC80` / `0x59C7A0`: from the first repeat at `d`, the scan starts at `d + 2`.
    #[test]
    fn the_exe_dedup_drops_the_element_after_the_first_repeat() {
        assert_eq!(dedup(&[]), Vec::<u32>::new());
        assert_eq!(dedup(&[7]), vec![7]);
        assert_eq!(dedup(&[1, 2, 3]), vec![1, 2, 3]);
        assert_eq!(dedup(&[1, 1]), vec![1]);
        assert_eq!(dedup(&[1, 1, 2]), vec![1]);
        assert_eq!(dedup(&[1, 1, 2, 3]), vec![1, 3]);
        assert_eq!(dedup(&[1, 1, 2, 3, 4]), vec![1, 3, 4]);
        // unit 0x80004743's sorted references: [AT, AT, 80659E62, B0A0930E, B0A0930E, HST, HST] keep AT, B0A0930E, HST
        assert_eq!(dedup(&[1, 1, 2, 3, 3, 4, 4]), vec![1, 3, 4]);
        assert_eq!(dedup(&[5, 1, 1, 2, 2, 3, 6, 7]), vec![5, 1, 2, 3, 6, 7]);
    }
}
