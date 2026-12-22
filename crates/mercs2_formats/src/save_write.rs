//! Mercenaries 2 (PC) `.profile` save-game **writer** — the inverse of
//! [`crate::save::parse`].
//!
//! Reconstructs the fixed **13,404-byte** container: a little-endian packed
//! header, the zlib Lua payload at `0x468`, and a correct `ProfileHash` at
//! `0x00`. Mirrors the engine save pipeline mapped in
//! [`docs/reverse_engineer/save_serialize_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/save_serialize_code_map.md): the `SaveData` handler
//! `FUN_005a4520` → zlib codec `FUN_0075b070`, sourced from the profile/economy singleton
//! `[0x1176054]+0x470`; `FUN_00874150` is the resource find it uses to read the level's `InitialSaveData`
//! asset (type word `+0x14` of 2 or 4), whose content `0x5A4632` then drops (a copy of length 0).
//!
//! # ProfileHash — DERIVED (grounded against the retail oracle)
//!
//! The `@0x00` integrity word (previously flagged confirm-live / "not reversed")
//! is **CRC-32/BZIP2** computed over the file bytes `[4:]`:
//!
//! | parameter | value |
//! |-----------|-------|
//! | polynomial | `0x04C11DB7` |
//! | init | `0xFFFFFFFF` |
//! | refin / refout | **false** (non-reflected / MSB-first) |
//! | xorout | `0xFFFFFFFF` |
//! | covered range | `[4:]` (13,400 bytes) |
//!
//! Verified **byte-exact against all 8 retail `.profile` files**, vendored at
//! `fixtures/saves` (e.g. `auto_6A447BF8` → `0xCA2F06BE`). Matching eight
//! independent 32-bit values makes a coincidental fit ~`2^-256`, so this is a
//! conclusive derivation. The tests check it on every run against the committed
//! fixtures.
//!
//! The earlier "not crc32" ruling in `SAVE_FORMAT.md` tested only the
//! **reflected** CRC-32/ISO-HDLC (zlib) model. The **non-reflected** variant is
//! the match — consistent with the engine's big-endian Xbox-360 heritage: the
//! in-memory `SaveData` blob is serialized network/BE order (`ntohl`,
//! `FUN_005a4520`), so its integrity CRC is likewise the MSB-first form.

use crate::save::{self, Profile};
use std::io::Write;

/// Byte offset of the zlib payload (re-exported for convenience).
pub use crate::save::ZLIB_OFFSET;

/// Bytes available for the zlib payload + padding in the fixed-size file.
pub const PAYLOAD_CAPACITY: usize = save::PROFILE_SIZE - save::ZLIB_OFFSET;

/// The engine's blob header right before the zlib stream: three **big-endian** u32s — version
/// (`1`), the compressed length, the decompressed length (all 8 vendored fixtures). The engine
/// inflates by these lengths; a payload that doesn't match them loads as no save at all (the
/// game hands Lua a nil save and starts a new game).
pub const OFF_BLOB_VERSION: usize = 0x45C;
pub const OFF_BLOB_COMPRESSED_LEN: usize = 0x460;
pub const OFF_BLOB_LUA_LEN: usize = 0x464;

/// The `ProfileHash` integrity checksum: **CRC-32/BZIP2** (poly `0x04C11DB7`,
/// init/xorout `0xFFFFFFFF`, non-reflected). Feed the file bytes **`[4:]`**.
///
/// Derived and verified byte-exact against every retail save (see module docs).
///
/// ```
/// use mercs2_formats::save_write::profile_hash;
/// // CRC-32/BZIP2 of the ASCII string "123456789" is the model's check value.
/// assert_eq!(profile_hash(b"123456789"), 0xFC891918);
/// ```
pub fn profile_hash(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= u32::from(b) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04C1_1DB7
            } else {
                crc << 1
            };
        }
    }
    crc ^ 0xFFFF_FFFF
}

fn wr_u32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
fn wr_u16(b: &mut [u8], off: usize, v: u16) {
    b[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

/// Re-stamp every grounded header field of `p` into `buf` at its known offset.
///
/// `flags_0x4c` is written first (u32 `@0x4C`) so the hero byte `@0x4D` and the
/// upgrade byte `@0x4E` and the costume byte `@0x4F` overwrite it — preserving the read-side layering where
/// `character_index` is byte +1 of the `flags_0x4c` dword.
fn stamp_header(buf: &mut [u8], p: &Profile) {
    wr_u32(buf, save::OFF_VERSION, p.version);
    wr_u32(buf, save::OFF_DATA_SIZE, p.data_size);
    wr_u32(buf, save::OFF_UNK_0C, p.unknown_0x0c);
    wr_u32(buf, save::OFF_UNK_10, p.unknown_0x10);
    wr_u32(buf, save::OFF_PLAY_TIME, p.play_time_seconds);
    wr_u32(buf, save::OFF_CASH, p.cash);
    wr_u32(buf, save::OFF_FUEL, p.fuel);
    wr_u32(buf, save::OFF_UNK_20, p.unknown_0x20);
    wr_u32(buf, save::OFF_TIMESTAMP, p.timestamp);

    // Active contract: NUL-padded ASCII in a fixed 16-byte field.
    let field = &mut buf[save::OFF_CONTRACT..save::OFF_CONTRACT + save::CONTRACT_LEN];
    field.fill(0);
    let bytes = p.active_contract().as_bytes();
    let n = bytes.len().min(save::CONTRACT_LEN);
    field[..n].copy_from_slice(&bytes[..n]);

    wr_u32(buf, save::OFF_FLAGS_4C, p.flags_0x4c);
    buf[save::OFF_CHARACTER] = p.character_index;
    buf[save::OFF_UPGRADE] = p.upgrade_index;
    buf[save::OFF_COSTUME] = p.costume_index;
    buf[save::OFF_UNLOCKED_COSTUMES] = p.unlocked_costumes;
    buf[save::OFF_UNK_24B] = p.unknown_0x24b;
    wr_u16(buf, save::OFF_FUEL_CAP, p.fuel_capacity);

    // Save name: UTF-16LE + NUL terminator (only up to the terminator is written,
    // so trailing bytes of the original slot region are preserved).
    let mut off = save::OFF_SAVE_NAME;
    for u in p.save_name().encode_utf16() {
        if off + 2 > buf.len() {
            break;
        }
        wr_u16(buf, off, u);
        off += 2;
    }
    if off + 2 <= buf.len() {
        wr_u16(buf, off, 0);
    }
}

/// Stamp `data_size = len-4` (`@0x08`) and the `ProfileHash` (`@0x00`) over the
/// final bytes. Must run last, after every other mutation.
fn finalize(buf: &mut [u8]) {
    let ds = (buf.len() as u32).wrapping_sub(4);
    wr_u32(buf, save::OFF_DATA_SIZE, ds);
    let hash = profile_hash(&buf[4..]);
    wr_u32(buf, save::OFF_CHECKSUM, hash);
}

/// Serialize a [`Profile`] back to its 13,404-byte on-disk form.
///
/// Starts from the profile's retained raw buffer (so all unknown/constant header
/// bytes, the `0x462..0x467` pre-zlib bytes, and the exact original zlib stream +
/// padding are preserved), re-stamps every grounded header field from the struct,
/// then recomputes `data_size` and the `ProfileHash`.
///
/// **Round-trips byte-exact** for an unmodified [`parse`](crate::save::parse):
/// `write_profile(&parse(bytes)) == bytes`, including a valid hash. Mutating a
/// public field of `p` and re-writing produces a loadable save with a correct
/// integrity hash (the retail exe's `hasCorruptedSave` check will accept it).
pub fn write_profile(p: &Profile) -> Vec<u8> {
    let mut out = p.raw_bytes().to_vec();
    stamp_header(&mut out, p);
    finalize(&mut out);
    out
}

/// Replace the compressed Lua payload of `p` with a freshly zlib-deflated
/// `return { … }` blob (`lua_source` = the Lua table text, including its
/// `return ` prefix — exactly what [`Profile::decompress_lua`] yields).
///
/// The compressed stream is written at `0x468`, its compressed and decompressed
/// lengths into the blob header ([`OFF_BLOB_COMPRESSED_LEN`], [`OFF_BLOB_LUA_LEN`]),
/// and the remainder of the fixed-size file is zero-padded. Errors if the
/// compressed result does not fit [`PAYLOAD_CAPACITY`].
///
/// After calling this, use [`write_profile`] to emit the file with an updated
/// header + hash. Note this changes the on-disk bytes, so the result no longer
/// round-trips byte-exact against the original (a new, valid save is produced).
pub fn set_lua_payload(p: &mut Profile, lua_source: &[u8]) -> Result<(), String> {
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(lua_source)
        .map_err(|e| format!("zlib compress failed: {e}"))?;
    let compressed = enc
        .finish()
        .map_err(|e| format!("zlib finish failed: {e}"))?;

    if compressed.len() > PAYLOAD_CAPACITY {
        return Err(format!(
            "compressed payload {} B exceeds capacity {} B (Lua source {} B too large)",
            compressed.len(),
            PAYLOAD_CAPACITY,
            lua_source.len()
        ));
    }

    let raw = p.raw_mut();
    // Zero the whole payload region, then lay the deflate stream at 0x468.
    for b in &mut raw[save::ZLIB_OFFSET..] {
        *b = 0;
    }
    raw[save::ZLIB_OFFSET..save::ZLIB_OFFSET + compressed.len()].copy_from_slice(&compressed);
    raw[OFF_BLOB_COMPRESSED_LEN..OFF_BLOB_COMPRESSED_LEN + 4].copy_from_slice(&(compressed.len() as u32).to_be_bytes());
    raw[OFF_BLOB_LUA_LEN..OFF_BLOB_LUA_LEN + 4].copy_from_slice(&(lua_source.len() as u32).to_be_bytes());
    Ok(())
}

/// The engine's save blob, as `0x5A4250` packs it: `htonl(1)`, `htonl(compressed length)`,
/// `htonl(text length)`, then the zlib stream of the text (`0x75AFE0`; every capture's stream opens
/// `78 DA`, zlib's best level). `None` when the stream does not fit the `0x18000`-byte buffer it is
/// written into.
pub fn pack_save_blob(text: &[u8]) -> Option<Vec<u8>> {
    const COMPRESS_BUFFER: usize = 0x18000;
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    enc.write_all(text).ok()?;
    let stream = enc.finish().ok()?;
    if stream.len() > COMPRESS_BUFFER {
        return None;
    }
    let mut blob = Vec::with_capacity(12 + stream.len());
    blob.extend_from_slice(&1u32.to_be_bytes());
    blob.extend_from_slice(&(stream.len() as u32).to_be_bytes());
    blob.extend_from_slice(&(text.len() as u32).to_be_bytes());
    blob.extend_from_slice(&stream);
    Some(blob)
}

/// The text of a save blob, as `0x5A45D5..0x5A471B` reads it: the version word must be 1, the stream
/// inflates through `0x75B070` and must give exactly the text length the header names. `None`
/// otherwise, which `Pg.LoadGame` answers false.
pub fn unpack_save_blob(blob: &[u8]) -> Option<Vec<u8>> {
    let word = |at: usize| blob.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    if word(0)? != 1 {
        return None;
    }
    let (stream_len, text_len) = (word(4)? as usize, word(8)? as usize);
    let stream = blob.get(12..12 + stream_len)?;
    let mut text = Vec::with_capacity(text_len);
    std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(stream), &mut text).ok()?;
    (text.len() == text_len).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_blob_packs_and_unpacks_with_its_big_endian_header() {
        let text = b"{\n[\"nTimeElapsed\"] = 3.000000,\n}\n";
        let blob = pack_save_blob(text).unwrap();
        assert_eq!(&blob[0..4], &[0, 0, 0, 1]);
        assert_eq!(u32::from_be_bytes(blob[8..12].try_into().unwrap()) as usize, text.len());
        assert_eq!(&blob[12..14], &[0x78, 0xDA]);
        assert_eq!(unpack_save_blob(&blob).as_deref(), Some(&text[..]));
        let mut wrong = blob.clone();
        wrong[3] = 2;
        assert_eq!(unpack_save_blob(&wrong), None, "a version other than 1 is no save");
        let mut short = blob;
        short[11] ^= 1;
        assert_eq!(unpack_save_blob(&short), None, "a text length the stream does not give is no save");
    }
    use crate::save::{parse, PROFILE_SIZE};

    /// The same eight vendored fixtures the reader uses — see `crate::save`'s `ALL_SAVES` and
    /// `fixtures/saves/README.md`.
    ///
    /// The tests check the `ProfileHash` derivation byte-exact against all eight.
    use crate::game_paths::SAVE_FIXTURES as ALL_SAVES;

    /// Load a vendored fixture. Panics if absent: the files are committed, so a missing one is a broken
    /// checkout and must fail loudly rather than skip into a false green.
    fn load(name: &str) -> Vec<u8> {
        let p = crate::game_paths::save_fixtures().join(name);
        std::fs::read(&p).unwrap_or_else(|e| panic!("vendored fixture {}: {e}", p.display()))
    }

    #[test]
    fn crc_bzip2_check_value() {
        // Canonical CRC-32/BZIP2 check value for "123456789".
        assert_eq!(profile_hash(b"123456789"), 0xFC89_1918);
    }

    #[test]
    fn hash_matches_every_retail_save() {
        for name in ALL_SAVES {
            let bytes = load(name);
            let stored = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            assert_eq!(
                profile_hash(&bytes[4..]),
                stored,
                "{name}: derived ProfileHash must equal the stored @0x00 word"
            );
            // And through the Profile API.
            let p = parse(&bytes).unwrap();
            assert!(p.hash_ok(), "{name}: Profile::hash_ok");
            assert_eq!(p.computed_hash(), stored, "{name}: computed_hash");
        }
    }

    #[test]
    fn write_round_trips_byte_exact() {
        for name in ALL_SAVES {
            let orig = load(name);
            let p = parse(&orig).unwrap();
            let out = write_profile(&p);
            assert_eq!(out.len(), PROFILE_SIZE, "{name}: size");
            assert_eq!(
                out, orig,
                "{name}: write_profile(parse(x)) must reproduce x byte-for-byte"
            );
            // read(write(x)) == x for all fields (structural equality).
            let p2 = parse(&out).unwrap();
            assert_eq!(p2.checksum, p.checksum, "{name}: checksum");
            assert_eq!(p2.version, p.version, "{name}: version");
            assert_eq!(p2.data_size, p.data_size, "{name}: data_size");
            assert_eq!(p2.cash, p.cash, "{name}: cash");
            assert_eq!(p2.fuel, p.fuel, "{name}: fuel");
            assert_eq!(p2.timestamp, p.timestamp, "{name}: timestamp");
            assert_eq!(
                p2.active_contract(),
                p.active_contract(),
                "{name}: contract"
            );
            assert_eq!(p2.save_name(), p.save_name(), "{name}: save_name");
            assert_eq!(p2.character_index, p.character_index, "{name}: hero");
            assert_eq!(p2.costume_index, p.costume_index, "{name}: costume");
            assert_eq!(p2.upgrade_index, p.upgrade_index, "{name}: upgrade");
            assert_eq!(p2.fuel_capacity, p.fuel_capacity, "{name}: fuel_cap");
        }
    }

    #[test]
    fn mutated_field_produces_valid_hash() {
        let orig = load("auto_6A447BF8.profile");
        let mut p = parse(&orig).unwrap();
        p.cash = 999_999;
        p.fuel = 4200;
        let out = write_profile(&p);
        // The mutated file has a fresh, self-consistent integrity hash...
        let p2 = parse(&out).unwrap();
        assert_eq!(p2.cash, 999_999);
        assert_eq!(p2.fuel, 4200);
        assert!(p2.hash_ok(), "mutated save must carry a valid ProfileHash");
        // ...and differs from the original (both the hash and the mutated bytes).
        assert_ne!(out, orig);
        assert_ne!(p2.checksum, p.checksum);
    }

    #[test]
    fn set_lua_payload_round_trips_through_inflate() {
        let orig = load("auto_6A447BF8.profile");
        let mut p = parse(&orig).unwrap();
        // Re-deflate the profile's own inflated Lua text back into the container.
        let lua = p.decompress_lua().unwrap();
        set_lua_payload(&mut p, &lua).unwrap();
        let out = write_profile(&p);
        assert_eq!(out.len(), PROFILE_SIZE);
        let p2 = parse(&out).unwrap();
        assert!(p2.hash_ok(), "re-payloaded save must have a valid hash");
        // The inflated Lua is identical, even though the deflate bytes differ.
        assert_eq!(p2.decompress_lua().unwrap(), lua);
        assert_eq!(
            p2.save_state().unwrap().layers,
            p.save_state().unwrap().layers
        );
    }

    fn be_u32(b: &[u8], off: usize) -> u32 {
        u32::from_be_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// Every save the game wrote carries version 1 and the zlib stream's exact compressed and
    /// decompressed lengths, big-endian, right before the stream.
    #[test]
    fn every_retail_save_records_its_payload_lengths() {
        for name in ALL_SAVES {
            let bytes = load(name);
            let mut dec = flate2::Decompress::new(true);
            let mut lua = Vec::with_capacity(1 << 17);
            dec.decompress_vec(&bytes[ZLIB_OFFSET..], &mut lua, flate2::FlushDecompress::Finish).unwrap();
            assert_eq!(be_u32(&bytes, OFF_BLOB_VERSION), 1, "{name}: version");
            assert_eq!(be_u32(&bytes, OFF_BLOB_COMPRESSED_LEN) as u64, dec.total_in(), "{name}: compressed length");
            assert_eq!(be_u32(&bytes, OFF_BLOB_LUA_LEN) as u64, dec.total_out(), "{name}: Lua length");
        }
    }

    /// A new payload records its own lengths; leaving the old ones makes the game load no save.
    #[test]
    fn set_lua_payload_records_the_new_lengths() {
        let orig = load("Chris Jacobs_6A499ED6.profile");
        let mut p = parse(&orig).unwrap();
        let mut lua = p.decompress_lua().unwrap();
        lua.extend_from_slice(b"\n-- grown\n");
        set_lua_payload(&mut p, &lua).unwrap();
        let out = write_profile(&p);
        let mut dec = flate2::Decompress::new(true);
        let mut back = Vec::with_capacity(1 << 17);
        dec.decompress_vec(&out[ZLIB_OFFSET..], &mut back, flate2::FlushDecompress::Finish).unwrap();
        assert_eq!(back, lua);
        assert_eq!(be_u32(&out, OFF_BLOB_VERSION), 1);
        assert_eq!(be_u32(&out, OFF_BLOB_COMPRESSED_LEN) as u64, dec.total_in());
        assert_eq!(be_u32(&out, OFF_BLOB_LUA_LEN) as usize, lua.len());
    }

    #[test]
    fn oversized_payload_is_rejected() {
        let orig = load("auto_6A447BF8.profile");
        let mut p = parse(&orig).unwrap();
        // Genuinely high-entropy data (xorshift32) that will not deflate below the
        // payload capacity, larger than the whole file for good measure.
        let mut s: u32 = 0x1234_5678;
        let huge: Vec<u8> = (0..PROFILE_SIZE * 4)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                s as u8
            })
            .collect();
        assert!(set_lua_payload(&mut p, &huge).is_err());
    }
}
