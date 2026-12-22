//! The save blob of `0x5A4250` (pack) and `0x5A4520` (unpack), tested against the eight saves the game wrote
//! (`fixtures/saves`): the exe's `ntohl` import (`[0xB0555C]`) has no model in the harness, so neither function runs
//! there; the rules below are read from the exe's instructions (cited per test) and the fixtures are its output.
//! Compressed bytes are not compared: the exe's zlib `compress` (`0x75AFE0`) and the port's flate2 differ.

use mercs2_formats::game_paths::{save_fixtures, SAVE_FIXTURES};
use mercs2_formats::save::ZLIB_OFFSET;
use mercs2_formats::save_write::{pack_save_blob, unpack_save_blob, OFF_BLOB_VERSION};

fn blob_of(name: &str) -> Vec<u8> {
    let path = save_fixtures().join(name);
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("vendored fixture {}: {e}", path.display()));
    let clen = u32::from_be_bytes(bytes[OFF_BLOB_VERSION + 4..OFF_BLOB_VERSION + 8].try_into().unwrap()) as usize;
    bytes[OFF_BLOB_VERSION..ZLIB_OFFSET + clen].to_vec()
}

fn be(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}

/// `0x5A4250`: the blob is `ntohl(1)`, `ntohl(compressed length)`, `ntohl(text length)` (`0x5A4303..0x5A430C`; the
/// stores `0x5A4332` / `0x5A4337` and `0x5A4377` / `0x5A4380`), then the `compress` stream (`0x5A433F` / `0x5A438E`).
/// Every save the exe wrote has that shape; the port's pack gives the same three words and a stream that inflates to
/// the text.
#[test]
fn fn_005a4250_blob_is_three_big_endian_words_and_the_stream() {
    for name in SAVE_FIXTURES {
        let exe_blob = blob_of(name);
        let text = unpack_save_blob(&exe_blob).unwrap_or_else(|| panic!("{name}: the exe's own blob unpacks"));
        assert_eq!(be(&exe_blob, 0), 1, "{name}: exe version word");
        assert_eq!(be(&exe_blob, 4) as usize, exe_blob.len() - 12, "{name}: exe compressed length");
        assert_eq!(be(&exe_blob, 8) as usize, text.len(), "{name}: exe text length");
        let ours = pack_save_blob(&text).unwrap_or_else(|| panic!("{name}: pack"));
        assert_eq!(be(&ours, 0), 1, "{name}: version word");
        assert_eq!(be(&ours, 4) as usize, ours.len() - 12, "{name}: compressed length");
        assert_eq!(be(&ours, 8) as usize, text.len(), "{name}: text length");
        assert_eq!(&ours[12..14], &exe_blob[12..14], "{name}: the stream's zlib header");
        assert_eq!(unpack_save_blob(&ours).as_deref(), Some(&text[..]), "{name}: round trip");
    }
}

/// `0x5A4250` compresses into a `0x18000`-byte buffer (`0x5A425B`, the length passed to `0x75AFE0` at `0x5A42DE`); a
/// nonzero return ends the save with false (`0x5A42EA`). Text whose stream cannot fit gives no blob.
#[test]
fn fn_005a4250_a_stream_beyond_0x18000_bytes_is_no_blob() {
    let mut s: u32 = 0x1234_5678;
    let mut noise = |n: usize| -> Vec<u8> {
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                s as u8
            })
            .collect()
    };
    assert!(pack_save_blob(&noise(0x18000)).is_none(), "0x18000 bytes of noise do not fit");
    let fits = pack_save_blob(&noise(0x17000)).expect("0x17000 bytes of noise fit");
    assert!(fits.len() - 12 <= 0x18000);
    assert_eq!(be(&fits, 4) as usize, fits.len() - 12);
}

/// `0x5A4520` (`0x5A45D5..0x5A471B`): the version word `ntohl([src])` must be 1 (`0x5A45F1`), the compressed length
/// and text length follow, `0x75B070` inflates `[src+0xC..]` into a `text length` buffer and must return 0 with the
/// length unchanged (`0x5A4710`, `0x5A4718`). Anything else leaves the load false (`0x5A4808`, `0x5A480D`).
#[test]
fn fn_005a4520_unpack_accepts_only_version_1_and_the_exact_text_length() {
    for name in SAVE_FIXTURES {
        let blob = blob_of(name);
        let text = unpack_save_blob(&blob).unwrap_or_else(|| panic!("{name}: unpack"));
        assert_eq!(text.len(), be(&blob, 8) as usize, "{name}");

        for version in [0u32, 2, 0x0100_0000, u32::MAX] {
            let mut b = blob.clone();
            b[0..4].copy_from_slice(&version.to_be_bytes());
            assert_eq!(unpack_save_blob(&b), None, "{name}: version {version:#x}");
        }
        for text_len in [be(&blob, 8) - 1, be(&blob, 8) + 1, 0] {
            let mut b = blob.clone();
            b[8..12].copy_from_slice(&text_len.to_be_bytes());
            assert_eq!(unpack_save_blob(&b), None, "{name}: text length {text_len}");
        }
        let mut cut = blob.clone();
        cut.truncate(blob.len() - 1);
        assert_eq!(unpack_save_blob(&cut), None, "{name}: stream shorter than its length word");
        assert_eq!(unpack_save_blob(&blob[..11]), None, "{name}: no room for the header");
    }
}
