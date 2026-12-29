//! The shape of a function as a vector: each feature of its counts ([`super::offsets`]) weighted by
//! `(1 + ln n) * ln(N / df)` (n its count in the function, df the number of functions holding it, N the
//! number of functions of both builds), normalised to length 1, so that a cosine is a dot product.
//! The weights are a log-count (a function that reads an offset ten times weighs little more than one that
//! reads it twice) times the inverse document frequency (a feature every function holds weighs nothing). N and
//! df run over the functions of both builds together.

use std::collections::{BTreeMap, HashMap};

use super::offsets::{Counts, Feature, Source};
use super::reading::Function;

/// A function's weighted features, sorted by feature, with how many distinct offsets it has.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shape {
    pub weights: Vec<(Feature, f32)>,
    pub offsets: usize,
}

impl Shape {
    pub fn is_empty(&self) -> bool {
        self.weights.is_empty()
    }
}

/// The cosine of two shapes: their dot product, since both have length 1 (0 when either is empty).
pub fn cosine(a: &Shape, b: &Shape) -> f32 {
    let (mut i, mut j, mut dot) = (0, 0, 0.0f32);
    while i < a.weights.len() && j < b.weights.len() {
        let (fa, wa) = a.weights[i];
        let (fb, wb) = b.weights[j];
        match fa.cmp(&fb) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                dot += wa * wb;
                i += 1;
                j += 1;
            }
        }
    }
    dot
}

/// The shapes of every function of every list, weighted together under `source`. The result has one
/// vector per input function, in input order.
pub fn weigh(source: Source, lists: &[Vec<&Counts>]) -> Vec<Vec<Shape>> {
    let total: usize = lists.iter().map(|l| l.len()).sum();
    let mut df: HashMap<Feature, u32> = HashMap::new();
    for counts in lists.iter().flatten() {
        for f in counts.of(source).keys() {
            *df.entry(*f).or_insert(0) += 1;
        }
    }
    lists
        .iter()
        .map(|list| list.iter().map(|c| shape_of(c.of(source), total, &df)).collect())
        .collect()
}

/// Set every function's shape under `source`, the builds weighted together (`builds` are the two builds'
/// functions, each read by [`super::reading::parse_export`]).
pub fn attach(source: Source, builds: &mut [&mut [Function]]) {
    let shapes = {
        let lists: Vec<Vec<&Counts>> = builds.iter().map(|b| b.iter().map(|f| &f.counts).collect()).collect();
        weigh(source, &lists)
    };
    for (build, list) in builds.iter_mut().zip(shapes) {
        for (function, shape) in build.iter_mut().zip(list) {
            function.shape = shape;
        }
    }
}

fn shape_of(counts: &BTreeMap<Feature, u32>, total: usize, df: &HashMap<Feature, u32>) -> Shape {
    let mut weights: Vec<(Feature, f32)> = counts
        .iter()
        .map(|(f, n)| {
            let idf = (total as f32 / df[f] as f32).ln();
            (*f, (1.0 + (*n as f32).ln()) * idf)
        })
        .filter(|(_, w)| *w > 0.0)
        .collect();
    let length = weights.iter().map(|(_, w)| w * w).sum::<f32>().sqrt();
    if length > 0.0 {
        weights.iter_mut().for_each(|(_, w)| *w /= length);
    } else {
        weights.clear();
    }
    let offsets = counts.keys().filter(|f| matches!(f, Feature::Offset(_))).count();
    Shape { weights, offsets }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(features: &[(Feature, u32)]) -> Counts {
        let map: BTreeMap<Feature, u32> = features.iter().copied().collect();
        Counts { typed: map.clone(), rough: map }
    }

    #[test]
    fn a_function_with_the_same_features_as_another_has_cosine_one() {
        let a = counts(&[(Feature::Offset(8), 2), (Feature::Offset(0x14), 1), (Feature::Number(7), 1)]);
        let b = counts(&[(Feature::Offset(8), 2), (Feature::Offset(0x14), 1), (Feature::Number(7), 1)]);
        let c = counts(&[(Feature::Offset(0x99), 1)]);
        let s = weigh(Source::Typed, &[vec![&a, &c], vec![&b]]);
        assert!((cosine(&s[0][0], &s[1][0]) - 1.0).abs() < 1e-5);
        assert_eq!(cosine(&s[0][1], &s[1][0]), 0.0, "no shared feature");
    }

    #[test]
    fn a_feature_held_by_every_function_has_no_weight() {
        let a = counts(&[(Feature::Number(1), 1), (Feature::Offset(4), 1)]);
        let b = counts(&[(Feature::Number(1), 1)]);
        let s = weigh(Source::Typed, &[vec![&a], vec![&b]]);
        assert_eq!(s[0][0].weights.len(), 1, "the number 1 is in both functions, so its idf is zero");
        assert_eq!(s[0][0].offsets, 1);
    }
}
