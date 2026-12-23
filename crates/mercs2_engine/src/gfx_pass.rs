//! Draws a [`mercs2_gfx`] movie's draw list.
//!
//! Every vertex of a frame is transformed here into one stream, so a batch is only what changes GPU
//! state: the texture, the blend mode and where the stencil stands. Masks are the stencil: a mask's
//! shapes raise it, the draws it covers test against the raised level, and the shapes draw again to
//! lower it.

use std::collections::HashMap;

use mercs2_formats::gfx_def::{Character, GradientKind, MovieDef};
use mercs2_formats::texture::TextureData;
use mercs2_gfx::stage::{Draw, Item};
use mercs2_gfx::tess::Paint;
use wgpu::util::DeviceExt;

const DEPTH_STENCIL: wgpu::TextureFormat = wgpu::TextureFormat::Depth24PlusStencil8;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    position: [f32; 2],
    uv: [f32; 2],
    mul: [f32; 4],
    add: [f32; 4],
    kind: [f32; 3],
}

/// The textures a movie names, by the file name in its image tags.
pub trait GfxImages {
    fn image(&mut self, file_name: &str) -> Result<TextureData, String>;
}

/// The images of a frame that draws no Flash movie: asked for one, it says so.
pub struct NoImages;

impl GfxImages for NoImages {
    fn image(&mut self, file_name: &str) -> Result<TextureData, String> {
        Err(format!("a movie asked for the image {file_name} in a frame prepared with no Flash movie"))
    }
}

/// External images from the WADs a front end mounts, found by scanning their blocks: `shell.wad`'s
/// aliases make its ASET rows point at the wrong entry for these.
pub struct WadImages {
    wads: Vec<crate::wad::Wad>,
    index: HashMap<u32, (usize, u16)>,
    movies: HashMap<u32, (usize, u16)>,
    scripts: HashMap<u32, mercs2_script::ScriptResource>,
    /// The block each of `scripts` was read from, with its DEPS.
    script_blocks: Vec<(u32, mercs2_script::ScriptBlock, Vec<u32>)>,
    /// Sound banks and their cue tables, by `(type, name)`.
    sound: HashMap<(u32, u32), (usize, u16)>,
    /// String tables, by name (`pandemic_hash_m2` of the language): the WAD mounted last holds it.
    tables: HashMap<u32, (usize, u16)>,
}

/// The asset types [`WadImages::sound_data`] reads.
const SOUND_TYPES: [u32; 3] =
    [mercs2_formats::types::TYPE_HASH_WAVEBANK, mercs2_formats::types::TYPE_HASH_SOUNDBANK, crate::audio::sounddb::ASSET_TYPE_SOUNDDB];

impl WadImages {
    pub fn open(paths: &[String]) -> Result<WadImages, String> {
        Self::scan(paths, false)
    }

    /// The archives a running level has mounted: the same index, built from each block's entry table
    /// alone (the head of the block, not the whole block, so a level archive of gigabytes is indexed in
    /// moments). It holds no scripts: a play level's scripts come from the world's own stack.
    pub fn open_stack(paths: &[String]) -> Result<WadImages, String> {
        Self::scan(paths, true)
    }

    fn scan(paths: &[String], heads_only: bool) -> Result<WadImages, String> {
        let mut wads = Vec::new();
        let mut index = HashMap::new();
        let mut movies = HashMap::new();
        let mut scripts = HashMap::new();
        let mut script_blocks = Vec::new();
        let mut sound = HashMap::new();
        let mut tables = HashMap::new();
        for (w, path) in paths.iter().enumerate() {
            let mut wad = crate::wad::open(path)?;
            for block in 0..wad.block_count() {
                let head = match heads_only {
                    true => crate::wad::peek_block_head(&mut wad, block, 0x10000).ok().filter(|h| {
                        h.len() >= 4 && 4 + u32::from_le_bytes([h[0], h[1], h[2], h[3]]) as usize * 16 <= h.len()
                    }),
                    false => None,
                };
                let bytes = match head {
                    Some(head) => head,
                    None => crate::wad::decompress_block_index(&mut wad, block)?,
                };
                let (count, entries) = mercs2_formats::ucfx::parse_block_entry_table(&bytes);
                let mut at = 4 + count as usize * 16;
                for e in &entries {
                    let end = at + e.chunk_size as usize;
                    if e.type_hash == mercs2_formats::types::TYPE_HASH_TEXTURE {
                        index.entry(e.name_hash).or_insert((w, block));
                    } else if e.type_hash == mercs2_formats::types::TYPE_HASH_CFX_PACK {
                        movies.entry(e.name_hash).or_insert((w, block));
                    } else if SOUND_TYPES.contains(&e.type_hash) {
                        sound.entry((e.type_hash, e.name_hash)).or_insert((w, block));
                    } else if e.type_hash == mercs2_formats::types::TYPE_HASH_STRINGDB {
                        tables.entry(e.name_hash).or_insert((w, block));
                    } else if !heads_only && e.type_hash == mercs2_formats::types::TYPE_HASH_SCRIPT && !scripts.contains_key(&e.name_hash) {
                        let container = bytes.get(at..end).ok_or_else(|| format!("a script overruns block {block} of {path}"))?;
                        let lay = mercs2_formats::scripts_block::parse_container(container).map_err(|e| format!("a script in {path}: {e}"))?;
                        let info = mercs2_formats::scripts_block::container_info(container).map_err(|e| format!("a script in {path}: INFO: {e}"))?;
                        let deps = mercs2_formats::scripts_block::container_deps(container).map_err(|e| format!("script {} in {path}: DEPS: {e}", info.name))?;
                        let chunk = container[lay.luaq_off..lay.csum_off].to_vec();
                        script_blocks.push((e.name_hash, (w, block), deps.clone()));
                        scripts.insert(e.name_hash, mercs2_script::ScriptResource { name: info.name, deps, inherits: info.tail_u8, chunk });
                    }
                    at = end;
                }
            }
            wads.push(wad);
        }
        Ok(WadImages { wads, index, movies, scripts, script_blocks, sound, tables })
    }

    /// The `data` body of a sound bank or cue table, by type and name hash; `None` when no WAD has it.
    pub fn sound_data(&mut self, type_hash: u32, hash: u32) -> Result<Option<Vec<u8>>, String> {
        let Some(&(w, block)) = self.sound.get(&(type_hash, hash)) else { return Ok(None) };
        let bytes = crate::wad::decompress_block_index(&mut self.wads[w], block)?;
        let (count, entries) = mercs2_formats::ucfx::parse_block_entry_table(&bytes);
        let mut at = 4 + count as usize * 16;
        for e in &entries {
            let end = at + e.chunk_size as usize;
            if e.type_hash == type_hash && e.name_hash == hash {
                let chunk = bytes.get(at..end).ok_or_else(|| format!("0x{hash:08X} overruns its block"))?;
                let body = mercs2_formats::ucfx::extract_chunk_body(chunk, b"data").ok_or_else(|| format!("0x{hash:08X} has no data chunk"))?;
                return Ok(Some(body));
            }
            at = end;
        }
        Err(format!("block {block} lost 0x{hash:08X}"))
    }

    /// Hand over the scripts these WADs hold: each script resource, by its name hash.
    pub fn take_scripts(&mut self) -> HashMap<u32, mercs2_script::ScriptResource> {
        std::mem::take(&mut self.scripts)
    }

    /// The block each script of [`Self::take_scripts`] was read from, `(WAD index, block)`, with the
    /// DEPS of each block's scripts.
    pub fn script_blocks(&self) -> mercs2_script::ScriptBlocks {
        let rows = self.script_blocks.clone();
        mercs2_script::ScriptBlocks::new(
            self.script_blocks.iter().map(|(h, b, _)| (*h, *b)),
            Box::new(move |block| Ok(rows.iter().filter(|(_, b, _)| *b == block).map(|(h, _, d)| (*h, d.clone())).collect())),
        )
    }

    /// A movie's file bytes, by its name without the extension.
    pub fn movie(&mut self, stem: &str) -> Result<Vec<u8>, String> {
        let hash = mercs2_formats::hash::pandemic_hash_m2(stem);
        let (w, block) = *self.movies.get(&hash).ok_or_else(|| format!("no movie {stem} (0x{hash:08X})"))?;
        let bytes = crate::wad::decompress_block_index(&mut self.wads[w], block)?;
        let (count, entries) = mercs2_formats::ucfx::parse_block_entry_table(&bytes);
        let mut at = 4 + count as usize * 16;
        for e in &entries {
            let end = at + e.chunk_size as usize;
            if e.type_hash == mercs2_formats::types::TYPE_HASH_CFX_PACK && e.name_hash == hash {
                let chunk = bytes.get(at..end).ok_or_else(|| format!("movie {stem} overruns its block"))?;
                return mercs2_formats::gfx::cfx_pack_movie(chunk, stem);
            }
            at = end;
        }
        Err(format!("block {block} lost movie {stem}"))
    }

    /// The `language` string tables of these WADs, by key hash: what a movie's `[0x…]` keys read. First
    /// the table named `language` (`pandemic_hash_m2`, as the engine keys it) from the WAD mounted last
    /// that holds one, whatever block it is in (a patch's `mod_<hash>` block); then, for keys it does not
    /// have, every string table in a block whose path names the language (`english_P000_Q3`,
    /// `english_dlc01_P000_Q3`, …), the WAD mounted last first.
    pub fn strings(&mut self, language: &str) -> Result<HashMap<u32, String>, String> {
        use mercs2_formats::ucfx::{extract_chunk_body, parse_block_entry_table};
        let hash = mercs2_formats::hash::pandemic_hash_m2(language);
        let named = self.tables.get(&hash).copied();
        let mut out = HashMap::new();
        let read = |wad: &mut crate::wad::Wad, block: u16, only: Option<u32>, out: &mut HashMap<u32, String>| -> Result<(), String> {
            let bytes = crate::wad::decompress_block_index(wad, block)?;
            let (count, entries) = parse_block_entry_table(&bytes);
            let mut at = 4 + count as usize * 16;
            for e in &entries {
                let end = at + e.chunk_size as usize;
                if e.type_hash == mercs2_formats::types::TYPE_HASH_STRINGDB && only.is_none_or(|h| h == e.name_hash) {
                    let chunk = bytes.get(at..end).ok_or("a string table overruns its block")?;
                    let keys = extract_chunk_body(chunk, b"KEYS").ok_or("a string table with no KEYS")?;
                    let text = extract_chunk_body(chunk, b"STRS").ok_or("a string table with no STRS")?;
                    for row in mercs2_formats::stringdb::parse(&keys, &text)?.entries {
                        out.entry(row.key_hash).or_insert(row.text);
                    }
                }
                at = end;
            }
            Ok(())
        };
        if let Some((w, block)) = named {
            read(&mut self.wads[w], block, Some(hash), &mut out)?;
        }
        for wad in &mut self.wads {
            for block in 0..wad.block_count() {
                if wad.block_path(block).to_ascii_lowercase().contains(language) {
                    read(wad, block, None, &mut out)?;
                }
            }
        }
        Ok(out)
    }
}

impl GfxImages for WadImages {
    fn image(&mut self, file_name: &str) -> Result<TextureData, String> {
        let stem = file_name.rsplit_once('.').map_or(file_name, |(stem, _)| stem);
        let hash = mercs2_formats::hash::pandemic_hash_m2(stem);
        let (w, block) = *self.index.get(&hash).ok_or_else(|| format!("no texture {stem} (0x{hash:08X})"))?;
        crate::wad::tex_from_block(&mut self.wads[w], block, hash).ok_or_else(|| format!("texture {stem} did not decode"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Stencil {
    /// Draw color where the stencil holds the current level.
    Test,
    /// Raise the stencil where the mask's shapes fall.
    Raise,
    /// Lower it again.
    Lower,
}

/// Which texture a batch binds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Source {
    White,
    Ramp(usize),
    Image { index: usize, clamp: bool, smooth: bool },
    Atlas(usize),
}

struct Batch {
    source: Source,
    blend: u8,
    stencil: Stencil,
    level: u32,
    indices: std::ops::Range<u32>,
}

/// What a frame leaves behind to record.
struct Frame {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    batches: Vec<Batch>,
}

/// The inputs of a frame's build, and the geometry it grows.
struct Build<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    def: &'a MovieDef,
    images: &'a mut dyn GfxImages,
    stage: [f32; 2],
    /// The render target's size in pixels.
    target: [u32; 2],
    /// Where the stage lands on the target: `[left, top, right, bottom]`, each a fraction of the target.
    place: [f32; 4],
    /// `[cos, sin]` of the turn of the stage about its centre (`0x61B420` builds the exe's matrix from it).
    turn: [f32; 2],
    /// What a stroke's vertices move by, in stage pixels, on both axes: [`stroke_shift`].
    stroke_shift: f32,
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
    batches: Vec<Batch>,
}

/// A stage point turned about the stage's centre by `0x61B420`'s matrix `[cos -sin; sin cos]` (`+0x1B0..+0x1C4`), which
/// `0x61B5B6` hands the renderer as its user matrix. On the original's screen the map turns with the rim and the
/// objectives (`0x621460`; scene `menus/minimap_turn_vz`), so on the y-down stage the turn is that matrix's transpose:
/// a negative angle (`0 - [+0x148]`, `0x620F13`) turns the map clockwise.
fn turn_about_centre(stage: [f32; 2], turn: [f32; 2], [px, py]: [f32; 2]) -> [f32; 2] {
    let (dx, dy) = (px - stage[0] * 0.5, py - stage[1] * 0.5);
    [stage[0] * 0.5 + dx * turn[0] + dy * turn[1], stage[1] * 0.5 - dx * turn[1] + dy * turn[0]]
}

/// The twips `0x809080` adds to the x and the y translation of the matrix it draws a shape's lines through, after its
/// fills: `5.0` (`0xB9B700`) over the viewport pixels per movie pixel (`0x80916D`..`0x809175`; `0x8092C6`, `0x8092DA`).
fn stroke_offset_twips(pixels_per_movie_pixel: f32) -> f32 {
    5.0 / pixels_per_movie_pixel
}

/// [`stroke_offset_twips`] in stage pixels (20 twips each) for a stage laid over `place` of a `target` of pixels. The
/// scale is the larger axis's, as `0x7C921B` takes it, so the offset is a quarter of a target pixel there. It is in the
/// stage's space, ahead of the turn: the exe puts it in the shape's matrix (`SetMatrix`), inside the user matrix the
/// Minimap widget gives the renderer (`0x61B5B6`, composed with the viewport's at `0x4AEFE0`).
fn stroke_shift(target: [u32; 2], place: [f32; 4], stage: [f32; 2]) -> f32 {
    let [l, t, r, b] = place;
    let sx = target[0] as f32 * (r - l) / stage[0];
    let sy = target[1] as f32 * (b - t) / stage[1];
    stroke_offset_twips(sx.abs().max(sy.abs())) / 20.0
}

/// The clip-space position of a Direct3D 9 screen position, in pixels of a target of `target` pixels: half a pixel right
/// and down of the plain mapping. Direct3D 9 samples pixel `i` at coordinate `i`, wgpu at `i + 0.5`, so this covers the
/// same pixels and gives them the same texels. The Flash, movie and widget passes take it.
///
/// None of the exe's mappings holds the term. A Flash movie's matrix takes its frame to clip space exactly (`0x4AEFE0`:
/// scale `2/width`, `-2/height` (`0xB92874`, `0xBEAA5C`), translation `-1 - sx·x0`, `1 - sy·y0` (`0xDFDB5C`,
/// `0xB9B664`)), its draws compose only the shape's matrix with it (`0x4AF7A0`), and `PgScaleformStripVP` and
/// `PgScaleformGlyphVP` output the position through that `Mvp` alone. The 2D draws' `Pg2DVP` maps pixels by
/// `InvViewport = (2/W, -2/H, -1, 1)` (`0x8524D0`), and a widget's quads (`0x6179A0`) and glyphs (`0x4AD0A0`) reach it
/// as laid out. A draw that wants wgpu's rule corrects its own vertices: the movie quad subtracts 0.5 (`0x853940`).
pub(crate) fn d3d9_clip_position([x, y]: [f32; 2], [width, height]: [u32; 2]) -> [f32; 2] {
    let (width, height) = (width as f32, height as f32);
    [x / width * 2.0 - 1.0 + 1.0 / width, 1.0 - y / height * 2.0 - 1.0 / height]
}

/// A movie that fills the whole target.
pub const FULL_TARGET: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

pub struct GfxPass {
    format: wgpu::TextureFormat,
    layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    shader: wgpu::ShaderModule,
    pipelines: HashMap<(u8, Stencil), wgpu::RenderPipeline>,
    samplers: HashMap<(bool, bool), wgpu::Sampler>,
    /// Each image once, by its file name: movies share them.
    views: Vec<wgpu::TextureView>,
    view_index: HashMap<String, usize>,
    /// Stage size of each image, to turn pixels into texture coordinates.
    sizes: Vec<[f32; 2]>,
    ramps: Vec<wgpu::TextureView>,
    ramp_index: HashMap<Vec<u8>, usize>,
    atlases: Vec<wgpu::TextureView>,
    atlas_index: HashMap<String, usize>,
    white: wgpu::TextureView,
    bindings: HashMap<Source, wgpu::BindGroup>,
    /// One entry per movie drawn this frame, back to front.
    frames: Vec<Frame>,
}

/// The wgpu blend of a SWF blend mode: retail's `{BLENDOP, SRCBLEND, DESTBLEND}` table at
/// `0x00DFDBA8`, applied by `FUN_004AF660`, which takes a mode of 15 or more as 0. Screen,
/// difference, invert, overlay and hardlight draw as normal there; alpha and erase leave the colour
/// alone. Lighten and darken are `MAX`/`MIN`, which take no factors.
fn blend_state(mode: u8) -> wgpu::BlendState {
    use wgpu::{BlendComponent as C, BlendFactor as F, BlendOperation as O};
    let over = C { src_factor: F::One, dst_factor: F::OneMinusSrcAlpha, operation: O::Add };
    let color = match mode {
        3 => C { src_factor: F::Dst, dst_factor: F::Zero, operation: O::Add },
        5 => C { src_factor: F::One, dst_factor: F::One, operation: O::Max },
        6 => C { src_factor: F::One, dst_factor: F::One, operation: O::Min },
        8 => C { src_factor: F::SrcAlpha, dst_factor: F::One, operation: O::Add },
        9 => C { src_factor: F::SrcAlpha, dst_factor: F::One, operation: O::ReverseSubtract },
        11 | 12 => C { src_factor: F::Zero, dst_factor: F::One, operation: O::Add },
        _ => C { src_factor: F::SrcAlpha, dst_factor: F::OneMinusSrcAlpha, operation: O::Add },
    };
    wgpu::BlendState { color, alpha: over }
}

/// The fragment entry for a blend mode: multiply and darken take their colour pulled toward white by
/// its alpha, `(rgb − 1)·a + 1` (`FUN_004AF950` for solid fills, `CxformTexMultiplyFP` for the rest).
fn fragment_entry(mode: u8) -> &'static str {
    match mode {
        3 | 6 => "fs_toward_white",
        _ => "fs_main",
    }
}

fn upload_rgba(device: &wgpu::Device, queue: &wgpu::Queue, width: u32, height: u32, rgba: &[u8]) -> wgpu::TextureView {
    device
        .create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("gfx texture"),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            rgba,
        )
        .create_view(&wgpu::TextureViewDescriptor::default())
}

impl GfxPass {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> GfxPass {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gfx bgl"),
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
            label: Some("gfx pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        GfxPass {
            format,
            shader: device.create_shader_module(wgpu::include_wgsl!("gfx.wgsl")),
            white: upload_rgba(device, queue, 1, 1, &[255; 4]),
            layout,
            pipeline_layout,
            pipelines: HashMap::new(),
            samplers: HashMap::new(),
            views: Vec::new(),
            view_index: HashMap::new(),
            sizes: Vec::new(),
            ramps: Vec::new(),
            ramp_index: HashMap::new(),
            atlases: Vec::new(),
            atlas_index: HashMap::new(),
            bindings: HashMap::new(),
            frames: Vec::new(),
        }
    }

    fn pipeline(&mut self, device: &wgpu::Device, blend: u8, stencil: Stencil) -> Result<(), String> {
        if self.pipelines.contains_key(&(blend, stencil)) {
            return Ok(());
        }
        let face = |compare, pass_op| wgpu::StencilFaceState {
            compare,
            fail_op: wgpu::StencilOperation::Keep,
            depth_fail_op: wgpu::StencilOperation::Keep,
            pass_op,
        };
        let (front, write_mask) = match stencil {
            Stencil::Test => (face(wgpu::CompareFunction::Equal, wgpu::StencilOperation::Keep), wgpu::ColorWrites::ALL),
            Stencil::Raise => (face(wgpu::CompareFunction::Equal, wgpu::StencilOperation::IncrementClamp), wgpu::ColorWrites::empty()),
            Stencil::Lower => (face(wgpu::CompareFunction::Equal, wgpu::StencilOperation::DecrementClamp), wgpu::ColorWrites::empty()),
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gfx pipeline"),
            layout: Some(&self.pipeline_layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Float32x4, 4 => Float32x3],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some(fragment_entry(blend)),
                targets: &[Some(wgpu::ColorTargetState { format: self.format, blend: Some(blend_state(blend)), write_mask })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_STENCIL,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: wgpu::StencilState { front, back: front, read_mask: 0xFF, write_mask: 0xFF },
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        self.pipelines.insert((blend, stencil), pipeline);
        Ok(())
    }

    fn sampler(&mut self, device: &wgpu::Device, clamp: bool, smooth: bool) {
        self.samplers.entry((clamp, smooth)).or_insert_with(|| {
            let address = if clamp { wgpu::AddressMode::ClampToEdge } else { wgpu::AddressMode::Repeat };
            let filter = if smooth { wgpu::FilterMode::Linear } else { wgpu::FilterMode::Nearest };
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("gfx sampler"),
                address_mode_u: address,
                address_mode_v: address,
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            })
        });
    }

    fn binding(&mut self, device: &wgpu::Device, source: Source) -> Result<(), String> {
        if self.bindings.contains_key(&source) {
            return Ok(());
        }
        let (clamp, smooth) = match source {
            Source::Image { clamp, smooth, .. } => (clamp, smooth),
            _ => (true, true),
        };
        self.sampler(device, clamp, smooth);
        let view = match source {
            Source::White => &self.white,
            Source::Ramp(i) => &self.ramps[i],
            Source::Atlas(i) => &self.atlases[i],
            Source::Image { index, .. } => &self.views[index],
        };
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gfx bind"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.samplers[&(clamp, smooth)]) },
            ],
        });
        self.bindings.insert(source, group);
        Ok(())
    }

    fn ramp(&mut self, build: &Build, ramp: &[[u8; 4]]) -> usize {
        let bytes: Vec<u8> = ramp.iter().flatten().copied().collect();
        if let Some(i) = self.ramp_index.get(&bytes) {
            return *i;
        }
        let i = self.ramps.len();
        self.ramps.push(upload_rgba(build.device, build.queue, ramp.len() as u32, 1, &bytes));
        self.ramp_index.insert(bytes, i);
        i
    }

    fn atlas(&mut self, build: &mut Build, file_name: &str) -> Result<usize, String> {
        if let Some(i) = self.atlas_index.get(file_name) {
            return Ok(*i);
        }
        let texture = build.images.image(file_name)?;
        let view = crate::render::make_bc_view(build.device, build.queue, &texture, false).ok_or_else(|| format!("{file_name} did not upload"))?;
        let i = self.atlases.len();
        self.atlases.push(view);
        self.atlas_index.insert(file_name.to_string(), i);
        Ok(i)
    }

    fn load_image(&mut self, build: &mut Build, id: u16) -> Result<usize, String> {
        let Some(Character::Image(image)) = build.def.characters.get(&id) else {
            return Err(format!("bitmap fill names character {id}, which is not an image"));
        };
        if let Some(index) = self.view_index.get(&image.file_name) {
            return Ok(*index);
        }
        let texture = build.images.image(&image.file_name)?;
        let view = crate::render::make_bc_view(build.device, build.queue, &texture, false)
            .ok_or_else(|| format!("{} did not upload", image.file_name))?;
        let index = self.views.len();
        self.views.push(view);
        self.sizes.push([image.width as f32, image.height as f32]);
        self.view_index.insert(image.file_name.clone(), index);
        Ok(index)
    }

    /// Forget the last frame's movies, before [`Self::prepare`]ing this frame's.
    pub fn begin(&mut self) {
        self.frames.clear();
    }

    /// Add a movie's frame on top of the ones prepared since [`Self::begin`]; its stage fills the target, of
    /// `target` pixels.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        def: &MovieDef,
        items: &[Item],
        images: &mut dyn GfxImages,
        target: [u32; 2],
    ) -> Result<(), String> {
        self.prepare_placed(device, queue, def, items, images, FULL_TARGET, 0.0, target)
    }

    /// [`Self::prepare`] with the stage laid over `place` (`[left, top, right, bottom]`, fractions of the
    /// target) instead of all of it: a Flash widget's movie fills its widget's rect. `angle` (radians) is the
    /// turn the Minimap widget gives its movie (`0x620F00`: the matrix of `-angle`, `0x61B420`), about the stage's centre.
    pub fn prepare_placed(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        def: &MovieDef,
        items: &[Item],
        images: &mut dyn GfxImages,
        place: [f32; 4],
        angle: f32,
        target: [u32; 2],
    ) -> Result<(), String> {
        let stage = [(def.stage[1] - def.stage[0]) as f32 / 20.0, (def.stage[3] - def.stage[2]) as f32 / 20.0];
        let turn = [angle.cos(), angle.sin()];
        let stroke_shift = stroke_shift(target, place, stage);
        let mut build = Build { device, queue, def, images, stage, target, place,turn, stroke_shift, vertices: Vec::new(), indices: Vec::new(), batches: Vec::new() };
        let mut level = 0u32;
        let mut raising = false;
        for item in items {
            match item {
                Item::MaskBegin => raising = true,
                Item::MaskEnd => {
                    raising = false;
                    level += 1;
                }
                Item::MaskPop(draws) => {
                    for draw in draws {
                        self.push_draw(&mut build, draw, Stencil::Lower, level)?;
                    }
                    level = level.checked_sub(1).ok_or("a mask popped with none in force")?;
                }
                Item::Draw(draw) => {
                    let stencil = if raising { Stencil::Raise } else { Stencil::Test };
                    self.push_draw(&mut build, draw, stencil, level)?;
                }
            }
        }
        let Build { vertices, indices, batches, .. } = build;
        for batch in &batches {
            self.pipeline(device, batch.blend, batch.stencil)?;
            self.binding(device, batch.source)?;
        }
        self.frames.push(Frame {
            vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("gfx vertices"),
                contents: bytemuck::cast_slice(&vertices),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("gfx indices"),
                contents: bytemuck::cast_slice(&indices),
                usage: wgpu::BufferUsages::INDEX,
            }),
            batches,
        });
        Ok(())
    }

    fn push_draw(&mut self, build: &mut Build, draw: &Draw, stencil: Stencil, level: u32) -> Result<(), String> {
        for part in draw.parts.iter() {
            let (source, color, kind, uv_of): (Source, [f32; 4], [f32; 3], Box<dyn Fn(usize, f32, f32) -> [f32; 2]>) = match &part.paint {
                Paint::Solid(c) => (Source::White, c.map(|v| v as f32 / 255.0), [0.0; 3], Box::new(|_, _, _| [0.0; 2])),
                Paint::Glyphs { atlas, color, uvs } => (
                    Source::Atlas(self.atlas(build, atlas)?),
                    color.map(|v| v as f32 / 255.0),
                    [1.0, 0.0, 0.0],
                    Box::new(|i, _, _| uvs[i]),
                ),
                Paint::Gradient { ramp, kind, to_unit, spread, focal } => {
                    let mode = match kind {
                        GradientKind::Linear => 2.0,
                        GradientKind::Radial => 3.0,
                        GradientKind::Focal => 4.0,
                    };
                    let matrix = *to_unit;
                    (
                        Source::Ramp(self.ramp(build, ramp)),
                        [1.0; 4],
                        [mode, *spread as f32, *focal],
                        Box::new(move |_, x, y| matrix.apply(x, y)),
                    )
                }
                Paint::Bitmap { id, to_pixels, clamp, smooth } => {
                    let index = self.load_image(build, *id)?;
                    let [w, h] = self.sizes[index];
                    let matrix = *to_pixels;
                    (
                        Source::Image { index, clamp: *clamp, smooth: *smooth },
                        [1.0; 4],
                        [1.0, 0.0, 0.0],
                        Box::new(move |_, x, y| {
                            let [u, v] = matrix.apply(x, y);
                            [u / w, v / h]
                        }),
                    )
                }
            };
            let base = build.vertices.len() as u32;
            let mul: [f32; 4] = std::array::from_fn(|k| color[k] * draw.cxform.mul[k]);
            let shift = if part.stroke { build.stroke_shift } else { 0.0 };
            for (i, [x, y]) in part.vertices.iter().enumerate() {
                let [px, py] = turn_about_centre(build.stage, build.turn, draw.matrix.apply(*x, *y).map(|v| v + shift));
                build.vertices.push(Vertex {
                    position: {
                        let [l, t, r, b] = build.place;
                        let (fx, fy) = (l + px / build.stage[0] * (r - l), t + py / build.stage[1] * (b - t));
                        let [width, height] = build.target.map(|v| v as f32);
                        d3d9_clip_position([fx * width, fy * height], build.target)
                    },
                    uv: uv_of(i, *x, *y),
                    mul,
                    add: draw.cxform.add,
                    kind,
                });
            }
            let start = build.indices.len() as u32;
            build.indices.extend(part.indices.iter().map(|i| i + base));
            let end = build.indices.len() as u32;
            match build.batches.last_mut() {
                Some(b) if b.source == source && b.blend == draw.blend && b.stencil == stencil && b.level == level && b.indices.end == start => {
                    b.indices.end = end;
                }
                _ => build.batches.push(Batch { source, blend: draw.blend, stencil, level, indices: start..end }),
            }
        }
        Ok(())
    }

    /// Record one movie's frame, the `index`th prepared since [`Self::begin`]. The pass needs a
    /// stencil attachment of [`Self::depth_format`].
    pub fn record_frame<'p>(&'p self, pass: &mut wgpu::RenderPass<'p>, index: usize) {
        let frame = &self.frames[index];
        if frame.batches.is_empty() {
            return;
        }
        pass.set_vertex_buffer(0, frame.vertices.slice(..));
        pass.set_index_buffer(frame.indices.slice(..), wgpu::IndexFormat::Uint32);
        for batch in &frame.batches {
            pass.set_pipeline(&self.pipelines[&(batch.blend, batch.stencil)]);
            pass.set_bind_group(0, &self.bindings[&batch.source], &[]);
            pass.set_stencil_reference(batch.level);
            pass.draw_indexed(batch.indices.clone(), 0, 0..1);
        }
    }

    pub fn depth_format() -> wgpu::TextureFormat {
        DEPTH_STENCIL
    }
}

/// Render Flash and Bink movies off screen to RGBA, on a device of its own, in `layers` order.
pub fn render_to_rgba(
    draws: &[crate::flash::FlashDraw],
    images: &mut dyn GfxImages,
    movies: &[crate::movie::MovieDraw],
    layers: &[crate::scene::FrontLayer],
    size: [u32; 2],
    clear: [f64; 4],
) -> Result<Vec<u8>, String> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .map_err(|e| format!("no adapter: {e}"))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("gfx offscreen"),
        required_features: wgpu::Features::TEXTURE_COMPRESSION_BC,
        ..Default::default()
    }))
    .map_err(|e| format!("no device: {e}"))?;
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let extent = wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 };
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("gfx target"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let stencil = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("gfx stencil"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH_STENCIL,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let stencil_view = stencil.create_view(&wgpu::TextureViewDescriptor::default());
    let mut gfx = GfxPass::new(&device, &queue, format);
    gfx.begin();
    for draw in draws {
        gfx.prepare_placed(&device, &queue, &draw.def, &draw.items, images, draw.place, draw.angle, size)?;
    }
    let mut movie_pass = crate::movie_pass::MoviePass::new(&device, format, DEPTH_STENCIL);
    movie_pass.prepare(&device, &queue, movies, size);
    let row = (size[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("gfx readback"),
        size: row as u64 * size[1] as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("gfx offscreen") });
    {
        let mut pass = encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gfx pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: clear[0], g: clear[1], b: clear[2], a: clear[3] }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &stencil_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0), store: wgpu::StoreOp::Discard }),
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            })
            .forget_lifetime();
        for layer in layers {
            match *layer {
                crate::scene::FrontLayer::Flash(i) => gfx.record_frame(&mut pass, i),
                crate::scene::FrontLayer::Movie(i) => movie_pass.record(&mut pass, i),
                crate::scene::FrontLayer::Widgets(i) => panic!("render_to_rgba has no widget pass: layer Widgets({i})"),
            }
        }
    }
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture: &target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(size[1]) },
        },
        extent,
    );
    queue.submit([encoder.finish()]);
    let slice = readback.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("wait for the readback: {e}"))?;
    let data = slice.get_mapped_range().map_err(|e| format!("map the readback: {e}"))?;
    let mut out = Vec::with_capacity((size[0] * size[1] * 4) as usize);
    for y in 0..size[1] as usize {
        let start = y * row as usize;
        out.extend_from_slice(&data[start..start + size[0] as usize * 4]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::{BlendComponent as C, BlendFactor as F, BlendOperation as O};

    /// Rows of retail's table at `0x00DFDBA8`: screen draws as normal; multiply is the destination
    /// times the source and nothing else; a mode past the table is normal.
    #[test]
    fn blend_modes_follow_the_retail_table() {
        let normal = C { src_factor: F::SrcAlpha, dst_factor: F::OneMinusSrcAlpha, operation: O::Add };
        for mode in [0, 1, 2, 4, 7, 10, 13, 14, 15] {
            assert_eq!(blend_state(mode).color, normal, "mode {mode}");
        }
        assert_eq!(blend_state(3).color, C { src_factor: F::Dst, dst_factor: F::Zero, operation: O::Add });
        assert_eq!(blend_state(9).color.operation, O::ReverseSubtract);
        assert_eq!(blend_state(12).color, C { src_factor: F::Zero, dst_factor: F::One, operation: O::Add });
        assert_eq!((fragment_entry(3), fragment_entry(6), fragment_entry(4)), ("fs_toward_white", "fs_toward_white", "fs_main"));
    }

    /// The minimap's map (its movie, turned by `0 - [+0x148]`) puts a world point where the objectives' projection
    /// `0x621460` puts it: the map art's offset from the focus is `(focus - point) / 4` on both axes, as the projection's.
    /// 0.69 is the vz capture's `+0x148` (`runs/menus/pda_map_vz_start/1219_182623`). The bound is the projection's sine
    /// table step (8192 to the turn) at these distances; the opposite turn misses by tens of units.
    #[test]
    fn the_map_turns_with_the_objectives() {
        let frame = crate::widgets::MinimapFrame { centre: [0.0, 0.0], radius: 50.0, scale: 1.0, aspect: 1.0 };
        let (focus, stage) = ([-1468.0, -33.0, 2715.0], [200.0, 200.0]);
        for rotation in [0.69f32, 2.0, -1.0, 3.5] {
            for (x, z) in [(-1450.0, 2700.0), (-1490.0, 2740.0), (-1468.0, 2760.0)] {
                let (p, _) = frame.project(focus, 50.0, rotation, x, z, false);
                let a = 0.0 - rotation;
                let at = [stage[0] * 0.5 + (focus[0] - x), stage[1] * 0.5 + (focus[2] - z)];
                let q = turn_about_centre(stage, [a.cos(), a.sin()], at);
                let q = [q[0] - stage[0] * 0.5, q[1] - stage[1] * 0.5];
                assert!((q[0] - p[0]).abs() < 0.05 && (q[1] - p[1]).abs() < 0.05, "rotation {rotation} ({x}, {z}): map {q:?}, objective {p:?}");
            }
        }
    }
}

#[cfg(test)]
mod fn_vectors_flash_strokes {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// One recorded stub call: the stub's name, the address it returns to and the bytes recorded behind its pointer
    /// argument (the matrix of a `SetMatrix`; empty for a stub that records words only).
    struct Call {
        name: String,
        ret: u32,
        bytes: Vec<u8>,
    }

    fn vectors(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"));
        v
    }

    /// The `calls` output of a case, laid out as the header's `# stub:` lines declare it.
    fn calls(v: &Vectors, case: &Case) -> Vec<Call> {
        let stubs: Vec<(String, Vec<String>)> = v
            .header
            .iter()
            .filter(|(k, _)| k == "stub")
            .map(|(_, line)| {
                let name = line.split(' ').nth(1).expect("a stub's name").to_string();
                let args = line.split_once("args=").expect("a stub's arguments").1;
                (name, args.split(',').filter_map(|a| a.split_once(':')).map(|(_, kind)| kind.to_string()).collect())
            })
            .collect();
        let bytes = &case.outputs[0];
        let mut at = 0;
        let word = |at: &mut usize| {
            *at += 4;
            u32::from_le_bytes(bytes[*at - 4..*at].try_into().expect("a word"))
        };
        let count = word(&mut at);
        assert!(count <= 1000, "case {}: {count} calls", case.index);
        let mut out = Vec::new();
        for _ in 0..count {
            let (name, args) = &stubs[word(&mut at) as usize];
            let ret = word(&mut at);
            let mut behind = Vec::new();
            for kind in args {
                word(&mut at);
                if kind != "word" {
                    let len: usize = kind.parse().expect("a byte count");
                    behind = bytes[at..at + len].to_vec();
                    at += len;
                }
            }
            out.push(Call { name: name.clone(), ret, bytes: behind });
        }
        assert_eq!(at, bytes.len(), "case {}: the calls do not fill the capture", case.index);
        out
    }

    /// A recorded 2x3 matrix: `a b tx c d ty`.
    fn matrix(bytes: &[u8]) -> [f32; 6] {
        assert_eq!(bytes.len(), 24);
        std::array::from_fn(|i| f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().expect("a float")))
    }

    /// The matrix `0x809080` hands the renderer for the lines is the fills' with [`stroke_offset_twips`] added to both
    /// translations and nothing else changed.
    fn assert_offset(fill: [f32; 6], line: [f32; 6], scale: f32, what: &str) {
        let off = stroke_offset_twips(scale);
        let want = [fill[0], fill[1], fill[2] + off, fill[3], fill[4], fill[5] + off];
        assert_eq!(line.map(f32::to_bits), want.map(f32::to_bits), "{what}: scale {scale}, exe {line:?}, port {want:?}");
    }

    #[test]
    fn fn_00809080_the_stroke_offset_of_the_line_matrix() {
        let v = vectors(include_str!("../tests/fn_vectors/00809080.vec"), "0x00809080");
        let (mut with_lines, mut without) = (0, 0);
        for case in &v.cases {
            assert_eq!(case.end, End::Returned, "case {}: {}", case.index, case.detail);
            let context = &case.inputs[0];
            let scale = f32::from_le_bytes(context[0x20..0x24].try_into().expect("the scale"));
            let line_count = u32::from_le_bytes(case.inputs[9][4..8].try_into().expect("the line count"));
            let set: Vec<[f32; 6]> = calls(&v, case).iter().filter(|c| c.name == "set_matrix").map(|c| matrix(&c.bytes)).collect();
            if line_count == 0 {
                assert_eq!(set.len(), 1, "case {}: no lines, one matrix", case.index);
                without += 1;
            } else {
                assert_eq!(set.len(), 2, "case {}: the fills' matrix and the lines'", case.index);
                assert_offset(set[0], set[1], scale, &format!("case {}", case.index));
                with_lines += 1;
            }
        }
        assert!(with_lines > 0 && without > 0, "{with_lines} with lines, {without} without");
    }

    /// The minimap's own frame in the mid-mission capture: every line matrix its `Display` sets is the fills' shifted
    /// by the port's offset for a 256-pixel stage on a 187-pixel viewport.
    #[test]
    fn fn_00809080_the_captured_minimap_display_has_the_ports_offset() {
        let v = vectors(include_str!("../tests/fn_vectors/007cad70.vec"), "0x007cad70");
        let case = &v.cases[0];
        assert_eq!(case.end, End::Returned, "{}", case.detail);
        let (target, stage) = ([187, 187], [256.0, 256.0]);
        let scale = 187.0 / 256.0;
        assert_eq!(stroke_shift(target, FULL_TARGET, stage).to_bits(), (stroke_offset_twips(scale) / 20.0).to_bits());
        let (mut fill, mut lines) = (None, 0);
        for call in calls(&v, case).iter().filter(|c| c.name == "r1c") {
            match call.ret {
                0x0080_91F5 => fill = Some(matrix(&call.bytes)),
                0x0080_92E9 => {
                    assert_offset(fill.expect("a fill matrix before the lines'"), matrix(&call.bytes), scale, "minimap");
                    lines += 1;
                }
                other => panic!("SetMatrix from 0x{other:08X}"),
            }
        }
        assert!(lines > 0, "no line matrix in the capture");
    }

    /// The offset is a quarter of a target pixel on the larger-scale axis: the same stage distance on both axes.
    #[test]
    fn a_stroke_moves_a_quarter_pixel_on_the_larger_scale_axis() {
        assert_eq!(stroke_shift([1280, 720], FULL_TARGET, [640.0, 480.0]), 0.125);
        assert_eq!(stroke_shift([640, 960], FULL_TARGET, [640.0, 480.0]), 0.125);
        assert_eq!(stroke_shift([1280, 720], [0.0, 0.0, 0.25, 0.25], [640.0, 480.0]), 0.5);
    }
}
