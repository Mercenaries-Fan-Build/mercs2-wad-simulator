//! `Event.Boundary` as the PC v1.0 exe runs it: the parse (`FUN_005F3A40`), the test (`FUN_005F3CE0`, through the
//! runtime wrapper `0x02475570` that the exe's slot `0x02458D34` names), and the fire (`FUN_005F3DF0`).
//!
//! The exe's per-subject containment is `FUN_005F3790` (267 bytes, native). For a region whose shape is a
//! `LineRegion` (its class `0x6310807F`, mode 3 in the flags word) it fetches the subject's position
//! (`FUN_00665AF0`), looks up the region's lineregion record (`0x45F050` → `0x4E92A0`, the class lookup), requires
//! its kind to be 2 or 4 (`FUN_00441810`), and runs the polygon's even-odd test (`FUN_0045EBB0`). The polygon is
//! in XZ: the subject's Y does not enter the answer. [`lineregion_contains`] is that decision.
//!
//! The state machine is [`BoundaryRecord`]: the flags word `W` (the exe's `+0x2E`) and the action (`+0x2C`). The
//! parse seeds it, [`BoundaryRecord::test`] runs once per tick and says whether the handler fires, and
//! [`BoundaryRecord::fire`] gives the handler its arguments. Every step follows the exe's bytes:
//! `handoff/parity/ws-events3/map_events3.md` cites the addresses, and `tests/boundary_sequence_gate.rs` checks every
//! step of the exe's own sequences (`gate_data/boundary_sequence_v10.tsv`, produced by
//! `handoff/parity/ws-events3/gen_boundary_sequence.py` in the notes emulator on the new-game capture).
//!
//! Flag bits of `W` (PC numbering): bit0 inside, bit1 outside, bit2 bStop, bit3 fire pending, bits 4-5 the shape mode
//! (0 none, 3 LineRegion), bit6 any-subject. The sentinel subjects `0xF0000000` / `0xF0000001` set bit6.
//!
//! Not in this module (logged as unported where the feed reaches them, never evaluated):
//! - the bStop subject predicate (`0x5EDEC0`, a SecuROM VM stub; reached only with bStop set);
//! - the mode-0 path after a containment (`0x02475570`'s obfuscated branch, SecuROM code);
//! - the sphere and circle shapes (modes 1 and 2): their radius comes from a number argument this port never gets.

use mercs2_formats::lineregion::LineShape;

/// The any-character sentinel (`Player.GetAnyCharacter`), the subject the exe's list branch walks the roster for.
pub const SENTINEL_ANY: u64 = mercs2_player::ANY_CHARACTER_SENTINEL;
/// The second any-subject sentinel the parse and the wrapper also recognise (`0xF0000001`).
pub const SENTINEL_ANY_ALT: u64 = 0xF000_0001;
/// The roster slots the exe walks: `FUN_006CDAF0(i)` returns 0 for `i > 1`, and `DAT_017C0DD0` is 2 (read from
/// the new-game capture, `gen_boundary_sequence.py`'s run).
pub const ROSTER_SLOTS: u32 = 2;

pub const BIT_INSIDE: u16 = 0x1;
pub const BIT_OUTSIDE: u16 = 0x2;
pub const BIT_BSTOP: u16 = 0x4;
pub const BIT_PENDING: u16 = 0x8;
pub const MODE_MASK: u16 = 0x30;
pub const BIT_ANY: u16 = 0x40;

/// The exe's containment for one subject against a `LineRegion`: `Some(inside)` when the exe writes its inside byte
/// and returns 1, `None` when it returns 0 (the record's kind is neither 2 nor 4, `FUN_00441810`).
///
/// `subject` is the subject's world position, `[x, y, z]` as the object transform holds it. Only X and Z are read.
pub fn lineregion_contains(shape: &LineShape, subject: [f32; 3]) -> Option<bool> {
    if !shape.kind_ok() {
        return None;
    }
    Some(shape.holds(subject[0], subject[2]))
}

/// One player record as `FUN_006CDAF0(i)` gives it: `+0x20` the attached character, joined when `+0x30 != -1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RosterSlot {
    pub character: u64,
    pub joined: bool,
}

/// What the exe's world gives the boundary code. Each method is one exe read, named by its address.
pub trait BoundaryWorld {
    /// `FUN_00665AF0` (GetTransform, guid in EDI): the guid's position, `None` when it has no row (the exe returns 0).
    fn transform(&self, guid: u64) -> Option<[f32; 3]>;
    /// `FUN_006CDAF0(slot)`: the player at roster slot `slot` (`0..ROSTER_SLOTS`), `None` when there is none.
    fn roster_slot(&self, slot: u32) -> Option<RosterSlot>;
    /// The region's `LineRegion` record (the class lookup `0x45F050` for tag `0x6310807F`): `None` when the region
    /// has no record, which the parse reads as mode 0.
    fn region_shape(&self, region: u64) -> Option<LineShape>;
    /// `FUN_005857E0` on the sphere pool `0x17BDA38` for the region's key: the row's first word as the radius. A host with
    /// no pool has no row.
    fn sphere_radius(&self, region: u64) -> Option<f32> {
        unported_once("sphere", region, "0x017BDA38 the sphere pool row lookup (0x5857E0)");
        None
    }
    /// The same on the circle pool `0x17BDC18`.
    fn circle_radius(&self, region: u64) -> Option<f32> {
        unported_once("circle", region, "0x017BDC18 the circle pool row lookup (0x5857E0)");
        None
    }
    /// The same on the line-region pool `0x17BDC68`: the row's first word, which `0x5F3990` keeps at `+0x28` and uses as the
    /// key of the class lookup `0x45F050` ([`BoundaryWorld::region_shape`] is asked with it).
    fn line_region_row(&self, region: u64) -> Option<u32> {
        unported_once("line", region, "0x017BDC68 the line-region pool row lookup (0x5857E0)");
        None
    }
}

/// The `[unported]` line of a [`BoundaryWorld`] default, said once per pool.
fn unported_once(pool: &'static str, region: u64, what: &str) {
    thread_local! { static SAID: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) } }
    if SAID.with(|s| {
        let mut s = s.borrow_mut();
        let new = !s.contains(&pool);
        if new {
            s.push(pool);
        }
        new
    }) {
        println!("[unported] {what}: this host has no pool, so region {region:#x} has no row there");
    }
}

/// The arguments [`BoundaryRecord::fire`] hands the handler, after the registration's own callback arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FireArgs {
    /// The subject pushed as a guid; `None` when the subject is 0 (`0x5F3DF0` pushes nil).
    pub subject: Option<u64>,
    /// The region pushed as a guid; `None` when it is 0.
    pub region: Option<u64>,
    /// `"enter"` when inside, `"exit"` otherwise (`0x5F3DF0`, the bit0 test).
    pub state: &'static str,
}

/// A step the port does not evaluate. The caller logs it once and leaves the registration alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundaryError {
    /// The parse's `Invalid region, region does not exist` (`0x5F3B2C`): the region has no transform.
    InvalidRegion(u64),
    /// A bStop registration reached the subject predicate `0x5EDEC0` (SecuROM VM, not ported).
    BstopPredicateUnported,
    /// The mode-0 branch of the wrapper after a containment (`0x02475570` at `0x02475657`, SecuROM code).
    Mode0Unported,
    /// The sphere or circle shape (mode 1 or 2), which this port does not decode.
    SphereUnported,
}

/// The exe's containment for `guid` (`FUN_005F3790`) under the flags' shape mode: `Ok(Some(inside))` when it writes
/// the inside byte and returns 1, `Ok(None)` when it returns 0 (no transform, no record, or a record of another kind).
fn containment(world: &dyn BoundaryWorld, flags: u16, region: u64, guid: u64) -> Result<Option<bool>, BoundaryError> {
    let Some(pos) = world.transform(guid) else { return Ok(None) };
    match (flags & MODE_MASK) >> 4 {
        0 | 3 => {
            let Some(shape) = world.region_shape(region) else { return Ok(None) };
            Ok(lineregion_contains(&shape, pos))
        }
        _ => Err(BoundaryError::SphereUnported),
    }
}

/// What `FUN_005F3990` decides for a boundary record's region: the shape mode it writes to the record's mode byte and the
/// word it writes to the record's `+0x28`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionShapeChoice {
    /// The mode byte: 1 sphere, 2 circle, 3 a line region whose record is of kind 2 or 4, 0 a line-region row with no such record.
    pub mode: u8,
    /// `+0x28`: the f32 bits of the radius squared (modes 1 and 2), else the line-region row's word.
    pub word_28: u32,
}

/// `FUN_005F3990` (`esi` = the record, `edi` = the mode byte; `al` the answer): the region's key is looked up in the sphere
/// pool, then the circle pool, then the line-region pool (`0x5857E0` each). A sphere or circle row gives the mode 1 or 2 and
/// `+0x28` = radius · radius (`mulss`); a line-region row gives its word at `+0x28` and the mode 3 when the class lookup
/// `0x45F050` of that word finds a record that `0x441810` accepts (kind 2 or 4), else 0. `None` when no pool has the key
/// (`al` 0, nothing written).
pub fn region_shape_choice(world: &dyn BoundaryWorld, region: u64) -> Option<RegionShapeChoice> {
    if let Some(r) = world.sphere_radius(region) {
        return Some(RegionShapeChoice { mode: 1, word_28: (r * r).to_bits() });
    }
    if let Some(r) = world.circle_radius(region) {
        return Some(RegionShapeChoice { mode: 2, word_28: (r * r).to_bits() });
    }
    let word = world.line_region_row(region)?;
    let mode = match world.region_shape(u64::from(word)) {
        Some(shape) if shape.kind_ok() => 3,
        _ => 0,
    };
    Some(RegionShapeChoice { mode, word_28: word })
}

/// The action byte the parse stores (`0x5F3A40` at `0x5F3AFA`): `a` for an action starting with `a`, else the
/// lower-cased second character (`enter` → `n`, `exit` → `x`).
pub fn action_code(action: &str) -> u8 {
    let b = action.as_bytes();
    if b.first() == Some(&b'a') {
        b'a'
    } else {
        b.get(1).copied().unwrap_or(0).to_ascii_lowercase()
    }
}

/// One `Event.Boundary` registration's record (the exe's object, `0x5F3EB0`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundaryRecord {
    /// `+0x24`: the subject guid, or the any-subject sentinel.
    pub subject: u64,
    /// `+0x20`: the region guid.
    pub region: u64,
    /// `+0x2C`: the action byte (`n` enter, `x` exit, `a`).
    pub action: u8,
    /// `+0x2E`: the flags word (see the module doc).
    pub flags: u16,
}

impl BoundaryRecord {
    /// The parse (`0x5F3A40`) for `Event.Create(Event.Boundary, {subject, region, action, bStop}, ...)`: the record's
    /// initial flags, from the exe's own steps.
    ///
    /// - The region must have a transform, else the exe prints `Invalid region, region does not exist` and fails.
    /// - The shape mode is 3 when the region has a LineRegion record of kind 2 or 4, else 0.
    /// - A single subject seeds bit0 with its containment (`0x5F3CB5..0x5F3CD0`: `W = (W & 0xFFFE) | byte`).
    /// - An any-subject walks roster slots `0..ROSTER_SLOTS` (joined only): for `0xF0000000` it stops at the first
    ///   slot whose containment differs from bit0 and takes that answer; for `0xF0000001` it stops at the first slot
    ///   whose containment equals bit0 (`0x5F3C41..0x5F3C9E`, the same stop rules as the wrapper's walk).
    pub fn create(
        world: &dyn BoundaryWorld,
        subject: u64,
        region: u64,
        action: &str,
        bstop: bool,
    ) -> Result<BoundaryRecord, BoundaryError> {
        if world.transform(region).is_none() {
            return Err(BoundaryError::InvalidRegion(region));
        }
        let action = action_code(action);
        let mode: u16 = match world.region_shape(region) {
            Some(shape) if shape.kind_ok() => 3,
            _ => 0,
        };
        let mut flags: u16 = if bstop { BIT_BSTOP } else { 0 };
        flags |= mode << 4;
        let any = subject == SENTINEL_ANY || subject == SENTINEL_ANY_ALT;
        if any {
            flags |= BIT_ANY;
        }
        let mut rec = BoundaryRecord { subject, region, action, flags };
        if !any {
            let inside = containment(world, rec.flags, region, subject)?.unwrap_or(false);
            rec.flags = (rec.flags & !BIT_INSIDE) | u16::from(inside);
            return Ok(rec);
        }
        // The list branch (`0x5F3C01..0x5F3CAD`): bit0 starts as `action == 'x'` and that is the inside byte. A
        // slot's containment that returns 0 leaves the byte as it was (the exe does not test the return here).
        rec.flags = (rec.flags & !BIT_INSIDE) | u16::from(action == b'x');
        let mut byte = rec.flags & BIT_INSIDE != 0;
        for slot in 0..ROSTER_SLOTS {
            let Some(p) = world.roster_slot(slot) else { continue };
            if !p.joined {
                continue;
            }
            if let Some(inside) = containment(world, rec.flags, region, p.character)? {
                byte = inside;
            }
            let bit0 = rec.flags & BIT_INSIDE != 0;
            if subject == SENTINEL_ANY {
                // `0xF0000000` takes the first slot whose answer differs from bit0 (`0x5F3C41..0x5F3C65`).
                if byte != bit0 {
                    rec.set_inside(byte);
                    break;
                }
            } else if byte == bit0 {
                // `0xF0000001` stops at the first slot whose answer equals bit0 (`0x5F3C93`).
                break;
            }
        }
        // `0xF0000001` always writes the last byte to bit0 (`0x5F3C69..0x5F3C84`).
        if subject == SENTINEL_ANY_ALT {
            rec.set_inside(byte);
        }
        Ok(rec)
    }

    /// The per-tick test (`0x5F3CE0`): true when the handler fires this tick.
    ///
    /// With a shape, an action already satisfied by the state (`n` while inside, `x` while outside) fires without
    /// touching the state unless bStop is set. Otherwise the state is updated from the containment
    /// (`0x5F3D23..0x5F3DAC`): bit1 := !old bit0, the wrapper computes the inside byte, bit1 := !inside, and the
    /// fire is pending when the state changed and the action matches the change. `n` reads the OLD inside
    /// (`0x5F3D6D`: `cx = bit0` before bit0 is rewritten), so an `enter` fires one tick after the subject enters.
    pub fn test(&mut self, world: &dyn BoundaryWorld) -> Result<bool, BoundaryError> {
        if self.flags & MODE_MASK != 0 {
            let inside_now = self.flags & BIT_INSIDE != 0;
            let early = (inside_now && self.action == b'n') || (!inside_now && self.action == b'x');
            if early {
                if self.flags & BIT_BSTOP == 0 {
                    return Ok(true);
                }
                return Err(BoundaryError::BstopPredicateUnported);
            }
        }
        let b0_old = self.flags & BIT_INSIDE != 0;
        // bit1 := !b0 before the wrapper (`0x5F3D35`).
        self.set_outside(!b0_old);
        let Some(inside) = self.wrapper(world)? else { return Ok(false) };
        // bit1 := !inside (`0x5F3D48..0x5F3D59`).
        self.set_outside(!inside);
        let b1_new = self.flags & BIT_OUTSIDE != 0;
        if b0_old == b1_new {
            let pend = match self.action {
                b'a' => true,
                b'n' => b0_old,
                b'x' => b1_new,
                _ => false,
            };
            self.flags = (self.flags & !BIT_PENDING) | if pend { BIT_PENDING } else { 0 };
        }
        // bit0 := !bit1 (`0x5F3DAC`).
        self.set_inside(!b1_new);
        if self.flags & BIT_PENDING == 0 {
            return Ok(false);
        }
        if self.flags & BIT_BSTOP == 0 {
            return Ok(true);
        }
        Err(BoundaryError::BstopPredicateUnported)
    }

    /// The runtime wrapper `0x02475570`: the containment (or, for the any-subject, the walk over the roster). Returns
    /// the inside byte it wrote, or `None` when it returns 0 (the test then returns 0).
    fn wrapper(&mut self, world: &dyn BoundaryWorld) -> Result<Option<bool>, BoundaryError> {
        let mut byte = self.flags & BIT_INSIDE != 0;
        if self.flags & BIT_ANY == 0 {
            let Some(inside) = containment(world, self.flags, self.region, self.subject)? else { return Ok(None) };
            if self.flags & MODE_MASK == 0 {
                return Err(BoundaryError::Mode0Unported);
            }
            self.set_outside(!inside);
            return Ok(Some(inside));
        }
        let w0 = self.flags & BIT_INSIDE != 0;
        for slot in 0..ROSTER_SLOTS {
            let Some(p) = world.roster_slot(slot) else { continue };
            if !p.joined {
                continue;
            }
            let Some(inside) = containment(world, self.flags, self.region, p.character)? else { return Ok(None) };
            byte = inside;
            if self.flags & MODE_MASK == 0 {
                self.flags |= 0x30;
            }
            // `0x24755E5`: `F0000000` continues while the answer equals bit0; any other sentinel stops on that equality.
            let stop = if self.subject == SENTINEL_ANY { byte != w0 } else { byte == w0 };
            if stop {
                break;
            }
        }
        self.set_outside(!byte);
        Ok(Some(byte))
    }

    /// The fire (`0x5F3DF0`): the arguments for the handler, then `bit0 := !bit1`.
    pub fn fire(&mut self) -> FireArgs {
        let state = if self.flags & BIT_INSIDE != 0 { "enter" } else { "exit" };
        let args = FireArgs {
            subject: (self.subject != 0).then_some(self.subject),
            region: (self.region != 0).then_some(self.region),
            state,
        };
        self.set_inside(!(self.flags & BIT_OUTSIDE != 0));
        args
    }

    fn set_inside(&mut self, on: bool) {
        self.flags = (self.flags & !BIT_INSIDE) | u16::from(on);
    }

    fn set_outside(&mut self, on: bool) {
        self.flags = (self.flags & !BIT_OUTSIDE) | if on { BIT_OUTSIDE } else { 0 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square() -> LineShape {
        LineShape::place(2, &[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]], 100.0, -50.0)
    }

    #[test]
    fn inside_and_outside_follow_the_polygon() {
        let s = square();
        assert_eq!(lineregion_contains(&s, [105.0, 0.0, -45.0]), Some(true));
        assert_eq!(lineregion_contains(&s, [99.0, 0.0, -45.0]), Some(false), "outside the bounds");
    }

    #[test]
    fn y_does_not_enter_the_answer() {
        let s = square();
        assert_eq!(lineregion_contains(&s, [105.0, 500.0, -45.0]), lineregion_contains(&s, [105.0, -500.0, -45.0]));
        assert_eq!(lineregion_contains(&s, [105.0, 500.0, -45.0]), Some(true));
    }

    #[test]
    fn another_kind_is_not_contained() {
        let s = LineShape { kind: 3, ..square() };
        assert_eq!(lineregion_contains(&s, [105.0, 0.0, -45.0]), None);
    }

    #[test]
    fn action_codes_follow_the_parse() {
        assert_eq!(action_code("enter"), b'n');
        assert_eq!(action_code("exit"), b'x');
        assert_eq!(action_code("a"), b'a');
        assert_eq!(action_code("alive"), b'a');
        // The exe compares the first byte with lowercase `a` only (`cmp byte [eax], 0x61`), so `Alive` is `tolower('l')`.
        assert_eq!(action_code("Alive"), b'l');
    }
}
