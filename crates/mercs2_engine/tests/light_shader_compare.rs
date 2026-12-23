//! The port's lighting near lamps against the original's own pixel shaders: see
//! `light_shader_compare/retail.rs`, which holds the cases, the controls and the table of tolerances
//! (`PORT_TOLERANCE`).
//!
//! Game-gated: built by the `retail` feature. The module's name is what `cargo xtask retail-test` selects.
#![cfg(feature = "retail")]

#[path = "light_shader_compare/retail.rs"]
mod retail;
