//! Ribbons: the band an entity whose template has a `Ribbon` row draws behind itself (a rocket's trail of fire, a shell's, a
//! plane's contrail). A point is added where the entity is each frame it moves; each point lives its `Life`; the band
//! through them is drawn with the row's model's material.
//!
//! Retail: the row's complete `0x0066E810` takes one of 32 ribbon objects (`0x00495150`, table `0x00E90678`) and adds the
//! entity's RtRibbon row (`0x017C0648`); the entity update walks those rows (`0x00676FE3`..`0x00677081`) into
//! `0x00495700` with the frame's time; the vertices are built by `0x00495220`; the row's deactivate `0x0066E960` gives the
//! object back (`0x004956C0`), so the band goes with its entity at once.

use std::collections::{BTreeMap, VecDeque};

use crate::combat::stats::Ribbon;
use mercs2_core::glam::{Mat4, Quat, Vec3};

/// The ribbon objects there are (`cmp eax, 0x20` at `0x00495172`): an entity that finds none free draws no ribbon.
pub const RIBBONS: usize = 0x20;
/// The most points a ribbon keeps (`cmp eax, 0x3F` at `0x00495876`).
const POINTS: usize = 0x3F;

/// One point: where the entity was, its X axis there, and the seconds it still lives.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub pos: Vec3,
    pub across: Vec3,
    pub left: f32,
}

/// One vertex as the vertex buffer holds it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
    /// Red, green, blue, alpha.
    pub colour: [u8; 4],
}

/// An entity's ribbon: its RtRibbon row and the ribbon object's points, the newest first.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub row: Ribbon,
    /// Where the entity was at the last step.
    last: Vec3,
    /// The row's `+0x1C`: no point is added.
    stopped: bool,
    points: VecDeque<Point>,
}

impl Run {
    pub fn new(row: Ribbon, pos: Vec3) -> Run {
        Run { row, last: pos, stopped: row.stopped, points: VecDeque::new() }
    }

    /// `0x00495700`: with `dt` above 0 and the entity faster than `MinimumSpeed` since the last step, a point where it is now;
    /// then every point ages by `dt`, the oldest that have lived going.
    pub fn step(&mut self, pos: Vec3, quat: Quat, dt: f32) {
        if dt > 0.0 {
            let speed = ((self.last - pos) / dt).length();
            self.last = pos;
            if speed > self.row.least_speed && !self.stopped {
                self.points.push_front(Point { pos, across: quat.normalize() * Vec3::X, left: self.row.life });
                self.points.truncate(POINTS);
            }
        }
        // `0x00495660`: one walk from the newest; each point found dead takes one off the end while the walk goes on, so of
        // several that died together half stay a step longer.
        let mut i = 0;
        while i < self.points.len() {
            self.points[i].left -= dt;
            if self.points[i].left <= 0.0 {
                self.points.pop_back();
            }
            i += 1;
        }
    }

    /// `0x00495220`: the band as a triangle strip, two vertices a point from the newest: the point half the width to each side
    /// along its X axis, u 0 and 1, v the way along the band over `Length` (at most 1), the colour from `Color1` for a new
    /// point to `Color0` for one at its end. Fewer than two points draw nothing.
    pub fn vertices(&self, out: &mut Vec<Vertex>) {
        if self.points.len() < 2 {
            return;
        }
        let bytes = |c: u32| [(c >> 16) as u8, (c >> 8) as u8, c as u8, (c >> 24) as u8];
        let (old, new) = (bytes(self.row.old_colour), bytes(self.row.new_colour));
        let mut way = 0.0;
        let mut before: Option<Vec3> = None;
        for p in &self.points {
            way += before.map_or(0.0, |b| (p.pos - b).length());
            before = Some(p.pos);
            let left = (p.left / self.row.life).max(0.0);
            let colour = std::array::from_fn(|i| ((i32::from(new[i]) - i32::from(old[i])) as f32 * left + f32::from(old[i])) as u8);
            let v = (way / self.row.picture_length).min(1.0);
            let half = p.across * self.row.width * 0.5;
            out.push(Vertex { pos: (p.pos - half).to_array(), uv: [0.0, v], colour });
            out.push(Vertex { pos: (p.pos + half).to_array(), uv: [1.0, v], colour });
        }
    }
}

/// One band to draw: the model whose material it draws with, and its strip. (A `Ribbon` row also names the material's node;
/// every shipped ribbon's model is one quad with one material.)
#[derive(Clone, Debug, PartialEq)]
pub struct Strip {
    pub model: u32,
    pub vertices: Vec<Vertex>,
}

/// The ribbons of the awake entities, by key.
#[derive(Clone, Debug, Default)]
pub struct Ribbons {
    runs: BTreeMap<u32, Run>,
}

impl Ribbons {
    /// The complete: `key` draws `row`'s ribbon from `pos` on; false when all [`RIBBONS`] are in use.
    pub fn start(&mut self, key: u32, row: Ribbon, pos: [f32; 3]) -> bool {
        if self.runs.len() >= RIBBONS && !self.runs.contains_key(&key) {
            return false;
        }
        self.runs.insert(key, Run::new(row, Vec3::from(pos)));
        true
    }

    /// `mov byte [row+0x1C], 0` (`0x0051B712`, `0x0051BEC2`, the release of a thrown object): `key`'s ribbon, which waited
    /// (`DisabledAtStart`), adds points from now on. False when `key` has no ribbon.
    pub fn enable(&mut self, key: u32) -> bool {
        match self.runs.get_mut(&key) {
            Some(run) => {
                run.stopped = false;
                true
            }
            None => false,
        }
    }

    /// The deactivate: `key`'s ribbon goes.
    pub fn end(&mut self, key: u32) {
        self.runs.remove(&key);
    }

    pub fn len(&self) -> usize {
        self.runs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    /// One frame of every ribbon, its entity where `frame_of` finds it; one whose entity has no frame only ages.
    pub fn step(&mut self, dt: f32, frame_of: impl Fn(u32) -> Option<([f32; 3], [f32; 4])>) {
        for (&key, run) in &mut self.runs {
            let (pos, quat) = frame_of(key).map_or((run.last, Quat::IDENTITY), |(p, q)| (Vec3::from(p), Quat::from_array(q)));
            run.step(pos, quat, dt);
        }
    }

    /// The bands of this frame.
    pub fn strips(&self) -> Vec<Strip> {
        self.runs
            .values()
            .map(|run| {
                let mut vertices = Vec::new();
                run.vertices(&mut vertices);
                Strip { model: run.row.model, vertices }
            })
            .filter(|s| !s.vertices.is_empty())
            .collect()
    }
}

/// The GPU side: the frame's strips in one vertex buffer, and a pipeline per target format, blend state and cull mode.
pub struct RibbonPass {
    shader: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    camera: wgpu::Buffer,
    camera_bind: wgpu::BindGroup,
    vertices: wgpu::Buffer,
    capacity: u64,
    pipelines: std::collections::HashMap<(wgpu::TextureFormat, mercs2_formats::texture::MaterialBlend, Option<wgpu::Face>), wgpu::RenderPipeline>,
}

impl RibbonPass {
    /// `material` is the model draws' material bind group layout, whose bindings 0 and 2 the ribbon reads.
    pub fn new(device: &wgpu::Device, material: &wgpu::BindGroupLayout) -> RibbonPass {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("ribbon"), source: wgpu::ShaderSource::Wgsl(include_str!("ribbon.wgsl").into()) });
        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ribbon camera"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let camera = device.create_buffer(&wgpu::BufferDescriptor { label: Some("ribbon camera"), size: 64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let camera_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ribbon camera"),
            layout: &camera_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: camera.as_entire_binding() }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("ribbon"), bind_group_layouts: &[Some(&camera_layout), Some(material)], immediate_size: 0 });
        let capacity = (2 * POINTS * std::mem::size_of::<Vertex>()) as u64;
        RibbonPass { shader, layout, camera, camera_bind, vertices: Self::buffer(device, capacity), capacity, pipelines: Default::default() }
    }

    fn buffer(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor { label: Some("ribbon vertices"), size, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
    }

    /// The pipeline drawing into `format` with the material's `blend` and `cull` ([`crate::render::wgpu_blend`]): the scene's
    /// depth tested and not written, as every blended material.
    pub fn ensure(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat, blend: mercs2_formats::texture::MaterialBlend, cull: Option<wgpu::Face>) -> Result<(), String> {
        if self.pipelines.contains_key(&(format, blend, cull)) {
            return Ok(());
        }
        let state = crate::render::wgpu_blend(blend)?;
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ribbon"),
            layout: Some(&self.layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vs_ribbon"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Unorm8x4],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some("fs_ribbon"),
                targets: &[Some(wgpu::ColorTargetState { format, blend: Some(state), write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, cull_mode: cull, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: crate::render::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        self.pipelines.insert((format, blend, cull), pipeline);
        Ok(())
    }

    /// Upload this frame's `strips`, one after the other, and the view.
    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, view_proj: &Mat4, strips: &[Strip]) {
        let all: Vec<Vertex> = strips.iter().flat_map(|s| s.vertices.iter().copied()).collect();
        if all.is_empty() {
            return;
        }
        let bytes: &[u8] = bytemuck::cast_slice(&all);
        if bytes.len() as u64 > self.capacity {
            self.capacity = (bytes.len() as u64).next_power_of_two();
            self.vertices = Self::buffer(device, self.capacity);
        }
        queue.write_buffer(&self.vertices, 0, bytes);
        queue.write_buffer(&self.camera, 0, bytemuck::cast_slice(&view_proj.to_cols_array()));
    }

    /// Draw `range` of the uploaded vertices with a material's bind group.
    pub fn draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, format: wgpu::TextureFormat, blend: mercs2_formats::texture::MaterialBlend, cull: Option<wgpu::Face>, material: &'a wgpu::BindGroup, range: std::ops::Range<u32>) {
        let Some(pipeline) = self.pipelines.get(&(format, blend, cull)) else { return };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &self.camera_bind, &[]);
        pass.set_bind_group(1, material, &[]);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.draw(range, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;

    /// `global_ribbon_RPG`'s row.
    fn rpg() -> Ribbon {
        Ribbon { model: 0x64B3_6887, material: 0xC215_972F, old_colour: 0xFFFF_FFFF, new_colour: 0xFFFF_FFFF, life: 0.3, picture_length: 6.0, width: 0.25, least_speed: 0.0, stopped: false }
    }

    /// A rocket at 50 m/s: a point a frame, 18 of them alive, so a band 14 m long whose picture ends 6 m behind the rocket;
    /// 25 cm across along the rocket's X axis.
    #[test]
    fn a_rocket_draws_a_band_of_its_last_points() {
        let mut run = Run::new(rpg(), Vec3::ZERO);
        let mut strip = Vec::new();
        run.vertices(&mut strip);
        assert!(strip.is_empty());
        for i in 1..=60 {
            run.step(Vec3::Z * 50.0 * DT * i as f32, Quat::IDENTITY, DT);
        }
        assert!((17..=19).contains(&run.points.len()), "{}", run.points.len());
        run.vertices(&mut strip);
        assert_eq!(strip.len(), 2 * run.points.len());
        let head = 50.0 * DT * 60.0;
        assert_eq!((strip[0].pos, strip[0].uv), ([-0.125, 0.0, head], [0.0, 0.0]));
        assert_eq!((strip[1].pos, strip[1].uv), ([0.125, 0.0, head], [1.0, 0.0]));
        let step = 50.0 * DT / 6.0;
        assert!((strip[2].uv[1] - step).abs() < 1e-5 && (strip[6].uv[1] - 3.0 * step).abs() < 1e-5);
        assert_eq!(strip.last().unwrap().uv, [1.0, 1.0], "past 6 m the picture's end");
        assert!(strip.iter().all(|v| v.colour == [255; 4]));
        // It stands: no new point, and the band is gone within a little more than its life.
        for _ in 0..40 {
            run.step(Vec3::Z * head, Quat::IDENTITY, DT);
        }
        assert!(run.points.is_empty());
    }

    /// The colour goes from `Color1` to `Color0` with the life, byte by byte (a D3DCOLOR is 0xAARRGGBB); a ribbon that waits
    /// adds no point, and nor does one slower than its least speed.
    #[test]
    fn a_point_fades_to_the_old_colour_and_a_stopped_ribbon_adds_none() {
        let row = Ribbon { old_colour: 0x0000_0000, new_colour: 0xFF80_4020, life: 1.0, ..rpg() };
        let mut run = Run::new(row, Vec3::ZERO);
        run.step(Vec3::X, Quat::IDENTITY, 0.5);
        run.step(Vec3::X * 2.0, Quat::IDENTITY, 0.25);
        let mut strip = Vec::new();
        run.vertices(&mut strip);
        assert_eq!(strip.iter().map(|v| v.colour).collect::<Vec<_>>(), [[96, 48, 24, 191], [96, 48, 24, 191], [32, 16, 8, 63], [32, 16, 8, 63]]);
        for row in [Ribbon { stopped: true, ..rpg() }, Ribbon { least_speed: 100.0, ..rpg() }] {
            let mut run = Run::new(row, Vec3::ZERO);
            run.step(Vec3::X, Quat::IDENTITY, DT);
            assert!(run.points.is_empty(), "60 m/s");
        }
    }

    /// `global_ribbon_grenade` waits (`DisabledAtStart`) while the grenade is in the hand, however fast it moves; the release
    /// clears the row's `+0x1C` (`0x51BEC2`) and the next faster-than-`MinimumSpeed` step adds a point.
    #[test]
    fn an_enabled_ribbon_adds_points_where_a_waiting_one_added_none() {
        let row = Ribbon { least_speed: 1.0, stopped: true, life: 1.225, ..rpg() };
        let mut r = Ribbons::default();
        assert!(r.start(5, row, [0.0; 3]));
        let at = |x: f32| move |_: u32| Some(([x, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]));
        r.step(DT, at(1.0));
        r.step(DT, at(2.0));
        assert!(r.strips().is_empty(), "waiting: no point at 60 m/s");
        assert!(!r.enable(9), "a key with no ribbon");
        assert!(r.enable(5));
        r.step(DT, at(3.0));
        r.step(DT, at(4.0));
        assert_eq!(r.strips().len(), 1, "two points make a band");
    }

    /// 32 entities have a ribbon at once; the next has none until one ends.
    #[test]
    fn there_are_thirty_two_ribbons() {
        let mut r = Ribbons::default();
        assert!((0..32).all(|k| r.start(k, rpg(), [0.0; 3])));
        assert!(!r.start(32, rpg(), [0.0; 3]));
        r.end(7);
        assert!(r.start(32, rpg(), [0.0; 3]) && r.len() == 32);
        r.step(DT, |k| (k != 3).then_some(([1.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0])));
        r.step(DT, |_| Some(([2.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0])));
        assert_eq!(r.strips().len(), 31, "the one whose entity had no frame has one point");
    }
}
