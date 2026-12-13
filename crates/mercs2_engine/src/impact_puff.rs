//! The puff of a bullet's hit: the object template a decal matrix cell names.
//!
//! The cell's second dword is the name hash of a worldentity template (`FUN_0049CAF0` stores it at the mark record's `+0x1F0`
//! and the template handle `FUN_00672F60` answers at `+0x1F4`); the mark's init (`0x0049B0D6`..`0x0049B254`) spawns that template
//! at the record's frame `+0x1F8` through the spawn worker `FUN_00673070`. A template with a `RedEffectComponent` plays the
//! effect it names (`FUN_00488D70`); each `PhysicalLink` row spawns its child template at the link's offset
//! (`mercs2_formats::physical_link`), so the puff of stone is two effects, the template's and its linked one.

use glam::{Mat3, Quat, Vec3};
use mercs2_formats::hash::pandemic_hash_m2;

use crate::worldutil::TemplateRecords;

/// One effect of a puff: the `RedEffectComponent` of the template or of a linked child.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PuffPart {
    /// `RedEffectComponent.NAME`: the effect asset's name hash.
    pub effect: u32,
    /// `Duration`, seconds: the starter's emission time ([`crate::fx_sim::Starter`]).
    pub duration: f32,
    /// `ParticlesPerMeter`.
    pub per_metre: f32,
    /// Where the part sits in the puff's frame: the sum of the `PhysicalLink` offsets down to it.
    pub offset: Vec3,
    /// How the part is turned in the puff's frame.
    pub rotation: Quat,
}

/// What a matrix cell's particle word starts: the template, and the effects it and its linked children play.
#[derive(Clone, Debug, PartialEq)]
pub struct PuffTemplate {
    /// The template's key (its `Name` record's key).
    pub key: u32,
    pub name: String,
    pub parts: Vec<PuffPart>,
}

/// The deepest `PhysicalLink` chain followed; a template that links deeper (or to itself) is an error naming it.
const MAX_LINK_DEPTH: usize = 8;

/// The template whose `Name` hashes to `word`, with the effects it plays. `None` when no template has that name.
pub fn resolve(word: u32, templates: &TemplateRecords) -> Result<Option<PuffTemplate>, String> {
    let named = |(key, name): &(u32, String)| {
        let hash = match name.strip_prefix("0x").and_then(|h| u32::from_str_radix(h, 16).ok()) {
            Some(h) => h,
            None => pandemic_hash_m2(name),
        };
        (hash == word).then(|| (*key, name.clone()))
    };
    let Some((key, name)) = templates.names.iter().find_map(named) else { return Ok(None) };
    let mut parts = Vec::new();
    collect(key, Vec3::ZERO, Quat::IDENTITY, templates, &mut Vec::new(), &mut parts).map_err(|e| format!("template {name:?} 0x{key:08X}: {e}"))?;
    Ok(Some(PuffTemplate { key, name, parts }))
}

fn collect(key: u32, offset: Vec3, rotation: Quat, templates: &TemplateRecords, chain: &mut Vec<u32>, out: &mut Vec<PuffPart>) -> Result<(), String> {
    if chain.contains(&key) || chain.len() >= MAX_LINK_DEPTH {
        return Err(format!("its PhysicalLink chain {chain:08X?} reaches 0x{key:08X} again or runs deeper than {MAX_LINK_DEPTH}"));
    }
    chain.push(key);
    if let Some(red) = templates.weapons.red_effect.get(&key) {
        out.push(PuffPart { effect: red.effect, duration: red.duration, per_metre: red.particles_per_meter, offset, rotation });
    }
    for link in templates.physical_links.get(&key).map(Vec::as_slice).unwrap_or(&[]) {
        let local = Quat::from_xyzw(link.quat[0], link.quat[1], link.quat[2], link.quat[3]).normalize();
        collect(link.child, offset + rotation * Vec3::from(link.pos), rotation * local, templates, chain, out)?;
    }
    chain.pop();
    Ok(())
}

/// The frame the mark's spawner hands `FUN_0049CAF0` (`0x0049723x`..`0x0049741F`): the hit position, and a rotation whose
/// second axis is the surface normal. The first axis is the first of `n x Y`, `n x X`, `n x Z` longer than 0.001 (squared),
/// normalised; the third is first x normal (`FUN_00477C60` lays the three and the position as the rows of a matrix,
/// `FUN_008231D0` makes the quaternion).
pub fn hit_frame(position: Vec3, normal: Vec3) -> (Vec3, Quat) {
    const EPSILON_SQ: f32 = 0.001;
    let n = normal;
    let t = [Vec3::new(-n.z, 0.0, n.x), Vec3::new(0.0, n.z, -n.y), Vec3::new(n.y, -n.x, 0.0)]
        .into_iter()
        .find(|t| t.length_squared() > EPSILON_SQ)
        .unwrap_or(Vec3::new(n.y, -n.x, 0.0));
    let x = t.normalize_or_zero();
    let z = x.cross(n);
    (position, Quat::from_mat3(&Mat3::from_cols(x, n, z)).normalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The frame's second axis is the normal, and the three are orthonormal and right-handed, for a wall, a floor, a slope
    /// and the axes the first candidate of the first axis fails on.
    #[test]
    fn the_hit_frame_turns_the_second_axis_to_the_normal() {
        for n in [Vec3::Y, -Vec3::Y, Vec3::X, Vec3::Z, Vec3::new(0.3, 0.8, -0.5).normalize(), Vec3::new(0.0, 0.0, -1.0)] {
            let (p, q) = hit_frame(Vec3::new(1.0, 2.0, 3.0), n);
            assert_eq!(p, Vec3::new(1.0, 2.0, 3.0));
            assert!((q * Vec3::Y - n).length() < 1e-5, "Y -> normal for {n:?}: {:?}", q * Vec3::Y);
            assert!((q * Vec3::X).dot(q * Vec3::Y).abs() < 1e-5 && (q * Vec3::X).length() > 0.999);
            assert!(((q * Vec3::X).cross(q * Vec3::Y) - q * Vec3::Z).length() < 1e-5, "right-handed for {n:?}");
        }
    }

    /// A floor (normal +Y): the first candidate `(-n.z, 0, n.x)` is zero, the second `(0, n.z, -n.y)` is the first axis.
    #[test]
    fn a_floor_takes_the_second_candidate_axis() {
        let (_, q) = hit_frame(Vec3::ZERO, Vec3::Y);
        assert!(((q * Vec3::X) - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-5);
    }

    /// Game-gated: the shipped templates the matrix names. The stone puff is the template's effect and its linked
    /// concrete point's (`we-template global_particle_impact_bullet_stone`: `RedEffectComponent 4D131C6E`, `PhysicalLink
    /// 8000A953` whose own is `F31B6592`); dirt has one effect and no link; a word naming no template resolves to none.
    #[cfg(feature = "retail")]
    #[test]
    fn the_shipped_stone_puff_is_two_effects_and_dirt_one() {
        let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
        let mut assets = crate::asset::AssetSource::open(&path, &[]).expect("mount vz.wad");
        let templates = TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
        let stone = resolve(pandemic_hash_m2("global_particle_impact_bullet_stone"), &templates).unwrap_or_else(|e| panic!("{e}")).expect("the stone template");
        assert_eq!(stone.parts.iter().map(|p| p.effect).collect::<Vec<_>>(), [0x4D13_1C6E, 0xF31B_6592]);
        assert!(stone.parts.iter().all(|p| p.duration == 10.0 && p.offset == Vec3::ZERO && p.rotation.abs_diff_eq(Quat::IDENTITY, 1e-6)));
        let dirt = resolve(pandemic_hash_m2("global_particle_impact_bullet_dirt"), &templates).unwrap_or_else(|e| panic!("{e}")).expect("the dirt template");
        assert_eq!(dirt.parts.iter().map(|p| p.effect).collect::<Vec<_>>(), [0x5EEB_2E58]);
        assert_eq!(resolve(0x1234_5678, &templates), Ok(None));
        println!("retail puff: stone {:?}, dirt {:?}", stone.parts, dirt.parts);
    }
}
