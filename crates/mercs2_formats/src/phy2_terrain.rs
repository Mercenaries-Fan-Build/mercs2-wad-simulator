//! The `PHY2` collider of a hi-res terrain cell, read and written in the form every retail cell has
//! (`docs/terrain_cell_format.md` §8).
//!
//! One `WpMeshShape16` under one `hkpMoppBvTreeShape`, with **one subpart per surface**: every subpart
//! holds that surface's triangles and indexes the one vertex pool under the one quantization frame. The
//! collision tree keys a triangle `subpart << 24 | its place in the subpart`. The trailing wrapper names
//! the subparts' surfaces, `pandemic_hash_m2` of the `TerrainKeyEnum` names ([`SURFACES`]), and their
//! triangle counts.
//!
//! The wrapper is not a model's. A model's node record names a `HIER` node; a terrain cell's names none.
//! An impact looks the surface of the body it hit up by that node (PC v1.1 `0x006320C1`), and a terrain
//! entity has no model to look in: a cell with a model's node hash crashes there on its first impact.

use std::collections::HashMap;

use crate::havok_write::{write_classnames, write_packfile, DataSection};
use crate::phy2_build::{build_shared_mesh_set, MeshSoup, CONVEX_RADIUS, MESH_CLASSES};

/// `TerrainKeyEnum`: what terrain can be. A collider's surface is `pandemic_hash_m2` of one of these.
pub const SURFACES: [&str; 5] = ["Terrain_rock", "Terrain_dirt", "Terrain_grass", "Terrain_sand", "Terrain_asphalt"];

/// The `u16` after a triangle's three indices. 10 on every triangle of every retail cell; what reads it
/// is not established.
const TRIANGLE_TAG: u16 = 10;

const PREFIX: usize = 48;
/// The wrapper's `AA`, `AA`, `CC` and `EE` records, before the vertex pool.
const WRAPPER_HEAD: usize = 352;
const NONE: u32 = 0xFFFF_FFFF;

fn rd(b: &[u8], o: usize) -> Result<u32, String> {
    b.get(o..o + 4)
        .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
        .ok_or_else(|| format!("terrain PHY2 ends before byte {}", o + 4))
}

/// The triangles of each distinct surface, as places in `surfaces`: the surfaces in first-seen order.
pub fn by_surface(surfaces: &[u32]) -> Vec<(u32, Vec<usize>)> {
    let mut out: Vec<(u32, Vec<usize>)> = Vec::new();
    for (i, &s) in surfaces.iter().enumerate() {
        match out.iter_mut().find(|g| g.0 == s) {
            Some(g) => g.1.push(i),
            None => out.push((s, vec![i])),
        }
    }
    out
}

/// A terrain cell's collider as its `PHY2` holds it, cell-local.
#[derive(Debug, Clone, PartialEq)]
pub struct Collider {
    pub vertices: Vec<[f32; 3]>,
    /// Vertex triples, subpart by subpart.
    pub triangles: Vec<[u32; 3]>,
    /// Each triangle's surface hash.
    pub surfaces: Vec<u32>,
    /// Each triangle's shape key.
    pub keys: Vec<u32>,
}

impl Collider {
    /// Read a whole `PHY2` body (prefix, packfile, wrapper). Fails when the wrapper's surface table does
    /// not agree with the mesh's subparts.
    pub fn read(body: &[u8]) -> Result<Collider, String> {
        let wrapper = PREFIX + rd(body, 32)? as usize;
        let (mesh, keys) = crate::phy2_moppswap::phy2_mopp_mesh(body, 0)?;
        let table = wrapper + 244;
        let n = rd(body, table + 8)? as usize;
        let (hashes, counts) = (rd(body, table + 4)? as usize, rd(body, table + 12)? as usize);
        let mut surfaces = Vec::with_capacity(keys.len());
        for s in 0..n {
            let (hash, count) = (rd(body, hashes + 4 * s)?, rd(body, counts + 4 * s)?);
            let held = keys.iter().filter(|k| (**k >> 24) as usize == s).count();
            if held != count as usize {
                return Err(format!("terrain PHY2: subpart {s} holds {held} triangles, the wrapper counts {count}"));
            }
            surfaces.extend(std::iter::repeat_n(hash, held));
        }
        if surfaces.len() != keys.len() {
            return Err(format!("terrain PHY2: the wrapper's {n} surfaces cover {} of {} triangles", surfaces.len(), keys.len()));
        }
        let triangles = mesh.indices.iter().map(|t| t.map(u32::from)).collect();
        Ok(Collider { vertices: mesh.vertices, triangles, surfaces, keys })
    }

    /// The surface of the collider's triangle nearest a point, for many points.
    pub fn nearest_surface(&self) -> NearestSurface<'_> {
        let mut grid: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (i, t) in self.triangles.iter().enumerate() {
            let p = t.map(|v| self.vertices[v as usize]);
            let span = |k: usize| {
                let (lo, hi) = p.iter().fold((f32::MAX, f32::MIN), |(l, h), v| (l.min(v[k]), h.max(v[k])));
                (lo / GRID).floor() as i32..=(hi / GRID).floor() as i32
            };
            for x in span(0) {
                for z in span(2) {
                    grid.entry((x, z)).or_default().push(i as u32);
                }
            }
        }
        NearestSurface { collider: self, grid }
    }
}

/// Edge of a [`NearestSurface`] bucket, metres.
const GRID: f32 = 8.0;

/// [`Collider::nearest_surface`].
pub struct NearestSurface<'a> {
    collider: &'a Collider,
    grid: HashMap<(i32, i32), Vec<u32>>,
}

impl NearestSurface<'_> {
    /// The surface of the triangle nearest `p`.
    pub fn at(&self, p: [f32; 3]) -> Result<u32, String> {
        let c = ((p[0] / GRID).floor() as i32, (p[2] / GRID).floor() as i32);
        let mut best: Option<(f32, u32)> = None;
        // A terrain cell is 400 m; a ring past that has nothing left to reach.
        for r in 0..=(1000.0 / GRID) as i32 {
            for x in c.0 - r..=c.0 + r {
                for z in c.1 - r..=c.1 + r {
                    if (x - c.0).abs().max((z - c.1).abs()) != r {
                        continue;
                    }
                    for &i in self.grid.get(&(x, z)).into_iter().flatten() {
                        let t = self.collider.triangles[i as usize].map(|v| self.collider.vertices[v as usize]);
                        let d = distance_sq(p, t);
                        if best.is_none_or(|b| d < b.0) {
                            best = Some((d, self.collider.surfaces[i as usize]));
                        }
                    }
                }
            }
            // Every triangle outside ring r is at least r buckets away.
            if let Some((d, s)) = best {
                if d <= (r as f32 * GRID).powi(2) {
                    return Ok(s);
                }
            }
        }
        best.map(|b| b.1).ok_or_else(|| format!("the collider has no triangle within 1000 m of {p:?}"))
    }
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Squared distance from `p` to a triangle (Ericson, Real-Time Collision Detection §5.1.5).
fn distance_sq(p: [f32; 3], [a, b, c]: [[f32; 3]; 3]) -> f32 {
    let at = |o: [f32; 3], u: [f32; 3], s: f32, v: [f32; 3], t: f32| {
        let q = [0, 1, 2].map(|k| o[k] + u[k] * s + v[k] * t);
        let d = sub(p, q);
        dot(d, d)
    };
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return at(a, ab, 0.0, ac, 0.0);
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return at(b, ab, 0.0, ac, 0.0);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return at(a, ab, d1 / (d1 - d3), ac, 0.0);
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return at(c, ab, 0.0, ac, 0.0);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return at(a, ab, 0.0, ac, d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return at(b, sub(c, b), (d4 - d3) / ((d4 - d3) + (d5 - d6)), ac, 0.0);
    }
    let k = 1.0 / (va + vb + vc);
    at(a, ab, vb * k, ac, vc * k)
}

/// Author a terrain cell's whole `PHY2` body from a cell-local soup and the surface of each of its
/// triangles. The triangles are grouped by surface ([`by_surface`]), so triangle `i` of the soup has the
/// key `group << 24 | its place in the group`.
pub fn build_terrain_phy2(cell_hash: u32, soup: &MeshSoup, surfaces: &[u32]) -> Result<Vec<u8>, String> {
    let (tris, verts) = soup;
    if surfaces.len() != tris.len() {
        return Err(format!("{} surfaces for {} triangles", surfaces.len(), tris.len()));
    }
    let known = SURFACES.map(crate::hash::pandemic_hash_m2);
    if let Some(s) = surfaces.iter().find(|s| !known.contains(s)) {
        return Err(format!("0x{s:08X} is no terrain surface (one of {SURFACES:?})"));
    }
    let groups = by_surface(surfaces);
    let ordered: Vec<[u32; 3]> = groups.iter().flat_map(|g| g.1.iter().map(|&i| tris[i])).collect();
    let keys: Vec<u32> =
        groups.iter().enumerate().flat_map(|(s, g)| (0..g.1.len() as u32).map(move |t| (s as u32) << 24 | t)).collect();
    let set = build_shared_mesh_set(&[(ordered, verts.clone())])?;
    let [mesh] = set.subs.as_slice() else {
        return Err(format!("{} meshes from one soup", set.subs.len()));
    };
    // The tree bounds the triangles the shape holds, whose vertices are the quantized ones.
    let held: Vec<[f32; 3]> =
        set.pool.iter().map(|q| [0, 1, 2].map(|k| set.min[k] + f32::from(q[k]) * set.scale[k])).collect();
    let (code, info) = crate::mopp::encode_keyed(&mesh.local_tris, &held, &keys);

    let (_, offs) = write_classnames(MESH_CLASSES);
    let class = |name: &str| offs[MESH_CLASSES.iter().position(|c| c.1 == name).expect("a class of MESH_CLASSES")];
    let pad16 = |b: &mut Vec<u8>| b.resize(b.len().next_multiple_of(16), 0);
    let put = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    let putf = |b: &mut [u8], o: usize, v: f32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    let (mut local, mut global) = (Vec::new(), Vec::new());

    // WpArray (32 B) and its one element.
    let mut data = vec![0u8; 48];
    put(&mut data, 12, 1);
    put(&mut data, 16, 0xC000_0001);
    local.push((8, 32));
    // hkpMoppBvTreeShape (64 B, set by its load-time constructor), then hkpMoppCode and its bytes.
    let tree = data.len();
    data.resize(tree + 64, 0);
    global.push((32, 2, tree as u32));
    let mopp = data.len();
    data.resize(mopp + 48, 0);
    for k in 0..3 {
        putf(&mut data, mopp + 16 + 4 * k, info.offset[k]);
    }
    putf(&mut data, mopp + 28, 1.0 / info.scale);
    put(&mut data, mopp + 36, code.len() as u32);
    put(&mut data, mopp + 40, 0xC000_0000 | code.len() as u32);
    put(&mut data, mopp + 44, 1);
    local.push((mopp as u32 + 32, data.len() as u32));
    data.extend_from_slice(&code);
    pad16(&mut data);
    global.push((tree as u32 + 16, 2, mopp as u32));
    // WpMeshShape16: 48 B, then 48 B a subpart, then each subpart's triangles and vertex list.
    let shape = data.len();
    data.resize(shape + 48 + 48 * groups.len(), 0);
    putf(&mut data, shape + 24, CONVEX_RADIUS);
    put(&mut data, shape + 32, groups.len() as u32);
    put(&mut data, shape + 36, 0xC000_0000 | groups.len() as u32);
    local.push((shape as u32 + 28, shape as u32 + 48));
    global.push((tree as u32 + 52, 2, shape as u32));
    let mut first = 0;
    for (s, (_, members)) in groups.iter().enumerate() {
        let part = shape + 48 + 48 * s;
        let mine = &mesh.tris_global[first..first + members.len()];
        first += members.len();
        for k in 0..3 {
            putf(&mut data, part + 4 * k, set.min[k]);
            putf(&mut data, part + 16 + 4 * k, set.scale[k]);
        }
        putf(&mut data, part + 28, 1.0);
        put(&mut data, part + 36, mine.len() as u32);
        local.push((part as u32 + 32, data.len() as u32));
        for t in mine {
            for v in [t[0], t[1], t[2], TRIANGLE_TAG] {
                data.extend_from_slice(&v.to_le_bytes());
            }
        }
        pad16(&mut data);
        // What `getAabb` bounds the subpart by: every vertex it uses.
        let mut used: Vec<u16> = mine.iter().flatten().copied().collect();
        used.sort_unstable();
        used.dedup();
        put(&mut data, part + 44, used.len() as u32);
        local.push((part as u32 + 40, data.len() as u32));
        for v in used {
            data.extend_from_slice(&v.to_le_bytes());
        }
        pad16(&mut data);
    }
    local.sort_unstable();
    global.sort_unstable();
    let virt = vec![
        (0, 0, class("WpArray")),
        (tree as u32, 0, class("hkpMoppBvTreeShape")),
        (mopp as u32, 0, class("hkpMoppCode")),
        (shape as u32, 0, class("WpMeshShape16")),
    ];
    let packfile = write_packfile(MESH_CLASSES, class("WpArray"), &DataSection { body: data, local, global, virt });

    let mut out = Vec::new();
    for w in [0x39, cell_hash, 2, 1, 1, 0, 0, set.pool.len() as u32, packfile.len() as u32, 0, 0, 0] {
        out.extend_from_slice(&u32::to_le_bytes(w));
    }
    out.extend_from_slice(&packfile);
    write_wrapper(&mut out, &set.pool, set.whole_min, set.whole_max, &groups);
    Ok(out)
}

/// The wrapper, whose pointers are body-absolute: two node records, the runtime-box scratch, the mesh
/// record, the vertex pool, then the surface hashes and their triangle counts.
fn write_wrapper(out: &mut Vec<u8>, pool: &[[u16; 3]], lo: [f32; 3], hi: [f32; 3], groups: &[(u32, Vec<usize>)]) {
    let base = out.len();
    let at = |rel: usize| (base + rel) as u32;
    let tail = (WRAPPER_HEAD + 6 * pool.len()).next_multiple_of(4);
    let one = 1.0f32.to_bits();
    let node = |links: [u32; 6]| {
        let mut w = vec![0xAAAA_AAAA, 0, 0, 0, 0, 0, 0, one, 0, 0];
        w.extend(links);
        w.push(0xBBBB_BBBB);
        w
    };
    let mut w = node([at(136), NONE, NONE, NONE, at(68), NONE]);
    w.extend(node([NONE, at(244), NONE, NONE, NONE, NONE]));
    w.push(0xCCCC_CCCC);
    w.extend([f32::MAX.to_bits(); 9]);
    w.extend([0; 4]);
    w.extend([0, one, 0, 0.8f32.to_bits()]);
    w.extend([0; 7]);
    w.extend([7, 0xDDDD_DDDD, 0xEEEE_EEEE, at(tail), groups.len() as u32, at(tail + 4 * groups.len()), 2, 0x27]);
    w.extend(lo.iter().chain(&hi).map(|v| v.to_bits()));
    w.extend([4, 0, 0, 0, 0, pool.len() as u32, 0, at(WRAPPER_HEAD), 0, 0, 0, 0, 0, 0, NONE]);
    debug_assert_eq!(4 * w.len(), WRAPPER_HEAD);
    out.extend(w.iter().flat_map(|v| v.to_le_bytes()));
    out.extend(pool.iter().flatten().flat_map(|v| v.to_le_bytes()));
    out.resize(base + tail, 0);
    out.extend(groups.iter().flat_map(|g| g.0.to_le_bytes()));
    out.extend(groups.iter().flat_map(|g| (g.1.len() as u32).to_le_bytes()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::pandemic_hash_m2 as m2;

    /// A 20 × 20 grid of 10 m quads, gently sloped.
    fn soup() -> MeshSoup {
        let verts = (0..21 * 21).map(|i| ((i % 21) as f32, (i / 21) as f32)).map(|(x, z)| [x * 10.0 - 100.0, 0.02 * x, z * 10.0 - 100.0]).collect();
        let mut tris = Vec::new();
        for z in 0..20u32 {
            for x in 0..20 {
                let a = z * 21 + x;
                tris.push([a, a + 21, a + 1]);
                tris.push([a + 1, a + 21, a + 22]);
            }
        }
        (tris, verts)
    }

    fn stripes(soup: &MeshSoup) -> Vec<u32> {
        (0..soup.0.len()).map(|i| m2(SURFACES[i / 2 % 20 / 7])).collect()
    }

    #[test]
    fn a_collider_of_three_surfaces_reads_back_with_every_triangle_on_its_surface() {
        let soup = soup();
        let surfaces = stripes(&soup);
        let body = build_terrain_phy2(0x1234_5678, &soup, &surfaces).unwrap();
        let c = Collider::read(&body).unwrap();
        let groups = by_surface(&surfaces);
        assert_eq!(groups.len(), 3);
        assert_eq!(c.keys.iter().map(|k| k >> 24).max(), Some(2));
        let order: Vec<usize> = groups.iter().flat_map(|g| g.1.iter().copied()).collect();
        for (t, &i) in order.iter().enumerate() {
            assert_eq!(c.surfaces[t], surfaces[i]);
            for k in 0..3 {
                let (got, want) = (c.vertices[c.triangles[t][k] as usize], soup.1[soup.0[i][k] as usize]);
                assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.01), "triangle {i}: {got:?} is not {want:?}");
            }
        }
    }

    #[test]
    fn the_tree_yields_every_key_once_and_misses_no_triangle() {
        let soup = soup();
        let body = build_terrain_phy2(1, &soup, &stripes(&soup)).unwrap();
        let c = Collider::read(&body).unwrap();
        let mopps = crate::mopp::extract_mopp_with_info(&body);
        let [(code, info)] = &mopps[..] else { panic!("{} codes", mopps.len()) };
        let walk = crate::mopp::decode(code);
        assert!(walk.error.is_none() && walk.consumed == code.len());
        let mut keys = walk.keys;
        keys.sort_unstable();
        assert_eq!(keys, c.keys);
        for (t, key) in c.triangles.iter().zip(&c.keys) {
            let p = t.map(|v| c.vertices[v as usize]);
            let lo = [0, 1, 2].map(|k| p[0][k].min(p[1][k]).min(p[2][k]));
            let hi = [0, 1, 2].map(|k| p[0][k].max(p[1][k]).max(p[2][k]));
            assert!(crate::mopp::query_aabb(code, info, lo, hi).contains(key), "key 0x{key:08X}");
        }
    }

    /// The crash of PC v1.1 `0x006320C1`: a terrain entity has no model, so its collider names no node.
    #[test]
    fn the_wrapper_names_no_node() {
        let soup = soup();
        let body = build_terrain_phy2(1, &soup, &stripes(&soup)).unwrap();
        let w = PREFIX + rd(&body, 32).unwrap() as usize;
        assert_eq!((rd(&body, w + 32).unwrap(), rd(&body, w + 100).unwrap()), (0, 0));
        assert_eq!(rd(&body, w + 236).unwrap(), 7);
    }

    #[test]
    fn a_surface_the_engine_does_not_know_is_refused() {
        let soup = soup();
        let mut s = stripes(&soup);
        s[5] = m2("Terrain_lava");
        assert!(build_terrain_phy2(1, &soup, &s).unwrap_err().contains("no terrain surface"));
        assert!(build_terrain_phy2(1, &soup, &s[1..]).unwrap_err().contains("surfaces for"));
    }

    #[test]
    fn the_nearest_surface_is_the_triangle_under_the_point() {
        let soup = soup();
        let surfaces = stripes(&soup);
        let body = build_terrain_phy2(1, &soup, &surfaces).unwrap();
        let c = Collider::read(&body).unwrap();
        let near = c.nearest_surface();
        for (t, want) in soup.0.iter().zip(&surfaces) {
            let p = t.map(|v| soup.1[v as usize]);
            let mid = [0, 1, 2].map(|k| (p[0][k] + p[1][k] + p[2][k]) / 3.0);
            assert_eq!(near.at([mid[0], mid[1] + 3.0, mid[2]]).unwrap(), *want);
        }
    }
}
