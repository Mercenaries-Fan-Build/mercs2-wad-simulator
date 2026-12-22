//! The `lineregion` asset (type `0x6310807F`, [`crate::types::TYPE_HASH_LINEREGION`]): a region
//! polygon in the XZ plane, named by an entity's `LineRegion` component.
//!
//! Its `data` chunk (`docs/format_reference.md` §14.1) is four u16s — kind, point count, a signed
//! word, a skipped word — then `count × {f32 x, f32 z}`. The points are local to the owning entity:
//! the engine adds the entity's X and Z to every point once, with no rotation (`FUN_0045E9E0`;
//! `docs/placement_data_format.md` §2.6), so a caller places them with the entity's position.

/// Bytes of the header and of each point.
const HEADER: usize = 8;
const POINT: usize = 8;
/// The kind every shipped region holds (625 of 625 on PC). The loader skips the word; a region of
/// any other kind is refused, because no shipped region shows its layout.
pub const KIND_POLYGON: u16 = 2;

/// The points of a `lineregion` `data` body, local XZ. A body of another kind, or one whose length
/// is not its header plus its points, is an error.
pub fn points(body: &[u8]) -> Result<Vec<[f32; 2]>, String> {
    if body.len() < HEADER {
        return Err(format!("a lineregion data of {} bytes, shorter than its header", body.len()));
    }
    let kind = u16::from_le_bytes([body[0], body[1]]);
    let count = u16::from_le_bytes([body[2], body[3]]) as usize;
    if kind != KIND_POLYGON {
        return Err(format!("a lineregion of kind {kind}: only kind {KIND_POLYGON} is known"));
    }
    if HEADER + count * POINT != body.len() {
        return Err(format!("a lineregion data of {} bytes for {count} points", body.len()));
    }
    let f = |at: usize| f32::from_le_bytes([body[at], body[at + 1], body[at + 2], body[at + 3]]);
    Ok((0..count).map(|i| [f(HEADER + i * POINT), f(HEADER + i * POINT + 4)]).collect())
}

/// The two floats `0x45EDA0` starts its nearest point from (`[0x1176710]`, `[0x1176714]`): a pair of `.bss` zeros: zero in the
/// image and in the mid-mission capture.
pub const NEAREST_SEED: [f32; 2] = [0.0, 0.0];

/// A loaded `lineregion` asset as the engine holds it: its kind (`+0x14`), its points placed in world XZ (`+0x1C` count,
/// `+0x20` points), its bounds (`+0x3C` min X, `+0x34` max X, `+0x40` min Z, `+0x38` max Z) and whether it has been
/// placed (`+0x44`).
#[derive(Clone, Debug, PartialEq)]
pub struct LineShape {
    pub kind: u16,
    pub points: Vec<[f32; 2]>,
    pub min_x: f32,
    pub max_x: f32,
    pub min_z: f32,
    pub max_z: f32,
    pub placed: bool,
}

impl LineShape {
    /// The placement `FUN_0045E970`: every local point plus the owning entity's X and Z (`addss`, `0x45EA91` /
    /// `0x45EA98`), and the bounds over the placed points from `FLT_MAX` / `-FLT_MAX` (`[0xBEA9AC]` / `[0xBEAA50]`): a
    /// smaller value replaces a min (`comiss; jbe`), a larger one a max (`comiss; ja`), so a NaN changes neither.
    /// The function also writes a centre and radius (`+0x24..+0x30`) nothing here reads; they are not kept.
    pub fn place(kind: u16, local: &[[f32; 2]], x: f32, z: f32) -> LineShape {
        let (mut min_x, mut max_x, mut min_z, mut max_z) = (f32::MAX, -f32::MAX, f32::MAX, -f32::MAX);
        let mut points = Vec::with_capacity(local.len());
        for p in local {
            let (px, pz) = (p[0] + x, p[1] + z);
            points.push([px, pz]);
            if min_x > px {
                min_x = px;
            }
            if min_z > pz {
                min_z = pz;
            }
            if px > max_x {
                max_x = px;
            }
            if pz > max_z {
                max_z = pz;
            }
        }
        LineShape { kind, points, min_x, max_x, min_z, max_z, placed: true }
    }

    /// `FUN_00441810`: the kinds the region tests accept, 2 and 4.
    pub fn kind_ok(&self) -> bool {
        self.kind == 2 || self.kind == 4
    }

    /// `FUN_0045EBB0` (`eax` = the asset, `ecx` = the point; `x` at `+0`, `z` at `+8`): false when the point is outside
    /// the bounds (each test `comiss; ja`, so a NaN coordinate passes them), else an even-odd count of crossings. The
    /// walk pairs each odd-index point with the even-index point before it (the last point stands in before index 0):
    /// an edge whose ends lie on the same side of `z` adds nothing; one with both ends at or right of `x` adds one;
    /// otherwise its crossing `px - (qx - px) * (pz - z) / (qz - pz)` adds one when at or right of `x`. Every float
    /// operation is the exe's single-precision SSE one, in its order.
    pub fn holds(&self, x: f32, z: f32) -> bool {
        if self.min_x > x || x > self.max_x || self.min_z > z || z > self.max_z {
            return false;
        }
        let n = self.points.len();
        if n == 0 {
            return false;
        }
        let pts = &self.points;
        // p: the odd-index end (the last point first), with its z - `z`; q: the even-index end
        let mut p = n - 1;
        let mut dz = pts[p][1] - z;
        let mut side_p = dz >= 0.0;
        let mut q = 0;
        let mut side_q = false;
        let mut count: u32 = 0;
        for i in 0..n {
            if i & 1 == 1 {
                dz = pts[i][1] - z;
                p = i;
                side_p = dz >= 0.0;
            } else {
                q = i;
                side_q = pts[i][1] >= z;
            }
            if side_p == side_q {
                continue;
            }
            let (px, qx) = (pts[p][0], pts[q][0]);
            let (right_p, right_q) = (px >= x, qx >= x);
            if right_p == right_q {
                if right_p {
                    count = count.wrapping_add(1);
                }
                continue;
            }
            let cross = px - (qx - px) * dz / (pts[q][1] - pts[p][1]);
            if cross >= x {
                count = count.wrapping_add(1);
            }
        }
        count & 1 == 1
    }

    /// `FUN_0045EE50` (`eax` = the shape, `edx` = the point `(x, z)`, stack: edge index and out pointer; `ret 8`; the squared
    /// distance in xmm0): the nearest point of edge `i`, from point `i` to the next (the first after the last), to `p`.
    /// With `d` = `p` - start and `e` = end - start, `dot` = `e.z * d.z + d.x * e.x`: `dot <= 0` (`0x45EEBD`, `jc` not taken)
    /// takes the start, `dot >= e.x * e.x + e.z * e.z` (`0x45EEFC`, `jc` not taken) the end, and a NaN either way goes on;
    /// an edge of length 0 (`0x45EF40`) answers `[0xBEA9AC]` (`f32::MAX`) and leaves `out` alone; else the point is the start
    /// plus `e` scaled by `dot` and by `[0xB9B664]` (1.0) over the length. `out` receives the point; the answer is the
    /// squared distance from `p` to it, `z` term first. `None` for an `i` past the points (the exe reads past the array).
    pub fn edge_nearest(&self, i: usize, p: [f32; 2], out: &mut [f32; 2]) -> Option<f32> {
        let a = *self.points.get(i)?;
        let next = if i + 1 >= self.points.len() { 0 } else { i + 1 };
        let b = *self.points.get(next)?;
        let (dx, dz) = (p[0] - a[0], p[1] - a[1]);
        let (ez, ex) = (b[1] - a[1], b[0] - a[0]);
        let dot = ez * dz + dx * ex;
        if dot <= 0.0 {
            *out = a;
            return Some(dz * dz + dx * dx);
        }
        let len2 = ez * ez + ex * ex;
        if dot >= len2 {
            *out = b;
            let (bz, bx) = (p[1] - b[1], p[0] - b[0]);
            return Some(bz * bz + bx * bx);
        }
        if len2 == 0.0 {
            return Some(f32::MAX);
        }
        let t = 1.0 / len2;
        let along_z = ez * dot * t;
        let along_x = t * (ex * dot);
        let point = [a[0] + along_x, a[1] + along_z];
        *out = point;
        let (rx, rz) = (p[0] - point[0], p[1] - point[1]);
        Some(rz * rz + rx * rx)
    }

    /// `FUN_0045EDA0` (`eax` = the place `(x, y, z)`, stack: the shape and the out pointer; `ret 8`; the distance in xmm0):
    /// the least [`Self::edge_nearest`] over the edges `0..count` at `(x, z)` and its point. A distance replaces the best
    /// when `best > distance` (`comiss; jbe`), so a NaN or a tie keeps the first. The best starts at `[0xBEA9AC]`
    /// (`f32::MAX`) and its point at the two floats of `[0x1176710]` ([`NEAREST_SEED`]); an edge that leaves its point
    /// alone passes the previous edge's on. The point comes back as `(x, 0, z)` (`0x45EE2D` writes `out[1] := 0`).
    pub fn nearest_point(&self, at: [f32; 3]) -> (f32, [f32; 3]) {
        let p = [at[0], at[2]];
        let mut edge_point = NEAREST_SEED;
        let mut best = f32::MAX;
        let mut best_point = NEAREST_SEED;
        for i in 0..self.points.len() {
            let Some(distance) = self.edge_nearest(i, p, &mut edge_point) else { break };
            if best > distance {
                best = distance;
                best_point = edge_point;
            }
        }
        (best, [best_point[0], 0.0, best_point[1]])
    }

    /// `Pg.GetLineRegionPoints`'s lists (`FUN_005D7160`): the x and the z of each point, `None` for 2 points or fewer
    /// (`0x5D725F`). With `invert` the frame of [`Self::invert_frame`] goes in after the point it starts from; a shape
    /// the frame cannot be made for gives its points alone (`0x5D7259`).
    pub fn lua_point_lists(&self, invert: bool) -> Option<(Vec<f32>, Vec<f32>)> {
        if self.points.len() <= 2 {
            return None;
        }
        let frame = if invert { self.invert_frame() } else { None };
        let (mut xs, mut zs) = (Vec::new(), Vec::new());
        for (i, p) in self.points.iter().enumerate() {
            if let Some((at, f)) = &frame {
                if *at == i {
                    xs.extend(f.iter().map(|q| q[0]));
                    zs.extend(f.iter().map(|q| q[1]));
                }
            }
            xs.push(p[0]);
            zs.push(p[1]);
        }
        if let Some((at, f)) = &frame {
            if *at == self.points.len() {
                xs.extend(f.iter().map(|q| q[0]));
                zs.extend(f.iter().map(|q| q[1]));
            }
        }
        Some((xs, zs))
    }

    /// `FUN_005D6E90`: the seven points that turn the region into the world outside it. From the point of least z (the
    /// first under 4096, `[0xBB903C]`) down to z -4096 (`[0xBEAC8C]`), round the ±4096 square on the side the outline
    /// runs (the first x that differs after that point, else before it: falling x is +1, rising -1) and back; it goes
    /// in after that point. `None` when no point is under 4096 or every x is the same.
    pub fn invert_frame(&self) -> Option<(usize, [[f32; 2]; 7])> {
        const FAR: f32 = 4096.0;
        const NEAR: f32 = -4096.0;
        let pts = &self.points;
        let mut low = FAR;
        let mut at = None;
        for (i, p) in pts.iter().enumerate() {
            if low > p[1] {
                low = p[1];
                at = Some(i);
            }
        }
        let at = at?;
        let mut dir: i32 = 0;
        let mut prev = pts[at][0];
        for p in &pts[at + 1..] {
            if prev > p[0] {
                dir = 1;
            } else if p[0] > prev {
                dir = -1;
            }
            if dir != 0 {
                break;
            }
            prev = p[0];
        }
        if dir == 0 {
            let mut later = pts[at][0];
            for p in pts[..at].iter().rev() {
                if later > p[0] {
                    dir = -1;
                } else if p[0] > later {
                    dir = 1;
                }
                if dir != 0 {
                    break;
                }
                later = p[0];
            }
        }
        if dir == 0 {
            return None;
        }
        let d = dir as f32;
        let (x, z) = (pts[at][0], pts[at][1]);
        let frame = [[x, NEAR], [d * FAR, NEAR], [d * FAR, FAR], [d * NEAR, FAR], [d * NEAR, NEAR], [x, NEAR], [x, z]];
        Some((at + 1, frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(kind: u16, pts: &[[f32; 2]]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&kind.to_le_bytes());
        b.extend_from_slice(&(pts.len() as u16).to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        for p in pts {
            b.extend_from_slice(&p[0].to_le_bytes());
            b.extend_from_slice(&p[1].to_le_bytes());
        }
        b
    }

    #[test]
    fn reads_the_points() {
        let pts = [[1.0, 2.0], [3.0, -4.0], [-5.0, 6.5]];
        assert_eq!(points(&body(2, &pts)).unwrap(), pts);
    }

    #[test]
    fn a_placed_shape_holds_its_inside() {
        let s = LineShape::place(2, &[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]], 100.0, -50.0);
        assert_eq!((s.min_x, s.max_x, s.min_z, s.max_z), (100.0, 110.0, -50.0, -40.0));
        assert!(s.holds(105.0, -45.0));
        assert!(!s.holds(99.0, -45.0), "outside the bounds");
        assert!(!s.holds(f32::NAN, -45.0), "a NaN passes the bounds but crosses nothing");
        let tri = LineShape::place(2, &[[0.0, 0.0], [10.0, 0.0], [0.0, 10.0]], 0.0, 0.0);
        assert!(tri.holds(2.0, 2.0));
        assert!(!tri.holds(8.0, 8.0), "inside the bounds, outside the polygon");
        assert!(!LineShape { kind: 3, ..tri.clone() }.kind_ok());
        assert!(LineShape { kind: 4, ..tri }.kind_ok());
    }

    #[test]
    fn another_kind_or_a_cut_body_is_an_error() {
        assert!(points(&body(4, &[[0.0, 0.0]])).unwrap_err().contains("kind 4"));
        let mut b = body(2, &[[1.0, 2.0], [3.0, 4.0]]);
        b.truncate(b.len() - 1);
        assert!(points(&b).is_err());
        assert!(points(&[2, 0]).is_err());
    }

    /// The vz capture's `BoundaryIntro` (`b_dr_vz_shape_points.txt`): its lowest point is the last, so the frame goes
    /// after it, and the x before it is smaller (rising toward it), so the frame runs on the -x side first.
    #[test]
    fn the_inverted_lists_frame_the_world_after_the_lowest_point() {
        let pts = [
            [-1380.5635, 2052.3108],
            [-1100.9775, 2349.0537],
            [-1105.7427, 3392.768],
            [-2061.672, 3363.058],
            [-2024.0717, 2280.288],
            [-1733.2983, 2017.4644],
        ];
        let s = LineShape::place(2, &pts, 0.0, 0.0);
        let (xs, zs) = s.lua_point_lists(false).unwrap();
        assert_eq!(xs, pts.iter().map(|p| p[0]).collect::<Vec<_>>());
        assert_eq!(zs.len(), 6);
        let (xs, zs) = s.lua_point_lists(true).unwrap();
        assert_eq!(xs[6..], [-1733.2983, -4096.0, -4096.0, 4096.0, 4096.0, -1733.2983, -1733.2983]);
        assert_eq!(zs[6..], [-4096.0, -4096.0, 4096.0, 4096.0, -4096.0, -4096.0, 2017.4644]);
        assert!(LineShape::place(2, &pts[..2], 0.0, 0.0).lua_point_lists(true).is_none(), "two points");
        let flat = LineShape::place(2, &[[1.0, 0.0], [1.0, 5.0], [1.0, 9.0]], 0.0, 0.0);
        assert_eq!(flat.lua_point_lists(true).unwrap().0, vec![1.0, 1.0, 1.0], "no frame without an x that differs");
    }
}
