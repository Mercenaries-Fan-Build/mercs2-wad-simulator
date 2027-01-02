//! The PS3 and Xbox check. A PC function that got a PS3 partner and an Xbox partner gives two partners that
//! lineage cannot judge ([`super::cross::Unjudged::PsXboxFamily`]). This asks whether the two partners support
//! each other directly, with evidence that does not go through the PC function's own lineage:
//!
//! * **items**: a string or constant that is unique in each of the two builds and held by both partners;
//! * **calls**: a direct callee (caller) of the PS3 partner whose Xbox partner, through its own PC function, the
//!   Xbox partner calls (is called by). Support when it does; contradiction when the Xbox partner's list is
//!   complete and lacks it;
//! * **shape**: the cosine of the two partners' shapes, both builds weighted together (support at or above
//!   [`SHAPE_SUPPORT`]).
//!
//! Item contradiction: a unique string or constant of the PS3 partner that the Xbox build holds in another
//! function alone, while the Xbox partner does not hold it.
//!
//! Each pair reads **contradicted** (any contradiction), else **supported** (any support), else **silent**.

use std::collections::HashMap;
use std::fmt::Write as _;

use super::judge::{shared_unique_constants, shared_unique_strings, Build};
use super::reading::Function;
use super::shape::{cosine, Shape};
use crate::Error;

/// A shape cosine at or above this is support.
pub const SHAPE_SUPPORT: f32 = 0.5;

/// How many pairs read each way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub pairs: usize,
    pub supported: usize,
    pub contradicted: usize,
    pub silent: usize,
}

/// One pair's evidence.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub shared_items: usize,
    pub call_support: usize,
    pub call_contradiction: usize,
    pub item_contradiction: usize,
    pub shape: f32,
}

impl Reading {
    pub fn verdict(&self) -> &'static str {
        if self.call_contradiction + self.item_contradiction > 0 {
            "contradicted"
        } else if self.shared_items + self.call_support > 0 || self.shape >= SHAPE_SUPPORT {
            "supported"
        } else {
            "silent"
        }
    }
}

/// The Xbox build's unique strings and constants, each with the one function that holds it.
pub struct Holders<'a> {
    strings: HashMap<&'a str, u32>,
    constants: HashMap<u32, u32>,
}

impl<'a> Holders<'a> {
    pub fn of(build: &'a Build) -> Holders<'a> {
        let mut strings = HashMap::new();
        let mut constants = HashMap::new();
        for f in &build.functions {
            for s in f.strings.iter().filter(|s| build.unique_string(s)) {
                strings.insert(s.as_str(), f.va);
            }
            for k in f.constants.iter().filter(|k| build.unique_constant(**k)) {
                constants.insert(*k, f.va);
            }
        }
        Holders { strings, constants }
    }
}

/// The unique items of `a` (PS3) that the Xbox build holds in another function, while `b` (Xbox) lacks them.
fn item_contradictions(ps3: &Build, holders: &Holders, a: &Function, b: &Function) -> usize {
    let strings = a
        .strings
        .iter()
        .filter(|s| ps3.unique_string(s))
        .filter(|s| holders.strings.get(s.as_str()).is_some_and(|&h| h != b.va && !b.strings.contains(*s)))
        .count();
    let constants = a
        .constants
        .iter()
        .filter(|k| ps3.unique_constant(**k))
        .filter(|k| holders.constants.get(k).is_some_and(|&h| h != b.va && !b.constants.contains(k)))
        .count();
    strings + constants
}

/// The call evidence of `a` (PS3) and `b` (Xbox): `(support, contradiction)`. `derived` maps a PS3 function to
/// its Xbox partner through the PC functions; a call of `a` whose partner `b` does not reach is a contradiction
/// only when `b`'s list is complete.
fn call_evidence(derived: &HashMap<u32, u32>, a: &Function, b: &Function) -> (usize, usize) {
    let mut support = 0;
    let mut contradiction = 0;
    for (theirs, ours) in [(&a.callees, &b.callees), (&a.callers, &b.callers)] {
        for c in theirs {
            let Some(d) = derived.get(c) else {
                continue;
            };
            if ours.contains(d) {
                support += 1;
            } else if b.complete {
                contradiction += 1;
            }
        }
    }
    (support, contradiction)
}

/// The reading of one pair of partners: `a` in the PS3 build, `b` in the Xbox build, with their shapes under
/// the joint weights of the two builds.
pub fn read_pair(
    ps3: &Build,
    xbox: &Build,
    holders: &Holders,
    derived: &HashMap<u32, u32>,
    a: &Function,
    b: &Function,
    shapes: (&Shape, &Shape),
) -> Reading {
    let shared_items = shared_unique_strings(ps3, xbox, a, b).len() + shared_unique_constants(ps3, xbox, a, b).len();
    let (call_support, call_contradiction) = call_evidence(derived, a, b);
    Reading {
        shared_items,
        call_support,
        call_contradiction,
        item_contradiction: item_contradictions(ps3, holders, a, b),
        shape: cosine(shapes.0, shapes.1),
    }
}

/// One pair to read: a PC function, its PS3 partner and its Xbox partner, by address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair {
    pub pc: u32,
    pub ps3: u32,
    pub xbox: u32,
}

/// The shapes of a build's functions under joint weights, in the build's function order.
pub fn function_shape<'a>(build: &Build, shapes: &'a [Shape], va: u32) -> Result<&'a Shape, Error> {
    let i = build.functions.binary_search_by_key(&va, |f| f.va).map_err(|_| Error::new(format!("{} 0x{va:08x} is no function", build.image_id)))?;
    shapes.get(i).ok_or_else(|| Error::new(format!("no shape for {} 0x{va:08x}", build.image_id)))
}

/// Read every pair. `derived` maps each PS3 function to its Xbox partner through the PC functions of the run.
/// `ps3_shapes` and `xbox_shapes` are the builds' shapes under joint weights, in build order. Returns the
/// tally and the table (one row per pair).
pub fn check(
    ps3: &Build,
    xbox: &Build,
    pairs: &[Pair],
    derived: &HashMap<u32, u32>,
    ps3_shapes: &[Shape],
    xbox_shapes: &[Shape],
) -> Result<(Tally, String), Error> {
    let holders = Holders::of(xbox);
    let mut tally = Tally::default();
    let mut text = String::from("pc\tps3\txbox\tshared_items\tcall_support\tcall_contradiction\titem_contradiction\tshape\tverdict\n");
    for p in pairs {
        let a = ps3.get_checked(p.ps3)?;
        let b = xbox.get_checked(p.xbox)?;
        let reading = read_pair(ps3, xbox, &holders, derived, a, b, (function_shape(ps3, ps3_shapes, p.ps3)?, function_shape(xbox, xbox_shapes, p.xbox)?));
        let verdict = reading.verdict();
        tally.pairs += 1;
        match verdict {
            "supported" => tally.supported += 1,
            "contradicted" => tally.contradicted += 1,
            _ => tally.silent += 1,
        }
        let _ = writeln!(
            text,
            "0x{:08x}\t0x{:08x}\t0x{:08x}\t{}\t{}\t{}\t{}\t{:.3}\t{verdict}",
            p.pc,
            p.ps3,
            p.xbox,
            reading.shared_items,
            reading.call_support,
            reading.call_contradiction,
            reading.item_contradiction,
            reading.shape
        );
    }
    Ok((tally, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(shared_items: usize, call_support: usize, call_contradiction: usize, item_contradiction: usize, shape: f32) -> Reading {
        Reading { shared_items, call_support, call_contradiction, item_contradiction, shape }
    }

    #[test]
    fn a_contradiction_outranks_support_and_a_cosine_alone_needs_the_floor() {
        assert_eq!(reading(2, 1, 1, 0, 0.9).verdict(), "contradicted");
        assert_eq!(reading(0, 0, 0, 1, 0.9).verdict(), "contradicted");
        assert_eq!(reading(1, 0, 0, 0, 0.0).verdict(), "supported");
        assert_eq!(reading(0, 1, 0, 0, 0.1).verdict(), "supported");
        assert_eq!(reading(0, 0, 0, 0, 0.49).verdict(), "silent");
        assert_eq!(reading(0, 0, 0, 0, 0.5).verdict(), "supported");
    }
}
