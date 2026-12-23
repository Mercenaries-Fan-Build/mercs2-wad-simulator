//! The road driver (`road_driver`), against the exe's bytes. The specs beside the vectors files say what stands in for
//! the callees the port does not have.

use mercs2_ai::road_driver::{AheadAsk, ProbeBox, RoadDriver, RoadWorld, VehicleAhead};
use mercs2_core::random::Lcg;
use support::*;

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    pub fn load(name: &str, function: u32) -> Vectors {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fn_vectors").join(name);
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let v = Vectors::parse(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(v.header("function"), Some(format!("0x{function:08x}").as_str()), "{name}: function");
        assert_eq!(v.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"), "{name}: image");
        assert!(!v.cases.is_empty(), "{name}: no cases");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "{name} case {}: {}", c.index, c.detail);
        }
        v
    }

    /// The bytes of the argument `name`, found by the header's `args:` line.
    pub fn input<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        let line = v.header("args").expect("an args line");
        let at = line.split(',').position(|a| a.split(':').next() == Some(name)).unwrap_or_else(|| panic!("no argument {name}"));
        &c.inputs[at]
    }

    /// The bytes of the capture `name`, found by the header's `captures:` line.
    pub fn output<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        let line = v.header("captures").expect("a captures line");
        let at = line.split(',').position(|a| a == name).unwrap_or_else(|| panic!("no capture {name}"));
        &c.outputs[at]
    }

    pub fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    pub fn float(b: &[u8], at: usize) -> f32 {
        f32::from_bits(word(b, at))
    }

    pub fn floats<const N: usize>(b: &[u8], at: usize) -> [f32; N] {
        std::array::from_fn(|i| float(b, at + 4 * i))
    }

    pub fn put(b: &mut [u8], at: usize, w: u32) {
        b[at..at + 4].copy_from_slice(&w.to_le_bytes());
    }

    /// Whether an input word of the case is a signalling NaN.
    pub fn signalling(c: &Case) -> bool {
        c.inputs.iter().any(|b| {
            (0..b.len() / 4).any(|i| {
                let w = word(b, 4 * i);
                w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0
            })
        })
    }

    /// Word for word, with two allowances. An invalid operation gives `0xFFC00000` on x86, which the exe writes, and
    /// `0x7FC00000` on the arm64 machine the tests run on: that pair is equal. And the harness keeps a signalling NaN's
    /// bits through an x87 load where a processor quiets it: on a row with a signalling-NaN input, two NaNs that differ
    /// in the quiet bit alone are equal.
    pub fn agree(c: &Case, exe: &[u8], port: &[u8], what: &str) {
        assert_eq!(exe.len(), port.len(), "case {}: {what}: length", c.index);
        let snan = signalling(c);
        for at in (0..exe.len() / 4 * 4).step_by(4) {
            let (e, p) = (word(exe, at), word(port, at));
            let quieted = snan && f32::from_bits(e).is_nan() && f32::from_bits(p).is_nan() && e | 0x0040_0000 == p | 0x0040_0000;
            assert!(e == p || (e == 0xFFC0_0000 && p == 0x7FC0_0000) || quieted, "case {}: {what}+{at:#x}: exe {e:08x}, port {p:08x}", c.index);
        }
        let tail = exe.len() / 4 * 4;
        assert_eq!(&exe[tail..], &port[tail..], "case {}: {what}: tail", c.index);
    }
}

/// The record's fields from its bytes; a field past the buffer's end is 0.
fn record_of(b: &[u8]) -> RoadDriver {
    let mut all = b.to_vec();
    all.resize(0x300.max(b.len()), 0);
    let b = &all[..];
    RoadDriver {
        vehicle: word(b, 0x04),
        road: word(b, 0x08),
        lane: word(b, 0x0C) as i32,
        direction: word(b, 0x10) as i32,
        t: float(b, 0x18),
        speed: float(b, 0x1C),
        inverse_length: float(b, 0x20),
        end_node: word(b, 0x30),
        way: word(b, 0x34),
        position: floats(b, 0x3C),
        rotation: floats(b, 0x4C),
        target_t: float(b, 0x7C),
        point: floats(b, 0xA0),
        forward: floats(b, 0xAC),
        to_ahead: floats(b, 0x124),
        to_behind: floats(b, 0x130),
        flags: b[0x1B8],
        flags2: b[0x1B9],
        signal: word(b, 0x1C4),
        junction_kind: word(b, 0x1DC) as i32,
        junction_state: word(b, 0x1E4) as i32,
        blocker: word(b, 0x2EC),
        probe_timer: float(b, 0x2F0),
        blocked_time: float(b, 0x2F4),
    }
}

/// `b` with the words the functions write replaced by the record's.
fn written(b: &[u8], d: &RoadDriver) -> Vec<u8> {
    let mut out = b.to_vec();
    out[0x1B8] = d.flags;
    out[0x1B9] = d.flags2;
    put(&mut out, 0x2EC, d.blocker);
    put(&mut out, 0x2F0, d.probe_timer.to_bits());
    put(&mut out, 0x2F4, d.blocked_time.to_bits());
    out
}

/// A world that answers from a case's log block and writes the calls into a copy of it, as the replaced callees do.
#[derive(Default)]
struct World {
    dt: f32,
    log: Vec<u8>,
    players: Vec<(u32, u32, Option<[f32; 3]>)>,
    noted: Vec<(u32, f32)>,
    probes: Vec<ProbeBox>,
    hit: u32,
    asked: Vec<AheadAsk>,
}

impl World {
    fn count(&mut self, at: usize) {
        let n = word(&self.log, at).wrapping_add(1);
        put(&mut self.log, at, n);
    }

    fn lookup(&mut self, key: u32, pool: u32) -> u32 {
        put(&mut self.log, 0x04, key);
        put(&mut self.log, 0x08, pool);
        self.count(0x0C);
        word(&self.log, 0x00)
    }
}

impl RoadWorld for World {
    fn frame_time(&self) -> f32 {
        self.dt
    }
    fn players(&self) -> i32 {
        self.players.len() as i32
    }
    fn player_character(&self, i: i32) -> u32 {
        self.players[i as usize].0
    }
    fn vehicle_of(&self, character: u32) -> u32 {
        self.players.iter().find(|p| p.0 == character).map_or(0, |p| p.1)
    }
    fn position(&self, key: u32) -> Option<[f32; 3]> {
        self.players.iter().find(|p| p.0 == key).and_then(|p| p.2)
    }
    fn note_road(&mut self, road: u32, t: f32) {
        self.noted.push((road, t));
    }
    fn box_query(&mut self, probe: &ProbeBox) -> u32 {
        self.probes.push(*probe);
        self.hit
    }
    fn vehicle_ahead(&mut self, ask: &AheadAsk) -> Option<VehicleAhead> {
        self.asked.push(*ask);
        let key = word(&self.log, 0x40);
        (key != 0).then(|| VehicleAhead { key, position: floats(&self.log, 0x44), distance: float(&self.log, 0x50), speed: float(&self.log, 0x54) })
    }
    fn vehicle_test_6cd880(&mut self, vehicle: u32) -> bool {
        put(&mut self.log, 0x38, vehicle);
        self.count(0x3C);
        self.log[0x34] != 0
    }
    fn signal_row(&mut self, signal: u32) -> u32 {
        self.lookup(signal, 0x017B_FD88)
    }
    fn signal_allows(&mut self, row: u32, road: u32, way: u32, vehicle: u32) -> bool {
        for (at, w) in [(0x14, row), (0x18, road), (0x1C, way), (0x20, vehicle)] {
            put(&mut self.log, at, w);
        }
        self.count(0x24);
        self.log[0x10] != 0
    }
    fn node_row(&mut self, node: u32) -> u32 {
        self.lookup(node, 0x017B_FE28)
    }
    fn way_on(&mut self, _row: u32, way: u32) -> i32 {
        put(&mut self.log, 0x2C, way);
        self.count(0x30);
        word(&self.log, 0x28) as i32
    }
}

#[test]
fn fn_005515f0_near_the_roads_end() {
    let v = load("005515f0.vec", 0x0055_15F0);
    for c in &v.cases {
        let rec = record_of(input(&v, c, "rec"));
        let got = rec.near_end(float(input(&v, c, "distance"), 0));
        assert_eq!(u32::from(got), word(output(&v, c, "eax"), 0) & 0xFF, "case {}", c.index);
    }
}

#[test]
fn fn_00552040_a_player_in_the_way() {
    let v = load("00552040.vec", 0x0055_2040);
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let (g, rides) = (input(&v, c, "world"), input(&v, c, "rides"));
        let n = word(input(&v, c, "count"), 0) as i32;
        assert!(n <= 3, "case {}: player count {n}", c.index);
        let players = (0..n.max(0) as usize)
            .map(|i| {
                if i == 2 {
                    return (0, 0, None);
                }
                let p = input(&v, c, ["player0", "player1"][i]);
                let character = if word(p, 0x30) == u32::MAX { 0 } else { word(p, 0x20) };
                let ride = match character {
                    0x11 => word(rides, 0),
                    0x12 => word(rides, 4),
                    _ => 0,
                };
                let entry = [0x10, 0x24].into_iter().find(|&e| word(g, e) == character);
                let position = entry.filter(|&e| g[e + 4] != 0).map(|e| floats(g, e + 8));
                (character, ride, position)
            })
            .collect();
        let got = record_of(before).player_in_way(&World { players, ..World::default() });
        assert_eq!(u32::from(got), word(output(&v, c, "eax"), 0) & 0xFF, "case {}", c.index);
        agree(c, output(&v, c, "out:rec"), before, "rec");
    }
}

#[test]
fn fn_00552200_the_blocked_way_probe() {
    let v = load("00552200.vec", 0x0055_2200);
    for c in &v.cases {
        let (before, log) = (input(&v, c, "rec"), input(&v, c, "log"));
        let mut d = record_of(before);
        let mut rng = Lcg::new(word(input(&v, c, "seed"), 0));
        let players = if word(log, 0x1C0) != 0 { vec![(1, 0, Some(d.point))] } else { Vec::new() };
        let mut world = World { dt: float(input(&v, c, "dt"), 0), players, hit: word(log, 0xA0), ..World::default() };
        let got = d.probe(float(input(&v, c, "angle"), 0), &mut world, &mut rng);

        assert_eq!(u32::from(got), word(output(&v, c, "eax"), 0) & 0xFF, "case {}: blocked", c.index);
        agree(c, output(&v, c, "out:rec"), &written(before, &d), "rec");
        agree(c, output(&v, c, "mem:0x00DFCBAC:4"), &rng.state.to_le_bytes(), "seed");

        // 0x502900 files the road only when it is not 0 and t is not outside 0..1.
        let filed = word(output(&v, c, "mem:0x01175D68:4"), 0);
        match world.noted[..] {
            [] => assert_eq!(filed, 0, "case {}: 0x502900 not called", c.index),
            [(road, t)] => {
                // A NaN t is filed: neither comparison holds for it.
                let outside = [t < 0.0, t > 1.0].contains(&true);
                assert_eq!(filed, u32::from(road != 0 && !outside), "case {}: 0x502900", c.index);
                if filed == 1 {
                    assert_eq!(word(output(&v, c, "mem:0x00ED55F4:4"), 0), road, "case {}: road", c.index);
                    agree(c, output(&v, c, "mem:0x00ED55D4:4"), &t.to_bits().to_le_bytes(), "t");
                }
            }
            _ => panic!("case {}: 0x502900 called more than once", c.index),
        }

        let asked = output(&v, c, "mem:0x017CB0A4:0x70");
        assert_eq!(word(asked, 0), world.probes.len() as u32, "case {}: 0x57ADA0 calls", c.index);
        if let Some(p) = world.probes.first() {
            assert_eq!(word(asked, 4), p.vehicle, "case {}: the vehicle asked about", c.index);
            let corners: Vec<u8> = p.min.iter().chain(&p.max).flat_map(|f| f.to_bits().to_le_bytes()).collect();
            agree(c, &asked[0x0C..0x24], &corners, "box");
            let frame: Vec<u8> = p.frame.iter().flat_map(|f| f.to_bits().to_le_bytes()).collect();
            agree(c, &asked[0x2C..0x6C], &frame, "frame");
        }
    }
}

#[test]
fn fn_00552740_the_speed_behind_a_vehicle() {
    let v = load("00552740.vec", 0x0055_2740);
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let f = |name: &str| float(input(&v, c, name), 0);
        let mut speed = f("speed");
        let got = record_of(before).follow(floats(input(&v, c, "other"), 0), f("closing"), f("distance"), f("cruise"), &mut speed);
        assert_eq!(u32::from(got), word(output(&v, c, "eax"), 0) & 0xFF, "case {}", c.index);
        agree(c, output(&v, c, "out:speed"), &speed.to_bits().to_le_bytes(), "speed");
        agree(c, output(&v, c, "out:rec"), before, "rec");
    }
}

#[test]
fn fn_00552900_the_speed_at_a_junction() {
    let v = load("00552900.vec", 0x0055_2900);
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let mut world = World { log: input(&v, c, "log").to_vec(), ..World::default() };
        let got = record_of(before).junction_speed(float(input(&v, c, "speed"), 0), float(input(&v, c, "cruise"), 0), &mut world);
        agree(c, &output(&v, c, "xmm0")[..4], &got.to_bits().to_le_bytes(), "xmm0");
        agree(c, output(&v, c, "out:rec"), before, "rec");
        agree(c, output(&v, c, "out:log"), &world.log, "log");
    }
}

#[test]
fn fn_00552b30_a_step_of_road_driving() {
    let v = load("00552b30.vec", 0x0055_2B30);
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let exe_log = output(&v, c, "out:log");
        let mut d = record_of(before);
        let mut world = World { dt: float(input(&v, c, "dt"), 0), log: input(&v, c, "log").to_vec(), ..World::default() };
        let mut rng = Lcg::new(0);
        let (speed, reason) = d.drive(float(input(&v, c, "cruise"), 0), float(input(&v, c, "angle"), 0), &mut world, &mut rng);

        agree(c, &output(&v, c, "xmm0")[..4], &speed.to_bits().to_le_bytes(), "xmm0");
        assert_eq!(word(output(&v, c, "out:reason"), 0), reason as u32, "case {}: reason", c.index);
        agree(c, output(&v, c, "out:rec"), &written(before, &d), "rec");
        assert!(world.probes.is_empty() && rng.state == 0, "case {}: the timer runs", c.index);

        // The words 0x551C60 was given. The pointer words are the run's own addresses and are taken from it.
        if let Some(a) = world.asked.first() {
            for at in [0x60, 0x78, 0x7C, 0x80, 0x84] {
                let w = word(exe_log, at);
                put(&mut world.log, at, w);
            }
            let words = [a.skip, a.lane as u32, a.direction as u32, a.t.to_bits(), a.road];
            for (i, w) in words.into_iter().enumerate() {
                put(&mut world.log, 0x64 + 4 * i, w);
            }
            put(&mut world.log, 0x88, a.mode as u32);
            for (i, x) in a.point.into_iter().enumerate() {
                put(&mut world.log, 0x90 + 4 * i, x.to_bits());
            }
        }
        agree(c, exe_log, &world.log, "log");
    }
}
