# mercs2_ue

Mercenaries 2 game data for Unreal Engine: a static library with a C interface that opens the game's
archives and hands out models, terrain cells, textures and layer placements already in Unreal's space.

## What it is

An Unreal plugin links `libmercs2_ue.a` (`mercs2_ue.lib` on Windows) and includes
[`include/mercs2_ue.h`](include/mercs2_ue.h). The plugin parses no game format and converts no axis:

- every format is read by the decoders the engine itself uses (`mercs2_engine`, `mercs2_formats`);
- every position, direction, rotation, length and triangle leaves the library converted by one module,
  [`src/space.rs`](src/space.rs).

| Call | Returns | Read through |
|---|---|---|
| `m2ue_open` | the game: the WAD stack around a level archive, and the pixel shaders' samplers from the `shader3.bin` beside it | `mercs2_engine::asset::AssetSource::discover`, `mercs2_engine::render::pixel_samplers` |
| `m2ue_model_load` | a model, every LOD block of its chain, posed at rest | `mercs2_engine::model::Model::load` |
| `m2ue_model_load_skinned` | the same model to be skinned: its vertices as authored, its skeleton (`m2ue_mesh_bones`) and each vertex's bones and weights (`m2ue_mesh_skin`) | `mercs2_mesh::SkinData`, `mercs2_mesh::BoneRig` |
| `m2ue_idle_clip` | the clip a character of a template stands in with nothing in its hands | `mercs2_engine::game_world::HumanAnimData` (the `AnimationLookup` query for the Upright idle handle) |
| `m2ue_clip_load` | a clip posed on one model's skeleton, one key per frame: every bone relative to its parent, a driven bone with the clip's own offset (which is what moves the hips), the root at rest | `mercs2_engine::game_world::load_clips_for_rig`, `mercs2_engine::pose::animate_locals` for the rotations |
| `m2ue_distant_terrain_load` | the low-resolution terrain of the whole map: 400 tiles as the sections of one mesh, each with the tile's own material, and each tile's square | `mercs2_formats::terrain::load_terrain` and `tile_materials`, `mercs2_engine::game_world::terrain_to_vertices` |
| `m2ue_scrub_load` | a ground cover pack: its tufts as the sections of one mesh, each tuft's fade depths, and one finished matrix per instance | `mercs2_engine::mesh::build_scrub`, `mercs2_formats::scrub` |
| `m2ue_material_two_sided` | whether a material's flags draw it from both sides | `mercs2_engine::render::material_cull` |
| `m2ue_terrain_cell_load` | a hi-res terrain cell, cell-local | `mercs2_engine::mesh::build_terrain_cell` |
| `m2ue_terrain_cell_collision_load` | a terrain cell's collision: its one triangle mesh, cell-local | `mercs2_formats::havok::parse_phy2_body` |
| `m2ue_model_collision_load` | a model's collision in its intact state, as triangles in the model's space, with what they are made of (`m2ue_collision_counts`) | `mercs2_formats::phy2_records::Collider`, `mercs2_formats::render_node::activation_enable` |
| `m2ue_template_find` | a template by its name: its key, its model, and whether it is a prop, a vehicle or a character | `mercs2_formats::worldentity::WorldEntity` |
| `m2ue_human_movement` | a character template's `_HumanPhysics` record: capsule, four speeds, jump, gravity, turn rate, slope, in field order | `mercs2_formats::worldentity`, the record's fields checked by name against its schema |
| `m2ue_locomotion` | the clips a character stands, walks, jogs, runs and sprints in with nothing in its hands, and the speed each carries its root at | the `AnimationLookup` query for the Upright handles (`mercs2_engine::anim::select`), `mercs2_engine::game_world::load_clips_for_rig` |
| `m2ue_air_clips` | the clips a character takes off, jumps, is in the air, falls and lands in with nothing in its hands | the `AnimationLookup` query for the handles of the `ActionTable`'s jump and fall rows |
| `m2ue_on_foot_camera` | the on-foot camera: the control points of its eye's and its look point's curves, its field of view and its resting tilt | constants of the PC exe's on-foot camera class, cited in `human::OnFootCamera` |
| `m2ue_car_tuning` | a car template's `_CarPhysicsV2` record: 97 named fields in record order (99 floats), speeds, lengths and the steering lock converted | `mercs2_formats::worldentity`, each field checked by name hash against the schema |
| `m2ue_car_wheels` | a car's wheels: the bones its `_CarWheel` records name for the suspension, the steering and the spin, as indices into the model's skeleton, and whether each is a rear wheel | `mercs2_formats::worldentity`, `mercs2_engine::model::Model` |
| `m2ue_collision_pieces` | a model's collision shape by shape, as runs of its vertices: what a moving body's convex pieces are built from | `mercs2_formats::phy2_records::Collider` |
| `m2ue_texture_load` | a texture's whole mip chain, block-compressed as shipped, and its largest mip decoded to RGBA | `AssetSource::extract_texture_hires`, `texture_encode::decode_dxt_surface` |
| `m2ue_position` | a point from the game's scripts, converted | `space::position` |
| `m2ue_layers` | every layer: its name hash, whether a `layers_static` or a `vz_state_*` block ships it, and that block's name | the archives' `ASET` rows of type 9, `mercs2_formats::world_index::WorldIndex` |
| `m2ue_stand_in_load` | a far-distance stand-in (`TinyGeometryObject`): one section per world object, state and material | `mercs2_formats::tiny_model::TinyModel` |
| `m2ue_mesh_lod_switch_distance` | the distance from the main camera at which a model's tier takes over from the one before it | the model header's reference distance through `mercs2_engine::render_state::lod_rung`'s rule |
| `m2ue_layer_load` | a layer's placed entities: model, terrain cell, tile, ground cover, light, far-distance stand-in; each with its wake radius, whether it is a prop, a vehicle or a character, and the kit profile its template names | `mercs2_engine::worldutil::PlacedCatalog`, `mercs2_core::hibernation::HibernationScale`, `mercs2_formats::mixr::kit_templates` |
| `m2ue_model_is_kit`, `m2ue_kit_load` | a character kit: its mesh with the part each section belongs to, the table of parts that may be worn together, its profiles, and the combinations the game enumerates for each | `mercs2_formats::mixr::Mixr`, `mercs2_formats::orchestrator::machine_node_enable` |
| `m2ue_save_layers` | the names of the layers a save file has loaded (its `tLayerData`) | `mercs2_formats::save` |
| `m2ue_atmosphere_at` | the light of the atmosphere setting that applies at a place: time of day, sun direction, the direction of sunrise, light colour, rim colour, six ambient faces, Mie phase constant | the `AtmosphereBase` records and `LineRegion` polygons of the static world's layers, and the `worldentity`'s (`mercs2_formats::schema`, `mercs2_formats::worldentity`) |
| `m2ue_model_exists` | whether the level archive ships a model | `mercs2_engine::wad::has_model` |
| `m2ue_length` | a length in metres, converted | `space::length` |
| `m2ue_hash` | `pandemic_hash_m2` of a name | `mercs2_formats::hash` |

A mesh is one vertex buffer, one triangle list and its sections. A section carries what the game's
draw gate reads, so the caller can build Unreal LODs from the game's own tiers:

- `lod_mask` — the tiers the draw is drawn at (bit `n` = tier `n`), after a finer LOD block has taken
  over the tiers it re-authors;
- `node_enabled` — whether the draw shows on an entity with no destruction state (0 for wreckage);
- the material: shader key, flags, whether it is alpha-tested or blended, texture hashes by slot, pixel
  constants; for a terrain ground draw, the global map, detail map, four layers and their planar
  projections;
- what the material's pixel shader samples (`diffuse_map`, `slot1_map` with `slot1_role`,
  `normal_map`): a slot means what the shader's sampler at that stage is named in the game's shader
  store (`shader3.bin`, beside the level archive), read by `mercs2_engine::render::material_slots`.
  Stage 1 is a specular mask or an emissive map depending on the shader;
- on a stand-in's section, `object` — the entity it stands in for — and `ruined`, which of that
  entity's two states the section is.

## When the game draws what

Four rules decide whether and how an entity is drawn, and the library hands each one over as a
distance in Unreal units or a set of names:

- **Wake radius** (`M2uePlacement::wake_radius`). The game draws an entity only while a viewer is
  within `trunc(1.2 × Distance)` metres of it on the ground plane, `Distance` being its template's
  hibernation distance (`HibernationScale::single_player`).
- **Stand-ins** (`M2UE_PLACEMENT_TINY_STAND_IN`). One model per 200 m cell holds a part for each world
  object of the cell; the game draws an object's part while the object itself is not drawn, that is,
  from the object's wake radius outward.
- **Model tiers** (`m2ue_mesh_lod_switch_distance`). The selector (`FUN_00470740`) takes
  `x = distance / (reference × factor)` and draws tier `floor(log2 x) + 1`, held to the model's tiers:
  tier `n` starts at `reference × factor × 2^(n-1)`. `reference` is the model header's `+0x38`;
  `factor` is the main camera view's (`data::MAIN_VIEW_LOD_FACTOR`, read from retail memory).
- **Layers** (`m2ue_layers`, `m2ue_save_layers`). The layers of the `layers_static` block are the static
  world; the game's scripts add and remove the others as a save progresses, and a save names the ones
  it has loaded.

## Space

The game's world is Y-up and in metres, Unreal's is Z-up and in centimetres:

```text
(x, y, z) m  →  (100·x, 100·z, 100·y) cm
```

Exchanging two axes is a reflection. Retail's projection carries a mirror (`m00` = -1.92 at viewport
`+0xB30` with the camera's right vector at +X, the `23fe7f38` PMC capture), so looking along +Z, +X is
on the left of the screen; Unreal's axes are X forward, Y right, Z up with no mirror. The reflection
puts the game's screen-right on Unreal's for every view direction. From it:

| | Game | Unreal |
|---|---|---|
| direction | `(x, y, z)` | `(x, z, y)` |
| rotation quaternion | `(x, y, z, w)` | `(-x, -z, -y, w)` |
| triangle `(a, b, c)` | `cross(b - a, c - a)` along the normal | same order; the cross product opposes the normal, Unreal's front face |
| texture coordinate | V = 0 at the top row | unchanged |

`src/space.rs` tests each row; `tests/retail.rs` measures the triangle row on shipped models.

## Building and linking

```bash
cargo build -p mercs2_ue --release      # target/release/libmercs2_ue.a
```

The archive carries the engine crate's dependencies, so the program that links it also links their
system libraries. The list for a target is printed by:

```bash
cargo rustc -p mercs2_ue --release --lib --crate-type staticlib -- --print native-static-libs
```

On `aarch64-apple-darwin` that is the frameworks AudioUnit, CoreAudio, IOKit, QuartzCore, CoreGraphics,
Metal, Foundation, CoreFoundation, ApplicationServices, CoreVideo, Carbon and AppKit, and the libraries
`objc`, `iconv` and `m`.

The archive also contains the vendored Lua 5.1.5 objects (`lapi.o` … `lzio.o`, from `mercs2_luac`); a
program that links another Lua links two sets of `lua_*` symbols.

Those C objects are compiled for the SDK's own macOS version unless `MACOSX_DEPLOYMENT_TARGET` says
otherwise, and a linker targeting an older version warns about each one. For Unreal, build with the
version UnrealBuildTool prints as "minimum Target OS version" (14.0 for UE 5.9):

```bash
MACOSX_DEPLOYMENT_TARGET=14.0 cargo build -p mercs2_ue --release
```

UnrealBuildTool does not treat the archive as an input of the module that links it: after replacing
`libmercs2_ue.a`, delete the plugin's built `.dylib` so the next build links again.

## Calling it

```c
#include "mercs2_ue.h"

M2ueGame *game = m2ue_open("/path/to/data/vz.wad");
if (!game) { /* m2ue_last_error() says why */ }

M2ueMesh *hall = m2ue_model_load(game, m2ue_hash("pmcoutpost_interior_hq"));
size_t vertex_count, index_count, section_count;
const M2ueVertex  *vertices = m2ue_mesh_vertices(hall, &vertex_count);
const uint32_t    *indices  = m2ue_mesh_indices(hall, &index_count);
const M2ueSection *sections = m2ue_mesh_sections(hall, &section_count);
/* ... build the mesh ... */
m2ue_mesh_free(hall);

M2ueLayer *layer = m2ue_layer_load(game, m2ue_hash("Vz_State_PmcInterior"));
size_t count;
const M2uePlacement *placed = m2ue_layer_placements(layer, &count);
/* placed[i].kinds says what each entity draws; position and rotation are Unreal's */
m2ue_layer_free(layer);

m2ue_close(game);
```

A call that fails returns `NULL` (or 0 where it returns a number) and leaves a message for
`m2ue_last_error()`, valid on that thread until its next call. A panic inside the library is caught at
the boundary and reported the same way. A game handle is used by one thread at a time.

## Modules

- `space` — game space to Unreal space.
- `atmosphere` — the atmosphere settings, their regions, and the light a setting gives.
- `kit` — character kits: parts, the rules for wearing them together, and each section's part.
- `anim` — which clip a character stands in, and a clip posed on a model's skeleton.
- `scrub` — ground cover packs: tufts, their fade, and each instance's matrix.
- `collision` — what physics runs into: a terrain cell's mesh, a model's shapes placed and made
  triangles.
- `human` — a character on foot: its movement record, and the clips of its gaits with their speeds.
- `car` — a car: its tuning record and its wheels.
- `data` — the decoders' output posed at rest, converted, and laid out as the header's records.
- `ffi` — the C interface.

## Notes

- **`m2ue_open` mounts what the game mounts.** A `vz-patch.wad` or language archive beside the level
  archive is part of the stack, so an installed mod's layers and assets are returned with the game's.
- **Models and terrain cells are read from the level archive**, as `Model::load` and the engine's
  terrain loader read them; a model only an overlay archive ships is not found.
- **A model comes two ways.** `m2ue_model_load` poses it at rest with no skeleton, to draw as it
  stands. `m2ue_model_load_skinned` (and a kit's mesh) leaves the vertices where they were authored
  and adds the skeleton and the weights.
  - A bone has two poses. `bind` is the bone in model space in the pose the vertices were authored
    against; the game skins a vertex `v` of bone `b` to `v · bind[b]⁻¹ · pose[b]`. `reference` is the
    bone relative to its parent while no clip drives it, which is how the model stands.
  - The two are not one pose. A vehicle's part carries its parent's bind (a turret's is the hull's
    origin) and the reference pose puts it in its place. A skeleton built from `bind` skins exactly as
    the game does and has to be posed by the reference chain to stand.
  - Vertices posed at rest on a skeleton in the reference pose would be simpler for a caller whose
    rest pose is its bind pose, and are not handed out: over the 171 placed character and vehicle
    models of retail `vz.wad`, 18 characters and 2 vehicles have a blended vertex whose bones rest it
    0.1 to 72 mm apart, and such a mesh deforms differently from the game's.
  - The retail test skins every one of the 171 through `bind` and the reference chain and lands within
    0.0005 cm of the rest mesh. Every skeleton has one root; every bind is a rotation and a
    translation; a reference local that carries skin is a rotation, a translation and at most a scale
    (four are scaled along one axis, on two character models). 73 bones that carry no skin have
    sheared reference locals.
  - A skinned mesh's bounds are of the model at rest.
  - **A bone's name does not single it out.** Four of the 171 (vehicles `0x1CE8F54F`, `0x89D8DE72`,
    `0x905B2A87`, `0xB6EDE80B`) give one name hash to several bones: 7, 1, 1 and 3 more bones than
    names. A bone is its index in `m2ue_mesh_bones`; skin, clips and poses all go by that index.
- **The distant terrain is the whole map at once.** 400 tiles of 400 m, 203,514 vertices and 271,150
  triangles, between -168 m and 436 m, each where it lies in the world.
  - A tile's centre is its square's; every one of the 400 placed terrain cells has its entity at a
    tile's centre, which is how a caller pairs a tile with the cell it stands in for.
  - A tile's section carries the tile's own material, an ordinary lit one: all 400 name
    `PgDiffSpecFP` (`shader3.bin` record 121: sun × N·L × shadow plus the ambient cube, times the
    diffuse map) with one texture, diffuse and ambient constants of 1 and a specular constant of 0.
    Tiles that differ in material are an error.
  - The one texture is `vz_lrterrain` (`0xA007B5B9`, 2048², an ordinary texture of the archive),
    sampled by the vertex's place on the map: `u = (4000 − x) / 8000`, `v = (4000 − z) / 8000`.
  - **That map is the cells' own ground maps made small**, so it is a surface colour as they are. A
    sixteenth of a cell's own map (`ground.global`) and the tiles' map over the same ground
    correlate at 0.955 over all 400 cells (mean luma 42.4 and 44.8 of 255); under the three other
    orientations of the map the correlation is 0.37 or less.
- **The game does not collide with what it draws.** A container ships its solid shapes apart from
  its render geometry, in its `PHY2` chunk.
  - A terrain cell has one triangle mesh. Over the 400 placed cells that is 2,065,722 vertices and
    3,983,915 triangles, none reaching past its cell's 400 m square; nine in ten of its vertices have
    a drawn vertex within 1 m on plan, at a median 0.6 cm of height apart (95th percentile 12 cm).
  - A model has meshes, convex hulls, boxes and (two models) a sphere, each in the frame of a record
    that names its skeleton node and places it (`docs/modernization/physics_havok_spec.md` §1.6). A
    part can be there twice: a truck's door as a hull of the body, and again as its own piece for when
    it has come off.
  - `m2ue_model_collision_load` hands over the **intact state**: the shapes whose node, and whose
    rigid piece's node, the model shows as it activates with no saved destruction, which is the rule
    `m2ue_model_load` draws by. That collision follows a node's show and hide is inferred from the
    state machine's commands, not read from the code that builds the bodies.
  - Over the 1,375 placed prop and vehicle models: 1,325 have collision (2,324 meshes, 2,967 hulls,
    400 boxes and 2 spheres, 479,351 triangles), 50 have none (46 ship no collider, 4 an empty one),
    and 15,305 shapes are left out as hidden: wreckage and detached pieces.
  - **A hull is the solid its planes bound.** Its stored vertices lie inside that solid by the shape's
    convex radius, and can be as few as one. A box is its twelve triangles. A sphere is 320 triangles
    with their corners on it, the flats up to 1.9 % of the radius inside: the one shape triangles only
    approximate.
  - 61 models' collision reaches more than 25 cm past what they draw at rest. The furthest are
    colliders for something the model does not draw: a blocker or a pair of ramps beside a flat marker.
  - Mass, friction and joints are in the same chunk and are not handed over, so nothing here says
    which props the game lets a push move.
- **A character's movement is one record and five clips.** `m2ue_human_movement` hands over the
  template's `_HumanPhysics` record whole, 33 floats in field order, lengths and speeds converted.
  - The record has no units. Lengths are taken as metres and speeds as metres a second, from the
    values (a 1.8 m capsule, a gravity of 9.8 on the non-player templates) and from the clips' root
    speeds agreeing with the speed fields.
  - The record's four speeds and the Upright stance's four moving clips are one ladder. The handles
    the engine calls run, sprint and full sprint are the record's jog, run and sprint: `mattias`'s
    clips carry their root at 1.55, 4.13, 5.42 and 10.33 m/s under a record of 1.5, 4.5, 5.5 and 10.
  - **The record is the speed, not the clip.** `jen`'s record says 2, 5, 7 and 12 m/s over clips that
    stride at 1.55, 4.65, 6.97 and 10.33. `m2ue_locomotion` gives each clip's own speed
    (`root_speed`, the root's travel over the clip's length) so a caller can play it in step; the
    rule the game scales a clip by is not decoded.
  - The three mercenaries: `mattias` 1.5 / 4.5 / 5.5 / 10 m/s, `chris` 1.5 / 4.5 / 6.25 / 10, `jen`
    2 / 5 / 7 / 12; each a 0.4 m by 1.8 m capsule.
  - **The game picks a gait's clip by the speed the character is going.** Its picker (the code at
    `0x0073D940`, pc-v10; Ghidra has no function there) compares a speed with the midpoints of the
    record's speeds, which `FUN_0073CBB0` stores at the controller's `+0x15AC`, `+0x15B0`, `+0x15B4`: under (walk + jog) / 2 the walk, under (jog + run) / 2 the jog, under
    (run + sprint) / 2 the run, else the sprint; a sprint no faster than the run is never picked.
    Which speed a full push of the stick asks for with no key held is not decoded.
  - `m2ue_air_clips` gives the seven clips of a jump and a fall, by the `ActionTable` rows
    `Upright.JumpTakeoffStationary` and `...Moving`, `Upright.Jump`, `InAir.Jump`, `InAir.Fall`,
    `Upright.JumpLandStationary` and `...Moving`. The `HumanStateTable` orders them: take-off to
    jump as the character leaves the ground; jump to the in-air loop when its clip completes, or to
    the fall loop on the table's Falling event (what raises it is not decoded); a landing on touching
    the ground, the moving one only from a jump while moving; a landing to the idle. None of these
    handles has a row of `mattias`'s own, so he plays the shared empty-handed clips; `chris` and
    `jen` have their own take-off, jump and landings.
  - Not handed over: the clips of a turn, a strafe, a crouch or a fall's impact, and any stance but
    Upright with empty hands.
- **The on-foot camera is the game's code, not its archives**, and it does not orbit a point. The PC
  exe's on-foot camera class (v1.0, vtable `0x00BD2100`) keeps a pitch parameter `t` clamped to 0..1
  (`camera + 0x61C`) and evaluates two quadratic Bezier curves at it each frame (`FUN_0071DC40`
  calling `FUN_0070CCA0`): the eye's, with control points at `0x00DFBE88`, and the looked-at
  point's, at `0x00DFBEAC`. A point is `(x, y up, z behind)`, turned by the camera's yaw plus pi;
  every `x` is 0.
  - Eye `(3.5 up, 1.4 behind)`, `(2.1, 3.0)`, `(0.5, 1.25)`; look point `2.0`, `1.5`, `2.0` up on the
    character's axis. The view runs from 47 degrees down at `t = 0` to 50 degrees up at `t = 1`, and
    tilts one way all along.
  - The exe gives no unit and the frame's origin is not read. Metres from the feet are taken from
    one frame captured in the running game with the camera at rest: the eye 2.09 m above and 2.16 m
    behind the hero's spawn point, looking 7.5 degrees down, against 2.05, 2.16 and 7.9 on the curves
    at `t = 0.5`. A straight blend through the middle control point would put the eye 3.0 m behind.
    `rest` is that 0.5; what sets it in the game is not found.
  - The field of view is the dword at `0x00BEAE2C`, 0.95975 radians (54.99 degrees), which the held
    weapon's `HumanCameraModifier` multiplies; the game's scripts set 55. Whether it is measured top
    to bottom or side to side is not read.
  - Not handed over: the curves the class uses crouched (`0x00DFBED0`, lowered by 0.3), further
    tables whose conditions are not decoded, the weapon's multipliers, and the camera's smoothing.
- **A car is one record and its wheels.** The game's car code reads every `_CarPhysicsV2` field by
  its name (`FUN_00658F60`, pc-v10), so the field names are the game's own; the header names each
  value's index.
  - Converted: `MaxSpeed`, `ReverseMaxSpeed` and `LowSpeedLimit` from kilometres an hour (the game
    multiplies the chassis speed by 3.6 before comparing) to units a second; the wheel radii and
    suspension lengths from metres; `SteerMaxAngle` from radians to degrees; `CenterOfMassOffset` as
    a direction of its length. Everything else is as stored.
  - A wheel record names four bones and an axle. A pose bone it leaves 0 is the suspension bone
    (`FUN_0044DF60`). The test's four cars have four wheels each; the Austin semi has six.
  - What the numbers do is the game's own car model, not a general one; the user-facing summary of
    how its gearbox, torque, brakes, friction and suspension work is in the project memory and the
    vehicle code map.
- **Ground cover is handed over as instances.** A pack's tufts are the sections of one mesh, and each
  instance is one matrix that takes a tuft's vertex to the cell's space.
  - The matrix is the game's vertex shader (`vs_scrub`): `R·p + t + shear · (up · R·p)`. For a tuft
    drawn by a `*_ShearVertically` shader the shear stands it straight up on a slope, so its matrix
    is not a rotation and a scale. Normals are not sheared by the game; a caller that transforms a
    normal by the instance matrix shears it.
  - A tuft's alpha is whole up to `whole_to` and falls to 0 at `gone_at`
    (`(gone_at − depth) / (cull − gone_at)`; a 50/70 tuft is whole to 30 m and gone at 50 m, not
    faded from 50 to 70).
  - Retail `vz.wad` places 1,043 packs: 17 are not shipped, 6 hold nothing, and the rest hold 4,000
    tufts (3,360 sheared, 2,282 alpha-tested) and 1,767,683 instances, at most 30,029 in one. No tuft
    fades before 10 m and all are gone by 50 m.
  - 1,394 instances in 29 packs have a matrix of zeros with a place: a tuft of no size, which draws
    nothing. They are handed over as that.
  - Wind is not part of this interface, and neither are the patches the game culls by.
- **A clip is handed over posed.** `m2ue_clip_load` gives, for each key of the clip and each bone of
  the model, the bone relative to its parent, so a caller keys them and resolves no track.
  - It is the engine's pose (`animate_locals`): a driven bone takes the clip's rotation and scale and
    keeps the reference pose's offset from its parent; the root keeps its reference local; a bone the
    clip does not drive keeps its reference local in every key. The clip's own translations are not
    applied.
  - Keys are evenly spaced over the clip's length (`duration / (frames - 1)` apart).
  - A clip is looked for in every animation group that binds to the model's nodes, and the one that
    binds the most of them is taken (`load_clips_for_rig`).
  - `m2ue_idle_clip` is one selection, the standing idle with no equipment. Over retail `vz.wad` all
    143 placed (model, template) pairs of characters resolve to one, and all 61 (model, idle) pairs
    pose; the longest is 3.34 s and 101 keys. No other handle, and no vehicle clip, is selected by
    this interface.
- **Light intensity is the game's own number** (`LightObject` `params[0]`), in no Unreal unit.
- **A person's model is a kit or a single character.** A placed person (`M2UE_ARCHETYPE_CHARACTER`)
  names a model. Where the model carries a part mixer (`MIXR`) it is a kit: `m2ue_model_load` on it
  draws nothing, and `m2ue_kit_load` gives its parts.
  - A part is a skeleton node the game switches to `visible`. A section belongs to the one part that
    shows its node; a kit in which two parts show one node, or a part hides a node drawn on everybody,
    is an error and not a guess.
  - The compatibility table is not symmetric.
  - `m2ue_kit_outfits` is the game's own enumeration for a profile (`Mixr::outfits`, a port of
    `FUN_00460710`). **Which of them a spawned person wears is not read**: the selector
    (`FUN_004609A0`) runs in the SecuROM VM.
  - `M2uePlacement.mixer_profile` is the template's `ModelMixerProfile`, 0 when it names none.
- **The sun's circle.** `M2ueAtmosphere.sunrise` is the unit direction toward the sun at time 0, and
  `toward_sun = cos(π · time) · sunrise + sin(π · time) · up`: the same fit as the direction itself,
  given as its axis so a caller can carry the sun through a whole day.
- **An atmosphere is one setting, settled.** The level ships `AtmosphereBase` records, each a named
  setting (`default`, `warzone`, `night`, `pmc`, …) on a region of the map or, for outside every
  region, on entity `0x900000CF`. The game blends its live atmosphere toward the setting of the region
  the viewer is in, over the setting's own blend time; `m2ue_atmosphere_at` gives the setting itself.
  - The region is the last one, in the records' order, whose polygon holds the point. Where regions
    overlap, the game's own choice also depends on the path the viewer took.
  - A region's setting is `default` until a mission script changes it; the call takes the name.
  - A region a save's layers add on top of the static world is not read.
  - The ambient faces, the rim colour and the Mie constant are the record's values. **The sun's
    direction and the light's colour are derived, and the exe's own producer of them is not found.**
    The direction is a fit to five retail captures (`(-cos θ · cos A, sin θ, -cos θ · sin A)`, θ = π ·
    `LightTime`, A = -150°, the live `LightAngle` in all five). The colour is `LightMultiplier ×
    LightIntensity`; the game's is that times a tint that reddens as the sun gets lower (1.03 to
    1.10 in red, 0.82 to 0.94 in blue in the captures).
  - `data/atmosphere_captures.tsv` holds the light block the game builds every frame
    (`FUN_00465630`, `0x018C2190`) as read from four retail memory captures; its header names each
    column's address and each row's capture. The retail test holds the records against it: the PMC
    capture's block is the `pmc` setting of the interior region, to the last digit in the ambient
    faces and the rim colour.
- **The tier distances are the main camera's.** The selector's factor is per view and no writer of it
  is known; the runtime's lowest tier (`M+0x80`) has no known source in the files and is taken as 0.
- **Record layouts are pinned on both sides**: `const` assertions in `src/ffi.rs` and
  `M2UE_STATIC_ASSERT` in the header hold the same sizes and offsets.

## Tests

`cargo test -p mercs2_ue` runs the conversion, posing and interface tests without the game.
`cargo test -p mercs2_ue --features retail --test retail` (or `cargo xtask retail-test`) reads the
retail `vz.wad` named by the repo-root `.mercs2-local.toml` through the C interface.
