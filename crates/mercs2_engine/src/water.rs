//! `WaterNode` — the water surface (render-graph `PassId::WaterSurface`, the exe's `FUN_00487540` slot).
//!
//! The geometry, the vertex stage and the grid-space sim maps are the exe's: every frame the projected grid
//! (`mercs2_water::grid::build_grid`, `FUN_00486390`) is built from the view, the `Waves` block from the wave
//! records and the water clock (`FUN_00488500`), the quad of the static HeightMap / ClipMap is drawn through
//! `WakeWorldUV` into the 128 x 128 HeightSurf2 and NormalSurf (phase 12: PgWaterHeightMapVP / FP / FP2,
//! `water_maps.wgsl`), and a 128 x 128 lattice of `(u, v)` vertices is displaced by PgWaterVP2 / VP3 / VP5
//! (`water_vs.wgsl`). The fragment stage is a stand-in until part 4 (PgWaterFP): a tint ([`WaterStyle`]) blended
//! over the scene.
//!
//! Spec: <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/water_surface/README.md>.

use std::cell::Cell;
use std::rc::Rc;

use mercs2_water::grid::{build_grid, rcpps_estimate, GridBuild, GridInputs};
use mercs2_water::{WaveTable, Watermap};
use wgpu::util::DeviceExt;

use crate::render::DEPTH_FORMAT;
use crate::render_graph::{PassCtx, PassId, RenderNode};

/// The surface module: `haze.wgsl`, `water_vs.wgsl`, then `water.wgsl`.
pub const SURFACE_WGSL: &str = concat!(include_str!("haze.wgsl"), include_str!("water_vs.wgsl"), include_str!("water.wgsl"));
/// The sim-map module (phase 12).
pub const MAPS_WGSL: &str = include_str!("water_maps.wgsl");

/// The grid's vertices per side: `DeltaUV` is 1/127 (`FUN_00486390`, `0xBEB554`).
const GRID: u32 = 128;
/// The sim maps' side (`FUN_00482A80`: `CreateTexture(0x80, 0x80, …, 0x74)`).
const SIM: u32 = 128;
/// The phase-12 quad's corner texture coordinates (`0xDFDB5C` = −1.0 and `0xB92874` = 2.0).
const QUAD_UV: [f32; 2] = [-1.0, 2.0];

/// `[Render] WaterDetail` of `Mercs2.ini` (`0xDFC357`, default 2, low byte kept below 3, else 2:
/// `FUN_00753280`).
pub fn water_detail(vz_wad: &str) -> Result<u8, String> {
    Ok(crate::ini::detail_level(crate::ini::int(vz_wad, "Render", "WaterDetail")?.unwrap_or(2)))
}

/// The water object's time `[[0xD6AF80] + 0xCA0]`, shared between the game (which advances it with the sim,
/// `mercs2_water::WaterWorld::advance_waterline_clock`) and the node that draws with it.
#[derive(Clone, Default)]
pub struct WaterClock(Rc<Cell<f32>>);

impl WaterClock {
    pub fn set(&self, time: f32) {
        self.0.set(time);
    }

    pub fn get(&self) -> f32 {
        self.0.get()
    }
}

/// The fragment stand-in's constants: the vertex shaders' `ViewProj` etc. live in [`FrameConstants`].
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct WaterUniform {
    cam_pos: [f32; 4],
    shallow: [f32; 4],
    deep: [f32; 4],
    fog: [f32; 4],
    params: [f32; 4],
}

/// The vertex shaders' constants of one frame (`water.wgsl` `Frame`).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FrameConstants {
    waves: [[f32; 4]; 30],
    sub_div: [[f32; 4]; 5],
    hsp: [f32; 4],
    view_proj: [[f32; 4]; 4],
    cam: [f32; 4],
    z_world_to_view: [f32; 4],
    groups: [u32; 4],
}

/// The sim passes' constants (`water_maps.wgsl` `SimUniform`).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct SimConstants {
    wake_world_uv: [[f32; 4]; 4],
    whoowooh: [f32; 4],
}

/// Palette + fog of the stand-in fragment stage, so it matches whatever `Scene::set_fog` the world uses.
/// Stand-in until part 4 (PgWaterFP).
#[derive(Clone, Copy)]
pub struct WaterStyle {
    /// Shallow (top-down) tint RGB + base alpha (`.a`).
    pub shallow: [f32; 4],
    /// Deep / grazing (fresnel) tint RGB + the fresnel alpha boost (`.a`).
    pub deep: [f32; 4],
    /// Scene fog color RGB + density (`.a`) — mirror `Scene::set_fog` so far water dissolves like land.
    pub fog: [f32; 4],
    /// Fog start distance (m) — mirror `Scene::set_fog`'s start.
    pub fog_start: f32,
}

impl Default for WaterStyle {
    fn default() -> Self {
        // Caribbean shallows → deep teal, tuned against the Maracaibo daylight palette.
        WaterStyle {
            shallow: [0.10, 0.42, 0.52, 0.55],
            deep: [0.02, 0.12, 0.22, 0.35],
            fog: [0.55, 0.62, 0.70, 0.00016],
            fog_start: 60.0,
        }
    }
}

fn texture_entry(binding: u32, visibility: wgpu::ShaderStages, sample_type: wgpu::TextureSampleType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Texture { sample_type, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
        count: None,
    }
}

fn uniform_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

fn sim_texture(device: &wgpu::Device, label: &str) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: SIM, height: SIM, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

/// What the node takes besides the device and the watermap.
pub struct WaterInputs {
    /// `[Render] WaterDetail` ([`water_detail`]): 2, 3 or 5 wave groups for 0, 1, 2.
    pub detail: u8,
    /// The water time.
    pub clock: WaterClock,
    /// The scene's `FrameAtmosphere` buffer ([`crate::scene::Scene::frame_atmosphere_buffer`], cloned).
    pub atmosphere: wgpu::Buffer,
    /// The stand-in fragment stage's palette.
    pub style: WaterStyle,
}

/// The water render node.
pub struct WaterNode {
    surface_pipeline: wgpu::RenderPipeline,
    surface_bind_group: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    frame: wgpu::Buffer,
    grid_vertices: wgpu::Buffer,
    grid_indices: wgpu::Buffer,
    grid_index_count: u32,
    sim_height_pipeline: wgpu::RenderPipeline,
    sim_normal_pipeline: wgpu::RenderPipeline,
    sim_bind_group: wgpu::BindGroup,
    sim_buffer: wgpu::Buffer,
    sim_quad: wgpu::Buffer,
    height_surf2_view: wgpu::TextureView,
    normal_surf_view: wgpu::TextureView,
    watermap: Watermap,
    amplitude_sum: f32,
    hsp: [f32; 4],
    whoowooh: [f32; 4],
    groups: u32,
    clock: WaterClock,
    style: WaterStyle,
    diagnostics: bool,
}

impl WaterNode {
    /// Build the node for `watermap` (read from a `watr` chunk: the static maps need its header heights and
    /// Layers 2 and 3).
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface_format: wgpu::TextureFormat,
        watermap: &Watermap,
        inputs: WaterInputs,
    ) -> Result<Self, String> {
        let WaterInputs { detail, clock, atmosphere, style } = inputs;
        let groups = match detail {
            0 => 2,
            1 => 3,
            2 => 5,
            d => return Err(format!("water: WaterDetail {d} is not 0, 1 or 2")),
        };
        let amplitude_sum = WaveTable::shared().offset;
        let maps = watermap.static_maps(amplitude_sum).map_err(|e| format!("water: static maps: {e:?}"))?;
        let hsp = watermap.height_scaling_params(amplitude_sum).map_err(|e| format!("water: HeightScalingParams: {e:?}"))?;
        let (tw, th) = (maps.width as u32, maps.height as u32);
        let whoowooh = [tw as f32, th as f32, 1.0 / tw as f32, 1.0 / th as f32];

        // The static maps: HeightMap R32F, ClipMap A4R4G4B4 kept as its 16-bit texel (wgpu has no 4444 format).
        let static_texture = |label: &str, format: wgpu::TextureFormat| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: tw, height: th, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let height_map = static_texture("water HeightMap", wgpu::TextureFormat::R32Float);
        let clip_map = static_texture("water ClipMap", wgpu::TextureFormat::R16Uint);
        let size = wgpu::Extent3d { width: tw, height: th, depth_or_array_layers: 1 };
        queue.write_texture(
            height_map.as_image_copy(),
            bytemuck::cast_slice(&maps.height_map),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(tw * 4), rows_per_image: Some(th) },
            size,
        );
        queue.write_texture(
            clip_map.as_image_copy(),
            bytemuck::cast_slice(&maps.clip_map),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(tw * 2), rows_per_image: Some(th) },
            size,
        );

        // The four 128 x 128 sim maps the vertex and pixel stages read; HeightSurf (the VS's WakeMap) only ever
        // holds the phase-11 clear, 0, until a wake draws into it.
        let height_surf = sim_texture(device, "water HeightSurf");
        let height_surf2 = sim_texture(device, "water HeightSurf2");
        let normal_surf = sim_texture(device, "water NormalSurf");
        let view = |t: &wgpu::Texture| t.create_view(&wgpu::TextureViewDescriptor::default());
        let height_surf_view = view(&height_surf);
        let height_surf2_view = view(&height_surf2);
        let normal_surf_view = view(&normal_surf);

        // Phase 12: the quad of the static maps. Corner (u, v) is at x = trunc(u·TW)·cell + ox,
        // z = trunc(v·TH)·cell + oz (`0x483D55`..`0x483E33`); y (`WM+0x34`) does not enter, WakeWorldUV's
        // row 1 being zero (checked every frame). The corner order is not read: both orders cover the same quad.
        let mut quad: Vec<f32> = Vec::new();
        for v in QUAD_UV {
            for u in QUAD_UV {
                let x = (u * tw as f32) as i32 as f32 * watermap.cell_size() + watermap.origin_x;
                let z = (v * th as f32) as i32 as f32 * watermap.cell_size() + watermap.origin_z;
                quad.extend([x, 0.0, z, u, v]);
            }
        }
        let sim_quad = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("water sim quad"),
            contents: bytemuck::cast_slice(&quad),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let sim_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("water sim constants"),
            size: std::mem::size_of::<SimConstants>() as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sim_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("water sim bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT),
                texture_entry(1, wgpu::ShaderStages::FRAGMENT, wgpu::TextureSampleType::Float { filterable: false }),
                texture_entry(2, wgpu::ShaderStages::FRAGMENT, wgpu::TextureSampleType::Uint),
            ],
        });
        let sim_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("water sim bind"),
            layout: &sim_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: sim_buffer.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view(&height_map)) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&view(&clip_map)) },
            ],
        });
        let sim_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("water maps"), source: wgpu::ShaderSource::Wgsl(MAPS_WGSL.into()) });
        let sim_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("water sim pipeline layout"),
            bind_group_layouts: &[Some(&sim_bgl)],
            immediate_size: 0,
        });
        let sim_pipeline = |label: &str, fragment: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&sim_layout),
                vertex: wgpu::VertexState {
                    module: &sim_shader,
                    entry_point: Some("vs_sim"),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: (5 * std::mem::size_of::<f32>()) as wgpu::BufferAddress,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2],
                    })],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &sim_shader,
                    entry_point: Some(fragment),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba32Float,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, cull_mode: None, ..Default::default() },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let sim_height_pipeline = sim_pipeline("water HeightMapFP pipeline", "fs_height");
        let sim_normal_pipeline = sim_pipeline("water HeightMapFP2 pipeline", "fs_normal");

        // The surface: a GRID x GRID lattice of (u, v).
        let step = 1.0 / (GRID - 1) as f32;
        let mut lattice: Vec<f32> = Vec::with_capacity((GRID * GRID * 2) as usize);
        for j in 0..GRID {
            for i in 0..GRID {
                lattice.extend([i as f32 * step, j as f32 * step]);
            }
        }
        let mut indices: Vec<u16> = Vec::new();
        for j in 0..GRID - 1 {
            for i in 0..GRID - 1 {
                let a = (j * GRID + i) as u16;
                let (b, c, d) = (a + 1, a + GRID as u16, a + GRID as u16 + 1);
                indices.extend([a, b, c, b, d, c]);
            }
        }
        let grid_vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("water grid vertices"),
            contents: bytemuck::cast_slice(&lattice),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let grid_indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("water grid indices"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        });

        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("water uniform"),
            size: std::mem::size_of::<WaterUniform>() as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("water frame constants"),
            size: std::mem::size_of::<FrameConstants>() as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("water bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                uniform_entry(1, wgpu::ShaderStages::VERTEX),
                uniform_entry(2, wgpu::ShaderStages::VERTEX),
                texture_entry(3, wgpu::ShaderStages::VERTEX, wgpu::TextureSampleType::Float { filterable: false }),
                texture_entry(4, wgpu::ShaderStages::VERTEX, wgpu::TextureSampleType::Float { filterable: false }),
            ],
        });
        let surface_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("water bind"),
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: frame.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: atmosphere.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&height_surf_view) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&height_surf2_view) },
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("water"), source: wgpu::ShaderSource::Wgsl(SURFACE_WGSL.into()) });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("water pipeline layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let surface_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("water pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_water"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: (2 * std::mem::size_of::<f32>()) as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_water"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    // Stand-in fragment stage: straight alpha over the scene, out = src*a + dst*(1-a).
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::COLOR,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Ok(WaterNode {
            surface_pipeline,
            surface_bind_group,
            uniform,
            frame,
            grid_vertices,
            grid_indices,
            grid_index_count: indices.len() as u32,
            sim_height_pipeline,
            sim_normal_pipeline,
            sim_bind_group,
            sim_buffer,
            sim_quad,
            height_surf2_view,
            normal_surf_view,
            watermap: watermap.clone(),
            amplitude_sum,
            hsp,
            whoowooh,
            groups,
            clock,
            style,
            diagnostics: std::env::var_os("MERCS2_WATER_DIAG").is_some(),
        })
    }

    /// One phase-12 draw of the static-map quad into `target`, cleared first (phase 11's clear of colour 0).
    fn sim_pass(&self, ctx: &mut PassCtx<'_>, label: &str, pipeline: &wgpu::RenderPipeline, target: &wgpu::TextureView) {
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &self.sim_bind_group, &[]);
        pass.set_vertex_buffer(0, self.sim_quad.slice(..));
        pass.draw(0..4, 0..1);
    }
}

/// One line of the frame's water numbers (the grid's constants and its step range), printed when
/// `MERCS2_WATER_DIAG` is set.
fn print_diagnostics(time: f32, groups: u32, hsp: &[f32; 4], sd: &[f32; 18], eye: glam::Vec3) {
    let point = |u: f64, v: f64| -> [f64; 3] {
        let c = |k: usize| f64::from(sd[k]);
        let h: [f64; 4] = std::array::from_fn(|l| c(l) + u * c(4 + l) + v * (c(12 + l) + u * (c(8 + l) - c(12 + l))));
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    };
    let (du, dv) = (f64::from(sd[16]), f64::from(sd[17]));
    let (mut min, mut max, mut sum, mut n) = (f64::MAX, 0.0f64, 0.0f64, 0u32);
    for j in 0..GRID {
        for i in 0..GRID {
            let (u, v) = (f64::from(i) / f64::from(GRID - 1), f64::from(j) / f64::from(GRID - 1));
            let (p, q) = (point(u, v), point(u + du, v + dv));
            let step = ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt();
            (min, max, sum, n) = (min.min(step), max.max(step), sum + step, n + 1);
        }
    }
    println!(
        "[water] t {time:.4} groups {groups} hsp {hsp:?} eye {eye:?} subdiv C0 {:?} DU {:?} DV1 {:?} DV2 {:?} DeltaUV ({du:.6}, {dv:.6}) step min {min:.3} mean {:.3} max {max:.3} m",
        &sd[0..4],
        &sd[4..8],
        &sd[8..12],
        &sd[12..16],
        sum / f64::from(n)
    );
}

/// The rows of a glam matrix: the D3D constant registers of a row-vector matrix (`dp4(c_i, w)` is the
/// component `i` of `w · M`).
fn rows(m: &glam::Mat4) -> [[f32; 4]; 4] {
    [0, 1, 2, 3].map(|i| [m.x_axis[i], m.y_axis[i], m.z_axis[i], m.w_axis[i]])
}

/// The projected grid of a frame (`FUN_00486390`) from its view and the projection the frame's view record
/// builds ([`crate::projection::build`]): the view's frustum, eye and forward, over the water's watermap.
fn projected_grid(watermap: &Watermap, amplitude_sum: f32, view: glam::Mat4, projection: crate::projection::Projection) -> Result<GridBuild, String> {
    let c2w = view.inverse().to_cols_array();
    let frustum = crate::projection::view_frustum(&projection, &c2w).map_err(|e| format!("water: view frustum: {e}"))?;
    let inputs = GridInputs {
        view_enabled: true,
        view_index_is_2: false,
        water_globals: true,
        near: projection.near,
        far: projection.far,
        forward: [c2w[8], c2w[9], c2w[10]],
        eye: [c2w[12], c2w[13], c2w[14]],
        corners: frustum.frustum.corners,
        view: frustum.view,
        camera_to_world: c2w,
        projection: projection.rows,
        watermap: Some(watermap),
        amplitude_sum,
    };
    build_grid(&inputs, rcpps_estimate).map_err(|e| e.to_string())
}

impl RenderNode for WaterNode {
    fn id(&self) -> PassId {
        PassId::WaterSurface
    }

    fn record(&self, ctx: &mut PassCtx<'_>) {
        let projection = ctx.projection.unwrap_or_else(|| panic!("water: the frame's view has no projection record (Scene::set_view_record), the projected grid cannot be built"));
        let words = match projected_grid(&self.watermap, self.amplitude_sum, ctx.view, projection).unwrap_or_else(|e| panic!("water: projected grid: {e}")) {
            GridBuild::Visible(words) => words,
            // No part of the view frustum lies in the water's height band: nothing is drawn (`W+0xCA4` = 0).
            GridBuild::Invisible => return,
            GridBuild::Skipped => panic!("water: FUN_00486390 left early although the view is enabled"),
        };
        let wake: [[f32; 4]; 4] = std::array::from_fn(|r| std::array::from_fn(|c| words.wake_world_uv[4 * r + c]));
        assert!(wake[1] == [0.0; 4], "water: WakeWorldUV row 1 is {:?}, so the sim quad's y (WM+0x34) would enter the projection", wake[1]);

        let time = self.clock.get();
        let sd = &words.sub_div_params;
        if self.diagnostics {
            print_diagnostics(time, self.groups, &self.hsp, sd, ctx.cam_pos);
        }
        let frame = FrameConstants {
            waves: WaveTable::shared().vs_block(time),
            sub_div: [[sd[0], sd[1], sd[2], sd[3]], [sd[4], sd[5], sd[6], sd[7]], [sd[8], sd[9], sd[10], sd[11]], [sd[12], sd[13], sd[14], sd[15]], [sd[16], sd[17], 0.0, 0.0]],
            hsp: self.hsp,
            view_proj: rows(&ctx.view_proj),
            cam: [ctx.cam_pos.x, ctx.cam_pos.y, ctx.cam_pos.z, 1.0],
            z_world_to_view: rows(&ctx.view)[2],
            groups: [self.groups, 0, 0, 0],
        };
        ctx.queue.write_buffer(&self.frame, 0, bytemuck::bytes_of(&frame));
        ctx.queue.write_buffer(&self.sim_buffer, 0, bytemuck::bytes_of(&SimConstants { wake_world_uv: wake, whoowooh: self.whoowooh }));
        let u = WaterUniform {
            cam_pos: [ctx.cam_pos.x, ctx.cam_pos.y, ctx.cam_pos.z, 0.0],
            shallow: self.style.shallow,
            deep: self.style.deep,
            fog: self.style.fog,
            params: [self.style.fog_start, ctx.time, 0.0, 0.0],
        };
        ctx.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&u));

        self.sim_pass(ctx, "water HeightSurf2 pass", &self.sim_height_pipeline, &self.height_surf2_view);
        self.sim_pass(ctx, "water NormalSurf pass", &self.sim_normal_pipeline, &self.normal_surf_view);

        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("water surface pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: ctx.color,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: ctx.depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.surface_pipeline);
        pass.set_bind_group(0, &self.surface_bind_group, &[]);
        pass.set_vertex_buffer(0, self.grid_vertices.slice(..));
        pass.set_index_buffer(self.grid_indices.slice(..), wgpu::IndexFormat::Uint16);
        pass.draw_indexed(0..self.grid_index_count, 0, 0..1);
    }
}

/// The most wake quads the exe's vertex fill writes: it stops once the byte offset reaches `0x7000` (`0x4828A4`,
/// `cmp ecx,0x7000; jge`), `0x7000 / 0x70`.
pub const WAKE_QUAD_MAX: usize = 256;

/// One wake record of the exe's list (`0x482870`): the record's floats at `+4`, `+0xC`, `+0x10`, `+0x14`, `+0x18`,
/// `+0x1C`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WakeSource {
    /// `+4`: x of the wake's centre.
    pub x: f32,
    /// `+0xC`: z of the wake's centre.
    pub z: f32,
    /// `+0x10`: the time the wake started.
    pub start: f32,
    /// `+0x14`: the amplitude at age 0.
    pub amplitude: f32,
    /// `+0x18`: the spread speed (half-extent growth per second).
    pub speed: f32,
    /// `+0x1C`: the lifetime the amplitude falls to zero over.
    pub lifetime: f32,
}

/// One corner of a wake quad (28 bytes): the position at `+0`, then the four floats at `+0xC` of the corner.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct WakeCorner {
    /// `+0`: the corner's position (x, 0, z).
    pub position: [f32; 3],
    /// `+0xC`: the record's x, `amplitude * (1 - age / lifetime)`, the record's z, `speed * age`.
    pub params: [f32; 4],
}

/// One wake quad (`0x70` bytes): the four corners in the order (x - s, z - s), (x - s, z + s), (x + s, z - s),
/// (x + s, z + s).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct WakeQuad {
    pub corners: [WakeCorner; 4],
}

/// `0xB9285C`: pi as the exe's single (`0x40490FDB`).
const WAKE_PI: f32 = f32::from_bits(0x4049_0FDB);

/// `FUN_00482870` (called by `FUN_00482FA0`, which passes the time in xmm4): fills the wake quads' vertex buffer, one
/// quad per record, up to [`WAKE_QUAD_MAX`] records. With `age = now - start` a record gives the corner parameters
/// `(x, amplitude * (1 - age / lifetime), z, speed * age)` and the half-extent `s = speed * age + pi`, the corners
/// being the centre displaced by `±s` in x and z. Returns the quads written; the quads past it are untouched.
pub fn build_wake_quads(sources: &[WakeSource], now: f32, quads: &mut [WakeQuad]) -> usize {
    let mut written = 0;
    for (source, quad) in sources.iter().take(WAKE_QUAD_MAX).zip(quads.iter_mut()) {
        let age = now - source.start;
        let spread = source.speed * age;
        let fade = (1.0_f32 - age / source.lifetime) * source.amplitude;
        let params = [source.x, fade, source.z, spread];
        let half = spread + WAKE_PI;
        let (x, z) = (source.x, source.z);
        let positions = [[x - half, 0.0, z - half], [x - half, 0.0, half + z], [x + half, 0.0, z - half], [x + half, 0.0, half + z]];
        for (corner, position) in quad.corners.iter_mut().zip(positions) {
            *corner = WakeCorner { position, params };
        }
        written += 1;
    }
    written
}

/// `[0xD6B39C]`: pi / 2 as the exe's single.
const WAKE_PROFILE_HALF_PI: f32 = f32::from_bits(0x3FC9_0FDB);
/// `[0xB9B688]`: 0.3, the width of the profile's falling end below pi / 2.
const WAKE_PROFILE_TAIL: f32 = f32::from_bits(0x3E99_999A);
/// `[0xBEB55C]`: the profile's first parameter value.
const WAKE_PROFILE_FIRST: f32 = f32::from_bits(0x3CCA_A525);
/// `[0xBEB558]`: the parameter's step, summed into it entry by entry.
const WAKE_PROFILE_STEP: f32 = f32::from_bits(0x3D4A_A525);

/// `FUN_00482590` (called by `FUN_00482350`): the 128 x 1 texels of the `WaterWakeProfile` texture it builds, each a
/// pair of IEEE half floats (`G16R16F`). Entries `64 + i` and `63 - i` share their first half; the second is `h` and
/// `-0 - h`. With `t` the summed parameter and `a = pi/2 - 0.3`: while `t < a`, `q = t * (pi/2) / a`, the pair is
/// (`cos q * (pi/2) / a`, `h = sin q`); from there, `r = t * m + p` with `m = (pi/2) / (pi - a)` and
/// `p = (pi - 2a) * m`, the pair is (`cos r * sin r * m * 2`, `h = sin^2 r`). The sines are the x87's `fsin`
/// (`0x423E60`), the cosines the C runtime's (`0xA74BB2`), the halves `0x4A4530`'s.
pub fn wake_profile() -> [[u16; 2]; 128] {
    let half = |v: f32| mercs2_formats::foliage::f32_bits_to_half(v.to_bits());
    let a = WAKE_PROFILE_HALF_PI - WAKE_PROFILE_TAIL;
    let m = WAKE_PROFILE_HALF_PI / (WAKE_PI - a);
    let p = (WAKE_PI - a * 2.0) * m;
    let mut t = WAKE_PROFILE_FIRST;
    let mut texels = [[0_u16; 2]; 128];
    for i in 0..64 {
        let (first, h) = if a > t {
            let inverse = 1.0_f32 / a;
            let q = inverse * WAKE_PROFILE_HALF_PI * t;
            let cos = f64::from(q).cos() as f32;
            (cos * inverse * WAKE_PROFILE_HALF_PI, f64::from(q).sin() as f32)
        } else {
            let r = t * m + p;
            let sin = f64::from(r).sin();
            let cos = f64::from(r).cos() as f32;
            // The square is taken of the unrounded sine (`fmul st0`), the product of the sine stored as a single.
            (cos * sin as f32 * m * 2.0, (sin * sin) as f32)
        };
        texels[64 + i] = [half(first), half(h)];
        texels[63 - i] = [half(first), half(-0.0 - h)];
        t += WAKE_PROFILE_STEP;
    }
    texels
}

/// `FUN_004820F0` (called by `FUN_00485940`): the index buffer of the wake quads, two triangles per quad over the
/// quad's four corners `b..b + 3`: `(b, b + 1, b + 2)` and `(b + 1, b + 2, b + 3)`, for [`WAKE_QUAD_MAX`] quads.
pub fn wake_indices() -> [u16; WAKE_QUAD_MAX * 6] {
    let mut indices = [0_u16; WAKE_QUAD_MAX * 6];
    for (b, quad) in (0_u16..).step_by(4).zip(indices.chunks_exact_mut(6)) {
        quad.copy_from_slice(&[b, b + 1, b + 2, b + 1, b + 2, b + 3]);
    }
    indices
}

/// A texture the water code looks up by name: the object keeps `pandemic_hash_m2(name)` at `hash_at` and the pool
/// entry at `entry_at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaterNamedTexture {
    pub name: &'static str,
    pub hash_at: usize,
    pub entry_at: usize,
}

/// The wake profile texture `0x482590` makes (name at `0xBAB6EC`), offsets in the wake object.
pub const WAKE_PROFILE_TEXTURE: WaterNamedTexture = WaterNamedTexture { name: "WaterWakeProfile", hash_at: 0x3C, entry_at: 0x38 };

/// The textures of the wake object (`0x482350`; the last one in `0x482510`), in the order they are looked up; the
/// names are at `0xBAB6B4`, `0xBAB6C0`, `0xBAB6D0` and `0xBAB6DC`. The object is the water object's `+0xA30`.
pub const WAKE_OBJECT_TEXTURES: [WaterNamedTexture; 4] = [
    WaterNamedTexture { name: "WaterHeight", hash_at: 0x08, entry_at: 0x0C },
    WaterNamedTexture { name: "WaterHeight2", hash_at: 0x2C, entry_at: 0x30 },
    WaterNamedTexture { name: "WaterNormal", hash_at: 0x14, entry_at: 0x18 },
    WaterNamedTexture { name: "WaterFoamMask", hash_at: 0x20, entry_at: 0x24 },
];

/// The textures the water object makes (`0x485B90`), names at `0xBAC018`, `0xBAC028` and `0xBAAE20`: the reflection
/// target, the depth copy and the colour gradient.
pub const WATER_OBJECT_TEXTURES: [WaterNamedTexture; 3] = [
    WaterNamedTexture { name: "WaterReflection", hash_at: 0x000, entry_at: 0x010 },
    WaterNamedTexture { name: "WaterDepthCopy", hash_at: 0x9A0, entry_at: 0x9AC },
    WaterNamedTexture { name: "WaterGradiant", hash_at: 0x9CC, entry_at: 0x9C8 },
];

/// Texels of the `WaterGradiant` texture (256 x 1, `A8R8G8B8`, `0x485B90`).
pub const WATER_GRADIENT_TEXELS: usize = 256;

/// `FUN_00485B90`: the size of the water's reflection target from the view's size (`+0x2B98`, `+0x2B9C`) and its
/// scale (`+0x2BD4`): each side times the scale in single precision, truncated (`cvttss2si`), then divided by 3.
pub fn reflection_target_size(width: i32, height: i32, scale: f32) -> (i32, i32) {
    let side = |n: i32| {
        let v = n as f32 * scale;
        // `cvttss2si`: a NaN and a value outside the i32 range give `i32::MIN`.
        let whole = if v >= -2_147_483_648.0 && v < 2_147_483_648.0 { v as i32 } else { i32::MIN };
        whole / 3
    };
    (side(width), side(height))
}

/// `FUN_00486240` (called by `FUN_0046A3C0`): while the water settings' byte `+0x608` is set, writes the 256 texels
/// of the settings' table (`+0x208`) into the gradient texture, bytes 0 and 2 of each exchanged. A clear byte leaves
/// the texture as it is.
pub fn write_water_gradient(enabled: u8, table: &[[u8; 4]; WATER_GRADIENT_TEXELS], texels: &mut [[u8; 4]; WATER_GRADIENT_TEXELS]) {
    if enabled == 0 {
        return;
    }
    for (texel, &[b0, b1, b2, b3]) in texels.iter_mut().zip(table) {
        *texel = [b2, b1, b0, b3];
    }
}

/// A texture one of the water materials binds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaterTexture {
    /// `WaterReflection` (the water object's `+0x0`).
    Reflection,
    /// The texture of name hash [`WATER_SEAFOAM_HASH`].
    Seafoam,
    /// `WaterDepthCopy` (`+0x9A0`).
    DepthCopy,
    /// `WaterGradiant` (`+0x9CC`).
    Gradient,
    /// The render view's texture (`[[0xDFC2F8] + 0x2CF0]`).
    View,
    /// `WaterNormal` (the wake object's `+0x14`).
    Normal,
    /// `WaterFoamMask` (the wake object's `+0x20`).
    FoamMask,
}

/// `global_seafoam01`'s name hash (the immediate at `0x484AE9`, `0x484C83`).
pub const WATER_SEAFOAM_HASH: u32 = 0x2873_D252;

/// `[0xBEB774]`: `(1.33 - 1) / (1.33 + 1)`, squared by `0x466010` (`pow(x, [0xB92874] = 2)` in double) into each
/// material's `+0x2C`.
const WATER_REFLECTANCE_ROOT: f32 = f32::from_bits(0x3E11_07B2);

/// One material block of the water object as its constructor writes it: shader constants and texture slots. The
/// offsets in the field docs are within the block.
#[derive(Clone, Debug, PartialEq)]
pub struct WaterMaterial {
    /// The block's offset in the water object.
    pub block: usize,
    /// `+0x00`: ones, or `(0.8, 0.8, 1, 1)`.
    pub constant_00: [f32; 4],
    /// `+0x10` (`[0xB9C174]` three times, then `[0xB9B664]`).
    pub constant_10: [f32; 4],
    /// `+0x20` (`[0xB9852C]`).
    pub constant_20: [f32; 3],
    /// `+0x2C`: [`WATER_REFLECTANCE_ROOT`] squared, the reflectance at normal incidence for index 1.33.
    pub reflectance: f32,
    /// `+0x30`.
    pub constant_30: [f32; 4],
    /// `+0x50` (`[0xBBC7EC]`).
    pub constant_50: f32,
    /// `+0x54` (`[0xBEB778]`).
    pub constant_54: f32,
    /// `+0x58` (`[0xB92A7C]`).
    pub constant_58: f32,
    /// `+0x5C` (`[0xB9B664]`).
    pub constant_5c: f32,
    /// `+0x60`, cleared.
    pub word_60: u32,
    /// `+0xA0`: the block's flags (cleared by `0x84E180`, then or-ed with this).
    pub flags: u16,
    /// The textures bound by `0x84EAB0`, the index being the slot; their number is the word `+0xA2`.
    pub textures: &'static [WaterTexture],
}

/// The textures of the blocks `+0x30` and `+0x1C0`.
const WATER_SURFACE_TEXTURES: [WaterTexture; 7] = [
    WaterTexture::Reflection,
    WaterTexture::Seafoam,
    WaterTexture::DepthCopy,
    WaterTexture::Gradient,
    WaterTexture::View,
    WaterTexture::Normal,
    WaterTexture::FoamMask,
];

/// The five material blocks `FUN_00484840` (called by `FUN_00480290`) fills with constants and textures. They differ
/// in `+0x00`, their flags and their textures.
pub fn water_materials() -> [WaterMaterial; 5] {
    let white = [1.0; 4];
    // Blocks `+0x350` and `+0x810`: `[0xB9852C]` twice, then `[0xB9B664]` twice.
    let c80 = f32::from_bits(0x3F4C_CCCD);
    let tinted = [c80, c80, 1.0, 1.0];
    let block = |block: usize, constant_00: [f32; 4], flags: u16, textures: &'static [WaterTexture]| WaterMaterial {
        block,
        constant_00,
        constant_10: [10.0, 10.0, 10.0, 1.0],
        constant_20: [c80; 3],
        reflectance: f64::from(WATER_REFLECTANCE_ROOT).powf(2.0) as f32,
        constant_30: [0.0, 0.0, 0.0, 1.0],
        constant_50: 0.25,
        constant_54: f32::from_bits(0x3FAA_3D71),
        constant_58: 70.0,
        constant_5c: 1.0,
        word_60: 0,
        flags,
        textures,
    };
    [
        block(0x030, white, 0x40, &WATER_SURFACE_TEXTURES),
        block(0x1C0, white, 0x40, &WATER_SURFACE_TEXTURES),
        block(0x350, tinted, 0x81, &[WaterTexture::View, WaterTexture::Normal]),
        block(0x680, white, 0x40, &[WaterTexture::DepthCopy]),
        block(0x810, tinted, 0x81, &[WaterTexture::DepthCopy]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The free camera's frame (`--free-camera`) carries a view record built the way the gameplay camera's is:
    /// its camera owner ticks the record `RECORD_START` (the free camera's params, no water blend), and the
    /// projection that record builds gives the water's projected grid over a level surface with the eye above it.
    #[test]
    fn the_free_camera_view_builds_the_water_grid() {
        let mut owner = crate::projection::CameraOwner::default();
        let record = owner.tick(&crate::projection::RECORD_START, 100, 1.0 / 60.0);
        let projection = crate::projection::build(&crate::projection::Viewport::full_screen(1280, 720), Some(&record));
        let eye = glam::Vec3::new(0.0, 50.0, 0.0);
        let view = glam::Mat4::look_at_lh(eye, eye + glam::Vec3::Z * 100.0, glam::Vec3::Y);
        let watermap = Watermap::uniform(64, 32.0, 0.0, true);
        let grid = projected_grid(&watermap, 0.0, view, projection).unwrap_or_else(|e| panic!("{e}"));
        assert!(matches!(grid, GridBuild::Visible(_)), "the eye 50 m above the surface sees it: {grid:?}");
    }
}
