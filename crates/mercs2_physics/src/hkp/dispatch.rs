//! The collision dispatcher's agent3 tables as pc-v10 holds them (`hkpCollisionDispatcher`, vtable
//! `0xB581BC`): the discrete agent3 type table and the agent3 records the narrowphase dispatches by,
//! and the agent2 type table and records a caching phantom's agents are created from.
//!
//! The dispatcher is the object at `0x2021D930`, dumped by `disp2.py` of the notes repo's
//! [`havok_contact/n5/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/tree/main/docs/reverse_engineer/havok_contact/n5)
//! from the captures `20261103_new-game-first-mission-start.dmp` (`disp_ng.txt`) and
//! `20261021_chris-jacobs-flying-winch.dmp` (`disp_wi.txt`); the two dumps are byte-identical (`cmp`
//! rc 0). The registration that fills it (`FUN_008BF130`, with the alternate-type collapsing of
//! `FUN_008BFAA0` / `FUN_008C4C20`) runs at world setup, so the tables are the captured bytes, not
//! derived (`convex_convex.md` §1.1). The predictive table (`+0x12B0`) replaces it when the collision
//! input's `+0x10` (the pair's quality info `+0x10`) is nonzero.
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

/// `dispatcher + 0x1A0`: the agent2 type of a shape pair, `tbl[typeA·0x20 + typeB]` on the two shapes'
/// actual types (`+0x0C`), as hkpCachingShapePhantom's addOverlappingCollidable `0x8E7BD0` indexes it with
/// the phantom's shape as A (`0x8E7C55`..`0x8E7C7B`). Written by the notes repo's
/// [`character_proxy/gates/agent2_tables.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/tree/main/docs/reverse_engineer/character_proxy/gates)
/// from the dispatcher `0x2021D930` of `20261021_clean-load-chris-jacobs-7-percent.dmp`; the mid-mission
/// and new-game captures print the same table and records byte for byte.
pub const AGENT2_TABLE: [[u8; 32]; 32] = [
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [0, 29, 29, 29, 29, 29, 29, 29, 16, 12, 19, 14, 29, 29, 24, 16, 0, 0, 0, 29, 3, 21, 16, 43, 24, 0, 1, 24, 25, 28, 0, 0],
    [0, 29, 31, 29, 35, 37, 33, 29, 16, 12, 19, 14, 29, 29, 24, 16, 0, 0, 0, 29, 3, 21, 16, 43, 24, 0, 1, 24, 25, 28, 0, 0],
    [0, 29, 29, 29, 29, 29, 29, 29, 16, 12, 19, 14, 29, 29, 24, 16, 0, 0, 0, 29, 3, 21, 16, 43, 24, 0, 1, 24, 25, 28, 0, 0],
    [0, 29, 34, 29, 29, 29, 39, 29, 16, 12, 19, 14, 29, 29, 24, 16, 0, 0, 0, 29, 41, 21, 16, 43, 24, 0, 1, 24, 25, 28, 0, 0],
    [0, 29, 36, 29, 29, 30, 29, 29, 16, 12, 19, 14, 29, 29, 24, 16, 0, 0, 0, 29, 3, 21, 16, 43, 24, 0, 1, 24, 25, 28, 0, 0],
    [0, 29, 32, 29, 40, 29, 38, 29, 16, 12, 19, 14, 29, 29, 24, 16, 0, 0, 0, 29, 3, 21, 16, 43, 24, 0, 1, 24, 25, 28, 0, 0],
    [0, 29, 29, 29, 29, 29, 29, 29, 16, 12, 19, 14, 29, 29, 24, 16, 0, 0, 0, 29, 3, 21, 16, 43, 24, 0, 1, 24, 25, 28, 0, 0],
    [0, 17, 17, 17, 17, 17, 17, 17, 17, 17, 19, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 25, 28, 17, 17],
    [0, 11, 11, 11, 11, 11, 11, 11, 16, 7, 19, 9, 11, 11, 5, 16, 5, 5, 5, 11, 5, 5, 16, 45, 5, 5, 5, 5, 25, 28, 5, 5],
    [0, 18, 18, 18, 18, 18, 18, 18, 18, 18, 19, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 25, 28, 18, 18],
    [0, 13, 13, 13, 13, 13, 13, 13, 16, 8, 19, 15, 13, 13, 8, 16, 8, 8, 8, 13, 8, 8, 16, 45, 8, 8, 8, 8, 25, 28, 8, 8],
    [0, 29, 29, 29, 29, 29, 29, 29, 16, 12, 19, 14, 29, 29, 24, 16, 0, 0, 0, 29, 3, 21, 16, 43, 24, 0, 1, 24, 25, 28, 0, 0],
    [0, 29, 29, 29, 29, 29, 29, 29, 16, 12, 19, 14, 29, 29, 24, 16, 0, 0, 0, 29, 3, 21, 16, 43, 24, 0, 1, 24, 25, 28, 0, 0],
    [0, 23, 23, 23, 23, 23, 23, 23, 16, 6, 19, 9, 23, 23, 0, 16, 0, 0, 0, 23, 3, 0, 16, 0, 0, 23, 1, 0, 25, 28, 0, 0],
    [0, 17, 17, 17, 17, 17, 17, 17, 17, 17, 19, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 25, 28, 17, 17],
    [0, 0, 0, 0, 0, 0, 0, 0, 16, 6, 19, 9, 0, 0, 0, 16, 0, 0, 0, 0, 3, 0, 16, 0, 0, 0, 1, 0, 25, 28, 0, 0],
    [0, 0, 0, 0, 0, 0, 0, 0, 16, 6, 19, 9, 0, 0, 0, 16, 0, 0, 0, 0, 3, 0, 16, 0, 0, 0, 1, 0, 25, 28, 0, 0],
    [0, 0, 0, 0, 0, 0, 0, 0, 16, 6, 19, 9, 0, 0, 0, 16, 0, 0, 0, 0, 3, 0, 16, 0, 0, 0, 1, 0, 25, 28, 0, 0],
    [0, 29, 29, 29, 29, 29, 29, 29, 16, 12, 19, 14, 29, 29, 24, 16, 0, 0, 0, 29, 3, 21, 16, 43, 24, 0, 1, 24, 25, 28, 0, 0],
    [0, 4, 4, 4, 42, 4, 4, 4, 16, 6, 19, 9, 4, 4, 4, 16, 4, 4, 4, 4, 4, 4, 16, 4, 4, 4, 4, 4, 25, 28, 4, 4],
    [0, 20, 20, 20, 20, 20, 20, 20, 16, 6, 19, 9, 20, 20, 0, 16, 0, 0, 0, 20, 3, 22, 16, 0, 0, 0, 1, 0, 25, 28, 0, 0],
    [0, 17, 17, 17, 17, 17, 17, 17, 17, 17, 19, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 25, 28, 17, 17],
    [0, 44, 44, 44, 44, 44, 44, 44, 16, 46, 19, 46, 44, 44, 0, 16, 0, 0, 0, 44, 3, 0, 16, 0, 0, 0, 1, 0, 25, 28, 0, 0],
    [0, 23, 23, 23, 23, 23, 23, 23, 16, 6, 19, 9, 23, 23, 0, 16, 0, 0, 0, 23, 3, 0, 16, 0, 0, 23, 1, 0, 25, 28, 0, 0],
    [0, 0, 0, 0, 0, 0, 0, 0, 16, 6, 19, 9, 0, 0, 24, 16, 0, 0, 0, 0, 3, 0, 16, 0, 24, 0, 1, 24, 25, 28, 0, 0],
    [0, 2, 2, 2, 2, 2, 2, 2, 16, 6, 19, 9, 2, 2, 2, 16, 2, 2, 2, 2, 3, 2, 16, 2, 2, 2, 2, 2, 25, 28, 2, 2],
    [0, 23, 23, 23, 23, 23, 23, 23, 16, 6, 19, 9, 23, 23, 0, 16, 0, 0, 0, 23, 3, 0, 16, 0, 0, 23, 1, 0, 25, 28, 0, 0],
    [0, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 28, 26, 26],
    [0, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 28, 27, 27],
    [0, 0, 0, 0, 0, 0, 0, 0, 16, 6, 19, 9, 0, 0, 0, 16, 0, 0, 0, 0, 3, 0, 16, 0, 0, 0, 1, 0, 25, 28, 0, 0],
    [0, 0, 0, 0, 0, 0, 0, 0, 16, 6, 19, 9, 0, 0, 0, 16, 0, 0, 0, 0, 3, 0, 16, 0, 0, 0, 1, 0, 25, 28, 0, 0],
];

/// One agent2 record (`dispatcher + 0x9A0 + 0x14·t`): its four functions (`+0x00` create, the slot
/// `0x8E7BD0` calls; `+0x04`, `+0x08`, `+0x0C`, whose roles are Havok 5.5's getPenetrations /
/// getClosestPoints / linearCast order, HK) and the dword `+0x10`, whose low two bytes the
/// registration writes (the high two differ from record to record and are not read here).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Agent2Record {
    pub create: u32,
    pub get_penetrations: u32,
    pub get_closest_points: u32,
    pub linear_cast: u32,
    pub flags: u32,
}

/// The dispatcher's agent2 records 0..=46 (every type the table names, and #10, which it does not).
///
/// Four of the registration's record fillers are these rows as code: `0x8AEB70` writes the row whose create is
/// `0x8AEB20` (words 0..3, and `+0x10` / `+0x11` = 1, 1), `0x8B27A0` the row of create `0x8B2000` (words 0..3),
/// `0x8B8E00` the row of create `0x8B7870` (words 0..3, `+0x10` / `+0x11` = 0, 0) and `0x8B8E30` the row of create
/// `0x8B7920` (words 0..3, `+0x10` / `+0x11` = 1, 0).
pub const AGENT2_RECORDS: [Agent2Record; 47] = [
    Agent2Record { create: 0x8D2240, get_penetrations: 0x8D2220, get_closest_points: 0x8D2210, linear_cast: 0x8D2230, flags: 0x00000100 },
    Agent2Record { create: 0x8C09C0, get_penetrations: 0x8C0B40, get_closest_points: 0x8C0B80, linear_cast: 0x8C0BC0, flags: 0x00000101 },
    Agent2Record { create: 0x8BFF10, get_penetrations: 0x8C0860, get_closest_points: 0x8C0580, linear_cast: 0x8C0290, flags: 0x00000100 },
    Agent2Record { create: 0x8C1D40, get_penetrations: 0x8C1E20, get_closest_points: 0x8C1E60, linear_cast: 0x8C1EA0, flags: 0x008C0101 },
    Agent2Record { create: 0x8C1D00, get_penetrations: 0x8C1900, get_closest_points: 0x8C1310, linear_cast: 0x8C1600, flags: 0x008C0100 },
    Agent2Record { create: 0x8C7C00, get_penetrations: 0x8BEAD0, get_closest_points: 0x8BEB10, linear_cast: 0x8BEB50, flags: 0x008C0101 },
    Agent2Record { create: 0x8C5800, get_penetrations: 0x8C79E0, get_closest_points: 0x8C77D0, linear_cast: 0x8C75F0, flags: 0x008C0100 },
    Agent2Record { create: 0x8C7C40, get_penetrations: 0x8C79E0, get_closest_points: 0x8C77D0, linear_cast: 0x8C75F0, flags: 0x008C0100 },
    Agent2Record { create: 0x8C7C00, get_penetrations: 0x8BEAD0, get_closest_points: 0x8BEB10, linear_cast: 0x8AA780, flags: 0x008C0001 },
    Agent2Record { create: 0x8C5800, get_penetrations: 0x8C79E0, get_closest_points: 0x8C77D0, linear_cast: 0x8C82C0, flags: 0x008C0000 },
    Agent2Record { create: 0x8C84B0, get_penetrations: 0x8C79E0, get_closest_points: 0x8C77D0, linear_cast: 0x8C82C0, flags: 0x008C0100 },
    Agent2Record { create: 0x8BE7D0, get_penetrations: 0x8BEAD0, get_closest_points: 0x8BEB10, linear_cast: 0x8BEB50, flags: 0x008C0101 },
    Agent2Record { create: 0x8BD860, get_penetrations: 0x8C79E0, get_closest_points: 0x8C77D0, linear_cast: 0x8C75F0, flags: 0x008C0100 },
    Agent2Record { create: 0x8BE7D0, get_penetrations: 0x8BEAD0, get_closest_points: 0x8BEB10, linear_cast: 0x8AA780, flags: 0x008C0101 },
    Agent2Record { create: 0x8BD860, get_penetrations: 0x8C79E0, get_closest_points: 0x8C77D0, linear_cast: 0x8C82C0, flags: 0x008C0100 },
    Agent2Record { create: 0x8C84B0, get_penetrations: 0x8C79E0, get_closest_points: 0x8C77D0, linear_cast: 0x8C82C0, flags: 0x008C0100 },
    Agent2Record { create: 0x8ACE50, get_penetrations: 0x8ACF30, get_closest_points: 0x8ACF70, linear_cast: 0x8ACFB0, flags: 0x008C0101 },
    Agent2Record { create: 0x8ACE10, get_penetrations: 0x8AC970, get_closest_points: 0x8AC520, linear_cast: 0x8AC740, flags: 0x008C0100 },
    Agent2Record { create: 0x8AEB20, get_penetrations: 0x8AC970, get_closest_points: 0x8AC520, linear_cast: 0x8AC740, flags: 0x008A0101 },
    Agent2Record { create: 0x8AEAB0, get_penetrations: 0x8ACF30, get_closest_points: 0x8ACF70, linear_cast: 0x8ACFB0, flags: 0x008A0100 },
    Agent2Record { create: 0x8D0B90, get_penetrations: 0x8D19D0, get_closest_points: 0x8D1A10, linear_cast: 0x8D1A50, flags: 0x008A0101 },
    Agent2Record { create: 0x8D1260, get_penetrations: 0x8D0950, get_closest_points: 0x8D07A0, linear_cast: 0x8D0A60, flags: 0x008A0100 },
    Agent2Record { create: 0x8D1390, get_penetrations: 0x8D0950, get_closest_points: 0x8D07A0, linear_cast: 0x8D0A60, flags: 0x008A0100 },
    Agent2Record { create: 0x8AFDE0, get_penetrations: 0x8B05E0, get_closest_points: 0x8B0620, linear_cast: 0x8B0660, flags: 0x008D0101 },
    Agent2Record { create: 0x8AF050, get_penetrations: 0x8AF090, get_closest_points: 0x8AF400, linear_cast: 0x8AF940, flags: 0x008D0100 },
    Agent2Record { create: 0x8ADC00, get_penetrations: 0x8ADF00, get_closest_points: 0x8ADF40, linear_cast: 0x8ADF80, flags: 0x008C0101 },
    Agent2Record { create: 0x8AD5B0, get_penetrations: 0x8ADB10, get_closest_points: 0x8ADA20, linear_cast: 0x8AD930, flags: 0x008C0100 },
    Agent2Record { create: 0x8AE4C0, get_penetrations: 0x8AE3F0, get_closest_points: 0x8AE420, linear_cast: 0x8AE440, flags: 0x008A0100 },
    Agent2Record { create: 0x8AE4C0, get_penetrations: 0x8AE3F0, get_closest_points: 0x8AE420, linear_cast: 0x8AE440, flags: 0x008A0100 },
    Agent2Record { create: 0x8B0A30, get_penetrations: 0x8CE990, get_closest_points: 0x8CEB30, linear_cast: 0x8CF700, flags: 0x008A0100 },
    Agent2Record { create: 0x8B14D0, get_penetrations: 0x8B1BA0, get_closest_points: 0x8B1860, linear_cast: 0x8CF700, flags: 0x00000000 },
    Agent2Record { create: 0x8B2000, get_penetrations: 0x8B2040, get_closest_points: 0x8B2580, linear_cast: 0x8CF700, flags: 0x008B0000 },
    Agent2Record { create: 0x8B2890, get_penetrations: 0x8B38D0, get_closest_points: 0x8B3DF0, linear_cast: 0x8BCDD0, flags: 0x008C0001 },
    Agent2Record { create: 0x8B2820, get_penetrations: 0x8B28D0, get_closest_points: 0x8B3380, linear_cast: 0x8CF700, flags: 0x008C0000 },
    Agent2Record { create: 0x8B4050, get_penetrations: 0x8B4C20, get_closest_points: 0x8B4F70, linear_cast: 0x8BCDD0, flags: 0x008C0001 },
    Agent2Record { create: 0x8B3FC0, get_penetrations: 0x8B4210, get_closest_points: 0x8B4810, linear_cast: 0x8CF700, flags: 0x008C0000 },
    Agent2Record { create: 0x8B5140, get_penetrations: 0x8B6250, get_closest_points: 0x8B62D0, linear_cast: 0x8BCDD0, flags: 0x008C0001 },
    Agent2Record { create: 0x8B5180, get_penetrations: 0x8B51C0, get_closest_points: 0x8B5D10, linear_cast: 0x8CF700, flags: 0x008C0000 },
    Agent2Record { create: 0x8B6470, get_penetrations: 0x8B6510, get_closest_points: 0x8B7130, linear_cast: 0x8CF700, flags: 0x008C0000 },
    Agent2Record { create: 0x8B7920, get_penetrations: 0x8B9320, get_closest_points: 0x8B93A0, linear_cast: 0x8BCDD0, flags: 0x008C0001 },
    Agent2Record { create: 0x8B7870, get_penetrations: 0x8B8AC0, get_closest_points: 0x8B8390, linear_cast: 0x8CF700, flags: 0x008C0000 },
    Agent2Record { create: 0x8B95F0, get_penetrations: 0x8BA5D0, get_closest_points: 0x8BAAC0, linear_cast: 0x8BCDD0, flags: 0x008B0001 },
    Agent2Record { create: 0x8B9540, get_penetrations: 0x8B9970, get_closest_points: 0x8BA0D0, linear_cast: 0x8CF700, flags: 0x008B0000 },
    Agent2Record { create: 0x8BCCF0, get_penetrations: 0x8BCED0, get_closest_points: 0x8BCF10, linear_cast: 0x8BCDD0, flags: 0x008C0101 },
    Agent2Record { create: 0x8BCCB0, get_penetrations: 0x8BC9C0, get_closest_points: 0x8BC5F0, linear_cast: 0x8CF700, flags: 0x008C0100 },
    Agent2Record { create: 0x8BE7D0, get_penetrations: 0x8BEAD0, get_closest_points: 0x8BEB10, linear_cast: 0x8BEB50, flags: 0x00000101 },
    Agent2Record { create: 0x8BD860, get_penetrations: 0x8C79E0, get_closest_points: 0x8C77D0, linear_cast: 0x8C75F0, flags: 0x00000100 },
];

/// The agent2 type of (typeA, typeB).
pub fn agent2_type(type_a: u8, type_b: u8) -> u8 {
    AGENT2_TABLE[usize::from(type_a)][usize::from(type_b)]
}

/// Rows of [`AGENT2_CONTINUOUS_TABLE`] (a row is the first shape type, a column the second). The table's 32 rows
/// are nine distinct ones; each is named by the agent2 type its sphere column holds.
const CONT_ROW_NONE: [u8; 32] = [0; 32];
const CONT_ROW_1D: [u8; 32] = [
    0x00, 0x1D, 0x1D, 0x1D, 0x1D, 0x1D, 0x1D, 0x1D, 0x10, 0x0C, 0x13, 0x0E, 0x1D, 0x1D, 0x18, 0x10, 0x00, 0x00, 0x00, 0x1D, 0x03, 0x15, 0x10, 0x2B, 0x18, 0x00, 0x01, 0x18, 0x19, 0x1C, 0x00, 0x00,
];
const CONT_ROW_11: [u8; 32] = [
    0x00, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x13, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x19, 0x1C, 0x11, 0x11,
];
const CONT_ROW_0B: [u8; 32] = [
    0x00, 0x0B, 0x0B, 0x0B, 0x0B, 0x0B, 0x0B, 0x0B, 0x10, 0x07, 0x13, 0x07, 0x0B, 0x0B, 0x05, 0x10, 0x05, 0x05, 0x05, 0x0B, 0x05, 0x05, 0x10, 0x2D, 0x05, 0x05, 0x05, 0x05, 0x19, 0x1C, 0x05, 0x05,
];
const CONT_ROW_12: [u8; 32] = [
    0x00, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x13, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x12, 0x19, 0x1C, 0x12, 0x12,
];
const CONT_ROW_0D: [u8; 32] = [
    0x00, 0x0D, 0x0D, 0x0D, 0x0D, 0x0D, 0x0D, 0x0D, 0x10, 0x07, 0x13, 0x0F, 0x0D, 0x0D, 0x05, 0x10, 0x05, 0x05, 0x05, 0x0D, 0x05, 0x05, 0x10, 0x2D, 0x05, 0x05, 0x05, 0x05, 0x19, 0x1C, 0x05, 0x05,
];
const CONT_ROW_17: [u8; 32] = [
    0x00, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x10, 0x06, 0x13, 0x06, 0x17, 0x17, 0x00, 0x10, 0x00, 0x00, 0x00, 0x17, 0x03, 0x00, 0x10, 0x00, 0x00, 0x17, 0x01, 0x00, 0x19, 0x1C, 0x00, 0x00,
];
const CONT_ROW_00: [u8; 32] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x06, 0x13, 0x06, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x10, 0x00, 0x00, 0x00, 0x01, 0x00, 0x19, 0x1C, 0x00, 0x00,
];
const CONT_ROW_04: [u8; 32] = [
    0x00, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x10, 0x06, 0x13, 0x06, 0x04, 0x04, 0x04, 0x10, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x10, 0x04, 0x04, 0x04, 0x04, 0x04, 0x19, 0x1C, 0x04, 0x04,
];
const CONT_ROW_14: [u8; 32] = [
    0x00, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x10, 0x06, 0x13, 0x06, 0x14, 0x14, 0x00, 0x10, 0x00, 0x00, 0x00, 0x14, 0x03, 0x16, 0x10, 0x00, 0x00, 0x00, 0x01, 0x00, 0x19, 0x1C, 0x00, 0x00,
];
const CONT_ROW_2C: [u8; 32] = [
    0x00, 0x2C, 0x2C, 0x2C, 0x2C, 0x2C, 0x2C, 0x2C, 0x10, 0x2E, 0x13, 0x2E, 0x2C, 0x2C, 0x00, 0x10, 0x00, 0x00, 0x00, 0x2C, 0x03, 0x00, 0x10, 0x00, 0x00, 0x00, 0x01, 0x00, 0x19, 0x1C, 0x00, 0x00,
];
const CONT_ROW_18: [u8; 32] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x06, 0x13, 0x06, 0x00, 0x00, 0x18, 0x10, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x10, 0x00, 0x18, 0x00, 0x01, 0x18, 0x19, 0x1C, 0x00, 0x00,
];
const CONT_ROW_02: [u8; 32] = [
    0x00, 0x02, 0x02, 0x02, 0x02, 0x02, 0x02, 0x02, 0x10, 0x06, 0x13, 0x06, 0x02, 0x02, 0x02, 0x10, 0x02, 0x02, 0x02, 0x02, 0x03, 0x02, 0x10, 0x02, 0x02, 0x02, 0x02, 0x02, 0x19, 0x1C, 0x02, 0x02,
];
const CONT_ROW_1A: [u8; 32] = [
    0x00, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1A, 0x1C, 0x1A, 0x1A,
];
const CONT_ROW_1B: [u8; 32] = [
    0x00, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1B, 0x1C, 0x1B, 0x1B,
];

/// `dispatcher + 0x5A0`: the agent2 type of a shape pair on the predictive path, `[typeA·32 + typeB]` like
/// [`AGENT2_TABLE`], which the bridge `0x8D20E0` reads in its place when the collision input's `+0x10` is nonzero
/// (`0x8D2107`..`0x8D2115`). The 1024 bytes of the dispatcher `0x2021D930` in the captures
/// `20261021_chris-jacobs-mid-mission.dmp` and `20261021_chris-jacobs-flying-winch.dmp` (`dump-read 0x2021DED0 1024`;
/// the two reads are identical). A sphere against a
/// sphere is #29 here, the convex agent, where the discrete table has #31.
pub const AGENT2_CONTINUOUS_TABLE: [[u8; 32]; 32] = [
    CONT_ROW_NONE,
    CONT_ROW_1D,
    CONT_ROW_1D,
    CONT_ROW_1D,
    CONT_ROW_1D,
    CONT_ROW_1D,
    CONT_ROW_1D,
    CONT_ROW_1D,
    CONT_ROW_11,
    CONT_ROW_0B,
    CONT_ROW_12,
    CONT_ROW_0D,
    CONT_ROW_1D,
    CONT_ROW_1D,
    CONT_ROW_17,
    CONT_ROW_11,
    CONT_ROW_00,
    CONT_ROW_00,
    CONT_ROW_00,
    CONT_ROW_1D,
    CONT_ROW_04,
    CONT_ROW_14,
    CONT_ROW_11,
    CONT_ROW_2C,
    CONT_ROW_17,
    CONT_ROW_18,
    CONT_ROW_02,
    CONT_ROW_17,
    CONT_ROW_1A,
    CONT_ROW_1B,
    CONT_ROW_00,
    CONT_ROW_00,
];

/// The agent2 type the bridge `0x8D20E0` creates for a shape pair: `[dispatcher + 0x5A0 + 32·typeA + typeB]` when the
/// collision input's `+0x10` is set, `[dispatcher + 0x1A0 + ...]` ([`AGENT2_TABLE`]) otherwise
/// (`0x8D20EA`..`0x8D211E`).
pub fn bridge_agent2_type(continuous: bool, type_a: u8, type_b: u8) -> u8 {
    let table = if continuous { &AGENT2_CONTINUOUS_TABLE } else { &AGENT2_TABLE };
    table[usize::from(type_a)][usize::from(type_b)]
}

/// Agent2 type 0, the null agent: its create `0x8D2240` answers the static object `0xE74B10`.
pub const AGENT2_NULL: u8 = 0;
/// Agent2 type 31, `hkpSphereSphereAgent` (create `0x8B2000`).
pub const AGENT2_SPHERE_SPHERE: u8 = 31;

/// The record of agent2 type `t`.
pub fn agent2_record(t: u8) -> &'static Agent2Record {
    AGENT2_RECORDS.get(usize::from(t)).unwrap_or_else(|| panic!("agent2 type {t} past the dispatcher's {} records", AGENT2_RECORDS.len()))
}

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

/// `dispatcher + 0x12B0`: the predictive agent3 type of a shape pair, read in place of [`AGENT3_TABLE`] when the
/// collision input's `+0x10` is nonzero (`0x909022`, `0x90C54A`, `0x90D21A`). Dispatcher `0x2021D930` of
/// `20261103_new-game-first-mission-start.dmp` and `20261021_chris-jacobs-flying-winch.dmp`, the same bytes
/// (`handoff/parity/ws-quality1/q1_capture_predictive_table.txt`).
pub const PREDICTIVE_AGENT3_TABLE: [[u8; 32]; 32] = [
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [0, 10, 10, 11, 10, 10, 10, 10, 1, 3, 8, 3, 10, 10, 1, 1, 1, 1, 1, 10, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 10, 10, 11, 10, 10, 10, 10, 1, 3, 8, 3, 10, 10, 1, 1, 1, 1, 1, 10, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 11, 11, 11, 11, 11, 11, 11, 1, 3, 8, 3, 11, 11, 1, 1, 1, 1, 1, 11, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 10, 10, 11, 10, 10, 10, 10, 1, 3, 8, 3, 10, 10, 1, 1, 1, 1, 1, 10, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 10, 10, 11, 10, 10, 10, 10, 1, 3, 8, 3, 10, 10, 1, 1, 1, 1, 1, 10, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 10, 10, 11, 10, 10, 10, 10, 1, 3, 8, 3, 10, 10, 1, 1, 1, 1, 1, 10, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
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

/// The agent3 type of (typeA, typeB): the predictive table when the collision input's `+0x10` is set, the
/// discrete one otherwise (`0x909022`, `0x90C54A`, `0x90D21A`).
pub fn agent3_type(continuous: bool, type_a: u8, type_b: u8) -> u8 {
    let table = if continuous { &PREDICTIVE_AGENT3_TABLE } else { &AGENT3_TABLE };
    table[usize::from(type_a)][usize::from(type_b)]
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
        assert_eq!(agent3_type(false, SHAPE_LIST, SHAPE_LIST), AGENT_LIST_LIST);
        assert_eq!(agent3_type(false, SHAPE_LIST, SHAPE_CONVEX_VERTICES), AGENT_SHAPE_LIST_FLIPPED);
        assert_eq!(agent3_type(false, SHAPE_CONVEX_VERTICES, SHAPE_LIST), AGENT_SHAPE_LIST);
        assert_eq!(agent3_type(false, SHAPE_CONVEX_TRANSLATE, SHAPE_LIST), AGENT_SHAPE_LIST);
        assert_eq!(agent3_type(false, SHAPE_CONVEX_VERTICES, SHAPE_CONVEX_VERTICES), AGENT_CONVEX);
        assert_eq!(agent3_type(false, SHAPE_CONVEX_VERTICES, SHAPE_TRIANGLE), AGENT_CONVEX);
        assert_eq!(agent3_type(false, SHAPE_CONVEX_VERTICES, SHAPE_MOPP), AGENT_BV_TREE);
        assert_eq!(agent3_type(false, SHAPE_MOPP, SHAPE_CONVEX_VERTICES), AGENT_BV_TREE_FLIPPED);
        assert_eq!(agent3_type(false, SHAPE_MOPP, SHAPE_MOPP), AGENT_LIST_LIST);
        assert_eq!(agent3_type(false, SHAPE_BOX, SHAPE_BOX), 12);
        assert_eq!(agent3_type(false, SHAPE_CAPSULE, SHAPE_TRIANGLE), 14);
        assert_eq!(agent3_type(false, SHAPE_CONVEX_VERTICES, SHAPE_TRANSFORM), AGENT_BRIDGE);
        for (t, flip) in [(1, 0), (2, 2), (3, 1), (7, 2), (8, 1), (9, 0), (10, 0)] {
            assert_eq!(agent3_record(t).flip, flip, "agent3 #{t} +0x40");
        }
        assert_ne!(agent3_record(AGENT_CONVEX).sep_normal, 0);
        assert_eq!(agent3_record(AGENT_BV_TREE).sep_normal, 0);
    }

    /// The predictive table differs from the discrete one only where a convex pair's agent2 bridge or
    /// box / capsule / sphere agent3 (#1, #12, #13, #14) becomes the convex agent #10; the hook's and the cable's
    /// shapes against the terrain take the same list and bv-tree agents.
    #[test]
    fn the_predictive_table_takes_the_convex_agent() {
        assert_eq!(agent3_type(true, SHAPE_CAPSULE, SHAPE_TRIANGLE), AGENT_CONVEX);
        assert_eq!(agent3_type(true, SHAPE_BOX, SHAPE_BOX), AGENT_CONVEX);
        assert_eq!(agent3_type(true, SHAPE_CONVEX_VERTICES, SHAPE_LIST), AGENT_SHAPE_LIST);
        assert_eq!(agent3_type(true, SHAPE_CAPSULE, SHAPE_MOPP), AGENT_BV_TREE);
        let mut changed = Vec::new();
        for a in 0..32u8 {
            for b in 0..32u8 {
                let (d, p) = (agent3_type(false, a, b), agent3_type(true, a, b));
                if d != p {
                    changed.push((a, b, d, p));
                }
            }
        }
        assert!(changed.iter().all(|&(_, _, d, p)| p == AGENT_CONVEX && [AGENT_BRIDGE, 12, 13, 14].contains(&d)), "{changed:?}");
    }
}
