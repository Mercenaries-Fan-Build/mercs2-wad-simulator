//! egui host for the workshop: a hand-rolled winit → egui event bridge plus the egui-wgpu
//! paint path, rendered through the engine's `Scene` overlay hook (`render_with` /
//! `render_menu_with`). Hand-rolled while the engine was on winit 0.29 and `egui-winit` 0.37
//! targeted 0.30 — the bridge below is the ~10% of it this tool needs.

use std::sync::Arc;

use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::Window;

pub struct Gui {
    pub ctx: egui::Context,
    renderer: egui_wgpu::Renderer,
    events: Vec<egui::Event>,
    modifiers: egui::Modifiers,
    pointer: egui::Pos2,
    ppp: f32,
    size: [u32; 2],
    /// Output of the last `run` (painted by `paint` inside the overlay hook).
    jobs: Vec<egui::ClippedPrimitive>,
    tex_delta: egui::TexturesDelta,
    /// Wall-clock epoch for `RawInput.time`. egui does NOT read the clock itself — with
    /// `time: None` it counts frames at an assumed 60 fps, so on a fast-rendering app a normal
    /// 150 ms click "lasts" several egui-seconds and gets voided by the 0.8 s click limit
    /// (diagnosed from a live trace: 9 clean press/release pairs, only a fast tap clicked).
    start: std::time::Instant,
    /// OS clipboard (lazy): egui only EMITS copied text via `PlatformOutput`; the integration
    /// must deliver it — this is what makes the context menus' "Copy …" actions real.
    clipboard: Option<arboard::Clipboard>,
    /// The window — the integration must deliver `PlatformOutput.cursor_icon` to it (egui only
    /// EMITS the desired cursor; nothing changes it otherwise). Drives the hand cursor over buttons.
    window: Arc<Window>,
    /// The cursor egui last requested, so we only call `set_cursor` when it changes.
    cursor: egui::CursorIcon,
}

impl Gui {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat, window: &Arc<Window>) -> Gui {
        let ctx = egui::Context::default();
        // The workshop's "field-workbench" identity: warm gunmetal, Bahnschrift stencil headings,
        // brass = live/selected, hazard-orange = irreversible. See theme.rs values below.
        theme::install(&ctx);
        // `run`'s build closure carries the frame's one-shot state (taken requests, drained
        // queues), so it runs exactly once a frame; egui's default of 2 would repeat it on a
        // discarded pass.
        ctx.options_mut(|o| o.max_passes = std::num::NonZeroUsize::MIN);
        let size = window.inner_size();
        Gui {
            ctx,
            renderer: egui_wgpu::Renderer::new(
                device,
                format,
                egui_wgpu::RendererOptions { msaa_samples: 1, dithering: false, ..Default::default() },
            ),
            events: Vec::new(),
            modifiers: egui::Modifiers::default(),
            pointer: egui::Pos2::ZERO,
            ppp: window.scale_factor() as f32,
            size: [size.width, size.height],
            jobs: Vec::new(),
            tex_delta: egui::TexturesDelta::default(),
            start: std::time::Instant::now(),
            clipboard: None,
            window: window.clone(),
            cursor: egui::CursorIcon::Default,
        }
    }

    /// Feed a winit event. Returns true when egui CONSUMED it (pointer over a panel, text into a
    /// widget) — the caller should then skip its own camera/shortcut handling.
    pub fn on_event(&mut self, event: &WindowEvent) -> bool {
        match event {
            WindowEvent::Resized(s) => {
                self.size = [s.width, s.height];
                false
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.ppp = *scale_factor as f32;
                false
            }
            WindowEvent::ModifiersChanged(m) => {
                let s = m.state();
                self.modifiers = egui::Modifiers {
                    alt: s.alt_key(),
                    ctrl: s.control_key(),
                    shift: s.shift_key(),
                    mac_cmd: false,
                    command: s.control_key(),
                };
                self.events.push(egui::Event::ModifiersChanged(self.modifiers));
                false
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = egui::pos2(position.x as f32 / self.ppp, position.y as f32 / self.ppp);
                self.events.push(egui::Event::PointerMoved(self.pointer));
                self.ctx.egui_is_using_pointer()
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => egui::PointerButton::Primary,
                    MouseButton::Right => egui::PointerButton::Secondary,
                    MouseButton::Middle => egui::PointerButton::Middle,
                    _ => return false,
                };
                let pressed = *state == ElementState::Pressed;
                self.events.push(egui::Event::PointerButton {
                    pos: self.pointer,
                    button,
                    pressed,
                    modifiers: self.modifiers,
                });
                // Hover-based: `egui_wants_pointer_input` alone misses the PRESS (its any-down state
                // is a frame behind), which would start a camera drag under the panel.
                self.ctx.is_pointer_over_egui() || self.ctx.egui_wants_pointer_input()
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (unit, d) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => {
                        (egui::MouseWheelUnit::Line, egui::vec2(*x, *y))
                    }
                    MouseScrollDelta::PixelDelta(p) => (
                        egui::MouseWheelUnit::Point,
                        egui::vec2(p.x as f32 / self.ppp, p.y as f32 / self.ppp),
                    ),
                };
                self.events.push(egui::Event::MouseWheel {
                    unit,
                    delta: d,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: self.modifiers,
                });
                self.ctx.is_pointer_over_egui() || self.ctx.egui_wants_pointer_input()
            }
            WindowEvent::KeyboardInput {
                event: KeyEvent { physical_key: PhysicalKey::Code(code), state, text, repeat, .. },
                ..
            } => {
                if let Some(key) = map_key(*code) {
                    self.events.push(egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: *state == ElementState::Pressed,
                        repeat: *repeat,
                        modifiers: self.modifiers,
                    });
                }
                if *state == ElementState::Pressed && self.ctx.egui_wants_keyboard_input() {
                    if let Some(t) = text {
                        let printable: String =
                            t.chars().filter(|c| !c.is_control()).collect();
                        if !printable.is_empty() {
                            self.events.push(egui::Event::Text(printable));
                        }
                    }
                }
                self.ctx.egui_wants_keyboard_input()
            }
            _ => false,
        }
    }

    /// Run one GUI frame: `build` lays out the panels; the paint jobs are stashed for `paint`.
    pub fn run(&mut self, build: impl FnMut(&mut egui::Ui)) {
        let screen =
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(self.size[0] as f32, self.size[1] as f32) / self.ppp);
        let mut raw = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(self.start.elapsed().as_secs_f64()),
            events: std::mem::take(&mut self.events),
            focused: true,
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point =
            Some(self.ppp);
        let out = self.ctx.run_ui(raw, build);
        // Deliver copy actions (context menus, Ctrl+C in text fields) to the OS clipboard.
        for command in &out.platform_output.commands {
            let egui::OutputCommand::CopyText(text) = command else { continue };
            if self.clipboard.is_none() {
                self.clipboard = arboard::Clipboard::new()
                    .map_err(|e| eprintln!("[gui] clipboard unavailable: {e}"))
                    .ok();
            }
            if let Some(cb) = &mut self.clipboard {
                if let Err(e) = cb.set_text(text.clone()) {
                    eprintln!("[gui] clipboard write failed: {e}");
                }
            }
        }
        // Deliver the cursor: egui sets IBeam over text, resize cursors over panel splitters, etc.;
        // where it leaves Default but the pointer is over an interactive widget, show a hand so
        // clickable elements read as clickable. (`egui_wants_pointer_input()` alone is too broad — it is
        // true over empty panel background — so gate on egui NOT already asking for a cursor AND a
        // widget wanting the click.)
        let mut want = out.platform_output.cursor_icon;
        if want == egui::CursorIcon::Default
            && self.ctx.egui_wants_pointer_input()
            && !self.ctx.egui_wants_keyboard_input()
        {
            want = egui::CursorIcon::PointingHand;
        }
        if want != self.cursor {
            self.cursor = want;
            self.window.set_cursor(to_winit_cursor(want));
        }
        self.jobs = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        // Kept until `paint`, which a hidden window's frames never reach.
        self.tex_delta.append(out.textures_delta);
    }

    /// Show a texture the app renders itself (a movie's frame) as an egui image, linearly filtered.
    pub fn register_native(&mut self, device: &wgpu::Device, view: &wgpu::TextureView) -> egui::TextureId {
        self.renderer.register_native_texture(device, view, wgpu::FilterMode::Linear)
    }

    /// Point a [`Self::register_native`] id at a new texture (the old one was resized away).
    pub fn update_native(&mut self, device: &wgpu::Device, view: &wgpu::TextureView, id: egui::TextureId) {
        self.renderer.update_egui_texture_from_wgpu_texture(device, view, wgpu::FilterMode::Linear, id);
    }

    /// Forget a [`Self::register_native`] id.
    pub fn free_native(&mut self, id: egui::TextureId) {
        self.renderer.free_texture(&id);
    }

    /// Paint the last `run` inside the engine's overlay hook (own render pass on the swapchain).
    pub fn paint(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        size: [u32; 2],
    ) {
        for (id, deltas) in &self.tex_delta.set {
            for delta in deltas {
                self.renderer.update_texture(device, queue, *id, delta);
            }
        }
        let desc = egui_wgpu::ScreenDescriptor {
            size_in_pixels: size,
            pixels_per_point: self.ppp,
        };
        self.renderer.update_buffers(device, queue, encoder, &self.jobs, &desc);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("egui pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            }).forget_lifetime();
            self.renderer.render(&mut pass, &self.jobs, &desc);
        }
        for id in &self.tex_delta.free {
            self.renderer.free_texture(id);
        }
        self.tex_delta.clear();
    }
}

impl Drop for Gui {
    /// Deltas a hidden window never painted have no renderer left to go to.
    fn drop(&mut self) {
        self.tex_delta.clear();
    }
}

/// One frame with no painter, as the tests draw it: the frame's texture uploads (the font atlas)
/// have no renderer to go to, so they are cleared here, as [`Gui`]'s drop clears a hidden window's.
#[cfg(test)]
pub(crate) fn run_headless(ctx: &egui::Context, input: egui::RawInput, build: impl FnMut(&mut egui::Ui)) {
    ctx.run_ui(input, build).textures_delta.clear();
}

/// The edge of the screen a [`held_side_panel`] sits on (egui keeps its own side type private).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    /// Under the centre, between the side panels: `width` is then its height.
    Bottom,
}

/// A resizable side panel held at `width`, which only a drag of the panel's edge changes.
///
/// egui 0.37 sizes a side panel by its content: it stores the frame's rect as the next size
/// (`panel.rs:869,919`), so a row wider than the panel ratchets it wider up to the top of its range
/// and narrow content shrinks it back to the bottom. Here the panel is shown at exactly `width`
/// (`exact_size`), so content can neither widen nor shrink it; a widget that does not fit is
/// clipped at the edge, where it can be seen. A drag of the edge — read at the start of the pass,
/// as egui reads it — sets `width` within `range`, and the resize cursor is the one `range` gives.
pub fn held_side_panel<R>(
    root: &mut egui::Ui,
    side: Side,
    id: impl egui::AsIdSalt,
    range: egui::Rangef,
    width: &mut f32,
    frame: egui::Frame,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let salt = egui::IdSalt::new(id);
    let avail = root.available_rect_before_wrap();
    let edge = match side {
        Side::Left => avail.left(),
        Side::Right => avail.right(),
        Side::Bottom => avail.bottom(),
    };
    // The panel's own id and resize handle (`Panel::id`, `resize_widget_id` in `panel.rs`).
    let resize_id = root.scope_id().with(salt).with("__resize");
    let drag = root.read_response(resize_id);
    if let Some(r) = &drag {
        if r.dragged() {
            if let Some(p) = r.interact_pointer_pos() {
                *width = match side {
                    Side::Bottom => (p.y - edge).abs(),
                    Side::Left | Side::Right => (p.x - edge).abs(),
                };
            }
        }
    }
    let room = if matches!(side, Side::Bottom) { avail.height() } else { avail.width() };
    *width = width.clamp(range.min, range.max).min(room);
    let (panel, separator) = match side {
        Side::Left => (egui::Panel::left(salt), SeparatorEdge::Right),
        Side::Right => (egui::Panel::right(salt), SeparatorEdge::Left),
        Side::Bottom => (egui::Panel::bottom(salt), SeparatorEdge::Top),
    };
    let out = panel.resizable(true).exact_size(*width).frame(panel_frame(frame, separator)).show(root, |ui| {
        // In a child the panel does not measure: egui cuts a panel's rect back to its range from
        // the left edge (`panel.rs:863`), so a right panel's overflow would carry its edge with it.
        let mut content = ui.new_child(egui::UiBuilder::new().max_rect(ui.max_rect()));
        add(&mut content)
    });
    // egui picks the cursor from the panel's own range, which `exact_size` collapses to one
    // width; pick it from the real range instead.
    if root.read_response(resize_id).is_some_and(|r| r.hovered() || r.dragged()) {
        use Side::{Bottom, Left, Right};
        let icon = match side {
            Bottom if *width <= range.min => egui::CursorIcon::ResizeNorth,
            Bottom if *width < range.max => egui::CursorIcon::ResizeVertical,
            Bottom => egui::CursorIcon::ResizeSouth,
            _ if *width <= range.min => {
                if side == Left { egui::CursorIcon::ResizeEast } else { egui::CursorIcon::ResizeWest }
            }
            _ if *width < range.max => egui::CursorIcon::ResizeHorizontal,
            Right => egui::CursorIcon::ResizeEast,
            Left => egui::CursorIcon::ResizeWest,
        };
        root.set_cursor_icon(icon);
    }
    out
}

/// The edge of a panel its separator line lies on.
#[derive(Clone, Copy)]
pub enum SeparatorEdge {
    Left,
    Right,
    Top,
    Bottom,
}

/// `frame` for a panel with a separator line on `edge`, so the content keeps the panel's full size:
/// egui's panel takes the line's pixel out of the frame's outer margin (`Panel::resolve_frame`), so
/// the same pixel is given back from the inner margin.
pub fn panel_frame(mut frame: egui::Frame, edge: SeparatorEdge) -> egui::Frame {
    match edge {
        SeparatorEdge::Left => frame.inner_margin.left -= 1,
        SeparatorEdge::Right => frame.inner_margin.right -= 1,
        SeparatorEdge::Top => frame.inner_margin.top -= 1,
        SeparatorEdge::Bottom => frame.inner_margin.bottom -= 1,
    }
    frame
}

#[cfg(test)]
mod held_side_panel_tests {
    use super::{held_side_panel, Side};

    fn range() -> egui::Rangef {
        egui::Rangef::new(300.0, 480.0)
    }

    /// Run `frames` passes of a right panel with content `content_w` wide, held at `width`;
    /// returns the panel's width on each pass, measured from the screen's right edge to the
    /// panel's left edge (content wider than the panel runs past the right edge, clipped).
    fn run(width: &mut f32, content_w: f32, frames: usize) -> Vec<f32> {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1000.0));
        let mut shown = Vec::new();
        for _ in 0..frames {
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            super::run_headless(&ctx, input, |root| {
                let r = held_side_panel(root, Side::Right, "held", range(), width, egui::Frame::NONE, |ui| {
                    ui.allocate_space(egui::vec2(content_w, 10.0));
                });
                shown.push(screen.right() - r.response.rect.left());
            });
        }
        shown
    }

    /// Without the hold, egui 0.37 widens the panel to its content and keeps it there. Held, its
    /// edge stays put every pass; the content overflows and is clipped.
    #[test]
    fn content_wider_than_the_panel_does_not_widen_it() {
        let mut width = 372.0;
        let shown = run(&mut width, 450.0, 30);
        assert_eq!(width, 372.0, "held width moved to {width}");
        assert!(shown.iter().all(|w| (w - 372.0).abs() < 0.5), "drawn at {shown:?}");
    }

    /// Without the hold, narrow content shrinks it to the bottom of its range; held, it stays.
    #[test]
    fn content_narrower_than_the_panel_does_not_shrink_it() {
        let mut width = 372.0;
        let shown = run(&mut width, 50.0, 30);
        assert_eq!(width, 372.0);
        assert!(shown.iter().all(|w| (w - 372.0).abs() < 0.5), "drawn at {shown:?}");
    }

    /// Dragging the edge is what changes the width, and the panel keeps the dragged width.
    #[test]
    fn a_drag_of_the_edge_sets_the_width() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1000.0));
        let mut width = 372.0f32;
        let edge = egui::pos2(1600.0 - 372.0, 500.0);
        let press = |pressed| egui::Event::PointerButton {
            pos: edge,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let steps = vec![
            vec![egui::Event::PointerMoved(edge)],
            vec![press(true)],
            vec![egui::Event::PointerMoved(edge - egui::vec2(40.0, 0.0))],
            vec![egui::Event::PointerMoved(edge - egui::vec2(80.0, 0.0))],
            vec![egui::Event::PointerMoved(edge - egui::vec2(80.0, 0.0))],
            vec![egui::Event::PointerButton {
                pos: edge - egui::vec2(80.0, 0.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
            vec![],
            vec![],
        ];
        let mut shown = 0.0;
        for events in steps {
            let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            super::run_headless(&ctx, input, |root| {
                let r = held_side_panel(root, Side::Right, "held", range(), &mut width, egui::Frame::NONE, |ui| {
                    ui.allocate_space(egui::vec2(50.0, 10.0));
                });
                shown = r.response.rect.width();
            });
        }
        assert!((width - 452.0).abs() < 0.5, "dragged width is {width}");
        assert!((shown - 452.0).abs() < 0.5, "panel shows {shown}");
    }

    /// A width outside the range is brought into it.
    #[test]
    fn the_held_width_stays_in_range() {
        let mut width = 900.0;
        let shown = run(&mut width, 10.0, 2);
        assert_eq!(width, 480.0);
        assert!(shown.iter().all(|w| (w - 480.0).abs() < 0.5), "drawn at {shown:?}");
    }
}

#[cfg(test)]
mod cjk_font_tests {
    use super::theme;

    /// Lines from the retail Japanese string table (`japanese_P000_Q3`): kanji, hiragana,
    /// katakana, full-width `！` and the ideographic space and full stop.
    const RETAIL: &str = "素敵だねえ。取引成立だ。ビバ！\u{3000}ベネズエラ！対戦車地雷";

    fn frame(ctx: &egui::Context) {
        super::run_headless(ctx, egui::RawInput::default(), |_| {});
    }

    fn covers(ctx: &egui::Context, style: &egui::TextStyle) -> bool {
        ctx.fonts_mut(|f| f.has_glyphs(&theme::font(style), RETAIL))
    }

    /// The repo's committed face, the one `--pack-data` copies into the bundle.
    fn committed_face() -> Vec<u8> {
        let home = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../workshop_data");
        theme::read_cjk_font(&home).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn the_bundle_face_draws_the_japanese_table_in_every_style() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        frame(&ctx);
        assert!(!covers(&ctx, &egui::TextStyle::Body), "the platform faces already cover the table");
        theme::add_cjk_font(&ctx, committed_face());
        frame(&ctx);
        for (style, _) in theme::type_scale() {
            assert!(covers(&ctx, &style), "{style:?} still lacks glyphs of {RETAIL:?}");
        }
    }

    /// After every text face of each family and before egui's icon face (the platform faces keep
    /// every glyph they have), and once even when the boot adds it again (a second boot after the
    /// data folder changes).
    #[test]
    fn the_face_comes_once_after_every_familys_text_faces() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        frame(&ctx);
        theme::add_cjk_font(&ctx, committed_face());
        theme::add_cjk_font(&ctx, committed_face());
        frame(&ctx);
        let defs = ctx.fonts(|f| f.definitions().clone());
        for (family, faces) in &defs.families {
            let n = faces.iter().filter(|f| f.as_str() == "noto_sans_jp").count();
            assert_eq!(n, 1, "{family:?} lists the face {n} times: {faces:?}");
            let at = faces.iter().position(|f| f == "noto_sans_jp").unwrap();
            let rest: Vec<&str> = faces[at + 1..].iter().map(String::as_str).collect();
            assert!(rest.is_empty() || rest == ["emoji-icon-font"], "{family:?}: {faces:?}");
        }
    }

    /// Full-width `！` and `？` draw from the Japanese face, not from egui's icon face, which maps
    /// icon glyphs to both and drew them heavier than the text around them.
    #[test]
    fn full_width_punctuation_comes_from_the_japanese_face() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        theme::add_cjk_font(&ctx, committed_face());
        frame(&ctx);
        let defs = ctx.fonts(|f| f.definitions().clone());
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            // The first face of the family that has the glyph is the one that draws it.
            for c in ['！', '？'] {
                let first = defs.families[&family]
                    .iter()
                    .find(|face| {
                        let one = egui::Context::default();
                        let mut d = defs.clone();
                        d.families.insert(egui::FontFamily::Proportional, vec![(*face).clone()]);
                        one.set_fonts(d);
                        frame(&one);
                        one.fonts_mut(|f| f.has_glyph(&theme::font(&egui::TextStyle::Body), c))
                    })
                    .map(String::as_str);
                assert_eq!(first, Some("noto_sans_jp"), "{family:?} draws {c} from {first:?}");
            }
        }
    }

    #[test]
    fn a_bundle_without_the_face_is_an_error_naming_it() {
        let dir = std::env::temp_dir().join("m2ws_no_cjk_face");
        let _ = std::fs::create_dir_all(&dir);
        let e = theme::read_cjk_font(&dir).unwrap_err();
        assert!(e.contains(&dir.join(theme::CJK_FONT).display().to_string()), "{e}");
    }
}

/// The workshop's visual system — one place for the palette + type + spacing so every panel reads
/// as one tool. Colours and roles mirror the approved redesign mockup: warm gunmetal neutrals,
/// **brass** for what's live/selected, **hazard-orange** reserved for the irreversible.
#[allow(dead_code)] // the palette is a complete token set; not every token is wired yet
pub mod theme {
    use egui::{Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle};

    // ── palette (warm gunmetal / painted metal) ──
    pub const G0: Color32 = Color32::from_rgb(0x12, 0x13, 0x16); // app ground
    pub const G1: Color32 = Color32::from_rgb(0x1a, 0x1c, 0x20); // panels
    pub const G2: Color32 = Color32::from_rgb(0x22, 0x25, 0x2b); // cards / inputs
    pub const G3: Color32 = Color32::from_rgb(0x2b, 0x2f, 0x37); // raised / hover
    pub const LINE: Color32 = Color32::from_rgb(0x33, 0x37, 0x3f);
    pub const LINE2: Color32 = Color32::from_rgb(0x42, 0x47, 0x4f);
    pub const TX: Color32 = Color32::from_rgb(0xdc, 0xd8, 0xce); // warm neutral text
    pub const DIM: Color32 = Color32::from_rgb(0x9a, 0x95, 0x8a);
    pub const FAINT: Color32 = Color32::from_rgb(0x67, 0x63, 0x5a);
    // semantic accents
    pub const BRASS: Color32 = Color32::from_rgb(0xe6, 0xb2, 0x3c); // live / selected
    pub const BRASS_DK: Color32 = Color32::from_rgb(0xa6, 0x7c, 0x22);
    pub const BRASS_SOFT: Color32 = Color32::from_rgb(0x35, 0x30, 0x1c); // brass @ ~12% over G1
    pub const HAZARD: Color32 = Color32::from_rgb(0xe8, 0x76, 0x3a); // irreversible only
    pub const HAZARD_SOFT: Color32 = Color32::from_rgb(0x34, 0x24, 0x1a);
    pub const GOOD: Color32 = Color32::from_rgb(0x8f, 0xbf, 0x4f);
    // Unreal-style vector-field axis strips.
    pub const AXIS_X: Color32 = Color32::from_rgb(0xc8, 0x55, 0x4e);
    pub const AXIS_Y: Color32 = Color32::from_rgb(0x7c, 0xaa, 0x46);
    pub const AXIS_Z: Color32 = Color32::from_rgb(0x4f, 0x86, 0xc6);
    pub const GOOD_SOFT: Color32 = Color32::from_rgb(0x20, 0x2a, 0x17); // green @ ~12% over the ground
    pub const GOOD_DK: Color32 = Color32::from_rgb(0x53, 0x73, 0x2c);
    pub const BAD: Color32 = Color32::from_rgb(0xd5, 0x60, 0x4c);
    pub const INFO: Color32 = Color32::from_rgb(0x63, 0xa6, 0xcf);

    /// The Live page's own palette: the board draws it cold and blue, apart from the workbenches.
    pub mod live {
        use egui::Color32;

        pub const HEAD: Color32 = Color32::from_rgb(0x12, 0x17, 0x1f);
        pub const PANEL: Color32 = Color32::from_rgb(0x15, 0x1a, 0x22);
        pub const WELL: Color32 = Color32::from_rgb(0x0b, 0x0e, 0x13);
        pub const RAISED: Color32 = Color32::from_rgb(0x22, 0x30, 0x3f);
        pub const GLASS: Color32 = Color32::from_rgba_premultiplied(8, 10, 14, 205);
        pub const LINE: Color32 = Color32::from_rgb(0x28, 0x30, 0x3d);
        pub const TX: Color32 = Color32::from_rgb(0xe7, 0xec, 0xf3);
        pub const DIM: Color32 = Color32::from_rgb(0xaa, 0xb4, 0xc2);
        pub const FAINT: Color32 = Color32::from_rgb(0x6f, 0x7d, 0x8e);
        pub const GREEN: Color32 = Color32::from_rgb(0x37, 0xd6, 0x7a);
        pub const BLUE: Color32 = Color32::from_rgb(0x1e, 0x9b, 0xff);
        pub const AMBER: Color32 = Color32::from_rgb(0xf0, 0xa9, 0x2b);
        pub const GOLD: Color32 = Color32::from_rgb(0xf6, 0xd9, 0x8a);
        pub const RED: Color32 = Color32::from_rgb(0xef, 0x50, 0x64);
        pub const PINK: Color32 = Color32::from_rgb(0xec, 0x48, 0x99);
        pub const ORANGE: Color32 = Color32::from_rgb(0xf9, 0x73, 0x16);
        pub const TEAL: Color32 = Color32::from_rgb(0x74, 0xdd, 0xc8);
        pub const VIOLET: Color32 = Color32::from_rgb(0xc3, 0xb1, 0xfb);
        pub const OLIVE: Color32 = Color32::from_rgb(0x8f, 0xbf, 0x4f);
    }

    /// The condensed industrial display family (Bahnschrift, shipped on Windows). Falls back to the
    /// proportional stack when absent so `FontFamily::Name("disp")` always resolves.
    pub fn disp() -> FontFamily {
        FontFamily::Name("disp".into())
    }

    /// Display-face tags, eyebrows and chip labels.
    pub fn style_eyebrow() -> TextStyle {
        TextStyle::Name("eyebrow".into())
    }
    /// Display-face panel titles.
    pub fn style_title() -> TextStyle {
        TextStyle::Name("title".into())
    }
    /// Monospace at body size, for values that read as primary content.
    pub fn style_mono_body() -> TextStyle {
        TextStyle::Name("mono_body".into())
    }

    /// The Workshop type scale — every text size in the app is one of these styles, and none is
    /// smaller than 11px. `install` registers them; `font` resolves one for `Painter::text`.
    pub fn type_scale() -> [(TextStyle, FontId); 8] {
        [
            (TextStyle::Small, FontId::new(11.0, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(13.0, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(13.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(11.0, FontFamily::Monospace)),
            (style_mono_body(), FontId::new(13.0, FontFamily::Monospace)),
            (style_eyebrow(), FontId::new(11.0, disp())),
            (style_title(), FontId::new(15.0, disp())),
            (TextStyle::Heading, FontId::new(18.0, disp())),
        ]
    }

    /// The `FontId` of a type-scale style, for painter calls that take a font directly.
    pub fn font(style: &TextStyle) -> FontId {
        type_scale()
            .into_iter()
            .find(|(s, _)| s == style)
            .map(|(_, f)| f)
            .unwrap_or_else(|| panic!("{style:?} is not in the Workshop type scale"))
    }

    fn load_font(defs: &mut egui::FontDefinitions, key: &str, paths: &[&str]) -> bool {
        for p in paths {
            if let Ok(bytes) = std::fs::read(p) {
                defs.font_data.insert(key.to_owned(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
                return true;
            }
        }
        false
    }

    /// The Japanese face the reference bundle carries (Noto Sans JP Regular, SIL Open Font License
    /// 1.1; the license ships beside it as `NotoSansJP-OFL.txt`). None of the platform faces
    /// `install` loads has CJK glyphs, so without it the Japanese string table draws as boxes.
    pub const CJK_FONT: &str = "NotoSansJP-Regular.otf";

    /// [`CJK_FONT`] read from the bundle at `home`; an error naming the path when it cannot be read.
    pub fn read_cjk_font(home: &std::path::Path) -> Result<Vec<u8>, String> {
        let p = home.join(CJK_FONT);
        std::fs::read(&p).map_err(|e| {
            format!("{}: {e} (the reference bundle's Japanese face, which the Text page draws with)", p.display())
        })
    }

    /// Set `install`'s faces with the Japanese face after each family's text faces. egui looks
    /// each glyph up face by face in family order, so text the other faces cover draws exactly as
    /// before and only what they lack (kana, kanji, full-width punctuation) comes from it. It goes
    /// ahead of egui's icon face (`emoji-icon-font`), which maps icon glyphs to the full-width `！`
    /// and `？` and would draw them in the middle of Japanese lines. Built from the platform faces
    /// rather than read back from `ctx`, which has no fonts before its first frame (the boot
    /// screen is drawn by the engine, not egui).
    pub fn add_cjk_font(ctx: &egui::Context, bytes: Vec<u8>) {
        const KEY: &str = "noto_sans_jp";
        const EGUI_ICONS: &str = "emoji-icon-font";
        let mut defs = platform_fonts();
        defs.font_data.insert(KEY.to_owned(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
        for faces in defs.families.values_mut() {
            let at = faces.iter().position(|f| f == EGUI_ICONS).unwrap_or(faces.len());
            faces.insert(at, KEY.to_owned());
        }
        ctx.set_fonts(defs);
    }

    pub fn install(ctx: &egui::Context) {
        // ── fonts ──
        ctx.set_fonts(platform_fonts());
        // The Japanese face comes from the reference bundle once the boot has it (`add_cjk_font`).

        // ── type scale + visuals ──
        let mut style = (*ctx.global_style()).clone();
        for (s, f) in type_scale() {
            style.text_styles.insert(s, f);
        }
        install_visuals(ctx, style);
    }

    /// The platform faces `install` sets: the native body face, the display face, egui's own.
    fn platform_fonts() -> egui::FontDefinitions {
        let mut fonts = egui::FontDefinitions::default();
        // Body: prefer the platform's native UI face ahead of egui's default proportional.
        //
        // `load_font` walks the list and returns false if none load, so a platform with none of them
        // simply keeps egui's built-in font. The list previously held only the Windows paths, so on
        // macOS and Linux both lookups always failed — not a crash, but the app never got a native
        // face and the display family silently collapsed onto the proportional stack.
        //
        // `.ttc` collections are deliberately not listed: `FontData::from_owned` wants a single face.
        const BODY_FONTS: &[&str] = &[
            "C:/Windows/Fonts/segoeui.ttf",                    // Windows: Segoe UI
            "/System/Library/Fonts/Supplemental/Arial.ttf",     // macOS
            "/Library/Fonts/Arial.ttf",                         // macOS, older layout
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",  // Linux: Debian/Ubuntu
            "/usr/share/fonts/TTF/DejaVuSans.ttf",              // Linux: Arch
            "/usr/share/fonts/liberation/LiberationSans-Regular.ttf", // Linux: Fedora
        ];
        // Display face for the stencil eyebrows / headings — a condensed/narrow cut on each platform.
        const DISPLAY_FONTS: &[&str] = &[
            "C:/Windows/Fonts/bahnschrift.ttf",                        // Windows
            "/System/Library/Fonts/Supplemental/Arial Narrow.ttf",      // macOS
            "/usr/share/fonts/truetype/dejavu/DejaVuSansCondensed.ttf", // Linux: Debian/Ubuntu
            "/usr/share/fonts/liberation-narrow/LiberationSansNarrow-Regular.ttf", // Linux: Fedora
        ];
        if load_font(&mut fonts, "segoe", BODY_FONTS) {
            fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "segoe".to_owned());
        }
        let disp_key = if load_font(&mut fonts, "disp_ttf", DISPLAY_FONTS) {
            // Bahnschrift sits high in its line box vs Segoe — nudge the baseline down so disp labels
            // and body/mono text vertically centre together (visible on the command bar).
            //
            // This factor was measured for the Windows pair (Bahnschrift over Segoe UI) and is applied
            // to whichever display face loaded. The non-Windows cuts have not been measured, so on
            // those platforms treat it as an approximation, not a tuned value.
            if let Some(fd) = fonts.font_data.get_mut("disp_ttf") {
                std::sync::Arc::make_mut(fd).tweak.y_offset_factor = 0.09;
            }
            vec!["disp_ttf".to_owned()]
        } else {
            // No Bahnschrift: alias the display family to the proportional stack.
            fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default()
        };
        fonts.families.insert(FontFamily::Name("disp".into()), disp_key);
        fonts
    }

    fn install_visuals(ctx: &egui::Context, mut style: egui::Style) {
        let mut v = egui::Visuals::dark();
        v.panel_fill = G1;
        v.window_fill = G2;
        v.window_stroke = Stroke::new(1.0, LINE2);
        v.extreme_bg_color = G0;
        v.faint_bg_color = G2;
        v.override_text_color = Some(TX);
        v.hyperlink_color = BRASS;
        v.selection.bg_fill = BRASS_SOFT;
        v.selection.stroke = Stroke::new(1.0, BRASS);
        v.window_corner_radius = CornerRadius::same(7);
        let round = CornerRadius::same(5);
        // widgets
        v.widgets.noninteractive.bg_fill = G1;
        v.widgets.noninteractive.weak_bg_fill = G1;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, DIM);
        v.widgets.noninteractive.corner_radius = round;
        v.widgets.inactive.bg_fill = G2;
        v.widgets.inactive.weak_bg_fill = G2;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, LINE);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, TX);
        v.widgets.inactive.corner_radius = round;
        v.widgets.hovered.bg_fill = G3;
        v.widgets.hovered.weak_bg_fill = G3;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, LINE2);
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, TX);
        v.widgets.hovered.corner_radius = round;
        v.widgets.hovered.expansion = 1.0;
        v.widgets.active.bg_fill = G3;
        v.widgets.active.weak_bg_fill = G3;
        v.widgets.active.bg_stroke = Stroke::new(1.0, BRASS_DK);
        v.widgets.active.fg_stroke = Stroke::new(1.0, BRASS);
        v.widgets.active.corner_radius = round;
        v.widgets.active.expansion = 1.0;
        v.widgets.open.bg_fill = G2;
        v.widgets.open.weak_bg_fill = G2;
        v.widgets.open.bg_stroke = Stroke::new(1.0, LINE);
        v.widgets.open.corner_radius = round;
        v.handle_shape = egui::style::HandleShape::Circle;
        v.weak_text_color = Some(v.gray_out(TX));
        // Unhinted glyphs on whole pixels, with the coverage curve the atlas has always had.
        v.text_options.color_transfer_function = egui::epaint::FontColorTransferFunction::Gamma(0.55);
        v.text_options.font_hinting = false;
        v.text_options.subpixel_binning = false;
        style.visuals = v;

        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(9.0, 4.0);
        style.spacing.interact_size = egui::vec2(40.0, 18.0);
        // egui's `text_edit_width` now includes the text edit's margin (4 each side).
        style.spacing.text_edit_width = 288.0;
        style.spacing.scroll.fade.strength = 0.0;
        style.spacing.scroll.kinetic.rubber_band = false;
        // A window's or popup's 1px stroke counts in egui's frame layout; these are its content
        // insets (10 and 6) less that pixel.
        style.spacing.window_margin = egui::Margin::same(9);
        style.spacing.menu_margin = egui::Margin::same(5);
        style.interaction.resize_grab_radius_side = 5.0;
        style.animation_time = 1.0 / 12.0;
        style.override_text_valign = None;
        ctx.set_global_style(style);
        // Edges fall where the layout puts them, not on the nearest pixel.
        ctx.tessellation_options_mut(|o| {
            o.round_rects_to_pixels = false;
            o.round_line_segments_to_pixels = false;
        });
    }

    /// A bordered word in a card's header, in `color` or neutral. It is cut to the width left, and its
    /// hover then gives it whole.
    pub fn tag(ui: &mut egui::Ui, label: &str, color: Option<Color32>) {
        let (txt, stroke) = color.map_or((TX, LINE2), |c| (c, c.gamma_multiply(0.6)));
        let pad = egui::vec2(5.0, 1.0);
        let galley = egui::WidgetText::from(disp_text(label, style_eyebrow(), txt)).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            (ui.available_width() - 2.0 * pad.x).max(0.0),
            style_eyebrow(),
        );
        let (rect, resp) = ui.allocate_exact_size(galley.size() + 2.0 * pad, egui::Sense::hover());
        ui.painter().rect_stroke(rect, 3.0, egui::Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
        let cut = galley.elided;
        ui.painter().galley(rect.min + pad, galley, txt);
        if cut {
            resp.on_hover_text(label);
        }
    }

    /// The filter field of a list: a search glyph and the text.
    pub fn filter_field(ui: &mut egui::Ui, text: &mut String) {
        egui::Frame::NONE
            .fill(G0)
            .corner_radius(egui::CornerRadius::same(6))
            .inner_margin(egui::Margin::symmetric(8, 4))
            .apply_stroke_and_expansion_without_layout_shift(egui::Stroke::new(1.0, LINE), 0.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(13.0, 13.0), egui::Sense::hover());
                    let (c, s) = (r.center(), egui::Stroke::new(1.4, FAINT));
                    ui.painter().circle_stroke(c + egui::vec2(-1.5, -1.5), 4.0, s);
                    ui.painter().line_segment([c + egui::vec2(1.8, 1.8), c + egui::vec2(5.0, 5.0)], s);
                    ui.add(
                        egui::TextEdit::singleline(text)
                            .hint_text("filter…")
                            .frame(egui::Frame::NONE.inner_margin(TEXT_EDIT_MARGIN))
                            .desired_width(f32::INFINITY),
                    );
                });
            });
    }

    /// A HUD chip drawn over the viewport (Orbit / clip position / legend). `on` = lit brass;
    /// `dot` paints a small status square before the label. Non-interactive (status only).
    pub fn chip(ui: &mut egui::Ui, label: &str, on: bool, dot: Option<Color32>) {
        let (fg, bg, stroke) = if on {
            (BRASS, BRASS_SOFT, BRASS_DK)
        } else {
            (DIM, Color32::from_rgba_unmultiplied(14, 16, 20, 205), LINE)
        };
        egui::Frame::NONE
            .fill(bg)
            .corner_radius(egui::CornerRadius::same(3))
            .inner_margin(egui::Margin::symmetric(9, 4))
            .apply_stroke_and_expansion_without_layout_shift(egui::Stroke::new(1.0, stroke), 0.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if let Some(c) = dot {
                        let (r, _) = ui.allocate_exact_size(egui::vec2(6.0, 6.0), egui::Sense::hover());
                        ui.painter().rect_filled(r, egui::CornerRadius::same(1), c);
                    }
                    ui.label(disp_text(label.to_uppercase(), style_eyebrow(), fg));
                });
            });
    }

    /// A stencil eyebrow label (Bahnschrift, uppercased, dim) — the section-header voice.
    pub fn eyebrow(ui: &mut egui::Ui, text: &str) -> egui::Response {
        ui.add(egui::Label::new(
            egui::RichText::new(text.to_uppercase())
                .text_style(style_eyebrow())
                .color(DIM),
        ))
    }

    /// Display-face rich text in one of the display styles (`style_eyebrow`, `style_title`,
    /// `TextStyle::Heading`) and a colour.
    pub fn disp_text(text: impl Into<String>, style: TextStyle, color: Color32) -> egui::RichText {
        egui::RichText::new(text.into()).text_style(style).color(color)
    }

    /// A framed inspector card: a rounded panel with a stencil eyebrow header (brass tick + title +
    /// optional right-aligned badge) and the body below. This is the defining inspector element.
    pub fn card<R>(
        ui: &mut egui::Ui,
        title: &str,
        badge: Option<&str>,
        add: impl FnOnce(&mut egui::Ui) -> R,
    ) -> R {
        card_header(ui, title, badge, None::<fn(&mut egui::Ui)>, add)
    }

    /// [`card`], with `head` drawn in its header between the title and the badge, in the width they leave.
    pub fn card_with<R>(
        ui: &mut egui::Ui,
        title: &str,
        badge: Option<&str>,
        head: impl FnOnce(&mut egui::Ui),
        add: impl FnOnce(&mut egui::Ui) -> R,
    ) -> R {
        card_header(ui, title, badge, Some(head), add)
    }

    fn card_header<R>(
        ui: &mut egui::Ui,
        title: &str,
        badge: Option<&str>,
        head: Option<impl FnOnce(&mut egui::Ui)>,
        add: impl FnOnce(&mut egui::Ui) -> R,
    ) -> R {
        egui::Frame::NONE
            .fill(G2)
            .corner_radius(egui::CornerRadius::same(6))
            .inner_margin(egui::Margin::symmetric(11, 9))
            .apply_stroke_and_expansion_without_layout_shift(egui::Stroke::new(1.0, LINE), 0.0)
            .outer_margin(egui::Margin { bottom: 10, ..Default::default() })
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(6.0, 6.0), egui::Sense::hover());
                    ui.painter().rect_filled(r, egui::CornerRadius::ZERO, BRASS_DK);
                    ui.add_space(3.0);
                    ui.label(disp_text(title.to_uppercase(), style_eyebrow(), DIM));
                    if badge.is_some() || head.is_some() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if let Some(b) = badge {
                                ui.label(egui::RichText::new(b).monospace().color(FAINT));
                            }
                            if let Some(head) = head {
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), head);
                            }
                        });
                    }
                });
                ui.add_space(3.0);
                ui.separator();
                ui.add_space(5.0);
                add(ui)
            })
            .inner
    }

    /// A framed panel with no eyebrow header — wraps a collapsible section so it reads as a card
    /// alongside the `card()`s while keeping its own collapse control.
    pub fn panel<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
        egui::Frame::NONE
            .fill(G2)
            .corner_radius(egui::CornerRadius::same(6))
            .inner_margin(egui::Margin::symmetric(10, 7))
            .apply_stroke_and_expansion_without_layout_shift(egui::Stroke::new(1.0, LINE), 0.0)
            .outer_margin(egui::Margin { bottom: 10, ..Default::default() })
            .show(ui, add)
            .inner
    }

    /// Monospace text in a sunken `G0` well — for the literal bytes/YAML a recipe writes, or any
    /// verbatim format dump. Selectable so the author can copy it. Wraps rather than scrolls, since
    /// callers put it inside the inspector's own scroll.
    pub fn code_block(ui: &mut egui::Ui, text: &str) {
        egui::Frame::NONE
            .fill(G0)
            .corner_radius(egui::CornerRadius::same(4))
            .inner_margin(egui::Margin::symmetric(8, 6))
            .apply_stroke_and_expansion_without_layout_shift(egui::Stroke::new(1.0, LINE), 0.0)
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(text).monospace().color(DIM))
                        .selectable(true)
                        .wrap(),
                );
            });
    }

    /// A COLLAPSIBLE framed inspector section: the `card()` look (rounded panel, brass-tick stencil
    /// eyebrow + optional badge) but with a persistent expand/collapse toggle. The body has NO inner
    /// scroll area — an open section shows its full content and the single outer inspector scroll
    /// handles the length, so nothing is squeezed into a tiny sub-window. `title` must be STATIC (it
    /// is the persistence key); put dynamic counts in `badge`.
    pub fn section(
        ui: &mut egui::Ui,
        title: &str,
        badge: Option<&str>,
        default_open: bool,
        add: impl FnOnce(&mut egui::Ui),
    ) {
        egui::Frame::NONE
            .fill(G2)
            .corner_radius(egui::CornerRadius::same(6))
            .inner_margin(egui::Margin::symmetric(11, 8))
            .apply_stroke_and_expansion_without_layout_shift(egui::Stroke::new(1.0, LINE), 0.0)
            .outer_margin(egui::Margin { bottom: 10, ..Default::default() })
            .show(ui, |ui| {
                // A collapsed section has only its header inside; without this the card
                // shrinks to the header's width instead of spanning the panel.
                ui.set_width(ui.available_width());
                let id = ui.make_persistent_id(("sect", title));
                egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, default_open)
                    .show_header(ui, |ui| {
                        let (r, _) = ui.allocate_exact_size(egui::vec2(6.0, 6.0), egui::Sense::hover());
                        ui.painter().rect_filled(r, egui::CornerRadius::ZERO, BRASS_DK);
                        ui.add_space(3.0);
                        ui.label(disp_text(title.to_uppercase(), style_eyebrow(), DIM));
                        if let Some(b) = badge {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                // Cut to the width the title leaves, so a narrow panel does not overflow.
                                ui.add(egui::Label::new(egui::RichText::new(b).monospace().color(FAINT)).truncate());
                            });
                        }
                    })
                    .body_unindented(|ui| {
                        ui.add_space(5.0);
                        add(ui);
                    });
            });
    }

    /// A tier-3 **Advanced** reveal: format-level detail a normal read never needs — raw hashes,
    /// descriptor/ASET rows, host-group numbers, state hashes, chunk inventory. Hidden by default
    /// behind a persistent, dim disclosure, so the common case stays uncluttered and "show me the
    /// bytes" is one click away. This is the single place the Tier-3-behind-a-reveal rule is spelled,
    /// so every panel reveals the same way. `key` must be STATIC and unique within its section.
    ///
    /// Returns whether the reveal is open, so a caller can skip building expensive rows when hidden.
    pub fn advanced(ui: &mut egui::Ui, key: &str, add: impl FnOnce(&mut egui::Ui)) -> bool {
        let id = ui.make_persistent_id(("adv", key));
        let mut open = ui.data_mut(|d| d.get_temp::<bool>(id).unwrap_or(false));
        let marker = if open { '\u{25be}' } else { '\u{25b8}' }; // ▾ / ▸
        let resp = ui
            .add(egui::Label::new(disp_text(format!("{marker} ADVANCED"), style_eyebrow(), FAINT))
                .sense(egui::Sense::click()))
            .on_hover_text("format-level detail — raw hashes and descriptor rows");
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            open = !open;
            ui.data_mut(|d| d.insert_temp(id, open));
        }
        if open {
            ui.add_space(3.0);
            add(ui);
        }
        open
    }

    /// A full-width framed, clickable row (the LOD-tier / segment / clip chip). `fill`/`border` carry
    /// the state colour (green = drawn/passing, brass = selected, neutral = idle). Returns the row's
    /// click response; add the row's columns inside `add`.
    pub fn row_chip<R>(
        ui: &mut egui::Ui,
        fill: egui::Color32,
        border: egui::Color32,
        add: impl FnOnce(&mut egui::Ui) -> R,
    ) -> egui::Response {
        let ir = egui::Frame::NONE
            .fill(fill)
            .corner_radius(egui::CornerRadius::same(5))
            .inner_margin(egui::Margin::symmetric(9, 5))
            .apply_stroke_and_expansion_without_layout_shift(egui::Stroke::new(1.0, border), 0.0)
            .outer_margin(egui::Margin { bottom: 4, ..Default::default() })
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_width(ui.available_width());
                    add(ui);
                });
            });
        ir.response.interact(egui::Sense::click())
    }

    /// A small rounded toggle pill (destruction states, filters). Brass when `on`, dim when off.
    ///
    /// Measured and painted rather than built on a `Frame`: a `Frame` starts at the cursor and
    /// reserves its rect with `allocate_rect`, which never wraps, so a row of them in
    /// `horizontal_wrapped` runs off the panel. Reserving the measured size wraps like any widget.
    pub fn pill(ui: &mut egui::Ui, label: &str, on: bool) -> egui::Response {
        let (fill, stroke, txt) = if on { (BRASS_SOFT, BRASS_DK, BRASS) } else { (G0, LINE, DIM) };
        let pad = egui::vec2(8.0, 3.0);
        let galley = egui::WidgetText::from(disp_text(label, style_eyebrow(), txt)).into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            style_eyebrow(),
        );
        let size = galley.size() + 2.0 * pad;
        // The 4 px right/bottom margin is reserved with the pill so a row breaks between pills.
        let (id, space) = ui.allocate_space(size + egui::vec2(4.0, 4.0));
        let rect = egui::Rect::from_min_size(space.min, size);
        let resp = ui.interact(rect, id, egui::Sense::click());
        if ui.is_rect_visible(rect) {
            ui.painter().rect(rect, egui::CornerRadius::same(4), fill, egui::Stroke::new(1.0, stroke), egui::StrokeKind::Middle);
            ui.painter().galley(rect.min + pad, galley, txt);
        }
        resp
    }

    /// A toggle chip drawn over the viewport: green when `on`, dim on a dark plate when off.
    pub fn toggle_chip(ui: &mut egui::Ui, label: &str, on: bool) -> egui::Response {
        let (fill, stroke, txt) =
            if on { (GOOD_SOFT, GOOD_DK, GOOD) } else { (Color32::from_rgba_unmultiplied(14, 16, 20, 205), LINE, DIM) };
        let pad = egui::vec2(8.0, 3.0);
        let galley = egui::WidgetText::from(disp_text(label.to_uppercase(), style_eyebrow(), txt)).into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            style_eyebrow(),
        );
        let size = galley.size() + 2.0 * pad;
        let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
        if ui.is_rect_visible(rect) {
            ui.painter().rect(rect, egui::CornerRadius::same(3), fill, egui::Stroke::new(1.0, stroke), egui::StrokeKind::Middle);
            ui.painter().galley(rect.min + pad, galley, txt);
        }
        resp
    }

    /// One row of tabs, the open one lit brass. Returns the tab clicked.
    pub fn tab_row<T: Copy + PartialEq>(ui: &mut egui::Ui, tabs: &[(T, &str)], open: T) -> Option<T> {
        let mut clicked = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for &(tab, name) in tabs {
                let on = tab == open;
                let galley =
                    ui.painter().layout_no_wrap(name.to_uppercase(), font(&style_eyebrow()), if on { BRASS } else { TX });
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 18.0, 24.0), egui::Sense::click());
                let fill = if on {
                    BRASS_SOFT
                } else if resp.hovered() {
                    G2
                } else {
                    Color32::TRANSPARENT
                };
                let p = ui.painter();
                p.rect_filled(rect, egui::CornerRadius::same(4), fill);
                p.galley(rect.center() - galley.size() / 2.0, galley, if on { BRASS } else { TX });
                if resp.clicked() {
                    clicked = Some(tab);
                }
            }
        });
        clicked
    }

    /// A thin track `width` wide with a brass tick at `place` (0 at its left end, 1 at its right);
    /// the space alone for `None`.
    pub fn range_tick(ui: &mut egui::Ui, width: f32, place: Option<f32>) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 12.0), egui::Sense::hover());
        let Some(place) = place else { return };
        let p = ui.painter();
        let track = egui::Rect::from_center_size(rect.center(), egui::vec2(width, 4.0));
        p.rect_filled(track, egui::CornerRadius::same(2), LINE);
        let x = track.left() + place.clamp(0.0, 1.0) * (width - 2.0);
        p.rect_filled(egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(2.0, 12.0)), egui::CornerRadius::ZERO, BRASS);
    }

    /// A key → value row inside a card body: dim label left, tabular mono value right-aligned.
    pub fn kv(ui: &mut egui::Ui, key: &str, value: egui::RichText) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(key).color(DIM));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(value.monospace());
            });
        });
    }

    /// A slider whose rail shows against a card: egui draws the rail in the inactive widget fill,
    /// which this theme sets to the card colour. `width` is the rail's; the slider is returned.
    pub fn scrub(ui: &mut egui::Ui, width: f32, slider: egui::Slider<'_>) -> egui::Response {
        ui.scope(|ui| {
            ui.spacing_mut().slider_width = width;
            ui.visuals_mut().widgets.inactive.bg_fill = LINE;
            ui.add(slider.trailing_fill(true))
        })
        .inner
    }

    /// A curve `f` over `x0..=x1`, sampled once per pixel column, in a `height`-tall inset strip
    /// as wide as the row; the y range is the curve's own (a flat curve is drawn mid-height), with
    /// a brass playhead at `at`. Clicking or dragging on the strip returns the x it was put at.
    pub fn curve(ui: &mut egui::Ui, height: f32, x0: f32, x1: f32, at: f32, f: impl Fn(f32) -> f32) -> Option<f32> {
        let (rect, resp) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::click_and_drag());
        let p = ui.painter_at(rect);
        p.rect(rect, egui::CornerRadius::same(3), G0, egui::Stroke::new(1.0, LINE), egui::StrokeKind::Middle);
        let inner = rect.shrink(4.0);
        let span = (x1 - x0).max(f32::EPSILON);
        let cols = inner.width().max(2.0) as usize;
        let ys: Vec<f32> = (0..=cols).map(|i| f(x0 + span * i as f32 / cols as f32)).collect();
        let (lo, hi) = ys.iter().fold((f32::MAX, f32::MIN), |(l, h), &y| (l.min(y), h.max(y)));
        let to_y = |y: f32| if hi > lo { inner.bottom() - (y - lo) / (hi - lo) * inner.height() } else { inner.center().y };
        let pts: Vec<egui::Pos2> =
            ys.iter().enumerate().map(|(i, &y)| egui::pos2(inner.left() + i as f32, to_y(y))).collect();
        p.add(egui::Shape::line(pts, egui::Stroke::new(1.5, TX)));
        let px = inner.left() + ((at - x0) / span).clamp(0.0, 1.0) * inner.width();
        p.line_segment([egui::pos2(px, rect.top()), egui::pos2(px, rect.bottom())], egui::Stroke::new(1.0, BRASS));
        if resp.clicked() || resp.dragged() {
            if let Some(pos) = resp.interact_pointer_pos() {
                return Some(x0 + ((pos.x - inner.left()) / inner.width()).clamp(0.0, 1.0) * span);
            }
        }
        None
    }

    /// A 26×26 LOD/state bit chip. Returns whether it was clicked.
    pub fn bit_chip(ui: &mut egui::Ui, label: &str, on: bool) -> bool {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::click());
        let (fill, stroke, txt) =
            if on { (BRASS_SOFT, BRASS_DK, BRASS) } else { (G0, LINE, FAINT) };
        let p = ui.painter();
        p.rect(rect, egui::CornerRadius::same(4), fill, egui::Stroke::new(1.0, stroke), egui::StrokeKind::Middle);
        p.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            font(&TextStyle::Monospace),
            txt,
        );
        resp.clicked()
    }

    /// A single Unreal-style scrub cell: a flat inset field with a coloured axis strip on the left
    /// edge, drag-to-scrub anywhere on it, click-to-type. `strip` = the axis colour (X/Y/Z), or
    /// `FAINT` for a plain scalar. Returns the `DragValue` response so callers can test `.changed()`.
    /// `total_w` is the WHOLE cell footprint; the inner drag value is sized to fill what's left after
    /// the axis strip + margins, so callers pass a stretched width and the field fills it.
    fn scrub_cell(
        ui: &mut egui::Ui,
        strip: Color32,
        value: &mut f32,
        speed: f32,
        total_w: f32,
    ) -> egui::Response {
        // A fixed-width cell painted by hand so the value can be LEFT-aligned in tabular monospace
        // (UE style) — every column's digits then start at the same x. add_sized would centre them.
        let (rect, _) = ui.allocate_exact_size(egui::vec2(total_w, 22.0), egui::Sense::hover());
        let p = ui.painter();
        p.rect(rect, egui::CornerRadius::same(3), G0, egui::Stroke::new(1.0, LINE), egui::StrokeKind::Middle);
        p.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(rect.left(), rect.top() + 2.0),
                egui::vec2(3.0, rect.height() - 4.0),
            ),
            egui::CornerRadius { nw: 2, sw: 2, ne: 0, se: 0 },
            strip,
        );
        let inner = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 9.0, rect.top()),
            egui::pos2(rect.right() - 4.0, rect.bottom()),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                // Flatten the DragValue chrome so it reads as a field, not a button.
                let w = ui.visuals_mut();
                w.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                w.widgets.inactive.bg_stroke = egui::Stroke::NONE;
                w.widgets.hovered.weak_bg_fill = Color32::TRANSPARENT;
                w.widgets.hovered.bg_stroke = egui::Stroke::NONE;
                w.widgets.active.weak_bg_fill = Color32::TRANSPARENT;
                w.widgets.active.bg_stroke = egui::Stroke::NONE;
                ui.add(
                    egui::DragValue::new(value)
                        .speed(speed)
                        // Fixed 3 decimals + a leading space for non-negatives, so in monospace the
                        // sign column and decimal points line up down every column (no ragged X).
                        .custom_formatter(|n, _| {
                            if n < 0.0 {
                                format!("{n:.3}")
                            } else {
                                format!(" {n:.3}")
                            }
                        })
                        .custom_parser(|s| s.trim().parse::<f64>().ok()),
                )
            })
            .inner
        })
        .inner
    }

    /// The shared label-column width (a UE-style splitter): the caption takes the left HALF of the
    /// row, the value fields share the right half, so all fields start at the same x panel-wide.
    pub fn field_label_w(avail: f32) -> f32 {
        (avail * 0.5).max(60.0)
    }

    /// A small button on its own row, starting at the value column where it fits there; a button
    /// wider than the value column starts as far right as its measured width allows.
    pub fn value_column_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
        let lw = field_label_w(ui.available_width());
        ui.horizontal(|ui| {
            let w = ui.painter().layout_no_wrap(text.to_string(), egui::TextStyle::Button.resolve(ui.style()), TX).size().x
                + 2.0 * ui.spacing().button_padding.x;
            ui.add_space((lw + 4.0).min(ui.available_width() - w).max(0.0));
            ui.small_button(text)
        })
        .inner
    }

    /// The narrowest row a captionless [`vec3_field`] draws three cells showing `widest` across
    /// without a cell overrunning: per cell the value's text in the drag-value face, the button
    /// padding either side and `scrub_cell`'s 9 + 4 px inset; then the 12 px `vec3_field` keeps
    /// for the gaps.
    pub fn vec3_cells_width(ui: &egui::Ui, widest: &str) -> f32 {
        let text = ui
            .painter()
            .layout_no_wrap(widest.to_string(), ui.style().drag_value_text_style.resolve(ui.style()), TX)
            .size()
            .x;
        let value = (text + 2.0 * ui.spacing().button_padding.x).max(ui.spacing().interact_size.x);
        3.0 * (value + 13.0) + 12.0
    }

    /// A left-aligned caption cell of the shared width; truncates long text (full text on hover).
    pub fn field_label(ui: &mut egui::Ui, label: &str) {
        let lw = field_label_w(ui.available_width());
        ui.allocate_ui_with_layout(
            egui::vec2(lw, 20.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                // Force the column to the full splitter width even for short captions, so every
                // row's value fields line up (allocate_ui advances by content size otherwise).
                ui.set_min_width(lw);
                ui.add(
                    egui::Label::new(disp_text(label.to_uppercase(), style_eyebrow(), DIM))
                        .truncate()
                        .selectable(false),
                )
                .on_hover_text(label);
            },
        );
    }

    /// An Unreal Details-panel vector row: a left-aligned caption in the shared column, then X/Y/Z
    /// scrub cells (red/green/blue) that STRETCH to fill the value column. Empty label = cells only.
    pub fn vec3_field(ui: &mut egui::Ui, label: &str, v: &mut [f32; 3], speed: f32) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if !label.is_empty() {
                field_label(ui, label);
            }
            let cell = ((ui.available_width() - 12.0) / 3.0).max(30.0);
            changed |= scrub_cell(ui, AXIS_X, &mut v[0], speed, cell).changed();
            changed |= scrub_cell(ui, AXIS_Y, &mut v[1], speed, cell).changed();
            changed |= scrub_cell(ui, AXIS_Z, &mut v[2], speed, cell).changed();
        });
        changed
    }

    /// A column-header row matching `vec3_field`'s geometry: a caption in the splitter column, then
    /// X / Y / Z headers centred over the three value columns, axis-coloured. Pair with striped
    /// rows to read as a table.
    pub fn vec3_header(ui: &mut egui::Ui, label: &str) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let lw = field_label_w(ui.available_width());
            ui.allocate_ui_with_layout(
                egui::vec2(lw, 14.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(lw);
                    ui.label(disp_text(label.to_uppercase(), style_eyebrow(), FAINT));
                },
            );
            let cell = ((ui.available_width() - 12.0) / 3.0).max(30.0);
            for (t, c) in [("X", AXIS_X), ("Y", AXIS_Y), ("Z", AXIS_Z)] {
                ui.allocate_ui_with_layout(
                    egui::vec2(cell, 14.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_width(cell);
                        // Match the value's left inset (strip + gap) so the header sits over the digits.
                        ui.add_space(9.0);
                        ui.label(disp_text(t, style_eyebrow(), c));
                    },
                );
            }
        });
    }

    /// Subtle band fill for alternating table rows (zebra striping). `odd` rows get the band.
    pub fn row_stripe(odd: bool) -> Color32 {
        if odd {
            Color32::from_rgb(0x1b, 0x1d, 0x22)
        } else {
            Color32::TRANSPARENT
        }
    }

    /// A single-value Details row (scale, angle, …): caption + one neutral field that fills the
    /// value column.
    pub fn scalar_field(ui: &mut egui::Ui, label: &str, value: &mut f32, speed: f32) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if !label.is_empty() {
                field_label(ui, label);
            }
            let cell = (ui.available_width() - 4.0).max(40.0);
            changed = scrub_cell(ui, FAINT, value, speed, cell).changed();
        });
        changed
    }

    // ─────────────────────────────────────────────────────────── editable fields (text/choice/path)
    //
    // The panel had a strong themed language for NUMBERS (`scrub_cell` → `scalar_field` /
    // `vec3_field`, aligned by `field_label_w`) and for BOOLEANS (`pill`, `bit_chip`) — and nothing
    // at all for text, choices or paths. Every text input in the app was a raw
    // `ui.text_edit_singleline`, which is why a form built out of them would not have looked like
    // the rest of the tool.
    //
    // These three follow `scrub_cell`'s construction exactly: hand-paint the `G0` well, flatten the
    // widget's own chrome to transparent, keep the text left-aligned and monospace so values line
    // up down a column.

    /// How a field's current value stands up to validation, as a border colour.
    ///
    /// The point of surfacing it in the WIDGET is that the Shipment linter's file rules (M0110 a
    /// source that does not exist, M0111 a path that escapes the root, M0112 a source outside
    /// `src/`) are all answerable the instant a path is chosen. Answering them here means the
    /// author sees the problem at the click rather than at the next lint pass.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum FieldState {
        /// Nothing to say. Neutral border.
        Neutral,
        /// Valid and known-good — the field earned green.
        Good,
        /// Advisory. Amber, never red: red means the build is blocked.
        Warn,
        /// Blocking.
        Bad,
    }

    impl FieldState {
        fn border(self) -> Color32 {
            match self {
                FieldState::Neutral => LINE,
                FieldState::Good => GOOD_DK,
                FieldState::Warn => BRASS_DK,
                FieldState::Bad => BAD,
            }
        }
    }

    /// Paint the input well and return the rect to put the widget inside.
    fn well(ui: &mut egui::Ui, w: f32, h: f32, state: FieldState) -> (egui::Rect, egui::Rect) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::hover());
        ui.painter().rect(
            rect,
            egui::CornerRadius::same(3),
            G0,
            egui::Stroke::new(1.0, state.border()),
            egui::StrokeKind::Middle,
        );
        let inner = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 6.0, rect.top()),
            egui::pos2(rect.right() - 5.0, rect.bottom()),
        );
        (rect, inner)
    }

    /// The padding around a `TextEdit`'s text. egui's own default is `button_padding`, which this
    /// theme sets for buttons.
    pub const TEXT_EDIT_MARGIN: egui::Margin = egui::Margin::symmetric(4, 2);

    /// A right-click menu on `response`. A click inside leaves it open until an item closes it with
    /// `ui.close()`; egui's default would close it on any click.
    pub fn context_menu(response: &egui::Response, add: impl FnOnce(&mut egui::Ui)) {
        egui::Popup::context_menu(response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(add);
    }

    /// A button opening a menu, with the same click rule as [`context_menu`].
    pub fn menu_button(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
        egui::containers::menu::MenuButton::new(title)
            .config(egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside))
            .ui(ui, add);
    }

    /// The widest a window that fits its content gets (`Window::auto_sized`): text wraps at 340, its
    /// frame's 21 outside that.
    pub const FIT_WINDOW_W: f32 = 361.0;

    /// The outer `Window::default_size` that gives a `w` × `h` content area: what the window's frame
    /// (21 × 21) and title bar (40.7) add to it.
    pub fn window_size(w: f32, h: f32) -> [f32; 2] {
        [w + 21.0, h + 61.7]
    }

    /// A vertical `ScrollArea` that also scrolls when its content is dragged with the mouse; egui's
    /// default is only on a touch screen.
    pub fn scroll_vertical() -> egui::ScrollArea {
        egui::ScrollArea::vertical().scroll_source(egui::scroll_area::ScrollSource::ALL)
    }

    /// [`scroll_vertical`], horizontally.
    pub fn scroll_horizontal() -> egui::ScrollArea {
        egui::ScrollArea::horizontal().scroll_source(egui::scroll_area::ScrollSource::ALL)
    }

    /// [`scroll_vertical`], both ways.
    pub fn scroll_both() -> egui::ScrollArea {
        egui::ScrollArea::both().scroll_source(egui::scroll_area::ScrollSource::ALL)
    }

    /// Strip a widget's own background/border so it reads as text sitting in our well.
    fn flatten(ui: &mut egui::Ui) {
        let w = ui.visuals_mut();
        for s in [&mut w.widgets.inactive, &mut w.widgets.hovered, &mut w.widgets.active] {
            s.weak_bg_fill = Color32::TRANSPARENT;
            s.bg_stroke = egui::Stroke::NONE;
        }
        w.extreme_bg_color = Color32::TRANSPARENT;
        w.selection.bg_fill = BRASS_SOFT;
    }

    /// A single-line text row: caption in the shared column, then a well that fills the rest.
    ///
    /// Returns the `TextEdit` response, so a caller can act on `.changed()` (commit + re-lint) or
    /// `.lost_focus()` (commit on blur) rather than on every keystroke.
    pub fn text_field(
        ui: &mut egui::Ui,
        label: &str,
        value: &mut String,
        hint: &str,
        state: FieldState,
    ) -> egui::Response {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if !label.is_empty() {
                field_label(ui, label);
            }
            let w = (ui.available_width() - 4.0).max(60.0);
            let (_, inner) = well(ui, w, 22.0, state);
            ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    flatten(ui);
                    ui.add(
                        egui::TextEdit::singleline(value)
                            .hint_text(hint)
                            .frame(egui::Frame::NONE.inner_margin(TEXT_EDIT_MARGIN))
                            .font(font(&TextStyle::Monospace))
                            .desired_width(f32::INFINITY),
                    )
                })
                .inner
            })
            .inner
        })
        .inner
    }

    /// A choice row over a CLOSED set. Returns true when the selection changed.
    ///
    /// Closed by construction is the point: several manifest fields (`PlaceIn`, `Target`, `Layer`,
    /// the wardrobe hero) are enums precisely so an author cannot spell something the loader will
    /// not accept, and a free-text box would hand that back.
    pub fn combo_field<T: PartialEq + Copy>(
        ui: &mut egui::Ui,
        label: &str,
        value: &mut T,
        options: &[(T, &str)],
        state: FieldState,
    ) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if !label.is_empty() {
                field_label(ui, label);
            }
            let w = (ui.available_width() - 4.0).max(60.0);
            let (_, inner) = well(ui, w, 22.0, state);
            let shown = options
                .iter()
                .find(|(v, _)| v == value)
                .map(|(_, t)| *t)
                .unwrap_or("—");
            ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    flatten(ui);
                    egui::ComboBox::from_id_salt(ui.auto_id_with(label))
                        .selected_text(
                            egui::RichText::new(shown).monospace().color(TX),
                        )
                        .width(inner.width())
                        .show_ui(ui, |ui| {
                            for (v, t) in options {
                                if ui.selectable_label(v == value, *t).clicked() {
                                    *value = *v;
                                    changed = true;
                                }
                            }
                        });
                });
            });
        });
        changed
    }

    /// A source-file row: the path shown RELATIVE to the Shipment root, plus a picker.
    ///
    /// Relative because that is what the author wrote and what the manifest stores; an absolute
    /// scratch path is not something they recognise, and `src/`-relative is the form the linter
    /// reasons about. Returns true when the path changed.
    ///
    /// `filters` are extension names for the native dialog (`&["glb", "gltf"]`); empty picks any
    /// file. The chosen path is made relative to `root` when it is underneath it, and otherwise
    /// stored as given — so the M0111 "leaves the Shipment root" rule still has something to fire
    /// on rather than the widget silently rewriting a bad choice into a plausible one.
    /// Draw one path row: label, a well with the path painted into it, `Choose`, optional clear.
    ///
    /// The text is painted with the PAINTER rather than by nesting a `Ui` inside the well. That is
    /// not a style choice: `scope_builder` restores the parent cursor when it returns, so a
    /// nested widget leaves the cursor at the START of the well and the next widget -- the button --
    /// gets drawn INSIDE it. `scrub_cell` paints its own chrome for exactly the same reason.
    ///
    /// Returns `(chose_a_new_path, cleared)`.
    /// Copy a source file chosen from OUTSIDE the Shipment into its `src/` dir, returning the
    /// `src/`-relative path. Keeps the source travelling with the manifest instead of storing an
    /// absolute path that trips M0111. On a name collision with a DIFFERENT file it suffixes
    /// `-2`, `-3`, … rather than clobbering an existing source. Errs (caller keeps the raw path) if
    /// the file has no name or the copy fails.
    fn copy_into_src(
        root: &std::path::Path,
        src: &std::path::Path,
    ) -> std::io::Result<std::path::PathBuf> {
        use std::io::{Error, ErrorKind};
        let name = src
            .file_name()
            .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "chosen path has no file name"))?;
        let dst_dir = root.join("src");
        std::fs::create_dir_all(&dst_dir)?;
        // Pick a non-colliding destination: reuse the name if it's byte-identical to `src`, else
        // suffix a counter so two different files named `skin.png` can both live under src/.
        let same = |a: &std::path::Path, b: &std::path::Path| -> bool {
            match (std::fs::read(a), std::fs::read(b)) {
                (Ok(x), Ok(y)) => x == y,
                _ => false,
            }
        };
        let stem = std::path::Path::new(name).file_stem().unwrap_or(name).to_string_lossy().to_string();
        let ext = src.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        let mut chosen = dst_dir.join(name);
        let mut i = 2;
        while chosen.exists() && !same(&chosen, src) {
            chosen = dst_dir.join(format!("{stem}-{i}{ext}"));
            i += 1;
        }
        if !(chosen.exists() && same(&chosen, src)) {
            std::fs::copy(src, &chosen)?;
        }
        Ok(std::path::Path::new("src").join(chosen.file_name().unwrap()))
    }

    fn path_row(
        ui: &mut egui::Ui,
        label: &str,
        value: &mut std::path::PathBuf,
        root: &std::path::Path,
        filters: &[&str],
        state: FieldState,
        clearable: bool,
    ) -> (bool, bool) {
        let (mut changed, mut cleared) = (false, false);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if !label.is_empty() {
                field_label(ui, label);
            }
            // The Choose… button's own width, measured: a fixed reserve narrower than the button let
            // the row overrun the column, and each overrun widened every row drawn after it.
            let choose_w = ui
                .painter()
                .layout_no_wrap("Choose\u{2026}".to_string(), egui::TextStyle::Button.resolve(ui.style()), TX)
                .size()
                .x
                + 2.0 * ui.spacing().button_padding.x;
            let choose_w = choose_w.max(62.0);
            let clear_w = ui
                .painter()
                .layout_no_wrap("Clear".to_string(), egui::TextStyle::Button.resolve(ui.style()), TX)
                .size()
                .x
                + 2.0 * ui.spacing().button_padding.x;
            let reserved = choose_w + if clearable { clear_w + 4.0 } else { 0.0 };
            let w = (ui.available_width() - reserved - 8.0).max(60.0);
            let (rect, inner) = well(ui, w, 22.0, state);

            let shown = value.to_string_lossy().replace('\\', "/");
            let empty = shown.is_empty();
            // Elide from the FRONT: the tail of a path is what identifies it.
            let max_chars = ((inner.width() / 6.2).floor() as usize).max(8);
            let n = shown.chars().count();
            let text = if empty {
                "\u{2014}".to_string()
            } else if n <= max_chars {
                shown.clone()
            } else {
                format!("\u{2026}{}", shown.chars().skip(n - (max_chars - 1)).collect::<String>())
            };
            ui.painter().text(
                inner.left_center(),
                egui::Align2::LEFT_CENTER,
                text,
                font(&TextStyle::Monospace),
                if empty { FAINT } else { TX },
            );
            if !empty {
                ui.interact(rect, ui.auto_id_with(("pathhover", label)), egui::Sense::hover())
                    .on_hover_text(root.join(&*value).display().to_string());
            }

            if ui.add(egui::Button::new("Choose\u{2026}").min_size(egui::vec2(choose_w, 22.0))).clicked() {
                let mut d = rfd::FileDialog::new().set_title(format!("Choose {label}"));
                if root.is_dir() {
                    d = d.set_directory(root);
                }
                if !filters.is_empty() {
                    d = d.add_filter(label, filters);
                }
                if let Some(p) = d.pick_file() {
                    // Made relative when it IS already under the root. When it is OUTSIDE, COPY it
                    // into `src/` and store the `src/`-relative path: a Shipment must carry its own
                    // sources (the reproducibility rule the manifest exists for), and an author who
                    // picked a file in Downloads means "use this", not "leave a red M0111 absolute
                    // path". If there is no Shipment dir yet, or the copy fails, fall back to the raw
                    // path so the linter still flags it rather than the widget silently swallowing it.
                    *value = match p.strip_prefix(root) {
                        Ok(rel) => rel.to_path_buf(),
                        Err(_) if root.is_dir() => copy_into_src(root, &p).unwrap_or(p),
                        Err(_) => p,
                    };
                    changed = true;
                }
            }
            if clearable
                && ui
                    .add(egui::Button::new("Clear").min_size(egui::vec2(clear_w, 22.0)))
                    .clicked()
            {
                cleared = true;
            }
        });
        (changed, cleared)
    }

    /// A required source-file row: the path shown RELATIVE to the Shipment root, plus a picker.
    ///
    /// Relative because that is what the author wrote and what the manifest stores; an absolute
    /// scratch path is not something they recognise, and `src/`-relative is the form the linter
    /// reasons about.
    pub fn path_field(
        ui: &mut egui::Ui,
        label: &str,
        value: &mut std::path::PathBuf,
        root: &std::path::Path,
        filters: &[&str],
        state: FieldState,
    ) -> bool {
        path_row(ui, label, value, root, filters, state, false).0
    }

    /// An OPTIONAL source-file row -- a texture slot, a plugin. Absent is a meaningful value, so the
    /// row owns its clear button instead of the caller nesting one beside it: that put the two in
    /// separate horizontal layouts and rendered them out of order.
    pub fn opt_path_field(
        ui: &mut egui::Ui,
        label: &str,
        value: &mut Option<std::path::PathBuf>,
        root: &std::path::Path,
        filters: &[&str],
        state: FieldState,
    ) -> bool {
        let mut p = value.clone().unwrap_or_default();
        let (changed, cleared) = path_row(ui, label, &mut p, root, filters, state, value.is_some());
        if cleared {
            *value = None;
            return true;
        }
        if changed {
            *value = Some(p);
            return true;
        }
        false
    }

    /// A note under a field — the linter's own message, in the field's own colour.
    ///
    /// Indented to the value column and WRAPPED. A rule title is a sentence, not a label: unwrapped
    /// in a horizontal layout it runs off the panel and the half that says what to do is the half
    /// that gets clipped.
    pub fn field_note(ui: &mut egui::Ui, state: FieldState, msg: &str) {
        let colour = match state {
            FieldState::Neutral => FAINT,
            FieldState::Good => GOOD,
            FieldState::Warn => BRASS,
            FieldState::Bad => BAD,
        };
        let lw = field_label_w(ui.available_width());
        // The text wraps inside the value column: in a wrapped row its second line would start back
        // under the labels.
        ui.horizontal(|ui| {
            ui.add_space(lw + 4.0);
            ui.vertical(|ui| {
                ui.add(egui::Label::new(egui::RichText::new(msg).small().color(colour)).wrap());
            });
        });
    }

    /// A filled brass "go" button (Place / Merge / Apply). Dimmed when disabled.
    pub fn primary_button(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
        let fg = if enabled { Color32::from_rgb(0x1c, 0x16, 0x06) } else { FAINT };
        let bg = if enabled { BRASS } else { G2 };
        ui.add_enabled(
            enabled,
            egui::Button::new(egui::RichText::new(label).color(fg).strong())
                .fill(bg)
                .stroke(egui::Stroke::new(1.0, if enabled { BRASS } else { LINE })),
        )
    }

    /// A hazard-orange "irreversible" button (Publish / Clear / Delete).
    pub fn danger_button(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
        ui.add_enabled(
            enabled,
            egui::Button::new(disp_text(label.to_uppercase(), style_title(), HAZARD))
                .fill(HAZARD_SOFT)
                .stroke(egui::Stroke::new(1.0, HAZARD)),
        )
    }

    /// The activity-rail glyphs.
    #[derive(Clone, Copy)]
    pub enum RailIcon {
        Inspect,
        /// The Level page: a stack of layers.
        Level,
        Mods,
        Skeleton,
        /// The Depot: a storehouse — a pitched roof over a wall with a door.
        Depot,
        Quartermaster,
        Settings,
        Log,
        /// The Live page: the running game.
        Live,
        // The domain surfaces — hand-drawn line-art so the rail reads by shape, not by a two-letter
        // monogram.
        World,
        Characters,
        Weapons,
        Driving,
        Missions,
        Systems,
        /// Saves — a document with a folded top-right corner and header/footer stripes. Reads as a
        /// `.profile` file, distinct from the Shipment crate glyph.
        Saves,
        /// A short (1-2 char) monogram, drawn as text — the last-resort fallback for a surface with no
        /// bespoke icon yet.
        Glyph(&'static str),
    }

    fn paint_icon(p: &egui::Painter, icon: RailIcon, c: egui::Pos2, col: Color32) {
        use egui::vec2;
        let s = egui::Stroke::new(1.5, col);
        match icon {
            RailIcon::Inspect => {
                p.circle_stroke(c + vec2(-1.5, -1.5), 5.0, s);
                p.line_segment([c + vec2(1.8, 1.8), c + vec2(6.0, 6.0)], s);
            }
            RailIcon::Level => {
                // `RailLevel`'s LEVEL path: M0 -7 L7.5 -3.4 L0 0.2 L-7.5 -3.4Z M-7.5 0 L0 3.6 L7.5 0
                // M-7.5 3.4 L0 7 L7.5 3.4.
                let top = [vec2(0.0, -7.0), vec2(7.5, -3.4), vec2(0.0, 0.2), vec2(-7.5, -3.4)];
                for k in 0..top.len() {
                    p.line_segment([c + top[k], c + top[(k + 1) % top.len()]], s);
                }
                for (side, low) in [(0.0, 3.6), (3.4, 7.0)] {
                    p.line_segment([c + vec2(-7.5, side), c + vec2(0.0, low)], s);
                    p.line_segment([c + vec2(0.0, low), c + vec2(7.5, side)], s);
                }
            }
            RailIcon::Mods => {
                p.circle_stroke(c + vec2(-3.5, -3.5), 3.0, s);
                p.line_segment([c + vec2(-1.2, -1.2), c + vec2(6.0, 6.0)], s);
                p.line_segment([c + vec2(6.0, 6.0), c + vec2(6.5, 3.5)], s);
            }
            // A crate, seen head-on with its banding — the Shipment.
            RailIcon::Depot => {
                // `RailLevel`'s DEPOT path: M-7 -2.5 L0 -6.5 L7 -2.5 V5.5 H-7Z M-7 -2.5 H7
                // M-3 5.5 V1.5 H3 V5.5.
                let pts = [vec2(-7.0, -2.5), vec2(0.0, -6.5), vec2(7.0, -2.5), vec2(7.0, 5.5), vec2(-7.0, 5.5)];
                for k in 0..pts.len() {
                    p.line_segment([c + pts[k], c + pts[(k + 1) % pts.len()]], s);
                }
                p.line_segment([c + vec2(-7.0, -2.5), c + vec2(7.0, -2.5)], s);
                p.line_segment([c + vec2(-3.0, 5.5), c + vec2(-3.0, 1.5)], s);
                p.line_segment([c + vec2(-3.0, 1.5), c + vec2(3.0, 1.5)], s);
                p.line_segment([c + vec2(3.0, 1.5), c + vec2(3.0, 5.5)], s);
            }
            RailIcon::Quartermaster => {
                p.rect_stroke(
                    egui::Rect::from_center_size(c, vec2(15.0, 13.0)),
                    1.0,
                    s,
                    egui::StrokeKind::Middle,
                );
                p.line_segment([c + vec2(-7.5, -2.0), c + vec2(7.5, -2.0)], s);
                p.line_segment([c + vec2(-2.5, -2.0), c + vec2(-2.5, 6.5)], s);
                p.line_segment([c + vec2(2.5, -2.0), c + vec2(2.5, 6.5)], s);
            }
            RailIcon::Skeleton => {
                p.circle_stroke(c + vec2(-4.0, -4.0), 2.2, s);
                p.circle_stroke(c + vec2(4.0, 4.0), 2.2, s);
                p.line_segment([c + vec2(-2.6, -2.6), c + vec2(2.6, 2.6)], s);
            }
            // A gear: a ring with six short radial teeth.
            RailIcon::Settings => {
                p.circle_stroke(c, 3.2, s);
                for k in 0..6 {
                    let a = std::f32::consts::TAU * k as f32 / 6.0;
                    let (sn, cs) = a.sin_cos();
                    p.line_segment([
                        c + vec2(cs * 4.6, sn * 4.6),
                        c + vec2(cs * 6.6, sn * 6.6),
                    ], s);
                }
            }
            RailIcon::Log => {
                p.circle_stroke(c, 6.0, s);
                p.line_segment([c, c + vec2(0.0, -3.5)], s);
                p.line_segment([c, c + vec2(2.8, 1.5)], s);
            }
            // Live — a mast: a node on a short stem with two broadcast arcs over it.
            RailIcon::Live => {
                p.circle_stroke(c + vec2(0.0, 1.0), 1.6, s);
                p.line_segment([c + vec2(0.0, 2.6), c + vec2(0.0, 7.0)], s);
                let arc_centre = c + vec2(0.0, 1.8);
                for r in [5.0_f32, 8.6] {
                    let pts: Vec<egui::Pos2> = (0..=12)
                        .map(|k| {
                            let a = (-136.0 + 92.0 * k as f32 / 12.0).to_radians();
                            arc_centre + vec2(a.cos() * r, a.sin() * r)
                        })
                        .collect();
                    p.add(egui::Shape::line(pts, s));
                }
            }
            // Saves — a document outline with a bevelled top-right corner, a header stripe and a
            // footer stripe. The silhouette echoes the `.profile` file (header bytes + inflated body).
            RailIcon::Saves => {
                let pts = [
                    c + vec2(-6.0, -6.0),
                    c + vec2(4.0, -6.0),
                    c + vec2(6.0, -4.0),
                    c + vec2(6.0, 6.0),
                    c + vec2(-6.0, 6.0),
                ];
                for i in 0..pts.len() {
                    p.line_segment([pts[i], pts[(i + 1) % pts.len()]], s);
                }
                p.rect_stroke(
                    egui::Rect::from_min_max(c + vec2(-4.0, -6.0), c + vec2(2.0, -3.0)),
                    0.0,
                    s,
                    egui::StrokeKind::Middle,
                );
                p.rect_stroke(
                    egui::Rect::from_min_max(c + vec2(-4.0, 1.0), c + vec2(2.0, 6.0)),
                    0.0,
                    s,
                    egui::StrokeKind::Middle,
                );
            }
            // World — a globe: circle with an equator, two latitudes and a meridian.
            RailIcon::World => {
                p.circle_stroke(c, 6.5, s);
                p.line_segment([c + vec2(-6.5, 0.0), c + vec2(6.5, 0.0)], s);
                p.line_segment([c + vec2(-5.2, -3.2), c + vec2(5.2, -3.2)], s);
                p.line_segment([c + vec2(-5.2, 3.2), c + vec2(5.2, 3.2)], s);
                p.line_segment([c + vec2(0.0, -6.5), c + vec2(0.0, 6.5)], s);
            }
            // Characters — a head over a shoulders arc.
            RailIcon::Characters => {
                p.circle_stroke(c + vec2(0.0, -3.6), 2.6, s);
                p.add(egui::Shape::line(
                    vec![
                        c + vec2(-5.2, 6.2),
                        c + vec2(-4.2, 1.4),
                        c + vec2(0.0, 0.2),
                        c + vec2(4.2, 1.4),
                        c + vec2(5.2, 6.2),
                    ],
                    s,
                ));
            }
            // Weapons — a pistol in side profile (guns and bombs, not swords).
            RailIcon::Weapons => {
                let pts = vec![
                    c + vec2(-7.0, -4.0), // muzzle, top
                    c + vec2(5.5, -4.0),  // slide, back-top
                    c + vec2(5.5, -1.2),  // back, down
                    c + vec2(2.8, -1.2),  // in to the grip
                    c + vec2(4.2, 6.2),   // grip, back edge
                    c + vec2(1.2, 6.2),   // grip, bottom
                    c + vec2(0.6, -1.2),  // grip, front
                    c + vec2(-7.0, -1.2), // frame underside back to the muzzle
                    c + vec2(-7.0, -4.0), // close
                ];
                p.add(egui::Shape::line(pts, s));
                // trigger
                p.line_segment([c + vec2(1.4, -1.2), c + vec2(1.8, 1.8)], s);
            }
            // Driving — a tire: rim, hub and four spokes.
            RailIcon::Driving => {
                p.circle_stroke(c, 6.6, s);
                p.circle_stroke(c, 2.3, s);
                for k in 0..4 {
                    let a = std::f32::consts::TAU * k as f32 / 4.0 + 0.78;
                    let (sn, cs) = a.sin_cos();
                    p.line_segment([c + vec2(cs * 2.3, sn * 2.3), c + vec2(cs * 6.6, sn * 6.6)], s);
                }
            }
            // Missions — a pennant flag on a pole.
            RailIcon::Missions => {
                p.line_segment([c + vec2(-3.6, -6.6), c + vec2(-3.6, 6.6)], s);
                p.line_segment([c + vec2(-3.6, -6.6), c + vec2(5.6, -4.0)], s);
                p.line_segment([c + vec2(5.6, -4.0), c + vec2(-3.6, -1.4)], s);
            }
            // Systems — a microchip: body, die and pins on all four sides.
            RailIcon::Systems => {
                p.rect_stroke(egui::Rect::from_center_size(c, vec2(9.5, 9.5)), 1.0, s, egui::StrokeKind::Middle);
                p.rect_stroke(egui::Rect::from_center_size(c, vec2(3.6, 3.6)), 0.0, s, egui::StrokeKind::Middle);
                for k in 0..2 {
                    let o = -2.2 + k as f32 * 4.4;
                    p.line_segment([c + vec2(o, -4.75), c + vec2(o, -6.6)], s); // top
                    p.line_segment([c + vec2(o, 4.75), c + vec2(o, 6.6)], s); // bottom
                    p.line_segment([c + vec2(-4.75, o), c + vec2(-6.6, o)], s); // left
                    p.line_segment([c + vec2(4.75, o), c + vec2(6.6, o)], s); // right
                }
            }
            RailIcon::Glyph(text) => {
                p.text(
                    c,
                    egui::Align2::CENTER_CENTER,
                    text,
                    font(&style_eyebrow()),
                    col,
                );
            }
        }
    }

    /// The rail's width, and one cell's height (the Rail design: a 64px column, 63×58 cells, the
    /// last pixel the panel's edge line).
    pub const RAIL_W: f32 = 63.0;
    pub const RAIL_CELL_H: f32 = 58.0;

    /// One activity-rail entry, as the Rail design draws it.
    pub struct RailItem<'a> {
        /// The two-digit position, top-left, for the numbered workbenches.
        pub index: Option<usize>,
        pub label: &'a str,
        pub icon: RailIcon,
        /// The page showing: brass fill, brass left bar, brass ink.
        pub on: bool,
        /// A count of what BLOCKS, top-right, in red. Zero paints nothing: a badge that is always
        /// there is decoration.
        pub badge: Option<usize>,
        /// A status dot, top-right (Live: whether the game answers).
        pub dot: Option<Color32>,
        /// Why the page cannot be opened now (shown on hover); the cell is drawn dim and takes no
        /// click.
        pub locked: Option<&'a str>,
    }

    /// Draw a rail cell; returns whether it was clicked.
    pub fn rail_item(ui: &mut egui::Ui, item: &RailItem<'_>) -> bool {
        let sense = if item.locked.is_some() { egui::Sense::hover() } else { egui::Sense::click() };
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(RAIL_W, RAIL_CELL_H), sense);
        let resp = match item.locked {
            Some(why) => resp.on_hover_text(why),
            None => resp,
        };
        let col = if item.on {
            BRASS
        } else if item.locked.is_some() {
            LINE2
        } else if resp.hovered() {
            DIM
        } else {
            FAINT
        };
        let p = ui.painter();
        let at = |x: f32, y: f32| rect.left_top() + egui::vec2(x, y);
        if item.on {
            p.rect_filled(rect, egui::CornerRadius::ZERO, BRASS_SOFT);
            let bar = egui::Rect::from_min_max(at(0.0, 6.0), at(3.0, RAIL_CELL_H - 6.0));
            p.rect_filled(bar, egui::CornerRadius { ne: 2, se: 2, ..Default::default() }, BRASS);
        } else if resp.hovered() {
            p.rect_filled(rect, egui::CornerRadius::ZERO, Color32::from_rgba_unmultiplied(255, 255, 255, 6));
        }
        if let Some(i) = item.index {
            p.text(at(7.0, 5.0), egui::Align2::LEFT_TOP, format!("{i:02}"), font(&TextStyle::Monospace), col);
        }
        paint_icon(p, item.icon, at(31.0, 22.0), col);
        p.text(
            at(RAIL_W / 2.0, 37.0),
            egui::Align2::CENTER_TOP,
            item.label.to_uppercase(),
            font(&style_eyebrow()),
            col,
        );
        // BAD, not BRASS: this counts things that BLOCK, and blocking is the one state the colour
        // contract reserves red for.
        if let Some(n) = item.badge.filter(|n| *n > 0) {
            let c = at(RAIL_W - 13.0, 13.0);
            p.circle_filled(c, 7.0, BAD);
            p.text(
                c,
                egui::Align2::CENTER_CENTER,
                if n > 9 { "9+".to_string() } else { n.to_string() },
                font(&style_eyebrow()),
                Color32::from_rgb(0x1a, 0x0f, 0x0c),
            );
        }
        if let Some(d) = item.dot {
            p.circle_filled(at(RAIL_W - 12.0, 11.0), 3.0, d);
        }
        resp.clicked()
    }

    /// One choice of a pill radio row (Inspect's Lens): a name and a count, brass when chosen.
    pub fn lens_pill(ui: &mut egui::Ui, name: &str, count: &str, on: bool) -> egui::Response {
        let (fill, stroke, ink) = if on { (BRASS_SOFT, BRASS_DK, BRASS) } else { (Color32::TRANSPARENT, LINE, DIM) };
        // One allocation for the whole pill, so a wrapping row moves it to the next line whole.
        let (pad_x, pad_y, gap) = (7.0, 1.0, 4.0);
        let fonts = ui.fonts_mut(|f| {
            (
                f.layout_no_wrap(name.to_string(), font(&TextStyle::Small), ink),
                f.layout_no_wrap(count.to_string(), font(&TextStyle::Monospace), if on { BRASS_DK } else { FAINT }),
            )
        });
        let (name_g, count_g) = fonts;
        let h = name_g.size().y.max(count_g.size().y) + 2.0 * pad_y;
        let w = name_g.size().x + gap + count_g.size().x + 2.0 * pad_x;
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
        if ui.is_rect_visible(rect) {
            let p = ui.painter();
            p.rect(rect, egui::CornerRadius::same(10), fill, egui::Stroke::new(1.0, stroke), egui::StrokeKind::Middle);
            let x = rect.left() + pad_x;
            p.galley(egui::pos2(x, rect.center().y - name_g.size().y / 2.0), name_g.clone(), ink);
            let cx = x + name_g.size().x + gap;
            p.galley(egui::pos2(cx, rect.center().y - count_g.size().y / 2.0), count_g, ink);
        }
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    /// A small square status dot + label (the "READY" pill in the status bar).
    pub fn status_dot(ui: &mut egui::Ui, label: &str, color: Color32) {
        let (r, _) = ui.allocate_exact_size(egui::vec2(6.0, 6.0), egui::Sense::hover());
        ui.painter().rect_filled(r, egui::CornerRadius::same(1), color);
        ui.add_space(2.0);
        ui.label(disp_text(label.to_uppercase(), style_eyebrow(), color));
    }

    /// The command-bar diamond brand mark (a filled brass rhombus with a dark inner cut — the game's
    /// spade-skull emblem stand-in).
    pub fn brand_mark(ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
        // Align the diamond's centre to the brand text's optical (cap-height) centre. Measured: the
        // allocated box centres ~1.5px below the caps, so lift the diamond by that much. (Painted
        // shapes get no font metrics, so this can't come from the layout.)
        let c = rect.center() - egui::vec2(0.0, 1.5);
        let diamond = |r: f32| {
            vec![
                c + egui::vec2(0.0, -r),
                c + egui::vec2(r, 0.0),
                c + egui::vec2(0.0, r),
                c + egui::vec2(-r, 0.0),
            ]
        };
        let p = ui.painter();
        // Outer filled diamond, then a gunmetal inner diamond → a bold brass ring emblem.
        p.add(egui::Shape::convex_polygon(diamond(11.0), BRASS, egui::Stroke::NONE));
        p.add(egui::Shape::convex_polygon(diamond(7.0), G0, egui::Stroke::NONE));
        p.add(egui::Shape::convex_polygon(diamond(3.2), BRASS, egui::Stroke::NONE));
    }
}

/// egui → winit cursor icon (the subset the tool produces; anything else falls back to the arrow).
fn to_winit_cursor(c: egui::CursorIcon) -> winit::window::CursorIcon {
    use egui::CursorIcon as E;
    use winit::window::CursorIcon as W;
    match c {
        E::PointingHand => W::Pointer,
        E::Text | E::VerticalText => W::Text,
        E::Crosshair => W::Crosshair,
        E::Move => W::Move,
        E::Grab => W::Grab,
        E::Grabbing => W::Grabbing,
        E::NotAllowed | E::NoDrop => W::NotAllowed,
        E::Wait => W::Wait,
        E::Progress => W::Progress,
        E::Help => W::Help,
        E::ResizeHorizontal | E::ResizeEast | E::ResizeWest => W::EwResize,
        E::ResizeVertical | E::ResizeNorth | E::ResizeSouth => W::NsResize,
        E::ResizeNeSw | E::ResizeNorthEast | E::ResizeSouthWest => W::NeswResize,
        E::ResizeNwSe | E::ResizeNorthWest | E::ResizeSouthEast => W::NwseResize,
        E::ResizeColumn => W::ColResize,
        E::ResizeRow => W::RowResize,
        _ => W::Default,
    }
}

/// winit → egui key map (the subset the inspector uses; unmapped keys still reach the app's own
/// shortcut handler).
fn map_key(code: KeyCode) -> Option<egui::Key> {
    use egui::Key as K;
    Some(match code {
        KeyCode::ArrowUp => K::ArrowUp,
        KeyCode::ArrowDown => K::ArrowDown,
        KeyCode::ArrowLeft => K::ArrowLeft,
        KeyCode::ArrowRight => K::ArrowRight,
        KeyCode::Enter | KeyCode::NumpadEnter => K::Enter,
        KeyCode::Escape => K::Escape,
        KeyCode::Tab => K::Tab,
        KeyCode::Backspace => K::Backspace,
        KeyCode::Delete => K::Delete,
        KeyCode::Space => K::Space,
        KeyCode::Home => K::Home,
        KeyCode::End => K::End,
        KeyCode::PageUp => K::PageUp,
        KeyCode::PageDown => K::PageDown,
        KeyCode::KeyA => K::A,
        KeyCode::KeyC => K::C,
        KeyCode::KeyV => K::V,
        KeyCode::KeyX => K::X,
        KeyCode::KeyZ => K::Z,
        _ => return None,
    })
}

#[cfg(test)]
mod type_scale_tests {
    use super::theme;

    #[test]
    fn no_style_in_the_type_scale_is_below_11px() {
        for (style, font) in theme::type_scale() {
            assert!(font.size >= 11.0, "{style:?} is {}px", font.size);
        }
    }

    /// Text sizes come from the type scale only. A literal `.size(N)` (other than a spinner's),
    /// `FontId::proportional/monospace(..)`, or a `FontId::new(..)` outside `type_scale` is a
    /// hard-coded font size and fails here.
    #[test]
    fn no_hard_coded_font_sizes_in_the_workshop_sources() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut hits = Vec::new();
        for entry in std::fs::read_dir(&dir).expect("read src dir") {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let mut src = std::fs::read_to_string(&path).expect("read source");
            // This test's own pattern strings are not font sizes.
            if let Some(cut) = src.find("mod type_scale_tests") {
                src.truncate(cut);
            }
            let file = path.file_name().unwrap().to_string_lossy().into_owned();
            let mut in_scale_fn = false;
            for (n, line) in src.lines().enumerate() {
                let t = line.trim_start();
                if t.starts_with("//") || t.starts_with("///") {
                    continue;
                }
                if t.starts_with("pub fn type_scale()") {
                    in_scale_fn = true;
                }
                if in_scale_fn && t == "}" && line.starts_with("    }") {
                    in_scale_fn = false;
                }
                let literal_size = line
                    .match_indices(".size(")
                    .any(|(i, _)| {
                        line[i + 6..].starts_with(|c: char| c.is_ascii_digit())
                            && !line[..i].trim_end().ends_with("Spinner::new()")
                    });
                let font_ctor = line.contains("FontId::proportional(")
                    || line.contains("FontId::monospace(")
                    || (line.contains("FontId::new(") && !in_scale_fn);
                if literal_size || font_ctor {
                    hits.push(format!("{file}:{}: {}", n + 1, line.trim()));
                }
            }
        }
        assert!(hits.is_empty(), "hard-coded font sizes:\n{}", hits.join("\n"));
    }
}
