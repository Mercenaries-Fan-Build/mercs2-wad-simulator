//! The link-tree transform table (`0x017518A0`, keys `0x00ED4578`, 1024 roots) and its solve: how a
//! RuntimePhysicalLink child (`0x00DF9110`) follows its owner (`handoff/parity/ws-weapons35`: `d_4fc470.asm`,
//! `d_4fcaf4.asm`, `d_4fd400.asm`, `d_4fce30.asm`, and the NG runs `explore_0x0.txt` / `explore_0xA5A5A5A5.txt`).
//!
//! 1. A root is posted with a frame ([`LinkTree::post`], `FUN_004FC2B0`): by the RuntimePhysicalLink listener's
//!    update slot `0x4FD540` (a row added or rewritten under the root's tree, with the root's GetTransform
//!    [`LinkFrame::get_transform`]) and by the SceneObject listener's slot `0x4FD400` (a SetTransform of a key
//!    that has link children and no owner, with its row read back, [`LinkFrame::of_row`]).
//! 2. Once a frame the pass ([`LinkTree::pass`], `0x4FCDxx`) runs the job `FUN_004FD190` for each posted slot in
//!    slot order: the root's children (`FUN_004FD600`, at most `0x100`) and the solve `FUN_004FC470` over them
//!    ([`solve`]), which recurses into each child's own children (at most `0x80`, `0x4FCC1A`..`0x4FCC54`). Then
//!    every key leaves the slot index (`0x592010`, `0x4FCE63`) and the count is 0 again (`0x4FCE80`); the slot
//!    frames stay.
//!
//! What the solve writes for each child is the child's SceneObject row (`0x4FCA33`..`0x4FCAA4`) and its
//! RuntimeSceneObject record when it has one (`0x4FCAAB`..`0x4FCAF1`), through [`LinkHost::write`].

use mercs2_core::d3dx::{matrix_multiply, matrix_rotation_quaternion, matrix_to_quaternion, quaternion_normalize};
use mercs2_core::LinkRecord;

/// `cmp ebx,0x400` at `0x4FC2ED`: the roots the table holds.
pub const TABLE_ROOTS: usize = 0x400;
/// `push 0x100` at `0x4FD1B0`: the children the job asks `FUN_004FD600` for.
pub const ROOT_CHILDREN: usize = 0x100;
/// `push 0x80` at `0x4FCC1A`: the children the solve asks `FUN_004FD600` for when it recurses.
pub const NESTED_CHILDREN: usize = 0x80;

/// A frame as the table and the solve hold it (`0x20` bytes): `+0x00` the position, `+0x0C` the change
/// counter, `+0x10` the rotation quaternion `x, y, z, w`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LinkFrame {
    pub pos: [f32; 3],
    pub counter: u32,
    pub quat: [f32; 4],
}

impl LinkFrame {
    /// `FUN_00434F10` on a SceneObject row (`0x4FD470`): the position and the stored i16 rotation read back
    /// (`FUN_00434F80`, which writes counter 1, `0x43500F`), the counter `max(1, 1) + 1` = 2 (`0x434F54`..`0x434F6A`).
    pub fn of_row(pos: [f32; 3], rot: [i16; 4]) -> LinkFrame {
        LinkFrame { pos, counter: 2, quat: mercs2_core::hibernation::scene_object_rotation(rot) }
    }

    /// GetTransform `FUN_00665AF0` into the update slot's frame `[esp+0x10]` (`0x4FD5D8`), whose counter word is
    /// never written before it is read (retail defect catalog 76): taken as 0. With a RuntimeSceneObject
    /// record its position and rotation, counter `max(0, record) + 1` (`0x665B38`..`0x665B6B`); else with a
    /// SceneObject row `FUN_00434F80`'s frame (counter 1) copied by `0x824790`, counter `max(0, 1) + 1` = 2; else
    /// none (`al` = 0, `0x665BA5`: the slot posts nothing).
    pub fn get_transform(record: Option<&mercs2_core::RuntimeSceneObject>, row: Option<([f32; 3], [i16; 4])>) -> Option<LinkFrame> {
        if let Some(r) = record {
            return Some(LinkFrame { pos: r.pos, counter: r.stamp.wrapping_add(1), quat: r.quat });
        }
        row.map(|(pos, rot)| LinkFrame { pos, counter: 2, quat: mercs2_core::hibernation::scene_object_rotation(rot) })
    }
}

/// What the solve asks of the world.
pub trait LinkHost {
    /// `FUN_004FD600(edi = 0x00DF9110; root, keys, cap)`: `root`'s RuntimePhysicalLink rows, each child key with
    /// its record. Its body is SecuROM VM code (`0x0248F960`), not read: the order is the one the NG run gave
    /// (the rows in insertion order, `explore_0x0.txt`), and a root with more than `cap` children is an error.
    fn children(&self, root: u32, cap: usize) -> Result<Vec<(u32, LinkRecord)>, String>;

    /// The model matrix of `hardpoint` in the model `root` draws (row-major, row vectors): `[esp+0x11]` (the
    /// root's ModelName resource `0xDF6C08` → `FUN_004352B0`, type `+0x14` 2 or 4, `0x4FC729`..`0x4FC7A6`) and
    /// `FUN_006889F0` (`0x4FC7E5`). `None` when either says no: the child then takes the root's frame.
    fn hardpoint(&mut self, root: u32, hardpoint: u32) -> Result<Option<[f32; 16]>, String>;

    /// The child's SceneObject row exists (`0x4FC518`..`0x4FC627`). A key without one goes through
    /// `FUN_006654B0` (`0x4FC5C7`), which is not read, so the host answers that case with an error.
    fn has_row(&self, child: u32) -> Result<bool, String>;

    /// `0x4FCA33`..`0x4FCAF1`: the child's SceneObject row takes the frame's position and its rotation as
    /// cvtt(q × `[0xBEACCC]`) i16s, and its RuntimeSceneObject record, when it has one, the position, the
    /// rotation and the counter `max_u(record, frame) + 1`.
    fn write(&mut self, child: u32, frame: &LinkFrame) -> Result<(), String>;
}

/// The table: each slot's frame persists; the posted roots are the first `keys.len()` slots.
#[derive(Clone, Debug)]
pub struct LinkTree {
    frames: Vec<LinkFrame>,
    keys: Vec<u32>,
}

impl Default for LinkTree {
    fn default() -> Self {
        LinkTree::new()
    }
}

impl LinkTree {
    /// The table at load: every slot zero (`.bss`), no root posted.
    pub fn new() -> LinkTree {
        LinkTree { frames: vec![LinkFrame::default(); TABLE_ROOTS], keys: Vec::new() }
    }

    /// The roots posted since the last pass, in slot order.
    pub fn posted(&self) -> &[u32] {
        &self.keys
    }

    /// The frame of slot `slot`.
    pub fn slot(&self, slot: usize) -> Option<&LinkFrame> {
        self.frames.get(slot)
    }

    /// `FUN_004FC2B0(eax = frame; key)`: the key's slot (`0x8242B0` on the index `0x175A8A8`), else the next one
    /// (`0x4CC4B0`, the count `[0x1175D58]` + 1); the slot takes the frame's position and rotation and the
    /// counter `max_u(slot, frame) + 1` (`0x4FC315`..`0x4FC35A`). A table that already holds `0x400` roots
    /// returns from `0x4FC2F3` with the critical section `0xED455C` still entered (catalog 66): an error here.
    pub fn post(&mut self, key: u32, frame: &LinkFrame) -> Result<(), String> {
        let slot = match self.keys.iter().position(|&k| k == key) {
            Some(s) => s,
            None if self.keys.len() >= TABLE_ROOTS => {
                return Err(format!(
                    "0x004FC2ED: the link-tree table 0x017518A0 holds 0x400 roots and 0x{key:08X} is not one; retail returns with the critical section 0x00ED455C entered (retail defect catalog 66)"
                ))
            }
            None => {
                self.keys.push(key);
                self.keys.len() - 1
            }
        };
        let s = &mut self.frames[slot];
        s.pos = frame.pos;
        s.quat = frame.quat;
        s.counter = s.counter.max(frame.counter).wrapping_add(1);
        Ok(())
    }

    /// The pass (`0x4FCDFF`..`0x4FCE80`): the job `FUN_004FD190` for each posted slot in slot order (the root's
    /// children, `FUN_004FD600` with `0x100`, then [`solve`] over them when there are any), then the index
    /// emptied and the count 0.
    pub fn pass(&mut self, host: &mut impl LinkHost) -> Result<(), String> {
        let keys = std::mem::take(&mut self.keys);
        for (slot, &root) in keys.iter().enumerate() {
            let children = host.children(root, ROOT_CHILDREN)?;
            if !children.is_empty() {
                solve(host, root, &self.frames[slot], &children)?;
            }
        }
        Ok(())
    }

    /// The flush `0x4FD080` (`jmp [0x2458CD0]` = `0x02474DF0` in MM and NG; Xbox 360 `FUN_8225DFA8`) the level load
    /// calls once a container's post-pass is done (`FUN_00654940` `0x655969`): for each posted slot in slot order whose
    /// root has no RuntimePhysicalLink owner (`owned` false: index 2 finds no row for it, or the row's owner is 0,
    /// `0x2474E86..0x2474EEE`), `0x4FCC90(root, frame, 1)` (`jmp [0x245E654]` = `0x0050D240` in MM and NG; Xbox 360
    /// `FUN_8225DC50`): the pass's resets (`0x50D282..0x50D294`), the root's children (`FUN_004FD600` with `0x100`) and
    /// the solve over them, as the pass's job runs them; then every key leaves the slot index (`0x592010`) and the
    /// count is 0. So the level load never leaves posted roots for the frame's pass.
    pub fn flush(&mut self, host: &mut impl LinkHost, owned: impl Fn(u32) -> bool) -> Result<(), String> {
        let keys = std::mem::take(&mut self.keys);
        for (slot, &root) in keys.iter().enumerate() {
            if owned(root) {
                continue;
            }
            let children = host.children(root, ROOT_CHILDREN)?;
            if !children.is_empty() {
                solve(host, root, &self.frames[slot], &children)?;
            }
        }
        Ok(())
    }
}

/// `D3DXMatrixRotationQuaternion(D3DXQuaternionNormalize(q))` with the row-3 translation `t` and `[15]` = 1.0
/// (`0x4FC80D`..`0x4FC869`).
fn rotation_at(q: [f32; 4], t: [f32; 3]) -> [f32; 16] {
    let r = matrix_rotation_quaternion(quaternion_normalize(q));
    [r[0][0], r[0][1], r[0][2], 0.0, r[1][0], r[1][1], r[1][2], 0.0, r[2][0], r[2][1], r[2][2], 0.0, t[0], t[1], t[2], 1.0]
}

/// `cl` at `0x4FC88A`..`0x4FC8FC`: the link record has an offset when the squared length of its position
/// (`+0x08`) or of its rotation's `x, y, z` (`+0x18`) is not 0.0 (`ucomiss`; NaN counts as not 0).
fn has_offset(r: &LinkRecord) -> bool {
    let sq = |v: [f32; 3]| (v[0] * v[0] + v[1] * v[1]) + v[2] * v[2];
    let zero = |s: f32| s == 0.0;
    !(zero(sq(r.position)) && zero(sq([r.rotation[0], r.rotation[1], r.rotation[2]])))
}

/// `FUN_004FC470(root, frame, count, keys, records)`, the solve, for each child in order:
/// - a child key 0 is passed over (`0x4FC512`); a child without a SceneObject row is the host's error;
/// - its frame by the record's hardpoint (`[esi]`) and offset (`cl`, [`has_offset`]), `0x4FC8FE`:
///   - hardpoint found ([`LinkHost::hardpoint`]): `M = node × R(root)` (`0x96BC94`, the copy `0x835E80`); no
///     offset: the position is `M`'s row 3 and the rotation `FUN_008231D0(M)`, source counter 1 (`0x4FC933`);
///     with an offset: that frame composed with the record's (`FUN_00824FF0`, `0x4FC9E2`);
///   - else: no offset, the root's frame itself (`0x4FC9D1`); with one, the root's frame composed with the
///     record's (`FUN_00824FF0`);
///   - `FUN_00824FF0` writes no counter into its output (`[esp+0x1A0]` / `[esp+0x1C0]`, never written): read
///     as 0 (catalog 75);
/// - the counter `[esp+0x24]` = `max_u([esp+0x24], source) + 1` (`0x4FC946`..`0x4FC98C`,
///   `0x4FC9EE`..`0x4FCA2F`); the word is never written before the first child (catalog 75, main's ruling:
///   it starts at 0) and carries from child to child;
/// - [`LinkHost::write`];
/// - the actor push `0x4FCAF4`..`0x4FCC14` is the port's `crate::locomotion::seated_humans_follow_rows`;
/// - the child's own children (`FUN_004FD600` with `0x80`) solved under the child's frame (`0x4FCC54`).
///
/// The record lookup's fallback for a child without a RuntimeSceneObject record (`0x4FC69C`: `FUN_006654B0`
/// then the index `0xDF9C90`) is not read; the NG run's eight record-less children found none, and the
/// host writes no record for a child without one.
pub fn solve(host: &mut impl LinkHost, root: u32, root_frame: &LinkFrame, children: &[(u32, LinkRecord)]) -> Result<(), String> {
    let mut counter = 0u32;
    for &(child, rec) in children {
        if child == 0 {
            continue;
        }
        if !host.has_row(child)? {
            return Err(format!("0x004FC5C7: link child 0x{child:08X} of 0x{root:08X} has no SceneObject row; the solve's FUN_006654B0 path is not ported"));
        }
        let node = if rec.hardpoint != 0 { host.hardpoint(root, rec.hardpoint)? } else { None };
        let offset = has_offset(&rec);
        let (pos, quat, source) = match (node, offset) {
            (Some(node), offset) => {
                let m = matrix_multiply(&node, &rotation_at(root_frame.quat, root_frame.pos));
                let (t, q) = ([m[12], m[13], m[14]], matrix_to_quaternion(&m));
                if offset {
                    let (p, q) = crate::anim::pose::rigid_mul(t, q, rec.position, rec.rotation);
                    (p, q, 0)
                } else {
                    (t, q, 1)
                }
            }
            (None, false) => (root_frame.pos, root_frame.quat, root_frame.counter),
            (None, true) => {
                let (p, q) = crate::anim::pose::rigid_mul(root_frame.pos, root_frame.quat, rec.position, rec.rotation);
                (p, q, 0)
            }
        };
        counter = counter.max(source).wrapping_add(1);
        let frame = LinkFrame { pos, counter, quat };
        host.write(child, &frame)?;
        let grandchildren = host.children(child, NESTED_CHILDREN)?;
        if !grandchildren.is_empty() {
            solve(host, child, &frame, &grandchildren)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOAT: u32 = 0x000B_378F;
    const HERO: u32 = 0x4000_4E98;
    const CARBINE: u32 = 0x4000_5256;

    fn f(bits: [u32; 8]) -> LinkFrame {
        let v = bits.map(f32::from_bits);
        LinkFrame { pos: [v[0], v[1], v[2]], counter: bits[3], quat: [v[4], v[5], v[6], v[7]] }
    }

    fn translation(t: [u32; 3]) -> [f32; 16] {
        let mut m = mercs2_core::d3dx::IDENTITY;
        m[12..15].copy_from_slice(&t.map(f32::from_bits));
        m
    }

    fn rec(hardpoint: u32, child: u32, position: [f32; 3]) -> LinkRecord {
        LinkRecord { hardpoint, child, position, serial: 0, rotation: [0.0, 0.0, 0.0, 1.0] }
    }

    /// The NG capture's tree under the boat, as `FUN_004FD600` gave it, and the `FUN_006889F0` answers the run
    /// logged (`handoff/parity/ws-weapons35/explore_0x0.txt`).
    struct Ng {
        rows: std::collections::BTreeMap<u32, Vec<(u32, LinkRecord)>>,
        nodes: std::collections::BTreeMap<(u32, u32), [f32; 16]>,
        written: Vec<(u32, LinkFrame)>,
        no_row: Option<u32>,
    }

    impl LinkHost for Ng {
        fn children(&self, root: u32, cap: usize) -> Result<Vec<(u32, LinkRecord)>, String> {
            let c = self.rows.get(&root).cloned().unwrap_or_default();
            if c.len() > cap {
                return Err(format!("0x{root:08X} has {} children", c.len()));
            }
            Ok(c)
        }
        fn hardpoint(&mut self, root: u32, hardpoint: u32) -> Result<Option<[f32; 16]>, String> {
            Ok(self.nodes.get(&(root, hardpoint)).copied())
        }
        fn has_row(&self, child: u32) -> Result<bool, String> {
            Ok(self.no_row != Some(child))
        }
        fn write(&mut self, child: u32, frame: &LinkFrame) -> Result<(), String> {
            self.written.push((child, *frame));
            Ok(())
        }
    }

    fn ng() -> Ng {
        let boat_nodes: [(u32, u32, [u32; 3]); 12] = [
            (0x4000_529D, 0x939C_0C2F, [0xBF11_743F, 0x3FF2_F7D3, 0xC097_BEF7]),
            (0x4000_529E, 0x7199_9812, [0xBB22_EC29, 0x3F82_46A6, 0xBF4E_9318]),
            (0x4000_529F, 0x899E_3B08, [0x3F11_743F, 0x3FF2_F7D3, 0xC097_BEF7]),
            (0x4000_52A0, 0x2EF1_BB00, [0xBF6C_1052, 0x3F66_3D81, 0xC05D_18F8]),
            (0x4000_52A1, 0x8869_E876, [0x3F26_6666, 0, 0xC000_0000]),
            (0x4000_52A2, 0x35A8_533C, [0x3FE7_9A6B, 0, 0xC058_31DB]),
            (0x4000_52A3, 0xB5C1_21A2, [0xBFE7_9BB2, 0, 0xC058_31DB]),
            (0x4000_52A4, 0x688C_4858, [0xBF26_6666, 0, 0xC000_0000]),
            (0x4000_52A5, 0x35A8_533C, [0x3FE7_9A6B, 0, 0xC058_31DB]),
            (0x4000_52A6, 0xB5C1_21A2, [0xBFE7_9BB2, 0, 0xC058_31DB]),
            (0x4000_52A7, 0xCEF7_340E, [0x3F6C_0EBF, 0x3F66_3D81, 0xC05D_18F8]),
            (HERO, 0xD6EB_E292, [0xBF26_6666, 0, 0xC000_0000]),
        ];
        let mut rows = std::collections::BTreeMap::new();
        let mut nodes = std::collections::BTreeMap::new();
        let boat_rows = boat_nodes
            .iter()
            .map(|&(k, hp, t)| {
                nodes.insert((BOAT, hp), translation(t));
                // 0x4000529E's record has the offset (0, 0.3, -0.6) (`3E99999A`, `BF19999A`).
                let pos = if k == 0x4000_529E { [0.0, f32::from_bits(0x3E99_999A), f32::from_bits(0xBF19_999A)] } else { [0.0; 3] };
                (k, rec(hp, k, pos))
            })
            .collect();
        rows.insert(BOAT, boat_rows);
        rows.insert(HERO, vec![(CARBINE, rec(0xF450_ED0D, CARBINE, [0.0; 3])), (0x4000_5258, rec(0, 0x4000_5258, [0.0; 3])), (0x4000_5259, rec(0, 0x4000_5259, [0.0; 3]))]);
        rows.insert(CARBINE, vec![(0x4000_5257, rec(0, 0xC26A_D8AB, [0.0; 3]))]);
        // The hero's right-hand node in its instance's pose (the run's 0x6889F0 answer).
        let hand = [
            0x3F38_5A4B, 0xBF1F_BA45, 0xBE9B_6604, 0, 0x3F17_27DF, 0x3F47_E363, 0xBE51_1935, 0, 0x3EBA_91BA, 0xBD03_BB84, 0x3F6E_41AE, 0, 0xBDB2_6768,
            0x3F34_1492, 0x3F1F_98E4, 0x3F80_0000,
        ];
        nodes.insert((HERO, 0xF450_ED0D), hand.map(f32::from_bits));
        Ng { rows, nodes, written: Vec::new(), no_row: None }
    }

    /// The boat's slot as the run posted it (GetTransform of its record, then FUN_004FC2B0), and every frame the
    /// solve wrote, in order, bit for bit (`explore_0x0.txt`, FILL 0: `[esp+0x24]` starts at 0).
    #[test]
    fn the_new_game_boats_tree_is_solved_as_the_exe_solves_it() {
        let mut host = ng();
        let mut tree = LinkTree::new();
        let boat = f([0xC4D7_DEED, 0xC211_6D8A, 0x4501_4CA7, 0x0000_04EF, 0x3A4C_CE0C, 0x3EAB_C7B4, 0x3BAC_093E, 0x3F71_2862]);
        tree.post(BOAT, &boat).unwrap();
        assert_eq!(tree.posted(), &[BOAT]);
        assert_eq!(tree.slot(0).unwrap().counter, 0x4F0, "max(0, 0x4EF) + 1 on a fresh slot");
        tree.pass(&mut host).unwrap();
        assert!(tree.posted().is_empty());
        let want: [(u32, [u32; 8]); 16] = [
            (0x4000_529D, [0xC4D8_4D81, 0xC209_E5ED, 0x4501_17C2, 2, 0x3A4C_CE0B, 0x3EAB_C7B4, 0x3BAC_093F, 0x3F71_2862]),
            (0x4000_529E, [0xC4D7_FBD8, 0xC20C_2B31, 0x4501_3B57, 3, 0x3A4C_CE0B, 0x3EAB_C7B4, 0x3BAC_093F, 0x3F71_2862]),
            (0x4000_529F, [0xC4D8_3154, 0xC209_D9CE, 0x4501_0C44, 4, 0x3A4C_CE0B, 0x3EAB_C7B4, 0x3BAC_093F, 0x3F71_2862]),
            (0x4000_52A0, [0xC4D8_3BF0, 0xC20D_E5B8, 0x4501_2B38, 5, 0x3A4C_CE0B, 0x3EAB_C7B4, 0x3BAC_093F, 0x3F71_2862]),
            (0x4000_52A1, [0xC4D7_F744, 0xC211_6ACE, 0x4501_2D48, 6, 0x3A4C_CE0B, 0x3EAB_C7B4, 0x3BAC_093F, 0x3F71_2862]),
            (0x4000_52A2, [0xC4D7_F665, 0xC211_6156, 0x4501_1079, 7, 0x3A4C_CE0B, 0x3EAB_C7B4, 0x3BAC_093F, 0x3F71_2862]),
            (0x4000_52A3, [0xC4D8_501F, 0xC211_87EF, 0x4501_3513, 8, 0x3A4C_CE0B, 0x3EAB_C7B4, 0x3BAC_093F, 0x3F71_2862]),
            (0x4000_52A4, [0xC4D8_1780, 0xC211_78AC, 0x4501_3A6E, 9, 0x3A4C_CE0B, 0x3EAB_C7B4, 0x3BAC_093F, 0x3F71_2862]),
            (0x4000_52A5, [0xC4D7_F665, 0xC211_6156, 0x4501_1079, 10, 0x3A4C_CE0B, 0x3EAB_C7B4, 0x3BAC_093F, 0x3F71_2862]),
            (0x4000_52A6, [0xC4D8_501F, 0xC211_87EF, 0x4501_3513, 11, 0x3A4C_CE0B, 0x3EAB_C7B4, 0x3BAC_093F, 0x3F71_2862]),
            (0x4000_52A7, [0xC4D8_0E36, 0xC20D_D20D, 0x4501_1891, 12, 0x3A4C_CE0B, 0x3EAB_C7B4, 0x3BAC_093F, 0x3F71_2862]),
            (HERO, [0xC4D8_1780, 0xC211_78AC, 0x4501_3A6E, 13, 0x3A4C_CE0B, 0x3EAB_C7B4, 0x3BAC_093F, 0x3F71_2862]),
            (CARBINE, [0xC4D8_0D43, 0xC20E_A803, 0x4501_4319, 2, 0xBE1D_A18D, 0x3EF6_1061, 0xBE93_8D95, 0x3F50_5595]),
            (0x4000_5257, [0xC4D8_0D43, 0xC20E_A803, 0x4501_4319, 3, 0xBE1D_A18D, 0x3EF6_1061, 0xBE93_8D95, 0x3F50_5595]),
            (0x4000_5258, [0xC4D8_1780, 0xC211_78AC, 0x4501_3A6E, 14, 0x3A4C_CE0B, 0x3EAB_C7B4, 0x3BAC_093F, 0x3F71_2862]),
            (0x4000_5259, [0xC4D8_1780, 0xC211_78AC, 0x4501_3A6E, 15, 0x3A4C_CE0B, 0x3EAB_C7B4, 0x3BAC_093F, 0x3F71_2862]),
        ];
        assert_eq!(host.written.len(), want.len());
        for ((k, got), (wk, w)) in host.written.iter().zip(want) {
            let bits = |fr: &LinkFrame| [fr.pos[0].to_bits(), fr.pos[1].to_bits(), fr.pos[2].to_bits(), fr.counter, fr.quat[0].to_bits(), fr.quat[1].to_bits(), fr.quat[2].to_bits(), fr.quat[3].to_bits()];
            assert_eq!((*k, bits(got)), (wk, w), "child 0x{wk:08X}");
        }
    }

    /// A slot keeps its frame between passes: the counter of a re-posted slot is `max(slot, frame) + 1`; a key
    /// posted twice in one pass keeps its slot; a full table is the error of 0x4FC2ED.
    #[test]
    fn the_table_slots_persist_and_a_full_table_is_an_error() {
        let mut tree = LinkTree::new();
        let fr = |c: u32| LinkFrame { pos: [1.0, 2.0, 3.0], counter: c, quat: [0.0, 0.0, 0.0, 1.0] };
        tree.post(7, &fr(5)).unwrap();
        tree.post(7, &fr(2)).unwrap();
        assert_eq!((tree.posted(), tree.slot(0).unwrap().counter), (&[7][..], 7));
        tree.pass(&mut ng()).unwrap();
        tree.post(9, &fr(1)).unwrap();
        assert_eq!(tree.slot(0).unwrap().counter, 8, "slot 0 was key 7's: max(7, 1) + 1");
        for k in 10..(9 + TABLE_ROOTS as u32) {
            tree.post(k, &fr(0)).unwrap();
        }
        assert_eq!(tree.posted().len(), TABLE_ROOTS);
        let err = tree.post(0xDEAD, &fr(0)).unwrap_err();
        assert!(err.contains("0x004FC2ED") && err.contains("catalog 66"), "{err}");
        tree.post(9, &fr(0)).unwrap();
    }

    /// The first child's counter starts from 0 (catalog 75, main's ruling): a child that takes a root frame
    /// whose counter is 0 gets 1, and one composed with an offset (`FUN_00824FF0`'s unwritten counter, 0) the
    /// next; the A5-filled run gives `0xA5A5A5A6` for the first (`explore_0xA5A5A5A5.txt`).
    #[test]
    fn the_counter_starts_from_zero() {
        let mut host = ng();
        let at_root = LinkFrame { pos: [1.0, 2.0, 3.0], counter: 0, quat: [0.0, 0.0, 0.0, 1.0] };
        let kids = [(5, rec(0, 5, [0.0; 3])), (6, rec(0, 6, [0.0, 1.0, 0.0]))];
        solve(&mut host, 4, &at_root, &kids).unwrap();
        assert_eq!(host.written.iter().map(|(k, fr)| (*k, fr.counter)).collect::<Vec<_>>(), vec![(5, 1), (6, 2)]);
        assert_eq!(host.written[1].1.pos, [1.0, 3.0, 3.0]);
    }

    /// NEG: a child without a SceneObject row stops the solve naming the path not ported.
    #[test]
    fn a_child_without_a_row_is_an_error() {
        let mut host = ng();
        host.no_row = Some(HERO);
        let boat = f([0xC4D7_DEED, 0xC211_6D8A, 0x4501_4CA7, 0x0000_04EF, 0x3A4C_CE0C, 0x3EAB_C7B4, 0x3BAC_093E, 0x3F71_2862]);
        let kids = host.children(BOAT, ROOT_CHILDREN).unwrap();
        let err = solve(&mut host, BOAT, &boat, &kids).unwrap_err();
        assert!(err.contains("0x004FC5C7") && err.contains("0x40004E98"), "{err}");
    }

    #[test]
    fn the_frames_of_a_row_and_of_get_transform() {
        let row = LinkFrame::of_row([1.0, 2.0, 3.0], [0, 0, 0, 32000]);
        assert_eq!((row.counter, row.quat), (2, [0.0, 0.0, 0.0, 1.0]));
        let r = mercs2_core::RuntimeSceneObject { pos: [4.0; 3], stamp: 0x4EE, quat: [0.0, 0.0, 0.0, 1.0], wake_radius: 0, model_instance: 0, render_object: 0, render_countdown: 0 };
        assert_eq!(LinkFrame::get_transform(Some(&r), Some(([1.0; 3], [0, 0, 0, 32000]))).unwrap().counter, 0x4EF);
        assert_eq!(LinkFrame::get_transform(None, Some(([1.0; 3], [0, 0, 0, 32000]))).unwrap().counter, 2);
        assert!(LinkFrame::get_transform(None, None).is_none());
    }
}
