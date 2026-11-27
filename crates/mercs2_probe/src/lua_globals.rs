//! `lua-globals`: every capitalised global the shipped level scripts read that nothing defines.
//!
//! The level's script host has no stand-in for an engine name this build lacks: a read of an
//! undefined global is nil, and a script that indexes or calls it raises, which stops the game. This
//! lists those reads from the bytecode, so a missing engine name is found by reading the scripts once
//! and not by playing every mission.
//!
//! A script runs in its own environment whose misses fall through to the globals, so a `GETGLOBAL`
//! of a name is defined when
//!
//! * the script itself writes it (`SETGLOBAL` anywhere in the chunk: a module function or variable),
//! * a script it inherits from writes it (`inherit("Base")`, transitively),
//! * some script imports a module under that name (`import`, `dynamic_import`, `inherit`: the loader
//!   binds the module as a global of the name it was asked for),
//! * some script assigns it on `_G` (`_G.Name = …`), or
//! * the engine defines it: the globals of a script host with this build's bindings installed.
//!
//! Anything else is reported, with how many of its reads are dereferenced at once (indexed, called
//! or used as a method receiver before the register is written again). A dereferenced read raises
//! on nil; the others carry the nil on.
//!
//! Usage:
//!   mercs2_probe lua-globals [--wad <vz.wad>] [--exe <unpacked exe>] <out.tsv>
//!
//! `--exe` adds a column: whether the image holds the name as a whole NUL-delimited string, which an
//! engine that registers the name by hand would.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;

use mercs2_formats::luachunk::{Constant, Proto};

/// Lua 5.1 opcodes this reads (`lopcodes.h`).
const OP_MOVE: u32 = 0;
const OP_LOADK: u32 = 1;
const OP_LOADNIL: u32 = 3;
const OP_GETGLOBAL: u32 = 5;
const OP_GETTABLE: u32 = 6;
const OP_SETGLOBAL: u32 = 7;
const OP_SETUPVAL: u32 = 8;
const OP_SETTABLE: u32 = 9;
const OP_SELF: u32 = 11;
const OP_CONCAT: u32 = 21;
const OP_JMP: u32 = 22;
const OP_CALL: u32 = 28;
const OP_TAILCALL: u32 = 29;
const OP_RETURN: u32 = 30;
const OP_SETLIST: u32 = 34;
const OP_CLOSE: u32 = 35;
const OP_VARARG: u32 = 37;

/// The banks the level's host loads from, as `mercs2_formats::lua_linemap` names them.
const LEVEL_BANKS: [&str; 2] = ["resident", "vz"];

fn op(i: u32) -> u32 {
    i & 0x3F
}
fn a(i: u32) -> u32 {
    (i >> 6) & 0xFF
}
fn c(i: u32) -> u32 {
    (i >> 14) & 0x1FF
}
fn b(i: u32) -> u32 {
    (i >> 23) & 0x1FF
}
fn bx(i: u32) -> u32 {
    i >> 14
}

/// Constant `k` of `p` as a string.
fn kstr(p: &Proto, k: u32) -> Option<String> {
    match p.constants.get(k as usize)? {
        Constant::String(s) => Some(String::from_utf8_lossy(s).into_owned()),
        _ => None,
    }
}

/// One global read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    pub name: String,
    /// The line of the read, 0 in a chunk without line info.
    pub line: u32,
    /// Whether the value is indexed, called or used as a method receiver before its register is
    /// written again.
    pub deref: bool,
}

/// What one script does with globals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Globals {
    pub reads: Vec<Read>,
    /// Names the script writes with `SETGLOBAL`.
    pub writes: BTreeSet<String>,
    /// Module names it passes to `import`, `dynamic_import` and `inherit`.
    pub imports: BTreeSet<String>,
    /// The modules it inherits from.
    pub bases: Vec<String>,
    /// Names it assigns on `_G`.
    pub on_g: BTreeSet<String>,
}

/// Whether the instruction at `pc` writes register `r`.
fn writes_register(i: u32, r: u32) -> bool {
    match op(i) {
        OP_SETGLOBAL | OP_SETUPVAL | OP_SETTABLE | OP_JMP | OP_RETURN | OP_SETLIST | OP_CLOSE => false,
        // LOADNIL A B sets R(A)..R(B); CALL A leaves its results from R(A) up; VARARG and CONCAT
        // write R(A) too, and SELF writes R(A) and R(A+1).
        OP_LOADNIL => (a(i)..=b(i)).contains(&r),
        OP_SELF => r == a(i) || r == a(i) + 1,
        OP_CALL | OP_TAILCALL | OP_VARARG => r >= a(i),
        _ => r == a(i),
    }
}

/// Whether the value `GETGLOBAL` put in register `r` at `pc` is dereferenced before `r` is written
/// again or control leaves the straight line.
fn dereferenced(p: &Proto, pc: usize, r: u32) -> bool {
    for &i in &p.code[pc + 1..] {
        match op(i) {
            OP_GETTABLE | OP_SELF if b(i) == r => return true,
            OP_SETTABLE if a(i) == r => return true,
            OP_CALL | OP_TAILCALL if a(i) == r => return true,
            OP_JMP | OP_RETURN => return false,
            // A copy carries the value somewhere this does not follow.
            OP_MOVE if b(i) == r => return false,
            OP_CONCAT if (b(i)..=c(i)).contains(&r) => return true,
            _ => {}
        }
        if writes_register(i, r) {
            return false;
        }
    }
    false
}

fn walk(p: &Proto, out: &mut Globals) {
    for (pc, &i) in p.code.iter().enumerate() {
        match op(i) {
            OP_GETGLOBAL => {
                let Some(name) = kstr(p, bx(i)) else { continue };
                let r = a(i);
                let next = p.code.get(pc + 1).copied();
                let call = p.code.get(pc + 2).copied();
                // `f("Name" …)`: the function, its first argument a string constant, the call.
                let first_arg = match (next, call) {
                    (Some(n), Some(_)) if op(n) == OP_LOADK && a(n) == r + 1 => kstr(p, bx(n)),
                    _ => None,
                };
                match (name.as_str(), first_arg) {
                    ("import" | "dynamic_import", Some(module)) => {
                        out.imports.insert(module);
                    }
                    ("inherit", Some(module)) => {
                        out.imports.insert(module.clone());
                        out.bases.push(module);
                    }
                    _ => {}
                }
                // `_G.Name = …`: SETTABLE on the register `_G` was read into, with a constant key.
                if name == "_G" {
                    for &j in &p.code[pc + 1..] {
                        if op(j) == OP_SETTABLE && a(j) == r && b(j) >= 256 {
                            if let Some(key) = kstr(p, b(j) - 256) {
                                out.on_g.insert(key);
                            }
                        }
                        if writes_register(j, r) || matches!(op(j), OP_JMP | OP_RETURN) {
                            break;
                        }
                    }
                }
                out.reads.push(Read { name, line: p.line_info.get(pc).copied().unwrap_or(0), deref: dereferenced(p, pc, r) });
            }
            OP_SETGLOBAL => {
                if let Some(name) = kstr(p, bx(i)) {
                    out.writes.insert(name);
                }
            }
            _ => {}
        }
    }
    for child in &p.protos {
        walk(child, out);
    }
}

/// What a chunk does with globals, its nested functions included.
pub fn globals_of(main: &Proto) -> Globals {
    let mut out = Globals::default();
    walk(main, &mut out);
    out
}

/// An undefined name's reads across the scripts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Undefined {
    pub reads: usize,
    pub deref: usize,
    /// `script:line` of each reading script's first read.
    pub sites: Vec<String>,
}

/// The capitalised globals `scripts` read that neither they nor `engine` define, by name.
pub fn undefined(scripts: &[(String, Globals)], engine: &BTreeSet<String>) -> BTreeMap<String, Undefined> {
    let by_name: BTreeMap<String, &Globals> = scripts.iter().map(|(n, g)| (n.to_ascii_lowercase(), g)).collect();
    let mut everywhere: BTreeSet<&str> = engine.iter().map(String::as_str).collect();
    for (_, g) in scripts {
        everywhere.extend(g.imports.iter().map(String::as_str));
        everywhere.extend(g.on_g.iter().map(String::as_str));
    }
    let mut out: BTreeMap<String, Undefined> = BTreeMap::new();
    for (script, g) in scripts {
        // The script's own writes and those of every script it inherits from.
        let mut own: BTreeSet<&str> = g.writes.iter().map(String::as_str).collect();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut bases: Vec<String> = g.bases.clone();
        while let Some(base) = bases.pop() {
            let key = base.to_ascii_lowercase();
            if !seen.insert(key.clone()) {
                continue;
            }
            if let Some(bg) = by_name.get(&key) {
                own.extend(bg.writes.iter().map(String::as_str));
                bases.extend(bg.bases.iter().cloned());
            }
        }
        let mut first: BTreeSet<&str> = BTreeSet::new();
        for r in &g.reads {
            let capital = r.name.chars().next().is_some_and(|ch| ch.is_ascii_uppercase());
            if !capital || own.contains(r.name.as_str()) || everywhere.contains(r.name.as_str()) {
                continue;
            }
            let u = out.entry(r.name.clone()).or_default();
            u.reads += 1;
            u.deref += usize::from(r.deref);
            if first.insert(r.name.as_str()) {
                u.sites.push(format!("{script}:{}", r.line));
            }
        }
    }
    out
}

/// The globals of a script host with this build's engine bindings installed.
fn engine_globals() -> Result<BTreeSet<String>, String> {
    let host = Rc::new(RefCell::new(mercs2_engine::script_host::GameScriptHost::new("vz")));
    let sh = mercs2_engine::script::ScriptHost::bare().map_err(|e| format!("script host: {e}"))?;
    sh.register_engine(host).map_err(|e| format!("engine bindings: {e}"))?;
    let mut out = BTreeSet::new();
    for pair in sh.lua().globals().pairs::<mercs2_luac::rt::Value, mercs2_luac::rt::Value>() {
        let (k, _) = pair.map_err(|e| format!("reading the globals: {e}"))?;
        if let mercs2_luac::rt::Value::String(s) = k {
            out.insert(s.to_string_lossy());
        }
    }
    Ok(out)
}

/// Whether `image` holds `name` as a whole NUL-delimited string.
fn in_image(image: &[u8], name: &str) -> bool {
    let n = name.as_bytes();
    image.windows(n.len() + 2).any(|w| w[0] == 0 && &w[1..=n.len()] == n && w[n.len() + 1] == 0)
}

pub fn lua_globals(wadpath: &str, exe: Option<&Path>, out: &Path) -> Result<(), String> {
    let mut scripts: Vec<(String, Globals)> = Vec::new();
    for bank in LEVEL_BANKS {
        for s in mercs2_formats::lua_linemap::shipped_scripts(Path::new(wadpath), bank)? {
            scripts.push((s.name.clone(), globals_of(&s.main)));
        }
    }
    let engine = engine_globals()?;
    let found = undefined(&scripts, &engine);
    let image = exe.map(|p| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))).transpose()?;

    let mut text = String::from(
        "# Capitalised globals the level's shipped scripts read that no script and no engine binding defines,\n\
         # written by `mercs2_probe lua-globals` (crates/mercs2_probe/src/lua_globals.rs).\n",
    );
    text.push_str(&format!("# {} scripts of banks {}; {} engine globals\n", scripts.len(), LEVEL_BANKS.join(" + "), engine.len()));
    text.push_str("name\treads\tdereferenced\tscripts\tin_exe\tfirst_reads\n");
    for (name, u) in &found {
        let in_exe = match &image {
            Some(bytes) => if in_image(bytes, name) { "yes" } else { "no" },
            None => "-",
        };
        text.push_str(&format!("{name}\t{}\t{}\t{}\t{in_exe}\t{}\n", u.reads, u.deref, u.sites.len(), u.sites.join(" ")));
    }
    std::fs::write(out, &text).map_err(|e| format!("{}: {e}", out.display()))?;
    let deref = found.values().filter(|u| u.deref > 0).count();
    println!("[lua-globals] {} scripts, {} undefined capitalised globals ({deref} dereferenced) -> {}", scripts.len(), found.len(), out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn globals(src: &str) -> Globals {
        let chunk = mercs2_luac::compile(src, "@test").expect("compiles");
        globals_of(&mercs2_formats::luachunk::decode(&chunk).expect("decodes").main)
    }

    fn read<'a>(g: &'a Globals, name: &str) -> &'a Read {
        g.reads.iter().find(|r| r.name == name).unwrap_or_else(|| panic!("no read of {name}"))
    }

    /// An indexed, a called and a method-receiver read are dereferenced; a read that is only tested,
    /// stored or passed on is not.
    #[test]
    fn a_read_is_dereferenced_when_indexed_or_called() {
        let g = globals(
            "local a = Indexed.field\n\
             Called(1)\n\
             Receiver:Method()\n\
             if Tested then end\n\
             local keep = Stored\n\
             print(Passed)\n",
        );
        assert!(read(&g, "Indexed").deref);
        assert!(read(&g, "Called").deref);
        assert!(read(&g, "Receiver").deref);
        assert!(!read(&g, "Tested").deref);
        assert!(!read(&g, "Stored").deref);
        assert!(!read(&g, "Passed").deref);
        assert_eq!(read(&g, "Called").line, 2);
    }

    /// Writes, imports, inherits and `_G` assignments are what define a name, nested functions
    /// included.
    #[test]
    fn writes_imports_and_g_assignments_are_collected() {
        let g = globals(
            "import(\"MrxGui\")\n\
             inherit(\"MrxTask\")\n\
             dynamic_import(\"Late\", function() end)\n\
             _G.Hud = HudInterface\n\
             function Start() Counter = 1 end\n",
        );
        assert_eq!(g.imports.iter().map(String::as_str).collect::<Vec<_>>(), ["Late", "MrxGui", "MrxTask"]);
        assert_eq!(g.bases, ["MrxTask"]);
        assert!(g.on_g.contains("Hud"));
        assert!(g.writes.contains("Start") && g.writes.contains("Counter"));
    }

    /// A name is defined by the reading script, by a script it inherits from, by an import anywhere,
    /// by a `_G` assignment anywhere or by the engine. A lower-case name is never reported.
    #[test]
    fn only_names_nothing_defines_are_reported() {
        let base = globals("function Create() end\n");
        let task = globals(
            "inherit(\"Base\")\n\
             function Activated()\n\
               Create()\n\
               Mine()\n\
               Other.Go()\n\
               Hud.Show()\n\
               Pg.Spawn()\n\
               Controller.x = 1\n\
               local m = Marker\n\
               lower.case()\n\
             end\n\
             function Mine() end\n",
        );
        let other = globals("import(\"Other\")\n_G.Hud = {}\n");
        let scripts = vec![("base".to_string(), base), ("Task".to_string(), task), ("boot".to_string(), other)];
        let engine: BTreeSet<String> = ["Pg".to_string()].into();
        let found = undefined(&scripts, &engine);
        assert_eq!(found.keys().map(String::as_str).collect::<Vec<_>>(), ["Controller", "Marker"]);
        assert_eq!((found["Controller"].reads, found["Controller"].deref), (1, 1));
        assert_eq!((found["Marker"].reads, found["Marker"].deref), (1, 0));
        assert_eq!(found["Controller"].sites, ["Task:8"]);
    }

    #[test]
    fn a_name_in_the_image_is_a_whole_string() {
        let image = b"\0GuiSetDialogBoxMode\0xGuiSetSupportMenuMode\0Marker.Add\0";
        assert!(in_image(image, "GuiSetDialogBoxMode"));
        assert!(!in_image(image, "GuiSetSupportMenuMode"), "preceded by a letter");
        assert!(!in_image(image, "Marker"), "a prefix of a longer string");
    }
}
