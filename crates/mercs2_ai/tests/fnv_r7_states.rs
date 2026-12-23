//! The road driver (`road_driver`), against the exe's bytes. The specs beside the vectors files say what stands in for
//! the callees the port does not have.

use mercs2_ai::road_driver::{AheadAsk, ProbeBox, RoadDriver, RoadJoin, RoadWorld, VehicleAhead};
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
    all.resize(0x348.max(b.len()), 0);
    let b = &all[..];
    RoadDriver {
        owner: word(b, 0x00),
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
        stamp: word(b, 0x48),
        rotation: floats(b, 0x4C),
        road_position: floats(b, 0x5C),
        road_rotation: floats(b, 0x6C),
        target_t: float(b, 0x7C),
        path: word(b, 0x80),
        word_84: word(b, 0x84),
        lane_point: floats(b, 0xC4),
        to_lane_point: floats(b, 0xD0),
        step: float(b, 0xDC),
        path_ahead: floats(b, 0xE8),
        path_behind: floats(b, 0xF4),
        road_ahead: floats(b, 0x100),
        road_behind: floats(b, 0x10C),
        span: floats(b, 0x118),
        velocity: floats(b, 0x88),
        heading: floats(b, 0x94),
        point: floats(b, 0xA0),
        forward: floats(b, 0xAC),
        side: floats(b, 0xB8),
        t_ahead: float(b, 0xE0),
        t_behind: float(b, 0xE4),
        to_ahead: floats(b, 0x124),
        to_behind: floats(b, 0x130),
        tangent_ahead: floats(b, 0x13C),
        tangent_behind: floats(b, 0x148),
        member_t: float(b, 0x154),
        member_lane: word(b, 0x158) as i32,
        member_road: word(b, 0x15C),
        member_direction: word(b, 0x16C) as i32,
        next_road: word(b, 0x160),
        next_word: word(b, 0x164),
        next_lane: word(b, 0x168) as i32,
        next_direction: word(b, 0x170) as i32,
        lane_there: [b[0x174], b[0x175], b[0x176], b[0x177]],
        lane_min: floats(b, 0x178),
        lane_max: floats(b, 0x188),
        lane_group: [word(b, 0x198), word(b, 0x19C), word(b, 0x1A0), word(b, 0x1A4)],
        flags: b[0x1B8],
        flags2: b[0x1B9],
        byte_1ba: b[0x1BA],
        across: b[0x1BB],
        byte_1bc: b[0x1BC],
        word_1c0: word(b, 0x1C0),
        signal: word(b, 0x1C4),
        junction_kind: word(b, 0x1DC) as i32,
        junction_state: word(b, 0x1E4) as i32,
        blocker: word(b, 0x2EC),
        probe_timer: float(b, 0x2F0),
        blocked_time: float(b, 0x2F4),
        draw_100: word(b, 0x32C),
        word_330: word(b, 0x330),
        draw_table: float(b, 0x334),
        draw_338: float(b, 0x338),
        lane_at: word(b, 0x33C) as i32,
        across_distance: float(b, 0x340),
    }
}

/// `b` with every field of the record written back at its offset, as far as the buffer reaches. A word that has no
/// field keeps its bytes, so a write of the exe's that the record does not have shows as a difference.
fn written(b: &[u8], d: &RoadDriver) -> Vec<u8> {
    let mut out = b.to_vec();
    out.resize(0x348.max(b.len()), 0);
    let words = [
        (0x00, d.owner),
        (0x04, d.vehicle),
        (0x08, d.road),
        (0x0C, d.lane as u32),
        (0x10, d.direction as u32),
        (0x18, d.t.to_bits()),
        (0x1C, d.speed.to_bits()),
        (0x20, d.inverse_length.to_bits()),
        (0x30, d.end_node),
        (0x34, d.way),
        (0x48, d.stamp),
        (0x7C, d.target_t.to_bits()),
        (0x80, d.path),
        (0x84, d.word_84),
        (0xDC, d.step.to_bits()),
        (0xE0, d.t_ahead.to_bits()),
        (0xE4, d.t_behind.to_bits()),
        (0x154, d.member_t.to_bits()),
        (0x158, d.member_lane as u32),
        (0x15C, d.member_road),
        (0x160, d.next_road),
        (0x164, d.next_word),
        (0x168, d.next_lane as u32),
        (0x16C, d.member_direction as u32),
        (0x170, d.next_direction as u32),
        (0x198, d.lane_group[0]),
        (0x19C, d.lane_group[1]),
        (0x1A0, d.lane_group[2]),
        (0x1A4, d.lane_group[3]),
        (0x1C0, d.word_1c0),
        (0x1C4, d.signal),
        (0x1DC, d.junction_kind as u32),
        (0x1E4, d.junction_state as u32),
        (0x2EC, d.blocker),
        (0x2F0, d.probe_timer.to_bits()),
        (0x2F4, d.blocked_time.to_bits()),
        (0x32C, d.draw_100),
        (0x330, d.word_330),
        (0x334, d.draw_table.to_bits()),
        (0x338, d.draw_338.to_bits()),
        (0x33C, d.lane_at as u32),
        (0x340, d.across_distance.to_bits()),
    ];
    for (at, w) in words {
        put(&mut out, at, w);
    }
    let vectors: [(usize, &[f32]); 22] = [
        (0x5C, &d.road_position),
        (0xC4, &d.lane_point),
        (0xD0, &d.to_lane_point),
        (0xE8, &d.path_ahead),
        (0xF4, &d.path_behind),
        (0x100, &d.road_ahead),
        (0x10C, &d.road_behind),
        (0x118, &d.span),
        (0x3C, &d.position),
        (0x4C, &d.rotation),
        (0x6C, &d.road_rotation),
        (0x88, &d.velocity),
        (0x94, &d.heading),
        (0xA0, &d.point),
        (0xAC, &d.forward),
        (0xB8, &d.side),
        (0x124, &d.to_ahead),
        (0x130, &d.to_behind),
        (0x13C, &d.tangent_ahead),
        (0x148, &d.tangent_behind),
        (0x178, &d.lane_min),
        (0x188, &d.lane_max),
    ];
    for (at, v) in vectors {
        for (i, x) in v.iter().enumerate() {
            put(&mut out, at + 4 * i, x.to_bits());
        }
    }
    out[0x174..0x178].copy_from_slice(&d.lane_there);
    out[0x1B8] = d.flags;
    out[0x1B9] = d.flags2;
    out[0x1BA] = d.byte_1ba;
    out[0x1BB] = d.across;
    out[0x1BC] = d.byte_1bc;
    out.truncate(b.len());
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
    joined: Vec<RoadJoin>,
    stored: Vec<(u32, [u32; 4])>,
    length: f32,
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
    fn join_road(&mut self, join: &RoadJoin) {
        self.joined.push(*join);
    }
    fn store_next(&mut self, owner: u32, next: [u32; 4]) {
        self.stored.push((owner, next));
    }
    fn path_length(&self, _path: u32) -> f32 {
        self.length
    }
    fn path_at(&mut self, _path: u32, t: f32) -> ([f32; 3], [f32; 3]) {
        let n = word(&self.log, 0) as usize;
        assert!(n < 2, "two places on the path");
        put(&mut self.log, 0x80 + 4 * n, t.to_bits());
        self.count(0);
        (floats(&self.log, 0x10 + 24 * n), floats(&self.log, 0x1C + 24 * n))
    }
    fn members_near(&mut self, point: [f32; 3], lane: i32, forward: bool, road: u32) -> u32 {
        let n = word(&self.log, 0);
        assert!(n < 4, "at most one call a lane");
        let slot = 0x20 + 0x20 * n as usize;
        let words = [point[0].to_bits(), point[1].to_bits(), point[2].to_bits(), lane as u32, u32::from(forward), road, 15.0f32.to_bits(), 8];
        for (i, w) in words.into_iter().enumerate() {
            put(&mut self.log, slot + 4 * i, w);
        }
        self.count(0);
        word(&self.log, 0x10 + 4 * (lane & 3) as usize)
    }
}

#[test]
fn fn_00553c80_the_road_around_the_vehicle() {
    let v = load("00553c80.vec", 0x0055_3C80);
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let mut d = record_of(before);
        let mut world = World { log: input(&v, c, "log").to_vec(), length: float(input(&v, c, "path"), 0x38), ..World::default() };
        let got = d.sample_road(&mut world);
        assert_eq!(u32::from(got), word(output(&v, c, "eax"), 0) & 0xFF, "case {}", c.index);
        agree(c, output(&v, c, "out:rec"), &written(before, &d), "rec");
        agree(c, output(&v, c, "out:log"), &world.log, "log");
    }
}

#[test]
fn fn_00553ee0_the_lane_point() {
    let v = load("00553ee0.vec", 0x0055_3EE0);
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let mut d = record_of(before);
        d.aim_at_lane();
        agree(c, output(&v, c, "out:rec"), &written(before, &d), "rec");
    }
}

#[test]
fn fn_00554070_the_place_between_the_road_points() {
    let v = load("00554070.vec", 0x0055_4070);
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let mut d = record_of(before);
        d.place_between();
        agree(c, output(&v, c, "out:rec"), &written(before, &d), "rec");
    }
}

#[test]
fn fn_005538b0_the_free_lanes() {
    let v = load("005538b0.vec", 0x0055_38B0);
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let mut world = World { log: input(&v, c, "log").to_vec(), ..World::default() };
        let (count, free) = record_of(before).free_lanes(&mut world);
        assert_eq!(count, word(output(&v, c, "eax"), 0), "case {}", c.index);
        let words: Vec<u8> = free.iter().flat_map(|&f| u32::from(f).to_le_bytes()).collect();
        agree(c, output(&v, c, "out:free"), &words, "free");
        agree(c, output(&v, c, "out:rec"), before, "rec");
        agree(c, output(&v, c, "out:log"), &world.log, "log");
    }
}

#[test]
fn fn_00554650_a_new_record() {
    let v = load("00554650.vec", 0x0055_4650);
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let mut d = record_of(before);
        let mut rng = Lcg::new(word(input(&v, c, "seed"), 0));
        d.reset(&mut rng);
        agree(c, output(&v, c, "this"), &written(before, &d), "rec");
        assert_eq!(word(output(&v, c, "mem:0x00DFCBAC:4"), 0), rng.state, "case {}: seed", c.index);
    }
}

#[test]
fn fn_00553420_the_vehicles_pose() {
    let v = load("00553420.vec", 0x0055_3420);
    for c in &v.cases {
        let (before, xform) = (input(&v, c, "rec"), input(&v, c, "xform"));
        let mut d = record_of(before);
        d.take_pose(floats(xform, 0x00), floats(xform, 0x10), word(xform, 0x0C));
        agree(c, output(&v, c, "out:rec"), &written(before, &d), "rec");
    }
}

#[test]
fn fn_005535f0_the_vehicles_velocity() {
    let v = load("005535f0.vec", 0x0055_35F0);
    for c in &v.cases {
        let (before, agent, log) = (input(&v, c, "rec"), input(&v, c, "agent"), input(&v, c, "log"));
        let mut d = record_of(before);
        let body = (d.vehicle == 0x900 && word(log, 0x04) == 2).then(|| floats(log, 0x10));
        d.take_velocity(body, floats(agent, 0x37C));
        agree(c, output(&v, c, "out:rec"), &written(before, &d), "rec");
    }
}

#[test]
fn fn_00553830_the_lane_across_the_road() {
    let v = load("00553830.vec", 0x0055_3830);
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let mut d = record_of(before);
        d.find_lane();
        agree(c, output(&v, c, "out:rec"), &written(before, &d), "rec");
    }
}

#[test]
fn fn_00553af0_where_it_is_across_the_road() {
    let v = load("00553af0.vec", 0x0055_3AF0);
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let mut d = record_of(before);
        d.measure_across();
        agree(c, output(&v, c, "out:rec"), &written(before, &d), "rec");
    }
}

#[test]
fn fn_00554190_going_on_to_the_next_road() {
    let v = load("00554190.vec", 0x0055_4190);
    for c in &v.cases {
        let before = input(&v, c, "rec");
        let mut d = record_of(before);
        let got = d.go_on();
        assert_eq!(u32::from(got), word(output(&v, c, "eax"), 0) & 0xFF, "case {}", c.index);
        agree(c, output(&v, c, "this"), &written(before, &d), "rec");
    }
}

#[test]
fn fn_00553390_the_membership_filed() {
    let v = load("00553390.vec", 0x0055_3390);
    let calls_at = v.header("captures").expect("captures").split(',').position(|a| a == "calls").expect("a calls capture");
    for c in &v.cases {
        let (before, log, row) = (input(&v, c, "rec"), input(&v, c, "log"), input(&v, c, "row"));
        let d = record_of(before);
        let mut world = World::default();
        d.file_membership(&mut world);
        agree(c, output(&v, c, "out:rec"), before, "rec");

        let calls = v.calls(c.index as usize, calls_at).expect("calls decode");
        assert_eq!(calls.len(), world.joined.len(), "case {}: 0x504680 calls", c.index);
        let mut expected = row.to_vec();
        if let ([call], [j], [(owner, next)]) = (&calls[..], &world.joined[..], &world.stored[..]) {
            let exe: Vec<u8> = call.args.iter().flat_map(|a| a.word.to_le_bytes()).collect();
            let port = [j.vehicle, j.direction as u32, j.road, j.lane as u32, j.to_lane as u32, j.t.to_bits(), j.side.to_bits(), 1, 0];
            agree(c, &exe, &port.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>(), "0x504680");
            for (i, w) in next.iter().enumerate() {
                put(&mut expected, 4 * i, *w);
            }
            // The lookup of the driver's row: its key, the pool, one call.
            let after = output(&v, c, "out:log");
            assert_eq!([word(after, 4), word(after, 8), word(after, 0xC)], [*owner, 0x017B_FAB8, 1], "case {}: 0x5857E0", c.index);
            assert_eq!(word(after, 0), word(log, 0), "case {}", c.index);
        } else {
            assert!(world.joined.is_empty() && world.stored.is_empty(), "case {}: one membership", c.index);
        }
        agree(c, output(&v, c, "out:row"), &expected, "row");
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
