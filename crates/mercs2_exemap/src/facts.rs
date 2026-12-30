//! What each function of a PC image takes, touches and calls, read from its bytes: `exemap facts`.
//!
//! [`walk`] follows every value a function is handed (a register, a stack argument) through its instructions, so a read
//! at `+0x2C` is known to be 0x2C past *that argument* and not past some other pointer. A register counts as an
//! argument when its value on entry is used, or handed to a callee that uses it: the compiler passes arguments in
//! whatever register suits it, which the decompiler often leaves out of the signature. Because of the callees, the
//! whole image is read again until no function learns anything new ([`Program::read`]).
//!
//! **Objects** ([`objects`]). A pointer is given the name of an object only when every way it can arrive is known:
//! `data/object_seeds.tsv` names the arguments whose object is proven, and the name follows the pointer into a callee
//! when all of its callers hand over that object and nothing else can call it. A matching offset is never evidence.
//!
//! **Calls through a table.** The site and the slot are read from the bytes, the table is not: which class stands behind
//! a pointer is a fact about the running program. `data/call_sites.tsv` holds the ones that are proven, and the direct calls
//! that do not lead on; every row is held against the bytes ([`objects::Names::check_sites`]).
//!
//! What this does not follow is said, not guessed: [`walk::Facts::not_followed`], [`walk::Facts::stack_checked`].
//! One assumption is not checked: a value kept on the stack survives a write through a pointer that is not known to
//! point there.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::reachscan::Scan;
use crate::Error;

pub mod objects;
mod state;
pub mod value;
pub mod walk;
pub mod write;

use walk::{Facts, Summary};

/// Functions that call each other in a circle can go back and forth between two answers. After this many rounds an answer
/// only grows: what two rounds disagree on becomes unknown ([`Summary::widened`]).
const FREE_ROUNDS: usize = 12;

/// More rounds than this over an image mean the reading does not settle.
const MAX_ROUNDS: usize = 40;

/// Every function read, with what its callers and callees say about it taken in.
#[derive(Debug, Default)]
pub struct Program {
    pub facts: BTreeMap<u32, Facts>,
    pub rounds: usize,
}

impl Program {
    /// Read every function `scan` decoded.
    pub fn read(scan: &Scan) -> Result<Program, Error> {
        let functions: Vec<u32> = scan.ops.keys().copied().collect::<BTreeSet<_>>().into_iter().collect();
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let mut known: HashMap<u32, Summary> = HashMap::new();
        for round in 1..=MAX_ROUNDS {
            let share = functions.len().div_ceil(threads).max(1);
            let facts: BTreeMap<u32, Facts> = std::thread::scope(|scope| {
                let parts: Vec<_> = functions
                    .chunks(share)
                    .map(|part| scope.spawn(|| part.iter().map(|va| (*va, walk::read(&scan.code, *va, &scan.ops[va].ranges, &known))).collect::<Vec<_>>()))
                    .collect();
                parts.into_iter().flat_map(|p| p.join().expect("a reading thread panicked")).collect()
            });
            let next: HashMap<u32, Summary> = facts
                .iter()
                .map(|(va, f)| {
                    let earlier = known.get(va).filter(|_| round > FREE_ROUNDS);
                    (*va, earlier.map_or_else(|| f.summary.clone(), |e| e.widened(&f.summary)))
                })
                .collect();
            if next == known {
                return Ok(Program { facts, rounds: round });
            }
            known = next;
        }
        Err(Error::new(format!("the functions' arguments still change after {MAX_ROUNDS} rounds")))
    }

    /// Every direct call and jump to `va`: the function it is in, and its index there.
    pub fn callers(&self) -> HashMap<u32, Vec<(u32, usize)>> {
        let mut out: HashMap<u32, Vec<(u32, usize)>> = HashMap::new();
        for (va, f) in &self.facts {
            for (n, c) in f.calls.iter().enumerate() {
                if let walk::Target::Function(t) = c.target {
                    out.entry(t).or_default().push((*va, n));
                }
            }
        }
        out
    }
}
