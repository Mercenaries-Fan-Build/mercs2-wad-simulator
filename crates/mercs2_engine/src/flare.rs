//! The lamp glow: the flare pass of the HDR post chain (`FUN_0074EDD0` draws it between the bloom pyramid and the
//! luminance chain of `FUN_0074F8D0`; its pixel program is `PgHDRFlareFP`, record 217 of `shader3Low.bin`).
//!
//! Each awake entity with a `FlareObject` row ([`mercs2_formats::render_node::FlareObject`]) is one flare: the
//! driver turns its world position into a screen rectangle and the constants c1..c8 of the pixel program
//! ([`flare_constants`]), and the program draws the quad additively (`ONE`, `ONE`, `ADD`) into the scene colour,
//! reading the scene copy `ColorBufferCopy` made at the start of the pyramid ([`flare_pixel`] is its listing).

use mercs2_formats::render_node::FlareObject;

/// The list holds at most 256 flares (`DAT_019957D0`).
pub const MAX_FLARES: usize = 256;

/// c8 of a lamp (`byte [s+0x3C0] == 0`): `(DAT_00B92958, DAT_00BEAFA0, DAT_00BEAF9C, DAT_00B929D8)`.
pub const LAMP_C8: [f32; 4] = [0.002, 0.0016, 0.0013, 0.001];

/// The pixel program's constant of the tap offset: `0.7` texels (`c10.x`); `flare.wgsl` holds the same three.
#[cfg(test)]
const TAP_OFFSET: f32 = 0.7;
/// The pixel program's threshold: the scene's colour above `0.8` is what glows (`c10.y`).
#[cfg(test)]
const THRESHOLD: f32 = 0.8;
/// The pixel program's output scale (`c10.w`).
#[cfg(test)]
const OUT_SCALE: f32 = 0.6;

/// The texture of a row with hash 0: the string at `0xBAAC68`, `radial_flare` (`0x7CD08DD1`, DXT5).
pub fn radial_flare_hash() -> u32 {
    mercs2_formats::hash::pandemic_hash_m2("radial_flare")
}

/// One awake flare: the entity's row and its world position (the flare node's world matrix is the entity's).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlareInput {
    pub row: FlareObject,
    pub pos: [f32; 3],
}

/// The pixel program's constants c1..c8 of one flare (`srect`, `colormod`, `brightpow`, `rotX0`, `rotY0`, `rotX1`,
/// `rotY1`, `scaleset`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlareConstants {
    pub c1: [f32; 4],
    pub c2: [f32; 4],
    pub c3: [f32; 4],
    pub c4: [f32; 4],
    pub c5: [f32; 4],
    pub c6: [f32; 4],
    pub c7: [f32; 4],
    pub c8: [f32; 4],
}

impl FlareConstants {
    /// c1..c8 in register order, the layout of the pass's uniform block.
    pub fn registers(&self) -> [[f32; 4]; 8] {
        [self.c1, self.c2, self.c3, self.c4, self.c5, self.c6, self.c7, self.c8]
    }
}

/// The size at distance `d` (`FUN_0074EDD0` `0x74EF7E..0x74F00F`): `t = (clamp(d, near, far) - near) / (far -
/// near)`, size = near size + (far size - near size) * t, per axis.
pub fn flare_size(row: &FlareObject, d: f32) -> [f32; 2] {
    let c = d.max(row.near).min(row.far);
    let t = (c - row.near) / (row.far - row.near);
    [0, 1].map(|i| row.near_size[i] + (row.far_size[i] - row.near_size[i]) * t)
}

/// Rows of a rotation by `theta`: `(cos, sin, 0, 0)` and `(-sin, cos, 0, 0)` (`D3DXMatrixRotationZ`).
fn rotation_rows(theta: f32) -> ([f32; 4], [f32; 4]) {
    let (s, c) = theta.sin_cos();
    ([c, s, 0.0, 0.0], [-s, c, 0.0, 0.0])
}

/// The two ray angles of a row (`s+0x3B0`, `s+0x3B4`). A row's angles start at 0 and move by `FUN_0085BC50(..) *
/// spin` a frame (`0x74F539..0x74F5A6`); that noise function is not ported, so a row with a spin rate (Flare0
/// `0x80008DC3`, the sun) keeps its rays at 0 and the port says so once.
pub fn ray_angles(row: &FlareObject) -> [f32; 2] {
    static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if row.spin != 0.0 && !LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!("[flare] a FlareObject row turns its rays (spin {}): FUN_0085BC50, the ray rate, is unported (stream: lights); its rays stay at angle 0", row.spin);
    }
    [0.0; 2]
}

/// The constants of one flare, or `None` when it is not drawn. `d` is the distance `|pos * View|`, `clip` is
/// `pos * ViewProj` (the view-projection already holds the view), `screen` the view's `(width, height)`.
/// `angles` are the two ray angles (`s+0x3B0`, `s+0x3B4`).
///
/// Not drawn: `W <= 0` (the scene's visible walk keeps those out of the list), or the rectangle off the screen
/// (`0x74F1EC..0x74F277`): its pixel centre `(cx * W, cy * H)` and half extents `(size.x * H, size.y * H)` (both by the
/// screen height) lie wholly outside `0..W` x `0..H`.
pub fn flare_constants(row: &FlareObject, angles: [f32; 2], d: f32, clip: [f32; 4], screen: (f32, f32)) -> Option<FlareConstants> {
    if clip[3].is_nan() || clip[3] <= 0.0 {
        return None;
    }
    let size = flare_size(row, d);
    let c1 = [(clip[0] / clip[3] + 1.0) * 0.5, (1.0 - clip[1] / clip[3]) * 0.5, 2.0 * size[0], 2.0 * size[1]];
    let (w, h) = screen;
    let (px, py, hx, hy) = (c1[0] * w, c1[1] * h, size[0] * h, size[1] * h);
    let on_screen = px + hx >= 0.0 && px - hx <= w && py + hy >= 0.0 && py - hy <= h;
    if !on_screen {
        return None;
    }
    let (c4, c5) = rotation_rows(angles[0]);
    let (c6, c7) = rotation_rows(angles[1]);
    let v4 = |v: [f32; 3]| [v[0], v[1], v[2], 0.0];
    Some(FlareConstants { c1, c2: v4(row.colour), c3: v4(row.power), c4, c5, c6, c7, c8: LAMP_C8 })
}

/// `PgHDRFlareFP`'s listing for the fragment at quad uv `uv`. `scene` is `hdrMapLR` (s1) and `map` is `flareMap`
/// (s0), each sampled at a texture coordinate. `viewport` is c0 = `(W, H, 1/W, 1/H)`.
#[cfg(test)]
pub fn flare_pixel(uv: [f32; 2], c: &FlareConstants, viewport: [f32; 4], scene: &dyn Fn([f32; 2]) -> [f32; 3], map: &dyn Fn([f32; 2]) -> [f32; 3]) -> [f32; 3] {
    let p = [uv[0] * 2.0 - 1.0, uv[1] * 2.0 - 1.0];
    let off = [TAP_OFFSET * viewport[2], TAP_OFFSET * viewport[3]];
    let mut glow = [0.0f32; 3];
    for k in c.c8 {
        let at = [c.c1[0] + p[0] * k * c.c1[2] + off[0], c.c1[1] + p[1] * k * c.c1[3] + off[1]];
        let s = scene(at);
        for i in 0..3 {
            glow[i] += (s[i] - THRESHOLD).max(0.0);
        }
    }
    let q = [uv[0] - 0.5, uv[1] - 0.5];
    let tap = |x: [f32; 4], y: [f32; 4]| map([x[0] * q[0] + x[1] * q[1] + x[2] + 0.5, y[0] * q[0] + y[1] * q[1] + y[2] + 0.5]);
    let (a, b) = (tap(c.c4, c.c5), tap(c.c6, c.c7));
    let mut out = [0.0f32; 3];
    for i in 0..3 {
        let f = (a[i] + b[i]) * 0.5;
        let boost = if f > 0.0 { (f.ln() * c.c3[i]).exp() } else { 0.0 };
        out[i] = glow[i] * c.c2[i] * f * OUT_SCALE * boost;
    }
    out
}

/// The uniform block of the pass: c0 `viewport`, then one [`FlareConstants::registers`] per flare.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Block {
    viewport: [f32; 4],
    flares: [[[f32; 4]; 8]; MAX_FLARES],
}

/// The flare pipeline: one instanced strip of four vertices per flare, blended `ONE`, `ONE`, `ADD` into the HDR
/// scene colour.
pub struct FlarePass {
    pipe: wgpu::RenderPipeline,
    block: wgpu::Buffer,
    block_bind: wgpu::BindGroup,
    tex_bgl: wgpu::BindGroupLayout,
    count: std::cell::Cell<u32>,
}

impl FlarePass {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> FlarePass {
        let block = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("flare block"),
            size: std::mem::size_of::<Block>() as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let block_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("flare block bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let tex = |binding| wgpu::BindGroupLayoutEntry {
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
            label: Some("flare tex bgl"),
            entries: &[
                tex(0),
                tex(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let block_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("flare block bind"),
            layout: &block_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: block.as_entire_binding() }],
        });
        let shader = device.create_shader_module(wgpu::include_wgsl!("flare.wgsl"));
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("flare pipeline layout"),
            bind_group_layouts: &[Some(&block_bgl), Some(&tex_bgl)],
            immediate_size: 0,
        });
        let one = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add };
        let pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("flare"),
            layout: Some(&layout),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_flare"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_flare"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState { color: one, alpha: one }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, cull_mode: None, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        FlarePass { pipe, block, block_bind, tex_bgl, count: std::cell::Cell::new(0) }
    }

    /// The texture group: `flareMap` (s0), the scene copy `hdrMapLR` (s1) and the sampler.
    pub fn tex_bind(&self, device: &wgpu::Device, flare_map: &wgpu::TextureView, scene: &wgpu::TextureView, sampler: &wgpu::Sampler) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("flare tex bind"),
            layout: &self.tex_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(flare_map) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(scene) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            ],
        })
    }

    /// This frame's flares (at most [`MAX_FLARES`]; the rest are dropped, as the list holds 256) and the target's
    /// `(width, height)` for c0.
    pub fn set(&self, queue: &wgpu::Queue, flares: &[FlareConstants], (w, h): (u32, u32)) {
        let n = flares.len().min(MAX_FLARES);
        let mut block = Block { viewport: [w as f32, h as f32, 1.0 / w as f32, 1.0 / h as f32], flares: [[[0.0; 4]; 8]; MAX_FLARES] };
        for (slot, f) in block.flares.iter_mut().zip(flares) {
            *slot = f.registers();
        }
        queue.write_buffer(&self.block, 0, bytemuck::bytes_of(&block));
        self.count.set(n as u32);
    }

    /// How many flares this frame draws.
    pub fn count(&self) -> u32 {
        self.count.get()
    }

    /// Draw this frame's flares additively into `target`.
    pub fn draw(&self, encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView, tex_bind: &wgpu::BindGroup) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("flares"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipe);
        pass.set_bind_group(0, &self.block_bind, &[]);
        pass.set_bind_group(1, tex_bind, &[]);
        pass.draw(0..4, 0..self.count.get());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The seven flares of the new-game capture (`20261103_new-game-first-mission-start.dmp`, v1.0): the struct's
    /// position `+0x70` and its row at `+0x1E0`, the frame's view matrix (view 1, `+0xAB0`) and view-projection
    /// (`+0xB70`) as row-vector matrices (words), and c1 of the packets 1425..1431.
    struct Flare {
        pos: [f32; 3],
        row: FlareObject,
        c1: [f32; 4],
        /// The tolerance the notes give for this packet's c1: the boat's two lamps moved after the draw.
        tol: f32,
    }

    fn matrix(words: [[u32; 4]; 4]) -> [[f32; 4]; 4] {
        words.map(|r| r.map(f32::from_bits))
    }

    fn view() -> [[f32; 4]; 4] {
        matrix([
            [0x3f46_e036, 0x3e1f_85df, 0x3f1c_2f85, 0],
            [0xb280_0001, 0x3f78_0aa6, 0xbe7d_5778, 0],
            [0xbf21_3263, 0x3e44_cf87, 0x3f40_b179, 0],
            [0x4525_446f, 0xc2be_0c1d, 0xc3f8_ead1, 0x3f80_0000],
        ])
    }

    fn view_proj() -> [[f32; 4]; 4] {
        matrix([
            [0xbf85_6f07, 0x3ebe_46ab, 0x3f1c_4030, 0x3f1c_2f85],
            [0x32ab_c2b6, 0x4013_ee04, 0xbe7d_7281, 0xbe7d_5778],
            [0x3f58_4e85, 0x3eea_c08e, 0x3f40_c609, 0x3f40_b179],
            [0xc55d_c4d2, 0xc362_af5b, 0xc3f9_856f, 0xc3f8_ead1],
        ])
    }

    /// `v * M` for a row vector `(x, y, z, 1)`.
    fn transform(p: [f32; 3], m: &[[f32; 4]; 4]) -> [f32; 4] {
        std::array::from_fn(|j| p[0] * m[0][j] + p[1] * m[1][j] + p[2] * m[2][j] + m[3][j])
    }

    fn row(far_size: f32, near_size: f32, near: f32, far: f32, colour: [f32; 3], power: f32, spin: f32) -> FlareObject {
        FlareObject { colour, power: [power; 3], far_size: [far_size, far_size, 0.0], near_size: [near_size, near_size, 0.0], near, far, spin, texture: 0 }
    }

    fn capture() -> Vec<Flare> {
        let lamp = row(0.08, 0.6, 6.0, 40.0, [0.82, 0.81, 0.85], 1.0, 0.0);
        let boat = row(0.01, 0.4, 4.0, 20.0, [0.82, 0.81, 0.85], 1.0, 0.0);
        let sun = row(0.41, 0.41, 0.0, 1.0, [0.01; 3], 3.0, 0.001);
        vec![
            Flare { pos: [658898.0625, 247393.96875, 380328.1875], row: sun, c1: [0.205490, -0.290698, 0.82, 0.82], tol: 2e-6 },
            Flare { pos: [-1496.6475830078125, -31.6265869140625, 2689.150146484375], row: lamp, c1: [0.728711, 0.196483, 0.16, 0.16], tol: 2e-6 },
            Flare { pos: [-1437.0943603515625, -31.803253173828125, 2686.494384765625], row: lamp, c1: [0.667641, 0.196760, 0.16, 0.16], tol: 2e-6 },
            Flare { pos: [-1498.3895263671875, -18.95087432861328, 2363.217529296875], row: lamp, c1: [0.514121, 0.155185, 0.16, 0.16], tol: 2e-6 },
            Flare { pos: [-1441.7900390625, -23.12985610961914, 2375.939208984375], row: lamp, c1: [0.454684, 0.171893, 0.16, 0.16], tol: 2e-6 },
            Flare { pos: [-1730.4197998046875, -34.47209548950195, 2065.484130859375], row: boat, c1: [0.541520, 0.625096, 0.520043, 0.520043], tol: 2e-5 },
            Flare { pos: [-1729.539306640625, -34.462486267089844, 2064.765869140625], row: boat, c1: [0.462666, 0.624135, 0.520548, 0.520548], tol: 2e-5 },
        ]
    }

    /// c1 of the captured packets from the seven structs and the frame's matrices: the centre from `pos *
    /// ViewProj`, the size from `|pos * View|`. The packets print six places; the boat's lamps moved after the draw.
    #[test]
    fn c1_matches_the_captured_packets() {
        let (v, vp) = (view(), view_proj());
        for (i, f) in capture().iter().enumerate() {
            let pv = transform(f.pos, &v);
            let d = (pv[0] * pv[0] + pv[1] * pv[1] + pv[2] * pv[2]).sqrt();
            let c = flare_constants(&f.row, [0.0; 2], d, transform(f.pos, &vp), (1600.0, 900.0)).unwrap_or_else(|| panic!("packet {}: not drawn", 1425 + i));
            for k in 0..4 {
                assert!((c.c1[k] - f.c1[k]).abs() < f.tol, "packet {} c1[{k}]: {} against the captured {}", 1425 + i, c.c1[k], f.c1[k]);
            }
        }
    }

    /// c2, c3, c4..c7 and c8 of the lamps (packet 1426, `0x80008622`): bit for bit, `-0` included.
    #[test]
    fn the_other_constants_match_the_captured_lamp() {
        let f = &capture()[1];
        let (v, vp) = (view(), view_proj());
        let pv = transform(f.pos, &v);
        let d = (pv[0] * pv[0] + pv[1] * pv[1] + pv[2] * pv[2]).sqrt();
        let c = flare_constants(&f.row, [0.0; 2], d, transform(f.pos, &vp), (1600.0, 900.0)).unwrap();
        let bits = |v: [f32; 4]| v.map(f32::to_bits);
        assert_eq!(bits(c.c2), bits([0.82, 0.81, 0.85, 0.0]));
        assert_eq!(bits(c.c3), bits([1.0, 1.0, 1.0, 0.0]));
        assert_eq!(bits(c.c4), bits([1.0, 0.0, 0.0, 0.0]));
        assert_eq!(bits(c.c5), bits([-0.0, 1.0, 0.0, 0.0]));
        assert_eq!(bits(c.c6), bits(c.c4));
        assert_eq!(bits(c.c7), bits(c.c5));
        assert_eq!(bits(c.c8), bits([0.002, 0.0016, 0.0013, 0.001]));
    }

    #[test]
    fn the_default_texture_is_radial_flare() {
        assert_eq!(radial_flare_hash(), 0x7CD0_8DD1);
    }

    /// A rectangle wholly off the screen is not drawn, and neither is a flare behind the camera.
    #[test]
    fn off_screen_and_behind_flares_are_skipped() {
        let r = row(0.08, 0.6, 6.0, 40.0, [1.0; 3], 1.0, 0.0);
        let screen = (1600.0, 900.0);
        assert!(flare_constants(&r, [0.0; 2], 50.0, [0.0, 0.0, 1.0, 1.0], screen).is_some(), "the centre");
        assert!(flare_constants(&r, [0.0; 2], 50.0, [5.0, 0.0, 1.0, 1.0], screen).is_none(), "far to the right (cx = 3)");
        assert!(flare_constants(&r, [0.0; 2], 50.0, [0.0, 0.0, -1.0, -1.0], screen).is_none(), "W < 0");
        assert!(flare_constants(&r, [0.0; 2], 50.0, [0.0, 0.0, 0.0, 0.0], screen).is_none(), "W = 0");
        // Half extents are size * H = 0.08 * 900 = 72 px: a centre 70 px left of the screen still shows its right edge.
        let x = (-70.0 / 1600.0) * 2.0 - 1.0;
        assert!(flare_constants(&r, [0.0; 2], 50.0, [x, 0.0, 1.0, 1.0], screen).is_some());
        let x = (-80.0 / 1600.0) * 2.0 - 1.0;
        assert!(flare_constants(&r, [0.0; 2], 50.0, [x, 0.0, 1.0, 1.0], screen).is_none());
    }

    /// The size lerp: the near size at `near` and closer, the far size at `far` and beyond, the middle between.
    #[test]
    fn the_size_lerps_between_near_and_far() {
        let r = row(0.08, 0.6, 6.0, 40.0, [1.0; 3], 1.0, 0.0);
        assert_eq!(flare_size(&r, 1.0), [0.6, 0.6]);
        assert_eq!(flare_size(&r, 6.0), [0.6, 0.6]);
        // The lerp's own rounding: the capture holds 0.07999998331069946 for the far size 0.08.
        assert_eq!(flare_size(&r, 40.0), [0.079_999_98, 0.079_999_98]);
        assert_eq!(flare_size(&r, 5000.0), [0.079_999_98, 0.079_999_98]);
        let mid = flare_size(&r, 23.0)[0];
        assert!((mid - 0.34).abs() < 1e-6, "{mid}");
    }

    /// The listing evaluated by hand. c1 = (0.5, 0.5, 0.16, 0.16), W = 1600, scene.r = 1000 x, scene.g = 0.9,
    /// scene.b = 0, a flare map of 1: at uv (1, 0.5), p = (1, 0), the tap k is at x_k = 0.5 + c8_k * 0.16 + 0.7 / 1600,
    /// the red sum is 1000 * (4 * 0.5004375 + 0.16 * 0.0059) - 4 * 0.8 = 1999.494, the green 4 * (0.9 - 0.8) = 0.4, the
    /// blue 0; out = 0.6 * H * c2 * 1 * 1^c3.
    #[test]
    fn the_pixel_program_matches_a_hand_evaluation() {
        let r = row(0.08, 0.6, 6.0, 40.0, [0.82, 0.81, 0.85], 1.0, 0.0);
        let c = flare_constants(&r, [0.0; 2], 50.0, [0.0, 0.0, 1.0, 1.0], (1600.0, 900.0)).unwrap();
        assert_eq!(c.c1, [0.5, 0.5, 0.159_999_97, 0.159_999_97]);
        let out = flare_pixel([1.0, 0.5], &c, [1600.0, 900.0, 1.0 / 1600.0, 1.0 / 900.0], &|at| [1000.0 * at[0], 0.9, 0.0], &|_| [1.0; 3]);
        let want = [0.6 * 1999.494 * 0.82, 0.6 * 0.4 * 0.81, 0.0];
        assert!((out[0] - want[0]).abs() < 0.01, "{} against {}", out[0], want[0]);
        assert!((out[1] - want[1]).abs() < 1e-4, "{} against {}", out[1], want[1]);
        assert_eq!(out[2], 0.0);
        // A flat scene of 1.8 (H = 4 per channel) and a flare map of 0.5: out = 0.6 * 4 * c2 * 0.5 * 0.5^1.
        let out = flare_pixel([0.5, 0.5], &c, [1600.0, 900.0, 1.0 / 1600.0, 1.0 / 900.0], &|_| [1.8; 3], &|_| [0.5; 3]);
        for (o, w) in out.iter().zip([0.6 * 0.82, 0.6 * 0.81, 0.6 * 0.85]) {
            assert!((o - w).abs() < 1e-5, "{o} against {w}");
        }
        // A scene at or under 0.8, or a black flare map, gives nothing.
        assert_eq!(flare_pixel([0.5, 0.5], &c, [1600.0, 900.0, 1.0 / 1600.0, 1.0 / 900.0], &|_| [0.8; 3], &|_| [1.0; 3]), [0.0; 3]);
        assert_eq!(flare_pixel([0.5, 0.5], &c, [1600.0, 900.0, 1.0 / 1600.0, 1.0 / 900.0], &|_| [5.0; 3], &|_| [0.0; 3]), [0.0; 3]);
    }
}
