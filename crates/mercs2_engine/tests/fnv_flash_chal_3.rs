//! The `flash_chal_3` functions of `mercs2_engine::pg_scaleform` (the PgScaleform renderer's lists, cache and texture
//! objects), against the exe's own bytes: each test reads the vectors file `mercs2_probe fn-vectors` wrote for the
//! function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine code run in the emulator on the spec's
//! cases), feeds the same inputs to the port's own item, and compares what the exe wrote and called.
//!
//! The specs place every structure in a window of the memory dump at a fixed address, so the pointers in the rows are the
//! constants below. A window's input column holds its fields' words in the spec's order.
//!
//! Regenerate a file with `bash handoff/parity/lanes/evidence/flash_chal_3/run.sh <va>`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned, and how many did not: the exe's `fault`, `limit`, `left` and `badstack` rows.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian words of a byte slice.
    pub fn words(b: &[u8]) -> Vec<u32> {
        b.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
    }

    /// A `calls` output as `(stub index, argument words)`, in call order; `arity[i]` is the number of argument words of
    /// stub `i`. The return addresses are the exe's own and are not kept.
    pub fn calls(b: &[u8], arity: &[usize]) -> Vec<(u32, Vec<u32>)> {
        let w = words(b);
        let mut at = 1;
        let mut out = Vec::new();
        for _ in 0..w[0] {
            let stub = w[at];
            let n = arity[stub as usize];
            out.push((stub, w[at + 2..at + 2 + n].to_vec()));
            at += 2 + n;
        }
        assert_eq!(at, w.len(), "the calls output has no other words");
        out
    }
}

use mercs2_engine::pg_scaleform::{
    CacheEntry, HeldSlot, PgScaleform, PgTexture, WeakProxy, ELEMENT_BASE, ELEMENT_COUNT, ELEMENT_SIZE,
    TEXTURE_ASSET_TYPE,
};
use support::{calls, load, returned, words};

/// The renderer of the mid-mission dump.
const RENDERER: u32 = 0x21CA_B2C0;
/// The address of its `+0x6C040` list head.
const TEXTURE_HEAD: u32 = RENDERER + 0x6C040;

/// The values of the list whose nodes are `(address, [value, next, previous])`, walked from `head`; never more steps than
/// there are nodes.
fn walk_list(head: u32, nodes: &[(u32, Vec<u32>)]) -> Vec<u32> {
    let mut out = Vec::new();
    let mut at = head;
    while at != 0 {
        assert!(out.len() < nodes.len(), "the list does not end");
        let n = &nodes.iter().find(|(a, _)| *a == at).expect("a node of the spec").1;
        out.push(n[0]);
        at = n[1];
    }
    out
}

/// The same list walked from its `tail` over the previous links, returned head first.
fn walk_back(tail: u32, nodes: &[(u32, Vec<u32>)]) -> Vec<u32> {
    let reversed: Vec<(u32, Vec<u32>)> = nodes.iter().map(|(a, n)| (*a, vec![n[0], n[2]])).collect();
    let mut out = walk_list(tail, &reversed);
    out.reverse();
    out
}

/// `0x4B07D0`: 83 rows. The ages of the three nodes, the holders, the pending slot and every call of the held object's
/// destructor and of the pending object are compared.
#[test]
fn fn_004b07d0_trim_cache() {
    const NODES: [u32; 3] = [0x21CA_D000, 0x21CA_E000, 0x21CA_F000];
    /// The node `+0x6D098` points at, which the walk does not visit.
    const FIRST: u32 = 0x21CA_C000;
    let v = load(include_str!("fn_vectors/004b07d0.vec"), "0x004b07d0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (83, 0));
    for c in ok {
        let anchor = c.input_u32(2);
        let nodes: Vec<Vec<u32>> = (4..7).map(|i| words(&c.inputs[i])).collect();
        let holders: Vec<Vec<u32>> = (7..10).map(|i| words(&c.inputs[i])).collect();
        let datas = words(&c.inputs[10]);
        let sizes = words(&c.inputs[11]);
        // a node's words are [next, holder, key, age, data]
        let entry = |n: &[u32]| {
            let (holder, key, age, data) = (n[1], n[2], n[3], n[4]);
            CacheEntry {
                holder: (holder != 0).then(|| {
                    let h = &holders[((holder - 0x21CB_0000) / 0x1000) as usize];
                    HeldSlot { word0: h[0], held: h[1] }
                }),
                key,
                age,
                bytes: (data != 0).then(|| {
                    let inner = datas[((data - 0x21CB_3000) / 0x10) as usize];
                    if inner == 0 {
                        0
                    } else {
                        sizes[((inner - 0x21CB_4000) / 0x10) as usize]
                    }
                }),
            }
        };
        let first = words(&c.inputs[3]);
        let mut order = Vec::new();
        let mut cache = Vec::new();
        if anchor != 0 {
            cache.push(entry(&first));
            let mut link = first[0];
            while link != 0 && link - 4 != FIRST {
                assert!(order.len() < NODES.len(), "case {}: the cache circle does not end", c.index);
                let k = NODES.iter().position(|&a| a == link - 4).expect("a node of the spec");
                cache.push(entry(&nodes[k]));
                order.push(k);
                link = nodes[k][0];
            }
        }
        let mut r = PgScaleform { cache, ..Default::default() };
        let slot = words(&c.inputs[14]);
        let mut pending = [slot[0], slot[1]];
        let seen = std::cell::RefCell::new(Vec::new());
        r.trim_cache(
            &mut pending,
            &mut |object, flag| seen.borrow_mut().push((0, vec![object, flag])),
            &mut |object, address, flag| seen.borrow_mut().push((1, vec![object, address, flag])),
        );

        for (k, node) in nodes.iter().enumerate() {
            let age = order.iter().position(|&o| o == k).map_or(node[3], |i| r.cache[i + 1].age);
            let out = words(&c.outputs[k]);
            // next, holder, key and data are not written
            assert_eq!([out[2], out[3], out[4], out[9]], [node[0], node[1], node[2], node[4]], "case {} node {k}", c.index);
            assert_eq!(out[7], age, "case {} node {k} age", c.index);
        }
        for j in 0..3u32 {
            let mut want = holders[j as usize].clone();
            for (i, &k) in order.iter().enumerate() {
                if nodes[k][1] == 0x21CB_0000 + 0x1000 * j {
                    let h = r.cache[i + 1].holder.expect("the entry has a holder");
                    want = vec![h.word0, h.held];
                }
            }
            assert_eq!(words(&c.outputs[3 + j as usize]), want, "case {} holder {j}", c.index);
        }
        // the first node is not visited: its words stay, and the port's element 0 keeps its age
        let out = words(&c.outputs[8]);
        assert_eq!([out[2], out[3], out[4], out[7], out[9]], first[..], "case {} first node", c.index);
        if let Some(e) = r.cache.first() {
            assert_eq!(e.age, first[3], "case {} element 0", c.index);
        }
        assert_eq!(words(&c.outputs[6]), pending, "case {} pending slot", c.index);
        assert_eq!(calls(&c.outputs[7], &[2, 3]), seen.into_inner(), "case {} calls", c.index);
    }
}

/// `0x4AD8E0`, both vectors files (an asset found: 48 rows, none: 2 rows): the query handed to `0x874150` and `al`.
#[test]
fn fn_004ad8e0_asset_is_kind_2_or_4() {
    for (text, rows, found) in [
        (include_str!("fn_vectors/004ad8e0.vec"), 48, true),
        (include_str!("fn_vectors/004ad8e0_null.vec"), 2, false),
    ] {
        let v = load(text, "0x004ad8e0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (rows, 0));
        for c in ok {
            let t = PgTexture { address: c.input_u32(0), name: c.input_u32(1) };
            let format = found.then(|| c.input_u32(2) as u16);
            let mut query = Vec::new();
            let got = t.asset_is_kind_2_or_4(&mut |q| {
                query.push(q);
                format
            });
            assert_eq!(query, [[t.name, TEXTURE_ASSET_TYPE]], "case {}", c.index);
            assert_eq!(c.output_u32(0) as u8, u8::from(got), "case {} al", c.index);
            // count, stub, return address, the query's address, the query's two words
            let w = words(&c.outputs[1]);
            assert_eq!((w[0], w.len()), (1, 6), "case {}", c.index);
            assert_eq!([w[4], w[5]], query[0], "case {} query", c.index);
        }
    }
}

/// `0x4AD720` with `0x4ADAE0`: 14 rows; the exe's list after the call (count, the nodes from the head and back from the
/// tail) and the call of the texture's function.
#[test]
fn fn_004ad720_hold_texture() {
    const OLD: u32 = 0x21CA_C000;
    const NEW: u32 = 0x21CA_D000;
    let v = load(include_str!("fn_vectors/004ad720.vec"), "0x004ad720");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (14, 0));
    for c in ok {
        let texture = c.input_u32(1);
        let list = words(&c.inputs[2]);
        let old = words(&c.inputs[3]);
        let held = if list[2] == 0 { Vec::new() } else { vec![old[0]] };
        let mut r = PgScaleform { held_textures: held, list_block: [list[0], 0, 0, 0, 0, 0, 0, 0], ..Default::default() };
        let mut hooked = Vec::new();
        r.hold_texture(texture, &mut |t| hooked.push(t));

        let out = words(&c.outputs[0]);
        let nodes = [(OLD, words(&c.outputs[1])), (NEW, words(&c.outputs[2]))];
        assert_eq!(out[0], r.list_block[0], "case {} count", c.index);
        assert_eq!(walk_list(out[2], &nodes), r.held_textures, "case {} from the head", c.index);
        assert_eq!(walk_back(out[1], &nodes), r.held_textures, "case {} from the tail", c.index);
        // the allocator is asked for 0xC bytes with the flag 1, then the function runs on the texture
        let want: Vec<(u32, Vec<u32>)> =
            std::iter::once((0, vec![0xC, 1])).chain(hooked.iter().map(|&t| (1, vec![t]))).collect();
        assert_eq!(calls(&c.outputs[3], &[2, 1]), want, "case {} calls", c.index);
    }
}

/// `0x4AD750` with `0x4079D0`: 7 rows; the release calls in list order, one freed node each, and the emptied list.
#[test]
fn fn_004ad750_release_held_textures() {
    const NODES: [u32; 3] = [0x21CA_C000, 0x21CA_D000, 0x21CA_E000];
    let v = load(include_str!("fn_vectors/004ad750.vec"), "0x004ad750");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (7, 0));
    for c in ok {
        let list = words(&c.inputs[1]);
        let nodes: Vec<(u32, Vec<u32>)> = (0..3).map(|k| (NODES[k], words(&c.inputs[2 + k]))).collect();
        let held = walk_list(list[2], &nodes);
        let n = held.len();
        let mut r = PgScaleform { held_textures: held, list_block: [list[0], 0, 0, 0, 0, 0, 0, 0], ..Default::default() };
        let mut released = Vec::new();
        r.release_held_textures(&mut |t| released.push((1, vec![t])));
        assert!(r.held_textures.is_empty());
        assert_eq!(words(&c.outputs[0]), [r.list_block[0], 0, 0], "case {} list", c.index);
        released.extend(NODES[..n].iter().map(|&a| (0, vec![a])));
        assert_eq!(calls(&c.outputs[1], &[1, 1]), released, "case {} calls", c.index);
    }
}

/// `0x4AD940` with `0x416B80`: 8 rows; the renderer's list after the call, the freed node and the release call.
#[test]
fn fn_004ad940_detach() {
    const NODES: [u32; 3] = [0x21CA_C000, 0x21CA_D000, 0x21CA_E000];
    let v = load(include_str!("fn_vectors/004ad940.vec"), "0x004ad940");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (8, 0));
    for c in ok {
        let t = PgTexture { address: c.input_u32(0), name: 0 };
        let renderer = words(&c.inputs[1])[1];
        let list = words(&c.inputs[3]);
        let nodes: Vec<(u32, Vec<u32>)> = (0..3).map(|k| (NODES[k], words(&c.inputs[4 + k]))).collect();
        let held = walk_list(list[2], &nodes);
        let mut r = PgScaleform { held_textures: held.clone(), list_block: [list[0], 0, 0, 0, 0, 0, 0, 0], ..Default::default() };
        let mut released = Vec::new();
        t.detach((renderer != 0).then_some(&mut r), &mut |a| released.push((1, vec![a])));

        let out = words(&c.outputs[0]);
        let after: Vec<(u32, Vec<u32>)> = (0..3).map(|k| (NODES[k], words(&c.outputs[1 + k]))).collect();
        assert_eq!(out[0], r.list_block[0], "case {} count", c.index);
        assert_eq!(walk_list(out[2], &after), r.held_textures, "case {} from the head", c.index);
        assert_eq!(walk_back(out[1], &after), r.held_textures, "case {} from the tail", c.index);
        let mut want: Vec<(u32, Vec<u32>)> = Vec::new();
        if r.held_textures.len() < held.len() {
            let k = held.iter().position(|&a| a == t.address).expect("the removed entry was listed");
            want.push((0, vec![NODES[k]]));
        }
        want.extend(released);
        assert_eq!(calls(&c.outputs[4], &[1, 1]), want, "case {} calls", c.index);
    }
}

/// `0x4AD680` without the element records `0x84E620` releases: 8 rows; the object's first words, the two lists, the weak
/// proxy, and the calls in order (the detach of each texture, the freed nodes, the 0x400 element records the port leaves
/// out, the proxy's free).
#[test]
fn fn_004ad680_destroy_without_element_records() {
    const NODES: [u32; 2] = [0x21CA_C000, 0x21CB_5000];
    const TEXTURES: [u32; 3] = [0x21CA_D000, 0x21CA_E000, 0x21CA_F000];
    const PROXY: u32 = 0x21CB_1000;
    const ALLOCATOR: u32 = 0x21CB_2000;
    let v = load(include_str!("fn_vectors/004ad680.vec"), "0x004ad680");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (8, 0));
    for c in ok {
        let proxy_at = c.input_u32(1);
        let lists = words(&c.inputs[2]);
        let nodes: Vec<(u32, Vec<u32>)> = (0..2).map(|k| (NODES[k], words(&c.inputs[3 + k]))).collect();
        let mut textures = Vec::new();
        let mut link = lists[4];
        while link != TEXTURE_HEAD {
            assert!(textures.len() < TEXTURES.len(), "case {}: the texture list does not end", c.index);
            let k = TEXTURES.iter().position(|&a| a == link - 0x10).expect("a texture of the spec");
            textures.push(TEXTURES[k]);
            link = words(&c.inputs[5 + k])[2];
        }
        let p = words(&c.inputs[9]);
        assert!(proxy_at == 0 || proxy_at == PROXY);
        let mut proxy = (proxy_at != 0).then(|| WeakProxy { refs: p[0], alive: p[1] as u8 });
        let mut r = PgScaleform {
            held_textures: walk_list(lists[2], &nodes),
            list_block: [lists[0], 0, 0, 0, 0, 0, 0, 0],
            textures,
            ..Default::default()
        };
        let freed_nodes = r.held_textures.len();
        let mut want = Vec::new();
        let freed = r.destroy(
            &mut |r, t| {
                assert_eq!(r.textures.remove(0), t);
                want.push((0, vec![t]));
            },
            proxy.as_mut(),
        );
        assert!(r.textures.is_empty() && r.held_textures.is_empty());

        let obj = words(&c.outputs[0]);
        assert_eq!((obj[0], obj[3]), (r.vtable, proxy_at), "case {} object", c.index);
        assert_eq!(words(&c.outputs[1]), [r.list_block[0], 0, 0, 0, TEXTURE_HEAD, TEXTURE_HEAD], "case {} lists", c.index);
        let q = words(&c.outputs[2]);
        let (refs, alive) = proxy.map_or((p[0], p[1] as u8), |w| (w.refs, w.alive));
        // the three bytes above the flag are not written
        assert_eq!(q, [refs, (p[1] & 0xFFFF_FF00) | u32::from(alive)], "case {} proxy", c.index);

        want.extend(NODES[..freed_nodes].iter().map(|&a| (2, vec![a])));
        want.extend((0..ELEMENT_COUNT).rev().map(|i| (1, vec![RENDERER + (ELEMENT_BASE + i * ELEMENT_SIZE + 0x20) as u32])));
        if freed {
            want.push((3, vec![ALLOCATOR, PROXY]));
        }
        assert_eq!(calls(&c.outputs[3], &[1, 1, 1, 2]), want, "case {} calls", c.index);
    }
}
