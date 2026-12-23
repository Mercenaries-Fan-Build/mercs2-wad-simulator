//! The ground collector's fill and its callees (job `collector_g3`), each run against the vectors the exe's own bytes gave.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_physics::hkp::ground_collector::{ArrayHeader, CollectorPoint, GroundCollector};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &'static str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
        }
        v
    }

    pub fn row(c: &Case) -> usize {
        c.index as usize
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    pub fn put(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn is_snan(bits: u32) -> bool {
        (bits >> 23) & 0xFF == 0xFF && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// Whether a row has a signalling-NaN float input among these words.
    pub fn has_snan(words: impl IntoIterator<Item = u32>) -> bool {
        words.into_iter().any(is_snan)
    }

    /// Compares one float word under the two allowances of BRIEF_LANE.md. A signalling-NaN row (main, 2026-12-21): the
    /// harness's emulator keeps the signalling bit through `fld`, a real x87 quiets it, so both sides are quieted. An
    /// invalid operation (main, 2026-12-22): x86 gives `0xFFC00000`, this arm64 machine `0x7FC00000`, for the same Rust.
    pub fn same_float(exe: u32, port: u32, snan_row: bool, what: &str) {
        let quiet = |b: u32| if snan_row && is_snan(b) { b | 0x0040_0000 } else { b };
        let (e, p) = (quiet(exe), quiet(port));
        if e == 0xFFC0_0000 && p == 0x7FC0_0000 {
            return;
        }
        assert_eq!(e, p, "{what}");
    }

    /// The points array of the collector's 0x1E0 bytes holds at most eight points inline.
    pub fn count_of(b: &[u8], case: u32) -> usize {
        let n = word(b, 0x14) as usize;
        assert!(n <= 8, "case {case}: points count {n}");
        n
    }

    /// The collector the exe's 0x1E0 bytes hold.
    pub fn read(b: &[u8], case: u32) -> GroundCollector {
        let f = |o: usize| float(b, o);
        let points = (0..count_of(b, case))
            .map(|i| {
                let o = 0x20 + 0x30 * i;
                CollectorPoint {
                    position: [f(o), f(o + 4), f(o + 8), f(o + 12)],
                    normal: [f(o + 16), f(o + 20), f(o + 24), f(o + 28)],
                    root_a: word(b, o + 32),
                    key_a: word(b, o + 36),
                    root_b: word(b, o + 40),
                    key_b: word(b, o + 44),
                }
            })
            .collect();
        GroundCollector {
            early_out_distance: f(4),
            points,
            owner: word(b, 0x1A0),
            added: word(b, 0x1A4),
            surface: [u16::from_le_bytes([b[0x1A8], b[0x1A9]]), u16::from_le_bytes([b[0x1AA], b[0x1AB]])],
            flag: b[0x1AC],
            flag_high: b[0x1AD],
            component_id: word(b, 0x1B0),
            object: word(b, 0x1B4),
            top_dot: f(0x1B8),
            array_b: ArrayHeader { data: word(b, 0x1BC), count: word(b, 0x1C0), capacity_word: word(b, 0x1C4) },
            array_c: ArrayHeader { data: word(b, 0x1C8), count: word(b, 0x1CC), capacity_word: word(b, 0x1D0) },
            accum: [f(0x1D4), f(0x1D8), f(0x1DC)],
        }
    }

    /// Writes onto `b` (the exe's input block) what the port's collector holds; the vtable, the data pointer and the
    /// capacity word stay the input's.
    pub fn write(c: &GroundCollector, b: &mut [u8]) {
        put(b, 4, c.early_out_distance.to_bits());
        put(b, 0x14, c.points.len() as u32);
        for (i, p) in c.points.iter().enumerate() {
            let o = 0x20 + 0x30 * i;
            for (k, v) in p.position.iter().chain(p.normal.iter()).enumerate() {
                put(b, o + 4 * k, v.to_bits());
            }
            put(b, o + 32, p.root_a);
            put(b, o + 36, p.key_a);
            put(b, o + 40, p.root_b);
            put(b, o + 44, p.key_b);
        }
        put(b, 0x1A0, c.owner);
        put(b, 0x1A4, c.added);
        b[0x1A8..0x1AA].copy_from_slice(&c.surface[0].to_le_bytes());
        b[0x1AA..0x1AC].copy_from_slice(&c.surface[1].to_le_bytes());
        b[0x1AC] = c.flag;
        b[0x1AD] = c.flag_high;
        put(b, 0x1B0, c.component_id);
        put(b, 0x1B4, c.object);
        put(b, 0x1B8, c.top_dot.to_bits());
        for (k, v) in c.accum.iter().enumerate() {
            put(b, 0x1D4 + 4 * k, v.to_bits());
        }
    }

    /// The collector's words that hold floats: the early-out distance, the top dot, the three sums and each point's eight.
    pub fn float_word(o: usize, points: usize) -> bool {
        matches!(o, 4 | 0x1B8 | 0x1D4 | 0x1D8 | 0x1DC) || (o >= 0x20 && o < 0x20 + 0x30 * points && (o - 0x20) % 0x30 < 0x20)
    }

    pub fn same_collector(exe: &[u8], port: &[u8], snan_row: bool, case: u32) {
        assert_eq!(exe.len(), 0x1E0);
        let points = count_of(exe, case);
        for o in (0..0x1E0).step_by(4) {
            let (e, p) = (word(exe, o), word(port, o));
            if float_word(o, points) {
                same_float(e, p, snan_row, &format!("case {case} word at {o:#x}"));
            } else {
                assert_eq!(e, p, "case {case} word at {o:#x}");
            }
        }
    }
}

mod leaves {
    use super::support::*;
    use mercs2_physics::hkp::entity::{Material, RigidBody};
    use mercs2_physics::hkp::ground_collector::{push_divisor_of, rigid_body_of, surface_on_layer_19, PROPERTY_PUSH_DIVISOR};
    use mercs2_physics::hkp::motion::Motion;

    /// `0x4077D0`, `rigid_body_of`: the collidable's address is the exe's own, so the answer is compared as the signed offset
    /// from it, taken from a call with a type that answers (the same address for every row of one layout).
    #[test]
    fn fn_004077d0_rigid_body_of() {
        let v = load(include_str!("fn_vectors/004077d0.vec"), "0x004077d0");
        let mut base = None;
        let (mut entities, mut others) = (0, 0);
        for c in &v.cases {
            let (ty, off) = (c.inputs[0][0x18], c.inputs[0][0x10]);
            let exe = c.output_u32(0);
            if ty == 1 {
                let at = exe.wrapping_sub(off as i8 as u32);
                assert_eq!(*base.get_or_insert(at), at, "case {}", c.index);
                entities += 1;
            } else {
                others += 1;
            }
            let at = base.expect("the first row is an entity's");
            assert_eq!(rigid_body_of(at, ty, off), exe, "case {}", c.index);
        }
        assert!(entities > 3 && others > 3);
    }

    /// `0x406130`, `RigidBody::has_property(0x2009)`.
    #[test]
    fn fn_00406130_has_push_divisor() {
        let v = load(include_str!("fn_vectors/00406130.vec"), "0x00406130");
        let (mut yes, mut no) = (0, 0);
        for c in &v.cases {
            let (body, props) = (&c.inputs[0], &c.inputs[1]);
            // the count is signed in the exe (`jle`)
            let n = (word(body, 0x78) as i32).max(0) as usize;
            assert!(n <= 3, "case {}: {n} properties", c.index);
            let motion = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
            let mut rigid = RigidBody::new(motion, Material { response_type: 1, friction: 0.5, restitution: 0.0 }, 0, 0);
            for k in 0..n {
                rigid.add_property(word(props, 16 * k), 0);
            }
            let port = rigid.has_property(PROPERTY_PUSH_DIVISOR);
            assert_eq!(c.output_u32(0) & 0xFF, u32::from(port), "case {}", c.index);
            if port {
                yes += 1;
            } else {
                no += 1;
            }
        }
        assert!(yes > 3 && no > 3);
    }

    /// `0x427610`, `push_divisor_of`: the result in `xmm0`, bit for bit.
    #[test]
    fn fn_00427610_push_divisor_of() {
        let v = load(include_str!("fn_vectors/00427610.vec"), "0x00427610");
        let (mut forced_rows, mut own, mut default) = (0, 0, 0);
        for c in &v.cases {
            let (body, props, forced) = (&c.inputs[0], &c.inputs[1], float(&c.inputs[2], 0));
            let n = word(body, 0x78) as usize;
            assert!(n <= 2, "case {}: {n} properties", c.index);
            let property = (0..n).find(|&k| word(props, 16 * k) == PROPERTY_PUSH_DIVISOR).map(|k| word(props, 16 * k + 8));
            let port = push_divisor_of(forced, property);
            assert_eq!(c.output_u32(0), port.to_bits(), "case {}", c.index);
            if forced >= 0.0 {
                forced_rows += 1;
            } else if property.is_some() {
                own += 1;
            } else {
                default += 1;
            }
        }
        assert!(forced_rows > 3 && own > 3 && default > 3);
    }

    /// `0x41BA70`, `surface_on_layer_19`: `al`, and the container's call made or not, with its key.
    #[test]
    fn fn_0041ba70_surface_on_layer_19() {
        let v = load(include_str!("fn_vectors/0041ba70.vec"), "0x0041ba70");
        let (mut own, mut by_key, mut no) = (0, 0, 0);
        for c in &v.cases {
            let [coll, parent, shape, vt, _world, _w, _t, m] = &c.inputs[..] else { panic!("case {}: {} inputs", c.index, c.inputs.len()) };
            let chained = word(coll, 0xC) != 0;
            let root_filter = if chained { word(parent, 0x1C) } else { word(coll, 0x1C) };
            let material = (chained && word(parent, 0) != 0).then(|| {
                let index = word(shape, 0xC) as usize;
                assert!(index < 4, "case {}: material {index}", c.index);
                word(m, 0x110 + 4 * index)
            });
            let answer = if word(vt, 0x10) == 0x0D20_0000 { 0x33 } else { 0x12 };
            let mut asked = false;
            let port = surface_on_layer_19(root_filter, material, || {
                asked = true;
                answer
            });
            let calls = v.calls(row(c), 1).expect("calls decode");
            assert_eq!(calls.len(), usize::from(asked), "case {} the container's call", c.index);
            if let Some(call) = calls.first() {
                assert_eq!(call.args[1].word, word(coll, 4), "case {} the key", c.index);
            }
            assert_eq!(c.output_u32(0) & 0xFF, u32::from(port), "case {}", c.index);
            match (port, asked) {
                (true, false) => own += 1,
                (true, true) => by_key += 1,
                _ => no += 1,
            }
        }
        assert!(own > 0 && by_key > 0 && no > 0, "{own} {by_key} {no}");
    }
}

mod push {
    use super::support::*;
    use mercs2_physics::hkp::character::{push_on_marked_body, PushContact};
    use mercs2_physics::hkp::ground_collector::{push_divisor_of, PROPERTY_PUSH_DIVISOR};
    use mercs2_physics::hkp::motion::{Motion, MOTION_SPHERE_INERTIA};

    /// `0x427670`, `push_on_marked_body`: `al`, the impulse and the position the exe writes.
    #[test]
    fn fn_00427670_push_on_marked_body() {
        let v = load(include_str!("fn_vectors/00427670.vec"), "0x00427670");
        let (mut pushed, mut none, mut zero_dt, mut massed) = (0, 0, 0, 0);
        for c in &v.cases {
            let [body, rec, _actor, impulse_in, at_in, world, props, _mvt, proxy, dt, forced] = &c.inputs[..] else { panic!("case {}: {} inputs", c.index, c.inputs.len()) };
            let dt = float(dt, 0);
            let mut motion = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
            motion.motion_type = MOTION_SPHERE_INERTIA;
            motion.com1 = [float(body, 0x130), float(body, 0x134), float(body, 0x138), 0.0];
            motion.linear_velocity = [float(body, 0x1A0), float(body, 0x1A4), float(body, 0x1A8), 0.0];
            motion.angular_velocity = [float(body, 0x1B0), float(body, 0x1B4), float(body, 0x1B8), 0.0];
            motion.inertia_and_mass_inv = [float(body, 0x190), float(body, 0x194), float(body, 0x198), float(body, 0x19C)];
            let n = word(body, 0x78) as usize;
            assert!(n <= 1, "case {}: {n} properties", c.index);
            let property = (0..n).find(|&k| word(props, 16 * k) == PROPERTY_PUSH_DIVISOR).map(|k| word(props, 16 * k + 8));
            let mass = push_divisor_of(float(forced, 0), property);
            let position = [float(rec, 0), float(rec, 4), float(rec, 8), float(rec, 12)];
            let normal = [float(rec, 16), float(rec, 20), float(rec, 24), float(rec, 28)];
            let velocity = [float(proxy, 0x10), float(proxy, 0x14), float(proxy, 0x18), 0.0];
            let gravity = [float(world, 0x10), float(world, 0x14), float(world, 0x18)];
            let proxy_mass = float(proxy, 0x70);
            let contact = PushContact { character_velocity: velocity, character_mass: proxy_mass, position, normal, gravity, dt };
            let port = push_on_marked_body(&contact, &motion, || motion.get_inertia_inv_world(), mass);

            let snan = has_snan([0, 4, 8, 16, 20, 24].map(|o| word(rec, o))) || has_snan([0x190, 0x19C].map(|o| word(body, o)));
            assert_eq!(c.output_u32(0) & 0xFF, u32::from(port.is_some()), "case {} al", c.index);
            let (out, at) = (&c.outputs[1], &c.outputs[2]);
            if dt == 0.0 {
                // nothing is written
                assert_eq!((out, at), (impulse_in, at_in), "case {}", c.index);
                zero_dt += 1;
                continue;
            }
            for k in 0..3 {
                same_float(word(at, 4 * k), word(rec, 4 * k), snan, &format!("case {} position {k}", c.index));
                same_float(word(out, 4 * k), port.map_or(0, |p| p[k].to_bits()), snan, &format!("case {} impulse {k}", c.index));
            }
            assert_eq!((word(out, 12), word(at, 12)), (word(impulse_in, 12), word(at_in, 12)), "case {} the w words stay", c.index);
            if port.is_some() {
                pushed += 1;
                massed += usize::from(mass > 0.0);
            } else {
                none += 1;
            }
        }
        assert!(pushed > 10 && none > 10 && zero_dt > 0 && massed > 3, "pushed {pushed} none {none} zero dt {zero_dt} massed {massed}");
    }
}

mod impulse {
    use super::support::*;
    use mercs2_physics::hkp::ground_collector::{body_impulse_messages, StruckActor};

    /// `0x42C3B0`, `body_impulse_messages`: the records handed to `0x42BD90` and `0x42BEF0`, byte for byte.
    #[test]
    fn fn_0042c3b0_body_impulse_messages() {
        let v = load(include_str!("fn_vectors/0042c3b0.vec"), "0x0042c3b0");
        let (mut silent, mut one, mut two, mut later) = (0, 0, 0, 0);
        for c in &v.cases {
            let [imp, body, pos, report, actor, _list, q0, q1, q2] = &c.inputs[..] else { panic!("case {}: {} inputs", c.index, c.inputs.len()) };
            // the body's address as the matching parts hold it (0 when the row's first part was given none)
            let at = word(q2, 0x38);
            assert_ne!(at, 0, "case {}: the third part always holds the body", c.index);
            // a case with no actor has a null word at [body + 0xC] and no actor bytes
            let struck = (word(body, 0xC) != 0).then(|| {
                let n = word(actor, 0x50) as usize;
                assert!(n <= 3, "case {}: {n} parts", c.index);
                let parts = [q0, q1, q2].iter().take(n).map(|q| (word(q, 0x38), word(q, 0x60))).collect();
                StruckActor { object: word(actor, 0x10), parts }
            });
            let impulse = [float(imp, 0), float(imp, 4), float(imp, 8)];
            let position = [float(pos, 0), float(pos, 4), float(pos, 8)];
            let port = body_impulse_messages(at, struck.as_ref(), impulse, position, report[0] != 0);

            let calls = v.calls(row(c), 0).expect("calls decode");
            let snan = has_snan([0, 4, 8].map(|o| word(imp, o)));
            let want = port.map_or(0, |(_, second)| 1 + usize::from(second.is_some()));
            assert_eq!(calls.len(), want, "case {}", c.index);
            let Some((message, second)) = port else {
                silent += 1;
                continue;
            };
            let record = &calls[0].args[0].bytes;
            assert_eq!(calls[0].stub, "impulse", "case {}", c.index);
            assert_eq!((word(record, 0), word(record, 0x20), word(record, 0x24)), (message.object, message.part, message.zero), "case {}", c.index);
            same_float(word(record, 4), message.magnitude.to_bits(), snan, &format!("case {} length", c.index));
            for k in 0..3 {
                same_float(word(record, 8 + 4 * k), message.direction[k].to_bits(), snan, &format!("case {} direction {k}", c.index));
                assert_eq!(word(record, 0x14 + 4 * k), message.position[k].to_bits(), "case {} position {k}", c.index);
            }
            if let Some(m) = second {
                let b = &calls[1].args[0].bytes;
                assert_eq!([word(b, 0), word(b, 4), word(b, 8), word(b, 12)], m, "case {} second message", c.index);
                two += 1;
            } else {
                one += 1;
            }
            later += usize::from(message.part > 0);
        }
        assert!(silent > 2 && one > 3 && two > 3 && later > 1, "silent {silent} one {one} two {two} later {later}");
        without_a_part();
    }

    /// `0x42C3B0` with an actor none of whose parts has the body: nothing is posted.
    fn without_a_part() {
        let v = load(include_str!("fn_vectors/0042c3b0_absent.vec"), "0x0042c3b0");
        for c in &v.cases {
            let actor = &c.inputs[4];
            // the count is signed in the exe (`jl`)
            let n = (word(actor, 0x50) as i32).max(0) as usize;
            assert!(n <= 2, "case {}: {n} parts", c.index);
            let struck = StruckActor { object: word(actor, 0x10), parts: vec![(0, 0); n] };
            // any body that no part has
            assert_eq!(body_impulse_messages(1, Some(&struck), [1.0, 0.0, 0.0], [0.0; 3], true), None, "case {}", c.index);
            assert!(v.calls(row(c), 0).expect("calls decode").is_empty(), "case {}", c.index);
        }
    }
}

mod feed {
    use super::support::*;
    use mercs2_physics::hkp::ground_collector::{feed_cast_and_start, CollectorPoint, GroundCollector};

    fn points(data: &[u8], count: i32, case: u32) -> Vec<CollectorPoint> {
        // the count is signed in the exe (`jle`)
        let n = count.max(0) as usize;
        assert!(n <= 3, "case {case}: {n} points");
        (0..n)
            .map(|i| {
                let f = |o: usize| float(data, 0x30 * i + o);
                let w = |o: usize| word(data, 0x30 * i + o);
                CollectorPoint { position: [f(0), f(4), f(8), f(12)], normal: [f(16), f(20), f(24), f(28)], root_a: w(32), key_a: w(36), root_b: w(40), key_b: w(44) }
            })
            .collect()
    }

    fn bytes(p: &CollectorPoint) -> Vec<u8> {
        let floats = p.position.iter().chain(p.normal.iter()).map(|v| v.to_bits());
        floats.chain([p.root_a, p.key_a, p.root_b, p.key_b]).flat_map(u32::to_le_bytes).collect()
    }

    /// `0x42CA10` with `0x42C9E0`, `feed_cast_and_start` / `GroundCollector::feed`: which collector gets which points, in order.
    #[test]
    fn fn_0042ca10_feed_cast_and_start() {
        let v = load(include_str!("fn_vectors/0042ca10.vec"), "0x0042ca10");
        let (mut both, mut one, mut empty) = (0, 0, 0);
        for c in &v.cases {
            let [pair, first, second, spts, cpts, _vt] = &c.inputs[..] else { panic!("case {}: {} inputs", c.index, c.inputs.len()) };
            let start_points = points(spts, word(pair, 0x14) as i32, c.index);
            let cast_hits = points(cpts, word(pair, 0x1B4) as i32, c.index);
            // the second collector's buffer is empty when the case passes a null pointer for it
            let mut a = GroundCollector::new(word(first, 4));
            let mut b = (!second.is_empty()).then(|| GroundCollector::new(word(second, 4)));
            if let Some(b) = &b {
                assert_ne!(a.owner, b.owner, "case {}: the tags must tell the collectors apart", c.index);
            }
            let tag_a = a.owner;
            let mut port = Vec::new();
            feed_cast_and_start(&cast_hits, &start_points, &mut a, b.as_mut(), |to, p| port.push((to.owner == tag_a, bytes(p))));

            let calls = v.calls(row(c), 0).expect("calls decode");
            // the exe's `this` is the collector's address: the first call's, when there are cast hits, is the first collector's
            let first_this = calls.first().filter(|_| !cast_hits.is_empty()).map(|x| x.args[0].word);
            let exe: Vec<(bool, Vec<u8>)> = calls.iter().map(|x| (Some(x.args[0].word) == first_this, x.args[1].bytes.clone())).collect();
            assert_eq!(port, exe, "case {}", c.index);
            if port.is_empty() {
                empty += 1;
            } else if b.is_some() && !cast_hits.is_empty() && !start_points.is_empty() {
                both += 1;
            } else {
                one += 1;
            }
        }
        assert!(both > 3 && one > 1 && empty > 0, "both {both} one {one} empty {empty}");
    }
}

mod tail {
    use super::support::*;
    use mercs2_physics::hkp::character::place_phantom_transform;
    use mercs2_physics::hkp::ground_collector::{read_ground, GroundCollector};

    /// `0x42DE80`, `place_phantom_transform`: the sixteen words of the phantom's transform and the context's state.
    #[test]
    fn fn_0042de80_place_phantom_transform() {
        let v = load(include_str!("fn_vectors/0042de80.vec"), "0x0042de80");
        let mut snan_rows = 0;
        for c in &v.cases {
            let (from, xf, ctx) = (&c.inputs[1], &c.inputs[3], &c.inputs[4]);
            let mut port: [f32; 16] = std::array::from_fn(|k| float(xf, 4 * k));
            let state = place_phantom_transform(&mut port, &std::array::from_fn(|k| float(from, 4 * k)));
            let snan = has_snan((0..16).map(|k| word(from, 4 * k)));
            snan_rows += usize::from(snan);
            for (k, v) in port.iter().enumerate() {
                same_float(word(&c.outputs[0], 4 * k), v.to_bits(), snan, &format!("case {} word {k}", c.index));
            }
            let mut want = ctx.clone();
            put(&mut want, 0x40C, state);
            assert_eq!(c.outputs[1], want, "case {} context", c.index);
        }
        assert!(snan_rows > 0);
    }

    /// `0x429190`, `read_ground`, up to the animation's height ratio: the actor's `+0x18C..+0x194` and `+0x3F8..+0x400`, and
    /// the call of `0x41D410` with the object and the second collector's surface words.
    #[test]
    fn fn_00429190_read_ground() {
        let v = load(include_str!("fn_vectors/00429190.vec"), "0x00429190");
        let (mut resting, mut empty, mut on_object) = (0, 0, 0);
        for c in &v.cases {
            let [actor, _proxy, phantom, object, component, rest] = &c.inputs[..] else { panic!("case {}: {} inputs", c.index, c.inputs.len()) };
            let reads = actor[0x224] == 0 && word(phantom, 8) != 0 && actor[0x7FC] != 0;
            let mut a = GroundCollector::new(1);
            a.accum = [float(actor, 0x604), float(actor, 0x608), float(actor, 0x60C)];
            let mut b = GroundCollector::new(0);
            b.accum = [float(actor, 0x7E4), float(actor, 0x7E8), float(actor, 0x7EC)];
            let w = word(actor, 0x7B8);
            b.surface = [w as u16, (w >> 16) as u16];
            b.object = word(actor, 0x7C4);
            let mut asked = None;
            let port = read_ground(
                reads,
                [float(rest, 0), float(rest, 4), float(rest, 8)],
                &a,
                &b,
                |o, words| {
                    asked = Some((o, words));
                    // what the stub answers
                    0x33
                },
                |_| word(component, 0x10),
                |_| word(object, 0x60),
            );

            let calls = v.calls(row(c), 1).expect("calls decode");
            let surfaces: Vec<_> = calls.iter().filter(|x| x.stub == "surface").collect();
            assert_eq!(surfaces.len(), usize::from(asked.is_some()), "case {}", c.index);
            if let Some((o, words)) = asked {
                assert_eq!(surfaces[0].args[0].word, o, "case {} object", c.index);
                assert_eq!(surfaces[0].args[1].bytes, [words[0].to_le_bytes(), words[1].to_le_bytes()].concat(), "case {} words", c.index);
            }
            assert_eq!(calls.iter().any(|x| x.stub == "post"), reads, "case {} POST", c.index);
            let got = &c.outputs[0];
            let snan = has_snan([0x604, 0x60C, 0x7E4, 0x7EC].map(|o| word(actor, o)));
            // the harness marks a row whose `addss` met two NaNs: its emulator keeps the other one than the processor, which
            // keeps the first operand's (BRIEF_LANE.md, `# nan:` lines); there only NaN-ness is compared
            let two_nans = !v.marks(c.index).is_empty();
            for (k, v) in port.sums.iter().enumerate() {
                let exe = word(got, 0x18C + 4 * k);
                if two_nans && v.is_nan() {
                    assert!(f32::from_bits(exe).is_nan(), "case {} sum {k}", c.index);
                } else {
                    same_float(exe, v.to_bits(), snan, &format!("case {} sum {k}", c.index));
                }
            }
            let mut want = actor.clone();
            want[0x18C..0x198].copy_from_slice(&got[0x18C..0x198]);
            if let Some(ground) = port.ground {
                for (k, v) in ground.iter().enumerate() {
                    put(&mut want, 0x3F8 + 4 * k, *v);
                }
                if b.object == 0 {
                    empty += 1;
                } else {
                    on_object += 1;
                }
            } else {
                resting += 1;
            }
            assert_eq!(got, &want, "case {}", c.index);
        }
        assert!(resting >= 3 && empty > 0 && on_object > 3, "resting {resting} empty {empty} object {on_object}");
    }
}

mod velocity {
    use super::support::*;
    use mercs2_physics::hkp::motion::Motion;

    /// `0x412710`, `Motion::point_velocity`: the four words it writes.
    #[test]
    fn fn_00412710_point_velocity() {
        let v = load(include_str!("fn_vectors/00412710.vec"), "0x00412710");
        for c in &v.cases {
            let (body, point) = (&c.inputs[0], &c.inputs[1]);
            let mut motion = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
            motion.com1 = [float(body, 0x130), float(body, 0x134), float(body, 0x138), 0.0];
            motion.linear_velocity = std::array::from_fn(|k| float(body, 0x1A0 + 4 * k));
            motion.angular_velocity = [float(body, 0x1B0), float(body, 0x1B4), float(body, 0x1B8), 0.0];
            let port = motion.point_velocity([float(point, 0), float(point, 4), float(point, 8), float(point, 12)]);
            let inputs: Vec<u32> = [0x130, 0x134, 0x138, 0x1A0, 0x1A4, 0x1A8, 0x1AC, 0x1B0, 0x1B4, 0x1B8].iter().map(|&o| word(body, o)).chain([0, 4, 8].map(|o| word(point, o))).collect();
            let snan = has_snan(inputs.iter().copied());
            // two NaNs meeting in one SSE operation: the harness's emulator keeps another one than the processor (`# nan:`)
            let two_nans = !v.marks(c.index).is_empty();
            for (k, x) in port.iter().enumerate() {
                let exe = word(&c.outputs[0], 4 * k);
                if two_nans && x.is_nan() {
                    assert!(f32::from_bits(exe).is_nan(), "case {} word {k}", c.index);
                } else {
                    same_float(exe, x.to_bits(), snan, &format!("case {} word {k}", c.index));
                }
            }
        }
    }
}

mod filter {
    use super::support::*;
    use mercs2_formats::fn_vectors::RecordedCall;
    use mercs2_physics::hkp::ground_collector::{push_divisor_of, surface_on_layer_19, CollectorCalls, ContactRecord, FilterBody, FilterObject, FilterSubject};
    use mercs2_physics::hkp::motion::Motion;
    use mercs2_physics::hkp::shape::Vec4;

    /// The stubs of `00424f50.yaml` for the virtual answers, by their addresses.
    const PLAYER_YES: u32 = 0x0D20_0040;
    const KIND_ONE: u32 = 0x0D20_0090;
    /// What the `actor_f4` stub answers.
    const ACTOR_F4: u32 = 0x5A5A_1234;
    /// `0x248CED0` for a collidable without a parent: `{0xFFFF, 0xEEEE, 0}`.
    const NO_MATERIAL: [u8; 6] = [0xFF, 0xFF, 0xEE, 0xEE, 0, 0];

    #[derive(Debug, PartialEq)]
    enum Call {
        Push,
        Impulse,
        /// The normal, and the position when the function itself wrote it (not the push's out-buffer).
        Strike([u32; 3], Option<[u32; 3]>),
        Player,
        F4,
        ActorStepped { dt: u32, value: u32, ground: u32 },
        ObjectStepped { dt: u32, ground: u32, value: u32 },
        Message([u32; 4]),
        Kind,
    }

    struct Recorder {
        calls: Vec<Call>,
        record: ContactRecord,
        push_answers: bool,
        root_filter: u32,
        motion: Motion,
        player: bool,
        kind: u32,
        value_60: u32,
        pushed: bool,
    }

    impl CollectorCalls for Recorder {
        fn push_body(&mut self, record: &ContactRecord) -> Option<([f32; 3], [f32; 3])> {
            assert_eq!(*record, self.record);
            self.calls.push(Call::Push);
            self.pushed = true;
            self.push_answers.then_some(([0.0; 3], [record.position[0], record.position[1], record.position[2]]))
        }
        fn post_impulse(&mut self, _impulse: [f32; 3], _position: [f32; 3]) {
            self.calls.push(Call::Impulse);
        }
        fn strike_body(&mut self, normal: [f32; 3], position: [f32; 3]) {
            let at = (!self.pushed).then(|| position.map(f32::to_bits));
            self.calls.push(Call::Strike(normal.map(f32::to_bits), at));
        }
        fn on_layer_19(&mut self, _collidable: u32) -> bool {
            surface_on_layer_19(self.root_filter, None, || panic!("no parent, so no container is asked"))
        }
        fn point_velocity(&mut self, point: Vec4) -> Vec4 {
            self.motion.point_velocity(point)
        }
        fn surface_material(&mut self, _collidable: u32) -> [u8; 6] {
            NO_MATERIAL
        }
        fn actor_flag_40(&mut self) -> bool {
            self.calls.push(Call::Player);
            self.player
        }
        fn actor_value_f4(&mut self) -> u32 {
            self.calls.push(Call::F4);
            ACTOR_F4
        }
        fn actor_stepped_on(&mut self, dt: f32, value_f4: u32, ground_property: u32, material: [u8; 6]) {
            assert_eq!(material, NO_MATERIAL);
            self.calls.push(Call::ActorStepped { dt: dt.to_bits(), value: value_f4, ground: ground_property });
        }
        fn object_stepped_on(&mut self, dt: f32, ground_property: u32, value_f4: u32) {
            self.calls.push(Call::ObjectStepped { dt: dt.to_bits(), ground: ground_property, value: value_f4 });
        }
        fn ground_value_60(&mut self) -> u32 {
            self.value_60
        }
        fn post_message(&mut self, message: [u32; 4]) {
            self.calls.push(Call::Message(message));
        }
        fn object_kind(&mut self) -> u32 {
            self.calls.push(Call::Kind);
            self.kind
        }
    }

    /// The exe's recorded call, with the checks of the words that only it has.
    fn exe_call(c: &RecordedCall, record: &[u8], pushed: &mut bool, actor: u32, case: u32) -> Call {
        let w = |i: usize| c.args[i].word;
        // the two bytes after `{0xFFFF, 0xEEEE, 0}` are stack bytes the caller never wrote
        let constant = |lo: usize| assert_eq!((w(lo), w(lo + 1) & 0xFF), (0xEEEE_FFFF, 0), "case {case} {} material words", c.stub);
        let three = |b: &[u8]| [word(b, 0), word(b, 4), word(b, 8)];
        match c.stub.as_str() {
            "push" => {
                *pushed = true;
                assert_eq!(c.args[0].bytes, record, "case {case} the push's record");
                assert_eq!(w(2), actor, "case {case} the push's actor");
                Call::Push
            }
            "impulse" => {
                assert_eq!(w(3) & 0xFF, 1, "case {case} the impulse's flag");
                Call::Impulse
            }
            "strike" => {
                assert_eq!(w(1), actor, "case {case} the strike's actor");
                Call::Strike(three(&c.args[2].bytes), (!*pushed).then(|| three(&c.args[3].bytes)))
            }
            "player_yes" | "player_no" => Call::Player,
            "actor_f4" => Call::F4,
            "actor_b4" => {
                assert_eq!(w(0), actor);
                constant(3);
                constant(6);
                Call::ActorStepped { dt: w(1), value: w(2), ground: w(5) }
            }
            "object_b4" => {
                constant(3);
                constant(6);
                Call::ObjectStepped { dt: w(1), ground: w(2), value: w(5) }
            }
            "message" => {
                let b = &c.args[0].bytes;
                Call::Message([word(b, 0), word(b, 4), word(b, 8), word(b, 12)])
            }
            "kind_one" | "kind_two" => Call::Kind,
            other => panic!("case {case}: a stub the spec does not have: {other}"),
        }
    }

    fn run(text: &'static str, push_answers: bool) -> std::collections::BTreeMap<&'static str, usize> {
        let v = load(text, "0x00424f50");
        let mut seen = std::collections::BTreeMap::new();
        for c in &v.cases {
            let [col, rec, a, body, props, value, object, _actor, ovt, avt, dt, forced] = &c.inputs[..] else { panic!("case {}: {} inputs", c.index, c.inputs.len()) };
            let n = word(body, 0x78) as usize;
            assert!(n <= 5, "case {}: {n} properties", c.index);
            let property = |key: u32| (0..n).find(|&k| word(props, 16 * k) == key).map(|k| word(props, 16 * k + 8));
            let filter = word(body, 0x2C);
            let subject = FilterSubject {
                // the root collidable is at body + 0x10 and its offset byte is -0x10: the owner is the body, never 0
                owner: 1,
                ground_property: property(0x2001).unwrap_or(0),
                object: (word(body, 0xC) != 0).then(|| FilterObject {
                    byte_131: object[0x131],
                    byte_15: object[0x15],
                    word_10: word(object, 0x10),
                    byte_224: object[0x224],
                    byte_225: object[0x225],
                    has_2005_value: property(0x2005).is_some_and(|x| x != 0),
                }),
                body: (body[0x28] == 1).then(|| FilterBody {
                    layer: filter & 0x1F,
                    has_push_divisor: property(0x2009).is_some(),
                    motion_type: body[0xD8],
                    push_divisor: push_divisor_of(float(forced, 0), property(0x2009)),
                    has_200a: property(0x200A).is_some(),
                }),
            };
            let record = ContactRecord {
                position: [float(rec, 0), float(rec, 4), float(rec, 8), float(rec, 12)],
                normal: [float(rec, 16), float(rec, 20), float(rec, 24), float(rec, 28)],
                body_a: word(rec, 0x20),
                body_b: word(rec, 0x24),
            };
            let mut motion = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
            motion.com1 = [float(body, 0x130), float(body, 0x134), float(body, 0x138), 0.0];
            motion.linear_velocity = [float(body, 0x1A0), float(body, 0x1A4), float(body, 0x1A8), float(body, 0x1AC)];
            motion.angular_velocity = [float(body, 0x1B0), float(body, 0x1B4), float(body, 0x1B8), 0.0];
            let mut calls = Recorder {
                calls: Vec::new(),
                record,
                push_answers,
                root_filter: filter,
                motion,
                player: word(avt, 0x30) == PLAYER_YES,
                kind: if word(ovt, 0xE0) == KIND_ONE { 1 } else { 2 },
                // a case without the value object has a null property 0x2001 and no bytes for it
                value_60: if value.is_empty() { 0 } else { word(value, 0x60) },
                pushed: false,
            };
            let mut port = read(col, c.index);
            let before = port.points.len();
            // the two collidables are their own roots; each has its own key at +4
            let key_of = |p: u32| if p == record.body_a { word(a, 4) } else { word(body, 0x14) };
            port.add_filtered(&record, &subject, float(dt, 0), &mut calls, |_| 0, key_of);

            let actor = word(col, 0x1A0);
            let mut pushed = false;
            let exe: Vec<Call> = v.calls(row(c), 1).expect("calls decode").iter().map(|x| exe_call(x, rec, &mut pushed, actor, c.index)).collect();
            assert_eq!(calls.calls, exe, "case {} calls", c.index);
            let mut want = col.clone();
            write(&port, &mut want);
            let snan = has_snan((0..8).map(|k| word(rec, 4 * k)));
            same_collector(&c.outputs[0], &want, snan, c.index);

            *seen.entry("no ground property").or_insert(0) += usize::from(subject.ground_property == 0 && n > 0);
            *seen.entry("no object").or_insert(0) += usize::from(subject.object.is_none());
            *seen.entry("no owner").or_insert(0) += usize::from(actor == 0);
            *seen.entry("kept").or_insert(0) += usize::from(port.points.len() > before);
            *seen.entry("pushed").or_insert(0) += usize::from(exe.contains(&Call::Push));
            *seen.entry("impulse").or_insert(0) += usize::from(exe.contains(&Call::Impulse));
            *seen.entry("struck").or_insert(0) += usize::from(exe.iter().any(|x| matches!(x, Call::Strike(..))));
            *seen.entry("actor stepped").or_insert(0) += usize::from(exe.iter().any(|x| matches!(x, Call::ActorStepped { .. })));
            *seen.entry("message").or_insert(0) += usize::from(exe.iter().any(|x| matches!(x, Call::Message(..))));
        }
        seen
    }

    /// `0x424F50`, `GroundCollector::add_filtered`: every word of the 0x1E0-byte collector, and each call it makes with its
    /// arguments in order. `0x427670` is a stub that answers 1 and writes no out-parameter, so the impulse and the position
    /// it would have written are not compared.
    #[test]
    fn fn_00424f50_add_filtered() {
        let seen = run(include_str!("fn_vectors/00424f50.vec"), true);
        assert!(seen.values().all(|&n| n > 0), "{seen:?}");
    }

    /// The same cases with `0x427670` answering 0: no impulse is posted and no strike made, the counter still rises.
    #[test]
    fn fn_00424f50_add_filtered_without_a_push() {
        let seen = run(include_str!("fn_vectors/00424f50_nopush.vec"), false);
        assert!(seen["pushed"] > 0 && seen["impulse"] == 0, "{seen:?}");
    }
}

/// The clear at the head of the job `0x42CFC0`.
mod clear {
    use super::support::*;

    /// `0x42CFED`..`0x42CFFD`, `GroundCollector::clear_points`, on both collectors the job reaches through
    /// `[[proxy + 0xE0] + 0x3E8]` and `+ 0x3EC`: every byte of the two 0x1E0-byte blocks. The job runs whole over a
    /// proxy without contacts, its callees stubbed.
    #[test]
    fn fn_0042cfc0_clear_points() {
        let v = load(include_str!("fn_vectors/0042cfc0_clear.vec"), "0x0042cfc0");
        let mut with_points = 0;
        for c in &v.cases {
            for (k, input) in [&c.inputs[2], &c.inputs[3]].into_iter().enumerate() {
                let mut port = read(input, c.index);
                with_points += u32::from(!port.points.is_empty());
                port.clear_points();
                let mut want = input.clone();
                put(&mut want, 4, port.early_out_distance.to_bits());
                put(&mut want, 0x14, port.points.len() as u32);
                assert_eq!(c.outputs[k], want, "case {} collector {k}", c.index);
            }
        }
        assert!(with_points > 3, "{with_points} collectors had points to clear");
    }
}
