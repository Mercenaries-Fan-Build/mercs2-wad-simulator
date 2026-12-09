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
//! Text is the widget pass's third drawn class: vtable `0x00BBCE68` entry 1 is `0x006226B0`, which
//! returns when the segment list `+0x164` is empty and otherwise jumps to the draw `0x00625780`. That
//! draw reads the corrected rect through vtable `+0x20` (`0x00974BA0`: `lea eax,[ecx+0x40]`) and walks
//! the segments, handing each text run to `0x00617F60` (colour, string, x, y, font hash, x scale, y scale),
//! which queues it on the font object found by hash. See [`text_quads`] for what is ported, and what is
//! left loud.
//!
//! Not drawn here: Flash, Minimap (later parts of the HUD stream), and the Image forms that need
//! code the port has no data for: a tiled Image (`+0x1B8`, `0x0061E6B0`) and a filled one
//! (`+0x19C`/`+0x1A0`, `0x0061DB20`/`0x0061E0A0`). A tiled Image is a hard error.

use std::collections::{HashMap, HashSet};

use mercs2_formats::font::Font;
use wgpu::util::DeviceExt;

use crate::widgets::{DrawItem, TextData, WidgetKind, WidgetTree};

/// The texture a quad samples: an Image holds its texture's hash (`+0x130`, `SetImageTexture` `0x005B7110`), a font
/// page is known by its hash only (`Mtrl_Parse` builds `{hash, 0xF011157A}`,
/// `docs/reverse_engineer/eighth_language_wiring.md` §10.2); a Sprite names it (`SetSpriteTexture` `0x005BB850`
/// is not read: the port keeps the name it is given).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TextureKey {
    Name(String),
    Hash(u32),
}

/// Where the pass gets its textures.
pub trait WidgetImages {
    fn image(&mut self, key: &TextureKey) -> Result<mercs2_formats::texture::TextureData, String>;
}

/// Where the text layout gets its fonts (type `0x99E77ACE`), by the hash the widget holds at `+0x138`.
pub trait FontSource {
    fn font(&mut self, hash: u32) -> Result<&Font, String>;
    /// The text of the string key `key` (`pandemic_hash_m2` of it) in the language table; `None` when no
    /// table holds the key.
    fn string(&mut self, key: &str) -> Result<Option<String>, String>;
    /// A text widget whose string needs code the port has not got: it is not drawn, and this says so.
    fn not_ported(&mut self, widget: u64, what: String);
}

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
    /// The handle of the widget the quad draws (a Text widget draws one quad per glyph).
    pub widget: u64,
    /// The texture; `None` is the nil texture (handle 0).
    pub texture: Option<TextureKey>,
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

/// The font hash a text widget holds when none was set (`0x00622397`'s constructor: `[+0x138] = 0x339761F4`).
pub const DEFAULT_FONT: u32 = 0x3397_61F4;

/// `[0x00BEAAC4]`: the 2/3 every text size is multiplied by (`0x00625822`; also `GetTextWidth`, `0x006226D0`).
const TEXT_SIZE_FACTOR: f32 = f32::from_bits(0x3F2A_AAAB);

/// The fonts a text widget's `+0x138` maps to another before the draw (`0x00626081..0x006260A8`, taken
/// when `[[0x00ED3B1C]+0x3B4] != -1`): their targets depend on state the port has not read.
const REMAPPED_FONTS: [u32; 3] = [0x9487_F0E7, 0x1C7E_3B7C, 0x6048_BB64];

/// The key of a string that is one `[Key]` token (`[Tutorial.Helicopter]` is `Tutorial.Helicopter`); `None`
/// for any other string, including one with a second bracket inside.
pub fn bracket_key(s: &str) -> Option<&str> {
    let inner = s.strip_prefix('[')?.strip_suffix(']')?;
    (!inner.is_empty() && !inner.contains(['[', ']'])).then_some(inner)
}

/// The glyph quads of one Text widget, appended to `out` in the order the exe queues them.
///
/// Ported (PROVEN from `0x00625780`): the plain path, a string that is one text run in the widget's own
/// colour (segment kind 1, colour case 0 = the widget colour through vtable `+0x4C`, reveal mode
/// `+0x154 == 0`). The run is placed at the rect's top left; a line wider than the rect is not wrapped
/// here (wrapping builds the `+0x134` string, `0x00623500`). Justification (`+0x150`, `0x00625882`):
/// right = `x1 + (width - run)`, centre = `x1 + (width - run) * 0.5`, where `run` is the sum of the
/// glyph advances (byte 8 of the font's glyph record, `0x004ACE60`) times the x scale.
/// The scales are `+0x144 * +0x148` (the second is 1.0 from the constructor, `0x0062239F`) times 2/3, the x
/// one also times the viewport table's pixel aspect (`0x006257FE..0x00625826`).
///
/// INFERRED, not read: each glyph is a quad of `advance * x scale` by `height * y scale` whose top is
/// `byte10 * y scale` below the run's top. The exe hands the run to `0x00617F60`, which queues it on a font
/// object found by hash; that object's vtable `+4` places the glyphs and has not been read.
///
/// Not ported, so the widget is not drawn and [`FontSource::not_ported`] says why: a string holding `[`
/// (the token classifier `0x00624C70` is a SecuROM VM thunk, `jmp [0x0245DD50]`), a newline, wrapping
/// (`0x00623500`), and a font in [`REMAPPED_FONTS`] (`0x00626081`).
pub fn text_quads(item: &DrawItem, t: &TextData, aspect: f32, fonts: &mut dyn FontSource, out: &mut Vec<WidgetQuad>) -> Result<(), String> {
    if t.text.is_empty() {
        return Ok(());
    }
    if t.wrapping {
        fonts.not_ported(item.handle, format!("{:?}: wrapping builds the string at 0x00623500", t.text));
        return Ok(());
    }
    // A whole-string key `[Name]` is the string `Name` of the language table (the classifier's key path;
    // the control-icon tokens inside a string are not ported and stay refused below).
    let resolved: String;
    let text: &str = match bracket_key(&t.text) {
        Some(key) => match fonts.string(key)? {
            Some(s) => {
                resolved = s;
                &resolved
            }
            None => {
                fonts.not_ported(item.handle, format!("{:?}: key {key} is in no language table", t.text));
                return Ok(());
            }
        },
        None => &t.text,
    };
    if text.contains('[') || text.contains('\n') {
        fonts.not_ported(item.handle, format!("{text:?}: tokens and newlines go through the classifier 0x00624C70 (SecuROM VM)"));
        return Ok(());
    }
    let hash = if t.font.is_empty() { DEFAULT_FONT } else { mercs2_formats::hash::pandemic_hash_m2(&t.font) };
    if REMAPPED_FONTS.contains(&hash) {
        fonts.not_ported(item.handle, format!("{:?}: font 0x{hash:08X} is remapped at 0x00626081 by state the port has not read", t.text));
        return Ok(());
    }
    let font = fonts.font(hash)?;
    let [x1, y1, x2, _] = item.rect;
    let s = t.scale * 1.0;
    let y_scale = s * TEXT_SIZE_FACTOR;
    let x_scale = aspect * s * TEXT_SIZE_FACTOR;
    let glyphs: Vec<Option<&mercs2_formats::font::Glyph>> = text.encode_utf16().map(|c| font.glyphs.iter().find(|g| g.code == c).filter(|g| g.page != 0xFF)).collect();
    let mut width = 0.0f32;
    for g in &glyphs {
        width += g.map_or(0.0, |g| g.advance as f32);
    }
    let run = width * x_scale + 0.0;
    let mut pen = match t.justification {
        1 => (x2 - x1 - run) + x1,
        2 => (x2 - x1 - run) * 0.5 + x1,
        _ => x1,
    };
    for g in glyphs {
        let Some(g) = g else { continue };
        let adv = g.advance as f32 * x_scale;
        let top = y1 + g.byte10 as f32 * y_scale;
        let page = *font.pages.get(g.page as usize).ok_or_else(|| format!("font 0x{hash:08X}: glyph U+{:04X} names page {} of {}", g.code, g.page, font.pages.len()))?;
        let u = |v: u16| v as f32 / 65535.0;
        out.push(WidgetQuad {
            widget: item.handle,
            texture: Some(TextureKey::Hash(page)),
            rect: [pen, top, pen + adv, top + g.height as f32 * y_scale],
            uv: [u(g.u0), u(g.v0), u(g.u1), u(g.v1)],
            color: item.color,
            rotation: 0.0,
            aspect,
        });
        pen += adv;
    }
    Ok(())
}

/// The quads of the widget pass for the viewports `0..viewports`, in draw order: every Image, Sprite and
/// Text [`WidgetTree::draw_items`] lists, interleaved as the pass draws them. Flash, Minimap and Movie
/// widgets are other passes' (Movie is [`crate::movie_pass`]); they are not in the list.
pub fn quads(tree: &WidgetTree, viewports: i32, fonts: &mut dyn FontSource) -> Result<Vec<WidgetQuad>, String> {
    let aspect = tree.viewports().map_or(1.0, |t| t.aspect);
    let mut out = Vec::new();
    for viewport in 0..viewports {
        for item in tree.draw_items(viewport) {
            let w = tree.get(item.handle).ok_or_else(|| format!("widget {} left the tree under the pass", item.handle))?;
            if item.kind == WidgetKind::Text {
                let t = w.text.as_ref().ok_or_else(|| format!("Text widget {} has no text data", item.handle))?;
                text_quads(&item, t, aspect, fonts, &mut out)?;
                continue;
            }
            let (texture, uv, rotation) = match item.kind {
                WidgetKind::Image => {
                    let i = w.image.as_ref().ok_or_else(|| format!("Image widget {} has no image data", item.handle))?;
                    if i.tiling {
                        return Err(format!("Image widget {} is tiled: the tiled draw 0x0061E6B0 is not ported", item.handle));
                    }
                    ((i.texture != 0).then_some(TextureKey::Hash(i.texture)), i.tex_coords, i.rotation)
                }
                WidgetKind::Sprite => {
                    let s = w.sprite.as_ref().ok_or_else(|| format!("Sprite widget {} has no sprite data", item.handle))?;
                    ((!s.texture.is_empty()).then(|| TextureKey::Name(s.texture.clone())), sprite_uv(s.frame, s.frame_size, s.texture_size), s.rotation)
                }
                _ => continue,
            };
            out.push(WidgetQuad {
                widget: item.handle,
                texture,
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

impl WidgetImages for AssetImages<'_> {
    fn image(&mut self, key: &TextureKey) -> Result<mercs2_formats::texture::TextureData, String> {
        let (hash, what) = match key {
            TextureKey::Name(n) => (mercs2_formats::hash::pandemic_hash_m2(n), n.clone()),
            TextureKey::Hash(h) => (*h, format!("0x{h:08X}")),
        };
        self.0.extract_texture_hires(hash).map_err(|e| format!("widget texture {what}: {e}"))
    }
}

/// The fonts the mounted WADs hold, parsed once each.
#[derive(Default)]
pub struct FontCache {
    fonts: HashMap<u32, Font>,
    /// The English language table, by key hash, read once.
    strings: Option<HashMap<u32, String>>,
    reported: HashSet<(u64, String)>,
}

/// [`FontSource`] over the mounted WADs; what it cannot draw it reports once on stderr.
pub struct AssetFonts<'a>(pub &'a mut crate::asset::AssetSource, pub &'a mut FontCache);

impl FontSource for AssetFonts<'_> {
    fn font(&mut self, hash: u32) -> Result<&Font, String> {
        if !self.1.fonts.contains_key(&hash) {
            let container = self.0.extract_container_typed(hash, mercs2_formats::types::TYPE_HASH_FONT).map_err(|e| format!("font 0x{hash:08X}: {e}"))?;
            let font = mercs2_formats::font::parse_font(&container).map_err(|e| format!("font 0x{hash:08X}: {e}"))?;
            self.1.fonts.insert(hash, font);
        }
        Ok(&self.1.fonts[&hash])
    }

    fn string(&mut self, key: &str) -> Result<Option<String>, String> {
        if self.1.strings.is_none() {
            let hash = mercs2_formats::hash::pandemic_hash_m2("english");
            let container = self.0.extract_container_typed(hash, mercs2_formats::types::TYPE_HASH_STRINGDB).map_err(|e| format!("language table english: {e}"))?;
            let keys = mercs2_formats::ucfx::extract_chunk_body(&container, b"KEYS").ok_or("the english language table has no KEYS")?;
            let text = mercs2_formats::ucfx::extract_chunk_body(&container, b"STRS").ok_or("the english language table has no STRS")?;
            let table = mercs2_formats::stringdb::parse(&keys, &text)?;
            self.1.strings = Some(table.entries.into_iter().map(|e| (e.key_hash, e.text)).collect());
        }
        let table = self.1.strings.as_ref().ok_or("the english language table was not read")?;
        Ok(table.get(&mercs2_formats::hash::pandemic_hash_m2(key)).cloned())
    }

    fn not_ported(&mut self, widget: u64, what: String) {
        if self.1.reported.insert((widget, what.clone())) {
            eprintln!("[widgets] text widget {widget} not drawn, {what}");
        }
    }
}

pub struct WidgetPass {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    white: wgpu::TextureView,
    views: HashMap<TextureKey, wgpu::TextureView>,
    groups: HashMap<Option<TextureKey>, wgpu::BindGroup>,
    /// This frame's quads' textures, in draw order.
    textures: Vec<Option<TextureKey>>,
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
        images: &mut dyn WidgetImages,
        target: [u32; 2],
    ) -> Result<(), String> {
        self.textures.clear();
        let mut vertices: Vec<f32> = Vec::with_capacity(quads.len() * 32);
        let ndc = |p: [f32; 2]| [p[0] / target[0] as f32 * 2.0 - 1.0, 1.0 - p[1] / target[1] as f32 * 2.0];
        for q in quads {
            if let Some(name) = &q.texture {
                if !self.views.contains_key(name) {
                    let td = images.image(name)?;
                    let view = crate::render::make_bc_view(device, queue, &td, false).ok_or_else(|| format!("widget texture {name:?} did not upload"))?;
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
        WidgetQuad { widget: 0, texture: None, rect, uv: [0.0, 0.0, 1.0, 1.0], color: [1.0; 4], rotation, aspect }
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
        t.get_mut(a).unwrap().image.as_mut().unwrap().texture = 0x0E54_22C8;
        t.get_mut(a).unwrap().image.as_mut().unwrap().tex_coords = [0.1, 0.2, 0.3, 0.4];
        let s = t.get_mut(b).unwrap().sprite.as_mut().unwrap();
        s.texture = "global_gui_reticle_laser".into();
        s.frame_size = [58.0, 58.0];
        s.texture_size = [512.0, 256.0];
        let got = quads(&t, 2, &mut NoFonts).unwrap();
        assert_eq!(got.len(), 3, "an empty Text draws nothing: {got:?}");
        assert_eq!(got.iter().map(|q| q.widget).collect::<Vec<_>>(), [a, b, none], "each quad names its widget");
        assert_eq!(got[0].texture, Some(TextureKey::Hash(0x0E54_22C8)), "an Image's texture is the hash it holds");
        assert_eq!((got[0].rect, got[0].uv, got[0].color), ([0.0, 0.0, 10.0, 10.0], [0.1, 0.2, 0.3, 0.4], [0.5, 0.25, 1.0, 0.75]));
        assert_eq!(got[1].texture, Some(TextureKey::Name("global_gui_reticle_laser".into())));
        assert_eq!(got[2].texture, None, "an Image with no texture is the nil texture");
    }

    /// A font that is never asked for.
    struct NoFonts;
    impl FontSource for NoFonts {
        fn font(&mut self, hash: u32) -> Result<&Font, String> {
            Err(format!("no font 0x{hash:08X} in this test"))
        }
        fn string(&mut self, key: &str) -> Result<Option<String>, String> {
            Err(format!("no string table in this test (key {key})"))
        }
        fn not_ported(&mut self, widget: u64, what: String) {
            panic!("widget {widget} not ported: {what}");
        }
    }

    /// One font whose glyphs are `0`, `2` and `9` (advances 13, 12 and 14), and what it was told was not ported.
    struct OneFont(Font, Vec<(u64, String)>);
    impl FontSource for OneFont {
        fn font(&mut self, _: u32) -> Result<&Font, String> {
            Ok(&self.0)
        }
        /// One key, `Tutorial.Digits`, reads `029`; every other key is in no table.
        fn string(&mut self, key: &str) -> Result<Option<String>, String> {
            Ok((key == "Tutorial.Digits").then(|| "029".to_string()))
        }
        fn not_ported(&mut self, widget: u64, what: String) {
            self.1.push((widget, what));
        }
    }
    fn one_font() -> OneFont {
        let g = |code: u16, advance: i8, byte10: u8| mercs2_formats::font::Glyph { code, u0: 0, u1: 32768, v0: 0, v1: 65535, advance, height: 20, byte10, page: 0 };
        OneFont(Font { info_u32_4: 0, line_height: 20, max_height: 20, glyphs: vec![g(b'0' as u16, 13, 4), g(b'2' as u16, 12, 4), g(b'9' as u16, 14, 5)], pages: vec![0xAABB_CCDD] }, Vec::new())
    }

    fn text_item(rect: [f32; 4], justification: u8, text: &str) -> (DrawItem, TextData) {
        let item = DrawItem { handle: 7, kind: WidgetKind::Text, rect, color: [0.5, 0.5, 0.5, 1.0] };
        (item, TextData { text: text.into(), font: "english_20".into(), wrapping: false, justification, scale: 1.0 })
    }

    /// `0x00625882`: the run is `sum(advance) * x scale` wide, x scale = aspect * scale * 2/3; right
    /// justification starts it at `x1 + (width - run)`, centre at `x1 + (width - run) * 0.5`.
    #[test]
    fn a_text_run_is_justified_by_its_advances_times_the_x_scale() {
        let mut fonts = one_font();
        let xs = 1.5f32 * 1.0 * TEXT_SIZE_FACTOR;
        let run = (13.0 + 12.0 + 14.0) * xs;
        for (just, first) in [(0u8, 100.0f32), (1, (200.0 - 100.0 - run) + 100.0), (2, (200.0 - 100.0 - run) * 0.5 + 100.0)] {
            let (item, t) = text_item([100.0, 50.0, 200.0, 80.0], just, "029");
            let mut out = Vec::new();
            text_quads(&item, &t, 1.5, &mut fonts, &mut out).unwrap();
            assert_eq!(out.len(), 3);
            assert_eq!(out[0].rect[0], first, "justification {just}");
            assert_eq!(out[1].rect[0], out[0].rect[2], "the pen steps by the advance times the x scale");
            assert_eq!(out[0].rect[2] - out[0].rect[0], 13.0 * xs);
            assert_eq!(out[0].texture, Some(TextureKey::Hash(0xAABB_CCDD)));
            assert_eq!(out[0].color, [0.5, 0.5, 0.5, 1.0]);
        }
        assert!(fonts.1.is_empty());
    }

    #[test]
    fn a_glyph_the_font_lacks_advances_nothing() {
        let mut fonts = one_font();
        let (item, t) = text_item([0.0, 0.0, 100.0, 30.0], 0, "0?2");
        let mut out = Vec::new();
        text_quads(&item, &t, 1.0, &mut fonts, &mut out).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].rect[0], out[0].rect[2], "the missing glyph takes no pen step (0x004ACE60 returns 0)");
    }

    /// A whole-string key lays out the text its language-table entry holds, as the same run.
    #[test]
    fn a_bracket_key_lays_out_the_text_of_its_string() {
        let mut fonts = one_font();
        let (item, t) = text_item([0.0, 0.0, 100.0, 30.0], 0, "[Tutorial.Digits]");
        let mut out = Vec::new();
        text_quads(&item, &t, 1.0, &mut fonts, &mut out).unwrap();
        assert_eq!(out.len(), 3, "the key reads `029`");
        assert!(fonts.1.is_empty());
    }

    #[test]
    fn what_the_port_cannot_lay_out_is_reported_not_drawn() {
        let mut fonts = one_font();
        // A key no table holds, and a string with a newline, are not drawn and say why.
        for text in ["[Tutorial.Helicopter]", "a\nb"] {
            let (item, t) = text_item([0.0, 0.0, 100.0, 30.0], 0, text);
            let mut out = Vec::new();
            text_quads(&item, &t, 1.0, &mut fonts, &mut out).unwrap();
            assert!(out.is_empty());
        }
        let (item, mut t) = text_item([0.0, 0.0, 100.0, 30.0], 0, "029");
        t.wrapping = true;
        let mut out = Vec::new();
        text_quads(&item, &t, 1.0, &mut fonts, &mut out).unwrap();
        assert!(out.is_empty());
        assert_eq!(fonts.1.len(), 3);
        assert!(fonts.1[0].1.contains("language table") && fonts.1[1].1.contains("0x00624C70") && fonts.1[2].1.contains("0x00623500"), "{:?}", fonts.1);
    }

    #[test]
    fn bracket_key_takes_one_whole_token_only() {
        assert_eq!(bracket_key("[Tutorial.Helicopter]"), Some("Tutorial.Helicopter"));
        assert_eq!(bracket_key("Steer [Tutorial.Boat]"), None);
        assert_eq!(bracket_key("[a][b]"), None);
        assert_eq!(bracket_key("[]"), None);
        assert_eq!(bracket_key("plain"), None);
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
        assert!(quads(&t, 2, &mut NoFonts).unwrap_err().contains("0x0061E6B0"));
    }
}
