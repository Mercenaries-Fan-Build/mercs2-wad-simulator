//! The simulation-island split `0x6B0310(island, world, newIslands, oldEntities)` (3493 bytes) with
//! its connectivity pass `0x8EB9A0` and union-find (`0x896590`, `0x8965D0`, `0x8966C0`, `0x896740`),
//! as its two callers reach it: `FUN_008FE740` from the integrate job (`0x900431`–`0x90043D`), which
//! hands it the task header's list, and `0x6B10C0`, which hands it the world array the island is in.
//! Source: the notes repo's
//! [`n7/split/island_split.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n7/split/island_split.md)
//! S1–S4.
//!
//! The regrouping of step 4 depends on `world + 0xA4` (minDesiredIslandSize), 1 in both captures: in
//! Case B2 (`0x6B061A`–`0x6B090E`) the inner loop then breaks at once (`s + 10 >= 1`, `0x6B0859`), so
//! no group is renamed and no island comes out sparse; `FUN_008DD660` forces the value to 0 around
//! its split, Case B1 (`0x6B0910`), with the same result. So the groups are the connected sets. Case
//! A (`0x6B041D`: the island's sparse bits `+0x25 & 0x0C` set) has no reachable setter under that
//! value and is a hard error.

use super::havok_world::HavokWorld;
use super::island::{Island, NO_INDEX};

/// The disjoint sets of `0x896590`: `parent[i]` is a node's parent, or for a root minus its set's
/// size.
struct UnionFind {
    parent: Vec<i32>,
}

impl UnionFind {
    /// `0x896590`: every node its own root (−1).
    fn new(n: usize) -> UnionFind {
        UnionFind { parent: vec![-1; n] }
    }

    /// The root of `i`, every node on the way pointed straight at it (the full path compression of
    /// `0x8965D0`).
    fn root(&mut self, i: usize) -> usize {
        let mut r = i;
        while self.parent[r] >= 0 {
            r = self.parent[r] as usize;
        }
        let mut k = i;
        while self.parent[k] >= 0 {
            let next = self.parent[k] as usize;
            self.parent[k] = r as i32;
            k = next;
        }
        r
    }

    /// addEdge `0x8965D0(i, j)`: when the roots differ the lower-numbered root takes the other set
    /// (`parent[lo] += parent[hi]; parent[hi] = lo`, `0x896651` / `0x896663`).
    fn add_edge(&mut self, i: usize, j: usize) {
        let (a, b) = (self.root(i.min(j)), self.root(i.max(j)));
        if a != b {
            let (lo, hi) = (a.min(b), a.max(b));
            self.parent[lo] += self.parent[hi];
            self.parent[hi] = lo as i32;
        }
    }

    /// `0x896680`: every node that is not a root takes its root as its parent (pass 1 of `0x8966C0`); roots keep
    /// their sizes.
    fn flatten(&mut self) {
        for i in 0..self.parent.len() {
            if self.parent[i] >= 0 {
                self.parent[i] = self.root(i) as i32;
            }
        }
    }

    /// `0x8966C0`: group ids in the order of each group's first member, and each group's size; then
    /// `parent[i]` is node i's group.
    fn groups(&mut self) -> Vec<i32> {
        self.flatten();
        let mut sizes = Vec::new();
        for i in 0..self.parent.len() {
            if self.parent[i] < 0 {
                sizes.push(-self.parent[i]);
                self.parent[i] = sizes.len() as i32 - 1;
            } else {
                self.parent[i] = self.parent[self.parent[i] as usize];
            }
        }
        sizes
    }
}

impl HavokWorld {
    /// The connectivity pass `0x8EB9A0` over `island`'s entities (node id = place in the entity
    /// array): an edge for every collision entry whose partner's motion type is not 7 (contact points
    /// are not looked at), for every master constraint record between two bodies of motion type other
    /// than 7, and from each action's first body of motion type other than 7 to each of its later
    /// ones. A partner's `+0x94` is taken as a node of this island; a partner in another island (the
    /// merge its pair asked for is still queued) is a hard error, where the exe indexes its scratch
    /// array with that island's index.
    fn connectivity(&self, island: usize) -> UnionFind {
        let isl = &self.islands[island];
        let mut uf = UnionFind::new(isl.entities.len());
        let node = |e: usize, what: &str| -> usize {
            let body = &self.entities.bodies[e];
            if body.island != Some(island) {
                panic!("0x8EB9A0: {what} of island {island} reaches entity {e} of island {:?}; its +0x94 is a node of that island", body.island);
            }
            usize::from(body.storage_index)
        };
        for (i, &e) in isl.entities.iter().enumerate() {
            for &(_, partner) in &self.narrowphase.body(e).collision_entries {
                if !self.entities.bodies[partner].is_fixed() {
                    uf.add_edge(i, node(partner, "a collision entry"));
                }
            }
        }
        for &e in &isl.entities {
            for &m in &self.entities.bodies[e].constraints_master {
                let link = self.entities.link(m);
                let (a, b) = (link.body_a, link.body_b);
                if !self.entities.bodies[a].is_fixed() && !self.entities.bodies[b].is_fixed() {
                    uf.add_edge(node(a, "a master constraint"), node(b, "a master constraint"));
                }
            }
        }
        for &a in isl.actions.iter().flatten() {
            let ents = &self.actions[a].entities;
            let Some(first) = ents.iter().position(|&e| !self.entities.bodies[e].is_fixed()) else { continue };
            for &e in &ents[first + 1..] {
                if !self.entities.bodies[e].is_fixed() {
                    uf.add_edge(node(ents[first], "an action"), node(e, "an action"));
                }
            }
        }
        uf
    }

    /// `0x6B0310(island, world, newIslands, _)`: the island's connected groups become islands. The
    /// group with the most entities keeps the island object (on a tie the one whose first member is
    /// earliest, `0x896740`); the others get new islands in the order of their first members, each
    /// pushed on `new_islands` with its `+0x20` the index it gets there (`0x6B0A47`). Every island's
    /// entities keep their relative order (step 7), constraints follow their master, each action goes
    /// to the island of its first entity outside the fixed island (step 8), and each agent entry to
    /// the island of its collA, or of its collB when collA's is the fixed island (step 9: in place
    /// when 8·(moved entities) < all, `0x6B0D47`, else by rebuilding every track in order). New
    /// island g's `+0x24` is the kept island's + g (step 10). A connected island only has its sparse
    /// bits cleared (`0x6B0380`).
    pub(crate) fn split_into(&mut self, island: usize, new_islands: &mut Vec<usize>) {
        if self.islands[island].flags25 & 0x0C != 0 {
            panic!("0x6B0310 0x6B041D: island {island} has its sparse bits set (+0x25 = 0x{:02X}); Case A of the split's regrouping is not ported (no setter of those bits is reachable with world+0xA4 = 1)", self.islands[island].flags25);
        }
        let mut uf = self.connectivity(island);
        let old_n = self.islands[island].entities.len();
        if old_n == 0 {
            panic!("0x6B0310: island {island} holds no entity");
        }
        if uf.parent[0] == -(old_n as i32) {
            self.islands[island].flags25 &= 0xF3;
            return;
        }
        let mut sizes = uf.groups();
        // 0x896740: the biggest group, the first of equals, exchanges ids with group 0.
        let mut b = 0;
        for i in 1..sizes.len() {
            if sizes[i] > sizes[b] {
                b = i;
            }
        }
        if b != 0 {
            sizes.swap(0, b);
            for p in &mut uf.parent {
                *p = if *p == 0 { b as i32 } else if *p == b as i32 { 0 } else { *p };
            }
        }
        let (biggest, groups) = (sizes[0] as usize, sizes.len());
        self.islands[island].flags25 &= 0xF3;
        let mut of_group = vec![island];
        for _ in 1..groups {
            let mut isl = Island::new();
            isl.flags26 = (isl.flags26 & 0xF5) | 0x05;
            isl.storage_index = u16::try_from(new_islands.len()).unwrap_or_else(|_| panic!("0x6B0A47: {} new islands do not fit the u16 island +0x20", new_islands.len()));
            let h = self.islands.insert(isl);
            new_islands.push(h);
            of_group.push(h);
        }
        // Step 7: the entities, in their old order.
        let old = std::mem::take(&mut self.islands[island].entities);
        for (i, &e) in old.iter().enumerate() {
            let dst = of_group[uf.parent[i] as usize];
            let n = self.islands[dst].entities.len();
            self.entities.bodies[e].island = Some(dst);
            self.entities.bodies[e].storage_index = n as u16;
            self.islands[dst].entities.push(e);
            if dst != island {
                for k in 0..self.entities.bodies[e].constraints_master.len() {
                    let m = self.entities.bodies[e].constraints_master[k];
                    self.islands[island].num_constraints -= 1;
                    self.islands[dst].num_constraints += 1;
                    *self.entities.link_mut(m).0 = Some(dst);
                }
            }
        }
        // Step 8: the actions, nulls dropped.
        let actions = std::mem::take(&mut self.islands[island].actions);
        for a in actions.into_iter().flatten() {
            let mut dst = None;
            for &e in &self.actions[a].entities {
                dst = self.entities.bodies[e].island;
                if dst != Some(self.fixed_island) {
                    break;
                }
            }
            let dst = dst.unwrap_or_else(|| panic!("0x6B0C20: action {a} of island {island} has no entity (the exe writes the action into a null island)"));
            self.actions[a].island = Some(dst);
            self.islands[dst].actions.push(Some(a));
        }
        // Step 9: the agent entries.
        let owner = |w: &HavokWorld, a: usize, b: usize| -> usize {
            let ia = w.entities.bodies[a].island.unwrap_or_else(|| panic!("0x6B0D35: entity {a} of an agent entry is in no island"));
            if w.islands[ia].storage_index == NO_INDEX {
                w.entities.bodies[b].island.unwrap_or_else(|| panic!("0x6B0D35: entity {b} of an agent entry is in no island"))
            } else {
                ia
            }
        };
        if 8 * (old_n - biggest) < old_n {
            let mut p = 0;
            while p < self.islands[island].track.len() {
                let (a, bb) = self.islands[island].track[p].bodies();
                let o = owner(self, a, bb);
                if o == island {
                    p += 1;
                    continue;
                }
                let e = self.islands[island].track.swap_remove(p);
                self.islands[o].track.push(e);
            }
        } else {
            for e in std::mem::take(&mut self.islands[island].track) {
                let (a, bb) = e.bodies();
                let o = owner(self, a, bb);
                self.islands[o].track.push(e);
            }
        }
        // Step 10.
        let counter = self.islands[island].split_counter;
        for (g, &h) in of_group.iter().enumerate().skip(1) {
            self.islands[h].split_counter = counter.wrapping_add(g as u8);
        }
    }

    /// `FUN_008FE740(island, newIslands)`: the split request bits cleared (`0x8FE748`), then the
    /// split into the integrate job's header list.
    pub(crate) fn split_in_job(&mut self, island: usize, new_islands: &mut Vec<usize>) {
        self.islands[island].flags25 &= 0xFC;
        self.split_into(island, new_islands);
    }

    /// `0x6B10C0(world, island)`: the split with the new islands appended to the world array the
    /// island is in (`+0x20` their index there, in group order); each new island takes the parent's
    /// place bits and, in the active array under a parent that is not marked active, mark 0 and a
    /// place on the dirty list (`0x6B113A`–`0x6B1158`); its `+0x24` is the parent's plus its distance
    /// from the old end of the array (`0x6B119E`).
    pub(crate) fn split_in_world(&mut self, island: usize) {
        let in_active = self.islands[island].flags26 & 3;
        self.islands[island].flags25 &= 0xFC;
        let mut arr = std::mem::take(if in_active != 0 { &mut self.active } else { &mut self.inactive });
        let old_size = arr.len();
        self.split_into(island, &mut arr);
        let marked = (self.islands[island].flags26 >> 2) & 3;
        let counter = self.islands[island].split_counter;
        for (i, &n) in arr.iter().enumerate().skip(old_size) {
            let isl = &mut self.islands[n];
            isl.flags26 = (isl.flags26 & 0xF0) | (in_active << 2) | in_active;
            if in_active != 0 && marked == 0 {
                isl.flags26 &= 0xF3;
                if isl.dirty_index == NO_INDEX {
                    isl.dirty_index = self.dirty.len() as u16;
                    self.dirty.push(Some(n));
                }
            }
            isl.split_counter = counter.wrapping_sub(old_size as u8).wrapping_add(i as u8);
        }
        *(if in_active != 0 { &mut self.active } else { &mut self.inactive }) = arr;
    }
}

/// The exe's own bytes for the functions this file's items are named by (`tests/fn_vectors/<va>.yaml`, run by
/// `mercs2_probe fn-vectors`).
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The little-endian word at `off` of a captured buffer.
    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// `0x896590` (`UnionFind::new`): the object takes the holder pointer and `n` (`this+4`, the exe's `+0` the holder,
    /// which is not compared: the holder's address is not an input the vectors record), and the holder's data gets `n`
    /// dwords of −1 and nothing else. The port's [`UnionFind::new`] builds the same `n` roots. The test compares the
    /// `n` dwords with the port's parents bit for bit, and asserts the exe leaves the bytes past them as they came in.
    /// The rows use `n` in 0..=16 (the port takes a usize; the exe's `n <= 0` path is the `n = 0` row).
    #[test]
    fn fn_00896590_union_find_new() {
        let v = load(include_str!("../../tests/fn_vectors/00896590.vec"), "0x00896590");
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every row returned");
        let mut zero = 0;
        for c in ok {
            let n = c.input_u32(2);
            assert!(n <= 16, "case {} n {n} is within the port's range", c.index);
            let (data_in, data_out) = (&c.inputs[3], &c.outputs[1]);
            assert_eq!(word(&c.outputs[0], 4), n, "case {} this+4 is n", c.index);
            let uf = UnionFind::new(n as usize);
            assert_eq!(uf.parent.len(), n as usize, "case {} the port's n roots", c.index);
            for (i, p) in uf.parent.iter().enumerate() {
                assert_eq!(*p as u32, word(data_out, 4 * i), "case {} root {i}", c.index);
            }
            assert_eq!(data_out[4 * n as usize..], data_in[4 * n as usize..], "case {} bytes past n unchanged", c.index);
            if n == 0 {
                zero += 1;
            }
        }
        assert!(zero > 0, "the rows reach n = 0 (no fill)");
    }

    /// `0x8966C0` (`UnionFind::groups`) without the grow call: pass 1 (the exe's root walk `0x896680`, the port's
    /// [`UnionFind::root`] on every non-root node) and pass 2 (the group sizes appended to the output and the
    /// renumbering), on the forests of `008966c0.yaml`. The rows reach n = 0 (no loop), a root with a size, a non-root,
    /// pass 1 skipping a parent that is a root and walking a chain, a non-lowest root (row 8), and an output that
    /// already holds sizes (row 9). The branch where the output is full (count == cap, `0x8966F6`, the allocator call
    /// `0x88CF20`) is in no row: it is open. The `this` and `out` pointer words are compared too.
    #[test]
    fn fn_008966c0_groups_without_grow() {
        let v = load(include_str!("../../tests/fn_vectors/008966c0.vec"), "0x008966c0");
        assert_eq!(v.cases.len(), 10, "the ten rows of the spec");
        let mut zero = 0;
        let mut appended = 0;
        for c in &v.cases {
            assert!(c.end == End::Returned, "case {} returned", c.index);
            let n = word(&c.inputs[0], 4) as usize;
            assert!(n <= 16, "case {} n {n} is within the parent array", c.index);
            let count_in = word(&c.inputs[1], 4) as usize;
            assert_eq!(c.outputs[0], c.inputs[0], "case {} this is not written", c.index);
            assert_eq!(word(&c.outputs[1], 0), word(&c.inputs[1], 0), "case {} out data pointer unchanged", c.index);
            assert_eq!(word(&c.outputs[1], 8), word(&c.inputs[1], 8), "case {} out capacity unchanged", c.index);
            let mut uf = UnionFind { parent: (0..n).map(|i| word(&c.inputs[3], 4 * i) as i32).collect() };
            let sizes = uf.groups();
            let count_out = count_in + sizes.len();
            assert_eq!(word(&c.outputs[1], 4) as usize, count_out, "case {} out count", c.index);
            for (k, s) in sizes.iter().enumerate() {
                assert_eq!(word(&c.outputs[3], 4 * (count_in + k)) as i32, *s, "case {} size {k}", c.index);
            }
            for i in 0..n {
                assert_eq!(word(&c.outputs[2], 4 * i) as i32, uf.parent[i], "case {} parent {i}", c.index);
            }
            assert_eq!(c.outputs[2][4 * n..], c.inputs[3][4 * n..], "case {} parent bytes past n unchanged", c.index);
            assert_eq!(c.outputs[3][..4 * count_in], c.inputs[4][..4 * count_in], "case {} sizes before the append unchanged", c.index);
            assert_eq!(c.outputs[3][4 * count_out..], c.inputs[4][4 * count_out..], "case {} sizes past the append unchanged", c.index);
            if n == 0 {
                zero += 1;
            }
            if count_in > 0 {
                appended += 1;
            }
        }
        assert!(zero > 0, "the rows reach n = 0 (no loop)");
        assert!(appended > 0, "a row appends to an output that already holds sizes");
    }

    /// `0x8965D0` (`UnionFind::add_edge`, the root walk and the path compression inline): the edge (i, j) on the forests
    /// of `008965d0.yaml`. The rows reach the swap of i and j, a root and a chain on either side, equal roots, and both
    /// merge directions (into the lower root, and the JGE path into the upper). The parent array is compared bit for
    /// bit, and the bytes past n are compared as they came in.
    #[test]
    fn fn_008965d0_add_edge() {
        let v = load(include_str!("../../tests/fn_vectors/008965d0.vec"), "0x008965d0");
        assert_eq!(v.cases.len(), 11, "the eleven rows of the spec");
        for c in &v.cases {
            assert!(c.end == End::Returned, "case {} returned", c.index);
            let n = word(&c.inputs[0], 4) as usize;
            let (i, j) = (word(&c.inputs[1], 0) as usize, word(&c.inputs[2], 0) as usize);
            assert!(i < n && j < n, "case {} i and j are nodes", c.index);
            assert_eq!(c.outputs[0], c.inputs[0], "case {} this is not written", c.index);
            let mut uf = UnionFind { parent: (0..n).map(|k| word(&c.inputs[4], 4 * k) as i32).collect() };
            uf.add_edge(i, j);
            for (k, p) in uf.parent.iter().enumerate() {
                assert_eq!(word(&c.outputs[1], 4 * k) as i32, *p, "case {} parent {k}", c.index);
            }
            assert_eq!(c.outputs[1][4 * n..], c.inputs[4][4 * n..], "case {} parent bytes past n unchanged", c.index);
        }
    }
}

/// The exe's own bytes for `0x896680` (`UnionFind::flatten`), run by `mercs2_probe fn-vectors`.
#[cfg(test)]
mod fn_vectors_i2_physics_02a {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The little-endian word at `off` of a captured buffer.
    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// `0x896680`, thiscall, no stack argument: every node with a non-negative parent takes its root. Inputs: `[0]` the
    /// object (`+4` = n), `[2]` the parent array. Captured: `[0]` the object after, `[1]` the parent array after. The
    /// rows reach n = 0, roots, a node whose parent is a root, and chains up to 15 deep.
    #[test]
    fn fn_00896680_flatten() {
        let text = include_str!("../../tests/fn_vectors/00896680.vec");
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00896680"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), 10, "the ten rows of the spec");
        let (mut zero, mut chain) = (0, 0);
        for c in &v.cases {
            assert!(c.end == End::Returned, "case {} returned", c.index);
            let n = word(&c.inputs[0], 4) as usize;
            assert_eq!(c.outputs[0], c.inputs[0], "case {} this is not written", c.index);
            let mut uf = UnionFind { parent: (0..n).map(|i| word(&c.inputs[2], 4 * i) as i32).collect() };
            uf.flatten();
            for (i, p) in uf.parent.iter().enumerate() {
                assert_eq!(word(&c.outputs[1], 4 * i) as i32, *p, "case {} parent {i}", c.index);
            }
            assert_eq!(c.outputs[1][4 * n..], c.inputs[2][4 * n..], "case {} parent bytes past n unchanged", c.index);
            zero += usize::from(n == 0);
            chain += usize::from(n == 16);
        }
        assert!(zero > 0 && chain > 0, "rows reach n = 0 and a 15-deep chain");
    }
}
