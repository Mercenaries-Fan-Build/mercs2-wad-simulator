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
    fn another_kind_or_a_cut_body_is_an_error() {
        assert!(points(&body(4, &[[0.0, 0.0]])).unwrap_err().contains("kind 4"));
        let mut b = body(2, &[[1.0, 2.0], [3.0, 4.0]]);
        b.truncate(b.len() - 1);
        assert!(points(&b).is_err());
        assert!(points(&[2, 0]).is_err());
    }
}
