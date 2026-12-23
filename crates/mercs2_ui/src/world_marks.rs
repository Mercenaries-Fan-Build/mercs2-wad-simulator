//! The **world marks**: the icons, boxes and short texts the HUD draws over players and objects in the
//! 3D view. The exe keeps them in one double-buffered object: `0x60F420` fills one buffer each frame
//! (`0x611F00`, `0x611310`, `0x611D50`, `0x610D00`, `0x6131F0`, in that order) and `0x60F6D0` draws the
//! other. A buffer holds three lists:
//!
//! - icons (`+0x20`, at most 256): faction, vehicle-entrance and third-kind markers;
//! - boxes (`+0x3020`, at most 192, [`BoxList`]): one per objective-marker record;
//! - text marks (`+0xCC20`, at most 8, [`TextMarks`]): a sprite, a short text, or both.
//!
//! This module holds what each step computes. Object lookups (transforms, pool rows, player records)
//! are the caller's inputs, and draws come back as [`MarkDraw`] values: the module renders nothing.

use mercs2_core::d3dx;

/// Text marks one buffer holds (`0x611731` compares the count with 8).
pub const TEXT_MARK_CAP: usize = 8;
/// Boxes one buffer holds (`0x6126B5` compares the count with `0xC0`).
pub const BOX_CAP: usize = 0xC0;

/// The height `0x611510` adds above the other player (`[0xB92874]`, the f32 2.0).
const OTHER_PLAYER_LIFT: f32 = 2.0;
/// Squared XZ distance beyond which `0x611510` writes the metres (`[0xBEAB3C]`, 2500.0).
const OTHER_PLAYER_TEXT_SQ: f32 = 2500.0;
/// Squared distance inside which a view counts as near an entity for its faction icon (`[0xEDAFDC]`, set
/// to 10000.0 at `0x60F2C0`).
pub const FACTION_ICON_NEAR_SQ: f32 = 10000.0;

/// The squared distances of the sprite fade of `0x611860`: below `[0xEDAFB4]` (25.0) the alpha is
/// [`FADE_MIN_ALPHA`], it rises to full up to `[0xEDAFB0]` (900.0); beyond that it is full.
const FADE_NEAR_SQ: f32 = 25.0;
const FADE_FAR_SQ: f32 = 900.0;
/// `[0xBBC7EC]`.
const FADE_MIN_ALPHA: f32 = 0.25;
/// `[0xB9776C]`.
const FADE_SPAN: f32 = 0.75;
/// The sprite's size in pixels (the byte `[0xED2796]`, set to 20 at `0x60F3A9`).
const SPRITE_PIXELS: u8 = 20;
/// How far above the point the text starts, in pixels (`[0xB9B700]`).
const TEXT_RAISE: f32 = 5.0;

/// The screen-edge limits of `0x6115F0`: x in `[0xBEAC64]`..`[0xB9852C]`, y in `[0xBEAC68]`..`[0xBEAC60]`.
const EDGE_X: [f32; 2] = [f32::from_bits(0xBF51_EB85), f32::from_bits(0x3F4C_CCCD)];
const EDGE_Y: [f32; 2] = [f32::from_bits(0xBF3D_70A4), f32::from_bits(0x3F3D_70A4)];
/// A projected depth beyond this is behind the eye (`[0xBEAC6C]`).
const BEHIND_Z: f32 = f32::from_bits(0x3F80_0347);
/// The lowest projected coordinate `0x611860` draws (`[0xDFDB5C]`, -1.0).
const NDC_MIN: f32 = -1.0;

/// `_ftol2` (`0x9EE780`): truncation to a 64-bit integer whose low word is the result; a value with no
/// 64-bit integer gives the x87 indefinite, whose low word is 0.
fn ftol(v: f64) -> i32 {
    if v.is_finite() && v > -9.3e18 && v < 9.3e18 {
        (v as i64) as i32
    } else {
        0
    }
}

/// `_snprintf(buf, count, "%d", n)` followed by the terminator the caller writes at `buf[keep]`.
fn number_text(n: i32, keep: usize) -> String {
    let mut s = n.to_string();
    s.truncate(keep);
    s
}

/// One text mark, `0x24` bytes at `+0xCC20`.
#[derive(Clone, Debug, PartialEq)]
pub struct TextMark {
    /// `+0x00`: the world point.
    pub position: [f32; 3],
    /// `+0x0C`: the object the mark belongs to.
    pub guid: u32,
    /// `+0x10`: the sprite's texture hash, 0 for none.
    pub texture: u32,
    /// `+0x14`: not 0 keeps the mark on screen, against its edge, when the point is out of view.
    pub clamp_to_edge: u8,
    /// `+0x15`: the text, empty for none.
    pub text: String,
}

/// The text marks of one buffer (count at `+0x18`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextMarks {
    pub marks: Vec<TextMark>,
}

impl TextMarks {
    /// `0x611720`: add a mark unless the list is full or the owner's record (`0x6CDB70`, its word at
    /// `+0x5C`) is in state 1 or 2. `owner_state` is `None` when the object has no such record.
    pub fn push(&mut self, mark: TextMark, owner_state: Option<u32>) -> bool {
        if self.marks.len() >= TEXT_MARK_CAP || matches!(owner_state, Some(1 | 2)) {
            return false;
        }
        self.marks.push(mark);
        true
    }
}

/// One box, `0x68` bytes at `+0x3020`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BoxMark {
    /// `+0x00`: the world point.
    pub position: [f32; 3],
    /// `+0x0C`: a counter, one more than the larger of the writer's value and what the slot held.
    pub age: u32,
    /// `+0x10`: the orientation quaternion.
    pub rotation: [f32; 4],
    /// `+0x20` (the marker record's `+0x60`).
    pub anchor: [f32; 3],
    /// `+0x2C` (the marker record's `+0x48`).
    pub offset: [f32; 3],
    /// `+0x38` (the marker record's `+0x0C`).
    pub size: f32,
    /// `+0x3C`..`+0x44` (the marker record's `+0x14`..`+0x1C`).
    pub params: [f32; 3],
    /// `+0x48` (the marker record's `+0x28`).
    pub word_28: u32,
    /// `+0x4C`: six floats from the object's query (`0x4315F0`).
    pub bounds: [f32; 6],
    /// `+0x64`: bit 0 the marker's flag bit 2, bit 1 set when the query answered, bit 2 the marker's flag
    /// bit 6.
    pub flags: u8,
}

/// The values `0x6126A0` is given for one box.
#[derive(Clone, Copy, Debug)]
pub struct BoxSource {
    pub position: [f32; 3],
    pub age: u32,
    pub rotation: [f32; 4],
    pub anchor: [f32; 3],
    pub offset: [f32; 3],
    pub size: f32,
    pub params: [f32; 3],
    pub word_28: u32,
    pub bounds: [f32; 6],
    pub from_marker_bit_2: bool,
    pub from_query: bool,
    pub from_marker_bit_6: bool,
}

/// The boxes of one buffer. A slot keeps its record when the buffer is cleared: the next writer reads
/// the old age and flags.
#[derive(Clone, Debug, Default)]
pub struct BoxList {
    pub slots: Vec<BoxMark>,
    /// `+0x10`.
    pub count: usize,
    /// `+0xCE75`: a box was refused because the list was full.
    pub overflowed: bool,
}

impl BoxList {
    /// `0x6126A0`: write the next slot.
    pub fn push(&mut self, src: &BoxSource) -> bool {
        if self.count >= BOX_CAP {
            self.overflowed = true;
            return false;
        }
        if self.slots.len() <= self.count {
            self.slots.resize(self.count + 1, BoxMark::default());
        }
        let slot = &mut self.slots[self.count];
        let flags = (slot.flags & !7)
            | u8::from(src.from_marker_bit_2)
            | (u8::from(src.from_query) << 1)
            | (u8::from(src.from_marker_bit_6) << 2);
        *slot = BoxMark {
            position: src.position,
            age: src.age.max(slot.age).wrapping_add(1),
            rotation: src.rotation,
            anchor: src.anchor,
            offset: src.offset,
            size: src.size,
            params: src.params,
            word_28: src.word_28,
            bounds: src.bounds,
            flags,
        };
        self.count += 1;
        true
    }
}

/// An object's transform as GetTransform (`0x665AF0`) gives it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkTransform {
    pub position: [f32; 3],
    /// The word at `+0x0C` of the source record.
    pub stamp: u32,
    pub rotation: [f32; 4],
}

/// The objective-marker record (`0x70` bytes) as `0x612560` reads it.
#[derive(Clone, Copy, Debug, Default)]
pub struct ObjectiveRecord {
    /// `+0x00`: bits 2 and 6 go to the box.
    pub flags: u8,
    /// `+0x08`: the height added to an object's position, not below 0.
    pub height: f32,
    /// `+0x0C`.
    pub size: f32,
    /// `+0x14`..`+0x1C`.
    pub params: [f32; 3],
    /// `+0x28`.
    pub word_28: u32,
    /// `+0x30`..`+0x38`: added to an object's position.
    pub shift: [f32; 3],
    /// `+0x3C`: the point used when the object has no transform.
    pub position: [f32; 3],
    /// `+0x48`.
    pub offset: [f32; 3],
    /// `+0x60`.
    pub anchor: [f32; 3],
}

/// `0x612560`: the box of one objective-marker record. `bounds` is `Some` when the object answered the
/// query (`0x649440`, `0x432740`, then `0x4315F0` writes the six floats); `stale_bounds` is what the exe
/// copies otherwise (an uninitialised stack buffer there). `transform` is the object's, when it has one.
pub fn objective_box(
    list: &mut BoxList,
    record: &ObjectiveRecord,
    bounds: Option<[f32; 6]>,
    stale_bounds: [f32; 6],
    transform: Option<MarkTransform>,
) -> bool {
    let mut position = record.position;
    let mut age = 1u32;
    let mut rotation = [0.0, 0.0, 0.0, 1.0];
    if let Some(t) = transform {
        // 0x665B5F..0x665B6B: the writer's word is the larger of the two, plus one.
        age = age.max(t.stamp).wrapping_add(1);
        rotation = t.rotation;
        // 0x6125F7: `comiss 0, height; jbe` keeps a NaN height.
        let h = if 0.0 > record.height { 0.0 } else { record.height };
        position = [
            t.position[0] + record.shift[0],
            h + (record.shift[1] + t.position[1]),
            record.shift[2] + t.position[2],
        ];
        // 0x612620.
        age = age.wrapping_add(1);
    }
    list.push(&BoxSource {
        position,
        age,
        rotation,
        anchor: record.anchor,
        offset: record.offset,
        size: record.size,
        params: record.params,
        word_28: record.word_28,
        bounds: bounds.unwrap_or(stale_bounds),
        from_marker_bit_2: record.flags & 0x04 != 0,
        from_query: bounds.is_some(),
        from_marker_bit_6: record.flags & 0x40 != 0,
    })
}

/// `0x6106A0`: the view positions the distance tests use, views 1 and up (view 0 is left out), copied to
/// `0x17BBB08`.
pub fn view_points(views: &[[f32; 3]]) -> Vec<[f32; 3]> {
    views.iter().skip(1).copied().collect()
}

/// `0x6107A0`: whether any view point is nearer to `point` than the squared radius; `horizontal` leaves
/// height out. Nothing is nearer under a NaN.
pub fn any_view_within(views: &[[f32; 3]], point: [f32; 3], radius_sq: f32, horizontal: bool) -> bool {
    views.iter().any(|v| {
        let dx = point[0] - v[0];
        let dz = point[2] - v[2];
        let d = if horizontal {
            dx * dx + dz * dz
        } else {
            let dy = point[1] - v[1];
            (dz * dz + dx * dx) + dy * dy
        };
        radius_sq > d
    })
}

/// `-0.0 - x` as `subss` gives it (`0x61160E`): a NaN keeps its own payload, quieted.
fn mirrored(x: f32) -> f32 {
    if x.is_nan() {
        f32::from_bits(x.to_bits() | 0x0040_0000)
    } else {
        -x
    }
}

/// `comiss` clamp of `0x611627`..`0x611664`: a NaN stays.
fn clamp_keep_nan(x: f32, [lo, hi]: [f32; 2]) -> f32 {
    if lo > x {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

/// `0x6115F0`: bring a projected point to the screen. A point behind the eye is mirrored to the bottom
/// edge; the point is then held inside the edge limits, and `alpha` becomes 1.0 when it ends on one.
pub fn clamp_to_screen_edge(ndc: &mut [f32; 3], alpha: &mut f32) {
    if ndc[2] > BEHIND_Z {
        ndc[0] = mirrored(ndc[0]);
        ndc[1] = EDGE_Y[0];
    }
    ndc[0] = clamp_keep_nan(ndc[0], EDGE_X);
    ndc[1] = clamp_keep_nan(ndc[1], EDGE_Y);
    if ndc[0] == EDGE_X[0] || ndc[0] == EDGE_X[1] || ndc[1] == EDGE_Y[1] || ndc[1] == EDGE_Y[0] {
        *alpha = 1.0;
    }
}

/// `0x611510`: the mark over another player: the sprite 2 m above them, always kept on screen, with the
/// horizontal distance in metres beyond 50 m. No transform, no mark.
pub fn other_player_mark(
    list: &mut TextMarks,
    guid: u32,
    viewer: [f32; 3],
    texture: u32,
    transform: Option<[f32; 3]>,
    owner_state: Option<u32>,
) {
    let Some(mut p) = transform else { return };
    p[1] += OTHER_PLAYER_LIFT;
    let dx = p[0] - viewer[0];
    let dz = p[2] - viewer[2];
    let d2 = dx * dx + dz * dz;
    let text = if d2 > OTHER_PLAYER_TEXT_SQ {
        number_text(ftol(f64::from(d2).sqrt()), 9)
    } else {
        String::new()
    };
    list.push(TextMark { position: p, guid, texture, clamp_to_edge: 1, text }, owner_state);
}

/// One player slot as `0x611D50` reads it.
#[derive(Clone, Copy, Debug)]
pub struct WaypointPlayer {
    /// `+0x20`.
    pub guid: u32,
    /// `+0x30` is -1.
    pub gone: bool,
    /// The point of the objective-marker record (pool `0x17BF248`) keyed by `+0x454`; `None` when the word
    /// is 0 or no record has that key.
    pub waypoint: Option<[f32; 3]>,
    pub owner_state: Option<u32>,
}

/// `0x611D50`: for each player with a marked waypoint, the distance to it in whole metres, written at the
/// waypoint. `viewer` is the local player's position (`[0x11766F0]`, zero, when it has no transform);
/// `count` is the number of players (`0x6CDAC0`): below 1 nothing is done.
pub fn waypoint_marks(list: &mut TextMarks, count: i32, viewer: Option<[f32; 3]>, slots: &[Option<WaypointPlayer>]) {
    if count < 1 {
        return;
    }
    let viewer = viewer.unwrap_or([0.0; 3]);
    for p in slots.iter().flatten() {
        if p.gone {
            continue;
        }
        let Some(w) = p.waypoint else { continue };
        let dx = viewer[0] - w[0];
        let dy = viewer[1] - w[1];
        let dz = viewer[2] - w[2];
        let d2 = (dz * dz + dy * dy) + dx * dx;
        let text = number_text(ftol(f64::from(d2).sqrt()), 9);
        list.push(TextMark { position: w, guid: p.guid, texture: 0, clamp_to_edge: 0, text }, p.owner_state);
    }
}

/// The local player as `0x611310` reads it.
#[derive(Clone, Copy, Debug)]
pub struct LocalPlayer {
    /// The player's view record (`0x6A38C0`) as an identity, and the position it holds
    /// (`[record] * 0x70 + 0x40`), used when the player has no transform. `None`: no record.
    pub view: Option<(u32, [f32; 3])>,
    pub transform: Option<[f32; 3]>,
}

/// One player slot as `0x611310` reads it.
#[derive(Clone, Copy, Debug)]
pub struct MarkedPlayer {
    /// `+0x20`.
    pub guid: u32,
    /// `+0x30` is -1.
    pub gone: bool,
    /// The identity of its view record (`0x6A38C0`).
    pub view: Option<u32>,
    /// `+0x58` is not 0.
    pub remote: bool,
    /// The local player's set holds this object (`0x6116B0`): no mark.
    pub in_local_set: bool,
    /// `0x6657F0` answers yes for the object: it takes the second texture.
    pub flagged: bool,
    /// `+0x45C` is not 0.
    pub counting: bool,
    /// `+0x458`, seconds.
    pub seconds: f32,
    pub transform: Option<[f32; 3]>,
    pub owner_state: Option<u32>,
}

/// The two sprite textures of the marks over other players (`[0xEDAFA8]`, `[0xEDAFAC]`).
#[derive(Clone, Copy, Debug)]
pub struct PlayerTextures {
    pub plain: u32,
    pub flagged: u32,
}

/// `0x611310`: with more than one player, a mark over each remote player of another view record
/// ([`other_player_mark`]), and over a player of the local view record whose counter runs, the whole
/// seconds left, one added. `countdown_enabled` is the byte `[0xDFBD75]`; `count` is `0x6CDAC0`'s answer.
pub fn player_marks(
    list: &mut TextMarks,
    local: Option<&LocalPlayer>,
    count: i32,
    slots: &[Option<MarkedPlayer>],
    textures: PlayerTextures,
    countdown_enabled: bool,
) {
    let Some(local) = local else { return };
    let Some((my_view, view_position)) = local.view else { return };
    if count <= 1 {
        return;
    }
    let viewer = local.transform.unwrap_or(view_position);
    for p in slots.iter().flatten() {
        if p.gone {
            continue;
        }
        let Some(view) = p.view else { continue };
        if p.remote {
            if view == my_view || p.in_local_set {
                continue;
            }
            let texture = if p.flagged { textures.flagged } else { textures.plain };
            other_player_mark(list, p.guid, viewer, texture, p.transform, p.owner_state);
        } else {
            // 0x611494: `comiss seconds, 0; jbe` also leaves a NaN out.
            if view != my_view || !countdown_enabled || !p.counting || p.seconds.is_nan() || p.seconds <= 0.0 {
                continue;
            }
            let Some(position) = p.transform else { continue };
            // `cvttss2si` (`0x6114AD`) gives i32::MIN for what has no i32.
            let whole = if p.seconds < 2_147_483_648.0 { p.seconds as i32 } else { i32::MIN };
            let text = number_text(whole.wrapping_add(1), 7);
            list.push(TextMark { position, guid: p.guid, texture: 0, clamp_to_edge: 0, text }, p.owner_state);
        }
    }
}

/// What one draw of the marks asks of the renderer.
#[derive(Clone, Debug, PartialEq)]
pub enum MarkDraw {
    /// `0x617D50`: a textured quad, u and v 0 to 1, at depth `z`.
    Sprite { texture: u32, centre: [f32; 2], half: [f32; 2], colour: [f32; 4], z: f32 },
    /// `0x617EA0`: a line of text in pixels from the top left.
    Text { position: [f32; 2], text: String, colour: [f32; 4] },
}

/// The view `0x611860` draws into.
#[derive(Clone, Copy, Debug)]
pub struct MarkView {
    /// The position of the current view (`views + current * 0xE80 + 0xB20`).
    pub eye: [f32; 3],
    /// That view's width and height (`+0x28`, `+0x2C` of its record).
    pub size: [i32; 2],
    /// `+0xB70` of the drawn view: the world-to-clip matrix.
    pub to_clip: [f32; 16],
    /// `[views + 0x2BD0]`, the horizontal factor.
    pub aspect: f32,
    /// `+0x34` of the drawn view: the size factor.
    pub scale: f32,
}

/// The sprite's alpha of an object `0x6657F0` answers yes for, by its squared distance (`0x611986`).
fn faded_alpha(d2: f32) -> f32 {
    // `comiss 25, d2; jc` / `comiss 900, d2; jc`: a NaN leaves the alpha at 1.
    if FADE_NEAR_SQ >= d2 {
        FADE_MIN_ALPHA
    } else if FADE_FAR_SQ >= d2 {
        let a = ((d2 - FADE_NEAR_SQ) * FADE_SPAN) / (FADE_FAR_SQ - FADE_NEAR_SQ) + FADE_MIN_ALPHA;
        if a > 1.0 {
            1.0
        } else {
            a
        }
    } else {
        1.0
    }
}

/// `0x611860`: the draws of the text marks. A mark with `clamp_to_edge` stays on screen
/// ([`clamp_to_screen_edge`]); any other is drawn only when all three projected coordinates are in -1..1.
/// `flagged` answers `0x6657F0` for a mark's object.
pub fn text_mark_draws(list: &TextMarks, view: &MarkView, flagged: impl Fn(u32) -> bool) -> Vec<MarkDraw> {
    let mut out = Vec::new();
    for m in &list.marks {
        let mut alpha = 1.0f32;
        if flagged(m.guid) {
            let dx = m.position[0] - view.eye[0];
            let dy = m.position[1] - view.eye[1];
            let dz = m.position[2] - view.eye[2];
            alpha = faded_alpha((dz * dz + dy * dy) + dx * dx);
        }
        let clip = d3dx::vec4_transform([m.position[0], m.position[1], m.position[2], 1.0], &view.to_clip);
        let inv = 1.0 / clip[3];
        let mut ndc = [clip[0] * inv, clip[1] * inv, clip[2] * inv];
        if m.clamp_to_edge != 0 {
            clamp_to_screen_edge(&mut ndc, &mut alpha);
        } else if ndc.iter().any(|&c| NDC_MIN > c || c > 1.0) {
            continue;
        }
        let x = (ndc[0] + 1.0) * view.size[0] as f32 * 0.5;
        let y = (1.0 - ndc[1]) * view.size[1] as f32 * 0.5;
        if m.texture != 0 {
            let pixels = f32::from(SPRITE_PIXELS);
            out.push(MarkDraw::Sprite {
                texture: m.texture,
                centre: [x, y - pixels],
                half: [pixels * (view.aspect * view.scale), pixels * view.scale],
                colour: [1.0, 1.0, 1.0, alpha],
                z: 0.0,
            });
        }
        if !m.text.is_empty() {
            // Eight pixels a byte: `0x611CD3` doubles the length three times.
            let width = (m.text.len() as i32).wrapping_mul(8) as f32;
            out.push(MarkDraw::Text { position: [x - width, y - TEXT_RAISE], text: m.text.clone(), colour: [1.0; 4] });
        }
    }
    out
}

/// `0x610C40`: which of the five source lists `0x610D00` walks for a kind: the kinds 2, 3, 4, 8 and 10
/// have one (their getters `0x435FD0`, `0x441830`, `0x439280`, `0x439F00`, `0x435400`, numbered 0..4).
pub fn mark_source_list(kind: u8) -> Option<usize> {
    match kind {
        2 => Some(0),
        3 => Some(1),
        4 => Some(2),
        8 => Some(3),
        10 => Some(4),
        _ => None,
    }
}

/// What `0x610840` reads of the entity a faction icon goes over.
#[derive(Clone, Copy, Debug)]
pub struct IconAnchor {
    /// The record of `0x649C60`: the point in the object's frame (`+0x84`).
    pub point: [f32; 3],
    /// Its height added in world space (`+0x90`).
    pub height: f32,
}

/// An icon for `0x60F640` to add.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IconMark {
    pub position: [f32; 3],
    pub texture: u32,
}

/// `0x610840`: the faction icon of one object, if a view is within 100 m of its anchor. `texture` is the
/// first word of the object's row in pool `0x17BD588`.
pub fn faction_icon(
    texture: Option<u32>,
    anchor: Option<IconAnchor>,
    transform: Option<MarkTransform>,
    views: &[[f32; 3]],
) -> Option<IconMark> {
    let texture = texture.filter(|&t| t != 0)?;
    let anchor = anchor?;
    let t = transform?;
    // 0x824D90: position + the normalised quaternion's rotation of the point.
    let q = d3dx::quaternion_normalize(t.rotation);
    let r = d3dx::matrix_rotation_quaternion(q);
    let m = [
        r[0][0], r[0][1], r[0][2], 0.0, r[1][0], r[1][1], r[1][2], 0.0, r[2][0], r[2][1], r[2][2], 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let v = d3dx::vec3_transform_normal(anchor.point, &m);
    let mut p = [t.position[0] + v[0], t.position[1] + v[1], t.position[2] + v[2]];
    p[1] += anchor.height;
    let near = views.iter().any(|c| {
        let dx = p[0] - c[0];
        let dy = p[1] - c[1];
        let dz = p[2] - c[2];
        FACTION_ICON_NEAR_SQ > (dz * dz + dy * dy) + dx * dx
    });
    near.then_some(IconMark { position: p, texture })
}
