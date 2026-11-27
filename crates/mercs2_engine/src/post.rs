//! HDR post-processing chain for the world render path.
//!
//! The scene (sky + geometry) renders into an offscreen **`Rgba16Float` HDR** target instead of the
//! swapchain; this module then runs the exe's bloom pyramid of `FUN_0074F8D0` (four levels at 1/2, 1/4,
//! 1/8 and 1/16 of the screen: `PgDownSampleFP`, then 0 / 1 / 2 / 4 `PgBlurHFP` + `PgBlurVFP` pairs) and
//! presents the composite to the swapchain.
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/atmosphere_lighting/post_chain_spec.md>
//!
//! Robustness: construction is fallible ([`Post::new`] returns `None`). When it returns `None` the
//! caller keeps rendering the scene straight to the swapchain (no HDR, no post), so the world path
//! degrades to the pre-existing forward render rather than breaking.

use mercs2_formats::atmosphere::Atmosphere;

/// HDR internal format. `Rgba16Float` is a render-attachment + filterable-sample format on every
/// wgpu backend we target, so highlights above 1.0 survive into the pyramid.
pub const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// The pyramid targets are `D3DFMT_A16B16G16R16` (0x24, creator `FUN_0074DC90` at `0x74DD2E`). Needs
/// `wgpu::Features::TEXTURE_FORMAT_16BIT_NORM`, which the device request names.
pub const PYRAMID_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Unorm;

/// Pyramid levels (`cmp edi,4` at `0x74FCA1`).
pub const LEVELS: usize = 4;
/// Viewport divisors per level (`FUN_0074F8D0` locals `[L+0xA0+4k]`).
pub const LEVEL_DIVISOR: [u32; LEVELS] = [2, 4, 8, 16];
/// Blur H+V pairs per level (`[L+0xB0+4k]`, literal immediates).
pub const BLUR_PAIRS: [u32; LEVELS] = [0, 1, 2, 4];
/// Blur scale of level 2 (`f32 [0xBEB46C]`) and level 3 (`[0xDFDDC4]`); level 1 is the post object's
/// BloomBlurRadius (`P+4`) times `[0xB9852C]`. Values read from the new-game packets 37/38, 40..52.
const BLUR_SCALE_L1_FACTOR: f32 = 0.8;
const BLUR_SCALE_L2: f32 = 0.45;
const BLUR_SCALE_L3: f32 = 0.95;

/// Size of pyramid level `k` for a `w` x `h` scene: integer divide by the level's divisor.
pub fn level_size(w: u32, h: u32, k: usize) -> (u32, u32) {
    ((w / LEVEL_DIVISOR[k]).max(1), (h / LEVEL_DIVISOR[k]).max(1))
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

/// Uniform block shared by all post fragment programs (see post.wgsl `PostU`). 32 bytes.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PostU {
    c0: [f32; 4],
    amount: f32,
    multiplier: f32,
    exposure: f32,
    tonemap_mode: f32,
}

/// The per-pass bind groups. Rebuilt whenever the targets are (re)created, because they capture
/// texture views. `u_*` are the group-0 uniform binds (stable buffers); the rest are group-1
/// texture binds.
struct Binds {
    u_main: wgpu::BindGroup,
    u_down: [wgpu::BindGroup; LEVELS],
    /// Levels 1..=3 at index k-1.
    u_blur: [wgpu::BindGroup; LEVELS - 1],
    /// Level 0 reads the scene, level k the previous level's A target.
    down_tex: [wgpu::BindGroup; LEVELS],
    /// Levels 1..=3 at index k-1: A -> B.
    blur_h_tex: [wgpu::BindGroup; LEVELS - 1],
    /// Levels 1..=3 at index k-1: B -> A.
    blur_v_tex: [wgpu::BindGroup; LEVELS - 1],
    composite_tex: wgpu::BindGroup, // hdr, level-1 A
}

struct Uniforms {
    main: wgpu::Buffer,
    down: [wgpu::Buffer; LEVELS],
    blur: [wgpu::Buffer; LEVELS - 1],
}

struct Targets {
    hdr_tex: wgpu::Texture,
    hdr_view: wgpu::TextureView,
    /// The scene as the opaque draws left it, which the sky pass cross-fades (`FUN_0047F7C0`'s `C()`,
    /// the StretchRect copy of the target).
    scene_copy: wgpu::Texture,
    scene_copy_view: wgpu::TextureView,
    size: (u32, u32),
    /// Array `renderer+0x22A0+4k`: the level's downsample target and blur-pair result.
    pyr_a: [(wgpu::Texture, wgpu::TextureView); LEVELS],
    /// `renderer+0x22B0+4k` for levels 1..=3 at index k-1: the H pass result.
    pyr_b: [(wgpu::Texture, wgpu::TextureView); LEVELS - 1],
}

pub struct Post {
    targets: Targets,
    binds: Binds,

    sampler: wgpu::Sampler,
    postu_bgl: wgpu::BindGroupLayout,
    tex2_bgl: wgpu::BindGroupLayout,

    pipe_down_enc: wgpu::RenderPipeline,
    pipe_down: wgpu::RenderPipeline,
    pipe_blur_h: wgpu::RenderPipeline,
    pipe_blur_v: wgpu::RenderPipeline,
    pipe_composite: wgpu::RenderPipeline,

    uniforms: Uniforms,
}

fn make_target(
    device: &wgpu::Device,
    w: u32,
    h: u32,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
    label: &str,
) -> (wgpu::Texture, wgpu::TextureView) {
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
    let pyr_usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    // COPY_SRC / COPY_DST: the HDR target is copied into `scene_copy` for the sky pass.
    let hdr_usage = pyr_usage | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST;
    let (hdr, hdr_view) = make_target(device, w, h, HDR_FORMAT, hdr_usage, "hdr color");
    let (scene_copy, scene_copy_view) = make_target(device, w, h, HDR_FORMAT, hdr_usage, "hdr scene copy");
    let pyr_a = std::array::from_fn(|k| {
        let (lw, lh) = level_size(w, h, k);
        make_target(device, lw, lh, PYRAMID_FORMAT, pyr_usage, "bloom pyramid a")
    });
    let pyr_b = std::array::from_fn(|i| {
        let (lw, lh) = level_size(w, h, i + 1);
        make_target(device, lw, lh, PYRAMID_FORMAT, pyr_usage, "bloom pyramid b")
    });
    Targets { hdr_tex: hdr, hdr_view, scene_copy, scene_copy_view, size: (w, h), pyr_a, pyr_b }
}

fn build_binds(
    device: &wgpu::Device,
    postu_bgl: &wgpu::BindGroupLayout,
    tex2_bgl: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    t: &Targets,
    u: &Uniforms,
) -> Binds {
    let u_bind = |buf: &wgpu::Buffer| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("post u bind"),
            layout: postu_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: buf.as_entire_binding() }],
        })
    };
    let tex_bind = |a: &wgpu::TextureView, b: &wgpu::TextureView, label: &str| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: tex2_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(a) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(b) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            ],
        })
    };
    let a = |k: usize| &t.pyr_a[k].1;
    let b = |k: usize| &t.pyr_b[k - 1].1;
    Binds {
        u_main: u_bind(&u.main),
        u_down: std::array::from_fn(|k| u_bind(&u.down[k])),
        u_blur: std::array::from_fn(|i| u_bind(&u.blur[i])),
        down_tex: std::array::from_fn(|k| {
            let src = if k == 0 { &t.hdr_view } else { a(k - 1) };
            tex_bind(src, src, "downsample tex bind")
        }),
        blur_h_tex: std::array::from_fn(|i| tex_bind(a(i + 1), a(i + 1), "blur h tex bind")),
        blur_v_tex: std::array::from_fn(|i| tex_bind(b(i + 1), b(i + 1), "blur v tex bind")),
        composite_tex: tex_bind(&t.hdr_view, a(1), "composite tex bind"),
    }
}

impl Post {
    /// Build the HDR target + bloom chain sized to `(w,h)` presenting to `swap_format`. Returns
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
        let tex2_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post tex2 bgl"),
            entries: &[
                tex_entry(0),
                tex_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let shader = device.create_shader_module(wgpu::include_wgsl!("post.wgsl"));
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("post pipeline layout"),
            bind_group_layouts: &[Some(&postu_bgl), Some(&tex2_bgl)],
            immediate_size: 0,
        });
        let make_pipe = |entry: &str, fmt: wgpu::TextureFormat, label: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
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
                        write_mask: wgpu::ColorWrites::ALL,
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
        let pipe_down_enc = make_pipe("fs_down_enc", PYRAMID_FORMAT, "post downsample level 0");
        let pipe_down = make_pipe("fs_down", PYRAMID_FORMAT, "post downsample");
        let pipe_blur_h = make_pipe("fs_blur_h", PYRAMID_FORMAT, "post blur h");
        let pipe_blur_v = make_pipe("fs_blur_v", PYRAMID_FORMAT, "post blur v");
        let pipe_composite = make_pipe("fs_composite", swap_format, "post composite");

        let mk_u = |label: &str| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: std::mem::size_of::<PostU>() as wgpu::BufferAddress,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let uniforms = Uniforms {
            main: mk_u("post u_main"),
            down: std::array::from_fn(|_| mk_u("post u_down")),
            blur: std::array::from_fn(|_| mk_u("post u_blur")),
        };

        let binds = build_binds(device, &postu_bgl, &tex2_bgl, &sampler, &targets, &uniforms);

        Some(Post {
            targets,
            binds,
            sampler,
            postu_bgl,
            tex2_bgl,
            pipe_down_enc,
            pipe_down,
            pipe_blur_h,
            pipe_blur_v,
            pipe_composite,
            uniforms,
        })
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
        self.binds =
            build_binds(device, &self.postu_bgl, &self.tex2_bgl, &self.sampler, &self.targets, &self.uniforms);
    }

    /// Upload this frame's post parameters from the atmosphere.
    pub fn update(&self, queue: &wgpu::Queue, atmo: &Atmosphere) {
        let b = &atmo.bloom;
        let (w, h) = self.targets.size;
        let pass = |c0: [f32; 4]| PostU {
            c0,
            amount: b.amount,
            multiplier: b.multiplier,
            exposure: atmo.exposure(),
            tonemap_mode: 0.0, // ACES
        };
        queue.write_buffer(&self.uniforms.main, 0, bytemuck::bytes_of(&pass([0.0; 4])));
        // Downsample c0 = texSize of the source: the scene for level 0, the previous level otherwise.
        for k in 0..LEVELS {
            let (sw, sh) = if k == 0 { (w, h) } else { level_size(w, h, k - 1) };
            let c0 = [1.0 / sw as f32, 1.0 / sh as f32, 0.0, 0.0];
            queue.write_buffer(&self.uniforms.down[k], 0, bytemuck::bytes_of(&pass(c0)));
        }
        for k in 1..LEVELS {
            let c0 = blur_c0(k, b.blur_radius, w, h);
            queue.write_buffer(&self.uniforms.blur[k - 1], 0, bytemuck::bytes_of(&pass(c0)));
        }
    }

    /// Run the pyramid and the composite, presenting into `swap_view`. Assumes the scene has already
    /// been rendered into [`Post::hdr_view`].
    pub fn run(&self, encoder: &mut wgpu::CommandEncoder, swap_view: &wgpu::TextureView) {
        let t = &self.targets;
        for k in 0..LEVELS {
            let pipe = if k == 0 { &self.pipe_down_enc } else { &self.pipe_down };
            self.blit(encoder, &t.pyr_a[k].1, pipe, &self.binds.u_down[k], &self.binds.down_tex[k], "post downsample");
            if k == 0 {
                continue;
            }
            for _ in 0..BLUR_PAIRS[k] {
                self.blit(
                    encoder,
                    &t.pyr_b[k - 1].1,
                    &self.pipe_blur_h,
                    &self.binds.u_blur[k - 1],
                    &self.binds.blur_h_tex[k - 1],
                    "post blur h",
                );
                self.blit(
                    encoder,
                    &t.pyr_a[k].1,
                    &self.pipe_blur_v,
                    &self.binds.u_blur[k - 1],
                    &self.binds.blur_v_tex[k - 1],
                    "post blur v",
                );
            }
        }
        self.blit(encoder, swap_view, &self.pipe_composite, &self.binds.u_main, &self.binds.composite_tex, "post composite");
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

    /// `PgBlurHFP` / `PgBlurVFP` tap decode (`c1.w`, `c2.x..w`, `c1.z`), per channel.
    fn decode(v: f32) -> f32 {
        let lo = v.max(0.0).min(0.375) * 2.666_666_7;
        let hi = ((v - 0.375).max(0.0).min(0.625) * 255.0).powf(1.85);
        lo + hi
    }

    /// Encode of the weighted sum (`c3.z`, `c3.w`, `c4.x`, `c1.z`), per channel.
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

    fn floats(s: &str) -> Vec<f32> {
        s.split_whitespace().map(|x| x.parse().unwrap()).collect()
    }

    /// The CPU mirror against `sm3eval.py` evaluating records 18 / 19 / 334 of `shader3.bin`
    /// (gate table `C_pyramid.tsv`).
    #[test]
    fn mirror_matches_the_evaluated_listings() {
        let mut rows = 0;
        for line in GATE.lines().filter(|l| !l.starts_with('#')) {
            let f: Vec<&str> = line.split('\t').collect();
            let (ins, out) = (floats(f[3]), floats(f[4]));
            match f[0] {
                "blur_h" | "blur_v" => {
                    let taps: Vec<[f32; 3]> = ins.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
                    let got = blur(&taps);
                    for c in 0..3 {
                        assert!((got[c] - out[c]).abs() <= 2e-4 * out[c].abs().max(1.0), "{line}: ch {c} {} vs {}", got[c], out[c]);
                    }
                    assert_eq!(out[3], 1.0);
                }
                "down" => {
                    let taps: Vec<[f32; 4]> = ins.chunks(4).map(|c| [c[0], c[1], c[2], c[3]]).collect();
                    let got = down(&taps);
                    for c in 0..4 {
                        assert!((got[c] - out[c]).abs() <= 1e-6 * out[c].abs().max(1.0), "{line}");
                    }
                }
                k => panic!("unknown gate row kind {k}"),
            }
            rows += 1;
        }
        assert_eq!(rows, 72);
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
}
