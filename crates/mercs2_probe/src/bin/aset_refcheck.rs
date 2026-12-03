//! Verify every ASET row's LOD block references resolve inside the WAD's OWN block table, and that
//! each block a chain names holds that asset exactly once ([`mercs2_formats::aset_refcheck`]).
//!
//! Usage: `aset_refcheck <wad> [<wad> ...]`  — exit code 1 if any WAD has a violation.

fn main() {
    let wads: Vec<String> = std::env::args().skip(1).collect();
    if wads.is_empty() {
        eprintln!("usage: aset_refcheck <wad> [<wad> ...]");
        std::process::exit(2);
    }

    let mut any_bad = false;
    for path in &wads {
        let name = std::path::Path::new(path).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| path.clone());
        let r = match mercs2_formats::aset_refcheck::check(std::path::Path::new(path)) {
            Ok(r) => r,
            Err(e) => {
                println!("{e}");
                any_bad = true;
                continue;
            }
        };
        if r.ok() {
            println!("OK   {name}: {} rows / {} blocks — all LOD refs resolve, {} rungs each hold their asset once", r.rows, r.blocks, r.rungs);
        } else if r.dangling.is_empty() {
            any_bad = true;
            println!("FAIL {name}: {} of {} rungs do not hold their asset exactly once", r.unheld.len(), r.rungs);
            for (row, hash, rung, blk, count) in r.unheld.iter().take(12) {
                println!("       row {row}: asset 0x{hash:08X} rung[{rung}] -> block {blk} holds it {count} time(s)");
            }
        } else {
            any_bad = true;
            println!("FAIL {name}: {} rows / {} blocks — {} DANGLING LOD ref(s)", r.rows, r.blocks, r.dangling.len());
            // distinct offending block indices, with how far out of range they are
            let mut seen: Vec<u16> = r.dangling.iter().map(|v| v.3).collect();
            seen.sort_unstable();
            seen.dedup();
            for b in &seen {
                let n = r.dangling.iter().filter(|v| v.3 == *b).count();
                println!("       -> block {b} (table has {}) x{n} row(s)", r.blocks);
            }
            for (row, hash, rung, blk) in r.dangling.iter().take(12) {
                println!("       row {row}: asset 0x{hash:08X} rung[{rung}] -> block {blk}");
            }
        }
    }

    if any_bad {
        std::process::exit(1);
    }
}
