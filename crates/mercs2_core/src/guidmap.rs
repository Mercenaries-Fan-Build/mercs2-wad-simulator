//! `GuidMap` — the entity-key world a script guid addresses
//! ([`docs/reverse_engineer/object_entity_core_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/object_entity_core_code_map.md) §4.0).
//!
//! A script guid is the entity's u32 key: a placed entity's WAD key, a template's bit-31 key, or a
//! runtime key (`0x4000xxxx`) for anything spawned. This registry holds what retail resolves a guid
//! against:
//! - the `Name` container's name index (`0xDF6B88` index 2): `pandemic_hash_m2(name)` → key, the
//!   earliest registration winning (`Pg.GetGuidByName`, `0x5D3220`);
//! - the SceneObject rows (`0x17C02D8`): each live key's transform, its template alias
//!   (`Transform.Parent`) and its activation state (`+0x18` bits 12..13);
//! - the ECS entity a key is realized as, when it has one;
//! - the runtime key counter.
//!
//! Asset-agnostic: names arrive as hashes (the caller hashes at the asset boundary).

use std::collections::HashMap;

use hecs::Entity;

/// The class every runtime key is in (`Object.Remove` tests `(g & 0xF0000000) == 0x40000000`,
/// `0x5CDCB6`), and the allocator's first key: the counter `[0xD8A42C]` starts at `0x40000000` in the
/// static image and every allocation post-increments it by one, with no free list (`0x6746D0`).
pub const RUNTIME_KEY_BASE: u32 = 0x4000_0000;

/// One SceneObject row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneRow {
    pub pos: [f32; 3],
    /// The float rotation last set. The exe's row holds i16s ([`GuidMap::scene_rotation`],
    /// [`GuidMap::scene_frame`]). For a seated rider it is the link solve's own float transform, which the
    /// solve pushes to the rider's actor from its stack (`0x4FCBC2`, `lea eax,[esp+0x1c]` after `push -1`), not
    /// from the RuntimeSceneObject record ([`RuntimeSceneObject`]).
    pub quat: [f32; 4],
    /// `+0x14`: the template it was placed or spawned from, 0 for none.
    pub template: u32,
    /// `+0x18` bits 12..13: 0 asleep, 1 waking, 2 awake.
    pub state: u8,
}

/// The SceneObject row's `+0x1A` bit 0: the dead latch the HumanAnimationSystem complete tests (`0x667ED8`, `test byte
/// [eax+0x1a], 1`: the HumanStateMachine's action becomes `0x5B50C577`) and the Ai complete reads.
pub const SCENE_1A_DEAD: u8 = 1;
/// The SceneObject row's `+0x1A` bit 1: set by the ambient creator (`0x50ACBC`, `or byte [eax+0x1a], 2`) and by
/// `Pg.Spawn` (`0x5D5FDC`); the row copy `0x665A42..0x665A4F` carries it. No `.text` `test` of it was found (the
/// `+0x1A` tests in `handoff/parity/ws-density25/rd_test1a.txt` are of bits 0, 2, 3 and the nibbles).
pub const SCENE_1A_SPAWNED: u8 = 2;
/// The SceneObject row's `+0x18` bit 14: the priority-activation bit. The ambient creator sets it (`0x50ACC0`, `or word
/// [eax+0x18], 0x4000`); the pending queue's enqueue `0x4F8380` → `0x2478860` copies it into the record's flag bit 1
/// and clears it (`0x24788D7..0x24788F0`, [`GuidMap::take_priority`]).
pub const SCENE_18_PRIORITY: u16 = 0x4000;

/// The SceneObject row bits the port holds beside [`SceneRow`], by key, as the row's i16 rotation is held: those
/// without another home. The row's `+0x1A` bit 2 (non-static) is the catalog's static flag (`PlacedObject::is_static`
/// in `mercs2_engine`), bit 3 (removed) the streaming world's removed set, `+0x18` bits 0..11 the grid's block and bits
/// 12..13 [`SceneRow::state`]. The placement's flags are not held here: `+0x1A` bits 4..7 hold flags bits 0..3 and `+0x1B`
/// bit 0 holds flags bit 4 (`PlacedObject::flags` in `mercs2_engine`, read by `0x6B2EC0` and `0x6CF4A0`). A new row starts
/// with none of these set (the spawn worker `0x673070` writes `+0x1A` bit 2 from its argument, `+0x1B` = `0x40` and
/// `+0x18` = `0x0FFF`); a row replaced by [`GuidMap::set_scene`] keeps them, as a SetTransform does; a removal drops them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SceneBits {
    /// `+0x1A` bits 0 and 1 ([`SCENE_1A_DEAD`], [`SCENE_1A_SPAWNED`]).
    pub byte_1a: u8,
    /// `+0x18` bit 14 ([`SCENE_18_PRIORITY`]).
    pub word_18: u16,
}

/// One SetTransform (`0x6658B0`) of a live row, as the SceneObject container's set `0x63D9C0` hands
/// it to the physics listener `0x434EA0`: the key and the row as stored, its quaternion as i16s
/// ([`crate::hibernation::scene_object_quat`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransformWrite {
    pub key: u32,
    pub pos: [f32; 3],
    pub quat: [i16; 4],
}

/// The change counter of the frame `FUN_00434F10` makes from a SceneObject row (`0x434F6A`, `add eax, 1` after the
/// `max(1, 1)` of `FUN_00434F80`'s word 1): a record copy of a row takes `max(record, 2) + 1`
/// ([`GuidMap::copy_row_to_record`]).
const ROW_FRAME_STAMP: u32 = 2;

/// One RuntimeSceneObject record (container `0x00DF9C90`, id 316, stride `0x38`;
/// [`docs/reverse_engineer/object_entity_core_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/object_entity_core_code_map.md) §2).
/// The ModelName listener's complete `0x6696A0` makes it through the setters of its `+0x34` and `+0x30`
/// ([`GuidMap::set_render_object`], [`GuidMap::set_model_instance`]); the listener's deactivate `0x6693B0` clears both,
/// which removes it ([`GuidMap::clear_model_instance`], [`GuidMap::clear_render_object`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RuntimeSceneObject {
    /// `+0x00`–`+0x08`: the position (GetTransform `FUN_00665AF0` reads it at `0x665B38`–`0x665B4B`; the link
    /// solve writes it at `0x4FCAAB`–`0x4FCAC9`).
    pub pos: [f32; 3],
    /// `+0x0C`: the change counter. A copy into the record makes it `max(record, source) + 1` (`0x665B5F`,
    /// `0x4FCAE4`–`0x4FCAF1`, `FUN_00824790`); each field setter adds 1 ([`GuidMap::set_render_object`]).
    pub stamp: u32,
    /// `+0x10`–`+0x1C`: the rotation, a float quaternion `(x, y, z, w)` (`movq` at `0x665B4B` / `0x665B55`,
    /// `0x4FCACE`–`0x4FCADF`).
    pub quat: [f32; 4],
    /// `+0x22`: the wake radius the create's init `0x671B50` writes, `FUN_00517590(key)` (`0x671BB5`–`0x671BBA`).
    pub wake_radius: u16,
    /// `+0x30`: the model instance, the host's handle for the exe's pointer ([`ModelInstance`]), 0 for none (getter
    /// `FUN_00649F00`, setter `FUN_00649F50`, clear `FUN_00649FF0`).
    pub model_instance: u32,
    /// `+0x34`: the render object, the host's handle for the exe's pointer, 0 for none (getter `FUN_00649C60`,
    /// setter `FUN_00649CB0`, clear `FUN_00649DE0`; read at `0x0052FDC2`, `0x005302AA`). The ModelName complete's
    /// render node is held as a [`RenderNode`].
    pub render_object: u32,
    /// The render object's `+0x30` dword, which the round's place counts down (`add dword [eax+0x30], -1` at
    /// `0x0052FDC5`, `0x005302B1`). Held here: the record's render object is its own.
    pub render_countdown: i32,
}

/// A model instance (`0x2A8` bytes, `FUN_0068F750(resource + 0x98)` then `FUN_00690190`, made by the ModelName
/// complete at `0x6697FF`–`0x66982A`) as the port holds it. The exe's other words are not held.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelInstance {
    /// The model hash of the resource it was made from: its `+0x00` is the resource `+0x98`, and the resource's
    /// `+0x04` is the hash (`FUN_004352B0`; the NG capture's hero instance `0x1EBC0840` holds `0x1F23F338` =
    /// resource `0x1F23F2A0` + `0x98`, whose `+0x04` is `0x0BBA3066`).
    pub model: u32,
    /// `[+0x04]`: one record per bone of the model's skeleton (`[[+0] + 4] + 0x10`), read by `0x690410` /
    /// `0x690490` and `0x68FBC0`, written by `0x690340` / `0x6903C0` and by `0x68FC30` (from the init `0x690190` and
    /// the per-frame pose job `FUN_00695D10`).
    pub pose: Vec<PoseRecord>,
    /// `+0x2A4`: the root node index `0x02467440` and `0x6889F0` test (`> 0`: "Pose has no root node index", the
    /// lookup answers 0). The constructor `0x68F750` runs in the SecuROM VM (slot `[0x245A1A0]`) and is not read;
    /// 0 is the value the NG capture holds on the hero, the Carbine and the boat.
    pub root_node: i32,
}

/// One record of a model instance's pose array, 32 bytes (`0x690340`..`0x6904D7`, `0x68FC30`): a model-space
/// position, a change counter and a rotation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PoseRecord {
    /// `+0x00`..`+0x08`.
    pub pos: [f32; 3],
    /// `+0x0C`: `0x68FC30` adds 1 twice per record (`0x68FCB7`, `0x68FCDB`); the setters write
    /// `max_u(record, source) + 1` (`0x6903A3`..`0x6903AC`).
    pub counter: u32,
    /// `+0x10`..`+0x1C`: `(x, y, z, w)`.
    pub quat: [f32; 4],
}

/// The class of the render node the ModelName complete makes (`0x669767`–`0x6697E8`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderNodeClass {
    /// `0x1F0` bytes, class `0xBAB160` (`FUN_00477D10`): an entity with a `TinyGeometryObject` row (`0x017BC458`).
    Tiny,
    /// `0x3C0` bytes, class `0xBAB0F0` (`FUN_00471FB0`): every other model.
    Full,
}

/// A render node (the record's `+0x34`) as the port holds it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderNode {
    pub class: RenderNodeClass,
    /// The model hash it was made from.
    pub model: u32,
    /// `+0x10`: a flag word. The base constructor `0x46E3F0` zeroes it (`0x46E3FC`, after its SecuROM split
    /// `[0x2455DC4]` = `0x518AE6`, which writes only the class word); both constructors then or in the model
    /// resource's `+0x18` word with 4 (Full `FUN_00471FB0` at `0x472127`..`0x472135`, its split `[0x245581C]` =
    /// `0x56F1A6` writing only `+0x1E0`; Tiny `FUN_00477D10` at `0x477DCD`..`0x477DDB`). The weapon attach sets
    /// bit 0 for a weapon hung at hardpoint 0 (`or word [ro+0x10], 1`, `0x52721E`). The exe's other writers of the
    /// word are not ported.
    pub flags: u16,
    /// `+0x1E4`: the model instance the complete made with it (`0x66982A`), 0 when it made none (a tiny node, or
    /// a record whose `+0x30` was already set).
    pub instance: u32,
    /// `+0x19C`: the node's alpha, which the fade of an object writes (the RtAlphaAnimation record's step `0x469200`
    /// stores `rem * rate + zero` here, `mercs2_engine::alpha_anim`); the drawn instance alphas take it. The base constructor `0x46E3F0` stores
    /// 1.0 (`movss [esi+0x19C], xmm0` at `0x46E43C`, xmm0 = `[0xB9B664]` = 1.0).
    pub alpha: f32,
}

impl RenderNode {
    /// The node a constructor makes from a model resource whose `+0x18` dword is `resource_flags` (the model's
    /// `INFO` `+0x1C`): `+0x10` = its low word or 4, `+0x1E4` = 0 ([`Self::flags`]), `+0x19C` = 1.0 ([`Self::alpha`]).
    pub fn constructed(class: RenderNodeClass, model: u32, resource_flags: u32) -> Self {
        Self { class, model, flags: resource_flags as u16 | 4, instance: 0, alpha: 1.0 }
    }
}

/// A layer record ([`docs/reverse_engineer/layer_load_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/layer_load_code_map.md) §1).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayerRecord {
    /// `+0x14`: 0 unloaded, 2 loaded, 3 failed.
    pub status: u16,
    /// `+0x18` bit0: loaded with `Pg.LoadLayer(name, true)`.
    pub dynamic: bool,
    /// `+0x18` bit1: a reload is in flight.
    pub reloading: bool,
    /// `+0x18` bit2: loaded as a static layer.
    pub statik: bool,
    /// `+0x18` bit3, dirty: an entity of the layer went. Set by the SceneObject container's remove listener
    /// `0x671B20` (object `0x19C60E4`, vtable `0xBCD21C` `+0xC`, on the list `[0x17C0324]`) for a key without bit
    /// `0x40000000` whose RuntimeLayerId row (`0x17BF478`) names a layer record (`0x45E3F0`), which the destroy
    /// `0x6748C0` reaches through its SceneObject erase `0x67580F` while the RuntimeLayerId row still stands
    /// (erased after it, `0x675814..0x675866`) ([`GuidMap::remove`]). Also set by the kill path `0x5235C1` and by the
    /// RuntimeSceneObject remove listener `0x671C00` (SceneObject `+0x1A` & 9), neither ported. Cleared with bit 1
    /// by `OnLoad` (`0x45E655`).
    pub dirty: bool,
    /// The last reload request found the layer clean and was not re-read: the request tracker's slot of type 4
    /// (`0x5A278C`), which the poll answers true at once (`0x5A2B77..0x5A2BA6`, the status not read).
    pub reload_skipped: bool,
    /// The reference count `Pg.LoadLayer` adds to and `Pg.UnloadLayer` releases.
    pub refs: u16,
    /// The keys its container placed.
    pub keys: Vec<u32>,
}

/// `[0xCFE0F2]`: a reload of a layer that is not dirty is not re-read (`0x5A2779`). The image holds 1 and so do all
/// five captures; its one writer `0x4C39C1` sets it from the config key of hash `0x9075F719` when that key is given
/// (`0x826820` / `0x826990`), whose name is not cracked, so the port reads no key for it and holds the image's 1:
/// **STAND-IN** for that config read (listed in the support inventory).
pub const RELOAD_SKIPS_CLEAN_LAYERS: bool = true;

/// One `Flags` row (container `0x00DF6D08`, stride 32, `+4` id `-1`, flags 0): a key's component signature, bit `i` the
/// component whose container id is `i` (bit `i & 63` of the qword `i >> 6`, `0x665610..0x66562D`), which is the
/// `flgt` index of the class for every id below the `flgt` count (ws-anim6, all five captures). Words little-endian.
pub type Signature = [u32; 8];

/// `[0xCFB58A]`: a container's insert reports a new row's owner to `FUN_00665590` (`0x649344`, `0x532787`); 1 in the
/// image and in all five captures (its writers not read).
pub const SIGNATURE_ON_INSERT: bool = true;

/// A layer operation the streaming executor performs (`Pg.LoadLayer` / `UnloadLayer` / `ReloadLayer`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerOp {
    Load,
    Unload,
    Reload,
}

/// The entity-key registry. One instance per world, shared (`Rc<RefCell<GuidMap>>`) by the frame loop,
/// the streaming executor and the script host.
#[derive(Debug)]
pub struct GuidMap {
    names: HashMap<u32, u32>,
    names_of: HashMap<u32, Vec<u32>>,
    scene: HashMap<u32, SceneRow>,
    /// Each live row's rotation as the exe stores it (`+0x0C`–`+0x12`, cvtt(q × 32000) as i16), beside
    /// [`SceneRow::quat`]'s float.
    rot: HashMap<u32, [i16; 4]>,
    /// Each live row's [`SceneBits`] that are set; a row without an entry has none.
    bits: HashMap<u32, SceneBits>,
    /// The RuntimeSceneObject records `0x00DF9C90`, by key.
    runtime_scene: HashMap<u32, RuntimeSceneObject>,
    /// The model instances and render nodes the records' `+0x30` / `+0x34` hold, by handle.
    instances: HashMap<u32, ModelInstance>,
    nodes: HashMap<u32, RenderNode>,
    /// The last handle given to an instance or a node (handles start at 1; 0 is none).
    last_handle: u32,
    entity: HashMap<u32, Entity>,
    key_of: HashMap<Entity, u32>,
    next_runtime: u32,
    layers: HashMap<u32, LayerRecord>,
    /// RuntimeLayerId (`0x017BF478`): the dynamic layer that placed a key.
    runtime_layer: HashMap<u32, u32>,
    layer_ops: Vec<(LayerOp, u32)>,
    /// `Pg.UnloadingStaticLayers` (`[0x1175F58]`).
    pub unloading_static_layers: bool,
    /// The `LandingZone` rows: key → (zone, player slot).
    landing_zones: HashMap<u32, (u32, u32)>,
    /// Rows a SetTransform changed whose grid re-cell is pending.
    moved: Vec<u32>,
    /// Every SetTransform the physics listener `0x434EA0` hears, in write order, until drained.
    writes: Vec<TransformWrite>,
    /// The SetTransforms the actors commit of their own rows, which every listener but the physics one hears, in
    /// write order, until drained ([`take_actor_commits`](Self::take_actor_commits)).
    actor_commits: Vec<TransformWrite>,
    /// The `Flags` rows `0x00DF6D08` the port holds: the templates' (their worldentity `flgs` records), and the rows
    /// [`Self::signature_add`] made.
    signatures: HashMap<u32, Signature>,
}

impl Default for GuidMap {
    fn default() -> Self {
        GuidMap::new()
    }
}

impl GuidMap {
    pub fn new() -> GuidMap {
        GuidMap {
            names: HashMap::new(),
            names_of: HashMap::new(),
            scene: HashMap::new(),
            rot: HashMap::new(),
            bits: HashMap::new(),
            runtime_scene: HashMap::new(),
            instances: HashMap::new(),
            nodes: HashMap::new(),
            last_handle: 0,
            entity: HashMap::new(),
            key_of: HashMap::new(),
            next_runtime: RUNTIME_KEY_BASE,
            layers: HashMap::new(),
            runtime_layer: HashMap::new(),
            layer_ops: Vec::new(),
            unloading_static_layers: false,
            landing_zones: HashMap::new(),
            moved: Vec::new(),
            writes: Vec::new(),
            actor_commits: Vec::new(),
            signatures: HashMap::new(),
        }
    }

    /// Give `key` its `Flags` row with `bits` set: a template's worldentity `flgs` record, the row the archive's
    /// container load writes for it.
    pub fn set_signature(&mut self, key: u32, bits: &[u16]) {
        let mut s: Signature = [0; 8];
        for &b in bits {
            s[usize::from(b >> 5)] |= 1 << (b & 31);
        }
        self.signatures.insert(key, s);
    }

    /// `FUN_006496B0` on `0x00DF6D08`: `key`'s own `Flags` row, else (for a key above 0, `0x6496C5`; a template never
    /// falls back) its SceneObject row's template's (`+0x14`); `None` when neither holds one.
    ///
    /// **STAND-IN** for a placed key: the port does not load a layer's own `flgs` rows, so a placed key answers its
    /// template's row until [`Self::signature_add`] gives it one (listed in the support inventory).
    pub fn signature(&self, key: u32) -> Option<Signature> {
        if let Some(s) = self.signatures.get(&key) {
            return Some(*s);
        }
        if (key as i32) <= 0 {
            return None;
        }
        let template = self.scene.get(&key)?.template;
        self.signatures.get(&template).copied()
    }

    /// The bits set in `key`'s signature ([`Self::signature`]), ascending; empty without a row.
    pub fn signature_bits(&self, key: u32) -> Vec<u16> {
        let Some(s) = self.signature(key) else { return Vec::new() };
        (0u16..256).filter(|&b| s[usize::from(b >> 5)] & (1 << (b & 31)) != 0).collect()
    }

    /// `FUN_00665590(key, id)`: a negative id returns at once (`0x6655A1`). Otherwise the row [`Self::signature`]
    /// answers (a zeroed one when there is none, `0x6655EC`) has the id's bit tested; set already, nothing changes
    /// (`0x66566D`); else a copy with the bit set becomes `key`'s own row (`FUN_00649180(&0xDF6D08, key, 0, 0, &row)`,
    /// `0x66563E` / `0x6656B5`; the container's id is `-1`, so that insert reports nothing). An id of 256 or more ORs a
    /// qword past the 32-byte copy on the stack (`0x665615`): a hard error naming it.
    pub fn signature_add(&mut self, key: u32, id: i16) -> Result<(), String> {
        let Ok(bit) = u16::try_from(id) else { return Ok(()) };
        if bit >= 256 {
            return Err(format!("0x00665615: FUN_00665590(0x{key:08X}, {id}) ORs a bit past the 32-byte Flags row on the stack"));
        }
        let mut s = self.signature(key).unwrap_or([0; 8]);
        let (w, m) = (usize::from(bit >> 5), 1u32 << (bit & 31));
        if s[w] & m != 0 {
            return Ok(());
        }
        s[w] |= m;
        self.signatures.insert(key, s);
        Ok(())
    }

    /// `FUN_006656D0(eax = id, key)` (cdecl, one argument): a negative id returns at once (`0x6656E0`). Otherwise the
    /// row [`Self::signature`] answers (`FUN_006496B0` on `0xDF6D08`, `0x6656EF`) is read; none returns (`0x6656F6`),
    /// and so does a row whose id bit is clear (`0x665756`). A set bit: a copy of the row with the bit cleared becomes
    /// `key`'s own row (`FUN_00649180(&0xDF6D08, key, 0, 0, &copy)`, `0x6657C4`), so a bit `key` takes from its
    /// template's row leaves the template's row alone and gives `key` a row of its own. An id of 256 or more reads the
    /// qword `id >> 6` past the 32-byte row (`0x665749`) and, when it tests set, clears it past the 32-byte copy on the
    /// stack (`0x6657AD`): a hard error naming it, as [`Self::signature_add`]'s.
    pub fn signature_remove(&mut self, key: u32, id: i16) -> Result<(), String> {
        let Ok(bit) = u16::try_from(id) else { return Ok(()) };
        let Some(mut s) = self.signature(key) else { return Ok(()) };
        if bit >= 256 {
            return Err(format!("0x00665749: FUN_006656D0(0x{key:08X}, {id}) reads a qword past the 32-byte Flags row"));
        }
        let (w, m) = (usize::from(bit >> 5), 1u32 << (bit & 31));
        if s[w] & m == 0 {
            return Ok(());
        }
        s[w] &= !m;
        self.signatures.insert(key, s);
        Ok(())
    }

    /// A layer request ([`docs/reverse_engineer/layer_load_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/layer_load_code_map.md) §2–3). Returns false when it is
    /// refused (retail pushes nil and tracks nothing).
    /// - Load adds a reference, marks the record dynamic or static, and queues the load.
    /// - Unload is refused for a layer that is not dynamic unless static layers are being torn down
    ///   (`0x5D4F37`); it releases a reference and queues the unload when none remain.
    /// - Reload is refused for a layer that is not dynamic; a missing or unreferenced record becomes a
    ///   load (`0x5A2590`), otherwise the reload is marked in flight (`Pg.ReloadLayer`'s `0x5D50A3`) and, when
    ///   the layer is dirty or [`RELOAD_SKIPS_CLEAN_LAYERS`] is off, queued (`0x8741A0`, the re-read); a clean
    ///   layer is not re-read and the request answers true at the next poll (`0x5A278C`, type 4), with bit 1
    ///   left set until a later `OnLoad` clears it.
    pub fn request_layer(&mut self, op: LayerOp, layer: u32, dynamic: bool) -> bool {
        match op {
            LayerOp::Load => {
                let r = self.layers.entry(layer).or_default();
                r.refs += 1;
                r.reload_skipped = false;
                if dynamic {
                    r.dynamic = true;
                } else {
                    r.statik = true;
                }
                self.layer_ops.push((LayerOp::Load, layer));
            }
            LayerOp::Unload => {
                let dynamic = self.layers.get(&layer).is_some_and(|r| r.dynamic);
                if !dynamic && !self.unloading_static_layers {
                    return false;
                }
                if let Some(r) = self.layers.get_mut(&layer) {
                    r.refs = r.refs.saturating_sub(1);
                    if r.refs == 0 {
                        self.layer_ops.push((LayerOp::Unload, layer));
                    }
                }
            }
            LayerOp::Reload => {
                let Some(r) = self.layers.get_mut(&layer) else { return false };
                if !r.dynamic {
                    return false;
                }
                r.reload_skipped = false;
                if r.refs == 0 {
                    return self.request_layer(LayerOp::Load, layer, true);
                }
                r.reloading = true;
                r.reload_skipped = RELOAD_SKIPS_CLEAN_LAYERS && !r.dirty;
                if !r.reload_skipped {
                    self.layer_ops.push((LayerOp::Reload, layer));
                }
            }
        }
        true
    }

    /// Whether a request of `op` on `layer` has completed, and with what `bSuccess` (`FUN_005A28F0`);
    /// `None` while pending.
    /// - Load: at status 2 or 4 (true) or 3 (false).
    /// - Unload: true once the record is gone or unreferenced; false while another holder references it.
    /// - Reload: at status 2 or 4 with the reload no longer in flight (true), or 3 (false); a reload that found
    ///   the layer clean ([`LayerRecord::reload_skipped`]) answers true.
    pub fn layer_request_status(&self, op: LayerOp, layer: u32) -> Option<bool> {
        let r = self.layers.get(&layer);
        match op {
            LayerOp::Unload => Some(r.is_none_or(|r| r.refs == 0)),
            LayerOp::Reload if r.is_some_and(|r| r.reload_skipped) => Some(true),
            LayerOp::Load | LayerOp::Reload => {
                let r = r?;
                match r.status {
                    3 => Some(false),
                    2 | 4 if !(op == LayerOp::Reload && r.reloading) => Some(true),
                    _ => None,
                }
            }
        }
    }

    /// Record `key`'s `LandingZone` row.
    pub fn set_landing_zone(&mut self, key: u32, zone: u32, slot: u32) {
        self.landing_zones.insert(key, (zone, slot));
    }

    /// Every `LandingZone` row as `(zone, slot, key)`, sorted.
    pub fn landing_zones(&self) -> Vec<(u32, u32, u32)> {
        let mut v: Vec<(u32, u32, u32)> = self.landing_zones.iter().map(|(&k, &(z, s))| (z, s, k)).collect();
        v.sort_unstable();
        v
    }

    /// Drain the queued layer operations.
    pub fn take_layer_ops(&mut self) -> Vec<(LayerOp, u32)> {
        std::mem::take(&mut self.layer_ops)
    }

    pub fn layer(&self, layer: u32) -> Option<&LayerRecord> {
        self.layers.get(&layer)
    }

    pub fn layer_mut(&mut self, layer: u32) -> &mut LayerRecord {
        self.layers.entry(layer).or_default()
    }

    /// Record that a dynamic layer placed `key` (set-or-overwrite, `FUN_0064A600`).
    pub fn set_runtime_layer(&mut self, key: u32, layer: u32) {
        self.runtime_layer.insert(key, layer);
    }

    /// The dynamic layer that placed `key`, if any.
    pub fn runtime_layer(&self, key: u32) -> Option<u32> {
        self.runtime_layer.get(&key).copied()
    }

    /// Erase `key`'s RuntimeLayerId row (`0x64A0D0`, which calls `0x621C40`). The layer unload
    /// runs it for every key the layer placed, before the rule that spares a key is asked, so a spared key loses its
    /// row too.
    pub fn clear_runtime_layer(&mut self, key: u32) {
        self.runtime_layer.remove(&key);
    }

    /// Every key a dynamic layer placed.
    pub fn keys_of_runtime_layer(&self, layer: u32) -> Vec<u32> {
        self.runtime_layer.iter().filter(|(_, &l)| l == layer).map(|(&k, _)| k).collect()
    }

    /// A fresh runtime key (never reused): the counter's value, then the counter steps by one.
    pub fn mint_runtime(&mut self) -> u32 {
        let k = self.next_runtime;
        self.next_runtime += 1;
        k
    }

    /// Register `name_hash` → `key` in the name index. An existing registration of the hash stays (the
    /// probe returns the earliest).
    pub fn register_name(&mut self, name_hash: u32, key: u32) {
        if let std::collections::hash_map::Entry::Vacant(v) = self.names.entry(name_hash) {
            v.insert(key);
            self.names_of.entry(key).or_default().push(name_hash);
        }
    }

    /// `Pg.GetGuidByName`: the key `name_hash` names, if live.
    pub fn key_by_name_hash(&self, name_hash: u32) -> Option<u32> {
        self.names.get(&name_hash).copied()
    }

    /// Add or replace `key`'s SceneObject row. Its stored rotation is the float's i16s, as the Transform
    /// reader (`0x63D7F0..0x63D837`) and SetTransform (`0x665921..0x665990`) store them.
    pub fn set_scene(&mut self, key: u32, row: SceneRow) {
        self.rot.insert(key, crate::hibernation::scene_object_quat(row.quat));
        self.scene.insert(key, row);
        self.copy_row_to_record(key);
    }

    /// The record copy the container listeners run on a row write, the add `0x6719C0` (run by [`set_scene`](Self::set_scene))
    /// and the change `0x671A60` (run by SetTransform): the record takes the row's frame ([`scene_frame`](Self::scene_frame):
    /// the position as is, the i16 rotation read back), and its counter becomes `max(record, 2) + 1`. A key without a
    /// record, or without a row, is untouched. The change listener's flag word `+0x20` (bit 2 set and bit 1 clear, then
    /// bit 1 set and the call `0x665BE0`, the first-damage hook, not ported: `mercs2_combat::damage`) has no home in the
    /// port's record, so that part is not run.
    fn copy_row_to_record(&mut self, key: u32) {
        let Some((pos, quat)) = self.scene_frame(key) else { return };
        if let Some(r) = self.runtime_scene.get_mut(&key) {
            r.pos = pos;
            r.quat = quat;
            r.stamp = r.stamp.max(ROW_FRAME_STAMP).wrapping_add(1);
        }
    }

    /// `key`'s SceneObject row, if live.
    pub fn scene(&self, key: u32) -> Option<&SceneRow> {
        self.scene.get(&key)
    }

    /// `key`'s [`SceneBits`]; `None` without a row.
    pub fn scene_bits(&self, key: u32) -> Option<SceneBits> {
        self.scene.contains_key(&key).then(|| self.bits.get(&key).copied().unwrap_or_default())
    }

    /// OR `byte_1a` into `key`'s row `+0x1A` and `word_18` into its `+0x18` (the ambient creator's `0x50ACBC..0x50ACC6`).
    /// `Ok(false)` without a row (the creator's `je 0x50AC84` at `0x50ACBA`: it creates nothing more and answers 0). A bit
    /// outside [`SceneBits`] is an error: it has its own home (see there).
    pub fn or_scene_bits(&mut self, key: u32, byte_1a: u8, word_18: u16) -> Result<bool, String> {
        if byte_1a & !(SCENE_1A_DEAD | SCENE_1A_SPAWNED) != 0 || word_18 & !SCENE_18_PRIORITY != 0 {
            return Err(format!("SceneObject 0x{key:08X}: +0x1A |= 0x{byte_1a:02X}, +0x18 |= 0x{word_18:04X} reach bits SceneBits does not hold"));
        }
        if !self.scene.contains_key(&key) {
            return Ok(false);
        }
        let b = self.bits.entry(key).or_default();
        b.byte_1a |= byte_1a;
        b.word_18 |= word_18;
        Ok(true)
    }

    /// The ModelName deactivate's write of `key`'s dead latch, `+0x1A` bit 0 ([`SCENE_1A_DEAD`]): set when `dead`
    /// (`or byte [eax+0x1a], 1`), else cleared (`and byte [eax+0x1a], 0xfe`) (`0x4D0892` / `0x4D0898`, `0x66954B` /
    /// `0x669551`). A key without a row is left alone (the `je` past the write, `0x4D0882` / `0x66953B`): `false`.
    pub fn set_dead_latch(&mut self, key: u32, dead: bool) -> bool {
        if !self.scene.contains_key(&key) {
            return false;
        }
        let b = self.bits.entry(key).or_default();
        if dead {
            b.byte_1a |= SCENE_1A_DEAD;
        } else {
            b.byte_1a &= !SCENE_1A_DEAD;
        }
        true
    }

    /// The enqueue's read of `key`'s `+0x18` bit 14 (`0x24788D7`: `mov dx, [eax+0x18]; shr dx, 0xe`, into the record's
    /// flag bit 1), then its clear (`0x24788F0`: `and word [eax+0x18], 0xbfff`). The enqueue reads the row `0x5857E0`
    /// answers with no null test, so a key without a row is an error naming the read.
    pub fn take_priority(&mut self, key: u32) -> Result<bool, String> {
        if !self.scene.contains_key(&key) {
            return Err(format!("0x024788D7: the pending enqueue of 0x{key:08X} reads +0x18 of a null SceneObject row"));
        }
        Ok(self.bits.get_mut(&key).is_some_and(|b| {
            let set = b.word_18 & SCENE_18_PRIORITY != 0;
            b.word_18 &= !SCENE_18_PRIORITY;
            set
        }))
    }

    /// `key`'s stored rotation, the i16s at `+0x0C`–`+0x12`; `None` without a row.
    pub fn scene_rotation(&self, key: u32) -> Option<[i16; 4]> {
        self.rot.get(&key).copied()
    }

    /// `FUN_00434F80` on `key`'s row: the position as is and the stored i16s read back by
    /// [`scene_object_rotation`](crate::hibernation::scene_object_rotation); `None` without a row.
    pub fn scene_frame(&self, key: u32) -> Option<([f32; 3], [f32; 4])> {
        let row = self.scene.get(&key)?;
        Some((row.pos, crate::hibernation::scene_object_rotation(self.rot[&key])))
    }

    /// A raw row write (`FUN_0052FCF0` `0x0052FD0F`–`0x0052FD6E`, `FUN_00530200` `0x005302C3`–`0x0053031C`):
    /// the position and the i16 rotation go straight into the row, with no container Set, so no change
    /// listener runs and no re-cell is queued. The float [`SceneRow::quat`] is left as it is. False without a
    /// row.
    pub fn write_scene_row(&mut self, key: u32, pos: [f32; 3], rot: [i16; 4]) -> bool {
        let Some(r) = self.scene.get_mut(&key) else { return false };
        r.pos = pos;
        self.rot.insert(key, rot);
        true
    }

    /// SetTransform (`0x6658B0`) on a live row: write the transform (the rotation stored as cvtt(q ×
    /// `[0xBEACCC]` = 32000) i16s, `0x665921..0x665990`) and queue the grid re-cell its change listener
    /// runs (`0x518140`), which the streaming executor performs at its next step, and the physics
    /// listener's push (`0x434EA0`), which [`take_transform_writes`](Self::take_transform_writes)
    /// drains. False without a row.
    pub fn set_transform(&mut self, key: u32, pos: [f32; 3], quat: [f32; 4]) -> bool {
        if !self.set_transform_skipping_physics(key, pos, quat) {
            return false;
        }
        self.writes.push(TransformWrite { key, pos, quat: crate::hibernation::scene_object_quat(quat) });
        true
    }

    /// SetTransform as a physics actor commits its own row: the physics listener skips the key the
    /// actor is committing (`0x434EAF`, against `[0x19C6158]`, which the write-back sets around its
    /// write, `0x432CD0`), so only the row and its grid re-cell change. False without a row.
    pub fn set_transform_skipping_physics(&mut self, key: u32, pos: [f32; 3], quat: [f32; 4]) -> bool {
        let Some(r) = self.scene.get_mut(&key) else { return false };
        r.pos = pos;
        r.quat = quat;
        self.rot.insert(key, crate::hibernation::scene_object_quat(quat));
        self.copy_row_to_record(key);
        if !self.moved.contains(&key) {
            self.moved.push(key);
        }
        true
    }

    /// The link solve's child write (`0x4FCA33`..`0x4FCAF1`): the row's position, its float quaternion and its i16
    /// rotation are written in place, with no container set, so no listener runs and no re-cell is queued. A child with
    /// a record takes the solve's float frame and the counter `max(record, counter) + 1` (`0x4FCAE4`..`0x4FCAF1`). An
    /// error without a row (the exe's `0x004FCA33` reads the row it was given).
    pub fn write_link_frame(&mut self, key: u32, pos: [f32; 3], quat: [f32; 4], counter: u32) -> Result<(), String> {
        let Some(r) = self.scene.get_mut(&key) else {
            return Err(format!("0x004FCA33: link child 0x{key:08X} has no SceneObject row"));
        };
        r.pos = pos;
        r.quat = quat;
        self.rot.insert(key, crate::hibernation::scene_object_quat(quat));
        if let Some(rec) = self.runtime_scene.get_mut(&key) {
            rec.pos = pos;
            rec.quat = quat;
            rec.stamp = rec.stamp.max(counter).wrapping_add(1);
        }
        Ok(())
    }

    /// `key`'s RuntimeSceneObject record, if it has one.
    pub fn runtime_scene(&self, key: u32) -> Option<&RuntimeSceneObject> {
        self.runtime_scene.get(&key)
    }

    /// `key`'s RuntimeSceneObject record to write, if it has one.
    pub fn runtime_scene_mut(&mut self, key: u32) -> Option<&mut RuntimeSceneObject> {
        self.runtime_scene.get_mut(&key)
    }

    /// The record whose render object (`+0x34`) is `render_object` (not 0), to count down.
    pub fn runtime_scene_of_render_object_mut(&mut self, render_object: u32) -> Option<&mut RuntimeSceneObject> {
        if render_object == 0 {
            return None;
        }
        self.runtime_scene.values_mut().find(|r| r.render_object == render_object)
    }

    /// Give `key` this RuntimeSceneObject record as it stands, for the tests of the record's readers and writers. The
    /// game makes records through [`set_render_object`](Self::set_render_object) /
    /// [`set_model_instance`](Self::set_model_instance).
    pub fn insert_runtime_scene(&mut self, key: u32, record: RuntimeSceneObject) {
        self.runtime_scene.insert(key, record);
    }

    /// `FUN_00649CB0(edi = key, render_object)`: set the record's `+0x34`
    /// ([`set_runtime_scene_word`](Self::set_runtime_scene_word)).
    pub fn set_render_object(&mut self, key: u32, render_object: u32, wake_radius: impl FnOnce() -> Result<u16, String>) -> Result<(), String> {
        self.set_runtime_scene_word(key, wake_radius, |r| r.render_object = render_object)
    }

    /// `FUN_00649F50(edi = key, instance)`: set the record's `+0x30`
    /// ([`set_runtime_scene_word`](Self::set_runtime_scene_word)).
    pub fn set_model_instance(&mut self, key: u32, instance: u32, wake_radius: impl FnOnce() -> Result<u16, String>) -> Result<(), String> {
        self.set_runtime_scene_word(key, wake_radius, |r| r.model_instance = instance)
    }

    /// The two setters, run from the NG bytes (`handoff/parity/ws-weapons34/explore4.txt`):
    /// - on a key with a record, the record is copied, its counter `+0x0C` goes up by 1 and the word is written, even
    ///   when it holds the value already;
    /// - on a key without one, a zeroed record holding only the word is inserted and the container's init
    ///   `0x671B50` runs (`0x640896`): with a SceneObject row, the position and rotation are `FUN_00434F10`'s frame
    ///   ([`scene_frame`](Self::scene_frame)), whose counter is `FUN_00434F80`'s word 1 raised to `max(1, 1) + 1`
    ///   = 2, and the record's counter becomes `max(0, 2) + 1` = 3 (`0x671BA4`–`0x671BB0`); without one the frame
    ///   and counter stay 0 (`0x671B70`). Either way `+0x22` = `wake_radius()`, `FUN_00517590(key)`
    ///   (`0x671BB5`–`0x671BBA`).
    fn set_runtime_scene_word(&mut self, key: u32, wake_radius: impl FnOnce() -> Result<u16, String>, set: impl FnOnce(&mut RuntimeSceneObject)) -> Result<(), String> {
        if let Some(r) = self.runtime_scene.get_mut(&key) {
            r.stamp = r.stamp.wrapping_add(1);
            set(r);
            return Ok(());
        }
        let mut r = RuntimeSceneObject {
            pos: [0.0; 3],
            stamp: 0,
            quat: [0.0; 4],
            wake_radius: 0,
            model_instance: 0,
            render_object: 0,
            render_countdown: 0,
        };
        set(&mut r);
        if let Some((pos, quat)) = self.scene_frame(key) {
            r.pos = pos;
            r.quat = quat;
            r.stamp = r.stamp.max(ROW_FRAME_STAMP) + 1;
        }
        r.wake_radius = wake_radius()?;
        self.runtime_scene.insert(key, r);
        Ok(())
    }

    /// `FUN_00649FF0(edi = key)`: the record's `+0x30` becomes 0 ([`clear_runtime_scene_word`](Self::clear_runtime_scene_word)).
    pub fn clear_model_instance(&mut self, key: u32) -> Result<(), String> {
        self.clear_runtime_scene_word(key, "FUN_00649FF0", |r| r.model_instance = 0)
    }

    /// `FUN_00649DE0(edi = key)`: the record's `+0x34` becomes 0 ([`clear_runtime_scene_word`](Self::clear_runtime_scene_word)).
    pub fn clear_render_object(&mut self, key: u32) -> Result<(), String> {
        self.clear_runtime_scene_word(key, "FUN_00649DE0", |r| r.render_object = 0)
    }

    /// The two clears, run from the NG bytes in both orders (`handoff/parity/ws-weapons34/explore5.txt`): the counter
    /// goes up by 1 and the word becomes 0; a record left with neither `+0x30` nor `+0x34` is removed. The
    /// ModelName deactivate calls each only for a word it read as set (`0x66948F`, `0x6694E2`), so a key without a
    /// record is an error.
    fn clear_runtime_scene_word(&mut self, key: u32, site: &str, clear: impl FnOnce(&mut RuntimeSceneObject)) -> Result<(), String> {
        let r = self.runtime_scene.get_mut(&key).ok_or_else(|| format!("{site}(0x{key:08X}): no RuntimeSceneObject record"))?;
        r.stamp = r.stamp.wrapping_add(1);
        clear(r);
        let record = *r;
        self.remove_unbound_runtime_scene(key, &record);
        Ok(())
    }

    /// `FUN_00671BD0(key, _, _, record)`, an entry of the listener table at `0x00BCD21C` (`0xBCD234`) beside the
    /// SceneObject listeners `0x671B20` and `0x671B50`: when `record` has neither a model instance (`+0x30`) nor a render
    /// object (`+0x34`), `key`'s RuntimeSceneObject record is removed from the container `0x00DF9C90` (its `+0x64`,
    /// `FUN_00649410`). True when it was removed.
    pub fn remove_unbound_runtime_scene(&mut self, key: u32, record: &RuntimeSceneObject) -> bool {
        record.render_object == 0 && record.model_instance == 0 && self.runtime_scene.remove(&key).is_some()
    }

    fn next_handle(&mut self) -> u32 {
        self.last_handle += 1;
        self.last_handle
    }

    /// Hold a new model instance; its handle.
    pub fn new_model_instance(&mut self, instance: ModelInstance) -> u32 {
        let h = self.next_handle();
        self.instances.insert(h, instance);
        h
    }

    /// The model instance `handle` names.
    pub fn model_instance(&self, handle: u32) -> Option<&ModelInstance> {
        self.instances.get(&handle)
    }

    /// The model instance `handle` names, for writing its pose records.
    pub fn model_instance_mut(&mut self, handle: u32) -> Option<&mut ModelInstance> {
        self.instances.get_mut(&handle)
    }

    /// Drop the model instance `handle` names (the deactivate's destroy `FUN_0061A9C0`, `0x6694AD`).
    pub fn destroy_model_instance(&mut self, handle: u32) -> Option<ModelInstance> {
        self.instances.remove(&handle)
    }

    /// Hold a new render node; its handle.
    pub fn new_render_node(&mut self, node: RenderNode) -> u32 {
        let h = self.next_handle();
        self.nodes.insert(h, node);
        h
    }

    /// The render node `handle` names.
    pub fn render_node(&self, handle: u32) -> Option<&RenderNode> {
        self.nodes.get(&handle)
    }

    /// The render node `handle` names, to write.
    pub fn render_node_mut(&mut self, handle: u32) -> Option<&mut RenderNode> {
        self.nodes.get_mut(&handle)
    }

    /// Drop the render node `handle` names (the deactivate's free list, `0x6694ED`–`0x669512`).
    pub fn destroy_render_node(&mut self, handle: u32) -> Option<RenderNode> {
        self.nodes.remove(&handle)
    }

    /// Drain the keys [`set_transform`](Self::set_transform) moved, in first-move order.
    pub fn take_moved(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.moved)
    }

    /// Drain the SetTransforms the physics listener hears, in write order. Every driver that ticks
    /// the world drains them once a frame.
    pub fn take_transform_writes(&mut self) -> Vec<TransformWrite> {
        std::mem::take(&mut self.writes)
    }

    /// SetTransform as `key`'s own physics actor commits its row (`0x432CD0`): the row and its grid re-cell
    /// ([`set_transform_skipping_physics`](Self::set_transform_skipping_physics)), and the push every other listener
    /// of the container takes: only the physics listener tests `[0x19C6158]` (`0x434EAF`), so the link tree's
    /// (`0x4FD400`) hears it. False without a row.
    pub fn commit_actor_transform(&mut self, key: u32, pos: [f32; 3], quat: [f32; 4]) -> bool {
        if !self.set_transform_skipping_physics(key, pos, quat) {
            return false;
        }
        self.actor_commits.push(TransformWrite { key, pos, quat: crate::hibernation::scene_object_quat(quat) });
        true
    }

    /// Drain the actors' commits ([`commit_actor_transform`](Self::commit_actor_transform)), in write order.
    pub fn take_actor_commits(&mut self) -> Vec<TransformWrite> {
        std::mem::take(&mut self.actor_commits)
    }

    /// Set `key`'s activation state (it must have a row).
    pub fn set_state(&mut self, key: u32, state: u8) {
        if let Some(r) = self.scene.get_mut(&key) {
            r.state = state;
        }
    }

    /// `key`'s activation state; `None` without a SceneObject row (every template key).
    pub fn state(&self, key: u32) -> Option<u8> {
        self.scene.get(&key).map(|r| r.state)
    }

    /// Realize `key` as ECS entity `e`.
    pub fn bind(&mut self, key: u32, e: Entity) {
        if let Some(old) = self.entity.insert(key, e) {
            self.key_of.remove(&old);
        }
        self.key_of.insert(e, key);
    }

    /// Drop `e`'s link to its key (the entity despawned; the key and its row stay).
    pub fn unbind(&mut self, e: Entity) {
        if let Some(k) = self.key_of.remove(&e) {
            self.entity.remove(&k);
        }
    }

    /// The ECS entity `key` is realized as, if any.
    pub fn entity_of(&self, key: u32) -> Option<Entity> {
        self.entity.get(&key).copied()
    }

    /// The key an ECS entity realizes, if any.
    pub fn key_of(&self, e: Entity) -> Option<u32> {
        self.key_of.get(&e).copied()
    }

    /// Mark the layer that `key`'s RuntimeLayerId row names dirty ([`LayerRecord::dirty`]), for a key without bit
    /// `0x40000000`. Two exe paths do this with the same lookup sequence: the SceneObject row's remove listener
    /// `0x671B20` ([`Self::remove`], `0x67580F`, then `0x675814..0x675866`), and `0x248ABD0` part 2 for a switched-off
    /// placed key (`0x248AC04..0x248AC74`, `StreamingWorld::run_placed_removals` in mercs2_engine). Part 2 reaches
    /// the container through the thunk `0x1A54030`, a SecuROM VM thunk that cannot be read, so reading the container as
    /// RuntimeLayerId is INFERRED from the lookup it feeds (`0x5857E0`, the row lookup, as in `0x671B20`). The mark is
    /// what makes `Pg.ReloadLayer` rebuild the layer: the original's `script/object_remove_placed_reload` scene shows the
    /// soldier back and walking after the reload, and the control without the reload does not move him.
    pub fn mark_layer_dirty_of(&mut self, key: u32) {
        if key & 0x4000_0000 == 0 {
            if let Some(r) = self.runtime_layer.get(&key).and_then(|l| self.layers.get_mut(l)) {
                r.dirty = true;
            }
        }
    }

    /// Remove `key` entirely: its row, its names, its layer link and its entity link. The SceneObject row goes
    /// first, and its remove listener `0x671B20` marks the layer its RuntimeLayerId row names dirty
    /// ([`Self::mark_layer_dirty_of`]) for a key without bit `0x40000000`, before that row goes (`0x67580F`, then
    /// `0x675814..0x675866`).
    pub fn remove(&mut self, key: u32) {
        if self.scene.remove(&key).is_some() {
            self.mark_layer_dirty_of(key);
        }
        self.rot.remove(&key);
        self.bits.remove(&key);
        if let Some(r) = self.runtime_scene.remove(&key) {
            self.instances.remove(&r.model_instance);
            self.nodes.remove(&r.render_object);
        }
        self.moved.retain(|&k| k != key);
        self.signatures.remove(&key);
        self.runtime_layer.remove(&key);
        self.landing_zones.remove(&key);
        if let Some(hs) = self.names_of.remove(&key) {
            for h in hs {
                self.names.remove(&h);
            }
        }
        if let Some(e) = self.entity.remove(&key) {
            self.key_of.remove(&e);
        }
    }

    /// Live SceneObject rows (diagnostics).
    pub fn len(&self) -> usize {
        self.scene.len()
    }

    pub fn is_empty(&self) -> bool {
        self.scene.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hecs::World;

    fn row(state: u8) -> SceneRow {
        SceneRow { pos: [1.0, 2.0, 3.0], quat: [0.0, 0.0, 0.0, 1.0], template: 0x8000_4385, state }
    }

    /// The ambient creator's bits (`0x50ACBC..0x50ACC6`) go on a live row and stay across a row replace; the enqueue's
    /// read of `+0x18` bit 14 answers it once and clears it (`0x24788D7..0x24788F0`); a removal drops them; no row: the
    /// creator answers false and the enqueue's read is an error; a bit with another home is refused.
    #[test]
    fn scene_bits_live_with_the_row() {
        let mut gm = GuidMap::new();
        assert_eq!(gm.or_scene_bits(7, SCENE_1A_SPAWNED, SCENE_18_PRIORITY), Ok(false), "no row: 0x50ACBA's je");
        assert!(gm.take_priority(7).is_err(), "0x24788D7 reads a null row");
        assert_eq!(gm.scene_bits(7), None);
        gm.set_scene(7, row(0));
        assert_eq!(gm.scene_bits(7), Some(SceneBits::default()), "a new row has none");
        assert_eq!(gm.take_priority(7), Ok(false));
        assert_eq!(gm.or_scene_bits(7, SCENE_1A_SPAWNED, SCENE_18_PRIORITY), Ok(true));
        gm.set_scene(7, SceneRow { pos: [9.0; 3], ..row(2) });
        assert_eq!(gm.scene_bits(7), Some(SceneBits { byte_1a: SCENE_1A_SPAWNED, word_18: SCENE_18_PRIORITY }), "kept on replace");
        assert_eq!(gm.take_priority(7), Ok(true));
        assert_eq!(gm.take_priority(7), Ok(false), "cleared by the read");
        assert_eq!(gm.scene_bits(7), Some(SceneBits { byte_1a: SCENE_1A_SPAWNED, word_18: 0 }));
        assert!(gm.or_scene_bits(7, 4, 0).is_err(), "+0x1A bit 2 is the catalog's");
        assert!(gm.or_scene_bits(7, 0, 0x1000).is_err(), "+0x18 bit 12 is the state's");
        gm.remove(7);
        gm.set_scene(7, row(0));
        assert_eq!(gm.scene_bits(7), Some(SceneBits::default()), "a removal dropped them");
    }

    /// The ModelName deactivate's dead latch (`0x4D0892` / `0x4D0898`): set and cleared on a live row beside the other
    /// `+0x1A` bits, nothing without a row (`0x4D0882`'s `je`).
    #[test]
    fn the_dead_latch_sets_and_clears() {
        let mut gm = GuidMap::new();
        assert!(!gm.set_dead_latch(7, true), "no row");
        assert_eq!(gm.scene_bits(7), None);
        gm.set_scene(7, row(0));
        assert_eq!(gm.or_scene_bits(7, SCENE_1A_SPAWNED, 0), Ok(true));
        assert!(gm.set_dead_latch(7, true));
        assert_eq!(gm.scene_bits(7).map(|b| b.byte_1a), Some(SCENE_1A_SPAWNED | SCENE_1A_DEAD));
        assert!(gm.set_dead_latch(7, false));
        assert_eq!(gm.scene_bits(7).map(|b| b.byte_1a), Some(SCENE_1A_SPAWNED), "the clear leaves bit 1");
    }

    /// The earliest registration of a name wins; a removed key frees its names.
    #[test]
    fn names_resolve_first_registration() {
        let mut gm = GuidMap::new();
        gm.register_name(0x1B2C_8599, 0x000D_39FD);
        gm.register_name(0x1B2C_8599, 0x000A_1B2C);
        assert_eq!(gm.key_by_name_hash(0x1B2C_8599), Some(0x000D_39FD));
        assert_eq!(gm.key_by_name_hash(0xDEAD_BEEF), None);
        gm.remove(0x000D_39FD);
        assert_eq!(gm.key_by_name_hash(0x1B2C_8599), None, "the later registration was never stored");
    }

    /// A key's state lives on its SceneObject row; a key without one (a template) has none.
    #[test]
    fn state_needs_a_scene_row() {
        let mut gm = GuidMap::new();
        gm.set_scene(0x000A_3B2E, row(0));
        gm.set_state(0x000A_3B2E, 2);
        assert_eq!(gm.state(0x000A_3B2E), Some(2));
        assert_eq!(gm.state(0x8000_4385), None);
    }

    /// A load adds a reference and marks the record; unloading a static layer is refused unless static
    /// layers are being torn down.
    #[test]
    fn layer_requests_and_the_static_guard() {
        let mut gm = GuidMap::new();
        assert!(gm.request_layer(LayerOp::Load, 7, false));
        assert!(gm.request_layer(LayerOp::Load, 9, true));
        assert_eq!((gm.layer(7).unwrap().refs, gm.layer(7).unwrap().statik), (1, true));
        assert!(!gm.request_layer(LayerOp::Unload, 7, false), "static: refused");
        assert!(!gm.request_layer(LayerOp::Reload, 7, false), "static: refused");
        assert!(gm.request_layer(LayerOp::Unload, 9, false), "dynamic: queued");
        gm.unloading_static_layers = true;
        assert!(gm.request_layer(LayerOp::Unload, 7, false));
        assert_eq!(gm.take_layer_ops(), vec![(LayerOp::Load, 7), (LayerOp::Load, 9), (LayerOp::Unload, 9), (LayerOp::Unload, 7)]);
    }

    /// Completion follows the record: a load waits for status 2/3/4, an unload holds false while
    /// another reference remains, a reload of an unreferenced layer is a load.
    #[test]
    fn layer_requests_complete_by_status() {
        let mut gm = GuidMap::new();
        gm.request_layer(LayerOp::Load, 5, true);
        gm.request_layer(LayerOp::Load, 5, true);
        assert_eq!(gm.layer_request_status(LayerOp::Load, 5), None, "not loaded yet");
        gm.layer_mut(5).status = 2;
        assert_eq!(gm.layer_request_status(LayerOp::Load, 5), Some(true));
        gm.layer_mut(6).status = 3;
        assert_eq!(gm.layer_request_status(LayerOp::Load, 6), Some(false), "failed");
        gm.take_layer_ops();
        assert!(gm.request_layer(LayerOp::Unload, 5, false));
        assert!(gm.take_layer_ops().is_empty(), "one reference remains: nothing to unload");
        assert_eq!(gm.layer_request_status(LayerOp::Unload, 5), Some(false));
        gm.layer_mut(5).dirty = true;
        assert!(gm.request_layer(LayerOp::Reload, 5, false));
        assert_eq!(gm.layer_request_status(LayerOp::Reload, 5), None, "in flight");
        gm.layer_mut(5).reloading = false;
        assert_eq!(gm.layer_request_status(LayerOp::Reload, 5), Some(true));
        assert!(gm.request_layer(LayerOp::Unload, 5, false));
        assert_eq!(gm.layer_request_status(LayerOp::Unload, 5), Some(true));
        assert_eq!(gm.take_layer_ops(), vec![(LayerOp::Reload, 5), (LayerOp::Unload, 5)]);
        gm.layer_mut(5).status = 0;
        assert!(gm.request_layer(LayerOp::Reload, 5, false), "unreferenced: becomes a load");
        assert_eq!(gm.take_layer_ops(), vec![(LayerOp::Load, 5)]);
    }

    /// `0x5A2779`: a reload of a layer nothing marked dirty is not re-read: no operation is queued, the reload bit is
    /// set (`0x5D50A3`) and the request answers true at once. Removing a placed key of the layer marks it dirty (the
    /// SceneObject remove listener `0x671B20`), and the next reload is queued and waits for `OnLoad`. Negative
    /// controls: a runtime key (bit `0x40000000`) and a key without a SceneObject row mark nothing.
    #[test]
    fn a_clean_layer_is_not_reread_and_a_removed_key_dirties_it() {
        let mut gm = GuidMap::new();
        gm.request_layer(LayerOp::Load, 5, true);
        gm.layer_mut(5).status = 2;
        gm.take_layer_ops();
        for k in [0x0001_0000, 0x4000_0001] {
            gm.set_scene(k, row(0));
            gm.set_runtime_layer(k, 5);
        }
        gm.set_runtime_layer(0x0001_0002, 5);

        assert!(gm.request_layer(LayerOp::Reload, 5, false));
        assert!(gm.take_layer_ops().is_empty(), "clean: not re-read");
        let r = gm.layer(5).unwrap();
        assert_eq!((r.reloading, r.reload_skipped, r.dirty), (true, true, false));
        assert_eq!(gm.layer_request_status(LayerOp::Reload, 5), Some(true), "type 4 answers true at once");

        gm.remove(0x4000_0001);
        gm.remove(0x0001_0002);
        assert!(!gm.layer(5).unwrap().dirty, "a runtime key and a key with no SceneObject row mark nothing");
        gm.remove(0x0001_0000);
        assert!(gm.layer(5).unwrap().dirty, "a placed key's SceneObject erase marks its layer");
        assert_eq!(gm.runtime_layer(0x0001_0000), None, "its RuntimeLayerId row goes after");

        assert!(gm.request_layer(LayerOp::Reload, 5, false));
        assert_eq!(gm.take_layer_ops(), vec![(LayerOp::Reload, 5)], "dirty: re-read");
        assert_eq!(gm.layer_request_status(LayerOp::Reload, 5), None, "waits for OnLoad");

        // A clean reload, then the layer unloaded: the next reload is a load (`0x5A2590`), polled as one, not
        // answered by the earlier skip.
        let r = gm.layer_mut(5);
        (r.status, r.reloading, r.dirty) = (2, false, false);
        assert!(gm.request_layer(LayerOp::Reload, 5, false));
        assert!(gm.request_layer(LayerOp::Unload, 5, false));
        gm.layer_mut(5).status = 0;
        gm.take_layer_ops();
        assert!(gm.request_layer(LayerOp::Reload, 5, false));
        assert_eq!(gm.take_layer_ops(), vec![(LayerOp::Load, 5)]);
        assert_eq!(gm.layer_request_status(LayerOp::Reload, 5), None, "not answered by the earlier skip");
        gm.layer_mut(5).status = 2;
        assert_eq!(gm.layer_request_status(LayerOp::Load, 5), Some(true));
    }

    /// SetTransform writes a live row and queues its re-cell once per key; a key without a row, or one
    /// removed before the executor runs, queues nothing.
    #[test]
    fn set_transform_queues_one_recell_per_row() {
        let mut gm = GuidMap::new();
        gm.set_scene(0x4000_0002, row(0));
        let q = [0.0, 0.707, 0.0, 0.707];
        assert!(gm.set_transform(0x4000_0002, [4.0, 5.0, 6.0], q));
        assert!(gm.set_transform(0x4000_0002, [7.0, 8.0, 9.0], q));
        assert!(!gm.set_transform(0x4000_0003, [0.0; 3], q), "no row");
        assert_eq!((gm.scene(0x4000_0002).unwrap().pos, gm.scene(0x4000_0002).unwrap().quat), ([7.0, 8.0, 9.0], q));
        assert_eq!(gm.take_moved(), vec![0x4000_0002]);
        gm.set_transform(0x4000_0002, [0.0; 3], q);
        gm.remove(0x4000_0002);
        assert!(gm.take_moved().is_empty());
    }

    /// The physics listener hears every SetTransform of a live row, in write order, with the
    /// quaternion as the row stores it (each component × 32000 truncated, `0x665921..0x665990`); a
    /// write without a row, and an actor's own commit, are not heard; the actor's commit still
    /// re-cells.
    #[test]
    fn the_physics_listener_hears_every_set_transform() {
        let mut gm = GuidMap::new();
        gm.set_scene(7, row(0));
        let q = [0.0, 0.707, 0.0, 0.707];
        assert!(gm.set_transform(7, [1.0, 2.0, 3.0], q));
        assert!(gm.set_transform(7, [4.0, 5.0, 6.0], [0.0, 0.0, 0.0, 1.0]));
        assert!(!gm.set_transform(8, [0.0; 3], q), "no row");
        assert!(gm.set_transform_skipping_physics(7, [9.0, 9.0, 9.0], q));
        assert_eq!(gm.scene(7).unwrap().pos, [9.0, 9.0, 9.0]);
        assert_eq!(
            gm.take_transform_writes(),
            vec![
                TransformWrite { key: 7, pos: [1.0, 2.0, 3.0], quat: [0, 22624, 0, 22624] },
                TransformWrite { key: 7, pos: [4.0, 5.0, 6.0], quat: [0, 0, 0, 32000] },
            ]
        );
        assert!(gm.take_transform_writes().is_empty());
        assert_eq!(gm.take_moved(), vec![7]);
        assert!(!gm.set_transform_skipping_physics(8, [0.0; 3], q), "no row");
        // An actor's own commit: heard, but not by the physics listener.
        assert!(gm.commit_actor_transform(7, [1.0, 2.0, 3.0], q));
        assert!(gm.take_transform_writes().is_empty());
        assert_eq!(gm.take_actor_commits(), vec![TransformWrite { key: 7, pos: [1.0, 2.0, 3.0], quat: crate::hibernation::scene_object_quat(q) }]);
        assert!(gm.take_actor_commits().is_empty());
        assert!(!gm.commit_actor_transform(8, [0.0; 3], q), "no row");
    }

    /// The row keeps the exe's i16s: set_scene and SetTransform store cvtt(q × 32000); the raw write stores
    /// the words it is given, leaves the float, and queues no re-cell; `scene_frame` reads the words back.
    #[test]
    fn the_row_stores_the_exes_i16_rotation() {
        let mut gm = GuidMap::new();
        gm.set_scene(7, row(0));
        assert_eq!(gm.scene_rotation(7), Some([0, 0, 0, 32000]));
        assert!(gm.set_transform(7, [1.0; 3], [0.0, 0.5, 0.0, -0.5]));
        assert_eq!(gm.scene_rotation(7), Some([0, 16000, 0, -16000]));
        gm.take_moved();
        assert!(gm.write_scene_row(7, [2.0; 3], [-3, 0, 0, 1]));
        assert!(!gm.write_scene_row(8, [2.0; 3], [0; 4]), "no row");
        assert!(gm.take_moved().is_empty(), "a raw write runs no listener");
        assert_eq!(gm.scene(7).unwrap().quat, [0.0, 0.5, 0.0, -0.5], "the float is not the row's");
        let (pos, rot) = gm.scene_frame(7).unwrap();
        assert_eq!((pos, rot), ([2.0; 3], crate::hibernation::scene_object_rotation([-3, 0, 0, 1])));
        assert_eq!(rot, [0.0, 0.0, 0.0, 1.0], "s under [0x00B977F8] reads as the identity");
        gm.remove(7);
        assert_eq!((gm.scene_rotation(7), gm.scene_frame(7)), (None, None));
    }

    /// A RuntimeSceneObject record is found by its key and by its render object (never by 0), and goes with its
    /// key.
    #[test]
    fn runtime_scene_records_by_key_and_render_object() {
        let mut gm = GuidMap::new();
        let rec = RuntimeSceneObject {
            pos: [1.0, 2.0, 3.0],
            stamp: 4,
            quat: [0.0, 0.0, 0.0, 1.0],
            wake_radius: 0,
            model_instance: 0,
            render_object: 0x77,
            render_countdown: 2,
        };
        gm.insert_runtime_scene(9, rec);
        gm.insert_runtime_scene(10, RuntimeSceneObject { render_object: 0, ..rec });
        assert_eq!(gm.runtime_scene(9), Some(&rec));
        gm.runtime_scene_of_render_object_mut(0x77).expect("by its render object").render_countdown -= 1;
        assert_eq!(gm.runtime_scene(9).unwrap().render_countdown, 1);
        assert!(gm.runtime_scene_of_render_object_mut(0).is_none(), "0 is no render object");
        gm.remove(9);
        assert_eq!(gm.runtime_scene(9), None);
        assert_eq!(gm.runtime_scene_of_render_object_mut(0x77), None);
    }

    /// The record's setters and clears as the NG bytes ran them on key `0x4000525A` (a ModelName row, no record;
    /// `handoff/parity/ws-weapons34/explore4.txt`, `explore5.txt`): the SceneObject row `C4B62A28 C18F796C
    /// 453035C4 A53F0000 55F40000`, `FUN_00517590` = `0x90`, render object `0x12345670`, instance `0x0ABCDEF0`.
    #[test]
    fn runtime_scene_setters_and_clears_are_the_exes() {
        const KEY: u32 = 0x4000_525A;
        let row = |gm: &mut GuidMap| {
            let pos = [f32::from_bits(0xC4B6_2A28), f32::from_bits(0xC18F_796C), f32::from_bits(0x4530_35C4)];
            gm.set_scene(KEY, SceneRow { pos, quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 1 });
            assert!(gm.write_scene_row(KEY, pos, [0, 0xA53Fu16 as i16, 0, 0x55F4]));
        };
        let words = |r: &RuntimeSceneObject| {
            let mut w = r.pos.map(f32::to_bits).to_vec();
            w.push(r.stamp);
            w.extend(r.quat.map(f32::to_bits));
            w.extend([u32::from(r.wake_radius) << 16, r.model_instance, r.render_object]);
            w
        };
        let frame = |stamp: u32, inst: u32, ro: u32| {
            vec![0xC4B6_2A28, 0xC18F_796C, 0x4530_35C4, stamp, 0, 0xBF39_DE63, 0, 0x3F30_0955, 0x0090_0000, inst, ro]
        };
        let wake = || Ok(0x90);

        let mut gm = GuidMap::new();
        row(&mut gm);
        gm.set_render_object(KEY, 0x1234_5670, wake).unwrap();
        assert_eq!(words(gm.runtime_scene(KEY).unwrap()), frame(3, 0, 0x1234_5670), "cb0_create");
        gm.set_model_instance(KEY, 0x0ABC_DEF0, || panic!("an existing record runs no init")).unwrap();
        assert_eq!(words(gm.runtime_scene(KEY).unwrap()), frame(4, 0x0ABC_DEF0, 0x1234_5670), "f50_existing");
        gm.set_render_object(KEY, 0x2222_2220, wake).unwrap();
        assert_eq!(words(gm.runtime_scene(KEY).unwrap()), frame(5, 0x0ABC_DEF0, 0x2222_2220), "cb0_existing");
        gm.set_model_instance(KEY, 0x0ABC_DEF0, wake).unwrap();
        assert_eq!(words(gm.runtime_scene(KEY).unwrap()), frame(6, 0x0ABC_DEF0, 0x2222_2220), "f50_same");

        let mut gm = GuidMap::new();
        row(&mut gm);
        gm.set_model_instance(KEY, 0x0ABC_DEF0, wake).unwrap();
        assert_eq!(words(gm.runtime_scene(KEY).unwrap()), frame(3, 0x0ABC_DEF0, 0), "f50_create");

        for instance_first in [true, false] {
            let mut gm = GuidMap::new();
            row(&mut gm);
            gm.set_render_object(KEY, 0x1234_5670, wake).unwrap();
            gm.set_model_instance(KEY, 0x0ABC_DEF0, wake).unwrap();
            if instance_first {
                gm.clear_model_instance(KEY).unwrap();
                assert_eq!(words(gm.runtime_scene(KEY).unwrap()), frame(5, 0, 0x1234_5670), "after FF0");
                gm.clear_render_object(KEY).unwrap();
            } else {
                gm.clear_render_object(KEY).unwrap();
                assert_eq!(words(gm.runtime_scene(KEY).unwrap()), frame(5, 0x0ABC_DEF0, 0), "after DE0");
                gm.clear_model_instance(KEY).unwrap();
            }
            assert_eq!(gm.runtime_scene(KEY), None, "a record left with neither word goes");
            assert!(gm.clear_render_object(KEY).unwrap_err().contains("FUN_00649DE0"));
        }

        // No SceneObject row: the init leaves the frame and the counter 0; the wake radius is still written.
        let mut gm = GuidMap::new();
        gm.set_render_object(KEY, 5, wake).unwrap();
        assert_eq!(words(gm.runtime_scene(KEY).unwrap()), vec![0, 0, 0, 0, 0, 0, 0, 0, 0x0090_0000, 0, 5]);
        // A wake radius the caller cannot give leaves no record.
        let mut gm = GuidMap::new();
        assert_eq!(gm.set_render_object(KEY, 5, || Err("no radius".into())), Err("no radius".into()));
        assert_eq!(gm.runtime_scene(KEY), None);
    }

    /// The container listeners on a SceneObject row write: the change listener `0x671A60` (run by SetTransform) and the
    /// add listener `0x6719C0` (run by a container add) copy the row's position and its i16 rotation read back
    /// (`0x434F10` → `0x434F80`, [`GuidMap::scene_frame`]) into the key's RuntimeSceneObject record, and the record's
    /// counter becomes `max(record, 2) + 1` (the frame's counter is 2, `0x434F10`'s `0x434F6A`). A key without a
    /// record is untouched. The raw row write `write_scene_row` (`FUN_0052FCF0`, `FUN_00530200`) runs no listener.
    #[test]
    fn a_row_write_moves_the_runtime_record() {
        const KEY: u32 = 0x4000_0031;
        const BARE: u32 = 0x4000_0032;
        let record = |stamp: u32| RuntimeSceneObject {
            pos: [9.0; 3],
            stamp,
            quat: [9.0; 4],
            wake_radius: 7,
            model_instance: 0x11,
            render_object: 0x22,
            render_countdown: 0,
        };
        let mut gm = GuidMap::new();
        gm.set_scene(KEY, row(2));
        gm.insert_runtime_scene(KEY, record(0));
        let q = [0.0, 0.5, 0.0, -0.5];

        // The change listener: the position, the read-back quaternion (not the float one), the counter 0 -> 3.
        assert!(gm.set_transform(KEY, [4.0, 5.0, 6.0], q));
        let r = *gm.runtime_scene(KEY).expect("the record stays");
        assert_eq!(r.pos, [4.0, 5.0, 6.0], "the row's position");
        assert_eq!(r.quat, gm.scene_frame(KEY).expect("a row").1, "the i16s read back");
        assert_ne!(r.quat, q, "the float quaternion is not the record's");
        assert_eq!(r.stamp, 3, "max(0, 2) + 1");
        assert_eq!((r.wake_radius, r.model_instance, r.render_object), (7, 0x11, 0x22), "the other words stay");

        // The counter goes on from the record's own: 3 -> max(3, 2) + 1.
        assert!(gm.set_transform(KEY, [7.0, 8.0, 9.0], q));
        assert_eq!(gm.runtime_scene(KEY).expect("the record").stamp, 4, "max(3, 2) + 1");

        // The physics actor's commit runs the same listener (its write only skips the physics push).
        assert!(gm.set_transform_skipping_physics(KEY, [1.0, 1.0, 1.0], q));
        assert_eq!(gm.runtime_scene(KEY).expect("the record").pos, [1.0; 3], "the actor's commit moves the record");
        assert_eq!(gm.runtime_scene(KEY).expect("the record").stamp, 5);

        // The container add: a replace of the row copies the record the same way.
        gm.insert_runtime_scene(KEY, record(7));
        gm.set_scene(KEY, SceneRow { pos: [2.0; 3], ..row(0) });
        let r = *gm.runtime_scene(KEY).expect("the record");
        assert_eq!((r.pos, r.stamp), ([2.0; 3], 8), "the add copies the row; max(7, 2) + 1");

        // The raw write moves the row and leaves the record alone.
        let before = *gm.runtime_scene(KEY).expect("the record");
        assert!(gm.write_scene_row(KEY, [3.0; 3], [1, 2, 3, 4]));
        assert_eq!(gm.scene(KEY).expect("the row").pos, [3.0; 3]);
        assert_eq!(*gm.runtime_scene(KEY).expect("the record"), before, "a raw row write runs no listener");

        // A key with a row and no record gets none, and is otherwise untouched.
        gm.set_scene(BARE, row(0));
        assert!(gm.set_transform(BARE, [5.0; 3], q));
        assert_eq!(gm.runtime_scene(BARE), None, "no record, no record write");
        assert_eq!(gm.scene(BARE).expect("the row").pos, [5.0; 3]);
    }

    /// `FUN_00665590` on the mid-mission capture's rows (`handoff/parity/ws-vehicles37/ent_*.txt`, `mercs2_probe
    /// dump-entity`): the seat `0x40049387` (template `0x8000A3E8`, whose `Flags` row lacks RiderLink's id 146) holds
    /// its template's row with bit 146 added, the bit its rider's RiderLink row gave it; the car `0x40049FBC` (template
    /// `0x800063D8`) gets SeatLink's 152 from its seats' rows, which its template's row holds already, so the add makes
    /// no row. Also: a negative id is nothing, a template does not fall back, a removed key loses its row, and an id
    /// past the row is an error.
    #[test]
    fn signature_add_copies_the_answered_row_and_sets_the_bit() {
        let flags = |bytes: [u8; 32]| -> Signature { std::array::from_fn(|i| u32::from_le_bytes([bytes[4 * i], bytes[4 * i + 1], bytes[4 * i + 2], bytes[4 * i + 3]])) };
        let bits = |s: Signature| -> Vec<u16> { (0u16..256).filter(|&b| s[usize::from(b >> 5)] & (1 << (b & 31)) != 0).collect() };
        let seat_template = flags([0, 0, 0, 0, 0, 0, 9, 0, 0, 1, 0x80, 0, 4, 1, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let seat_own = flags([0, 0, 0, 0, 0, 0, 9, 0, 0, 1, 0x80, 0, 4, 1, 0, 0, 0, 0, 4, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let car_template = flags([
            0, 0x28, 0x2C, 0x20, 0x0A, 0, 0x90, 0x9A, 0x60, 0xC0, 0xC0, 2, 4, 0x81, 0x49, 0x34, 0, 0, 0, 0x81, 2, 0x8A, 0xD0, 1, 0x80, 1, 0, 0, 0, 0, 0, 0,
        ]);
        let mut gm = GuidMap::new();
        gm.set_signature(0x8000_A3E8, &bits(seat_template));
        gm.set_signature(0x8000_63D8, &bits(car_template));
        gm.set_scene(0x4004_9387, SceneRow { template: 0x8000_A3E8, ..row(0) });
        gm.set_scene(0x4004_9FBC, SceneRow { template: 0x8000_63D8, ..row(0) });
        assert_eq!(gm.signature(0x4004_9387), Some(seat_template), "no own row: the template's");
        gm.signature_add(0x4004_9387, 0x92).unwrap();
        assert_eq!(gm.signature(0x4004_9387), Some(seat_own), "the captured seat row");
        assert_eq!(gm.signature(0x8000_A3E8), Some(seat_template), "the template's row is untouched");
        gm.signature_add(0x4004_9FBC, 0x98).unwrap();
        assert!(!gm.signatures.contains_key(&0x4004_9FBC), "a bit the answered row holds makes no row");
        gm.signature_add(0x4004_9FBC, -1).unwrap();
        assert!(!gm.signatures.contains_key(&0x4004_9FBC));
        gm.signature_add(0x8000_0001, 5).unwrap();
        assert_eq!(gm.signature_bits(0x8000_0001), vec![5], "no row: a zeroed one with the bit");
        assert_eq!(gm.signature(0x8000_0002), None, "a template never falls back");
        assert!(gm.signature_add(0x4004_9387, 256).unwrap_err().contains("0x00665615"));
        gm.remove(0x4004_9387);
        assert_eq!(gm.signature(0x4004_9387), None);
    }

    /// `FUN_006656D0` (bytes `0x6656D0..0x6657CF`): a bit a key takes from its template's row gives the key a row of its
    /// own without it, the template's row untouched; a clear bit makes no row; a key with no row, or one whose
    /// SceneObject row is gone (the fallback reads the template through it), is nothing; a negative id is nothing; an id
    /// past the row is an error. Negative control: clearing the bit in the template's row (no own row made) would
    /// change the template's answer, which the test pins unchanged.
    #[test]
    fn signature_remove_copies_the_answered_row_and_clears_the_bit() {
        let mut gm = GuidMap::new();
        gm.set_signature(0x8000_A3E8, &[3, 146, 249]);
        gm.set_scene(0x4004_9387, SceneRow { template: 0x8000_A3E8, ..row(0) });
        gm.signature_remove(0x4004_9387, 7).unwrap();
        assert!(!gm.signatures.contains_key(&0x4004_9387), "a clear bit makes no row");
        gm.signature_remove(0x4004_9387, 249).unwrap();
        assert_eq!(gm.signature_bits(0x4004_9387), vec![3, 146], "the key's own row without 249");
        assert_eq!(gm.signature_bits(0x8000_A3E8), vec![3, 146, 249], "the template's row is untouched");
        gm.signature_remove(0x4004_9387, -1).unwrap();
        assert_eq!(gm.signature_bits(0x4004_9387), vec![3, 146]);
        gm.signature_remove(0x4004_9387, 146).unwrap();
        assert_eq!(gm.signature_bits(0x4004_9387), vec![3], "an own row loses the bit in place");
        assert!(gm.signature_remove(0x4004_9387, 256).unwrap_err().contains("0x00665749"));
        gm.signature_remove(0x4000_0001, 3).unwrap();
        assert_eq!(gm.signature(0x4000_0001), None, "no row: nothing");
        gm.set_scene(0x4004_9388, SceneRow { template: 0x8000_A3E8, ..row(0) });
        gm.remove(0x4004_9388);
        gm.signature_remove(0x4004_9388, 249).unwrap();
        assert_eq!(gm.signature(0x4004_9388), None, "a removed key's fallback finds no template: nothing");
    }

    /// A node is made at alpha 1 (`+0x19C`, `0x46E43C`), and its alpha is written and read back in place.
    #[test]
    fn a_render_node_is_made_opaque_and_its_alpha_is_kept() {
        let mut gm = GuidMap::new();
        let n = gm.new_render_node(RenderNode::constructed(RenderNodeClass::Full, 0x0BBA_3066, 0x0890));
        assert_eq!(gm.render_node(n).unwrap().alpha, 1.0);
        gm.render_node_mut(n).unwrap().alpha = 0.25;
        assert_eq!(gm.render_node(n).unwrap().alpha, 0.25);
    }

    /// Handles name one instance or node each, never 0, and a removed key drops its record's.
    #[test]
    fn instance_and_node_handles() {
        let mut gm = GuidMap::new();
        let i = gm.new_model_instance(ModelInstance { model: 0x0BBA_3066, pose: Vec::new(), root_node: 0 });
        let n = gm.new_render_node(RenderNode { instance: i, ..RenderNode::constructed(RenderNodeClass::Full, 0x0BBA_3066, 0x0890) });
        assert!(i != 0 && n != 0 && i != n);
        assert_eq!(gm.render_node(n).unwrap().flags, 0x0894, "the NG hero's node: resource +0x18 0x0890, or 4");
        gm.set_render_object(9, n, || Ok(0)).unwrap();
        gm.set_model_instance(9, i, || Ok(0)).unwrap();
        assert_eq!(gm.render_node(n).unwrap().instance, i);
        assert_eq!(gm.model_instance(i).unwrap().model, 0x0BBA_3066);
        gm.remove(9);
        assert_eq!((gm.render_node(n), gm.model_instance(i)), (None, None));
    }

    /// Runtime keys are in the 0x40000000 class and never repeat; an entity link is per key.
    #[test]
    fn runtime_keys_and_entity_links() {
        let mut w = World::new();
        let mut gm = GuidMap::new();
        let (a, b) = (gm.mint_runtime(), gm.mint_runtime());
        assert_eq!((a, b), (RUNTIME_KEY_BASE, RUNTIME_KEY_BASE + 1), "post-increment from the base");
        let e = w.spawn((1u8,));
        gm.bind(a, e);
        assert_eq!((gm.entity_of(a), gm.key_of(e)), (Some(e), Some(a)));
        gm.unbind(e);
        assert_eq!((gm.entity_of(a), gm.key_of(e)), (None, None));
    }
}
