//! `playground-script --src <lua> --out <ucfx> [--compare-wad <wad> --compare-script <name>]`
//!
//! Compiles a level's master script with the game's Lua 5.1.5 compiler (`mercs2_luac`) under its
//! file stem as the chunk name, wraps the LuaQ into a script container
//! (`scripts_block::build_container`, INFO and DEPS from `script_meta::derive`) and writes the bare
//! container (`UCFX` .. `CSUM`) to `--out`; `qm`'s level compile writes the block-table row itself.
//!
//! Gates, each a non-zero exit when it fails:
//! * the chunk starts with `1B 4C 75 61` (`mercs2_luac::compile` already checks the full header);
//! * the main chunk returns only at its end and defines every function a hook of the master host
//!   wraps (`mercs2_quartermaster::hooks`), the check `qm link` makes on a level's master;
//! * the container, as the one entry of a block, parses back with `ScriptsBlock::parse`, its CSUM
//!   verifies, and the LuaQ it holds is the compiler's output byte for byte;
//! * the file on disk reads back with the sha256 of the bytes written.
//!
//! With `--compare-wad`, the script named `--compare-script` is found in that archive by name hash
//! and script type, and both containers are held to the same layout rules and printed side by side.

use std::collections::BTreeSet;
use std::path::Path;

use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::script_meta::{derive, main_run, Dep, ScriptMeta};
use mercs2_formats::scripts_block::{
    build_container, container_chunk, container_deps, container_info, Entry, ScriptsBlock, SCRIPT_FIELD_C,
};
use mercs2_formats::types::TYPE_HASH_SCRIPT;
use mercs2_quartermaster::hooks::{hooks, Kind, MASTER_HOST};
use sha2::{Digest, Sha256};

const LUAQ_SIG: &[u8; 4] = b"\x1bLua";

fn rd(b: &[u8], off: usize) -> Result<u32, String> {
    b.get(off..off + 4)
        .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
        .ok_or_else(|| format!("container ends before byte {}", off + 4))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ")
}

/// One descriptor row: tag, body offset from data_base, body size, descriptors after it, last word.
struct Desc {
    tag: String,
    offset: u32,
    size: u32,
    after: u32,
    last: u32,
}

/// A container's header words and descriptor rows.
struct Layout {
    data_base: u32,
    word8: u32,
    word12: u32,
    descs: Vec<Desc>,
}

fn layout(c: &[u8]) -> Result<Layout, String> {
    if c.get(0..4) != Some(b"UCFX".as_slice()) {
        return Err("not a UCFX container".into());
    }
    let n = rd(c, 16)? as usize;
    let mut descs = Vec::with_capacity(n);
    for d in 0..n {
        let off = 20 + 20 * d;
        let tag = c.get(off..off + 4).ok_or("descriptor table overruns the container")?;
        descs.push(Desc {
            tag: String::from_utf8_lossy(tag).into_owned(),
            offset: rd(c, off + 4)?,
            size: rd(c, off + 8)?,
            after: rd(c, off + 12)?,
            last: rd(c, off + 16)?,
        });
    }
    Ok(Layout { data_base: rd(c, 4)?, word8: rd(c, 8)?, word12: rd(c, 12)?, descs })
}

/// The layout rules `build_container` writes (`scripts_block.rs` doc above `build_container`); each
/// broken rule is one line.
fn layout_breaks(c: &[u8], l: &Layout) -> Vec<String> {
    let mut bad = Vec::new();
    let n = l.descs.len();
    if l.data_base as usize != 20 + 20 * n {
        bad.push(format!("data_base {} != 20 + 20 x {n}", l.data_base));
    }
    if l.word8 != 0 || l.word12 != 0 {
        bad.push(format!("header words +8/+12 are {}/{}, not 0/0", l.word8, l.word12));
    }
    let mut next = 0u32;
    for (d, x) in l.descs.iter().enumerate() {
        if x.offset != next {
            bad.push(format!("{} body at {}, not packed at {next}", x.tag, x.offset));
        }
        if x.after as usize != n - 1 - d {
            bad.push(format!("{} after-count {} != {}", x.tag, x.after, n - 1 - d));
        }
        if x.last != 0 {
            bad.push(format!("{} last word {} != 0", x.tag, x.last));
        }
        next = x.offset + x.size;
    }
    if l.data_base as usize + next as usize + 8 != c.len() {
        bad.push(format!("bodies end at {}, CSUM trailer starts at {}", l.data_base as usize + next as usize, c.len() - 8));
    }
    if l.descs.last().map(|x| x.tag.as_str()) != Some("BINN") {
        bad.push("the last descriptor is not BINN".into());
    }
    match container_chunk(c, b"BINN") {
        Ok(Some(b)) if b.starts_with(LUAQ_SIG) => {}
        Ok(Some(b)) => bad.push(format!("BINN starts {}, not 1B 4C 75 61", hex(&b[..b.len().min(4)]))),
        Ok(None) => bad.push("no BINN chunk".into()),
        Err(e) => bad.push(e),
    }
    bad
}

fn print_layout(label: &str, c: &[u8], l: &Layout) -> Result<(), String> {
    let info = container_info(c)?;
    let info_body = container_chunk(c, b"INFO")?.ok_or("no INFO chunk")?;
    println!(
        "{label}: {} bytes, data_base {}, header words +8/+12 {}/{}, {} descriptors",
        c.len(),
        l.data_base,
        l.word8,
        l.word12,
        l.descs.len()
    );
    for x in &l.descs {
        println!("  {} offset {} size {} after {} last {}", x.tag, x.offset, x.size, x.after, x.last);
    }
    println!(
        "  INFO version {} name {:?} globals {} inherits {}; DEPS {} entries; CSUM {}",
        info_body[0],
        info.name,
        info.tail_u16,
        info.tail_u8,
        container_deps(c)?.len(),
        hex(&c[c.len() - 8..])
    );
    let binn = container_chunk(c, b"BINN")?.ok_or("no BINN chunk")?;
    let chunk = mercs2_formats::luachunk::decode(binn).map_err(|e| format!("{label}: BINN: {e}"))?;
    println!(
        "  LuaQ header {}; main source name {:?}; {} main instructions",
        hex(&binn[..binn.len().min(12)]),
        chunk.main.source.as_ref().map(|s| String::from_utf8_lossy(s).into_owned()),
        chunk.main.code.len()
    );
    Ok(())
}

/// The container of script `name` in archive `wad`, found by name hash and script type.
fn container_in_wad(wad: &Path, name: &str) -> Result<(usize, Vec<u8>), String> {
    let h = pandemic_hash_m2(name);
    let mut f = std::fs::File::open(wad).map_err(|e| format!("{}: {e}", wad.display()))?;
    let size = f.metadata().map_err(|e| format!("{}: {e}", wad.display()))?.len();
    let arch = mercs2_formats::ffcs::load_ffcs_archive(&mut f, size).map_err(|e| format!("{}: {e}", wad.display()))?;
    let mut found: Vec<(usize, Vec<u8>)> = Vec::new();
    for b in 0..arch.indx.len() {
        let dec = mercs2_formats::sges::decompress_block(&mut f, &arch.indx, b as u16).map_err(|e| format!("{} block {b}: {e}", wad.display()))?;
        for (e, range) in mercs2_formats::ucfx::block_chunk_spans(&dec).map_err(|e| format!("{} block {b}: {e}", wad.display()))? {
            if e.name_hash == h && e.type_hash == TYPE_HASH_SCRIPT {
                found.push((b, dec[range].to_vec()));
            }
        }
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(format!("{}: no script {name:?} (0x{h:08X})", wad.display())),
        k => Err(format!("{}: {k} scripts named {name:?} (0x{h:08X}); expected one", wad.display())),
    }
}

fn build(src: &Path, out: &Path, compare: Option<(&Path, &str)>) -> Result<(), String> {
    let bytes = std::fs::read(src).map_err(|e| format!("{}: {e}", src.display()))?;
    let source = String::from_utf8(bytes).map_err(|e| format!("{}: not UTF-8: {e}", src.display()))?;
    let name = src
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| format!("{}: the file stem is not UTF-8, so it cannot be a chunk name", src.display()))?;
    if let Some(why) = mercs2_quartermaster::link::chunk_name_refusal(name) {
        return Err(format!("{name:?} is not a bare chunk name: {why}"));
    }

    let luaq = mercs2_luac::compile(&source, name).map_err(|e| format!("{}: {e}", src.display()))?;
    if !luaq.starts_with(LUAQ_SIG) {
        return Err(format!("the chunk starts {}, not 1B 4C 75 61", hex(&luaq[..luaq.len().min(4)])));
    }
    println!("compiled {name}: {} bytes of LuaQ, header {}", luaq.len(), hex(&luaq[..luaq.len().min(12)]));

    let run = main_run(&luaq)?;
    if let Some(at) = run.early_return {
        return Err(format!("{name}'s main chunk returns at instruction {at}, before its end"));
    }
    let wrapped: BTreeSet<&str> = hooks()
        .iter()
        .filter(|h| h.host == MASTER_HOST && h.kind == Kind::Wrap)
        .filter_map(|h| h.target.as_deref())
        .collect();
    let missing: Vec<&str> = wrapped.iter().copied().filter(|t| !run.functions.contains(*t)).collect();
    if !missing.is_empty() {
        return Err(format!("{name} defines no function {}, which qm's hooks on the master wrap", missing.join(", ")));
    }
    println!(
        "main chunk: no early return; defines {}; the master's wrapped hooks are {}",
        run.functions.iter().cloned().collect::<Vec<_>>().join(", "),
        wrapped.iter().copied().collect::<Vec<_>>().join(", ")
    );

    let meta = derive(name, &luaq)?;
    let container = build_container(&meta, &luaq);

    // Parse back through the block parser, as one entry of a block.
    let block = ScriptsBlock {
        entries: vec![Entry {
            name_hash: pandemic_hash_m2(name),
            type_hash: TYPE_HASH_SCRIPT,
            field_c: SCRIPT_FIELD_C,
            bytes: container.clone(),
        }],
    };
    let parsed = ScriptsBlock::parse(&block.serialize())?;
    let verified = parsed.verify_csums()?;
    if verified != 1 || parsed.entries[0].bytes != container {
        return Err(format!("the block parsed back as {verified} entries, or with different container bytes"));
    }
    if parsed.extract_lua(0)? != luaq {
        return Err("the LuaQ extracted from the parsed container differs from the compiler output".into());
    }
    if container_chunk(&container, b"BINN")? != Some(luaq.as_slice()) {
        return Err("the BINN body differs from the compiler output".into());
    }
    let info = container_info(&container)?;
    if info.name != name {
        return Err(format!("INFO names {:?}, not {name:?}", info.name));
    }
    let deps = container_deps(&container)?;
    if deps != meta.deps.iter().map(|d| d.hash).collect::<Vec<_>>() {
        return Err("DEPS differs from the derived imports".into());
    }
    let ours = layout(&container)?;
    let breaks = layout_breaks(&container, &ours);
    if !breaks.is_empty() {
        return Err(format!("our container breaks the layout: {}", breaks.join("; ")));
    }
    println!("parse-back: 1 entry, CSUM verified, BINN == compiler output ({} bytes)", luaq.len());
    print_layout(name, &container, &ours)?;

    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    }
    std::fs::write(out, &container).map_err(|e| format!("writing {}: {e}", out.display()))?;
    let written = hex(&Sha256::digest(&container)).replace(' ', "");
    let on_disk = std::fs::read(out).map_err(|e| format!("reading back {}: {e}", out.display()))?;
    let read_back = hex(&Sha256::digest(&on_disk)).replace(' ', "");
    if written != read_back {
        return Err(format!("{} reads back as sha256 {read_back}, written {written}", out.display()));
    }
    println!("wrote {} ({} bytes, sha256 {written})", out.display(), container.len());

    if let Some((wad, script)) = compare {
        let (bi, theirs_bytes) = container_in_wad(wad, script)?;
        let theirs = layout(&theirs_bytes)?;
        let their_breaks = layout_breaks(&theirs_bytes, &theirs);
        print_layout(&format!("{script} ({} block {bi})", wad.display()), &theirs_bytes, &theirs)?;
        if !their_breaks.is_empty() {
            return Err(format!("{script} breaks the layout rules our container follows: {}", their_breaks.join("; ")));
        }
        // Rebuilt from its own INFO and DEPS values (not derived again from its code), so this holds
        // only build_container's layout against the container's bytes.
        let their_info = container_info(&theirs_bytes)?;
        let their_meta = ScriptMeta {
            name: their_info.name,
            globals: their_info.tail_u16,
            inherits: their_info.tail_u8,
            deps: container_deps(&theirs_bytes)?
                .into_iter()
                .map(|hash| Dep { name: String::new(), hash, inherit: false })
                .collect(),
        };
        let rebuilt = build_container(&their_meta, container_chunk(&theirs_bytes, b"BINN")?.ok_or("no BINN")?);
        let tags = |l: &Layout| l.descs.iter().map(|x| x.tag.clone()).collect::<Vec<_>>().join(",");
        println!(
            "compare: both follow the layout rules; descriptor tags ours [{}] theirs [{}]; {script} rebuilt by build_container from its own INFO, DEPS and BINN is {} its bytes",
            tags(&ours),
            tags(&theirs),
            if rebuilt == theirs_bytes { "identical to" } else { "DIFFERENT from" }
        );
        if rebuilt != theirs_bytes {
            return Err(format!("{script} does not rebuild byte for byte with build_container"));
        }
    }
    Ok(())
}

/// Exit 0 when every gate holds, 1 when one fails, 2 on missing arguments.
pub fn playground_script(src: &str, out: &str, compare_wad: Option<String>, compare_script: Option<String>) -> i32 {
    if src.is_empty() || out.is_empty() {
        eprintln!("usage: mercs2_probe playground-script --src <lua> --out <ucfx> [--compare-wad <wad> --compare-script <name>]");
        return 2;
    }
    let compare = match (&compare_wad, &compare_script) {
        (Some(w), Some(s)) => Some((Path::new(w.as_str()), s.as_str())),
        (None, None) => None,
        _ => {
            eprintln!("playground-script: --compare-wad and --compare-script go together");
            return 2;
        }
    };
    match build(Path::new(src), Path::new(out), compare) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("playground-script: {e}");
            1
        }
    }
}
