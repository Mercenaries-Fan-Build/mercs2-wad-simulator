//! The population anchors `FUN_00503E20` writes each frame for its local players: the camera eye (`0x1796530 + 12n`),
//! the look-ahead point (`0x179650C + 12n`), the flag `[0xED5598 + 4n]` and the count `[0x1175D80]` the region select
//! [`crate::RegionPool::region_select`] and the ambient density read; the players' positions (`0x1796554 + 12n`), their
//! GUIDs (`0xED564C + 4n`) and their count `[0x1175D8C]` the ambient driver reads; the per-view block
//! (`0x17961D0 + 0x114n`, `0x504400`) and the per-view angle (`0xED5614 + 4n`, `0x504320..0x5043EC`) the driver and the
//! spawn read; and the view test `0x53D550` over those blocks. Ported from the PC v1.0 bytes, gated by gate P3
//! (`tests/anchor_gate.rs`) on both captures as captured and mutated.
//!
//! `0x503E20` is called from the population tick `FUN_00502510` at `0x5025CC`, before the region select (`0x502624`),
//! and it runs before the frame's camera update, so its eye is the camera the renderer was handed on the previous
//! frame. For each player `i < [0x17C0DD0]` that `GetPlayer` (`0x6CDAF0`) returns and that has joined (`p+0x30 != -1`):
//! the character `p+0x20`'s GetTransform (`0x665AF0`, `0x503F24`); with one, its GUID and translation go to
//! `0xED564C` / `0x1796554` at the next B slot (`0x503F50..0x503F64`). A local player (`p+0x58 == 0`, `p+0x30 >= 0`,
//! the view table `[0xDFC2F8]` non-null) reads camera owner 0 (`[0x11761B0] + 0x20`) at its current index `k`: the eye is
//! the row at `+0x70k + 0x40`, the forward the row at `+0x70k + 0x30` of its world matrix (D3D rows right / up /
//! forward / position). The look-ahead is the eye plus the forward flattened to X / Z and normalised ([`flat_forward`],
//! `0x40DFD0`), times 15.0 (`[0xB977CC]`) when the player's character has a `RuntimePhysicalLink` owner that is not 0
//! (the index-2 probe `0x503EA7..0x503F19` on `0xDF9160`, `mercs2_core::RuntimePhysicalLinks::owner_of`), else 5.0
//! (`[0xB9B700]`). Its view block is render slot 1's frustum record (`[0xDFC2F8] + 0x10 + 0xE80 + 0x38`, the block
//! `0x856ED0` builds there) copied word by word through the x87 (`0x504400`, `fld` / `fstp` of its 0x45 words). The flag
//! is cleared for each player (`0x503F7D`, `0x5040D6`). After the loop, each view's angle (`0x504320..0x5043EC`).
//!
//! The flag is set only by `0x504C10` (`0x504F53`, which also rewrites the look-ahead), reached from `0x503020` (the
//! ambient driver, `0x502629`, after the select) through `0x503CD1` -> `0x505160` -> `[0x245EEF8]` = `0x4CCE40` for each
//! player whose mode `[0xED558C + 4p]` is 7 or 8. So the select always reads the flag 0 and this function's look-ahead.
//!
//! Not ported: a remote player (`p+0x58 != 0`, or `p+0x30 < -1`), and a local one with no view table, take the
//! character's position for both points and build a view block of their own with `0x856ED0` (`0x504104..`).

use mercs2_physics::hkp::sse;

use crate::density::MAX_PLAYERS;
use crate::driver::{mid, view_heading, VIEW_WORDS};
use crate::regions::RegionInputs;
use crate::roads::x87_copy;

/// The look-ahead distance of a player whose character hangs from a physical link (`[0xB977CC]`).
pub const LOOK_AHEAD_LINKED: f32 = 15.0;
/// The look-ahead distance otherwise (`[0xB9B700]`).
pub const LOOK_AHEAD: f32 = 5.0;
/// The per-view block's words (`0x114` bytes, the stride of `0x17961D0`): near `+0`, far `+4`, 1 / near `+8`, the eight
/// corners `+0xC..+0x6B`, the six view-space normals `+0x6C..+0xB3`, the six plane distances `+0xB4..+0xCB` and the
/// six world-space normals `+0xCC..+0x113` (`0x856ED0`'s layout; `mercs2_engine::projection::Frustum`).
pub const VIEW_BLOCK_WORDS: usize = 0x114 / 4;
/// The word of the first corner: the driver's view words (`0x17961DC`) start there.
pub const CORNER_WORD: usize = 3;
/// The words of the plane distances (`+0xB4`) and the world-space normals (`+0xCC`) the frustum test reads.
const PLANE_D_WORD: usize = 0xB4 / 4;
const NORMAL_WORD: usize = 0xCC / 4;
/// `[0xBEAA2C]` = -0.0.
const NEG_ZERO: f32 = -0.0;

/// What `0x503E20` reads for one joined local player.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalView {
    /// Camera owner 0's eye, the row at `+0x70k + 0x40`.
    pub eye: [f32; 3],
    /// Its forward, the row at `+0x70k + 0x30`.
    pub forward: [f32; 3],
    /// The `RuntimePhysicalLink` owner of the player's character (`[0xDF9154 + 4 * dense]` of the row the index-2
    /// probe finds), 0 when the probe finds no row (`0x503EF5`, `0x503F03`).
    pub link_owner: u32,
    /// The character `p+0x20`.
    pub key: u32,
    /// The character's GetTransform `0x665AF0`: its translation, `None` when it answers false.
    pub transform: Option<[f32; 3]>,
    /// Render slot 1's frustum record, the words `0x504400` copies, as their bits.
    pub block: [u32; VIEW_BLOCK_WORDS],
}

/// What `0x503E20` leaves.
#[derive(Clone, Debug, PartialEq)]
pub struct Anchors {
    /// The eyes, the look-ahead points, their flags and `[0x1175D80]`, as the region select reads them.
    pub region: RegionInputs,
    /// `[0x1175D8C]`: the players with a transform.
    pub players: usize,
    /// `0xED564C + 4n`: their characters' GUIDs.
    pub keys: [u32; MAX_PLAYERS],
    /// `0x1796554 + 12n`: their translations.
    pub positions: [[f32; 3]; MAX_PLAYERS],
    /// `0x17961D0 + 0x114n`: the views' blocks, as their bits (zero past the views; retail leaves its old words there).
    pub blocks: [[u32; VIEW_BLOCK_WORDS]; MAX_PLAYERS],
    /// `[0xED5614 + 4n]`: the views' angles ([`view_angle`]).
    pub view_angle: [f32; MAX_PLAYERS],
}

impl Anchors {
    /// `[0x1175D80]`: the views.
    pub fn views(&self) -> usize {
        self.region.players.max(0) as usize
    }

    /// The driver's words of view `n`'s block (`0x17961DC + 0x114n`, words `+0x00..+0x50`).
    pub fn view_words(&self, n: usize) -> [f32; VIEW_WORDS] {
        std::array::from_fn(|j| f32::from_bits(self.blocks[n][CORNER_WORD + j]))
    }

    /// `FUN_0053D550` (the spawn's `0x4B3C10` → `[0x245F128]`; stack &sphere, `ret`): the VM helper `0x1A551C0`
    /// (descriptor `0x245782F`) gives the first block, then for each view `n < [0x1175D80]` the frustum test `0x8575D0`
    /// on its block; false at the first view that answers non-zero, true when none does (also with no views).
    pub fn out_of_view(&self, sphere: [f32; 4]) -> bool {
        (0..self.views()).all(|n| sphere_in_block(&self.blocks[n], sphere) == 0)
    }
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

/// `0x504320..0x5043EC`: a view's angle from its block's corners 0, 2, 4 and 6 (`esi` = block + `0x44`): the midpoints
/// `d = mid(c0.z, c2.z)`, `e = mid(c0.x, c2.x)`, `a = mid(c4.z, c6.z)`, `b = mid(c4.x, c6.x)`; `-0.0 -` the heading of
/// `(b - e, a - d)` (0 when both are 0, else `atan2(-0.0 - (b - e), a - d)` in doubles, `0xA74B6C`).
pub fn view_angle(block: &[u32; VIEW_BLOCK_WORDS]) -> f32 {
    let w = |byte: usize| f32::from_bits(block[byte / 4]);
    let a = mid(w(0x44), w(0x5C));
    let b = mid(w(0x3C), w(0x54));
    let d = mid(w(0x14), w(0x2C));
    let e = mid(w(0x0C), w(0x24));
    sse::sub(NEG_ZERO, view_heading(sse::sub(b, e), sse::sub(a, d)))
}

/// `FUN_008575D0` (`eax` = &sphere (x, y, z, r), `ecx` = the block; `ret`): per plane `i < 6`, the distance
/// `((n.y·y + n.x·x) + n.z·z) + d` over the world-space normal `+0xCC + 12i` and the distance `+0xB4 + 4i`; below
/// `-0.0 - r` (`comiss; ja`) answers 0 (outside); at or above `r` (`comiss; jb` not taken, so not a NaN) sets bit `i`.
/// Then 2 when all six bits are set (inside), else 1 (crossing).
pub fn sphere_in_block(block: &[u32; VIEW_BLOCK_WORDS], sphere: [f32; 4]) -> u32 {
    let [x, y, z, r] = sphere;
    let low = sse::sub(NEG_ZERO, r);
    let f = |i: usize| f32::from_bits(block[i]);
    let mut bits = 0u32;
    for i in 0..6 {
        let n = NORMAL_WORD + 3 * i;
        let dist = sse::add(sse::add(sse::add(sse::mul(f(n + 1), y), sse::mul(f(n), x)), sse::mul(f(n + 2), z)), f(PLANE_D_WORD + i));
        if low > dist {
            return 0;
        }
        if !(dist < r || dist.is_nan() || r.is_nan()) {
            bits |= 1 << i;
        }
    }
    u32::from(bits == 0x3F) + 1
}

/// `0x503E20` for local players only. Each view is one joined local player in `GetPlayer` order. More than
/// [`MAX_PLAYERS`] overruns the three-slot arrays (`GetPlayer` returns no player past index 1, so retail never has more
/// than two) and is an error.
pub fn local_anchors(views: &[LocalView]) -> Result<Anchors, String> {
    if views.len() > MAX_PLAYERS {
        return Err(format!("0x503E20: {} players overrun the three-slot anchor arrays 0x1796530 / 0x179650C", views.len()));
    }
    let mut out = Anchors {
        region: RegionInputs { players: views.len() as i32, use_look_ahead: [0; MAX_PLAYERS], look_ahead: [[0.0; 3]; MAX_PLAYERS], eye: [[0.0; 3]; MAX_PLAYERS] },
        players: 0,
        keys: [0; MAX_PLAYERS],
        positions: [[0.0; 3]; MAX_PLAYERS],
        blocks: [[0; VIEW_BLOCK_WORDS]; MAX_PLAYERS],
        view_angle: [0.0; MAX_PLAYERS],
    };
    for (n, v) in views.iter().enumerate() {
        if let Some(t) = v.transform {
            out.keys[out.players] = v.key;
            out.positions[out.players] = t;
            out.players += 1;
        }
        out.region.eye[n] = v.eye;
        out.region.look_ahead[n] = look_ahead(v);
        out.blocks[n] = v.block.map(|w| x87_copy(f32::from_bits(w)).to_bits());
    }
    for n in 0..views.len() {
        out.view_angle[n] = view_angle(&out.blocks[n]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(eye: [f32; 3], forward: [f32; 3], link_owner: u32) -> LocalView {
        LocalView { eye, forward, link_owner, key: 0, transform: None, block: [0; VIEW_BLOCK_WORDS] }
    }

    /// The new-game capture's camera owner rows and the hero's link owner `0x000B378F` give the captured look-ahead
    /// `0x179650C` bit for bit.
    #[test]
    fn the_new_game_capture_rows_give_its_look_ahead() {
        let v = view(
            [f32::from_bits(0xC4D8F651), f32::from_bits(0xC1F8C5E4), f32::from_bits(0x4500A05D)],
            [f32::from_bits(0x3F1C2F83), f32::from_bits(0xBE7D5776), f32::from_bits(0x3F40B178)],
            0x000B_378F,
        );
        let c = look_ahead(&v);
        assert_eq!(c.map(f32::to_bits), [0xC4D7C813, 0xC1F8C5E4, 0x45015ACF]);
    }

    #[test]
    fn four_players_are_refused() {
        let v = view([0.0; 3], [0.0, 0.0, 1.0], 0);
        assert!(local_anchors(&[v; 4]).is_err());
        assert_eq!(local_anchors(&[v; 2]).unwrap().views(), 2);
    }

    /// Corners that collapse give the angle `-0.0 - 0.0`; with no views every sphere is out of view.
    #[test]
    fn a_collapsed_view_faces_negative_zero() {
        assert_eq!(view_angle(&[0; VIEW_BLOCK_WORDS]).to_bits(), 0x8000_0000);
        let a = local_anchors(&[]).unwrap();
        assert!(a.out_of_view([0.0, 0.0, 0.0, 5.0]));
    }
}
