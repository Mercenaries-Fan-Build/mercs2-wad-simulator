//! Ground cover: the grass, weeds and small plants of one terrain cell.
//!
//! A ground cover pack (`scrub`, `mercs2_formats::scrub`) holds a few **tufts**, each a small mesh
//! with one material, and the places every tuft stands: thousands of instances, grouped into patches
//! the game culls. The game draws a tuft once per instance, with the instance's matrix.
//!
//! [`Scrub`] hands a pack over as that: the tufts as the sections of one mesh, and one finished
//! matrix per instance. Some tufts are drawn by a shader that stands them straight up from their base
//! on a slope (`*_ShearVertically`); that shear is in the instance's matrix here, so a caller draws
//! every tuft the same way.

use crate::data::{Game, Mesh};
use crate::space;
use mercs2_engine::mesh::{self, ScrubInstance};

/// How one tuft is drawn.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tuft {
    /// The view depth, in Unreal units, up to which the tuft is drawn whole. Past it the tuft's alpha
    /// falls in a straight line to 0 at `gone_at`: the game's `(gone_at − depth) / (cull − gone_at)`,
    /// which is 1 at `2 · gone_at − cull`.
    pub whole_to: f32,
    /// The view depth at which the tuft's alpha reaches 0.
    pub gone_at: f32,
    /// 1 when the tuft's material is alpha-tested: the fade then shrinks what passes the test. 0 when
    /// it is blended as it fades.
    pub cutout: u8,
    /// 1 when the game stands the tuft straight up on a slope. The instances' matrices already do.
    pub sheared: u8,
}

/// A run of one tuft's instances.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    /// The tuft: a section of [`Scrub::mesh`] and an entry of [`Scrub::tufts`].
    pub tuft: u32,
    /// Into [`Scrub::instances`].
    pub first: u32,
    pub count: u32,
}

/// A ground cover pack.
#[derive(Debug)]
pub struct Scrub {
    /// One section per tuft, in the tuft's own space.
    pub mesh: Mesh,
    /// One per section of [`Scrub::mesh`].
    pub tufts: Vec<Tuft>,
    /// One matrix per instance, taking a tuft's vertex to the cell's space (the placing entity gives
    /// the cell's place): 4×4 row-major for row vectors, in the layout of [`crate::data::Bone::bind`].
    pub instances: Vec<[f32; 16]>,
    /// Which instances draw which tuft, patch by patch.
    pub runs: Vec<Run>,
}

/// One instance's matrix as the game's vertex shader applies it (`vs_scrub`): a point `p` goes to
/// `R·p + t + shear · (up · R·p)`, `up` being `R`'s normalised second column. That is the linear map
/// `(I + shear·upᵀ)·R`, handed over for row vectors in Unreal's space.
///
/// Some instances ship with nothing but a place: `R` is all zeros (29 of retail's packs hold some).
/// Every vertex of such a tuft lands on that one point, so the game draws nothing for it; its matrix
/// here is the same, a place with no size, and the shear, which has no axis to act along, is left out.
fn instance(i: &ScrubInstance) -> [f32; 16] {
    let r = |row: usize, col: usize| i.rows[row][col];
    if (0..3).all(|row| (0..3).all(|col| r(row, col) == 0.0)) {
        let mut game = [[0.0f32; 4]; 4];
        game[3] = [r(0, 3), r(1, 3), r(2, 3), 1.0];
        return space::transform(game);
    }
    let up = {
        let y = [r(0, 1), r(1, 1), r(2, 1)];
        let len = (y[0] * y[0] + y[1] * y[1] + y[2] * y[2]).sqrt();
        y.map(|c| c / len)
    };
    // (up · R)[col]: what `up · R·p` takes from each component of p.
    let along: [f32; 3] = std::array::from_fn(|col| up[0] * r(0, col) + up[1] * r(1, col) + up[2] * r(2, col));
    let mut game = [[0.0f32; 4]; 4];
    // The row-vector matrix is the transpose of the column-vector one: its row `col` is the image of
    // the tuft's axis `col`.
    for (col, image) in game.iter_mut().take(3).enumerate() {
        for (row, value) in image.iter_mut().take(3).enumerate() {
            *value = r(row, col) + i.shear[row] * along[col];
        }
    }
    game[3] = [r(0, 3), r(1, 3), r(2, 3), 1.0];
    space::transform(game)
}

impl Game {
    /// Whether the level archive ships a ground cover pack under this hash. A placed entity can name
    /// one it does not ship, and the game then draws nothing for it.
    pub fn has_scrub(&self, hash: u32) -> bool {
        mercs2_engine::wad::has_scrub(self.assets.base(), hash)
    }

    /// A ground cover pack by its `scrub` hash ([`crate::data::Placement::scrub`]). A pack that holds
    /// nothing gives no tuft and no instance.
    pub fn scrub(&mut self, hash: u32) -> Result<Scrub, String> {
        let what = |e: String| format!("scrub 0x{hash:08X}: {e}");
        let container = mercs2_engine::wad::extract_container_typed(self.assets.base_mut(), hash, mercs2_formats::scrub::TYPE_HASH).map_err(what)?;
        let g = mesh::build_scrub(&container).map_err(what)?;
        let mut tufts = Vec::with_capacity(g.draws.len());
        for (n, d) in g.draws.iter().enumerate() {
            let depths = d.scrub.ok_or_else(|| what(format!("tuft {n} has no fade depths")))?;
            // The fade divides by the depth between them; a depth that is not a number has no order.
            if depths.cull.partial_cmp(&depths.alpha_zero) != Some(std::cmp::Ordering::Greater) {
                return Err(what(format!("tuft {n} fades to 0 at {} m and is culled at {} m", depths.alpha_zero, depths.cull)));
            }
            tufts.push(Tuft {
                whole_to: space::length(2.0 * depths.alpha_zero - depths.cull),
                gone_at: space::length(depths.alpha_zero),
                cutout: u8::from(depths.cutout),
                sheared: 0,
            });
        }
        let mut runs = Vec::new();
        for patch in &g.patches {
            for r in &patch.ranges {
                let tuft = tufts.get_mut(r.mesh as usize).ok_or_else(|| what(format!("a patch draws tuft {} of {}", r.mesh, g.draws.len())))?;
                let of = g.instances.get(r.first_instance as usize..(r.first_instance + r.instance_count) as usize).ok_or_else(|| what("a patch's instances run past the pack's".into()))?;
                tuft.sheared |= u8::from(of.iter().any(|i| i.shear != [0.0; 4]));
                runs.push(Run { tuft: r.mesh, first: r.first_instance, count: r.instance_count });
            }
        }
        let mesh = crate::data::tuft_mesh(&g.verts, &g.indices, &g.draws, &self.samplers).map_err(what)?;
        let instances: Vec<[f32; 16]> = g.instances.iter().map(instance).collect();
        if let Some(at) = instances.iter().position(|m| m.iter().any(|v| !v.is_finite())) {
            return Err(what(format!("instance {at} of {} has no finite matrix: rows {:?}, shear {:?}", instances.len(), g.instances[at].rows, g.instances[at].shear)));
        }
        Ok(Scrub { mesh, tufts, instances, runs })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The converted matrix carries a converted point where the game's shader puts it.
    #[test]
    fn an_instance_matrix_is_the_shaders_transform() {
        // A tuft leaning on a slope: R rotates about Z by 0.3 rad and scales, t moves it.
        let (c, s) = (0.3f32.cos(), 0.3f32.sin());
        let rows = [[1.5 * c, -1.2 * s, 0.0, 10.0], [1.5 * s, 1.2 * c, 0.0, -4.0], [0.0, 0.0, 0.8, 7.0]];
        let up = [-s, c, 0.0];
        for shear in [[0.0f32; 4], [-up[0], 1.0 / up[1] - up[1], -up[2], 0.0]] {
            let m = instance(&ScrubInstance { rows, shear });
            for p in [[0.2f32, 0.9, -0.4], [1.0, 0.0, 0.0], [0.0, 2.0, 0.0]] {
                let offset: [f32; 3] = std::array::from_fn(|k| rows[k][0] * p[0] + rows[k][1] * p[1] + rows[k][2] * p[2]);
                let height = up[0] * offset[0] + up[1] * offset[1] + up[2] * offset[2];
                let want = space::position(std::array::from_fn(|k| offset[k] + rows[k][3] + shear[k] * height));
                let u = space::position(p);
                let got: [f32; 3] = std::array::from_fn(|k| u[0] * m[k] + u[1] * m[4 + k] + u[2] * m[8 + k] + m[12 + k]);
                for k in 0..3 {
                    assert!((got[k] - want[k]).abs() < 1e-2, "{got:?} is not {want:?}");
                }
            }
        }
        // An instance of no size is a place and nothing else, whatever its shear would have been.
        let nothing = instance(&ScrubInstance { rows: [[0.0, 0.0, 0.0, 3.0], [0.0, 0.0, 0.0, 4.0], [0.0, 0.0, 0.0, 5.0]], shear: [f32::NAN; 4] });
        assert_eq!(nothing, [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 300.0, 500.0, 400.0, 1.0]);
        // A sheared tuft's up axis is vertical: the game's Y, which is Unreal's Z.
        let m = instance(&ScrubInstance { rows, shear: [-up[0], 1.0 / up[1] - up[1], -up[2], 0.0] });
        // Unreal's Z row is the image of the game's Y axis.
        assert!(m[8].abs() < 1e-4 && m[9].abs() < 1e-4 && m[10] > 0.0, "{:?}", &m[8..11]);
    }
}
