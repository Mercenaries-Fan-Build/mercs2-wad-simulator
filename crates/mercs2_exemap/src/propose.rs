//! Proposed matches between two builds, from three sources of evidence, grown round by round, with the
//! error measured on held-out known matches and checked across builds.
//!
//! **Candidates** ([`candidates`]). A pair of unmatched functions is a candidate when it sits in an order gap
//! (two known matches that agree in order bound the unmatched functions of each build between them, and
//! equal gaps line up in order) or when a string or constant that exactly one function of each build holds
//! names it. The strings and constants come from the hash-sites file of each build ([`items`]).
//!
//! **Supports** ([`judge`]). Each distinct unique string, each distinct unique constant, each telling call
//! through a known pair (the hub cap decides what tells), and the order gap (counted once, never alone). A
//! pair is accepted with two counting supports and no refusal. A function with two candidates that both pass
//! takes neither ([`candidates::resolve`]).
//!
//! **Growing** ([`grow`]). Accepted pairs join the known set; the next round works again; the loop stops at the
//! first round that accepts nothing.
//!
//! **Measuring** ([`measure`]). Hold-outs of known pairs, the table over the hub caps, the full run, the order
//! crossings, and the cross-build check ([`cross`]).
//!
//! **Shape** (round 4). A third witness, [`judge::Kind::Shape`]: the offsets and small numbers of a function's
//! decompiled text ([`offsets`]) weighted into a vector ([`shape`]). Inside a stretch between two known
//! neighbours that agree (equal or not in size), a pair that is each other's best by cosine, with a score and
//! a lead above the floors of [`candidates::ShapeRule`], is a shape candidate. Shape takes the place of the
//! order witness for its pair: one witness, never both.
//!
//! Module layout: `reading` (functions exports), `items` (hash-sites strings and constants), `order` (order gaps
//! and stretches), `offsets` (the offsets and small numbers of the decompiled text), `shape` (weights and
//! cosine), `judge` (witnesses and verdicts), `candidates` (candidates and the one-pair rule), `grow` (rounds),
//! `measure` (hold-outs, tables, the full run), `cross` (the cross-build check).

pub mod candidates;
pub mod cross;
pub mod crosscheck;
pub mod grow;
pub mod items;
pub mod judge;
pub mod measure;
pub mod offsets;
pub mod order;
pub mod reading;
pub mod shape;
pub mod sources;
pub mod witness;

pub use candidates::{candidates, Candidate};
pub use grow::{grow, Grown};
pub use items::{attach, read_items};
pub use judge::Build;
pub use measure::{run, summary_text, Report, Score, DEFAULT_CAP, SEED};
pub use reading::parse_export;
