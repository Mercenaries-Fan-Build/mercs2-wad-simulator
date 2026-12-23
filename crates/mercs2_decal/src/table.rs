//! The `decaltable` — the resident decal-material definition table (code map §1).
//!
//! Recovered as an ASET resident singleton, type-class hash **`0x3B0AABF8`** ("decaltable"). The
//! big ASET registrar `FUN_004bef00` registers it; its `GetTypeHash` vfn (`FUN_004cb1b0`) returns
//! `0x3b0aabf8`, and its instance resolver (`FUN_004cb1f0`) allocates a **`0x400`-byte** resident
//! block via `FUN_008242b0(0x400)` and stamps the resident flag `|0x4000` at `obj+0x16`. That block
//! **is** `PgDecalTable` (`.data @0x9288b8`): the array of decal-material definitions — bullet holes,
//! blood, scorch, tire tracks — carrying, per code map §1, a **texture handle / size / lifetime /
//! super flag** each.
//!
//! **Boundary (honest):** the table is read via computed offsets inside stripped functions, never by
//! name, so the *numeric* per-type values (exact texture handle, size, lifetime) are `confirm-live`
//! data, not statically recovered. This module therefore models the table as **loadable data +
//! lookup**: the recovered *layout* (the four field columns) and the recovered *category set* are
//! encoded; the numbers are fields a loader fills. `DecalTable::stock()` seeds the recovered
//! categories with per-category look-tuning parameters (`DecalDef::for_category`) so the mechanism is exercisable —
//! it does **not** claim those numbers are the retail values.

use mercs2_core::x86::cvttss2si;
use mercs2_formats::hash::pandemic_hash_m2;

/// `decaltable` ASET type-class hash — `FUN_004cb1b0` returns this (code map §1/§5).
pub const DECALTABLE_TYPE_HASH: u32 = 0x3B0A_ABF8;

/// Resident-block allocation size the resolver requests: `FUN_008242b0(0x400)` (code map §1).
pub const DECALTABLE_RESIDENT_ALLOC: usize = 0x400;

/// Resident flag OR'd into `obj+0x16` by `FUN_004cb1f0` marking the table a resident singleton.
pub const DECALTABLE_RESIDENT_FLAG: u16 = 0x4000;

/// `PgDecalTable` static-data address in the unpacked image (`.data @0x9288b8`) — for corpus x-ref.
pub const DECALTABLE_DATA_ADDR: u32 = 0x0092_88b8;

/// Recovered decal-material param bind-slot names (code map §2): the `decalNormal` (normal map) and
/// `decalParam` (param map) material slots the decal shader samples. Their `.data` string addresses
/// are recorded for corpus x-ref; the maps themselves are **data-only bind slots** (not code).
pub const DECAL_NORMAL_PARAM: &str = "decalNormal";
/// `.data` address of the `decalNormal` param string.
pub const DECAL_NORMAL_PARAM_ADDR: u32 = 0x00ba_c5d4;
/// The `decalParam` (param map) material bind slot.
pub const DECAL_PARAM_PARAM: &str = "decalParam";
/// `.data` address of the `decalParam` param string.
pub const DECAL_PARAM_PARAM_ADDR: u32 = 0x00ba_c5f0;

/// The recovered decal categories named in the `PgDecalTable` comment (code map §1) plus the
/// `DamageShadow` projected decal (§4 — grouped in the decal `.rdata` cluster, a scorch/damage
/// darkening projection, **not** a shadow-map pass).
///
/// The engine addresses table rows by hash, not by this enum; the enum is the reimpl's legible
/// handle onto the recovered set. Each variant's [`canonical_name`](DecalType::canonical_name)
/// hashes (via `pandemic_hash_m2`) to the row key — exactly how the engine keys a decal material.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DecalType {
    /// Bullet-hole impact decal (weapon hit on a surface).
    BulletHole,
    /// Blood splatter decal.
    Blood,
    /// Scorch / burn decal (explosion residue).
    Scorch,
    /// Tire-track decal laid by a vehicle.
    TireTrack,
    /// `DamageShadow` — projected scorch/damage darkening (code map §4).
    DamageShadow,
}

impl DecalType {
    /// The canonical lowercase name the engine hashes to key this decal material.
    pub fn canonical_name(self) -> &'static str {
        match self {
            DecalType::BulletHole => "bullethole",
            DecalType::Blood => "blood",
            DecalType::Scorch => "scorch",
            DecalType::TireTrack => "tiretrack",
            DecalType::DamageShadow => "damageshadow",
        }
    }

    /// The 32-bit row key — `pandemic_hash_m2` of the canonical name (how the engine addresses it).
    pub fn hash(self) -> u32 {
        pandemic_hash_m2(self.canonical_name())
    }

    /// The full recovered category set, in `PgDecalTable` order.
    pub fn all() -> [DecalType; 5] {
        [
            DecalType::BulletHole,
            DecalType::Blood,
            DecalType::Scorch,
            DecalType::TireTrack,
            DecalType::DamageShadow,
        ]
    }
}

/// One `PgDecalTable` row — a decal-material definition (code map §1 layout:
/// texture handle / size / lifetime / super flag), plus the two data-only bind slots (§2).
///
/// The numeric fields are **loadable data** (`confirm-live`): a table loader fills them from the
/// resident block. The struct encodes the recovered *columns*, not invented retail numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecalDef {
    /// Row key — `pandemic_hash_m2` of the material name (the address the engine looks it up by).
    pub key: u32,
    /// Base colour/albedo texture handle (WAD hash). `0` = unbound (loader fills it).
    pub texture: u32,
    /// `decalNormal` normal-map handle bound to the `decalNormal` slot (§2). `0` = unbound.
    pub normal_map: u32,
    /// `decalParam` param-map handle bound to the `decalParam` slot (§2). `0` = unbound.
    pub param_map: u32,
    /// Projection footprint size in world units (the box the decal projects within).
    pub size: f32,
    /// Lifetime in seconds before the per-frame GC (`DecalsUpdate`/`DecalUnlock`) frees the instance.
    /// `<= 0` = permanent (persists until evicted by the pool's reuse-oldest policy).
    pub lifetime: f32,
    /// `EnableSuperDecal` higher-coverage variant flag (`_super`; the `global_decal_super_concrete`
    /// MTRL seen in the PMC hall). Selects the higher-coverage shader permutation at draw time.
    pub super_decal: bool,
}

impl DecalDef {
    /// A neutral, clearly-placeholder definition for `key`. All numeric params are data-driven
    /// defaults (size `1.0`, lifetime `30 s`), **not** recovered retail values — a loader overwrites
    /// them from the resident block. Exposed so the pool/lookup mechanism is exercisable.
    pub fn placeholder(key: u32) -> Self {
        DecalDef {
            key,
            texture: 0,
            normal_map: 0,
            param_map: 0,
            size: 1.0,
            lifetime: 30.0,
            super_decal: false,
        }
    }

    /// A per-category **faithful-look** definition — distinct size / lifetime / super-flag per decal
    /// category so the projected-decal pass reads correctly per type (a small tight bullet hole vs a
    /// broad scorch, a permanent damage shadow vs a fading tire track).
    ///
    /// `// CONFIRM-LIVE:` the exact retail size/lifetime numbers are stripped — the `decaltable`
    /// rows are read via computed offsets inside `FUN_004cb1f0`, never by name (decal_code_map §1/§6:
    /// bp `FUN_004cb1f0`, read the `0x400` resident block). These are **reimpl look-tuning**, chosen
    /// per-category to be plausible, NOT recovered retail values — [`DecalTable::load_resident_block`]
    /// overwrites them from a live capture. The category *set* and the size>tire, permanent-shadow
    /// *shape* are recovered (§1/§4); the scalars are the confirm-live remainder.
    ///
    /// This is not `0x004CB1F0`: that function looks a resource up by key in the type class's slot table and reads no row
    /// ([`DecalTypeClass::resolve`]).
    pub fn for_category(ty: DecalType) -> Self {
        // (size_m, lifetime_s, super) per recovered category. Permanent = lifetime <= 0.
        let (size, lifetime, sup) = match ty {
            DecalType::BulletHole => (0.20, 45.0, false), // small, long-lived pockmark
            DecalType::Blood => (0.45, 25.0, false),      // broad splat, fades sooner
            DecalType::Scorch => (0.80, 60.0, false),     // large explosion burn
            DecalType::TireTrack => (0.35, 20.0, false),  // narrow, shortest-lived
            DecalType::DamageShadow => (1.20, 0.0, true), // permanent damage-darkening, super variant
        };
        DecalDef { size, lifetime, super_decal: sup, ..DecalDef::placeholder(ty.hash()) }
    }
}

/// The on-disk column layout of one `PgDecalTable` row in the `0x400` resident block. Because the
/// engine addresses the block by **computed offsets inside stripped functions** (never by name), the
/// exact stride and field offsets are `// CONFIRM-LIVE:` (bp `FUN_004cb1f0`, read the block).
/// [`DecalRowLayout::candidate`] is a documented decode hypothesis (the recovered 4-column shape:
/// texture handle / size / lifetime / super flag) a live capture confirms or corrects; a loader takes
/// it as a parameter rather than hard-coding it, so correcting the layout is a one-value change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecalRowLayout {
    /// Bytes per row (the array stride within the block).
    pub stride: usize,
    /// Byte offset of the texture-handle `u32` within a row.
    pub texture_off: usize,
    /// Byte offset of the `f32` projection size.
    pub size_off: usize,
    /// Byte offset of the `f32` lifetime (seconds; `<= 0` = permanent).
    pub lifetime_off: usize,
    /// Byte offset of the `u32` super-decal flag (non-zero = `_super`).
    pub super_off: usize,
    /// Number of rows to read from the block.
    pub rows: usize,
}

impl DecalRowLayout {
    /// A documented decode **hypothesis** for the `0x400` `PgDecalTable` block: a `0x40`-byte row
    /// carrying `[texture:u32 @0][size:f32 @4][lifetime:f32 @8][super:u32 @0xc]`, 5 rows (the recovered
    /// category set). `// CONFIRM-LIVE:` this stride/offset set is unproven — the block is accessed by
    /// computed offset, so a live read of `FUN_004cb1f0`'s resident block is what pins it.
    pub fn candidate() -> Self {
        DecalRowLayout {
            stride: 0x40,
            texture_off: 0x0,
            size_off: 0x4,
            lifetime_off: 0x8,
            super_off: 0xc,
            rows: 5,
        }
    }
}

/// The `decaltable` resident singleton — the array of [`DecalDef`] rows keyed by material hash.
///
/// Loadable data + lookup: the engine fills it from the `0x400`-byte resident block; the reimpl fills
/// it from a loader or from [`stock`](DecalTable::stock). Lookup is by row key (material hash) or by a
/// [`DecalType`] handle.
#[derive(Clone, Debug, Default)]
pub struct DecalTable {
    rows: Vec<DecalDef>,
}

impl DecalTable {
    /// An empty table (a loader appends rows).
    pub fn new() -> Self {
        DecalTable { rows: Vec::new() }
    }

    /// The recovered category set seeded with per-category **faithful-look** parameters
    /// ([`DecalDef::for_category`]): distinct size/lifetime per type and the permanent super
    /// `DamageShadow`. `// CONFIRM-LIVE:` the scalars are reimpl look-tuning, not retail numbers — the
    /// category *set* and *shape* are recovered; [`load_resident_block`](Self::load_resident_block)
    /// overwrites the scalars from a live `0x400`-block capture. This makes the projection pass read
    /// correctly per type and stays end-to-end testable without claiming the confirm-live values.
    pub fn stock() -> Self {
        let mut t = DecalTable::new();
        for ty in DecalType::all() {
            t.rows.push(DecalDef::for_category(ty));
        }
        t
    }

    /// Load rows from a captured `0x400` resident `PgDecalTable` block, decoded per `layout`. This is
    /// the **mechanism** the engine uses (`FUN_004cb1f0` allocates the block; the table is read by
    /// computed offset) realized as a data loader: given a live-captured block + the confirmed
    /// [`DecalRowLayout`], it fills the recovered category rows in `PgDecalTable` order. Rows that
    /// would read past the block end are skipped. Returns how many rows were decoded.
    ///
    /// `// CONFIRM-LIVE:` `block` must be a real capture and `layout` must be the confirmed byte
    /// layout — neither is statically recoverable (decal_code_map §1/§6). With
    /// [`DecalRowLayout::candidate`] and a placeholder block this exercises the path; on retail data it
    /// yields the real per-type params.
    pub fn load_resident_block(&mut self, block: &[u8], layout: DecalRowLayout) -> usize {
        let rd_u32 = |o: usize| -> u32 {
            u32::from_le_bytes([block[o], block[o + 1], block[o + 2], block[o + 3]])
        };
        let rd_f32 = |o: usize| -> f32 { f32::from_bits(rd_u32(o)) };
        let cats = DecalType::all();
        let mut n = 0;
        for (i, ty) in cats.iter().enumerate().take(layout.rows) {
            let base = i * layout.stride;
            // Bounds: every field the layout names must fit inside the block.
            let end = base
                + layout
                    .texture_off
                    .max(layout.size_off)
                    .max(layout.lifetime_off)
                    .max(layout.super_off)
                + 4;
            if end > block.len() {
                break;
            }
            self.insert(DecalDef {
                key: ty.hash(),
                texture: rd_u32(base + layout.texture_off),
                normal_map: 0,
                param_map: 0,
                size: rd_f32(base + layout.size_off),
                lifetime: rd_f32(base + layout.lifetime_off),
                super_decal: rd_u32(base + layout.super_off) != 0,
            });
            n += 1;
        }
        n
    }

    /// Append / register a row. If a row with the same key exists it is replaced (a re-load).
    pub fn insert(&mut self, def: DecalDef) {
        if let Some(slot) = self.rows.iter_mut().find(|d| d.key == def.key) {
            *slot = def;
        } else {
            self.rows.push(def);
        }
    }

    /// Look a row up by its material hash (the engine's addressing).
    pub fn get(&self, key: u32) -> Option<&DecalDef> {
        self.rows.iter().find(|d| d.key == key)
    }

    /// Look a row up by a recovered [`DecalType`] handle.
    pub fn get_type(&self, ty: DecalType) -> Option<&DecalDef> {
        self.get(ty.hash())
    }

    /// Number of registered rows.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Iterate the rows in registration order.
    pub fn iter(&self) -> impl Iterator<Item = &DecalDef> {
        self.rows.iter()
    }
}

/// `FUN_008242B0(size)` with `ECX` = `key` over the key array `keys` (`ESI`): the slot of `key`, `None` for the exe's -1.
/// A key of 0 is never found (`0x8242B0`: `test ecx,ecx; je 0x824392`). The probe starts at `key mod size`, walks to the
/// end of the array and wraps to the front, stopping at the key (its slot) or at an empty (0) slot (-1).
pub fn hash_probe(keys: &[u32], size: u32, key: u32) -> Option<usize> {
    if key == 0 || size == 0 {
        return None;
    }
    let start = (key % size) as usize;
    for slot in (start..size as usize).chain(0..start) {
        match keys.get(slot).copied() {
            Some(k) if k == key => return Some(slot),
            Some(0) | None => return None,
            Some(_) => {}
        }
    }
    None
}

/// `[0x00BAA740]`: the vtable the decaltable resource carries after `0x0045DB00` (`0x0045DB32`).
pub const DECALTABLE_RESOURCE_VTABLE: u32 = 0x00BA_A740;
/// `[0x00BAA668]`: the base class's vtable `0x0045DB00` writes first (`0x0045DB00`); the object leaves it as
/// [`DECALTABLE_RESOURCE_VTABLE`].
pub const DECALTABLE_RESOURCE_BASE_VTABLE: u32 = 0x00BA_A668;
/// The decaltable resource's size: `0x004CB1C2` allocates this many bytes.
pub const DECALTABLE_RESOURCE_SIZE: usize = 0x50;
/// `0x0045DB20`: the bits `0x0045DB00` sets in the flags word `+0x16`, beside the two it keeps from the new block's
/// own word ([`DECALTABLE_RESOURCE_KEPT_FLAGS`]).
pub const DECALTABLE_RESOURCE_FLAGS: u16 = 0x1918;
/// `0x0045DB1B`: the bits of the new block's `+0x16` word `0x0045DB00` keeps.
pub const DECALTABLE_RESOURCE_KEPT_FLAGS: u16 = 0x0600;

/// The decaltable resource, the `0x50`-byte object `0x004CB1C0` makes and `0x0045DB00` initialises: the asset key, the
/// flags word and the slots its other virtual methods fill (all zero here). Every field not named is zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecalTableResource {
    /// `+0x04`, `+0x08`: the two words of the key the resource was asked for (`[ecx]`, `[ecx+4]`, `0x0045DB06`..`0x0045DB0E`).
    pub key: [u32; 2],
    /// `+0x16`: `old & 0x600 | 0x1918`; [`DecalTypeClass::resolve`] ORs [`DECALTABLE_RESIDENT_FLAG`] in.
    pub flags: u16,
}

impl DecalTableResource {
    /// `0x0045DB00(this = EAX, key = ECX)`: `old_flags` is the word at `+0x16` of the block it was given (the block's
    /// own allocator state, the only input of the object besides `key`).
    pub fn new(key: [u32; 2], old_flags: u16) -> Self {
        DecalTableResource { key, flags: (old_flags & DECALTABLE_RESOURCE_KEPT_FLAGS) | DECALTABLE_RESOURCE_FLAGS }
    }

    /// `0x004CB1C0(key)`, the type class's create slot (vtable `0x00BB0E90`): the block `0x0084AC20(0x50, 1)` hands out,
    /// initialised by [`DecalTableResource::new`]. The exe also stores the object's address in `[0x01175984]` (`0x0045DB62`):
    /// the caller holds the object here. The block's allocation failure (`0x004CB1E0`, answer 0) is the allocator's, which Rust
    /// does not have.
    pub fn create(key: [u32; 2], old_flags: u16) -> Self {
        DecalTableResource::new(key, old_flags)
    }

    /// The object's `0x50` bytes as the exe lays them out.
    pub fn to_bytes(&self) -> [u8; DECALTABLE_RESOURCE_SIZE] {
        let mut b = [0u8; DECALTABLE_RESOURCE_SIZE];
        b[0..4].copy_from_slice(&DECALTABLE_RESOURCE_VTABLE.to_le_bytes());
        b[4..8].copy_from_slice(&self.key[0].to_le_bytes());
        b[8..12].copy_from_slice(&self.key[1].to_le_bytes());
        b[0x16..0x18].copy_from_slice(&self.flags.to_le_bytes());
        b
    }
}

/// An ASET type class's slot table, the `this` of `0x004CB1F0`: `+0x08` the entry a key that is not in the table gets,
/// `+0x0C` `0x400` entries, `+0x100C` the `0x400` keys they are filed under (probed by [`hash_probe`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecalTypeClass {
    /// `+0x08`.
    pub default: Option<usize>,
    /// `+0x100C`: the keys, 0 for an empty slot.
    pub keys: Vec<u32>,
    /// `+0x0C`: the entry of each slot, an index into the resources the class holds.
    pub slots: Vec<Option<usize>>,
    /// The resources the entries name.
    pub resources: Vec<DecalTableResource>,
}

impl DecalTypeClass {
    /// The slot count of the class's table (`0x004CB20C` pushes it).
    pub const SLOTS: usize = 0x400;

    /// `0x004CB1F0(desc = [esp+4], this = ECX)`: `type_hash` is the descriptor's `+4` word, `key` its `+0` word. A
    /// descriptor of another type answers 0 (`0x004CB23F`). Otherwise the entry of `key`'s slot, the default entry when the
    /// key is not in the table; an empty entry answers 0 (`0x004CB241`). The entry found gets [`DECALTABLE_RESIDENT_FLAG`] in
    /// its flags word (`0x004CB232`). Answers the resource's index in [`DecalTypeClass::resources`].
    pub fn resolve(&mut self, type_hash: u32, key: u32) -> Option<usize> {
        if type_hash != DECALTABLE_TYPE_HASH {
            return None;
        }
        let entry = match hash_probe(&self.keys, Self::SLOTS as u32, key) {
            Some(slot) => self.slots.get(slot).copied().flatten(),
            None => self.default,
        }?;
        self.resources.get_mut(entry)?.flags |= DECALTABLE_RESIDENT_FLAG;
        Some(entry)
    }
}

/// One row of the effect table the exe holds at `DAT_01175984` (`+0x20` rows, 0x20 bytes each): the decal's footprint and
/// name. Fields as the shipped `decaltable` asset stores them after the 4-byte key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectRow {
    /// `+0x00`, `+0x04`: width and height in metres (0.08 for a bullet row, 3.0 for a super row).
    pub width: f32,
    pub height: f32,
    /// `+0x08`: the third size float (0.02 bullet, 0.3 super; `FUN_0049A080` reads it as `row+8`).
    pub depth: f32,
    /// `+0x0C`: the decal name hash (`global_decal_<surface>_<bullet|super>_NN`).
    pub decal: u32,
    /// `+0x10`, `+0x14`, `+0x18`, `+0x1C`: stored as shipped (the second name hash on a super row, the gate byte, the
    /// `0x049A18D6` / `0xCB188C86` pair).
    pub words: [u32; 4],
}

/// The values a mark takes from its effect row ([`EffectTable::mark_row`]). No row word is a lifetime or a fade time, and
/// the constructor reads none; a mark goes when the list's limits trim it (`0x004996D0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkRow {
    /// The material's textures 0 and 1 (`0x0084EAB0`): the row's `+0x0C` and `+0x14`.
    pub textures: [u32; 2],
    /// Mark `+0x510`: the row's `+0x08`.
    pub depth: f32,
    /// Mark `+0x514`: 1.0 when the row has a second texture, else 0.0.
    pub second: f32,
    /// Mark `+0x540`: the row's `+0x04`.
    pub height: f32,
}

/// The `decaltable` asset (type `0x3B0AABF8`) as the exe's resident effect table holds it: `INFO` is `{u16 1, u16 count}` and
/// `DECL` holds records of `{u32 key, EffectRow}` (0x24 bytes), the first `count` used (the shipped `DECL` carries one
/// zero record more); the resource's load `0x0045DBB0` places each record of a key other than 0 in an open-addressed set of
/// [`effect_set_size`] slots (`0x0045DDE0`), and a lookup answers the row of the key's slot.
#[derive(Clone, Debug, Default)]
pub struct EffectTable {
    size: u32,
    keys: Vec<u32>,
    rows: Vec<Option<EffectRow>>,
}

const EFFECT_RECORD: usize = 0x24;

/// `0x0045DC63`..`0x0045DCAA`: the slots of the set of `count` records, `1 << n` with `n` the truncation of
/// `(f32)ln(2·count) / (f32)ln(2) + 0.5` (the base is `[0x00BEAB60]` = 2.0).
pub fn effect_set_size(count: i16) -> u32 {
    let ln = |x: f64| x.ln() as f32;
    let n = ln(f64::from((2 * i32::from(count)) as f32)) / ln(2.0) + 0.5;
    1u32.wrapping_shl(cvttss2si(n) as u32)
}

impl EffectTable {
    /// Read a `decaltable` UCFX container.
    pub fn parse(container: &[u8]) -> Result<Self, String> {
        use mercs2_formats::ucfx::{read_ucfx_rows, UCFX_MARKER_OFFSET};
        let rows = read_ucfx_rows(container)?;
        let data_area = container.get(4..8).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize).ok_or("decaltable: short container")?;
        let decl = rows.iter().find(|r| &r.tag == b"DECL").ok_or("decaltable: no DECL row")?;
        if decl.rel_off == UCFX_MARKER_OFFSET {
            return Err("decaltable: DECL has no body".into());
        }
        let start = data_area + decl.rel_off as usize;
        let body = container.get(start..start + decl.size as usize).ok_or("decaltable: DECL exceeds the container")?;
        let info = rows.iter().find(|r| &r.tag == b"INFO").ok_or("decaltable: no INFO row")?;
        let istart = data_area + info.rel_off as usize;
        let ib = container.get(istart..istart + 4).ok_or("decaltable: short INFO")?;
        // `0x0045DC53`..`0x0045DC5D`: the count is a signed 16-bit word.
        let count = i16::from_le_bytes([ib[2], ib[3]]);
        let words =|rec: &[u8], k: usize| u32::from_le_bytes([rec[4 * k], rec[4 * k + 1], rec[4 * k + 2], rec[4 * k + 3]]);
        let size = effect_set_size(count);
        let mut t = EffectTable { size, keys: vec![0; size as usize], rows: vec![None; size as usize] };
        for i in 0..count.max(0) as usize {
            let rec = body.get(i * EFFECT_RECORD..(i + 1) * EFFECT_RECORD).ok_or_else(|| format!("decaltable: record {i} exceeds DECL"))?;
            let key = words(rec, 0);
            // `0x0045DD80`: a record of key 0 is read and not inserted.
            if key == 0 {
                continue;
            }
            let row= EffectRow {
                width: f32::from_bits(words(rec, 1)),
                height: f32::from_bits(words(rec, 2)),
                depth: f32::from_bits(words(rec, 3)),
                decal: words(rec, 4),
                words: [words(rec, 5), words(rec, 6), words(rec, 7), words(rec, 8)],
            };
            let start = (key % size) as usize;
            let slot = (start..size as usize).chain(0..start).find(|&s| t.keys[s] == 0).ok_or("decaltable: more records than slots")?;
            t.keys[slot] = key;
            t.rows[slot] = Some(row);
        }
        Ok(t)
    }

    /// The row of `key` (`FUN_008242B0` on the table's key array); `None` is the exe's -1, where it takes the table's inline
    /// default row, which carries no decal.
    pub fn row(&self, key: u32) -> Option<&EffectRow> {
        hash_probe(&self.keys, self.size, key).and_then(|s| self.rows[s].as_ref())
    }

    /// What the mark's constructor `0x0049A080` takes from the row of `key` (`0x0049A198`..`0x0049A2EC`). `None` for key
    /// 0 or a key the table does not hold, where the exe reads through a null row: its callers ask only for keys the table
    /// holds.
    pub fn mark_row(&self, key: u32) -> Option<MarkRow> {
        self.row(key).map(|r| MarkRow {
            textures: [r.decal, r.words[1]],
            depth: r.depth,
            second: if r.words[1] == 0 { 0.0 } else { 1.0 },
            height: r.height,
        })
    }

    /// The slot of `key`, as `FUN_008242B0` returns it.
    pub fn slot(&self, key: u32) -> Option<usize> {
        hash_probe(&self.keys, self.size, key)
    }

    /// Every row the table holds.
    pub fn rows(&self) -> impl Iterator<Item = &EffectRow> {
        self.rows.iter().flatten()
    }
}

/// A decal matrix (`0x00DF6B20` or `0x00DF6B44`): the body of a `materialparam` table of type 5 or 6 (`FUN_00633710`):
/// `n_rows` surface keys, `n_cols` DamageKeys, then `n_rows * n_cols` cells of five dwords, row-major.
#[derive(Clone, Debug, Default)]
pub struct DecalMatrix {
    n_rows: u32,
    n_cols: u32,
    row_keys: Vec<u32>,
    col_keys: Vec<u32>,
    cells: Vec<[u32; 5]>,
}

impl DecalMatrix {
    /// `FUN_00633710`: store the counts, then read the keys and cells from `body`.
    pub fn parse(n_rows: u32, n_cols: u32, body: &[u8]) -> Result<Self, String> {
        let (r, c) = (n_rows as usize, n_cols as usize);
        let need = 4 * (r + c + 5 * r * c);
        if body.len() < need {
            return Err(format!("decal matrix {n_rows} x {n_cols}: body is {} bytes, needs {need}", body.len()));
        }
        let mut w = body.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let row_keys: Vec<u32> = w.by_ref().take(r).collect();
        let col_keys: Vec<u32> = w.by_ref().take(c).collect();
        let cells = (0..r * c).map(|_| [(); 5].map(|_| w.next().unwrap_or(0))).collect();
        Ok(DecalMatrix { n_rows, n_cols, row_keys, col_keys, cells })
    }

    /// Every cell, row-major.
    pub fn cells(&self) -> &[[u32; 5]] {
        &self.cells
    }

    /// `FUN_00633690`: the cell of (`surface`, `damage_key`). A key not found is index 0 on its axis. `None` when either
    /// count is 0 (the callers' gate `cmp [esi+8],0 / cmp [esi+4],0` at `0x497ECF`).
    pub fn cell(&self, surface: u32, damage_key: u32) -> Option<[u32; 5]> {
        if self.n_rows == 0 || self.n_cols == 0 {
            return None;
        }
        let row = self.row_keys.iter().position(|&k| k == surface).unwrap_or(0);
        let col = self.col_keys.iter().position(|&k| k == damage_key).unwrap_or(0);
        self.cells.get(row * self.n_cols as usize + col).copied()
    }
}

/// The effect table E (`0x017BBD50`): the body of the `materialparam` table of type 2 (`FUN_006328E0`): `n_rows` target keys,
/// `n_cols` DamageKeys, then `n_rows * n_cols` cells of two dwords, row-major (HANDOVER_IMPACT_17R section 1.5: 30 x 16, the
/// cell's first dword a worldentity template's name hash, the second always 0). Reader 6 (`0x62E990`) looks it up through
/// `0x6B8D50`.
#[derive(Clone, Debug, Default)]
pub struct ParticleMatrix {
    n_rows: u32,
    n_cols: u32,
    row_keys: Vec<u32>,
    col_keys: Vec<u32>,
    cells: Vec<[u32; 2]>,
}

impl ParticleMatrix {
    /// Store the counts, then read the keys and cells from `body`.
    pub fn parse(n_rows: u32, n_cols: u32, body: &[u8]) -> Result<Self, String> {
        let (r, c) = (n_rows as usize, n_cols as usize);
        let need = 4 * (r + c + 2 * r * c);
        if body.len() < need {
            return Err(format!("effect table {n_rows} x {n_cols}: body is {} bytes, needs {need}", body.len()));
        }
        let mut w = body.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let row_keys: Vec<u32> = w.by_ref().take(r).collect();
        let col_keys: Vec<u32> = w.by_ref().take(c).collect();
        let cells = (0..r * c).map(|_| [(); 2].map(|_| w.next().unwrap_or(0))).collect();
        Ok(ParticleMatrix { n_rows, n_cols, row_keys, col_keys, cells })
    }

    /// `0x6B8D50`: the cell of (`row_key`, `damage_key`). A key not found is index 0 on its axis. `None` when either count is
    /// 0 (reader 6's gate on `[0x17BBD58]` and `[0x17BBD54]`, `0x62EC34`..`0x62EC44`).
    pub fn cell(&self, row_key: u32, damage_key: u32) -> Option<[u32; 2]> {
        if self.n_rows == 0 || self.n_cols == 0 {
            return None;
        }
        let row = self.row_keys.iter().position(|&k| k == row_key).unwrap_or(0);
        let col = self.col_keys.iter().position(|&k| k == damage_key).unwrap_or(0);
        self.cells.get(row * self.n_cols as usize + col).copied()
    }

    /// Every cell's template word, once each, without 0.
    pub fn words(&self) -> std::collections::BTreeSet<u32> {
        self.cells.iter().map(|c| c[0]).filter(|&w| w != 0).collect()
    }

    pub fn row_keys(&self) -> &[u32] {
        &self.row_keys
    }

    pub fn col_keys(&self) -> &[u32] {
        &self.col_keys
    }
}

/// `FUN_0049718B` `0x497EE4`–`0x497F59`: the effect row of a hit on `surface` by `damage_key`. The cell's first dword is the
/// effect key; 0 (the `any` column, and every cell without a mark) or a key the table does not hold has no row.
pub fn effect_for<'a>(matrix: &DecalMatrix, table: &'a EffectTable, surface: u32, damage_key: u32) -> Option<&'a EffectRow> {
    let cell = matrix.cell(surface, damage_key)?;
    if cell[0] == 0 {
        return None;
    }
    table.row(cell[0])
}

/// The decaltable resource's load and the mark constructor's read of a row against the exe's own bytes
/// (`tests/fn_vectors/<va>.vec`).
#[cfg(test)]
mod fn_vectors_decal_fit {
    use super::{EffectRow, EffectTable};
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
        }
        v
    }

    fn word(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes(b[o..o + 4].try_into().expect("four bytes"))
    }

    fn row(b: &[u8], at: usize) -> EffectRow {
        let w = |k: usize| word(b, at + 4 * k);
        EffectRow {
            width: f32::from_bits(w(0)),
            height: f32::from_bits(w(1)),
            depth: f32::from_bits(w(2)),
            decal: w(3),
            words: [w(4), w(5), w(6), w(7)],
        }
    }

    fn row_bytes(r: Option<&EffectRow>) -> Vec<u8> {
        let Some(r) = r else { return vec![0; 0x20] };
        [r.width.to_bits(), r.height.to_bits(), r.depth.to_bits(), r.decal].into_iter().chain(r.words).flat_map(u32::to_le_bytes).collect()
    }

    /// `0x0045DBB0(this, _, container, _, _)`: the container goes to [`EffectTable::parse`]. The set's size (`+0x18`),
    /// its keys (`+0x24`) and its rows (`+0x20`), cleared slots included, are compared with what the exe left, and the
    /// count of records put in (`+0x1C`) with the slots in use. The resource's other words are not the set.
    #[test]
    fn fn_0045dbb0_decaltable_load() {
        let v = load(include_str!("../tests/fn_vectors/0045dbb0.vec"), "0x0045dbb0");
        /// The address of the bump allocator's first block.
        const HEAP: u32 = 0x0C00_0000;
        for c in &v.cases {
            let table = EffectTable::parse(&c.inputs[2]).unwrap_or_else(|e| panic!("case {}: {e}", c.index));
            let (this, heap) = (&c.outputs[0], &c.outputs[1]);
            assert_eq!(table.size, word(this, 0x18), "case {} the set's size", c.index);
            let used = table.keys.iter().filter(|&&k| k != 0).count();
            assert_eq!(used as u32, word(this, 0x1C), "case {} the records put in", c.index);
            let (rows, keys) = ((word(this, 0x20) - HEAP) as usize, (word(this, 0x24) - HEAP) as usize);
            for s in 0..table.size as usize {
                assert_eq!(table.keys[s], word(heap, keys + 4 * s), "case {} key of slot {s}", c.index);
                assert_eq!(row_bytes(table.rows[s].as_ref()), heap[rows + 0x20 * s..rows + 0x20 * s + 0x20], "case {} row of slot {s}", c.index);
            }
        }
    }

    /// `0x0049A080(mark, key, _, _)`: what [`EffectTable::mark_row`] gives against the two `0x84EAB0` calls (texture and
    /// slot) and the mark's `+0x510`, `+0x514` and `+0x540`. The rest of the mark is the object's own set-up.
    #[test]
    fn fn_0049a080_mark_reads_its_row() {
        let v = load(include_str!("../tests/fn_vectors/0049a080.vec"), "0x0049a080");
        for (n, c) in v.cases.iter().enumerate() {
            let (keys, rows) = (&c.inputs[2], &c.inputs[3]);
            let table = EffectTable {
                size: 8,
                keys: (0..8).map(|s| word(keys, 4 * s)).collect(),
                rows: (0..8).map(|s| (word(keys, 4 * s) != 0).then(|| row(rows, 0x20 * s))).collect(),
            };
            let key = word(&c.inputs[5], 0);
            let got = table.mark_row(key).unwrap_or_else(|| panic!("case {}: no row of key {key}", c.index));
            let mark = &c.outputs[0];
            assert_eq!(got.depth.to_bits(), word(mark, 0x510), "case {} +0x510", c.index);
            assert_eq!(got.second.to_bits(), word(mark, 0x514), "case {} +0x514", c.index);
            assert_eq!(got.height.to_bits(), word(mark, 0x540), "case {} +0x540", c.index);
            textures(&v, n, c, got.textures);
        }
    }

    fn textures(v: &Vectors, n: usize, c: &Case, want: [u32; 2]) {
        let calls = v.calls(n, 1).expect("calls");
        let asked: Vec<(u32, u32)> = calls
            .iter()
            .filter(|k| k.stub == "texture")
            .map(|k| {
                let arg = |name: &str| k.args.iter().find(|a| a.name == name).expect("a declared argument").word;
                (arg("slot"), arg("hash"))
            })
            .collect();
        assert_eq!(asked, [(0, want[0]), (1, want[1])], "case {} the textures bound", c.index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Control: the probe starts at `key mod size`, wraps, stops at an empty slot and never finds key 0. A linear scan of
    /// the array would answer slot 0 for the second key.
    #[test]
    fn hash_probe_walks_from_the_key_slot_and_wraps() {
        let keys = [0x2C, 0, 0, 0, 0x04, 0x84, 0x44, 0x24];
        assert_eq!(hash_probe(&keys, 8, 0x04), Some(4));
        assert_eq!(hash_probe(&keys, 8, 0x44), Some(6), "start 4, then 5, then 6");
        assert_eq!(hash_probe(&keys, 8, 0x2C), Some(0), "start 4, 5, 6, 7 are other keys: the walk wraps to 0");
        assert_eq!(hash_probe(&keys, 8, 0x3C), None, "the wrap meets 0x2C then the empty slot 1");
        assert_eq!(hash_probe(&keys, 8, 0), None);
        let full = [3, 5, 7, 9];
        assert_eq!(hash_probe(&full, 4, 11), None, "a full ring without the key ends");
        assert_eq!(hash_probe(&full, 4, 9), Some(3));
    }

    /// Control: a cell is (row, column) of its own keys, an unknown key is index 0, an empty matrix answers nothing.
    #[test]
    fn decal_matrix_cell_by_keys_and_index_zero_default() {
        let w = |v: &[u32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let body = w(&[10, 20, 1, 2, 3, 0, 0, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let m = DecalMatrix::parse(2, 3, &body).unwrap();
        assert_eq!(m.cell(10, 2).map(|c| c[0]), Some(7));
        assert_eq!(m.cell(20, 1).map(|c| c[0]), Some(8));
        assert_eq!(m.cell(20, 2).map(|c| c[0]), Some(9));
        assert_eq!(m.cell(20, 3).map(|c| c[0]), Some(0), "the second row's third cell");
        assert_eq!(m.cell(99, 99).map(|c| c[0]), Some(0), "unknown row 0 and column 0 is cell 0");
        assert_eq!(DecalMatrix::default().cell(1, 1), None);
        assert!(DecalMatrix::parse(2, 3, &body[..20]).is_err());
    }

    #[test]
    fn recovered_type_hash_constant() {
        assert_eq!(DECALTABLE_TYPE_HASH, 0x3B0A_ABF8);
        assert_eq!(DECALTABLE_RESIDENT_ALLOC, 0x400);
        assert_eq!(DECALTABLE_RESIDENT_FLAG, 0x4000);
    }

    #[test]
    fn stock_table_has_the_recovered_category_set() {
        let t = DecalTable::stock();
        assert_eq!(t.len(), 5);
        for ty in DecalType::all() {
            assert!(t.get_type(ty).is_some(), "{ty:?} row must be present");
        }
    }

    #[test]
    fn lookup_by_material_hash_matches_type_hash() {
        let t = DecalTable::stock();
        // The engine addresses a row by pandemic_hash_m2 of the material name.
        let key = pandemic_hash_m2("scorch");
        assert_eq!(DecalType::Scorch.hash(), key);
        assert_eq!(t.get(key).unwrap().key, key);
    }

    #[test]
    fn distinct_categories_have_distinct_keys() {
        let keys: std::collections::HashSet<u32> = DecalType::all().iter().map(|t| t.hash()).collect();
        assert_eq!(keys.len(), 5, "each category hashes to a distinct row key");
    }

    #[test]
    fn damage_shadow_is_a_super_decal() {
        let t = DecalTable::stock();
        assert!(t.get_type(DecalType::DamageShadow).unwrap().super_decal);
        assert!(!t.get_type(DecalType::BulletHole).unwrap().super_decal);
    }

    #[test]
    fn for_category_has_distinct_faithful_shapes() {
        // Recovered *shape* invariants (not the confirm-live scalars): scorch is the broadest of the
        // fading decals, tire tracks the shortest-lived, and the damage shadow is permanent + super.
        let scorch = DecalDef::for_category(DecalType::Scorch);
        let tire = DecalDef::for_category(DecalType::TireTrack);
        let bullet = DecalDef::for_category(DecalType::BulletHole);
        let shadow = DecalDef::for_category(DecalType::DamageShadow);
        assert!(scorch.size > bullet.size, "scorch broader than a bullet hole");
        assert!(tire.lifetime < scorch.lifetime, "tire track shorter-lived than scorch");
        assert!(shadow.lifetime <= 0.0 && shadow.super_decal, "damage shadow permanent + super");
        assert!(!bullet.super_decal);
    }

    #[test]
    fn load_resident_block_decodes_rows_per_layout() {
        // Build a synthetic 0x400 block in the candidate layout and confirm the loader overwrites the
        // stock scalars from it (the mechanism; retail numbers stay confirm-live).
        let layout = DecalRowLayout::candidate();
        let mut block = vec![0u8; DECALTABLE_RESIDENT_ALLOC];
        for (i, _ty) in DecalType::all().iter().enumerate() {
            let base = i * layout.stride;
            let tex = 0x1000_0000u32 + i as u32;
            let size = 0.5 + i as f32; // distinct per row
            let life = 10.0 + i as f32;
            block[base..base + 4].copy_from_slice(&tex.to_le_bytes());
            block[base + 4..base + 8].copy_from_slice(&size.to_le_bytes());
            block[base + 8..base + 12].copy_from_slice(&life.to_le_bytes());
            block[base + 12..base + 16].copy_from_slice(&((i as u32) & 1).to_le_bytes());
        }
        let mut t = DecalTable::stock();
        let n = t.load_resident_block(&block, layout);
        assert_eq!(n, 5, "all recovered rows decoded");
        let bullet = t.get_type(DecalType::BulletHole).unwrap();
        assert_eq!(bullet.texture, 0x1000_0000);
        assert_eq!(bullet.size, 0.5);
        assert_eq!(bullet.lifetime, 10.0);
        // row 1 (Blood) had super flag bit set.
        assert!(t.get_type(DecalType::Blood).unwrap().super_decal);
    }

    #[test]
    fn insert_replaces_same_key() {
        let mut t = DecalTable::new();
        let key = DecalType::Blood.hash();
        t.insert(DecalDef { size: 2.0, ..DecalDef::placeholder(key) });
        t.insert(DecalDef { size: 5.0, ..DecalDef::placeholder(key) });
        assert_eq!(t.len(), 1, "same key replaces, not appends");
        assert_eq!(t.get(key).unwrap().size, 5.0);
    }
}
