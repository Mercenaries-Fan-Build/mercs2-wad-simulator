//! Gate A10: `mercs2_anim::soldier::SoldierPool` (release `0x68C070`, fetch `0x248B8C0`) against the exe's bytes run in the notes
//! emulator on the mid-mission capture's pool
//! ([`a10_soldier_pool_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a10_soldier_pool_emu.py)):
//! free 16 / used 14 wrappers, all warm-up nodes. `gate_data/a10/a10_soldier_pool.tsv` (sha256 `73bba306…c48382f5`).
//!
//! Cases: each used node released alone; the first released then two fetches; the first released with its wrapper's `+0x20`
//! set (a node built on demand); a free node released (in no used list). Per case the free and used lists after (wrapper order,
//! each node's owner `+0x2C`), the fetched nodes, and the fault.

use std::collections::HashMap;

use mercs2_anim::soldier::{LandMovement, PooledNode, SoldierPool};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

/// `(kind, case, a) -> b`, the rows in file order.
struct Gate {
    rows: Vec<[String; 4]>,
}

/// One list entry: wrapper, node, wrapper `+0x20` byte, node word `+0x08`, node owner `+0x2C`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Entry {
    wrapper: u32,
    node: u32,
    byte20: u32,
    word08: u16,
    owner: u32,
}

impl Gate {
    fn load() -> Gate {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/a10/a10_soldier_pool.tsv");
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let rows = text
            .lines()
            .filter(|l| !l.starts_with('#') && !l.starts_with("kind\t"))
            .map(|l| {
                let v: Vec<&str> = l.split('\t').collect();
                assert_eq!(v.len(), 4, "{l}");
                [v[0].to_string(), v[1].to_string(), v[2].to_string(), v[3].to_string()]
            })
            .collect();
        Gate { rows }
    }

    fn rows(&self, kind: &str, case: &str) -> Vec<&[String; 4]> {
        self.rows.iter().filter(|r| r[0] == kind && r[1] == case).collect()
    }

    fn list(&self, kind: &str, case: &str) -> Vec<Entry> {
        self.rows(kind, case)
            .iter()
            .enumerate()
            .map(|(i, r)| {
                assert_eq!(r[2], i.to_string(), "{kind} {case}: rows in list order");
                let w: Vec<u32> = r[3].split(',').map(hex).collect();
                Entry { wrapper: w[0], node: w[1], byte20: w[2], word08: w[3] as u16, owner: w[4] }
            })
            .collect()
    }
}

/// The node a capture entry holds, as far as the pool's behaviour reads it: its owner (`+0x2C`), its word `+0x08`, and pooled.
fn node_of(e: &Entry) -> PooledNode {
    let mut n = LandMovement::new(0).unwrap();
    n.guid = e.owner;
    n.word_08 = e.word08;
    n.pooled = true;
    PooledNode { wrapper: e.wrapper, node: Box::new(n) }
}

/// The capture's pool in the port, and the node address of each wrapper.
fn pool_of(g: &Gate) -> (SoldierPool, Vec<Entry>, Vec<Entry>, HashMap<u32, u32>) {
    let free = g.list("free", "-");
    let used = g.list("used", "-");
    let nodes = free.iter().chain(&used).map(|e| (e.wrapper, e.node)).collect();
    let pool = SoldierPool::with_lists(free.iter().map(node_of).collect(), used.iter().map(|e| (e.wrapper, e.byte20 != 0)).collect(), 0);
    (pool, free, used, nodes)
}

/// The port's lists against the case's: wrapper order, and each free node's owner (a recycled node keeps its state).
fn check_lists(g: &Gate, case: &str, pool: &SoldierPool) {
    let free = g.list("free", case);
    let used = g.list("used", case);
    assert_eq!(pool.free_wrappers(), free.iter().map(|e| e.wrapper).collect::<Vec<_>>(), "{case}: the free list");
    assert_eq!(pool.used_wrappers(), used.iter().map(|e| e.wrapper).collect::<Vec<_>>(), "{case}: the used list");
    assert_eq!(pool.free_nodes().map(|n| n.guid).collect::<Vec<_>>(), free.iter().map(|e| e.owner).collect::<Vec<_>>(), "{case}: owners");
    assert_eq!(
        pool.free_nodes().map(|n| n.word_08).collect::<Vec<_>>(),
        free.iter().map(|e| e.word08).collect::<Vec<_>>(),
        "{case}: each free node's word +0x08 (a released node's count goes to 0)"
    );
    let count: Vec<u32> = g.rows("count", case)[0][3].split(',').map(hex).collect();
    assert_eq!((free.len() as u32, used.len() as u32), (count[0], count[1]), "{case}: the counts +0x0C / +0x1C");
}

#[test]
fn the_capture_pool_holds_the_warm_up() {
    let g = Gate::load();
    let (_, free, used, _) = pool_of(&g);
    assert_eq!(free.len() + used.len(), SoldierPool::WARM_UP, "0x34A0049 builds 30");
    assert!(free.iter().chain(&used).all(|e| e.byte20 == 0), "every warm-up wrapper's +0x20 is clear");
    let p = SoldierPool::new().unwrap();
    assert_eq!(p.free_wrappers(), (0..30).collect::<Vec<u32>>());
    assert!(p.used_wrappers().is_empty());
    assert!(p.free_nodes().all(|n| n.pooled && *n == {
        let mut c = LandMovement::new(0).unwrap();
        c.pooled = true;
        c.word_08 |= 4;
        c
    }));
    // The new-game capture's 28 never-owned pool nodes hold word +0x08 = 0x000F (ws-anim1 a8_pool.txt): the constructor's
    // 0x000B with the pool's bit 2.
    assert!(p.free_nodes().all(|n| n.word_08 == 0x000F && n.refs() == 1));
}

#[test]
fn release_matches_fun_0068c070_for_every_used_node() {
    let g = Gate::load();
    let (pool, _, used, _) = pool_of(&g);
    for (i, e) in used.iter().enumerate() {
        let mut p = pool.clone();
        p.release(node_of(e)).unwrap();
        check_lists(&g, &format!("release_{i}"), &p);
    }
}

/// The released node goes to the free list's tail and the fetch takes the head: FIFO. Negative control: a release to the head
/// would hand the released node out first.
#[test]
fn release_then_fetch_matches_the_exe() {
    let g = Gate::load();
    let (mut p, free, used, nodes) = pool_of(&g);
    p.release(node_of(&used[0])).unwrap();
    let got: Vec<u32> = (0..2).map(|_| nodes[&p.fetch().unwrap().wrapper]).collect();
    let exe: Vec<u32> = g.rows("fetch", "release_fetch").iter().map(|r| hex(&r[3])).collect();
    assert_eq!(got, exe);
    check_lists(&g, "release_fetch", &p);
    assert_ne!(exe[0], used[0].node, "a release to the head would hand {:08X} out first", used[0].node);
    assert_eq!(exe[0], free[0].node);
}

/// A wrapper with `+0x20` set (built on demand) is destroyed with its node: the destructor (vtable `+4` with 1) and the free.
#[test]
fn an_on_demand_node_is_destroyed_on_release() {
    let g = Gate::load();
    let (_, free, used, _) = pool_of(&g);
    let mut p = SoldierPool::with_lists(
        free.iter().map(node_of).collect(),
        used.iter().enumerate().map(|(i, e)| (e.wrapper, i == 0)).collect(),
        0,
    );
    p.release(node_of(&used[0])).unwrap();
    check_lists(&g, "overflow", &p);
    let calls: Vec<&str> = g.rows("call", "overflow").iter().map(|r| r[3].split(',').next().unwrap()).collect::<Vec<_>>();
    assert_eq!(calls, ["destructor", "free_84ACD0"]);
}

/// Releasing a node in no used list: the exe faults at `0x68C0F1` (retail-defect catalog #91); the port's error names it.
#[test]
fn releasing_a_free_node_is_the_exes_fault() {
    let g = Gate::load();
    let (mut p, free, _, _) = pool_of(&g);
    assert!(g.rows("fault", "not_used")[0][3].contains("eip 0068C0F1"));
    let e = p.release(node_of(&free[0])).unwrap_err();
    assert!(e.starts_with("0x68C0F1:"), "{e}");
}

/// The free list empty: the fetch builds a node, marks its wrapper built on demand, and a release drops it.
#[test]
fn an_empty_pool_builds_and_then_destroys() {
    let mut p = SoldierPool::with_lists(Vec::new(), Vec::new(), 7);
    let n = p.fetch().unwrap();
    assert_eq!(n.wrapper, 7);
    assert!(n.node.pooled);
    assert_eq!(p.used_wrappers(), vec![7]);
    p.release(n).unwrap();
    assert!(p.free_wrappers().is_empty() && p.used_wrappers().is_empty());
}
