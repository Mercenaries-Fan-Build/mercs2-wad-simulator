//! Draws the in-game widget tree's Image and Sprite widgets: each a textured quad over its corrected rect
//! in the widget's colour, as the widget pass `FUN_00619760` draws them (`0x0061980B..0x00619B30`).
//!
//! Image and Sprite share one draw, vtable `+0x04` = `0x0061D070` (Image vtable `0x00BBC878`, Sprite
//! vtable `0x00BBCA68`, both entry 1): it reads the corrected rect (vtable `+0x20`) and the colour
//! (`+0x4C`), skips a degenerate rect, and hands `0x006179A0` the rect, the texture handle `+0x130`, the
//! texture coordinates `+0x140..+0x14C`, the rotation `+0x150` and the pixel aspect
//! `[[0x00DFC2F8]+0x2BD0]`. `0x006179A0` builds four vertices, in the order
//! `(x1,y1) (x1,y2) (x2,y1) (x2,y2)`, each with the colour in its vertex; a texture handle of 0 takes the
//! branch at `0x00617D26` with no texture bound.
//!
//! Not drawn here: Text, Flash, Minimap (later parts of the HUD stream), and the Image forms that need
//! code the port has no data for: a tiled Image (`+0x1B8`, `0x0061E6B0`) and a filled one
//! (`+0x19C`/`+0x1A0`, `0x0061DB20`/`0x0061E0A0`). A tiled Image is a hard error.

use std::collections::HashMap;

use wgpu::util::DeviceExt;

use crate::gfx_pass::GfxImages;
use crate::widgets::{WidgetKind, WidgetTree};

const SHADER: &str = r#"
struct Out { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32>, @location(1) color: vec4<f32> }
@vertex fn vs(@location(0) pos: vec2<f32>, @location(1) uv: vec2<f32>, @location(2) color: vec4<f32>) -> Out {
    var o: Out;
    o.pos = vec4<f32>(pos, 0.0, 1.0);
    o.uv = uv;
    o.color = color;
    return o;
}
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@fragment fn fs(i: Out) -> @location(0) vec4<f32> { return textureSample(tex, samp, i.uv) * i.color; }
"#;

/// One widget's quad: what `0x006179A0` is handed.
#[derive(Clone, Debug, PartialEq)]
pub struct WidgetQuad {
    /// The texture's name; `None` is the nil texture (handle 0).
    pub texture: Option<String>,
    /// The corrected rect `[x1, y1, x2, y2]`, in pixels of the target.
    pub rect: [f32; 4],
    /// `+0x140..+0x14C`, `(u0, v0, u1, v1)`.
    pub uv: [f32; 4],
    /// The widget's RGBA, 0..1.
    pub color: [f32; 4],
    /// `+0x150`, radians.
    pub rotation: f32,
    /// `[[0x00DFC2F8]+0x2BD0]`: the viewport table's pixel aspect.
    pub aspect: f32,
}

impl WidgetQuad {
    /// The four corners in vertex order `(x1,y1) (x1,y2) (x2,y1) (x2,y2)`. A rotation other than exactly 0
    /// (`0x00617B29`) turns each about the rect's centre (`x1 + (x2-x1)*0.5`, `0x00617AD7..0x00617B09`),
    /// the offset's x divided by the aspect before the turn and multiplied by it after (`0x00617B6B`,
    /// `0x00617BFE`). INFERRED: the turn is a rotation about +Z by `rotation` (the exe builds it from a
    /// sine table, `0x00823AE0`, 8192 steps to the turn; this uses the exact sine), so a positive angle
    /// runs clockwise on a y-down screen.
    pub fn corners(&self) -> [[f32; 2]; 4] {
        let [x1, y1, x2, y2] = self.rect;
        let mut c = [[x1, y1], [x1, y2], [x2, y1], [x2, y2]];
        if self.rotation != 0.0 {
            let cx = (x2 - x1) * 0.5 + x1;
            let cy = (y2 - y1) * 0.5 + y1;
            let (s, k) = self.rotation.sin_cos();
            for p in &mut c {
                let dx = (p[0] - cx) / self.aspect;
                let dy = p[1] - cy;
                p[0] = (dx * k - dy * s) * self.aspect + cx;
                p[1] = dx * s + dy * k + cy;
            }
        }
        c
    }

    /// The four texture coordinates in vertex order.
    pub fn uvs(&self) -> [[f32; 2]; 4] {
        let [u0, v0, u1, v1] = self.uv;
        [[u0, v0], [u0, v1], [u1, v0], [u1, v1]]
    }
}

/// The texture coordinates of a Sprite's frame (`0x006222A0`): the sheet is `floor(texture / frame)`
/// frames wide (`0x00622330` stores the counts at `+0x1D4`/`+0x1D8`), frame `n` is column `n - row*cols`
/// of row `n / cols`, and the rectangle is that cell over the sheet's size. INFERRED: the exe's sprite
/// step writes this to `+0x140` each frame the sprite shows; a sprite whose sizes were never set keeps
/// the Image constructor's `(0, 0, 1, 1)`.
pub fn sprite_uv(frame: u32, frame_size: [f32; 2], texture_size: [f32; 2]) -> [f32; 4] {
    if frame_size[0] <= 0.0 || frame_size[1] <= 0.0 || texture_size[0] <= 0.0 || texture_size[1] <= 0.0 {
        return [0.0, 0.0, 1.0, 1.0];
    }
    let cols = ((texture_size[0] / frame_size[0]) as i32).max(1) as u32;
    let row = frame / cols;
    let col = frame - row * cols;
    let (iw, ih) = (1.0 / texture_size[0], 1.0 / texture_size[1]);
    let (x, y) = (col as f32 * frame_size[0], row as f32 * frame_size[1]);
    [iw * x, ih * y, (frame_size[0] + x) * iw, (frame_size[1] + y) * ih]
}

/// The quads of the widget pass for the viewports `0..viewports`, in draw order: every Image and Sprite
/// [`WidgetTree::draw_items`] lists. Text, Flash, Minimap and Movie widgets are other passes' (Movie is
/// [`crate::movie_pass`]); they are not in the list.
pub fn quads(tree: &WidgetTree, viewports: i32) -> Result<Vec<WidgetQuad>, String> {
    let aspect = tree.viewports().map_or(1.0, |t| t.aspect);
    let mut out = Vec::new();
    for viewport in 0..viewports {
        for item in tree.draw_items(viewport) {
            let w = tree.get(item.handle).ok_or_else(|| format!("widget {} left the tree under the pass", item.handle))?;
            let (texture, uv, rotation) = match item.kind {
                WidgetKind::Image => {
                    let i = w.image.as_ref().ok_or_else(|| format!("Image widget {} has no image data", item.handle))?;
                    if i.tiling {
                        return Err(format!("Image widget {} is tiled: the tiled draw 0x0061E6B0 is not ported", item.handle));
                    }
                    (&i.texture, i.tex_coords, i.rotation)
                }
                WidgetKind::Sprite => {
                    let s = w.sprite.as_ref().ok_or_else(|| format!("Sprite widget {} has no sprite data", item.handle))?;
                    (&s.texture, sprite_uv(s.frame, s.frame_size, s.texture_size), s.rotation)
                }
                _ => continue,
            };
            out.push(WidgetQuad {
                texture: (!texture.is_empty()).then(|| texture.clone()),
                rect: item.rect,
                uv,
                color: item.color,
                rotation,
                aspect,
            });
        }
    }
    Ok(out)
}

/// The textures a widget names, found by `pandemic_hash_m2` of the name among the mounted WADs'
/// textures (type `0xF011157A`, `0x00872F40`'s request for the GUI texture table), the streamed
/// hi-res assembly when the stack holds one.
pub struct AssetImages<'a>(pub &'a mut crate::asset::AssetSource);

impl GfxImages for AssetImages<'_> {
    fn image(&mut self, file_name: &str) -> Result<mercs2_formats::texture::TextureData, String> {
        let hash = mercs2_formats::hash::pandemic_hash_m2(file_name);
        self.0.extract_texture_hires(hash).map_err(|e| format!("widget texture {file_name}: {e}"))
    }
}

pub struct WidgetPass {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    white: wgpu::TextureView,
    views: HashMap<String, wgpu::TextureView>,
    groups: HashMap<Option<String>, wgpu::BindGroup>,
    /// This frame's quads' textures, in draw order.
    textures: Vec<Option<String>>,
    vertices: Option<wgpu::Buffer>,
}

impl WidgetPass {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat, stencil: wgpu::TextureFormat) -> WidgetPass {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("widget bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("widget pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("widget"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let over = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("widget pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 32,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::SrcAlpha,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: over,
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: stencil,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("widget sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let white = device
            .create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor {
                    label: Some("widget white"),
                    size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &[255; 4],
            )
            .create_view(&wgpu::TextureViewDescriptor::default());
        WidgetPass { pipeline, layout, sampler, white, views: HashMap::new(), groups: HashMap::new(), textures: Vec::new(), vertices: None }
    }

    /// Lay out this frame's quads on a target of `target` pixels, loading each texture the first time a
    /// quad names it. A texture the images cannot give is an error naming it.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        quads: &[WidgetQuad],
        images: &mut dyn GfxImages,
        target: [u32; 2],
    ) -> Result<(), String> {
        self.textures.clear();
        let mut vertices: Vec<f32> = Vec::with_capacity(quads.len() * 32);
        let ndc = |p: [f32; 2]| [p[0] / target[0] as f32 * 2.0 - 1.0, 1.0 - p[1] / target[1] as f32 * 2.0];
        for q in quads {
            if let Some(name) = &q.texture {
                if !self.views.contains_key(name) {
                    let td = images.image(name)?;
                    let view = crate::render::make_bc_view(device, queue, &td, false).ok_or_else(|| format!("widget texture {name} did not upload"))?;
                    self.views.insert(name.clone(), view);
                }
            }
            if !self.groups.contains_key(&q.texture) {
                let view = q.texture.as_ref().map_or(&self.white, |n| &self.views[n]);
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("widget bind"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    ],
                });
                self.groups.insert(q.texture.clone(), group);
            }
            for (p, uv) in q.corners().into_iter().zip(q.uvs()) {
                let n = ndc(p);
                vertices.extend([n[0], n[1], uv[0], uv[1], q.color[0], q.color[1], q.color[2], q.color[3]]);
            }
            self.textures.push(q.texture.clone());
        }
        self.vertices = (!vertices.is_empty()).then(|| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("widget quads"),
                contents: bytemuck::cast_slice(&vertices),
                usage: wgpu::BufferUsages::VERTEX,
            })
        });
        Ok(())
    }

    /// Record quad `index` of [`Self::prepare`]'s list.
    pub fn record<'p>(&'p self, pass: &mut wgpu::RenderPass<'p>, index: usize) {
        let vertices = self.vertices.as_ref().expect("a quad index names a prepared quad");
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.groups[&self.textures[index]], &[]);
        pass.set_vertex_buffer(0, vertices.slice(..));
        let first = index as u32 * 4;
        pass.draw(first..first + 4, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tree on the display `set_display` gives a 1600x900 window: two full-screen slots.
    fn tree() -> WidgetTree {
        let mut t = WidgetTree::new();
        let slot = crate::widgets::ViewportSlot { left: 0, top: 0, right: 1600, bottom: 900 };
        t.set_viewports(crate::widgets::ViewportTable { slots: vec![slot, slot], primary: 0, aspect: 1.0, layout: 1 }).unwrap();
        t
    }

    fn quad(rect: [f32; 4], rotation: f32, aspect: f32) -> WidgetQuad {
        WidgetQuad { texture: None, rect, uv: [0.0, 0.0, 1.0, 1.0], color: [1.0; 4], rotation, aspect }
    }

    #[test]
    fn an_unrotated_quad_is_the_rect_in_vertex_order() {
        let q = quad([10.0, 20.0, 50.0, 80.0], 0.0, 1.0);
        assert_eq!(q.corners(), [[10.0, 20.0], [10.0, 80.0], [50.0, 20.0], [50.0, 80.0]]);
        assert_eq!(q.uvs(), [[0.0, 0.0], [0.0, 1.0], [1.0, 0.0], [1.0, 1.0]]);
    }

    #[test]
    fn a_quarter_turn_pivots_on_the_rect_centre() {
        let q = quad([0.0, 0.0, 40.0, 20.0], std::f32::consts::FRAC_PI_2, 1.0);
        // The centre is (20, 10); (x1,y1) is (-20,-10) from it, which a quarter turn takes to (10,-20).
        let c = q.corners();
        let want = [[30.0, -10.0], [10.0, -10.0], [30.0, 30.0], [10.0, 30.0]];
        for (g, w) in c.iter().zip(want) {
            assert!((g[0] - w[0]).abs() < 1e-4 && (g[1] - w[1]).abs() < 1e-4, "{c:?}");
        }
    }

    #[test]
    fn the_aspect_scales_the_offset_x_around_the_turn() {
        // With aspect 2 a quarter turn takes the x offset (halved first) to y at its halved size, and the
        // y offset to x at twice its size.
        let q = quad([0.0, 0.0, 40.0, 20.0], std::f32::consts::FRAC_PI_2, 2.0);
        let c = q.corners();
        // (x1,y1): offset (-20,-10) -> (-10,-10) -> turn (10,-10) -> x*2 -> (20,-10) -> + (20,10) = (40, 0).
        assert!((c[0][0] - 40.0).abs() < 1e-4 && c[0][1].abs() < 1e-4, "{c:?}");
    }

    /// The layout's laser sprite: sheet 512x256, frame 58x58, frame 0, uv `(0, 0, 0.113281, 0.226563)`
    /// in `mrxguihudlayout2.lua`.
    #[test]
    fn a_sprite_frame_zero_is_the_layouts_uv() {
        let uv = sprite_uv(0, [58.0, 58.0], [512.0, 256.0]);
        let layout = [0.0, 0.0, 0.113281, 0.226563];
        for (g, w) in uv.iter().zip(layout) {
            assert!((g - w).abs() < 1e-6, "{uv:?}");
        }
    }

    #[test]
    fn a_sprite_frame_walks_the_sheet_row_by_row() {
        // 4 columns of 16 on a 64x32 sheet: frame 5 is column 1 of row 1.
        let uv = sprite_uv(5, [16.0, 16.0], [64.0, 32.0]);
        assert_eq!(uv, [0.25, 0.5, 0.5, 1.0]);
    }

    #[test]
    fn a_sprite_with_no_sizes_keeps_the_image_constructors_uv() {
        assert_eq!(sprite_uv(3, [0.0, 0.0], [0.0, 0.0]), [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn quads_take_the_pass_list_and_each_widgets_own_texture_uv_and_colour() {
        let mut t = tree();
        let a = t.create(WidgetKind::Image);
        let b = t.create(WidgetKind::Sprite);
        let text = t.create(WidgetKind::Text);
        let none = t.create(WidgetKind::Image);
        for h in [a, b, text, none] {
            t.activate(h, true).unwrap();
        }
        t.update_pass_begin(crate::widgets::Clock { frame_dt: 0.1, sim_dt: 0.1, paused: false });
        t.update_pass_end();
        for (h, rect) in [(a, [0.0, 0.0, 10.0, 10.0]), (b, [20.0, 0.0, 30.0, 10.0]), (text, [0.0, 20.0, 10.0, 30.0]), (none, [40.0, 0.0, 50.0, 10.0])] {
            let w = t.get_mut(h).unwrap();
            w.corrected_location = rect;
            w.color = [0.5, 0.25, 1.0, 0.75];
            w.visible = true;
        }
        t.get_mut(a).unwrap().image.as_mut().unwrap().texture = "global_gui_hud02".into();
        t.get_mut(a).unwrap().image.as_mut().unwrap().tex_coords = [0.1, 0.2, 0.3, 0.4];
        let s = t.get_mut(b).unwrap().sprite.as_mut().unwrap();
        s.texture = "global_gui_reticle_laser".into();
        s.frame_size = [58.0, 58.0];
        s.texture_size = [512.0, 256.0];
        let got = quads(&t, 2).unwrap();
        assert_eq!(got.len(), 3, "Text is not this pass's: {got:?}");
        assert_eq!(got[0].texture.as_deref(), Some("global_gui_hud02"));
        assert_eq!((got[0].rect, got[0].uv, got[0].color), ([0.0, 0.0, 10.0, 10.0], [0.1, 0.2, 0.3, 0.4], [0.5, 0.25, 1.0, 0.75]));
        assert_eq!(got[1].texture.as_deref(), Some("global_gui_reticle_laser"));
        assert_eq!(got[2].texture, None, "an Image with no texture is the nil texture");
    }

    #[test]
    fn a_tiled_image_is_a_hard_error() {
        let mut t = tree();
        let a = t.create(WidgetKind::Image);
        t.activate(a, true).unwrap();
        t.update_pass_begin(crate::widgets::Clock { frame_dt: 0.1, sim_dt: 0.1, paused: false });
        t.update_pass_end();
        let w = t.get_mut(a).unwrap();
        w.corrected_location = [0.0, 0.0, 10.0, 10.0];
        w.color = [1.0; 4];
        w.visible = true;
        w.image.as_mut().unwrap().tiling = true;
        assert!(quads(&t, 2).unwrap_err().contains("0x0061E6B0"));
    }
}
