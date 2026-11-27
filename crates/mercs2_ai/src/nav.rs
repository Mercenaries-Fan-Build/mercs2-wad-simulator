//! Navigation: the route an AI agent follows.
//!
//! The game has no nav mesh. An agent's route is a list of nodes built either from an authored `path`
//! asset (this module's [`append_path`], the PathMove case) or by a time-sliced A* that makes its nodes
//! as it searches. Spec: [`ai_runtime/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/ai_runtime/README.md)
//! §1 and §9; the Path builder is [`reads_impl.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/ai_runtime/reads_impl.md) R1.
//!
//! A route node here carries the fields the builders set: position, clearance and key. The game's node
//! is 0x58 bytes (README §9.3); its follower fields belong to the follower.

use mercs2_core::glam::Vec3;

/// A point closer than this (squared) to the route's last node is not appended (`FUN_0057C850`,
/// `DAT_00B9B688` = 0.3).
pub const MIN_NODE_SPACING_SQ: f32 = 0.3;
/// Clearance = body width × this + [`CLEARANCE_BIAS`] (`FUN_0055AB50`, `FUN_00558270`: `DAT_00DFDDD8`).
pub const CLEARANCE_SCALE: f32 = 0.7;
/// See [`CLEARANCE_SCALE`] (`DAT_00B92B58`).
pub const CLEARANCE_BIAS: f32 = 0.1;
/// The key of a node built from a `path` asset (or a road): 0 (README §1.7).
pub const KEY_PATH: u32 = 0;

/// An agent's clearance from its body box: (max.x − min.x) × 0.7 + 0.1 — agent `+0x2AC − +0x2A0` in
/// `FUN_0055AB50` and `FUN_00558270`.
pub fn clearance(box_min_x: f32, box_max_x: f32) -> f32 {
    (box_max_x - box_min_x) * CLEARANCE_SCALE + CLEARANCE_BIAS
}

/// One route node (the builder-set fields of the game's 0x58-byte node: `+0x08` position, `+0x20`
/// clearance, `+0x38` key).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RouteNode {
    pub pos: Vec3,
    pub clearance: f32,
    pub key: u32,
}

/// An agent's route, first node first (the game's route record `{first, last}` at agent `+0x2C4`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Route {
    nodes: Vec<RouteNode>,
}

impl Route {
    pub fn new() -> Self {
        Route::default()
    }

    pub fn nodes(&self) -> &[RouteNode] {
        &self.nodes
    }

    /// Append a node at `pos` unless it lies closer than [`MIN_NODE_SPACING_SQ`] to the last node
    /// (`FUN_0057C850`). Returns whether it was appended.
    pub fn append(&mut self, pos: Vec3, clearance: f32, key: u32) -> bool {
        if let Some(last) = self.nodes.last() {
            let d = pos - last.pos;
            if d.x * d.x + d.z * d.z + d.y * d.y < MIN_NODE_SPACING_SQ {
                return false;
            }
        }
        self.nodes.push(RouteNode { pos, clearance, key });
        true
    }
}

/// A placed entity's transform as the game stores it: position and the quaternion `(x, y, z, w)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityTransform {
    pub pos: Vec3,
    pub quat: [f32; 4],
}

impl EntityTransform {
    /// A local point in world space as `FUN_00824D90` computes it: normalise the quaternion
    /// (`D3DXQuaternionNormalize`), build its rotation matrix (`D3DXMatrixRotationQuaternion`), rotate the
    /// point as a row vector (`D3DXVec3TransformNormal`), add the position.
    pub fn to_world(&self, p: [f32; 3]) -> Vec3 {
        let [qx, qy, qz, qw] = self.quat;
        let len = (qx * qx + qy * qy + qz * qz + qw * qw).sqrt();
        let (x, y, z, w) = (qx / len, qy / len, qz / len, qw / len);
        let m11 = 1.0 - 2.0 * (y * y + z * z);
        let m12 = 2.0 * (x * y + z * w);
        let m13 = 2.0 * (x * z - y * w);
        let m21 = 2.0 * (x * y - z * w);
        let m22 = 1.0 - 2.0 * (x * x + z * z);
        let m23 = 2.0 * (y * z + x * w);
        let m31 = 2.0 * (x * z + y * w);
        let m32 = 2.0 * (y * z - x * w);
        let m33 = 1.0 - 2.0 * (x * x + y * y);
        let [px, py, pz] = p;
        Vec3::new(
            self.pos.x + (px * m11 + py * m21 + pz * m31),
            self.pos.y + (px * m12 + py * m22 + pz * m32),
            self.pos.z + (px * m13 + py * m23 + pz * m33),
        )
    }
}

/// The point range PathMove asks for (`FUN_0055AB50`): a forward move from `start` (a negative start
/// becomes 0) to the last point, a reverse move from `start` (negative = the last point) to point 0.
/// Returns `(start, end)` in [`append_path`]'s convention, where a negative index is the last point.
pub fn pathmove_range(start: i32, reverse: bool) -> (i32, i32) {
    let start = if start < 0 && !reverse { 0 } else { start };
    (start, if reverse { 0 } else { -1 })
}

/// Append the points `start..=end` of a `path` asset, in world space through `at`, to `route`
/// (`FUN_0057D280`). A negative or out-of-range index is the last point; the walk runs forward when
/// `start <= end`, else backward. Each point goes through [`Route::append`], so points closer than
/// [`MIN_NODE_SPACING_SQ`] to their predecessor are dropped. An empty path is an error: the game's
/// walk would read before the point array.
pub fn append_path(route: &mut Route, points: &[[f32; 3]], at: &EntityTransform, clearance: f32, start: i32, end: i32) -> Result<(), String> {
    if points.is_empty() {
        return Err("a path with no points".into());
    }
    let last = points.len() as i32 - 1;
    let s = if start < 0 || start > last { last } else { start };
    let e = if end < 0 || end > last { last } else { end };
    let dir = if s <= e { 1 } else { -1 };
    let mut i = s;
    while i != e + dir {
        route.append(at.to_world(points[i as usize]), clearance, KEY_PATH);
        i += dir;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: EntityTransform = EntityTransform { pos: Vec3::ZERO, quat: [0.0, 0.0, 0.0, 1.0] };

    #[test]
    fn clearance_of_the_human_box_is_the_live_0_45() {
        // A human's box is ±0.25 wide; the live key-0 nodes carry 0.45 (mid-mission capture).
        assert_eq!(clearance(-0.25, 0.25), 0.45);
    }

    #[test]
    fn a_point_too_close_to_the_last_is_dropped() {
        let mut r = Route::new();
        assert!(r.append(Vec3::ZERO, 0.45, KEY_PATH));
        assert!(!r.append(Vec3::new(0.5, 0.0, 0.0), 0.45, KEY_PATH), "0.25 < 0.3");
        assert!(r.append(Vec3::new(0.6, 0.0, 0.0), 0.45, KEY_PATH), "0.36 >= 0.3");
        assert_eq!(r.nodes().len(), 2);
    }

    #[test]
    fn forward_and_reverse_walks_cover_the_whole_path() {
        let pts = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
        let (s, e) = pathmove_range(-1, false);
        let mut fwd = Route::new();
        append_path(&mut fwd, &pts, &IDENTITY, 0.45, s, e).unwrap();
        assert_eq!(fwd.nodes().iter().map(|n| n.pos.x).collect::<Vec<_>>(), [0.0, 1.0, 2.0]);
        let (s, e) = pathmove_range(-1, true);
        let mut rev = Route::new();
        append_path(&mut rev, &pts, &IDENTITY, 0.45, s, e).unwrap();
        assert_eq!(rev.nodes().iter().map(|n| n.pos.x).collect::<Vec<_>>(), [2.0, 1.0, 0.0]);
    }

    #[test]
    fn an_out_of_range_start_is_the_last_point() {
        let pts = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
        let mut r = Route::new();
        append_path(&mut r, &pts, &IDENTITY, 0.45, 9, 0).unwrap();
        assert_eq!(r.nodes().iter().map(|n| n.pos.x).collect::<Vec<_>>(), [2.0, 1.0, 0.0]);
    }

    #[test]
    fn the_entity_transform_rotates_then_translates() {
        // A quarter turn about +Y (x, y, z, w) = (0, sin45, 0, cos45): local +X goes to world −Z.
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let at = EntityTransform { pos: Vec3::new(10.0, 1.0, -5.0), quat: [0.0, h, 0.0, h] };
        let w = at.to_world([1.0, 0.0, 0.0]);
        assert!((w - Vec3::new(10.0, 1.0, -6.0)).length() < 1e-6, "{w}");
    }

    #[test]
    fn an_empty_path_is_an_error() {
        assert!(append_path(&mut Route::new(), &[], &IDENTITY, 0.45, 0, -1).is_err());
    }
}
