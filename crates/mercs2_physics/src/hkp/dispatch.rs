//! The collision dispatcher's agent3 tables as pc-v10 holds them (`hkpCollisionDispatcher`, vtable
//! `0xB581BC`): the discrete agent3 type table and the agent3 records the narrowphase dispatches by.
//!
//! The dispatcher is the object at `0x2021D930`, dumped by `disp2.py` of the notes repo's
//! [`havok_contact/n5/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/tree/main/docs/reverse_engineer/havok_contact/n5)
//! from the captures `20261103_new-game-first-mission-start.dmp` (`disp_ng.txt`) and
//! `20261021_chris-jacobs-flying-winch.dmp` (`disp_wi.txt`); the two dumps are byte-identical (`cmp`
//! rc 0). The registration that fills it (`FUN_008BF130`, with the alternate-type collapsing of
//! `FUN_008BFAA0` / `FUN_008C4C20`) runs at world setup, so the tables are the captured bytes, not
//! derived (`convex_convex.md` §1.1). The predictive table (`+0x12B0`) is read only when quality info
//! `+0x10` ≠ 0, which the narrowphase refuses, so it is not held.
//!
//! The two constants were written by `gen_tbl.py`
//! ([`havok_contact/n7/gate/dispatch/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/tree/main/docs/reverse_engineer/havok_contact/n7/gate/dispatch))
//! from `disp_ng.txt` (the 32 rows of `table agent3 0xeb0`, and words 0, 1, 10, 11 and 16 of each of the
//! 15 agent3 records).

/// `dispatcher + 0xEB0`: the discrete agent3 type of a shape pair, `[typeA][typeB]` on the shapes'
/// actual types (`+0x0C`), as `FUN_00909000` (`0x909022`), `FUN_0090CF30` (`0x90D20B`..`0x90D236`) and
/// `FUN_0090C290` (`0x90C535`..`0x90C55A`) index it (`tbl[typeA·32 + typeB]`).
pub const AGENT3_TABLE: [[u8; 32]; 32] = [
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [0, 10, 10, 11, 10, 10, 10, 10, 1, 3, 8, 3, 10, 10, 1, 1, 1, 1, 1, 10, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 10, 1, 11, 10, 1, 1, 10, 1, 3, 8, 3, 10, 10, 1, 1, 1, 1, 1, 10, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 11, 11, 11, 11, 11, 11, 11, 1, 3, 8, 3, 11, 11, 1, 1, 1, 1, 1, 11, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 10, 10, 11, 10, 10, 13, 10, 1, 3, 8, 3, 10, 10, 1, 1, 1, 1, 1, 10, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 10, 1, 11, 10, 12, 10, 10, 1, 3, 8, 3, 10, 10, 1, 1, 1, 1, 1, 10, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 10, 1, 11, 14, 10, 1, 10, 1, 3, 8, 3, 10, 10, 1, 1, 1, 1, 1, 10, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 10, 10, 11, 10, 10, 10, 10, 1, 3, 8, 3, 10, 10, 1, 1, 1, 1, 1, 10, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 9, 9, 9, 9, 1, 1, 1, 9, 1, 1, 1, 1, 1, 1, 9, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 2, 2, 2, 2, 2, 2, 2, 9, 9, 9, 9, 2, 2, 2, 9, 2, 2, 2, 2, 2, 2, 9, 1, 2, 2, 2, 2, 1, 1, 2, 2],
    [0, 7, 7, 7, 7, 7, 7, 7, 9, 9, 9, 9, 7, 7, 7, 9, 7, 7, 7, 7, 7, 7, 9, 7, 7, 7, 7, 7, 1, 1, 7, 7],
    [0, 2, 2, 2, 2, 2, 2, 2, 9, 9, 9, 9, 2, 2, 2, 9, 2, 2, 2, 2, 2, 2, 9, 1, 2, 2, 2, 2, 1, 1, 2, 2],
    [0, 10, 10, 11, 10, 10, 10, 10, 1, 3, 8, 3, 10, 10, 1, 1, 1, 1, 1, 10, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 10, 10, 11, 10, 10, 10, 10, 1, 3, 8, 3, 10, 10, 1, 1, 1, 1, 1, 10, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 1, 3, 8, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 9, 9, 9, 9, 1, 1, 1, 9, 1, 1, 1, 1, 1, 1, 9, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 1, 3, 8, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 1, 3, 8, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 1, 3, 8, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 10, 10, 11, 10, 10, 10, 10, 1, 3, 8, 3, 10, 10, 1, 1, 1, 1, 1, 10, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 1, 3, 8, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 4, 4, 4, 4, 4, 4, 4, 1, 3, 8, 3, 4, 4, 1, 1, 1, 1, 1, 4, 1, 6, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 9, 9, 9, 9, 1, 1, 1, 9, 1, 1, 1, 1, 1, 1, 9, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 8, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 1, 3, 8, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 1, 3, 8, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 1, 3, 8, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 1, 3, 8, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 1, 3, 8, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1, 1, 3, 8, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
];

/// One agent3 record (`dispatcher + 0x16B0 + 0x50·t`), the words the narrowphase reads: slot 0 create
/// (`+0x00`), slot 1 destroy (`+0x04`), slot 10 the separating-normal update (`+0x28`, nonzero makes an
/// entry a TIM entry: `FUN_009090C0` `0x9091CF`, `FUN_0090CF30`, `FUN_0090C290`), slot 11 process
/// (`+0x2C`), and `+0x40`, which flips the pair when it is 2 (`FUN_00909000` `0x909044`, `FUN_0090CF30`
/// `0x90D246`, `FUN_0090C290` `0x90C572`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Agent3Record {
    pub create: u32,
    pub destroy: u32,
    pub process: u32,
    pub sep_normal: u32,
    pub flip: u32,
}

/// The record `+0x40` value that flips a pair.
pub const FLIP: u32 = 2;

/// The 15 agent3 records of the dispatcher (`+0xEA0` = 15).
pub const AGENT3_RECORDS: [Agent3Record; 15] = [
    Agent3Record { create: 0x8C3E90, destroy: 0x8C3EA0, process: 0x8C3EB0, sep_normal: 0x000000, flip: 0 },
    Agent3Record { create: 0x8D20E0, destroy: 0x8D1FC0, process: 0x8D2150, sep_normal: 0x000000, flip: 0 },
    Agent3Record { create: 0x925540, destroy: 0x925320, process: 0x9089A0, sep_normal: 0x000000, flip: 2 },
    Agent3Record { create: 0x925540, destroy: 0x925320, process: 0x9089A0, sep_normal: 0x000000, flip: 1 },
    Agent3Record { create: 0x9256C0, destroy: 0x9256F0, process: 0x925840, sep_normal: 0x9257F0, flip: 2 },
    Agent3Record { create: 0x9256C0, destroy: 0x9256F0, process: 0x925840, sep_normal: 0x9257F0, flip: 1 },
    Agent3Record { create: 0x9256C0, destroy: 0x9256F0, process: 0x925840, sep_normal: 0x9257F0, flip: 0 },
    Agent3Record { create: 0x925540, destroy: 0x925320, process: 0x925410, sep_normal: 0x000000, flip: 2 },
    Agent3Record { create: 0x925540, destroy: 0x925320, process: 0x925410, sep_normal: 0x000000, flip: 1 },
    Agent3Record { create: 0x925540, destroy: 0x925320, process: 0x927710, sep_normal: 0x000000, flip: 0 },
    Agent3Record { create: 0x901380, destroy: 0x901360, process: 0x901510, sep_normal: 0x9013E0, flip: 0 },
    Agent3Record { create: 0x901CD0, destroy: 0x901360, process: 0x901EE0, sep_normal: 0x9013E0, flip: 0 },
    Agent3Record { create: 0x902BA0, destroy: 0x902C20, process: 0x902C40, sep_normal: 0x000000, flip: 0 },
    Agent3Record { create: 0x907390, destroy: 0x907410, process: 0x907720, sep_normal: 0x907430, flip: 2 },
    Agent3Record { create: 0x907390, destroy: 0x907410, process: 0x907720, sep_normal: 0x907430, flip: 1 },
];

/// The agent3 types the narrowphase names. #2: the flipped bv-tree agent (MOPP on A), whose process is #3's.
pub const AGENT_BV_TREE_FLIPPED: u8 = 2;
/// #3: convex vs bv-tree (MOPP).
pub const AGENT_BV_TREE: u8 = 3;
/// #7: the flipped shape-vs-list agent.
pub const AGENT_SHAPE_LIST_FLIPPED: u8 = 7;
/// #8: shape vs list.
pub const AGENT_SHAPE_LIST: u8 = 8;
/// #9: list vs list.
pub const AGENT_LIST_LIST: u8 = 9;
/// #10: the convex agent (any convex against a triangle or a convex).
pub const AGENT_CONVEX: u8 = 10;
/// #1: the bridge to the agent2 family.
pub const AGENT_BRIDGE: u8 = 1;

/// The agent3 type of (typeA, typeB) in the discrete table.
pub fn agent3_type(type_a: u8, type_b: u8) -> u8 {
    AGENT3_TABLE[usize::from(type_a)][usize::from(type_b)]
}

/// The record of agent3 type `t`.
pub fn agent3_record(t: u8) -> &'static Agent3Record {
    AGENT3_RECORDS.get(usize::from(t)).unwrap_or_else(|| panic!("agent3 type {t} past the dispatcher's {} records", AGENT3_RECORDS.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hkp::shape::{SHAPE_BOX, SHAPE_CAPSULE, SHAPE_CONVEX_TRANSLATE, SHAPE_CONVEX_VERTICES, SHAPE_LIST, SHAPE_MOPP, SHAPE_TRANSFORM, SHAPE_TRIANGLE};

    /// The cells `convex_convex.md` §1.1 reads out of the dump, and the records' flips and TIM slots.
    #[test]
    fn the_cells_the_spec_names() {
        assert_eq!(agent3_type(SHAPE_LIST, SHAPE_LIST), AGENT_LIST_LIST);
        assert_eq!(agent3_type(SHAPE_LIST, SHAPE_CONVEX_VERTICES), AGENT_SHAPE_LIST_FLIPPED);
        assert_eq!(agent3_type(SHAPE_CONVEX_VERTICES, SHAPE_LIST), AGENT_SHAPE_LIST);
        assert_eq!(agent3_type(SHAPE_CONVEX_TRANSLATE, SHAPE_LIST), AGENT_SHAPE_LIST);
        assert_eq!(agent3_type(SHAPE_CONVEX_VERTICES, SHAPE_CONVEX_VERTICES), AGENT_CONVEX);
        assert_eq!(agent3_type(SHAPE_CONVEX_VERTICES, SHAPE_TRIANGLE), AGENT_CONVEX);
        assert_eq!(agent3_type(SHAPE_CONVEX_VERTICES, SHAPE_MOPP), AGENT_BV_TREE);
        assert_eq!(agent3_type(SHAPE_MOPP, SHAPE_CONVEX_VERTICES), AGENT_BV_TREE_FLIPPED);
        assert_eq!(agent3_type(SHAPE_MOPP, SHAPE_MOPP), AGENT_LIST_LIST);
        assert_eq!(agent3_type(SHAPE_BOX, SHAPE_BOX), 12);
        assert_eq!(agent3_type(SHAPE_CAPSULE, SHAPE_TRIANGLE), 14);
        assert_eq!(agent3_type(SHAPE_CONVEX_VERTICES, SHAPE_TRANSFORM), AGENT_BRIDGE);
        for (t, flip) in [(1, 0), (2, 2), (3, 1), (7, 2), (8, 1), (9, 0), (10, 0)] {
            assert_eq!(agent3_record(t).flip, flip, "agent3 #{t} +0x40");
        }
        assert_ne!(agent3_record(AGENT_CONVEX).sep_normal, 0);
        assert_eq!(agent3_record(AGENT_BV_TREE).sep_normal, 0);
    }
}
