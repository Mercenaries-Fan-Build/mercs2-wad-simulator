//! The population anchors `FUN_00503E20` writes each frame for its local players: the camera eye (`0x1796530 + 12n`),
//! the look-ahead point (`0x179650C + 12n`), the flag `[0xED5598 + 4n]` and the count `[0x1175D80]` the region select
//! [`crate::RegionPool::region_select`] and the ambient density read. Ported from the PC v1.0 bytes, gated by gate P3
//! (`tests/anchor_gate.rs`) on both captures as captured and mutated.
//!
//! `0x503E20` is called from the population tick `FUN_00502510` at `0x5025CC`, before the region select (`0x502624`),
//! and it runs before the frame's camera update, so its eye is the camera the renderer was handed on the previous
//! frame. For each player `i < [0x17C0DD0]` that `GetPlayer` (`0x6CDAF0`) returns and that has joined (`p+0x30 != -1`),
//! a local player (`p+0x58 == 0`, `p+0x30 >= 0`, the view table `[0xDFC2F8]` non-null) reads camera owner 0
//! (`[0x11761B0] + 0x20`) at its current index `k`: the eye is the row at `+0x70k + 0x40`, the forward the row at
//! `+0x70k + 0x30` of its world matrix (D3D rows right / up / forward / position). The look-ahead is the eye plus the
//! forward flattened to X / Z and normalised ([`flat_forward`], `0x40DFD0`), times 15.0 (`[0xB977CC]`) when the
//! player's character has a `RuntimePhysicalLink` owner that is not 0 (the index-2 probe `0x503EA7..0x503F19` on
//! `0xDF9160`, `mercs2_core::RuntimePhysicalLinks::owner_of`), else 5.0 (`[0xB9B700]`). The flag is cleared for each
//! player (`0x503F7D`, `0x5040D6`).
//!
//! The flag is set only by `0x504C10` (`0x504F53`, which also rewrites the look-ahead), reached from `0x503020` (the
//! ambient driver, `0x502629`, after the select) through `0x503CD1` -> `0x505160` -> `[0x245EEF8]` = `0x4CCE40` for each
//! player whose mode `[0xED558C + 4p]` is 7 or 8. So the select always reads the flag 0 and this function's look-ahead;
//! `0x504C10` matters to what `0x503020` and the placer read after it (not ported).
//!
//! Not ported: a remote player (`p+0x58 != 0`, or `p+0x30 < -1`), and a local one with no view table, take the
//! character's position for both points (`0x504104..`); the character positions B (`0x1796554`, `[0x1175D8C]`) and
//! their GUIDs (`0xED564C`); the per-view block `0x17961D0 + 0x114n` (`0x504400`, `0x856ED0`) and the per-view angle
//! `0xED5614 + 4n` (`0x504320..0x5043EC`), which nothing on the select path reads.

use mercs2_physics::hkp::sse;

use crate::density::MAX_PLAYERS;
use crate::regions::RegionInputs;

/// The look-ahead distance of a player whose character hangs from a physical link (`[0xB977CC]`).
pub const LOOK_AHEAD_LINKED: f32 = 15.0;
/// The look-ahead distance otherwise (`[0xB9B700]`).
pub const LOOK_AHEAD: f32 = 5.0;

/// What `0x503E20` reads for one local player.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalView {
    /// Camera owner 0's eye, the row at `+0x70k + 0x40`.
    pub eye: [f32; 3],
    /// Its forward, the row at `+0x70k + 0x30`.
    pub forward: [f32; 3],
    /// The `RuntimePhysicalLink` owner of the player's character (`[0xDF9154 + 4 * dense]` of the row the index-2
    /// probe finds), 0 when the probe finds no row (`0x503EF5`, `0x503F03`).
    pub link_owner: u32,
}

/// `0x40DFD0` (`edi` = the row, `esi` = the result): the row's X and Z over the square root of `x·x + z·z`, Y 0; all
/// zero when that root is 0. The root is `0x401740`'s `fsqrt` at the main thread's 53-bit precision, stored to a float:
/// the correctly rounded `f32` root, as [`f32::sqrt`] gives it. A NaN root is not 0 and goes through the division.
pub fn flat_forward(row: [f32; 3]) -> [f32; 3] {
    let sq = sse::add(sse::mul(row[0], row[0]), sse::mul(row[2], row[2]));
    let len = sq.sqrt();
    if len == 0.0 {
        return [0.0; 3];
    }
    let inv = sse::div(1.0, len);
    [sse::mul(row[0], inv), 0.0, sse::mul(inv, row[2])]
}

/// The look-ahead point of one local player (`0x504023..0x5040F2`): each component of the flat forward times the
/// distance, added to the eye's.
pub fn look_ahead(view: &LocalView) -> [f32; 3] {
    let d = if view.link_owner != 0 { LOOK_AHEAD_LINKED } else { LOOK_AHEAD };
    let f = flat_forward(view.forward);
    std::array::from_fn(|j| sse::add(view.eye[j], sse::mul(f[j], d)))
}

/// `0x503E20` for local players only: the anchors in player order, the flags cleared, the count. Each view is one
/// joined local player in `GetPlayer` order. More than [`MAX_PLAYERS`] overruns the three-slot arrays (`GetPlayer`
/// returns no player past index 1, so retail never has more than two) and is an error.
pub fn local_anchors(views: &[LocalView]) -> Result<RegionInputs, String> {
    if views.len() > MAX_PLAYERS {
        return Err(format!("0x503E20: {} players overrun the three-slot anchor arrays 0x1796530 / 0x179650C", views.len()));
    }
    let mut out = RegionInputs { players: views.len() as i32, use_look_ahead: [0; MAX_PLAYERS], look_ahead: [[0.0; 3]; MAX_PLAYERS], eye: [[0.0; 3]; MAX_PLAYERS] };
    for (n, v) in views.iter().enumerate() {
        out.eye[n] = v.eye;
        out.look_ahead[n] = look_ahead(v);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The new-game capture's camera owner rows and the hero's link owner `0x000B378F` give the captured look-ahead
    /// `0x179650C` bit for bit.
    #[test]
    fn the_new_game_capture_rows_give_its_look_ahead() {
        let v = LocalView {
            eye: [f32::from_bits(0xC4D8F651), f32::from_bits(0xC1F8C5E4), f32::from_bits(0x4500A05D)],
            forward: [f32::from_bits(0x3F1C2F83), f32::from_bits(0xBE7D5776), f32::from_bits(0x3F40B178)],
            link_owner: 0x000B_378F,
        };
        let c = look_ahead(&v);
        assert_eq!(c.map(f32::to_bits), [0xC4D7C813, 0xC1F8C5E4, 0x45015ACF]);
    }

    #[test]
    fn four_players_are_refused() {
        let v = LocalView { eye: [0.0; 3], forward: [0.0, 0.0, 1.0], link_owner: 0 };
        assert!(local_anchors(&[v; 4]).is_err());
        assert_eq!(local_anchors(&[v; 2]).unwrap().players, 2);
    }
}
