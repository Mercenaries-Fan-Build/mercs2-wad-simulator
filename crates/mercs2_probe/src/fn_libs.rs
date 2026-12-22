//! Libraries the exe imports from, mapped into the emulator so their own code runs.
//!
//! `libraries: [msvcr80.dll, d3dx9_36.dll]` in a spec maps those modules from a memory dump of the running game
//! (`--dump <file>`, or `dump:` in the spec): the module's captured pages at the base the process loaded it at,
//! with the data the process had. The exe's import address table is then read from the same dump, so each import
//! slot holds the address of the library code of that run, and a call through it executes the library's bytes.
//! Nothing is modelled: `floor`, `_CIsqrt`, `_CIpow`, `_CIsin`, `_CIcos`, the `__libm_sse2_*` family and the D3DX
//! maths are the library's own instructions, so their results are what the processor gave the game, as far as
//! the emulator's arithmetic is the processor's (see the marks in [`crate::fn_services`]).
//!
//! # Why the dump and not the DLL file
//!
//! The tree holds the game folder's `msvcr80.dll` and `d3dx9_36.dll`. Their exports' RVAs, subtracted from the
//! import slots of the unpacked exe (`mercs2_unpacked.exe`, one process's resolved table), must all give one base
//! for the file to be the module that process loaded. `d3dx9_36.dll` does (26 of 26 imports give base
//! `0x70040000`). `msvcr80.dll` does not: its functions sit 21 to 1500 bytes from where the process had them, so the
//! process ran another build of the C runtime (the side-by-side one) than the copy in the game folder. The dump's
//! pages are the bytes that ran, so they are the source; the sha256 of what was mapped is in the vectors header.
//!
//! A module page the dump did not capture is left unmapped: touching it is a fault with its address, never zeros.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use minidump::{MinidumpModule, MinidumpModuleList, Module};
use sha2::{Digest, Sha256};

use crate::dump::Capture;

thread_local! {
    static CAPTURES: RefCell<HashMap<PathBuf, &'static Capture>> = RefCell::new(HashMap::new());
}

/// Open a dump once per thread and keep it for the life of the process (a dump is a 1–2 GiB map).
pub fn capture(path: &Path) -> Result<&'static Capture, String> {
    let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(c) = CAPTURES.with(|m| m.borrow().get(&key).copied()) {
        return Ok(c);
    }
    let cap: &'static Capture = Box::leak(Box::new(Capture::open(path)?));
    CAPTURES.with(|m| m.borrow_mut().insert(key, cap));
    Ok(cap)
}

/// A dump's short name: the part of the file name after the date, else the file or folder name.
pub fn dump_label(path: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("dump");
    stem.split_once('_').map(|(d, l)| if d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()) { l } else { stem }).unwrap_or(stem).to_string()
}

/// One module as the process had it.
pub struct LoadedLib {
    pub name: String,
    pub base: u32,
    pub size: u32,
    /// Runs of captured pages `(address, bytes)`.
    pub runs: Vec<(u32, Vec<u8>)>,
    /// Pages the dump did not capture.
    pub missing_pages: usize,
    pub sha256: String,
    pub source: String,
    /// Exported functions `(address, "module!name")`.
    pub entries: Vec<(u32, String)>,
    /// The module's own imports `(address held in its IAT, "dll!name")`.
    pub imports: Vec<(u32, String)>,
}

fn module_named(cap: &Capture, name: &str) -> Result<MinidumpModule, String> {
    let list = cap.dump.get_stream::<MinidumpModuleList>().map_err(|e| format!("{}: no module list ({e})", cap.path.display()))?;
    let want = name.to_ascii_lowercase();
    let found: Vec<&MinidumpModule> = list.iter().filter(|m| m.code_file().rsplit(['\\', '/']).next().unwrap_or("").to_ascii_lowercase() == want).collect();
    match found.len() {
        0 => Err(format!("{}: no module {name} in the module list", cap.path.display())),
        1 => Ok(found[0].clone()),
        n => Err(format!("{}: {n} modules named {name}", cap.path.display())),
    }
}

/// The modules the process had loaded when the dump was taken: `(file name lower-cased, base, size)`.
pub fn module_list(cap: &Capture) -> Result<Vec<(String, u32, u32)>, String> {
    let list = cap.dump.get_stream::<MinidumpModuleList>().map_err(|e| format!("{}: no module list ({e})", cap.path.display()))?;
    Ok(list.iter().map(|m| (m.code_file().rsplit(['\\', '/']).next().unwrap_or("").to_ascii_lowercase(), m.base_address() as u32, m.size() as u32)).collect())
}

/// What `GetModuleHandleA(name)` answers in the captured process: the base of the module the list holds under that
/// name (`.dll` is appended to a name with no extension, as Windows does), `None` when the process had no such module.
pub fn module_handle(cap: &Capture, name: &str) -> Result<Option<u32>, String> {
    let mut want = name.to_ascii_lowercase();
    if !want.contains('.') {
        want.push_str(".dll");
    } else if let Some(stripped) = want.strip_suffix('.') {
        want = stripped.to_string();
    }
    Ok(module_list(cap)?.into_iter().find(|(n, _, _)| *n == want).map(|(_, b, _)| b))
}

/// How a caller names an export.
pub enum ProcKey<'a> {
    Name(&'a str),
    Ordinal(u32),
}

/// What `GetProcAddress(module, key)` answers in the captured process, from the module's export table in the dump.
/// A forwarded export (`"NTDLL.RtlDecodePointer"`) is answered with the address in the module it forwards to, as Windows
/// does. `None`: the module exports no such name. An error: the table or a forward target is not in the dump.
pub fn proc_address(cap: &Capture, base: u32, key: &ProcKey, depth: u32) -> Result<Option<u32>, String> {
    if depth > 8 {
        return Err(format!("export forwarders from 0x{base:08X} nest deeper than 8"));
    }
    let mem = cap.mem()?;
    let u32_at = |va: u32| mem.u32(va);
    let pe = u32_at(base + 0x3C)?;
    let opt = base + pe + 24;
    let (er, es) = (u32_at(opt + 96)?, u32_at(opt + 100)?);
    if er == 0 {
        return Ok(None);
    }
    let e = base + er;
    let (ord_base, nfun, nnames, afun, anames, aords) = (u32_at(e + 16)?, u32_at(e + 20)?, u32_at(e + 24)?, u32_at(e + 28)?, u32_at(e + 32)?, u32_at(e + 36)?);
    let index = match key {
        ProcKey::Ordinal(o) => o.checked_sub(ord_base),
        ProcKey::Name(want) => {
            let mut found = None;
            for i in 0..nnames {
                let name = mem.cstr(base + u32_at(base + anames + 4 * i)?, 256)?;
                if name == *want {
                    found = Some(mem.u16(base + aords + 2 * i)? as u32);
                    break;
                }
            }
            found
        }
    };
    let Some(index) = index.filter(|i| *i < nfun) else { return Ok(None) };
    let frva = u32_at(base + afun + 4 * index)?;
    if frva >= er && frva < er + es {
        let fwd = mem.cstr(base + frva, 256)?;
        let (module, what) = fwd.split_once('.').ok_or_else(|| format!("export forwarder {fwd:?} has no `.`"))?;
        let target = module_handle(cap, module)?.ok_or_else(|| format!("export forwarder {fwd:?}: the dump's module list has no {module}"))?;
        let key = match what.strip_prefix('#') {
            Some(o) => ProcKey::Ordinal(o.parse().map_err(|_| format!("export forwarder {fwd:?}: ordinal"))?),
            None => ProcKey::Name(what),
        };
        return proc_address(cap, target, &key, depth + 1);
    }
    Ok(Some(base + frva))
}

thread_local! {
    static LIBS: RefCell<HashMap<(PathBuf, String), std::rc::Rc<LoadedLib>>> = RefCell::new(HashMap::new());
}

/// `name` out of `cap`, read once per thread.
pub fn load(cap: &Capture, name: &str) -> Result<std::rc::Rc<LoadedLib>, String> {
    let key = (cap.path.clone(), name.to_ascii_lowercase());
    if let Some(l) = LIBS.with(|m| m.borrow().get(&key).cloned()) {
        return Ok(l);
    }
    let lib = std::rc::Rc::new(from_dump(cap, name)?);
    LIBS.with(|m| m.borrow_mut().insert(key, lib.clone()));
    Ok(lib)
}

/// Map `name` out of `cap`.
pub fn from_dump(cap: &Capture, name: &str) -> Result<LoadedLib, String> {
    let m = module_named(cap, name)?;
    let (base, size) = (m.base_address() as u32, m.size() as u32);
    let mem = cap.mem()?;
    let mut runs: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut missing = 0usize;
    let mut sha = Sha256::new();
    let mut page = 0u32;
    while page < size {
        let at = base + page;
        let n = (size - page).min(0x1000) as usize;
        match mem.read(at, n) {
            Ok(b) => {
                sha.update(at.to_le_bytes());
                sha.update(&b);
                match runs.last_mut() {
                    Some((va, bytes)) if *va + bytes.len() as u32 == at => bytes.extend_from_slice(&b),
                    _ => runs.push((at, b)),
                }
            }
            Err(_) => missing += 1,
        }
        page += 0x1000;
    }
    let read = |va: u32, n: usize| mem.read(va, n).ok();
    let u32_at = |va: u32| read(va, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let cstr = |va: u32| {
        let mut out = String::new();
        for i in 0..256 {
            match read(va + i, 1) {
                Some(b) if b[0] != 0 => out.push(b[0] as char),
                _ => break,
            }
        }
        out
    };
    let short = name.to_string();
    let pe = u32_at(base + 0x3C).ok_or("module header not captured")?;
    let opt = base + pe + 24;
    let dir = |i: u32| (u32_at(opt + 96 + 8 * i).unwrap_or(0), u32_at(opt + 100 + 8 * i).unwrap_or(0));
    let mut entries = Vec::new();
    let (er, es) = dir(0);
    if er != 0 {
        let e = base + er;
        let (nfun, nnames, afun, anames, aords) = (u32_at(e + 20).unwrap_or(0), u32_at(e + 24).unwrap_or(0), u32_at(e + 28).unwrap_or(0), u32_at(e + 32).unwrap_or(0), u32_at(e + 36).unwrap_or(0));
        for i in 0..nnames {
            let (Some(nrva), Some(ord)) = (u32_at(base + anames + 4 * i), read(base + aords + 2 * i, 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32)) else { continue };
            if ord >= nfun {
                continue;
            }
            let Some(frva) = u32_at(base + afun + 4 * ord) else { continue };
            if frva >= er && frva < er + es {
                continue; // forwarded
            }
            entries.push((base + frva, format!("{short}!{}", cstr(base + nrva))));
        }
    }
    let mut imports = Vec::new();
    let (ir, _) = dir(1);
    if ir != 0 {
        let mut d = base + ir;
        while let (Some(int), Some(nm), Some(ft)) = (u32_at(d), u32_at(d + 12), u32_at(d + 16)) {
            if nm == 0 && ft == 0 {
                break;
            }
            let dll = cstr(base + nm);
            let names = if int != 0 { int } else { ft };
            for i in 0.. {
                let (Some(entry), Some(value)) = (u32_at(base + names + 4 * i), u32_at(base + ft + 4 * i)) else { break };
                if entry == 0 {
                    break;
                }
                let label = if entry & 0x8000_0000 != 0 { format!("#{}", entry & 0xFFFF) } else { cstr(base + entry + 2) };
                imports.push((value, format!("{dll}!{label}")));
            }
            d += 20;
        }
    }
    let label = dump_label(&cap.path);
    Ok(LoadedLib {
        name: short,
        base,
        size,
        runs,
        missing_pages: missing,
        sha256: format!("{:x}", sha.finalize()),
        source: format!("dump:{label} dump_sha256={}", cap.sha256),
        entries,
        imports,
    })
}
