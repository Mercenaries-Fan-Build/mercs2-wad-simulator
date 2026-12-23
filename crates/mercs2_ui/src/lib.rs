//! `mercs2_ui` — GUI / HUD / Scaleform GFx + input extensions.
//!
//! **Code map:** [`docs/reverse_engineer/hud_widget_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/hud_widget_code_map.md) — the widget tree, its memory
//! layout and the `_GuiInternal` surface. Secondary: `scaleform_gfx_class_map.md` (the GFx/renderer
//! side) and `input_code_map.md`.
//! **Owned Lua namespace(s):** `Hud`, `Pda`, `Gui`, `Marker`, `_GuiInternal`.
//!
//! This crate is the **owned GUI state model** — the scene-graph the HUD scripts drive. It does no
//! rendering and no rasterization: the GFx draw pass is separate, and consumes what lives here.
//!
//! # Modules
//! - [`widget`] — the retained-mode **widget tree** behind `Hud.*` (containers/image/text/sprite/movie/
//!   flash/minimap nodes with location/color/visibility/anchoring/children/z-order + per-kind data).
//!   The engine owns this scene-graph state; the GFx rasterization is a separate render pass.
//!   [`WidgetTree::draw_order`] yields the back-to-front handle list a renderer walks.
//! - [`pda_map`] — the PDA map's blip store (`0x17BB288`), held by [`WidgetTree`].
//! - [`marker`] — world-space **HUD markers** behind `Gui._Marker*` (blips/tripwires/discs/3D/objective
//!   markers tracking a world location or a followed GUID), plus the `_MarkerSetBlipLimit` cap.
//!
//! # Wiring
//! Both models are live, not inert scaffolding: `mercs2_script` binds the `Hud.*` and `Gui._Marker*`
//! Lua surfaces straight onto [`WidgetTree`] / [`MarkerSet`] through the `EngineHost::hud` /
//! `hud_ref` / `markers` / `markers_ref` seam, so `Set*`→`Get*` round-trips for real. `mercs2_engine`
//! owns the instances and re-exports this crate as `mercs2_engine::widgets`. Hosts that return `None`
//! from that seam (the smoke/test hosts) turn the `Hud.*` mutators into no-ops.
//!
//! Not implemented here: the GFx rasterizer, and the system's input-extension half (row 18).

pub mod marker;
pub mod objectives;
pub mod pda_map;
pub mod widget;
pub mod world_marks;

pub use marker::{Marker, MarkerKind, MarkerSet};
pub use pda_map::{PdaBlip, PdaBlipFields, PdaMap, PdaMapFrame};
pub use widget::{
    rescale, sine_step, Clock, DrawItem, FlashAction, FlashArg, FlashData, FlashRequest, Fullscreen, ImageData, MinimapData, MinimapFrame, MINIMAP_BASE,
    MINIMAP_SIGN_SIZE, MovieData,
    ROUTE_NEAR_SQ, ROUTE_POINTS, RescaleInputs, SpriteData, TextData, Widget, WidgetAnim, WidgetCall, WidgetKind, SHELL_MOVIE,
    ScreenEvent, ViewportSlot, ViewportTable, WidgetError, WidgetTree,
};

#[cfg(test)]
mod tests {
    #[test]
    fn scaffold_links() {
        let _ = mercs2_core::Time::default();
        assert_eq!(2 + 2, 4);
    }
}
