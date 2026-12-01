//! The string constants a compiled Lua chunk's code uses, and the globals its main function sets.
//!
//! A level's scripts name its layers, entities and missions as string constants, so this answers "which
//! script names that, and on which line" for any level, without a decompile. A name a script builds
//! while it runs (`"a" .. i`) is not a constant and is not here.

use std::collections::{BTreeMap, BTreeSet};

use crate::luachunk::{decode, Constant, Proto};

const OP_LOADK: u32 = 1;
const OP_GETTABLE: u32 = 6;
const OP_SETGLOBAL: u32 = 7;
const OP_SETTABLE: u32 = 9;
const OP_SELF: u32 = 11;
const OP_ADD: u32 = 12;
const OP_POW: u32 = 17;
const OP_EQ: u32 = 23;
const OP_LE: u32 = 25;
const OP_SETLIST: u32 = 34;
const OP_CLOSURE: u32 = 36;
/// An `RK` operand at or above this is constant `operand - 256`.
const BIT_RK: u32 = 256;

/// What a chunk's constants say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Literals {
    /// Each string an instruction loads or takes as an operand, in any of the chunk's functions, with the
    /// lines it does so on. No lines for a chunk whose line info is stripped. The name of a global is not
    /// an operand and is not here.
    pub strings: BTreeMap<String, BTreeSet<u32>>,
    /// The globals the main function assigns.
    pub globals: BTreeSet<String>,
}

/// Read a chunk of either byte order. A string that is not UTF-8 reads with replacement characters.
pub fn read(luaq: &[u8]) -> Result<Literals, String> {
    let chunk = decode(luaq).map_err(|e| e.to_string())?;
    let mut out = Literals::default();
    for &i in code(&chunk.main).iter().map(|(_, i)| i) {
        if i & 0x3f == OP_SETGLOBAL {
            out.globals.extend(string(&chunk.main, i >> 14));
        }
    }
    strings(&chunk.main, &mut out.strings);
    Ok(out)
}

fn string(p: &Proto, k: u32) -> Option<String> {
    match p.constants.get(k as usize) {
        Some(Constant::String(s)) => Some(String::from_utf8_lossy(s).into_owned()),
        _ => None,
    }
}

/// The words of `p` that are instructions, with their index: not a `CLOSURE`'s upvalue words, and not the
/// count a `SETLIST` of `C = 0` keeps in the word after it.
fn code(p: &Proto) -> Vec<(usize, u32)> {
    let mut out = Vec::new();
    let mut pc = 0;
    while let Some(&i) = p.code.get(pc) {
        out.push((pc, i));
        pc += 1 + match i & 0x3f {
            OP_CLOSURE => p.protos.get((i >> 14) as usize).map_or(0, |q| q.nups as usize),
            OP_SETLIST if (i >> 14) & 0x1ff == 0 => 1,
            _ => 0,
        };
    }
    out
}

fn strings(p: &Proto, out: &mut BTreeMap<String, BTreeSet<u32>>) {
    for (pc, i) in code(p) {
        let (b, c) = ((i >> 23) & 0x1ff, (i >> 14) & 0x1ff);
        let operands = match i & 0x3f {
            OP_LOADK => vec![BIT_RK + (i >> 14)],
            OP_GETTABLE | OP_SELF => vec![c],
            OP_SETTABLE | OP_ADD..=OP_POW | OP_EQ..=OP_LE => vec![b, c],
            _ => continue,
        };
        for s in operands.into_iter().filter(|k| *k >= BIT_RK).filter_map(|k| string(p, k - BIT_RK)) {
            out.entry(s).or_default().extend(p.line_info.get(pc));
        }
    }
    for q in &p.protos {
        strings(q, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffcs::Endian;
    use crate::luachunk::{encode, Chunk};

    fn proto(code: Vec<u32>, constants: &[&str], protos: Vec<Proto>) -> Proto {
        Proto {
            source: None,
            line_defined: 0,
            last_line_defined: 0,
            nups: 0,
            num_params: 0,
            is_vararg: 0,
            max_stack: 2,
            line_info: (1..=code.len() as u32).map(|n| n * 10).collect(),
            code,
            constants: constants.iter().map(|s| Constant::String(s.as_bytes().to_vec())).collect(),
            protos,
            loc_vars: Vec::new(),
            upvalues: Vec::new(),
        }
    }

    fn literals(main: Proto) -> Literals {
        read(&encode(&Chunk { endian: Endian::Little, main })).unwrap()
    }

    fn at(l: &Literals, s: &str) -> Vec<u32> {
        l.strings.get(s).map(|n| n.iter().copied().collect()).unwrap_or_default()
    }

    #[test]
    fn a_loaded_string_and_an_operand_are_read_with_their_lines() {
        let l = literals(proto(
            vec![
                OP_LOADK | 1 << 14,
                OP_SETTABLE | (256 << 23) | (258 << 14),
                OP_LOADK | 1 << 14,
                OP_EQ | (2 << 23) | (257 << 14),
            ],
            &["key", "value", "other"],
            Vec::new(),
        ));
        assert_eq!(at(&l, "value"), [10, 30, 40]);
        assert_eq!((at(&l, "key"), at(&l, "other")), (vec![20], vec![20]));
    }

    #[test]
    fn a_globals_name_is_a_global_and_not_a_string() {
        let l = literals(proto(vec![OP_SETGLOBAL | 1 << 14], &["unused", "tList"], Vec::new()));
        assert_eq!(l.globals.iter().collect::<Vec<_>>(), ["tList"]);
        assert!(l.strings.is_empty());
    }

    #[test]
    fn a_nested_functions_strings_are_read_and_its_globals_are_not_the_mains() {
        let inner = proto(vec![OP_LOADK, OP_SETGLOBAL], &["deep"], Vec::new());
        let l = literals(proto(vec![OP_CLOSURE], &[], vec![inner]));
        assert_eq!(at(&l, "deep"), [10]);
        assert!(l.globals.is_empty());
    }

    /// The word after each would read as `LOADK` of constant 0.
    #[test]
    fn upvalue_words_and_a_set_lists_count_are_not_instructions() {
        let inner = Proto { nups: 1, ..proto(Vec::new(), &[], Vec::new()) };
        let l = literals(proto(vec![OP_CLOSURE, OP_LOADK, OP_SETLIST, OP_LOADK], &["x"], vec![inner]));
        assert!(l.strings.is_empty(), "{l:?}");
    }

    #[test]
    fn bytes_that_are_not_a_chunk_are_refused() {
        assert!(read(b"\x1bLua").is_err());
    }
}
