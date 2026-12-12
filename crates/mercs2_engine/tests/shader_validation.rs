//! Offline validation of the engine's WGSL shaders — parse + full naga validation, no GPU needed.
//! wgpu only surfaces WGSL errors at pipeline-creation time (runtime, on a real device), so these
//! tests are the headless safety net that keeps the sky/post/geometry shaders from regressing.

use naga::valid::{Capabilities, ValidationFlags, Validator};

fn validate(name: &str, src: &str) {
    let module = match naga::front::wgsl::parse_str(src) {
        Ok(m) => m,
        Err(e) => panic!("{name}: WGSL parse error:\n{}", e.emit_to_string(src)),
    };
    let mut v = Validator::new(ValidationFlags::all(), Capabilities::all());
    if let Err(e) = v.validate(&module) {
        panic!("{name}: WGSL validation error: {e:?}");
    }
}

#[test]
fn sky_shader_valid() {
    // The scene builds the sky module as `haze.wgsl` followed by `sky.wgsl`.
    validate("haze.wgsl + sky.wgsl", concat!(include_str!("../src/haze.wgsl"), include_str!("../src/sky.wgsl")));
}

#[test]
fn post_shader_valid() {
    validate("post.wgsl", include_str!("../src/post.wgsl"));
}

#[test]
fn geometry_shader_valid() {
    // The scene builds the geometry module as `haze.wgsl` followed by `shader.wgsl`.
    validate(
        "haze.wgsl + lighting.wgsl + shader.wgsl",
        concat!(include_str!("../src/haze.wgsl"), include_str!("../src/lighting.wgsl"), include_str!("../src/shader.wgsl")),
    );
}

#[test]
fn loading_shader_valid() {
    validate("loading.wgsl", include_str!("../src/loading.wgsl"));
}

#[test]
fn shadow_shader_valid() {
    validate("shadow.wgsl", include_str!("../src/shadow.wgsl"));
}

#[test]
fn ui_shader_valid() {
    validate("ui.wgsl", include_str!("../src/ui.wgsl"));
}

#[test]
fn blob_shader_valid() {
    validate("blob.wgsl", include_str!("../src/blob.wgsl"));
}

/// The post shader declares the fragment programs of `FUN_0074F8D0`'s chain (downsample, blur H/V,
/// combiner, log luminance, exp-avg, adaptive, tone map) sharing one uniform + one 5-texture group.
/// Assert every entry point is present so the pipelines can be built.
#[test]
fn post_shader_has_expected_entry_points() {
    let module = naga::front::wgsl::parse_str(include_str!("../src/post.wgsl")).expect("parse post.wgsl");
    let names: Vec<&str> = module.entry_points.iter().map(|e| e.name.as_str()).collect();
    for want in [
        "vs_main", "fs_down", "fs_down2", "fs_down3", "fs_blur_h", "fs_blur_v", "fs_combine", "fs_log_lum", "fs_exp_avg",
        "fs_adaptive", "fs_tonemap",
    ] {
        assert!(names.contains(&want), "post.wgsl missing entry point {want}; has {names:?}");
    }
}
