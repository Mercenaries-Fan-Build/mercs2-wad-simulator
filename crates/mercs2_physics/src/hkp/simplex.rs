//! `hkSimplexSolver` as the character proxy runs it: `hkSimplexSolverSolve` `0x8D3700` with
//! examineActivePlanes `0x8D32A0`, solve1d `0x8D2450`, solveTest1d `0x8D23E0`, solve2d `0x8D2920`,
//! solve3d `0x8D2EF0` and the active planes' sort `0x8D22F0`.
//!
//! It takes a velocity and up to a manifold's worth of moving planes and answers the velocity that breaks
//! none of them, sliding along the planes with their friction, for as much of the step as it could use.
//!
//! Read from the decomp and, for the register arguments the decomp drops, the listing. The grouping of
//! every sum is the decomp's; the arithmetic here is `f32`, where the exe keeps x87 temporaries, so the
//! last bits may differ from the exe's (no byte gate covers this module).

use super::shape::Vec4;

/// f32 `[0xBEAAC0]` = FLT_EPSILON.
const EPSILON: f32 = f32::EPSILON;
/// f64 `[0xB58930]` = 1e-4: the least time that counts as a move (`0x8D3700`).
const MIN_MOVE: f32 = 1e-4;
/// f32 `[0xBEAC2C]` = -1e-3: solveTest1d's threshold.
const LEAVING: f32 = -1e-3;
/// f64 `[0xB12A58]` = 1e-3: the share of the relative speed (squared) below which a slide gets no dynamic
/// friction.
const SLIDE_SHARE: f32 = 1e-3;
/// The most planes active at once (`0x8D3700`'s frame holds four records of 12 bytes).
const ACTIVE: usize = 4;

/// `hkSurfaceConstraintInfo` (0x40 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SurfaceConstraint {
    /// `+0x00`: the plane, w its distance.
    pub plane: Vec4,
    /// `+0x10`: the surface's velocity.
    pub velocity: Vec4,
    /// `+0x20`.
    pub static_friction: f32,
    /// `+0x24`, `+0x28`.
    pub extra_up_static_friction: f32,
    pub extra_down_static_friction: f32,
    /// `+0x2C`.
    pub dynamic_friction: f32,
    /// `+0x30`: 2 for a fixed body's surface, 1 for a keyframed one's, 0 for the rest.
    pub priority: i32,
}

/// `hkSimplexSolverInput` (its position is zero in both of the proxy's callers).
#[derive(Clone, Copy, Debug)]
pub struct SimplexInput<'a> {
    pub velocity: Vec4,
    /// `+0x20`: the fastest a crease or corner may carry the character, per axis.
    pub max_surface_velocity: f32,
    pub up: Vec4,
    /// `+0x40`, `+0x44`.
    pub delta_time: f32,
    pub min_delta_time: f32,
    pub constraints: &'a [SurfaceConstraint],
}

/// One plane's record in the output (`hkSurfaceConstraintInteraction`, 0x10 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Interaction {
    /// Byte `+0x00`: the character moved along the plane.
    pub touched: bool,
    /// `+0x04`: for how long.
    pub surface_time: f32,
    /// `+0x08`.
    pub penalty_distance: f32,
    /// `+0x0C`: 0 ok, 1 from a failed 3D solve, 2 from a failed 2D solve.
    pub status: i32,
}

/// `hkSimplexSolverOutput`.
#[derive(Clone, Debug, PartialEq)]
pub struct SimplexOutput {
    /// `+0x00`: the displacement from the zero position.
    pub displacement: Vec4,
    /// `+0x10`.
    pub velocity: Vec4,
    /// `+0x20`: how much of the step was used.
    pub delta_time: f32,
    pub interactions: Vec<Interaction>,
}

fn dot3(a: &Vec4, b: &Vec4) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: &Vec4, b: &Vec4) -> Vec4 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0], 0.0]
}

fn add_mul(a: &Vec4, b: &Vec4, f: f32) -> Vec4 {
    std::array::from_fn(|k| a[k] + b[k] * f)
}

fn sub(a: &Vec4, b: &Vec4) -> Vec4 {
    std::array::from_fn(|k| a[k] - b[k])
}

/// The solver's working record (`0x8D3700`'s frame at `ebp - 0x50`): the active planes by index, the input
/// and the output.
struct Solver<'a> {
    input: &'a SimplexInput<'a>,
    planes: [usize; ACTIVE],
    count: usize,
    output: SimplexOutput,
}

/// solve1d `0x8D2450`: `input` held off one plane. Relative to the surface, the part along the normal goes; a
/// slide within the friction cone of that part goes too (the cone is wider up or down the slope by the extra
/// frictions), and what is left is lengthened back toward the incoming speed as the dynamic friction falls
/// under 1.
fn solve_1d(up: &Vec4, s: &SurfaceConstraint, input: &Vec4) -> Vec4 {
    let n = &s.plane;
    let mut rel = sub(input, &s.velocity);
    let along = dot3(&rel, n);
    let speed2 = dot3(&rel, &rel);
    rel = add_mul(&rel, n, -along);
    let normal2 = along * along;
    let friction = s.static_friction;
    let extra = if dot3(up, &rel) <= 0.0 { s.extra_down_static_friction } else { s.extra_up_static_friction };
    if extra <= 0.0 {
        if speed2 <= (friction * friction + 1.0) * normal2 {
            return s.velocity;
        }
    } else {
        // Across the slope first, with the plain friction; then the rest with the extra one.
        let mut h = cross(n, up);
        let h2 = dot3(&h, &h);
        let mut across = 0.0;
        if h2 > EPSILON {
            h = h.map(|x| x / h2.sqrt());
            across = dot3(&h, &rel);
            if across * across <= friction * friction * normal2 {
                rel = add_mul(&rel, &h, -across);
                across = 0.0;
            }
        }
        if (speed2 - across * across) - normal2 <= (extra + friction) * (extra + friction) * normal2 {
            if across == 0.0 {
                return s.velocity;
            }
            rel = h.map(|x| x * across);
        }
    }
    if s.dynamic_friction < 1.0 {
        let slide2 = dot3(&rel, &rel);
        if slide2 >= EPSILON && slide2 > SLIDE_SHARE * speed2 {
            let f = s.dynamic_friction + (1.0 - s.dynamic_friction) * (speed2 / slide2).sqrt();
            rel = rel.map(|x| x * f);
            rel = add_mul(&rel, n, -dot3(&rel, n));
        }
    }
    add_mul(&s.velocity, &rel, 1.0)
}

/// solveTest1d `0x8D23E0`: `velocity` still runs into the plane.
fn runs_into(s: &SurfaceConstraint, velocity: &Vec4) -> bool {
    dot3(&s.plane, &sub(velocity, &s.velocity)) < LEAVING
}

impl Solver<'_> {
    fn plane(&self, k: usize) -> &SurfaceConstraint {
        &self.input.constraints[self.planes[k]]
    }

    fn within_limit(&self, v: &Vec4) -> bool {
        v[..3].iter().all(|x| x.abs() <= self.input.max_surface_velocity)
    }

    /// The sort `0x8D22F0` of the active planes: by priority, then by the surface's speed, both rising.
    fn sort(&mut self) {
        for i in 0..self.count.saturating_sub(1) {
            for j in i + 1..self.count {
                let (a, b) = (self.plane(i), self.plane(j));
                let (va, vb) = (dot3(&a.velocity, &a.velocity), dot3(&b.velocity, &b.velocity));
                if b.priority <= a.priority && (a.priority != b.priority || vb <= va) {
                    self.planes.swap(i, j);
                }
            }
        }
    }

    /// solve2d `0x8D2920`: `input` held to the crease of planes `i` and `j` (constraint indices). Parallel
    /// planes, or a crease faster than the limit, mark both planes 2 and hold off one after the other, the
    /// higher priority last.
    fn solve_2d(&mut self, i: usize, j: usize, input: &Vec4) -> Vec4 {
        let (s0, s1) = (self.input.constraints[i], self.input.constraints[j]);
        let (n0, n1) = (&s0.plane, &s1.plane);
        let raw = cross(n0, n1);
        let len2 = dot3(&raw, &raw);
        if len2 > EPSILON {
            let r = 1.0 / len2.sqrt();
            let axis = raw.map(|x| x * r);
            let axis_velocity = [0, 1, 2].iter().map(|&k| (s0.velocity[k] + s1.velocity[k]) * axis[k]).sum::<f32>() * 0.5;
            let (b0, b1) = (dot3(n0, &s0.velocity), dot3(n1, &s1.velocity));
            let (c0, c1) = (cross(n1, &axis), cross(&axis, n0));
            let point: Vec4 = std::array::from_fn(|k| if k == 3 { 0.0 } else { (c1[k] * b1 + c0[k] * b0 + axis_velocity * raw[k]) * r });
            if self.within_limit(&point) {
                let rel = sub(input, &point);
                let rel2 = dot3(&rel, &rel);
                let up_dot = dot3(&self.input.up, &axis);
                let mut along = dot3(&rel, &axis);
                let extra = if up_dot * along <= 0.0 {
                    s0.extra_down_static_friction + s1.extra_down_static_friction
                } else {
                    s0.extra_up_static_friction + s1.extra_up_static_friction
                };
                let friction = (extra * up_dot + s0.static_friction + s1.static_friction) * 0.5;
                let dynamic = (s0.dynamic_friction + s1.dynamic_friction) * 0.5;
                let along2 = along * along;
                if along2 <= (rel2 - along2) * friction * friction {
                    return point;
                }
                if dynamic < 1.0 && SLIDE_SHARE * rel2 < along2 {
                    along *= dynamic + (1.0 - dynamic) * rel2.sqrt() * (1.0 / along).abs();
                }
                return add_mul(&point, &axis, along);
            }
        }
        self.output.interactions[i].status = 2;
        self.output.interactions[j].status = 2;
        let up = self.input.up;
        let (first, last) = if s1.priority < s0.priority { (s1, s0) } else { (s0, s1) };
        solve_1d(&up, &last, &solve_1d(&up, &first, input))
    }

    /// solve3d `0x8D2EF0`: the corner of three planes. No corner, or one faster than the limit, marks the
    /// three planes 1 (the sorted active three when `resort`) and takes their creases in turn.
    fn solve_3d(&mut self, mut p: [usize; 3], resort: bool, input: &Vec4) -> Vec4 {
        let [s0, s1, s2] = p.map(|i| self.input.constraints[i]);
        let r0 = cross(&s1.plane, &s2.plane);
        let det = dot3(&r0, &s0.plane);
        if det.abs() >= EPSILON {
            let (r1, r2) = (cross(&s2.plane, &s0.plane), cross(&s0.plane, &s1.plane));
            let (b0, b1, b2) = (dot3(&s0.plane, &s0.velocity), dot3(&s1.plane, &s1.velocity), dot3(&s2.plane, &s2.velocity));
            let inv = 1.0 / det;
            let corner: Vec4 = std::array::from_fn(|k| if k == 3 { 0.0 } else { (b1 * r1[k] + b0 * r0[k] + b2 * r2[k]) * inv });
            if self.within_limit(&corner) {
                return corner;
            }
        }
        if resort {
            self.sort();
            p = [self.planes[0], self.planes[1], self.planes[2]];
        }
        for i in p {
            self.output.interactions[i].status = 1;
        }
        let v = self.solve_2d(p[0], p[1], input);
        let v = self.solve_2d(p[0], p[2], &v);
        self.solve_2d(p[1], p[2], &v)
    }

    /// examineActivePlanes `0x8D32A0`: the velocity along the active planes, dropping each plane it no longer
    /// runs into.
    fn examine(&mut self) {
        let (input, up) = (self.input.velocity, self.input.up);
        loop {
            match self.count {
                1 => {
                    self.output.velocity = solve_1d(&up, self.plane(0), &input);
                    return;
                }
                2 => {
                    let v = solve_1d(&up, self.plane(1), &input);
                    if runs_into(self.plane(0), &v) {
                        self.output.velocity = self.solve_2d(self.planes[0], self.planes[1], &input);
                    } else {
                        self.output.velocity = v;
                        self.planes[0] = self.planes[1];
                        self.count = 1;
                    }
                    return;
                }
                3 => {
                    let v = solve_1d(&up, self.plane(2), &input);
                    if !runs_into(self.plane(0), &v) && !runs_into(self.plane(1), &v) {
                        self.output.velocity = v;
                        self.planes[0] = self.planes[2];
                        self.count = 1;
                        return;
                    }
                    for k in 0..2 {
                        let v = self.solve_2d(self.planes[k], self.planes[2], &input);
                        if !runs_into(self.plane(1 - k), &v) {
                            self.planes[1 - k] = self.planes[1];
                            self.planes[1] = self.planes[2];
                            self.count = 2;
                            break;
                        }
                    }
                    if self.count == 3 {
                        let p = [self.planes[0], self.planes[1], self.planes[2]];
                        self.output.velocity = self.solve_3d(p, true, &input);
                        return;
                    }
                }
                _ => {
                    self.sort();
                    let mut dropped = false;
                    for k in 0..3 {
                        let p = [self.planes[(k + 1) % 3], self.planes[(k + 2) % 3], self.planes[3]];
                        let v = self.solve_3d(p, false, &input);
                        if !runs_into(self.plane(k), &v) {
                            self.planes[k] = self.planes[2];
                            self.planes[2] = self.planes[3];
                            self.count = 3;
                            dropped = true;
                            break;
                        }
                    }
                    if dropped {
                        continue;
                    }
                    // All four hold: each corner in turn, then the plane with the worst status goes.
                    let [a, b, c, d] = self.planes;
                    let mut v = input;
                    for p in [[a, b, c], [a, b, d], [a, c, d], [b, c, d]] {
                        v = self.solve_3d(p, false, &v);
                    }
                    self.output.velocity = v;
                    let status = |i: usize| self.output.interactions[i].status;
                    let worst = self.planes.iter().map(|&i| status(i)).fold(0, i32::max);
                    let k = self.planes.iter().position(|&i| status(i) == worst).unwrap_or(0);
                    self.planes[k] = self.planes[3];
                    self.count = 3;
                    for i in [self.planes[0], self.planes[1], self.planes[2]] {
                        self.output.interactions[i].status = 0;
                    }
                    return;
                }
            }
        }
    }
}

/// `hkSimplexSolverSolve` `0x8D3700`: walks the step from plane to plane. From the zero position it finds the
/// first plane the velocity reaches (a plane behind the position counts as touched, plus its penalty), moves
/// there, makes it active and re-solves the velocity, until the step, or more than `min_delta_time` of it, is
/// used or no plane is ahead.
pub fn solve(input: &SimplexInput) -> SimplexOutput {
    let n = input.constraints.len();
    let output = SimplexOutput { displacement: [0.0; 4], velocity: input.velocity, delta_time: 0.0, interactions: vec![Interaction::default(); n] };
    let mut s = Solver { input, planes: [0; ACTIVE], count: 0, output };
    let mut elapsed = 0.0f32;
    let mut left = input.delta_time;
    while left >= 0.0 {
        let mut time = left;
        let mut hit = None;
        for (i, c) in input.constraints.iter().enumerate() {
            if s.planes[..s.count].contains(&i) || s.output.interactions[i].status != 0 {
                continue;
            }
            let closing = -dot3(&c.plane, &sub(&s.output.velocity, &c.velocity));
            if closing > 0.0 {
                let at = add_mul(&s.output.displacement, &c.velocity, -elapsed);
                let gap = dot3(&c.plane, &at) + c.plane[3];
                let gap = if gap <= EPSILON { 0.0 } else { gap } + s.output.interactions[i].penalty_distance;
                if gap < closing * time {
                    time = gap / closing;
                    hit = Some(i);
                }
            }
        }
        if time > MIN_MOVE {
            elapsed += time;
            left -= time;
            s.output.displacement = add_mul(&s.output.displacement, &s.output.velocity, time);
            for k in 0..s.count {
                let record = &mut s.output.interactions[s.planes[k]];
                record.surface_time += time;
                record.touched = true;
            }
            s.output.delta_time = elapsed;
            if elapsed > input.min_delta_time {
                return s.output;
            }
        }
        let Some(hit) = hit else {
            s.output.delta_time = input.delta_time;
            return s.output;
        };
        let record = &mut s.output.interactions[hit];
        record.penalty_distance = (record.penalty_distance + EPSILON) * 2.0;
        s.planes[s.count] = hit;
        s.count += 1;
        s.examine();
    }
    s.output
}

#[cfg(test)]
mod tests {
    use super::*;

    const UP: Vec4 = [0.0, 1.0, 0.0, 0.0];

    fn wall(normal: [f32; 3], distance: f32, velocity: [f32; 3]) -> SurfaceConstraint {
        SurfaceConstraint { plane: [normal[0], normal[1], normal[2], distance], velocity: [velocity[0], velocity[1], velocity[2], 0.0], dynamic_friction: 1.0, ..Default::default() }
    }

    fn run(velocity: [f32; 3], constraints: &[SurfaceConstraint]) -> SimplexOutput {
        solve(&SimplexInput { velocity: [velocity[0], velocity[1], velocity[2], 0.0], max_surface_velocity: 10.0, up: UP, delta_time: 1.0, min_delta_time: 1.0, constraints })
    }

    fn near(a: &Vec4, b: [f32; 3]) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-4)
    }

    #[test]
    fn a_free_velocity_is_untouched() {
        let o = run([3.0, 0.0, 1.0], &[]);
        assert_eq!((o.velocity, o.delta_time), ([3.0, 0.0, 1.0, 0.0], 1.0));
        // A plane being left is no plane to stop at.
        assert!(near(&run([3.0, 0.0, 0.0], &[wall([1.0, 0.0, 0.0], 0.0, [0.0; 3])]).displacement, [3.0, 0.0, 0.0]));
    }

    #[test]
    fn a_wall_stops_the_part_into_it_and_lets_the_rest_slide() {
        let o = run([2.0, 0.0, 1.0], &[wall([-1.0, 0.0, 0.0], 0.5, [0.0; 3])]);
        assert!(near(&o.velocity, [0.0, 0.0, 1.0]), "{o:?}");
        assert!(near(&o.displacement, [0.5, 0.0, 1.0]), "half a metre to the wall, then along it: {o:?}");
        assert!(o.interactions[0].touched);
    }

    #[test]
    fn a_moving_surface_carries_the_character_ahead_of_it() {
        // Standing in front of a wall that comes at 4 m/s.
        let o = run([0.0; 3], &[wall([1.0, 0.0, 0.0], 0.0, [4.0, 0.0, 0.0])]);
        assert!(near(&o.velocity, [4.0, 0.0, 0.0]), "{o:?}");
    }

    #[test]
    fn a_crease_and_a_corner_hold_in_every_plane() {
        let (x, z) = (wall([-1.0, 0.0, 0.0], 0.0, [0.0; 3]), wall([0.0, 0.0, -1.0], 0.0, [0.0; 3]));
        let o = run([1.0, 0.5, 1.0], &[x, z]);
        assert!(near(&o.velocity, [0.0, 0.5, 0.0]), "up the crease: {o:?}");
        let o = run([1.0, 0.5, 1.0], &[x, z, wall([0.0, -1.0, 0.0], 0.0, [0.0; 3])]);
        assert!(near(&o.velocity, [0.0; 3]), "into the corner: {o:?}");
    }

    #[test]
    fn static_friction_holds_a_shallow_push() {
        let mut floor = wall([0.0, 1.0, 0.0], 0.0, [0.0; 3]);
        floor.static_friction = 1.0;
        assert!(near(&run([0.5, -1.0, 0.0], &[floor]).velocity, [0.0; 3]), "inside the cone");
        assert!(near(&run([2.0, -1.0, 0.0], &[floor]).velocity, [2.0, 0.0, 0.0]), "outside it");
    }
}
