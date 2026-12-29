//! The order gaps: between two known matches that agree in order, the unmatched functions of each
//! build between them, lined up in order when both gaps hold the same number of functions.

use super::judge::Known;

/// The unmatched functions of one gap between two agreeing known matches, and the unmatched
/// functions nearest outside its bounds (in each build).
pub struct Gap {
    pub pc: Vec<u32>,
    pub x: Vec<u32>,
    pub pc_beside: (Option<u32>, Option<u32>),
    pub x_beside: (Option<u32>, Option<u32>),
}

/// The gaps of one state of the known set, and what lined up.
pub struct Gaps {
    pub gaps: Vec<Gap>,
    /// `(pc, x, gap index)`, one per lined-up function.
    pub proposals: Vec<(u32, u32, usize)>,
    /// Gaps of equal, non-zero size.
    pub equal: usize,
    /// Gaps of unequal size: nothing is lined up.
    pub unequal: usize,
    /// Neighbouring known matches that disagree in order.
    pub disagreeing: usize,
    /// Every stretch with an unmatched function in each build, equal size or not: the places the shape
    /// witness looks for pairs ([`super::candidates`]).
    pub stretches: Vec<Gap>,
}

/// The functions of `v` strictly between `lo` and `hi` (`v` ascending).
fn between(v: &[u32], lo: u32, hi: u32) -> &[u32] {
    let start = v.partition_point(|&x| x <= lo);
    let end = v.partition_point(|&x| x < hi).max(start);
    &v[start..end]
}

/// The members of `v` nearest below `lo` and above `hi` (both bounds are known, so not in `v`).
fn beside(v: &[u32], lo: u32, hi: u32) -> (Option<u32>, Option<u32>) {
    let before = v.partition_point(|&x| x < lo);
    let after = v.partition_point(|&x| x <= hi);
    (before.checked_sub(1).map(|i| v[i]), v.get(after).copied())
}

/// The gaps of `known` over the unmatched functions of the two builds (`pc_free`, `x_free` ascending).
pub fn gaps(known: &Known, pc_free: &[u32], x_free: &[u32]) -> Gaps {
    let mut out = Gaps { gaps: Vec::new(), proposals: Vec::new(), equal: 0, unequal: 0, disagreeing: 0, stretches: Vec::new() };
    for w in known.pairs.windows(2) {
        let ((a1, b1), (a2, b2)) = (w[0], w[1]);
        if b1 >= b2 {
            out.disagreeing += 1;
            continue;
        }
        let pa = between(pc_free, a1, a2);
        let xb = between(x_free, b1, b2);
        if !pa.is_empty() && !xb.is_empty() {
            out.stretches.push(Gap {
                pc: pa.to_vec(),
                x: xb.to_vec(),
                pc_beside: beside(pc_free, a1, a2),
                x_beside: beside(x_free, b1, b2),
            });
        }
        if pa.len() != xb.len() {
            out.unequal += 1;
            continue;
        }
        if pa.is_empty() {
            continue;
        }
        out.equal += 1;
        let index = out.gaps.len();
        out.gaps.push(Gap {
            pc: pa.to_vec(),
            x: xb.to_vec(),
            pc_beside: beside(pc_free, a1, a2),
            x_beside: beside(x_free, b1, b2),
        });
        out.proposals.extend(pa.iter().zip(xb.iter()).map(|(&a, &b)| (a, b, index)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_gaps_line_up_in_order_and_unequal_ones_propose_nothing() {
        let pc_free: Vec<u32> = (1..=20).filter(|v| ![1, 4, 9].contains(v)).collect();
        let x_free: Vec<u32> = (10..=30).filter(|v| ![10, 13, 14].contains(v)).collect();
        let known = Known::new(vec![(1, 10), (4, 13), (9, 14)]);
        let g = gaps(&known, &pc_free, &x_free);
        let lined: Vec<(u32, u32)> = g.proposals.iter().map(|&(a, b, _)| (a, b)).collect();
        assert_eq!(lined, vec![(2, 11), (3, 12)]);
        assert_eq!((g.equal, g.unequal, g.disagreeing), (1, 1, 0));
    }

    #[test]
    fn the_nearest_unmatched_functions_beside_a_gap_are_recorded() {
        let pc_free = vec![2, 5, 8];
        let x_free = vec![9, 11, 15];
        let known = Known::new(vec![(1, 10), (3, 12)]);
        let g = gaps(&known, &pc_free, &x_free);
        assert_eq!(g.gaps.len(), 1);
        assert_eq!(g.gaps[0].pc_beside, (None, Some(5)));
        assert_eq!(g.gaps[0].x_beside, (Some(9), Some(15)));
    }
}
