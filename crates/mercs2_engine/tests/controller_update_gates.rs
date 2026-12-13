//! Gate A11: the human animation controller's Update `0x689980` ([`HumanAnimationControllerNEW::update`]) against the exe's
//! bytes run in the notes emulator on the on-foot hero of two captures
//! ([`a11_controller_update_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a11_controller_update_emu.py)):
//! `gate_data/npc_actors/a11_clean.tsv` (the clean-load capture, sha256 `b4c76a8e…bd9a4a3`) and `a11_mattias.tsv` (sha256
//! `51c67843…c58fe12`).
//!
//! Per case the controller, its top Blend and node as captured are built in the port, the case's constructed value set, and the
//! Update run with the case's `dt`; after each Update the port must hold the exe's `+0x88` slot, `+0x94`, `+0x98`, `+0x9C`,
//! `+0xB0`, `+0xB4`, the `+0x74` list, every active top track (slot, source, progress, rate, eased, weight, flags), the node words
//! `+0x08`, the snapshot's word and outputs, the pool's free and used lists with each node's word `+0x08`, and RTHuman `+0x30`,
//! `+0x34`, `+0x3C`, bit for bit. The exe's stubbed calls (the ActionTable update `0x68A8C0`, the node Update `0x73CC40`, the
//! snapshot capture `0x735DC0`) are the ones the port lists as unported or, for `0x73CC40`, hands to the `node_update` this
//! gate stubs the same way (gate A12 runs the node's Update), in the same cases.
//!
//! The soldier builder hands out the pool's head with the two words of Init `0x73B550` this gate reads (word `+0x08` = its bits
//! 0–2 and a count of 1, `0x73B57A`; RTHuman `+0x3C` bit `0x20` cleared, `0x7405C2`); the rest of Init is gate A9's.

use mercs2_engine::anim::soldier::{LandMovement, PooledNode, SoldierPool};
use mercs2_engine::spawn::{ControllerFrame, DispatchReads, HumanAnimationControllerNEW, StanceNode, DEFAULT_STANCE, SNAPSHOT_SOURCE};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

struct Gate {
    name: &'static str,
    rows: Vec<[String; 4]>,
}

impl Gate {
    fn load(name: &'static str) -> Gate {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("gate_data/npc_actors/a11_{name}.tsv"));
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
        Gate { name, rows }
    }

    fn one(&self, kind: &str, case: &str, a: &str) -> Vec<String> {
        let r = self.rows.iter().find(|r| r[0] == kind && r[1] == case && r[2] == a).unwrap_or_else(|| panic!("{}: no {kind} {case} {a}", self.name));
        if r[3].is_empty() {
            return Vec::new();
        }
        r[3].split(',').map(str::to_string).collect()
    }

    fn many(&self, kind: &str, case: &str, prefix: &str) -> Vec<(String, Vec<String>)> {
        self.rows
            .iter()
            .filter(|r| r[0] == kind && r[1] == case && r[2].starts_with(prefix))
            .map(|r| (r[2].clone(), r[3].split(',').map(str::to_string).collect()))
            .collect()
    }

    fn hero(&self) -> (u32, u32) {
        let h = self.one("hero", "-", "-");
        (hex(&h[0]), hex(&h[1]))
    }

    /// `(node, word +0x08)` of a pool list row.
    fn list(&self, kind: &str, case: &str, pass: u32) -> Vec<(u32, u16)> {
        self.one(kind, case, &pass.to_string())
            .iter()
            .map(|p| {
                let (n, w) = p.split_once(':').unwrap();
                (hex(n), hex(w) as u16)
            })
            .collect()
    }
}

/// A pool node named by its capture address, holding word `+0x08`.
fn node(addr: u32, word: u16, owner: u32) -> PooledNode {
    let mut n = LandMovement::new(0).unwrap();
    n.pooled = true;
    n.word_08 = word;
    n.guid = owner;
    n.b[6] = 1;
    PooledNode { wrapper: addr, node: Box::new(n) }
}

/// The case's state before its first Update, in the port.
struct Port {
    ctrl: HumanAnimationControllerNEW,
    pool: SoldierPool,
    rt: mercs2_core::RtHuman,
    item: mercs2_core::Entity,
}

fn port_of(g: &Gate, case: &str) -> Port {
    let (guid, _) = g.hero();
    let c0 = g.one("ctrl", case, "0");
    let current = hex(&c0[1]);
    let used = g.list("used", case, 0);
    assert_eq!(used.iter().map(|u| u.0).collect::<Vec<_>>(), vec![current], "{}: the capture's used list is the hero's node", g.name);
    let free = g.list("free", case, 0);
    let pool = SoldierPool::with_lists(free.iter().map(|&(n, w)| node(n, w, 0)).collect(), vec![(current, false)], 0x7000_0000);
    // the controller as captured: built with the capture's node (the dispatch's hold makes its count the capture's), then its
    // one top track's fade as captured
    let mut ctrl = HumanAnimationControllerNEW::spawned(guid, false, None);
    let mut rng = mercs2_core::random::Lcg::new(0);
    let mut handed = Some(node(current, used[0].1 - 8, guid));
    let mut build = |_: mercs2_anim::soldier::SoldierClass, _: &mut mercs2_core::random::Lcg, _: &mut u16| Ok(handed.take().expect("one node"));
    let mut scratch = 0u16;
    ctrl.activate(DEFAULT_STANCE, &mut DispatchReads { speeds: None, orientation: None, rng: &mut rng, soldier: &mut build }, &mut scratch).unwrap();
    let tracks = g.many("track", case, "0.");
    assert_eq!(tracks.len(), 1, "{}: one top track before", g.name);
    let t = &tracks[0].1;
    let slot = ctrl.track.unwrap();
    assert_eq!(slot as u32, hex(&t[0]));
    let tr = &mut ctrl.top.slots_mut()[slot];
    tr.progress = f32::from_bits(hex(&t[2]));
    tr.rate = f32::from_bits(hex(&t[3]));
    tr.eased = f32::from_bits(hex(&t[4]));
    tr.weight = f32::from_bits(hex(&t[5]));
    tr.flags = hex(&t[6]) as u8;
    ctrl.pending_stance = hex(&c0[4]);
    assert_eq!(hex(&c0[5]), 0, "+0xB4 as captured");
    let r = g.one("rth", case, "0");
    let mut rt = mercs2_core::RtHuman::at_creation(None, false);
    rt.words_18[6] = f32::from_bits(hex(&r[0]));
    rt.words_18[7] = f32::from_bits(hex(&r[1]));
    rt.flags_3c = hex(&r[2]) as u16;
    let mut w = mercs2_core::World::new();
    let item = w.spawn(());
    Port { ctrl, pool, rt, item }
}

/// The frame the case's Update reads: the hero Upright with RuntimeHealth at its template's (clean-load 100, Mattias 120:
/// the captures' records), the case's primary item and health.
fn frame_of(g: &Gate, case: &str, item: mercs2_core::Entity) -> ControllerFrame {
    let health = if g.name == "mattias" { 120.0 } else { 100.0 };
    let mut f = ControllerFrame { primary: None, thrown: false, health: Some(health), stance: DEFAULT_STANCE };
    if case.starts_with("item") {
        f.primary = Some(item);
    }
    match case {
        "item_dead" => f.health = Some(f32::from_bits(0x3C23_D70A)),
        "item_nan" => f.health = Some(f32::NAN),
        "item_thrown" => f.thrown = true,
        _ => {}
    }
    f
}

/// One Update of the port's case state; answers the unported addresses it reached.
fn update(p: &mut Port, frame: &ControllerFrame, dt: f32) -> Vec<u32> {
    let pool = std::cell::RefCell::new(&mut p.pool);
    let mut rng = mercs2_core::random::Lcg::new(0);
    let mut build = |_: mercs2_anim::soldier::SoldierClass, _: &mut mercs2_core::random::Lcg, flags: &mut u16| {
        let mut n = pool.borrow_mut().fetch()?;
        n.node.word_08 = (n.node.word_08 & 7) | 8;
        *flags &= !0x20;
        Ok(n)
    };
    let mut node_updates = 0;
    let mut node_update = |_: &mut LandMovement, _: &mut mercs2_core::RtHuman, _: &mut mercs2_core::random::Lcg| {
        node_updates += 1;
        Ok(())
    };
    let out = p
        .ctrl
        .update(dt, frame, &mut p.rt, &mut DispatchReads { speeds: None, orientation: None, rng: &mut rng, soldier: &mut build }, &mut node_update)
        .unwrap();
    for n in out.released {
        pool.borrow_mut().release(n).unwrap();
    }
    let mut reached = out.unported;
    reached.extend(std::iter::repeat_n(0x0073_5DC0, out.captures));
    reached.extend(std::iter::repeat_n(0x0073_CC40, node_updates));
    reached
}

/// The port's state against the exe's after Update `pass`: a list of the differences.
fn differences(g: &Gate, case: &str, pass: u32, p: &Port) -> Vec<String> {
    let mut d = Vec::new();
    let mut check = |what: &str, got: String, want: String| {
        if got != want {
            d.push(format!("{} {case} pass {pass}: {what}: port {got}, exe {want}", g.name));
        }
    };
    let c = g.one("ctrl", case, &pass.to_string());
    let node_addr = match &p.ctrl.node {
        Some(StanceNode::Soldier(n)) => n.wrapper,
        Some(StanceNode::Civ(_)) => panic!("a civ node"),
        None => 0,
    };
    check("+0x88 slot", p.ctrl.track.map_or(-1, |s| s as i64).to_string(), c[0].clone());
    check("+0x94", format!("0x{node_addr:08X}"), c[1].clone());
    check("+0x98", format!("0x{node_addr:08X}"), c[2].clone());
    check("+0x9C held", p.ctrl.snapshot.is_some().to_string(), (hex(&c[3]) != 0).to_string());
    check("+0xB0", format!("0x{:08X}", p.ctrl.pending_stance), c[4].clone());
    check("+0xB4 held", p.ctrl.primary_item.is_some().to_string(), (hex(&c[5]) != 0).to_string());
    check("+0x80", format!("0x{:08X}", p.ctrl.released.len()), c[6].clone());
    check("+0x74", format!("{:?}", p.ctrl.released.iter().map(|(_, n)| format!("0x{:08X}", n.wrapper)).collect::<Vec<_>>()), format!("{:?}", c[7..].to_vec()));
    let snap_addr = hex(&c[3]);
    let source_addr = |s: u32| -> u32 {
        if s == SNAPSHOT_SOURCE {
            snap_addr
        } else if s == p.ctrl.node_source && p.ctrl.node.is_some() {
            node_addr
        } else {
            p.ctrl.released.iter().find(|(r, _)| *r == s).map_or(u32::MAX, |(_, n)| n.wrapper)
        }
    };
    let want_tracks: Vec<String> = g.many("track", case, &format!("{pass}.")).iter().map(|(_, v)| v.join(",")).collect();
    let got_tracks: Vec<String> = p
        .ctrl
        .top
        .active()
        .iter()
        .map(|&s| {
            let t = &p.ctrl.top.slots()[s];
            format!(
                "{s},0x{:08X},0x{:08X},0x{:08X},0x{:08X},0x{:08X},0x{:08X}",
                source_addr(t.source.unwrap()),
                t.progress.to_bits(),
                t.rate.to_bits(),
                t.eased.to_bits(),
                t.weight.to_bits(),
                t.flags
            )
        })
        .collect();
    check("top tracks", format!("{got_tracks:?}"), format!("{want_tracks:?}"));
    for (a, v) in g.many("node", case, &format!("{pass}.")) {
        let addr = hex(a.split_once('.').unwrap().1);
        if snap_addr == 0 && (0x7005_0000..0x7008_0000).contains(&addr) {
            // a snapshot the Update deleted (the emulator's allocation scratch; the exe's row reads the freed memory)
            check("a deleted snapshot", format!("{:?}", p.ctrl.snapshot), "None".to_string());
            continue;
        }
        let got = if addr == node_addr {
            match &p.ctrl.node {
                Some(StanceNode::Soldier(n)) => Some(n.node.word_08),
                _ => None,
            }
        } else if addr == snap_addr && addr != 0 {
            p.ctrl.snapshot.map(|s| s.word_08)
        } else {
            p.ctrl.released.iter().find(|(_, n)| n.wrapper == addr).map(|(_, n)| n.node.word_08).or_else(|| {
                p.pool.free_wrappers().iter().position(|&w| w == addr).map(|i| p.pool.free_nodes().nth(i).unwrap().word_08)
            })
        };
        check(&format!("node 0x{addr:08X} word +0x08"), format!("{got:?}"), format!("{:?}", Some(hex(&v[0]) as u16)));
    }
    let snap = g.rows.iter().find(|r| r[0] == "snap" && r[1] == case && r[2] == pass.to_string());
    check(
        "snapshot word, outputs",
        format!("{:?}", p.ctrl.snapshot.map(|s| (s.word_08, s.outputs))),
        format!("{:?}", snap.map(|r| {
            let v: Vec<&str> = r[3].split(',').collect();
            (hex(v[0]) as u16, v[1].parse::<u8>().unwrap())
        })),
    );
    let free: Vec<(u32, u16)> = p.pool.free_wrappers().into_iter().zip(p.pool.free_nodes().map(|n| n.word_08)).collect();
    check("free list", format!("{free:08X?}"), format!("{:08X?}", g.list("free", case, pass)));
    check("used list", format!("{:08X?}", p.pool.used_wrappers()), format!("{:08X?}", g.list("used", case, pass).iter().map(|u| u.0).collect::<Vec<_>>()));
    let r = g.one("rth", case, &pass.to_string());
    check(
        "RTHuman +0x30, +0x34, +0x3C",
        format!("0x{:08X},0x{:08X},0x{:08X}", p.rt.words_18[6].to_bits(), p.rt.words_18[7].to_bits(), p.rt.flags_3c),
        r.join(","),
    );
    d
}

const CASES: [&str; 10] = ["steady", "steady_aim", "spring", "item", "item_dead", "item_nan", "item_thrown", "invehicle", "invehicle_aim", "item_twice"];

/// Every case of both captures, after every Update, equal to the exe; the unported calls are the exe's stubbed ones.
#[test]
fn the_controller_update_matches_fun_00689980() {
    for name in ["clean", "mattias"] {
        let g = Gate::load(name);
        for case in CASES {
            let mut p = port_of(&g, case);
            let frame = frame_of(&g, case, p.item);
            let mut unported = update(&mut p, &frame, f32::from_bits(0x3D08_8889));
            let d = differences(&g, case, 1, &p);
            assert!(d.is_empty(), "{}", d.join("\n"));
            if case == "item_twice" {
                unported.extend(update(&mut p, &frame, 0.25));
                let d = differences(&g, case, 2, &p);
                assert!(d.is_empty(), "{}", d.join("\n"));
            }
            let calls: Vec<u32> = g
                .many("call", case, "")
                .iter()
                .filter_map(|(_, v)| match v[0].as_str() {
                    "action_68A8C0" => Some(0x0068_A8C0),
                    "node_update_73CC40" => Some(0x0073_CC40),
                    "snapshot_capture_735DC0" => Some(0x0073_5DC0),
                    _ => None,
                })
                .collect();
            let mut got = unported.clone();
            let mut want = calls.clone();
            got.sort_unstable();
            want.sort_unstable();
            assert_eq!(got, want, "{name} {case}: the unported calls are the exe's stubbed ones");
        }
    }
}

/// Negative controls, each a change the gate must see: a thrown item taken as not thrown rebuilds where the exe does not; the
/// spring with the velocity term's `dt` applied after the sum's division gives other bits; a release to the free list's head
/// orders the list otherwise than the exe.
#[test]
fn the_gate_sees_each_negative_control() {
    let g = Gate::load("clean");
    let mut p = port_of(&g, "item_thrown");
    let mut frame = frame_of(&g, "item_thrown", p.item);
    frame.thrown = false;
    update(&mut p, &frame, f32::from_bits(0x3D08_8889));
    assert!(!differences(&g, "item_thrown", 1, &p).is_empty(), "the WeaponThrown test");

    let r0 = g.one("rth", "spring", "0");
    let r1 = g.one("rth", "spring", "1");
    let (x, v, dt) = (f32::from_bits(hex(&r0[0])), f32::from_bits(hex(&r0[1])), f32::from_bits(0x3D08_8889));
    let w = 2.0 / 0.1f32;
    let k = w * dt;
    let d = ((k * 0.235 + 0.48) * k + 1.0) * k + 1.0;
    let wrong = (x * w + v) / d * dt;
    assert_ne!((wrong + x).to_bits(), hex(&r1[0]), "the spring's order");

    let mut p = port_of(&g, "item");
    let frame = frame_of(&g, "item", p.item);
    update(&mut p, &frame, f32::from_bits(0x3D08_8889));
    let exe = g.list("free", "item", 1);
    let released = exe.last().unwrap().0;
    let mut head_first: Vec<u32> = vec![released];
    head_first.extend(exe.iter().map(|e| e.0).filter(|&n| n != released));
    assert_ne!(head_first, exe.iter().map(|e| e.0).collect::<Vec<_>>(), "a release to the head");
    assert_eq!(p.pool.free_wrappers(), exe.iter().map(|e| e.0).collect::<Vec<_>>());
}
