//! The `GuiAmmoUpdate` checker's on-foot path (`FUN_005EE1E0`, `0x5EE43E..0x5EE6FD`): what the character's
//! weapons say, as the seven words the checker compares with its record. The checker reads the weapons'
//! `RuntimeWeapon` rows (container `0x17BEC08`) and their `WeaponProjectileBase` rows (`0x17BC778`); the host
//! (`GameScriptHost::gui_ammo_observation`) reads them out of the port and passes them to [`observe`].
//!
//! Words, in the record's order (`+0x28..+0x40`): the primary's clip, reserve and third value, the holstered
//! primary's clip and reserve, the secondary's two. Every one starts at -1. A weapon's row gives them
//! as `rw+0x30` (clip, word), `rw+0x24` (reserve, word) and `rw+0x26 & 3` (type: 0 gun, 1 thrown, 2 trigger).

use crate::combat::components::RuntimeWeapon;
use crate::combat::stats::WeaponProjectileBase;

/// A weapon as the checker reads it: its `RuntimeWeapon` row and the `WeaponProjectileBase` row `FUN_005857E0`
/// finds for its key (its own, else its template's), `None` without one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Held {
    pub row: RuntimeWeapon,
    pub base: Option<WeaponProjectileBase>,
}

/// The character's `RuntimeInventory` (container `0x17BF3D8`) slots the checker reads: `+0x00`, `+0x04`,
/// `+0x0C`, `+0x10`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slots<W> {
    pub primary: Option<W>,
    pub secondary: Option<W>,
    pub last_primary: Option<W>,
    pub last_secondary: Option<W>,
}

impl<W> Default for Slots<W> {
    fn default() -> Self {
        Self { primary: None, secondary: None, last_primary: None, last_secondary: None }
    }
}

/// What the checker sees: the seven words (-1 where nothing sets them) and the multiplier of record `+0x44`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    pub words: [i32; 7],
    pub multiplier: i32,
}

/// The type bits of `rw+0x26`.
fn kind(row: &RuntimeWeapon) -> u8 {
    row.flags & 3
}

/// The third value of a gun (`0x5EE4C8..0x5EE4E9`): the clip size when `MaxAmmoReserve + MaxAmmoReserveModifier`
/// (signed) is above 0, else `MaxAmmoReserve` (a signed word, `0xFFFF` = -1 = infinite).
fn third_value(base: &WeaponProjectileBase) -> i32 {
    let reserve = i32::from(base.max_ammo_reserve as i16);
    if reserve + i32::from(base.max_ammo_reserve_modifier as i8) > 0 {
        i32::from(base.clip_size)
    } else {
        reserve
    }
}

/// One pass of the on-foot path. `fallback(kind, flag, candidate)` is `FUN_00526F30`, a SecuROM VM function the
/// exe calls for an empty slot (`0x5EE463`, `0x5EE55E`, `0x5EE688`); its result takes the slot's place. `held`
/// reads a weapon's rows, `None` for a weapon with no `RuntimeWeapon` row. The HUD owner `[0x00ED3B14]` is taken
/// as set (the secondary's type split reads it, `0x5EE5C6`).
pub fn observe<W: Copy>(
    slots: &Slots<W>,
    held: &dyn Fn(W) -> Option<Held>,
    fallback: &mut dyn FnMut(u32, u32, Option<W>) -> Option<W>,
) -> Seen {
    let none = -1i32;
    let (mut clip, mut reserve, mut third) = (none, none, none);
    let mut multiplier = 1;

    // The primary: `+0x00`, else `FUN_00526F30(owner, 0, 1, +0x0C)`.
    let primary = slots.primary.or_else(|| fallback(0, 1, slots.last_primary));
    if let Some(p) = primary {
        if let Some(h) = held(p) {
            match kind(&h.row) {
                0 => {
                    clip = i32::from(h.row.clip);
                    reserve = i32::from(h.row.reserve);
                    if let Some(b) = &h.base {
                        third = third_value(b);
                    }
                }
                1 => {
                    clip = i32::from(h.row.reserve);
                    third = 0;
                    reserve = 0;
                }
                2 => {
                    third = none;
                    clip = 0;
                    reserve = 0;
                }
                _ => {}
            }
            multiplier = h.base.map_or(1, |b| i32::from(b.fake_ui_multiplier as i8));
        }
    }

    // The secondary: `+0x04`, else `FUN_00526F30(owner, 1, 1, +0x10)`.
    let secondary = slots.secondary.or_else(|| fallback(1, 1, slots.last_secondary));
    let (sec_a, sec_b) = secondary_words(secondary.and_then(held));

    // The holstered primary: `+0x0C`, else `FUN_00526F30(owner, 0, 0, +0x00)`; no type test.
    let holstered = slots.last_primary.or_else(|| fallback(0, 0, slots.primary));
    let (hol_clip, hol_reserve) = holstered_words(holstered.and_then(held));

    Seen { words: [clip, reserve, third, hol_clip, hol_reserve, sec_a, sec_b], multiplier }
}

/// The secondary's two words (`0x5EE5C6..0x5EE63B`), split by the weapon's type; -1, -1 without a weapon.
fn secondary_words(h: Option<Held>) -> (i32, i32) {
    let (mut sec_a, mut sec_b) = (-1, -1);
    if let Some(h) = h {
        let stored = i32::from(h.row.reserve);
        sec_b = stored;
        sec_a = 0;
        match kind(&h.row) {
            0 => sec_a = i32::from(h.row.clip),
            1 => {
                sec_a = stored;
                sec_b = 0;
            }
            2 => sec_b = 0,
            _ => {}
        }
    }
    (sec_a, sec_b)
}

/// The holstered primary's clip and reserve (`0x5EE690..0x5EE6AB`); no type test; -1, -1 without a weapon.
fn holstered_words(h: Option<Held>) -> (i32, i32) {
    h.map_or((-1, -1), |h| (i32::from(h.row.clip), i32::from(h.row.reserve)))
}

/// The pass for a character sitting in a seat (the else branch of `0x5EE1F0`, `0x5EE255..0x5EE43D`, taken when
/// the character has a RiderLink row with an owner): the primary words are the mounted gun's (`inventory +0x08`):
/// clip `rw+0x30`, reserve `rw+0x24`, the third value as the on-foot gun's (`0x5EE2C2..0x5EE2E3`), the multiplier
/// from its base row (`0x5EE29B`). `linked_clips` is the walk over the gun's PhysicalLink children
/// (`0x5EE30C..0x5EE3D6`): the sum of their RuntimeWeapon clips, added to the third value (`local_48`). The
/// secondary's words are -1 when the character has a PhysicalLink parent (`0x5EE55B..0x5EE5A5`: `attached`), else the
/// secondary's as on foot; the holstered pair is as on foot (`0x5EE690`). No gun (`+0x08` 0, or a gun with no row)
/// leaves the primary words at -1 and the multiplier as the caller holds it (`caller_multiplier`).
pub fn observe_seated(
    gun: Option<Held>,
    linked_clips: i32,
    attached: bool,
    secondary: Option<Held>,
    holstered: Option<Held>,
    caller_multiplier: i32,
) -> Seen {
    let none = -1i32;
    let (mut clip, mut reserve, mut third) = (none, none, none);
    let mut multiplier = caller_multiplier;
    if let Some(h) = gun {
        clip = i32::from(h.row.clip);
        reserve = i32::from(h.row.reserve);
        multiplier = h.base.map_or(1, |b| i32::from(b.fake_ui_multiplier as i8));
        if let Some(b) = &h.base {
            third = third_value(b);
        }
        third += linked_clips;
    }
    let (sec_a, sec_b) = if attached { (none, none) } else { secondary_words(secondary) };
    let (hol_clip, hol_reserve) = holstered_words(holstered);
    Seen { words: [clip, reserve, third, hol_clip, hol_reserve, sec_a, sec_b], multiplier }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rw(flags: u8, clip: u16, reserve: u16) -> RuntimeWeapon {
        RuntimeWeapon { flags, clip, reserve, ..RuntimeWeapon::default() }
    }

    fn base(clip_size: u16, max_reserve: u16, modifier: u8, multiplier: u8) -> WeaponProjectileBase {
        WeaponProjectileBase {
            fire_type: 0,
            special_case_type: 0,
            ammo_template: 0,
            hide_magazine_on_fire: 0,
            tracer_round: 0,
            bullets_per_shot: 0,
            rounds_per_reload: 0,
            rate_of_fire: 0.0,
            max_aim_angle: 0.0,
            max_aim_angle_ai: 0.0,
            clip_size,
            max_ammo_reserve: max_reserve,
            fire_from_reticle: 0,
            first_magazine: 0,
            multiple_magazines: 0,
            fake_ui_multiplier: multiplier,
            max_ammo_reserve_modifier: modifier,
        }
    }

    const GUN: u32 = 1;
    const GUN2: u32 = 2;
    const NADE: u32 = 3;
    const C4: u32 = 4;
    const OTHER: u32 = 5;

    fn held(w: u32) -> Option<Held> {
        Some(match w {
            GUN => Held { row: rw(0, 17, 4), base: Some(base(30, 9, 0, 1)) },
            GUN2 => Held { row: rw(0, 6, 2), base: None },
            NADE => Held { row: rw(1, 0, 5), base: None },
            C4 => Held { row: rw(2, 0, 3), base: None },
            OTHER => Held { row: rw(3, 7, 8), base: None },
            _ => return None,
        })
    }

    fn seen(slots: Slots<u32>) -> Seen {
        observe(&slots, &held, &mut |_, _, candidate| candidate)
    }

    #[test]
    fn a_gun_gives_clip_reserve_and_clip_size() {
        let s = seen(Slots { primary: Some(GUN), ..Slots::default() });
        // reserve is the word at rw+0x24, clip the word at rw+0x30, the third value iClipSize (9 + 0 > 0).
        // The empty holstered slot asks FUN_00526F30(0, 0, +0x00) and takes the primary back.
        assert_eq!(s.words, [17, 4, 30, 17, 4, -1, -1]);
        assert_eq!(s.multiplier, 1);
    }

    #[test]
    fn a_seated_character_reads_the_mounted_guns_rounds_and_no_secondary() {
        let gun = held(GUN);
        let s = observe_seated(gun, 0, true, held(GUN2), held(GUN2), 1);
        assert_eq!(s.words, [17, 4, 30, 6, 2, -1, -1], "the gun's clip, reserve, clip size; secondary hidden by the link");
        let s = observe_seated(gun, 3, false, held(GUN2), None, 1);
        assert_eq!(s.words, [17, 4, 33, -1, -1, 6, 2], "linked weapons' clips add to the third value; no link: the secondary shows");
        let s = observe_seated(None, 0, true, None, None, 7);
        assert_eq!((s.words, s.multiplier), ([-1; 7], 7), "no gun: nothing, the record's multiplier stays");
    }

    #[test]
    fn nothing_carried_is_all_minus_one() {
        assert_eq!(seen(Slots::default()).words, [-1; 7]);
    }

    #[test]
    fn the_third_value_is_max_reserve_when_the_reserve_sum_is_not_positive() {
        let h = |max, modifier| Held { row: rw(0, 5, 5), base: Some(base(12, max, modifier, 2)) };
        let one = |h: Held| observe(&Slots { primary: Some(GUN), ..Slots::default() }, &|_| Some(h), &mut |_, _, c| c);
        assert_eq!(one(h(0, 0)).words[2], 0, "MaxAmmoReserve 0 and no modifier: the value itself");
        assert_eq!(one(h(0xFFFF, 0)).words[2], -1, "infinite is a signed word: -1");
        assert_eq!(one(h(0xFFFF, 3)).words[2], 12, "-1 + 3 is above 0: the clip size");
        assert_eq!(one(h(0, 1)).words[2], 12);
        assert_eq!(one(h(0, 0)).multiplier, 2, "FakeUIMultiplier");
    }

    #[test]
    fn a_thrown_weapon_gives_its_count_as_the_clip() {
        let s = seen(Slots { primary: Some(NADE), ..Slots::default() });
        assert_eq!(s.words[..3], [5, 0, 0]);
    }

    #[test]
    fn a_trigger_weapon_gives_zero_clip() {
        let s = seen(Slots { primary: Some(C4), ..Slots::default() });
        assert_eq!(s.words[..3], [0, 0, -1]);
    }

    #[test]
    fn a_fourth_type_leaves_the_primary_unset() {
        let s = seen(Slots { primary: Some(OTHER), ..Slots::default() });
        assert_eq!(s.words[..3], [-1, -1, -1]);
    }

    #[test]
    fn the_secondary_splits_by_type() {
        let a = |w| seen(Slots { secondary: Some(w), ..Slots::default() }).words;
        assert_eq!(a(GUN)[5..], [17, 4]);
        assert_eq!(a(NADE)[5..], [5, 0], "grenades: the count, then 0");
        assert_eq!(a(C4)[5..], [0, 0]);
        assert_eq!(a(OTHER)[5..], [0, 8], "an unlisted type keeps the reserve word, A is 0 (0x5EE5A9..0x5EE5B2)");
        assert_eq!(a(99)[5..], [-1, -1], "a weapon with no row");
    }

    #[test]
    fn the_holstered_pair_has_no_type_test() {
        let s = seen(Slots { primary: Some(GUN), last_primary: Some(NADE), ..Slots::default() });
        assert_eq!(s.words[3..5], [0, 5]);
    }

    #[test]
    fn empty_slots_take_the_fallbacks() {
        let mut asked = Vec::new();
        let slots = Slots { last_primary: Some(GUN2), last_secondary: Some(NADE), ..Slots::default() };
        let s = observe(
            &slots,
            &held,
            &mut |kind, flag, candidate| {
                asked.push((kind, flag, candidate));
                candidate
            },
        );
        // primary: FUN_00526F30(0, 1, +0x0C) -> GUN2; secondary: (1, 1, +0x10) -> NADE; holstered is +0x0C itself.
        assert_eq!(asked, vec![(0, 1, Some(GUN2)), (1, 1, Some(NADE))]);
        assert_eq!(s.words, [6, 2, -1, 6, 2, 5, 0]);
    }

    #[test]
    fn an_empty_holstered_slot_asks_with_the_primary_as_candidate() {
        let mut asked = Vec::new();
        let slots = Slots { primary: Some(GUN), ..Slots::default() };
        observe(&slots, &held, &mut |kind, flag, candidate| {
            asked.push((kind, flag, candidate));
            None
        });
        assert_eq!(asked, vec![(1, 1, None), (0, 0, Some(GUN))]);
    }
}
