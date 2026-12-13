//! `FUN_0056A110` (the steer) against the exe's bytes: `follower/steer_cases.tsv` holds, for each of the 14 human
//! agents of the mid-mission capture (`20261021_chris-jacobs-mid-mission`) and six argument sets, what the PC
//! bytes returned and posted when run in the emulator (generator: the AI runtime notes'
//! `gen/follower_steer_table.py`). The entity command queue post `FUN_004BDEE0` is a recorder there, the target
//! selector `0x544340` (moved code) is its two tails, and the avoidance stage `FUN_0055D860` runs natively when the
//! agent's `+0x95C` bit 2 is clear (it returns at once) and is a recorder with a fixed output when it is set. The
//! port must return and post the same, bit for bit; every avoidance call must carry the vector the exe passed it.

use mercs2_ai::nav::{
    Avoidance, Cursor, EntityCommandQueue, Follower, Route, SteerAgent, SteerRequest, COMMAND_LOOK, COMMAND_MOVE, FOLLOW_FOLLOWED,
};
use mercs2_core::glam::Vec3;

fn hexes(s: &str) -> Vec<u32> {
    s.split(' ').filter(|w| !w.is_empty()).map(|w| u32::from_str_radix(w, 16).unwrap_or_else(|e| panic!("{w}: {e}"))).collect()
}

fn f(w: u32) -> f32 {
    f32::from_bits(w)
}

fn v3(w: &[u32]) -> Vec3 {
    Vec3::new(f(w[0]), f(w[1]), f(w[2]))
}

fn bits(v: Vec3) -> [u32; 3] {
    [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()]
}

fn follower(flags: u8, target: Vec3) -> Follower {
    Follower {
        cursor: Cursor { node: None, t: 0.0 },
        ahead: Cursor { node: None, t: 0.0 },
        target,
        ahead_tangent: Vec3::ZERO,
        next_pos: Vec3::ZERO,
        cursor_tangent: Vec3::ZERO,
        cursor_point: Vec3::ZERO,
        lateral: 0.0,
        distance: 0.0,
        tangent_dot: 0.0,
        target_dot: 0.0,
        reject_time: 0.0,
        cast_distance: 0.0,
        cast_timer: 0.0,
        repair_timer: 0.0,
        blocked: 0,
        ignore: 0,
        goal_entity: 0,
        base: 0.0,
        offset: 0.0,
        tension: 0.0,
        width: 0.0,
        flags,
    }
}

/// The avoidance stage with its bit clear: the exe returns the vector as it is.
struct Disabled;
impl Avoidance for Disabled {
    fn apply(&mut self, _: &mut Vec3) -> Result<(), String> {
        Ok(())
    }
}

/// The avoidance calls the exe made: each must receive the recorded input and yields the recorded output.
struct Recorded {
    calls: Vec<([u32; 3], [u32; 3])>,
    next: usize,
}
impl Avoidance for Recorded {
    fn apply(&mut self, v: &mut Vec3) -> Result<(), String> {
        let (input, output) = *self.calls.get(self.next).ok_or("the port ran the avoidance stage more often than the exe")?;
        self.next += 1;
        assert_eq!(bits(*v), input, "avoidance input");
        *v = v3(&output);
        Ok(())
    }
}

#[test]
fn the_steer_posts_what_the_exe_posts() {
    let mut cases = 0;
    let mut enabled = 0;
    let mut locked = 0;
    for l in include_str!("follower/steer_cases.tsv").lines() {
        let c: Vec<&str> = l.split('\t').collect();
        assert_eq!(c[0], "case");
        let who = format!("{} agent {}", c[1], c[2]);
        let flags = u8::from_str_radix(c[8], 16).unwrap();
        let agent = SteerAgent {
            entity: u32::from_str_radix(c[3], 16).unwrap(),
            pos: Vec3::new(f(u32::from_str_radix(c[4], 16).unwrap()), 0.0, f(u32::from_str_radix(c[5], 16).unwrap())),
            destination: v3(&hexes(c[7])),
            lock_timer: f(u32::from_str_radix(c[9], 16).unwrap()),
            lock_flags: u8::from_str_radix(c[10], 16).unwrap(),
            mode: u32::from_str_radix(c[11], 16).unwrap(),
        };
        let avoid_on = c[12] == "1";
        let request = SteerRequest {
            speed: f(u32::from_str_radix(c[13], 16).unwrap()),
            look: c[14] == "1",
            near_slowdown: c[15] == "1",
            p4: v3(&hexes(c[16])),
        };
        let ret: u8 = c[17].parse().unwrap();
        let posts: Vec<Vec<u32>> = c[18].split(';').filter(|s| !s.is_empty()).map(hexes).collect();
        let calls: Vec<([u32; 3], [u32; 3])> = c[19]
            .split(';')
            .filter(|s| !s.is_empty())
            .map(|s| {
                let w = hexes(s);
                ([w[0], w[1], w[2]], [w[3], w[4], w[5]])
            })
            .collect();
        let fl = follower(flags, v3(&hexes(c[6])));
        let mut queue = EntityCommandQueue::new();
        queue.subscribe().expect("a channel");
        let result = if avoid_on {
            enabled += 1;
            fl.steer(&agent, &request, &mut Recorded { calls: calls.clone(), next: 0 }, &mut queue)
        } else {
            assert!(calls.is_empty(), "{who}: a disabled stage was called");
            fl.steer(&agent, &request, &mut Disabled, &mut queue)
        }
        .unwrap_or_else(|e| panic!("{who}: {e}"));
        assert_eq!(result.moved as u8, ret, "{who}: return value");
        locked += !result.moved as usize;
        let made: Vec<Vec<u32>> = queue
            .records()
            .iter()
            .map(|(r, _)| {
                let v = bits(r.vector);
                vec![r.entity, r.kind, v[0], v[1], v[2], r.extra]
            })
            .collect();
        assert_eq!(made, posts, "{who}: posts");
        if result.moved {
            assert_eq!(made[0][1], COMMAND_MOVE, "{who}");
            assert_eq!(made.len(), 1 + request.look as usize, "{who}");
            if request.look {
                assert_eq!(made[1][1], COMMAND_LOOK, "{who}");
            }
        }
        assert_eq!(fl.flags & FOLLOW_FOLLOWED != 0, flags & 2 != 0);
        cases += 1;
    }
    assert_eq!(cases, 84, "cases");
    assert_eq!(enabled, 30, "cases with the avoidance stage enabled");
    assert_eq!(locked, 14, "cases with the movement lock held");
}

#[test]
fn a_kneeling_agent_is_told_to_rise() {
    let agent = |mode| SteerAgent { entity: 1, pos: Vec3::ZERO, destination: Vec3::new(1.0, 0.0, 1.0), lock_timer: -1.0, lock_flags: 0, mode };
    let request = SteerRequest { speed: 0.4, look: false, near_slowdown: false, p4: Vec3::ZERO };
    for (mode, rises) in [(0, false), (0x2_0000, true), (0x4_0000, false)] {
        let s = follower(0, Vec3::ZERO).steering(&agent(mode), &request, &Route::new(), &mut Disabled).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((s.moved, s.rises), (true, rises), "mode {mode:#x}");
    }
}
