//! Gate: the `Waves` block of the water vertex shaders (`FUN_00488500`) from the global wave records and the water
//! time equals the 30 vec4 the new-game capture's packet 1331 uploads at c0 (`0x20388CB0`), bit for bit.
//!
//! Table `gate_data/frame/ng_rows.tsv`: the water time `[W + 0xCA0]` of the capture and the constant blocks of the
//! packet, written by `frame_gen.py` from `mercs2_probe dump-read` of the capture.

use mercs2_water::WaveTable;

/// The words of the table row `key`.
pub fn row(key: &str) -> Vec<u32> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/frame/ng_rows.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let line = text
        .lines()
        .find(|l| l.split('\t').next() == Some(key))
        .unwrap_or_else(|| panic!("{}: no row {key:?}", path.display()));
    line.split('\t').nth(1).unwrap_or_else(|| panic!("row {key:?} has no words")).split(' ').map(|w| u32::from_str_radix(w, 16).unwrap_or_else(|e| panic!("{w:?}: {e}"))).collect()
}

#[test]
fn waves_block_equals_the_captured_upload() {
    let time = f32::from_bits(row("time")[0]);
    let want = row("waves");
    assert_eq!(want.len(), 120);
    let got = WaveTable::shared().vs_block(time);
    for (r, vec4) in got.iter().enumerate() {
        for (l, v) in vec4.iter().enumerate() {
            assert_eq!(v.to_bits(), want[4 * r + l], "Waves row {r} lane {l}: got {v:e}");
        }
    }
}
