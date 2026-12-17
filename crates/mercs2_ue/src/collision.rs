//! Collision: what the game's physics runs into.
//!
//! The game does not collide with what it draws. A terrain cell and a model each ship their solid
//! shapes apart from their render geometry, in the container's `PHY2` chunk: a Havok packfile of
//! triangle meshes (`WpMeshShape16`, each under an `hkpMoppBvTreeShape` that only speeds queries up)
//! and, on models, convex hulls and boxes.
//!
//! [`Collision`] hands a container's over as triangles:
//!
//! * a terrain cell's one mesh, in the cell's own space, as the cell's render mesh is
//!   ([`Game::terrain_cell`]);
//! * a model's shapes, each taken from its own frame to the model's space through the records that
//!   place it (`mercs2_formats::phy2_records`), for the nodes the model shows as it activates with no
//!   saved destruction: its intact state, as [`Game::model`] draws it.

use crate::data::Game;
use crate::space;
use mercs2_engine::model::Model;
use mercs2_engine::render_state::RenderState;
use mercs2_formats::havok::{parse_phy2_body, ConvexHull, Shape};
use mercs2_formats::phy2_records::{Collider, Solid};

/// The triangles physics collides with.
#[derive(Debug, Default)]
pub struct Collision {
    /// Positions in Unreal's space and units, relative to what places the mesh.
    pub vertices: Vec<[f32; 3]>,
    /// Triangle list into [`Collision::vertices`], wound as the render meshes of this library are.
    /// Havok collides with both faces of a mesh triangle. Empty when nothing collides.
    pub indices: Vec<u32>,
    /// What the triangles are made of.
    pub counts: Counts,
    /// A model's shapes one by one, each a run of [`Collision::vertices`]: what a caller that needs
    /// convex pieces (a body that moves) builds them from. Empty for a terrain cell.
    pub pieces: Vec<Piece>,
}

/// One shape of a model's collider: the vertices it was made triangles from.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece {
    pub first_vertex: u32,
    pub vertices: u32,
    /// [`PIECE_MESH`] (which need not be convex), [`PIECE_HULL`], [`PIECE_BOX`] or [`PIECE_SPHERE`].
    pub kind: u32,
}

pub const PIECE_MESH: u32 = 0;
pub const PIECE_HULL: u32 = 1;
pub const PIECE_BOX: u32 = 2;
pub const PIECE_SPHERE: u32 = 3;

/// The shapes of a model's collider, by what became of them.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// Shapes on a node the model shows as it activates, now triangles: meshes, hulls, boxes and
    /// spheres. A sphere is the one shape triangles only approximate ([`SPHERE_FACES`]).
    pub meshes: u32,
    pub hulls: u32,
    pub boxes: u32,
    pub spheres: u32,
    /// Shapes on a node the model hides as it activates (wreckage, detached pieces): left out.
    pub hidden: u32,
}

/// The classes a terrain cell's packfile holds, each once: the mesh, its bounding-volume tree and
/// the tree's code, in the array that lists the collider's shapes.
const TERRAIN_CELL_CLASSES: [&str; 4] = ["WpArray", "WpMeshShape16", "hkpMoppBvTreeShape", "hkpMoppCode"];

impl Game {
    /// A terrain cell's collision by its terrainmesh hash, cell-local. Every retail cell has one mesh
    /// and nothing else; a cell that holds anything else is an error, not a mesh with parts left out.
    pub fn terrain_cell_collision(&mut self, hash: u32) -> Result<Collision, String> {
        let what = |e: String| format!("terrainmesh 0x{hash:08X} collision: {e}");
        let container = mercs2_engine::wad::extract_container_typed(self.assets.base_mut(), hash, mercs2_engine::worldutil::TERRAINMESH_TYPE_HASH).map_err(what)?;
        let body = mercs2_formats::ucfx::extract_chunk_body(&container, b"PHY2").ok_or_else(|| what("the cell has no PHY2 chunk".into()))?;
        let packfile = parse_phy2_body(&body).map_err(what)?;
        for (class, count) in &packfile.class_counts {
            if !TERRAIN_CELL_CLASSES.contains(&class.as_str()) || *count != 1 {
                return Err(what(format!("{count} of class {class}; a cell is one each of {TERRAIN_CELL_CLASSES:?}")));
            }
        }
        if packfile.class_counts.len() != TERRAIN_CELL_CLASSES.len() {
            return Err(what(format!("classes {:?}; a cell is one each of {TERRAIN_CELL_CLASSES:?}", packfile.class_counts.keys().collect::<Vec<_>>())));
        }
        let mut meshes = packfile.shapes.iter().filter_map(|s| match s {
            Shape::Mesh(m) => Some(m),
            _ => None,
        });
        let (Some(mesh), None) = (meshes.next(), meshes.next()) else {
            return Err(what("the packfile's one WpMeshShape16 did not decode to one mesh".into()));
        };
        soup(&mesh.vertices, &mesh.indices).map_err(what)
    }

    /// A model's collision by its model hash, in the model's space, for its intact state: every shape
    /// whose node, and whose rigid piece's node, the model shows as it activates with no saved
    /// destruction. A model that ships no collider, or shows none of its shapes, gives no triangle.
    ///
    /// A hull is handed over as the solid its planes bound, which is the surface Havok collides with:
    /// its stored vertices lie inside that surface by the shape's convex radius.
    pub fn model_collision(&mut self, hash: u32) -> Result<Collision, String> {
        let what = |e: String| format!("model 0x{hash:08X} collision: {e}");
        let model = Model::load(self.assets.base_mut(), hash).map_err(what)?;
        let Some(body) = mercs2_formats::ucfx::extract_chunk_body(&model.resident, b"PHY2") else {
            return Ok(Collision::default());
        };
        let collider = Collider::parse(&body).map_err(what)?;
        let enable = mercs2_formats::render_node::activation_enable(&model.resident).map_err(what)?;
        let state = RenderState { lod: 0, view_state: 0xFF, node_enable: enable };
        let shown = |node: u32| i16::try_from(node).map(|n| state.node_visible(n)).map_err(|_| format!("a record on node {node}"));
        let mut out = Collision::default();
        for (n, record) in collider.records.iter().enumerate() {
            let Some(shape) = record.shape else { continue };
            let piece = collider.body_of(n);
            let visible = shown(record.node).map_err(what)? && piece.map_or(Ok(true), |b| shown(collider.records[b].node)).map_err(what)?;
            if !visible {
                out.counts.hidden += 1;
                continue;
            }
            let place = |p: [f32; 3]| space::position(collider.to_model(n, p));
            let what = |e: String| format!("model 0x{hash:08X} collision, shape {shape} on node 0x{:08X}: {e}", record.node_hash);
            let first_vertex = out.vertices.len() as u32;
            let kind = match &collider.shapes[shape] {
                Solid::Mesh(_) => PIECE_MESH,
                Solid::Hull(_) => PIECE_HULL,
                Solid::Box { .. } => PIECE_BOX,
                Solid::Sphere { .. } => PIECE_SPHERE,
            };
            match &collider.shapes[shape] {
                Solid::Mesh(mesh) => {
                    out.counts.meshes += 1;
                    if mesh.indices.is_empty() {
                        return Err(what("a mesh with no triangle".into()));
                    }
                    // A model's meshes share one vertex pool, each decoded with the whole of it: only
                    // the vertices this mesh's triangles name are its own.
                    let mut placed = vec![u32::MAX; mesh.vertices.len()];
                    for t in &mesh.indices {
                        let mut corners = [0u32; 3];
                        for (corner, &i) in corners.iter_mut().zip(t) {
                            let slot = placed.get_mut(usize::from(i)).ok_or_else(|| what(format!("a triangle names vertex {i} of {}", mesh.vertices.len())))?;
                            if *slot == u32::MAX {
                                *slot = out.vertices.len() as u32;
                                out.vertices.push(place(mesh.vertices[usize::from(i)]));
                            }
                            *corner = *slot;
                        }
                        out.indices.extend(space::triangle(corners));
                    }
                }
                Solid::Hull(hull) => {
                    out.counts.hulls += 1;
                    for face in hull_faces(hull).map_err(what)? {
                        fan(&mut out, &face.iter().map(|p| place(*p)).collect::<Vec<_>>());
                    }
                }
                Solid::Box { half_extents: h } => {
                    out.counts.boxes += 1;
                    if h.iter().any(|c| !c.is_finite() || *c <= 0.0) {
                        return Err(what(format!("a box of half extents {h:?}")));
                    }
                    let corner = |sx: f32, sy: f32, sz: f32| place([sx * h[0], sy * h[1], sz * h[2]]);
                    // Each face as its four corners in order around it.
                    for (axis, side) in [(0, -1.0), (0, 1.0), (1, -1.0), (1, 1.0), (2, -1.0), (2, 1.0)] {
                        let quad: Vec<[f32; 3]> = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
                            .iter()
                            .map(|&(a, b)| match axis {
                                0 => corner(side, a, b),
                                1 => corner(a, side, b),
                                _ => corner(a, b, side),
                            })
                            .collect();
                        fan(&mut out, &quad);
                    }
                }
                Solid::Sphere { radius } => {
                    out.counts.spheres += 1;
                    if !(radius.is_finite() && *radius > 0.0) {
                        return Err(what(format!("a sphere of radius {radius}")));
                    }
                    for face in sphere_faces(*radius) {
                        fan(&mut out, &face.map(place));
                    }
                }
            }
            out.pieces.push(Piece { first_vertex, vertices: out.vertices.len() as u32 - first_vertex, kind });
        }
        if let Some(v) = out.vertices.iter().find(|v| v.iter().any(|c| !c.is_finite())) {
            return Err(what(format!("a placed vertex at {v:?}")));
        }
        Ok(out)
    }
}

/// The triangles a sphere is handed over as: an icosahedron's 20 faces, each split in four twice,
/// every corner on the sphere. The flats lie inside the sphere by at most 1.9 % of its radius.
pub const SPHERE_FACES: usize = 320;

/// A sphere about the origin as [`SPHERE_FACES`] triangles.
fn sphere_faces(radius: f32) -> Vec<[[f32; 3]; 3]> {
    let on = |p: [f32; 3]| {
        let length = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
        p.map(|c| c / length * radius)
    };
    let t = (1.0 + 5f32.sqrt()) / 2.0;
    let corners: [[f32; 3]; 12] = [
        [-1.0, t, 0.0], [1.0, t, 0.0], [-1.0, -t, 0.0], [1.0, -t, 0.0], [0.0, -1.0, t], [0.0, 1.0, t],
        [0.0, -1.0, -t], [0.0, 1.0, -t], [t, 0.0, -1.0], [t, 0.0, 1.0], [-t, 0.0, -1.0], [-t, 0.0, 1.0],
    ];
    const FACES: [[usize; 3]; 20] = [
        [0, 11, 5], [0, 5, 1], [0, 1, 7], [0, 7, 10], [0, 10, 11], [1, 5, 9], [5, 11, 4], [11, 10, 2], [10, 7, 6], [7, 1, 8],
        [3, 9, 4], [3, 4, 2], [3, 2, 6], [3, 6, 8], [3, 8, 9], [4, 9, 5], [2, 4, 11], [6, 2, 10], [8, 6, 7], [9, 8, 1],
    ];
    let mut faces: Vec<[[f32; 3]; 3]> = FACES.iter().map(|f| f.map(|c| on(corners[c]))).collect();
    for _ in 0..2 {
        faces = faces
            .iter()
            .flat_map(|&[a, b, c]| {
                let mid = |p: [f32; 3], q: [f32; 3]| on([p[0] + q[0], p[1] + q[1], p[2] + q[2]]);
                let (ab, bc, ca) = (mid(a, b), mid(b, c), mid(c, a));
                [[a, ab, ca], [b, bc, ab], [c, ca, bc], [ab, bc, ca]]
            })
            .collect();
    }
    faces
}

/// A convex polygon, its corners in order around it, as a fan of triangles.
fn fan(out: &mut Collision, polygon: &[[f32; 3]]) {
    let base = out.vertices.len() as u32;
    out.vertices.extend_from_slice(polygon);
    for k in 1..polygon.len() as u32 - 1 {
        out.indices.extend(space::triangle([base, base + k, base + k + 1]));
    }
}

/// The faces of the solid a hull's planes bound: for each plane, the polygon of it the other planes
/// leave, its corners in order around it. A point is inside a plane `(n, w)` when `n·p + w ≤ 0`. A
/// plane the others cut away entirely has no face. Planes that do not close a solid are an error.
fn hull_faces(hull: &ConvexHull) -> Result<Vec<Vec<[f32; 3]>>, String> {
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let mut planes = Vec::with_capacity(hull.planes.len());
    for p in &hull.planes {
        let n = [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])];
        let length = dot(n, n).sqrt();
        if !(length > 1e-6) {
            return Err(format!("a hull plane {p:?} with no direction"));
        }
        planes.push((n.map(|c| c / length), f64::from(p[3]) / length));
    }
    // The hull's reach, from its stored vertices, which are inside every plane.
    let centre: [f64; 3] = std::array::from_fn(|k| hull.vertices.iter().map(|v| f64::from(v[k])).sum::<f64>() / hull.vertices.len() as f64);
    let reach = hull.vertices.iter().map(|v| (0..3).map(|k| (f64::from(v[k]) - centre[k]).powi(2)).sum::<f64>().sqrt()).fold(0.0, f64::max);
    let far = 8.0 * (reach + 1.0);
    let mut faces = Vec::new();
    for (i, &(n, w)) in planes.iter().enumerate() {
        // A square of the plane far larger than the hull, about the point of it nearest the centre.
        let on = { let d = dot(n, centre) + w; [centre[0] - d * n[0], centre[1] - d * n[1], centre[2] - d * n[2]] };
        let seed = if n[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        let u = { let t = cross(n, seed); let l = dot(t, t).sqrt(); t.map(|c| c / l) };
        let v = cross(n, u);
        let mut polygon: Vec<[f64; 3]> = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
            .iter()
            .map(|&(a, b)| std::array::from_fn(|k| on[k] + far * (a * u[k] + b * v[k])))
            .collect();
        for (j, &(m, x)) in planes.iter().enumerate() {
            if j == i || polygon.is_empty() {
                continue;
            }
            // Keep the part of the polygon inside plane j.
            let side: Vec<f64> = polygon.iter().map(|p| dot(m, *p) + x).collect();
            let mut kept = Vec::with_capacity(polygon.len() + 1);
            for a in 0..polygon.len() {
                let b = (a + 1) % polygon.len();
                if side[a] <= 0.0 {
                    kept.push(polygon[a]);
                }
                if (side[a] < 0.0) != (side[b] < 0.0) && side[a] != side[b] {
                    let t = side[a] / (side[a] - side[b]);
                    kept.push(std::array::from_fn(|k| polygon[a][k] + t * (polygon[b][k] - polygon[a][k])));
                }
            }
            polygon = kept;
        }
        // Corners closer together than a tenth of a millimetre are one corner.
        polygon.dedup_by(|a, b| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-4));
        if polygon.len() > 1 && (0..3).all(|k| (polygon[0][k] - polygon[polygon.len() - 1][k]).abs() < 1e-4) {
            polygon.pop();
        }
        if polygon.len() < 3 {
            continue;
        }
        if polygon.iter().any(|p| (0..3).map(|k| (p[k] - centre[k]).powi(2)).sum::<f64>().sqrt() > 0.5 * far) {
            return Err(format!("a hull of {} planes that does not close a solid", planes.len()));
        }
        faces.push(polygon.iter().map(|p| p.map(|c| c as f32)).collect());
    }
    // A sheet has two faces, back to back: its edge planes leave no face of their own.
    if faces.len() < 2 {
        return Err(format!("a hull of {} planes with {} faces", planes.len(), faces.len()));
    }
    Ok(faces)
}

/// A decoded mesh shape in Unreal's space. A mesh with no triangle, or one that names a vertex it
/// does not have, is an error: the decoder gives an empty mesh for one it could not read.
fn soup(vertices: &[[f32; 3]], triangles: &[[u16; 3]]) -> Result<Collision, String> {
    if vertices.is_empty() || triangles.is_empty() {
        return Err(format!("a mesh of {} vertices and {} triangles", vertices.len(), triangles.len()));
    }
    if let Some(v) = vertices.iter().find(|v| v.iter().any(|c| !c.is_finite())) {
        return Err(format!("a vertex at {v:?}"));
    }
    let mut indices = Vec::with_capacity(triangles.len() * 3);
    for t in triangles {
        if let Some(i) = t.iter().find(|&&i| usize::from(i) >= vertices.len()) {
            return Err(format!("a triangle names vertex {i} of {}", vertices.len()));
        }
        indices.extend(space::triangle(t.map(u32::from)));
    }
    Ok(Collision { vertices: vertices.iter().map(|v| space::position(*v)).collect(), indices, counts: Counts { meshes: 1, ..Counts::default() }, pieces: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mesh_is_converted_and_checked() {
        let c = soup(&[[1.0, 2.0, 3.0], [0.0, 0.0, 0.0], [0.0, 0.0, 1.0]], &[[0, 1, 2]]).unwrap();
        assert_eq!(c.vertices[0], [100.0, 300.0, 200.0]);
        assert_eq!(c.indices, space::triangle([0, 1, 2]));
        assert!(soup(&[], &[]).unwrap_err().contains("0 vertices"));
        assert!(soup(&[[0.0; 3]; 3], &[[0, 1, 3]]).unwrap_err().contains("vertex 3 of 3"));
        assert!(soup(&[[f32::NAN, 0.0, 0.0], [0.0; 3], [0.0; 3]], &[[0, 1, 2]]).unwrap_err().contains("a vertex at"));
    }

    /// A hull is the solid its planes bound, not the hull of its stored vertices: a cube of planes
    /// one unit out, with vertices stored 5 cm inside them, has its faces one unit out.
    #[test]
    fn a_hulls_faces_are_where_its_planes_are() {
        let inside = 0.95;
        let vertices: Vec<[f32; 3]> = (0..8).map(|n| [0, 1, 2].map(|k| if n >> k & 1 == 1 { inside } else { -inside })).collect();
        let planes = vec![[1.0, 0.0, 0.0, -1.0], [-1.0, 0.0, 0.0, -1.0], [0.0, 1.0, 0.0, -1.0], [0.0, -1.0, 0.0, -1.0], [0.0, 0.0, 1.0, -1.0], [0.0, 0.0, -1.0, -1.0]];
        let faces = hull_faces(&ConvexHull { vertices: vertices.clone(), planes: planes.clone() }).unwrap();
        assert_eq!(faces.len(), 6);
        for face in &faces {
            assert_eq!(face.len(), 4, "{face:?}");
            for corner in face {
                assert!(corner.iter().all(|c| (c.abs() - 1.0).abs() < 1e-5), "{corner:?}");
            }
        }
        // A plane the others cut away has no face; planes that leave the solid open are an error.
        let mut more = planes.clone();
        more.push([1.0, 0.0, 0.0, -5.0]);
        assert_eq!(hull_faces(&ConvexHull { vertices: vertices.clone(), planes: more }).unwrap().len(), 6);
        let open = hull_faces(&ConvexHull { vertices, planes: planes[..5].to_vec() }).unwrap_err();
        assert!(open.contains("does not close"), "{open}");
    }

    /// A sphere's triangles have their corners on it and their flats no more than 1.9 % inside it.
    #[test]
    fn a_spheres_triangles_stay_by_it() {
        let faces = sphere_faces(2.0);
        assert_eq!(faces.len(), SPHERE_FACES);
        let length = |p: [f32; 3]| (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
        let mut deepest = 0f32;
        for f in &faces {
            assert!(f.iter().all(|c| (length(*c) - 2.0).abs() < 1e-4));
            let centre: [f32; 3] = std::array::from_fn(|k| (f[0][k] + f[1][k] + f[2][k]) / 3.0);
            deepest = deepest.max(1.0 - length(centre) / 2.0);
        }
        assert!(deepest > 0.0 && deepest < 0.019, "{deepest}");
    }

    #[test]
    fn a_polygon_is_a_fan_of_triangles() {
        let mut c = Collision::default();
        fan(&mut c, &[[0.0; 3], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]]);
        assert_eq!((c.vertices.len(), c.indices.len()), (4, 6));
    }
}
