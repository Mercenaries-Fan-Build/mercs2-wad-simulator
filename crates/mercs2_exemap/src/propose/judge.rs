//! The witnesses of one pair of functions, and the verdict they make.
//!
//! A pair is judged by four kinds of support, each counted at most once:
//! * `String`: a string both functions hold that exactly one function of each build holds. A string
//!   that is a substring of another shared unique string is not a second support (it is listed as ambiguous).
//! * `Constant`: a constant both functions hold that exactly one function of each build holds. A
//!   constant that is the pandemic hash of a shared unique string is not a second support (ambiguous).
//! * `Call`: a call through a known pair. The first function calls (or is called by) a function `c`
//!   whose known partner `d` the second calls (or is called by). It is telling only when the shared
//!   function has at most `cap` distinct functions linked to it by a call, in each build (ambiguous
//!   otherwise). A call that holds for another pairing inside the same order gap is ambiguous too.
//! * `Order`: the pair sits in an order gap. It counts once and never decides alone.
//! * `Shape` (round 4): the pair is a mutual best by shape inside its stretch, above the floors. It takes the
//!   place of `Order` for its pair (one position witness, never both) and never decides alone.
//!
//! A pair is accepted when it has two counting supports and no call refutes it. A call refutes a pair
//! when both functions have complete call lists and a direct callee of one has a known partner the other
//! does not call.

use std::collections::{BTreeSet, HashMap, HashSet};

use super::order::Gap;
use super::reading::Function;
use crate::Error;

/// The known matches of one pair of builds, both ways.
pub struct Known {
    /// Sorted by the first build's address.
    pub pairs: Vec<(u32, u32)>,
    pc_to_x: HashMap<u32, u32>,
    x_to_pc: HashMap<u32, u32>,
}

impl Known {
    pub fn new(mut pairs: Vec<(u32, u32)>) -> Known {
        pairs.sort_unstable();
        let pc_to_x = pairs.iter().copied().collect();
        let x_to_pc = pairs.iter().map(|&(a, b)| (b, a)).collect();
        Known { pairs, pc_to_x, x_to_pc }
    }

    pub fn x_of(&self, pc: u32) -> Option<u32> {
        self.pc_to_x.get(&pc).copied()
    }

    pub fn pc_of(&self, x: u32) -> Option<u32> {
        self.x_to_pc.get(&x).copied()
    }
}

/// One build's functions, ascending by address, with how many functions hold each string and constant,
/// and how many distinct functions each one is linked to by a call.
pub struct Build {
    pub image_id: String,
    pub functions: Vec<Function>,
    index: HashMap<u32, usize>,
    string_count: HashMap<String, usize>,
    constant_count: HashMap<u32, usize>,
    degree: HashMap<u32, usize>,
}

impl Build {
    pub fn new(image_id: &str, mut functions: Vec<Function>) -> Build {
        functions.sort_by_key(|f| f.va);
        let index = functions.iter().enumerate().map(|(i, f)| (f.va, i)).collect();
        let mut string_count = HashMap::new();
        let mut constant_count = HashMap::new();
        let mut degree = HashMap::new();
        for f in &functions {
            for s in &f.strings {
                *string_count.entry(s.clone()).or_insert(0) += 1;
            }
            for c in &f.constants {
                *constant_count.entry(*c).or_insert(0) += 1;
            }
            let linked: BTreeSet<u32> = f.callers.iter().chain(f.callees.iter()).copied().collect();
            degree.insert(f.va, linked.len());
        }
        Build { image_id: image_id.to_string(), functions, index, string_count, constant_count, degree }
    }

    pub fn get(&self, va: u32) -> &Function {
        &self.functions[self.index[&va]]
    }

    pub fn has(&self, va: u32) -> bool {
        self.index.contains_key(&va)
    }

    /// The function at `va`, or an error naming the build when there is none.
    pub fn get_checked(&self, va: u32) -> Result<&Function, Error> {
        self.index.get(&va).map(|&i| &self.functions[i]).ok_or_else(|| Error::new(format!("{} 0x{va:08x} is no function", self.image_id)))
    }

    /// The number of distinct functions that call `va` or are called by it.
    pub fn degree(&self, va: u32) -> usize {
        self.degree.get(&va).copied().unwrap_or(0)
    }

    /// Whether exactly one function of this build holds the string.
    pub fn unique_string(&self, s: &str) -> bool {
        self.string_count.get(s) == Some(&1)
    }

    /// Whether exactly one function of this build holds the constant.
    pub fn unique_constant(&self, k: u32) -> bool {
        self.constant_count.get(&k) == Some(&1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    String,
    Constant,
    Call,
    Order,
    Shape,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::String => "string",
            Kind::Constant => "constant",
            Kind::Call => "call",
            Kind::Order => "order",
            Kind::Shape => "shape",
        }
    }
}

/// What places a pair in its stretch. Shape and order are one witness: a pair that is a mutual best by
/// shape inside its stretch is a `Shape` and never also an `Order`.
#[derive(Clone, Copy)]
pub enum Position<'a> {
    None,
    /// Lined up by order in an equal-size gap.
    Order(&'a Gap),
    /// A mutual best by shape inside the stretch, with its cosine and its lead over the second.
    Shape { stretch: &'a Gap, score: f32, lead: f32 },
}

impl<'a> Position<'a> {
    /// The stretch or gap the pair sits in, if any (the calls are judged against it).
    fn stretch(self) -> Option<&'a Gap> {
        match self {
            Position::None => None,
            Position::Order(g) => Some(g),
            Position::Shape { stretch, .. } => Some(stretch),
        }
    }
}

/// One witness: its kind, what it matched, and for a call the known pair it goes through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Support {
    pub kind: Kind,
    pub detail: String,
    pub origin: Option<(u32, u32)>,
}

/// The verdict on one pair: its counting supports, the supports that were ruled out (with the reason),
/// and the calls that refute it.
#[derive(Clone, Debug, Default)]
pub struct Verdict {
    pub counting: Vec<Support>,
    pub ambiguous: Vec<(Support, String)>,
    pub refutes: Vec<String>,
}

impl Verdict {
    /// Two counting supports and no refutation.
    pub fn accepted(&self) -> bool {
        self.counting.len() >= 2 && self.refutes.is_empty()
    }

    pub fn has_kind(&self, kind: Kind) -> bool {
        self.counting.iter().any(|s| s.kind == kind)
    }
}

/// The strings both functions hold that exactly one function of each build holds, in order.
pub fn shared_unique_strings(pc: &Build, x: &Build, a: &Function, b: &Function) -> Vec<String> {
    a.strings
        .intersection(&b.strings)
        .filter(|s| pc.unique_string(s) && x.unique_string(s))
        .cloned()
        .collect()
}

/// The constants both functions hold that exactly one function of each build holds, in order.
pub fn shared_unique_constants(pc: &Build, x: &Build, a: &Function, b: &Function) -> Vec<u32> {
    a.constants
        .intersection(&b.constants)
        .filter(|k| pc.unique_constant(**k) && x.unique_constant(**k))
        .copied()
        .collect()
}

/// The string and constant supports of a pair, with the ones ruled out.
fn item_supports(pc: &Build, x: &Build, a: &Function, b: &Function, v: &mut Verdict) {
    let strings = shared_unique_strings(pc, x, a, b);
    let hashes: HashMap<u32, String> = strings
        .iter()
        .map(|s| (mercs2_formats::hash::pandemic_hash_m2(s), s.clone()))
        .collect();
    for s in &strings {
        let longer = strings.iter().find(|t| *t != s && t.contains(s.as_str()));
        let support = Support { kind: Kind::String, detail: format!("{s:?}"), origin: None };
        match longer {
            None => v.counting.push(support),
            Some(t) => v.ambiguous.push((support, format!("part of the shared string {t:?}"))),
        }
    }
    for k in shared_unique_constants(pc, x, a, b) {
        let support = Support { kind: Kind::Constant, detail: format!("0x{k:08x}"), origin: None };
        match hashes.get(&k) {
            None => v.counting.push(support),
            Some(s) => v.ambiguous.push((support, format!("the hash of the shared string {s:?}"))),
        }
    }
}

/// The call links of a pair through known pairs: each `(detail, origin, the two functions it links)`.
/// Callees and callers both count; a link is a pair of known partners the two functions reach alike.
fn call_links(known: &Known, a: &Function, b: &Function) -> Vec<(String, (u32, u32))> {
    let b_callees: HashSet<u32> = b.callees.iter().copied().collect();
    let b_callers: HashSet<u32> = b.callers.iter().copied().collect();
    let mut out = Vec::new();
    for &c in &a.callees {
        if let Some(d) = known.x_of(c) {
            if b_callees.contains(&d) {
                out.push((format!("callee 0x{c:08x} -> 0x{d:08x}"), (c, d)));
            }
        }
    }
    for &p in &a.callers {
        if let Some(q) = known.x_of(p) {
            if b_callers.contains(&q) {
                out.push((format!("caller 0x{p:08x} -> 0x{q:08x}"), (p, q)));
            }
        }
    }
    out
}

/// Refuting calls: both call lists complete, and a known partner that the other function does not call.
fn refutations(known: &Known, a: &Function, b: &Function) -> Vec<String> {
    if !(a.complete && b.complete) {
        return Vec::new();
    }
    let a_callees: HashSet<u32> = a.callees.iter().copied().collect();
    let b_callees: HashSet<u32> = b.callees.iter().copied().collect();
    let mut out = Vec::new();
    for &c in &a.callees {
        if let Some(d) = known.x_of(c) {
            if !b_callees.contains(&d) {
                out.push(format!("callee 0x{c:08x}: partner 0x{d:08x} not called by 0x{:08x}", b.va));
            }
        }
    }
    for &d in &b.callees {
        if let Some(c) = known.pc_of(d) {
            if !a_callees.contains(&c) {
                out.push(format!("callee 0x{d:08x}: partner 0x{c:08x} not called by 0x{:08x}", a.va));
            }
        }
    }
    out
}

/// Whether the call support `detail` holds for the pairing `(a, b)` (a function of the first build and
/// one of the second, by address).
fn call_holds(pc: &Build, x: &Build, known: &Known, detail: &str, a: u32, b: u32) -> bool {
    call_links(known, pc.get(a), x.get(b)).iter().any(|(d, _)| d == detail)
}

/// The reason a call is ruled out for a pair in an order gap: it holds for another pairing the gap
/// allows (the same rule as `exemap propose` round 2: another function of the gap, or, in a one-to-one
/// gap, the unmatched function beside it).
fn gap_alternative(pc: &Build, x: &Build, known: &Known, gap: &Gap, a: u32, b: u32, detail: &str) -> Option<String> {
    for &other in gap.x.iter().filter(|&&v| v != b) {
        if call_holds(pc, x, known, detail, a, other) {
            return Some(format!("also for x 0x{other:08x} of the gap"));
        }
    }
    for &other in gap.pc.iter().filter(|&&v| v != a) {
        if call_holds(pc, x, known, detail, other, b) {
            return Some(format!("also for pc 0x{other:08x} of the gap"));
        }
    }
    if gap.pc.len() == 1 && gap.x.len() == 1 {
        for beside_x in [gap.x_beside.0, gap.x_beside.1].into_iter().flatten() {
            if call_holds(pc, x, known, detail, a, beside_x) {
                return Some(format!("also for the unmatched x 0x{beside_x:08x} beside the one-to-one gap"));
            }
        }
        for beside_pc in [gap.pc_beside.0, gap.pc_beside.1].into_iter().flatten() {
            if call_holds(pc, x, known, detail, beside_pc, b) {
                return Some(format!("also for the unmatched pc 0x{beside_pc:08x} beside the one-to-one gap"));
            }
        }
    }
    None
}

/// Judge the pair `(a, b)`. `gap` is the order gap the pair sits in, if any; `cap` is the most
/// functions a shared call may be linked to (in either build) and still tell.
pub fn judge(pc: &Build, x: &Build, known: &Known, a: &Function, b: &Function, gap: Option<&Gap>, cap: usize) -> Verdict {
    let position = gap.map_or(Position::None, Position::Order);
    judge_positioned(pc, x, known, a, b, position, cap)
}

/// Judge the pair `(a, b)` with what places it in its stretch (see [`Position`]); `cap` as in [`judge`].
pub fn judge_positioned(pc: &Build, x: &Build, known: &Known, a: &Function, b: &Function, position: Position, cap: usize) -> Verdict {
    let mut v = Verdict::default();
    item_supports(pc, x, a, b, &mut v);
    let stretch = position.stretch();
    for (detail, (ka, kb)) in call_links(known, a, b) {
        let support = Support { kind: Kind::Call, detail: detail.clone(), origin: Some((ka, kb)) };
        if pc.degree(ka) > cap || x.degree(kb) > cap {
            let reason = format!("hub: 0x{ka:08x} / 0x{kb:08x} linked to {} / {} functions (cap {cap})", pc.degree(ka), x.degree(kb));
            v.ambiguous.push((support, reason));
        } else if let Some(reason) = stretch.and_then(|g| gap_alternative(pc, x, known, g, a.va, b.va, &detail)) {
            v.ambiguous.push((support, reason));
        } else {
            v.counting.push(support);
        }
    }
    match position {
        Position::None => {}
        Position::Order(g) => {
            v.counting.push(Support { kind: Kind::Order, detail: format!("order gap of {} / {}", g.pc.len(), g.x.len()), origin: None })
        }
        Position::Shape { score, lead, .. } => {
            v.counting.push(Support { kind: Kind::Shape, detail: format!("score {score:.3} lead {lead:.3}"), origin: None })
        }
    }
    v.refutes = refutations(known, a, b);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn function(va: u32) -> Function {
        Function {
            va,
            name: format!("FUN_{va:08x}"),
            callees: Vec::new(),
            call_sites: Vec::new(),
            callers: Vec::new(),
            complete: true,
            strings: BTreeSet::new(),
            constants: BTreeSet::new(),
            counts: Default::default(),
            unread: None,
            shape: Default::default(),
            size: 0,
            thunk_target: None,
        }
    }

    fn build(id: &str, functions: Vec<Function>) -> Build {
        Build::new(id, functions)
    }

    fn kinds(v: &Verdict) -> Vec<Kind> {
        v.counting.iter().map(|s| s.kind).collect()
    }

    #[test]
    fn two_unique_strings_accept_and_one_does_not() {
        let mut a = function(1);
        a.strings = ["first text".to_string(), "second text".to_string()].into_iter().collect();
        let mut b = function(10);
        b.strings = a.strings.clone();
        let pc = build("pc", vec![a.clone()]);
        let x = build("x", vec![b.clone()]);
        let v = judge(&pc, &x, &Known::new(vec![]), pc.get(1), x.get(10), None, 8);
        assert_eq!(kinds(&v), vec![Kind::String, Kind::String]);
        assert!(v.accepted());
        let mut b1 = function(10);
        b1.strings = ["first text".to_string()].into_iter().collect();
        let x1 = build("x", vec![b1]);
        let v1 = judge(&pc, &x1, &Known::new(vec![]), pc.get(1), x1.get(10), None, 8);
        assert!(!v1.accepted(), "one support is not enough");
    }

    #[test]
    fn a_string_inside_another_shared_string_is_not_a_second_support() {
        let mut a = function(1);
        a.strings = ["MoveTo".to_string(), "Move".to_string()].into_iter().collect();
        let b = a.clone();
        let mut b2 = b.clone();
        b2.va = 10;
        let pc = build("pc", vec![a]);
        let x = build("x", vec![b2]);
        let v = judge(&pc, &x, &Known::new(vec![]), pc.get(1), x.get(10), None, 8);
        assert_eq!(kinds(&v), vec![Kind::String], "\"Move\" is part of \"MoveTo\"");
        assert!(v.ambiguous.iter().any(|(s, r)| s.detail == "\"Move\"" && r.contains("MoveTo")));
        assert!(!v.accepted());
    }

    #[test]
    fn a_constant_that_is_the_hash_of_a_shared_string_is_not_a_second_support() {
        let s = "MinumTim".to_string();
        let k = mercs2_formats::hash::pandemic_hash_m2(&s);
        let mut a = function(1);
        a.strings = [s.clone()].into_iter().collect();
        a.constants = [k, 0x12345].into_iter().collect();
        let mut b = function(10);
        b.strings = [s].into_iter().collect();
        b.constants = [k, 0x12345].into_iter().collect();
        let pc = build("pc", vec![a]);
        let x = build("x", vec![b]);
        let v = judge(&pc, &x, &Known::new(vec![]), pc.get(1), x.get(10), None, 8);
        assert_eq!(v.counting.iter().filter(|s| s.kind == Kind::Constant).count(), 1, "only 0x12345 counts");
        assert!(v.ambiguous.iter().any(|(s, r)| s.kind == Kind::Constant && r.contains("hash")));
    }

    #[test]
    fn a_shared_function_linked_to_too_many_functions_is_a_hub_and_tells_nothing() {
        // a calls c=2 (known partner 20); b calls 20. Function 2 is linked to 3 functions in pc.
        let mut a = function(1);
        a.callees = vec![2];
        let mut b = function(10);
        b.callees = vec![20];
        let mut hub = function(2);
        hub.callers = vec![1, 5, 6];
        let pc = build("pc", vec![a, hub, function(5), function(6)]);
        let x = build("x", vec![b, function(20)]);
        let known = Known::new(vec![(2, 20)]);
        let tight = judge(&pc, &x, &known, pc.get(1), x.get(10), None, 2);
        assert!(!tight.has_kind(Kind::Call), "a hub above the cap is ambiguous");
        assert!(tight.ambiguous.iter().any(|(_, r)| r.starts_with("hub")));
        let loose = judge(&pc, &x, &known, pc.get(1), x.get(10), None, 8);
        assert!(loose.has_kind(Kind::Call));
    }

    #[test]
    fn an_order_gap_counts_once_and_alone_decides_nothing() {
        let a = function(1);
        let b = function(10);
        let pc = build("pc", vec![a]);
        let x = build("x", vec![b]);
        let gap = Gap { pc: vec![1], x: vec![10], pc_beside: (None, None), x_beside: (None, None) };
        let v = judge(&pc, &x, &Known::new(vec![]), pc.get(1), x.get(10), Some(&gap), 8);
        assert_eq!(kinds(&v), vec![Kind::Order]);
        assert!(!v.accepted());
    }

    #[test]
    fn an_order_gap_with_one_item_is_two_supports() {
        let mut a = function(1);
        a.constants = [0x12345].into_iter().collect();
        let mut b = function(10);
        b.constants = [0x12345].into_iter().collect();
        let pc = build("pc", vec![a]);
        let x = build("x", vec![b]);
        let gap = Gap { pc: vec![1], x: vec![10], pc_beside: (None, None), x_beside: (None, None) };
        let v = judge(&pc, &x, &Known::new(vec![]), pc.get(1), x.get(10), Some(&gap), 8);
        assert!(v.accepted());
    }

    #[test]
    fn a_call_that_disagrees_refutes_the_pair() {
        let mut a = function(1);
        a.callees = vec![2];
        let mut b = function(10);
        b.callees = vec![30];
        let pc = build("pc", vec![a, function(2)]);
        let x = build("x", vec![b, function(20), function(30)]);
        let known = Known::new(vec![(2, 20)]);
        let v = judge(&pc, &x, &known, pc.get(1), x.get(10), None, 8);
        assert!(v.refutes.iter().any(|r| r.contains("0x00000002")), "{:?}", v.refutes);
        assert!(!v.accepted());
    }

    #[test]
    fn a_shape_pair_alone_is_not_accepted_and_takes_the_place_of_the_order_witness() {
        let stretch = Gap { pc: vec![1], x: vec![10], pc_beside: (None, None), x_beside: (None, None) };
        let pc = build("pc", vec![function(1)]);
        let x = build("x", vec![function(10)]);
        let pos = Position::Shape { stretch: &stretch, score: 0.9, lead: 0.5 };
        let v = judge_positioned(&pc, &x, &Known::new(vec![]), pc.get(1), x.get(10), pos, 8);
        assert_eq!(kinds(&v), vec![Kind::Shape], "one witness, and no order witness beside it");
        assert!(!v.accepted());
    }

    #[test]
    fn a_shape_pair_with_a_shared_unique_string_is_accepted() {
        let mut a = function(1);
        a.strings = ["shared text".to_string()].into_iter().collect();
        let mut b = function(10);
        b.strings = a.strings.clone();
        let stretch = Gap { pc: vec![1], x: vec![10, 11], pc_beside: (None, None), x_beside: (None, None) };
        let pc = build("pc", vec![a]);
        let x = build("x", vec![b, function(11)]);
        let pos = Position::Shape { stretch: &stretch, score: 0.9, lead: 0.5 };
        let v = judge_positioned(&pc, &x, &Known::new(vec![]), pc.get(1), x.get(10), pos, 8);
        assert_eq!(kinds(&v), vec![Kind::String, Kind::Shape]);
        assert!(v.accepted());
    }
}
