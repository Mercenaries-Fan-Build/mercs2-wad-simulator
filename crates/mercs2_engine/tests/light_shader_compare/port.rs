//! The port's side: its own WGSL, composed as `scene.rs` composes it (`haze.wgsl`, `lighting.wgsl`,
//! `shader.wgsl`), with `fs_main` unchanged, drawn one point per sample into an `Rgba32Float` target.
//!
//! The only code added is `vs_probe`, which stands in for the vertex stage: it places sample `i` on
//! pixel `i` and hands `fs_main` that sample's world position, basis, ambient and vertex colour, with the
//! haze neutral (`lex` 1, `lin` 0).

use mercs2_engine::render::{self, GpuLight, Slot1Role};
use mercs2_engine::scene::{draw_light_class, SpotLightGpu};
use mercs2_formats::shader_registrations::{LightTerms, OutputAlpha};
use mercs2_formats::terrainmesh::TerrainFade;
use wgpu::util::DeviceExt;

use super::{Family, Sample, Scene, Texels};

/// The geometry module's source, as `scene::GEOMETRY_WGSL` builds it.
pub fn geometry_source() -> String {
    concat!(
        include_str!("../../src/haze.wgsl"),
        include_str!("../../src/lighting.wgsl"),
        include_str!("../../src/shader.wgsl")
    )
    .to_string()
}

const PROBE_VERTEX: &str = r#"
struct ProbeSample {
    n: vec4<f32>, t: vec4<f32>, b: vec4<f32>, wpos: vec4<f32>, ambient: vec4<f32>, colour: vec4<f32>,
};
@group(0) @binding(8) var<storage, read> probe_samples: array<ProbeSample>;
@group(0) @binding(9) var<uniform> probe_size: vec4<f32>;

@vertex
fn vs_probe(@builtin(vertex_index) i: u32) -> VSOut {
    let c = probe_samples[i];
    let w = u32(probe_size.x);
    let at = vec2<f32>(f32(i % w) + 0.5, f32(i / w) + 0.5) / probe_size.xy;
    var out: VSOut;
    out.clip_pos = vec4<f32>(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.5, 1.0);
    out.uv = vec2<f32>(0.5);
    out.n = c.n.xyz;
    out.t = c.t.xyz;
    out.b = c.b.xyz;
    out.view_depth = 1.0;
    out.color = c.colour;
    out.wpos = c.wpos.xyz;
    out.record = 0u;
    out.lex = vec3<f32>(1.0);
    out.lin = vec3<f32>(0.0);
    out.ambient = c.ambient.xyz;
    return out;
}
"#;

/// The half float of `v`, which must have one exactly.
fn half(v: f32) -> u16 {
    if v == 0.0 {
        return 0;
    }
    let bits = v.to_bits();
    let exponent = ((bits >> 23) & 0xFF) as i32 - 127;
    assert!(v > 0.0 && (-14..=15).contains(&exponent) && bits & 0x1FFF == 0, "texel {v} has no exact half float");
    (((exponent + 15) as u16) << 10) | ((bits >> 13) & 0x3FF) as u16
}

pub struct Port {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
}

impl Port {
    /// A pipeline over `source` (the geometry module, or a changed copy of it for a control).
    pub fn new(source: &str) -> Port {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .unwrap_or_else(|e| panic!("no adapter: {e}"));
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { label: Some("light compare"), ..Default::default() }))
            .unwrap_or_else(|e| panic!("no device: {e}"));
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("light compare"),
            source: wgpu::ShaderSource::Wgsl(format!("{source}{PROBE_VERTEX}").into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("light compare"),
            layout: None,
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_probe"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::PointList, ..Default::default() },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::TextureFormat::Rgba32Float.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        Port { device, queue, pipeline }
    }

    fn texel(&self, value: [f32; 4]) -> wgpu::TextureView {
        let data: Vec<u16> = value.iter().map(|&v| half(v)).collect();
        self.device
            .create_texture_with_data(
                &self.queue,
                &wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba16Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                bytemuck::cast_slice(&data),
            )
            .create_view(&Default::default())
    }

    fn buffer(&self, data: &[f32], usage: wgpu::BufferUsages) -> wgpu::Buffer {
        self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(data), usage })
    }

    /// Draw `samples` of `scene` with the port's lamp records, `width` pixels a row, and read every
    /// sample's colour back.
    pub fn draw(
        &self,
        family: Family,
        scene: &Scene,
        samples: &[Sample],
        (lamps, spots): (&[GpuLight], &[SpotLightGpu]),
        material: &Material,
        width: u32,
    ) -> Vec<[f32; 4]> {
        let height = (samples.len() as u32).div_ceil(width);
        let uniform = wgpu::BufferUsages::UNIFORM;

        // group 0: the camera, then the probe's samples.
        let mut camera = Vec::new();
        let identity = glam::Mat4::IDENTITY.to_cols_array();
        camera.extend_from_slice(&identity);
        camera.extend_from_slice(&identity);
        camera.extend_from_slice(&[scene.camera[0], scene.camera[1], scene.camera[2], 0.0]);
        camera.extend_from_slice(&[1.0, 0.0, 0.0, 0.0]); // sun.x: an atmosphere; sun.w = 0: no shadow
        camera.extend_from_slice(&[1.0; 4]);
        let camera = self.buffer(&camera, uniform);
        let rows: Vec<f32> = samples
            .iter()
            .flat_map(|s| {
                let v = |a: [f32; 3]| [a[0], a[1], a[2], 0.0];
                let colour = match family {
                    Family::Object | Family::Skin => [1.0; 4],
                    Family::Terrain => [0.0; 4], // no layer weight: the whole albedo is the global map
                };
                [v(s.n), v(s.t), v(s.b), v(s.position), v(s.ambient), colour].concat()
            })
            .collect();
        let rows = self.buffer(&rows, wgpu::BufferUsages::STORAGE);
        let size = self.buffer(&[width as f32, height as f32, 0.0, 0.0], uniform);

        // group 1: the material and its textures.
        let Texels { diffuse, normal, specular } = scene.texels;
        let (params, first) = match family {
            Family::Object | Family::Skin => (
                render::material_params(&self.device, 0, &scene.material, Slot1Role::Specular, Some(material.output_alpha), material.terms),
                [self.texel(diffuse), self.texel(normal), self.texel(specular)],
            ),
            Family::Terrain => {
                let ground = mercs2_engine::mesh::TerrainGround {
                    global: 0,
                    detail: None,
                    layers: [None; 4],
                    layer_uv: [[[0.0; 4]; 2]; 4],
                    uv_scale: [0.0; 2],
                    centre: [0.0; 2],
                    fade: TerrainFade::default(),
                };
                (render::ground_params(&self.device, &scene.material, &ground), [self.texel(diffuse), self.texel(normal), self.texel(specular)])
            }
        };
        let black = self.texel([0.0; 4]);
        let sampler = self.device.create_sampler(&wgpu::SamplerDescriptor::default());

        // group 3: the lamps, the unused shadow map, the frame's constants.
        let level = true; // ShaderLevel 1
        let mut lights = vec![0f32; 4 + render::MAX_LIGHTS * 8];
        assert!(lamps.len() <= render::MAX_LIGHTS && spots.len() <= 16);
        lights[0] = f32::from_bits(lamps.len() as u32);
        lights[1] = f32::from_bits(draw_light_class(level, 3));
        lights[2] = f32::from_bits(u32::from(level));
        for (i, l) in lamps.iter().enumerate() {
            lights[4 + i * 8..8 + i * 8].copy_from_slice(&l.pos_radius);
            lights[8 + i * 8..12 + i * 8].copy_from_slice(&l.color_intensity);
        }
        let lights = self.buffer(&lights, uniform);
        let mut cones = vec![0f32; 4 + 16 * 16];
        cones[0] = f32::from_bits(spots.len() as u32);
        let bytes: &[f32] = bytemuck::cast_slice(spots);
        cones[4..4 + bytes.len()].copy_from_slice(bytes);
        let cones = self.buffer(&cones, uniform);
        let shadow = self
            .device
            .create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let compare = self.device.create_sampler(&wgpu::SamplerDescriptor { compare: Some(wgpu::CompareFunction::LessEqual), ..Default::default() });
        let cascades = self.buffer(&[0.0; 68], uniform);
        let mut frame = vec![0f32; 7 * 4];
        frame.extend(scene.global_light().iter().flatten());
        let frame = self.buffer(&frame, uniform);

        let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
        let view = wgpu::BindingResource::TextureView;
        let group = |index: u32, entries: &[wgpu::BindGroupEntry]| {
            self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.pipeline.get_bind_group_layout(index), entries })
        };
        let groups = [
            group(0, &[entry(0, camera.as_entire_binding()), entry(8, rows.as_entire_binding()), entry(9, size.as_entire_binding())]),
            group(
                1,
                &[
                    entry(0, view(&first[0])),
                    entry(1, view(&first[1])),
                    entry(2, wgpu::BindingResource::Sampler(&sampler)),
                    entry(3, view(&first[2])),
                    entry(4, params.as_entire_binding()),
                    entry(5, view(&black)),
                    entry(6, view(&black)),
                    entry(7, view(&black)),
                ],
            ),
            group(2, &[]),
            group(
                3,
                &[
                    entry(0, lights.as_entire_binding()),
                    entry(1, view(&shadow)),
                    entry(2, wgpu::BindingResource::Sampler(&compare)),
                    entry(3, cascades.as_entire_binding()),
                    entry(4, cones.as_entire_binding()),
                    entry(5, frame.as_entire_binding()),
                ],
            ),
        ];

        let extent = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        assert_eq!(width * 16 % wgpu::COPY_BYTES_PER_ROW_ALIGNMENT, 0, "row of {width} pixels");
        let bytes = u64::from(width * 16 * height);
        let read = self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: bytes, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let attachment = target.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &attachment,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: -1.0, g: -1.0, b: -1.0, a: -1.0 }), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            for (i, g) in groups.iter().enumerate() {
                pass.set_bind_group(i as u32, g, &[]);
            }
            pass.draw(0..samples.len() as u32, 0..1);
        }
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &read, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 16), rows_per_image: None } },
            extent,
        );
        self.queue.submit([encoder.finish()]);
        let slice = read.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.unwrap_or_else(|e| panic!("map: {e}")));
        self.device.poll(wgpu::PollType::wait_indefinitely()).unwrap_or_else(|e| panic!("poll: {e}"));
        let mapped = slice.get_mapped_range().unwrap_or_else(|e| panic!("mapped range: {e}"));
        let floats: &[f32] = bytemuck::cast_slice(&mapped);
        let out: Vec<[f32; 4]> = floats.as_chunks::<4>().0.iter().take(samples.len()).copied().collect();
        // Every sample's pixel was drawn: the port's colours are never below 0.
        assert!(out.iter().all(|c| c[3] != -1.0), "a sample was not drawn");
        out
    }
}

/// What the port reads off the material's pixel shader, from the shipped store.
pub struct Material {
    pub terms: LightTerms,
    pub output_alpha: OutputAlpha,
}
