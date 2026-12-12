//! HDR post-processing chain for the world render path.
//!
//! The scene (sky + geometry) renders into an offscreen **`Rgba16Float` HDR** target instead of the
//! swapchain; this module then runs the post chain of the exe's `FUN_0074F8D0`: the bloom pyramid (four
//! levels at 1/2, 1/4, 1/8 and 1/16 of the screen: `PgDownSampleFP2` / `FP3`, then 0 / 1 / 2 / 4 `PgBlurHFP` +
//! `PgBlurVFP` pairs), the luminance chain (64x64 log luminance, 16x16, 4x4, 1x1, adaptive feedback with
//! the previous 1x1) and `PgBloomCombinerFP`, and presents `PgToneMappingFP` (the `_3l` record 383 of
//! `shader3Low.bin`) to the swapchain.
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/atmosphere_lighting/post_chain_spec.md>
//!
//! Robustness: construction is fallible ([`Post::new`] returns `None`). When it returns `None` the
//! caller keeps rendering the scene straight to the swapchain (no HDR, no post), so the world path
//! degrades to the pre-existing forward render rather than breaking.

use mercs2_formats::atmosphere::{Atmosphere, BloomParams, GradientTable};
use mercs2_formats::hash::pandemic_hash_m2;

/// HDR internal format. `Rgba16Float` is a render-attachment + filterable-sample format on every
/// wgpu backend we target, so highlights above 1.0 survive into the pyramid.
pub const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// The pyramid and combiner targets are `D3DFMT_A16B16G16R16` (0x24, creator `FUN_0074DC90` at
/// `0x74DD2E`, combiner target at `0x74E0A0`). Needs `wgpu::Features::TEXTURE_FORMAT_16BIT_NORM`.
pub const PYRAMID_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Unorm;

/// The luminance chain targets are `D3DFMT_A16B16G16R16F` (0x71).
const LUM_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// Pyramid levels (`cmp edi,4` at `0x74FCA1`).
pub const LEVELS: usize = 4;
/// Viewport divisors per level (`FUN_0074F8D0` locals `[L+0xA0+4k]`).
pub const LEVEL_DIVISOR: [u32; LEVELS] = [2, 4, 8, 16];
/// Blur H+V pairs per level (`[L+0xB0+4k]`, literal immediates).
pub const BLUR_PAIRS: [u32; LEVELS] = [0, 1, 2, 4];
/// Sizes of the luminance chain: 64x64 log luminance, 16x16, 4x4, 1x1 (viewports of packets 54..57).
pub const LUM_SIZES: [u32; 4] = [64, 16, 4, 1];
/// Frame-time clamp of the adaptive step: `[0xBEB468]` (1/120) and `[0xB92B58]` (0.1).
pub const ADAPT_DT_RANGE: (f32, f32) = (1.0 / 120.0, 0.1);

/// Blur scale of level 2 (`f32 [0xBEB46C]`) and level 3 (`[0xDFDDC4]`); level 1 is the post object's
/// BloomBlurRadius (`P+4`) times `[0xB9852C]`. Values read from the new-game packets 37/38, 40..52.
const BLUR_SCALE_L1_FACTOR: f32 = 0.8;
const BLUR_SCALE_L2: f32 = 0.45;
const BLUR_SCALE_L3: f32 = 0.95;

/// Size of pyramid level `k` for a `w` x `h` scene: integer divide by the level's divisor.
pub fn level_size(w: u32, h: u32, k: usize) -> (u32, u32) {
    ((w / LEVEL_DIVISOR[k]).max(1), (h / LEVEL_DIVISOR[k]).max(1))
}

/// `viewport`, c0 of `PgDownSampleFP2` / `FP3`: `(w, h, 1/w, 1/h)` of the target (`0x852532..0x8525A7`).
pub fn viewport_c0((w, h): (u32, u32)) -> [f32; 4] {
    [w as f32, h as f32, 1.0 / w as f32, 1.0 / h as f32]
}

/// c0 of the blur programs for level `k` (1..=3): `{bs/W, bs/H, 1/W, 1/H}` with W,H the level size.
pub fn blur_c0(k: usize, blur_radius: f32, w: u32, h: u32) -> [f32; 4] {
    let bs = match k {
        1 => blur_radius * BLUR_SCALE_L1_FACTOR,
        2 => BLUR_SCALE_L2,
        3 => BLUR_SCALE_L3,
        _ => panic!("pyramid level {k} has no blur pass"),
    };
    let (lw, lh) = level_size(w, h, k);
    [bs / lw as f32, bs / lh as f32, 1.0 / lw as f32, 1.0 / lh as f32]
}

/// `adaptiveParams` (c0 of `PgAdaptiveLuminanceFP`, `0x75003E..0x7500AE`):
/// `(clamp(dt), P+0x10, P+0x14, pow(P+0x10, P+0x14 * clamp(dt)))`.
pub fn adaptive_c0(dt: f32, b: &BloomParams) -> [f32; 4] {
    let dt = dt.clamp(ADAPT_DT_RANGE.0, ADAPT_DT_RANGE.1);
    [dt, b.adaptive_luminance_percent, b.adaptive_luminance_scale, b.adaptive_luminance_percent.powf(b.adaptive_luminance_scale * dt)]
}

/// `minmaxAdaptiveParams` (c1): `(P+0x18, P+0x1C, P+0x20, P+0x24)`.
pub fn adaptive_c1(b: &BloomParams) -> [f32; 4] {
    [b.adaptive_luminance_min, b.adaptive_luminance_max, b.min_key_scale, b.max_key_scale]
}

/// The texture the tone map's grain stage samples (`s2`): the shipped `global_noise`, bound to the
/// tone-map material by `0x84EAB0(hash, 2)` at `0x46BEAF`.
pub fn grain_map_hash() -> u32 {
    pandemic_hash_m2("global_noise")
}

/// Entries of the monochrome lookup (`MonochromeLookup_%d`, 256 x 1, `D3DFMT_A8R8G8B8`).
const MONO_ENTRIES: u32 = 256;

/// `imageParams` (c0 of `PgToneMappingFP`, `0x7502D0..0x750323`): `(P+8, P+0xC, (1 - V) * 0.5 + V * 1.5)`
/// with V the brightness slider as a fraction (`view+0x2BD8`). The fourth lane is not read by the
/// `_3l` program.
pub fn image_params(b: &BloomParams, brightness: f32) -> [f32; 4] {
    [b.amount, b.target_luminance, (1.0 - brightness) * 0.5 + brightness * 1.5, 0.0]
}

/// `filterParams` (c1): `(P+0x28, P+0x2C, P+0x30)`; the fourth lane is not read by the `_3l` program.
/// `grain_scale` is `P+0x30` ([`Atmosphere::grain_scale`]).
pub fn filter_params(b: &BloomParams, grain_scale: f32) -> [f32; 4] {
    [b.contrast_limit, b.contrast_multiplier, grain_scale, 0.0]
}

/// Uniform block shared by all post fragment programs (see post.wgsl `PostU`). 32 bytes.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PostU {
    c0: [f32; 4],
    c1: [f32; 4],
}

// Indices of the per-pass uniform buffers.
const U_NONE: usize = 0; // the passes with no constants (log luminance, combiner)
const U_DOWN: usize = 1; // 1..=4: downsample of pyramid level k
const U_BLUR: usize = 5; // 5..=7: blur of pyramid level k (1..=3) at U_BLUR + k - 1
const U_LUM_DOWN: usize = 8; // 8, 9: 64 -> 16 and 16 -> 4
const U_EXP_AVG: usize = 10; // 4 -> 1
const U_ADAPT: usize = 11;
const U_TONE: usize = 12;
const N_UNIFORMS: usize = 13;

/// The per-pass bind groups. Rebuilt whenever the targets are (re)created, because they capture
/// texture views. `ubinds` are the group-0 uniform binds (stable buffers); the rest are group-1
/// texture binds.
struct Binds {
    ubinds: [wgpu::BindGroup; N_UNIFORMS],
    /// Level 0 reads the scene, level k the previous level's A target.
    down_tex: [wgpu::BindGroup; LEVELS],
    /// Levels 1..=3 at index k-1: A -> B, then B -> A.
    blur_h_tex: [wgpu::BindGroup; LEVELS - 1],
    blur_v_tex: [wgpu::BindGroup; LEVELS - 1],
    /// Pyramid levels 0..3 in sampler order s0..s3 of the combiner is (A0, A1, A2, A3).
    combine_tex: wgpu::BindGroup,
    /// Luminance chain: [scene -> 64, 64 -> 16, 16 -> 4, 4 -> 1].
    lum_tex: [wgpu::BindGroup; 4],
    /// Current 1x1 (s0) and previous 1x1 (s1).
    adapt_tex: wgpu::BindGroup,
    /// Tone map: s0 scene, s1 the previous adaptive result, s2 `global_noise`, s3 the monochrome
    /// lookup, s4 the combiner output. `None` until the grain map is set.
    tone_tex: Option<wgpu::BindGroup>,
}

type Target = (wgpu::Texture, wgpu::TextureView);

struct Targets {
    hdr_tex: wgpu::Texture,
    hdr_view: wgpu::TextureView,
    /// The scene as the opaque draws left it, which the sky pass cross-fades (`FUN_0047F7C0`'s `C()`,
    /// the StretchRect copy of the target).
    scene_copy: wgpu::Texture,
    scene_copy_view: wgpu::TextureView,
    /// `ColorBufferCopy`: the scene as it stands when the pyramid starts (the `C()` copy), which the lamp
    /// flares read as `hdrMapLR`.
    flare_src: wgpu::Texture,
    flare_src_view: wgpu::TextureView,
    size: (u32, u32),
    /// Array `renderer+0x22A0+4k`: the level's downsample target and blur-pair result.
    pyr_a: [Target; LEVELS],
    /// `renderer+0x22B0+4k` for levels 1..=3 at index k-1: the H pass result.
    pyr_b: [Target; LEVELS - 1],
    /// The combiner output at level 0 size.
    combined: Target,
    /// 64x64, 16x16, 4x4 and 1x1 luminance targets.
    lum: [Target; 4],
    /// The adaptive result and the copy of the previous one.
    adapt: Target,
    prev: Target,
}

pub struct Post {
    targets: Targets,
    binds: Binds,

    sampler: wgpu::Sampler,
    postu_bgl: wgpu::BindGroupLayout,
    tex_bgl: wgpu::BindGroupLayout,

    /// `PgDownSampleFP2` (shader index 0xB6, level 0) and `PgDownSampleFP3` (0xB7, levels 1 to 3).
    pipe_down2: wgpu::RenderPipeline,
    pipe_down3: wgpu::RenderPipeline,
    pipe_blur_h: wgpu::RenderPipeline,
    pipe_blur_v: wgpu::RenderPipeline,
    pipe_combine: wgpu::RenderPipeline,
    pipe_log_lum: wgpu::RenderPipeline,
    pipe_down_lum: wgpu::RenderPipeline,
    pipe_exp_avg: wgpu::RenderPipeline,
    pipe_adaptive: wgpu::RenderPipeline,
    pipe_tonemap: wgpu::RenderPipeline,

    uniforms: [wgpu::Buffer; N_UNIFORMS],

    /// `MonochromeLookup_%d`: 256 x 1 `Rgba8Unorm`, texel `(b0, b1, b2, b3)` of the atmosphere's table.
    mono: Target,
    /// The table last written to `mono` (`P+0x38`'s dirty flag, the other way round: a changed table
    /// is the exe's set flag).
    mono_uploaded: std::cell::Cell<Option<GradientTable>>,
    /// `global_noise`, set by [`Post::set_grain_map`].
    grain: Option<wgpu::TextureView>,
    /// The lamp flares ([`crate::flare`]), drawn after the pyramid and before the luminance chain.
    flare: crate::flare::FlarePass,
    /// `radial_flare`, set by [`Post::set_flare_map`].
    flare_map: Option<wgpu::TextureView>,
    /// The flare pass's texture group: the flare map and the scene copy.
    flare_bind: Option<wgpu::BindGroup>,
    /// A flare was asked for with no flare map: logged once.
    flare_map_missing_logged: std::cell::Cell<bool>,
}

fn make_target(
    device: &wgpu::Device,
    w: u32,
    h: u32,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
    label: &str,
) -> Target {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    });
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    (tex, view)
}

fn make_targets(device: &wgpu::Device, w: u32, h: u32) -> Targets {
    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    // COPY_SRC / COPY_DST: the HDR target is copied into `scene_copy` for the sky pass, and the
    // adaptive result into `prev` before it is redrawn.
    let copy_usage = usage | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST;
    let (hdr_tex, hdr_view) = make_target(device, w, h, HDR_FORMAT, copy_usage, "hdr color");
    let (scene_copy, scene_copy_view) = make_target(device, w, h, HDR_FORMAT, copy_usage, "hdr scene copy");
    let (flare_src, flare_src_view) = make_target(device, w, h, HDR_FORMAT, copy_usage, "flare scene copy");
    let pyr_a = std::array::from_fn(|k| {
        let (lw, lh) = level_size(w, h, k);
        make_target(device, lw, lh, PYRAMID_FORMAT, usage, "bloom pyramid a")
    });
    let pyr_b = std::array::from_fn(|i| {
        let (lw, lh) = level_size(w, h, i + 1);
        make_target(device, lw, lh, PYRAMID_FORMAT, usage, "bloom pyramid b")
    });
    let (cw, ch) = level_size(w, h, 0);
    let combined = make_target(device, cw, ch, PYRAMID_FORMAT, usage, "bloom combined");
    let lum = std::array::from_fn(|i| make_target(device, LUM_SIZES[i], LUM_SIZES[i], LUM_FORMAT, usage, "luminance"));
    let adapt = make_target(device, 1, 1, LUM_FORMAT, copy_usage, "adaptive luminance");
    let prev = make_target(device, 1, 1, LUM_FORMAT, copy_usage, "previous luminance");
    Targets { hdr_tex, hdr_view, scene_copy, scene_copy_view, flare_src, flare_src_view, size: (w, h), pyr_a, pyr_b, combined, lum, adapt, prev }
}

fn build_binds(
    device: &wgpu::Device,
    postu_bgl: &wgpu::BindGroupLayout,
    tex_bgl: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    t: &Targets,
    uniforms: &[wgpu::Buffer; N_UNIFORMS],
    mono: &wgpu::TextureView,
    grain: Option<&wgpu::TextureView>,
) -> Binds {
    let u_bind = |buf: &wgpu::Buffer| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("post u bind"),
            layout: postu_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: buf.as_entire_binding() }],
        })
    };
    // The views bound to s0..s4; a pass that reads fewer repeats its last view.
    let tex_bind = |v: [&wgpu::TextureView; 5], label: &str| {
        let mut entries: Vec<wgpu::BindGroupEntry> = v
            .iter()
            .enumerate()
            .map(|(i, view)| wgpu::BindGroupEntry { binding: i as u32, resource: wgpu::BindingResource::TextureView(view) })
            .collect();
        entries.push(wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::Sampler(sampler) });
        device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some(label), layout: tex_bgl, entries: &entries })
    };
    let one = |v: &wgpu::TextureView, label: &str| tex_bind([v, v, v, v, v], label);
    let a = |k: usize| &t.pyr_a[k].1;
    let b = |k: usize| &t.pyr_b[k - 1].1;
    let lum = |i: usize| &t.lum[i].1;
    Binds {
        ubinds: std::array::from_fn(|i| u_bind(&uniforms[i])),
        down_tex: std::array::from_fn(|k| one(if k == 0 { &t.hdr_view } else { a(k - 1) }, "downsample tex bind")),
        blur_h_tex: std::array::from_fn(|i| one(a(i + 1), "blur h tex bind")),
        blur_v_tex: std::array::from_fn(|i| one(b(i + 1), "blur v tex bind")),
        combine_tex: tex_bind([a(0), a(1), a(2), a(3), a(3)], "combine tex bind"),
        lum_tex: std::array::from_fn(|i| one(if i == 0 { &t.hdr_view } else { lum(i - 1) }, "luminance tex bind")),
        adapt_tex: tex_bind([lum(3), &t.prev.1, &t.prev.1, &t.prev.1, &t.prev.1], "adaptive tex bind"),
        tone_tex: grain.map(|g| tex_bind([&t.hdr_view, &t.prev.1, g, mono, &t.combined.1], "tone map tex bind")),
    }
}

impl Post {
    /// Build the HDR target + post chain sized to `(w,h)` presenting to `swap_format`. Returns
    /// `None` if the surface is degenerate so the caller can fall back to direct presentation.
    pub fn new(device: &wgpu::Device, swap_format: wgpu::TextureFormat, w: u32, h: u32) -> Option<Post> {
        if w == 0 || h == 0 {
            return None;
        }
        let targets = make_targets(device, w, h);

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("post sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let postu_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post uniform bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let tex_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post tex bgl"),
            entries: &[
                tex_entry(0),
                tex_entry(1),
                tex_entry(2),
                tex_entry(3),
                tex_entry(4),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let shader = device.create_shader_module(wgpu::include_wgsl!("post.wgsl"));
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("post pipeline layout"),
            bind_group_layouts: &[Some(&postu_bgl), Some(&tex_bgl)],
            immediate_size: 0,
        });
        let make_pipe = |entry: &str, fmt: wgpu::TextureFormat, mask: wgpu::ColorWrites| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: fmt,
                        blend: Some(wgpu::BlendState::REPLACE),
                        write_mask: mask,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let all = wgpu::ColorWrites::ALL;
        let pipe_down2 = make_pipe("fs_down2", PYRAMID_FORMAT, all);
        let pipe_down3 = make_pipe("fs_down3", PYRAMID_FORMAT, all);
        let pipe_blur_h = make_pipe("fs_blur_h", PYRAMID_FORMAT, all);
        let pipe_blur_v = make_pipe("fs_blur_v", PYRAMID_FORMAT, all);
        let pipe_combine = make_pipe("fs_combine", PYRAMID_FORMAT, all);
        let pipe_log_lum = make_pipe("fs_log_lum", LUM_FORMAT, all);
        let pipe_down_lum = make_pipe("fs_down", LUM_FORMAT, all);
        let pipe_exp_avg = make_pipe("fs_exp_avg", LUM_FORMAT, all);
        let pipe_adaptive = make_pipe("fs_adaptive", LUM_FORMAT, all);
        // The tone map writes its luma to oC0.w; the presented frame has no alpha, so the swapchain keeps
        // the pass's cleared alpha of 1.
        let pipe_tonemap = make_pipe("fs_tonemap", swap_format, wgpu::ColorWrites::COLOR);

        let uniforms = std::array::from_fn(|_| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("post uniform"),
                size: std::mem::size_of::<PostU>() as wgpu::BufferAddress,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });

        let mono = make_target(
            device,
            MONO_ENTRIES,
            1,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            "monochrome lookup",
        );
        let binds = build_binds(device, &postu_bgl, &tex_bgl, &sampler, &targets, &uniforms, &mono.1, None);

        Some(Post {
            targets,
            binds,
            sampler,
            postu_bgl,
            tex_bgl,
            pipe_down2,
            pipe_down3,
            pipe_blur_h,
            pipe_blur_v,
            pipe_combine,
            pipe_log_lum,
            pipe_down_lum,
            pipe_exp_avg,
            pipe_adaptive,
            pipe_tonemap,
            uniforms,
            mono,
            mono_uploaded: std::cell::Cell::new(None),
            grain: None,
            flare: crate::flare::FlarePass::new(device, HDR_FORMAT),
            flare_map: None,
            flare_bind: None,
            flare_map_missing_logged: std::cell::Cell::new(false),
        })
    }

    /// Bind `radial_flare` as the flare pass's `flareMap` (s0).
    pub fn set_flare_map(&mut self, device: &wgpu::Device, view: wgpu::TextureView) {
        self.flare_map = Some(view);
        self.rebuild_binds(device);
    }

    /// This frame's flares ([`crate::flare::flare_constants`]); they draw in [`Self::run`].
    pub fn set_flares(&self, queue: &wgpu::Queue, flares: &[crate::flare::FlareConstants]) {
        self.flare.set(queue, flares, self.targets.size);
    }

    /// The size of the HDR target, the screen the flares are placed on.
    pub fn size(&self) -> (u32, u32) {
        self.targets.size
    }

    /// Bind `global_noise` as the tone map's grain texture (`s2`).
    pub fn set_grain_map(&mut self, device: &wgpu::Device, view: wgpu::TextureView) {
        self.grain = Some(view);
        self.rebuild_binds(device);
    }

    /// Whether [`Self::set_grain_map`] has run.
    pub fn has_grain_map(&self) -> bool {
        self.grain.is_some()
    }

    fn rebuild_binds(&mut self, device: &wgpu::Device) {
        self.binds = build_binds(device, &self.postu_bgl, &self.tex_bgl, &self.sampler, &self.targets, &self.uniforms, &self.mono.1, self.grain.as_ref());
        self.flare_bind = self.flare_map.as_ref().map(|m| self.flare.tex_bind(device, m, &self.targets.flare_src_view, &self.sampler));
    }

    /// The HDR view the caller renders the scene (geometry, then the sky pass) into.
    pub fn hdr_view(&self) -> &wgpu::TextureView {
        &self.targets.hdr_view
    }

    /// Copy the HDR target as it stands into the scene copy the sky pass reads.
    pub fn copy_scene(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.copy_texture_to_texture(
            self.targets.hdr_tex.as_image_copy(),
            self.targets.scene_copy.as_image_copy(),
            self.targets.hdr_tex.size(),
        );
    }

    /// The scene copy ([`Self::copy_scene`]).
    pub fn scene_copy_view(&self) -> &wgpu::TextureView {
        &self.targets.scene_copy_view
    }

    /// Recreate the HDR + pyramid targets for a new surface size.
    pub fn resize(&mut self, device: &wgpu::Device, w: u32, h: u32) {
        if w == 0 || h == 0 {
            return;
        }
        self.targets = make_targets(device, w, h);
        self.rebuild_binds(device);
    }

    /// Upload this frame's post parameters from the atmosphere; `dt` is the frame time the adaptive
    /// step clamps to [`ADAPT_DT_RANGE`], `brightness` the options brightness slider as a fraction
    /// (`view+0x2BD8`). The monochrome lookup is written again when the atmosphere's table changed
    /// (`P+0x38`, `0x74EC21..0x74ECEB`).
    pub fn update(&self, queue: &wgpu::Queue, atmo: &Atmosphere, dt: f32, brightness: f32) {
        let b = &atmo.bloom;
        let (w, h) = self.targets.size;
        let write = |slot: usize, c0: [f32; 4], c1: [f32; 4]| {
            let u = PostU { c0, c1 };
            queue.write_buffer(&self.uniforms[slot], 0, bytemuck::bytes_of(&u));
        };
        let none = [0.0; 4];
        write(U_NONE, none, none);
        write(U_TONE, image_params(b, brightness), filter_params(b, atmo.grain_scale));
        if self.mono_uploaded.get() != Some(atmo.monochrome) {
            queue.write_texture(
                self.mono.0.as_image_copy(),
                &atmo.monochrome.0,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * MONO_ENTRIES), rows_per_image: Some(1) },
                wgpu::Extent3d { width: MONO_ENTRIES, height: 1, depth_or_array_layers: 1 },
            );
            self.mono_uploaded.set(Some(atmo.monochrome));
        }
        for k in 0..LEVELS {
            write(U_DOWN + k, viewport_c0(level_size(w, h, k)), none);
        }
        for k in 1..LEVELS {
            write(U_BLUR + k - 1, blur_c0(k, b.blur_radius, w, h), none);
        }
        // Packets 55..57: c0 = (1/64, 1/64), (1/16, 1/16), (1/4, 1/4).
        for i in 0..2 {
            let s = 1.0 / LUM_SIZES[i] as f32;
            write(U_LUM_DOWN + i, [s, s, 0.0, 0.0], none);
        }
        let s = 1.0 / LUM_SIZES[2] as f32;
        write(U_EXP_AVG, [s, s, 0.0, 0.0], none);
        write(U_ADAPT, adaptive_c0(dt, b), adaptive_c1(b));
    }

    /// Run the post chain, presenting into `swap_view`. Assumes the scene has already been rendered
    /// into [`Post::hdr_view`].
    pub fn run(&self, encoder: &mut wgpu::CommandEncoder, swap_view: &wgpu::TextureView) {
        let t = &self.targets;
        let b = &self.binds;
        // The `C()` copy at the start of the pyramid, which the flares read.
        let flares = self.flare.count() > 0;
        if flares {
            encoder.copy_texture_to_texture(t.hdr_tex.as_image_copy(), t.flare_src.as_image_copy(), t.hdr_tex.size());
        }
        for k in 0..LEVELS {
            let pipe = if k == 0 { &self.pipe_down2 } else { &self.pipe_down3 };
            self.blit(encoder, &t.pyr_a[k].1, pipe, &b.ubinds[U_DOWN + k], &b.down_tex[k], "post downsample");
            if k == 0 {
                continue;
            }
            for _ in 0..BLUR_PAIRS[k] {
                self.blit(encoder, &t.pyr_b[k - 1].1, &self.pipe_blur_h, &b.ubinds[U_BLUR + k - 1], &b.blur_h_tex[k - 1], "post blur h");
                self.blit(encoder, &t.pyr_a[k].1, &self.pipe_blur_v, &b.ubinds[U_BLUR + k - 1], &b.blur_v_tex[k - 1], "post blur v");
            }
        }
        // The lamp flares, after the pyramid and before the luminance chain (`FUN_0074EDD0` called at `0x74FD01`).
        if flares {
            match &self.flare_bind {
                Some(bind) => self.flare.draw(encoder, &t.hdr_view, bind),
                None => {
                    if !self.flare_map_missing_logged.replace(true) {
                        eprintln!("[flare] {} flares to draw but radial_flare was never set: none is drawn", self.flare.count());
                    }
                }
            }
        }
        // Packets 54..58: log luminance, 16x16, 4x4, 1x1, then the previous result is copied and the
        // adaptive step redraws the 1x1.
        self.blit(encoder, &t.lum[0].1, &self.pipe_log_lum, &b.ubinds[U_NONE], &b.lum_tex[0], "post log luminance");
        self.blit(encoder, &t.lum[1].1, &self.pipe_down_lum, &b.ubinds[U_LUM_DOWN], &b.lum_tex[1], "post luminance 16");
        self.blit(encoder, &t.lum[2].1, &self.pipe_down_lum, &b.ubinds[U_LUM_DOWN + 1], &b.lum_tex[2], "post luminance 4");
        self.blit(encoder, &t.lum[3].1, &self.pipe_exp_avg, &b.ubinds[U_EXP_AVG], &b.lum_tex[3], "post luminance 1");
        encoder.copy_texture_to_texture(t.adapt.0.as_image_copy(), t.prev.0.as_image_copy(), t.adapt.0.size());
        self.blit(encoder, &t.adapt.1, &self.pipe_adaptive, &b.ubinds[U_ADAPT], &b.adapt_tex, "post adaptive luminance");
        self.blit(encoder, &t.combined.1, &self.pipe_combine, &b.ubinds[U_NONE], &b.combine_tex, "post bloom combiner");
        let tone = b.tone_tex.as_ref().expect("post: the tone map's grain map (global_noise) was never set");
        self.blit(encoder, swap_view, &self.pipe_tonemap, &b.ubinds[U_TONE], tone, "post tone map");
    }

    fn blit(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        pipe: &wgpu::RenderPipeline,
        u_bind: &wgpu::BindGroup,
        tex_bind: &wgpu::BindGroup,
        label: &str,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipe);
        pass.set_bind_group(0, u_bind, &[]);
        pass.set_bind_group(1, tex_bind, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GATE: &str = include_str!("../gate_data/n13_atmosphere/C_pyramid.tsv");
    const LN2: f32 = std::f32::consts::LN_2;

    /// `PgBlurHFP` / `PgBlurVFP` / `PgBloomCombinerFP` texel decode (`c1.w`, `c2.x..w`, `c1.z`).
    fn decode(v: f32) -> f32 {
        let lo = v.max(0.0).min(0.375) * 2.666_666_7;
        let hi = ((v - 0.375).max(0.0).min(0.625) * 255.0).powf(1.85);
        lo + hi
    }

    /// Encode of a value (`c3.z`, `c3.w`, `c4.x`, `c1.z`).
    fn encode(s: f32) -> f32 {
        let hi = (s - 1.0).max(0.0).min(11957.0).powf(0.540_540_5) * 0.003_921_569;
        s.clamp(0.0, 1.0) * 0.375 + hi
    }

    const WEIGHTS: [f32; 5] = [0.24, 0.15, 0.10, 0.08, 0.05];

    /// `taps[k + 4]` rgb -> rgb, the blur shader's arithmetic.
    fn blur(taps: &[[f32; 3]]) -> [f32; 3] {
        let mut out = [0.0; 3];
        for c in 0..3 {
            let s: f32 = (0..9).map(|i| decode(taps[i][c]) * WEIGHTS[(i as i32 - 4).unsigned_abs() as usize]).sum();
            out[c] = encode(s);
        }
        out
    }

    fn down(taps: &[[f32; 4]]) -> [f32; 4] {
        let mut out = [0.0; 4];
        for c in 0..4 {
            out[c] = taps.iter().map(|t| t[c]).sum::<f32>() * 0.0625;
        }
        out
    }

    fn down2(taps: &[[f32; 4]]) -> [f32; 4] {
        std::array::from_fn(|c| encode((taps.iter().map(|t| t[c]).sum::<f32>() * 0.25).powf(2.5)))
    }

    fn down3(taps: &[[f32; 4]]) -> [f32; 4] {
        std::array::from_fn(|c| encode(taps.iter().map(|t| decode(t[c])).sum::<f32>() * 0.25))
    }

    fn log_lum(c: [f32; 4]) -> [f32; 4] {
        let l = c[0] * 0.299 + c[1] * 0.587 + c[2] * 0.114;
        [(l + 0.001).log2() * LN2, (l.log2() * 2.5).exp2(), 0.0, 0.0]
    }

    fn exp_avg(taps: &[[f32; 4]]) -> [f32; 4] {
        let sx: f32 = taps.iter().map(|t| t[0]).sum();
        let sy: f32 = taps.iter().map(|t| t[1]).sum();
        [(sx * 0.090_168_44).exp2(), ((sy * 0.0625).log2() * 0.4).exp2(), 0.0, 0.0]
    }

    fn adaptive(c0: [f32; 4], c1: [f32; 4], cur: [f32; 4], prev: [f32; 4]) -> [f32; 4] {
        let lum = c1[1].min((cur[0] + 0.1 * (cur[1] - cur[0])).max(c1[0]));
        let t = (lum.log2() * LN2 - c1[0].log2() * LN2) / (c1[1].log2() * LN2 - c1[0].log2() * LN2);
        let key = t * (c1[3] - c1[2]) + c1[2];
        let p = prev[0] + 0.1 * (prev[1] - prev[0]);
        [((lum * key - p) * (1.0 - c0[3]) + p).clamp(0.0, 1.0); 4]
    }

    fn combine(s: &[[f32; 4]]) -> [f32; 4] {
        let w = [0.6, 0.3, 0.08, 0.02];
        let mut p = [0.0f32; 3];
        for c in 0..3 {
            let sum: f32 = (0..4).map(|i| decode(s[i][c]) * w[i]).sum();
            p[c] = (sum.log2() * 0.4).exp2();
        }
        let lum = p[0] * 0.2126 + p[1] * 0.7152 + p[2] * 0.0722;
        [encode(p[0].max(0.001)), encode(p[1].max(0.001)), encode(p[2].max(0.001)), encode(lum)]
    }

    const TONE_GATE: &str = include_str!("../gate_data/n13_atmosphere/D_tonemap.tsv");
    const MONO_GATE: &str = include_str!("../gate_data/n13_atmosphere/G_monochrome.tsv");

    fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
    }

    /// `PgToneMappingFP_3l`, the listing in order; the monochrome texel at `u` is the gate's
    /// `(0.9u, 0.5u + 0.1, 1 - u, 0.3 + 0.2u)`.
    fn tonemap(c0: [f32; 4], c1: [f32; 4], blur: [f32; 4], scene: [f32; 4], lum: f32, grain: [f32; 4]) -> [f32; 4] {
        let hi = |v: f32| ((v - 0.375).max(0.0).min(0.625) * 255.0).powf(1.85);
        let dec = blur.map(|v| v.max(0.0).min(0.375) * 2.666_666_7 + hi(v));
        let alpha = dec[3] * c0[1];
        let col: [f32; 3] = std::array::from_fn(|i| c0[0] * (dec[i] * 1.2 - scene[i]) + scene[i]);
        let yy = dot3(col, [0.2126, 0.7152, 0.0722]);
        let xx = dot3(col, [0.4124, 0.3576, 0.1805]);
        let zz = dot3(col, [0.0193, 0.1192, 0.9505]);
        let rs = 1.0 / (zz + (yy + xx));
        let cz = 1.0 - xx * rs - yy * rs;
        let cx = xx * rs;
        let inv_cy = 1.0 / (yy * rs);
        let inv_l = 1.0 / (lum + 0.001);
        let y_scaled = yy * c0[1] * inv_l * 0.8;
        let a = alpha * inv_l;
        let curve = 1.0 / (a.min(a.powf(0.7)).min(10.0) + 0.7);
        let y_new = y_scaled * curve * c0[2];
        let xyz = [inv_cy * (cx * y_new), y_new, cz * (inv_cy * y_new)];
        let rgb = [dot3(xyz, [3.2406, -1.5372, -0.4986]), dot3(xyz, [-0.9689, 1.8758, 0.0722]), dot3(xyz, [0.0557, -0.204, 1.057])];
        let graded: [f32; 3] = std::array::from_fn(|i| (c1[1] * (rgb[i] - c1[0]) + c1[0]).clamp(0.0, 1.0));
        let grained: [f32; 3] = std::array::from_fn(|i| (grain[3] * grain[i] * c1[2] + graded[i]).clamp(0.0, 1.0));
        let u = dot3(grained, [0.299, 0.587, 0.114]);
        let m = [u * 0.9, u * 0.5 + 0.1, 1.0 - u, 0.3 + 0.2 * u];
        let out: [f32; 3] = std::array::from_fn(|i| m[3] * (m[i] - grained[i]) + grained[i]);
        [out[0], out[1], out[2], dot3(out, [0.299, 0.587, 0.114])]
    }

    /// The CPU mirror of the tone map against `sm3eval.py` evaluating record 383 of `shader3Low.bin`.
    #[test]
    fn tone_map_mirror_matches_the_evaluated_listing() {
        let mut rows = 0;
        for line in TONE_GATE.lines().filter(|l| !l.starts_with('#')) {
            let f: Vec<&str> = line.split('\t').collect();
            assert_eq!(f[0], "tonemap");
            let c = floats(f[2]);
            let i = floats(f[3]);
            let want = floats(f[4]);
            let got = tonemap([c[0], c[1], c[2], c[3]], [c[4], c[5], c[6], c[7]], [i[0], i[1], i[2], i[3]], [i[4], i[5], i[6], i[7]], i[8], [i[12], i[13], i[14], i[15]]);
            near(line, &got, &want, 2e-3);
            rows += 1;
        }
        assert_eq!(rows, 60);
    }

    /// `imageParams` and `filterParams` against packet 60 of the new-game capture (`0x203898F0`,
    /// `0x20389900`) with the post object's `P+8`, `P+0xC`, `P+0x28`, `P+0x2C` and the brightness the
    /// capture holds at `view+0x2BD8` (0x3F000000 = 0.5).
    #[test]
    fn tone_map_constants_match_the_capture() {
        let b = BloomParams {
            amount: f32::from_bits(0x3e80_0000),
            target_luminance: f32::from_bits(0x3eb3_3333),
            contrast_limit: f32::from_bits(0x3e19_5a79),
            contrast_multiplier: f32::from_bits(0x3fff_b117),
            ..BloomParams::default()
        };
        let c0 = image_params(&b, f32::from_bits(0x3f00_0000));
        let c1 = filter_params(&b, Atmosphere::default().grain_scale);
        assert_eq!(c0[..3].iter().map(|v| v.to_bits()).collect::<Vec<_>>(), [0x3e80_0000, 0x3eb3_3333, 0x3f80_0000]);
        assert_eq!(c1[..3].iter().map(|v| v.to_bits()).collect::<Vec<_>>(), [0x3e19_5a79, 0x3fff_b117, 0]);
        // The slider's ends: 0 -> 0.5, 100 -> 1.5.
        assert_eq!(image_params(&b, 0.0)[2], 0.5);
        assert_eq!(image_params(&b, 1.0)[2], 1.5);
    }

    /// `global_noise` is the name the tone-map material binds to slot 2 (`0x46BE7E..0x46BEAF`).
    #[test]
    fn grain_map_name_is_global_noise() {
        assert_eq!(grain_map_hash(), 0x45D1_0A6F);
    }

    fn hex_line(tag: &str) -> Vec<u8> {
        let l = MONO_GATE.lines().find(|l| l.starts_with(&format!("{tag}\t"))).unwrap_or_else(|| panic!("no {tag} row"));
        let h = l.split('\t').nth(1).unwrap();
        (0..h.len() / 2).map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap()).collect()
    }

    /// `FUN_004A45E0` on the new-game capture's two buffers (`0xDCD7A0`, `0xDCE330`) at the t that
    /// reproduces the record fields reproduces the post object's table (`P+0x39`), all 1024 bytes.
    #[test]
    fn ramp_blend_reproduces_the_captured_table() {
        let table = |v: Vec<u8>| GradientTable(v.try_into().expect("1024 bytes"));
        let (from, to, p) = (table(hex_line("from")), table(hex_line("to")), table(hex_line("p")));
        let t = f32::from_bits(u32::from_str_radix(MONO_GATE.lines().find(|l| l.starts_with("t\t")).unwrap().split('\t').nth(1).unwrap(), 16).unwrap());
        assert_eq!(GradientTable::lerp(&from, &to, t), p);
        // The blend's last step is t = 1.0 (`FUN_004EC400`); 255 * (b / 255) truncates, so a byte
        // lands on the target's or one below it.
        let end = GradientTable::lerp(&from, &to, 1.0);
        assert!((0..1024).all(|i| end.0[i] == to.0[i] || end.0[i] + 1 == to.0[i]));
        assert_ne!(end, to);
    }

    fn floats(s: &str) -> Vec<f32> {
        s.split_whitespace().map(|x| x.parse().unwrap()).collect()
    }

    fn near(line: &str, got: &[f32], want: &[f32], rel: f32) {
        for c in 0..want.len() {
            assert!((got[c] - want[c]).abs() <= rel * want[c].abs().max(1.0), "{line}: ch {c} {} vs {}", got[c], want[c]);
        }
    }

    fn quads(v: &[f32]) -> Vec<[f32; 4]> {
        v.chunks(4).map(|c| [c[0], c[1], c[2], c[3]]).collect()
    }

    /// The CPU mirror of every program against `sm3eval.py` evaluating records 18 / 19 / 332 / 333 /
    /// 334 / 348 / 335 / 5 / 17 of `shader3.bin` (gate table `C_pyramid.tsv`).
    #[test]
    fn mirror_matches_the_evaluated_listings() {
        let mut rows = 0;
        for line in GATE.lines().filter(|l| !l.starts_with('#')) {
            let f: Vec<&str> = line.split('\t').collect();
            let (ins, out) = (floats(f[3]), floats(f[4]));
            match f[0] {
                "blur_h" | "blur_v" => {
                    let taps: Vec<[f32; 3]> = ins.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
                    near(line, &blur(&taps), &out[..3], 2e-4);
                    assert_eq!(out[3], 1.0);
                }
                "down" => near(line, &down(&quads(&ins)), &out, 1e-6),
                "down2" => near(line, &down2(&quads(&ins)), &out, 2e-4),
                "down3" => near(line, &down3(&quads(&ins)), &out, 2e-4),
                "loglum" => near(line, &log_lum([ins[0], ins[1], ins[2], ins[3]]), &out, 2e-4),
                "expavg" => near(line, &exp_avg(&quads(&ins)), &out, 2e-4),
                "adaptive" => {
                    let c = floats(f[2]);
                    near(line, &adaptive([c[0], c[1], c[2], c[3]], [c[4], c[5], c[6], c[7]], [ins[0], ins[1], 0.0, 0.0], [ins[4], ins[5], 0.0, 0.0]), &out, 2e-4);
                }
                "combine" => near(line, &combine(&quads(&ins)), &out, 2e-3),
                k => panic!("unknown gate row kind {k}"),
            }
            rows += 1;
        }
        assert_eq!(rows, 232);
    }

    /// A flat scene goes through the pyramid unchanged: the combiner's power 0.4 undoes level 0's 2.5, so
    /// the bloom mix does not lift a dark picture.
    #[test]
    fn a_flat_scene_comes_out_of_the_pyramid_as_it_went_in() {
        for v in [0.02f32, 0.1, 0.35, 1.0, 4.0] {
            let mut level = down2(&[[v; 4]; 4]);
            let mut levels = vec![level];
            for _ in 1..LEVELS {
                level = down3(&[level; 4]);
                levels.push(level);
            }
            let got = decode(combine(&levels)[0]);
            assert!((got - v).abs() <= 1e-2 * v, "{v} -> {got}");
        }
    }

    /// The blur's decode inverts its encode over the whole range the sums can take.
    #[test]
    fn encode_decode_round_trip() {
        for i in 0..2000 {
            let s = (i as f32 * 0.37).powf(1.6) / 50.0;
            let r = decode(encode(s));
            assert!((r - s).abs() <= 2e-3 * s.max(1.0), "{s} -> {r}");
        }
    }

    /// Level sizes and blur c0 against the new-game capture (1600x900; packets 36..52, constants
    /// `0x20389330/40/50`).
    #[test]
    fn levels_and_blur_constants_match_the_capture() {
        let sizes: Vec<_> = (0..LEVELS).map(|k| level_size(1600, 900, k)).collect();
        assert_eq!(sizes, [(800, 450), (400, 225), (200, 112), (100, 56)]);
        assert_eq!(BLUR_PAIRS, [0, 1, 2, 4]);
        // `[0x17D3AB0]` in the capture, the back buffer's viewport.
        assert_eq!(viewport_c0((1600, 900)).map(f32::to_bits), [0x44c8_0000, 0x4461_0000, 0x3a23_d70a, 0x3a91_a2b4]);
        // The four floats at 0x20389330 / 0x20389340 / 0x20389350 in the capture, as raw words, with the
        // post object's BloomBlurRadius 0.55 (P+4).
        let packets: [[u32; 4]; 3] = [
            [0x3a90_2de0, 0x3b00_28c8, 0x3b23_d70a, 0x3b91_a2b4],
            [0x3b13_74bc, 0x3b83_a83b, 0x3ba3_d70a, 0x3c12_4925],
            [0x3c1b_a5e3, 0x3c8a_f8b0, 0x3c23_d70a, 0x3c92_4925],
        ];
        for (k, want) in packets.iter().enumerate() {
            let got = blur_c0(k + 1, 0.55, 1600, 900);
            for c in 0..4 {
                let d = got[c].to_bits().abs_diff(want[c]);
                assert!(d <= 2, "level {} c0.{c}: {:#x} vs {:#x}", k + 1, got[c].to_bits(), want[c]);
            }
        }
    }

    /// The adaptive constants against packet 58 (`0x203898D0` / `0x203898E0`) with the new-game post
    /// object (P+0x10..P+0x24) and the frame time the capture's c0.x holds.
    #[test]
    fn adaptive_constants_match_the_capture() {
        let b = BloomParams {
            adaptive_luminance_percent: f32::from_bits(0x3f7a_e148),
            adaptive_luminance_scale: f32::from_bits(0x41f0_1244),
            adaptive_luminance_min: f32::from_bits(0x3c23_d70a),
            adaptive_luminance_max: f32::from_bits(0x3f4b_912a),
            min_key_scale: 2.5,
            max_key_scale: f32::from_bits(0x3ee6_6666),
            ..BloomParams::default()
        };
        let c0 = adaptive_c0(f32::from_bits(0x3c88_164f), &b);
        let want0 = [0x3c88_164f, 0x3f7a_e148, 0x41f0_1244, 0x3f7d_6f47];
        for c in 0..4 {
            assert!(c0[c].to_bits().abs_diff(want0[c]) <= 2, "c0.{c}: {:#x} vs {:#x}", c0[c].to_bits(), want0[c]);
        }
        let c1 = adaptive_c1(&b);
        assert_eq!(c1.map(f32::to_bits), [0x3c23_d70a, 0x3f4b_912a, 0x4020_0000, 0x3ee6_6666]);
        // A frame outside the clamp range takes the range's ends.
        assert_eq!(adaptive_c0(0.0, &b)[0], 1.0 / 120.0);
        assert_eq!(adaptive_c0(5.0, &b)[0], 0.1);
    }
}
