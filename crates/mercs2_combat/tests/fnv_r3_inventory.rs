//! Job r3_inventory: the carry walk `0x00526F30` and the secondary a character holds (`0x00527C30`) against the exe's own
//! bytes. Each test reads the vectors file `mercs2_probe fn-vectors` wrote for its spec (`tests/fn_vectors/`), builds the
//! port's world from the row's inputs, calls the port's own item and compares the answer.

mod support {
    use std::collections::HashMap;

    use hecs::Entity;
    use mercs2_combat::components::{CarriedBy, Equipment, EquipmentType, RuntimeInventory};
    use mercs2_core::World;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The character the specs' relation and inventory containers are keyed by, and the other owner in the relation.
    pub const CHARACTER: u32 = 0x2000_0001;
    pub const OTHER: u32 = 0x2000_0002;

    /// Parse a vectors file and check it is for `function`, for the image above, and that every row returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        v
    }

    pub fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    /// The carry relation of one row as a port world, and the key of every entity in it. The specs put entry `e` of the
    /// relation where the `e`-th insertion lands, so entry `e` carries sequence `e`.
    pub struct Carry {
        pub world: World,
        pub character: Entity,
        keys: HashMap<Entity, u32>,
        by_key: HashMap<u32, Entity>,
    }

    impl Carry {
        /// The entity of `key`; 0 is no entity.
        pub fn entity(&mut self, key: u32) -> Option<Entity> {
            if key == 0 {
                return None;
            }
            let (world, keys) = (&mut self.world, &mut self.keys);
            Some(*self.by_key.entry(key).or_insert_with(|| {
                let e = world.spawn(());
                keys.insert(e, key);
                e
            }))
        }

        pub fn key_of(&self, e: Option<Entity>) -> u32 {
            e.map_or(0, |e| *self.keys.get(&e).expect("the port answered an entity of the case"))
        }
    }

    /// The buffers of one row, as the specs lay them out: the owner and the weapon of each entry, the relation rows
    /// (12 bytes, the flags byte at `+8`) and the `Equipment` rows (16 bytes, the class first).
    pub struct Buffers<'a> {
        pub owners: &'a [u8],
        pub weapons: &'a [u8],
        pub rows: &'a [u8],
        pub equipment: &'a [u8],
    }

    pub fn class(word: u32, c: &Case) -> EquipmentType {
        match word {
            0 => EquipmentType::Primary,
            1 => EquipmentType::Secondary,
            other => panic!("case {}: class {other}", c.index),
        }
    }

    pub fn carry(b: &Buffers, c: &Case) -> Carry {
        let mut world = World::new();
        let character = world.spawn(());
        let other = world.spawn(());
        let mut carry = Carry { world, character, keys: HashMap::new(), by_key: HashMap::new() };
        for e in 0..8 {
            let Some(weapon) = carry.entity(word(b.weapons, 4 * e)) else { continue };
            let holder = match word(b.owners, 4 * e) {
                CHARACTER => character,
                OTHER => other,
                key => panic!("case {}: owner {key:#x}", c.index),
            };
            // the spec's Equipment row of weapon n = e + 1 sits in slot (9 * n) mod 16
            let row = class(word(b.equipment, (9 * (e + 1) % 16) * 0x10), c);
            let edge = CarriedBy { holder, flags: u32::from(b.rows[12 * e + 8]), seq: e as u32, hardpoint: 0 };
            carry.world.insert(weapon, (Equipment { class: row, ..Equipment::default() }, edge)).expect("the weapon is in the world");
        }
        carry
    }

    pub fn set_inventory(carry: &mut Carry, held: u32, last: u32) {
        let inv = RuntimeInventory { equipped_secondary: carry.entity(held), last_secondary: carry.entity(last), ..Default::default() };
        carry.world.insert_one(carry.character, inv).expect("the character is in the world");
    }
}

use support::{carry, class, load, set_inventory, word, Buffers, CHARACTER};

/// `FUN_006F8FA0(eax = key)`, spec `tests/fn_vectors/006f8fa0.yaml`; the port's item is `inventory::is_reconcile_key`.
#[test]
fn fn_006f8fa0_is_reconcile_key_answers_for_five_keys() {
    let v = load(include_str!("fn_vectors/006f8fa0.vec"), "0x006f8fa0");
    let mut yes = std::collections::BTreeSet::new();
    let mut no = 0;
    for c in &v.cases {
        let key = c.input_u32(0);
        let port = mercs2_combat::inventory::is_reconcile_key(key);
        assert_eq!(u32::from(port), c.output_u32(0), "case {}: key {key:#x}", c.index);
        if port {
            yes.insert(key);
        } else {
            no += 1;
        }
    }
    assert!(yes.len() == 5 && no > 0, "{yes:x?} {no}");
}

/// `FUN_00526F30(eax = character; class, equipped, excluded)` (the thunk to `0x024693E0`), spec
/// `tests/fn_vectors/00526f30.yaml`; the port's item is `switch::pick`.
#[test]
fn fn_00526f30_pick_walks_the_carried_weapons() {
    let v = load(include_str!("fn_vectors/00526f30.vec"), "0x00526f30");
    let mut answers = std::collections::BTreeSet::new();
    for c in &v.cases {
        assert_eq!(c.input_u32(0), CHARACTER, "case {}: the character", c.index);
        let (class_word, equipped, excluded) = (c.input_u32(1), c.input_u32(2), c.input_u32(3));
        assert!(equipped <= 1, "case {}: equipped {equipped}", c.index);
        let buffers = Buffers { owners: &c.inputs[4], weapons: &c.inputs[5], rows: &c.inputs[6], equipment: &c.inputs[12] };
        let mut k = carry(&buffers, c);
        let exclude = k.entity(excluded);
        let port = mercs2_combat::switch::pick(&k.world, k.character, class(class_word, c), equipped == 1, exclude);
        let exe = c.output_u32(0);
        assert_eq!(k.key_of(port), exe, "case {}", c.index);
        answers.insert(exe);
    }
    // none, and each of the eight entries
    assert_eq!(answers.len(), 9, "answers {answers:x?}");
}

/// `FUN_00527C30(esi = character)`, spec `tests/fn_vectors/00527c30_walk.yaml`, the exe running its own walk; the port's
/// item is `inventory::held_secondary`.
#[test]
fn fn_00527c30_held_secondary_matches_the_exe_with_its_own_carry_walk() {
    let v = load(include_str!("fn_vectors/00527c30_walk.vec"), "0x00527c30");
    let (mut held_rows, mut walked, mut no_row, mut none) = (0, 0, 0, 0);
    for c in &v.cases {
        let key = c.input_u32(0);
        let (invkeys, invrows) = (&c.inputs[1], &c.inputs[2]);
        let buffers = Buffers { owners: &c.inputs[5], weapons: &c.inputs[6], rows: &c.inputs[7], equipment: &c.inputs[13] };
        let mut k = carry(&buffers, c);
        // the row is in the character's slot, or the container has none
        let row_found = key == CHARACTER && word(invkeys, 4) == key;
        if row_found {
            set_inventory(&mut k, word(invrows, 0x24), word(invrows, 0x30));
        }
        let holder = if key == CHARACTER { k.character } else { k.world.spawn(()) };
        let port = mercs2_combat::inventory::held_secondary(&k.world, holder);
        let exe = c.output_u32(0);
        assert_eq!(k.key_of(port), exe, "case {}", c.index);
        match (row_found && word(invrows, 0x24) != 0, exe) {
            (true, _) => held_rows += 1,
            (false, 0) => none += 1,
            (false, _) => walked += 1,
        }
        no_row += usize::from(!row_found);
    }
    assert!(held_rows > 0 && walked > 0 && no_row > 0 && none > 0, "{held_rows} {walked} {no_row} {none}");
}
