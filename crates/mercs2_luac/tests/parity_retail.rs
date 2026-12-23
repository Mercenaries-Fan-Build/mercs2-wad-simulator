//! Does `mercs2_luac` emit the bytecode the game ships?
//!
//! Every Lua chunk of the eight WADs the game ships is compared with `mercs2_luac::compile` of the
//! decompiled file it came from (`common::corpus_root`): for each function and each function nested in
//! it, the instructions, the constants in order (numbers by their float bits), the upvalue and
//! parameter counts, the vararg flags and the stack size.
//!
//! Debug information is compared apart from that: the source name, the local variables (names and
//! instruction ranges) and the upvalue names. **Line numbers are excluded** (`linedefined`,
//! `lastlinedefined`, `lineinfo`): the corpus is decompiled, so its lines are the decompiler's. The
//! number of chunks whose line numbers are equal too is printed, not asserted.
//!
//! A chunk that differs is listed below with what differs and why. The test fails when a chunk that
//! is not listed differs, when a listed one differs in any other way, and when a listed one matches.
//!
//! What a pass shows: apart from the listed chunks, the parser and code generator vendored here emit
//! what the Lua compiler that built the shipped chunks emitted, on the sources the decompiler recovers
//! from those chunks. The two are not the same code generator: the shipped chunks come from Lua 5.1.2,
//! which compiles a constant condition (`if false`, `false and x`, `true or x`) to a bare jump, and the
//! vendored 5.1.5 loads the constant and tests it (`resident/mrxguihudfactiongauge` below). The test
//! runs no code of the game's exe, which links a parser of its own (also 5.1.2) for `loadstring`. Anything that
//! compiler folded or dropped is not in the decompiled text and so is not exercised, and neither are
//! syntax errors, limits, or constructs no shipped script uses.
//!
//! Game-gated, built by the `retail` feature: reads the `vz.wad` named by the repo-root
//! `.mercs2-local.toml` and the WADs beside it, and fails if one is absent.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mercs2_formats::ffcs::load_ffcs_archive;
use mercs2_formats::luachunk::{decode, Proto};
use mercs2_formats::scripts_block::{container_info, ScriptsBlock};
use mercs2_formats::sges::decompress_block;
use mercs2_formats::types::{type_id_for_type_hash, TYPE_HASH_SCRIPT};

/// The WADs the game ships, beside `vz.wad`, and the number of script chunks each holds. The `*-patch.wad`
/// files an install may hold are mods, and a `dlc01.wad` with the bytes of `vz.wad` is a copy of it.
const WADS: [(&str, usize); 8] = [
    ("vz.wad", 645),
    ("shell.wad", 28),
    ("Loading.wad", 1),
    ("English.wad", 1),
    ("French.wad", 1),
    ("German.wad", 1),
    ("Italian.wad", 1),
    ("Spanish.wad", 1),
];

/// The scripts whose corpus file is named after its content, not after the script: (chunk, file).
const RENAMED: [(&str, &str); 3] = [("resident/c4", "Init"), ("resident/fx", "Multi"), ("vz/vz", "xQ!L")];

/// The chunks the corpus has no file for. Each is its language's voice-over asset table; the corpus
/// holds the English one.
const NO_SOURCE: [&str; 4] = ["french/french", "german/german", "italian/italian", "spanish/spanish"];

/// One chunk that differs: its name, each difference, and the reason.
struct Listed {
    chunk: &'static str,
    differences: &'static [&'static str],
    why: &'static str,
}

/// The chunks whose code differs.
const CODE_DIFFERS: [Listed; 3] = [
    Listed {
        chunk: "resident/fx",
        differences: &["[0] constant 2, e3ff25c6c7167f0e/113ccc107cfe0491"],
        why: "Decompiled source: a line break at the start of a long string is one more than retail's \
              string holds, and Lua drops only the first.",
    },
    Listed {
        chunk: "resident/mrxguihudfactiongauge",
        differences: &["[4] code 169/169, first at 78, 6e0cda42ed70e725/84fe2d6bd304dcd7"],
        why: "Compiler and source. Retail's instruction 78 is the bare jump Lua 5.1.2 emits for `if false \
              then` (its luaK_goiftrue has a VFALSE case that 5.1.5 dropped), over to the `else` at 156. \
              The corpus text writes it as `repeat ... do break end ... until true`, whose jump lands at 168. \
              The exe's own parser has the 5.1.2 case (0x008720F0, the table at 0x00872168). Instruction 78 \
              follows a `return` and nothing jumps to it: the script does the same either way.",
    },
    Listed {
        chunk: "vz/oilcon001",
        differences: &["[94] code 26/29, first at 5, 9faf4a324b88bd0e/a3d78374da06a669"],
        why: "Decompiled source: `_RabbitStart`'s `if` is written as the boolean expression `local res = \
              not uDriver or Object.IsPlayerControlled(uDriver) or Ai.Goal(...)`, which stores a result in \
              `res` on three paths (instructions 25 to 27) that retail does not have.",
    },
];

/// The chunks whose debug names differ.
const DEBUG_DIFFERS: [Listed; 1] = [Listed {
    chunk: "vz/oilcon001",
    differences: &["[94] locals, c7284a4242509d3a/f33590b4c0b10e5e"],
    why: "The three extra instructions of the code difference lengthen the ranges of `_RabbitStart`'s locals.",
}];

/// One shipped chunk.
struct Shipped {
    /// `bank/name`: the corpus folder of the block it is in, and its script's INFO name.
    chunk: String,
    name: String,
    main: Proto,
}

/// The corpus folder for the scripts of block `path` of `wad`.
fn bank(wad: &str, path: &str) -> Result<String, String> {
    let file = path.rsplit('\\').next().unwrap_or(path);
    let stem = file.strip_suffix("_P000_Q3.block").ok_or_else(|| format!("{wad}: script block `{path}`"))?;
    Ok(match (wad, stem) {
        ("vz.wad", "resident") => "resident".into(),
        (_, "resident") => wad.trim_end_matches(".wad").to_ascii_lowercase(),
        ("vz.wad", "scripts_vz") => "vz".into(),
        ("vz.wad", "subtitles") => "vz_subtitles".into(),
        ("vz.wad", "guilayouts") => "vz_guilayouts".into(),
        ("vz.wad", s) if s.ends_with("hijack") || s.starts_with("hijack_") => "vz_hijacks".into(),
        ("vz.wad", s) if s.ends_with("_con") || s.ends_with("_job") => "vz_missions".into(),
        _ => return Err(format!("{wad}: no corpus folder is known for script block `{path}`")),
    })
}

/// Every script chunk of `wad`, from the blocks its ASET table names for scripts.
fn shipped(vz: &Path, wad: &str) -> Result<Vec<Shipped>, String> {
    /// The largest block of a shipped WAD that holds scripts is the resident one, about 25 MB.
    const MAX_BLOCK: u64 = 64 << 20;
    let at = vz.with_file_name(wad);
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", at.display());
    let mut file = std::fs::File::open(&at).map_err(|e| fail(&e))?;
    let size = file.metadata().map_err(|e| fail(&e))?.len();
    let archive = load_ffcs_archive(&mut file, size).map_err(|e| fail(&e))?;
    let script_type = type_id_for_type_hash(TYPE_HASH_SCRIPT).ok_or("no ASET type for scripts")?;
    let blocks: BTreeSet<u16> = archive.aset.iter().filter(|a| a.type_id == script_type).map(|a| a.block_index()).collect();
    let mut out = Vec::new();
    for index in blocks {
        let row = archive.indx.get(usize::from(index)).ok_or_else(|| fail(&format!("no block {index}")))?;
        for pages in [row.compressed_page_count(), row.decompressed_page_count()] {
            if u64::from(pages) * mercs2_formats::ffcs::PAGE_SIZE > MAX_BLOCK {
                return Err(fail(&format!("block {index} claims {pages} pages")));
            }
        }
        let path = archive.paths.get(usize::from(index)).ok_or_else(|| fail(&format!("no path for block {index}")))?;
        let bank = bank(wad, path)?;
        let bytes = decompress_block(&mut file, &archive.indx, index).map_err(|e| fail(&e))?;
        let block = ScriptsBlock::parse(&bytes).map_err(|e| fail(&format!("{path}: {e}")))?;
        let before = out.len();
        for (i, entry) in block.entries.iter().enumerate() {
            if entry.type_hash != TYPE_HASH_SCRIPT {
                continue;
            }
            let what = |e: &dyn std::fmt::Display| fail(&format!("{path} entry {i}: {e}"));
            let name = container_info(&entry.bytes).map_err(|e| what(&e))?.name;
            let main = decode(&block.extract_lua(i).map_err(|e| what(&e))?).map_err(|e| what(&e))?.main;
            out.push(Shipped { chunk: format!("{bank}/{name}"), name, main });
        }
        if out.len() == before {
            return Err(fail(&format!("{path}: ASET names it for scripts and it holds none")));
        }
    }
    Ok(out)
}

/// The FNV-1a 64 of a value's `Debug` text, for both sides of a difference: a listed chunk whose differing list
/// changes anywhere, not only at the first place, is then a different finding.
fn digests<T: std::fmt::Debug + ?Sized>(retail: &T, ours: &T) -> String {
    let fnv = |v: &T| {
        format!("{v:?}").bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
    };
    format!("{:016x}/{:016x}", fnv(retail), fnv(ours))
}

/// Every difference in code between two functions and those nested in them, as `[path] what`.
fn code_differences(retail: &Proto, ours: &Proto, path: &str, out: &mut Vec<String>) {
    let here = if path.is_empty() { "[]" } else { path };
    let shape = |p: &Proto| (p.nups, p.num_params, p.is_vararg, p.max_stack);
    if shape(retail) != shape(ours) {
        out.push(format!("{here} upvalues, parameters, vararg, stack {:?}/{:?}", shape(retail), shape(ours)));
    }
    if retail.code != ours.code {
        let first = retail.code.iter().zip(&ours.code).position(|(a, b)| a != b).unwrap_or(retail.code.len().min(ours.code.len()));
        let both = digests(&retail.code, &ours.code);
        out.push(format!("{here} code {}/{}, first at {first}, {both}", retail.code.len(), ours.code.len()));
    }
    if retail.constants != ours.constants {
        let first = retail.constants.iter().zip(&ours.constants).position(|(a, b)| a != b);
        let both = digests(&retail.constants, &ours.constants);
        match first {
            Some(k) if retail.constants.len() == ours.constants.len() => out.push(format!("{here} constant {k}, {both}")),
            _ => out.push(format!("{here} constants {}/{}, {both}", retail.constants.len(), ours.constants.len())),
        }
    }
    if retail.protos.len() != ours.protos.len() {
        out.push(format!("{here} nested functions {}/{}", retail.protos.len(), ours.protos.len()));
    }
    for (i, (r, o)) in retail.protos.iter().zip(&ours.protos).enumerate() {
        code_differences(r, o, &format!("{path}[{i}]"), out);
    }
}

/// Every difference in source name, local variables and upvalue names, as `[path] what`.
fn debug_differences(retail: &Proto, ours: &Proto, path: &str, out: &mut Vec<String>) {
    let here = if path.is_empty() { "[]" } else { path };
    if retail.source != ours.source {
        out.push(format!("{here} source name"));
    }
    if retail.loc_vars != ours.loc_vars {
        out.push(format!("{here} locals, {}", digests(&retail.loc_vars, &ours.loc_vars)));
    }
    if retail.upvalues != ours.upvalues {
        out.push(format!("{here} upvalue names"));
    }
    for (i, (r, o)) in retail.protos.iter().zip(&ours.protos).enumerate() {
        debug_differences(r, o, &format!("{path}[{i}]"), out);
    }
}

fn same_lines(retail: &Proto, ours: &Proto) -> bool {
    (retail.line_defined, retail.last_line_defined, &retail.line_info) == (ours.line_defined, ours.last_line_defined, &ours.line_info)
        && retail.protos.len() == ours.protos.len()
        && retail.protos.iter().zip(&ours.protos).all(|(r, o)| same_lines(r, o))
}

/// What is wrong with a list against what was found: unlisted, changed, and listed but matching.
fn check(what: &str, listed: &[Listed], found: &BTreeMap<String, Vec<String>>, wrong: &mut Vec<String>) {
    for (chunk, differences) in found {
        match listed.iter().find(|l| l.chunk == chunk) {
            None => wrong.push(format!("{what}: {chunk} differs and is not listed: {differences:?}")),
            Some(l) if l.differences != differences.as_slice() => {
                wrong.push(format!("{what}: {chunk} differs as {differences:?}, listed as {:?}", l.differences));
            }
            Some(_) => {}
        }
    }
    for l in listed.iter().filter(|l| !found.contains_key(l.chunk)) {
        wrong.push(format!("{what}: {} is listed ({}) and matches: take it off the list", l.chunk, l.why));
    }
}

/// The corpus files, as `folder/stem`.
fn sources(corpus: &Path) -> BTreeMap<String, PathBuf> {
    let read = |d: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(d)
            .unwrap_or_else(|e| panic!("{}: {e}", d.display()))
            .map(|e| e.unwrap_or_else(|e| panic!("{}: {e}", d.display())).path())
            .collect()
    };
    let mut out = BTreeMap::new();
    for folder in read(corpus).into_iter().filter(|p| p.is_dir()) {
        for file in read(&folder).into_iter().filter(|p| p.extension().is_some_and(|x| x == "lua")) {
            let key = format!("{}/{}", folder.file_name().unwrap().to_string_lossy(), file.file_stem().unwrap().to_string_lossy());
            out.insert(key, file);
        }
    }
    out
}

#[test]
fn every_shipped_chunk_is_what_our_compiler_emits_for_its_source() {
    let vz = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
    let corpus = common::corpus_root().expect("the vendored Lua corpus (crates/mercs2_script/corpus) is missing");
    let files = sources(&corpus);

    let mut wrong = Vec::new();
    let mut seen = BTreeSet::new();
    let mut used = BTreeSet::new();
    let mut no_source = Vec::new();
    let mut code = BTreeMap::new();
    let mut debug = BTreeMap::new();
    let (mut chunks, mut with_source, mut lines) = (0usize, 0usize, 0usize);

    for (wad, count) in WADS {
        let found = shipped(&vz, wad).unwrap_or_else(|e| panic!("{e}"));
        if found.len() != count {
            wrong.push(format!("{wad}: {} script chunks, expected {count}", found.len()));
        }
        let (mut sourced, mut identical) = (0, 0);
        for s in &found {
            chunks += 1;
            if !seen.insert(s.chunk.clone()) {
                wrong.push(format!("{wad}: two chunks named {}", s.chunk));
            }
            // A script's INFO name and its file's name differ in case in places.
            let file = match RENAMED.iter().find(|(chunk, _)| *chunk == s.chunk) {
                Some((_, stem)) => format!("{}{stem}", &s.chunk[..s.chunk.len() - s.name.len()]),
                None => s.chunk.clone(),
            };
            let Some((key, path)) = files.iter().find(|(k, _)| k.eq_ignore_ascii_case(&file)) else {
                no_source.push(s.chunk.clone());
                continue;
            };
            used.insert(key.clone());
            sourced += 1;
            let source = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            // The header keeps the chunk name verbatim, and retail used the bare script name.
            let ours = match mercs2_luac::compile(&source, &s.name) {
                Ok(bytes) => decode(&bytes).unwrap_or_else(|e| panic!("{}: our chunk: {e}", s.chunk)).main,
                Err(e) => {
                    wrong.push(format!("{}: does not compile: {e}", s.chunk));
                    continue;
                }
            };
            let mut differences = Vec::new();
            code_differences(&s.main, &ours, "", &mut differences);
            if differences.is_empty() {
                identical += 1;
            } else {
                code.insert(s.chunk.clone(), differences);
            }
            let mut names = Vec::new();
            debug_differences(&s.main, &ours, "", &mut names);
            if !names.is_empty() {
                debug.insert(s.chunk.clone(), names);
            }
            lines += usize::from(same_lines(&s.main, &ours));
        }
        with_source += sourced;
        eprintln!("{wad}: {} chunks, {sourced} with a source, {identical} with identical code", found.len());
    }

    let unused: Vec<&String> = files.keys().filter(|k| !used.contains(*k)).collect();
    eprintln!(
        "all: {chunks} chunks, {with_source} with a source, {} identical code, {} differ, {} without a source; \
         debug names differ in {}; line numbers equal in {lines}; {} corpus files, {} used by no chunk",
        with_source - code.len(),
        code.len(),
        no_source.len(),
        debug.len(),
        files.len(),
        unused.len()
    );
    for l in &CODE_DIFFERS {
        eprintln!("   differs {}: {}", l.chunk, l.why);
    }
    for chunk in &no_source {
        eprintln!("   no source: {chunk}");
    }

    no_source.sort();
    if no_source != NO_SOURCE {
        wrong.push(format!("chunks without a source: {no_source:?}, listed: {NO_SOURCE:?}"));
    }
    if !unused.is_empty() {
        wrong.push(format!("corpus files no chunk comes from: {unused:?}"));
    }
    check("code", &CODE_DIFFERS, &code, &mut wrong);
    check("debug names", &DEBUG_DIFFERS, &debug, &mut wrong);
    assert!(wrong.is_empty(), "{} finding(s):\n{}", wrong.len(), wrong.join("\n"));
}

/// The comparison reports a change of each thing it claims to compare, in a nested function, and
/// ignores line numbers. Needs no game data.
#[test]
fn the_comparison_sees_each_change_and_ignores_lines() {
    let compile = |source: &str| {
        decode(&mercs2_luac::compile(source, "t").expect("compile")).expect("decode").main
    };
    let base = compile("local u = 1\nfunction f(a)\n  local b = a + u\n  return b, 'x', 2.5\nend");
    let code = |other: &Proto| {
        let mut out = Vec::new();
        code_differences(&base, other, "", &mut out);
        out
    };
    let debug = |other: &Proto| {
        let mut out = Vec::new();
        debug_differences(&base, other, "", &mut out);
        out
    };
    let changed = |edit: fn(&mut Proto)| {
        let mut p = base.clone();
        edit(&mut p.protos[0]);
        p
    };

    let moved = compile("\n\nlocal u = 1\n\nfunction f(a)\n\n  local b = a + u\n  return b, 'x', 2.5\nend");
    assert_eq!((code(&moved), debug(&moved)), (Vec::new(), Vec::new()));
    assert!(!same_lines(&base, &moved));

    assert!(code(&changed(|f| f.code[0] ^= 1 << 6))[0].starts_with("[0] code"));
    assert!(code(&changed(|f| f.code.push(0x1e)))[0].starts_with("[0] code"));
    assert!(code(&changed(|f| f.constants.swap(0, 1)))[0].starts_with("[0] constant 0, "));
    assert!(code(&changed(|f| f.constants.truncate(1)))[0].starts_with("[0] constants 2/1, "));
    // A second change behind the first one is a different finding.
    assert_ne!(
        code(&changed(|f| f.code[0] ^= 1 << 6)),
        code(&changed(|f| {
            f.code[0] ^= 1 << 6;
            f.code[1] ^= 1 << 6;
        }))
    );
    for edit in [
        (|f: &mut Proto| f.max_stack += 1) as fn(&mut Proto),
        |f| f.nups += 1,
        |f| f.num_params += 1,
        |f| f.is_vararg += 2,
    ] {
        assert!(code(&changed(edit))[0].starts_with("[0] upvalues, parameters"));
    }
    let mut without = base.clone();
    without.protos.clear();
    assert_eq!(code(&without), ["[] nested functions 1/0"]);

    assert!(debug(&changed(|f| f.loc_vars[1].name.push(b'2')))[0].starts_with("[0] locals, "));
    assert!(debug(&changed(|f| f.loc_vars[1].end_pc += 1))[0].starts_with("[0] locals, "));
    assert_eq!(debug(&changed(|f| f.upvalues[0].push(b'2'))), ["[0] upvalue names"]);
    assert_eq!(debug(&changed(|f| f.source = Some(b"other".to_vec()))), ["[0] source name"]);
}
