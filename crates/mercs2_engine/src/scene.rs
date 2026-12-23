//! Multi-entity, multi-model scene renderer for the ECS path.
//!
//! Unlike the single-model `Renderer` (used by `--animate`), `Scene` owns the shared GPU state
//! (device/pipeline/layouts) once, an **asset store** of per-model GPU resources keyed by model
//! hash, and per-entity resources (each entity's own MVP + skinning palette). It walks the
//! `mercs2_core` `World` each frame and draws every entity that has a `Transform`, a `ModelRef`
//! pointing at a loaded model, and a `SkinPalette`. Two entities can share one model asset (instancing)
//! yet hold independent poses and world transforms.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use winit::window::Window;

use mercs2_core::d3dx::neg_zero_minus;
use mercs2_core::{Entity, ModelRef, SkinPalette, Transform, World};
use mercs2_formats::placement::LightObject;
use mercs2_formats::render_node::{light_sphere, LightScales};

use crate::render::{
    make_bc_view, make_black_view, make_depth, make_flat_normal_view, make_tex_bind, make_white_view,
};
use crate::render::{ClipAnim, GpuLight, TexMap, DEPTH_FORMAT, MAX_LIGHTS};
use crate::mesh::{self, Vertex};
use crate::pose;

/// Which `World` an entity belongs to. Every `World` numbers its entities from the same start, so a
/// Scene that draws more than one (a game's world and a tool's preview world) keeps each entity's GPU
/// buffers and render state by `(scope, entity)`: one world's entity never takes another's palette or
/// hidden parts. The owner of a `World` makes one scope for it ([`WorldScope::new`]) and passes it
/// with every per-entity call and every render of that world.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WorldScope(u32);

impl WorldScope {
    /// A scope no other world in this process has.
    pub fn new() -> WorldScope {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        WorldScope(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

impl Default for WorldScope {
    fn default() -> WorldScope {
        WorldScope::new()
    }
}

/// Per-cascade shadow tile edge (px). The exe's `FUN_00755d90` builds a **1024×4096** shadow atlas =
/// four vertically-stacked 1024² tiles (`shadow_code_map.md` §1). We mirror that exactly: a
/// `SHADOW_TILE × (SHADOW_TILE*SHADOW_CASCADES)` depth atlas, one 1024² tile per cascade. Kept in sync
/// with the `1/1024` (u) / `1/4096` (v) PCF texel steps in `shader.wgsl`; change together.
const SHADOW_TILE: u32 = 1024;
/// Number of directional shadow cascades = the exe's 4-tile atlas emit (`while(i<4)` around
/// `FUN_00468ca0`, `shadow_code_map.md` §4). Four nested light-space boxes, near→far.
const SHADOW_CASCADES: usize = 4;
/// Padded per-cascade stride for the shadow-pass light-VP uniform (wgpu min dynamic-offset alignment
/// is 256 B). Each cascade's 64 B `mat4` sits at `c * CASCADE_STRIDE` in `cascade_vp_buf`.
const CASCADE_STRIDE: u64 = 256;
/// Max concurrent spot lights uploaded per frame (the `_sl` / `_pl_sl` per-pixel spot set).
const MAX_SPOT: usize = 16;
/// The shader's `Camera`: mvp, model, cam_pos, sun, overlay (vec4s of floats).
const CAMERA_UNIFORM_FLOATS: usize = 16 + 16 + 4 + 4 + 4;
const CAMERA_UNIFORM_BYTES: u64 = CAMERA_UNIFORM_FLOATS as u64 * 4;
/// Where `overlay` starts in the camera uniform.
const CAMERA_OVERLAY: usize = 40;
/// `haze.wgsl`'s `FrameAtmosphere`: atmosphereData (7 rows) + globalLightData (27 rows), vec4 each.
const FRAME_ATMOSPHERE_BYTES: u64 = (7 + 27) * 16;
/// The geometry module: WGSL has no include, so the shared haze and the gated lighting are prepended.
const GEOMETRY_WGSL: &str = concat!(include_str!("haze.wgsl"), include_str!("lighting.wgsl"), include_str!("shader.wgsl"));
/// The sky module, the same way.
const SKY_WGSL: &str = concat!(include_str!("haze.wgsl"), include_str!("sky.wgsl"));

/// The sky dome of grid size `n` ([`crate::atmosphere_regions::sky_dome`]) as GPU buffers.
fn build_sky_dome(device: &wgpu::Device, n: u32) -> (wgpu::Buffer, wgpu::Buffer, u32) {
    use wgpu::util::DeviceExt;
    let (vertices, indices) = crate::atmosphere_regions::sky_dome(n);
    let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("sky dome vertices"),
        contents: bytemuck::cast_slice(&vertices),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("sky dome indices"),
        contents: bytemuck::cast_slice(&indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    (vbuf, ibuf, indices.len() as u32)
}

/// Nested cascade half-extents (metres) as multiples of the caller's base `half_extent` in
/// [`Scene::set_shadow`]. Cascade 0 = the tight box around the focus (crisp near shadows); each
/// successive cascade covers a geometrically larger area at the same 1024² tile resolution, so the
/// shadowed radius grows near→far — the engine realization of the exe's near/far cascade split. The
/// per-fragment shader picks the SMALLEST cascade that contains the point (see `shader.wgsl`).
const CASCADE_SPLIT_FACTORS: [f32; SHADOW_CASCADES] = [1.0, 2.5, 6.0, 15.0];

/// Pure cascade-split helper: the four nested half-extents for a base extent. Exposed for unit tests
/// (the split math is CPU-deterministic; the GPU projection is not testable headless).
fn cascade_half_extents(base: f32) -> [f32; SHADOW_CASCADES] {
    let mut out = [0.0; SHADOW_CASCADES];
    for c in 0..SHADOW_CASCADES {
        out[c] = base * CASCADE_SPLIT_FACTORS[c];
    }
    out
}

/// Pure cascade-selection helper mirroring the shader's per-fragment choice: the index of the
/// SMALLEST (lowest) cascade whose light-clip box contains `wpos` (ndc.xy ∈ [-1,1], depth ∈ [0,1]),
/// or `None` when the point is outside every cascade (→ eligible for a blob fallback). Kept in sync
/// with `shadow_factor` in `shader.wgsl`.
fn select_cascade(vps: &[glam::Mat4; SHADOW_CASCADES], wpos: glam::Vec3) -> Option<usize> {
    for (c, vp) in vps.iter().enumerate() {
        let lc = *vp * wpos.extend(1.0);
        if lc.w <= 0.0 {
            continue;
        }
        let ndc = lc.truncate() / lc.w;
        if ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0 && ndc.z >= 0.0 && ndc.z <= 1.0 {
            return Some(c);
        }
    }
    None
}

/// Whether a sphere touches the clip box of a cascade's (affine) world-to-clip matrix: a caster that does
/// not can shadow nothing the cascade covers.
fn caster_in_cascade(vp: &glam::Mat4, centre: glam::Vec3, radius: f32) -> bool {
    let p = vp.transform_point3(centre);
    let r = |row: usize| radius * vp.row(row).truncate().length();
    p.x.abs() <= 1.0 + r(0) && p.y.abs() <= 1.0 + r(1) && p.z >= -r(2) && p.z <= 1.0 + r(2)
}

/// The shadow casters' slope-scaled depth bias: `SLOPESCALEDEPTHBIAS` 2.5 on all four cascades
/// (`[0xDFDE00]`, set at `0x75637A`). Their `DEPTHBIAS`, a depth of 2^-20 (`[0xDFDDF0]`, `0x756368`), is
/// added by `shadow.wgsl`: D3D9 gives it in depth, wgpu in steps of the depth format.
const SHADOW_BIAS: wgpu::DepthBiasState = wgpu::DepthBiasState { constant: 0, slope_scale: 2.5, clamp: 0.0 };

/// The light class a draw's pixel shader is indexed with (0 base, 1 `_pl` point, 2 `_sl` spot, 3 `_pl_sl`):
/// the draw context's class (`[ctx + 0x2A0]`), forced to 0 while `DAT_00dfc345` is 0 (`0x855630`:
/// `cmp byte [0xDFC345], 0; jne; xor ecx, ecx`).
pub fn draw_light_class(gate: bool, context_class: u32) -> u32 {
    if gate { context_class } else { 0 }
}

/// The three view slots of a light node's per-view arrays (distance at `+0x18`, fade at `+0x24`, each three floats
/// before the next array starts).
pub const LIGHT_VIEW_SLOTS: usize = 3;

/// The fade a light's view update stores (`0x4A71B0` at `0x4A7273..0x4A73DC`, `0x4A7770` at `0x4A7822..0x4A786E`):
/// `raw` is `1 - (distance - start) / span`. With the node's clamp bit (`[+0x10]` bit 7) clear the fade is 1 when
/// `raw` is at least 1 (or NaN: `comiss; jbe`) and 0 below; with it set the fade is `raw` limited to `0..=1`, a NaN
/// and a negative zero passing through.
pub fn light_view_fade(raw: f32, clamp: bool) -> f32 {
    if !clamp {
        return if 1.0 > raw { 0.0 } else { 1.0 };
    }
    raw.clamp(0.0, 1.0)
}

/// `1 - (distance - start) / span` as the worker thread's x87 does it (control word `0x007F`, 24-bit precision):
/// `0x4A7233..0x4A725B` is `fst` of the distance, `fsub m32`, `fdiv m32`, `fld1`, `fsubrp` (`1 - quotient`),
/// `fstp m32`, the distance being `0x401740`'s `fsqrt` of the float `sum` (`(dz² + dy²) + dx²`, SSE). Every step
/// rounds to 24 bits, so each is one `f32` operation. The x87 registers keep a wider exponent than `f32`, which
/// does not show in the stored words: a quotient too large for `f32` stores as the same infinity after `1 - q`,
/// and one too small for it gives 1 either way. Returns the distance and the raw fade.
fn light_distance_and_raw_fade(sum: f32, start: f32, span: f32) -> (f32, f32) {
    let root = sum.sqrt();
    let raw = 1.0 - (root - start) / span;
    (root, raw)
}

/// What a light's view update leaves in the node besides its 16-byte record: the per-view distance (`+0x18 + view * 4`)
/// and fade (`+0x24 + view * 4`) arrays, the changed-view mask (`u16` at `+0x16`) and the node's own fade window
/// (`+0x1B0` start, `+0x1B4` span) and clamp bit (`+0x10` bit 7).
#[derive(Clone, Debug, PartialEq)]
pub struct LightViewState {
    /// `[+0x10] >> 7 & 1`.
    pub fade_clamp: bool,
    /// `+0x16`: bit `view` is set when the fade for that view changed.
    pub changed_views: u16,
    /// `+0x18`: the camera-to-light distance of each view.
    pub distance: [f32; LIGHT_VIEW_SLOTS],
    /// `+0x24`: the fade stored for each view.
    pub fade: [f32; LIGHT_VIEW_SLOTS],
    /// `+0x1B0`.
    pub fade_start: f32,
    /// `+0x1B4`.
    pub fade_span: f32,
    /// `+0x1E4..+0x1F0`: the colour.
    pub colour: [f32; 3],
    /// `+0x1F0`.
    pub intensity: f32,
    /// `+0x200`.
    pub range_near: f32,
    /// `+0x204`.
    pub range_far: f32,
    /// `+0x208`.
    pub range_third: f32,
    /// `+0x70..+0x7C`: the node's position.
    pub position: [f32; 3],
}

impl LightViewState {
    /// The distance and fade steps both update functions share: stores the distance of `view`, computes the clamped
    /// fade, and returns it. `previous` is the position the node cached at its last update (the distance is to
    /// that, not to `position`); `camera` is the view's camera position. `None` when `view` is not a slot.
    fn measure(&mut self, camera: [f32; 3], previous: [f32; 3], view: usize) -> Option<f32> {
        if view >= LIGHT_VIEW_SLOTS {
            return None;
        }
        let dz = camera[2] - previous[2];
        let dy = camera[1] - previous[1];
        let dx = camera[0] - previous[0];
        let sum = (dz * dz + dy * dy) + dx * dx;
        let (distance, raw) = light_distance_and_raw_fade(sum, self.fade_start, self.fade_span);
        self.distance[view] = distance;
        Some(light_view_fade(raw, self.fade_clamp))
    }

    /// The tail both update functions share: when `fade` differs from the stored one (a NaN always differs) the view's
    /// bit in `changed_views` is set and the fade stored (`ucomiss; lahf; test ah, 0x44; jnp`).
    fn store_fade(&mut self, fade: f32, view: usize) {
        if fade != self.fade[view] {
            self.changed_views |= 1u16.checked_shl(view as u32).unwrap_or(0);
            self.fade[view] = fade;
        }
    }
}

/// The light manager's list of nodes: `0x400` node handles at `+0x0` and the signed count at `+0x2000`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LightList {
    pub entries: [u32; LIGHT_LIST_CAPACITY],
    pub count: i32,
}

/// `0x400`: the most nodes a [`LightList`] holds (`cmp edx, 0x400; jge`).
pub const LIGHT_LIST_CAPACITY: usize = 0x400;

impl LightList {
    /// `0x004A5D70` (ecx = `node`; the list is the light manager at `[[0x00E7ADFC] + 0x104] + 0x430`): the
    /// swap-remove. `slots` gives each node's own slot (`[+0x1F4]`, negative when it is in no list). A node with a
    /// slot `>= 0` is taken out: the last entry moves into its place (that entry's slot set to the freed one), the
    /// node's slot becomes -1 and the count falls. Returns false, changing nothing, when the exe would read or write a
    /// list word outside the `0x400` entries (a slot of `0x400` or more, or a removal from an empty list).
    pub fn remove(&mut self, node: u32, slots: &mut std::collections::BTreeMap<u32, i32>) -> bool {
        let slot = slots.get(&node).copied().unwrap_or(-1);
        if slot < 0 {
            return true;
        }
        let last = self.count as i64 - 1;
        if slot as usize >= LIGHT_LIST_CAPACITY || !(0..LIGHT_LIST_CAPACITY as i64).contains(&last) {
            return false;
        }
        self.entries[slot as usize] = self.entries[last as usize];
        slots.insert(self.entries[slot as usize], slot);
        slots.insert(node, -1);
        self.count -= 1;
        true
    }

    /// `0x004A6690` (eax = the list, ecx = `node`): re-adds a node. A node with a slot `>= 0` is first taken out as
    /// [`LightList::remove`] does; then, when the count is below `0x400`, the node becomes the last entry with that
    /// slot and the count rises. Returns false, changing nothing, when the exe would read or write a list word outside
    /// the `0x400` entries.
    pub fn readd(&mut self, node: u32, slots: &mut std::collections::BTreeMap<u32, i32>) -> bool {
        if !self.remove(node, slots) {
            return false;
        }
        if self.count < LIGHT_LIST_CAPACITY as i32 {
            if self.count < 0 {
                return false;
            }
            self.entries[self.count as usize] = node;
            slots.insert(node, self.count);
            self.count += 1;
        }
        true
    }
}

/// The point lights one draw's packet holds (`cmp ebx, 8; jge` at `0x4A6840`): the first eight of type 2 that pass,
/// in visible-list order.
pub const DRAW_POINT_LIGHTS: usize = 8;
/// The spot lights one draw's packet holds (`cmp eax, 4; jge` at `0x4A682C`): the first four of type 3 that pass,
/// in visible-list order.
pub const DRAW_SPOT_LIGHTS: usize = 4;
/// The rows of the packet ring, one row per draw that takes a light (`cmp bx, 0x200; jnc` at `0x4A689C`).
pub const DRAW_LIGHT_RING_ROWS: u16 = 0x200;

/// One light of the manager's visible list (built per view) as `0x004A66F0` reads it for a draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawLightCandidate {
    /// The occlusion query's index: the dword at `+0x1C4 + (u16 at +0x1C0) * 4`, `None` when it is `0xFFFF`.
    pub query: Option<u32>,
    /// `+0x1D0`: the frame the light last counted as visible.
    pub last_visible_frame: u32,
    /// `+0x1E0`: 2 point, 3 spot.
    pub kind: i32,
}

/// What `IDirect3DQuery9::GetData(&pixels, 4, D3DGETDATA_FLUSH)` (vtable slot `+0x1C`) gave for a light's query.
/// It is an input of the choice: the renderer that issues the queries supplies it. The exe only compares the pixel
/// count with 0, so a zero or non-zero occlusion result (what `wgpu::QueryType::Occlusion` writes) carries all it
/// reads; [`QueryAnswer::NotReady`] stands for a result that has not been read back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryAnswer {
    /// A result code other than `S_OK`.
    NotReady,
    /// `S_OK` and the dword the call wrote (`[esp+0x20]`).
    Pixels(u32),
}

/// The nodes `0x004A66F0` chose for one draw, as indexes into the visible list in the order they were found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DrawLightPick {
    pub points: Vec<usize>,
    pub spots: Vec<usize>,
}

/// `0x004A68F0`'s extra test (`0x4A6A09..0x4A6A68`, body at `0x544248`), sphere against sphere: a light is kept only
/// when `(radius + sphere_radius)² > (dz² + dy²) + dx²`, the offsets taken from the centre of the drawn object's
/// bounding sphere (its local centre put through `D3DXVec3TransformCoord` with the object's matrix) to the light's
/// position, all SSE singles (`comiss; jbe` drops a NaN).
pub fn light_reaches_sphere(position: [f32; 3], radius: f32, centre: [f32; 3], sphere_radius: f32) -> bool {
    let dz = position[2] - centre[2];
    let dy = position[1] - centre[1];
    let dx = position[0] - centre[0];
    let reach = radius + sphere_radius;
    reach * reach > (dz * dz + dy * dy) + dx * dx
}

/// `0x004A66F0` and `0x004A68F0`, the choosing half (`0x4A6777..0x4A6873`), run for one draw: for each light of the
/// visible list, in order: with queries enabled (bit 4 of the dword at `+0x5E4` of the block at `[0x1176288]`) and a
/// query index, `answer` is asked, and a light whose query came back `S_OK` with 0 pixels (`0x4A67C0..0x4A67D7`)
/// keeps its last visible frame, any other light gets `frame`; a light last visible more than 3 frames ago (unsigned)
/// is dropped; then `reaches` (`0x4A68F0` only: [`light_reaches_sphere`]; `0x4A66F0` has none, pass `|_| true`) and
/// `boxes_meet` (`0x4A5DC0`: a separating-axis test of the light's box against the drawn object's box) must hold, and
/// a type 2 light joins `points` while there are fewer than [`DRAW_POINT_LIGHTS`] and a type 3 light joins `spots`
/// while there are fewer than [`DRAW_SPOT_LIGHTS`] (a passing light of another type, or past a cap, joins nothing).
///
/// `0x004A66F0`'s caller `0x472A50` runs it once per mesh group, with the group's world matrix and box, for a model
/// whose `+0x90` is above 10.0.
pub fn pick_draw_lights(
    lights: &mut [DrawLightCandidate],
    frame: u32,
    queries_enabled: bool,
    mut answer: impl FnMut(u32) -> QueryAnswer,
    mut reaches: impl FnMut(usize) -> bool,
    mut boxes_meet: impl FnMut(usize) -> bool,
) -> DrawLightPick {
    let mut pick = DrawLightPick::default();
    for (i, light) in lights.iter_mut().enumerate() {
        let occluded = match light.query {
            Some(q) if queries_enabled => answer(q) == QueryAnswer::Pixels(0),
            _ => false,
        };
        if !occluded {
            light.last_visible_frame = frame;
        }
        if frame.wrapping_sub(light.last_visible_frame) > 3 {
            continue;
        }
        if !reaches(i) || !boxes_meet(i) {
            continue;
        }
        match light.kind {
            2 if pick.points.len() < DRAW_POINT_LIGHTS => pick.points.push(i),
            3 if pick.spots.len() < DRAW_SPOT_LIGHTS => pick.spots.push(i),
            _ => {}
        }
    }
    pick
}

/// `0x004A66F0`, the ring half (`0x4A6873..0x4A68A2`): with nothing picked the result is 1 and the head stays; else the head
/// (`u16` at `0xFF46D8`) rises by one (wrapping) and the result is the row it was, or 1 when that row is not below
/// [`DRAW_LIGHT_RING_ROWS`] (no packet is built then). The `bool` says whether a packet is built into the returned row.
pub fn take_draw_light_row(pick: &DrawLightPick, head: &mut u16) -> (u16, bool) {
    if pick.points.is_empty() && pick.spots.is_empty() {
        return (1, false);
    }
    let row = *head;
    *head = head.wrapping_add(1);
    if row >= DRAW_LIGHT_RING_ROWS {
        (1, false)
    } else {
        (row, true)
    }
}

/// The rows `0x00B9C398 + count * 0x10` of four ints that `0x004A6B60` copies into the packet for a light count (0 to 8):
/// 1 for the first `count` of the four up to count 3, then (as the image holds them) count 4 is again `1, 1, 1, 0` and
/// counts 5 to 8 are `1, 1, 1, 1`.
pub const LIGHT_COUNT_MASKS: [[u32; 4]; 9] = [
    [0, 0, 0, 0],
    [1, 0, 0, 0],
    [1, 1, 0, 0],
    [1, 1, 1, 0],
    [1, 1, 1, 0],
    [1, 1, 1, 1],
    [1, 1, 1, 1],
    [1, 1, 1, 1],
    [1, 1, 1, 1],
];

/// The `0x2B0`-byte light packet of one draw, which `0x004A66F0` builds on its stack and copies into a row of the ring
/// at `0x01815FE0`; the draw carries the row number.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DrawLightPacket {
    /// `+0x000`: eight point nodes' records (`PointLightNode::record`, the node's `+0x210..+0x240`).
    pub points: [[f32; 12]; 8],
    /// `+0x180`: four spot nodes' records (`SpotLightNode::record`, the node's `+0x220..+0x260`).
    pub spots: [[f32; 16]; 4],
    /// `+0x280`: [`LIGHT_COUNT_MASKS`] of the point count.
    pub point_mask: [u32; 4],
    /// `+0x290`: [`LIGHT_COUNT_MASKS`] of the spot count.
    pub spot_mask: [u32; 4],
    /// `+0x2A0`: the light class a draw's pixel shader is indexed with: 0 none, 1 point (`_pl`), 2 spot (`_sl`), 3 both.
    pub class: u32,
}

impl DrawLightPacket {
    /// `0x004A6B60`: copies the records of the eight point and four spot nodes the caller gathered (a slot the draw
    /// found no light for holds a placeholder node) and the count masks, and sets the class: with no point light 0 or 2
    /// by whether a spot is counted, with some 1 or 3. Returns `None` when a count is outside the table (`0..=8` points,
    /// `0..=4` spots; `0x004A66F0` caps them there).
    pub fn pack(points: [[f32; 12]; 8], spots: [[f32; 16]; 4], point_count: i32, spot_count: i32) -> Option<DrawLightPacket> {
        if !(0..=8).contains(&point_count) || !(0..=4).contains(&spot_count) {
            return None;
        }
        Some(DrawLightPacket::assemble(points, spots, point_count as usize, spot_count as usize))
    }

    /// The body of [`DrawLightPacket::pack`] for counts inside the mask table.
    fn assemble(points: [[f32; 12]; 8], spots: [[f32; 16]; 4], point_count: usize, spot_count: usize) -> DrawLightPacket {
        let point_mask = LIGHT_COUNT_MASKS[point_count];
        let spot_mask = LIGHT_COUNT_MASKS[spot_count];
        let class = match (point_count > 0, spot_count > 0) {
            (false, false) => 0,
            (true, false) => 1,
            (false, true) => 2,
            (true, true) => 3,
        };
        DrawLightPacket { points, spots, point_mask, spot_mask, class }
    }
}

/// The records of the two nodes that stand in the slots a draw found no light for: the point node at `0x0144C840`
/// (`+0x210..+0x240`) and the spot node at `0x0144CA80` (`+0x220..+0x260`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlaceholderLights {
    pub point: [f32; 12],
    pub spot: [f32; 16],
}

/// An oriented box as the light tests read it: the corners of the box in its own frame and the matrix that places it.
/// A light node's is `+0x94` (min), `+0xA0` (max) under `+0x40`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrientedBox {
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub matrix: [f32; 16],
}

/// `0x004A5DC0` (edi = the light's box, `[ebp+8]` its matrix, eax = the drawn box, `[ebp+0xC]` its matrix): the
/// separating-axis test of two oriented boxes. The drawn box's centre frame is taken into the light box's through
/// `D3DXMatrixMultiply` and the rigid inverse `0x4017A0`, and fifteen axes are tried in order: the light box's three
/// (0..3), the drawn box's three (3..6) and the nine cross products (6..15). The result is the first axis whose
/// projected centre distance is greater than the two boxes' reach on it, or `None` when the boxes meet. Each axis
/// keeps the exe's own order of additions; every comparison is `comiss; ja`, so a NaN separates nothing.
pub fn box_separating_axis(light: &OrientedBox, drawn: &OrientedBox) -> Option<usize> {
    use mercs2_core::d3dx::{matrix_multiply, IDENTITY};
    let half = |b: &OrientedBox| [0, 1, 2].map(|i| (b.max[i] - b.min[i]) * 0.5);
    let placed = |b: &OrientedBox| {
        let mut t = IDENTITY;
        for i in 0..3 {
            t[12 + i] = (b.max[i] + b.min[i]) * 0.5;
        }
        matrix_multiply(&t, &b.matrix)
    };
    let [a0, a1, a2] = half(light);
    let [b0, b1, b2] = half(drawn);
    let inverse = crate::physics::hkp::raycast::matrix_rigid_inverse(&placed(light));
    let m = matrix_multiply(&placed(drawn), &inverse);
    let [r00, r01, r02, r10, r11, r12, r20, r21, r22] = [m[0], m[1], m[2], m[4], m[5], m[6], m[8], m[9], m[10]];
    let [t0, t1, t2] = [m[12], m[13], m[14]];
    let [f00, f01, f02] = [r00.abs(), r01.abs(), r02.abs()];
    let [f10, f11, f12] = [r10.abs(), r11.abs(), r12.abs()];
    let [f20, f21, f22] = [r20.abs(), r21.abs(), r22.abs()];
    // (the projected distance, the reach), in the order the exe tries them
    let axes: [(f32, f32); 15] = [
        (t0, ((b0 * f00 + b1 * f10) + b2 * f20) + a0),
        (t1, ((b1 * f11 + b2 * f21) + b0 * f01) + a1),
        (t2, ((b1 * f12 + b2 * f22) + b0 * f02) + a2),
        ((r02 * t2 + r01 * t1) + r00 * t0, ((a0 * f00 + a2 * f02) + a1 * f01) + b0),
        ((r12 * t2 + r11 * t1) + r10 * t0, ((a0 * f10 + a2 * f12) + a1 * f11) + b1),
        ((r22 * t2 + r21 * t1) + r20 * t0, ((a0 * f20 + a2 * f22) + a1 * f21) + b2),
        (t2 * r01 - r02 * t1, (b2 * f10 + b1 * f20) + (a1 * f02 + a2 * f01)),
        (t2 * r11 - r12 * t1, (a1 * f12 + a2 * f11) + (b0 * f20 + b2 * f00)),
        (t2 * r21 - r22 * t1, (a1 * f22 + a2 * f21) + (b0 * f10 + b1 * f00)),
        (r02 * t0 - t2 * r00, (b2 * f11 + b1 * f21) + (f02 * a0 + a2 * f00)),
        (r12 * t0 - t2 * r10, (a0 * f12 + a2 * f10) + (b2 * f01 + b0 * f21)),
        (r22 * t0 - t2 * r20, (b1 * f01 + b0 * f11) + (a0 * f22 + a2 * f20)),
        (t1 * r00 - r01 * t0, (a1 * f00 + a0 * f01) + (b2 * f12 + b1 * f22)),
        (t1 * r10 - r11 * t0, (b2 * f02 + b0 * f22) + (a1 * f10 + a0 * f11)),
        (t1 * r20 - r21 * t0, (b1 * f02 + b0 * f12) + (a1 * f20 + a0 * f21)),
    ];
    axes.iter().position(|&(distance, reach)| distance.abs() > reach)
}

/// The bounds a light node is culled and chosen by: its matrix (`+0x40`; row 3 is its position, `+0x70`), its bounding
/// sphere (centre `+0x84`, radius `+0x90`) and its box (`+0x94`, `+0xA0`), both in the matrix's frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightBounds {
    pub matrix: [f32; 16],
    pub centre: [f32; 3],
    pub radius: f32,
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl LightBounds {
    fn oriented_box(&self) -> OrientedBox {
        OrientedBox { min: self.min, max: self.max, matrix: self.matrix }
    }
}

/// `D3DXVec3TransformCoord` (`0x96BC70`) as the light tests run it. For a `w` of zero or not finite the instruction
/// sequence gives NaN in every lane (an infinite or zero `rcpps` meets the Newton step), which is what is returned.
/// For a `w` other than 1 the estimate is `1 / w` ([`mercs2_core::d3dx::vec3_transform_coord`]).
fn light_transform(v: [f32; 3], m: &[f32; 16]) -> [f32; 3] {
    mercs2_core::d3dx::vec3_transform_coord(v, m, mercs2_core::d3dx::RCPPS_ONE_CAPTURE_CPU).unwrap_or([f32::NAN; 3])
}

/// The planes a light is culled against, from the view's record: six planes `[nx, ny, nz, d]` (normals at `+0xCC`,
/// distances at `+0xB4`) and the occluders (count at `+0x214`), each a pair of planes (normals at `+0x154 + 0x18 i` and
/// `+0x160 + 0x18 i`, distances at `+0x114 + 8 i`).
#[derive(Clone, Debug, PartialEq)]
pub struct CullView {
    pub planes: [[f32; 4]; 6],
    pub occluders: Vec<[[f32; 4]; 2]>,
}

/// `0x00858150` (edi = the view, eax = the matrix, stack = the sphere and the occluder mask): the sphere, its centre
/// put through the matrix and its radius scaled by the length of the matrix's first row, against the view's six planes:
/// 0 when it lies wholly outside one, 2 when it lies wholly inside all six, else 1. Unless the result is 0, bit `i` of
/// `mask` is cleared for each occluder `i` of which one plane has the sphere wholly outside.
pub fn view_sphere_test(view: &CullView, matrix: &[f32; 16], centre: [f32; 3], radius: f32, mask: &mut u32) -> u32 {
    let c = light_transform(centre, matrix);
    let scale = ((matrix[0] * matrix[0] + matrix[1] * matrix[1]) + matrix[2] * matrix[2]).sqrt();
    let reach = scale * radius;
    let distance = |p: &[f32; 4]| ((p[1] * c[1] + p[0] * c[0]) + p[2] * c[2]) + p[3];
    let mut inside = 0;
    for plane in &view.planes {
        let d = distance(plane);
        if -reach > d {
            return 0;
        }
        if d >= reach {
            inside += 1;
        }
    }
    for (i, pair) in view.occluders.iter().enumerate() {
        if pair.iter().any(|p| -reach > distance(p)) {
            *mask &= !1u32.wrapping_shl(i as u32);
        }
    }
    if inside == view.planes.len() { 2 } else { 1 }
}

/// `0x00857C00` for eight points (the view, the points, their count, the occluder mask): false when all eight lie
/// behind one of the view's six planes. Otherwise true, and bit `i` of `mask` is cleared for each occluder `i` of which
/// one plane has all eight behind it. The exe adds the three products in its own order: `(x + z) + y` for the view's
/// planes and an occluder's second plane, and for an occluder's first plane `(x + y) + z` except on points 1 and 5.
pub fn view_points_test(view: &CullView, points: &[[f32; 3]; 8], mask: &mut u32) -> bool {
    let xzy = |p: &[f32; 4], v: &[f32; 3]| ((v[0] * p[0] + v[2] * p[2]) + v[1] * p[1]) + p[3];
    let xyz = |p: &[f32; 4], v: &[f32; 3]| ((v[0] * p[0] + v[1] * p[1]) + v[2] * p[2]) + p[3];
    if view.planes.iter().any(|p| points.iter().all(|v| 0.0 > xzy(p, v))) {
        return false;
    }
    for (i, [first, second]) in view.occluders.iter().enumerate() {
        let first_behind =
            points.iter().enumerate().all(|(k, v)| 0.0 > if k % 4 == 1 { xzy(first, v) } else { xyz(first, v) });
        let second_behind = points.iter().all(|v| 0.0 > xzy(second, v));
        if first_behind || second_behind {
            *mask &= !1u32.wrapping_shl(i as u32);
        }
    }
    true
}

/// `0x00857A90` (esi = the matrix, eax = the box, stack = the view and the occluder mask): the box's eight corners, in
/// the exe's order, put through the matrix and tested by [`view_points_test`].
pub fn view_box_test(view: &CullView, matrix: &[f32; 16], min: [f32; 3], max: [f32; 3], mask: &mut u32) -> bool {
    let [lx, ly, lz] = min;
    let [hx, hy, hz] = max;
    let corners = [
        [lx, ly, lz],
        [lx, ly, hz],
        [lx, hy, hz],
        [lx, hy, lz],
        [hx, hy, lz],
        [hx, ly, lz],
        [hx, ly, hz],
        [hx, hy, hz],
    ];
    view_points_test(view, &corners.map(|v| light_transform(v, matrix)), mask)
}

/// What `0x004A6590` reads of one light of the manager's list before it lists it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ManagedLight {
    /// `[+0x10] & 1`: the light is left out.
    pub hidden: bool,
    /// `+0x1F0`.
    pub intensity: f32,
    pub bounds: LightBounds,
}

/// `0x004A6590` (`PgLightManager::UpVis`, stack = the manager): builds a view's visible list from the manager's list, in
/// the manager's order, as indexes. A light is left out when it is hidden, when its intensity is at most 0 (a NaN is
/// kept), when its sphere is outside the view, or when its sphere crosses the view's edge and its box is outside.
/// `update` is the node's per-view update (vtable slot `+0x40`), run on each listed light before it is appended. The
/// occluder mask the two tests write is read by nothing, so a light behind an occluder is listed.
pub fn list_visible_lights(lights: &[ManagedLight], view: &CullView, mut update: impl FnMut(usize)) -> Vec<usize> {
    let mut visible = Vec::new();
    for (i, light) in lights.iter().enumerate() {
        if light.hidden || 0.0 >= light.intensity {
            continue;
        }
        let b = &light.bounds;
        let mut mask = 0xFF;
        match view_sphere_test(view, &b.matrix, b.centre, b.radius, &mut mask) {
            0 => continue,
            2 => {}
            _ => {
                if !view_box_test(view, &b.matrix, b.min, b.max, &mut mask) {
                    continue;
                }
            }
        }
        update(i);
        visible.push(i);
    }
    visible
}

/// One light of the visible list as a draw's choice reads it: its bounds, the words [`pick_draw_lights`] reads and
/// writes, and the record the packet takes (the point record for type 2, the spot record for type 3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListedLight {
    pub bounds: LightBounds,
    pub candidate: DrawLightCandidate,
    /// `+0x210..+0x240` of a point node.
    pub point_record: [f32; 12],
    /// `+0x220..+0x260` of a spot node.
    pub spot_record: [f32; 16],
}

/// What a light choice is made for: the drawn thing's box and matrix (`0x004A66F0`), and for `0x004A68F0` also its
/// bounding sphere in its own frame (centre, radius).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawnBounds {
    pub oriented_box: OrientedBox,
    pub sphere: Option<([f32; 3], f32)>,
}

/// The ring of light packets: two buffers of [`DRAW_LIGHT_RING_ROWS`] rows at `0x01815FE0`, the buffer being filled
/// (`[0x00FF464C]`) and the next free row (`u16` at `0x00FF46D8`). A draw carries a row number; rows 0 and 1 hold the
/// packet with no light.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawLightRing {
    pub head: u16,
    pub buffer: u32,
    pub rows: [Vec<DrawLightPacket>; 2],
    /// The packet with no light, `None` until the first frame: the exe packs it from the placeholder nodes then and
    /// keeps it (at `+0x40` of the block `0x00853B70` returns).
    pub empty: Option<DrawLightPacket>,
}

impl Default for DrawLightRing {
    fn default() -> DrawLightRing {
        let buffer = || vec![DrawLightPacket::default(); DRAW_LIGHT_RING_ROWS as usize];
        DrawLightRing { head: 0, buffer: 0, rows: [buffer(), buffer()], empty: None }
    }
}

impl DrawLightRing {
    /// The part of `0x00853E00` that works on the light ring, once a frame: the other buffer becomes the one filled,
    /// its rows 0 and 1 get the packet with no light (packed from `placeholders` the first time and copied after), and
    /// the next free row is 2.
    pub fn begin_frame(&mut self, placeholders: &PlaceholderLights) {
        self.buffer = self.buffer.wrapping_sub(1) & 1;
        let empty = self
            .empty
            .get_or_insert_with(|| {
                DrawLightPacket::assemble([placeholders.point; 8], [placeholders.spot; 4], 0, 0)
            })
            .clone();
        let rows = &mut self.rows[self.buffer as usize];
        rows[0] = empty.clone();
        rows[1] = empty;
        self.head = 2;
    }

    /// `0x004A66F0` (`drawn.sphere` = `None`) and `0x004A68F0` (with the sphere) whole: chooses the lights of one draw
    /// from the view's visible list `lights` and returns the row the draw carries. Every light is queried and aged
    /// ([`pick_draw_lights`]); with a sphere, a light must reach it ([`light_reaches_sphere`], the sphere's centre put
    /// through the drawn matrix by `D3DXVec3TransformCoord`); the light's box must meet the drawn box
    /// ([`box_separating_axis`]). The chosen lights' records fill the first slots of the packet, the placeholders the
    /// rest, and the packet is written to the taken row of the buffer being filled. Row 1, which has no light, is the
    /// result when nothing is chosen or the ring is full ([`take_draw_light_row`]).
    ///
    /// For a model whose radius `+0x90` is above 10.0, `0x00472A50` chooses once per mesh group, and it does so (the
    /// call at `0x00472D08`) before it tests the group against the view (`0x00857A90` at `0x00472D84`): a culled
    /// group still takes its row. A smaller model gets one row for all its groups ([`object_light_row`]).
    pub fn choose(
        &mut self,
        lights: &mut [ListedLight],
        drawn: &DrawnBounds,
        frame: u32,
        queries_enabled: bool,
        answer: impl FnMut(u32) -> QueryAnswer,
        placeholders: &PlaceholderLights,
    ) -> u16 {
        let sphere = drawn.sphere.map(|(c, radius)| (light_transform(c, &drawn.oriented_box.matrix), radius));
        let mut candidates: Vec<DrawLightCandidate> = lights.iter().map(|l| l.candidate).collect();
        let pick = pick_draw_lights(
            &mut candidates,
            frame,
            queries_enabled,
            answer,
            |i| match sphere {
                Some((centre, radius)) => {
                    let b = &lights[i].bounds;
                    light_reaches_sphere([b.matrix[12], b.matrix[13], b.matrix[14]], b.radius, centre, radius)
                }
                None => true,
            },
            |i| box_separating_axis(&lights[i].bounds.oriented_box(), &drawn.oriented_box).is_none(),
        );
        for (light, candidate) in lights.iter_mut().zip(candidates) {
            light.candidate = candidate;
        }
        let (row, build) = take_draw_light_row(&pick, &mut self.head);
        if build {
            let mut points = [placeholders.point; 8];
            let mut spots = [placeholders.spot; 4];
            for (slot, &i) in points.iter_mut().zip(&pick.points) {
                *slot = lights[i].point_record;
            }
            for (slot, &i) in spots.iter_mut().zip(&pick.spots) {
                *slot = lights[i].spot_record;
            }
            self.rows[(self.buffer & 1) as usize][row as usize] =
                DrawLightPacket::assemble(points, spots, pick.points.len(), pick.spots.len());
        }
        row
    }
}

/// `0x005280B0` (reached from `0x00472A50` through `0x00477820`, for a model whose radius `+0x90` is not above 10.0):
/// the row of a whole object. `cached` is the object's word `+0x346`: when it is not zero it is the row and nothing is
/// chosen or queried; else `choose` (`0x004A68F0` with the object's sphere `+0x84`, matrix `+0x40` and box `+0x94`)
/// runs and its row, 1 included, is stored in the word. The word is zeroed by the object's constructor and by the reset
/// `0x00477080`, which `0x00474F70` calls when the word `+0x344` is not zero.
pub fn object_light_row(cached: &mut u16, choose: impl FnOnce() -> u16) -> u16 {
    if *cached == 0 {
        *cached = choose();
    }
    *cached
}

/// A point light node (vtable `0x00BACA38`), the fields `0x004A71B0` works on.
#[derive(Clone, Debug, PartialEq)]
pub struct PointLightNode {
    pub state: LightViewState,
    /// `+0x210..+0x240`: the per-view record. Words 0..3 are the position cached at the last update (the next update's
    /// distance is taken to it), word 3 is 1.0, 4..7 the colour times intensity times fade, 7 intensity times fade,
    /// 8 `-1 / (far - near)`, 9 the third range float, 10 `far / (far - near)`, 11 `1 / far`.
    pub record: [f32; 12],
}

/// The `-1.0` at `0x00DFDB5C` (every reference to it reads; the image holds `0xBF800000`).
const LIGHT_NEG_ONE: f32 = -1.0;

impl PointLightNode {
    /// `0x004A71B0`: the point light's per-view update. `camera` is the position of view `view` (the view table's
    /// floats at `+0xB20`, `[0xDFC2F8]`'s `u16` at `+0x2B92` choosing the view). Measures the distance to the cached
    /// position, derives the fade, and rewrites the record: the position, the colour and intensity scaled by the
    /// fade, and the range terms. Returns false, writing nothing, when `view` is outside the node's slots.
    pub fn update_view(&mut self, camera: [f32; 3], view: usize) -> bool {
        let previous = [self.record[0], self.record[1], self.record[2]];
        let Some(fade) = self.state.measure(camera, previous, view) else {
            return false;
        };
        self.write_record(fade);
        self.state.store_fade(fade, view);
        true
    }

    /// The record the update and the constructor `0x004A6F30` (`0x4A6FB6..0x4A70CA`, with a fade of 0) both write.
    fn write_record(&mut self, fade: f32) {
        let s = &self.state;
        let reciprocal = 1.0f32 / (s.range_far - s.range_near);
        let r = &mut self.record;
        r[0] = s.position[0];
        r[1] = s.position[1];
        r[2] = s.position[2];
        r[3] = 1.0;
        r[4] = s.colour[0] * s.intensity * fade;
        r[5] = s.colour[1] * s.intensity * fade;
        r[6] = s.colour[2] * s.intensity * fade;
        r[7] = s.intensity * fade;
        r[8] = reciprocal * LIGHT_NEG_ONE;
        r[9] = s.range_third;
        r[10] = reciprocal * s.range_far;
        r[11] = 1.0 / s.range_far;
    }
}

/// A spot light node (vtable `0x00BACA80`), the fields `0x004A7770` works on.
#[derive(Clone, Debug, PartialEq)]
pub struct SpotLightNode {
    pub state: LightViewState,
    /// `+0x60..+0x6C`: the spot's axis.
    pub axis: [f32; 3],
    /// `+0x20C`: the inner cone angle.
    pub cone_inner: f32,
    /// `+0x210`: the outer cone angle.
    pub cone_outer: f32,
    /// `+0x220..+0x260`: the per-view record. Words 0..3 the cached position (the next distance is to it), 3 the cosine
    /// of half the outer angle, 4..7 the axis, 7 the cosine of half the inner angle, 8..11 the colour times intensity
    /// times fade, 11 intensity times fade, 12 `+0x200`, 13 `+0x208`, 14 `+0x204`, 15 `1 / (cos inner - cos outer)`.
    pub record: [f32; 16],
}

/// A cone angle's half, the float product by 0.5 (`0x00BBB99C`) then msvcr80's `cos` in double rounded to a float
/// (`0x4A7889..0x4A789D`).
fn half_angle_cos(angle: f32) -> f32 {
    ((angle * 0.5f32) as f64).cos() as f32
}

impl SpotLightNode {
    /// `0x004A7770`: the spot light's per-view update, as [`PointLightNode::update_view`] with the cone: the inner angle is
    /// limited to `0..=outer` (a NaN passing), both give the cosine of their half, and the record holds the axis, the
    /// two cosines and `1 / (cos inner - cos outer)`. The cosine is the host's `f64::cos`, not msvcr80's.
    pub fn update_view(&mut self, camera: [f32; 3], view: usize) -> bool {
        let previous = [self.record[0], self.record[1], self.record[2]];
        let Some(fade) = self.state.measure(camera, previous, view) else {
            return false;
        };
        self.write_record(fade);
        self.state.store_fade(fade, view);
        true
    }

    /// The record the update and the constructor `0x004A73F0` (`0x4A7491..0x4A764B`, with a fade of 0) both write.
    fn write_record(&mut self, fade: f32) {
        let inner = if 0.0 > self.cone_inner {
            0.0
        } else if self.cone_outer < self.cone_inner {
            self.cone_outer
        } else {
            self.cone_inner
        };
        let cos_outer = half_angle_cos(self.cone_outer);
        let cos_inner = half_angle_cos(inner);
        let s = &self.state;
        let r = &mut self.record;
        r[0] = s.position[0];
        r[1] = s.position[1];
        r[2] = s.position[2];
        r[3] = cos_outer;
        r[4] = self.axis[0];
        r[5] = self.axis[1];
        r[6] = self.axis[2];
        r[7] = cos_inner;
        r[8] = s.colour[0] * s.intensity * fade;
        r[9] = s.colour[1] * s.intensity * fade;
        r[10] = s.colour[2] * s.intensity * fade;
        r[11] = s.intensity * fade;
        r[12] = s.range_near;
        r[13] = s.range_third;
        r[14] = s.range_far;
        r[15] = 1.0 / (cos_inner - cos_outer);
    }
}

/// `[0x00B97EEC]` 0.01: the least far range a light node takes (`0x004A7120`, `0x0066D69B`, `0x004A8187`).
const LIGHT_LEAST_RANGE: f32 = f32::from_bits(0x3C23_D70A);
/// `[0x00BEAB0C]` 1e-6: the least exponent of a spot (`0x0066D6C6`).
const LIGHT_LEAST_EXPONENT: f32 = f32::from_bits(0x3586_37BD);
/// `[0x00B9285C]` pi: the widest outer cone angle (`0x0066D6EC`, `0x004A81B3`).
const LIGHT_WIDEST_CONE: f32 = std::f32::consts::PI;
/// `[0x00BEB4A4]` and `[0x00BEB4A0]`: the spot constructor's inner and outer cone angles.
const SPOT_DEFAULT_CONE_INNER: f32 = f32::from_bits(0x3F06_0A96);
const SPOT_DEFAULT_CONE_OUTER: f32 = f32::from_bits(0x3F49_0FD8);
/// `[0x00B984AC]` 50.0 and `[0x00B9C174]` 10.0: the fade window of the base constructor `0x0046E3F0`.
const LIGHT_DEFAULT_FADE_START: f32 = 50.0;
const LIGHT_DEFAULT_FADE_SPAN: f32 = 10.0;

/// `comiss v, least; ja` then keep `v`, else `least` (a NaN gives `least`).
fn at_least(v: f32, least: f32) -> f32 {
    if v > least { v } else { least }
}

/// An angle held to `0..=widest` as `0x0066D6E7` and `0x004A81A9` do it: below 0 is 0, above `widest` is `widest`, a
/// NaN and `-0.0` pass.
fn held_angle(angle: f32, widest: f32) -> f32 {
    if 0.0 > angle {
        0.0
    } else if angle > widest {
        widest
    } else {
        angle
    }
}

/// Which class a light node is: its type word `+0x1E0` is 2 for a point, 3 for a spot.
#[derive(Clone, Debug, PartialEq)]
pub enum LightShape {
    Point(PointLightNode),
    Spot(SpotLightNode),
}

/// `[node + 0x80]` 1.0: the scale of a light node's matrix (`0x0046FA10` writes `[0x00B9B664]` there).
const LIGHT_NODE_SCALE: f32 = 1.0;

/// `[0x00BEAA74]` 0.9999: the view-1 fade above which `0x00466A00` makes a light's fade window again.
const LIGHT_FULL_FADE: f32 = f32::from_bits(0x3F7F_F972);

/// The matrix `0x00473FD0` (`0x473FEE..0x474069`) writes to a node's `+0x40` from a transform record and the node's
/// scale `+0x80`: `D3DXMatrixScaling(scale, scale, scale)` times the rotation of the normalised quaternion with the
/// position as row 3 and 1.0 at `[15]` (`D3DXQuaternionNormalize`, `D3DXMatrixRotationQuaternion`,
/// `D3DXMatrixMultiply`). Rows 0 to 2 are the images of local +x, +y and +z.
pub fn light_node_matrix(position: [f32; 3], quat: [f32; 4], scale: f32) -> [f32; 16] {
    use mercs2_core::d3dx::{matrix_multiply, matrix_rotation_quaternion, matrix_scaling, quaternion_normalize};
    let r = matrix_rotation_quaternion(quaternion_normalize(quat));
    let [x, y, z] = position;
    let placed = [
        r[0][0], r[0][1], r[0][2], 0.0, r[1][0], r[1][1], r[1][2], 0.0, r[2][0], r[2][1], r[2][2], 0.0, x, y, z, 1.0,
    ];
    matrix_multiply(&matrix_scaling(scale, scale, scale), &placed)
}

/// A lamp's light node: the point or spot fields the view update works on, the bounds it is culled and chosen by, and
/// the words its registration writes. The constructors leave the node at the origin with the identity matrix
/// (`0x0046FA10`); [`LightNode::place`] sets the matrix, and with it the node's position (matrix row 3,
/// `state.position`) and a spot's axis (matrix row 2: the spot shines along the entity's local +z), from the entity's
/// transform record.
#[derive(Clone, Debug, PartialEq)]
pub struct LightNode {
    pub shape: LightShape,
    pub bounds: LightBounds,
    /// `+0x10`: bit 0 hidden, bit 1 listed by the registration, bit 7 the smooth fade. The constructors set `0x82`.
    pub flags: u16,
    /// `+0x12`: `+0x10` as the last registration saw it.
    pub flags_before: u16,
    /// `+0x14`: the registration's word (bits `0x10` and `0x20`).
    pub visit_flags: u16,
    /// `+0x30`: `[scene + 0xC]` of the scene the node last registered with.
    pub scene_stamp: u32,
    /// `+0x1C0`: the query slot the light choice reads.
    pub query_slot: u16,
    /// `+0x1C2`: the query slot the registration clears.
    pub query_write_slot: u16,
    /// `+0x1C4..+0x1D0`: the occlusion query indexes, `0xFFFF` for none.
    pub queries: [u32; 3],
    /// `+0x1D0`: the frame the light last counted as visible.
    pub last_visible_frame: u32,
}

impl LightNode {
    /// The part both constructors share: the base constructor `0x0046E3F0` and the class constructor's common writes.
    fn constructed(colour: [f32; 3], intensity: f32) -> (LightViewState, LightBounds) {
        let state = LightViewState {
            fade_clamp: true,
            changed_views: 0,
            // Not written by the constructors: the view update writes a view's distance.
            distance: [0.0; LIGHT_VIEW_SLOTS],
            fade: [0.0; LIGHT_VIEW_SLOTS],
            fade_start: LIGHT_DEFAULT_FADE_START,
            fade_span: LIGHT_DEFAULT_FADE_SPAN,
            colour,
            intensity,
            range_near: 0.0,
            range_far: 1.0,
            range_third: 1.0,
            position: [0.0; 3],
        };
        let bounds = LightBounds {
            matrix: mercs2_core::d3dx::IDENTITY,
            centre: [0.0; 3],
            radius: 0.0,
            min: [0.0; 3],
            max: [0.0; 3],
        };
        (state, bounds)
    }

    fn registered_as_new(shape: LightShape, bounds: LightBounds) -> LightNode {
        LightNode {
            shape,
            bounds,
            flags: 0x82,
            flags_before: 0,
            visit_flags: 0,
            scene_stamp: 0,
            query_slot: 1,
            query_write_slot: 0,
            queries: [0xFFFF; 3],
            last_visible_frame: 0,
        }
    }

    /// `0x004A6F30` (eax = the node, edi = the colour, stack = the intensity): a point light node, ranges 0 to 1,
    /// its record packed with a fade of 0. The error is `light_sphere`'s, which a point light does not give.
    pub fn point(colour: [f32; 3], intensity: f32) -> Result<LightNode, String> {
        let (state, bounds) = LightNode::constructed(colour, intensity);
        let shape = LightShape::Point(PointLightNode { state, record: [0.0; 12] });
        let mut node = LightNode::registered_as_new(shape, bounds);
        node.set_point_bounds(1.0)?;
        if let LightShape::Point(point) = &mut node.shape {
            point.write_record(0.0);
        }
        Ok(node)
    }

    /// `0x004A73F0` (as [`LightNode::point`]): a spot light node with the default cone angles, its axis the identity
    /// matrix's third row.
    pub fn spot(colour: [f32; 3], intensity: f32) -> LightNode {
        let (state, bounds) = LightNode::constructed(colour, intensity);
        let shape = LightShape::Spot(SpotLightNode {
            state,
            axis: [bounds.matrix[8], bounds.matrix[9], bounds.matrix[10]],
            cone_inner: SPOT_DEFAULT_CONE_INNER,
            cone_outer: SPOT_DEFAULT_CONE_OUTER,
            record: [0.0; 16],
        });
        let mut node = LightNode::registered_as_new(shape, bounds);
        node.set_spot_bounds();
        if let LightShape::Spot(spot) = &mut node.shape {
            spot.write_record(0.0);
        }
        node
    }

    /// The fields both classes' view updates share.
    pub fn state(&self) -> &LightViewState {
        match &self.shape {
            LightShape::Point(p) => &p.state,
            LightShape::Spot(s) => &s.state,
        }
    }

    fn state_mut(&mut self) -> &mut LightViewState {
        match &mut self.shape {
            LightShape::Point(p) => &mut p.state,
            LightShape::Spot(s) => &mut s.state,
        }
    }

    /// `0x004A7120` (eax = the node, xmm0 = the range): the far range (`+0x204`, at least 0.01), the sphere
    /// ([`mercs2_formats::render_node::light_sphere`]'s for a point) and the box `-r..=r`.
    pub fn set_point_bounds(&mut self, range: f32) -> Result<(), String> {
        let mut light = LightObject { light_type: LightObject::TYPE_POINT, color: [0.0; 3], params: [0.0; 9] };
        light.params[2] = range;
        let (centre, radius) = light_sphere(&light, LightScales::default())?;
        self.state_mut().range_far = radius;
        self.bounds.centre = centre;
        self.bounds.radius = radius;
        // `-0.0 - r` (`[0x00BEAA2C]`).
        self.bounds.min = [neg_zero_minus(radius); 3];
        self.bounds.max = [radius; 3];
        Ok(())
    }

    /// `0x004A7660` (esi = the node): a spot's sphere and box from its far range `+0x204` and outer angle `+0x210`,
    /// the box round the cone along local +z. `w` is the far range times `tan` of half the angle (`[0x00BBB99C]`;
    /// msvcr80's `tan` in double, here the host's). The radius is `sqrt((far² + w²) + w²)` in SSE singles
    /// (`0x4A76A0..0x4A76D9`); [`mercs2_formats::render_node::light_sphere`] sums in `f64` and differs in the last
    /// bit on some spots. A point node has no cone and is left alone.
    pub fn set_spot_bounds(&mut self) {
        let LightShape::Spot(spot) = &self.shape else {
            return;
        };
        let far = spot.state.range_far;
        let w = far * (f64::from(spot.cone_outer * 0.5f32).tan() as f32);
        self.bounds.centre = [0.0; 3];
        self.bounds.radius = ((far * far + w * w) + w * w).sqrt();
        self.bounds.min = [neg_zero_minus(w), neg_zero_minus(w), 0.0];
        // `(far · 0.5) · [0x00B92874]` (2.0).
        self.bounds.max = [w, w, (far * 0.5f32) * 2.0];
    }

    /// `0x0066D630` (the `LightObject` listener's complete), from the row to the node: type 2 makes a point, type 3 a
    /// spot; near = `params[1]`, far = `params[2]` (at least 0.01); a point's exponent is 1.0 (`[0x00B9B664]`), a
    /// spot's `params[3]` (at least 1e-6), its full inner angle `params[4]` and its full outer angle `params[5]` held
    /// to 0..pi. The camera fade comes from `wake` (what `FUN_00665DC0` gives the entity) and the node's radius
    /// ([`crate::render_state::fade_range`]), and views 0 to 3 are marked changed. The record stays the
    /// constructor's: the first view update measures from the origin. Any other type has no node (the exe reads
    /// through a null pointer).
    pub fn from_light_object(light: &LightObject, wake: f32) -> Result<LightNode, String> {
        let p = &light.params;
        let mut node = match light.light_type {
            LightObject::TYPE_POINT => {
                let mut node = LightNode::point(light.color, p[0])?;
                node.set_point_bounds(p[2])?;
                let state = node.state_mut();
                state.range_near = p[1];
                state.range_third = 1.0;
                node
            }
            LightObject::TYPE_SPOT => {
                let mut node = LightNode::spot(light.color, p[0]);
                node.state_mut().range_far = at_least(p[2], LIGHT_LEAST_RANGE);
                node.set_spot_bounds();
                if let LightShape::Spot(spot) = &mut node.shape {
                    spot.state.range_near = p[1];
                    spot.state.range_third = at_least(p[3], LIGHT_LEAST_EXPONENT);
                    spot.cone_inner = p[4];
                    spot.cone_outer = held_angle(p[5], LIGHT_WIDEST_CONE);
                }
                node.set_spot_bounds();
                node
            }
            t => return Err(format!("LightObject type {t} has no light node")),
        };
        let (start, span) = crate::render_state::fade_range(wake, node.bounds.radius);
        let state = node.state_mut();
        state.changed_views |= 0xF;
        state.fade_start = start;
        state.fade_span = span;
        Ok(node)
    }

    /// `0x004A80D0` after `0x004A7F40` gave `scales` (range, cone, intensity: what
    /// [`crate::light_animation::LightAnimation::scales`] returns): the scales are written into the row
    /// (`params[7]`, `params[8]`, `params[6]`) and applied to the node. Intensity = `params[0]` × its scale; near and
    /// far = `params[1]`, `params[2]` × the range scale, far at least 0.01; a spot's outer angle is `params[5]` × the
    /// cone scale held to 0..pi and its inner angle the same product held to 0..outer (`0x4A81DF..0x4A8214`;
    /// `params[4]` is not read). The fade window and the record are left.
    pub fn animate(&mut self, row: &mut LightObject, scales: [f32; 3]) -> Result<(), String> {
        let [range, cone, intensity] = scales;
        row.params[7] = range;
        row.params[8] = cone;
        row.params[6] = intensity;
        let p = row.params;
        self.state_mut().intensity = p[0] * intensity;
        self.state_mut().range_near = p[1] * range;
        if matches!(self.shape, LightShape::Point(_)) {
            return self.set_point_bounds(p[2] * range);
        }
        self.state_mut().range_far = at_least(p[2] * range, LIGHT_LEAST_RANGE);
        self.set_spot_bounds();
        if let LightShape::Spot(spot) = &mut self.shape {
            spot.cone_outer = held_angle(cone * p[5], LIGHT_WIDEST_CONE);
        }
        self.set_spot_bounds();
        if let LightShape::Spot(spot) = &mut self.shape {
            spot.cone_inner = held_angle(cone * p[5], spot.cone_outer);
        }
        Ok(())
    }

    /// `0x004A70E0` (ecx = the node, stack = the scene) as far as the light list goes, with its callee `0x0046E500`:
    /// the query ring steps on and its new write slot is cleared; on the first registration with a scene (`stamp`,
    /// `[scene + 0xC]`, differs from `+0x30`) a node with flag bit 1 is put in the list `list` under `handle` (vtable
    /// slot `+0x2C` = `0x004A5D50` → [`LightList::readd`]); the changed-view mask is cleared. Returns what `readd`
    /// returned, true when it was not called. Not done: the posted node's 16-byte entry and pointer
    /// (`0x00E8C220`, `0x00E8B280`, indexed by `[0x011759C8]`), the count `[0x011759BC]`, and the branch for flag bit 4,
    /// which the light constructors leave clear. What the posted job does is [`LightNode::register_record`]'s.
    pub fn register(
        &mut self,
        stamp: u32,
        handle: u32,
        list: &mut LightList,
        slots: &mut std::collections::BTreeMap<u32, i32>,
    ) -> bool {
        self.flags_before = self.flags;
        self.query_slot = ((u32::from(self.query_slot) + 1) % 3) as u16;
        self.query_write_slot = ((u32::from(self.query_write_slot) + 1) % 3) as u16;
        self.queries[usize::from(self.query_write_slot)] = 0xFFFF;
        self.visit_flags &= !0x10;
        let mut listed = true;
        if stamp != self.scene_stamp {
            self.scene_stamp = stamp;
            if self.flags & 2 != 0 {
                listed = list.readd(handle, slots);
            }
            self.visit_flags |= 0x30;
        }
        self.visit_flags |= 0x20;
        self.state_mut().changed_views = 0;
        listed
    }

    /// `0x00473FD0` (vtable slot `+0x24`, ecx = the node) as far as it writes a light node: the matrix
    /// ([`light_node_matrix`] with the node's scale), and from it both copies the port holds, `state.position`
    /// (`+0x70`, row 3) and a spot's `axis` (`+0x60`, row 2). The box in `+0x94`/`+0xA0` and the sphere are read, not
    /// written. The exe also clears two halfwords of the job's output row, which the port has no job for.
    pub fn place(&mut self, position: [f32; 3], quat: [f32; 4]) {
        let m = light_node_matrix(position, quat, LIGHT_NODE_SCALE);
        self.bounds.matrix = m;
        self.state_mut().position = [m[12], m[13], m[14]];
        if let LightShape::Spot(spot) = &mut self.shape {
            spot.axis = [m[8], m[9], m[10]];
        }
    }

    /// The registration with the job it posts: [`LightNode::register`] with the record's change counter (`+0x0C`), then,
    /// when that counter differed from `+0x30` (the posted entry's byte 4, `0x46E566`), [`LightNode::place`] from the
    /// record's position and quaternion. The exe posts job type 15 to ring `0x00FF4650` (`0x0046E850`), whose handler
    /// `0x0046A320` calls vtable slot `+0x24`; the port calls it here. A record whose counter has not changed leaves
    /// the node where it is. Returns what `register` returned.
    pub fn register_record(
        &mut self,
        record: &mercs2_core::RuntimeSceneObject,
        handle: u32,
        list: &mut LightList,
        slots: &mut std::collections::BTreeMap<u32, i32>,
    ) -> bool {
        let moved = record.stamp != self.scene_stamp;
        let listed = self.register(record.stamp, handle, list, slots);
        if moved {
            self.place(record.pos, record.quat);
        }
        listed
    }

    /// What the walk `0x00466A00` does with a light node before it registers it: visit flag bit 3 is cleared; when the
    /// changed-view mask still holds view 1 and flag bit 13 of the last registration is clear, the exe calls
    /// `0x0050F730(key, drawn)` ([`crate::render_state::TinyRegistry::set_drawn`]) with `drawn` true unless view 1's
    /// fade is above 0.9999, and when it is above, makes the fade window again from the record's whole wake radius
    /// (`wake_word`, `+0x22`, times `grid_scale`, `[0x0179C7E8]`) and marks views 0 to 3 changed
    /// (`0x466AC7..0x466B03`). Returns that `drawn` argument, `None` when there is no call. Not done: the record's `+0x20`
    /// bit 0 and `+0x24..+0x30` (copied from the node under visit flag bit 3) and the byte `+0x59` of the key's
    /// `0x017BF838` component.
    pub fn walk_update(&mut self, wake_word: u16, grid_scale: f32) -> Option<bool> {
        self.visit_flags &= !0x8;
        if self.state().changed_views & 2 == 0 || self.flags_before & 0x2000 != 0 {
            return None;
        }
        // `comiss; ja`: a NaN fade is not above.
        let shown = self.state().fade[1] > LIGHT_FULL_FADE;
        if shown {
            let wake = crate::render_state::wake_radius(wake_word, grid_scale);
            let (start, span) = crate::render_state::fade_range(wake, self.bounds.radius);
            let state = self.state_mut();
            state.changed_views |= 0xF;
            state.fade_start = start;
            state.fade_span = span;
        }
        Some(!shown)
    }

    /// One record's turn of the per-frame walk `0x00466A00` (called by `0x00466B80` for every RuntimeSceneObject record
    /// with a render object): [`LightNode::walk_update`], then [`LightNode::register_record`]. A lamp follows its object
    /// through this: every write to the record raises its counter, and the next walk places the node again. Returns what
    /// `register_record` returned and `walk_update`'s `drawn`, which the caller gives to
    /// [`crate::render_state::TinyRegistry::set_drawn`] under the record's key.
    pub fn visit(
        &mut self,
        record: &mercs2_core::RuntimeSceneObject,
        grid_scale: f32,
        handle: u32,
        list: &mut LightList,
        slots: &mut std::collections::BTreeMap<u32, i32>,
    ) -> (bool, Option<bool>) {
        let drawn = self.walk_update(record.wake_radius, grid_scale);
        (self.register_record(record, handle, list, slots), drawn)
    }
}

/// One dynamic SPOT light — the `_sl` / `_pl_sl` per-pixel light class (`LightObject` type field ≠
/// point). Complements [`crate::render::GpuLight`] (the omni point set) without changing that shared
/// 32 B point record: spot lights carry the extra cone axis + angles the `_sl` shader path needs, and
/// live in their own group-3 uniform (`scene`-owned). 64 B, `std140`-friendly (4 × `vec4`).
///
/// Harvested from `LightObject` COMPs the same way point lights are (`FUN_006622e0`, stride 0x34 =
/// int type + rgb + 9 floats — intensity/range/atten/**cone angles**). The exe selects the `_sl`
/// light class for these through the `DAT_00dfc345` ShaderLevel gate (see [`Scene::set_shader_level_gate`]).
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SpotLightGpu {
    /// `xyz` = world position, `w` = range (metres; ≤0 disables).
    pub pos_range: [f32; 4],
    /// `rgb` = linear color, `w` = intensity scalar.
    pub color_intensity: [f32; 4],
    /// `xyz` = normalized cone axis (direction the spot points), `w` = `cos(outer half-angle)`.
    pub dir_cos: [f32; 4],
    /// `x` = `cos(inner half-angle)` (smooth cone edge), `y` = casts-shadow flag (reserved), `zw` reserved.
    pub params: [f32; 4],
}

impl SpotLightGpu {
    /// Build a spot light from position, direction, color/intensity, range and cone half-angles (rad).
    pub fn new(
        pos: [f32; 3],
        dir: [f32; 3],
        color: [f32; 3],
        intensity: f32,
        range: f32,
        inner_half_angle: f32,
        outer_half_angle: f32,
    ) -> Self {
        let d = glam::Vec3::from(dir).normalize_or_zero();
        SpotLightGpu {
            pos_range: [pos[0], pos[1], pos[2], range],
            color_intensity: [color[0], color[1], color[2], intensity],
            dir_cos: [d.x, d.y, d.z, outer_half_angle.cos()],
            params: [inner_half_angle.cos(), 0.0, 0.0, 0.0],
        }
    }
}

/// How a [`LightAnim`] tween drives its target light over time — the engine realization of the exe's
/// `Rt{Light,Color,Alpha}Animation` descriptors, ticked by the master update `FUN_00675e50`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightAnimMode {
    /// Smooth sinusoidal intensity pulse (`RtLightAnimation` / `RtAlphaAnimation`).
    Pulse,
    /// Noisy per-frame flicker (torch/fire), value-noise on the base intensity.
    Flicker,
}

/// A runtime light tween applied each frame before the light set is uploaded — the engine analog of
/// the exe's `Rt{Light,Color,Scale,Alpha}Animation` runtime-type descriptors (`FUN_00646b60` &
/// siblings) driven by the master light-update pass `FUN_00675e50`. Data-driven: authored per light.
///
/// NOTE (confirm-live): the retail `LightObject`/`LightAnimation` COMP stream carries these tween
/// descriptors, but our world harvest (`placement::light_inventory`) does not yet decode the animation
/// sub-records, so on retail data this set is empty unless a caller supplies it. The tween MATH here
/// (pulse/flicker) is an engine approximation until the descriptor keys are read live — see DEFERRED.md.
#[derive(Clone, Copy, Debug)]
pub struct LightAnim {
    /// Index into the point-light set ([`Scene::set_lights`]); out-of-range indices are ignored.
    pub light_index: usize,
    /// Steady-state intensity the tween modulates around.
    pub base_intensity: f32,
    /// Tween rate (Hz).
    pub freq_hz: f32,
    /// Fractional amplitude (0..1): peak deviation from `base_intensity`.
    pub amp: f32,
    /// Tween shape.
    pub mode: LightAnimMode,
}

/// A pending blob / contact shadow (`FUN_00853710` analog): a dark disc in the world XZ plane centred
/// at `pos` (the caster's ground/feet point), `radius` metres wide, `darkness` 0..1 = the `ShadowK`
/// darkness constant. Emitted for casters the cascade atlas doesn't cover.
#[derive(Clone, Copy, Debug)]
pub struct BlobInstance {
    pub pos: [f32; 3],
    pub radius: f32,
    pub darkness: f32,
}

/// One vertex of a blob quad (world XZ plane): world position + centred UV (-1..1) for the radial
/// falloff + the blob's darkness (`ShadowK`). Blob quads are CPU-generated into `blob_vbuf` each frame.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BlobVertex {
    pos: [f32; 3],
    uv: [f32; 2],
    darkness: f32,
}

/// CPU-side per-model data the animation system needs (read-only after load, shared via `Rc`).
pub struct ModelAnim {
    pub rig: Vec<mesh::BoneRig>,
    /// Clips keyed by name hash; `AnimState.clip` selects one (0 / unknown falls back to any).
    pub clips: HashMap<u32, ClipAnim>,
}

/// The CPU asset store: model-hash -> the animation inputs for that model.
#[derive(Default)]
pub struct AssetStore {
    pub models: HashMap<u32, ModelAnim>,
}

/// Fixed-timestep clip playback + Havok crossfade over an [`AssetStore`]: for every entity carrying
/// `(AnimState, SkinPalette, ModelRef)` that is playing, advance its clip time (and the fading-out
/// `prev_clip` while `blend < 1`), sample + blend the pose via the shared `pose::` Havok math, and
/// write the [`SkinPalette`]. `blend_sec` is the crossfade duration on clip switches. Relocated from
/// `mercs2_game::world::animate_world` — the game entities use `mercs2_core::AnimState` + this store,
/// so the loop lives next to the store/`ModelAnim`/`pose` it drives.
pub fn animate_assetstore(
    world: &mut mercs2_core::World,
    store: &AssetStore,
    dt: f32,
    blend_sec: f32,
) {
    use mercs2_core::{AnimState, ModelRef, SkinPalette};
    for (state, palette, mref, controller, gunner) in world
        .query::<(&mut AnimState, &mut SkinPalette, &ModelRef, Option<&crate::spawn::HumanAnimationControllerNEW>, Option<&mut crate::riding::GunnerAim>)>()
        .iter()
    {
        // A seated gunner is posed by the gunner tree ([`crate::riding::gunner_palette`]).
        if let Some(g) = gunner {
            if let Some(ma) = store.models.get(&mref.model) {
                if let Some(idle) = ma.clips.get(&g.clips[3]) {
                    g.idle_time = (g.idle_time + dt) % idle.clip.duration.max(1e-3);
                }
                match crate::riding::gunner_palette(ma, g) {
                    Ok(p) => {
                        palette.mats = p;
                        continue;
                    }
                    Err(e) => eprintln!("[riding] LOG: the gunner tree is not posed, the clip plays: {e}"),
                }
            }
        }
        // A human on a civilian or a soldier node is posed by its controller alone (`spawn::update_human_controllers`), as in
        // `StreamingWorld::animate`: a clip written here would show on every frame the controller gives no pose.
        if controller.is_some_and(|c| c.civ || matches!(c.node, Some(crate::spawn::StanceNode::Soldier(_)))) {
            continue;
        }
        if !state.playing {
            continue;
        }
        let Some(ma) = store.models.get(&mref.model) else { continue };
        let Some(ca) = ma.clips.get(&state.clip).or_else(|| ma.clips.values().next()) else { continue };
        let dur = ca.clip.duration.max(1e-3);
        state.time = (state.time + dt * state.speed) % dur;
        if state.blend < 1.0 {
            if let Some(cp) = ma.clips.get(&state.prev_clip) {
                let pdur = cp.clip.duration.max(1e-3);
                state.prev_time = (state.prev_time + dt * state.speed) % pdur;
                state.blend = (state.blend + dt / blend_sec).min(1.0);
                let sa = cp.clip.sample_local(state.prev_time);
                let sb = ca.clip.sample_local(state.time);
                palette.mats = crate::pose::havok_palette_blend_in_place(
                    &ma.rig,
                    &sa, &cp.track_to_hier, cp.num_transform_tracks,
                    &sb, &ca.track_to_hier, ca.num_transform_tracks,
                    state.blend,
                );
                continue;
            }
            state.blend = 1.0;
        }
        let sample = ca.clip.sample_local(state.time);
        palette.mats =
            crate::pose::havok_palette_in_place(&ma.rig, &sample, &ca.track_to_hier, ca.num_transform_tracks);
    }
}

/// GPU-side per-model resources (geometry + materials). Built once per distinct model.
/// One draw group, plus the two SEGM fields the engine's draw gate tests against the OBJECT's
/// render state: the LOD-rung membership mask and the HIER node (signed; `< 0` = no node).
/// See `crate::render_state`.
#[derive(Clone, Copy, Debug)]
struct DrawCall {
    index_start: u32,
    index_count: u32,
    bind: usize,
    lod_mask: u8,
    node: i16,
    /// A blended material's blend state and cull mode; `None` draws in the opaque pass.
    blend: Option<BlendKey>,
    /// Whether the draw casts ([`casts_shadow`]).
    casts: bool,
}

/// Whether a draw casts a shadow: its material's runtime flag `0x100` (`0x478E4F`, `0x47A97F`; on disk
/// `0x080`). A draw with no model material (terrain, an import) casts, as the terrain's own shadow
/// submitters test no flag (`0x4A8CB0`, `0x4AAE60`).
fn casts_shadow(d: &mesh::DrawGroup) -> bool {
    d.ground.is_some() || d.shader_key == 0 || mercs2_formats::texture::runtime_material_flags(d.material_flags) & 0x100 != 0
}

/// The index ranges an entity's model casts in the shadow pass: each draw call that casts, is not `skipped`, and whose
/// segment the entity's render state shows (the node-enable table and the rung; `rung` is the one the shadow driver
/// takes for an object with detail levels, `1 << [+0x354]`, where a cross-fade shows two). A model with no draw calls
/// casts its whole index buffer. Ranges that meet are one draw.
fn shadow_index_ranges(
    draw_calls: &[DrawCall],
    nindices: u32,
    state: Option<&crate::render_state::RenderState>,
    rung: Option<u8>,
    skipped: &dyn Fn(usize) -> bool,
) -> Vec<std::ops::Range<u32>> {
    if draw_calls.is_empty() {
        return std::iter::once(0..nindices).collect();
    }
    let mut ranges: Vec<std::ops::Range<u32>> = Vec::new();
    for (i, dc) in draw_calls.iter().enumerate() {
        let shown = dc.casts
            && !skipped(i)
            && rung.is_none_or(|r| r & dc.lod_mask != 0)
            && state.is_none_or(|rs| rs.segment_visible(dc.lod_mask, dc.node));
        if !shown {
            continue;
        }
        let end = dc.index_start + dc.index_count;
        match ranges.last_mut() {
            Some(last) if last.end == dc.index_start => last.end = end,
            _ => ranges.push(dc.index_start..end),
        }
    }
    ranges
}

/// Which draws [`Scene::draw_geometry`] records: the opaque ones (colour packet classes 5 and 6), and those of class 8, the
/// blended materials, the fading rows and the ribbons.
#[derive(Clone, Copy)]
struct Layers {
    solid: bool,
    blended: bool,
}

/// What a blended draw's pipeline is built from: the material's D3D blend state and its cull mode
/// (`render::material_cull`).
type BlendKey = (mercs2_formats::texture::MaterialBlend, Option<wgpu::Face>);

/// A ground cover pipeline: a blended draw's blend (`None` writes solid), and its cull.
type ScrubPipelineKey = (Option<mercs2_formats::texture::MaterialBlend>, Option<wgpu::Face>);

/// One mesh of an uploaded ground cover pack.
struct ScrubMeshGpu {
    depths: mesh::ScrubDepths,
    /// Into its model's `tex_binds`.
    bind: usize,
    indices: std::ops::Range<u32>,
    cull: Option<wgpu::Face>,
    /// How it blends past its fade start; `None` for a cutout.
    blend: Option<mercs2_formats::texture::MaterialBlend>,
}

/// An uploaded ground cover pack. Its geometry and bind groups are the model of the same hash.
struct ScrubPack {
    /// `None` for a pack with nothing in it.
    instances: Option<wgpu::Buffer>,
    meshes: Vec<ScrubMeshGpu>,
    patches: Vec<mesh::ScrubPatch>,
    /// Entities placing it.
    placed: u32,
}

/// A pack placed by a `ScrubObject` entity at its cell's position.
struct PlacedScrub {
    hash: u32,
    pos: glam::Vec3,
    buffer: wgpu::Buffer,
    bind: wgpu::BindGroup,
}

/// One range of instances the frame draws.
struct ScrubFrameDraw {
    key: (WorldScope, u32),
    range: mesh::ScrubRange,
    blended: bool,
}

/// How `FUN_004a5830` draws a mesh in a patch of `radius` whose origin is at view depth `depth`: `None`
/// when the patch's near side is past the mesh's cull depth, else whether it blends. A cutout never
/// does. Any other mesh draws solid until the patch's far side passes the depth its alpha reaches 0.
fn scrub_blended(d: mesh::ScrubDepths, depth: f32, radius: f32) -> Option<bool> {
    (depth - radius <= d.cull).then_some(!d.cutout && depth + radius > d.alpha_zero)
}

/// What a geometry pipeline draws into: a `format` target, with `blend`, Z write `depth_write` (the
/// depth test is always on: `FUN_00858320` sets `ZENABLE` from a runtime bit no material carries) and
/// `cull`.
#[derive(Clone, Copy)]
struct GeomTarget {
    format: wgpu::TextureFormat,
    blend: wgpu::BlendState,
    depth_write: bool,
    cull: Option<wgpu::Face>,
    pass: GeomPass,
}

/// The fading colour packet's blend: blend mode 1 of `0x858456`–`0x8584A0`, BLENDOP ADD, SRCBLEND
/// SRCALPHA, DESTBLEND INVSRCALPHA, applied to alpha as well (no separate alpha blend is set).
const FADE_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::SrcAlpha,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::SrcAlpha,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
};

/// Which packet of a draw a geometry pipeline records. A row of a fading object (an instance-alpha
/// record below 1) draws twice, sorted together after the opaque classes (`0x472DA7`–`0x472DF0`, the
/// two sort ids of `0x472BA8`): first with colour writes off and Z write on (sub-key 1), then with
/// colour writes on, Z write on and SRCALPHA/INVSRCALPHA blending (class 8, sub-key 0); `ZFUNC` stays
/// the default LESSEQUAL (`0x752E50`) through both.
#[derive(Clone, Copy, PartialEq)]
enum GeomPass {
    Normal,
    FadeDepth,
    FadeColour,
}

/// What a geometry pipeline's vertex stage reads.
#[derive(Clone, Copy, PartialEq)]
enum GeomKind {
    /// `vs_main` over the model vertex layout.
    Model,
    /// `vs_scrub`, with a [`mesh::ScrubInstance`] stream beside it.
    Scrub,
    /// `vs_billboard` and `fs_billboard`, with a [`mesh::TreeInstance`] stream beside it.
    Billboard,
    /// `vs_tiny` (`ruin` false) or `vs_tiny_ruin`, with the slot stream beside the model layout.
    Tiny { ruin: bool },
}

/// One tree species' billboards.
struct TreeBatch {
    /// The world it belongs to, and the model its quads are uploaded under in that world.
    scope: WorldScope,
    key: u32,
    instances: wgpu::Buffer,
    count: u32,
}

/// The geometry pipeline: `shader.wgsl` over the model vertex layout, of `kind`.
fn geom_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    kind: GeomKind,
    target: GeomTarget,
) -> wgpu::RenderPipeline {
    let GeomTarget { format, blend, depth_write, cull, pass } = target;
    let write_mask = if pass == GeomPass::FadeDepth { wgpu::ColorWrites::empty() } else { wgpu::ColorWrites::ALL };
    let depth_compare = if pass == GeomPass::Normal { wgpu::CompareFunction::Less } else { wgpu::CompareFunction::LessEqual };
    let vbuf_layout = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4, 2 => Float32x2, 3 => Float32x3, 4 => Float32x4, 5 => Uint8x4, 6 => Unorm8x4],
    };
    let instance_layout = match kind {
        GeomKind::Billboard => wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<mesh::TreeInstance>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![7 => Float32x4],
        },
        _ => wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<mesh::ScrubInstance>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![7 => Float32x4, 8 => Float32x4, 9 => Float32x4, 10 => Float32x4],
        },
    };
    let buffers = match kind {
        GeomKind::Tiny { .. } => [Some(vbuf_layout), Some(TINY_SLOT_LAYOUT)],
        _ => [Some(vbuf_layout), Some(instance_layout)],
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("scene geometry pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(match kind {
                GeomKind::Model => "vs_main",
                GeomKind::Scrub => "vs_scrub",
                GeomKind::Billboard => "vs_billboard",
                GeomKind::Tiny { ruin: false } => "vs_tiny",
                GeomKind::Tiny { ruin: true } => "vs_tiny_ruin",
            }),
            buffers: if kind == GeomKind::Model { &buffers[..1] } else { &buffers },
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(if kind == GeomKind::Billboard { "fs_billboard" } else { "fs_main" }),
            targets: &[Some(wgpu::ColorTargetState { format, blend: Some(blend), write_mask })],
            compilation_options: Default::default(),
        }),
        // A model's outward faces are counter-clockwise on screen under this view (`look_at_lh` ·
        // `perspective_lh`, X mirrored): culling `Back` with `Ccw` front faces draws a closed model
        // whole from outside, culling `Front` shows its inside (checked on `al_veh_tank_m1a2` through
        // `--ui-state` captures).
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: cull,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(depth_write),
            depth_compare: Some(depth_compare),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

struct ModelGpu {
    vbuf: wgpu::Buffer,
    ibuf: Option<wgpu::Buffer>,
    nindices: u32,
    nverts: u32,
    draw_calls: Vec<DrawCall>,
    tex_binds: Vec<wgpu::BindGroup>,
    /// Number of bones in this model's palette (>=1; 1 = unskinned identity).
    bone_count: usize,
    /// The palette an instance no clip drives rests at, `bone_count` long
    /// ([`mesh::SkinData::rest_palette`]).
    rest: Vec<[[f32; 4]; 4]>,
    /// Model-fit (centre + uniform scale) so each model is normalised for viewing.
    fit: glam::Mat4,
    /// This model is a hi-res terrainmesh tile, which [`Scene::set_terrain_hidden`] hides.
    terrain_blend: bool,
    /// The model-space sphere the colour pass culls by ([`rest_bounds`]).
    bounds: (glam::Vec3, f32),
    /// The half size of the model-space box around `bounds`' centre, which the shadow pass sweeps.
    half_box: glam::Vec3,
    /// The height of the model-space lowest rest vertex ([`rest_bounds`]'s `lo.y`).
    lowest: f32,
    /// A terrain model's draw calls, each its own box (low and high corner): the exe tests every low-res
    /// tile (vtable `0xBACB38`) and every cell of a hi-res one (`0xBACD98`) as a caster of its own, where one
    /// model here holds them all. Empty for any other model.
    parts: Vec<(glam::Vec3, glam::Vec3)>,
}

/// Each draw call's box when the model is terrain (no draw of it has a model material); empty otherwise.
fn terrain_parts(draws: &[mesh::DrawGroup], verts: &[Vertex], indices: &[u32], rigged: bool) -> Vec<(glam::Vec3, glam::Vec3)> {
    if rigged || draws.len() < 2 || draws.iter().any(|d| d.ground.is_none() && d.shader_key != 0) {
        return Vec::new();
    }
    let vertex = |i: &u32| glam::Vec3::from(verts[*i as usize].pos);
    draws
        .iter()
        .map(|d| &indices[d.index_start as usize..(d.index_start + d.index_count) as usize])
        .map(|run| run.iter().map(vertex).fold((glam::Vec3::MAX, glam::Vec3::MIN), |(lo, hi), p| (lo.min(p), hi.max(p))))
        .collect()
}

/// The cascades an item casts into, bit `c` for cascade `c`: the item's, and a terrain model's draw by draw.
struct CastMask {
    any: u8,
    parts: Vec<u8>,
}

/// Per-entity GPU resources: its own MVP uniform (group 0) and skinning palette (group 2).
struct EntityGpu {
    mvp_buf: wgpu::Buffer,
    mvp_bind: wgpu::BindGroup,
    bone_buf: wgpu::Buffer,
    bone_bind: wgpu::BindGroup,
    bone_count: usize,
    /// What `mvp_buf` holds as the model matrix, and `bone_buf` as the palette: a write that would not
    /// change them is skipped, and each costs a staging allocation.
    written_model: Option<glam::Mat4>,
    written_palette: Vec<[[f32; 4]; 4]>,
}

/// A TINY stand-in model's GPU side ([`Scene::set_tiny_model`]): its vertices' slots (`POSITION.w`, a
/// second vertex stream), which sub-object each draw call is, and its group 2: the rest palette (every
/// TINY `HIER` node is an identity, `mercs2_formats::tiny_model::hier_node`) beside its registry
/// record's slot states, the `ObjectIDScaleArray` the stand-in uploads.
struct TinyModelGpu {
    slots: wgpu::Buffer,
    states: wgpu::Buffer,
    bind: wgpu::BindGroup,
    /// Per draw call: the ruin sub-object (`PgMeshTinyVP_Ruin`), else the intact one.
    ruin: Vec<bool>,
    /// Per draw call, per slot: its triangles.
    triangles: Vec<Vec<u32>>,
    /// The record's floats and drawn count, as last uploaded.
    floats: Vec<f32>,
    drawn: u8,
}

/// `ObjectIDScaleArray`'s registers in the TINY shaders: a record holds at most 255 slots (its N is a
/// u8), four to a register.
const TINY_REGISTERS: usize = 64;

/// The TINY stand-ins' pipelines: group 2 is [`TinyModelGpu::bind`], and a second vertex stream carries
/// each vertex's slot. One colour pipeline per target format and sub-object, one shadow pipeline per
/// sub-object.
struct TinyPipelines {
    bgl: wgpu::BindGroupLayout,
    colour: HashMap<(wgpu::TextureFormat, bool), wgpu::RenderPipeline>,
    shadow: [wgpu::RenderPipeline; 2],
}

/// The second vertex stream of a TINY draw: one f32 slot per vertex at location 11.
const TINY_SLOT_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: 4,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &[wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32, offset: 0, shader_location: 11 }],
};

impl TinyPipelines {
    /// `layouts` = the camera, material, light and shadow view-projection groups; a colour pipeline
    /// per sub-object for each of `formats`. The colour pipelines draw as the opaque model pipeline
    /// (`REPLACE`, Z write, no cull); the shadow ones as `shadow_pipeline`.
    fn new(
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        shadow_shader: &wgpu::ShaderModule,
        layouts: [&wgpu::BindGroupLayout; 4],
        formats: &[Option<wgpu::TextureFormat>],
    ) -> TinyPipelines {
        let [camera_bgl, tex_bgl, lights_bgl, shadow_vp_bgl] = layouts;
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::VERTEX, ty, count: None };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tiny stand-in bgl"),
            entries: &[
                entry(0, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None }),
                entry(1, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }),
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tiny stand-in pipeline layout"),
            bind_group_layouts: &[Some(camera_bgl), Some(tex_bgl), Some(&bgl), Some(lights_bgl)],
            immediate_size: 0,
        });
        let mut colour = HashMap::new();
        for &format in formats.iter().flatten() {
            for ruin in [false, true] {
                let target = GeomTarget { format, blend: wgpu::BlendState::REPLACE, depth_write: true, cull: None, pass: GeomPass::Normal };
                colour.insert((format, ruin), geom_pipeline(device, &layout, shader, GeomKind::Tiny { ruin }, target));
            }
        }
        let shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tiny stand-in shadow layout"),
            bind_group_layouts: &[Some(camera_bgl), Some(shadow_vp_bgl), Some(&bgl)],
            immediate_size: 0,
        });
        let shadow = [false, true].map(|ruin| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("tiny stand-in shadow pipeline"),
                layout: Some(&shadow_layout),
                vertex: wgpu::VertexState {
                    module: shadow_shader,
                    entry_point: Some(if ruin { "vs_shadow_tiny_ruin" } else { "vs_shadow_tiny" }),
                    buffers: &[
                        Some(wgpu::VertexBufferLayout {
                            array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
                            step_mode: wgpu::VertexStepMode::Vertex,
                            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4, 2 => Float32x2, 3 => Float32x3, 4 => Float32x4, 5 => Uint8x4, 6 => Unorm8x4],
                        }),
                        Some(TINY_SLOT_LAYOUT),
                    ],
                    compilation_options: Default::default(),
                },
                fragment: None,
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Cw,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: wgpu::StencilState::default(),
                    bias: SHADOW_BIAS,
                }),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        });
        TinyPipelines { bgl, colour, shadow }
    }
}

/// How far a rigged model's sphere is grown past its rest pose, for the reach of a clip or a destruction
/// state. An unrigged model only ever draws where it rests.
const RIGGED_BOUNDS_PAD: f32 = 1.5;

/// The sphere around a model's vertices at rest, in model space, the half size of their box around
/// its centre, and the lowest rest vertex's height: each vertex through its first weighted joint of
/// the rest palette, as the vertex shader places it with no clip.
fn rest_bounds(verts: &[Vertex], rest: &[[[f32; 4]; 4]], rigged: bool) -> (glam::Vec3, f32, glam::Vec3, f32) {
    let at = |v: &Vertex| {
        let joint = v.weights.iter().position(|&w| w != 0).map_or(0, |k| v.joints[k] as usize);
        glam::Mat4::from_cols_array_2d(&rest[joint]).transform_point3(glam::Vec3::from(v.pos))
    };
    let (mut lo, mut hi) = (glam::Vec3::splat(f32::MAX), glam::Vec3::splat(f32::MIN));
    for v in verts {
        let p = at(v);
        lo = lo.min(p);
        hi = hi.max(p);
    }
    if verts.is_empty() {
        return (glam::Vec3::ZERO, 0.0, glam::Vec3::ZERO, 0.0);
    }
    let centre = (lo + hi) * 0.5;
    let radius = verts.iter().map(|v| at(v).distance(centre)).fold(0.0, f32::max);
    let pad = if rigged { RIGGED_BOUNDS_PAD } else { 1.0 };
    (centre, radius * pad, (hi - lo) * 0.5 * pad, lo.y)
}

/// The six planes of a world-to-clip matrix (clip z 0..1), each with its inside positive and unit normal.
fn frustum_planes(view_proj: glam::Mat4) -> [glam::Vec4; 6] {
    let [r0, r1, r2, r3] = [0, 1, 2, 3].map(|i| view_proj.row(i));
    [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2, r3 - r2].map(|p| p / p.truncate().length())
}

/// Whether a sphere reaches inside the planes.
fn sphere_in_view(planes: &[glam::Vec4; 6], centre: glam::Vec3, radius: f32) -> bool {
    planes.iter().all(|p| p.truncate().dot(centre) + p.w >= -radius)
}

/// One presented frame read back to the CPU: tightly packed RGBA8, top row first.
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Where a frame read-back stands: asked for, then filled in by the next present.
enum Capture {
    Idle,
    Pending,
    Done(Result<CapturedFrame, String>),
}

pub struct Scene {
    pub window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    /// The usages the surface supports, from its capabilities: a frame capture needs `COPY_SRC`.
    surface_usages: wgpu::TextureUsages,
    /// The adapter as the option pages read it: its PCI vendor and device, the multisample counts the
    /// surface format takes, and the present modes the surface has.
    pub gpu: GpuInfo,
    /// A requested read-back of the next presented frame ([`Scene::request_capture`]).
    capture: Capture,
    /// The target every frame draws into instead of the window's surface ([`Scene::draw_offscreen`]).
    offscreen: Option<wgpu::Texture>,
    /// What this frame's geometry passes submitted ([`Scene::frame_stats`]).
    stats: std::cell::Cell<FrameStats>,
    pub size: winit::dpi::PhysicalSize<u32>,
    pipeline: wgpu::RenderPipeline,
    /// Transparent (alpha-blend, no depth-write) variant of `pipeline`, used when `model_alpha < 1`.
    pipeline_t: wgpu::RenderPipeline,
    /// Model opacity, 1.0 = opaque. The workshop drops it (~0.4) in the Skeleton workbench so the bone
    /// markers are visible through the mesh.
    model_alpha: f32,
    camera_bgl: wgpu::BindGroupLayout,
    bone_bgl: wgpu::BindGroupLayout,
    tex_bgl: wgpu::BindGroupLayout,
    /// The textures terrain cells share, by world and hash ([`Self::load_terrain_model`]).
    terrain_views: HashMap<(WorldScope, u32), wgpu::TextureView>,
    /// The material parameters (binding 4) of a bind with no material: not alpha-tested.
    no_material_params: wgpu::Buffer,
    /// Every retail pixel shader's samplers, which decide what each material slot binds
    /// ([`Scene::set_pixel_samplers`]). Required before a model with materials is loaded.
    pixel_samplers: Option<mercs2_formats::shader_registrations::PixelSamplers>,
    sampler: wgpu::Sampler,
    white: wgpu::TextureView,
    flat_normal: wgpu::TextureView,
    /// 1×1 black specular fallback (matte) for materials with no `_sm` map.
    black: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    /// Group 3: the per-frame dynamic light array (uniform) + its bind group. `lights` holds the full
    /// harvested set; `render` uploads the nearest `MAX_LIGHTS` to the camera each frame.
    lights_buf: wgpu::Buffer,
    lights_bind: wgpu::BindGroup,
    lights: Vec<GpuLight>,
    /// The awake entities with a `FlareObject` row ([`Scene::set_flares`]), drawn by the post chain's flare pass.
    flares: Vec<crate::flare::FlareInput>,
    /// Per-pixel SPOT light set (`_sl` / `_pl_sl` class). Uploaded into group-3 binding 4 each frame;
    /// empty by default (point/omni lights only). See [`Scene::set_spot_lights`].
    spot_lights: Vec<SpotLightGpu>,
    spot_buf: wgpu::Buffer,
    /// `DAT_00dfc345` ([`crate::options::shader_level_gate`]). Off: the pixel stage is the `shader3Low.bin`
    /// form (one hard shadow tap, flat averaged ambient) and the draw's light class is 0, so no point or
    /// spot light reaches a pixel. Written into the light uniform's `count.y`.
    shader_level_gate: bool,
    /// Per-frame light tweens (`Rt{Light,Color,Alpha}Animation` analog); applied in `render` before the
    /// light set is uploaded (the `FUN_00675e50` master-update analog). Empty by default (static lights).
    light_anims: Vec<LightAnim>,
    /// **4-cascade** directional shadow atlas (`FUN_00755d90`: 1024×4096 = four stacked 1024² tiles),
    /// depth-only renders from the key light, PCF-sampled by the main shader (folded into group 3).
    /// `cascade_vp_buf` = the shadow pass's group-1 per-cascade light-VP (dynamic offset, one 1024²
    /// tile per cascade); `shadow_params_buf` (group-3 binding 3) carries all 4 cascade VPs + params so
    /// the color pass can select+sample per fragment. Refreshed by [`Scene::set_shadow`].
    shadow_view: wgpu::TextureView,
    cascade_vp_buf: wgpu::Buffer,
    shadow_params_buf: wgpu::Buffer,
    shadow_vp_bind: wgpu::BindGroup,
    shadow_pipeline: wgpu::RenderPipeline,
    /// The 4 cascade light view-projections this frame (CPU mirror of `shadow_params_buf`), used by the
    /// shadow pass to gate each caster into the tightest cascade(s) that contain it (the distance-LOD
    /// caster gate, `FUN_00858150` analog) and to decide blob-shadow fallbacks. Identity until
    /// `set_shadow` runs (default paths read no cascade shadow).
    cascade_vps: [glam::Mat4; SHADOW_CASCADES],
    /// Whether `set_shadow` has configured the cascades this session (default `false` → no directional
    /// shadow, same as the pre-cascade `--ecs`/`--animate` behaviour).
    shadow_configured: bool,
    /// The shadow sun's travel direction and the height of the ground under the camera, when the cascades
    /// follow the camera ([`Scene::set_shadow_sun`]).
    shadow_sun: Option<(glam::Vec3, f32)>,
    /// What decides this frame's casters, when the cascades follow the camera.
    caster_gate: Option<crate::atmosphere_regions::CasterGate>,
    /// Blob / contact-shadow fallback (`FUN_00853710`, `shadow_code_map.md` §5): dark projected discs
    /// for dynamic casters that fall OUTSIDE every cascade (beyond shadow distance) — the cheap
    /// fallback the exe emits when the depth atlas doesn't cover a caster. Rebuilt each frame; empty →
    /// the `PassId::Blob` pass records nothing (default paths unchanged).
    blob_pipeline: wgpu::RenderPipeline,
    blob_vbuf: wgpu::Buffer,
    blob_cap: usize,
    blob_params_buf: wgpu::Buffer,
    blob_bind: wgpu::BindGroup,
    blobs: Vec<BlobInstance>,
    /// Uploaded models, by the world that loaded them and their hash: two worlds may hold different
    /// models under one hash (the Workshop's Depot draws an author's asset beside Inspect's shipped
    /// one), and one world's unload never takes another's.
    models: HashMap<(WorldScope, u32), ModelGpu>,
    entities: HashMap<(WorldScope, Entity), EntityGpu>,
    /// Per-model set of draw-call indices to SKIP at render. This is a MODEL-level authoring/streaming
    /// override, not object state: the terrain LOD swap (low-res tiles hidden where the hi-res
    /// terrainmesh is resident) and the workshop's isolate-a-group tool. It is deliberately NOT how
    /// destruction or LOD work — those are per-object, and live in `entity_state`.
    hidden_draws: HashMap<(WorldScope, u32), HashSet<usize>>,
    /// Per-ENTITY render state: the LOD-rung `view_state` and the destruction node-enable table that
    /// the draw gate tests (`crate::render_state`). Keyed by entity, never by model hash, so two
    /// instances of the same model can sit at different rungs and different damage states — which is
    /// exactly what `hidden_draws` could never express.
    entity_state: HashMap<(WorldScope, Entity), crate::render_state::RenderState>,
    /// The distance-LOD fields of each model loaded with its whole chain ([`Scene::set_model_lod`]).
    model_lods: HashMap<(WorldScope, u32), crate::model::LodModel>,
    /// Each LOD-selected entity's fade range and view-1 fade copy ([`Scene::set_entity_fade`]).
    entity_fade: HashMap<(WorldScope, Entity), FadeState>,
    /// This frame's selection of each LOD-selected entity in the gameplay view.
    entity_lod: HashMap<(WorldScope, Entity), EntityLod>,
    /// The entities whose view-1 fade copy the colour driver changed last frame (`ro+0x16` bit 1),
    /// with the copy, until [`Scene::take_fade_changes`].
    fade_changes: Vec<(WorldScope, Entity, f32)>,
    /// The entities the colour pass drew in each world scope's last frame (`items[..in_view]`): [`Scene::drawn_last_frame`].
    drawn_last: HashSet<(WorldScope, Entity)>,
    /// The TINY stand-in models ([`Scene::set_tiny_model`]) and their pipelines.
    tiny_models: HashMap<(WorldScope, u32), TinyModelGpu>,
    tiny_pipelines: TinyPipelines,
    /// The two packets of a fading row, into the surface format and into the HDR target.
    fade_pipelines: (wgpu::RenderPipeline, wgpu::RenderPipeline),
    world_fade_pipelines: Option<(wgpu::RenderPipeline, wgpu::RenderPipeline)>,
    start: std::time::Instant,
    /// Explicit view matrix + (near, far) supplied per frame by a caller-driven camera
    /// (the fly / third-person camera). `None` = default close orbit around the origin (`--ecs`).
    view_cam: Option<(glam::Mat4, f32, f32)>,
    /// The image centre's move in clip units ([`set_view_shift`](Self::set_view_shift)).
    view_shift: glam::Vec2,
    /// The view's horizontal field of view, degrees ([`set_view_horizontal_fov`](Self::set_view_horizontal_fov)).
    view_hfov: Option<f32>,
    /// The game camera's per-view record ([`set_view_record`](Self::set_view_record)).
    view_record: Option<crate::projection::ViewRecord>,
    /// Terrain is not drawn: the base mesh's model, in its world ([`set_terrain_hidden`](Self::set_terrain_hidden)).
    terrain_hidden: Option<(WorldScope, u32)>,
    /// The objects marked do-not-draw, the render object's flag bit 0 ([`Scene::set_entity_hidden`]): left out of the
    /// item snapshot, so neither the view nor a shadow caster draws them.
    hidden_entities: HashSet<(WorldScope, Entity)>,
    /// The objects' instance alphas, the render object's `+0x19C` ([`Scene::set_entity_alpha`]) where it is not 1:
    /// the record alphas of a LOD model take it, and so does the single draw of an object without one.
    entity_alpha: HashMap<(WorldScope, Entity), f32>,
    /// The entities of a LOD model left out for want of a render object, logged once each.
    unmade_logged: HashSet<(WorldScope, Entity)>,
    /// Directional-sun intensity + ambient fill, SCENE-controlled (see `set_sun`). Exterior defaults;
    /// the interior sets sun = 0 (no phantom outdoor sun indoors) + a higher ambient. Written into the
    /// per-entity camera uniform (`sun.w` / `cam_pos.w`).
    sun_intensity: f32,
    ambient: f32,
    /// Whether the scene has an atmosphere ([`Scene::set_atmosphere`]): the sky pass, the vertex haze and
    /// the HDR/bloom world path. A tool's preview (`--ecs`/`--animate`, the Workshop's pages) has none
    /// and draws unhazed, straight to the swapchain.
    sky_enabled: bool,
    /// `Graphics.SetShadowBaseDistance`'s value, which sizes the shadow range of the light block
    /// ([`Scene::set_shadow_base_distance`]).
    shadow_base_distance: f32,
    /// The frame's `FrameAtmosphere` (`haze.wgsl`): atmosphereData and globalLightData, group 3 binding 5.
    frame_atmo_buf: wgpu::Buffer,
    /// Sky/atmosphere + HDR/bloom parameters (the game's `Graphics.Atmosphere.*` model). Defaults to
    /// the base-game "afternoon" preset (`mrxbootstrap.lua`).
    atmo: mercs2_formats::atmosphere::Atmosphere,
    /// The sky pass (`sky.wgsl`, after the opaque draws, into the HDR target). `None` if the post chain
    /// is unavailable.
    sky_pipeline_hdr: Option<wgpu::RenderPipeline>,
    sky_bgl: wgpu::BindGroupLayout,
    /// The dome of the ini's `SkyDetail` ([`Scene::set_sky_detail`]): vertices, strip indices, count.
    sky_dome: (wgpu::Buffer, wgpu::Buffer, u32),
    /// Geometry pipeline targeting the HDR format (world path). `None` if the post chain is unavailable.
    world_pipeline: Option<wgpu::RenderPipeline>,
    world_pipeline_t: Option<wgpu::RenderPipeline>,
    /// The geometry shader and its layout, kept to build a blended material's pipeline when a model
    /// that needs it loads.
    geom_shader: wgpu::ShaderModule,
    geom_layout: wgpu::PipelineLayout,
    /// The blended pipelines (`render::wgpu_blend`, Z write off), one per target format, blend state
    /// and cull mode a loaded material draws with.
    blend_pipelines: HashMap<(wgpu::TextureFormat, BlendKey), wgpu::RenderPipeline>,
    scrub_pipelines: HashMap<(wgpu::TextureFormat, ScrubPipelineKey), wgpu::RenderPipeline>,
    /// By world and pack hash.
    scrub_packs: HashMap<(WorldScope, u32), ScrubPack>,
    /// By world and entity key.
    scrub_placed: HashMap<(WorldScope, u32), PlacedScrub>,
    scrub_frame: Vec<ScrubFrameDraw>,
    /// Group 2 of a ground cover or billboard draw, whose matrices are per instance.
    scrub_bones: wgpu::BindGroup,
    tree_pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    trees: Vec<TreeBatch>,
    tree_camera: wgpu::Buffer,
    tree_camera_bind: wgpu::BindGroup,
    /// HDR + bloom post chain. `None` = fall back to direct swapchain present.
    post: Option<crate::post::Post>,
    sky_buf: wgpu::Buffer,
    loading_pipeline: wgpu::RenderPipeline,
    loading_buf: wgpu::Buffer,
    loading_bind: wgpu::BindGroup,
    /// Group 1 of the loading pass: the shell.wad plate once `set_loading_art` delivers it
    /// (white fallback + aspect 0.0 = "no art", the shader keeps the plain clear color).
    loading_art_bind: wgpu::BindGroup,
    loading_art_aspect: f32,
    /// 2D UI overlay (quads + bitmap text, `crate::ui`). Staged via `ui_rect`/`ui_text`, drawn on
    /// top of the shell/loading pass each frame (`render_loading`/`render_menu`). Empty = zero cost.
    ui: crate::ui::UiPass,
    /// The Flash pass, made when a movie first needs it, and its stencil at the surface's size.
    gfx: Option<crate::gfx_pass::GfxPass>,
    gfx_stencil: Option<([u32; 2], wgpu::TextureView)>,
    movie_pass: Option<crate::movie_pass::MoviePass>,
    widget_pass: Option<crate::widget_pass::WidgetPass>,
    /// The prepared layers the next world frame draws over the world ([`Scene::stage_front_layers`]).
    front_layers: Vec<FrontLayer>,
    /// Billboard particle / FX runtime (registry §7). Drawn AFTER the opaque forward pass.
    /// Empty by default (zero cost) until an effect is started via `fx_start*`.
    particles: crate::particles::ParticleSystem,
    /// The ribbons entities draw behind them ([`crate::ribbon`]): the pass, and the strips of the next frame with the world
    /// they are in ([`Self::set_ribbons`]).
    ribbons: crate::ribbon::RibbonPass,
    ribbon_strips: (Option<WorldScope>, Vec<crate::ribbon::Strip>),
    /// `MERCS2_FX_TEST`: the demo plume starts in the first world a frame draws.
    fx_demo_pending: bool,
    /// Last-frame timestamp for the particle sim's per-frame dt.
    last_frame: std::time::Instant,
    /// The last inter-frame dt, which the post chain's adaptive-luminance step clamps itself.
    frame_dt: f32,
    /// A diagnostic run's own frame time in place of the clock's ([`Self::set_frame_dt`]).
    own_dt: Option<f32>,
    /// The brightness slider as a fraction (`view+0x2BD8`), which the tone map's `imageParams.z` blends
    /// in. The exe stores `slider * 0.01` from the `videoBrightness` callback (`0x60E145`) and the
    /// profile's byte `+0xC7` (`0x6367FD`); the port has neither, so this holds the new-game capture's 0.5.
    brightness: f32,
    /// Registered render nodes (reflection / water / decals / sky-as-pass), each plugged
    /// into a canonical [`crate::render_graph::PassId`] slot. EMPTY by default → the `SCENE_ORDER`
    /// walk records nothing extra, so the carve stays behaviour-preserving until a system plugs in.
    /// A system registers via [`Scene::add_render_node`]; the frame builds a [`crate::render_graph::PassCtx`]
    /// and calls each matching node in its slot (see `dispatch_nodes`).
    render_nodes: Vec<Box<dyn crate::render_graph::RenderNode>>,
    /// Shared per-frame decal quad feed, present once [`Scene::enable_decals`] registers the decal
    /// [`DecalNode`] at the `PassId::Blob` seam. `Scene::set_decals` writes projected quads here; the
    /// node reads them at record. `None` = decals not enabled (default) → the decal node is absent.
    decal_feed: Option<Rc<RefCell<DecalFeed>>>,
}

/// Why a frame found no surface texture to draw into; see [`wgpu::CurrentSurfaceTexture`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceError {
    Timeout,
    Occluded,
    Outdated,
    Lost,
    Validation,
}

/// An object's fade range `ro+0x1B0/+0x1B4`, the wake radius the steady-state writer rebuilds it
/// from, and its view-1 fade copy `ro+0x28` with the changed flag `ro+0x16` bit 1.
#[derive(Clone, Copy, Debug)]
struct FadeState {
    start: f32,
    range: f32,
    wake: f32,
    copy: f32,
    changed: bool,
}

/// An object's selection in the gameplay view this frame: the per-view block, its record alphas, and
/// whether the colour driver draws it (`B+0x352 ≠ 0`, `0x472A76`; fade ≥ 1e−4, `0x472AC5`).
#[derive(Clone, Copy, Debug)]
struct EntityLod {
    lod: crate::render_state::ViewLod,
    alphas: crate::render_state::RecordAlphas,
    colour: bool,
    /// Whether the shadow driver takes the object: a rung and a fade of at least 1e−4 (`0x4736E9`,
    /// `0x47370A`), in view or not.
    casts: bool,
}

/// `[0xB977F8]` 1e−4: the colour and shadow drivers' fade floor.
const FADE_FLOOR: f32 = f32::from_bits(0x38D1_B717);
/// `[0xBEAA74]` 0.9999: the steady-state writer's and the TINY slot rule's fade threshold.
const FADE_FULL: f32 = crate::render_state::FADE_FULL;
/// `[0xB97EEC]` 0.01: a record alpha below this draws nothing (`0x472C9C`).
const RECORD_ALPHA_FLOOR: f32 = f32::from_bits(0x3C23_D70A);

/// What a world frame's colour pass submitted: its draw calls (models, ground cover and billboards)
/// and their triangles, instances counted; the shadow pass's draw calls and triangles over its cascades; and
/// the TINY stand-in triangles that cast nothing there (dropped by their vertex shaders, or not
/// submitted while the stand-in's drawn count is 0).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameStats {
    pub draws: u32,
    pub triangles: u64,
    pub shadow_draws: u32,
    pub shadow_triangles: u64,
    pub shadow_tiny_dropped: u64,
}

/// What a frame draws into.
enum FrameTarget {
    Surface(wgpu::SurfaceTexture),
    /// A texture shaped like the surface, for a capture asked of a hidden window.
    Offscreen(wgpu::Texture),
}

impl FrameTarget {
    fn texture(&self) -> &wgpu::Texture {
        match self {
            FrameTarget::Surface(surface) => &surface.texture,
            FrameTarget::Offscreen(texture) => texture,
        }
    }
}

impl Scene {
    /// The target of this frame. wgpu gives a fully covered macOS window no surface texture, and a
    /// capture still needs its frame, so that one frame draws offscreen.
    fn acquire(&mut self) -> Result<FrameTarget, SurfaceError> {
        use wgpu::CurrentSurfaceTexture as Current;
        if let Some(texture) = &self.offscreen {
            return Ok(FrameTarget::Offscreen(texture.clone()));
        }
        let skipped = match self.surface.get_current_texture() {
            Current::Success(texture) | Current::Suboptimal(texture) => return Ok(FrameTarget::Surface(texture)),
            Current::Occluded if matches!(self.capture, Capture::Pending) => {
                return Ok(FrameTarget::Offscreen(self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("hidden window frame"),
                    size: wgpu::Extent3d {
                        width: self.config.width,
                        height: self.config.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: self.config.format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &self.config.view_formats,
                })));
            }
            Current::Timeout => SurfaceError::Timeout,
            Current::Occluded => {
                // A hidden window has no present to pace its frames.
                std::thread::sleep(std::time::Duration::from_millis(16));
                SurfaceError::Occluded
            }
            Current::Outdated => SurfaceError::Outdated,
            Current::Lost => SurfaceError::Lost,
            Current::Validation => SurfaceError::Validation,
        };
        // Nothing draws this frame, so nothing else consumes what it staged.
        self.ui.discard();
        Err(skipped)
    }

    pub async fn new(window: Arc<Window>) -> Scene {
        let size = window.inner_size();
        let mut instance_desc = wgpu::InstanceDescriptor::new_with_display_handle(Box::new(window.clone()));
        instance_desc.backends = wgpu::Backends::PRIMARY;
        let instance = wgpu::Instance::new(instance_desc);
        let surface = instance.create_surface(window.clone()).expect("create_surface");
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .expect("no suitable GPU adapter");
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("mercs2_engine scene device"),
                required_features: wgpu::Features::TEXTURE_COMPRESSION_BC
                    | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
                    | wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES,
                ..Default::default()
            })
            .await
            .expect("request_device: the adapter must offer TEXTURE_COMPRESSION_BC, TEXTURE_FORMAT_16BIT_NORM and TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES (the bloom pyramid targets are A16B16G16R16 UNORM render targets, as in the exe)");

        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .expect("surface unsupported by adapter");
        config.usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
        // The frame is stored as the shaders return it: the exe's render-state defaults (`0xB97138`) leave
        // `SRGBWRITEENABLE` (state 194) at 0, and its samplers leave `SRGBTEXTURE` at 0 likewise. A surface
        // that encodes sRGB would brighten the tone map's output, which is in display values already.
        config.format = config.format.remove_srgb_suffix();
        surface.configure(&device, &config);
        let capabilities = surface.get_capabilities(&adapter);
        let surface_usages = capabilities.usages;
        let info = adapter.get_info();
        let gpu = GpuInfo {
            vendor: info.vendor,
            device: info.device,
            sample_counts: adapter.get_texture_format_features(config.format).flags.supported_sample_counts(),
            present_modes: capabilities.present_modes,
        };

        // group 0: per-entity MVP uniform (+ the scene light scalars, read by the fragment stage).
        let camera_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("camera bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        // group 2: per-entity bone palette (read-only storage).
        let bone_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bone bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        // group 1: material (diffuse + normal + sampler + specular).
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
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
            label: Some("material bgl"),
            entries: &[
                tex_entry(0), // diffuse
                tex_entry(1), // normal
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                tex_entry(3), // specular / gloss (`_sm`)
                // the material's alpha-test parameters (`render::material_params`)
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                // a terrain ground draw's further stages (`shader.wgsl`)
                tex_entry(5),
                tex_entry(6),
                tex_entry(7),
            ],
        });
        // The parameters of a bind with no material: not alpha-tested, neutral materialData.
        let no_material_params =
            crate::render::material_params(&device, 0, &mesh::NO_MATERIAL_DATA, crate::render::Slot1Role::None, None, Default::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("material sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear, // trilinear: blend across the uploaded mip chain
            ..Default::default()
        });
        let white = make_white_view(&device, &queue);
        let flat_normal = make_flat_normal_view(&device, &queue);
        let black = make_black_view(&device, &queue);

        // 4-cascade directional shadow ATLAS (faithful to `FUN_00755d90`: 1024×4096 = four stacked
        // 1024² tiles). Depth-only renders from the key light, PCF-sampled by the main shader. Built
        // here so the group-3 lights bind group (below) can fold in its depth view + comparison sampler
        // + cascade params (staying within wgpu's 4-bind-group limit — bindings, not groups, grow).
        let shadow_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shadow atlas (4x1024 cascades)"),
            size: wgpu::Extent3d {
                width: SHADOW_TILE,
                height: SHADOW_TILE * SHADOW_CASCADES as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_view = shadow_tex.create_view(&wgpu::TextureViewDescriptor::default());
        // PCF comparison sampler: linear filter + LessEqual so `textureSampleCompareLevel` returns a
        // smoothed 0..1 occlusion across the depth footprint.
        let shadow_cmp = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow comparison sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        // Per-cascade light-VP for the SHADOW PASS (dynamic-offset uniform: 4 cascades × 256 B padded).
        // Init identity so a path that never calls `set_shadow` (e.g. `--ecs`) still has a valid matrix.
        let cascade_vp_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shadow cascade view-projs"),
            size: CASCADE_STRIDE * SHADOW_CASCADES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // group-3 shadow params for the COLOR PASS: 4 cascade VPs (tight array<mat4,4>=256 B) + a params
        // vec4 (two unused, cascade_count, configured). Init cascades to identity.
        let shadow_params_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shadow params (cascade VPs + knobs)"),
            size: (SHADOW_CASCADES * 64 + 16) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        {
            let ident = glam::Mat4::IDENTITY.to_cols_array();
            for c in 0..SHADOW_CASCADES {
                queue.write_buffer(&cascade_vp_buf, c as u64 * CASCADE_STRIDE, bytemuck::cast_slice(&ident));
            }
            let mut params = vec![0f32; SHADOW_CASCADES * 16 + 4];
            for c in 0..SHADOW_CASCADES {
                params[c * 16..c * 16 + 16].copy_from_slice(&ident);
            }
            // params vec4: [reserved, 1 when the cascades are the view's slabs, cascade_count, configured(0/1)]
            let base = SHADOW_CASCADES * 16;
            params[base + 2] = SHADOW_CASCADES as f32;
            params[base + 3] = 0.0; // not configured yet
            queue.write_buffer(&shadow_params_buf, 0, bytemuck::cast_slice(&params));
        }
        // Per-pixel SPOT light uniform (group-3 binding 4): vec4 count + MAX_SPOT × 64 B.
        let spot_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spot lights uniform"),
            size: (16 + MAX_SPOT * 64) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&spot_buf, 0, bytemuck::cast_slice(&[0u32, 0, 0, 0]));

        // group 3: the per-frame dynamic light array (uniform) + the folded-in shadow map.
        let lights_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lights bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                // binding 4: the per-pixel SPOT light set (`_sl` / `_pl_sl` class).
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                // binding 5: the frame's atmosphereData + globalLightData (`haze.wgsl` `FrameAtmosphere`).
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(FRAME_ATMOSPHERE_BYTES),
                    },
                    count: None,
                },
            ],
        });
        let frame_atmo_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame atmosphere"),
            size: FRAME_ATMOSPHERE_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // vec4 count (16) + MAX_LIGHTS * (vec4 pos_radius + vec4 color_intensity = 32 B) bytes.
        let lights_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lights uniform"),
            size: (16 + MAX_LIGHTS * 32) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let lights_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lights bind"),
            layout: &lights_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: lights_buf.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&shadow_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&shadow_cmp),
                },
                wgpu::BindGroupEntry { binding: 3, resource: shadow_params_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: spot_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: frame_atmo_buf.as_entire_binding() },
            ],
        });

        let scrub_bones_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scrub bones"),
            size: 64,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let scrub_bones = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scrub bones bind"),
            layout: &bone_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: scrub_bones_buf.as_entire_binding() }],
        });
        let tree_camera = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tree camera"),
            size: CAMERA_UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let tree_camera_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("tree camera bind"),
            layout: &camera_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: tree_camera.as_entire_binding() }],
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shader.wgsl"),
            source: wgpu::ShaderSource::Wgsl(GEOMETRY_WGSL.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene pipeline layout"),
            bind_group_layouts: &[Some(&camera_bgl), Some(&tex_bgl), Some(&bone_bgl), Some(&lights_bgl)],
            immediate_size: 0,
        });
        // Geometry pipeline builder, parameterised by color-target format so the SAME shader/layout
        // (incl. the group-3 lights) serve BOTH the direct-to-swapchain path (default `--ecs`/
        // `--animate`) and the HDR world path (`Rgba16Float` target → tone-map + bloom post chain).
        // `transparent` builds the see-through variant (workshop model-alpha inspection): alpha-blend
        // and DON'T write depth, so a semi-transparent mesh neither self-occludes nor hides the bone
        // markers behind it. Opaque path is unchanged (REPLACE + depth write).
        // Opaque draws are double-sided — the building shells are wound outward-facing, so back-face
        // culling would hide their floor+walls when viewed from inside. (Interim: per-material two-sided
        // flag from MTRL; negligible perf cost at this scale.)
        let build_geom_pipeline = |format: wgpu::TextureFormat, transparent: bool| {
            let blend = if transparent { wgpu::BlendState::ALPHA_BLENDING } else { wgpu::BlendState::REPLACE };
            geom_pipeline(&device, &layout, &shader, GeomKind::Model, GeomTarget { format, blend, depth_write: !transparent, cull: None, pass: GeomPass::Normal })
        };
        // The two packets of a fading row ([`GeomPass`]).
        let build_fade_pipelines = |format: wgpu::TextureFormat| {
            let target = |blend, pass| GeomTarget { format, blend, depth_write: true, cull: None, pass };
            (
                geom_pipeline(&device, &layout, &shader, GeomKind::Model, target(wgpu::BlendState::REPLACE, GeomPass::FadeDepth)),
                geom_pipeline(&device, &layout, &shader, GeomKind::Model, target(FADE_BLEND, GeomPass::FadeColour)),
            )
        };
        let fade_pipelines = build_fade_pipelines(config.format);
        let pipeline = build_geom_pipeline(config.format, false);
        let pipeline_t = build_geom_pipeline(config.format, true);
        let depth_view = make_depth(&device, &config);

        // Shadow pass: depth-only render of the scene from the key light into `shadow_tex`. Its own
        // small group-1 bind group carries the light view-proj (group 0 = camera for `model`, group 2
        // = bones — reused from the color pass). Vertex-only (no fragment); a slope+constant depth
        // bias fights shadow acne.
        // Dynamic-offset uniform: one bind, re-pointed at cascade `c`'s 64 B VP via offset `c*256`.
        let shadow_vp_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow vp bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(64),
                },
                count: None,
            }],
        });
        let shadow_vp_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow vp bind"),
            layout: &shadow_vp_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &cascade_vp_buf,
                    offset: 0,
                    size: wgpu::BufferSize::new(64),
                }),
            }],
        });
        let shadow_shader = device.create_shader_module(wgpu::include_wgsl!("shadow.wgsl"));
        let shadow_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadow pipeline layout"),
            bind_group_layouts: &[Some(&camera_bgl), Some(&shadow_vp_bgl), Some(&bone_bgl)],
            immediate_size: 0,
        });
        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow pipeline"),
            layout: Some(&shadow_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_shadow"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4, 2 => Float32x2, 3 => Float32x3, 4 => Float32x4, 5 => Uint8x4, 6 => Unorm8x4],
                })],
                compilation_options: Default::default(),
            },
            fragment: None,
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Cw,
                cull_mode: None, // match the geom pipeline (double-sided shells)
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: SHADOW_BIAS,
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Blob / contact-shadow fallback pass (`FUN_00853710`, shadow_code_map.md §5). A darken-blend
        // pipeline drawing flat radial-falloff discs in the world XZ plane under casters the cascade
        // atlas doesn't cover. Own group-0 uniform = the frame's (flipped) camera view-proj. The quads
        // are CPU-generated into `blob_vbuf` each frame; blend `dst*(1-a)` darkens by the disc alpha.
        let blob_shader = device.create_shader_module(wgpu::include_wgsl!("blob.wgsl"));
        let blob_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blob bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let blob_params_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("blob view-proj"),
            size: 64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let blob_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blob bind"),
            layout: &blob_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: blob_params_buf.as_entire_binding() }],
        });
        let blob_cap = 64usize; // grown on demand in record_blob
        let blob_vbuf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("blob vbuf"),
            size: (blob_cap * 6 * std::mem::size_of::<BlobVertex>()) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let blob_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blob pipeline layout"),
            bind_group_layouts: &[Some(&blob_bgl)],
            immediate_size: 0,
        });
        let blob_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blob pipeline"),
            layout: Some(&blob_layout),
            vertex: wgpu::VertexState {
                module: &blob_shader,
                entry_point: Some("vs_blob"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<BlobVertex>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Float32],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &blob_shader,
                entry_point: Some("fs_blob"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    // Darken blend: out = dst*(1 - a). Blob outputs a = darkness*radial-falloff.
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::Zero,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent::REPLACE,
                    }),
                    write_mask: wgpu::ColorWrites::COLOR,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false), // a shadow decal, not occluding geometry
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Sky pass (`PgSkyVP` + `PgSkyFP`, `sky.wgsl`): the dome after the opaque draws, reading the
        // depth and a copy of the colour target, writing the HDR target with no depth attachment.
        let sky_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sky.wgsl"),
            source: wgpu::ShaderSource::Wgsl(SKY_WGSL.into()),
        });
        let uniform_entry = |binding: u32, visibility: wgpu::ShaderStages| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let sky_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sky bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                uniform_entry(1, wgpu::ShaderStages::VERTEX),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        // mat4 view_proj (64) + cam (16) + scale (16) + project (16).
        let sky_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sky uniform"),
            size: 112,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sky_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sky pipeline layout"),
            bind_group_layouts: &[Some(&sky_bgl)],
            immediate_size: 0,
        });
        let build_sky_pipeline = |format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("sky pipeline"),
                layout: Some(&sky_layout),
                vertex: wgpu::VertexState {
                    module: &sky_shader,
                    entry_point: Some("vs_main"),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: 12,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &[wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 }],
                    })],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &sky_shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::REPLACE),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    strip_index_format: Some(wgpu::IndexFormat::Uint32),
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        // `[Render] SkyDetail` defaults to 2 in the ini reader (`FUN_00753280`); the game passes the
        // ini's own value through `set_sky_detail`.
        let sky_dome = build_sky_dome(&device, crate::atmosphere_regions::SKY_DOME_SIZES[2]);

        // HDR + bloom post chain (see `post.rs`). Fallible: on `None` the world path falls back to a
        // direct forward present, so nothing regresses. When present, build HDR-format geometry + sky
        // pipelines that render into the HDR target.
        let post = crate::post::Post::new(&device, config.format, config.width, config.height);
        let (world_pipeline, world_pipeline_t, sky_pipeline_hdr, world_fade_pipelines) = if post.is_some() {
            (
                Some(build_geom_pipeline(crate::post::HDR_FORMAT, false)),
                Some(build_geom_pipeline(crate::post::HDR_FORMAT, true)),
                Some(build_sky_pipeline(crate::post::HDR_FORMAT)),
                Some(build_fade_pipelines(crate::post::HDR_FORMAT)),
            )
        } else {
            (None, None, None, None)
        };
        let tiny_pipelines = TinyPipelines::new(
            &device,
            &shader,
            &shadow_shader,
            [&camera_bgl, &tex_bgl, &lights_bgl, &shadow_vp_bgl],
            &[Some(config.format), post.as_ref().map(|_| crate::post::HDR_FORMAT)],
        );

        // Loading-screen pass: the same fullscreen-triangle trick as the sky, drawn alone (no
        // world) while the background loader runs; the uniform carries (time, aspect) for the
        // arc spinner in loading.wgsl.
        let loading_shader = device.create_shader_module(wgpu::include_wgsl!("loading.wgsl"));
        let loading_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("loading bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        // 2x vec4 params: (time, aspect, art aspect, progress) + (mode, reserved…) = 32 B.
        let loading_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("loading uniform"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let loading_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("loading bind"),
            layout: &loading_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: loading_buf.as_entire_binding() }],
        });
        let loading_art_bind =
            make_tex_bind(&device, &tex_bgl, &sampler, [&white, &flat_normal, &black, &black, &black, &black], &no_material_params);
        let loading_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("loading pipeline layout"),
            bind_group_layouts: &[Some(&loading_bgl), Some(&tex_bgl)],
            immediate_size: 0,
        });
        let loading_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("loading pipeline"),
            layout: Some(&loading_layout),
            vertex: wgpu::VertexState {
                module: &loading_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &loading_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let ui = crate::ui::UiPass::new(&device, &queue, config.format);
        let particles = crate::particles::ParticleSystem::new(&device, config.format, DEPTH_FORMAT);
        let ribbons = crate::ribbon::RibbonPass::new(&device, &tex_bgl);
        // Opt-in visible smoke test: `MERCS2_FX_TEST=1` starts a demo smoke plume + fire jet at the
        // origin of the first world drawn (framed by the default orbit camera in
        // `--ecs`/`--animate`). Off by default so no existing path changes.
        let fx_demo_pending = std::env::var("MERCS2_FX_TEST").is_ok();

        Scene {
            window,
            surface,
            device,
            queue,
            config,
            surface_usages,
            gpu,
            capture: Capture::Idle,
            offscreen: None,
            stats: std::cell::Cell::new(FrameStats::default()),
            gfx: None,
            gfx_stencil: None,
            front_layers: Vec::new(),
            movie_pass: None,
            widget_pass: None,
            size,
            pipeline,
            pipeline_t,
            model_alpha: 1.0,
            camera_bgl,
            bone_bgl,
            tex_bgl,
            terrain_views: HashMap::new(),
            no_material_params,
            pixel_samplers: None,
            sampler,
            white,
            flat_normal,
            black,
            depth_view,
            lights_buf,
            lights_bind,
            lights: Vec::new(),
            flares: Vec::new(),
            spot_lights: Vec::new(),
            spot_buf,
            shader_level_gate: true, // `Mercs2.ini` ShaderLevel defaults to 1 (`0x7537ee`). See set_shader_level_gate.
            light_anims: Vec::new(),
            shadow_view,
            cascade_vp_buf,
            shadow_params_buf,
            shadow_vp_bind,
            shadow_pipeline,
            cascade_vps: [glam::Mat4::IDENTITY; SHADOW_CASCADES],
            shadow_configured: false,
            shadow_sun: None,
            caster_gate: None,
            blob_pipeline,
            blob_vbuf,
            blob_cap,
            blob_params_buf,
            blob_bind,
            blobs: Vec::new(),
            models: HashMap::new(),
            hidden_draws: HashMap::new(),
            entity_state: HashMap::new(),
            model_lods: HashMap::new(),
            entity_fade: HashMap::new(),
            entity_lod: HashMap::new(),
            fade_changes: Vec::new(),
            drawn_last: HashSet::new(),
            tiny_models: HashMap::new(),
            tiny_pipelines,
            fade_pipelines,
            world_fade_pipelines,
            entities: HashMap::new(),
            start: std::time::Instant::now(),
            view_cam: None,
            view_shift: glam::Vec2::ZERO,
            view_hfov: None,
            view_record: None,
            terrain_hidden: None,
            hidden_entities: HashSet::new(),
            entity_alpha: HashMap::new(),
            unmade_logged: HashSet::new(),
            sun_intensity: 0.9, // exterior default (matches the previous hardcoded key light)
            ambient: 0.35,
            sky_enabled: false,
            // `GraphicsState`'s initial value; the game passes the live one each frame.
            shadow_base_distance: 0.0,
            frame_atmo_buf,
            atmo: mercs2_formats::atmosphere::Atmosphere::default(),
            sky_pipeline_hdr,
            sky_bgl,
            sky_dome,
            world_pipeline,
            world_pipeline_t,
            geom_shader: shader,
            geom_layout: layout,
            blend_pipelines: HashMap::new(),
            scrub_pipelines: HashMap::new(),
            scrub_packs: HashMap::new(),
            scrub_placed: HashMap::new(),
            scrub_frame: Vec::new(),
            scrub_bones,
            tree_pipelines: HashMap::new(),
            trees: Vec::new(),
            tree_camera,
            tree_camera_bind,
            post,
            sky_buf,
            loading_pipeline,
            loading_buf,
            loading_bind,
            loading_art_bind,
            loading_art_aspect: 0.0,
            ui,
            particles,
            ribbons,
            ribbon_strips: (None, Vec::new()),
            fx_demo_pending,
            last_frame: std::time::Instant::now(),
            frame_dt: 0.0,
            own_dt: None,
            brightness: 0.5,
            render_nodes: Vec::new(),
            decal_feed: None,
        }
    }

    /// Register a [`crate::render_graph::RenderNode`] (reflection / water / decal / sky).
    /// It runs in its declared [`crate::render_graph::PassId`] slot during the `SCENE_ORDER` walk,
    /// handed a fully-populated [`crate::render_graph::PassCtx`] (camera + lights + surface format +
    /// the collected renderable list). Multiple nodes may share a slot (registration order preserved).
    pub fn add_render_node(&mut self, node: Box<dyn crate::render_graph::RenderNode>) {
        self.render_nodes.push(node);
    }

    /// Register the projected-decal pass — a [`DecalNode`] plugged into the canonical
    /// [`crate::render_graph::PassId::Blob`] seam (`render_graph.rs`), so it records after the world
    /// is composited and depth-tests each decal quad against the scene depth. Idempotent-ish: calling
    /// twice registers a second node (avoid). After this, feed live decals each frame via
    /// [`Scene::set_decals`]. This is the first real [`crate::render_graph::RenderNode`] the engine
    /// registers — it exercises the render-graph seam end to end.
    pub fn enable_decals(&mut self) {
        let feed: Rc<RefCell<DecalFeed>> = Rc::new(RefCell::new(DecalFeed::default()));
        let node = DecalNode::new(&self.device, self.config.format, feed.clone());
        self.decal_feed = Some(feed);
        self.render_nodes.push(Box::new(node));
    }

    /// Set this frame's live projected decals (from `mercs2_decal`'s pool: each `DecalInstance`'s
    /// position / normal / tangent / size / category / `alpha()` fade → a [`DecalDraw`]). Builds the
    /// oriented world-space quads CPU-side into the shared feed the [`DecalNode`] draws. No-op if
    /// [`Scene::enable_decals`] was never called. An empty slice clears the decals this frame. A mark whose picture was not
    /// uploaded ([`Scene::set_decal_pictures`]) is not drawn; its picture is in the list this returns.
    pub fn set_decals(&mut self, draws: &[DecalDraw], marks: &[MarkDraw<'_>]) -> Vec<u32> {
        let mut missing = Vec::new();
        if let Some(feed) = &self.decal_feed {
            let mut f = feed.borrow_mut();
            f.verts.clear();
            f.ranges.clear();
            for d in draws {
                f.verts.extend_from_slice(&decal_quad(d));
            }
            let flat = f.verts.len() as u32;
            if flat > 0 {
                f.ranges.push((0, 0, flat));
            }
            for m in marks {
                if !f.pictures.contains_key(&m.picture) {
                    if !missing.contains(&m.picture) {
                        missing.push(m.picture);
                    }
                    continue;
                }
                let start = f.verts.len() as u32;
                for t in m.tris {
                    f.verts.extend_from_slice(&mark_tri(t, glam::Vec3::from(m.facing), m.alpha));
                }
                let count = f.verts.len() as u32 - start;
                if count > 0 {
                    f.ranges.push((m.picture, start, count));
                }
            }
        }
        missing
    }

    /// Hand the decal pass the pictures a mark is drawn with (the texture assets the effect rows name), uploaded once. An error
    /// for the first one that will not upload, or when the pass was not enabled.
    pub fn set_decal_pictures(&mut self, pictures: &[(u32, mercs2_formats::texture::TextureData)]) -> Result<(), String> {
        let feed = self.decal_feed.as_ref().ok_or("the decal pass is not enabled")?;
        for (hash, td) in pictures {
            let view = make_bc_view(&self.device, &self.queue, td, true)
                .ok_or_else(|| format!("the decal picture 0x{hash:08X} ({}x{}) will not upload", td.width, td.height))?;
            feed.borrow_mut().pictures.insert(*hash, view);
        }
        Ok(())
    }

    /// The wgpu device (external overlay layers create their GPU resources against it).
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    /// The queue on [`Self::device`], for work an external layer submits ahead of the frame.
    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// The swapchain color format (external overlay layers must render in it).
    pub fn surface_format(&self) -> wgpu::TextureFormat {
        self.config.format
    }

    /// Provide the real loading-screen background (the shell.wad plate): upload + bind it and
    /// record its aspect; `render_loading` letterboxes it behind the spinner from then on.
    pub fn set_loading_art(&mut self, td: &mercs2_formats::texture::TextureData) {
        if let Some(v) = make_bc_view(&self.device, &self.queue, td, false) {
            let black = &self.black;
            self.loading_art_bind = make_tex_bind(
                &self.device, &self.tex_bgl, &self.sampler, [&v, &self.flat_normal, black, black, black, black],
                &self.no_material_params,
            );
            self.loading_art_aspect = td.width as f32 / td.height.max(1) as f32;
        }
    }

    /// Stage a solid UI rect for this frame's shell/loading pass (surface px, origin top-left).
    pub fn ui_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: [f32; 4]) {
        self.ui.rect(x, y, w, h, color);
    }

    /// Stage a monospace UI text run (8px base glyph × `scale`). Returns the run's pixel width.
    pub fn ui_text(&mut self, x: f32, y: f32, scale: f32, color: [f32; 4], s: &str) -> f32 {
        self.ui.text(x, y, scale, color, s)
    }

    /// Build this frame's Flash movies and Bink movies for [`Self::render_front_end`].
    pub fn prepare_front_end(
        &mut self,
        flash: &[crate::flash::FlashDraw],
        images: &mut dyn crate::gfx_pass::GfxImages,
        movies: &[crate::movie::MovieDraw],
    ) -> Result<(), String> {
        let format = self.config.format.remove_srgb_suffix();
        let gfx = self.gfx.get_or_insert_with(|| crate::gfx_pass::GfxPass::new(&self.device, &self.queue, format));
        gfx.begin();
        for draw in flash {
            gfx.prepare_placed(&self.device, &self.queue, &draw.def, &draw.items, images, draw.place, draw.angle, [self.config.width, self.config.height])?;
        }
        let pass = self
            .movie_pass
            .get_or_insert_with(|| crate::movie_pass::MoviePass::new(&self.device, format, crate::gfx_pass::GfxPass::depth_format()));
        pass.prepare(&self.device, &self.queue, movies, [self.config.width, self.config.height]);
        Ok(())
    }

    /// Add Flash movies read through another image source to the frames [`Self::prepare_front_end`] built:
    /// their layers follow that call's in [`FrontLayer::Flash`] order.
    pub fn prepare_more_flash(&mut self, flash: &[crate::flash::FlashDraw], images: &mut dyn crate::gfx_pass::GfxImages) -> Result<(), String> {
        let gfx = self.gfx.as_mut().ok_or("prepare_more_flash comes after prepare_front_end")?;
        for draw in flash {
            gfx.prepare_placed(&self.device, &self.queue, &draw.def, &draw.items, images, draw.place, draw.angle, [self.config.width, self.config.height])?;
        }
        Ok(())
    }

    /// Build this frame's widget quads ([`crate::widget_pass::quads`]) for [`FrontLayer::Widgets`].
    pub fn prepare_widgets(&mut self, quads: &[crate::widget_pass::WidgetQuad], images: &mut dyn crate::widget_pass::WidgetImages) -> Result<(), String> {
        let format = self.config.format.remove_srgb_suffix();
        let pass = self
            .widget_pass
            .get_or_insert_with(|| crate::widget_pass::WidgetPass::new(&self.device, &self.queue, format, crate::gfx_pass::GfxPass::depth_format()));
        pass.prepare(&self.device, &self.queue, quads, images, [self.config.width, self.config.height])
    }

    /// Have the next world frame ([`Self::render`]) draw the prepared layers over the world, back to
    /// front, under the staged 2D UI: the game's own screens (its fades, its HUD, a cinematic) while
    /// the world is up. They are drawn once; a frame that stages none draws none.
    pub fn stage_front_layers(&mut self, layers: &[FrontLayer]) {
        self.front_layers = layers.to_vec();
    }

    /// The Flash pass's stencil target at the surface's size.
    fn ensure_gfx_stencil(&mut self) {
        let size = [self.config.width, self.config.height];
        if self.gfx_stencil.as_ref().is_none_or(|(at, _)| *at != size) {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("flash stencil"),
                size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: crate::gfx_pass::GfxPass::depth_format(),
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            self.gfx_stencil = Some((size, texture.create_view(&wgpu::TextureViewDescriptor::default())));
        }
    }

    /// Record the prepared `layers`, back to front, onto `target` (the frame's texture): on black
    /// when `clear`, else over what the frame already holds. [`Self::ensure_gfx_stencil`] comes first.
    fn record_front_layers(&self, encoder: &mut wgpu::CommandEncoder, target: &wgpu::Texture, layers: &[FrontLayer], clear: bool) {
        // The Flash and movie pipelines target the surface's format without its sRGB encoding.
        let view = target.create_view(&wgpu::TextureViewDescriptor {
            format: Some(self.config.format.remove_srgb_suffix()),
            ..Default::default()
        });
        let stencil = &self.gfx_stencil.as_ref().expect("ensure_gfx_stencil comes first").1;
        let load = if clear { wgpu::LoadOp::Clear(wgpu::Color::BLACK) } else { wgpu::LoadOp::Load };
        let mut pass = encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("flash pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: stencil,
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
                FrontLayer::Flash(i) => self.gfx.as_ref().expect("prepare_front_end makes the Flash pass").record_frame(&mut pass, i),
                FrontLayer::Movie(i) => self.movie_pass.as_ref().expect("prepare_front_end makes the movie pass").record(&mut pass, i),
                FrontLayer::Widgets(i) => self.widget_pass.as_ref().expect("prepare_widgets makes the widget pass").record(&mut pass, i),
            }
        }
    }

    /// Draw the prepared layers on black, back to front, with nothing else on screen.
    pub fn render_front_end(&mut self, layers: &[FrontLayer]) -> Result<(), SurfaceError> {
        self.ensure_gfx_stencil();
        let output = self.acquire()?;
        let ui_count = self.ui.prepare(&self.device, &self.queue, self.config.width, self.config.height);
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("flash frame") });
        self.record_front_layers(&mut encoder, output.texture(), layers, true);
        if ui_count > 0 {
            // The overlay's pipeline targets the surface's own format.
            let surface_view = output.texture().create_view(&wgpu::TextureViewDescriptor::default());
            self.record_ui(&mut encoder, &surface_view, ui_count);
        }
        let readback = self.encode_capture(&mut encoder, output.texture());
        self.queue.submit(std::iter::once(encoder.finish()));
        self.finish_capture(readback);
        if let FrameTarget::Surface(surface) = output {
            self.queue.present(surface);
        }
        Ok(())
    }

    /// Render the shell MENU frame: the letterboxed plate dimmed (no spinner/bar — the WGSL menu
    /// mode, progress = -1) + this frame's staged UI overlay (`ui_rect`/`ui_text`).
    pub fn render_menu(&mut self, t: f32) -> Result<(), SurfaceError> {
        self.render_loading(t, -1.0)
    }

    /// Render the loading screen alone (no world): the letterboxed shell.wad plate (if
    /// `set_loading_art` was called) over the same dark clear color + the spinner arc.
    /// `t` = seconds since the loading screen appeared (drives the rotation);
    /// `progress` = 0..1 staged-load fraction (fills the plate's bar frame); any staged UI
    /// overlay (`ui_rect`/`ui_text`) is drawn on top (that is how `render_menu` draws the menu).
    pub fn render_loading(&mut self, t: f32, progress: f32) -> Result<(), SurfaceError> {
        self.render_loading_mode(t, progress, 0.0, None)
    }

    /// [`Self::render_menu`] with the external overlay hook (see [`Self::render_with`]) — the
    /// workshop's browse screen draws its GUI over the shell plate through this.
    pub fn render_menu_with(&mut self, t: f32, overlay: Option<Overlay<'_>>) -> Result<(), SurfaceError> {
        self.render_loading_mode(t, -1.0, 0.0, overlay)
    }

    /// Render the BOOT loading screen: black background, the bound art drawn as a centred
    /// pulsing icon (bind the Loading.wad `global_loading_skull`) under an animated gold→green
    /// sheen, arc spinner + gold progress bar (see `loading.wgsl` mode 1). Staged UI overlay
    /// draws on top exactly like `render_loading`.
    pub fn render_boot(&mut self, t: f32, progress: f32) -> Result<(), SurfaceError> {
        self.render_loading_mode(t, progress, 1.0, None)
    }

    fn render_loading_mode(
        &mut self,
        t: f32,
        progress: f32,
        mode: f32,
        overlay: Option<Overlay<'_>>,
    ) -> Result<(), SurfaceError> {
        let aspect = self.config.width as f32 / self.config.height.max(1) as f32;
        self.queue.write_buffer(
            &self.loading_buf,
            0,
            bytemuck::cast_slice(&[
                t, aspect, self.loading_art_aspect, progress,
                mode, 0.0, 0.0, 0.0,
            ]),
        );
        let output = self.acquire()?;
        let view_tex = output.texture().create_view(&wgpu::TextureViewDescriptor::default());
        // Upload this frame's staged UI overlay (menu text etc.) before the pass opens.
        let ui_count = self.ui.prepare(&self.device, &self.queue, self.config.width, self.config.height);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("loading frame") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("loading pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view_tex,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.02, g: 0.02, b: 0.04, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.loading_pipeline);
            pass.set_bind_group(0, &self.loading_bind, &[]);
            pass.set_bind_group(1, &self.loading_art_bind, &[]);
            pass.draw(0..3, 0..1);
            self.ui.draw(&mut pass, ui_count);
        }
        if let Some(f) = overlay {
            f(&self.device, &self.queue, &mut encoder, &view_tex, [self.config.width, self.config.height]);
        }
        let readback = self.encode_capture(&mut encoder, output.texture());
        self.queue.submit(std::iter::once(encoder.finish()));
        self.finish_capture(readback);
        if let FrameTarget::Surface(surface) = output {
            self.queue.present(surface);
        }
        Ok(())
    }

    /// Set an explicit view matrix (+ near/far) for this frame, from a caller-driven camera.
    /// Overrides the default close-orbit auto-camera. The projection is built in `render` from
    /// the current aspect ratio.
    pub fn set_view(&mut self, view: glam::Mat4, near: f32, far: f32) {
        self.view_cam = Some((view, near, far));
        self.view_shift = glam::Vec2::ZERO;
        self.view_hfov = None;
        self.view_record = None;
    }

    /// Set this frame's view from the game's camera: `view` and the per-view record the projection
    /// is built from as `FUN_00858F30` builds it ([`crate::projection::build`]) for the full-screen
    /// gameplay slot of the frame's target.
    pub fn set_view_record(&mut self, view: glam::Mat4, record: crate::projection::ViewRecord) {
        self.set_view(view, record.near, record.far);
        self.view_record = Some(record);
    }

    /// The projection the game's camera gets this frame, `None` before [`Self::set_view_record`].
    pub fn view_projection(&self) -> Option<crate::projection::Projection> {
        let vp = crate::projection::Viewport::full_screen(self.config.width, self.config.height);
        self.view_record.as_ref().map(|r| crate::projection::build(&vp, Some(r)))
    }

    /// Give this frame's view a horizontal field of view of `degrees`, the vertical following from the
    /// aspect ratio; without it the view's vertical field is 45°. Follows [`set_view`](Self::set_view),
    /// which clears it. Retail's camera FOV is horizontal: in the PMC capture `23fe7f38` the viewport's
    /// projection (`+0xB30`) has `m00` = −1.92018 = −cot(55°/2) and `m11` = 2.56, their ratio the
    /// capture's 4:3 aspect.
    pub fn set_view_horizontal_fov(&mut self, degrees: f32) {
        self.view_hfov = Some(degrees);
    }

    /// Move this frame's image centre by `shift` in clip units, so what the camera looks at lands at the
    /// middle of the area side panels leave rather than of the window. Follows [`set_view`](Self::set_view),
    /// which clears it.
    pub fn set_view_shift(&mut self, shift: glam::Vec2) {
        self.view_shift = shift;
    }

    /// Stop drawing terrain, `base` being the base mesh's model, the only terrain not loaded through
    /// [`load_terrain_model`](Self::load_terrain_model); `None` draws it again.
    pub fn set_terrain_hidden(&mut self, scope: WorldScope, base: Option<u32>) {
        self.terrain_hidden = base.map(|b| (scope, b));
    }

    /// Undo [`set_atmosphere`](Self::set_atmosphere): no sky and no haze, the preview a tool draws.
    pub fn clear_atmosphere(&mut self) {
        self.atmo = mercs2_formats::atmosphere::Atmosphere::default();
        self.sky_enabled = false;
    }

    /// `[Render] SkyDetail` (0..=2): the sky dome's grid size ([`crate::atmosphere_regions::SKY_DOME_SIZES`]).
    /// A level outside 0..=2 is an error, as the ini reader clamps it there.
    pub fn set_sky_detail(&mut self, level: u8) -> Result<(), String> {
        let n = *crate::atmosphere_regions::SKY_DOME_SIZES
            .get(usize::from(level))
            .ok_or_else(|| format!("SkyDetail {level} is not 0, 1 or 2"))?;
        self.sky_dome = build_sky_dome(&self.device, n);
        Ok(())
    }

    /// The frame's `FrameAtmosphere` (`haze.wgsl`): atmosphereData and globalLightData, written each
    /// frame before the passes record, for a node outside the scene's pipelines (the water) to bind.
    pub fn frame_atmosphere_buffer(&self) -> &wgpu::Buffer {
        &self.frame_atmo_buf
    }

    /// `Graphics.SetShadowBaseDistance`'s value: the light block's shadow range is its cascade lengths
    /// from the near plane ([`crate::atmosphere_regions::ShadowRange::from_base`]).
    pub fn set_shadow_base_distance(&mut self, base: f32) {
        self.shadow_base_distance = base;
    }

    /// Directional-sun intensity + ambient fill. `intensity = 0` disables the sun entirely (interiors:
    /// no phantom outdoor sun — the room is lit by baked vertex colour + point lights + `ambient`).
    /// Exterior default is `0.9 / 0.35`.
    pub fn set_sun(&mut self, intensity: f32, ambient: f32) {
        self.sun_intensity = intensity;
        self.ambient = ambient;
    }

    /// The tone map's grain texture, `global_noise` (`s2` of `PgToneMappingFP`), uploaded raw. An error
    /// when it will not upload or the scene has no post chain.
    pub fn set_grain_map(&mut self, td: &mercs2_formats::texture::TextureData) -> Result<(), String> {
        let view = make_bc_view(&self.device, &self.queue, td, false)
            .ok_or_else(|| format!("the grain map ({}x{}) will not upload", td.width, td.height))?;
        let post = self.post.as_mut().ok_or("the scene has no post chain to take the grain map")?;
        post.set_grain_map(&self.device, view);
        Ok(())
    }

    /// Set the live atmosphere (the game's `Graphics.Atmosphere.*` model — see
    /// `mercs2_formats::atmosphere`): each frame's constant blocks are built from it, and it enables the
    /// sky, the vertex haze and the HDR/bloom world path.
    pub fn set_atmosphere(&mut self, atmo: mercs2_formats::atmosphere::Atmosphere) {
        self.atmo = atmo;
        self.sky_enabled = true;
    }

    /// Set what world `scope`'s effects draw from: the `vfx` atlas and the `fxdict`'s rectangles. An
    /// error when the atlas will not upload.
    pub fn fx_set_atlas(
        &mut self,
        scope: WorldScope,
        atlas: &mercs2_formats::texture::TextureData,
        rects: &[mercs2_formats::fxdict::FxRect],
    ) -> Result<(), String> {
        let view = make_bc_view(&self.device, &self.queue, atlas, false)
            .ok_or_else(|| format!("the vfx atlas ({}x{}) will not upload", atlas.width, atlas.height))?;
        self.particles.set_atlas(&self.device, scope, &view, rects);
        Ok(())
    }

    /// Whether [`Self::fx_set_atlas`] has run for world `scope`.
    pub fn fx_has_atlas(&self, scope: WorldScope) -> bool {
        self.particles.has_atlas(scope)
    }

    /// Start an authored effect ([`crate::fx_sim`]) in world `scope` at `pos`.
    pub fn fx_start_effect(
        &mut self,
        scope: WorldScope,
        effect: &mercs2_formats::fxdict::EffectContainer,
        starter: crate::fx_sim::Starter,
        pos: [f32; 3],
        repeat: bool,
    ) -> Result<crate::particles::EmitterId, String> {
        self.particles.start_effect(scope, effect, starter, glam::Vec3::from(pos), glam::Quat::IDENTITY, repeat)
    }

    /// A started effect, for its transport.
    pub fn fx_effect_mut(&mut self, id: crate::particles::EmitterId) -> Option<&mut crate::particles::ActiveEffect> {
        self.particles.effect_mut(id)
    }

    /// Take a started effect away at once.
    pub fn fx_remove_effect(&mut self, id: crate::particles::EmitterId) {
        self.particles.remove_effect(id);
    }

    /// Register a named particle-effect template (key = effect name hash, as Lua's `StartEmitter`
    /// names them).
    pub fn fx_register(&mut self, name_hash: u32, desc: crate::particles::EmitterDesc) {
        self.particles.register_template(name_hash, desc);
    }

    /// Start a registered effect in world `scope` at a position (mirrors `ObjectState.StartEmitter`).
    /// `None` if no template with that hash is registered.
    pub fn fx_start(&mut self, scope: WorldScope, name_hash: u32, pos: [f32; 3]) -> Option<crate::particles::EmitterId> {
        self.particles.start_emitter(scope, name_hash, glam::Vec3::from(pos))
    }

    /// Start an ad-hoc effect from an explicit descriptor in world `scope` at a position.
    pub fn fx_start_desc(&mut self, scope: WorldScope, desc: crate::particles::EmitterDesc, pos: [f32; 3]) -> crate::particles::EmitterId {
        self.particles.start_emitter_desc(scope, desc, glam::Vec3::from(pos))
    }

    /// Stop a started effect (ceases spawning; live particles finish). Mirrors `StopEmitter`.
    pub fn fx_stop(&mut self, id: crate::particles::EmitterId) {
        self.particles.stop_emitter(id);
    }

    /// Live emitter count (diagnostic).
    pub fn fx_active_count(&self) -> usize {
        self.particles.active_emitter_count()
    }

    /// Set model opacity (1.0 = opaque). Below 1 the geometry renders alpha-blended WITHOUT writing
    /// depth, so it goes see-through and stops occluding the bone-highlight glow behind it — the
    /// Skeleton workbench uses this to make the skeleton visible through the mesh.
    pub fn set_model_alpha(&mut self, a: f32) {
        self.model_alpha = a.clamp(0.0, 1.0);
    }

    /// Set world `scope`'s authored static environmental glow cards (`global_particle_env_godray2`
    /// etc.). Replaces any prior set; an empty slice clears them. Rendered as additive soft
    /// billboards in the transparent FX pass (see `particles::GlowCard`).
    pub fn set_glow_cards(&mut self, scope: WorldScope, cards: &[crate::particles::GlowCard]) {
        self.particles.set_glow_cards(scope, cards);
    }

    /// Number of world `scope`'s glow cards (diagnostic).
    pub fn glow_card_count(&self, scope: WorldScope) -> usize {
        self.particles.glow_card_count(scope)
    }

    /// Set the world-space dynamic light set (harvested from `LightObject` COMPs via
    /// `mercs2_formats::placement::light_inventory` → [`GpuLight`]). The full set is retained; each
    /// frame `render` uploads the [`MAX_LIGHTS`] nearest to the camera. Call once after world load
    /// (lights are static placements) or whenever the set changes. Empty = sun/ambient only.
    pub fn set_lights(&mut self, lights: Vec<GpuLight>) {
        self.lights = lights;
    }

    /// The flares of the awake entities with a `FlareObject` row, each at its world position; the frame's
    /// camera places and sizes them ([`crate::flare::flare_constants`]) and the post chain draws them.
    pub fn set_flares(&mut self, flares: Vec<crate::flare::FlareInput>) {
        self.flares = flares;
    }

    /// The flare pass's `flareMap` (s0), the shipped `radial_flare`, uploaded raw. An error when it will not
    /// upload or the scene has no post chain.
    pub fn set_flare_map(&mut self, td: &mercs2_formats::texture::TextureData) -> Result<(), String> {
        let view = make_bc_view(&self.device, &self.queue, td, false)
            .ok_or_else(|| format!("the flare map ({}x{}) will not upload", td.width, td.height))?;
        let post = self.post.as_mut().ok_or("the scene has no post chain to take the flare map")?;
        post.set_flare_map(&self.device, view);
        Ok(())
    }

    /// Set the per-pixel SPOT light set (`_sl` / `_pl_sl` class). Empty by default (point lights only).
    /// Uploaded (capped to [`MAX_SPOT`]) into the group-3 spot uniform each frame; the shader evaluates
    /// them when the ShaderLevel gate ([`Scene::set_shader_level_gate`]) is on.
    pub fn set_spot_lights(&mut self, spots: Vec<SpotLightGpu>) {
        self.spot_lights = spots;
    }

    /// Set the ShaderLevel gate (`DAT_00dfc345`, [`crate::options::shader_level_gate`]). The exe's draw
    /// picks its pixel shader at `[0x197BA40 + 4·(material + 0x182 + class)]` with `class` = the draw
    /// context's `[+0x2A0]` forced to 0 when the byte is 0 (`0x855630`–`0x8556A6`), and the byte also
    /// selects the `shader3Low.bin` store. The port has no per-draw light class: with the gate on every
    /// point and spot light in range reaches every pixel (a stand-in for `[+0x2A0]`).
    pub fn set_shader_level_gate(&mut self, on: bool) {
        self.shader_level_gate = on;
    }

    /// Set the runtime light tweens (`Rt{Light,Color,Alpha}Animation` analog). Applied each frame in
    /// `render` before the light set is uploaded (the `FUN_00675e50` master-update analog). Empty =
    /// static lights. See [`LightAnim`] (retail descriptor decode is confirm-live — DEFERRED.md).
    pub fn set_light_animations(&mut self, anims: Vec<LightAnim>) {
        self.light_anims = anims;
    }

    /// Aim the **4-cascade** directional shadow atlas for this frame. `center` = the world focus the
    /// cascades are centred on (typically the player); `dir` = the key light's travel direction (FROM
    /// the light TOWARD the scene, downward-ish); `half_extent` = half the width (m) of the TIGHTEST
    /// cascade (cascade 0). The remaining cascades cover geometrically larger areas
    /// ([`CASCADE_SPLIT_FACTORS`]) at the same 1024² tile resolution, so the shadowed radius grows
    /// near→far — the engine realization of the exe's `while(i<4)` cascade emit (`FUN_00468ca0`,
    /// shadow_code_map.md §4). Builds a self-consistent LH light view-proj per cascade (`look_at_lh` *
    /// `orthographic_lh`, NO camera X-flip — the main shader projects true world space with these) and
    /// uploads all four (packed for the color pass, padded for the shadow pass). Call each frame.
    pub fn set_shadow(&mut self, center: [f32; 3], dir: [f32; 3], half_extent: f32) {
        let c = glam::Vec3::from(center);
        let mut d = glam::Vec3::from(dir);
        if d.length_squared() < 1e-8 {
            d = glam::Vec3::new(0.0, -1.0, 0.0);
        }
        d = d.normalize();
        // Guard against dir ∥ up: pick +Z as the up reference when the light is near-vertical.
        let up = if d.dot(glam::Vec3::Y).abs() > 0.99 { glam::Vec3::Z } else { glam::Vec3::Y };

        let extents = cascade_half_extents(half_extent.max(0.01));
        // Color-pass uniform: 4 tight mat4 (256 B) + params vec4.
        let mut params = vec![0f32; SHADOW_CASCADES * 16 + 4];
        for (c_idx, &he) in extents.iter().enumerate() {
            // Push the eye back proportionally to the cascade box so the near/far depth range always
            // brackets the casters that fall inside this cascade.
            let distance = (he * 3.0).max(40.0);
            let eye = c - d * distance;
            let view = glam::Mat4::look_at_lh(eye, c, up);
            let proj = glam::Mat4::orthographic_lh(-he, he, -he, he, 0.1, 2.0 * distance);
            let vp = proj * view;
            self.cascade_vps[c_idx] = vp;
            let cols = vp.to_cols_array();
            // Shadow pass: padded (256 B stride) for dynamic-offset binding.
            self.queue
                .write_buffer(&self.cascade_vp_buf, c_idx as u64 * CASCADE_STRIDE, bytemuck::cast_slice(&cols));
            // Color pass: tight array<mat4,4>.
            params[c_idx * 16..c_idx * 16 + 16].copy_from_slice(&cols);
        }
        let base = SHADOW_CASCADES * 16;
        params[base + 2] = SHADOW_CASCADES as f32;
        params[base + 3] = 1.0; // configured
        self.queue.write_buffer(&self.shadow_params_buf, 0, bytemuck::cast_slice(&params));
        self.shadow_configured = true;
        self.shadow_sun = None;
        self.caster_gate = None;
    }

    /// Shadow along `dir`, the shadow sun's travel direction, over the camera's own view: each frame fits the
    /// four cascades to the view-depth slabs of the shadow base distance
    /// ([`crate::atmosphere_regions::shadow_cascades`]) and takes the casters whose bounds, swept down past
    /// `ground`, the height under the camera, reach them ([`crate::atmosphere_regions::CasterGate`]). The
    /// game's way; [`Self::set_shadow`] is a tool's.
    pub fn set_shadow_sun(&mut self, dir: [f32; 3], ground: f32) {
        self.shadow_sun = Some((glam::Vec3::from(dir), ground));
        self.shadow_configured = true;
    }

    /// Fit and upload the frame's cascades for [`Self::set_shadow_sun`]. `proj` is the view-to-clip matrix.
    fn fit_shadow_cascades(&mut self, dir: glam::Vec3, view: glam::Mat4, proj: glam::Mat4, range: &crate::atmosphere_regions::ShadowRange) {
        let to_world = view.inverse();
        let eye = to_world.w_axis.truncate();
        // The frustum's corners at view depths `near` and `far`.
        let corners = |near: f32, far: f32| -> [glam::Vec3; 8] {
            std::array::from_fn(|i| {
                let ndc = [if i & 1 == 0 { -1.0 } else { 1.0 }, if i & 2 == 0 { -1.0 } else { 1.0 }];
                let ray = glam::Vec3::new((ndc[0] - proj.z_axis.x) / proj.x_axis.x, (ndc[1] - proj.z_axis.y) / proj.y_axis.y, 1.0);
                eye + to_world.transform_vector3(ray * if i & 4 == 0 { near } else { far })
            })
        };
        let (frustum, slabs) = (corners(range.near, range.end), range.slabs().map(|[a, b]| corners(a, b)));
        self.cascade_vps = crate::atmosphere_regions::shadow_cascades(eye, dir, &frustum, &slabs);
        self.caster_gate = Some(crate::atmosphere_regions::CasterGate::new(eye, &frustum, &slabs));
        let mut params = [0f32; SHADOW_CASCADES * 16 + 4];
        for (c, vp) in self.cascade_vps.iter().enumerate() {
            let cols = vp.to_cols_array();
            self.queue.write_buffer(&self.cascade_vp_buf, c as u64 * CASCADE_STRIDE, bytemuck::cast_slice(&cols));
            params[c * 16..c * 16 + 16].copy_from_slice(&cols);
        }
        params[SHADOW_CASCADES * 16..].copy_from_slice(&[0.0, 1.0, SHADOW_CASCADES as f32, 1.0]);
        self.queue.write_buffer(&self.shadow_params_buf, 0, bytemuck::cast_slice(&params));
    }

    /// Upload a model's geometry + materials into world `scope`'s store, keyed by hash. Idempotent per
    /// world and hash.
    pub fn load_model(
        &mut self,
        scope: WorldScope,
        hash: u32,
        verts: &[Vertex],
        indices: &[u32],
        draws: &[mesh::DrawGroup],
        textures: &TexMap,
        skin: &mesh::SkinData,
    ) {
        // New geometry under the hash: its LOD fields, if it has any, come with it (`set_model_lod`).
        // Geometry already resident stays, and so do the fields it came with.
        if load_action(self.models.contains_key(&(scope, hash)), false, false) == LoadAction::Upload {
            self.model_lods.remove(&(scope, hash));
        }
        self.load_model_inner((scope, hash), verts, indices, draws, textures, skin, false);
    }

    /// [`Self::load_model`] for a model loaded with its whole LOD chain, `lod` its distance-LOD fields
    /// ([`Self::set_model_lod`]). Geometry resident under the hash without LOD fields is a nearest-level
    /// load of the same model (a boot loader that keeps one level): the chain replaces it, so the result
    /// does not depend on which load came first.
    pub fn load_model_chain(
        &mut self,
        scope: WorldScope,
        hash: u32,
        verts: &[Vertex],
        indices: &[u32],
        draws: &[mesh::DrawGroup],
        textures: &TexMap,
        skin: &mesh::SkinData,
        lod: crate::model::LodModel,
    ) {
        let resident = self.models.contains_key(&(scope, hash));
        if load_action(resident, self.model_lods.contains_key(&(scope, hash)), true) == LoadAction::Replace {
            self.models.remove(&(scope, hash));
        }
        self.load_model_inner((scope, hash), verts, indices, draws, textures, skin, false);
        self.set_model_lod(scope, hash, lod);
    }

    /// The bounding sphere of model `hash` kept under `scope`, `(centre, radius)`, as an entity at the
    /// origin draws it: its rest pose's ([`rest_bounds`]), through the model's fit.
    pub fn model_bounds(&self, scope: WorldScope, hash: u32) -> Option<(glam::Vec3, f32)> {
        let mg = self.models.get(&(scope, hash))?;
        let scale = mg.fit.x_axis.truncate().length();
        Some((mg.fit.transform_point3(mg.bounds.0), mg.bounds.1 * scale))
    }

    /// The height of model `hash`'s lowest rest vertex as an entity at the origin draws it: [`rest_bounds`]'s
    /// lowest point through the model's fit. The fit is a uniform scale and a shift, so `y` maps alone.
    pub fn model_lowest_y(&self, scope: WorldScope, hash: u32) -> Option<f32> {
        let mg = self.models.get(&(scope, hash))?;
        Some(mg.fit.transform_point3(glam::Vec3::new(0.0, mg.lowest, 0.0)).y)
    }

    /// Whether a terrain cell's texture `hash` is already uploaded in `scope`, so a later cell need not
    /// read it.
    pub fn has_terrain_view(&self, scope: WorldScope, hash: u32) -> bool {
        self.terrain_views.contains_key(&(scope, hash))
    }

    /// Drop everything world `scope` uploaded and placed: its models, entities and their render state,
    /// hidden draws, terrain textures, ground cover and trees. For a world that is discarded.
    pub fn forget_scope(&mut self, scope: WorldScope) {
        self.models.retain(|(s, _), _| *s != scope);
        self.entities.retain(|(s, _), _| *s != scope);
        self.entity_state.retain(|(s, _), _| *s != scope);
        self.model_lods.retain(|(s, _), _| *s != scope);
        self.entity_fade.retain(|(s, _), _| *s != scope);
        self.entity_lod.retain(|(s, _), _| *s != scope);
        self.fade_changes.retain(|(s, _, _)| *s != scope);
        self.tiny_models.retain(|(s, _), _| *s != scope);
        self.hidden_draws.retain(|(s, _), _| *s != scope);
        self.hidden_entities.retain(|(s, _)| *s != scope);
        self.entity_alpha.retain(|(s, _), _| *s != scope);
        self.terrain_views.retain(|(s, _), _| *s != scope);
        self.scrub_packs.retain(|(s, _), _| *s != scope);
        self.scrub_placed.retain(|(s, _), _| *s != scope);
        self.trees.retain(|t| t.scope != scope);
        self.particles.forget_scope(scope);
        if self.terrain_hidden.is_some_and(|(s, _)| s == scope) {
            self.terrain_hidden = None;
        }
    }

    /// Upload a hi-res terrainmesh TILE — same as [`Self::load_model`], and hidden with the terrain by
    /// [`Self::set_terrain_hidden`]. Its ground draws ([`mesh::DrawGroup::ground`]) bind their
    /// `PgTerrainMesh*` textures and constants; its overlays are ordinary material draws.
    pub fn load_terrain_model(
        &mut self,
        scope: WorldScope,
        hash: u32,
        verts: &[Vertex],
        indices: &[u32],
        draws: &[mesh::DrawGroup],
        textures: &TexMap,
        skin: &mesh::SkinData,
    ) {
        self.load_model_inner((scope, hash), verts, indices, draws, textures, skin, true);
    }

    fn load_model_inner(
        &mut self,
        (scope, hash): (WorldScope, u32),
        verts: &[Vertex],
        indices: &[u32],
        draws: &[mesh::DrawGroup],
        textures: &TexMap,
        skin: &mesh::SkinData,
        terrain_blend: bool,
    ) {
        if self.models.contains_key(&(scope, hash)) {
            return;
        }
        // Every texture uploads as its raw bytes (`Unorm`): the exe's samplers leave `SRGBTEXTURE`
        // (sampler state 11) at its default 0 (state table at `0xB975C8`; no call site sets it), so the
        // shaders read the stored values, diffuse included.
        // What each draw binds, by its pixel shader's samplers (`render::material_slots`). A terrain
        // ground draw's stages are not a model material's: it binds its global map and layers in the
        // diffuse, normal and specular slots.
        let slots: Vec<crate::render::MaterialSlots> = draws
            .iter()
            .map(|d| {
                if let Some(g) = &d.ground {
                    return crate::render::MaterialSlots {
                        diffuse: Some(g.global),
                        normal: g.layers[0],
                        slot1: g.layers[1],
                        slot1_role: crate::render::Slot1Role::None,
                        output_alpha: None,
                        light_terms: Default::default(),
                    };
                }
                let samplers = self.pixel_samplers.as_ref().unwrap_or_else(|| {
                    panic!("model 0x{hash:08X}: Scene::set_pixel_samplers was not called before loading a model")
                });
                crate::render::material_slots(d, samplers).unwrap_or_else(|e| panic!("model 0x{hash:08X}: {e}"))
            })
            .collect();
        // Cells share their layers, detail map and overlay textures, and hold them for the scene's life.
        // A cell's global map is its own.
        let own: HashSet<u32> = draws.iter().filter_map(|d| Some(d.ground.as_ref()?.global)).collect();
        let mut views: HashMap<u32, wgpu::TextureView> = HashMap::new();
        for (h, td) in textures {
            if let Some(v) = make_bc_view(&self.device, &self.queue, td, false) {
                if terrain_blend && !own.contains(h) {
                    self.terrain_views.insert((scope, *h), v);
                } else {
                    views.insert(*h, v);
                }
            } else if std::env::var("MERCS2_TEXDBG").is_ok() {
                eprintln!(
                    "[texdbg] make_bc_view FAILED for 0x{h:08X}: {}x{} fmt={:?} {}mips {}B",
                    td.width, td.height, td.format, td.mip_count, td.all_mips.len()
                );
            }
        }
        let mut tex_binds = vec![{
            let black = &self.black;
            make_tex_bind(
                &self.device, &self.tex_bgl, &self.sampler, [&self.white, &self.flat_normal, black, black, black, black],
                &self.no_material_params,
            )
        }];
        let mut draw_calls: Vec<DrawCall> = Vec::new();
        for (d, s) in draws.iter().zip(&slots) {
            let idx = tex_binds.len();
            {
                let view = |h: Option<u32>| h.and_then(|h| views.get(&h).or_else(|| self.terrain_views.get(&(scope, h))));
                let black = &self.black;
                let (bound, params) = match &d.ground {
                    Some(g) => (
                        [
                            view(s.diffuse).unwrap_or(&self.white),
                            view(s.normal).unwrap_or(black),
                            view(s.slot1).unwrap_or(black),
                            view(g.layers[2]).unwrap_or(black),
                            view(g.layers[3]).unwrap_or(black),
                            view(g.detail).unwrap_or(black),
                        ],
                        crate::render::ground_params(&self.device, &d.material_data, g),
                    ),
                    None => (
                        [
                            view(s.diffuse).unwrap_or(&self.white),
                            view(s.normal).unwrap_or(&self.flat_normal),
                            view(s.slot1).unwrap_or(black),
                            black,
                            black,
                            black,
                        ],
                        match d.scrub {
                            Some(depths) => crate::render::scrub_params(&self.device, d, depths, s.slot1_role, s.output_alpha, s.light_terms),
                            None => crate::render::material_params(&self.device, d.material_flags, &d.material_data, s.slot1_role, s.output_alpha, s.light_terms),
                        },
                    ),
                };
                tex_binds.push(make_tex_bind(&self.device, &self.tex_bgl, &self.sampler, bound, &params));
            }
            let blend = s.output_alpha.map(|_| {
                let rt = mercs2_formats::texture::runtime_material_flags(d.material_flags);
                (mercs2_formats::texture::material_blend_state(rt), crate::render::material_cull(d.material_flags))
            });
            if let Some(key) = blend.filter(|_| d.scrub.is_none()) {
                self.ensure_blend_pipelines(key).unwrap_or_else(|e| panic!("model 0x{hash:08X}: {e}"));
            }
            draw_calls.push(DrawCall {
                index_start: d.index_start,
                index_count: d.index_count,
                bind: idx,
                lod_mask: d.lod_mask,
                node: d.node,
                blend,
                casts: casts_shadow(d),
            });
        }

        let vbytes: &[u8] = bytemuck::cast_slice(verts);
        let vbuf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene vbuf"),
            size: vbytes.len() as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::VERTEX,
            mapped_at_creation: true,
        });
        vbuf.slice(..).get_mapped_range_mut().expect("the vertex buffer is mapped at creation").copy_from_slice(vbytes);
        vbuf.unmap();

        let (ibuf, nindices) = if indices.is_empty() {
            (None, 0)
        } else {
            let ibytes: &[u8] = bytemuck::cast_slice(indices);
            let b = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("scene ibuf"),
                size: ibytes.len() as wgpu::BufferAddress,
                usage: wgpu::BufferUsages::INDEX,
                mapped_at_creation: true,
            });
            b.slice(..).get_mapped_range_mut().expect("the index buffer is mapped at creation").copy_from_slice(ibytes);
            b.unmap();
            (Some(b), indices.len() as u32)
        };

        let fit = glam::Mat4::from_scale(glam::Vec3::splat(skin.scale))
            * glam::Mat4::from_translation(-glam::Vec3::from(skin.center));
        // The palette covers every joint the VERTS reference (see `rest_palette`): a short one makes
        // those verts read a zero matrix on the GPU and collapse onto the origin (the "smooshed spike").
        let rest = skin.rest_palette(verts).unwrap_or_else(|e| panic!("model 0x{hash:08X}: {e}"));
        let bone_count = rest.len();
        let (centre, radius, half_box, lowest) = rest_bounds(verts, &rest, !skin.rig.is_empty());

        self.models.insert(
            (scope, hash),
            ModelGpu {
                vbuf,
                ibuf,
                nindices,
                nverts: verts.len() as u32,
                draw_calls,
                tex_binds,
                bone_count,
                rest,
                fit,
                terrain_blend,
                bounds: (centre, radius),
                half_box,
                lowest,
                parts: terrain_parts(draws, verts, indices, !skin.rig.is_empty()),
            },
        );
    }

    /// Build the blended pipelines for `key` in every target format the colour pass draws into (the
    /// swapchain, and the HDR target when the post chain is up), once.
    fn ensure_blend_pipelines(&mut self, key: BlendKey) -> Result<(), String> {
        let blend = crate::render::wgpu_blend(key.0)?;
        let formats: Vec<wgpu::TextureFormat> =
            std::iter::once(self.config.format).chain(self.post.as_ref().map(|_| crate::post::HDR_FORMAT)).collect();
        for format in formats {
            if !self.blend_pipelines.contains_key(&(format, key)) {
                let target = GeomTarget { format, blend, depth_write: false, cull: key.1, pass: GeomPass::Normal };
                let p = geom_pipeline(&self.device, &self.geom_layout, &self.geom_shader, GeomKind::Model, target);
                self.blend_pipelines.insert((format, key), p);
            }
        }
        Ok(())
    }

    /// Whether a ground cover pack is uploaded in `scope`.
    pub fn has_scrub(&self, scope: WorldScope, hash: u32) -> bool {
        self.scrub_packs.contains_key(&(scope, hash))
    }

    /// Upload a ground cover pack into world `scope`. Its textures join the ones that world's terrain
    /// cells share; `textures` holds those no earlier cell or pack of it brought.
    pub fn load_scrub(&mut self, scope: WorldScope, hash: u32, geometry: mesh::ScrubGeometry, textures: &TexMap) {
        if self.scrub_packs.contains_key(&(scope, hash)) {
            return;
        }
        let mesh::ScrubGeometry { verts, indices, draws, instances, patches } = geometry;
        if instances.is_empty() {
            self.scrub_packs.insert((scope, hash), ScrubPack { instances: None, meshes: Vec::new(), patches, placed: 0 });
            return;
        }
        self.load_model_inner((scope, hash), &verts, &indices, &draws, textures, &mesh::SkinData::identity(), true);
        let bytes: &[u8] = bytemuck::cast_slice(&instances);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scrub instances"),
            size: bytes.len() as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::VERTEX,
            mapped_at_creation: true,
        });
        buffer.slice(..).get_mapped_range_mut().expect("the buffer is mapped at creation").copy_from_slice(bytes);
        buffer.unmap();
        let meshes: Vec<ScrubMeshGpu> = draws
            .iter()
            .zip(&self.models[&(scope, hash)].draw_calls)
            .map(|(d, dc)| ScrubMeshGpu {
                depths: d.scrub.expect("build_scrub marks every draw"),
                bind: dc.bind,
                indices: dc.index_start..dc.index_start + dc.index_count,
                cull: crate::render::material_cull(d.material_flags),
                blend: dc.blend.map(|(blend, _)| blend),
            })
            .collect();
        for m in &meshes {
            self.ensure_scrub_pipelines(hash, (None, m.cull));
            if m.blend.is_some() {
                self.ensure_scrub_pipelines(hash, (m.blend, m.cull));
            }
        }
        self.scrub_packs.insert((scope, hash), ScrubPack { instances: Some(buffer), meshes, patches, placed: 0 });
    }

    /// Build the ground cover pipelines for `key` in every target format the colour pass draws into, once.
    fn ensure_scrub_pipelines(&mut self, hash: u32, key: ScrubPipelineKey) {
        let formats: Vec<wgpu::TextureFormat> =
            std::iter::once(self.config.format).chain(self.post.as_ref().map(|_| crate::post::HDR_FORMAT)).collect();
        for format in formats {
            if self.scrub_pipelines.contains_key(&(format, key)) {
                continue;
            }
            let (blend, cull) = key;
            // A mesh that can blend carries its fade in its output alpha on solid draws too, where it
            // means nothing: those keep the target's alpha, as a blended draw does (`render::wgpu_blend`).
            let state = match blend {
                Some(b) => crate::render::wgpu_blend(b).unwrap_or_else(|e| panic!("scrub 0x{hash:08X}: {e}")),
                None => wgpu::BlendState {
                    color: wgpu::BlendComponent::REPLACE,
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::Zero,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                },
            };
            let target = GeomTarget { format, blend: state, depth_write: blend.is_none(), cull, pass: GeomPass::Normal };
            let p = geom_pipeline(&self.device, &self.geom_layout, &self.geom_shader, GeomKind::Scrub, target);
            self.scrub_pipelines.insert((format, key), p);
        }
    }

    /// Upload a tree species' billboard, as model `key`, with room for `capacity` trees. Billboards are
    /// alpha-tested and keep the target's alpha, as solid ground cover does.
    pub fn load_trees(&mut self, scope: WorldScope, key: u32, geometry: &mesh::TreeGeometry, textures: &TexMap, capacity: usize) {
        assert!(!self.models.contains_key(&(scope, key)), "tree species 0x{key:08X} collides with a loaded model");
        let draws = std::slice::from_ref(&geometry.draw);
        self.load_model(scope, key, &geometry.verts, &geometry.indices, draws, textures, &mesh::SkinData::identity());
        let formats: Vec<wgpu::TextureFormat> =
            std::iter::once(self.config.format).chain(self.post.as_ref().map(|_| crate::post::HDR_FORMAT)).collect();
        for format in formats {
            if self.tree_pipelines.contains_key(&format) {
                continue;
            }
            let blend = wgpu::BlendState {
                color: wgpu::BlendComponent::REPLACE,
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            };
            let target = GeomTarget { format, blend, depth_write: true, cull: None, pass: GeomPass::Normal };
            let p = geom_pipeline(&self.device, &self.geom_layout, &self.geom_shader, GeomKind::Billboard, target);
            self.tree_pipelines.insert(format, p);
        }
        let instances = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tree instances"),
            size: (capacity * std::mem::size_of::<mesh::TreeInstance>()) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.trees.push(TreeBatch { scope, key, instances, count: 0 });
    }

    /// The trees of species `key` in world `scope` that draw as billboards.
    pub fn set_trees(&mut self, scope: WorldScope, key: u32, trees: &[mesh::TreeInstance]) {
        let batch = self
            .trees
            .iter_mut()
            .find(|t| t.scope == scope && t.key == key)
            .unwrap_or_else(|| panic!("tree species 0x{key:08X} set before it loaded"));
        batch.count = trees.len() as u32;
        self.queue.write_buffer(&batch.instances, 0, bytemuck::cast_slice(trees));
    }

    /// Record world `scope`'s billboards into `pass`.
    fn draw_trees<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, scope: WorldScope, format: wgpu::TextureFormat) {
        for t in self.trees.iter().filter(|t| t.scope == scope && t.count > 0) {
            let Some(p) = self.tree_pipelines.get(&format) else {
                panic!("no billboard pipeline into {format:?}")
            };
            let model = &self.models[&(scope, t.key)];
            let dc = &model.draw_calls[0];
            pass.set_pipeline(p);
            pass.set_bind_group(0, &self.tree_camera_bind, &[]);
            pass.set_bind_group(1, &model.tex_binds[dc.bind], &[]);
            pass.set_bind_group(2, &self.scrub_bones, &[]);
            pass.set_vertex_buffer(0, model.vbuf.slice(..));
            pass.set_vertex_buffer(1, t.instances.slice(..));
            pass.set_index_buffer(model.ibuf.as_ref().expect("a billboard has indices").slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(dc.index_start..dc.index_start + dc.index_count, 0, 0..t.count);
            self.count_draw(dc.index_count / 3, t.count);
        }
    }

    /// Place a pack loaded in world `scope` as that world's entity `key`, at its cell's position.
    pub fn place_scrub(&mut self, scope: WorldScope, key: u32, hash: u32, pos: [f32; 3]) {
        let pack = self.scrub_packs.get_mut(&(scope, hash)).unwrap_or_else(|| panic!("ground cover 0x{hash:08X} placed before it loaded"));
        pack.placed += 1;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scrub camera"),
            size: CAMERA_UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scrub camera bind"),
            layout: &self.camera_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }],
        });
        self.scrub_placed.insert((scope, key), PlacedScrub { hash, pos: glam::Vec3::from(pos), buffer, bind });
    }

    /// Take world `scope`'s entity `key`'s ground cover away, and its pack with the last placement of it.
    pub fn remove_scrub(&mut self, scope: WorldScope, key: u32) {
        let Some(placed) = self.scrub_placed.remove(&(scope, key)) else { return };
        let Some(pack) = self.scrub_packs.get_mut(&(scope, placed.hash)) else { return };
        pack.placed -= 1;
        if pack.placed == 0 {
            self.scrub_packs.remove(&(scope, placed.hash));
            self.unload_model(scope, placed.hash);
        }
    }

    /// World `scope`'s ground cover draws of this frame ([`scrub_blended`]), and their camera uniforms.
    fn prepare_scrub(&mut self, scope: WorldScope, view: glam::Mat4, view_proj: glam::Mat4, cam_world: glam::Vec3, planes: &[glam::Vec4; 6]) {
        let mut draws = std::mem::take(&mut self.scrub_frame);
        draws.clear();
        for (key, placed) in self.scrub_placed.iter().filter(|((s, _), _)| *s == scope) {
            let Some(pack) = self.scrub_packs.get(&(scope, placed.hash)) else { continue };
            let first = draws.len();
            for patch in &pack.patches {
                if !sphere_in_view(planes, placed.pos + glam::Vec3::from(patch.centre), patch.radius) {
                    continue;
                }
                let depth = view.transform_point3(placed.pos + glam::Vec3::from(patch.origin)).z;
                for range in &patch.ranges {
                    if let Some(blended) = scrub_blended(pack.meshes[range.mesh as usize].depths, depth, patch.radius) {
                        draws.push(ScrubFrameDraw { key: *key, range: *range, blended });
                    }
                }
            }
            if draws.len() > first {
                let model = glam::Mat4::from_translation(placed.pos);
                self.queue.write_buffer(&placed.buffer, 0, bytemuck::cast_slice(&self.camera_uniform(view_proj * model, model, cam_world)));
            }
        }
        self.scrub_frame = draws;
    }

    /// Record this frame's ground cover into `pass`: the solid draws, or the blended ones.
    fn draw_scrub<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, format: wgpu::TextureFormat, blended: bool) {
        for d in self.scrub_frame.iter().filter(|d| d.blended == blended) {
            let placed = &self.scrub_placed[&d.key];
            let pack = &self.scrub_packs[&(d.key.0, placed.hash)];
            let (Some(model), Some(instances)) = (self.models.get(&(d.key.0, placed.hash)), &pack.instances) else { continue };
            let m = &pack.meshes[d.range.mesh as usize];
            let key = (if blended { m.blend } else { None }, m.cull);
            let Some(p) = self.scrub_pipelines.get(&(format, key)) else {
                panic!("ground cover 0x{:08X}: no pipeline for {key:?} into {format:?}", placed.hash)
            };
            pass.set_pipeline(p);
            pass.set_bind_group(0, &placed.bind, &[]);
            pass.set_bind_group(1, &model.tex_binds[m.bind], &[]);
            pass.set_bind_group(2, &self.scrub_bones, &[]);
            pass.set_vertex_buffer(0, model.vbuf.slice(..));
            pass.set_vertex_buffer(1, instances.slice(..));
            pass.set_index_buffer(model.ibuf.as_ref().expect("a pack has indices").slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(m.indices.clone(), 0, d.range.first_instance..d.range.first_instance + d.range.instance_count);
            self.count_draw((m.indices.end - m.indices.start) / 3, d.range.instance_count);
        }
    }

    /// The selector `0x477240`, the fade `0x477490` and the colour driver's fade copy for every entity of
    /// a LOD model in `items`, the first `in_view` of which the colour pass draws: the box metric of the
    /// model's posed box through the entity's world matrix and `view`, the rung and view state for the
    /// slot's `k`, the fade on the entity's range (every model-class object has `ro+0x10` bit 7, the
    /// smooth fade), the three record alphas with the object's instance alpha `ro+0x19C` ([`Self::set_entity_alpha`]).
    /// The steady-state writer (`FUN_00466A00`, `0x466AC7`–`0x466B03`) rebuilds the range from
    /// the wake radius the frame after the copy changed and passed 0.9999.
    fn select_lods(&mut self, scope: WorldScope, items: &[DrawItem], in_view: usize, view: glam::Mat4, k: f32) {
        use crate::render_state as rs;
        self.entity_lod.clear();
        let view_rows = view.to_cols_array();
        for (i, (e, entity_model, model_hash, _)) in items.iter().enumerate() {
            // The items of a LOD model are those with a render object, a loaded model and a fade (`draw_snapshot`).
            let (Some(lod), Some(model), Some(f)) = (self.model_lods.get(&(scope, *model_hash)), self.models.get(&(scope, *model_hash)), self.entity_fade.get_mut(&(scope, *e))) else { continue };
            let world = (*entity_model * model.fit).to_cols_array();
            let metric = rs::metric_box(&world, &view_rows, lod.posed_box.0, lod.posed_box.1);
            let sel = rs::select(metric, k, lod.rung_count, lod.min_lod, lod.unit, lod.spread);
            if f.changed && f.copy > FADE_FULL {
                (f.start, f.range) = rs::fade_range(f.wake, lod.radius);
            }
            // The same walk passes a changed copy to the TINY slot of the object (`0x466ABE`), kept
            // while a stand-in exists to take it ([`Self::take_fade_changes`]).
            if f.changed && !self.tiny_models.is_empty() {
                self.fade_changes.push((scope, *e, f.copy));
            }
            f.changed = false;
            let fade = rs::fade(metric, f.start, f.range, true);
            // 0x472A93–0x472AB9: the colour driver copies the fade of an object it reached.
            if i < in_view && sel.view_state != 0 {
                f.changed = f.copy.to_bits() != fade.to_bits();
                f.copy = fade;
            }
            // The object's instance alpha (`+0x19C`) is the alpha the three record alphas scale by.
            let instance = self.entity_alpha.get(&(scope, *e)).copied().unwrap_or(1.0);
            let alphas = rs::record_alphas(sel.frac, lod.sharpness, instance, fade);
            let colour = i < in_view && sel.view_state != 0 && fade >= FADE_FLOOR;
            let state = self.entity_state.entry((scope, *e)).or_default();
            state.view_state = sel.view_state as u8;
            state.lod = sel.rung as u8;
            let casts = sel.this_rung != 0 && fade >= FADE_FLOOR;
            self.entity_lod.insert((scope, *e), EntityLod { lod: sel, alphas, colour, casts });
        }
    }

    /// Add one draw call of `triangles` triangles × `instances` to this frame's [`FrameStats`].
    fn count_draw(&self, triangles: u32, instances: u32) {
        let s = self.stats.get();
        self.stats.set(FrameStats { draws: s.draws + 1, triangles: s.triangles + u64::from(triangles) * u64::from(instances), ..s });
    }

    /// Add `draws` shadow-pass draws of `triangles` triangles in all, `dropped` of them TINY triangles
    /// their vertex shader drops, to this frame's [`FrameStats`].
    fn count_shadow(&self, draws: u32, triangles: u32, dropped: u64) {
        let s = self.stats.get();
        self.stats.set(FrameStats { shadow_draws: s.shadow_draws + draws, shadow_triangles: s.shadow_triangles + u64::from(triangles), shadow_tiny_dropped: s.shadow_tiny_dropped + dropped, ..s });
    }

    /// A drawn thing's camera uniform ([`CAMERA_UNIFORM_BYTES`], the shader's `Camera`): mvp(16) +
    /// model(16) + cam_pos(4) + sun(4) + overlay(4).
    fn camera_uniform(&self, mvp: glam::Mat4, model: glam::Mat4, cam_world: glam::Vec3) -> [f32; CAMERA_UNIFORM_FLOATS] {
        let mut uni = [0f32; CAMERA_UNIFORM_FLOATS];
        uni[..16].copy_from_slice(&mvp.to_cols_array());
        uni[16..32].copy_from_slice(&model.to_cols_array());
        uni[32..35].copy_from_slice(&[cam_world.x, cam_world.y, cam_world.z]);
        uni[35] = self.ambient; // cam_pos.w = ambient fill (scene-controlled)
        uni[36] = if self.sky_enabled { 1.0 } else { 0.0 }; // sun.x = the scene has an atmosphere
        uni[39] = self.sun_intensity; // sun.w = sun intensity (0 indoors)
        uni[CAMERA_OVERLAY] = self.model_alpha; // overlay.x = model opacity (1 = opaque)
        // overlay.yzw = the instance-alpha records' alphas (shared, finer, coarser), 1 for a draw that
        // has none (`crate::render_state::record_alphas`).
        uni[CAMERA_OVERLAY + 1..CAMERA_OVERLAY + 4].copy_from_slice(&[1.0, 1.0, 1.0]);
        uni
    }

    /// Give the scene the retail pixel shaders' samplers ([`crate::render::pixel_samplers`]), which decide
    /// what each material texture slot binds. Must be called before loading a model with materials.
    pub fn set_pixel_samplers(&mut self, samplers: mercs2_formats::shader_registrations::PixelSamplers) {
        self.pixel_samplers = Some(samplers);
    }

    /// Whether a model is currently uploaded in world `scope`.
    pub fn has_model(&self, scope: WorldScope, hash: u32) -> bool {
        self.models.contains_key(&(scope, hash))
    }

    /// Hide or show a single draw call of world `scope`'s model (by draw-call index). Used for the
    /// terrain LOD swap: hide a low-res tile's draw group while its hi-res terrainmesh is resident.
    pub fn set_draw_hidden(&mut self, scope: WorldScope, hash: u32, draw_index: usize, hidden: bool) {
        let set = self.hidden_draws.entry((scope, hash)).or_default();
        if hidden {
            set.insert(draw_index);
        } else {
            set.remove(&draw_index);
        }
    }

    /// Install this entity's render state — the LOD rung it is at and its destruction node-enable
    /// table. The draw loop gates every segment of its model against it. Clearing it (or never
    /// setting it) draws the model whole.
    pub fn set_entity_render_state(&mut self, scope: WorldScope, e: Entity, rs: crate::render_state::RenderState) {
        self.entity_state.insert((scope, e), rs);
    }

    /// Read back an entity's render state, e.g. to advance only its LOD rung.
    pub fn entity_render_state(&self, scope: WorldScope, e: Entity) -> Option<&crate::render_state::RenderState> {
        self.entity_state.get(&(scope, e))
    }

    pub fn clear_entity_render_state(&mut self, scope: WorldScope, e: Entity) {
        self.entity_state.remove(&(scope, e));
    }

    /// Give world `scope`'s model `hash`, loaded with its whole LOD chain, its distance-LOD fields:
    /// from now on every entity of it gets its rung and `view_state` each frame of the gameplay view
    /// from its metric (render distance §B). Each such entity needs its fade range
    /// ([`Self::set_entity_fade`]).
    pub fn set_model_lod(&mut self, scope: WorldScope, hash: u32, lod: crate::model::LodModel) {
        self.model_lods.insert((scope, hash), lod);
    }

    /// Make world `scope`'s loaded model `hash` a TINY stand-in (render class `0xBAB160`): `slots` is
    /// each vertex's `POSITION.w`, in the uploaded vertex order, and `indices` the uploaded indices;
    /// `ruin` says, per draw call, whether it is the ruin sub-object. Its slot states start at the empty
    /// record until [`Self::set_tiny_slots`]. An error when the model is not loaded, when the counts
    /// disagree, or when a draw call blends (no TINY material does).
    pub fn set_tiny_model(&mut self, scope: WorldScope, hash: u32, indices: &[u32], slots: &[f32], ruin: Vec<bool>) -> Result<(), String> {
        let mg = self.models.get(&(scope, hash)).ok_or_else(|| format!("TINY model 0x{hash:08X} is not loaded"))?;
        if slots.len() != mg.nverts as usize {
            return Err(format!("TINY model 0x{hash:08X}: {} slots for {} vertices", slots.len(), mg.nverts));
        }
        if ruin.len() != mg.draw_calls.len() {
            return Err(format!("TINY model 0x{hash:08X}: {} roles for {} draw calls", ruin.len(), mg.draw_calls.len()));
        }
        if mg.draw_calls.iter().any(|dc| dc.blend.is_some()) {
            return Err(format!("TINY model 0x{hash:08X}: a blended draw call"));
        }
        if mg.rest.iter().any(|m| *m != glam::Mat4::IDENTITY.to_cols_array_2d()) {
            return Err(format!("TINY model 0x{hash:08X}: a node that is not an identity"));
        }
        if indices.len() != mg.nindices as usize {
            return Err(format!("TINY model 0x{hash:08X}: {} indices for {} uploaded", indices.len(), mg.nindices));
        }
        let n = slots.iter().map(|&w| w as usize + 1).max().unwrap_or(0);
        let triangles = mg
            .draw_calls
            .iter()
            .map(|dc| {
                let mut per = vec![0u32; n];
                for t in indices[dc.index_start as usize..(dc.index_start + dc.index_count) as usize].chunks_exact(3) {
                    per[slots[t[0] as usize] as usize] += 1;
                }
                per
            })
            .collect();
        let filled = |label, bytes: &[u8], usage| {
            let b = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: bytes.len() as wgpu::BufferAddress, usage, mapped_at_creation: true });
            b.slice(..).get_mapped_range_mut().expect("the buffer is mapped at creation").copy_from_slice(bytes);
            b.unmap();
            b
        };
        let slot_buf = filled("tiny slots", bytemuck::cast_slice(slots), wgpu::BufferUsages::VERTEX);
        let palette = filled("tiny palette", bytemuck::cast_slice(&pose::flatten(&mg.rest)), wgpu::BufferUsages::STORAGE);
        let states = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tiny slot states"),
            size: (TINY_REGISTERS * 16) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("tiny stand-in bind"),
            layout: &self.tiny_pipelines.bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: palette.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: states.as_entire_binding() },
            ],
        });
        self.tiny_models.insert((scope, hash), TinyModelGpu { slots: slot_buf, states, bind, ruin, triangles, floats: Vec::new(), drawn: 0 });
        Ok(())
    }

    /// Upload a TINY stand-in's registry record (`0x477EAC`–`0x477EC1`: the record's floats to `c0` as
    /// they are) and keep its drawn count, which skips the whole stand-in at 0 (`+0x10` bit 0, set by
    /// `0x004E8E20`; every vertex would be dropped then anyway). An error for a model
    /// [`Self::set_tiny_model`] did not make a stand-in, or more floats than the registers hold.
    pub fn set_tiny_slots(&mut self, scope: WorldScope, hash: u32, floats: &[f32], drawn: u8) -> Result<(), String> {
        let t = self.tiny_models.get_mut(&(scope, hash)).ok_or_else(|| format!("model 0x{hash:08X} is not a TINY stand-in"))?;
        if floats.len() > TINY_REGISTERS * 4 {
            return Err(format!("TINY model 0x{hash:08X}: {} floats for {TINY_REGISTERS} registers", floats.len()));
        }
        self.queue.write_buffer(&t.states, 0, bytemuck::cast_slice(floats));
        t.floats = floats.to_vec();
        t.drawn = drawn;
        Ok(())
    }

    /// The entities whose view-1 fade copy changed (`ro+0x16` bit 1) since the last call, each with its
    /// copy: what `FUN_00466A00` walks.
    pub fn take_fade_changes(&mut self) -> Vec<(WorldScope, Entity, f32)> {
        std::mem::take(&mut self.fade_changes)
    }

    /// The time every frame takes from now on when a diagnostic run sets its own ([`crate::app::Game::frame_dt`]).
    pub fn set_frame_dt(&mut self, dt: Option<f32>) {
        self.own_dt = dt;
    }

    /// The entities the colour pass drew in world `scope`'s last frame ([`Self::draw`]): the renderer's visibility result,
    /// the input of the fire path's muzzle gate.
    pub fn drawn_last_frame(&self, scope: WorldScope) -> impl Iterator<Item = Entity> + '_ {
        self.drawn_last.iter().filter(move |(s, _)| *s == scope).map(|(_, e)| *e)
    }

    /// Whether world `scope`'s model `hash` has distance-LOD fields.
    pub fn has_model_lod(&self, scope: WorldScope, hash: u32) -> bool {
        self.model_lods.contains_key(&(scope, hash))
    }

    /// An entity of a LOD model realised (`0x669854`–`0x66989A`): its wake radius `wake` (`f32(u16
    /// RuntimeSceneObject+0x22) · [0x179C7E8]`) and `first`, what `FUN_00665DC0` gives
    /// ([`crate::render_state::realisation_radius`]); the fade range is `first` less the model's radius
    /// ([`crate::render_state::fade_range`]). Its view-1 fade copy starts at 0, as the ctor leaves
    /// `ro+0x24..+0x2C`.
    pub fn set_entity_fade(&mut self, scope: WorldScope, e: Entity, model: u32, wake: f32, first: f32) -> Result<(), String> {
        let lod = self.model_lods.get(&(scope, model)).ok_or_else(|| format!("model 0x{model:08X} has no LOD fields"))?;
        let (start, range) = crate::render_state::fade_range(first, lod.radius);
        self.entity_fade.insert((scope, e), FadeState { start, range, wake, copy: 0.0, changed: false });
        Ok(())
    }

    /// An entity whose render object no realisation reached (`FUN_00665DC0` not called): the base constructor's range
    /// (`0x46E467`, `0x46E489`: start `[0xB984AC]` 50, range `[0xB9C174]` 10) until the steady-state writer rebuilds it
    /// from `wake`.
    pub fn set_entity_constructed_fade(&mut self, scope: WorldScope, e: Entity, wake: f32) {
        const START: f32 = f32::from_bits(0x4248_0000);
        const RANGE: f32 = f32::from_bits(0x4120_0000);
        self.entity_fade.insert((scope, e), FadeState { start: START, range: RANGE, wake, copy: 0.0, changed: false });
    }

    /// An entity's view-1 fade copy `ro+0x28`, as the colour driver last wrote it (`0x472AB9`).
    pub fn entity_fade_copy(&self, scope: WorldScope, e: Entity) -> Option<f32> {
        self.entity_fade.get(&(scope, e)).map(|f| f.copy)
    }

    /// The `SkinPalette` an instance of a loaded model starts at: its rest palette, one entry per bone
    /// the verts reference (identity for an unrigged model). A rigged prop or vehicle no clip drives
    /// keeps it — retail holds such a node at its `+16` reference pose, which an identity palette (the
    /// `+80` bind) is not. Panics if the model isn't loaded: an entity is spawned after its model.
    pub fn model_rest_palette(&self, scope: WorldScope, hash: u32) -> Vec<[[f32; 4]; 4]> {
        match self.models.get(&(scope, hash)) {
            Some(m) => m.rest.clone(),
            None => panic!("model 0x{hash:08X}: an instance is spawned before the model is loaded"),
        }
    }

    /// Free a model's GPU resources (geometry + material bind groups), if loaded. The streaming
    /// executor calls this once the last entity referencing a model hibernates/unloads — net-new
    /// GPU UNLOAD (nothing in the codebase freed GPU before the streaming runtime). wgpu buffers
    /// and bind groups drop with the removed `ModelGpu`.
    pub fn unload_model(&mut self, scope: WorldScope, hash: u32) {
        self.models.remove(&(scope, hash));
        self.model_lods.remove(&(scope, hash));
        self.tiny_models.remove(&(scope, hash));
    }

    /// Drop everything a world's scope holds (its models, entities, terrain textures and scrub): the world has
    /// ended ([`crate::app::Leave`]).
    pub fn clear_world(&mut self, scope: WorldScope) {
        self.terrain_views.retain(|k, _| k.0 != scope);
        self.models.retain(|k, _| k.0 != scope);
        self.entities.retain(|k, _| k.0 != scope);
        self.hidden_draws.retain(|k, _| k.0 != scope);
        self.entity_state.retain(|k, _| k.0 != scope);
        self.model_lods.retain(|k, _| k.0 != scope);
        self.entity_fade.retain(|k, _| k.0 != scope);
        self.entity_lod.retain(|k, _| k.0 != scope);
        self.fade_changes.retain(|c| c.0 != scope);
        self.drawn_last.retain(|k| k.0 != scope);
        self.tiny_models.retain(|k, _| k.0 != scope);
        if self.terrain_hidden.is_some_and(|k| k.0 == scope) {
            self.terrain_hidden = None;
        }
        self.hidden_entities.retain(|k| k.0 != scope);
        self.entity_alpha.retain(|k, _| k.0 != scope);
        self.unmade_logged.retain(|k| k.0 != scope);
        self.scrub_packs.retain(|k, _| k.0 != scope);
        self.scrub_placed.retain(|k, _| k.0 != scope);
    }

    /// Drop a despawned entity's per-entity GPU resources (its MVP uniform + bone palette buffer).
    /// Call when the ECS entity is despawned so its buffers/bind groups are freed and the entity
    /// map does not leak. Safe to call for an unknown entity.
    pub fn forget_entity(&mut self, scope: WorldScope, e: Entity) {
        self.entities.remove(&(scope, e));
        self.entity_state.remove(&(scope, e));
        self.entity_fade.remove(&(scope, e));
        self.entity_lod.remove(&(scope, e));
        self.hidden_entities.remove(&(scope, e));
        self.unmade_logged.remove(&(scope, e));
    }

    /// Mark entity `e` do-not-draw (`true`) or drawn (`false`): the render object's flag bit 0 (`0x10` of the exe's
    /// object, the view pass's skip at `0x46703D`). A marked entity is left out of the item snapshot, so it is drawn
    /// by neither the colour pass nor the shadow casters, which read the same snapshot. The game sets it each frame.
    pub fn set_entity_hidden(&mut self, scope: WorldScope, e: Entity, hidden: bool) {
        if hidden {
            self.hidden_entities.insert((scope, e));
        } else {
            self.hidden_entities.remove(&(scope, e));
        }
    }

    /// Set entity `e`'s instance alpha: the render object's `+0x19C` ([`crate::render_state`] takes it as the alpha of
    /// the record alphas, `0x469200` writes it). 1 is the constructor's value and is not held. The game sets it each
    /// frame, so a faded object draws at its alpha and a person whose alpha reaches 0 is not drawn.
    pub fn set_entity_alpha(&mut self, scope: WorldScope, e: Entity, alpha: f32) {
        if alpha == 1.0 {
            self.entity_alpha.remove(&(scope, e));
        } else {
            self.entity_alpha.insert((scope, e), alpha);
        }
    }

    /// Entity `e`'s instance alpha ([`Self::set_entity_alpha`]), 1 when it has none.
    fn instance_alpha(&self, scope: WorldScope, e: Entity) -> f32 {
        self.entity_alpha.get(&(scope, e)).copied().unwrap_or(1.0)
    }

    /// Create per-entity GPU resources (MVP + bone palette) sized to the model, once.
    fn ensure_entity(&mut self, e: (WorldScope, Entity), bone_count: usize) {
        if self.entities.get(&e).is_some_and(|g| g.bone_count == bone_count) {
            return;
        }
        let mvp_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("entity mvp"),
            // The shader `Camera` struct.
            size: CAMERA_UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mvp_bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("entity mvp bind"),
            layout: &self.camera_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: mvp_buf.as_entire_binding() }],
        });
        let bone_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("entity bones"),
            size: (bone_count * 64) as wgpu::BufferAddress, // 16 floats * 4 bytes per bone
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bone_bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("entity bone bind"),
            layout: &self.bone_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: bone_buf.as_entire_binding() }],
        });
        self.entities.insert(
            e,
            EntityGpu { mvp_buf, mvp_bind, bone_buf, bone_bind, bone_count, written_model: None, written_palette: Vec::new() },
        );
    }

    /// Read back the next presented frame: everything drawn, overlays included. Collect it with
    /// [`Scene::take_capture`] after that frame. Fails when this surface cannot be a copy source.
    pub fn request_capture(&mut self) -> Result<(), String> {
        if self.offscreen.is_some() {
            self.capture = Capture::Pending;
            return Ok(());
        }
        if !self.surface_usages.contains(wgpu::TextureUsages::COPY_SRC) {
            return Err(format!(
                "this surface cannot be read back: its usages are {:?}, without COPY_SRC",
                self.surface_usages
            ));
        }
        if !self.config.usage.contains(wgpu::TextureUsages::COPY_SRC) {
            self.config.usage |= wgpu::TextureUsages::COPY_SRC;
            self.surface.configure(&self.device, &self.config);
        }
        self.capture = Capture::Pending;
        Ok(())
    }

    /// The frame a [`Scene::request_capture`] asked for, once it has been presented.
    pub fn take_capture(&mut self) -> Option<Result<CapturedFrame, String>> {
        match std::mem::replace(&mut self.capture, Capture::Idle) {
            Capture::Done(r) => Some(r),
            other => {
                self.capture = other;
                None
            }
        }
    }

    /// Queue the copy of a pending capture's swapchain texture into a read-back buffer.
    fn encode_capture(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
    ) -> Option<(wgpu::Buffer, u32)> {
        if !matches!(self.capture, Capture::Pending) {
            return None;
        }
        Some(self.encode_readback(encoder, texture))
    }

    /// Queue the copy of a frame's texture, shaped like the surface, into a read-back buffer: the
    /// buffer and its padded row length.
    fn encode_readback(&self, encoder: &mut wgpu::CommandEncoder, texture: &wgpu::Texture) -> (wgpu::Buffer, u32) {
        let (w, h) = (self.config.width, self.config.height);
        let padded = padded_row_bytes(w);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame capture"),
            size: u64::from(padded) * u64::from(h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        (buffer, padded)
    }

    /// Finish a capture queued by [`Scene::encode_capture`], once its commands are submitted.
    fn finish_capture(&mut self, readback: Option<(wgpu::Buffer, u32)>) {
        let Some((buffer, padded)) = readback else { return };
        self.capture = Capture::Done(self.read_back(&buffer, padded));
    }

    /// The frame a read-back queued by [`Scene::encode_readback`] holds, once its commands are
    /// submitted.
    fn read_back(&self, buffer: &wgpu::Buffer, padded: u32) -> Result<CapturedFrame, String> {
        let (w, h) = (self.config.width, self.config.height);
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        if let Err(e) = self.device.poll(wgpu::PollType::wait_indefinitely()) {
            return Err(format!("waiting for the frame capture failed: {e}"));
        }
        match rx.recv() {
            Ok(Ok(())) => {
                let rgba = slice
                    .get_mapped_range()
                    .map_err(|e| format!("reading the frame capture failed: {e}"))
                    .and_then(|data| unpad_to_rgba(&data, w, h, padded, self.config.format));
                buffer.unmap();
                rgba.map(|rgba| CapturedFrame { width: w, height: h, rgba })
            }
            Ok(Err(e)) => Err(format!("mapping the frame capture failed: {e}")),
            Err(_) => Err("the frame capture's map callback never ran".into()),
        }
    }

    /// Present at once (`[Render] PresentImmediate`, vsync off) or on the vertical blank, as retail's
    /// present interval `D3DPRESENT_INTERVAL_IMMEDIATE`/`DEFAULT` (`FUN_00755380`). A surface without
    /// immediate presentation refuses vsync off.
    pub fn set_present_immediate(&mut self, immediate: bool) -> Result<(), String> {
        let mode = if immediate { wgpu::PresentMode::Immediate } else { wgpu::PresentMode::Fifo };
        if !self.gpu.present_modes.contains(&mode) {
            return Err(format!("the surface cannot present {mode:?}; it has {:?}", self.gpu.present_modes));
        }
        self.config.present_mode = mode;
        self.surface.configure(&self.device, &self.config);
        Ok(())
    }

    pub fn resize(&mut self, new: winit::dpi::PhysicalSize<u32>) {
        // An offscreen scene keeps the size it was given; the hidden window's size is not it.
        if self.offscreen.is_some() {
            return;
        }
        if new.width > 0 && new.height > 0 {
            self.size = new;
            self.config.width = new.width;
            self.config.height = new.height;
            self.surface.configure(&self.device, &self.config);
            self.resize_targets();
        }
    }

    /// The depth and post targets at the configured size.
    fn resize_targets(&mut self) {
        self.depth_view = make_depth(&self.device, &self.config);
        if let Some(post) = &mut self.post {
            post.resize(&self.device, self.config.width, self.config.height);
        }
    }

    /// Draw every frame from now on into an offscreen texture of `size` pixels, in the surface's
    /// format, instead of the window's surface: the same passes, nothing presented. A diagnostic for
    /// looking at frames without a visible window ([`crate::app::GameConfig::offscreen`]).
    pub fn draw_offscreen(&mut self, size: [u32; 2]) {
        self.config.width = size[0];
        self.config.height = size[1];
        self.size = winit::dpi::PhysicalSize::new(size[0], size[1]);
        self.offscreen = Some(self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen frame"),
            size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &self.config.view_formats,
        }));
        self.resize_targets();
    }

    /// Wait until the GPU has finished every frame submitted so far.
    pub fn wait_idle(&self) -> Result<(), String> {
        self.device.poll(wgpu::PollType::wait_indefinitely()).map(|_| ()).map_err(|e| format!("waiting for the GPU failed: {e}"))
    }

    /// What the last world frame's geometry passes submitted.
    pub fn frame_stats(&self) -> FrameStats {
        self.stats.get()
    }

    /// Whether a frame draws the world into the HDR target and through the post chain ([`Self::record_color`]).
    fn hdr_world(&self) -> bool {
        self.sky_enabled && self.post.is_some() && self.world_pipeline.is_some() && self.sky_pipeline_hdr.is_some()
    }

    /// The blended materials, the fading rows and the ribbons into the HDR target. Their colour packets are phase 34 and the
    /// sky's is phase 33 (render_core_code_map.md §6a), so they show in front of the sky too.
    fn record_blended(&self, encoder: &mut wgpu::CommandEncoder, post: &crate::post::Post, items: &[DrawItem], scope: WorldScope) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene hdr blended pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: post.hdr_view(),
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth_view,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let pipeline = if self.model_alpha < 0.999 { &self.world_pipeline_t } else { &self.world_pipeline };
        let pipeline = pipeline.as_ref().expect("the HDR world path has its pipelines");
        self.draw_geometry(&mut pass, items, scope, pipeline, crate::post::HDR_FORMAT, Layers { solid: false, blended: true });
    }

    /// The effects' sprites into the HDR target, over the scene and the sky and before the post chain.
    fn record_hdr_sprites(&self, encoder: &mut wgpu::CommandEncoder, post: &crate::post::Post) {
        if !self.particles.has_hdr_draws() {
            return;
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("hdr sprites pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: post.hdr_view(),
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth_view,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        self.particles.draw_sprites_hdr(&mut pass);
    }

    /// The ribbons of world `scope` for the next frames, until the next call ([`crate::ribbon::Ribbons::strips`]). A strip
    /// whose model is not loaded is not drawn.
    pub fn set_ribbons(&mut self, scope: WorldScope, strips: Vec<crate::ribbon::Strip>) {
        self.ribbon_strips = (Some(scope), strips);
    }

    /// The bind group and blend of a ribbon's material: its model's blended draw.
    fn ribbon_material(&self, scope: WorldScope, model: u32) -> Option<(&wgpu::BindGroup, BlendKey)> {
        let mg = self.models.get(&(scope, model))?;
        mg.draw_calls.iter().find_map(|dc| Some((&mg.tex_binds[dc.bind], dc.blend?)))
    }

    /// Upload the frame's ribbons and make the pipelines their materials need.
    fn prepare_ribbons(&mut self, scope: WorldScope, view_proj: &glam::Mat4) {
        if self.ribbon_strips.0 != Some(scope) || self.ribbon_strips.1.is_empty() {
            return;
        }
        let keys: Vec<BlendKey> = self.ribbon_strips.1.iter().filter_map(|s| self.ribbon_material(scope, s.model).map(|(_, k)| k)).collect();
        for (blend, cull) in keys {
            for format in [self.config.format, crate::post::HDR_FORMAT] {
                if let Err(e) = self.ribbons.ensure(&self.device, format, blend, cull) {
                    eprintln!("[ribbon] {e}");
                }
            }
        }
        self.ribbons.upload(&self.device, &self.queue, view_proj, &self.ribbon_strips.1);
    }

    fn draw_ribbons<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, scope: WorldScope, format: wgpu::TextureFormat) {
        if self.ribbon_strips.0 != Some(scope) {
            return;
        }
        let mut first = 0;
        for s in &self.ribbon_strips.1 {
            let range = first..first + s.vertices.len() as u32;
            first = range.end;
            if let Some((material, (blend, cull))) = self.ribbon_material(scope, s.model) {
                self.ribbons.draw(pass, format, blend, cull, material, range.clone());
                self.count_draw(range.len() as u32 - 2, 1);
            }
        }
    }

    /// Record the entity draws into an already-begun render pass: every opaque draw with the given
    /// geometry pipeline, then every blended material's draw with its own (`blend_pipelines` for
    /// `format`). Retail sorts a blended material's colour packet into class 8, after the opaque
    /// classes 5 and 6 of the same phase, with blending on and Z write off (render_core_code_map.md
    /// §6a). Blended draws keep item order, and within an object draw order: the retail key's
    /// cross-object term is not decoded yet. Shared by the direct-swapchain path and the HDR world
    /// path, which takes the layers in two passes with the sky between them. Per-entity uniforms/palettes must already be
    /// uploaded.
    fn draw_geometry<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        items: &[DrawItem],
        scope: WorldScope,
        pipeline: &'a wgpu::RenderPipeline,
        format: wgpu::TextureFormat,
        layers: Layers,
    ) {
        // Group 3 = the per-frame dynamic light array (uploaded before the pass). Set once for all draws.
        pass.set_pipeline(pipeline);
        pass.set_bind_group(3, &self.lights_bind, &[]);
        // The opaque rows of fading objects (an instance-alpha record below 1), drawn as depth and
        // colour packet pairs after everything else ([`GeomPass`]), object by object.
        let mut fading: Vec<(&'a ModelGpu, &'a EntityGpu, Vec<(&'a DrawCall, u32)>)> = Vec::new();
        for blended in [false, true] {
            if blended && !layers.blended {
                continue;
            }
            for (e, _m, model_hash, _p) in items {
                let Some(mg) = self.models.get(&(scope, *model_hash)) else { continue };
                let Some(eg) = self.entities.get(&(scope, *e)) else { continue };
                if let Some(t) = self.tiny_models.get(&(scope, *model_hash)) {
                    if !blended && layers.solid {
                        self.draw_tiny(pass, mg, eg, t, format, *model_hash);
                        pass.set_pipeline(pipeline);
                    }
                    continue;
                }
                if blended && !mg.draw_calls.iter().any(|dc| dc.blend.is_some()) {
                    continue;
                }
                // The colour driver draws an object of the gameplay view only with a view state and a
                // fade of at least 1e−4 (`0x472A76`, `0x472AC5`).
                let lod = self.entity_lod.get(&(scope, *e));
                if lod.is_some_and(|l| !l.colour) {
                    continue;
                }
                let mut fading_rows = Vec::new();
                pass.set_bind_group(0, &eg.mvp_bind, &[]);
                pass.set_bind_group(2, &eg.bone_bind, &[]);
                pass.set_vertex_buffer(0, mg.vbuf.slice(..));
                if let Some(ib) = &mg.ibuf {
                    pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    let hidden = self.hidden_draws.get(&(scope, *model_hash));
                    // The engine's per-segment draw gate, evaluated against THIS ENTITY's render state:
                    // clause 2 (LOD-rung overlap) and clause 3 (destruction node-enable). An entity with
                    // no state draws everything, which is what unskinned/synthetic geometry wants.
                    let rs = self.entity_state.get(&(scope, *e));
                    for (di, dc) in mg.draw_calls.iter().enumerate() {
                        if dc.blend.is_some() != blended {
                            continue;
                        }
                        if hidden.is_some_and(|h| h.contains(&di)) {
                            continue; // low-res terrain tile hidden under resident hi-res; workshop isolate
                        }
                        if rs.is_some_and(|rs| !rs.segment_visible(dc.lod_mask, dc.node)) {
                            continue;
                        }
                        // The row's record (`0x477860`): an alpha of 0 is record index 0 and an alpha
                        // below 0.01 draws nothing (`0x472C74`–`0x472CA4`); the instance index names
                        // the record whose alpha the shader reads.
                        let (record, alpha) = match lod {
                            Some(l) => {
                                let r = crate::render_state::row_record(&l.lod, dc.lod_mask);
                                (r, l.alphas.array()[r as usize])
                            }
                            // An object without a LOD model has no record alphas: its one record is drawn at its instance alpha.
                            None => (crate::render_state::RECORD_SHARED, self.instance_alpha(scope, *e)),
                        };
                        if !(alpha >= RECORD_ALPHA_FLOOR) {
                            continue;
                        }
                        if !blended && alpha < 1.0 {
                            if layers.blended {
                                fading_rows.push((dc, record));
                            }
                            continue;
                        }
                        if !blended && !layers.solid {
                            continue;
                        }
                        if let Some(key) = dc.blend {
                            let Some(p) = self.blend_pipelines.get(&(format, key)) else {
                                panic!("model 0x{model_hash:08X}: no blended pipeline for {key:?} into {format:?}")
                            };
                            pass.set_pipeline(p);
                        }
                        pass.set_bind_group(1, &mg.tex_binds[dc.bind], &[]);
                        pass.draw_indexed(dc.index_start..dc.index_start + dc.index_count, 0, record..record + 1);
                        self.count_draw(dc.index_count / 3, 1);
                    }
                    if mg.draw_calls.is_empty() && !blended && layers.solid {
                        pass.set_bind_group(1, &mg.tex_binds[0], &[]);
                        pass.draw_indexed(0..mg.nindices, 0, 0..1);
                        self.count_draw(mg.nindices / 3, 1);
                    }
                } else if !blended && layers.solid {
                    pass.set_bind_group(1, &mg.tex_binds[0], &[]);
                    pass.draw(0..mg.nverts, 0..1);
                    self.count_draw(mg.nverts / 3, 1);
                }
                if !fading_rows.is_empty() {
                    fading.push((mg, eg, fading_rows));
                }
            }
            if blended || layers.solid {
                self.draw_scrub(pass, format, blended);
            }
            if !blended && layers.solid {
                self.draw_trees(pass, scope, format);
            }
        }
        // The ribbons, with the blended materials (their materials' packets are class 8 too).
        if layers.blended {
            self.draw_ribbons(pass, scope, format);
        }
        if fading.is_empty() {
            return;
        }
        let (depth, colour) = if format == crate::post::HDR_FORMAT {
            self.world_fade_pipelines.as_ref().unwrap_or_else(|| panic!("fading rows into the HDR target with no HDR pipelines"))
        } else if format == self.config.format {
            &self.fade_pipelines
        } else {
            panic!("fading rows into {format:?}, which has no fading pipelines")
        };
        for (mg, eg, rows) in &fading {
            pass.set_bind_group(0, &eg.mvp_bind, &[]);
            pass.set_bind_group(2, &eg.bone_bind, &[]);
            pass.set_vertex_buffer(0, mg.vbuf.slice(..));
            let ib = mg.ibuf.as_ref().expect("a model with draw calls has indices");
            pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            for p in [depth, colour] {
                pass.set_pipeline(p);
                for (dc, record) in rows {
                    pass.set_bind_group(1, &mg.tex_binds[dc.bind], &[]);
                    pass.draw_indexed(dc.index_start..dc.index_start + dc.index_count, 0, *record..*record + 1);
                    self.count_draw(dc.index_count / 3, 1);
                }
            }
        }
    }

    /// A TINY stand-in's colour pass (vtable `0xBAB160` `+0x14`, `0x477E20` → `0x47A6C0`): nothing
    /// while its record's drawn count is 0; otherwise every draw call of both sub-objects, its slot
    /// states bound, `PgMeshTinyVP` or `_Ruin` by sub-object. There is no SEGM or LOD selection.
    fn draw_tiny<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, mg: &'a ModelGpu, eg: &'a EntityGpu, t: &'a TinyModelGpu, format: wgpu::TextureFormat, hash: u32) {
        if t.drawn == 0 {
            return;
        }
        let ib = mg.ibuf.as_ref().unwrap_or_else(|| panic!("TINY model 0x{hash:08X} has no indices"));
        pass.set_bind_group(0, &eg.mvp_bind, &[]);
        pass.set_bind_group(2, &t.bind, &[]);
        pass.set_vertex_buffer(0, mg.vbuf.slice(..));
        pass.set_vertex_buffer(1, t.slots.slice(..));
        pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
        for (dc, &ruin) in mg.draw_calls.iter().zip(&t.ruin) {
            let p = self.tiny_pipelines.colour.get(&(format, ruin)).unwrap_or_else(|| panic!("no TINY pipeline into {format:?}"));
            pass.set_pipeline(p);
            pass.set_bind_group(1, &mg.tex_binds[dc.bind], &[]);
            pass.draw_indexed(dc.index_start..dc.index_start + dc.index_count, 0, 0..1);
            self.count_draw(dc.index_count / 3, 1);
        }
    }

    /// The triangles of a TINY stand-in's draw calls whose slots its vertex shaders drop (the slot's
    /// state is not the one the sub-object keeps), by `crate::render_state::tiny_vertex_value`.
    fn tiny_dropped_triangles(t: &TinyModelGpu) -> u64 {
        use crate::render_state as rs;
        let mut n = 0u64;
        for (per, &ruin) in t.triangles.iter().zip(&t.ruin) {
            for (slot, &count) in per.iter().enumerate() {
                if count != 0 && !rs::tiny_vertex_kept(rs::tiny_vertex_value(&t.floats, slot as f32), ruin) {
                    n += u64::from(count);
                }
            }
        }
        n
    }

    // --- Render-graph nodes (see `render_graph::SCENE_ORDER`) --------------------------------------
    // Each canonical/engine pass carved out of the old monolithic `render` into its own recorder so
    // the frame walks `render_graph::SCENE_ORDER` in the recovered `FUN_00466d40` sequence. These are
    // `&self` (all queue uploads happen in phase 1 before recording), take the frame's `encoder` +
    // swapchain view, and record the SAME commands the monolithic `render` did — a byte-identical carve.

    /// Which cascades each item casts into, bit `c` for cascade `c`, once a frame for all four
    /// (`FUN_00466D40`, `0x467030`–`0x4670B2`): the exe's gate under the game's cascades, the cascades' boxes
    /// under a tool's ([`Self::set_shadow`]), every cascade before either is set.
    fn cast_masks(&self, items: &[DrawItem], scope: WorldScope) -> Vec<CastMask> {
        let whole = |any: u8| CastMask { any, parts: Vec::new() };
        items
            .iter()
            .map(|(e, entity_model, model_hash, _)| {
                let Some(mg) = self.models.get(&(scope, *model_hash)) else { return whole(0) };
                if self.entity_lod.get(&(scope, *e)).is_some_and(|l| !l.casts) {
                    return whole(0);
                }
                let world = *entity_model * mg.fit;
                let (centre, radius) = mg.bounds;
                match (&self.caster_gate, self.shadow_sun) {
                    (Some(gate), Some((sun, ground))) => {
                        let mask = |lo: glam::Vec3, hi: glam::Vec3| gate.cascades(&crate::atmosphere_regions::caster_bounds(&world, lo, hi, sun, ground));
                        if mg.parts.is_empty() {
                            return whole(mask(centre - mg.half_box, centre + mg.half_box));
                        }
                        let parts: Vec<u8> = mg.parts.iter().map(|&(lo, hi)| mask(lo, hi)).collect();
                        CastMask { any: parts.iter().fold(0, |m, p| m | p), parts }
                    }
                    _ if self.shadow_configured => {
                        let scale = world.x_axis.truncate().length().max(world.y_axis.truncate().length()).max(world.z_axis.truncate().length());
                        let centre = world.transform_point3(centre);
                        whole((0..SHADOW_CASCADES).filter(|&c| caster_in_cascade(&self.cascade_vps[c], centre, radius * scale)).fold(0, |m, c| m | 1 << c))
                    }
                    _ => whole(0xF),
                }
            })
            .collect()
    }

    /// [`render_graph::PassId::ShadowCascade`] node — the **4-cascade** directional shadow-depth pass
    /// (faithful to the exe's `while(i<4){…RenderShadow…}` emit into the 1024×4096 atlas, shadow §4).
    /// One depth-only render of the DYNAMIC scene per cascade, into that cascade's 1024² tile of the
    /// atlas (via a per-tile viewport + the cascade's light-VP dynamic offset); the color pass selects
    /// + PCF-samples the tightest cascade per fragment. SKIPPED when the sun is off (interiors) — the
    /// shader gates on the same condition. Each caster draws only into the cascades of its mask
    /// ([`Self::cast_masks`]).
    fn record_shadow_cascade(&self, encoder: &mut wgpu::CommandEncoder, items: &[DrawItem], scope: WorldScope) {
        if self.sun_intensity <= 0.0 {
            return;
        }
        let masks = self.cast_masks(items, scope);
        // Single pass over the whole atlas (cleared once to 1.0); per cascade we set the viewport to
        // its 1024² tile and bind the cascade's light-VP via the dynamic offset.
        let mut spass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shadow atlas pass (4 cascades)"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.shadow_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        spass.set_pipeline(&self.shadow_pipeline);
        let tile = SHADOW_TILE as f32;
        for cascade in 0..SHADOW_CASCADES {
            // Tile `cascade` occupies rows [cascade*1024 .. (cascade+1)*1024) of the atlas.
            spass.set_viewport(0.0, cascade as f32 * tile, tile, tile, 0.0, 1.0);
            let offset = (cascade as u64 * CASCADE_STRIDE) as wgpu::DynamicOffset;
            spass.set_bind_group(1, &self.shadow_vp_bind, &[offset]);
            for ((e, _, model_hash, _), mask) in items.iter().zip(&masks) {
                if mask.any >> cascade & 1 == 0 {
                    continue;
                }
                let Some(mg) = self.models.get(&(scope, *model_hash)) else { continue };
                let Some(eg) = self.entities.get(&(scope, *e)) else { continue };
                // A TINY stand-in casts through its own vertex shaders (pass B, `0x477FC0` →
                // `0x47A860`: `PgMeshTinyShadowVP` / `_Ruin`), which drop the vertices of slots
                // its sub-object does not show; nothing while its drawn count is 0.
                if let Some(t) = self.tiny_models.get(&(scope, *model_hash)) {
                    if t.drawn == 0 {
                        self.count_shadow(0, 0, u64::from(mg.nindices / 3));
                        continue;
                    }
                    let ib = mg.ibuf.as_ref().unwrap_or_else(|| panic!("TINY model 0x{model_hash:08X} has no indices"));
                    spass.set_bind_group(0, &eg.mvp_bind, &[]);
                    spass.set_bind_group(2, &t.bind, &[]);
                    spass.set_vertex_buffer(0, mg.vbuf.slice(..));
                    spass.set_vertex_buffer(1, t.slots.slice(..));
                    spass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    for (dc, &ruin) in mg.draw_calls.iter().zip(&t.ruin) {
                        spass.set_pipeline(&self.tiny_pipelines.shadow[usize::from(ruin)]);
                        spass.draw_indexed(dc.index_start..dc.index_start + dc.index_count, 0, 0..1);
                    }
                    self.count_shadow(mg.draw_calls.len() as u32, mg.nindices / 3, Self::tiny_dropped_triangles(t));
                    spass.set_pipeline(&self.shadow_pipeline);
                    continue;
                }
                let ranges = match &mg.ibuf {
                    Some(_) => {
                        let rung = self.entity_lod.get(&(scope, *e)).map(|l| l.lod.this_rung as u8);
                        let hidden = self.hidden_draws.get(&(scope, *model_hash));
                        shadow_index_ranges(&mg.draw_calls, mg.nindices, self.entity_state.get(&(scope, *e)), rung, &|i| {
                            hidden.is_some_and(|h| h.contains(&i)) || mask.parts.get(i).is_some_and(|m| m >> cascade & 1 == 0)
                        })
                    }
                    None => Vec::new(),
                };
                if mg.ibuf.is_some() && ranges.is_empty() {
                    continue;
                }
                spass.set_bind_group(0, &eg.mvp_bind, &[]);
                spass.set_bind_group(2, &eg.bone_bind, &[]);
                spass.set_vertex_buffer(0, mg.vbuf.slice(..));
                if let Some(ib) = &mg.ibuf {
                    spass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    for range in ranges {
                        self.count_shadow(1, (range.end - range.start) / 3, 0);
                        spass.draw_indexed(range, 0, 0..1);
                    }
                } else {
                    spass.draw(0..mg.nverts, 0..1);
                    self.count_shadow(1, mg.nverts / 3, 0);
                }
            }
        }
    }

    /// [`render_graph::PassId::Blob`] node — the BlobShadow cheap fallback (`FUN_00853710`, shadow §5).
    /// Darkens flat radial discs under the casters the cascade atlas doesn't cover (collected each
    /// frame into `self.blobs`). No-op when empty. Runs AFTER the color pass (blobs darken the composed
    /// image), depth-tested read-only so a blob is hidden by nearer opaque geometry.
    fn record_blob(&self, encoder: &mut wgpu::CommandEncoder, view_tex: &wgpu::TextureView) {
        if self.blobs.is_empty() {
            return;
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("blob shadow pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: view_tex,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth_view,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.blob_pipeline);
        pass.set_bind_group(0, &self.blob_bind, &[]);
        pass.set_vertex_buffer(0, self.blob_vbuf.slice(..));
        pass.draw(0..(self.blobs.len() * 6) as u32, 0..1);
    }

    /// Apply the [`LightAnim`] tweens (the `Rt{Light,Color,Alpha}Animation` / `FUN_00675e50` analog) to
    /// a scratch copy of the point-light set at time `t`, so animated lights pulse/flicker without
    /// mutating the authored base set. Returns the base set unchanged when no tween targets it.
    fn animated_lights(&self, t: f32) -> Vec<GpuLight> {
        let mut out = self.lights.clone();
        for a in &self.light_anims {
            let Some(l) = out.get_mut(a.light_index) else { continue };
            l.color_intensity[3] = (a.base_intensity * light_anim_factor(a, t)).max(0.0);
        }
        out
    }

    /// [`render_graph::PassId::Color`] node — the main color draw (`PgScene::RenderColor`): the
    /// geometry, then on the HDR world path the sky pass over it ([`Self::record_sky`]). Prefers the HDR
    /// world path (scene → `Rgba16Float` → tone-map + bloom →
    /// swapchain); falls back to a direct forward present when the post chain is absent (default
    /// `--ecs`/`--animate`, or if HDR setup failed — nothing regresses). `draw_geometry` binds the
    /// group-3 lights itself.
    fn record_color(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        view_tex: &wgpu::TextureView,
        items: &[DrawItem],
        scope: WorldScope,
        hdr_world: bool,
    ) {
        if hdr_world {
            let post = self.post.as_ref().unwrap();
            post.update(&self.queue, &self.atmo, self.frame_dt, self.brightness);
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("scene hdr pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: post.hdr_view(),
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.02, g: 0.02, b: 0.04, a: 1.0 }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &self.depth_view,
                        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                let pl = if self.model_alpha < 0.999 {
                    self.world_pipeline_t.as_ref().unwrap()
                } else {
                    self.world_pipeline.as_ref().unwrap()
                };
                self.draw_geometry(&mut pass, items, scope, pl, crate::post::HDR_FORMAT, Layers { solid: true, blended: false });
            }
            // The sky pass after the scene (`FUN_0047F7C0`'s packet `C()`: the target copied, then the
            // dome cross-fades it by depth).
            post.copy_scene(encoder);
            self.record_sky(encoder, post);
            self.record_blended(encoder, post, items, scope);
            self.record_hdr_sprites(encoder, post);
            post.run(encoder, view_tex); // bloom pyramid, luminance chain, combiner, tone map → swapchain
        } else {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: view_tex,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.02, g: 0.02, b: 0.04, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let pl = if self.model_alpha < 0.999 { &self.pipeline_t } else { &self.pipeline };
            self.draw_geometry(&mut pass, items, scope, pl, self.config.format, Layers { solid: true, blended: true });
        }
    }

    /// The sky pass (`PgSkyVP`/`PgSkyFP`): the dome into the HDR target, reading the scene's depth and
    /// the copy of its colour, with no depth attachment.
    fn record_sky(&self, encoder: &mut wgpu::CommandEncoder, post: &crate::post::Post) {
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sky bind"),
            layout: &self.sky_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.sky_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.frame_atmo_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&self.depth_view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(post.scene_copy_view()) },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("sky pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: post.hdr_view(),
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(self.sky_pipeline_hdr.as_ref().expect("the HDR world path has the sky pipeline"));
        pass.set_bind_group(0, &bind, &[]);
        pass.set_vertex_buffer(0, self.sky_dome.0.slice(..));
        pass.set_index_buffer(self.sky_dome.1.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..self.sky_dome.2, 0, 0..1);
    }

    /// [`render_graph::PassId::TransparentFx`] node — transparent FX (billboard particles + light
    /// shafts): a separate pass on the SWAPCHAIN, after the world/post, blending over the final image.
    /// Depth = the scene depth (read-only test), so both are occluded by nearer opaque geometry. No-op
    /// when nothing is live.
    fn record_transparent_fx(&self, encoder: &mut wgpu::CommandEncoder, view_tex: &wgpu::TextureView) {
        if self.particles.has_draws() {
            let mut ppass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("transparent fx pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: view_tex,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.particles.draw(&mut ppass);
        }
    }

    /// [`render_graph::PassId::Ui`] node — the 2D UI overlay (tool panels / debug HUD): draw any quads
    /// staged via `ui_rect`/`ui_text` over the final image (the same overlay pass the shell menu uses).
    /// The caller passes the staged-quad count from `ui.prepare`; only invoked when `ui_count > 0`, so
    /// the game render path is unchanged unless a caller stages UI this frame.
    fn record_ui(&self, encoder: &mut wgpu::CommandEncoder, view_tex: &wgpu::TextureView, ui_count: u32) {
        let mut upass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ui overlay pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: view_tex,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth_view,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        self.ui.draw(&mut upass, ui_count);
    }

    /// Run any registered [`crate::render_graph::RenderNode`] whose slot is `slot`, building a
    /// fully-populated [`crate::render_graph::PassCtx`] for each (camera + lights + surface format +
    /// the collected renderable list). No-op when `render_nodes` is empty (the default) → the frame is
    /// byte-identical to the carve. `color` is this frame's swapchain view; `depth`/lights/format
    /// come from `self`; the camera + `items` are this frame's locals.
    #[allow(clippy::too_many_arguments)]
    fn dispatch_nodes(
        &self,
        slot: crate::render_graph::PassId,
        encoder: &mut wgpu::CommandEncoder,
        color: &wgpu::TextureView,
        items: &[DrawItem],
        view_proj: glam::Mat4,
        view: glam::Mat4,
        cam_pos: glam::Vec3,
        time: f32,
        projection: Option<crate::projection::Projection>,
    ) {
        for node in &self.render_nodes {
            if node.id() != slot {
                continue;
            }
            let mut ctx = crate::render_graph::PassCtx {
                device: &self.device,
                queue: &self.queue,
                encoder: &mut *encoder, // reborrow per node so ctx can be rebuilt each iteration
                color,
                depth: &self.depth_view,
                size: [self.config.width, self.config.height],
                view_proj,
                view,
                cam_pos,
                lights_bind: &self.lights_bind,
                surface_format: self.config.format,
                items,
                time,
                projection,
            };
            node.record(&mut ctx);
        }
    }

    /// Draw every drawable entity in the world, whose entities' state is kept under `scope`.
    /// Auto-orbit camera framing the origin.
    pub fn render(&mut self, scope: WorldScope, world: &World) -> Result<(), SurfaceError> {
        self.render_with(scope, world, None)
    }

    /// [`Self::render`] with an external OVERLAY hook: called with the frame's device/queue/
    /// encoder/swapchain-view just before submit+present, after every internal pass — external
    /// GUI layers (the workshop's egui inspector) render through this without the engine knowing
    /// about them. `None` = plain render.
    pub fn render_with(
        &mut self,
        scope: WorldScope,
        world: &World,
        overlay: Option<Overlay<'_>>,
    ) -> Result<(), SurfaceError> {
        self.draw(scope, world, overlay, None).map(|_| ())
    }

    /// One still frame of the entities of `world` kept under `scope`, seen through `view` with the
    /// engine's projection (`near`, `far`), drawn into a texture shaped like the surface and read
    /// back. Every pass of a frame runs as [`Self::render_with`] runs it; nothing is presented, the
    /// particle sim is not stepped, the staged 2D UI is not drawn, and the window's camera is
    /// untouched.
    pub fn render_still(
        &mut self,
        scope: WorldScope,
        world: &World,
        view: glam::Mat4,
        near: f32,
        far: f32,
    ) -> Result<CapturedFrame, String> {
        match self.draw(scope, world, None, Some((view, near, far))) {
            Ok(Some(frame)) => frame,
            Ok(None) => Err("internal error: a still frame drew and read nothing back".into()),
            Err(e) => Err(format!("drawing the still frame: {e:?}")),
        }
    }

    /// Draw one frame: to the window (`still` `None`), presenting it and stepping the particle sim,
    /// or, for a [`Self::render_still`], to an offscreen texture through `still`'s camera, read back.
    fn draw(
        &mut self,
        scope: WorldScope,
        world: &World,
        mut overlay: Option<Overlay<'_>>,
        still: Option<(glam::Mat4, f32, f32)>,
    ) -> Result<Option<Result<CapturedFrame, String>>, SurfaceError> {
        let t = self.start.elapsed().as_secs_f32();
        if still.is_none() {
            self.stats.set(FrameStats::default());
            // Advance the particle sim by the real inter-frame dt (clamped so a stall doesn't teleport
            // particles), then reap finished emitters. No-op when no effect is active.
            let dt = self.own_dt.unwrap_or_else(|| self.last_frame.elapsed().as_secs_f32().min(0.1));
            self.last_frame = std::time::Instant::now();
            self.frame_dt = dt;
            if std::mem::take(&mut self.fx_demo_pending) {
                self.particles.start_emitter_desc(scope, crate::particles::EmitterDesc::demo_smoke(), glam::Vec3::ZERO);
                self.particles.start_emitter_desc(scope, crate::particles::EmitterDesc::demo_fire(), glam::Vec3::new(1.2, 0.0, 0.0));
            }
            self.particles.update(scope, dt);
        }
        let aspect = self.config.width as f32 / self.config.height.max(1) as f32;
        let (cam, shift, hfov) = match still {
            Some(c) => (Some(c), glam::Vec2::ZERO, None),
            None => (self.view_cam, self.view_shift, self.view_hfov),
        };
        let (raw_vp, view) = if let Some((view, near, far)) = cam {
            // Caller-driven fly / third-person camera: explicit view, projection from aspect.
            // Vertical FOV tuned to the retail over-the-shoulder framing (60° and 55° both read too
            // wide-angle vs vanilla). 45° gives the tighter, more zoomed retail look.
            let fovy = match hfov {
                Some(h) => 2.0 * ((h.to_radians() * 0.5).tan() / aspect).atan(),
                None => 45f32.to_radians(),
            };
            let mut proj = glam::Mat4::perspective_lh(fovy, aspect, near, far);
            proj.z_axis.x = shift.x;
            proj.z_axis.y = shift.y;
            (proj * view, view)
        } else {
            let angle = t * 0.5;
            let radius = 3.4f32;
            let eye = glam::Vec3::new(radius * angle.sin(), 0.3, radius * angle.cos());
            let view = glam::Mat4::look_at_lh(eye, glam::Vec3::ZERO, glam::Vec3::Y);
            let proj = glam::Mat4::perspective_lh(45f32.to_radians(), aspect, 0.1, 100.0);
            (proj * view, view)
        };
        // Camera world position (game space, pre-handedness-flip) — the inverse view's translation.
        // Used by the fragment stage for the Blinn-Phong view vector, in the same space as the lights.
        let cam_world = view.inverse().w_axis.truncate();
        // HANDEDNESS FIX: the Mercs2 asset space is RIGHT-HANDED (+X right, +Y up, +Z out); wgpu's NDC
        // is left-handed. Our camera math is built in the LH frame, so we convert at the very end by
        // negating clip-space X. VERIFIED against retail: interior prop sides (light heads left, coolers
        // right, wardrobe placement) match only with this applied — without it the whole game renders
        // horizontally MIRRORED. cull_mode is None everywhere, so the winding this flips is a no-op; if
        // backface culling is enabled later, flip front_face to compensate. (Movement strafe and look are
        // likewise built in the LH frame and match through `camera::screen_right` and `camera::turn_right`.)
        // The game camera's record projection carries the mirror itself (`_11 = −0 − 1/sx`,
        // `FUN_00858F30`).
        let record = match still {
            None => self.view_projection(),
            Some(_) => None,
        };
        let view_proj = match &record {
            Some(p) => p.matrix() * view,
            None => crate::camera::clip_mirror() * raw_vp,
        };

        // The lamp flares of this frame: each awake entity with a `FlareObject` row, placed by the frame's
        // view-projection and sized by its distance to the eye (`FUN_0074EDD0`).
        if let Some(post) = &self.post {
            let screen = post.size();
            let constants: Vec<crate::flare::FlareConstants> = self
                .flares
                .iter()
                .filter_map(|f| {
                    let pos = glam::Vec3::from(f.pos);
                    let d = view.transform_point3(pos).length();
                    let clip = view_proj * pos.extend(1.0);
                    crate::flare::flare_constants(&f.row, crate::flare::ray_angles(&f.row), d, clip.to_array(), (screen.0 as f32, screen.1 as f32))
                })
                .collect();
            post.set_flares(&self.queue, &constants);
        }

        // Snapshot the drawable entities (copy out to release the world borrow before touching self).
        let unmade = std::cell::RefCell::new(Vec::new());
        let items = draw_snapshot(
            world,
            scope,
            self.terrain_hidden,
            &self.hidden_entities,
            |m| self.models.get(&(scope, m)).is_some_and(|g| g.terrain_blend),
            |e, m| {
                let made = !self.model_lods.contains_key(&(scope, m)) || (self.models.contains_key(&(scope, m)) && self.entity_fade.contains_key(&(scope, e)));
                if !made {
                    unmade.borrow_mut().push((e, m));
                }
                made
            },
        );
        for (e, m) in unmade.into_inner() {
            if self.unmade_logged.insert((scope, e)) {
                println!("[render] entity {e:?} of LOD model 0x{m:08X} has no render object (no ModelName complete, 0x6696A0): not drawn until it has one");
            }
        }

        // The colour pass draws what the camera can see, `items[..in_view]`, in the order they were
        // collected; the shadow, blob and node passes see every item, as a caster behind the camera
        // still shadows what is in front of it.
        let planes = frustum_planes(view_proj);
        let (mut seen, unseen): (Vec<DrawItem>, Vec<DrawItem>) = items.into_iter().partition(|(_, entity_model, model_hash, _)| {
            self.models.get(&(scope, *model_hash)).is_none_or(|mg| {
                let world = *entity_model * mg.fit;
                let scale = world.x_axis.truncate().length().max(world.y_axis.truncate().length()).max(world.z_axis.truncate().length());
                sphere_in_view(&planes, world.transform_point3(mg.bounds.0), mg.bounds.1 * scale)
            })
        });
        let in_view = seen.len();
        seen.extend(unseen);
        let items = seen;
        // The colour pass draws `items[..in_view]`: the renderer's visibility result, read by the next frame's fire path.
        self.drawn_last.retain(|(s, _)| *s != scope);
        self.drawn_last.extend(items[..in_view].iter().map(|(e, ..)| (scope, *e)));
        // The gameplay view's distance LOD and fade for every entity of a LOD model.
        if let Some(p) = &record {
            self.select_lods(scope, &items, in_view, view, p.lod_k);
        }

        // Phase 1: ensure per-entity resources and upload their MVP + palette.
        for (i, (e, entity_model, model_hash, palette)) in items.iter().enumerate() {
            let Some(mg) = self.models.get(&(scope, *model_hash)) else { continue };
            let (bone_count, fit) = (mg.bone_count, mg.fit);
            self.ensure_entity((scope, *e), bone_count);
            let model = *entity_model * fit; // model -> world (fit=identity in the streaming/world path)
            // Entity transform placed in fitted world space, + handedness flip.
            let mut uni = self.camera_uniform(view_proj * model, model, cam_world);
            match self.entity_lod.get(&(scope, *e)) {
                Some(l) => uni[CAMERA_OVERLAY + 1..CAMERA_OVERLAY + 4].copy_from_slice(&l.alphas.array()),
                None => {
                    let a = self.instance_alpha(scope, *e);
                    uni[CAMERA_OVERLAY + 1..CAMERA_OVERLAY + 4].copy_from_slice(&[a, a, a]);
                }
            }
            let eg = self.entities.get_mut(&(scope, *e)).expect("ensure_entity made it");
            // Out of view only the shadow pass reads this entity, and it reads the model matrix alone.
            if i < in_view || eg.written_model != Some(model) {
                eg.written_model = Some(model);
                self.queue.write_buffer(&eg.mvp_buf, 0, bytemuck::cast_slice(&uni));
            }
            if !palette.is_empty() {
                // Clamp to the entity's allocated bone count so a mismatched palette can't overflow.
                let n = palette.len().min(eg.bone_count);
                if eg.written_palette[..] != palette[..n] {
                    self.queue
                        .write_buffer(&eg.bone_buf, 0, bytemuck::cast_slice(&pose::flatten(&palette[..n])));
                    eg.written_palette.clear();
                    eg.written_palette.extend_from_slice(&palette[..n]);
                }
            }
        }

        self.prepare_scrub(scope, view, view_proj, cam_world, &planes);
        if self.trees.iter().any(|t| t.scope == scope) {
            let mut uniform = self.camera_uniform(view_proj, glam::Mat4::IDENTITY, cam_world);
            // The billboards' far plane `c1` in `overlay`: the live far plane, the bias `[0x1175C44]`
            // 0.0 as all five captures hold it (its config key `0xF25D0404` is not named).
            let far = match (&record, cam) {
                (Some(p), _) => p.far,
                (None, Some((_, _, far))) => far,
                (None, None) => 100.0,
            };
            uniform[CAMERA_OVERLAY..CAMERA_OVERLAY + 4].copy_from_slice(&crate::projection::billboard_far_plane(&view.inverse().to_cols_array(), far, 0.0));
            self.queue.write_buffer(&self.tree_camera, 0, bytemuck::cast_slice(&uniform));
        }

        // The frame's atmosphereData and globalLightData (`FUN_00465630`) from the live atmosphere, the
        // shadow range from this frame's near plane (view `+0x260`) and the shadow base distance.
        // Rows 11–26 (`worldShadowProj`) are the shadow view's matrices: zero, as no shader reads them.
        let derived = crate::atmosphere_regions::derive(&self.atmo);
        // This frame's near and far planes and the projection's `_33` / `_43` (D3D row-vector depth:
        // `d = _33 + _43 / z`): the game camera's record, or the perspective built above.
        let (near, far, m33, m43) = match (&record, cam) {
            (Some(p), _) => (p.near, p.far, p.rows[10], p.rows[14]),
            (None, Some((_, near, far))) => (near, far, far / (far - near), -near * far / (far - near)),
            (None, None) => (0.1, 100.0, 100.0 / 99.9, -0.1 * 100.0 / 99.9),
        };
        {
            let range = crate::atmosphere_regions::ShadowRange::from_base(near, self.shadow_base_distance);
            let mut block = [[0f32; 4]; 7 + 27];
            block[..7].copy_from_slice(&crate::atmosphere_regions::atmosphere_data(&self.atmo, &derived));
            block[7..18].copy_from_slice(&crate::atmosphere_regions::light_block(&self.atmo, &derived, &range));
            self.queue.write_buffer(&self.frame_atmo_buf, 0, bytemuck::cast_slice(&block));
            if let Some((dir, _)) = self.shadow_sun {
                let proj = match &record {
                    Some(p) => p.matrix(),
                    None => view_proj * view.inverse(),
                };
                self.fit_shadow_cascades(dir, view, proj, &range);
            }
        }

        // The sky pass's constants (`FUN_0047F7C0`): the scene's view-projection, the eye, the dome
        // scale (20000, 10000, 20000, 1) (`[0xB9C5D0]`, `[0xBEA9B0]`) and projectParams.
        if self.sky_enabled {
            let mut su = [0f32; 28];
            su[..16].copy_from_slice(&view_proj.to_cols_array());
            su[16..20].copy_from_slice(&[cam_world.x, cam_world.y, cam_world.z, 1.0]);
            su[20..24].copy_from_slice(&[f32::from_bits(0x469C_4000), f32::from_bits(0x461C_4000), f32::from_bits(0x469C_4000), 1.0]);
            su[24..28].copy_from_slice(&crate::atmosphere_regions::sky_project_params(m33, m43, far));
            self.queue.write_buffer(&self.sky_buf, 0, bytemuck::cast_slice(&su));
        }

        // Rt{Light,Color,Alpha}Animation tick (the `FUN_00675e50` master light-update analog): apply
        // the per-frame light tweens to a scratch copy of the point set so animated lights pulse/flicker
        // without mutating the authored base set. No-op when `light_anims` is empty (static lights).
        let lit_lights = self.animated_lights(t);

        // Dynamic lights: upload the MAX_LIGHTS nearest to the camera this frame. The full set lives
        // in `lit_lights`; we partial-sort by squared distance to `cam_world` and pack the head.
        {
            let mut order: Vec<usize> = (0..lit_lights.len()).collect();
            if order.len() > MAX_LIGHTS {
                order.sort_by(|&a, &b| {
                    let da = light_dist2(&lit_lights[a], cam_world);
                    let db = light_dist2(&lit_lights[b], cam_world);
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                });
            }
            let n = order.len().min(MAX_LIGHTS);
            // vec4 count (4 f32) then MAX_LIGHTS * (pos_radius[4] + color_intensity[4]).
            let mut buf = vec![0f32; 4 + MAX_LIGHTS * 8];
            buf[0] = f32::from_bits(n as u32); // count.x, read as u32 in the shader
            // count.y = the light class the pixel shaders are indexed with (0 base, 1 `_pl`, 2 `_sl`, 3 both).
            // The port's draws all carry class 3 (point and spot), then the gate rule applies.
            buf[1] = f32::from_bits(draw_light_class(self.shader_level_gate, 3));
            buf[2] = f32::from_bits(self.shader_level_gate as u32); // count.z = DAT_00dfc345 itself
            for (slot, &li) in order.iter().take(n).enumerate() {
                let l = &lit_lights[li];
                let base = 4 + slot * 8;
                buf[base..base + 4].copy_from_slice(&l.pos_radius);
                buf[base + 4..base + 8].copy_from_slice(&l.color_intensity);
            }
            self.queue.write_buffer(&self.lights_buf, 0, bytemuck::cast_slice(&buf));
        }

        // Spot lights (`_sl` / `_pl_sl` class): upload the MAX_SPOT nearest to the camera. vec4 count +
        // MAX_SPOT × 64 B. The shader evaluates them only when the ShaderLevel gate admits spots.
        {
            let mut order: Vec<usize> = (0..self.spot_lights.len()).collect();
            if order.len() > MAX_SPOT {
                order.sort_by(|&a, &b| {
                    let da = spot_dist2(&self.spot_lights[a], cam_world);
                    let db = spot_dist2(&self.spot_lights[b], cam_world);
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                });
            }
            let n = order.len().min(MAX_SPOT);
            let mut sbuf = vec![0f32; 4 + MAX_SPOT * 16];
            sbuf[0] = f32::from_bits(n as u32);
            for (slot, &si) in order.iter().take(n).enumerate() {
                let s = &self.spot_lights[si];
                let base = 4 + slot * 16;
                sbuf[base..base + 4].copy_from_slice(&s.pos_range);
                sbuf[base + 4..base + 8].copy_from_slice(&s.color_intensity);
                sbuf[base + 8..base + 12].copy_from_slice(&s.dir_cos);
                sbuf[base + 12..base + 16].copy_from_slice(&s.params);
            }
            self.queue.write_buffer(&self.spot_buf, 0, bytemuck::cast_slice(&sbuf));
        }

        // Blob view-proj (the flipped world clip matrix, matching the geometry pass).
        self.queue
            .write_buffer(&self.blob_params_buf, 0, bytemuck::cast_slice(&view_proj.to_cols_array()));

        // Blob / contact-shadow collection (the exe's cheap fallback for casters the depth atlas can't
        // cover — `FUN_00853710`, shadow_code_map.md §5). A caster whose ground
        // point falls OUTSIDE every cascade box (beyond shadow distance) gets a projected dark disc
        // instead of a real cascade shadow. Only active when the cascades are configured AND the sun is
        // on (outdoors) — interiors/default paths keep their prior no-blob behaviour (graceful degrade).
        // The game's own cascades have none: the exe's blob emit (`FUN_00853710`) runs under
        // `DAT_0117507f != 0`, the shadow casters (`FUN_00466d40`) under `== 0`.
        self.blobs.clear();
        if self.shadow_configured && self.shadow_sun.is_none() && self.sun_intensity > 0.0 {
            for (_e, entity_model, model_hash, _pal) in &items {
                let Some(mg) = self.models.get(&(scope, *model_hash)) else { continue };
                let world = *entity_model * mg.fit;
                let wpos = world.w_axis.truncate();
                if select_cascade(&self.cascade_vps, wpos).is_none() {
                    // Beyond all cascades: emit a grounding blob at the caster's origin. Radius/darkness
                    // are fixed knobs (exact ShadowK + per-caster bounds are confirm-live).
                    self.blobs.push(BlobInstance { pos: wpos.to_array(), radius: 1.3, darkness: 0.45 });
                }
            }
        }
        // Build + upload the blob quad geometry (world XZ plane, two triangles per blob), growing the
        // vertex buffer if this frame has more blobs than the current capacity.
        if !self.blobs.is_empty() {
            if self.blobs.len() > self.blob_cap {
                self.blob_cap = self.blobs.len().next_power_of_two();
                self.blob_vbuf = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("blob vbuf"),
                    size: (self.blob_cap * 6 * std::mem::size_of::<BlobVertex>()) as wgpu::BufferAddress,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
            }
            let mut verts: Vec<BlobVertex> = Vec::with_capacity(self.blobs.len() * 6);
            for b in &self.blobs {
                let r = b.radius;
                let [x, y, z] = b.pos;
                let dk = b.darkness;
                // Two triangles in the XZ plane (Y = ground); uv = centred corner (-1..1) for the radial
                // falloff; darkness carried per-vertex so the shader needs no per-blob uniform.
                let corners = [
                    ([x - r, y, z - r], [-1.0, -1.0]),
                    ([x + r, y, z - r], [1.0, -1.0]),
                    ([x + r, y, z + r], [1.0, 1.0]),
                    ([x - r, y, z - r], [-1.0, -1.0]),
                    ([x + r, y, z + r], [1.0, 1.0]),
                    ([x - r, y, z + r], [-1.0, 1.0]),
                ];
                for (p, uv) in corners {
                    verts.push(BlobVertex { pos: p, uv, darkness: dk });
                }
            }
            self.queue.write_buffer(&self.blob_vbuf, 0, bytemuck::cast_slice(&verts));
        }

        // Particle FX: upload the camera uniform + instance buffers before the pass. The billboard
        // shader uses the SAME (flipped) view_proj so particles register with the world; the
        // camera-facing basis (right/up) + eye come from the un-flipped view.
        let view_inv = view.inverse();
        let cam_right = view_inv.transform_vector3(glam::Vec3::X);
        let cam_up = view_inv.transform_vector3(glam::Vec3::Y);
        let cam_forward = view_inv.transform_vector3(glam::Vec3::Z);
        let eye = view_inv.transform_point3(glam::Vec3::ZERO);
        let fx_cam = crate::particles::FxCamera { view_proj, right: cam_right, up: cam_up, forward: cam_forward, eye };
        let hdr = self.hdr_world();
        self.particles.prepare(&self.device, &self.queue, scope, &fx_cam, hdr);
        self.prepare_ribbons(scope, &view_proj);

        // Phase 2: record the frame's passes by walking the canonical per-viewport scene order
        // (`render_graph::SCENE_ORDER`, the recovered `FUN_00466d40` body sequence — render_core §5).
        // The not-yet-implemented canonical passes (wake/occlusion/reflection/water/z-prepass/
        // fading-trees/mirror/blob) are no-op SEAMS to be filled later: they record
        // NOTHING today, so this loop reduces to the engine's prior command sequence (shadow-depth →
        // color → transparent-fx → ui → overlay) — a behaviour-preserving carve. Each node's Xbox↔PC
        // anchor lives on `render_graph::PassId::anchor`.
        let output = match still {
            None => self.acquire()?,
            Some(_) => FrameTarget::Offscreen(self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("still frame"),
                size: wgpu::Extent3d { width: self.config.width, height: self.config.height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.config.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &self.config.view_formats,
            })),
        };
        let view_tex = output.texture().create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("scene frame") });

        // Prefer the HDR world path (scene → Rgba16Float → tone-map + bloom → swapchain); fall back to
        // a direct forward present when the post chain is absent (default `--ecs`/`--animate`, or if
        // HDR-target setup failed — nothing regresses). `record_color` binds the group-3 lights itself.
        let hdr_world = self.hdr_world();

        // Stage this frame's 2D UI overlay before recording (a queue buffer write; ordering among the
        // frame's queue writes is immaterial). Non-zero only when a caller staged `ui_rect`/`ui_text`.
        // A still frame draws no UI.
        let ui_count = match still {
            None => self.ui.prepare(&self.device, &self.queue, self.config.width, self.config.height),
            Some(_) => 0,
        };
        // The layers staged for this frame, which a still frame neither draws nor uses up.
        let front_layers = match still {
            None => std::mem::take(&mut self.front_layers),
            Some(_) => Vec::new(),
        };
        if !front_layers.is_empty() {
            self.ensure_gfx_stencil();
        }

        use crate::render_graph::PassId;
        for &node in crate::render_graph::SCENE_ORDER {
            match node {
                // --- realized world passes ---
                PassId::ShadowCascade => self.record_shadow_cascade(&mut encoder, &items, scope),
                PassId::Color => self.record_color(&mut encoder, &view_tex, &items[..in_view], scope, hdr_world),
                // --- engine composite tail ---
                PassId::TransparentFx => self.record_transparent_fx(&mut encoder, &view_tex),
                PassId::Ui => {
                    // The game's own screens over the world, then the engine's 2D overlay over them.
                    if !front_layers.is_empty() {
                        self.record_front_layers(&mut encoder, output.texture(), &front_layers, false);
                    }
                    if ui_count > 0 {
                        self.record_ui(&mut encoder, &view_tex, ui_count);
                    }
                }
                PassId::Overlay => {
                    if let Some(f) = overlay.take() {
                        f(
                            &self.device,
                            &self.queue,
                            &mut encoder,
                            &view_tex,
                            [self.config.width, self.config.height],
                        );
                    }
                }
                // --- canonical FUN_00466d40 seams: to be filled later; they render NOTHING yet ---
                // Water pass: wake-map / occlusion / reflection / water-surface seams.
                PassId::WakeMap | PassId::Occlusion | PassId::Reflection | PassId::WaterSurface => {}
                // Z-prepass: depth-only main-list pass seam.
                PassId::ZOpaque => {}
                // Vegetation-fade: RenderFadingTrees seam.
                PassId::FadingTrees => {}
                // Mirror/sub-scene: planar-mirror render seam.
                PassId::Mirror => {}
                // Blob-shadow fallback (`FUN_00853710`): darken projected discs under casters the
                // cascade atlas doesn't cover. No-op when `self.blobs` is empty (default paths).
                PassId::Blob => self.record_blob(&mut encoder, &view_tex),
                // Particles-as-pass: canonical PgFX pass; engine draws via TransparentFx.
                PassId::Particles => {}
                // Collect / scene-begin / shadow-collect are folded into phase-1 CPU setup and the
                // color/shadow passes' own RT bind + clear — no standalone GPU pass to record.
                PassId::SceneBegin | PassId::Collect | PassId::ShadowCollect => {}
            }
            // After the built-in pass for this slot, run any node plugged into it, handed
            // the fully-populated PassCtx (camera + lights + surface format + the collected `items`
            // list). With no node registered for the slot this is a no-op.
            self.dispatch_nodes(node, &mut encoder, &view_tex, &items, view_proj, view, cam_world, t, record);
        }

        if still.is_some() {
            let (buffer, padded) = self.encode_readback(&mut encoder, output.texture());
            self.queue.submit(std::iter::once(encoder.finish()));
            return Ok(Some(self.read_back(&buffer, padded)));
        }
        let readback = self.encode_capture(&mut encoder, output.texture());
        self.queue.submit(std::iter::once(encoder.finish()));
        self.finish_capture(readback);
        if let FrameTarget::Surface(surface) = output {
            self.queue.present(surface);
        }
        Ok(None)
    }
}

/// Bytes per row of a texture-to-buffer copy `width` RGBA8 pixels wide: wgpu requires each row to
/// start on a 256-byte boundary.
fn padded_row_bytes(width: u32) -> u32 {
    let unpadded = width * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    unpadded.div_ceil(align) * align
}

/// Strip the row padding from a swapchain read-back and order its bytes as RGBA. The swapchain is
/// BGRA or RGBA depending on the platform; any other format is an error naming it.
fn unpad_to_rgba(
    data: &[u8],
    width: u32,
    height: u32,
    padded: u32,
    format: wgpu::TextureFormat,
) -> Result<Vec<u8>, String> {
    let bgra = match format {
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb => true,
        wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb => false,
        other => return Err(format!("cannot read back a {other:?} swapchain")),
    };
    let row = (width * 4) as usize;
    let mut rgba = Vec::with_capacity(row * height as usize);
    for y in 0..height as usize {
        let start = y * padded as usize;
        let src = data
            .get(start..start + row)
            .ok_or_else(|| format!("frame capture is short: row {y} of {height} is missing"))?;
        if bgra {
            for px in src.chunks_exact(4) {
                rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
            }
        } else {
            rgba.extend_from_slice(src);
        }
    }
    Ok(rgba)
}

/// A snapshot of one drawable entity for a frame: `(entity, model-space transform, model hash,
/// bone palette)`. Copied out of the ECS `World` each frame so the world borrow is released before
/// `Scene` records the passes. This IS the [`crate::render_graph::PassId::Collect`] list the
/// systems read via [`crate::render_graph::PassCtx::items`] (aliased so the exposure is zero-copy).
type DrawItem = crate::render_graph::RenderItem;

/// The frame's drawable entities, in query order: the entities of a model with a transform, a model reference and a
/// palette, less the terrain hide ([`Scene::set_terrain_hidden`]: its base model, and the terrain blends
/// `terrain_blend`) and the entities marked do-not-draw ([`Scene::set_entity_hidden`]). An entity of a LOD model is drawn
/// once it has its render object (`render_object`): retail makes it in the ModelName complete (`0x6696A0`), its fade
/// range with it (`0x669854`, [`Scene::set_entity_fade`]), so before its complete there is nothing to draw.
fn draw_snapshot(
    world: &World,
    scope: WorldScope,
    terrain_hidden: Option<(WorldScope, u32)>,
    hidden_entities: &HashSet<(WorldScope, Entity)>,
    terrain_blend: impl Fn(u32) -> bool,
    render_object: impl Fn(Entity, u32) -> bool,
) -> Vec<DrawItem> {
    let mut items: Vec<DrawItem> = Vec::new();
    for (e, xform, mref, pal) in world.query::<(Entity, &Transform, &ModelRef, &SkinPalette)>().iter() {
        if !render_object(e, mref.model) {
            continue;
        }
        if let Some((_, base)) = terrain_hidden.filter(|(s, _)| *s == scope) {
            if mref.model == base || terrain_blend(mref.model) {
                continue;
            }
        }
        if hidden_entities.contains(&(scope, e)) {
            continue;
        }
        items.push((e, xform.matrix(), mref.model, pal.mats.clone()));
    }
    items
}

// ── Projected decals (PassId::Blob RenderNode) ───────────────────────────────────────────────────

/// One live projected decal handed to [`Scene::set_decals`]. Built from a `mercs2_decal` pool
/// [`DecalInstance`](mercs2_decal::DecalInstance): world hit point + surface normal (projection axis)
/// + roll tangent + footprint size (from the `decaltable` def), the recovered category index (0..4 in
/// `PgDecalTable` order — BulletHole/Blood/Scorch/TireTrack/DamageShadow — selecting the look) and the
/// pool's per-instance fade `alpha()`.
#[derive(Clone, Copy, Debug)]
pub struct DecalDraw {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 3],
    pub size: f32,
    pub category: u32,
    pub alpha: f32,
}

/// A mark of the struck model's own triangles, with its picture, handed to [`Scene::set_decals`].
#[derive(Clone, Copy)]
pub struct MarkDraw<'a> {
    pub picture: u32,
    pub tris: &'a [crate::decal::MarkTri],
    /// The side the mark is seen from: the hit's normal.
    pub facing: [f32; 3],
    pub alpha: f32,
}

/// The decal pass's input: every vertex of the frame, the runs of them by picture (picture 0 = the flat quads, drawn by
/// category), and the pictures uploaded.
#[derive(Default)]
struct DecalFeed {
    verts: Vec<DecalVertex>,
    /// `(picture, first vertex, vertex count)`.
    ranges: Vec<(u32, u32, u32)>,
    pictures: std::collections::HashMap<u32, wgpu::TextureView>,
}

/// The category the shader draws from a picture instead of its procedural looks.
const DECAL_PICTURE_CATEGORY: f32 = 5.0;

/// How far a mark's triangle is lifted along its own normal toward the shot (m), so the picture is not buried in the surface it
/// lies on. The exe's depth handling of the mark is not read.
const MARK_LIFT: f32 = 0.003;

/// One triangle of a mark as three vertices: the model's corners lifted off their own plane toward the hit side, carrying their
/// picture coordinates.
fn mark_tri(t: &crate::decal::MarkTri, facing: glam::Vec3, alpha: f32) -> [DecalVertex; 3] {
    let mut n = (t.pos[1] - t.pos[0]).cross(t.pos[2] - t.pos[0]).normalize_or_zero();
    if n.dot(facing) < 0.0 {
        n = -n;
    }
    [0, 1, 2].map(|i| DecalVertex {
        pos: (t.pos[i] + n * MARK_LIFT).to_array(),
        uv: t.uv[i],
        category: DECAL_PICTURE_CATEGORY,
        alpha,
    })
}

/// One vertex of a projected-decal quad: world position + centred UV (-1..1) + category + fade alpha.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct DecalVertex {
    pos: [f32; 3],
    uv: [f32; 2],
    category: f32,
    alpha: f32,
}

/// Build the six vertices (two triangles) of one decal's oriented quad in WORLD space: the quad lies
/// in the surface plane (spanned by an orthonormalised tangent + bitangent), sized by the def, and
/// lifted a hair along the normal to avoid z-fighting with the surface it sits on. Pure + deterministic
/// (unit-tested); the GPU only transforms these by the view-proj.
fn decal_quad(d: &DecalDraw) -> [DecalVertex; 6] {
    let n = glam::Vec3::from(d.normal).normalize_or_zero();
    let n = if n == glam::Vec3::ZERO { glam::Vec3::Y } else { n };
    // Orthonormalise the tangent against the normal (Gram-Schmidt); fall back to any perpendicular.
    let mut t = glam::Vec3::from(d.tangent);
    t = (t - n * t.dot(n)).normalize_or_zero();
    if t == glam::Vec3::ZERO {
        t = n.any_orthonormal_vector();
    }
    let b = n.cross(t).normalize_or_zero();
    let hs = d.size * 0.5;
    let center = glam::Vec3::from(d.position) + n * (0.02 + d.size * 0.01); // lift off the surface
    let corner = |u: f32, v: f32| -> DecalVertex {
        let p = center + t * (u * hs) + b * (v * hs);
        DecalVertex {
            pos: p.to_array(),
            uv: [u, v],
            category: d.category as f32,
            alpha: d.alpha,
        }
    };
    [
        corner(-1.0, -1.0),
        corner(1.0, -1.0),
        corner(1.0, 1.0),
        corner(-1.0, -1.0),
        corner(1.0, 1.0),
        corner(-1.0, 1.0),
    ]
}

/// The projected-decal [`crate::render_graph::RenderNode`], filling the canonical
/// [`crate::render_graph::PassId::Blob`] seam (`render_graph.rs` §Blob/decal). It owns its pipeline +
/// a camera uniform + a growable vertex buffer, and reads the per-frame quad feed shared with `Scene`.
/// `record` opens a load pass on the frame's color + scene depth (depth-tested, no depth write,
/// alpha-blended) so decals only appear on surfaces in front of them. Uses the recovered
/// `decalNormal`/`decalParam` material *concept* via a procedural per-category look (real decal
/// textures = confirm-live). No-op when the feed is empty.
pub struct DecalNode {
    pipeline: wgpu::RenderPipeline,
    cam_buf: wgpu::Buffer,
    cam_bind: wgpu::BindGroup,
    vbuf: RefCell<wgpu::Buffer>,
    /// Capacity of `vbuf` in vertices (grown on demand).
    cap: Cell<usize>,
    feed: Rc<RefCell<DecalFeed>>,
    /// The picture's sampler and bind-group layout, and the bind groups made of the uploaded pictures (0 = a white texel for the
    /// flat quads).
    tex_bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    binds: RefCell<std::collections::HashMap<u32, wgpu::BindGroup>>,
}

impl DecalNode {
    fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        feed: Rc<RefCell<DecalFeed>>,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("decal.wgsl"));
        let cam_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("decal cam bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let cam_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("decal cam uniform (view_proj)"),
            size: 64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let cam_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("decal cam bind"),
            layout: &cam_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: cam_buf.as_entire_binding() }],
        });
        let tex_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("decal picture bgl"),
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
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("decal picture sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("decal pipeline layout"),
            bind_group_layouts: &[Some(&cam_bgl), Some(&tex_bgl)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("decal pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_decal"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<DecalVertex>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Float32, 3 => Float32],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_decal"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::COLOR,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None, // a decal quad may face either way; the shader is view-agnostic
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false), // a surface overlay, not occluding geometry
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let cap = 6 * 64; // 64 decals worth of verts to start
        let vbuf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("decal vbuf"),
            size: (cap * std::mem::size_of::<DecalVertex>()) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        DecalNode {
            pipeline,
            cam_buf,
            cam_bind,
            vbuf: RefCell::new(vbuf),
            cap: Cell::new(cap),
            feed,
            tex_bgl,
            sampler,
            binds: RefCell::new(std::collections::HashMap::new()),
        }
    }
}

impl crate::render_graph::RenderNode for DecalNode {
    fn id(&self) -> crate::render_graph::PassId {
        crate::render_graph::PassId::Blob
    }

    fn record(&self, ctx: &mut crate::render_graph::PassCtx<'_>) {
        let feed = self.feed.borrow();
        let verts = &feed.verts;
        if verts.is_empty() {
            return;
        }
        // One bind group per picture, made the first frame it is drawn; the flat quads bind a white texel.
        {
            let mut binds = self.binds.borrow_mut();
            for &(picture, _, _) in &feed.ranges {
                if binds.contains_key(&picture) {
                    continue;
                }
                let view = match feed.pictures.get(&picture) {
                    Some(v) => v.clone(),
                    None => make_white_view(ctx.device, ctx.queue),
                };
                binds.insert(
                    picture,
                    ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("decal picture bind"),
                        layout: &self.tex_bgl,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                        ],
                    }),
                );
            }
        }
        // Grow the vertex buffer if this frame has more decal verts than the current capacity.
        if verts.len() > self.cap.get() {
            let newcap = verts.len().next_power_of_two();
            *self.vbuf.borrow_mut() = ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("decal vbuf"),
                size: (newcap * std::mem::size_of::<DecalVertex>()) as wgpu::BufferAddress,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.cap.set(newcap);
        }
        let vb = self.vbuf.borrow();
        ctx.queue.write_buffer(&vb, 0, bytemuck::cast_slice(verts.as_slice()));
        ctx.queue
            .write_buffer(&self.cam_buf, 0, bytemuck::cast_slice(&ctx.view_proj.to_cols_array()));
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("decal pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: ctx.color,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: ctx.depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.cam_bind, &[]);
        pass.set_vertex_buffer(0, vb.slice(..));
        let binds = self.binds.borrow();
        for &(picture, start, count) in &feed.ranges {
            pass.set_bind_group(1, &binds[&picture], &[]);
            pass.draw(start..start + count, 0..1);
        }
    }
}

/// The adapter, as the option pages read it ([`Scene::gpu`]).
#[derive(Clone, Debug)]
pub struct GpuInfo {
    pub vendor: u32,
    pub device: u32,
    pub sample_counts: Vec<u32>,
    pub present_modes: Vec<wgpu::PresentMode>,
}

/// One layer of the front end, back to front: a prepared Flash movie or Bink movie, by its index in
/// what [`Scene::prepare_front_end`] was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrontLayer {
    Flash(usize),
    Movie(usize),
    /// An Image or Sprite quad of the in-game widget tree, by its index in what
    /// [`Scene::prepare_widgets`] was given.
    Widgets(usize),
}

/// External overlay draw hook (see [`Scene::render_with`]): device, queue, frame encoder,
/// swapchain view, surface size in pixels.
pub type Overlay<'a> = &'a mut dyn FnMut(
    &wgpu::Device,
    &wgpu::Queue,
    &mut wgpu::CommandEncoder,
    &wgpu::TextureView,
    [u32; 2],
);

/// Squared distance from a light's world position to `p` (light-selection sort key).
fn light_dist2(l: &GpuLight, p: glam::Vec3) -> f32 {
    let dx = l.pos_radius[0] - p.x;
    let dy = l.pos_radius[1] - p.y;
    let dz = l.pos_radius[2] - p.z;
    dx * dx + dy * dy + dz * dz
}

/// Squared distance from a spot light's world position to `p` (spot-selection sort key).
fn spot_dist2(s: &SpotLightGpu, p: glam::Vec3) -> f32 {
    let dx = s.pos_range[0] - p.x;
    let dy = s.pos_range[1] - p.y;
    let dz = s.pos_range[2] - p.z;
    dx * dx + dy * dy + dz * dz
}

/// What a model load does to the geometry already under its hash ([`Scene::load_model`],
/// [`Scene::load_model_chain`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoadAction {
    /// Nothing is resident: upload.
    Upload,
    /// Geometry is resident and stays, with the LOD fields it has.
    Keep,
    /// The resident geometry has no LOD fields and the load brings the whole chain: it is replaced.
    Replace,
}

/// The action for a load of a model that `resident` says is resident (`resident_lod`: with LOD fields);
/// `chain`: the load brings its LOD fields.
fn load_action(resident: bool, resident_lod: bool, chain: bool) -> LoadAction {
    match (resident, resident_lod, chain) {
        (false, _, _) => LoadAction::Upload,
        (true, false, true) => LoadAction::Replace,
        (true, _, _) => LoadAction::Keep,
    }
}

/// Pure [`LightAnim`] tween multiplier at time `t` (the `Rt{Light,Alpha}Animation` shape). The target
/// light's intensity = `base_intensity * light_anim_factor(..)`. Exposed for unit tests.
fn light_anim_factor(a: &LightAnim, t: f32) -> f32 {
    let phase = std::f32::consts::TAU * a.freq_hz * t;
    match a.mode {
        // Smooth sinusoidal pulse in [1-amp, 1+amp].
        LightAnimMode::Pulse => 1.0 + a.amp * phase.sin(),
        // Cheap value-noise flicker: two incommensurate sines → jittered [1-amp, 1+amp].
        LightAnimMode::Flicker => 1.0 + a.amp * (0.6 * phase.sin() + 0.4 * (phase * 2.37 + 1.3).sin()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The do-not-draw mark (the render object's flag bit 0): a marked entity is in neither the colour nor the shadow
    /// pass's items, an unmarked one is. Control: the same world with the mark cleared draws both.
    #[test]
    fn a_marked_entity_is_left_out_of_the_draw_items_and_an_unmarked_one_is() {
        let scope = WorldScope::new();
        let mut world = World::new();
        let marked = world.spawn((Transform::IDENTITY, ModelRef { model: 1 }, SkinPalette { mats: Vec::new() }));
        let plain = world.spawn((Transform::IDENTITY, ModelRef { model: 2 }, SkinPalette { mats: Vec::new() }));
        let mut hidden = HashSet::new();
        hidden.insert((scope, marked));
        let drawn: Vec<Entity> = draw_snapshot(&world, scope, None, &hidden, |_| false, |_, _| true).iter().map(|i| i.0).collect();
        assert_eq!(drawn, vec![plain], "the marked entity draws in neither pass; the unmarked one draws");
        hidden.clear();
        let drawn: Vec<Entity> = draw_snapshot(&world, scope, None, &hidden, |_| false, |_, _| true).iter().map(|i| i.0).collect();
        assert_eq!(drawn.len(), 2, "unmarked: both draw");
    }

    /// An entity whose render object is not made yet (its ModelName complete `0x6696A0` has not run) is not drawn;
    /// from the frame it has one, it is.
    #[test]
    fn an_entity_is_drawn_from_its_render_object_on() {
        let scope = WorldScope::new();
        let mut world = World::new();
        let late = world.spawn((Transform::IDENTITY, ModelRef { model: 1 }, SkinPalette { mats: Vec::new() }));
        let made = world.spawn((Transform::IDENTITY, ModelRef { model: 1 }, SkinPalette { mats: Vec::new() }));
        let hidden = HashSet::new();
        let drawn: Vec<Entity> = draw_snapshot(&world, scope, None, &hidden, |_| false, |e, _| e == made).iter().map(|i| i.0).collect();
        assert_eq!(drawn, vec![made]);
        let drawn: Vec<Entity> = draw_snapshot(&world, scope, None, &hidden, |_| false, |_, _| true).iter().map(|i| i.0).collect();
        assert_eq!(drawn, vec![late, made]);
    }

    /// The hero's model arrives by two loads: the boot's nearest-level upload (no LOD fields) and the
    /// streaming world's whole chain. In either order the chain must be what stays, with its LOD fields;
    /// the old order-dependent result was a model with every level and no fields, all drawn at once.
    #[test]
    fn a_chain_and_a_nearest_level_load_leave_the_chain_with_its_fields_in_either_order() {
        // (groups resident, has LOD fields), driven by the same decisions `Scene::load_model` and
        // `Scene::load_model_chain` take.
        fn plain(slot: &mut Option<(u32, bool)>, groups: u32) {
            let resident = slot.is_some();
            if load_action(resident, false, false) == LoadAction::Upload {
                *slot = Some((groups, false));
            }
        }
        fn chain(slot: &mut Option<(u32, bool)>, groups: u32) {
            if load_action(slot.is_some(), slot.is_some_and(|s| s.1), true) != LoadAction::Keep {
                *slot = None;
            }
            slot.get_or_insert((groups, false)).1 = true;
        }
        let mut boot_first = None;
        plain(&mut boot_first, 19);
        chain(&mut boot_first, 32);
        let mut stream_first = None;
        chain(&mut stream_first, 32);
        plain(&mut stream_first, 19);
        assert_eq!(boot_first, Some((32, true)), "nearest level first, then the chain");
        assert_eq!(stream_first, Some((32, true)), "the chain first, then the nearest level");
        assert_eq!(load_action(false, false, true), LoadAction::Upload);
        assert_eq!(load_action(true, true, true), LoadAction::Keep, "a second chain load changes nothing");
        assert_eq!(load_action(true, false, false), LoadAction::Keep, "two nearest-level loads change nothing");
    }

    /// Two worlds hand out the same entities, which is why the scene keys per-entity state by
    /// `(WorldScope, Entity)`; and each world's scope is its own.
    #[test]
    fn two_worlds_share_entity_ids_and_their_scopes_differ() {
        let (mut a, mut b) = (World::new(), World::new());
        assert_eq!(a.spawn((1u32,)), b.spawn((2u32,)), "a fresh world's first entity is every world's first entity");
        let scopes: HashSet<WorldScope> = (0..64).map(|_| WorldScope::new()).collect();
        assert_eq!(scopes.len(), 64);
    }

    /// The shadow pass casts what the colour pass's draw gate shows: a segment under a disabled node (a kit's
    /// hidden part) or at another rung casts nothing; without a render state the whole model casts.
    #[test]
    fn the_shadow_pass_casts_only_the_segments_the_draw_gate_shows() {
        let dc = |index_start: u32, lod_mask: u8, node: i16| DrawCall { index_start, index_count: 3, bind: 0, lod_mask, node, blend: None, casts: true };
        let calls = [dc(0, 0x1, 0), dc(3, 0x1, 1), dc(6, 0x2, 0), dc(9, 0x1, -1)];
        let rs = crate::render_state::RenderState { lod: 0, view_state: 0x1, node_enable: vec![true, false] };
        let whole = std::iter::once(0..12).collect::<Vec<_>>();
        let none = |_: usize| false;
        assert_eq!(shadow_index_ranges(&calls, 12, Some(&rs), None, &none), vec![0..3, 9..12], "node 1 hidden, rung 1 absent");
        assert_eq!(shadow_index_ranges(&calls, 12, None, None, &none), whole, "no state: the whole model, in one draw");
        let hidden = crate::render_state::RenderState { lod: 0, view_state: 0x1, node_enable: vec![false, false] };
        assert_eq!(shadow_index_ranges(&calls[..2], 6, Some(&hidden), None, &none), Vec::<std::ops::Range<u32>>::new(), "every part hidden: no shadow");
        assert_eq!(shadow_index_ranges(&[], 6, Some(&rs), None, &none), std::iter::once(0..6).collect::<Vec<_>>(), "no draw calls: the whole buffer");
        // A cross-fade shows rungs 0 and 1; the shadow driver draws the object's own rung alone.
        let fading = crate::render_state::RenderState { lod: 0, view_state: 0x3, node_enable: vec![true, true] };
        assert_eq!(shadow_index_ranges(&calls, 12, Some(&fading), None, &none), whole);
        assert_eq!(shadow_index_ranges(&calls, 12, Some(&fading), Some(0x2), &none), std::iter::once(6..9).collect::<Vec<_>>());
        assert_eq!(shadow_index_ranges(&calls, 12, None, None, &|i| i == 1), vec![0..3, 6..12], "a skipped draw casts nothing");
        let glass = [DrawCall { casts: false, ..calls[0] }, calls[1]];
        assert_eq!(shadow_index_ranges(&glass, 6, None, None, &none), std::iter::once(3..6).collect::<Vec<_>>(), "a material without the flag casts nothing");
    }

    /// A terrain model's draws each get their own box, as the exe's tiles and cells are objects of their
    /// own; a model with a material is one caster.
    #[test]
    fn terrain_casts_draw_by_draw() {
        let vert = |x: f32| Vertex { pos: [x, 0.0, 1.0], color: [1.0; 4], uv: [0.0; 2], normal: [0.0, 1.0, 0.0], tangent: [1.0, 0.0, 0.0, 1.0], joints: [0; 4], weights: [255, 0, 0, 0] };
        let verts = [vert(0.0), vert(1.0), vert(5.0), vert(9.0)];
        let draw = |index_start: u32, shader_key: u32| mesh::DrawGroup { index_start, index_count: 3, shader_key, ..mesh::DrawGroup::default() };
        let indices = [0, 1, 0, 2, 3, 2];
        let at = |x: f32| glam::Vec3::new(x, 0.0, 1.0);
        assert_eq!(terrain_parts(&[draw(0, 0), draw(3, 0)], &verts, &indices, false), [(at(0.0), at(1.0)), (at(5.0), at(9.0))]);
        assert!(terrain_parts(&[draw(0, 0), draw(3, 7)], &verts, &indices, false).is_empty());
    }

    /// The caster flag is the material's, `0x080` on disk; a draw with no material casts.
    #[test]
    fn a_material_casts_by_its_flag() {
        let draw = |shader_key: u32, material_flags: u16| casts_shadow(&mesh::DrawGroup { shader_key, material_flags, ..mesh::DrawGroup::default() });
        assert!(draw(1, 0x080) && draw(1, 0x099) && draw(0, 0));
        assert!(!draw(1, 0) && !draw(1, 0xFF7F));
    }

    /// A sphere is in view when any of it is: in front of the camera it passes, behind or wholly off to
    /// the side it does not, and a sphere whose edge crosses the side plane still passes.
    #[test]
    fn spheres_cull_against_the_frustum() {
        let view = glam::Mat4::look_at_lh(glam::Vec3::ZERO, glam::Vec3::Z, glam::Vec3::Y);
        let proj = glam::Mat4::perspective_lh(45f32.to_radians(), 1.0, 0.5, 1000.0);
        let planes = frustum_planes(proj * view);
        let at = |x: f32, z: f32| glam::Vec3::new(x, 0.0, z);
        assert!(sphere_in_view(&planes, at(0.0, 100.0), 1.0), "straight ahead");
        assert!(!sphere_in_view(&planes, at(0.0, -100.0), 1.0), "behind");
        assert!(!sphere_in_view(&planes, at(0.0, 2000.0), 1.0), "past the far plane");
        // tan 22.5° × 100 = 41.4 m is the edge of the view at 100 m.
        assert!(!sphere_in_view(&planes, at(60.0, 100.0), 5.0), "off to the side");
        assert!(sphere_in_view(&planes, at(60.0, 100.0), 30.0), "reaches into view");
    }

    #[test]
    fn ground_cover_culls_at_its_near_side_and_blends_at_its_far_side() {
        let rock = mesh::ScrubDepths { alpha_zero: 50.0, cull: 70.0, cutout: false };
        assert_eq!(scrub_blended(rock, 30.0, 10.0), Some(false), "wholly nearer than alpha 0");
        assert_eq!(scrub_blended(rock, 45.0, 10.0), Some(true), "its far side crosses");
        assert_eq!(scrub_blended(rock, 79.0, 10.0), Some(true), "its near side is still in range");
        assert_eq!(scrub_blended(rock, 81.0, 10.0), None, "its near side is past the cull depth");
        let grass = mesh::ScrubDepths { cutout: true, ..rock };
        assert_eq!(scrub_blended(grass, 45.0, 10.0), Some(false), "a cutout never blends");
        assert_eq!(scrub_blended(grass, 81.0, 10.0), None);
    }

    /// Bounds follow the rest palette, not the bind pose, and a rigged model's sphere is grown.
    #[test]
    fn rest_bounds_follow_the_palette() {
        let vert = |x: f32| Vertex { pos: [x, 0.0, 0.0], color: [1.0; 4], uv: [0.0; 2], normal: [0.0, 1.0, 0.0], tangent: [1.0, 0.0, 0.0, 1.0], joints: [0; 4], weights: [255, 0, 0, 0] };
        let identity = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
        let verts = [vert(-1.0), vert(1.0)];
        assert_eq!(rest_bounds(&verts, &[identity], false), (glam::Vec3::ZERO, 1.0, glam::Vec3::X, 0.0));
        let low = [Vertex { pos: [0.0, -2.0, 0.0], ..vert(0.0) }, Vertex { pos: [0.0, 3.0, 0.0], ..vert(0.0) }];
        assert_eq!(rest_bounds(&low, &[identity], false).3, -2.0, "the lowest rest vertex's height");
        let (_, rigged, half_box, _) = rest_bounds(&verts, &[identity], true);
        assert_eq!((rigged, half_box), (RIGGED_BOUNDS_PAD, glam::Vec3::X * RIGGED_BOUNDS_PAD));
        let mut moved = identity;
        moved[3] = [10.0, 0.0, 0.0, 1.0]; // row-vector translation
        assert_eq!(rest_bounds(&verts, &[moved], false).0, glam::Vec3::new(10.0, 0.0, 0.0));
        assert_eq!(rest_bounds(&[], &[identity], false), (glam::Vec3::ZERO, 0.0, glam::Vec3::ZERO, 0.0));
    }

    /// A row is padded to the next 256-byte boundary, and an exact multiple is left as it is.
    #[test]
    fn capture_rows_pad_to_256_bytes() {
        assert_eq!(padded_row_bytes(64), 256);
        assert_eq!(padded_row_bytes(65), 512);
        assert_eq!(padded_row_bytes(1), 256);
    }

    /// The padding is dropped and BGRA becomes RGBA; an RGBA swapchain keeps its byte order.
    #[test]
    fn capture_unpads_and_reorders_to_rgba() {
        let (w, h, padded) = (2u32, 2u32, 256u32);
        let mut data = vec![0u8; (padded * h) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let p = y * padded as usize + x * 4;
                data[p..p + 4].copy_from_slice(&[10 + x as u8, 20 + y as u8, 30, 255]);
            }
        }
        let bgra = unpad_to_rgba(&data, w, h, padded, wgpu::TextureFormat::Bgra8UnormSrgb).unwrap();
        assert_eq!(bgra.len(), 16);
        assert_eq!(&bgra[0..4], &[30, 20, 10, 255]);
        assert_eq!(&bgra[12..16], &[30, 21, 11, 255]);
        let rgba = unpad_to_rgba(&data, w, h, padded, wgpu::TextureFormat::Rgba8Unorm).unwrap();
        assert_eq!(&rgba[0..4], &[10, 20, 30, 255]);
    }

    /// A format the read-back cannot order, or a buffer shorter than the frame, is an error.
    #[test]
    fn capture_refuses_unknown_formats_and_short_buffers() {
        let data = vec![0u8; 256];
        assert!(unpad_to_rgba(&data, 1, 1, 256, wgpu::TextureFormat::Rgba16Float).unwrap_err().contains("Rgba16Float"));
        assert!(unpad_to_rgba(&data, 1, 2, 256, wgpu::TextureFormat::Rgba8Unorm).unwrap_err().contains("row 1"));
    }

    /// Statically parse + validate every WGSL module the scene loads, so a shader syntax error or a
    /// bad binding is caught by `cargo test` (pipeline creation — the only runtime WGSL check —
    /// needs a GPU). Uses `naga` (dev-dependency; the same version wgpu already pulls in).
    fn validate_wgsl(name: &str, src: &str) {
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("{name}: WGSL parse failed:\n{}", e.emit_to_string(src)));
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name}: WGSL validation failed: {e:?}"));
    }

    #[test]
    fn shaders_parse_and_validate() {
        validate_wgsl("haze.wgsl + shader.wgsl", GEOMETRY_WGSL);
        validate_wgsl("shadow.wgsl", include_str!("shadow.wgsl"));
        validate_wgsl("haze.wgsl + sky.wgsl", SKY_WGSL);
        validate_wgsl("loading.wgsl", include_str!("loading.wgsl"));
        validate_wgsl("blob.wgsl", include_str!("blob.wgsl"));
        validate_wgsl("ribbon.wgsl", include_str!("ribbon.wgsl"));
        validate_wgsl("haze.wgsl + water_vs.wgsl + water.wgsl", crate::water::SURFACE_WGSL);
        validate_wgsl("water_maps.wgsl", crate::water::MAPS_WGSL);
        validate_wgsl("decal.wgsl", include_str!("decal.wgsl")); // projected-decal DecalNode pass
    }

    /// The camera uniform we upload matches the shader `Camera` struct size, the point light packing
    /// (16 B count + MAX_LIGHTS * 32 B) matches the buffer we allocate, and the spot record is the 64 B
    /// (4 × vec4) the shader `SpotLight` expects.
    #[test]
    fn uniform_sizes_match() {
        // mvp(64) + model(64) + cam_pos(16) + sun(16) + overlay(16), overlay the last vec4.
        assert_eq!(CAMERA_UNIFORM_BYTES, 176);
        assert_eq!(CAMERA_OVERLAY + 4, CAMERA_UNIFORM_FLOATS);
        assert_eq!(FRAME_ATMOSPHERE_BYTES, 544);
        assert_eq!(std::mem::size_of::<GpuLight>(), 32);
        assert_eq!(16 + MAX_LIGHTS * 32, 16 + 32 * 32);
        assert_eq!(std::mem::size_of::<SpotLightGpu>(), 64);
        // The shadow-params uniform = 4 cascade mat4 (256 B) + a params vec4 (16 B).
        assert_eq!(SHADOW_CASCADES * 64 + 16, 272);
        // The shadow atlas is 1024 × (1024*4) = 1024×4096, faithful to FUN_00755d90.
        assert_eq!(SHADOW_TILE, 1024);
        assert_eq!(SHADOW_TILE * SHADOW_CASCADES as u32, 4096);
    }

    /// Cascade split math: the four half-extents are strictly increasing (near→far coverage grows),
    /// cascade 0 equals the caller's base extent, and the factors are the documented nested set.
    #[test]
    fn cascade_split_is_monotonic_nested() {
        let ext = cascade_half_extents(10.0);
        assert_eq!(ext[0], 10.0); // cascade 0 = the tight box the caller asked for
        for c in 1..SHADOW_CASCADES {
            assert!(ext[c] > ext[c - 1], "cascade {c} must be wider than {}", c - 1);
        }
        // Widest cascade covers the far range.
        assert_eq!(ext[SHADOW_CASCADES - 1], 10.0 * CASCADE_SPLIT_FACTORS[SHADOW_CASCADES - 1]);
    }

    /// Cascade SELECTION mirrors the shader: a point inside the tight cascade 0 selects 0; a point only
    /// inside a wider cascade selects that cascade; a point outside every cascade selects `None` (→ a
    /// blob fallback grounds it). Uses real ortho VPs like `set_shadow` builds.
    #[test]
    fn cascade_selection_picks_tightest() {
        let center = glam::Vec3::ZERO;
        let dir = glam::Vec3::new(0.0, -1.0, 0.0);
        let up = glam::Vec3::Z; // dir ∥ Y → +Z up reference (matches set_shadow's guard)
        let extents = cascade_half_extents(4.0);
        let mut vps = [glam::Mat4::IDENTITY; SHADOW_CASCADES];
        for (c, &he) in extents.iter().enumerate() {
            let distance = (he * 3.0f32).max(40.0);
            let eye = center - dir * distance;
            let view = glam::Mat4::look_at_lh(eye, center, up);
            let proj = glam::Mat4::orthographic_lh(-he, he, -he, he, 0.1, 2.0 * distance);
            vps[c] = proj * view;
        }
        // Dead centre → tightest cascade 0.
        assert_eq!(select_cascade(&vps, glam::Vec3::ZERO), Some(0));
        // Just outside cascade 0 (he=4) but inside cascade 1 (he=10) → cascade 1.
        assert_eq!(select_cascade(&vps, glam::Vec3::new(6.0, 0.0, 0.0)), Some(1));
        // Far beyond the widest cascade (he = 4*15 = 60) → None (blob fallback).
        assert_eq!(select_cascade(&vps, glam::Vec3::new(500.0, 0.0, 0.0)), None);
    }

    /// The `Rt*Animation` pulse tween swings around 1.0 by ±amp: at quarter-period the sine peaks
    /// (k = 1+amp), at zero phase it's neutral (k = 1). Flicker stays bounded within [1-amp, 1+amp].
    #[test]
    fn light_animation_pulse_and_flicker_bounds() {
        let pulse = LightAnim {
            light_index: 0,
            base_intensity: 2.0,
            freq_hz: 1.0,
            amp: 0.5,
            mode: LightAnimMode::Pulse,
        };
        assert!((light_anim_factor(&pulse, 0.0) - 1.0).abs() < 1e-4); // neutral at t=0
        // t=0.25 s, freq 1 Hz → phase = TAU/4 → sin=1 → k = 1.5 → intensity 2.0*1.5 = 3.0.
        assert!((2.0 * light_anim_factor(&pulse, 0.25) - 3.0).abs() < 1e-4);
        let flick = LightAnim { mode: LightAnimMode::Flicker, ..pulse };
        for i in 0..200 {
            let k = light_anim_factor(&flick, i as f32 * 0.013);
            assert!(k >= 1.0 - flick.amp - 1e-3 && k <= 1.0 + flick.amp + 1e-3);
        }
    }

    /// A tween only rewrites its target light's intensity (`animated_lights` semantics), leaving the
    /// authored color + other lights intact. Exercised on the pure formula + index guard.
    #[test]
    fn light_animation_targets_by_index() {
        let mut lights = [3.0f32, 7.0];
        let a = LightAnim {
            light_index: 0,
            base_intensity: 4.0,
            freq_hz: 2.0,
            amp: 0.25,
            mode: LightAnimMode::Pulse,
        };
        // Apply exactly as animated_lights does for the in-range index.
        lights[a.light_index] = a.base_intensity * light_anim_factor(&a, 0.0);
        assert_eq!(lights[0], 4.0); // pulled to base at neutral phase
        assert_eq!(lights[1], 7.0); // untouched
    }

    /// The pixel-shader index rule at `0x855630`–`0x8556A6`: the draw's light class is `[ctx+0x2A0]` unless
    /// `DAT_00dfc345` is 0, which forces class 0. The byte is `ShaderLevel != 0` (`0x753838`), so ShaderLevel
    /// 0 is the only value that drops the point (class bit 0) and spot (bit 1) lights; 1, 2 and 3 pass
    /// every class through.
    #[test]
    fn shader_level_gate_follows_the_exe_index_rule() {
        for level in 0i64..=3 {
            let gate = level != 0;
            for class in 0u32..=3 {
                let got = draw_light_class(gate, class);
                assert_eq!(got, if level == 0 { 0 } else { class }, "ShaderLevel {level}, class {class}");
            }
        }
        assert_eq!(draw_light_class(false, 3) & 3, 0, "no point or spot light at ShaderLevel 0");
        assert_eq!(draw_light_class(true, 3), 3);
    }

    /// The projected-decal quad lies in the surface plane (perpendicular to the normal), is centred at
    /// the hit point lifted slightly along the normal, and carries the category + fade to every vertex.
    #[test]
    fn decal_quad_lies_in_surface_plane() {
        let d = DecalDraw {
            position: [2.0, 0.0, -1.0],
            normal: [0.0, 1.0, 0.0],   // ground: quad should lie in the XZ plane
            tangent: [1.0, 0.0, 0.0],
            size: 2.0,
            category: 2,
            alpha: 0.5,
        };
        let q = decal_quad(&d);
        // Every vertex sits at the same (lifted) height and spans ±size/2 in X and Z.
        let y0 = q[0].pos[1];
        assert!(y0 > 0.0, "quad lifted off the surface to avoid z-fighting");
        for v in &q {
            assert!((v.pos[1] - y0).abs() < 1e-5, "all verts coplanar in XZ");
            assert!((v.pos[0] - 2.0).abs() <= 1.0 + 1e-4, "spans +/- size/2 in X");
            assert!((v.pos[2] + 1.0).abs() <= 1.0 + 1e-4, "spans +/- size/2 in Z");
            assert_eq!(v.category, 2.0);
            assert_eq!(v.alpha, 0.5);
        }
        // The centred UVs cover the full quad corners (-1..1).
        assert!(q.iter().any(|v| v.uv == [-1.0, -1.0]));
        assert!(q.iter().any(|v| v.uv == [1.0, 1.0]));
    }

    /// A degenerate (zero) normal falls back to +Y rather than producing NaNs.
    #[test]
    fn decal_quad_handles_degenerate_normal() {
        let d = DecalDraw {
            position: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 0.0],
            tangent: [0.0, 0.0, 0.0],
            size: 1.0,
            category: 0,
            alpha: 1.0,
        };
        let q = decal_quad(&d);
        for v in &q {
            assert!(v.pos.iter().all(|c| c.is_finite()), "no NaNs from a degenerate normal");
        }
    }
}
