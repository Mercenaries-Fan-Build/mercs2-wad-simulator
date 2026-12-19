//! The PDA map's per-frame driver `0x60C080`: the Flash widget update runs it after the `topbar` movie advances
//! (`0x61B6CB`), and it places every blip of the store ([`mercs2_ui::PdaMap`]) on the map movie loaded in `_level1` and
//! picks the blip under the map's centre.

use mercs2_gfx::avm::{to_bool, to_number, Player, Value};
use mercs2_ui::{PdaBlip, PdaMap};

use crate::flash::Host;

/// `[+0x1D8]` of the widget the update runs the driver for: `pandemic_hash_m2("topbar")`.
pub const TOPBAR: u32 = 0x2DFF_E719;

/// `[0xBBC7EC]`: world metres to map pixels.
const WORLD_TO_MAP: f32 = 0.25;
/// `[0xB977CC]`: the offset of the point the hover measures from the blip's place.
const POINT_OFFSET: f32 = 15.0;
/// `[0xBEAAD0]`: the squared distance under which a blip is hovered.
const HOVER_SQ: f32 = 225.0;
/// `[0xBEB738]`: the nearest distance the search starts from.
const HOVER_START: f32 = 226.0;
/// `[0xB97EEC]`: `_xscale` to a factor.
const PERCENT: f32 = f32::from_bits(0x3C23_D70A);
/// `[0xBBB99C]`.
const HALF: f32 = 0.5;

/// The clips `0x60C7B0` binds, in the order of `0x17BBA94..0x17BBAAC` (each `GetVariable`'s path and out slot read at
/// `0x60C904..0x60C9CF`; the paths are not in the order of their strings).
const BOUND: [&str; 7] = [
    "_level1.map_mc",
    "_level1.map_mc.insidemap_mc",
    "_level1.icons_mask_mc",
    "_level1.iconsMaster_mc",
    "_level1.iconsStickyMaster_mc",
    "_level1.crosshair_mc",
    "_level1.iconheaderHolder_mc.iconheader_mc",
];
const MAP: usize = 0;
const INSIDE: usize = 1;
const MASK: usize = 2;
const MASTER: usize = 3;
const STICKY: usize = 4;
const HEADER: usize = 6;

fn clip_of(v: &Value) -> Option<usize> {
    match v {
        Value::Clip(id) => Some(*id),
        _ => None,
    }
}

fn store<R>(host: &Host, f: impl FnOnce(&mut PdaMap) -> R) -> R {
    f(host.borrow_mut().widgets().pda_map())
}

/// The language table's expansion of a record's name, as `0x5BC820` stored it.
pub type NameText<'a> = dyn FnMut(&str) -> Result<String, String> + 'a;

/// `0x60C080`. `player` is the movie of the registered widget (`0x17BBA90`), `None` when it holds none.
pub fn drive(host: &Host, player: Option<&mut Player>, name_text: &mut NameText) -> Result<(), String> {
    let (state, widget) = store(host, |m| (m.state, m.widget));
    match state {
        1 => {
            // `0x60C7B0`: no widget unregisters; no movie waits.
            if widget.is_none() {
                store(host, PdaMap::unregister);
                return Ok(());
            }
            let Some(player) = player else { return Ok(()) };
            let mut clips = [None; 7];
            for (slot, path) in clips.iter_mut().zip(BOUND) {
                let v = player.get_variable(path)?;
                if matches!(v, Value::Undefined) {
                    return Ok(());
                }
                *slot = clip_of(&v);
            }
            store(host, |m| {
                m.clips = clips;
                m.state = 2;
            });
            frame(host, player, true, name_text)
        }
        2 => match player {
            Some(player) => frame(host, player, false, name_text),
            // DEPARTURE: retail keeps the movie's pointer (`0x17BBAB4`); here the movie is gone, so the map counts as unbound.
            None => {
                unbind(host);
                Ok(())
            }
        },
        _ => Ok(()),
    }
}

/// `0x60C724`: every record's first clip and lookup are forgotten and the clips are bound again.
fn unbind(host: &Host) {
    store(host, |m| {
        for r in m.records_mut() {
            r.looked_up = false;
            r.clips[0] = None;
        }
        m.state = 1;
    });
}

fn member(player: &mut Player, clip: Option<usize>, name: &str, what: &str) -> Result<Value, String> {
    let clip = clip.ok_or_else(|| format!("0x60C080: the bound {what} is not a clip; retail reads its [+0x64] there"))?;
    player.get_member(&Value::Clip(clip), name)
}

/// State 2 of `0x60C080`.
fn frame(host: &Host, player: &mut Player, first: bool, name_text: &mut NameText) -> Result<(), String> {
    let now = player.get_variable(BOUND[MAP])?;
    let clips = store(host, |m| m.clips);
    if matches!(now, Value::Undefined) || clip_of(&now) != clips[MAP] {
        unbind(host);
        return Ok(());
    }
    let mut read = |slot: usize, name: &str| -> Result<f64, String> { Ok(to_number(&member(player, clips[slot], name, BOUND[slot])?)) };
    let inside = [read(INSIDE, "_x")? as f32, read(INSIDE, "_y")? as f32];
    let xscale = read(MAP, "_xscale")?;
    read(MAP, "_yscale")?;
    let map_at = [read(MAP, "_x")? as f32, read(MAP, "_y")? as f32];
    let window = [read(MASK, "_x")?, read(MASK, "_y")?, read(MASK, "_width")?, read(MASK, "_height")?];
    let header = to_bool(&member(player, clips[HEADER], "_visible", BOUND[HEADER])?);
    // x87 at 53 bits (`0x60C513..0x60C62C`): every sum is rounded to f32 only where it is stored.
    let scale = (xscale * PERCENT as f64) as f32;
    let x0 = window[0] as f32;
    let x1 = (window[2] + x0 as f64) as f32;
    let y0 = window[1] as f32;
    let bottom = window[3] + y0 as f64;
    let cursor = [((x1 as f64 + x0 as f64) * HALF as f64) as f32, ((y0 as f64 + bottom) * HALF as f64) as f32];
    let now = mercs2_ui::PdaMapFrame { inside, scale: [scale; 2], map: map_at, cursor, x_range: [x0, x1], y_range: [y0, bottom as f32], header_visible: header };
    if store(host, |m| std::mem::replace(&mut m.frame, now)) != now {
        println!("[pda map] frame {now:?}");
    }
    if first {
        // `0x60C780` (body `0x3120000`).
        let n = store(host, |m| m.records().len());
        for i in 0..n {
            look_up(host, player, i, name_text)?;
        }
    }
    hover(host, player, name_text)
}

/// `0x60B910`: the record's clips by its name in the two masters; the record is then looked up and shown.
fn look_up(host: &Host, player: &mut Player, index: usize, name_text: &mut NameText) -> Result<(), String> {
    let (clips, name, at) = match store(host, |m| m.records().get(index).map(|r| (m.clips, r.name.clone(), [r.x, r.z]))) {
        Some(found) => found,
        None => return Ok(()),
    };
    let (Some(master), Some(sticky)) = (clips[MASTER], clips[STICKY]) else { return Ok(()) };
    let name = name_text(&name)?;
    let a = clip_of(&player.get_member(&Value::Clip(master), &name)?);
    let b = clip_of(&player.get_member(&Value::Clip(sticky), &name)?);
    println!("[pda map] record {index} {name:?} at {at:?}: clips {a:?} {b:?}");
    store(host, |m| {
        if let Some(r) = m.records_mut().get_mut(index) {
            r.clips = [a, b];
            r.looked_up = true;
            r.shown = true;
        }
    });
    Ok(())
}

/// `0x60B4B0`: the flag, then `_visible` on the record's clip in `iconsStickyMaster_mc` and then on the other.
fn set_shown(player: &mut Player, r: &mut PdaBlip, shown: bool) -> Result<(), String> {
    r.shown = shown;
    for clip in [r.clips[1], r.clips[0]].into_iter().flatten() {
        player.set_member(&Value::Clip(clip), "_visible", Value::Bool(shown))?;
    }
    Ok(())
}

/// `0x60B590`: the record's place on the map, in f32 as the exe's SSE does it.
fn place(host: &Host, player: &mut Player, index: usize) -> Result<(), String> {
    let Some((mut r, f)) = store(host, |m| Some((m.records().get(index)?.clone(), m.frame))) else { return Ok(()) };
    let x = f.map[0] - (r.x * WORLD_TO_MAP - f.inside[0]) * f.scale[0];
    let y = f.map[1] - (r.z * WORLD_TO_MAP - f.inside[1]) * f.scale[1];
    r.stage = [x + POINT_OFFSET, y - POINT_OFFSET];
    let (mut px, mut py, mut shown) = (x, y, true);
    if r.sticky {
        if f.x_range[0] > x {
            px = f.x_range[0];
        } else if x > f.x_range[1] {
            px = f.x_range[1];
        }
        if f.y_range[0] > y {
            py = f.y_range[0];
        } else if y > f.y_range[1] {
            py = f.y_range[1];
        }
    } else {
        if f.x_range[0] > x || x > f.x_range[1] {
            shown = false;
        }
        if f.y_range[0] > y || y > f.y_range[1] {
            shown = false;
        }
    }
    if r.clips.iter().any(Option::is_some) {
        if shown {
            if !r.shown {
                set_shown(player, &mut r, true)?;
            }
            for clip in r.clips.into_iter().flatten() {
                let target = Value::Clip(clip);
                player.set_member(&target, "_x", Value::Number(px as f64))?;
                player.set_member(&target, "_y", Value::Number(py as f64))?;
                player.set_member(&target, "_rotation", Value::Number(r.rotation as f64))?;
            }
        } else if r.shown {
            set_shown(player, &mut r, false)?;
        }
    }
    store(host, |m| {
        if let Some(slot) = m.records_mut().get_mut(index) {
            slot.stage = r.stage;
            slot.shown = r.shown;
        }
    });
    Ok(())
}

/// The engine's `Invoke` of `_level1.*` through the funnel `0x61C550`: only when the movie has the function.
fn call(player: &mut Player, path: &str, args: &[Value]) -> Result<(), String> {
    if player.available(path)? {
        player.invoke(path, args)?;
    }
    Ok(())
}

/// `0x60BA20`: each record is looked up when it is not, and placed; the nearest hoverable one within 15 pixels of the
/// map's middle is hovered (`_level1.updateHit(name, index)`, then `_level1.iconHeader()`), and a hover with none near
/// is cleared (`_level1.clearHit()`).
fn hover(host: &Host, player: &mut Player, name_text: &mut NameText) -> Result<(), String> {
    let mut best = HOVER_START;
    let mut found: Option<usize> = None;
    let mut i = 0;
    while let Some(looked_up) = store(host, |m| m.records().get(i).map(|r| r.looked_up)) {
        if !looked_up {
            look_up(host, player, i, name_text)?;
        }
        place(host, player, i)?;
        let near = store(host, |m| {
            let r = &m.records()[i];
            let (dx, dy) = (r.stage[0] - m.frame.cursor[0], r.stage[1] - m.frame.cursor[1]);
            r.hoverable.then_some(dx * dx + dy * dy)
        });
        if let Some(d) = near {
            if HOVER_SQ > d && best > d {
                best = d;
                found = Some(i);
            }
        }
        i += 1;
    }
    let (hovered, count) = store(host, |m| (m.hovered, m.records().len()));
    match found {
        Some(n) if n as i32 == hovered => {}
        Some(n) => {
            let name = store(host, |m| m.records()[n].name.clone());
            call(player, "_level1.updateHit", &[Value::Str(name_text(&name)?.into()), Value::Number(n as f64)])?;
            if hovered >= 0 {
                if (hovered as usize) < count {
                    look_up(host, player, hovered as usize, name_text)?;
                } else {
                    println!("[pda map] 0x60BC11: the hovered index {hovered} is past the {count} records; retail reads the stale slot (retail defect)");
                }
            }
            store(host, |m| m.hovered = n as i32);
            look_up(host, player, n, name_text)?;
            place(host, player, n)?;
            call(player, "_level1.iconHeader", &[])?;
        }
        None if hovered >= 0 && (hovered as usize) < count => {
            call(player, "_level1.clearHit", &[])?;
            look_up(host, player, hovered as usize, name_text)?;
            place(host, player, hovered as usize)?;
            store(host, |m| m.hovered = -1);
        }
        None => {}
    }
    Ok(())
}
