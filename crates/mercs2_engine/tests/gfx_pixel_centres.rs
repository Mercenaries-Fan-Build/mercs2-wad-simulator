//! Flash, movies and widgets are rasterised as the original's Direct3D 9 rasterises them: pixel `i` samples coordinate
//! `i`. The exe's Flash renderer (`0x4AEFE0`, `0x4AF7A0`; `PgScaleformStripVP`, `PgScaleformGlyphVP`) and its widget
//! draws (`Pg2DVP`, `0x6179A0`) correct for no half pixel; its movie quad subtracts 0.5 itself (`0x853940`). So each
//! expectation below is worked from that rule: an edge at `e` covers the pixels `i >= e`, and pixel `i` takes what is
//! drawn at `i`.

use mercs2_engine::flash::FlashDraw;
use mercs2_engine::gfx::stage::{Draw, Item};
use mercs2_engine::gfx::tess::{Paint, Part};
use mercs2_engine::gfx_pass::{render_to_rgba, GfxPass, NoImages, FULL_TARGET};
use mercs2_engine::movie::MovieDraw;
use mercs2_engine::scene::FrontLayer;
use mercs2_engine::widget_pass::{TextureKey, WidgetImages, WidgetPass, WidgetQuad};
use mercs2_formats::gfx_def::{Cxform, GradientKind, Matrix, MovieDef};

/// The target's and the stage's side, in pixels: a stage pixel is a target pixel.
const SIDE: usize = 16;

/// A rectangle from `lo` to `hi` on both axes, in pixels of the target.
fn square(lo: f32, hi: f32, paint: Paint) -> Draw {
    let part = Part { paint, vertices: vec![[lo, lo], [hi, lo], [hi, hi], [lo, hi]], indices: vec![0, 1, 2, 0, 2, 3], stroke: false };
    Draw { parts: std::sync::Arc::new(vec![part]), matrix: Matrix::IDENTITY, cxform: Cxform::IDENTITY, blend: 0 }
}

/// The red channel of each pixel of `items` drawn over black.
fn render(items: Vec<Item>) -> Vec<u8> {
    render_on([SIDE, SIDE], items)
}

/// [`render`] on a target and stage of `width` by `height` pixels.
fn render_on([width, height]: [usize; 2], items: Vec<Item>) -> Vec<u8> {
    let def = std::rc::Rc::new(MovieDef { stage: [0, width as i32 * 20, 0, height as i32 * 20], ..MovieDef::default() });
    let draw = FlashDraw { def, items, place: FULL_TARGET, angle: 0.0 };
    let size = [width as u32, height as u32];
    let rgba = render_to_rgba(std::slice::from_ref(&draw), &mut NoImages, &[], &[FrontLayer::Flash(0)], size, [0.0, 0.0, 0.0, 1.0])
        .expect("render");
    rgba.as_chunks::<4>().0.iter().map(|p| p[0]).collect()
}

/// White on the pixels both of whose indices lie in `covered`, black elsewhere.
fn expect_square(red: &[u8], covered: std::ops::Range<usize>) {
    for y in 0..SIDE {
        for x in 0..SIDE {
            let want = if covered.contains(&x) && covered.contains(&y) { 255 } else { 0 };
            assert_eq!(red[y * SIDE + x], want, "pixel ({x}, {y})");
        }
    }
}

/// A shape from 3.75 to 8.25 covers pixels 4 to 8; wgpu's own rule would give it 4 to 7.
#[test]
fn a_shape_covers_the_pixels_direct3d_9_gives_it() {
    let white = Paint::Solid([255; 4]);
    expect_square(&render(vec![Item::Draw(square(3.75, 8.25, white))]), 4..9);
}

/// The move is half a pixel on each axis of a target whose sides differ.
#[test]
fn each_axis_moves_by_half_of_its_own_pixel() {
    let (width, height) = (4 * SIDE, SIDE);
    let red = render_on([width, height], vec![Item::Draw(square(3.75, 8.25, Paint::Solid([255; 4])))]);
    for y in 0..height {
        for x in 0..width {
            let want = if (4..9).contains(&x) && (4..9).contains(&y) { 255 } else { 0 };
            assert_eq!(red[y * width + x], want, "pixel ({x}, {y})");
        }
    }
}

#[test]
fn a_shape_over_the_whole_target_covers_its_first_and_last_pixels() {
    let white = Paint::Solid([255; 4]);
    expect_square(&render(vec![Item::Draw(square(0.0, SIDE as f32, white))]), 0..SIDE);
}

/// The two screen sizes the whole-screen draws are checked at.
const SCREENS: [[u32; 2]; 2] = [[1280, 720], [1920, 1080]];

/// Every pixel of a `size` picture is white.
fn expect_white(rgba: &[u8], [width, height]: [u32; 2], what: &str) {
    assert_eq!(rgba.len(), (width * height * 4) as usize, "{what}");
    for (n, p) in rgba.as_chunks::<4>().0.iter().enumerate() {
        let n = n as u32;
        assert_eq!(p[0], 255, "{what} at {width}x{height}: pixel ({}, {})", n % width, n / width);
    }
}

/// A full-screen movie's quad, as `FlashStage` takes it from `0x853940`: half a pixel left of and above the screen.
#[test]
fn a_full_screen_movie_covers_every_pixel() {
    for size @ [width, height] in SCREENS {
        let rect = [-0.5, -0.5, width as f32 - 0.5, height as f32 - 0.5];
        let white = [255; 16];
        let movie = MovieDraw { widget: 1, rect, size: [2, 2], rgba: &white, fresh: true };
        let rgba = render_to_rgba(&[], &mut NoImages, &[movie], &[FrontLayer::Movie(0)], size, [0.0, 0.0, 0.0, 1.0]).expect("render");
        expect_white(&rgba, size, "movie");
    }
}

#[test]
fn a_full_screen_flash_movie_covers_every_pixel() {
    for size @ [width, height] in SCREENS {
        let twips = [0, width as i32 * 20, 0, height as i32 * 20];
        let def = std::rc::Rc::new(MovieDef { stage: twips, ..MovieDef::default() });
        let part = Part {
            paint: Paint::Solid([255; 4]),
            vertices: vec![[0.0, 0.0], [width as f32, 0.0], [width as f32, height as f32], [0.0, height as f32]],
            indices: vec![0, 1, 2, 0, 2, 3],
            stroke: false,
        };
        let shape = Draw { parts: std::sync::Arc::new(vec![part]), matrix: Matrix::IDENTITY, cxform: Cxform::IDENTITY, blend: 0 };
        let draw = FlashDraw { def, items: vec![Item::Draw(shape)], place: FULL_TARGET, angle: 0.0 };
        let rgba = render_to_rgba(std::slice::from_ref(&draw), &mut NoImages, &[], &[FrontLayer::Flash(0)], size, [0.0, 0.0, 0.0, 1.0])
            .expect("render");
        expect_white(&rgba, size, "flash");
    }
}

/// The widget pass gives no texture to a quad of this test.
struct NoWidgetImages;

impl WidgetImages for NoWidgetImages {
    fn image(&mut self, key: &TextureKey) -> Result<mercs2_formats::texture::TextureData, String> {
        Err(format!("asked for {key:?}"))
    }
}

/// One untextured white widget quad over `rect`, drawn over black on a target of `size`.
fn render_widget(rect: [f32; 4], size: [u32; 2]) -> Vec<u8> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).expect("an adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).expect("a device");
    let texture = |format, usage| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let target = texture(format, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
    let stencil = texture(GfxPass::depth_format(), wgpu::TextureUsages::RENDER_ATTACHMENT);
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let stencil_view = stencil.create_view(&wgpu::TextureViewDescriptor::default());
    let mut widgets = WidgetPass::new(&device, &queue, format, GfxPass::depth_format());
    let quad = WidgetQuad { widget: 1, texture: None, rect, uv: [0.0, 0.0, 1.0, 1.0], color: [1.0; 4], rotation: 0.0, aspect: 1.0, over_flash: false, pie: None };
    widgets.prepare(&device, &queue, &[quad], &mut NoWidgetImages, size).expect("prepare");
    let row = (size[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(row) * u64::from(size[1]),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &stencil_view,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                stencil_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0), store: wgpu::StoreOp::Discard }),
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        widgets.record(&mut pass, 0);
    }
    encoder.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo { buffer: &readback, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(size[1]) } },
        wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
    );
    queue.submit([encoder.finish()]);
    let slice = readback.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    device.poll(wgpu::PollType::wait_indefinitely()).expect("wait");
    let data = slice.get_mapped_range().expect("map");
    data.chunks(row as usize).flat_map(|line| line[..size[0] as usize * 4].iter().copied()).collect()
}

#[test]
fn a_full_screen_widget_covers_every_pixel() {
    for size @ [width, height] in SCREENS {
        expect_white(&render_widget([0.0, 0.0, width as f32, height as f32], size), size, "widget");
    }
}

/// A widget from 3.75 to 8.25 covers pixels 4 to 8, as a Flash shape there does.
#[test]
fn a_widget_covers_the_pixels_direct3d_9_gives_it() {
    let rgba = render_widget([3.75, 3.75, 8.25, 8.25], [SIDE as u32; 2]);
    let red: Vec<u8> = rgba.as_chunks::<4>().0.iter().map(|p| p[0]).collect();
    expect_square(&red, 4..9);
}

#[test]
fn a_mask_covers_the_pixels_its_shape_does() {
    let white = || Paint::Solid([255; 4]);
    let mask = square(3.75, 8.25, white());
    let items = vec![
        Item::MaskBegin,
        Item::Draw(mask.clone()),
        Item::MaskEnd,
        Item::Draw(square(0.0, SIDE as f32, white())),
        Item::MaskPop(vec![mask]),
    ];
    expect_square(&render(items), 4..9);
}

/// A ramp from 0 to 255 across the target reads `16 i` at pixel `i`, not the `16 i + 8` of a sample half a pixel on.
#[test]
fn a_pixel_takes_the_paint_at_its_whole_coordinate() {
    let ramp = (0..=255u8).map(|v| [v, v, v, 255]).collect();
    let half = SIDE as f32 / 2.0;
    let to_unit = Matrix { a: 1.0 / half, tx: -1.0, d: 1.0 / half, ty: -1.0, ..Matrix::IDENTITY };
    let paint = Paint::Gradient { ramp, kind: GradientKind::Linear, to_unit, spread: 0, focal: 0.0 };
    let red = render(vec![Item::Draw(square(0.0, SIDE as f32, paint))]);
    for x in 0..SIDE {
        let want = 16 * x as i32;
        // The ramp's texel centres are half a level below `16 i`, so the filtered value rounds either way.
        assert!((i32::from(red[8 * SIDE + x]) - want).abs() <= 1, "pixel {x}: {}, want {want}", red[8 * SIDE + x]);
    }
}
