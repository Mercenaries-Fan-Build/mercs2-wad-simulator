//! A `PHY2` collider's bodies and shapes: what hangs where.
//!
//! A model's `PHY2` chunk is a 48-byte prefix of 12 words, a Havok packfile, and a wrapper. The
//! packfile holds the shapes, listed by its root `WpArray`. The wrapper says where each shape is and
//! what it belongs to, in a tree of 68-byte records:
//!
//! ```text
//! prefix   w2 records   w3 bodies   w4 shapes   w5 constraints   w8 packfile size
//! wrapper  at 48 + w8:  w2 × 68 B records, then w3 × 108 B body blocks, then w4 × 108 B shape
//!          blocks, then w5 × 280 B constraints, then the mesh vertex pools
//!
//! record   +0  AAAAAAAA          +40 body block, or FFFFFFFF
//!          +4  translation x y z +44 shape block, or FFFFFFFF
//!          +16 rotation x y z w  +48 first constraint
//!          +32 HIER node name    +52 parent record
//!          +36 HIER node index   +56 first child, +60 next sibling, +64 BBBBBBBB
//! shape block +100: the shape's place in the WpArray
//! ```
//!
//! A record with a body block is one rigid piece; a record with a shape block is one shape of the
//! piece it descends from. No record has both. A shape's vertices are in its record's own frame: its
//! record's rotation and translation, then each ancestor record's up to the root, take them to the
//! model's space. A record's transform is relative to its parent record.
//!
//! The retail loader is at `0x0248BF10` (pc-v10): it takes the region sizes from the prefix as above,
//! relocates each record's six pointers, and for a record with a shape block indexes the `WpArray`
//! with the block's `+0x64` and writes the record into the shape's user data. Over retail's 1,329
//! placed models with a collider every `WpArray` element hangs from exactly one record, and each
//! body record's composed origin is its HIER node's model position (14,979 of 14,979).

use crate::havok::{self, ConvexHull, MeshShape, RawPackfile};

const PREFIX: usize = 48;
const RECORD: usize = 68;
const BLOCK: usize = 108;
const NONE: u32 = 0xFFFF_FFFF;

/// One record of the wrapper's tree.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    /// Relative to the parent record, in the game's metres.
    pub translation: [f32; 3],
    /// A unit quaternion x, y, z, w: a point `v` goes to `q v q*`.
    pub rotation: [f32; 4],
    /// The HIER node's name hash.
    pub node_hash: u32,
    /// The HIER node's index.
    pub node: u32,
    pub parent: Option<usize>,
    /// The record is a rigid piece.
    pub body: bool,
    /// The record is a shape: its place in [`Collider::shapes`].
    pub shape: Option<usize>,
}

/// A solid shape, in its record's frame.
#[derive(Debug, Clone, PartialEq)]
pub enum Solid {
    /// `hkpConvexVerticesShape`.
    Hull(ConvexHull),
    /// The `WpMeshShape16` under an `hkpMoppBvTreeShape`.
    Mesh(MeshShape),
    /// `hkpBoxShape`: about its own origin.
    Box { half_extents: [f32; 3] },
    /// `hkpSphereShape`: about its own origin.
    Sphere { radius: f32 },
}

/// A decoded collider.
#[derive(Debug, Clone)]
pub struct Collider {
    pub records: Vec<Record>,
    /// The `WpArray`'s shapes, in its order.
    pub shapes: Vec<Solid>,
}

fn u32_at(b: &[u8], at: usize) -> Result<u32, String> {
    b.get(at..at + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or_else(|| format!("a read at {at} is past the chunk's {} bytes", b.len()))
}

fn f32_at(b: &[u8], at: usize) -> Result<f32, String> {
    u32_at(b, at).map(f32::from_bits)
}

impl Collider {
    /// Decode a model's whole `PHY2` chunk body. A record that points outside its region, a shape no
    /// record holds or two hold, and a shape class this does not know are errors.
    pub fn parse(body: &[u8]) -> Result<Collider, String> {
        let word = |n: usize| u32_at(body, n * 4).map(|w| w as usize);
        let (records, bodies, shapes, packfile) = (word(2)?, word(3)?, word(4)?, word(8)?);
        let at_records = PREFIX + packfile;
        let at_bodies = at_records + records * RECORD;
        let at_shapes = at_bodies + bodies * BLOCK;
        let end_shapes = at_shapes + shapes * BLOCK;
        if end_shapes > body.len() {
            return Err(format!("{records} records, {bodies} bodies and {shapes} shapes after a {packfile}-byte packfile end at {end_shapes}, past the chunk's {}", body.len()));
        }
        // A pointer into a region of fixed-size entries, as the entry's index.
        let entry = |pointer: u32, start: usize, size: usize, count: usize, what: &str| -> Result<Option<usize>, String> {
            if pointer == NONE {
                return Ok(None);
            }
            let p = pointer as usize;
            if p < start || (p - start) % size != 0 || (p - start) / size >= count {
                return Err(format!("a {what} pointer 0x{pointer:X} is not one of the {count} at 0x{start:X}"));
            }
            Ok(Some((p - start) / size))
        };
        let solids = wparray_solids(body, shapes)?;
        let mut out = Vec::with_capacity(records);
        let mut held = vec![0usize; shapes];
        for n in 0..records {
            let at = at_records + n * RECORD;
            if u32_at(body, at)? != 0xAAAA_AAAA || u32_at(body, at + 64)? != 0xBBBB_BBBB {
                return Err(format!("record {n} at 0x{at:X} is not framed AAAAAAAA .. BBBBBBBB"));
            }
            let f = |o: usize| f32_at(body, at + o);
            let body_block = entry(u32_at(body, at + 40)?, at_bodies, BLOCK, bodies, "body")?;
            let shape_block = entry(u32_at(body, at + 44)?, at_shapes, BLOCK, shapes, "shape")?;
            if body_block.is_some() && shape_block.is_some() {
                return Err(format!("record {n} is both a body and a shape"));
            }
            let shape = match shape_block {
                Some(block) => {
                    let place = u32_at(body, at_shapes + block * BLOCK + 100)? as usize;
                    *held.get_mut(place).ok_or_else(|| format!("record {n} holds shape {place} of {shapes}"))? += 1;
                    Some(place)
                }
                None => None,
            };
            let rotation = [f(16)?, f(20)?, f(24)?, f(28)?];
            let length = rotation.iter().map(|c| c * c).sum::<f32>().sqrt();
            // A quaternion with no vector part turns nothing whatever its w ([`rotate`]); retail's one
            // record that is not of unit length is such a one (model 0x4E0F5715's root, w = 0.7071).
            let turns = rotation[..3].iter().any(|c| *c != 0.0);
            if !length.is_finite() || (turns && (length - 1.0).abs() > 1e-3) {
                return Err(format!("record {n}'s rotation {rotation:?} is not a unit quaternion"));
            }
            out.push(Record {
                translation: [f(4)?, f(8)?, f(12)?],
                rotation,
                node_hash: u32_at(body, at + 32)?,
                node: u32_at(body, at + 36)?,
                parent: entry(u32_at(body, at + 52)?, at_records, RECORD, records, "parent")?,
                body: body_block.is_some(),
                shape,
            });
        }
        if let Some(place) = held.iter().position(|&n| n != 1) {
            return Err(format!("shape {place} is held by {} records", held[place]));
        }
        // A parent chain ends at a record with no parent.
        for n in 0..out.len() {
            let (mut at, mut steps) = (n, 0);
            while let Some(p) = out[at].parent {
                at = p;
                steps += 1;
                if steps > out.len() {
                    return Err(format!("record {n}'s parents form a loop"));
                }
            }
        }
        Ok(Collider { records: out, shapes: solids })
    }

    /// The rigid piece a record belongs to: the record itself when it is a body, else its nearest
    /// ancestor that is one. `None` for a shape that hangs from no body.
    pub fn body_of(&self, record: usize) -> Option<usize> {
        let mut at = Some(record);
        while let Some(r) = at {
            if self.records[r].body {
                return Some(r);
            }
            at = self.records[r].parent;
        }
        None
    }

    /// A point of a record's frame in the model's space: the record's rotation and translation, then
    /// each ancestor's.
    pub fn to_model(&self, record: usize, point: [f32; 3]) -> [f32; 3] {
        let mut p = point;
        let mut at = Some(record);
        while let Some(r) = at {
            let rec = &self.records[r];
            p = rotate(rec.rotation, p);
            for k in 0..3 {
                p[k] += rec.translation[k];
            }
            at = rec.parent;
        }
        p
    }
}

/// `q v q*` for a unit quaternion x, y, z, w, as the rotation matrix of `q` applies it:
/// `v + 2 u × (u × v + w v)` with `u` the vector part, which leaves `v` alone when `u` is zero.
pub fn rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let (u, w) = ([q[0], q[1], q[2]], q[3]);
    let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    // v + 2 u × (u × v + w v)
    let t = cross(u, v);
    let inner = [t[0] + w * v[0], t[1] + w * v[1], t[2] + w * v[2]];
    let outer = cross(u, inner);
    [v[0] + 2.0 * outer[0], v[1] + 2.0 * outer[1], v[2] + 2.0 * outer[2]]
}

/// The packfile's shapes as its root `WpArray` lists them: `count` elements, each a pointer the
/// global fixups resolve to a shape object.
fn wparray_solids(body: &[u8], count: usize) -> Result<Vec<Solid>, String> {
    let start = body.windows(8).position(|w| w == havok::HAVOK_MAGIC).ok_or("no embedded Havok packfile")?;
    let pk = &body[start..];
    let raw = havok::parse_packfile_raw(pk)?;
    let packfile = havok::parse_packfile(pk)?;
    let (array, _) = raw.vfixups.iter().find(|(_, class)| class == "WpArray").ok_or("the packfile has no WpArray")?;
    let size = u32_at(pk, raw.data_pk + array + 12)? as usize;
    if size != count {
        return Err(format!("the WpArray lists {size} shapes and the prefix counts {count}"));
    }
    if size == 0 {
        return Ok(Vec::new());
    }
    let elements = *raw.lf.get(&(array + 8)).ok_or("the WpArray's element array is not relocated")?;
    let decoded = |source: usize| packfile.sources.iter().position(|&s| s == source).map(|at| &packfile.shapes[at]);
    let class_of = |source: usize| raw.vfixups.iter().find(|(s, _)| *s == source).map(|(_, c)| c.as_str());
    let mut out = Vec::with_capacity(size);
    for n in 0..size {
        let what = |e: String| format!("WpArray element {n}: {e}");
        let source = match raw.gf.get(&(elements + n * 4)) {
            Some(&(2, source)) => source,
            other => return Err(what(format!("its pointer resolves to {other:?}, not an object of the data section"))),
        };
        out.push(match (class_of(source), decoded(source)) {
            (Some("hkpConvexVerticesShape"), Some(havok::Shape::Convex(hull))) => {
                check_hull(pk, &raw, source, hull).map_err(what)?;
                Solid::Hull(hull.clone())
            }
            (Some("hkpBoxShape"), Some(havok::Shape::Box { half_extents })) => Solid::Box { half_extents: *half_extents },
            (Some("hkpSphereShape"), Some(havok::Shape::Sphere { radius })) => Solid::Sphere { radius: *radius },
            (Some("hkpMoppBvTreeShape"), _) => Solid::Mesh(mesh_under(pk, &raw, source).map_err(what)?),
            (class, _) => return Err(what(format!("a shape of class {class:?}, which is not handled"))),
        });
    }
    Ok(out)
}

/// The hull as the lenient reader gave it is the whole hull: its two arrays are relocated and
/// neither count was cut short.
fn check_hull(pk: &[u8], raw: &RawPackfile, source: usize, hull: &ConvexHull) -> Result<(), String> {
    let object = raw.data_pk + source;
    let (vertices, planes) = (u32_at(pk, object + 76)? as usize, u32_at(pk, object + 84)? as usize);
    if !raw.lf.contains_key(&(source + 64)) || !raw.lf.contains_key(&(source + 80)) {
        return Err("a hull whose vertex or plane array is not relocated".into());
    }
    // A hull may store as few as one vertex: its planes bound its solid, and its vertices are that
    // solid drawn in by the convex radius (retail has hulls of 1, 2 and 3 vertices under 6 to 12 planes).
    if hull.vertices.len() != vertices || hull.planes.len() != planes || vertices == 0 || planes < 4 {
        return Err(format!("a hull of {vertices} vertices and {planes} planes decoded as {} and {}", hull.vertices.len(), hull.planes.len()));
    }
    if hull.vertices.iter().flatten().chain(hull.planes.iter().flatten()).any(|c| !c.is_finite()) {
        return Err("a hull with a vertex or plane that is not a number".into());
    }
    Ok(())
}

/// The mesh an `hkpMoppBvTreeShape` holds.
fn mesh_under(pk: &[u8], raw: &RawPackfile, tree: usize) -> Result<MeshShape, String> {
    let shape = match raw.gf.get(&(tree + 52)) {
        Some(&(2, shape)) => shape,
        other => return Err(format!("its tree's child resolves to {other:?}")),
    };
    let class = raw.vfixups.iter().find(|(s, _)| *s == shape).map(|(_, c)| c.as_str());
    if class != Some("WpMeshShape16") {
        return Err(format!("its tree holds {class:?}, not a WpMeshShape16"));
    }
    let mesh = havok::decode_mesh_shape16(pk, raw, shape).ok_or("its WpMeshShape16 does not decode")?;
    if mesh.pool.is_empty() || mesh.subparts.iter().all(|s| s.triangles.is_empty()) {
        return Err("its mesh is empty".into());
    }
    Ok(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quaternion_turns_a_point() {
        // A quarter turn about +Y takes +Z to +X.
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let p = rotate([0.0, h, 0.0, h], [0.0, 0.0, 1.0]);
        assert!((p[0] - 1.0).abs() < 1e-6 && p[1].abs() < 1e-6 && p[2].abs() < 1e-6, "{p:?}");
        assert_eq!(rotate([0.0, 0.0, 0.0, 1.0], [1.0, 2.0, 3.0]), [1.0, 2.0, 3.0]);
    }

    #[test]
    fn a_shape_goes_to_model_space_through_its_ancestors() {
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let record = |translation, rotation, parent| Record { translation, rotation, node_hash: 0, node: 0, parent, body: false, shape: None };
        let c = Collider {
            records: vec![
                record([10.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], None),
                // A quarter turn about +Y, then 5 up, under the root.
                record([0.0, 5.0, 0.0], [0.0, h, 0.0, h], Some(0)),
                record([0.0, 0.0, 2.0], [0.0, 0.0, 0.0, 1.0], Some(1)),
            ],
            shapes: Vec::new(),
        };
        // (0,0,0) in the leaf: +2 Z, turned to +2 X, +5 Y, +10 X.
        let p = c.to_model(2, [0.0; 3]);
        assert!((p[0] - 12.0).abs() < 1e-5 && (p[1] - 5.0).abs() < 1e-5 && p[2].abs() < 1e-5, "{p:?}");
        assert_eq!(c.body_of(2), None);
    }
}
