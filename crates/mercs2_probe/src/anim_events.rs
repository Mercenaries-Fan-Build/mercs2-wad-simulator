//! `anim-events` — print the `evnt` list of named clips: per event its time, name and category, and the
//! `pandemic_hash_m2` of each (the values the clip-event queue carries, `ClipEvent.b` the name and `.a` the category).
//! Clips are named by their `0xHASH` (ASET rows of clip names are not cracked).

use mercs2_engine::game_world::clip_event_list;
use mercs2_engine::wad;
use mercs2_formats::hash::pandemic_hash_m2;

pub fn anim_events(wadpath: &str, clips: &[u32]) -> Result<(), String> {
    let mut w = wad::open(wadpath)?;
    for &c in clips {
        let events = clip_event_list(&mut w, c)?;
        println!("clip 0x{c:08X}: {} events", events.len());
        for (i, e) in events.iter().enumerate() {
            println!(
                "  [{i}] t={:7.4}  name {:?} (0x{:08X})  category {:?} (0x{:08X})",
                e.time,
                e.name,
                pandemic_hash_m2(&e.name),
                e.category,
                pandemic_hash_m2(&e.category)
            );
        }
    }
    Ok(())
}
