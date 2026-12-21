//! `slot` evidence of [`crate::matcher`]: the same slot of the same table.
//!
//! A small function, a virtual method or a handler, has too few bytes and calls to tell it from its
//! neighbours, but it is held in a table, and the table is named by code that is already paired. Each image's
//! tables come from `exemap slots` ([`crate::slots`]); each function's data references, in instruction
//! order, and its mnemonic signature `sig` come from the fnsig export.
//!
//! **Table pairs.** Two tables correspond when corresponding things name them:
//!
//! * a pair of functions the matcher has accepted, whose lists of table references (a function's data
//!   references that are the start of a table or chain object, each table once, first occurrence first) have
//!   the same length: the k-th table of one is the k-th table of the other;
//! * two reviewed function tables of the same label (`data/function_tables.tsv`), one per image;
//! * a table pair already found, whose slot `i` holds a table or chain object on both sides (the chain).
//!
//! A table pair is used when neither table has another partner proposed (otherwise it is reported as
//! `slot-table-ambiguous` and nothing is chosen). RTTI vtables are left to `vtable` evidence.
//!
//! **Guards.** A table pair is rejected, with a `slot-count-differs`, `slot-shape-differs` or `slot-clash` row
//! of the conflicts file, and stays rejected for the rest of the match, when
//!
//! * its slot counts differ, or the slots that hold a function are not the same slots on both sides;
//! * any slot where both sides hold a function pairs one of them with another function of the other image in
//!   the accepted pairs (both sides paired differently, `slot-disagrees` in the report, or only one side paired
//!   with another function, `slot-clash`): a rejected pair would otherwise turn an accepted pair into a conflict.
//!
//! **Candidates.** Slot `i` of every remaining table pair gives the candidate pair (function of `a`, function of
//! `b`) with evidence `slot`, unless the two functions' mnemonic signatures differ or either has no fnsig
//! record: that is reported as `slot-signature-differs` and no candidate is made.
//!
//! The rule runs inside the fixpoint of [`crate::matcher::match_images`]: the slot candidates of a round are
//! recomputed from the pairs accepted before it, so new pairs name more tables.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::slots::{Inventory, Slot, Table};
use crate::Error;

/// A function's mnemonic signature and data references.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FnRefs {
    pub sig: String,
    pub drefs: Vec<u32>,
}

/// One image's tables and function references.
#[derive(Clone, Debug, Default)]
pub struct SlotData {
    pub inventory: Inventory,
    pub refs: HashMap<u32, FnRefs>,
    /// Each function's tables, once each, in the order of its data references; functions with none are absent.
    tables_of: HashMap<u32, Vec<u32>>,
    /// The reviewed function tables of the image ([`crate::functiontables`]): `(start, label)`. Two images' tables of one
    /// label are a table pair, with no function naming them.
    pub declared: Vec<(u32, String)>,
}

impl SlotData {
    pub fn new(inventory: Inventory, refs: HashMap<u32, FnRefs>) -> SlotData {
        let mut tables_of = HashMap::new();
        for (f, r) in &refs {
            let mut seen = BTreeSet::new();
            let list: Vec<u32> = r.drefs.iter().copied().filter(|d| inventory.tables.contains_key(d) && seen.insert(*d)).collect();
            if !list.is_empty() {
                tables_of.insert(*f, list);
            }
        }
        SlotData { inventory, refs, tables_of, declared: Vec::new() }
    }
}

/// Parse `sig` and `drefs` of a fnsig export (`file` names it in errors). A function without either, or an
/// entry that is no string, is an error; a data reference that is not `0x…` (`ext:<library>!<name>`) is skipped.
pub fn parse_fn_refs(text: &str, file: &str) -> Result<HashMap<u32, FnRefs>, Error> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| Error::new(format!("{file}: {e}")))?;
    let obj = v.as_object().ok_or_else(|| Error::new(format!("{file}: not a JSON object")))?;
    let mut m = HashMap::with_capacity(obj.len());
    for (k, rec) in obj {
        let addr = k.strip_prefix("0x").and_then(|h| u32::from_str_radix(h, 16).ok()).ok_or_else(|| Error::new(format!("{file}: function {k:?} is not 0x<hex>")))?;
        let sig = rec.get("sig").and_then(|s| s.as_str()).ok_or_else(|| Error::new(format!("{file} {k}: no string \"sig\" key")))?.to_string();
        let list = rec.get("drefs").and_then(|d| d.as_array()).ok_or_else(|| Error::new(format!("{file} {k}: no \"drefs\" array")))?;
        let mut drefs = Vec::with_capacity(list.len());
        for d in list {
            let s = d.as_str().ok_or_else(|| Error::new(format!("{file} {k}: \"drefs\" entry {d} is not a string")))?;
            if let Some(h) = s.strip_prefix("0x") {
                drefs.push(u32::from_str_radix(h, 16).map_err(|e| Error::new(format!("{file} {k}: dref {s:?}: {e}")))?);
            }
        }
        m.insert(addr, FnRefs { sig, drefs });
    }
    Ok(m)
}

/// Counts of one round.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlotStats {
    /// Accepted function pairs whose table-reference lists have the same length (and are not empty).
    pub function_pairs_naming_tables: usize,
    /// Accepted function pairs that name tables on both sides in lists of different lengths: no table pair.
    pub function_pairs_lists_differ: usize,
    /// Table pairs with a unique partner on each side (chain pairs included).
    pub table_pairs: usize,
    /// Of those, found through the chain.
    pub chain_pairs: usize,
    pub ambiguous_tables: usize,
    /// Table pairs left to `vtable` evidence.
    pub rtti_skipped: usize,
    /// Table pairs rejected in this round (`rejected_shape` and `rejected_clash` of them for those reasons; the
    /// rest for their slot counts).
    pub rejected_count: usize,
    pub rejected_shape: usize,
    pub rejected_clash: usize,
    /// Table pairs rejected so far, in this round and the earlier ones.
    pub dead_tables: usize,
    /// Distinct function pairs from here to `signature_differs`: slots with a function on each side whose two
    /// functions are paired with each other already.
    pub slots_agree: usize,
    /// Slots whose two functions are both paired already, with other functions.
    pub slots_disagree: usize,
    /// Slots with one function paired with another function.
    pub slots_one_sided: usize,
    /// Slots whose two functions are not paired yet.
    pub slots_new: usize,
    pub signature_differs: usize,
    /// Candidate pairs.
    pub candidates: usize,
}

/// What the slot rule found, for the conflicts file: `(reason, table a, table b or function, detail)`.
#[derive(Clone, Debug, Default)]
pub struct SlotReport {
    /// The counts of the first round, i.e. against the pairs the other evidence accepted.
    pub first: Option<SlotStats>,
    /// The counts of the last round.
    pub last: SlotStats,
    pub rounds: usize,
    pub rows: BTreeSet<(&'static str, u32, u32, String)>,
}

/// Table pairs with a unique partner on each side, and the tables with several.
type Partners = BTreeMap<u32, BTreeSet<u32>>;

fn unique(votes: &BTreeSet<(u32, u32)>) -> (BTreeSet<(u32, u32)>, Partners, Partners) {
    let mut by_a: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    let mut by_b: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    for (a, b) in votes {
        by_a.entry(*a).or_default().insert(*b);
        by_b.entry(*b).or_default().insert(*a);
    }
    let ok = votes.iter().filter(|(a, b)| by_a[a].len() == 1 && by_b[b].len() == 1).copied().collect();
    (ok, by_a, by_b)
}

fn fn_positions(t: &Table) -> Vec<usize> {
    t.slots.iter().enumerate().filter(|(_, s)| matches!(s, Slot::Fn(_))).map(|(i, _)| i).collect()
}

/// One round: the slot candidates (image `a` function, image `b` function) given the accepted pairs `fwd`
/// (`a` to `b`) and `back`. `dead` holds the table pairs rejected so far and grows.
pub fn round(
    a: &SlotData,
    b: &SlotData,
    fwd: &HashMap<u32, u32>,
    back: &HashMap<u32, u32>,
    dead: &mut BTreeSet<(u32, u32)>,
    report: &mut SlotReport,
) -> Result<BTreeSet<(u32, u32)>, Error> {
    let mut st = SlotStats::default();
    // Each count is of distinct function pairs: a stub held in many tables is one pair.
    let (mut agree, mut disagree, mut one_sided, mut fresh, mut sig_differs) =
        (BTreeSet::new(), BTreeSet::new(), BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let mut base: BTreeSet<(u32, u32)> = BTreeSet::new();
    let mut declared_pairs: BTreeSet<(u32, u32)> = BTreeSet::new();
    for (ta, la) in &a.declared {
        for (tb, _) in b.declared.iter().filter(|d| d.1 == *la) {
            base.insert((*ta, *tb));
            declared_pairs.insert((*ta, *tb));
        }
    }
    for (fa, fb) in fwd {
        let (Some(ta), Some(tb)) = (a.tables_of.get(fa), b.tables_of.get(fb)) else { continue };
        if ta.len() != tb.len() {
            st.function_pairs_lists_differ += 1;
            continue;
        }
        st.function_pairs_naming_tables += 1;
        base.extend(ta.iter().copied().zip(tb.iter().copied()));
    }
    // The chain: a table pair's slot `i` holding a table on both sides names that pair of tables. Repeat until
    // the pairs stop changing.
    let (mut pairs, _, _) = unique(&base);
    let mut rounds = 0;
    let (pairs, by_a, by_b) = loop {
        let mut votes = base.clone();
        for (ta, tb) in &pairs {
            let (Some(x), Some(y)) = (a.inventory.tables.get(ta), b.inventory.tables.get(tb)) else { continue };
            for (sx, sy) in x.slots.iter().zip(&y.slots) {
                if let (Slot::Obj(oa), Slot::Obj(ob)) = (sx, sy) {
                    votes.insert((*oa, *ob));
                }
            }
        }
        let (next, by_a, by_b) = unique(&votes);
        if next == pairs {
            break (next, by_a, by_b);
        }
        pairs = next;
        rounds += 1;
        if rounds > 64 {
            return Err(Error::new("slot evidence: the chain of table pairs does not settle after 64 rounds"));
        }
    };
    st.table_pairs = pairs.len();
    st.chain_pairs = pairs.iter().filter(|p| !base.contains(p)).count();
    for (t, bs) in by_a.iter().filter(|(_, v)| v.len() > 1) {
        st.ambiguous_tables += 1;
        report.rows.insert(("slot-table-ambiguous", *t, bs.iter().next().copied().unwrap_or(0), format!("a: {} partners {}", bs.len(), bs.iter().map(|x| format!("0x{x:08x}")).collect::<Vec<_>>().join(" "))));
    }
    for (t, as_) in by_b.iter().filter(|(_, v)| v.len() > 1) {
        st.ambiguous_tables += 1;
        report.rows.insert(("slot-table-ambiguous", as_.iter().next().copied().unwrap_or(0), *t, format!("b: {} partners {}", as_.len(), as_.iter().map(|x| format!("0x{x:08x}")).collect::<Vec<_>>().join(" "))));
    }
    let mut out = BTreeSet::new();
    for (ta, tb) in &pairs {
        let (x, y) = (&a.inventory.tables[ta], &b.inventory.tables[tb]);
        if x.rtti || y.rtti {
            st.rtti_skipped += 1;
            continue;
        }
        if dead.contains(&(*ta, *tb)) {
            continue;
        }
        // The slots with a function on both sides, counted against the accepted pairs.
        let mut clash: Option<String> = None;
        let mut skip: BTreeSet<usize> = BTreeSet::new();
        for (i, (sx, sy)) in x.slots.iter().zip(&y.slots).enumerate() {
            let (Slot::Fn(fa), Slot::Fn(fb)) = (sx, sy) else { continue };
            match (fwd.get(fa), back.get(fb)) {
                (Some(p), _) if p == fb => {
                    agree.insert((*fa, *fb));
                }
                (Some(p), Some(q)) => {
                    disagree.insert((*fa, *fb));
                    skip.insert(i);
                    clash.get_or_insert(format!("slot {i}: 0x{fa:08x} is paired with 0x{p:08x} and 0x{fb:08x} with 0x{q:08x}"));
                    report.rows.insert(("slot-disagrees", *ta, *tb, format!("slot {i}: 0x{fa:08x} paired with 0x{p:08x}, 0x{fb:08x} paired with 0x{q:08x}")));
                }
                (Some(p), None) => {
                    one_sided.insert((*fa, *fb));
                    skip.insert(i);
                    clash.get_or_insert(format!("slot {i}: 0x{fa:08x} is paired with 0x{p:08x}"));
                    report.rows.insert(("slot-clash", *ta, *tb, format!("slot {i}: 0x{fa:08x} paired with 0x{p:08x}, 0x{fb:08x} unpaired")));
                }
                (None, Some(q)) => {
                    one_sided.insert((*fa, *fb));
                    skip.insert(i);
                    clash.get_or_insert(format!("slot {i}: 0x{fb:08x} is paired with 0x{q:08x}"));
                    report.rows.insert(("slot-clash", *ta, *tb, format!("slot {i}: 0x{fa:08x} unpaired, 0x{fb:08x} paired with 0x{q:08x}")));
                }
                (None, None) => {
                    fresh.insert((*fa, *fb));
                }
            }
        }
        let reason = if x.slots.len() != y.slots.len() {
            Some(("slot-count-differs", format!("{} slots against {}", x.slots.len(), y.slots.len())))
        } else if fn_positions(x) != fn_positions(y) {
            Some(("slot-shape-differs", "the slots that hold a function are not the same slots".to_string()))
        } else {
            // A reviewed table is the same list in both images by definition: a slot an accepted pair contradicts
            // is left out, the table is kept.
            clash.filter(|_| !declared_pairs.contains(&(*ta, *tb))).map(|c| ("slot-clash", c))
        };
        if let Some((why, detail)) = reason {
            st.rejected_count += 1;
            match why {
                "slot-shape-differs" => st.rejected_shape += 1,
                "slot-clash" => st.rejected_clash += 1,
                _ => {}
            }
            dead.insert((*ta, *tb));
            if why != "slot-clash" {
                report.rows.insert((why, *ta, *tb, detail));
            }
            continue;
        }
        for (i, (sx, sy)) in x.slots.iter().zip(&y.slots).enumerate() {
            let (Slot::Fn(fa), Slot::Fn(fb)) = (sx, sy) else { continue };
            if skip.contains(&i) && declared_pairs.contains(&(*ta, *tb)) {
                continue;
            }
            match (a.refs.get(fa), b.refs.get(fb)) {
                (Some(r), Some(s)) if r.sig == s.sig => {
                    out.insert((*fa, *fb));
                }
                (Some(r), Some(s)) => {
                    sig_differs.insert((*fa, *fb));
                    report.rows.insert(("slot-signature-differs", *fa, *fb, format!("sig {} against {}", r.sig, s.sig)));
                }
                _ => {
                    sig_differs.insert((*fa, *fb));
                    report.rows.insert(("slot-signature-differs", *fa, *fb, "no fnsig record".to_string()));
                }
            }
        }
    }
    st.slots_agree = agree.len();
    st.slots_disagree = disagree.len();
    st.slots_one_sided = one_sided.len();
    st.slots_new = fresh.len();
    st.signature_differs = sig_differs.len();
    st.dead_tables = dead.len();
    st.candidates = out.len();
    if report.first.is_none() {
        report.first = Some(st.clone());
    }
    report.last = st;
    report.rounds += 1;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(slots: &[Slot]) -> Table {
        Table { rtti: false, slots: slots.to_vec() }
    }

    fn fnrefs(sig: &str, drefs: &[u32]) -> FnRefs {
        FnRefs { sig: sig.to_string(), drefs: drefs.to_vec() }
    }

    /// Image `a`: function 1 names table 0x100 {10, 11}; image `b`: function 101 names table 0x200 {110, 111}.
    fn images(a_slots: &[Slot], b_slots: &[Slot]) -> (SlotData, SlotData) {
        let a = SlotData::new(
            Inventory { tables: [(0x100, table(a_slots))].into() },
            [(1, fnrefs("s", &[0x100])), (10, fnrefs("p", &[])), (11, fnrefs("q", &[]))].into(),
        );
        let b = SlotData::new(
            Inventory { tables: [(0x200, table(b_slots))].into() },
            [(101, fnrefs("s", &[0x200])), (110, fnrefs("p", &[])), (111, fnrefs("q", &[]))].into(),
        );
        (a, b)
    }

    fn run(a: &SlotData, b: &SlotData, pairs: &[(u32, u32)]) -> (BTreeSet<(u32, u32)>, SlotReport) {
        let fwd: HashMap<u32, u32> = pairs.iter().copied().collect();
        let back: HashMap<u32, u32> = pairs.iter().map(|(x, y)| (*y, *x)).collect();
        let mut rep = SlotReport::default();
        let o = round(a, b, &fwd, &back, &mut BTreeSet::new(), &mut rep).unwrap();
        (o, rep)
    }

    #[test]
    fn a_table_named_by_a_paired_function_pairs_its_slots() {
        let (a, b) = images(&[Slot::Fn(10), Slot::Fn(11)], &[Slot::Fn(110), Slot::Fn(111)]);
        let (o, rep) = run(&a, &b, &[(1, 101)]);
        assert_eq!(o, [(10, 110), (11, 111)].into());
        assert_eq!(rep.last.slots_new, 2);
    }

    #[test]
    fn declared_tables_of_one_label_pair_with_no_function_naming_them() {
        let (mut a, mut b) = images(&[Slot::Fn(10), Slot::Fn(11)], &[Slot::Fn(110), Slot::Fn(111)]);
        a.refs.get_mut(&1).unwrap().drefs.clear();
        let none = HashMap::new();
        let (mut dead, mut rep) = (BTreeSet::new(), SlotReport::default());
        assert!(round(&a, &b, &none, &none, &mut dead, &mut rep).unwrap().is_empty(), "no function pair, no declaration: nothing");
        a.declared = vec![(0x100, "static_init".into())];
        b.declared = vec![(0x200, "static_init".into())];
        let o = round(&a, &b, &none, &none, &mut dead, &mut rep).unwrap();
        assert_eq!(o, [(10, 110), (11, 111)].into());
        b.declared = vec![(0x200, "other".into())];
        assert!(round(&a, &b, &none, &none, &mut BTreeSet::new(), &mut SlotReport::default()).unwrap().is_empty());
    }

    #[test]
    fn a_declared_table_pair_survives_a_slot_an_accepted_pair_contradicts_and_leaves_that_slot_out() {
        let (mut a, mut b) = images(&[Slot::Fn(10), Slot::Fn(11)], &[Slot::Fn(110), Slot::Fn(111)]);
        a.declared = vec![(0x100, "static_init".into())];
        b.declared = vec![(0x200, "static_init".into())];
        let fwd: HashMap<u32, u32> = [(10, 111)].into();
        let back: HashMap<u32, u32> = [(111, 10)].into();
        let (mut dead, mut rep) = (BTreeSet::new(), SlotReport::default());
        let o = round(&a, &b, &fwd, &back, &mut dead, &mut rep).unwrap();
        assert_eq!(o, BTreeSet::new(), "slot 0 (10, 110) and slot 1 (11, 111) both clash with the pair 10-111");
        assert!(dead.is_empty());
        // Not declared: the same clash rejects the table pair.
        a.declared.clear();
        b.declared.clear();
        a.refs.insert(1, fnrefs("s", &[0x100]));
        let (mut dead, mut rep) = (BTreeSet::new(), SlotReport::default());
        let fwd: HashMap<u32, u32> = [(1, 101), (10, 111)].into();
        let back: HashMap<u32, u32> = [(101, 1), (111, 10)].into();
        assert!(round(&a, &b, &fwd, &back, &mut dead, &mut rep).unwrap().is_empty());
        assert_eq!(dead.len(), 1);
    }

    #[test]
    fn a_table_named_through_a_chain_pairs_its_slots() {
        // Function 1 names the chain object 0x100 = {0x300}; 0x300 = {10}; b likewise.
        let mut a = SlotData::new(
            Inventory { tables: [(0x100, table(&[Slot::Obj(0x300)])), (0x300, table(&[Slot::Fn(10)]))].into() },
            [(1, fnrefs("s", &[0x100])), (10, fnrefs("p", &[]))].into(),
        );
        let b = SlotData::new(
            Inventory { tables: [(0x200, table(&[Slot::Obj(0x400)])), (0x400, table(&[Slot::Fn(110)]))].into() },
            [(101, fnrefs("s", &[0x200])), (110, fnrefs("p", &[]))].into(),
        );
        let (o, rep) = run(&a, &b, &[(1, 101)]);
        assert_eq!(o, [(10, 110)].into());
        assert_eq!(rep.last.chain_pairs, 1);
        a.inventory.tables.get_mut(&0x300).unwrap().rtti = true;
        assert!(run(&a, &b, &[(1, 101)]).0.is_empty(), "an RTTI vtable is left to vtable evidence");
    }

    #[test]
    fn tables_with_different_slot_counts_are_rejected_and_stay_rejected() {
        let (a, b) = images(&[Slot::Fn(10), Slot::Fn(11)], &[Slot::Fn(110)]);
        let fwd: HashMap<u32, u32> = [(1, 101)].into();
        let back: HashMap<u32, u32> = [(101, 1)].into();
        let (mut dead, mut rep) = (BTreeSet::new(), SlotReport::default());
        assert!(round(&a, &b, &fwd, &back, &mut dead, &mut rep).unwrap().is_empty());
        assert_eq!(dead, [(0x100, 0x200)].into());
        assert!(rep.rows.iter().any(|r| r.0 == "slot-count-differs"));
        // Even where the counts agree later, the pair stays rejected.
        let (a2, b2) = images(&[Slot::Fn(10)], &[Slot::Fn(110)]);
        assert!(round(&a2, &b2, &fwd, &back, &mut dead, &mut rep).unwrap().is_empty());
    }

    #[test]
    fn a_slot_that_contradicts_an_accepted_pair_rejects_the_table_pair() {
        let (a, b) = images(&[Slot::Fn(10), Slot::Fn(11)], &[Slot::Fn(110), Slot::Fn(111)]);
        // 10 and 110 are both paired, with other functions.
        let (o, rep) = run(&a, &b, &[(1, 101), (10, 111), (11, 110)]);
        assert!(o.is_empty());
        assert_eq!(rep.first.as_ref().unwrap().slots_disagree, 2);
        assert!(rep.rows.iter().any(|r| r.0 == "slot-disagrees"));
        // One side paired with another function is a clash too.
        let (o, rep) = run(&a, &b, &[(1, 101), (10, 99)]);
        assert!(o.is_empty());
        assert_eq!(rep.last.slots_one_sided, 1);
        // Agreeing slots are counted and still give their candidates.
        let (o, rep) = run(&a, &b, &[(1, 101), (10, 110)]);
        assert_eq!(o, [(10, 110), (11, 111)].into());
        assert_eq!(rep.last.slots_agree, 1);
    }

    #[test]
    fn functions_whose_signatures_differ_get_no_slot_candidate() {
        let (mut a, b) = images(&[Slot::Fn(10), Slot::Fn(11)], &[Slot::Fn(110), Slot::Fn(111)]);
        a.refs.insert(11, fnrefs("other", &[]));
        let (o, rep) = run(&a, &b, &[(1, 101)]);
        assert_eq!(o, [(10, 110)].into());
        assert!(rep.rows.iter().any(|r| r.0 == "slot-signature-differs" && r.1 == 11));
        a.refs.remove(&10);
        assert!(run(&a, &b, &[(1, 101)]).0.is_empty(), "no fnsig record, no candidate");
    }

    #[test]
    fn a_table_with_two_partners_is_ambiguous_and_pairs_nothing() {
        let (a, mut b) = images(&[Slot::Fn(10)], &[Slot::Fn(110)]);
        b.inventory.tables.insert(0x210, table(&[Slot::Fn(110)]));
        b.refs.insert(102, fnrefs("s", &[0x210]));
        let b = SlotData::new(b.inventory.clone(), b.refs.clone());
        assert_eq!(run(&a, &b, &[(1, 101)]).0.len(), 1);
        // Two function pairs naming the same table of `a` with two different tables of `b`.
        let mut a2 = a.clone();
        a2.refs.insert(2, fnrefs("s", &[0x100]));
        a2 = SlotData::new(a2.inventory.clone(), a2.refs.clone());
        let (o, rep) = run(&a2, &b, &[(1, 101), (2, 102)]);
        assert!(o.is_empty());
        assert_eq!(rep.last.ambiguous_tables, 1);
    }
}
