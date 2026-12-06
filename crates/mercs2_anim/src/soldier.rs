//! The soldier stance-locomotion node `LandMovement` (vtable `0xBD2FE0`, `0x1610` bytes): the node every Upright human
//! without the Civ label gets, the hero on foot among them (`blend_graph.md` §2 of the NPC-actors notes,
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/blend_graph.md>).
//!
//! Ported from the exe's bytes: the constructor `0x73A130` ([`LandMovement::new`]). Gated by `tests/soldier_ctor_gates.rs`
//! against `0x73A130` run in the notes emulator (`gates/a8_soldier_ctor_emu.py`), whose output the new-game capture's 28
//! never-owned pool nodes equal on every bit the constructor defines. Not ported yet: Init `0x73B550`, Update `0x73CC40`,
//! Evaluate, the Subtract (`0xBD3520`) and Hand Fixup (`0xBD3580`) nodes' Init and Evaluate.
//!
//! The graph: 39 samplers feed ten blends; two Subtract nodes take the aim pose relative to its reference; the blend
//! "MoveAim" (`+0x11B8`) mixes movement, loose movement, aim and the no-aim additive; Hand Fixup, the blend "PostIK", the
//! root fixup, Foot Placement and the Result follow. A node is named by its offset in the `0x1610` bytes; a blend track's
//! source is the offset of the node feeding it. The node keeps the address of each of its blend tracks in its own words
//! ([`TRACK_FIELDS`]: `+0x11A8` is the MoveAim track fed by the aim blend, whose full weight the aim bit `0x74054E` tests).

use crate::foot_placement::FootPlacement;
use crate::graph::{Blend, GlobalSrt, Sampler};

/// The node's size in bytes (`0x84AC20(0x1610, 1)` at `0x248B957`).
pub const NODE_SIZE: u32 = 0x1610;

/// The samplers (`0xBD3330`, `0x50` bytes) by node offset, in constructor order: the inline ones `0x73A1AE..0x73A902`, then
/// the `0x743F20` calls `0x73A96A..0x73AB61`.
pub const SAMPLERS: [u32; 39] = [
    0x3C, 0x8C, 0xDC, 0x12C, 0x17C, 0x1CC, 0x21C, 0x26C, 0x2BC, // bank A
    0x3A4, 0x3F4, 0x444, 0x494, 0x4E4, 0x534, 0x584, 0x5D4, 0x624, // bank A reference
    0x70C, 0x75C, 0x7AC, 0x7FC, 0x84C, 0x89C, 0x8EC, // loose movement
    0x9CC, 0xA1C, 0xA6C, 0xABC, // sweep low
    0xB90, 0xBE0, 0xC30, 0xC80, // sweep mid
    0xD54, 0xDA4, 0xDF4, 0xE44, // sweep high
    0x104C, 0x109C,
];

/// One blend of the node: its offset, the name the constructor passes (`0x738420`'s stacked argument), its track count and the
/// nodes feeding its tracks in slot order, and the slots whose mode is 1 (`(flags & 0xF9) | 1`).
pub struct BlendSpec {
    pub offset: u32,
    pub name: &'static str,
    pub sources: &'static [u32],
    pub mode1: &'static [usize],
    /// The node word holding the address of track 0; track `i` at `+4 * i`.
    pub track_field: u32,
}

/// The blends in constructor order (`0x738420` at `0x73A543`, `0x73A95A`, `0x73A9DE`, `0x73AA32`, `0x73AA86`, `0x73AADA`,
/// `0x73AAEE`, `0x73AB41`, `0x73ABB4`, `0x73ABC8`, `0x73ABE9`), with the add-track (`0x7385A0`) and connect (`0x7369E0`) calls
/// of `0x73ADDF..0x73B4BC`.
pub const BLENDS: [BlendSpec; 11] = [
    BlendSpec {
        offset: 0x30C,
        name: "AimMovementNodes",
        sources: &[0x3C, 0x8C, 0xDC, 0x12C, 0x17C, 0x1CC, 0x21C, 0x26C, 0x2BC],
        mode1: &[],
        track_field: 0x380,
    },
    BlendSpec {
        offset: 0x674,
        name: "AimReferenceNodes",
        sources: &[0x3A4, 0x3F4, 0x444, 0x494, 0x4E4, 0x534, 0x584, 0x5D4, 0x624],
        mode1: &[],
        track_field: 0x6E8,
    },
    BlendSpec {
        offset: 0x93C,
        name: "LooseMovementNodes",
        sources: &[0x70C, 0x75C, 0x7AC, 0x7FC, 0x84C, 0x89C, 0x8EC],
        mode1: &[],
        track_field: 0x9B0,
    },
    BlendSpec { offset: 0xB0C, name: "AimNodes_SweepLow", sources: &[0x9CC, 0xA1C, 0xA6C, 0xABC], mode1: &[], track_field: 0xB80 },
    BlendSpec { offset: 0xCD0, name: "AimNodes_SweepMid", sources: &[0xB90, 0xBE0, 0xC30, 0xC80], mode1: &[], track_field: 0xD44 },
    BlendSpec { offset: 0xE94, name: "AimNodes_SweepHigh", sources: &[0xD54, 0xDA4, 0xDF4, 0xE44], mode1: &[], track_field: 0xF08 },
    BlendSpec { offset: 0xF18, name: "AimNodes_StaticSweep", sources: &[0xB0C, 0xCD0, 0xE94], mode1: &[], track_field: 0xF8C },
    BlendSpec { offset: 0xFD0, name: "AimNodes", sources: &[0xF18, 0xF98], mode1: &[1], track_field: 0x1044 },
    BlendSpec { offset: 0x1124, name: "TTNoAimNodes", sources: &[0x104C, 0x10EC], mode1: &[1], track_field: 0x1198 },
    BlendSpec { offset: 0x11B8, name: "MoveAim", sources: &[0x30C, 0x93C, 0xFD0, 0x1124], mode1: &[], track_field: 0x11A0 },
    BlendSpec { offset: 0x13F0, name: "PostIK", sources: &[0x1230, 0x11B8], mode1: &[], track_field: 0x11B0 },
];

/// The Subtract nodes (`0xBD3520`): offset and the nodes on input ports 0 and 1 (`0x73B2BF..0x73B2EA`, `0x73B34D..0x73B374`).
pub const SUBTRACTS: [(u32, [u32; 2]); 2] = [(0xF98, [0x30C, 0x674]), (0x10EC, [0x75C, 0x109C])];
/// Hand Fixup (`0x7484D0`, vtable `0xBD3580`) at `+0x1230`: input 0 MoveAim, input 1 the mid sweep (`0x73B440..0x73B47A`).
pub const HAND_FIXUP: (u32, [u32; 2]) = (0x1230, [0x11B8, 0xCD0]);
/// GlobalSRT Fixup (`0x744390`) at `+0x1464`, fed by PostIK (`0x73B4C1`).
pub const GLOBAL_SRT: (u32, u32) = (0x1464, 0x13F0);
/// Foot Placement (`0x744B70`) at `+0x14C4`: both inputs the root fixup (`0x73B4E0..0x73B51A`).
pub const FOOT: (u32, [u32; 2]) = (0x14C4, [0x1464, 0x1464]);
/// The Result (vtable `0xBD2E00`, `0x73AC0A..0x73AC37`) at `+0x1534`, fed by Foot Placement (`0x73B51F`); the node's output
/// (`+0x28`, `0x73B545`).
pub const RESULT: (u32, u32) = (0x1534, 0x14C4);

/// The node words that hold a blend track's address: `(word offset, blend offset, slot)`, from [`BLENDS`]' `track_field`s.
pub fn track_fields() -> Vec<(u32, u32, usize)> {
    BLENDS.iter().flat_map(|b| (0..b.sources.len()).map(move |i| (b.track_field + 4 * i as u32, b.offset, i))).collect()
}

/// One of Hand Fixup's two `0x40`-byte blocks (`+0x60` and `+0xA0`), as the constructor leaves them. What Hand Fixup does
/// with them (Init `0x748750`, Evaluate) is not ported, so the fields carry their offsets, not meanings.
#[derive(Clone, Debug, PartialEq)]
pub struct HandFixupBlock {
    /// `+0x00..+0x05`: three words of `0xFFFF`.
    pub bones: [u16; 3],
    /// `+0x10..+0x1C`: the four floats at `0xB132F0` (all 0.0).
    pub v10: [f32; 4],
    /// `+0x20`: `-1.0` (`[0xDFDB5C]`).
    pub f20: f32,
    /// `+0x24..+0x2C`: 1.0.
    pub v24: [f32; 3],
    /// `+0x30..+0x3C`: the four floats at `0xB132F0` again.
    pub v30: [f32; 4],
}

/// The Hand Fixup node's state as `0x7484D0` constructs it (`0x7484D0..0x748723`).
#[derive(Clone, Debug, PartialEq)]
pub struct HandFixup {
    /// `+0x48`, `+0x4C`: 0.
    pub w48: [u32; 2],
    /// `+0x60` and `+0xA0`.
    pub blocks: [HandFixupBlock; 2],
    /// `+0xE0`: 0.
    pub b_e0: u8,
    /// `+0xE4..+0xEC`: 0.0.
    pub v_e4: [f32; 3],
    /// `+0xF0`: `add [eax+0xF0], 1` on memory `0x84AC20` does not clear (retail-defect catalog #88): held as the zeroed
    /// memory's 1.
    pub counter_f0: u32,
    /// `+0xF4..+0x100`: (0, 0, 0, 1).
    pub q_f4: [f32; 4],
    /// `+0x190..+0x198`: 0.0.
    pub v_190: [f32; 3],
    /// `+0x19C`: as `+0xF0` (catalog #88).
    pub counter_19c: u32,
    /// `+0x1A0..+0x1AC`: (0, 0, 0, 1).
    pub q_1a0: [f32; 4],
    /// `+0x1B0`, `+0x1B1`: 0.
    pub b_1b0: [u8; 2],
}

impl HandFixup {
    /// `0x7484D0`.
    pub fn constructed() -> HandFixup {
        let block = HandFixupBlock { bones: [0xFFFF; 3], v10: [0.0; 4], f20: -1.0, v24: [1.0; 3], v30: [0.0; 4] };
        HandFixup {
            w48: [0; 2],
            blocks: [block.clone(), block],
            b_e0: 0,
            v_e4: [0.0; 3],
            counter_f0: 1,
            q_f4: [0.0, 0.0, 0.0, 1.0],
            v_190: [0.0; 3],
            counter_19c: 1,
            q_1a0: [0.0, 0.0, 0.0, 1.0],
            b_1b0: [0; 2],
        }
    }
}

/// The soldier node.
#[derive(Clone, Debug, PartialEq)]
pub struct LandMovement {
    /// `+0x2C`: the entity guid (0 until Init).
    pub guid: u32,
    /// The samplers, in [`SAMPLERS`] order.
    pub samplers: Vec<Sampler>,
    /// The blends, in [`BLENDS`] order.
    pub blends: Vec<Blend>,
    /// `+0x1230`.
    pub hand_fixup: HandFixup,
    /// `+0x1464`.
    pub global_srt: GlobalSrt,
    /// `+0x14C4`.
    pub foot: FootPlacement,
    /// `+0x1600`: the soldier pool hands this node out (`0x248B98B` writes 1 after the constructor's 0); the controller build
    /// reads it at `0x689DFD`.
    pub pooled: bool,
}

impl LandMovement {
    /// The constructor `0x73A130(node)` with `eax` = `owner` (the pool wrapper's `+0x10` address, which every sub-node and
    /// blend track keeps at `+0x24` / `+0x20`): the samplers in their constructed state with no guid; each blend allocated
    /// with its track count, every track added at weight 1.0 (`0x7385A0`) and fed by its [`BlendSpec::sources`] node, the
    /// [`BlendSpec::mode1`] tracks switched to mode 1 (`0x73B30F`, `0x73B3A8`); Hand Fixup, the root fixup (bone 0) and Foot
    /// Placement constructed; the Result fed by Foot Placement. The sub-nodes' bytes the constructor does not write keep
    /// what the allocator handed out (`0x84AC20` does not clear); the port holds them as zero (catalog #88).
    pub fn new(owner: u32) -> Result<LandMovement, String> {
        let mut blends = Vec::with_capacity(BLENDS.len());
        for spec in &BLENDS {
            let mut blend = Blend::new(spec.sources.len(), owner);
            for (i, &src) in spec.sources.iter().enumerate() {
                let slot = blend.add_track(1.0)?;
                if slot != i {
                    return Err(format!("blend {} took slot {slot} for its track {i}", spec.name));
                }
                let t = &mut blend.slots_mut()[slot];
                t.source = Some(src);
                if spec.mode1.contains(&i) {
                    t.flags = (t.flags & 0xF9) | 1;
                }
            }
            blends.push(blend);
        }
        Ok(LandMovement {
            guid: 0,
            samplers: vec![Sampler::new(); SAMPLERS.len()],
            blends,
            hand_fixup: HandFixup::constructed(),
            global_srt: GlobalSrt::new(0),
            foot: FootPlacement::constructed(),
            pooled: false,
        })
    }

    /// The blend at node offset `offset`.
    pub fn blend(&self, offset: u32) -> Option<&Blend> {
        BLENDS.iter().position(|b| b.offset == offset).map(|i| &self.blends[i])
    }

    /// The sampler at node offset `offset`.
    pub fn sampler(&self, offset: u32) -> Option<&Sampler> {
        SAMPLERS.iter().position(|&s| s == offset).map(|i| &self.samplers[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_track_field_names_a_slot_of_its_blend() {
        let n = LandMovement::new(0).unwrap();
        for (word, blend, slot) in track_fields() {
            let b = n.blend(blend).unwrap();
            assert!(slot < b.slots().len(), "+0x{word:X}");
            assert_eq!(b.active()[slot], slot);
        }
        assert_eq!(track_fields().len(), 50);
        assert_eq!(track_fields().iter().find(|f| f.0 == 0x11A8), Some(&(0x11A8, 0x11B8, 2)));
    }

    #[test]
    fn every_source_is_a_node_of_the_graph() {
        let nodes: Vec<u32> = SAMPLERS
            .iter()
            .copied()
            .chain(BLENDS.iter().map(|b| b.offset))
            .chain(SUBTRACTS.iter().map(|s| s.0))
            .chain([HAND_FIXUP.0, GLOBAL_SRT.0, FOOT.0])
            .collect();
        for b in &BLENDS {
            for s in b.sources {
                assert!(nodes.contains(s), "{} source 0x{s:X}", b.name);
            }
        }
        for s in SUBTRACTS.iter().flat_map(|s| s.1).chain(HAND_FIXUP.1).chain([GLOBAL_SRT.1, RESULT.1]).chain(FOOT.1) {
            assert!(nodes.contains(&s), "0x{s:X}");
        }
    }
}
