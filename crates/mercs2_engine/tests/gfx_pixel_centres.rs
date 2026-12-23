//! Flash is rasterised as the original's Direct3D 9 rasterises it: pixel `i` samples coordinate `i`. The exe's Flash
//! renderer corrects for no half pixel (`0x4AEFE0`, `0x4AF7A0`; `PgScaleformStripVP`, `PgScaleformGlyphVP`), so each
//! expectation below is worked from that rule: an edge at `e` covers the pixels `i >= e`, and pixel `i` takes what the
//! movie paints at `i`.

use mercs2_engine::flash::FlashDraw;
use mercs2_engine::gfx::stage::{Draw, Item};
use mercs2_engine::gfx::tess::{Paint, Part};
use mercs2_engine::gfx_pass::{render_to_rgba, NoImages, FULL_TARGET};
use mercs2_engine::scene::FrontLayer;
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
