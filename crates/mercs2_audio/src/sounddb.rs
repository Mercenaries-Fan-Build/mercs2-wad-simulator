//! The sound database (`sounddb`) — the cue-name → `(soundbank, cue index)` routing catalog, plus the
//! category tree the global catalog carries.
//!
//! **Oracle:** `PalGlobalTable::sounddb parser` **`FUN_00835b80`** (audio_code_map.md §3.5, §0). The
//! parser tests `*param_1 == '\x1d'` — the `'\x1d'` node tag cross-verified on two builds
//! (`PalEngine.cpp` `FUN_828ce9b8`) — and binary-searches its GUID table (`FUN_0083c570`). The chain:
//! `Sound.AddPgAsset(pkg,"sounddb")` → `FUN_006025d0` (type `0xE5273C14`) → `FUN_00607c50` → this
//! parser (into `PalGlobalTable DAT_011763fc`), and `Sound.LoadSoundBank` re-requests the per-bank
//! sounddb block.
//!
//! ## Layout (measured on every sounddb in retail `vz.wad`, `English.wad` and `shell.wad`)
//!
//! ```text
//! +0x00  u32  table version 0x1D
//! +0x04  u32  bank hash (m2 of the bank name; m2("mercs2globals") for the global catalog)
//! +0x08  u16  cue entry count
//! +0x0A  u16  category entry count
//! +0x0C  u32  parameter count
//! +0x10  u32  cue table offset (0x1C)
//! +0x14  u32  category table offset (= 0x1C + 12 × cue count)
//! +0x18  u32  parameter table offset (= category table + 8 × category count); the body ends at
//!             parameter table + 4 × parameter count
//! cue table       {u32 cue guid, u32 soundbank hash, u32 cue index}, strictly ascending by guid
//! category table  {u32 category hash, u32 parent category hash (0 at the root)}, ascending by hash
//! parameter table u32 parameter-name hashes
//! ```
//!
//! A **per-bank** sounddb carries cue entries only: one per cue of the soundbank of the same name,
//! each third field the index of that cue IN THE SOUNDBANK (`sounddb guid == soundbank cue[index]
//! guid` for all 76 per-bank tables in `vz.wad`). It is not a wave index: the wave is reached through
//! the cue's group ([`crate::soundbank`]). The **global** `Mercs2Globals` sounddb carries no cues, the
//! 19-entry category tree and 2 parameter hashes.
//!
//! There is no priority / category / gain / distance in a cue entry; [`CueEntry`] keeps those as
//! play-time fields with defaults so the mixer/spatial path is unchanged, and only the three routing
//! fields are read from disk.

use crate::le::{put_u16, put_u32, u16_at, u32_at};

/// The `'\x1d'` node/version tag — cross-verified on PC (`FUN_00835b80`) and Xbox (`PalEngine.cpp`).
pub const SOUNDDB_TAG: u8 = 0x1D;

/// The largest table `FindCue` binary-searches (`FUN_00835a70`, `cmp word [esi+8], 0x400; jbe` at
/// `0x00835AE3`); a table with more cues is looked up in the hash index built for it at load
/// (`FUN_0083c670`).
pub const FINDCUE_BINARY_MAX: usize = 0x400;

/// m2 name-hash of the `sounddb` asset type (audio_code_map.md §7).
pub const ASSET_TYPE_SOUNDDB: u32 = 0xE527_3C14;

/// A cue-routing record. The three disk fields (`guid`, `bank_hash`, `cue_index`) route a cue name to
/// a soundbank cue; the rest are play-time parameters with defaults. The on-disk record is those 12
/// bytes and nothing else, so it carries no looping, positional or streamed flag: a sound instance is
/// positional when its group's `+0x14` byte is set (`FUN_00837830`, `0x008378A9`), its wave loops by
/// its group's `+0x2C` count, and a wave streams when its wavebank is a streamed one (`+0x0A`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CueEntry {
    /// Cue name-hash (`Sound.CueSound("name")` hashes the name to this).
    pub guid: u32,
    /// The `soundbank` (hash `0x9F8BCA10`) holding the cue. Retail names each bank's soundbank,
    /// wavebank and sounddb alike, so this is also the bank name hash.
    pub bank_hash: u32,
    /// Index of the cue in that soundbank's cue table.
    pub cue_index: u32,
    /// Steal priority 0..255 — higher wins voice contention. Not in the record; defaults to 128.
    pub priority: u8,
    /// Category id (sfx/vo/music/…). Not in the record; defaults to 0 (sfx).
    pub category: u8,
    /// Default linear gain (0..1) before category/attenuation. Defaults to 1.0.
    pub default_gain: f32,
    /// 3D attenuation: full volume within `min_dist` (0 = default).
    pub min_dist: f32,
    /// 3D attenuation: silent beyond `max_dist` (0 = default).
    pub max_dist: f32,
}

impl CueEntry {
    /// A routing entry with play-time defaults (the shape [`SoundDb::parse`] produces).
    pub fn routed(guid: u32, bank_hash: u32, cue_index: u32) -> CueEntry {
        CueEntry {
            guid,
            bank_hash,
            cue_index,
            priority: 128,
            category: 0,
            default_gain: 1.0,
            min_dist: 0.0,
            max_dist: 0.0,
        }
    }
}

/// One node of the category tree the global catalog carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CategoryEntry {
    /// The category's hash (m2 of its name).
    pub category: u32,
    /// The parent category's hash; 0 at the root.
    pub parent: u32,
}

/// Parse and serialize failures. Each is a hard error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SoundDbError {
    /// Buffer too short to even hold the fixed header.
    Truncated,
    /// First byte was not the `'\x1d'` version tag — not a sounddb block (or wrong endian/build).
    BadTag(u8),
    /// First byte was the tag but the whole `u32` version was not 0x1D.
    BadVersion(u32),
    /// The declared tables run past the end of the buffer.
    TableOutOfBounds,
    /// A table offset, or the body length, is not where the contiguous layout puts it.
    BadLayout { field: &'static str, found: u32, expected: u32 },
    /// The cue entries are not strictly ascending by guid (the engine binary-searches them).
    UnsortedCues { index: usize },
    /// The category entries are not strictly ascending by hash.
    UnsortedCategories { index: usize },
    /// More entries than a count field holds.
    TooMany { what: &'static str, count: usize },
    /// A catalog of several tables has no single on-disk form.
    NotOneTable { tables: usize },
}

impl std::fmt::Display for SoundDbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SoundDbError::Truncated => write!(f, "sounddb: buffer too short for header"),
            SoundDbError::BadTag(b) => write!(f, "sounddb: bad version tag 0x{b:02x} (expected 0x1D)"),
            SoundDbError::BadVersion(v) => write!(f, "sounddb: version 0x{v:X}, expected 0x1D"),
            SoundDbError::TableOutOfBounds => write!(f, "sounddb: declared table exceeds buffer"),
            SoundDbError::BadLayout { field, found, expected } => write!(
                f,
                "sounddb: {field} = 0x{found:X}, the contiguous layout puts it at 0x{expected:X}"
            ),
            SoundDbError::UnsortedCues { index } => {
                write!(f, "sounddb: cue entry {index} is not above its predecessor's guid")
            }
            SoundDbError::UnsortedCategories { index } => {
                write!(f, "sounddb: category entry {index} is not above its predecessor's hash")
            }
            SoundDbError::TooMany { what, count } => {
                write!(f, "sounddb: {count} {what} exceed the count field")
            }
            SoundDbError::NotOneTable { tables } => {
                write!(f, "sounddb: a catalog of {tables} tables has no single on-disk form")
            }
        }
    }
}

impl std::error::Error for SoundDbError {}

/// Header size; also the cue table offset.
pub const HEADER_SIZE: usize = 0x1C;
/// Per-cue record stride.
pub const CUE_STRIDE: usize = 12;
/// Per-category record stride.
pub const CATEGORY_STRIDE: usize = 8;

/// The hash index `FUN_0083c670` builds at load for a table of more than [`FINDCUE_BINARY_MAX`] cues:
/// `2^bitlen(2 * count)` slots, open addressing with linear probing from `guid & (slots - 1)`, an
/// empty slot holding key 0, each key's slot also holding the cue's index in the table (a `u16`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[doc(hidden)]
pub struct HashIndex {
    keys: Vec<u32>,
    cue: Vec<u16>,
}

impl HashIndex {
    /// The index from its slot words: `keys` (the guid or 0 per slot) and `cue` (the cue index per slot), as the exe's
    /// object holds them (`+0x0` count, `+0x8` values, `+0xC` keys; see `FUN_0083c760`).
    #[doc(hidden)]
    pub fn from_slots(keys: Vec<u32>, cue: Vec<u16>) -> HashIndex {
        assert_eq!(keys.len(), cue.len(), "one cue index per slot");
        HashIndex { keys, cue }
    }

    /// `FUN_0083c670` `0x0083C686..0x0083C746`: every cue, in table order, into the first empty slot of
    /// its probe sequence (no duplicate check; a cue whose guid is 0 leaves its slot looking empty). The two
    /// zeroed arrays (`FUN_0083c7c0`, called at `0x0083C6EA`: `slots` key words by `rep stosd`, `2 × slots` cue
    /// bytes by `memset`) are the zeroed `Vec`s below.
    fn build(entries: &[CueEntry]) -> HashIndex {
        let slots = 1usize << (u32::BITS - (2 * entries.len() as u32).leading_zeros());
        let mut keys = vec![0u32; slots];
        let mut cue = vec![0u16; slots];
        let mask = slots - 1;
        for (i, e) in entries.iter().enumerate() {
            let mut at = e.guid as usize & mask;
            while keys[at] != 0 {
                at = (at + 1) & mask;
            }
            keys[at] = e.guid;
            cue[at] = i as u16;
        }
        HashIndex { keys, cue }
    }

    /// `FUN_0083c760`: the cue index stored for `guid`; none for guid 0 or an empty slot reached first.
    #[doc(hidden)]
    pub fn find(&self, guid: u32) -> Option<u16> {
        // The exe's count at `+0x0` is signed and `JG`: a count of zero or less finds nothing.
        if guid == 0 || self.keys.is_empty() {
            return None;
        }
        let mask = self.keys.len() - 1;
        let mut at = guid as usize & mask;
        loop {
            match self.keys[at] {
                0 => return None,
                k if k == guid => return Some(self.cue[at]),
                _ => at = (at + 1) & mask,
            }
        }
    }
}

/// One loaded table inside a [`SoundDb`]: the parser (`FUN_00835b80`) links each table it loads, whole,
/// after the tables loaded before it (`FUN_00835A70` walks them in that order).
#[derive(Clone, Debug, PartialEq, Eq)]
struct TableSpan {
    /// The table's `+0x04` bank hash.
    self_hash: u32,
    /// Its cues are `cues[start..end]`.
    start: usize,
    end: usize,
    /// Present when the table holds more than [`FINDCUE_BINARY_MAX`] cues.
    index: Option<HashIndex>,
}

impl TableSpan {
    fn new(self_hash: u32, start: usize, entries: &[CueEntry]) -> TableSpan {
        assert!(
            entries.len() <= usize::from(u16::MAX),
            "a sounddb table holds at most 0xFFFF cues (the count at +0x08 is a u16), got {}",
            entries.len()
        );
        let index = (entries.len() > FINDCUE_BINARY_MAX).then(|| HashIndex::build(entries));
        TableSpan { self_hash, start, end: start + entries.len(), index }
    }

    /// `FUN_00835A70` for one table: a table of at most 0x400 cues is binary-searched
    /// (`FUN_0083c610`), a larger one is looked up in its hash index (`FUN_0083c760`).
    fn find(&self, table: &[CueEntry], guid: u32) -> Option<usize> {
        match &self.index {
            Some(index) => index.find(guid).map(usize::from),
            None => binary_search(table, guid),
        }
    }
}

/// `FUN_0083c610`: the exe's binary search over a table's cues by guid (unsigned compare, middle =
/// `lo + (hi - lo) / 2`, `hi` starting at `count - 1`).
#[doc(hidden)]
pub fn binary_search(table: &[CueEntry], guid: u32) -> Option<usize> {
    let mut lo: i32 = 0;
    let mut hi: i32 = table.len() as i32 - 1;
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let key = table[mid as usize].guid;
        if guid > key {
            lo = mid + 1;
        } else if guid < key {
            hi = mid - 1;
        } else {
            return Some(mid as usize);
        }
    }
    None
}

/// `FUN_0083c5c0`: the exe's binary search over a table's parameter-name hashes (the table at `+0x18` of
/// the table object, `u32` hashes ascending, unsigned compare; the count is the `u16` at `+0x0C`, so only
/// the low 16 bits of the parameter count are searched). The middle is `lo + (hi - lo) / 2` with `hi`
/// starting at `count - 1`. Returns the index (`AX`), or `None` where the exe leaves `AX = 0xFFFF`.
#[doc(hidden)]
pub fn param_search(params: &[u32], hash: u32) -> Option<u16> {
    let count = params.len() as u16;
    let searched = &params[..usize::from(count)];
    let mut lo: i32 = 0;
    let mut hi: i32 = i32::from(count) - 1;
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let key = searched[mid as usize];
        if hash > key {
            lo = mid + 1;
        } else if hash < key {
            hi = mid - 1;
        } else {
            return Some(mid as u16);
        }
    }
    None
}

/// The parsed sound database: one table as it sits on disk, or the catalog the parser builds in
/// memory — every loaded table, whole and in load order (`PalGlobalTable`, audio_code_map.md §11.2).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SoundDb {
    /// Format/node version (`0x1D` in every shipped build).
    pub version: u8,
    /// The bank/package hash this block belongs to (`+0x04`).
    pub self_hash: u32,
    /// The cue-routing entries of every table, tables in load order, each in record order. Changing
    /// this directly desynchronises it from its table list: use [`merge`](Self::merge) and
    /// [`remove_table`](Self::remove_table).
    pub cues: Vec<CueEntry>,
    /// The category tree (global catalog only).
    pub categories: Vec<CategoryEntry>,
    /// The parameter-name hashes (global catalog only).
    pub params: Vec<u32>,
    /// The tables `cues` is made of; empty exactly when no table was loaded.
    tables: Vec<TableSpan>,
}

fn rd32(b: &[u8], off: usize) -> Result<u32, SoundDbError> {
    u32_at(b, off).ok_or(SoundDbError::TableOutOfBounds)
}

fn layout(field: &'static str, found: u32, expected: usize) -> Result<(), SoundDbError> {
    if found as usize != expected {
        return Err(SoundDbError::BadLayout { field, found, expected: expected as u32 });
    }
    Ok(())
}

impl SoundDb {
    /// Parse a `sounddb` block (`FUN_00835b80`). Refuses anything outside the measured layout.
    pub fn parse(bytes: &[u8]) -> Result<SoundDb, SoundDbError> {
        if bytes.len() < HEADER_SIZE {
            return Err(SoundDbError::Truncated);
        }
        let tag = bytes[0];
        if tag != SOUNDDB_TAG {
            return Err(SoundDbError::BadTag(tag));
        }
        let version = rd32(bytes, 0x00)?;
        if version != u32::from(SOUNDDB_TAG) {
            return Err(SoundDbError::BadVersion(version));
        }
        let self_hash = rd32(bytes, 0x04)?;
        let n_cues = u16_at(bytes, 0x08).ok_or(SoundDbError::Truncated)? as usize;
        let n_cats = u16_at(bytes, 0x0A).ok_or(SoundDbError::Truncated)? as usize;
        let n_params = rd32(bytes, 0x0C)? as usize;
        let cue_off = HEADER_SIZE;
        let cat_off = cue_off + n_cues * CUE_STRIDE;
        let param_off = cat_off + n_cats * CATEGORY_STRIDE;
        let end = n_params
            .checked_mul(4)
            .and_then(|p| p.checked_add(param_off))
            .ok_or(SoundDbError::TableOutOfBounds)?;
        layout("+0x10 cue table", rd32(bytes, 0x10)?, cue_off)?;
        layout("+0x14 category table", rd32(bytes, 0x14)?, cat_off)?;
        layout("+0x18 parameter table", rd32(bytes, 0x18)?, param_off)?;
        if end > bytes.len() {
            return Err(SoundDbError::TableOutOfBounds);
        }
        if bytes.len() != end {
            return Err(SoundDbError::BadLayout {
                field: "body length",
                found: u32::try_from(bytes.len()).unwrap_or(u32::MAX),
                expected: end as u32,
            });
        }

        let mut cues = Vec::with_capacity(n_cues);
        for i in 0..n_cues {
            let o = cue_off + i * CUE_STRIDE;
            cues.push(CueEntry::routed(rd32(bytes, o)?, rd32(bytes, o + 4)?, rd32(bytes, o + 8)?));
        }
        let mut categories = Vec::with_capacity(n_cats);
        for i in 0..n_cats {
            let o = cat_off + i * CATEGORY_STRIDE;
            categories.push(CategoryEntry { category: rd32(bytes, o)?, parent: rd32(bytes, o + 4)? });
        }
        let params = (0..n_params).map(|i| rd32(bytes, param_off + 4 * i)).collect::<Result<_, _>>()?;
        let db = SoundDb::from_parts(tag, self_hash, cues, categories, params);
        db.check_order()?;
        Ok(db)
    }

    /// One table, loaded: its cues form the catalog's only table.
    pub fn from_parts(
        version: u8,
        self_hash: u32,
        cues: Vec<CueEntry>,
        categories: Vec<CategoryEntry>,
        params: Vec<u32>,
    ) -> SoundDb {
        let tables = vec![TableSpan::new(self_hash, 0, &cues)];
        SoundDb { version, self_hash, cues, categories, params, tables }
    }

    /// The tables of `cues`, checked to cover it exactly.
    fn spans(&self) -> &[TableSpan] {
        let covered = self.tables.last().map_or(0, |t| t.end);
        assert_eq!(
            covered,
            self.cues.len(),
            "sounddb: `cues` holds {} entries but its {} tables cover {covered}; `cues` was changed outside merge/remove_table",
            self.cues.len(),
            self.tables.len()
        );
        &self.tables
    }

    fn check_order(&self) -> Result<(), SoundDbError> {
        for t in self.spans() {
            let table = &self.cues[t.start..t.end];
            if let Some(i) = (1..table.len()).find(|&i| table[i].guid <= table[i - 1].guid) {
                return Err(SoundDbError::UnsortedCues { index: i });
            }
        }
        if let Some(i) = (1..self.categories.len())
            .find(|&i| self.categories[i].category <= self.categories[i - 1].category)
        {
            return Err(SoundDbError::UnsortedCategories { index: i });
        }
        Ok(())
    }

    /// Serialize to the on-disk layout — the exact inverse of [`parse`](Self::parse) for the routing
    /// fields, the category tree and the parameters (the play-time cue fields are not on disk). Refuses
    /// a table the engine could not binary-search (unsorted or duplicate guids).
    pub fn to_bytes(&self) -> Result<Vec<u8>, SoundDbError> {
        if self.version != SOUNDDB_TAG {
            return Err(SoundDbError::BadTag(self.version));
        }
        for (what, count, max) in [
            ("cue entries", self.cues.len(), u16::MAX as usize),
            ("category entries", self.categories.len(), u16::MAX as usize),
            ("parameters", self.params.len(), u32::MAX as usize),
        ] {
            if count > max {
                return Err(SoundDbError::TooMany { what, count });
            }
        }
        if self.spans().len() > 1 {
            return Err(SoundDbError::NotOneTable { tables: self.tables.len() });
        }
        self.check_order()?;
        let cat_off = HEADER_SIZE + self.cues.len() * CUE_STRIDE;
        let param_off = cat_off + self.categories.len() * CATEGORY_STRIDE;
        let end = param_off + 4 * self.params.len();
        let mut b = Vec::with_capacity(end);
        put_u32(&mut b, u32::from(SOUNDDB_TAG));
        put_u32(&mut b, self.self_hash);
        put_u16(&mut b, self.cues.len() as u16);
        put_u16(&mut b, self.categories.len() as u16);
        put_u32(&mut b, self.params.len() as u32);
        put_u32(&mut b, HEADER_SIZE as u32);
        put_u32(&mut b, cat_off as u32);
        put_u32(&mut b, param_off as u32);
        for c in &self.cues {
            put_u32(&mut b, c.guid);
            put_u32(&mut b, c.bank_hash);
            put_u32(&mut b, c.cue_index);
        }
        for c in &self.categories {
            put_u32(&mut b, c.category);
            put_u32(&mut b, c.parent);
        }
        for &p in &self.params {
            put_u32(&mut b, p);
        }
        Ok(b)
    }

    /// `PalGlobalTable::FindCue` (`FUN_00835a70`): the entry whose guid is `guid`. The tables are
    /// walked from the first loaded and the first to hold the guid answers; the guid is compared only
    /// with table entries, never used as an index. A table of at most [`FINDCUE_BINARY_MAX`] cues is
    /// binary-searched, a larger one is looked up in its hash index, which never finds guid 0.
    pub fn find_cue(&self, guid: u32) -> Option<&CueEntry> {
        self.spans().iter().find_map(|t| t.find(&self.cues[t.start..t.end], guid).map(|i| &self.cues[t.start + i]))
    }

    /// Convenience: resolve a cue by its *name* (hashes with the m2 name-hash then [`find_cue`]).
    pub fn find_cue_by_name(&self, name: &str) -> Option<&CueEntry> {
        self.find_cue(mercs2_formats::hash::pandemic_hash_m2(name))
    }

    /// Build a database from routing entries (tests / synthesized blocks).
    pub fn from_cues(version: u8, cues: Vec<CueEntry>) -> SoundDb {
        let self_hash = cues.first().map(|c| c.bank_hash).unwrap_or(0);
        SoundDb::from_parts(version, self_hash, cues, Vec::new(), Vec::new())
    }

    /// Unlink the first loaded table whose bank hash is `self_hash` (`FUN_00835DA0` removes one table's
    /// node); false when no table holds it.
    pub fn remove_table(&mut self, self_hash: u32) -> bool {
        self.spans();
        let Some(at) = self.tables.iter().position(|t| t.self_hash == self_hash) else {
            return false;
        };
        let gone = self.tables.remove(at);
        self.cues.drain(gone.start..gone.end);
        let len = gone.end - gone.start;
        for t in &mut self.tables[at..] {
            t.start -= len;
            t.end -= len;
        }
        true
    }

    /// Link every table of `other` after the tables this catalog holds (the parser `FUN_00835b80`
    /// links each loaded table at the tail, whole, and checks no guid against the tables before it, so
    /// for a guid two tables route the one loaded first answers).
    pub fn merge(&mut self, other: &SoundDb) {
        self.spans();
        for t in other.spans() {
            let table = &other.cues[t.start..t.end];
            self.tables.push(TableSpan { self_hash: t.self_hash, start: self.cues.len(), end: self.cues.len() + table.len(), index: t.index.clone() });
            self.cues.extend_from_slice(table);
        }
        for c in &other.categories {
            if !self.categories.contains(c) {
                self.categories.push(*c);
            }
        }
        for p in &other.params {
            if !self.params.contains(p) {
                self.params.push(*p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wr_u32(b: &mut [u8], o: usize, v: u32) {
        b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// The `veh_support` header + first two entries (from the shipped WAD) must parse to the real
    /// routing: 7 cues, bank hash 0x84701C9A, cue indices in 0..=6.
    #[test]
    fn parses_real_veh_support_header() {
        let mut b = vec![0u8; HEADER_SIZE + 7 * CUE_STRIDE];
        b[0] = 0x1D;
        wr_u32(&mut b, 0x04, 0x8470_1C9A);
        wr_u32(&mut b, 0x08, 7);
        wr_u32(&mut b, 0x10, 0x1C);
        wr_u32(&mut b, 0x14, 0x70);
        wr_u32(&mut b, 0x18, 0x70);
        // entry 0: guid 0x1B2C8599, bank 0x84701C9A, cue 5
        wr_u32(&mut b, 0x1C, 0x1B2C_8599);
        wr_u32(&mut b, 0x20, 0x8470_1C9A);
        wr_u32(&mut b, 0x24, 5);
        // entry 1: guid 0x229D0B74, bank 0x84701C9A, cue 0
        wr_u32(&mut b, 0x28, 0x229D_0B74);
        wr_u32(&mut b, 0x2C, 0x8470_1C9A);
        wr_u32(&mut b, 0x30, 0);
        // entries 2..6: ascending placeholder guids (the table is binary-searched, so sorted).
        for (k, o) in (0x34..0x70).step_by(CUE_STRIDE).enumerate() {
            wr_u32(&mut b, o, 0x3000_0000 + k as u32);
            wr_u32(&mut b, o + 4, 0x8470_1C9A);
            wr_u32(&mut b, o + 8, 1 + k as u32);
        }

        let db = SoundDb::parse(&b).expect("real header parses");
        assert_eq!(db.self_hash, 0x8470_1C9A);
        assert_eq!(db.cues.len(), 7);
        let c0 = db.find_cue(0x1B2C_8599).expect("cue by hash");
        assert_eq!(c0.bank_hash, 0x8470_1C9A);
        assert_eq!(c0.cue_index, 5);
        assert_eq!(db.find_cue(0x229D_0B74).unwrap().cue_index, 0);
        // the guid is compared with entries only: no id indexes the table
        assert!(db.find_cue(0).is_none());
        assert!(db.find_cue(1).is_none());
        assert_eq!(db.to_bytes().expect("encodes"), b, "byte-identical re-encode");
    }

    /// The global catalog's shape: no cues, a category tree and parameter hashes.
    #[test]
    fn global_catalog_shape_round_trips() {
        let db = SoundDb::from_parts(
            SOUNDDB_TAG,
            0x3775_0257,
            vec![],
            vec![
                CategoryEntry { category: 0x6413_FB86, parent: 0 },
                CategoryEntry { category: 0x7674_95E2, parent: 0x6413_FB86 },
                CategoryEntry { category: 0x8EC8_3583, parent: 0x7674_95E2 },
            ],
            vec![0xD11A_DEF6, 0xD913_464B],
        );
        let bytes = db.to_bytes().expect("encodes");
        assert_eq!(bytes.len(), HEADER_SIZE + 3 * CATEGORY_STRIDE + 8);
        assert_eq!(
            &bytes[0x08..0x1C],
            &[0, 0, 3, 0, 2, 0, 0, 0, 0x1C, 0, 0, 0, 0x1C, 0, 0, 0, 0x34, 0, 0, 0]
        );
        assert_eq!(SoundDb::parse(&bytes).expect("parses"), db);
    }

    #[test]
    fn roundtrips_routing_fields() {
        let db = SoundDb::from_cues(
            SOUNDDB_TAG,
            vec![
                CueEntry::routed(0x1111_2222, 0xAABB_CCDD, 3),
                CueEntry::routed(0x3333_4444, 0xAABB_CCDD, 1),
            ],
        );
        let bytes = db.to_bytes().expect("encodes");
        assert_eq!(bytes[0], SOUNDDB_TAG);
        let parsed = SoundDb::parse(&bytes).expect("round-trips");
        assert_eq!(parsed, db);

        let bad = {
            let mut x = bytes.clone();
            x[0] = 0x1C;
            x
        };
        assert!(matches!(SoundDb::parse(&bad), Err(SoundDbError::BadTag(0x1C))));
    }

    #[test]
    fn unsorted_or_misframed_tables_are_refused() {
        let unsorted = SoundDb::from_cues(
            SOUNDDB_TAG,
            vec![CueEntry::routed(0x3333_4444, 1, 0), CueEntry::routed(0x1111_2222, 1, 1)],
        );
        assert_eq!(unsorted.to_bytes(), Err(SoundDbError::UnsortedCues { index: 1 }));

        let good = SoundDb::from_cues(SOUNDDB_TAG, vec![CueEntry::routed(0x1111_2222, 1, 0)])
            .to_bytes()
            .expect("encodes");
        let mut long = good.clone();
        long.extend_from_slice(&[0; 4]);
        assert!(matches!(
            SoundDb::parse(&long),
            Err(SoundDbError::BadLayout { field: "body length", .. })
        ));
        let mut moved = good;
        moved[0x14] = 0x20;
        assert!(matches!(SoundDb::parse(&moved), Err(SoundDbError::BadLayout { .. })));
    }

    #[test]
    fn merge_keeps_first_mapping() {
        let (g1, g2) = (0x1B2C_8599u32, 0x229D_0B74u32);
        let mut a = SoundDb::from_cues(SOUNDDB_TAG, vec![CueEntry::routed(g1, 0xA, 0)]);
        let b = SoundDb::from_cues(
            SOUNDDB_TAG,
            vec![CueEntry::routed(g1, 0xB, 9), CueEntry::routed(g2, 0xB, 1)],
        );
        a.merge(&b);
        assert_eq!(a.cues.len(), 3, "each table is linked whole: no guid is checked against earlier tables");
        assert_eq!(a.find_cue(g1).unwrap().bank_hash, 0xA, "first mapping wins");
        assert_eq!(a.find_cue(g2).unwrap().bank_hash, 0xB);
    }

    /// Cue `i` of a table of `n` cues: guids ascending, spread so probe chains form in the hash path.
    fn table_of(n: u32, bank: u32) -> Vec<CueEntry> {
        (0..n).map(|i| CueEntry::routed(0x0100_0000 + i * 0x1_0001, bank, i)).collect()
    }

    /// The 0x400 / 0x401 boundary of `FUN_00835a70` (`0x00835AE3`): 0x400 cues are binary-searched, 0x401
    /// are looked up in the hash index (the table gets one), and both find every cue and no other guid.
    #[test]
    fn a_table_over_0x400_cues_is_looked_up_in_its_hash_index() {
        for (n, indexed) in [(0x400u32, false), (0x401, true), (0x1000, true)] {
            let db = SoundDb::from_cues(SOUNDDB_TAG, table_of(n, 7));
            assert_eq!(db.tables[0].index.is_some(), indexed, "{n:#x} cues");
            for c in &db.cues {
                assert_eq!(db.find_cue(c.guid), Some(c), "{n:#x} cues: guid {:#x}", c.guid);
            }
            assert!(db.find_cue(0x0100_0000 + 1).is_none());
            assert!(db.find_cue(u32::MAX).is_none());
        }
    }

    /// Hash index layout (`FUN_0083c670`): `2^bitlen(2 * count)` slots, linear probing, 0 = empty.
    #[test]
    fn the_hash_index_has_the_exes_slot_count_and_probing() {
        let n = 0x401usize;
        // Every guid hashes to slot 5 of 4096: the chain runs from slot 5 in table order.
        let entries: Vec<CueEntry> = (0..n).map(|i| CueEntry::routed(5 + (i as u32) * 0x1000, 1, i as u32)).collect();
        let idx = HashIndex::build(&entries);
        assert_eq!(idx.keys.len(), 4096);
        for i in 0..n {
            assert_eq!(idx.keys[5 + i], entries[i].guid);
            assert_eq!(idx.cue[5 + i], i as u16);
        }
        assert_eq!(idx.keys[5 + n], 0);
        assert_eq!(idx.find(entries[n - 1].guid), Some(n as u16 - 1));
        assert_eq!(idx.find(5 + n as u32 * 0x1000), None);
        // 0x7FFF cues need 2^bitlen(0xFFFE) = 0x10000 slots.
        let big = HashIndex::build(&table_of(0x7FFF, 1));
        assert_eq!(big.keys.len(), 0x10000);
    }

    /// Gate: the index the retail game built for the sounddb 0xBB5309D2 (2577 cues, 8192 slots), read
    /// from the new-game capture (object `0x1F759410`: capacity `+0x14`, index buffer `+0x1C`, key
    /// buffer `+0x20`). Every occupied slot of the live key and index buffers is a row of the TSV
    /// (`slot`, `key`, `cue_index`); the table's guids are its keys by cue index, so the table is
    /// rebuilt from the rows and `FUN_0083c670`'s result must match all 8192 live slots.
    #[test]
    fn the_hash_index_matches_the_one_the_retail_game_built() {
        let tsv = include_str!("../tests/data/findcue_hash_index_bb5309d2.tsv");
        let mut rows: Vec<(usize, u32, u16)> = Vec::new();
        for line in tsv.lines().skip(1) {
            let f: Vec<&str> = line.split('\t').collect();
            rows.push((
                f[0].parse().unwrap(),
                u32::from_str_radix(f[1].trim_start_matches("0x"), 16).unwrap(),
                f[2].parse().unwrap(),
            ));
        }
        assert_eq!(rows.len(), 2577);
        let mut by_cue = rows.clone();
        by_cue.sort_by_key(|r| r.2);
        let entries: Vec<CueEntry> =
            by_cue.iter().map(|&(_, key, i)| CueEntry::routed(key, 0xBB53_09D2, u32::from(i))).collect();
        assert!(entries.windows(2).all(|w| w[0].guid < w[1].guid), "the live table is ascending");
        let idx = HashIndex::build(&entries);
        assert_eq!(idx.keys.len(), 8192);
        let mut occupied = 0;
        for slot in 0..idx.keys.len() {
            match rows.iter().find(|r| r.0 == slot) {
                Some(&(_, key, cue)) => {
                    occupied += 1;
                    assert_eq!((idx.keys[slot], idx.cue[slot]), (key, cue), "slot {slot}");
                }
                None => assert_eq!(idx.keys[slot], 0, "slot {slot} is empty in the capture"),
            }
        }
        assert_eq!(occupied, 2577);
        let db = SoundDb::from_cues(SOUNDDB_TAG, entries);
        for c in &db.cues {
            assert_eq!(db.find_cue(c.guid), Some(c));
        }
    }

    /// A guid of 0 is never found through a hash index (`FUN_0083c760` returns at once), though the
    /// same guid is found by the binary search of a small table.
    #[test]
    fn guid_zero_is_found_by_binary_search_only() {
        let mut small = table_of(4, 1);
        small[0].guid = 0;
        assert_eq!(SoundDb::from_cues(SOUNDDB_TAG, small).find_cue(0).map(|c| c.cue_index), Some(0));
        let mut large = table_of(0x401, 1);
        large[0].guid = 0;
        assert!(SoundDb::from_cues(SOUNDDB_TAG, large).find_cue(0).is_none());
    }

    /// The catalog walks its tables in load order, each by its own cue count, and unloads one table.
    #[test]
    fn the_catalog_walks_its_tables_in_load_order() {
        let (small, large) = (SoundDb::from_cues(SOUNDDB_TAG, table_of(3, 0xA)), SoundDb::from_cues(SOUNDDB_TAG, table_of(0x500, 0xB)));
        let mut catalog = SoundDb { version: SOUNDDB_TAG, ..SoundDb::default() };
        catalog.merge(&small);
        catalog.merge(&large);
        assert_eq!(catalog.cues.len(), 3 + 0x500);
        assert_eq!(catalog.tables.iter().map(|t| t.index.is_some()).collect::<Vec<_>>(), [false, true]);
        // cue 1 of both tables carries the same guid: the first table answers.
        assert_eq!(catalog.find_cue(table_of(3, 0)[1].guid).unwrap().bank_hash, 0xA);
        assert_eq!(catalog.find_cue(table_of(0x500, 0)[0x4FF].guid).unwrap().bank_hash, 0xB);
        assert_eq!(catalog.to_bytes(), Err(SoundDbError::NotOneTable { tables: 2 }));
        assert!(catalog.remove_table(0xA));
        assert!(!catalog.remove_table(0xA));
        assert_eq!(catalog.cues.len(), 0x500);
        assert_eq!(catalog.find_cue(table_of(0x500, 0)[0x4FF].guid).unwrap().bank_hash, 0xB);
        assert_eq!(catalog.find_cue(table_of(3, 0)[2].guid).map(|c| c.bank_hash), Some(0xB), "the later table answers once the first is gone");
    }
}
