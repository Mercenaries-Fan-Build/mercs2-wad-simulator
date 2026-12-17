/* mercs2_ue — Mercenaries 2 game data for Unreal Engine.
 *
 * The C interface of the `mercs2_ue` static library (crates/mercs2_ue). Everything it returns is
 * already in Unreal's space: Z up, centimetres, left-handed, triangles ordered for Unreal's front
 * face. The caller converts nothing. `src/space.rs` holds the conversion and its evidence.
 *
 * Objects are opaque pointers freed with their own function. A call that fails returns NULL (or 0
 * where it returns a number) and leaves a message for m2ue_last_error(). Buffers belong to their
 * object and live until it is freed. A game handle is used by one thread at a time.
 *
 * The records below are `#[repr(C)]` structs in src/data.rs and src/ffi.rs; the static assertions
 * pin the sizes and offsets both sides were built with.
 */
#ifndef MERCS2_UE_H
#define MERCS2_UE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
#define M2UE_STATIC_ASSERT(cond, msg) static_assert(cond, msg)
extern "C" {
#else
#define M2UE_STATIC_ASSERT(cond, msg) _Static_assert(cond, msg)
#endif

typedef struct M2ueGame M2ueGame;
typedef struct M2ueMesh M2ueMesh;
typedef struct M2ueTexture M2ueTexture;
typedef struct M2ueLayer M2ueLayer;
typedef struct M2ueLayerList M2ueLayerList;

/* Texture slots a material record carries. */
#define M2UE_MATERIAL_TEXTURE_SLOTS 10

/* One vertex, posed at rest. */
typedef struct M2ueVertex {
    float position[3];
    float normal[3];
    float tangent[3];
    /* The bitangent itself, not a sign. */
    float bitangent[3];
    /* As authored: V = 0 is the top row of the texture. */
    float uv[2];
    float color[4];
} M2ueVertex;

/* The parameters of a terrain ground draw. */
typedef struct M2ueGround {
    /* The cell's own map, stretched over the whole cell. */
    uint32_t global;
    /* The shared detail map; meaningful when has_detail is 1. */
    uint32_t detail;
    /* The four detail layers' diffuse maps; layer n is meaningful when bit n of layer_mask is set. */
    uint32_t layers[4];
    uint8_t has_detail;
    uint8_t layer_mask;
    uint8_t _pad[2];
    /* An Unreal WORLD position P (centimetres) samples layer n at
     * (layer_uv[n][0] . (P, 1), layer_uv[n][1] . (P, 1)). */
    float layer_uv[4][2][4];
    /* The ground material's UV scale, per centimetre. */
    float uv_scale[2];
} M2ueGround;

#define M2UE_SECTION_MATERIAL 0
#define M2UE_SECTION_GROUND 1

/* M2ueSection.slot1_role: what the pixel shader samples at stage 1. */
#define M2UE_SLOT1_NONE 0
#define M2UE_SLOT1_SPECULAR 1
#define M2UE_SLOT1_EMISSIVE 2

/* The alpha an alpha-tested material's pixel must exceed, of 255. */
#define M2UE_ALPHA_REF 0x4D

/* One draw: a run of triangles with one material. */
typedef struct M2ueSection {
    uint32_t index_start;
    uint32_t index_count;
    /* The LOD tiers this draw is drawn at: bit n = tier n. 0xFF on a terrain cell. */
    uint8_t lod_mask;
    /* 1 when the draw shows on an entity with no destruction state; 0 for wreckage and break pieces. */
    uint8_t node_enabled;
    /* The LOD block the geometry came from: 0 is the coarsest. */
    uint8_t rung;
    /* M2UE_SECTION_MATERIAL or M2UE_SECTION_GROUND. */
    uint8_t kind;
    /* The skeleton node the draw hangs from; negative for none. */
    int16_t node;
    /* The material's on-disk flags word: blend mode, alpha test, two-sided. */
    uint16_t material_flags;
    /* 1 when the material is alpha-tested: a pixel draws when its alpha exceeds M2UE_ALPHA_REF of 255. */
    uint8_t alpha_tested;
    /* 1 when the material draws blended. */
    uint8_t blended;
    /* On a stand-in's section: 1 for the part drawn while `object` is ruined, 0 for the part drawn
     * while it is intact. 0 elsewhere. */
    uint8_t ruined;
    /* What slot1_map is to the pixel shader: M2UE_SLOT1_NONE, M2UE_SLOT1_SPECULAR or
     * M2UE_SLOT1_EMISSIVE. */
    uint8_t slot1_role;
    /* The hash of the material's pixel shader name; 0 for no material. */
    uint32_t shader_key;
    /* On a stand-in's section: the entity key of the world object it stands in for. 0 elsewhere. */
    uint32_t object;
    /* The textures the pixel shader declares a sampler for; 0 where it samples none, and all 0 on a
     * ground section. diffuse_map is its diffuseMap. slot1_map is its specularMap (the highlight
     * mask) or its emissiveMap (added after lighting, times the emissive constant), as slot1_role
     * says. normal_map is its normalMap: tangent-space, X in alpha, Y in green, Z to reconstruct. */
    uint32_t diffuse_map;
    uint32_t slot1_map;
    uint32_t normal_map;
    /* Slot 0 diffuse, 1 specular, 2 normal, then whatever else the shader binds. */
    uint32_t texture_count;
    uint32_t textures[M2UE_MATERIAL_TEXTURE_SLOTS];
    /* Pixel constants: diffuse, specular, ambient, emissive, subsurface, constant0. */
    float material_data[6][4];
    /* Meaningful when kind is M2UE_SECTION_GROUND. */
    M2ueGround ground;
} M2ueSection;

/* 1 when a material with these flags (M2ueSection.material_flags) is drawn from both sides, 0 when
 * the game culls its back faces. */
uint32_t m2ue_material_two_sided(uint16_t material_flags);

#define M2UE_TEXTURE_BC1 1 /* DXT1 */
#define M2UE_TEXTURE_BC3 3 /* DXT5 */

typedef struct M2ueTextureInfo {
    uint32_t width;
    uint32_t height;
    /* M2UE_TEXTURE_BC1 or M2UE_TEXTURE_BC3. */
    uint32_t format;
    uint32_t mip_count;
} M2ueTextureInfo;

/* M2ueLayerInfo.kind: which block ships the layer. */
#define M2UE_LAYER_OTHER 0
/* A layers_static block: the world that is always there. */
#define M2UE_LAYER_STATIC 1
/* A vz_state_* block: an overlay the game's scripts load for a world state or a mission. */
#define M2UE_LAYER_STATE_OVERLAY 2

typedef struct M2ueLayerInfo {
    uint32_t hash;
    uint32_t kind;
} M2ueLayerInfo;

/* Bits of M2uePlacement.kinds. */
#define M2UE_PLACEMENT_MODEL (1u << 0)
#define M2UE_PLACEMENT_TERRAIN_CELL (1u << 1)
#define M2UE_PLACEMENT_LOW_RES_TILE (1u << 2)
#define M2UE_PLACEMENT_SCRUB (1u << 3)
#define M2UE_PLACEMENT_LIGHT (1u << 4)
/* The entity never moves. */
#define M2UE_PLACEMENT_STATIC (1u << 5)
/* A far-distance stand-in for the world objects of one 200 m cell. The game draws an object's part
 * of it only while that object is not itself drawn, so it is never M2UE_PLACEMENT_MODEL; `model`
 * holds the stand-in's model. */
#define M2UE_PLACEMENT_TINY_STAND_IN (1u << 6)

#define M2UE_LIGHT_POINT 2
#define M2UE_LIGHT_SPOT 3

/* One placed entity of a layer. */
typedef struct M2uePlacement {
    uint32_t key;
    /* The entity's template; 0 for none. */
    uint32_t template_key;
    /* M2UE_PLACEMENT_* bits; each hash below is meaningful only when its bit is set. */
    uint32_t kinds;
    /* With M2UE_PLACEMENT_MODEL the model the entity is drawn as; with
     * M2UE_PLACEMENT_TINY_STAND_IN the stand-in's model. */
    uint32_t model;
    uint32_t terrain_cell;
    uint32_t low_res_tile;
    uint32_t scrub;
    float position[3];
    /* Quaternion (x, y, z, w). */
    float rotation[4];
    /* With M2UE_PLACEMENT_TERRAIN_CELL, centimetres: where the detail layers start to fade into the
     * global map and where they are gone, the same two for the shared detail map, then the size of one
     * tile of the shared detail map. */
    float terrain_fade[5];
    /* With M2UE_PLACEMENT_LIGHT: M2UE_LIGHT_POINT or M2UE_LIGHT_SPOT. */
    uint32_t light_kind;
    /* Linear RGB. */
    float light_color[3];
    /* The game's own intensity value, not converted to any Unreal unit. */
    float light_intensity;
    /* Reach, centimetres. */
    float light_range;
    /* A spot's inner cone half-angle, radians. */
    float light_cone_inner;
    /* A spot's full cone angle, radians. */
    float light_cone_angle;
    /* A spot's axis, a unit direction in world space. */
    float light_axis[3];
    /* How near a viewer must come, on the ground plane, for the game to wake the entity and draw
     * it, in centimetres. Beyond it (plus a 7 m band) the entity sleeps and only its part of a
     * stand-in is drawn. */
    float wake_radius;
    /* What the entity's template makes it: M2UE_ARCHETYPE_PROP, _VEHICLE or _CHARACTER. */
    uint32_t archetype;
    /* The profile of its kit the entity's template draws parts from (one of m2ue_kit_profiles);
     * 0 when the template names none. */
    uint32_t mixer_profile;
} M2uePlacement;

/* A rendered prop. */
#define M2UE_ARCHETYPE_PROP 0
/* A drivable vehicle. */
#define M2UE_ARCHETYPE_VEHICLE 1
/* A person, on an animated skeleton. Its model is a single character or a kit of interchangeable
 * parts (m2ue_model_is_kit); a kit loaded as a plain model, with no part worn, draws nothing. */
#define M2UE_ARCHETYPE_CHARACTER 2

/* One bone of a model's skeleton. A matrix is 4x4 row-major in the row-vector convention
 * (p' = p * M, translation in the last row), in Unreal's space: the layout of Unreal's FMatrix. */
typedef struct M2ueBone {
    /* The skeleton node's name hash. Animation binds its tracks to bones by this. */
    uint32_t name;
    /* The parent bone's index, lower than this bone's; -1 for a root. A skeleton can have several. */
    int32_t parent;
    /* The bone relative to its parent in the game's reference pose: where the bone rests, and what
     * a bone no clip drives keeps. */
    float reference[16];
    /* The bone in model space in the pose a skinned mesh's vertices are authored against: the game
     * skins a vertex v of bone b to v * inverse(bind[b]) * pose[b]. A skeleton built from these is
     * the mesh's bind pose in Unreal's sense. It is not the reference pose composed: a vehicle's part
     * carries its parent's (a turret's is the hull origin), and the reference pose puts the part in
     * its place. So a skinned mesh shown in its bind pose is not how the model stands; posed by the
     * reference chain it is. */
    float bind[16];
} M2ueBone;

/* What moves one vertex: up to four bones and their weights. The weights need not sum to 255 (the
 * game's shader divides by their sum); a weight of 0 names no bone. */
typedef struct M2ueSkin {
    uint8_t bones[4];
    uint8_t weights[4];
} M2ueSkin;

M2UE_STATIC_ASSERT(sizeof(M2ueVertex) == 72, "M2ueVertex");
M2UE_STATIC_ASSERT(sizeof(M2ueBone) == 136, "M2ueBone");
M2UE_STATIC_ASSERT(offsetof(M2ueBone, bind) == 72, "M2ueBone.bind");
M2UE_STATIC_ASSERT(sizeof(M2ueSkin) == 8, "M2ueSkin");
M2UE_STATIC_ASSERT(sizeof(M2ueGround) == 164, "M2ueGround");
M2UE_STATIC_ASSERT(sizeof(M2ueSection) == 344, "M2ueSection");
M2UE_STATIC_ASSERT(offsetof(M2ueSection, diffuse_map) == 28, "M2ueSection.diffuse_map");
M2UE_STATIC_ASSERT(offsetof(M2ueSection, textures) == 44, "M2ueSection.textures");
M2UE_STATIC_ASSERT(offsetof(M2ueSection, ground) == 180, "M2ueSection.ground");
M2UE_STATIC_ASSERT(sizeof(M2ueTextureInfo) == 16, "M2ueTextureInfo");
M2UE_STATIC_ASSERT(sizeof(M2ueLayerInfo) == 8, "M2ueLayerInfo");
M2UE_STATIC_ASSERT(sizeof(M2uePlacement) == 132, "M2uePlacement");
M2UE_STATIC_ASSERT(offsetof(M2uePlacement, mixer_profile) == 128, "M2uePlacement.mixer_profile");
M2UE_STATIC_ASSERT(offsetof(M2uePlacement, archetype) == 124, "M2uePlacement.archetype");
M2UE_STATIC_ASSERT(offsetof(M2uePlacement, wake_radius) == 120, "M2uePlacement.wake_radius");
M2UE_STATIC_ASSERT(offsetof(M2uePlacement, position) == 28, "M2uePlacement.position");
M2UE_STATIC_ASSERT(offsetof(M2uePlacement, light_kind) == 76, "M2uePlacement.light_kind");

/* The message of the last call that failed on this thread, valid until the next call on it. */
const char *m2ue_last_error(void);

/* The game's name hash of a NUL-terminated UTF-8 asset, layer or shader name. */
uint32_t m2ue_hash(const char *name);

/* Convert a point from the game's space (three floats, metres) to Unreal's (three floats,
 * centimetres), for a position that comes from the game's scripts rather than from this library.
 * Returns 1, or 0 with an error. */
uint32_t m2ue_position(const float *game_metres, float *unreal);

/* Convert a length from the game's metres to Unreal's centimetres. */
float m2ue_length(float metres);

/* Open the game from the path of its level archive (vz.wad), NUL-terminated UTF-8. The archives
 * beside it (patches, language) are mounted with it, as the game mounts them. */
M2ueGame *m2ue_open(const char *level_wad);
void m2ue_close(M2ueGame *game);

/* 1 when the level archive ships a model under this hash, 0 when it does not: a placed entity can
 * name a model the game does not ship, and draws nothing for it. */
uint32_t m2ue_model_exists(const M2ueGame *game, uint32_t hash);
/* A model by asset hash: every LOD block of its chain in one vertex and index buffer, posed at rest
 * by the game's reference pose, with no skeleton. */
M2ueMesh *m2ue_model_load(M2ueGame *game, uint32_t hash);
/* The same model to be skinned: its vertices as authored, with m2ue_mesh_bones and m2ue_mesh_skin.
 * Its bounds (m2ue_mesh_bounds) are of the model standing at rest, not of the authored vertices.
 * NULL with an error when the model has no skeleton. */
M2ueMesh *m2ue_model_load_skinned(M2ueGame *game, uint32_t hash);
/* A hi-res terrain cell by terrainmesh hash, cell-local: its placement gives its position. */
M2ueMesh *m2ue_terrain_cell_load(M2ueGame *game, uint32_t hash);
/* A far-distance stand-in by its model hash, relative to its placement: one section per world
 * object, state and material, each naming the object it stands in for (`object`, `ruined`). */
M2ueMesh *m2ue_stand_in_load(M2ueGame *game, uint32_t hash);
void m2ue_mesh_free(M2ueMesh *mesh);

/* Collision: what the game's physics runs into, which is not what it draws. A container ships its
 * solid shapes apart from its render geometry (its PHY2 chunk). */
typedef struct M2ueCollision M2ueCollision;
/* A terrain cell's collision by terrainmesh hash: one triangle mesh, cell-local as the cell's render
 * mesh is. Havok collides with both faces of its triangles. NULL with an error when the cell holds
 * anything but that one mesh. */
M2ueCollision *m2ue_terrain_cell_collision_load(M2ueGame *game, uint32_t hash);
/* A model's collision by model hash, in the model's space, for its intact state: every shape whose
 * node, and whose rigid piece's node, the model shows as it activates with no saved destruction,
 * taken from its own frame to the model's through the records that place it. A hull is the solid
 * its planes bound; a box its twelve triangles; a sphere 320 triangles with their corners on it. A
 * model that ships no collider gives a collision with no triangle. */
M2ueCollision *m2ue_model_collision_load(M2ueGame *game, uint32_t hash);
/* The shapes of a model's collider, by what became of them. */
typedef struct M2ueCollisionCounts {
    /* Shapes on a node shown as the model activates, now triangles. */
    uint32_t meshes;
    uint32_t hulls;
    uint32_t boxes;
    uint32_t spheres;
    /* Shapes on a node hidden as the model activates (wreckage, detached pieces): left out. */
    uint32_t hidden;
} M2ueCollisionCounts;
M2UE_STATIC_ASSERT(sizeof(M2ueCollisionCounts) == 20, "M2ueCollisionCounts layout");
/* Returns 1 and fills `out`, or 0 with an error. */
uint32_t m2ue_collision_counts(const M2ueCollision *collision, M2ueCollisionCounts *out);
void m2ue_collision_free(M2ueCollision *collision);
/* Three floats per vertex, in Unreal's space and units. They belong to the collision. */
const float (*m2ue_collision_vertices(const M2ueCollision *collision, size_t *count))[3];
/* The triangle list: three indices per triangle. */
const uint32_t *m2ue_collision_indices(const M2ueCollision *collision, size_t *count);
/* A model's shapes one by one, each a run of the collision's vertices: what a body that moves, which
 * needs convex pieces, is built from. A hull, a box and a sphere are convex; a mesh need not be. None
 * for a terrain cell. */
#define M2UE_PIECE_MESH 0u
#define M2UE_PIECE_HULL 1u
#define M2UE_PIECE_BOX 2u
#define M2UE_PIECE_SPHERE 3u
typedef struct M2ueCollisionPiece {
    uint32_t first_vertex;
    uint32_t vertices;
    uint32_t kind;
} M2ueCollisionPiece;
M2UE_STATIC_ASSERT(sizeof(M2ueCollisionPiece) == 12, "M2ueCollisionPiece layout");
const M2ueCollisionPiece *m2ue_collision_pieces(const M2ueCollision *collision, size_t *count);

/* The low-resolution terrain of the whole map: 400 tiles of 400 m, which the game draws wherever a
 * cell's own terrain is not drawn. */
typedef struct M2ueDistantTerrain M2ueDistantTerrain;
M2ueDistantTerrain *m2ue_distant_terrain_load(M2ueGame *game);
void m2ue_distant_terrain_free(M2ueDistantTerrain *terrain);
/* Every tile where it lies in the world, one section per tile. A section's material is the tile's
 * own: an ordinary lit material whose diffuse map (`diffuse_map`, an ordinary texture) is one map of
 * the whole world, sampled by the vertex's place on it (the vertices' texture coordinates). That map
 * holds the cells' own ground maps (`ground.global`) at a twentieth of their size. It belongs to the
 * terrain: do not free it. */
const M2ueMesh *m2ue_distant_terrain_mesh(const M2ueDistantTerrain *terrain);
/* Per section: the centre of the tile's square, two floats, Unreal's X and Y. A terrain cell's
 * entity at the same centre is the cell the tile stands in for. */
const float (*m2ue_distant_terrain_centres(const M2ueDistantTerrain *terrain, size_t *count))[2];

/* Ground cover: the grass, weeds and small plants of one terrain cell (M2uePlacement.scrub).
 *
 * A pack holds a few tufts, each a small mesh with one material, and the places every tuft stands:
 * thousands of instances. The game draws a tuft once per instance. */
typedef struct M2ueScrub M2ueScrub;

/* How one tuft is drawn. Depths are view depths, in Unreal units. */
typedef struct M2ueTuft {
    /* The tuft is drawn whole up to this depth; past it its alpha falls in a straight line to 0 at
     * gone_at. */
    float whole_to;
    float gone_at;
    /* 1 when the material is alpha-tested: the fade shrinks what passes the test. 0 when the tuft is
     * blended as it fades. */
    uint8_t cutout;
    /* 1 when the game stands the tuft straight up on a slope. The instance matrices already do. */
    uint8_t sheared;
} M2ueTuft;

/* A run of one tuft's instances. */
typedef struct M2ueScrubRun {
    /* The tuft: a section of m2ue_scrub_mesh and an entry of m2ue_scrub_tufts. */
    uint32_t tuft;
    /* Into m2ue_scrub_instances. */
    uint32_t first;
    uint32_t count;
} M2ueScrubRun;

M2UE_STATIC_ASSERT(sizeof(M2ueTuft) == 12, "M2ueTuft");
M2UE_STATIC_ASSERT(sizeof(M2ueScrubRun) == 12, "M2ueScrubRun");

/* 1 when the level archive ships a pack under this hash, 0 when it does not: a placed entity can
 * name one the game does not ship, and draws nothing for it. */
uint32_t m2ue_scrub_exists(const M2ueGame *game, uint32_t hash);
/* A pack that holds nothing gives no tuft and no instance. */
M2ueScrub *m2ue_scrub_load(M2ueGame *game, uint32_t hash);
void m2ue_scrub_free(M2ueScrub *scrub);
/* The tufts as one mesh, one section per tuft, in each tuft's own space. It belongs to the pack: do
 * not free it. */
const M2ueMesh *m2ue_scrub_mesh(const M2ueScrub *scrub);
const M2ueTuft *m2ue_scrub_tufts(const M2ueScrub *scrub, size_t *count);
/* One matrix of 16 floats per instance, in the layout of M2ueBone.bind, taking a tuft's vertex to the
 * cell's space; the placing entity gives the cell's place. A sheared tuft's matrix is not a rotation
 * and a scale: its up axis is vertical while its base lies on the slope. */
const float (*m2ue_scrub_instances(const M2ueScrub *scrub, size_t *count))[16];
const M2ueScrubRun *m2ue_scrub_runs(const M2ueScrub *scrub, size_t *count);

/* Animation.
 *
 * The game picks a clip by a logical handle and who is asking: the handle, the template's animation
 * identity and its equipment select a row of the game's lookup table, and the row names the clip. A
 * clip's tracks are bound to skeleton nodes by name hash, so one clip poses any model with those
 * nodes. */

/* The clip a character of this template (M2uePlacement.template_key) stands in with nothing in its
 * hands: the game's standing idle for the template's animation identity. 0 with an error when the
 * template has no animation identity or the lookup gives no one clip. */
uint32_t m2ue_idle_clip(M2ueGame *game, uint32_t template_key);

/* A template by its name, as the worldentity's Name records spell it ("mattias"). */
typedef struct M2ueTemplate {
    uint32_t key;
    /* Its ModelName; 0 when it has none. */
    uint32_t model;
    /* M2UE_ARCHETYPE_PROP, _VEHICLE or _CHARACTER. */
    uint32_t archetype;
} M2ueTemplate;
M2UE_STATIC_ASSERT(sizeof(M2ueTemplate) == 12, "M2ueTemplate layout");
/* Returns 1 and fills `out`, or 0 with an error when no one template has the name. */
uint32_t m2ue_template_find(M2ueGame *game, const char *name, M2ueTemplate *out);

/* How a character moves on foot: its template's _HumanPhysics record, in the record's field order.
 * Lengths in Unreal units, speeds in units a second, angles in degrees; the rest are the record's
 * own numbers. The record has no units: metres and metres a second are taken from its values and
 * from the gait clips' own speeds. */
typedef struct M2ueHumanMovement {
    float mass;
    float capsule_radius;
    float capsule_height;
    float capsule_crouch_height;
    float static_friction;
    float dynamic_friction;
    float character_strength;
    float jump_height;
    float walk_speed;
    float jog_speed;
    float run_speed;
    float sprint_speed;
    float swim_walk_speed;
    float swim_jog_speed;
    float swim_run_speed;
    float swim_sprint_speed;
    float carry_walk_speed;
    float carry_jog_speed;
    float crouch_walk_speed;
    float max_air_speed;
    float max_fall_speed;
    /* Degrees a second. */
    float max_rotation_speed;
    /* Units a second squared. */
    float gravity;
    /* Degrees. */
    float impassable_slope_angle;
    float fall_distance_light;
    float fall_distance_heavy;
    float fall_distance_death;
    float fall_damage_light;
    float fall_damage_heavy;
    float stagger_cooldown;
    float stagger_reset_seconds;
    float jump_grace_seconds;
    float toss_getup_seconds;
} M2ueHumanMovement;
M2UE_STATIC_ASSERT(sizeof(M2ueHumanMovement) == 132, "M2ueHumanMovement layout");
/* Returns 1 and fills `out`, or 0 with an error when the template has no such records. */
uint32_t m2ue_human_movement(M2ueGame *game, uint32_t template_key, M2ueHumanMovement *out);

/* One gait: its clip (for m2ue_clip_load), and the speed the clip carries the character's root at,
 * steady over the clip, in units a second. */
typedef struct M2ueGait {
    uint32_t clip;
    float root_speed;
} M2ueGait;
/* The clips an unarmed character of a template stands and moves in. Each gait's clip moves at about
 * the M2ueHumanMovement speed of the same name (mattias: 155, 413, 542 and 1033 against 150, 450, 550
 * and 1000). */
typedef struct M2ueLocomotion {
    uint32_t idle;
    M2ueGait walk;
    M2ueGait jog;
    M2ueGait run;
    M2ueGait sprint;
} M2ueLocomotion;
M2UE_STATIC_ASSERT(sizeof(M2ueLocomotion) == 36, "M2ueLocomotion layout");
/* Returns 1 and fills `out`, or 0 with an error when a gait has no one clip, or a clip does not bind
 * to the model's skeleton. */
uint32_t m2ue_locomotion(M2ueGame *game, uint32_t template_key, uint32_t model, M2ueLocomotion *out);

/* A car template's `_CarPhysicsV2` record: its 97 fields in the record's own order, the centre of
 * mass offset as three floats. The names are the game's. As handed over: M2UE_CAR_MAX_SPEED,
 * M2UE_CAR_REVERSE_MAX_SPEED and M2UE_CAR_LOW_SPEED_LIMIT in Unreal units a second (kilometres an
 * hour in the record); the wheel radii and suspension lengths in Unreal units; M2UE_CAR_STEER_MAX_ANGLE
 * in degrees (radians in the record); the centre of mass offset in Unreal's space and units, from the
 * mean of the wheels' places; everything else as the record has it (the spring strength and damping
 * are per unit of mass, the engine speeds revolutions a minute). */
enum {
    M2UE_CAR_MASS = 0, M2UE_CAR_STEER_MAX_ANGLE, M2UE_CAR_STEER_MAX_VISUAL_ANGLE, M2UE_CAR_STEER_SPEED,
    M2UE_CAR_STEERING_INERTIA, M2UE_CAR_STEER_NO_INPUT_INERTIA, M2UE_CAR_STEER_DIFF_SIGN_INERTIA,
    M2UE_CAR_LOW_SPEED_STEER_SPEED, M2UE_CAR_LOW_SPEED_LIMIT, M2UE_CAR_HIGH_SPEED_STEER_LOSS,
    M2UE_CAR_HIGH_SPEED_STEER_LOSS_BRAKE_MULTI, M2UE_CAR_HIGH_SPEED_STEER_LOSS_NO_THROTTLE_MULTI,
    M2UE_CAR_LINEAR_DAMPENING, M2UE_CAR_ANG_DAMPENING_X, M2UE_CAR_ANG_DAMPENING_Y, M2UE_CAR_ANG_DAMPENING_Z,
    M2UE_CAR_MAX_SPEED, M2UE_CAR_ENGINE_TORQUE, M2UE_CAR_HI_SPEED_GRIP, M2UE_CAR_REVERSE_MAX_SPEED,
    M2UE_CAR_FRONT_WHEEL_RADIUS, M2UE_CAR_FRONT_WHEEL_SUSP_STRENGTH, M2UE_CAR_FRONT_WHEEL_SUSP_DAMP,
    M2UE_CAR_FRONT_WHEEL_SUSP_EXP_LENGTH, M2UE_CAR_FRONT_WHEEL_SUSP_CMP_LENGTH, M2UE_CAR_FRONT_WHEEL_FRICTION_FWD,
    M2UE_CAR_FRONT_WHEEL_FRICTION_SIDE, M2UE_CAR_FRONT_EMERGENCY_BRAKE, M2UE_CAR_FRONT_BRAKE,
    M2UE_CAR_FRONT_REV180_FRICTION_MULTI,
    M2UE_CAR_REAR_WHEEL_RADIUS, M2UE_CAR_REAR_WHEEL_SUSP_STRENGTH, M2UE_CAR_REAR_WHEEL_SUSP_DAMP,
    M2UE_CAR_REAR_WHEEL_SUSP_EXP_LENGTH, M2UE_CAR_REAR_WHEEL_SUSP_CMP_LENGTH, M2UE_CAR_REAR_WHEEL_FRICTION_FWD,
    M2UE_CAR_REAR_WHEEL_FRICTION_SIDE, M2UE_CAR_REAR_EMERGENCY_BRAKE, M2UE_CAR_REAR_BRAKE,
    M2UE_CAR_REAR_REV180_FRICTION_MULTI,
    M2UE_CAR_GEAR_RATIO_PRIMARY, M2UE_CAR_GEAR_RATIO_REVERSE, M2UE_CAR_GEAR_RATIO_1, M2UE_CAR_GEAR_RATIO_2,
    M2UE_CAR_GEAR_RATIO_3, M2UE_CAR_GEAR_RATIO_4, M2UE_CAR_GEAR_RATIO_5,
    M2UE_CAR_GEAR_TORQUE_MULTI_REVERSE, M2UE_CAR_GEAR_TORQUE_MULTI_1, M2UE_CAR_GEAR_TORQUE_MULTI_2,
    M2UE_CAR_GEAR_TORQUE_MULTI_3, M2UE_CAR_GEAR_TORQUE_MULTI_4, M2UE_CAR_GEAR_TORQUE_MULTI_5,
    M2UE_CAR_GEAR_MAX_RPM, M2UE_CAR_GEAR_MIN_RPM, M2UE_CAR_GEAR_OPT_RPM, M2UE_CAR_GEAR_UPSHIFT_RPM,
    M2UE_CAR_GEAR_DOWNSHIFT_RPM, M2UE_CAR_GEAR_SLIP_RPM, M2UE_CAR_TORQUE_FACTOR_AT_MIN_RPM,
    M2UE_CAR_TORQUE_FACTOR_AT_MAX_RPM, M2UE_CAR_CLUTCH_DELAY_TIME, M2UE_CAR_REAR_TO_FRONT_TORQUE_DISTRIB,
    M2UE_CAR_DONUT_SIDE_POWER, M2UE_CAR_DONUT_BOOST, M2UE_CAR_HAND_BRAKE_EXTRA_BOOST, M2UE_CAR_GRAVITY_FACTOR,
    M2UE_CAR_EXTRA_INVISIBLE_SPRING_LENGTH, M2UE_CAR_SUSP_STEER_SWAY_AMP,
    M2UE_CAR_INERTIA_TENSOR_X, M2UE_CAR_INERTIA_TENSOR_Y, M2UE_CAR_INERTIA_TENSOR_Z,
    M2UE_CAR_CENTER_OF_MASS_OFFSET_X, M2UE_CAR_CENTER_OF_MASS_OFFSET_Y, M2UE_CAR_CENTER_OF_MASS_OFFSET_Z,
    M2UE_CAR_LOW_SPEED_STEER_BOOST,
    M2UE_CAR_BIKE_FIRST, /* sixteen fields of a motorcycle, M2UE_CAR_BIKE_FIRST .. + 15 */
    M2UE_CAR_CAN_CRUSH = M2UE_CAR_BIKE_FIRST + 16, M2UE_CAR_USE_IKARUGA_SHAPE, M2UE_CAR_MAX_SLOPE,
    M2UE_CAR_PIT_ATTACK, M2UE_CAR_PIT_DEFENCE, M2UE_CAR_PIT_NEAR_WHEEL_FRICTION_MULTI,
    M2UE_CAR_PIT_FAR_WHEEL_FRICTION_MULTI,
    M2UE_CAR_VALUES
};
M2UE_STATIC_ASSERT(M2UE_CAR_VALUES == 99, "the car record's values");
typedef struct M2ueCarTuning {
    float values[M2UE_CAR_VALUES];
} M2ueCarTuning;
M2UE_STATIC_ASSERT(sizeof(M2ueCarTuning) == 396, "M2ueCarTuning layout");
/* Returns 1 and fills `out`, or 0 with an error when the template has no one `_CarPhysicsV2` record. */
uint32_t m2ue_car_tuning(M2ueGame *game, uint32_t template_key, M2ueCarTuning *out);

/* One wheel of a car: the bones the game poses for it, as indices into m2ue_mesh_bones of the model.
 * The game puts the suspended wheel's place on `position`, turns `yaw` with the steering on a front
 * wheel, and spins `spin` about its own X. */
typedef struct M2ueCarWheel {
    uint32_t suspension;
    uint32_t yaw;
    uint32_t spin;
    uint32_t position;
    /* 0 a front wheel, which steers; 1 a rear wheel. */
    uint32_t rear;
} M2ueCarWheel;
M2UE_STATIC_ASSERT(sizeof(M2ueCarWheel) == 20, "M2ueCarWheel layout");
/* Writes `count` with how many wheels the template has, in the order of its `_CarWheel` records, and
 * the first `capacity` of them to `out`. Returns 1, or 0 with an error when the template has none, or
 * a wheel's bone is not one bone of the model. */
uint32_t m2ue_car_wheels(M2ueGame *game, uint32_t template_key, uint32_t model, M2ueCarWheel *out, size_t capacity, size_t *count);

/* The clips an unarmed character of a template jumps, falls and lands in, by the game's state table:
 * a take-off (standing or moving) goes to `jump` as the character leaves the ground; `jump` goes to
 * `in_air` when it completes, or to `fall` when the character starts falling. Touching the ground
 * from a jump goes to `land_standing`, or `land_moving` when moving; from a fall, always to
 * `land_standing`. A landing goes to the idle when it completes. `in_air` and `fall` loop; the others
 * play once. */
typedef struct M2ueAirClips {
    uint32_t takeoff_standing;
    uint32_t takeoff_moving;
    uint32_t jump;
    uint32_t in_air;
    uint32_t fall;
    uint32_t land_standing;
    uint32_t land_moving;
} M2ueAirClips;
M2UE_STATIC_ASSERT(sizeof(M2ueAirClips) == 28, "M2ueAirClips layout");
/* Returns 1 and fills `out`, or 0 with an error when a handle has no one clip, or a clip does not
 * bind to the model's skeleton. */
uint32_t m2ue_air_clips(M2ueGame *game, uint32_t template_key, uint32_t model, M2ueAirClips *out);

/* The on-foot camera, from the game's code and not its archives. The camera does not orbit a point:
 * it keeps a pitch parameter t between 0 (looking steeply down from above) and 1 (looking steeply up
 * from near the ground), and its eye and the point it looks at each lie on a quadratic Bezier curve
 * at t: (1-t)^2 * p[0] + 2t(1-t) * p[1] + t^2 * p[2]. A control point is {behind, above} the
 * character's feet, in Unreal units, in the plane of the camera's heading; there is no offset to
 * either side. */
typedef struct M2ueOnFootCamera {
    float eye[3][2];
    float look[3][2];
    /* With nothing in the hands. Whether it is measured top to bottom or side to side is not read. */
    float fov_degrees;
    /* The t the camera is taken to rest at; what sets it in the game is not found. */
    float rest;
} M2ueOnFootCamera;
M2UE_STATIC_ASSERT(sizeof(M2ueOnFootCamera) == 56, "M2ueOnFootCamera layout");
/* Returns 1 and fills `out`, or 0 with an error. */
uint32_t m2ue_on_foot_camera(M2ueOnFootCamera *out);

/* A clip posed on one model's skeleton, one key per frame of the clip: a driven bone takes the clip's
 * rotation, scale and offset from its parent (the offsets are what move the hips), the root stays
 * where it rests (its track is the stride, which the caller moves the character by), and a bone the
 * clip does not drive keeps its reference local. */
typedef struct M2ueClip M2ueClip;
/* NULL with an error when no animation group that binds to the model holds the clip. */
M2ueClip *m2ue_clip_load(M2ueGame *game, uint32_t model_hash, uint32_t clip_hash);
void m2ue_clip_free(M2ueClip *clip);
/* The clip's length in seconds, its key count and the model's bone count. Keys are evenly spaced:
 * key i is at i * duration / (frames - 1). Returns 1, or 0 with an error. */
uint32_t m2ue_clip_shape(const M2ueClip *clip, float *duration, uint32_t *frames, uint32_t *bones);
/* frames x bones matrices of 16 floats, frame by frame, bones in the order of m2ue_mesh_bones: each
 * bone relative to its parent, in the layout of M2ueBone.reference. `count` is the matrix count. */
const float (*m2ue_clip_locals(const M2ueClip *clip, size_t *count))[16];

/* A character kit: a model of interchangeable parts (heads, bodies, hats, accessories) and the rules
 * for wearing them together. A person is assembled from parts; nobody is drawn as the whole kit.
 *
 * - A part is a skeleton node. The game shows a part by putting that node's switch into `visible`.
 * - The compatibility table says which two parts may be worn together. It is not symmetric.
 * - A profile is the parts a spawn template may draw from; a placement names its template's
 *   (M2uePlacement.mixer_profile).
 * - For each profile the game enumerates every combination the rules allow; a spawned person wears
 *   one of them. Which one, the game's selector decides at spawn; it is not read. */
typedef struct M2ueKit M2ueKit;
/* 1 when the model is a kit, 0 when it is a single model (loaded with m2ue_model_load), -1 with an
 * error when it could not be read. */
int32_t m2ue_model_is_kit(M2ueGame *game, uint32_t model_hash);
/* NULL with an error when the model is not a kit. */
M2ueKit *m2ue_kit_load(M2ueGame *game, uint32_t model_hash);
void m2ue_kit_free(M2ueKit *kit);
/* The kit's mesh, to be skinned (as m2ue_model_load_skinned). It belongs to the kit: do not free it. A section's node_enabled is
 * 1 when it is drawn on a person: with no part worn, or by the part m2ue_kit_section_parts names. */
const M2ueMesh *m2ue_kit_mesh(const M2ueKit *kit);
/* Per section of the mesh: the index of the part that shows it, or -1. A section of part -1 is drawn
 * on everybody when its node_enabled is 1 and on nobody when it is 0. */
const int16_t *m2ue_kit_section_parts(const M2ueKit *kit, size_t *count);
/* One skeleton node hash per part. */
const uint32_t *m2ue_kit_parts(const M2ueKit *kit, size_t *count);
/* parts x parts bytes, row-major: 1 when the row's part and the column's may be worn together. */
const uint8_t *m2ue_kit_compatible(const M2ueKit *kit, size_t *count);
/* One hash per profile. */
const uint32_t *m2ue_kit_profiles(const M2ueKit *kit, size_t *count);
/* One byte per part: 1 when profile `profile` (an index) allows it. NULL with an error past the
 * profiles. */
const uint8_t *m2ue_kit_profile_allowed(const M2ueKit *kit, size_t profile, size_t *count);
/* Every combination the game enumerates for profile `profile`, each a bit mask of parts
 * (1 << part), in the game's order. NULL with an error past the profiles. */
const uint32_t *m2ue_kit_outfits(const M2ueKit *kit, size_t profile, size_t *count);
const M2ueVertex *m2ue_mesh_vertices(const M2ueMesh *mesh, size_t *count);
/* The skeleton of a mesh loaded to be skinned (m2ue_model_load_skinned, m2ue_kit_mesh); NULL with a
 * count of 0 for a mesh posed at rest. */
const M2ueBone *m2ue_mesh_bones(const M2ueMesh *mesh, size_t *count);
/* One record per vertex of a mesh loaded to be skinned; NULL with a count of 0 otherwise. */
const M2ueSkin *m2ue_mesh_skin(const M2ueMesh *mesh, size_t *count);
/* The triangle list: three indices per triangle. */
const uint32_t *m2ue_mesh_indices(const M2ueMesh *mesh, size_t *count);
const M2ueSection *m2ue_mesh_sections(const M2ueMesh *mesh, size_t *count);
/* LOD tiers the model declares; 1 for a terrain cell. */
uint32_t m2ue_mesh_lod_count(const M2ueMesh *mesh);
/* The distance from the main camera, in Unreal units, at which the game starts drawing tier `tier`
 * (1 or above) in place of the tier before it: the model's reference distance x the main view's
 * factor x 2^(tier-1). Returns -1 with an error for tier 0 or a tier the mesh does not have. */
float m2ue_mesh_lod_switch_distance(const M2ueMesh *mesh, uint32_t tier);
/* Writes three floats to each of min and max. Returns 1, or 0 with an error. */
uint32_t m2ue_mesh_bounds(const M2ueMesh *mesh, float *min, float *max);

/* A texture by asset hash, with its streamed mips where the archives ship them. */
M2ueTexture *m2ue_texture_load(M2ueGame *game, uint32_t hash);
void m2ue_texture_free(M2ueTexture *texture);
/* Returns 1, or 0 with an error. */
uint32_t m2ue_texture_info(const M2ueTexture *texture, M2ueTextureInfo *info);
/* The whole mip chain, largest mip first. */
const uint8_t *m2ue_texture_data(const M2ueTexture *texture, size_t *size);
/* The largest mip decoded to 8-bit RGBA: width * height * 4 bytes, row-major from the top row. */
const uint8_t *m2ue_texture_rgba(const M2ueTexture *texture, size_t *size);

/* Every layer the mounted archives carry, ascending by name hash. */
M2ueLayerList *m2ue_layers(const M2ueGame *game);
void m2ue_layers_free(M2ueLayerList *list);
const M2ueLayerInfo *m2ue_layers_infos(const M2ueLayerList *list, size_t *count);
/* The base name of the block that ships layer `index` (layers_static, vz_state_pmcinterior). */
const char *m2ue_layers_block(const M2ueLayerList *list, size_t index);

/* Every placed entity of a layer, by layer name hash, in data order. */
M2ueLayer *m2ue_layer_load(M2ueGame *game, uint32_t hash);
void m2ue_layer_free(M2ueLayer *layer);
const M2uePlacement *m2ue_layer_placements(const M2ueLayer *layer, size_t *count);

/* The world layers a save file (*.profile) restores: the names the game's layer manager saved, in
 * the save's order, lower case. They are the layers loaded on top of the static world. */
typedef struct M2ueSaveLayers M2ueSaveLayers;
M2ueSaveLayers *m2ue_save_layers(const char *profile);
void m2ue_save_layers_free(M2ueSaveLayers *layers);
size_t m2ue_save_layers_count(const M2ueSaveLayers *layers);
const char *m2ue_save_layers_name(const M2ueSaveLayers *layers, size_t index);

/* The game's lighting under one atmosphere setting: the light block the game builds every frame
 * from its live atmosphere once that has settled on the setting. A setting is an AtmosphereBase
 * record the level ships on a region of the map (or on entity 0x900000CF, for outside every
 * region); the game blends the live atmosphere toward the setting of the region the viewer is in.
 * Directions are in Unreal's axes. */
typedef struct M2ueAtmosphere {
    /* The game's time of day, 0..1 across the day; 0.5 has the sun overhead. */
    float time;
    /* The unit direction toward the sun. The game's directional light travels the other way.
     * Derived from the setting's time by a fit to retail captures, not by code read from the exe. */
    float toward_sun[3];
    /* The directional light's colour, linear, light intensity folded in: a surface facing the sun
     * takes its diffuse colour times this. It is the setting's light multiplier x intensity; the
     * game's own is that times a tint that reddens as the sun gets lower, which is not read. */
    float light_color[3];
    float rim_color[3];
    /* The six ambient faces in the game's order, each the ambient cube's face times the ambient
     * colour. Which direction each face lights is not read from the game's shaders. */
    float ambient[6][3];
    /* The Henyey-Greenstein constant of the sky's Mie phase function. */
    float mie_g;
    /* The entity whose setting this is: a region, or 0x900000CF outside every region. */
    uint32_t entity;
    /* The unit direction toward the sun at time 0, on the horizon. The sun's arc is the half circle
     * from it over straight up (Unreal's +Z): at time t, toward the sun is
     * cos(pi t) x sunrise + sin(pi t) x up. */
    float sunrise[3];
} M2ueAtmosphere;
M2UE_STATIC_ASSERT(sizeof(M2ueAtmosphere) == 132, "M2ueAtmosphere");
M2UE_STATIC_ASSERT(offsetof(M2ueAtmosphere, ambient) == 40, "M2ueAtmosphere.ambient");

/* Writes the light of the setting named `setting` that applies at a point of the game's space
 * (three floats, metres; the height is not used). The region is the last one, in the records'
 * order, whose polygon holds the point; where regions overlap the game's own choice also depends on
 * the path the viewer took. A region's setting is "default" until a script changes it. Returns 1,
 * or 0 with an error (which lists the settings the entity has when it lacks the one named). */
uint32_t m2ue_atmosphere_at(M2ueGame *game, const float *game_position, const char *setting, M2ueAtmosphere *out);

#ifdef __cplusplus
}
#endif

#endif /* MERCS2_UE_H */
