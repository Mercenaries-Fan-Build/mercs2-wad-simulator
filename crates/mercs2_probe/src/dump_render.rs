//! `dump-render` — what a v1.0 capture's last frame rendered with: the live camera, the frame time, the
//! atmosphere's wind, the `WindMatrix` the ground cover draws read, and the tree species batches.
//!
//! The wind block is found from the draw itself: `FUN_004a5830` writes a constant-set record per
//! ground cover mesh into the command buffer `DAT_00ff46c0`, `{2, handle, pointer, count}` for
//! `AlphaVec`, `WindMatrix` and `WindParams`, so the one set of 4 between two sets of 1 names it. The
//! batches are `DAT_01175a30` (stride `0x710`, count `DAT_00e90734`).

use crate::dump::{Capture, Mem};

const VIEW: u32 = 0x00DF_C2F8;
const VIEW_STRIDE: u32 = 0xE80;
const FRAME_TIME: u32 = 0x0117_6048;
const ATMOSPHERE: u32 = 0x00E7_ADFC;
const COMMANDS: u32 = 0x00FF_46C0;
const COMMANDS_BYTES: usize = 0x5_0000;
const BATCHES: u32 = 0x0117_5A30;
const BATCH_COUNT: u32 = 0x00E9_0734;
const BATCH_STRIDE: u32 = 0x710;
/// One row of a batch's collection table (`FUN_004a32f0`'s swap-remove).
const INSTANCE_STRIDE: u32 = 0x1C;

fn f32_at(mem: &Mem, va: u32) -> Result<f32, String> {
    Ok(f32::from_bits(mem.u32(va)?))
}

fn floats<const N: usize>(mem: &Mem, va: u32) -> Result<[f32; N], String> {
    let mut out = [0.0; N];
    for (i, v) in out.iter_mut().enumerate() {
        *v = f32_at(mem, va + 4 * i as u32)?;
    }
    Ok(out)
}

/// Every `WindMatrix` pointer the command buffer holds, most frequent first.
fn wind_pointers(mem: &Mem) -> Result<Vec<(u32, usize)>, String> {
    let words: Vec<u32> = mem
        .read(mem.u32(COMMANDS)?, COMMANDS_BYTES)?
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    let mut found: std::collections::BTreeMap<u32, usize> = Default::default();
    for w in words.windows(12) {
        if w[0] == 2 && w[3] == 1 && w[4] == 2 && w[7] == 4 && w[8] == 2 && w[11] == 1 {
            *found.entry(w[6]).or_default() += 1;
        }
    }
    let mut out: Vec<(u32, usize)> = found.into_iter().collect();
    out.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    Ok(out)
}

fn print_camera(mem: &Mem) -> Result<(), String> {
    let base = mem.u32(VIEW)?;
    println!("view index {}", mem.u16(base + 0x2B92)?);
    for slot in 0..4 {
        let cam = base + slot * VIEW_STRIDE;
        println!(
            "viewport {slot}: enabled {} eye {:?} forward {:?} proj {:?}",
            mem.u8(cam + 0x3C)?,
            floats::<3>(mem, cam + 0xB20)?,
            floats::<3>(mem, cam + 0xB10)?,
            floats::<4>(mem, cam + 0xB30 + 0x20)?,
        );
    }
    Ok(())
}

fn print_wind(mem: &Mem) -> Result<(), String> {
    println!("frame time {}", f32_at(mem, FRAME_TIME)?);
    let atmo = mem.chase(ATMOSPHERE, &[0x104, 0])?;
    println!(
        "atmosphere 0x{atmo:08X}: time {} speed {} intensity {} modifier {} wind direction {:?} wind speed {}",
        f32_at(mem, atmo + 0x10)?,
        f32_at(mem, atmo + 0x14)?,
        f32_at(mem, atmo + 0xE0)?,
        f32_at(mem, atmo + 0x124)?,
        floats::<2>(mem, atmo + 0x17C)?,
        f32_at(mem, atmo + 0x184)?,
    );
    let pointers = wind_pointers(mem)?;
    if pointers.is_empty() {
        println!("no ground cover draw in the command buffer");
    }
    for (p, n) in pointers.iter().take(3) {
        let (head, m) = (p - 0x20, floats::<16>(mem, *p)?);
        println!("WindMatrix 0x{p:08X} ({n} draws): block head {:?}", floats::<4>(mem, head)?);
        println!("  row0 {:?}\n  row3 {:?}", &m[..4], &m[12..]);
    }
    Ok(())
}

fn print_batches(mem: &Mem) -> Result<(), String> {
    let (base, count) = (mem.u32(BATCHES)?, mem.u32(BATCH_COUNT)?);
    println!("{count} tree batches at 0x{base:08X}");
    let mut total = 0usize;
    for i in 0..count {
        let b = base + i * BATCH_STRIDE;
        let (table, rows) = (mem.u32(b + 0x708)?, mem.u16(b + 0x70C)? as u32);
        total += rows as usize;
        println!(
            "batch {i:2}: template 0x{:08X} instances {:5} range {} rows {rows}",
            mem.u32(b + 0x6D0)?,
            mem.u32(b)?,
            f32_at(mem, b + 0x6D4)?,
        );
        for r in 0..rows.min(4) {
            let row = table + r * INSTANCE_STRIDE;
            println!("  id 0x{:08X} at {:?}", mem.u32(row + 0x10)?, floats::<3>(mem, row)?);
        }
    }
    println!("{total} rows");
    Ok(())
}

/// `foliage`: each species of the `foliage` chunk: its template, atlas, range, billboard words, textures,
/// and how many leaves carry each flag value.
pub fn foliage_list(wadpath: &str) -> Result<(), String> {
    let mut assets = mercs2_engine::asset::AssetSource::discover(wadpath, &[])?;
    let (name, chunk) = assets
        .extract_singleton(mercs2_formats::foliage::TYPE_HASH)?
        .ok_or("no foliage chunk in any open wad")?;
    let foliage = mercs2_formats::foliage::Foliage::decode(&chunk)?;
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets)?;
    println!("[foliage] chunk 0x{name:08X} version {} {} species", foliage.version, foliage.species.len());
    for s in &foliage.species {
        let model = *templates.models.get(&s.template).ok_or_else(|| format!("0x{:08X}: no model", s.template))?;
        let wad = assets.base_mut();
        let m = mercs2_engine::model::Model::load(wad, model).map_err(|e| format!("model 0x{model:08X}: {e}"))?;
        let (_, _, draws, _) = m.flatten();
        let hashes: std::collections::BTreeSet<u32> =
            draws.iter().flat_map(mercs2_engine::render::material_textures).flatten().collect();
        for h in hashes {
            if let Err(e) = mercs2_engine::wad::extract_texture_hires(wad, h) {
                println!("0x{:08X} model 0x{model:08X}: texture 0x{h:08X}: {e}", s.template);
            }
        }
        println!("0x{:08X} model 0x{model:08X}: {} draws", s.template, draws.len());
        let leaves = s.tree.leaves()?;
        let mut flags = [0usize; 16];
        for l in &leaves {
            flags[l.flags as usize] += 1;
        }
        let words: Vec<f32> = s.basis[..24].iter().map(|w| f32::from_bits(*w)).collect();
        println!(
            "0x{:08X} trees {} atlas {:?} range {} flag {} params {:?} views {} tail {:?} root0 {} flags {:?}",
            s.template,
            leaves.len(),
            s.atlas,
            s.range(),
            s.flag,
            s.params,
            s.basis[24],
            s.tail_words.map(f32::from_bits),
            s.tree.root[0],
            flags.iter().enumerate().filter(|(_, n)| **n > 0).collect::<Vec<_>>(),
        );
        println!("  corners {:?}\n  uvs {:?}", &words[..12], &words[12..]);
        println!(
            "  material textures {:08X?} tail {:08X?} word0 {:08X} flags {:#06x} params {:?}",
            s.material.textures, s.material.tail, s.material.word_0, s.material.flags, s.material.params
        );
        if let Some(m) = &s.modelled {
            println!(
                "  modelled {} vertices {:?} indices {:?} textures {:08X?} tail {:08X?}",
                m.vertices.len(),
                m.vertices,
                m.indices,
                m.material.textures,
                m.material.tail
            );
        }
    }
    Ok(())
}

/// `foliage-check`: every tree a capture holds as an entity against the `foliage` chunk: each resident
/// row of each batch must lie on a decoded leaf of its species. An error names the first that does not.
pub fn foliage_check(wadpath: &str, capture: &str) -> Result<(), String> {
    /// A row's float is the leaf's; x87 rounds them a little differently from this decoder.
    const SAME_PLACE: f32 = 0.01;
    let mut assets = mercs2_engine::asset::AssetSource::discover(wadpath, &[])?;
    let (_, chunk) = assets
        .extract_singleton(mercs2_formats::foliage::TYPE_HASH)?
        .ok_or("no foliage chunk in any open wad")?;
    let foliage = mercs2_formats::foliage::Foliage::decode(&chunk)?;
    let cap = Capture::open(std::path::Path::new(capture))?;
    let mem = cap.mem()?;
    let (base, count) = (mem.u32(BATCHES)?, mem.u32(BATCH_COUNT)?);
    if count as usize != foliage.species.len() {
        return Err(format!("{count} batches, the chunk holds {} species", foliage.species.len()));
    }
    let mut rows_seen = 0usize;
    for (i, species) in foliage.species.iter().enumerate() {
        let b = base + i as u32 * BATCH_STRIDE;
        let template = mem.u32(b + 0x6D0)?;
        if template != species.template {
            return Err(format!("batch {i}: template 0x{template:08X}, species 0x{:08X}", species.template));
        }
        let leaves = species.tree.leaves()?;
        if mem.u32(b)? as usize != leaves.len() + 1 {
            return Err(format!("batch {i}: {} in retail, {} leaves", mem.u32(b)?, leaves.len()));
        }
        let (table, rows) = (mem.u32(b + 0x708)?, mem.u16(b + 0x70C)? as u32);
        let eye = floats::<3>(&mem, mem.u32(VIEW)? + VIEW_STRIDE + 0xB20)?;
        let inside = leaves
            .iter()
            .filter(|l| (0..3).map(|k| (l.position[k] - eye[k]).powi(2)).sum::<f32>() < species.range().powi(2))
            .count();
        if rows > 0 || inside > 0 {
            println!("batch {i:2} range {}: {rows} rows, {inside} leaves in range of the camera", species.range());
        }
        for r in 0..rows {
            let row = table + r * INSTANCE_STRIDE;
            let p = floats::<3>(&mem, row)?;
            let (d, leaf) = leaves
                .iter()
                .map(|l| ((0..3).map(|k| (l.position[k] - p[k]).powi(2)).sum::<f32>().sqrt(), l))
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .ok_or_else(|| format!("batch {i}: no leaves"))?;
            println!(
                "batch {i:2} row {r:2} id 0x{:08X} at {p:?} w {} leaf off by {d:.4} flags {:#06b} yaw {:.3}",
                mem.u32(row + 0x10)?,
                f32_at(&mem, row + 0xC)?,
                leaf.flags,
                leaf.yaw
            );
            if d > SAME_PLACE {
                return Err(format!("batch {i} row {r} at {p:?}: nearest leaf is {d} m away"));
            }
            if (f32_at(&mem, row + 0xC)? - leaf.yaw).abs() > 1e-5 {
                return Err(format!("batch {i} row {r}: yaw {} in retail, {} decoded", f32_at(&mem, row + 0xC)?, leaf.yaw));
            }
            rows_seen += 1;
        }
    }
    println!("[foliage-check] {rows_seen} rows lie on decoded leaves");
    Ok(())
}

/// `dump-model`: the runtime model `M` of `hash` (`M+0x08` the model type hash) with its LOD fields, and
/// every render object `OBJ` drawing it (`OBJ+0x1e0` = `M`): flags, rung and `view_state`.
pub fn dump_model(capture: &str, hash: u32) -> Result<(), String> {
    const MODEL_TYPE: u32 = 0x5B72_4250;
    let cap = Capture::open(std::path::Path::new(capture))?;
    let mem = cap.mem()?;
    for (at, _) in mem.find_u32(&[hash]) {
        for m in [at.wrapping_sub(4), at.wrapping_sub(12), at] {
            if mem.u32(m + 8).ok() != Some(MODEL_TYPE) {
                continue;
            }
            println!(
                "M 0x{m:08X}: maxLOD {} minLOD {} distance {}",
                mem.u8(m + 0x7C)?,
                mem.u8(m + 0x80)?,
                f32_at(&mem, m + 0x84)?
            );
            for (p, _) in mem.find_u32(&[m]) {
                let obj = p.wrapping_sub(0x1E0);
                let (Ok(flags), Ok(state), Ok(rung)) = (mem.u16(obj + 0x12), mem.u16(obj + 0x352), mem.u8(obj + 0x354)) else { continue };
                println!("  OBJ 0x{obj:08X}: flags 0x{flags:04X} cross-fade {} view_state 0x{state:04X} rung {rung}", flags >> 9 & 1);
            }
        }
    }
    Ok(())
}

/// `dump-near`: every `SceneObject` within `radius` of `at`, nearest first: key, position, template.
pub fn dump_near(capture: &str, at: [f32; 3], radius: f32) -> Result<(), String> {
    let cap = Capture::open(std::path::Path::new(capture))?;
    let mem = cap.mem()?;
    let table = mem.container_named("SceneObject")?;
    // `Object.SetVisible` (`0x5D03B0`): the entity's `RuntimeSceneObject +0x34` is its render object, and
    // bit 0 of that object's `+0x10` set means hidden. An entity asleep has no record.
    let runtime = mem.container_named("RuntimeSceneObject")?;
    let render: std::collections::HashMap<u32, u32> =
        mem.records(&runtime)?.iter().map(|r| Ok((r.key, mem.u32(r.va + 0x34)?))).collect::<Result<_, String>>()?;
    let mut near = Vec::new();
    for r in mem.records(&table)? {
        let p = floats::<3>(&mem, r.va)?;
        let d = (0..3).map(|k| (p[k] - at[k]).powi(2)).sum::<f32>().sqrt();
        if d <= radius {
            let state = match render.get(&r.key) {
                None => "asleep",
                Some(0) => "no render object",
                Some(&o) if mem.u16(o + 0x10)? & 1 != 0 => "hidden",
                Some(_) => "shown",
            };
            near.push((d, r.key, p, mem.u32(r.va + 0x14)?, state));
        }
    }
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    println!("[dump-near] {} objects within {radius} of {at:?}", near.len());
    for (d, key, p, template, state) in near {
        println!("{d:8.1} m  0x{key:08X} at {p:?} {state} template 0x{template:08X}");
    }
    Ok(())
}

/// `dump-entity`: every live component record of `key`, across all containers.
pub fn dump_entity(capture: &str, key: u32) -> Result<(), String> {
    let cap = Capture::open(std::path::Path::new(capture))?;
    let mem = cap.mem()?;
    println!("[dump-entity] 0x{key:08X} in {}", cap.path.display());
    for c in mem.containers()? {
        let Ok(records) = mem.records(&c) else {
            println!("{}: unreadable", c.name);
            continue;
        };
        for r in records.iter().filter(|r| r.key == key) {
            println!("{} (stride {}) @0x{:08X}", c.name, c.stride, r.va);
            print!("{}", crate::dump::hexdump(r.va, &mem.read(r.va, c.stride as usize)?));
        }
    }
    Ok(())
}

/// The sorted draw packets of the last frame (`FUN_00855420`): the packet array `[0x116A77C]`
/// (stride `0x58`), the first packet's index `u16 [0x116A780]`, each packet's successor
/// `u16 [0x1154704 + 8·index + 2]` (`0xFFFF` ends the frame), and the frame's material table
/// `[0xFF46F4]`, which a packet indexes with its `u16 +0x3C`.
const PACKETS: u32 = 0x0116_A77C;
const PACKET_HEAD: u32 = 0x0116_A780;
const PACKET_LINKS: u32 = 0x0115_4704;
const PACKET_STRIDE: u32 = 0x58;
const PACKET_CAP: usize = 0x2000;
const FRAME_MATERIALS: u32 = 0x00FF_46F4;

/// `dump-object`: the model render object of the entity `key` (`RuntimeSceneObject +0x34`, class
/// `0xBAB0F0`): its world matrix (`+0x40`), runtime model (`+0x1E0`), node-enable table (`+0x2A0`,
/// one byte per HIER node, `+0x284` of them), each view's `view_state` (`+0x352 + 0x24·view`), its
/// materials (`+0x27C`, `+0x280` of them: runtime flags `+0xA0`, name `+0x64`, slot 0 texture `+0xAC`),
/// and every packet of the last frame that draws one of those materials: its place in the draw order,
/// phase (`+0x46`), class (`+0x44`), sub-key (`+0x48`), stencil byte (`+0x30`) and its words `+0x10`
/// and `+0x20`.
/// With `nodes`, each node's matrix (`+0x2B8`, stride `0x40`).
pub fn dump_object(capture: &str, key: u32, nodes: bool) -> Result<(), String> {
    let cap = Capture::open(std::path::Path::new(capture))?;
    let mem = cap.mem()?;
    let runtime = mem.container_named("RuntimeSceneObject")?;
    let record = mem.records(&runtime)?.into_iter().find(|r| r.key == key).ok_or_else(|| format!("0x{key:08X} has no RuntimeSceneObject record"))?;
    let obj = mem.u32(record.va + 0x34)?;
    if obj == 0 {
        return Err(format!("0x{key:08X} has no render object"));
    }
    println!("[dump-object] 0x{key:08X}: render object 0x{obj:08X} class 0x{:08X} flags 0x{:04X} 0x{:04X}", mem.u32(obj)?, mem.u16(obj + 0x10)?, mem.u16(obj + 0x12)?);
    for row in 0..4 {
        println!("  world row {row}: {:?}", floats::<4>(&mem, obj + 0x40 + 0x10 * row)?);
    }
    let count = mem.u32(obj + 0x284)?;
    println!("  model 0x{:08X}, {count} nodes", mem.u32(obj + 0x1E0)?);
    let enable = mem.read(mem.u32(obj + 0x2A0)?, count as usize)?;
    let off: Vec<usize> = enable.iter().enumerate().filter(|(_, b)| **b == 0).map(|(i, _)| i).collect();
    println!("  node enable: {} of {count} on; off: {off:?}", count as usize - off.len());
    let view = mem.u16(mem.u32(VIEW)? + 0x2B92)?;
    for v in 0..4u32 {
        println!("  view {v}{}: view_state 0x{:04X} rung {}", if u32::from(view) == v { " (current)" } else { "" }, mem.u16(obj + 0x352 + 0x24 * v)?, mem.u8(obj + 0x354 + 0x24 * v)?);
    }
    let (table, n) = (mem.u32(obj + 0x27C)?, mem.u32(obj + 0x280)?);
    let mut materials = Vec::new();
    for i in 0..n {
        let m = mem.u32(table + 4 * i)?;
        println!("  material {i} 0x{m:08X}: runtime flags 0x{:04X} name 0x{:08X} slot0 0x{:08X}", mem.u16(m + 0xA0)?, mem.u32(m + 0x64)?, mem.u32(m + 0xAC)?);
        materials.push(m);
    }
    if nodes {
        let base = mem.u32(obj + 0x2B8)?;
        for i in 0..count {
            let m = floats::<16>(&mem, base + 0x40 * i)?;
            println!("  node {i:3}: {:?} {:?} {:?} {:?}", &m[..4], &m[4..8], &m[8..12], &m[12..]);
        }
    }
    let (packets, frame_materials) = (mem.u32(PACKETS)?, mem.u32(FRAME_MATERIALS)?);
    let mut at = mem.u16(PACKET_HEAD)?;
    let (mut order, mut drawn) = (0usize, 0usize);
    while at != 0xFFFF {
        if order == PACKET_CAP {
            return Err(format!("the packet list does not end within {PACKET_CAP} packets"));
        }
        let p = packets + u32::from(at) * PACKET_STRIDE;
        let material = mem.u32(frame_materials + 4 * u32::from(mem.u16(p + 0x3C)?))?;
        if let Some(i) = materials.iter().position(|&m| m == material) {
            println!(
                "  packet {order:4} (slot {at:4}): material {i} phase {} class {} sub-key {} stencil {} +0x10 {} +0x20 {}",
                mem.u16(p + 0x46)?,
                mem.u8(p + 0x44)?,
                mem.u8(p + 0x48)?,
                mem.u8(p + 0x30)?,
                mem.u32(p + 0x10)?,
                mem.u32(p + 0x20)?,
            );
            drawn += 1;
        }
        order += 1;
        at = mem.u16(PACKET_LINKS + 8 * u32::from(at) + 2)?;
    }
    println!("  {drawn} of the frame's {order} packets draw its materials");
    Ok(())
}

/// The length in dwords, opcode included, of each command the packet interpreter `FUN_00856760` runs
/// (its jump table `0x856AD0`, opcodes 0..=0x1A, each case's `add ebp, n`). Opcode 0 ends the list.
/// Among them: 6 `SetRenderTarget(0, a)` + `SetDepthStencilSurface(b)` (`FUN_00748F50`, device vtable
/// `+0x94`; `FUN_00748E70`, `+0x9C`), 7 `SetRenderTarget(a, b)`, 8 the viewport, 0xC `StretchRect` of
/// the current render target into the texture `[0x17D3A94]` (`FUN_0074ABE0`), 0xD `StretchRect` of
/// `[0x17D398C]` into `a` (`FUN_0074ACB0`).
const COMMAND_LEN: [u32; 0x1B] = [1, 3, 4, 4, 3, 3, 3, 3, 7, 3, 1, 1, 1, 2, 2, 3, 5, 5, 3, 2, 3, 2, 3, 4, 2, 1, 1];

/// The commands of the list at `va` (`FUN_00856760`'s walk), each with its argument words, reading
/// dwords with `read`.
fn command_list(read: impl Fn(u32) -> Result<u32, String>, va: u32) -> Result<Vec<(u32, Vec<u32>)>, String> {
    let mut out = Vec::new();
    let mut at = va;
    loop {
        let op = read(at)?;
        let len = *COMMAND_LEN.get(op as usize).ok_or_else(|| format!("command list 0x{va:08X}: opcode 0x{op:X} at 0x{at:08X} is past the interpreter's table"))?;
        if op == 0 {
            return Ok(out);
        }
        let args = (1..len).map(|i| read(at + 4 * i)).collect::<Result<Vec<_>, _>>()?;
        out.push((op, args));
        at += 4 * len;
        if out.len() > 256 {
            return Err(format!("command list 0x{va:08X} does not end within 256 commands"));
        }
    }
}

/// `dump-packets`: the last frame's sorted packets counted by phase, class, sub-key and stencil byte,
/// and, with `mask`, each packet whose material's runtime flags (`+0xA0`) have a bit of it (every
/// packet for mask 0), with its sort word C (`+0x34`) and command list (`+0x2C`).
pub fn dump_packets(capture: &str, mask: Option<u16>) -> Result<(), String> {
    let cap = Capture::open(std::path::Path::new(capture))?;
    let mem = cap.mem()?;
    let (packets, frame_materials) = (mem.u32(PACKETS)?, mem.u32(FRAME_MATERIALS)?);
    let mut at = mem.u16(PACKET_HEAD)?;
    let mut order = 0usize;
    let mut census: std::collections::BTreeMap<(u16, u8, u8, u8), usize> = Default::default();
    while at != 0xFFFF {
        if order == PACKET_CAP {
            return Err(format!("the packet list does not end within {PACKET_CAP} packets"));
        }
        let p = packets + u32::from(at) * PACKET_STRIDE;
        let (phase, class, sub_key, stencil) = (mem.u16(p + 0x46)?, mem.u8(p + 0x44)?, mem.u8(p + 0x48)?, mem.u8(p + 0x30)?);
        *census.entry((phase, class, sub_key, stencil)).or_default() += 1;
        if let Some(mask) = mask {
            let material = mem.u32(frame_materials + 4 * u32::from(mem.u16(p + 0x3C)?))?;
            let flags = mem.u16(material + 0xA0)?;
            if mask == 0 || flags & mask != 0 {
                let commands = mem.u32(p + 0x2C)?;
                let ops = if commands == 0 { Vec::new() } else { command_list(|va| mem.u32(va), commands)? };
                let ops: Vec<String> = ops
                    .iter()
                    .map(|(op, args)| format!("{op:X}({})", args.iter().map(|a| format!("{a:X}")).collect::<Vec<_>>().join(",")))
                    .collect();
                println!(
                    "packet {order:4}: material 0x{material:08X} flags 0x{flags:04X} name 0x{:08X} phase {phase} class {class} sub-key {sub_key} stencil {stencil} C {} commands 0x{commands:08X} [{}]",
                    mem.u32(material + 0x64)?,
                    mem.u32(p + 0x34)?,
                    ops.join(" "),
                );
            }
        }
        order += 1;
        at = mem.u16(PACKET_LINKS + 8 * u32::from(at) + 2)?;
    }
    println!("[dump-packets] {order} packets");
    for ((phase, class, sub_key, stencil), n) in census {
        println!("phase {phase:3} class {class:2} sub-key {sub_key} stencil {stencil}: {n}");
    }
    Ok(())
}

pub fn dump_render(capture: &str) -> Result<(), String> {
    let cap = Capture::open(std::path::Path::new(capture))?;
    let mem = cap.mem()?;
    println!("[dump-render] {} (build {})", cap.path.display(), cap.build_id);
    print_camera(&mem)?;
    print_wind(&mem)?;
    print_batches(&mem)
}

#[cfg(test)]
mod tests {
    use super::command_list;

    /// Read dwords of `words`, laid out from address 0x1000.
    fn reader(words: &[u32]) -> impl Fn(u32) -> Result<u32, String> + '_ {
        move |va| words.get(((va - 0x1000) / 4) as usize).copied().ok_or_else(|| format!("0x{va:08X} past the list"))
    }

    /// The new-game capture's phase-30 state list (`0x20331D4C`): RT + depth, viewport, a 3-word
    /// command, a 2-word command, end.
    #[test]
    fn a_state_list_decodes_by_the_interpreters_lengths() {
        let words = [6, 0x4418_D7A0, 0x4CD2_02C0, 8, 0, 0, 0x640, 0x384, 0, 0x3F80_0000, 9, 0, 0, 0xE, 2, 0];
        let ops = command_list(reader(&words), 0x1000).unwrap();
        let codes: Vec<u32> = ops.iter().map(|(op, _)| *op).collect();
        assert_eq!(codes, [6, 8, 9, 0xE]);
        assert_eq!(ops[0].1, [0x4418_D7A0, 0x4CD2_02C0]);
        assert_eq!(ops[1].1.len(), 6);
        assert_eq!(ops[3].1, [2]);
    }

    /// Zero-argument commands (0xC) and a list that runs past its memory are told apart: the second
    /// is an error, not a short list.
    #[test]
    fn a_list_without_its_end_is_an_error() {
        let ops = command_list(reader(&[0xC, 0xD, 0x4419_5CE0, 0]), 0x1000).unwrap();
        assert_eq!(ops, [(0xC, vec![]), (0xD, vec![0x4419_5CE0])]);
        assert!(command_list(reader(&[6, 1]), 0x1000).is_err());
        assert!(command_list(reader(&[0x1B]), 0x1000).is_err(), "an opcode past the table");
    }
}

#[cfg(all(test, feature = "retail"))]
mod retail_tests {
    use crate::dump::Capture;
    use mercs2_engine::anim::graph::BoneTable;
    use std::path::Path;

    /// The five v1.0 captures of `updated-chris-exports`.
    const CAPTURES: [&str; 5] = [
        "20261021_chris-jacobs-flying-winch.dmp",
        "20261021_chris-jacobs-mid-mission.dmp",
        "20261021_clean-load-chris-jacobs-7-percent.dmp",
        "20261021_mattias-nilson-jacket-skin.dmp",
        "20261103_new-game-first-mission-start.dmp",
    ];

    /// A skeleton as the capture holds it (`[p0 + 4]`, an hkaSkeleton: `+4` parents (i16), `+8` their count, `+0x10`
    /// the bone count, `+0x14` the reference pose (0x30 bytes per bone), `+0x18` its count).
    fn captured_skeleton(mem: &crate::dump::Mem<'_>, skel: u32) -> (Vec<i16>, Vec<mercs2_engine::anim::graph::BonePose>) {
        let n = mem.u32(skel + 0x10).unwrap();
        assert_eq!(mem.u32(skel + 8).unwrap(), n, "skeleton 0x{skel:08X}: parent count");
        assert_eq!(mem.u32(skel + 0x18).unwrap(), n, "skeleton 0x{skel:08X}: reference pose count");
        let (parents, refp) = (mem.u32(skel + 4).unwrap(), mem.u32(skel + 0x14).unwrap());
        let par = mem.read(parents, 2 * n as usize).unwrap().chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        let f = |va: u32| f32::from_bits(mem.u32(va).unwrap());
        let lanes = |va: u32| [f(va), f(va + 4), f(va + 8), f(va + 12)];
        let reference = (0..n)
            .map(|b| {
                let r = refp + 0x30 * b;
                mercs2_engine::anim::graph::BonePose { translation: lanes(r), rotation: lanes(r + 0x10), scale: lanes(r + 0x20) }
            })
            .collect();
        (par, reference)
    }

    /// The init `0x690190` (`mercs2_engine::game_world::model_instance_init`) on the new-game Carbine (instance
    /// `0x1EBC0B00`, 3 bones) and boat (`0x1EBC0000`, 10 bones), objects at rest whose records nothing has posed since:
    /// each record's position and rotation word for word, from the captured skeleton (the init alone) and from the
    /// model's HIER ([`mercs2_engine::game_world::model_skeleton_reference`], a STAND-IN for the unread skeleton
    /// builder; every reference rotation of these two models is the identity, so this leg does not test the stand-in's
    /// rotation). The counters `+0xC` are not compared: the constructor's are not read (retail-defect catalog #79); the
    /// port's are 2.
    #[test]
    fn the_instance_init_gives_the_new_game_carbine_and_boat_records() {
        let start = Path::new(env!("CARGO_MANIFEST_DIR"));
        let wad_path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
        let mut w = mercs2_engine::wad::open(&wad_path.to_string_lossy()).unwrap_or_else(|e| panic!("{e}"));
        let dir = mercs2_formats::game_paths::local_config_memory_dumps_dir(start).unwrap_or_else(|e| panic!("{e}")).join("updated-chris-exports");
        let cap = Capture::open(&dir.join("20261103_new-game-first-mission-start.dmp")).unwrap_or_else(|e| panic!("{e}"));
        let mem = cap.mem().unwrap_or_else(|e| panic!("{e}"));
        for (inst, model, n) in [(0x1EBC_0B00u32, 0xA250_FA25u32, 3usize), (0x1EBC_0000, 0x0000_0000, 10)] {
            let p0 = mem.u32(inst).unwrap();
            let held = mem.u32(mem.u32(p0 + 8).unwrap() + 4).unwrap();
            if model != 0 {
                assert_eq!(held, model, "instance 0x{inst:08X}: model");
            }
            let (par, reference) = captured_skeleton(&mem, mem.u32(p0 + 4).unwrap());
            assert_eq!(reference.len(), n, "instance 0x{inst:08X}: bones");
            let lods = mercs2_engine::wad::extract_model_lods(&mut w, held).unwrap_or_else(|e| panic!("model 0x{held:08X}: {e}"));
            let (mpar, mref) = mercs2_engine::game_world::model_skeleton_reference(&lods[0].container).unwrap_or_else(|e| panic!("model 0x{held:08X}: {e}"));
            let records = mem.u32(inst + 4).unwrap();
            for (from, recs) in [
                ("the captured skeleton", mercs2_engine::game_world::model_instance_init(par, &reference).unwrap()),
                ("the model's skeleton", mercs2_engine::game_world::model_instance_init(mpar, &mref).unwrap()),
            ] {
                assert_eq!(recs.len(), n, "instance 0x{inst:08X} from {from}: records");
                for (b, r) in recs.iter().enumerate() {
                    let va = records + 0x20 * b as u32;
                    let got: Vec<u32> = [0, 4, 8, 0x10, 0x14, 0x18, 0x1C].iter().map(|o| mem.u32(va + o).unwrap()).collect();
                    let want: Vec<u32> = r.pos.iter().chain(&r.quat).map(|v| v.to_bits()).collect();
                    assert_eq!(got, want, "instance 0x{inst:08X} model 0x{held:08X} from {from}: record {b} (pos, quat)");
                    assert_eq!(r.counter, 2, "the port's counter");
                }
            }
            eprintln!("instance 0x{inst:08X} model 0x{held:08X}: {n} records as the init writes them");
        }
    }

    /// Every live model instance's skeleton (`[[inst] + 4]`) in the five captures against the port's
    /// [`mercs2_engine::game_world::model_skeleton_reference`] of its model (the HIER chunk handler `0x470F90`'s
    /// build, `0x825B90` per bone): the bone count, each bone's parent, and each reference-pose record's translation,
    /// rotation and scale words. Among them the mid-mission hero's skeleton `0x1F341DD0` (p0 `0x1F235F18`, gate A9's
    /// Init skeleton argument), whose Hand Fixup bones' rotations gate A9 reads. Negative control: the rotation the
    /// port held before the builder was read (the conjugate of `0x88D4F0` on HIER's columns) differs on some bone.
    #[test]
    fn every_live_skeleton_is_the_ports_reference_pose() {
        let start = Path::new(env!("CARGO_MANIFEST_DIR"));
        let wad_path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
        let mut w = mercs2_engine::wad::open(&wad_path.to_string_lossy()).unwrap_or_else(|e| panic!("{e}"));
        let dir = mercs2_formats::game_paths::local_config_memory_dumps_dir(start).unwrap_or_else(|e| panic!("{e}")).join("updated-chris-exports");
        let words = |v: &[f32; 4]| v.map(f32::to_bits);
        let mut ports = std::collections::HashMap::new();
        let (mut skeletons, mut bones, mut old_differs) = (0usize, 0usize, 0usize);
        let mut models = std::collections::BTreeSet::new();
        let mut hero = false;
        // the rotation the port held before 0x470F90 was read: the conjugate of 0x88D4F0 on the matrix of HIER's columns
        let old_rotation = |m: &[f32; 16]| {
            let q = mercs2_engine::anim::pose::quat_from_rotation(&[0, 1, 2].map(|c| [m[c], m[4 + c], m[8 + c], 0.0]));
            [-q[0], -q[1], -q[2], q[3]]
        };
        for name in CAPTURES {
            let cap = Capture::open(&dir.join(name)).unwrap_or_else(|e| panic!("{e}"));
            let mem = cap.mem().unwrap_or_else(|e| panic!("{e}"));
            let rso = mem.container_named("RuntimeSceneObject").unwrap_or_else(|e| panic!("{name}: {e}"));
            let mut seen = std::collections::BTreeSet::new();
            for r in mem.records(&rso).unwrap_or_else(|e| panic!("{name}: {e}")) {
                let inst = mem.u32(r.va + 0x30).unwrap();
                if inst == 0 {
                    continue;
                }
                let p0 = mem.u32(inst).unwrap();
                let skel = mem.u32(p0 + 4).unwrap();
                if !seen.insert(skel) {
                    continue;
                }
                let model = mem.u32(mem.u32(p0 + 8).unwrap() + 4).unwrap();
                let what = format!("{name} key 0x{:08X} model 0x{model:08X} skeleton 0x{skel:08X}", r.key);
                let (par, reference) = captured_skeleton(&mem, skel);
                let ((want_par, want_ref), old) = ports
                    .entry(model)
                    .or_insert_with(|| {
                        let lods = mercs2_engine::wad::extract_model_lods(&mut w, model).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
                        let c = &lods[0].container;
                        let port = mercs2_engine::game_world::model_skeleton_reference(c).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
                        let old: Vec<[f32; 4]> = mercs2_formats::orchestrator::parse_hier(c)[..port.1.len()].iter().map(|h| old_rotation(&h.local)).collect();
                        (port, old)
                    })
                    .clone();
                assert_eq!(reference.len(), want_ref.len(), "{what}: bones");
                assert_eq!(par, want_par, "{what}: parents");
                for (b, (got, want)) in reference.iter().zip(&want_ref).enumerate() {
                    assert_eq!(words(&got.translation), words(&want.translation), "{what}: bone {b} translation");
                    assert_eq!(words(&got.rotation), words(&want.rotation), "{what}: bone {b} rotation");
                    assert_eq!(words(&got.scale), words(&want.scale), "{what}: bone {b} scale");
                    if words(&got.rotation) != words(&old[b]) {
                        old_differs += 1;
                    }
                }
                hero |= name == CAPTURES[1] && p0 == 0x1F23_5F18 && skel == 0x1F34_1DD0;
                skeletons += 1;
                bones += reference.len();
                models.insert(model);
            }
        }
        eprintln!("{skeletons} live skeletons of {} models, {bones} bones equal; the old rotation differs on {old_differs}", models.len());
        assert!(models.contains(&0x0BBA_3066) && models.contains(&0xA250_FA25), "the new-game hero and Carbine were compared");
        assert!(hero, "the mid-mission hero's skeleton (gate A9's) was compared");
        assert!(old_differs > 0, "negative control: the old rotation passes");
    }

    /// GATE G30 (`weapons_damage/gates/gen_g30_find_transforms.py`, the exe's bytes under FILL 0 and 0xA5A5A5A5):
    /// `0x02467440` and `FUN_006889F0` on five live instances (the new-game hero, Carbine and boat; flying-winch
    /// `0x1DF59600`, whose nodes chain under nodes outside the skeleton; mid-mission `0x1E4318C0`, `+0x2A4` = 30), for
    /// every node hash its HIER names once and two hashes none holds, against
    /// [`mercs2_engine::game_world::find_transforms`] fed the captured pose records and `+0x2A4`, and the model's
    /// skeleton table and node array as the port builds them: the answer and all 16 words of the matrix. Each
    /// resource is also run through `FUN_006889F0` with `p` = `p0` = 0 (the link solve's call for a root without an
    /// instance), against the port with no instance.
    #[test]
    fn g30_the_hardpoint_lookups_are_the_exes() {
        use mercs2_engine::game_world::{find_transforms, model_resource_nodes, HardpointLookup, InstancePose};
        let start = Path::new(env!("CARGO_MANIFEST_DIR"));
        let wad_path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
        let mut w = mercs2_engine::wad::open(&wad_path.to_string_lossy()).unwrap_or_else(|e| panic!("{e}"));
        let dir = mercs2_formats::game_paths::local_config_memory_dumps_dir(start).unwrap_or_else(|e| panic!("{e}")).join("updated-chris-exports");
        let table = include_str!("../../mercs2_combat/gate_data/weapons/g30_find_transforms.tsv");
        let mut caps = std::collections::HashMap::new();
        let mut models = std::collections::HashMap::new();
        let (mut rows, mut found, mut fallback, mut chained, mut no_instance) = (0usize, 0usize, 0usize, 0usize, 0usize);
        for line in table.lines().filter(|l| !l.starts_with('#')) {
            let f: Vec<&str> = line.split('\t').collect();
            assert_eq!(f.len(), 21, "{line}");
            let hex = |s: &str| u32::from_str_radix(s, 16).unwrap();
            let (name, inst, hash, answer) = (f[0], hex(f[1]), hex(f[3]), f[4]);
            let (lookup, with_instance) = match f[2] {
                "2467440" => (HardpointLookup::FindTransforms, true),
                "6889F0" => (HardpointLookup::LinkSolve, true),
                "6889F0/noinst" => (HardpointLookup::LinkSolve, false),
                other => panic!("{other}"),
            };
            let cap = caps.entry(name).or_insert_with(|| Capture::open(&dir.join(name)).unwrap_or_else(|e| panic!("{e}")));
            let mem = cap.mem().unwrap_or_else(|e| panic!("{e}"));
            let p0 = mem.u32(inst).unwrap();
            let model = mem.u32(mem.u32(p0 + 8).unwrap() + 4).unwrap();
            let bones = mem.u32(mem.u32(p0 + 4).unwrap() + 0x10).unwrap();
            let records: Vec<mercs2_core::PoseRecord> = (0..bones)
                .map(|b| {
                    let va = mem.u32(inst + 4).unwrap() + 0x20 * b;
                    let fl = |o: u32| f32::from_bits(mem.u32(va + o).unwrap());
                    mercs2_core::PoseRecord { pos: [fl(0), fl(4), fl(8)], counter: mem.u32(va + 0xC).unwrap(), quat: [fl(0x10), fl(0x14), fl(0x18), fl(0x1C)] }
                })
                .collect();
            let root_node = mem.u32(inst + 0x2A4).unwrap() as i32;
            let (bone_table, nodes) = models.entry(model).or_insert_with(|| {
                let lods = mercs2_engine::wad::extract_model_lods(&mut w, model).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
                let c = &lods[0].container;
                let hashes = mercs2_formats::render_node::skeleton_bones(c).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
                (BoneTable::of_skeleton(&hashes).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}")), model_resource_nodes(c).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}")))
            });
            let what = format!("{name} instance 0x{inst:08X} model 0x{model:08X} {} 0x{hash:08X}", f[2]);
            let pose = with_instance.then_some(InstancePose { records: &records, root_node, table: bone_table });
            let got = find_transforms(lookup, hash, pose, Some(nodes)).unwrap_or_else(|e| panic!("{what}: {e}"));
            match answer {
                "0" => assert_eq!(got, None, "{what}: the exe answers 0"),
                "1" => {
                    let want: Vec<u32> = f[5..].iter().map(|s| hex(s)).collect();
                    let m = got.unwrap_or_else(|| panic!("{what}: the exe answers 1, the port none"));
                    assert_eq!(m.map(f32::to_bits).to_vec(), want, "{what}: out");
                    found += 1;
                    let i = nodes.iter().position(|n| n.hash == hash).unwrap();
                    if !with_instance {
                        no_instance += 1;
                    } else if (bone_table.lookup(hash) as i32) < 0 {
                        if i32::from(nodes[i].parent) >= bones as i32 {
                            chained += 1;
                        } else {
                            fallback += 1;
                        }
                    }
                }
                other => panic!("{what}: answer {other}"),
            }
            rows += 1;
        }
        eprintln!(
            "{rows} rows: {found} answered 1 ({fallback} through the fallback, {chained} through the bind chain, {no_instance} without an instance), the rest 0"
        );
        assert!(chained > 0 && fallback > 0 && no_instance > 0 && found > fallback + chained + no_instance, "each path reached");
    }

    /// The attach's record frames from the bytes (`weapons_damage/gates/run_holster_attach.py` on the new-game capture,
    /// `handoff/parity/ws-weapons33/emu_attach_*.txt`): `0x688720` → `0x004C0E30` on the Carbine's instance
    /// `0x1EBC0B00` for `hp_dock_left` (`0x8EE9CC77`) and `hp_dock_right` (`0xE03385F6`), then `0x4017A0` and
    /// `0x8231D0`, gave the records' position and quaternion words below; the port's
    /// [`mercs2_engine::game_world::find_transforms`] on the captured records and
    /// [`mercs2_engine::game_world::hardpoint_record_frame`] give the same words. The hero's instance `0x1EBC0840`
    /// answers `0x688770` with 0 for `0x84FDD93A` and 1 for `0xDF2D0826` / `0x3846CB35`, as the dock pick's calls did.
    #[test]
    fn the_attach_frames_of_the_new_game_carbine_are_the_exes() {
        use mercs2_engine::game_world::{find_transforms, hardpoint_record_frame, model_resource_nodes, HardpointLookup, InstancePose};
        let start = Path::new(env!("CARGO_MANIFEST_DIR"));
        let wad_path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
        let mut w = mercs2_engine::wad::open(&wad_path.to_string_lossy()).unwrap_or_else(|e| panic!("{e}"));
        let dir = mercs2_formats::game_paths::local_config_memory_dumps_dir(start).unwrap_or_else(|e| panic!("{e}")).join("updated-chris-exports");
        let cap = Capture::open(&dir.join("20261103_new-game-first-mission-start.dmp")).unwrap_or_else(|e| panic!("{e}"));
        let mem = cap.mem().unwrap_or_else(|e| panic!("{e}"));
        let mut lookup = |inst: u32, hash: u32| {
            let p0 = mem.u32(inst).unwrap();
            let model = mem.u32(mem.u32(p0 + 8).unwrap() + 4).unwrap();
            let bones = mem.u32(mem.u32(p0 + 4).unwrap() + 0x10).unwrap();
            let records: Vec<mercs2_core::PoseRecord> = (0..bones)
                .map(|b| {
                    let va = mem.u32(inst + 4).unwrap() + 0x20 * b;
                    let fl = |o: u32| f32::from_bits(mem.u32(va + o).unwrap());
                    mercs2_core::PoseRecord { pos: [fl(0), fl(4), fl(8)], counter: 0, quat: [fl(0x10), fl(0x14), fl(0x18), fl(0x1C)] }
                })
                .collect();
            let lods = mercs2_engine::wad::extract_model_lods(&mut w, model).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
            let table = BoneTable::of_skeleton(&mercs2_formats::render_node::skeleton_bones(&lods[0].container).unwrap()).unwrap();
            let nodes = model_resource_nodes(&lods[0].container).unwrap();
            let pose = InstancePose { records: &records, root_node: mem.u32(inst + 0x2A4).unwrap() as i32, table: &table };
            find_transforms(HardpointLookup::FindTransforms, hash, Some(pose), Some(&nodes)).unwrap()
        };
        for (hash, want) in [(0x84FD_D93Au32, false), (0xDF2D_0826, true), (0x3846_CB35, true)] {
            assert_eq!(lookup(0x1EBC_0840, hash).is_some(), want, "the hero's 0x688770(0x{hash:08X})");
        }
        for (hash, pos, quat) in [
            (0x8EE9_CC77u32, [0x3DA9_4023u32, 0xBE51_9C62, 0x3CF9_1004], [0xBF01_8CF3u32, 0x3F02_6CE9, 0x3ED2_E51C, 0x3F0F_9B24]),
            (0xE033_85F6, [0xBDA8_DE78, 0xBE53_6AED, 0x3CF8_B5C4], [0xBEFE_137F, 0xBF06_6DBD, 0xBEDF_E4C9, 0x3F09_1780]),
        ] {
            let m = lookup(0x1EBC_0B00, hash).unwrap_or_else(|| panic!("the Carbine's 0x688720(0x{hash:08X}) answers 1"));
            let (p, q) = hardpoint_record_frame(&m);
            assert_eq!((p.map(f32::to_bits), q.map(f32::to_bits)), (pos, quat), "the Carbine's 0x{hash:08X} record frame");
        }
    }

    /// Every live model resource (`[[inst] + 8]` of each RuntimeSceneObject's instance `+0x30`) in the five captures
    /// against the port's [`mercs2_engine::game_world::model_resource_nodes`] of its model:
    /// - `+0x5C` the node count, `+0x60` the nodes (`0xB0` bytes each): `+0x00` the hash, `+0x04` the parent (i16)
    ///   and `+0x10` the local matrix, word for word;
    /// - `+0x64` the node map `0x470520` reads (`0x6BFBA0` → `0x470B00`), `+0x68` its count: one `(hash, node)` pair
    ///   per node in ascending hash order, each node the one [`mercs2_engine::game_world::resource_node_find`] answers;
    ///   a hash the HIER names more than once is the find's error (its entries are printed).
    ///
    /// Printed for the hardpoint gates: the instances whose resource has a node outside the skeleton under a parent
    /// outside it (the bind chain of `0x6889F0`'s fallback), and those with `+0x2A4` above 0.
    #[test]
    fn every_live_resource_node_array_is_the_models_hier() {
        use mercs2_engine::game_world::{model_resource_nodes, resource_node_find};
        let start = Path::new(env!("CARGO_MANIFEST_DIR"));
        let wad_path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
        let mut w = mercs2_engine::wad::open(&wad_path.to_string_lossy()).unwrap_or_else(|e| panic!("{e}"));
        let dir = mercs2_formats::game_paths::local_config_memory_dumps_dir(start).unwrap_or_else(|e| panic!("{e}")).join("updated-chris-exports");
        let mut ports = std::collections::HashMap::new();
        let (mut resources, mut nodes_compared) = (0usize, 0usize);
        let mut models = std::collections::BTreeSet::new();
        let mut chains = Vec::new();
        let mut rooted = Vec::new();
        let mut repeated = Vec::new();
        for name in CAPTURES {
            let cap = Capture::open(&dir.join(name)).unwrap_or_else(|e| panic!("{e}"));
            let mem = cap.mem().unwrap_or_else(|e| panic!("{e}"));
            let rso = mem.container_named("RuntimeSceneObject").unwrap_or_else(|e| panic!("{name}: {e}"));
            let mut seen = std::collections::BTreeSet::new();
            for r in mem.records(&rso).unwrap_or_else(|e| panic!("{name}: {e}")) {
                let inst = mem.u32(r.va + 0x30).unwrap();
                if inst == 0 {
                    continue;
                }
                let p0 = mem.u32(inst).unwrap();
                let res = mem.u32(p0 + 8).unwrap();
                let model = mem.u32(res + 4).unwrap();
                let bones = mem.u32(mem.u32(p0 + 4).unwrap() + 0x10).unwrap() as i32;
                let root = mem.u32(inst + 0x2A4).unwrap() as i32;
                if root > 0 {
                    rooted.push(format!("{name} key 0x{:08X} instance 0x{inst:08X} model 0x{model:08X} +0x2A4 {root}", r.key));
                }
                if !seen.insert(res) {
                    continue;
                }
                let what = format!("{name} key 0x{:08X} model 0x{model:08X} resource 0x{res:08X}", r.key);
                let port = ports
                    .entry(model)
                    .or_insert_with(|| {
                        let lods = mercs2_engine::wad::extract_model_lods(&mut w, model).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
                        model_resource_nodes(&lods[0].container).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"))
                    })
                    .clone();
                let n = mem.u32(res + 0x5C).unwrap() as usize;
                assert_eq!(n, port.len(), "{what}: node count +0x5C");
                let array = mem.u32(res + 0x60).unwrap();
                for (i, node) in port.iter().enumerate() {
                    let va = array + 0xB0 * i as u32;
                    assert_eq!(mem.u32(va).unwrap(), node.hash, "{what}: node {i} hash");
                    assert_eq!(mem.u32(va + 4).unwrap() as u16 as i16, node.parent, "{what}: node {i} parent");
                    let local: Vec<u32> = (0..16).map(|k| mem.u32(va + 0x10 + 4 * k).unwrap()).collect();
                    assert_eq!(local, node.local.map(f32::to_bits), "{what}: node {i} local matrix");
                    if i32::from(node.parent) >= bones && i as i32 >= bones {
                        chains.push(format!("{what} instance 0x{inst:08X}: node {i} 0x{:08X} under node {} (skeleton {bones})", node.hash, node.parent));
                    }
                }
                let (map, count) = (mem.u32(res + 0x64).unwrap(), mem.u32(res + 0x68).unwrap() as usize);
                assert_eq!(count, port.len(), "{what}: map count +0x68 (one entry per node)");
                let mut last = None;
                let mut values = std::collections::BTreeSet::new();
                for k in 0..count {
                    let (key, value) = (mem.u32(map + 8 * k as u32).unwrap(), mem.u32(map + 8 * k as u32 + 4).unwrap());
                    assert!(last.is_none_or(|l| l <= key), "{what}: map entry {k} 0x{key:08X} after 0x{:08X}", last.unwrap_or(0));
                    last = Some(key);
                    assert_eq!(port.get(value as usize).map(|n| n.hash), Some(key), "{what}: map entry {k} (0x{key:08X}, {value})");
                    values.insert(value);
                    match resource_node_find(&port, key) {
                        Ok(find) => assert_eq!(find, value as i32, "{what}: map entry {k} 0x{key:08X}"),
                        Err(e) => {
                            assert!(port.iter().filter(|n| n.hash == key).count() > 1, "{what}: {e}");
                            repeated.push(format!("{what}: 0x{key:08X} map entry {k} node {value}"));
                        }
                    }
                }
                assert_eq!(values.len(), count, "{what}: the map names every node once");
                resources += 1;
                nodes_compared += n;
                models.insert(model);
            }
        }
        eprintln!("{resources} live resources of {} models, {nodes_compared} nodes, each the model's HIER; every map entry the port's find", models.len());
        eprintln!("bind chains ({}):\n{}", chains.len(), chains.join("\n"));
        eprintln!("instances with +0x2A4 above 0 ({}):\n{}", rooted.len(), rooted.join("\n"));
        eprintln!("map entries of a repeated hash ({}):\n{}", repeated.len(), repeated.join("\n"));
        assert!(models.contains(&0x0BBA_3066) && models.contains(&0xA250_FA25), "the new-game hero and Carbine were compared");
    }

    /// Every live render node (a RuntimeSceneObject's `+0x34`) of the five captures:
    /// - with class word `0xBAB0F0` (Full, `FUN_00471FB0`) or `0xBAB160` (Tiny, `FUN_00477D10`), the two the ModelName
    ///   complete makes (other classes come from other creators and are counted, not read),
    /// - its `+0x1E0` is a model resource whose `+0x18` dword is the model's `INFO` `+0x1C`
    ///   ([`mercs2_formats::model_cubeize::ModelHeader::flags`], stored by `FUN_00470D60` at `0x470E8C`), word for word;
    /// - the new-game Carbine's, Grenade's and C4's `+0x10` word is [`mercs2_core::RenderNode::constructed`]'s
    ///   (`0x0294`) with bit 0 set (`0x52721E`): `0x0295`.
    ///
    /// Printed, not compared: how many nodes' `+0x10` equal the constructors' write and the bits the rest differ in
    /// (the exe's other writers of the word, not ported).
    #[test]
    fn every_live_render_nodes_resource_word_is_the_models_info_word() {
        use mercs2_core::{RenderNode, RenderNodeClass};
        let start = Path::new(env!("CARGO_MANIFEST_DIR"));
        let wad_path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
        let mut w = mercs2_engine::wad::open(&wad_path.to_string_lossy()).unwrap_or_else(|e| panic!("{e}"));
        let dir = mercs2_formats::game_paths::local_config_memory_dumps_dir(start).unwrap_or_else(|e| panic!("{e}")).join("updated-chris-exports");
        let mut info: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
        let mut weapons = Vec::new();
        for name in CAPTURES {
            let cap = Capture::open(&dir.join(name)).unwrap_or_else(|e| panic!("{e}"));
            let mem = cap.mem().unwrap_or_else(|e| panic!("{e}"));
            let rso = mem.container_named("RuntimeSceneObject").unwrap_or_else(|e| panic!("{name}: {e}"));
            let (mut nodes, mut equal) = (0usize, 0usize);
            let mut differ: std::collections::BTreeMap<(&str, u16, u16), usize> = std::collections::BTreeMap::new();
            let mut others = std::collections::BTreeMap::new();
            for r in mem.records(&rso).unwrap_or_else(|e| panic!("{name}: {e}")) {
                let ro = mem.u32(r.va + 0x34).unwrap();
                if ro == 0 {
                    continue;
                }
                let what = format!("{name} key 0x{:08X} render node 0x{ro:08X}", r.key);
                let class = match mem.u32(ro).unwrap() {
                    0x00BA_B0F0 => RenderNodeClass::Full,
                    0x00BA_B160 => RenderNodeClass::Tiny,
                    c => {
                        *others.entry(c).or_insert(0usize) += 1;
                        continue;
                    }
                };
                let res = mem.u32(ro + 0x1E0).unwrap();
                let model = mem.u32(res + 4).unwrap();
                let flags = *info.entry(model).or_insert_with(|| {
                    let c = mercs2_engine::wad::extract_container(&mut w, model).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
                    mercs2_formats::model_cubeize::parse_model_header(&c).unwrap_or_else(|| panic!("model 0x{model:08X}: no INFO leaf")).flags
                });
                assert_eq!(mem.u32(res + 0x18).unwrap(), flags, "{what}: model 0x{model:08X} resource 0x{res:08X} +0x18");
                let ctor = RenderNode::constructed(class, model, flags).flags;
                let word = mem.u16(ro + 0x10).unwrap();
                nodes += 1;
                if word == ctor {
                    equal += 1;
                } else {
                    *differ.entry((if class == RenderNodeClass::Full { "Full" } else { "Tiny" }, word & !ctor, ctor & !word)).or_insert(0) += 1;
                }
                if name.starts_with("20261103") && [0x4000_5256, 0x4000_5258, 0x4000_5259].contains(&r.key) {
                    assert_eq!((class, ctor, word), (RenderNodeClass::Full, 0x0294, 0x0295), "{what}: model 0x{model:08X}: the constructors' word, then the mark");
                    weapons.push(r.key);
                }
            }
            eprintln!("{name}: {nodes} render nodes, each resource +0x18 the model's INFO +0x1C; +0x10 equal to the constructors' write on {equal}; the rest (class, bits set, bits clear) -> count: {differ:04X?}; render objects of other classes (class -> count): {others:08X?}");
            assert_ne!(nodes, 0, "{name}: no RuntimeSceneObject holds a render node");
        }
        weapons.sort_unstable();
        assert_eq!(weapons, [0x4000_5256, 0x4000_5258, 0x4000_5259], "the new-game Carbine, Grenade and C4 were compared");
    }

    /// Every live model instance (a RuntimeSceneObject's `+0x30`, `0x2A8` bytes) of each capture, read as
    /// `FUN_00688770` → `0x02467440` → `0x68FB10` read it:
    /// - `[inst + 0]` is the model resource `+ 0x98` (`[p0 + 8]` is the resource, its `+4` the model hash);
    /// - `p0 + 0x14` slot count, `+0x18` the hashes inserted, `+0x1C` the value of each slot, `+0x20` the slot hashes,
    ///   `+0x24` the value of a missing hash, probed by `FUN_008242B0`: the table the port builds from the model's
    ///   skeleton-flag prefix ([`mercs2_formats::render_node::skeleton_bones`], [`BoneTable::of_skeleton`]), slot count,
    ///   missing value and the value of every hash it holds; one model repeats a hash in its skeleton (`0x89D8DE72`);
    /// - `[inst + 0x2A4]`, the root node index `0x2467440` and `0x6889F0` test, is 0 on the new-game hero, Carbine and
    ///   boat; the instances where it is not are printed. `[inst + 4]` (one 32-byte pose record per skeleton bone) is
    ///   not compared here.
    #[test]
    fn every_live_instance_table_is_the_models_skeleton_table() {
        let start = Path::new(env!("CARGO_MANIFEST_DIR"));
        let wad_path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
        let mut w = mercs2_engine::wad::open(&wad_path.to_string_lossy()).unwrap_or_else(|e| panic!("{e}"));
        let dir = mercs2_formats::game_paths::local_config_memory_dumps_dir(start).unwrap_or_else(|e| panic!("{e}")).join("updated-chris-exports");
        let mut tables: std::collections::HashMap<u32, (usize, usize, Result<BoneTable, String>)> = std::collections::HashMap::new();
        let mut refused = std::collections::BTreeMap::new();
        let mut repeated = std::collections::BTreeSet::new();
        let mut seen = std::collections::BTreeMap::new();
        let mut roots = std::collections::BTreeMap::new();
        let mut ng = Vec::new();
        for name in CAPTURES {
            let cap = Capture::open(&dir.join(name)).unwrap_or_else(|e| panic!("{e}"));
            let mem = cap.mem().unwrap_or_else(|e| panic!("{e}"));
            let rso = mem.container_named("RuntimeSceneObject").unwrap_or_else(|e| panic!("{name}: {e}"));
            let mut instances = 0;
            for r in mem.records(&rso).unwrap_or_else(|e| panic!("{name}: {e}")) {
                let inst = mem.u32(r.va + 0x30).unwrap();
                if inst == 0 {
                    continue;
                }
                let what = format!("{name} key 0x{:08X} instance 0x{inst:08X}", r.key);
                let p0 = mem.u32(inst).unwrap();
                let resource = mem.u32(p0 + 8).unwrap();
                assert_eq!(p0, resource.wrapping_add(0x98), "{what}: [inst] is the resource + 0x98");
                let model = mem.u32(resource + 4).unwrap();
                let root = mem.u32(inst + 0x2A4).unwrap();
                if name.starts_with("20261103") && [0x4000_4E98, 0x4000_5256, 0x000B_378F].contains(&r.key) {
                    assert_eq!(root, 0, "{what}: +0x2A4 of the new-game hero, Carbine and boat");
                    ng.push(r.key);
                }
                if root != 0 {
                    *roots.entry((model, root)).or_insert(0usize) += 1;
                }
                let [slots, count, values, keys, missing] = [0x14, 0x18, 0x1C, 0x20, 0x24].map(|o| mem.u32(p0 + o).unwrap());
                let (n, distinct, built) = tables.entry(model).or_insert_with(|| {
                    let lods = mercs2_engine::wad::extract_model_lods(&mut w, model).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
                    let hashes = mercs2_formats::render_node::skeleton_bones(&lods[0].container).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
                    let distinct = hashes.iter().collect::<std::collections::HashSet<_>>().len();
                    (hashes.len(), distinct, BoneTable::of_skeleton(&hashes))
                });
                let want_slots = (2 * *n).next_power_of_two().max(1);
                let bones = match built {
                    Ok(b) => &*b,
                    Err(e) => {
                        let held: Vec<(u32, u32, u32)> =
                            (0..slots).map(|s| (s, mem.u32(keys + 4 * s).unwrap(), mem.u32(values + 4 * s).unwrap())).filter(|&(_, k, _)| k != 0).collect();
                        refused.entry(model).or_insert_with(|| format!("{what}: port: {e}; exe: {slots} slots, count {count}, missing 0x{missing:08X}, (slot, hash, value) {held:08X?}"));
                        continue;
                    }
                };
                if *distinct != *n {
                    repeated.insert(model);
                }
                let n = *distinct;
                assert_eq!(count as usize, n, "{what}: model 0x{model:08X} +0x18, the hashes inserted");
                assert_eq!(slots as usize, want_slots, "{what}: model 0x{model:08X} slot count");
                assert_eq!(missing, BoneTable::SKELETON_MISSING, "{what}: the missing value");
                let mut present = 0;
                for s in 0..slots {
                    let (k, v) = (mem.u32(keys + 4 * s).unwrap(), mem.u32(values + 4 * s).unwrap());
                    if k != 0 {
                        present += 1;
                        assert_eq!(bones.lookup(k), v, "{what}: model 0x{model:08X} bone 0x{k:08X} in slot {s}");
                    }
                }
                assert_eq!(present, n, "{what}: model 0x{model:08X} holds {present} hashes");
                *seen.entry(model).or_insert(0usize) += 1;
                instances += 1;
            }
            eprintln!("{name}: {instances} model instances, each table the model's skeleton table");
            assert_ne!(instances, 0, "{name}: no RuntimeSceneObject holds a model instance");
        }
        eprintln!("{} models: {seen:08X?}", seen.len());
        eprintln!("instances with a non-zero +0x2A4, (model, +0x2A4) -> count: {roots:08X?}");
        ng.sort_unstable();
        assert_eq!(ng, [0x000B_378F, 0x4000_4E98, 0x4000_5256], "the new-game boat, hero and Carbine each hold an instance");
        assert!(refused.is_empty(), "{} models' skeleton tables the port refuses:\n{}", refused.len(), refused.into_values().collect::<Vec<_>>().join("\n"));
        for m in [0x0BBA_3066u32, 0xA250_FA25] {
            assert!(seen.contains_key(&m), "the new-game hero's and Carbine's model 0x{m:08X} were compared");
        }
        assert_eq!(repeated.into_iter().collect::<Vec<_>>(), [0x89D8_DE72], "the models whose skeleton repeats a hash");
    }

    /// The activation listener array the complete `0x4F7C50` walks in index order (`0x4F8103..0x4F815D`: `[0xED3D20 + 4i]`
    /// for `i < [0x1175D44]`, each record `{+0 vtable, +4 name hash, +8 signature bit}`, its complete the vtable's `+0x18`),
    /// in every capture, row for row against the port's [`mercs2_engine::game_world::ACTIVATION_LISTENERS`]: the count, and
    /// each row's vtable, name hash, signature bit and complete slot. The human listeners the port runs are among them at
    /// the exe's indices (`_HumanPhysics` 16, `Ai` 21, `HumanAnimationSystem` 42, `EquipmentLink` 81, their names hashed by
    /// `pandemic_hash_m2`). Negative control: the port's order before the listener-ordered complete (EquipmentLink's
    /// complete before `_HumanPhysics`', `Ai`'s and `HumanAnimationSystem`'s) is not the array's order.
    #[test]
    fn the_activation_listener_array_is_the_ports_table() {
        use mercs2_engine::game_world::{ActivationListener, ACTIVATION_LISTENERS};
        use mercs2_formats::hash::pandemic_hash_m2;
        let start = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dir = mercs2_formats::game_paths::local_config_memory_dumps_dir(start).unwrap_or_else(|e| panic!("{e}")).join("updated-chris-exports");
        for name in CAPTURES {
            let cap = Capture::open(&dir.join(name)).unwrap_or_else(|e| panic!("{e}"));
            let mem = cap.mem().unwrap_or_else(|e| panic!("{e}"));
            let count = mem.u32(0x0117_5D44).unwrap();
            let rows: Vec<ActivationListener> = (0..count)
                .map(|i| {
                    let rec = mem.u32(0x00ED_3D20 + 4 * i).unwrap();
                    let vtable = mem.u32(rec).unwrap();
                    ActivationListener { vtable, name: mem.u32(rec + 4).unwrap(), bit: mem.u32(rec + 8).unwrap(), complete: mem.u32(vtable + 0x18).unwrap() }
                })
                .collect();
            if rows != ACTIVATION_LISTENERS {
                for r in &rows {
                    eprintln!(
                        "    ActivationListener {{ vtable: 0x{:04X}_{:04X}, name: 0x{:04X}_{:04X}, bit: {}, complete: 0x{:04X}_{:04X} }},",
                        r.vtable >> 16,
                        r.vtable & 0xFFFF,
                        r.name >> 16,
                        r.name & 0xFFFF,
                        r.bit,
                        r.complete >> 16,
                        r.complete & 0xFFFF
                    );
                }
            }
            assert_eq!(rows, ACTIVATION_LISTENERS, "{name}: the listener array ({count} rows)");
        }
        let index = |class: &str| ACTIVATION_LISTENERS.iter().position(|l| l.name == pandemic_hash_m2(class)).unwrap_or_else(|| panic!("no listener {class}"));
        let human = ["_HumanPhysics", "Ai", "HumanAnimationSystem", "EquipmentLink"].map(index);
        assert_eq!(human, [16, 21, 42, 81], "the human listeners' indices");
        let old_port_order = ["EquipmentLink", "_HumanPhysics", "Ai", "HumanAnimationSystem"].map(index);
        assert!(!old_port_order.is_sorted(), "negative control: the old port order is not the array's");
    }

    /// What the soldier node's Init reads of the hero's `RuntimeInventory` (`0x73BBC6..0x73BBED`: `+0`, then that item's
    /// Equipment `+4`), in the captures: the on-foot heroes (clean-load `0x40005398`, Mattias `0x4005F65F`; the heroes of
    /// `handoff/parity/ws-anim3/hero_node_probe.txt`) hold `+0` = 0 with their primary in `+0xC` (the last-equipped
    /// primary) and the flags byte `+0x2C` locked (bit 3, every loadout mutator's gate); Init then keeps the default class
    /// `0xD20EC345` (`0x73BBDD`), as it does for no record (`0x73BBD7`), which a hero's HumanAnimationSystem complete
    /// finds (the EquipmentLink complete comes after it). The in-vehicle heroes (mid-mission `0x40005398`, new game
    /// `0x40004E98`) hold their primary at `+0`, unlocked.
    #[test]
    fn the_on_foot_heroes_hold_no_equipped_primary() {
        let start = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dir = mercs2_formats::game_paths::local_config_memory_dumps_dir(start).unwrap_or_else(|e| panic!("{e}")).join("updated-chris-exports");
        for (name, hero, on_foot) in [
            (CAPTURES[2], 0x4000_5398u32, true),
            (CAPTURES[3], 0x4005_F65F, true),
            (CAPTURES[1], 0x4000_5398, false),
            (CAPTURES[4], 0x4000_4E98, false),
        ] {
            let cap = Capture::open(&dir.join(name)).unwrap_or_else(|e| panic!("{e}"));
            let mem = cap.mem().unwrap_or_else(|e| panic!("{e}"));
            let c = mem.container_named("RuntimeInventory").unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(c.stride, 0x30, "{name}: the record size");
            let rec = mem.records(&c).unwrap_or_else(|e| panic!("{name}: {e}")).into_iter().find(|r| r.key == hero).unwrap_or_else(|| panic!("{name}: hero 0x{hero:08X} has no record"));
            let [primary, last_primary, flags] = [0, 0xC, 0x2C].map(|o| mem.u32(rec.va + o).unwrap());
            eprintln!("{name}: hero 0x{hero:08X} RuntimeInventory 0x{:08X}: +0 0x{primary:08X} +0xC 0x{last_primary:08X} +0x2C 0x{flags:08X}", rec.va);
            if on_foot {
                assert_eq!(primary, 0, "{name}: an on-foot hero's +0");
                assert_ne!(last_primary, 0, "{name}: its primary is the last-equipped one");
                assert_eq!(flags & 8, 8, "{name}: locked");
            } else {
                assert_ne!(primary, 0, "{name}: an in-vehicle hero's +0 (the negative control)");
                assert_eq!(flags & 8, 0, "{name}: unlocked");
            }
        }
    }

    /// The set bits of a captured `Flags` record (32 bytes, bit `b` = byte `b >> 3` bit `b & 7`).
    fn signature_bits(mem: &crate::dump::Mem<'_>, va: u32) -> Vec<u16> {
        let bytes = mem.read(va, 32).unwrap();
        (0..256u16).filter(|&b| bytes[usize::from(b >> 3)] >> (b & 7) & 1 == 1).collect()
    }

    /// How an entity's activation signature is built, against every capture's `Flags` container (`0xDF6D08`; the complete's
    /// walk tests a listener's bit `rec+8` in the record `FUN_006496B0` answers, `0x4F8136..0x4F813D`):
    ///
    /// - a bit is a container's id, the i16 at the container's `+4`, which the insert `FUN_00649180` hands the bit setter
    ///   `FUN_00665590` when its hook flag `[0xCFB58A]` is set (`0x649344..0x64935E`). Every container whose id is below the
    ///   `flgt` class count (215) is the class `flgt[id]` names, and every listener's bit below it names its own class
    ///   (`flgt[bit]` hashes to the listener's name); listeners 0, 58 and 96 test runtime ids (239, 251, 250).
    /// - a template's record is its vz.wad `flgs` record (the loader's `flgs` arm), plus the ids of containers that hold a
    ///   record of the template's key beyond it (printed per capture; HibernationControl, id 87, the most common: that
    ///   insert's site is not read).
    /// - a live human (an `RTHuman` record) is answered by its own record, else its SceneObject template's (`+0x14`,
    ///   `0x665584`): the template's record plus, below 215, the ids of containers holding a record of the human
    ///   (`FUN_00665590` copies the template's record when the human has none, then ORs the id; id 5 on some soldiers),
    ///   and runtime ids from 215 on (the bulk containers `0xEDBAC8[k]`, id `[0x1176060] + k`, not in the two container
    ///   arrays; their setter is not read here). None of those ids is a listener's bit, so the listeners a human's complete runs are its
    ///   template's, [`mercs2_engine::worldutil::TemplateRecords::human_listeners`] (the template `mattias` `0x80000003`
    ///   with 48 BoneCtrlStrapOn and 49 BoneCtrlTentacle, the Mattias capture's and the new game's hero).
    ///
    /// Negative control: Chris's template `0x800075E7` (the other captures' hero) gives no listener 49.
    #[test]
    fn every_humans_signature_is_its_templates_flgs_record() {
        use mercs2_engine::game_world::ACTIVATION_LISTENERS;
        use mercs2_formats::hash::pandemic_hash_m2;
        use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};
        let start = Path::new(env!("CARGO_MANIFEST_DIR"));
        let wad_path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
        let mut assets = mercs2_engine::asset::AssetSource::discover(&wad_path.to_string_lossy(), &[]).unwrap_or_else(|e| panic!("{e}"));
        let we = assets
            .ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH)
            .unwrap_or_else(|e| panic!("{e}"))
            .unwrap_or_else(|| panic!("no worldentity"));
        let we = WorldEntity::parse(&we).unwrap_or_else(|e| panic!("{e}"));
        let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
        let classes = we.flag_table.classes.len();
        assert_eq!(classes, 215, "flgt's class count, [0x1176060]");
        let listener_bits: std::collections::BTreeSet<u16> = ACTIVATION_LISTENERS.iter().map(|l| l.bit as u16).collect();
        for (i, l) in ACTIVATION_LISTENERS.iter().enumerate() {
            match we.flag_table.classes.get(l.bit as usize) {
                Some(class) => assert_eq!(pandemic_hash_m2(class), l.name, "listener {i}: bit {} is flgt's {class}", l.bit),
                None => assert!([0, 58, 96].contains(&i), "listener {i}: bit {} is past flgt", l.bit),
            }
        }
        let baked: std::collections::HashMap<u32, Vec<u16>> = we.flags.iter().map(|f| (f.key, f.bits.clone())).collect();
        let dir = mercs2_formats::game_paths::local_config_memory_dumps_dir(start).unwrap_or_else(|e| panic!("{e}")).join("updated-chris-exports");
        let listeners_of = |bits: &[u16]| -> Vec<u8> {
            (0..ACTIVATION_LISTENERS.len()).filter(|&i| bits.contains(&(ACTIVATION_LISTENERS[i].bit as u16))).map(|i| i as u8).collect()
        };
        let subset = |a: &[u16], b: &[u16]| a.iter().all(|x| b.contains(x));
        let mut tentacle = Vec::new();
        for name in CAPTURES {
            let cap = Capture::open(&dir.join(name)).unwrap_or_else(|e| panic!("{e}"));
            let mem = cap.mem().unwrap_or_else(|e| panic!("{e}"));
            // key -> the ids of the containers holding a record of it
            let mut held: std::collections::HashMap<u32, std::collections::BTreeSet<u16>> = std::collections::HashMap::new();
            let mut named = 0;
            for c in mem.containers().unwrap_or_else(|e| panic!("{name}: {e}")) {
                let id = mem.u16(c.va + 4).unwrap() as i16;
                let Ok(id) = u16::try_from(id) else { continue };
                if usize::from(id) < classes {
                    assert_eq!(pandemic_hash_m2(&c.name), pandemic_hash_m2(&we.flag_table.classes[usize::from(id)]), "{name}: container {} has id {id}", c.name);
                    named += 1;
                }
                for r in mem.records(&c).unwrap_or_else(|e| panic!("{name}: {}: {e}", c.name)) {
                    held.entry(r.key).or_default().insert(id);
                }
            }
            let fc = mem.container_named("Flags").unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(mem.u32(fc.va + 8).unwrap() & 8, 0, "{name}: Flags +8 bit 3 (no inherit) clear: FUN_006496B0 falls back to the template");
            let flags: std::collections::HashMap<u32, Vec<u16>> =
                mem.records(&fc).unwrap_or_else(|e| panic!("{name}: {e}")).into_iter().map(|r| (r.key, signature_bits(&mem, r.va))).collect();
            let sc = mem.container_named("SceneObject").unwrap_or_else(|e| panic!("{name}: {e}"));
            let scene: std::collections::HashMap<u32, u32> =
                mem.records(&sc).unwrap_or_else(|e| panic!("{name}: {e}")).into_iter().map(|r| (r.key, mem.u32(r.va + 0x14).unwrap())).collect();
            // (bits beyond the flgs record, has a flgs record) -> templates
            let mut beyond: std::collections::BTreeMap<(Vec<u16>, bool), usize> = std::collections::BTreeMap::new();
            for (&k, bits) in flags.iter().filter(|(k, _)| **k & 0x8000_0000 != 0) {
                let b = baked.get(&k).cloned().unwrap_or_default();
                assert!(subset(&b, bits), "{name}: template 0x{k:08X} {bits:?} lacks a bit of its flgs record {b:?}");
                let extra: Vec<u16> = bits.iter().copied().filter(|x| !b.contains(x)).collect();
                let ids = held.get(&k).cloned().unwrap_or_default();
                assert!(extra.iter().all(|x| ids.contains(x)), "{name}: template 0x{k:08X}: bits {extra:?} beyond its flgs record; its containers' ids {ids:?}");
                *beyond.entry((extra, baked.contains_key(&k))).or_default() += 1;
            }
            let rth = mem.container_named("RTHuman").unwrap_or_else(|e| panic!("{name}: {e}"));
            let humans = mem.records(&rth).unwrap_or_else(|e| panic!("{name}: {e}"));
            for r in &humans {
                let h = r.key;
                let t = *scene.get(&h).unwrap_or_else(|| panic!("{name}: human 0x{h:08X} has no SceneObject row"));
                let tb = flags.get(&t).unwrap_or_else(|| panic!("{name}: human 0x{h:08X}'s template 0x{t:08X} has no Flags record"));
                let resolved = flags.get(&h).unwrap_or(tb);
                assert!(subset(tb, resolved), "{name}: human 0x{h:08X} {resolved:?} lacks a bit of its template's {tb:?}");
                let extra: Vec<u16> = resolved.iter().copied().filter(|x| !tb.contains(x)).collect();
                let ids = held.get(&h).cloned().unwrap_or_default();
                assert!(
                    extra.iter().all(|x| usize::from(*x) >= classes || ids.contains(x)),
                    "{name}: human 0x{h:08X}: bits {extra:?} beyond its template's; its containers' ids {ids:?}"
                );
                assert!(extra.iter().all(|x| !listener_bits.contains(x)), "{name}: human 0x{h:08X}: its own bits {extra:?} include a listener's");
                let got = listeners_of(resolved);
                assert_eq!(templates.human_listeners.get(&t), Some(&got), "{name}: human 0x{h:08X} (template 0x{t:08X}): the listeners its record gives");
                if got.contains(&49) {
                    tentacle.push((h, t));
                }
            }
            let placed: Vec<String> = humans.iter().filter(|r| r.key < 0x4000_0000).map(|r| format!("0x{:08X}", r.key)).collect();
            eprintln!("{name}: {named} containers with a flgt id; {} humans' listeners are their templates', {} of them placed {placed:?}", humans.len(), placed.len());
            for ((extra, has_flgs), n) in &beyond {
                eprintln!("  {n} templates {} hold the bits {extra:?} beyond it", if *has_flgs { "with a flgs record" } else { "without a flgs record" });
            }
        }
        assert_eq!(tentacle, [(0x4005_F65F, 0x8000_0003), (0x4000_4E98, 0x8000_0003)], "the humans with listener 49: the mattias heroes");
        let (chris, mattias) = (&templates.human_listeners[&0x8000_75E7], &templates.human_listeners[&0x8000_0003]);
        assert!(!chris.contains(&49) && chris.contains(&48), "negative control: Chris's template {chris:?}");
        assert_ne!(chris, mattias);
    }
}
