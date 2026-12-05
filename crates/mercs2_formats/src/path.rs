//! The `path` asset (type `0xBCFE6314`, `types::TYPE_HASH_PATH`): an authored polyline a `Path`
//! component names. Its `data` chunk body is `u16 version, u16 1, u32 n, n × vec3` in the entity's local
//! space (`docs/placement_data_format.md` §2.6).
//!
//! The game builds an AI route from it in `FUN_0057D280`, which accepts the asset only when the resident
//! asset's `+0x14` is 2 or 4 (the road lookup's `0x441810` tests the same) and otherwise builds no route.
//! That word is the asset's load state, not the body's first u16: the ctor `0x460BA0` writes 0 and the
//! loader `0x460C50` writes 2 once it has read the `data` chunk (`0x460D07`). [`points`] refusing a body
//! whose first u16 is not 2 or 4 is therefore not that test; which word of the body the loader's reader
//! `0x460EC0` (SecuROM) takes as the version is not read.

/// The version words `FUN_0057D280` accepts.
pub const ACCEPTED_VERSIONS: [u16; 2] = [2, 4];

/// The points of a `path` asset's `data` chunk body, in the entity's local space.
pub fn points(body: &[u8]) -> Result<Vec<[f32; 3]>, String> {
    if body.len() < 8 {
        return Err(format!("a path body of {} bytes (the header is 8)", body.len()));
    }
    let version = u16::from_le_bytes([body[0], body[1]]);
    if !ACCEPTED_VERSIONS.contains(&version) {
        return Err(format!("a path of version {version}: FUN_0057D280 builds routes only from versions 2 and 4"));
    }
    let n = u32::from_le_bytes([body[4], body[5], body[6], body[7]]) as usize;
    if body.len() < 8 + n * 12 {
        return Err(format!("a path of {n} points in {} bytes", body.len()));
    }
    let f = |at: usize| f32::from_le_bytes([body[at], body[at + 1], body[at + 2], body[at + 3]]);
    Ok((0..n).map(|i| [f(8 + i * 12), f(12 + i * 12), f(16 + i * 12)]).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(version: u16, pts: &[[f32; 3]]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&version.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&(pts.len() as u32).to_le_bytes());
        for p in pts {
            for c in p {
                b.extend_from_slice(&c.to_le_bytes());
            }
        }
        b
    }

    #[test]
    fn reads_the_points_of_a_version_2_path() {
        let pts = [[1.0, 2.0, 3.0], [-4.5, 0.0, 9.25]];
        assert_eq!(points(&body(2, &pts)).unwrap(), pts.to_vec());
    }

    #[test]
    fn refuses_a_version_the_game_refuses() {
        assert!(points(&body(3, &[[0.0; 3]])).unwrap_err().contains("version 3"));
    }

    #[test]
    fn refuses_a_short_body() {
        let mut b = body(2, &[[0.0; 3], [1.0; 3]]);
        b.truncate(20);
        assert!(points(&b).is_err());
    }
}
