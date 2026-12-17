# Mercenaries 2 Modding — Field Guide (data & packaging half)

This guide covers models, skins, textures and WAD packaging. Lua scripting is covered
elsewhere. It is written as a list of **traps**, because that is what this engine actually is:
a machine that almost never tells you what you did wrong. It loads your broken asset, says
nothing, and then hangs, or crashes ten seconds later when you turn the camera, or silently
hands you the stock car instead of your tank.

Every claim here comes from the project corpus and cites its source. If something is not in
here, assume it is not known.

---

## Read this first: everything is a name hash

The engine has almost no strings at runtime. Assets, bones, events, materials, spawn
templates, script names — all of it is addressed by a 32-bit hash called
**`pandemic_hash_m2`** (an FNV-1a variant with a `|0x20` case-fold and a `^0x2A · prime`
step). The PC implementation is `Hash_String FUN_00824270`; `String.GetHash` in Lua funnels
into the same function.

Three consequences you must internalise before you touch a byte:

1. **A typo is not an error.** `pmc_hum_mattias_v2` and `pmc_hum_mattais_v2` are both perfectly
   valid inputs. One resolves to an asset; the other resolves to a hash that is in no table,
   and the engine simply does nothing — no log line, no assert. Your mod appears not to have
   loaded. This is the single most common beginner failure, and it looks identical to "my
   tool is broken".
2. **The hash is one-way and only 32 bits.** You cannot recover a name from a hash. The committed
   name files in [`crates/mercs2_workshop/data`](../../crates/mercs2_workshop/data/README.md) invert
   most of the hashes the game actually uses (a larger local table, `tools/rainbow_table.json`, is
   built by [`tools/build_rainbow_table.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/tools/build_rainbow_table.py)), but
   a hash match *alone is not evidence a name is real*: S candidate strings against T unresolved
   hashes give S·T/2³² chance hits, so against 13,000 hashes every 330,000 strings fabricate one. A
   name needs a second, independent witness (a block path, a texture stem).
3. **For bones the hash is case-insensitive.** `Bone_RBicep` == `bone_rbicep`, because of the
   `|0x20` fold. Casing is not recoverable and is not evidence of anything.

Everything below is a variation on "you handed the engine a number it could not use, and it
did not tell you."

Sources: [`docs/reverse_engineer/scripting_host_binding_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/scripting_host_binding_code_map.md) §4 · [`docs/type_hash_registry.md`](../type_hash_registry.md) ·
[`docs/reverse_engineer/bone_census.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/bone_census.md) §1 (the case fold)

### The resolution rules, running at once, in different directions

This trips people constantly. All three are true simultaneously:

| Layer | Rule | What it means for you |
|---|---|---|
| **WAD file stack** (`vz.wad`, then `vz-patch.wad`) | **last-opened wins** | Your patch WAD shadows the base by hash. You never edit `vz.wad`. |
| **Chunk registry** (once a block is resident) | **first-wins** | Within the resident set, the first registration of a hash keeps the slot. |
| **String databases** (`AddStringDb`) | **last-registered wins** | A later DB shadows an earlier one per key, then the base language DB, then NULL. Capped at **8 DBs total** — the ninth silently gets nothing. |

Sources: [`docs/comprehensive_engine_understanding.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/comprehensive_engine_understanding.md) §3.2 · [`docs/patch_wad_format.md`](../patch_wad_format.md) ·
[`tools/wad_simulator/crates/mercs2_engine/src/asset.rs`](../../crates/mercs2_engine/src/asset.rs) ·
[`format_reference.md` §4.1 "Lookup semantics"](../format_reference.md) (`FUN_0046423e`)

---

## Trap 1 — Your mod "didn't load" and there is no error

**The symptom.** You built a patch WAD, dropped it next to `vz.wad`, booted, and the game is
completely unchanged. No crash, no log line, nothing.

**Why.** Almost always one of:
- You hashed a name that does not exist (see above). The lookup misses and the engine moves on.
- You minted a **new** asset hash but did not give it an **ASET row**, so nothing resolves it. A
  script chunk appended to the resident block and named in `mrxshop`'s `DEPS` with no ASET row hung
  the world load with no log line of its own.
- You made that hang another way: `mrxshop` and `mrxsupportdata` import each other
  (`mrxshop.lua:2`, `mrxsupportdata.lua:36`), so a new script that imports one and is imported by the
  other closes a cycle. Mint scripts with [`add_script`](manifest_format.md#add_script).
- You minted a new hash and nothing in the world names it. Five novel static models were invisible
  for exactly this reason.

**The fix.** A new asset needs its own ASET row *and* something that asks for it: an
[`add_placement`](manifest_format.md#add_placement-and-add_layer) entity naming the model, an
[`add_outfit`](manifest_format.md#outfits-are-generated-by-the-link), an
[`add_shop_item`](manifest_format.md#add_shop_item), or a template a script spawns. `qm` writes the row.

**`Pg.Spawn` takes a template, not a model.** Its first argument (`0x5D5D20`) is a template name, hashed
and looked up in the name registry, or a GUID (`Pg.GetGuidByName`'s result, light userdata). A Lua
*number* is not a hash to it: the string reader `0x59FA40` accepts number and string alike and converts
the number to its text, so the digits are hashed as a name.

**Source.** `FUN_005D5D20`, `FUN_0059FA40` (Lua types 3 and 4), `FUN_0059FF50` (types 2 and 7) ·
[`valid_model_structure_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/valid_model_structure_map.md) §5

---

## Trap 2 — The model loads fine, then the game crashes when you *look* at it

**The symptom.** World loads. Everything is fine. You walk around the corner, the custom model
comes into view, and the game dies at **`EIP = 0x00855691`**, access violation reading address
`0x182`, `EAX = 0`.

**Why.** You **appended** a material to the model's `MTRL` chunk. A donor container ships N
material records; the engine sizes its per-model shader-registry entries from that count, and
record N (the 9th of an 8-material donor) never gets a slot. The chunk parses, the model loads —
and then the draw driver does:

```c
// FUN_00855420, per 0x58-byte draw item
shader = *(void **)(DAT_00ff46f4 + *(u16 *)(item + 0x3c) * 4);  // NULL for the appended material
perm   = *(i16 *)(shader + 0x182) + light_class;                // AV READ [null + 0x182]
```

A *clean* NULL (not a wild pointer) is the tell: the index is in range, the slot is simply empty.

**The fix.** **Never grow the MTRL record count.** Convert an unused record **in place**,
keeping the count: `inject_parts --replace-mtrl <dst>:<src>:<0xTEX>`. Untextured records
(flags `0x0000`) are exactly the ones to convert — only records with flags `0x0080+` sample a
texture at all.

Note: giving the appended record a *fresh unique hash* was tried and **did not help** — growing
the count is the trigger, full stop. (An MTRL record's first u32 *is* a unique name hash and is
distinct across records in every stock container; keep it unique when you replace, but that is
not what causes this crash.)

**Do not chase the loader.** The failure is draw-gated, not load-gated.

The same `+0x182` word is the material's pixel-shader registry index: a material whose pixel-shader
key is not registered crashes earlier, at `0x00858DB8` in `Mtrl_Parse`. `qm` checks every material
key and primitive-group vertex-shader word it emits against the registry (**M0235**, **M0236**), and
`add_model` writes them by the retail convention
([`manifest_format.md` — the shader import](manifest_format.md#the-shader-import)).

**Source.** `FUN_00855420` (`0x855420`, the read quoted above) · [`inject_parts`](../cli/inject_parts.md)
`--add-mtrl` / `--replace-mtrl` · the `0x00855691` entry of
[`loadprobe`'s known crashes](../../crates/loadprobe/src/phases.rs)

---

## Trap 3 — Your matte black tank renders as shiny pale-lavender chrome (or pure white)

**The symptom.** The geometry is right. The paint is catastrophically wrong: mirror-bright
lavender, or blown-out white, or the surface looks like crumpled, creased foil.

**Why.** The MTRL texture slot order is **`0 = diffuse, 1 = SPECULAR, 2 = NORMAL`**. It is *not*
diffuse/normal/spec. Get it backwards and the engine reads your normal map as a
specular-intensity map — a pale lavender (127,127,252) sheet means "uniformly high gloss"
everywhere. Garbage in slot 2 gives per-pixel normal garbage: "crumpled metal".

And the normal map in slot 2 is **DXT5nm, not an RGB normal**: `normal.x = ALPHA`,
`normal.y = the greyscale colour` (R==G==B), `z = sqrt(1 - x² - y²)`. Ship an RGB normal as
DXT1 and DXT1's implicit `alpha = 255` forces `normal.x = 1.0` for every texel — every normal
points along the tangent, lighting explodes, and the tank renders **white**.

**The fix.**
- Slot 1 (specular) = DXT1, and it must carry `INFO byte[8] = 0x20` (the specular flag), which
  `wad_builder set-tex-specular --block <sm>.bin --out <sm>.spec.bin` sets. A missing flag faults
  the model bind.
- Slot 2 (normal) = DXT5, packed DXT5nm. A Shipment's `textures: normal:` map is encoded this way; by hand, [`scripts/mesh-pipeline/nm_to_ucfx_dxt5nm.py <nm.png> <name> <out.bin>`](../../scripts/mesh-pipeline/nm_to_ucfx_dxt5nm.py).
- Write slots explicitly: `--set-tex <mtrl>:<slot>:<hash>`. `--set-mtrl` only writes slot 0.
- A specular sheet for a matte vehicle wants to be **dark** (~26/255); 76/255 already reads as satin.

**Source.** [`valid_model_structure_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/valid_model_structure_map.md) §2 (the slots) ·
[`jc2_recon.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/jc2_recon.md) (the normal slot's DXT5nm) · the ztz98's own textures: slot 2 is DXT5
(`0xE1F66E9B`)

---

## Trap 4 — Everything renders, but the geometry culls or shades wrongly (stale AREA)

**The symptom.** Subtle and hard to pin: parts vanish at angles, or the container simply fails
validation. You replaced STRM/IBUF/PRMT and thought you were done.

**Why.** The `AREA` chunk is **one f16 per strip triangle, `count == ibuf_index_count - 2`**.
Each value is that triangle's world-space surface area as a half-float, and exactly `0.0` for
the degenerate stitch triangles. On the ztz98's resident container (`0xF88147A1`, block 3565) the
count holds on all 12 groups; the f16 values correlate 0.82–0.996 with the areas recomputed from
`STRM`/`IBUF` (0.9956 on the 404-index group, 0.9938 on the 7,873-index one); and every degenerate
triangle's value is exactly 0.

Replace a group's geometry and this array still describes the **donor's** mesh and is the wrong
length — that 404-index group ships 402 entries.

**The fix.** Use `inject_parts`, which rebuilds AREA per group. If you are hand-rolling, rebuild
it or you are shipping a lie about your mesh.

**Source.** block 3565 of retail `vz.wad` (`mercs2_probe dump-block 3565`), decoded as above

---

## Trap 5 — Looks like a clean custom vehicle from a distance, shreds into holes up close

**The symptom.** You screenshot your new tank from across the courtyard. Perfect. You walk up to
it and it dissolves into cracks, holes and floating shards.

**Why.** **A model is not one container.** Its geometry is split across a chain of blocks named
`<model>_P00N_Q(3-N)`, coarsest first:

| chunk | resident `P000` (coarsest) | streamed `P001` / `P002` |
|---|---|---|
| `HIER`, `SEGM`, `MTRL`, `PHY2`, `SWIT`/`CEXE` (destruction machine) | **yes** | **absent** |
| `GEOM`/`MESH`/`PRMG`/`PRMT`/`IBUF` + `INDX` | yes (coarse) | yes (finer) |

The object = `geometry(rung) × INDX(rung) × SEGM/HIER/MTRL/machine(resident block)`. The rungs
**refine** — they never sum, and there is no "pick a rung" step.

Conform your model into the **resident** rung alone and the donor's own geometry is still sitting
in the finer rungs. Your injected parts get `lod_mask 0x7F` (every tier), so they draw at all
distances — but the donor's `P001` (tiers 2–3) and `P002` (tiers 0–1) keep drawing **their**
geometry at close range, straight through yours. That is two interpenetrating vehicles, not a
faceting bug. The ztz98 hid **32 + 61 = 93** donor drawing groups this way.

**The fix.** Override the finer rungs too:
`lod_neuter <rung.ucfx> <out.ucfx> --name-hash 0xH` empties every drawing group in a rung, then
`smuggler --exact-block --block-index <rung>` + `wad_builder merge-blocks` folds them into the
patch. `--exact-block` is the **only** way to reach a vehicle's finer rungs — by default
`--inject-container` redirects to the ASET-primary block.

Some rungs are **sub-entry** models with no ASET row of their own; those need
`block_neuter <block.bin> <out.bin>` (byte-size preserving, CSUM recomputed).

A finer rung has no `HIER`. A container taken from one and shipped as the model's resident container
crashed with an AV write at **`0x004719C0`** when the engine instantiated it (the delivery crate
`0xE6A22510`: 2 meshes and a `HIER` in `resident2_P000_Q3`, 11 meshes and none in its `P001_Q2`).
`smuggler` sources the ASET-primary block for this reason unless told `--exact-block`.

Two things that will mislead you:
- `<model>_P003_Q0` and `resident2-<model>_tracks_*` are **texture** blocks (type `0xF011157A` =
  high mips), not geometry.
- **Some characters ship one block, others a chain.** Of the 120 named `*_hum_*` models in
  [`aset_export.csv`](../data/aset_export.csv) 39 are a single block (`pmc_hum_mattias`, block 1307);
  `civ_hum_beachfemale_a` ships two rungs (blocks 2110 and 4587). Check both ASET words
  ([`aset_format.md`](../aset_format.md), `AsetEntry::is_single_block()`).

**Any "it renders fine" verdict taken from a distant screenshot is not evidence. Get close.**

**Source.** [`docs/aset_format.md`](../aset_format.md) · [`docs/modernization/vehicle_model_spec.md`](../modernization/vehicle_model_spec.md) ·
[`tools/wad_simulator/crates/mercs2_smuggler/src/main.rs`](../../crates/mercs2_smuggler/src/main.rs)

---

## Trap 6 — A surface renders the *wrong texture*, or props look "missing"

**The symptom.** The floor wears a neighbouring wall's texture. Paintings and crates in a room
are "missing" — actually they are there, just painted with the wrong material.

**Why.** A `PRMG` drawing group is frequently **multi-material**: it concatenates several `PRMT`
records in one IBUF, each an independent sub-strip with its **own** material. A PRMT record is 16
bytes: `material_index @0, index_start @4, index_count @8`.

The PMC hall shell (`0x39AF17DC`) has **10 of 15 groups multi-material** — group 1 alone packs 23
materials (floor + walls + trim, one group).

If your tool keeps only the *first* material per group and binds it to the whole group, every
later sub-strip renders with the wrong texture. Geometry and material were always present; the
binding was wrong. Fixing this took the hall from 15 draw groups / 15 textures to **80 / 44**.

**The fix.** Render (and reason) **per sub-strip**, not one material per group. Before you go
hunting the material table or the SWIT/STAT state, check whether the offending surface is a
non-first sub-strip.

Verify with `cargo run -p mercs2_probe --bin mesh_probe -- 0x<hash>` — it dumps the full per-group
PRMT material list and the post-fix draw count / distinct diffuse names.

**Source.** the `mesh_probe` dump above ·
[`valid_model_structure_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/valid_model_structure_map.md) §2 (the `PRMT` record)

---

## Trap 7 — Your reskin makes the game hang on the loading screen (not crash — hang)

**The symptom.** You replaced a texture's `BODY` in place, or shipped it in a block whose ASET row still
names finer rungs. The world load never finishes (a hang, with no faulting address), or the texture
faults at `0x750BD9`, comes out 1×1 or garbled, or samples black.

**Why.** **9,562 of 13,339** retail textures are **streamed**. The inline BODY is only a small
resident *tail* — a 1024² map can ship as a 32×32 stub — and the real mips live in *other blocks*
entirely (the finer c3-cell LOD blocks of the texture's own subtree; each carries a lone `BODY`
UCFX chunk = exactly one finer mip level, with no INFO/NAME).

So you cannot reskin by overwriting the donor's body in place. Which mips a rung's `BODY` holds comes
from the four masks in `INFO[26..34]`, and the reader copies them with a bare `memcpy`: a body that
disagrees with its mask faults or corrupts the texture. The body's size reaches no buffer sizing and
cannot stall the load ([`format_reference.md`](../format_reference.md) §4.3 lists each case).

What stalls the load is a rung. Rungs install coarsest first and one that arrives early is re-queued, so
every block an ASET row names must hold the asset exactly once; a row whose `_P001`–`_P003` words still
name base blocks that do not hold it is the hang (**M0001**; `aset_refcheck` finds it).

**The fix.** [`replace_texture`](manifest_format.md#replace_texture), which ships a **fully-resident**
container under the same hash: `INFO[26..32] = 0` (no finer rung holds a mip), the `_P000` mask at
offset 32 = `0xFFFF`, and `BODY` = the exact `linear_mip_chain_size`
(`mercs2_formats::texture::build_resident_texture`). The container is `{NAME, INFO, BODY}`: one
without its `NAME` chunk loads and never binds, so the model samples black (wad commit `4691fbf`).

Downscale sources to power-of-two, 1024² is the working default (2048² max). **Upscaling is not
supported** — the dimensions are baked into the container's INFO.

**Two adjacent traps in the same family:**
- **Your exported PNG comes out ~99% empty, not merely blurry.** A resident `TextureData` reports
  the texture's **full** width/height while `mip0` holds only the tail. Any decoder that trusts
  `width`/`height` and walks blocks off `mip0` fills a few rows and leaves the rest zeroed.
  Always resolve the finest level the bytes actually cover. Rule: `extract_texture` is for a fast
  preview only — anything a human will *see* or *export* must use `extract_texture_hires`.
  Check with `cargo run -p mercs2_probe --bin texcmp -- [0xMODEL]` (prints resident-vs-hires real
  dims per texture).
- **A texture's inline BODY has two shapes.** Streamed (body = the tail of the chain) *or*
  prefix/single-level (body simply starts at mip 0 — **all HUD/UI art is like this**: `HUD_HQ_AN`
  is 64×64 DXT5, `mips=1`, body exactly 4096 B). Decide by size: `body >= level_bytes(0)` ⇒ starts
  at mip 0. Assuming only the tail case makes every `HUD_*` texture decode to nothing.

**Bonus trap: shared textures.** `pmc_hum_chris_ub` is used by **both** `pmc_hum_chris` and
`pmc_hum_mattias_v2` — reskinning it silently changes Mattias's Vacation outfit. Likewise
`al_veh_tank_m1a1_dm` is used by the **m1a2** model. Check what else uses a texture before you
touch it: `mercs2_probe --bin tex_users -- <texture>`.

**Source.** [`docs/format_reference.md`](../format_reference.md) §4.3 ·
[`crates/mercs2_formats/src/texsize.rs`](../../crates/mercs2_formats/src/texsize.rs) (the retail counts) ·
[`world_streaming_spec.md`](../modernization/world_streaming_spec.md) (the finer mips)

---

## Trap 8 — You edited a block and now the heap is corrupt (the `packed_field` bug)

**The symptom.** Anything. Heap corruption is a shapeshifter: random crashes far from the edit,
a world-load livelock, garbage in unrelated systems.

**Why.** Every WAD block carries an **INDX page count** (`packed_field`). The engine sizes its
decompression destination buffer as **`page_count << 15`** — a u24 page count × 32 KB — in
`FUN_00875b00`, and then issues an async read into it. The gate only checks free-list capacity;
it does **not** check that the read fits.

So if `packed_field` is stale, too small, or byte-swapped:
- **Under-claimed** → the read span exceeds the allocation → `STATUS_BUFFER_TOO_SMALL`
  (`0xC0000023`) → the node's read never completes → **livelock**. (The page record's status nibble
  has no "ready" value: 1 queued, 2 reading, 3 read, and 4 is the cancel that `0x875620` writes over a
  dropped rung's finer blocks.)
- **Hardcoded to 1** → a 32 KB buffer for any block → every block over 32 KB **overruns the heap**.
  This was a real, shipped library bug: `PatchBlock::new` left `packed_field = 1` while every
  *binary* recomputed it. The wardrobe's `scripts_vz` block is **49 pages** — it would have been
  dead on arrival.
- **Over-claimed** (an unswapped Xbox-BE u16: `0x0003` read as `0x0300`) → the engine streams
  24 MB for a 66 KB block → source over-read → same livelock.

**The fix.** The page count must be recomputed from the **decompressed** size, and the high byte kept:

```
packed_field = (tier << 24) | ceil(decompressed_size / 0x8000)
```

`tier` is the block's LOD rung `N` (`_P00N`), and the engine uses it as the block's eviction class
([`reverse_engineer/render_core_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_core_code_map.md)
§8). A block re-emitted from an existing one copies the source
block's tier (`PatchBlock::from_decompressed(.., Some(source_packed_field))`); a new block that is an
asset's `_P000` is tier 0. Writing tier 0 on a finer rung makes it unevictable by coarse requests.

Route block edits through a tool that does this: `wad_builder replace-block` sets it **exactly**
from the decompressed size; `wad_builder merge-blocks` **bumps it up** if the source undersized it.
`filter-keep` / `drop-blocks` copy blocks verbatim and never re-examine page counts (safe — they
only remove blocks). Use `PatchBlock::from_decompressed(...)` in library code, never
`PatchBlock::new`.

**Source.** `FUN_00875760` (the page count), `FUN_00875B00` (the allocation and read), `FUN_008739E0` ·
[`render_core_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_core_code_map.md) §8 ·
[`docs/cli/wad_builder.md`](../cli/wad_builder.md)

---

## Trap 9 — You changed one byte and the container is now invalid (CSUM)

**The symptom.** Depends on the consumer; do not rely on getting a message.

**Why.** Every UCFX container ends with a `CSUM` trailer: **CRC-32/JAMCRC** (init `0`, poly
`0xEDB88320`, no final XOR) — in this repo `crc32_mercs2`:

```python
crc32_mercs2(data) == (zlib.crc32(data, 0xFFFFFFFF) ^ 0xFFFFFFFF) & 0xFFFFFFFF
```

Verified across **53,765 chunks at 100% match**. Any byte edit requires a recompute.

**A caveat you should know about:** whether the engine *enforces* CSUM at runtime is still an open
question in the corpus (Mercs1's source had no such check, so it may be build-only). The project's
standing rule is **emit a correct JAMCRC anyway** — never rely on the engine not checking.

**The span** is everything **before** the trailing `CSUM` tag, the tag excluded: all 7,932 containers of
retail blocks 29, 3121, 3183, 3185 and 3565 match that way and none matches with the tag included. Don't
hand-roll it: every `wad_builder` write path recomputes and re-verifies
CSUMs against its own output before touching disk, and `wad_builder identity-test --block <bin>`
is the oracle — it proves the parse/serialize/CSUM model reproduces a real block byte-for-byte
*before* you edit anything.

**Source.** [`docs/format_reference.md`](../format_reference.md) §4.0 · [`docs/modding_deep_dive.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/modding_deep_dive.md) ·
[`docs/cli/wad_builder.md`](../cli/wad_builder.md) ·
[`docs/ui/shell_menu_lua_anatomy.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/ui/shell_menu_lua_anatomy.md)

---

## Trap 10 — You authored a clean UCFX model from scratch and the engine rejects it

**The symptom.** Crash at **`0x004CC064`** (`FUN_004cc030` pool pop → NULL). Or, for skinned
models, `0x00858DB8` in `Mtrl_Parse`.

**Why.** **The engine rejects hand-authored UCFX model containers.** This was proven the hard way:
overriding the Phoenix car (a vehicle slot) *and* the hqsuites building (a static slot) with a
from-scratch container both crashed at `0x004CC064`. Even grafting a *known-good* material (Phoenix
mat0 — valid shader, valid textures, CSUM fixed) onto from-scratch geometry **still crashed**. So it
is not the texture hash and not the material content — it is the whole hand-authored container
(decl / shader / geometry binding). **Pure from-scratch has never rendered.**

**The fix — CONFORM, don't author.** Inject your novel geometry into a **real template container**
the engine already accepts. Preserve the donor's decl, material binding, shader, chunk layout and
HIER; swap only geometry (STRM/IBUF/PRMG/PRMT) + texture hashes, and recompute bounds + CSUM. Your
appearance stays 100% novel; only the scaffolding is inherited.

- A `.glb` in a Shipment → [`add_model`](manifest_format.md#add_model) (`donor:` names the template)
- Rigid single mesh → `inject_static <template.ucfx> <mesh.blob> <out.ucfx> --name-hash 0xHASH`
- Multi-part vehicle → `inject_parts <template.ucfx> <out.ucfx> --name-hash 0xH --part <mesh>:<group>:<node>:<mtrl_idx>[:spin] ...`

**A census invariant that saves you time:** every vehicle **and** every building carries the full
destruction + physics suite (`SEGM/SWIT/STAT/STAM/CHDR/CEXE/PHY2`). There is **no "simple
non-destructible" template**. Conforming preserves all of it, which is exactly why conforming is safe.

**Related shader trap (the material's shader key).** The first word of a material's 104-byte
preamble is **not** a shader. That word is `0x406b230e` in the skinned template and `0x0A164785` in
the static one; `Mtrl_Parse` stores it and looks nothing up with it. The pixel shader is the word
**after the texture hashes**: `pandemic_hash_m2` of a registered logical name. Examples:
`0xCAEFE1FE` = `PgDiffSpecNormFP` (static template), `0x322FCD56` = `PgDiffSpecReflNormAmbOccRimFP`
(skinned template, material flag `0x98`; the static template uses `0x80`).

`0x00858DB8` happens when that key was never registered. The key may be made up, or `tex_count` may
disagree with the hashes written, so a hash or a float lands in the key slot. The lookup then misses
and `Mtrl_Parse` reads `+8` of a null entry. See
[shader_store_format.md](../shader_store_format.md) §6–7.

**Related destructible trap.** Most buildings and all vehicles are destructibles — a `SWIT` node
swap where each mesh group carries **twin/multi PRMT records** (a state/LOD pair). A converter that
**collapses PRMT to one record** makes the state machine read off the end → AV into `CSUM` at
`0x00478E43` **at model instantiation**. A breakable supply crate re-packed to one mesh and one PRMT
record loaded and spawned, then crashed **when hit** at `0x00478F2A`: the state machine swaps in the
pieces then. Keep the donor's PRMT record count
([`gltf_to_ucfx_model.py`](../../scripts/mesh-pipeline/gltf_to_ucfx_model.py) does). `wad_simulator` does **not** catch this — it only shows up in-game.

**Source.** [`docs/reverse_engineer/valid_model_structure_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/valid_model_structure_map.md) ·
[`docs/shader_store_format.md`](../shader_store_format.md) ·
[`loadprobe`'s known crashes](../../crates/loadprobe/src/phases.rs)

---

## Trap 11 — Your model has a group with a zero-size vertex buffer

**The symptom.** AV at **`0x0085C8D0`** (null surface).

**Why.** The engine **binds every drawing group's vertex buffer even when its draw-count is 0**.
A zero-size buffer is a null surface. So "just empty the buffers" is not a way to hide a group.

**The fix.** Hide a group by **collapsing its vertex positions to the origin** (degenerate
triangles) and zeroing its PRMT draw-counts. Never resize the buffers to zero.
`wad_builder unwrap-mesh --block <bin> --out <bin> [--drop-slots]` exists specifically to fix the
zero-size vertex-buffer crash on static-`MESH` sub-meshes inside a skinned character.

**Source.** [`docs/cli/wad_builder.md`](../cli/wad_builder.md) ·
[`crates/wad_builder/README.md`](../../crates/wad_builder/README.md) ·
[`d3d_resource_pool.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/d3d_resource_pool.md)
§2 (`0x85C8D0` is the v1.0 vertex-buffer tracker reached with a NULL buffer)

---

## Trap 12 — Your character skin hangs the wardrobe preview (a count field, not a crash)

**The symptom.** Textures resident, model loads, and then the wardrobe preview **hangs** in
`FUN_005A0B60`.

**Why.** `0x5A0B60` is a hash lookup over a fixed table of 1,024 slots (`and eax,0x3FF`; keys at
`+0x2000`). The probe ends only on the key or on a **zero** key, so when all 1,024 slots are used, a
lookup of a key that is not there never returns. What fills the table is not established; every
resource a screen has loaded at once counts, so a smaller resident set is the first thing to try.

A related fault is a count field the converter got wrong: the `MTRL` `u16` texture-count at on-wire offset **106**,
transposed by a blanket u32 swap. `Mtrl_Parse FUN_00858790` reads it as a u16 and writes `count`
12-byte `{hash, 0xF011157A, 0}` records into a **fixed 10-slot array** at `material + 0xac` — so a
valid count (≤10) becoming `0x0400` overruns into the pool arena → AV `0x0084DD5B`. Fix with
`wad_builder fix-model-mtrl --block <bin> --out <bin>`.

MTRL on-wire layout, for reference:
`[u32/f32 × 26 = 104B][u16 flags @104][u16 count @106][u32 hash × count @108][u32 × 2 tail]`

**Source.** `0x5A0B60`–`0x5A0BB1` (v1.0) · [`docs/streaming_livelock_analysis.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/streaming_livelock_analysis.md) §1 ·
[`docs/reverse_engineer/asset_formats_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/asset_formats_code_map.md) §4.1

---

## Trap 13 — The tank is in the WAD, it validates, and the game hands you Fiona's stock car

**The symptom.** Your patch WAD builds. `wad_simulator` says clean. The model is definitely in
there. In-game, nothing you did shows up — you get the stock content.

**Why.** **A patch WAD's BLOCK SET is the contract, not its block count.** A vehicle swap is never
just the model. The custom tank at Fiona's spawn is **8 blocks**:

| block | what it does |
|---|---|
| `ch_veh_tank_ztz98_P000_Q3` | the conformed model container (`inject_parts` output) |
| `inject_<hash>` × 6 | the six skins |
| `scripts_vz_P000_Q3` | the `wifpmcgarage` bytecode redirect — makes the garage spawn `ZTZ98` instead of `_ksFionaCar = "Phoenix (Racing)"` |

Drop `scripts_vz` and the model is still in the WAD, still correct, still validates — and the game
hands you Fiona's stock car, **because nothing ever asks for the tank**. The spawn redirect and the
model are two independent halves of one feature.

**The fix.** Declare both halves in one Shipment (the model or placement, and the `patch_lua` or
`add_shop_item` that asks for it), so they build and install together. When comparing WADs, **diff the
block PATHS**, never just the count — a dropped script block and an added texture both land on
"8 blocks":

```bash
wad_builder list-blocks --patch-wad <new>.wad     # compare paths against the last good WAD
```

---

## Trap 14 — Mods fight each other and produce a chimera

**The symptom.** Two mods installed. You get mod A's model wearing mod B's textures. Neither mod is
"wrong".

**Why.** Naive per-hash last-wins resolution splits a mod apart. A real mod is a **set** of blocks
(see Trap 13) and it only means anything as a whole.

**The fix.** Ship Shipments. `qm` gives every claim a class and refuses two Shipments that claim one
target in a class that cannot be shared (**M0207**) before anything is built
([Composition](manifest_format.md#composition)).

---

## Trap 15 — Wardrobe / skins: it is pure Lua, and only *named* models work

**The symptom.** You put a beautiful new skin in the WAD and it never appears in the PMC wardrobe.
Or: two skin mods are installed and only one of them exists.

**Why.**
- The wardrobe list is a **global Lua table**, `_tOutfits` (`wifpmcinterior.lua:155` — declared
  without `local`), and `GetAvailableCostumes` is a global function (line 1518). Nothing about
  outfits lives in a binary format. If you don't add an entry, the game never asks for your model.
- `Player.SetOutfit` takes a **name string**, which it runs through `pandemic_hash_m2` → ASET. So
  **only named models work.** A perfectly good, well-rigged, unnamed model is *unusable* as a
  wardrobe skin.
- Two mods each shipping their own compiled `scripts_vz` block **silently annihilate each other**
  (per-hash last-wins: one whole block replaces the other).

- An appended row is not enough. The wardrobe saves row `i` as costume byte `i - 1`, and the join
  restores the byte through the player script's own map (`mrxplayer.lua:20`, a `local`), whose entry
  `k` is the model of row `k + 1`. Retail Mattias has 5 rows and an 11-model map, so a sixth row
  appended by hand restores as `gr_hum_starter_1` on the next load.

**The fix.** Declare the outfit with `add_outfit` and let `qm link` generate the wardrobe lists,
the character map, the always-listed rule and the saved outfit name for the whole installed set
([`docs/modding/manifest_format.md`](manifest_format.md), "Outfits are generated by the link"). A `patch_lua` that
appends its own `_tOutfits` row is refused once the set has outfits.

When compiling Lua for the game by hand, use the game's Lua dialect: **Lua 5.1 with `lua_Number = float` and 32-bit
`size_t`** (header `1b4c7561 51 00 01 04 04 04 04 00`) — `tools/lua51-mercs2/luac.exe`, or the
`mercs2_luac` crate (verified byte-for-byte identical output).

**What counts as a wearable skin:** a model **rigged to the heroes' skeleton** — that is what makes
hero animations play on it. Detect it by comparing HIER bone-hash sets against the heroes
(`parse_hier`), not by guessing names. Retail heroes = **116 / 94 / 92 bones, 85 shared** — use the
*intersection*, or one hero's private extras become fake requirements. Retail has **127 models ≥50%
rig, 25 at 100%**.

For a scratch test of one script, `wad_builder build-skin --patch-wad <wad> [--script wifpmcinterior] --luac <new.luac> --out <wad>` swaps its bytecode.

**Source.** [`wifpmcinterior.lua`](../../crates/mercs2_script/corpus/mercs2-luacd/src/vz/wifpmcinterior.lua) ·
[`mrxplayer.lua`](../../crates/mercs2_script/corpus/mercs2-luacd/src/resident/mrxplayer.lua)

---

## Trap 16 — Bone names: you cannot brute-force them, and some "known" names are guesses

**The symptom.** You need to bind a part to a bone and you are trying to guess the bone's name.

**Why.** A bone is a **HIER node** (176 bytes; `+0` = `pandemic_hash_m2(name)`). The same node type
is used for deform bones, hardpoints, attach points and destruction pieces — there is no separate
ragdoll/Havok skeleton. The name is a one-way 32-bit hash, so a match alone names nothing.

**The fix — the census already exists. Don't re-derive it.** [`docs/data/bone_census.csv`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/data/bone_census.csv)
has **10,199 distinct HIER node hashes**, 5,014 of them with a name and its source. Report: [`docs/reverse_engineer/bone_census.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/bone_census.md).

```bash
cargo run -p mercs2_probe -- bone-census [names.txt] [--csv <path>] [--wads a.wad,b.wad]
cargo run -p mercs2_probe -- hier --model 0xHASH [candidates.txt] [--csv <path>]
```

The confirmed grammar:

| pattern | meaning |
|---|---|
| `Bone_<Part>` | biped deform bone |
| `bone_<feature>_<side>` | face |
| `bone_attach_<part><side>` | attach point |
| `hp_<name>` | hardpoint |
| `bone_<part>_<axis>` | vehicle |
| `pristine` / `ruin` | destruction roots |

**Two corrections you need:**
- Most **static props have a two-root HIER**: `pristine` (`0x86DE6639`) + `ruin` (`0xB5D7712F`).
  "Root node hash = m2(model name)" is only true for rigged/destructible models.
- The destroyer `hp_seat_*` leaves and `bone_propeller_roll` / `bone_rudder_yaw` have **no second
  witness anywhere** — they are hash-only guesses. The *families* are real; the leaf words are not.
  **Do not cite them as fact.**

**Source.** [`docs/reverse_engineer/bone_census.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/bone_census.md) ·
[`docs/data/bone_census.csv`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/data/bone_census.csv)

---

## Trap 17 — You re-rigged your geometry onto the donor's nodes instead of the other way round

**The symptom.** The turret sits off the hull; parts land on wrong origins.

**Why.** Sliding your geometry sideways to meet the donor's node ring displaces it. Also: fitting
X/Z to the donor's **AABB centre** is wrong — the AABB centre is *not* the centreline. One
protruding fitting skews it.

**The fix.** **Move the NODES to your model, not your model to the nodes.**
`inject_parts --node-at <node>:<x>,<y>,<z>` rewrites a HIER node's local matrix (the subtree
follows). Fit X/Z to the donor's **ORIGIN**.

And do not waste time on f16 vertex precision: between 2 m and 4 m from the origin an f16 step is
1.95 mm, so a coordinate is off by at most 0.98 mm. It is not your problem.

**Source.** [`docs/cli/inject_parts.md`](../cli/inject_parts.md)

---

## Trap 18 — You added an asset to vz's resident block and Play never reaches the world

**The symptom.** Play from the menu sits on the loading spinner forever. The shell exits, no level
Lua ever runs (`MrxSoundBootstrap.Init` never prints), the game keeps drawing, nothing crashes.

**Why.** The FFCS header's CSUM row `meta` (file offset `0x2C`) sizes the engine's block-entry install
ring, and the ring only ever grows to the largest `meta` of the WADs mounted. Retail vz.wad's is
7018 — exactly its resident block's entry count. A patch WAD whose resident holds one entry more
(any type: a chatter set, a texture, a 268-byte animation) and whose own `meta` is not raised is
retried every frame and never installed, so the level's scripts never exist
([`docs/format_reference.md`](../format_reference.md), CSUM row).

**The fix.** Write `meta` = the largest entry count of any block in the WAD. `mercs2_formats`'
`build_patch_wad_multi` does this itself (`patch_wad::csum_meta_for`); `wad_simulator` reports any
block the mounted stack's ring cannot hold (`NEVER INSTALLED`).

**The related trap.** Re-emitting a base block whole (qm does, for every Lua link into vz's resident)
must ship the blocks its rows name as LOD rungs too, or the writer drops those rungs and the assets
render at their coarsest tier — the PMC courtyard paving smears.

---

## The tools (these exist — use them, don't reinvent them)

All under `tools/wad_simulator` (a Rust cargo workspace). Run with `cargo run -p <crate> [--bin <b>] -- <args>`.

### Inspect / browse

```bash
# The native asset workshop — engine-rendered browser for every model and texture in the WAD.
# Same renderer mercs2_game boots, so materials/skinning/lighting are the faithful path.
cargo run -p mercs2_workshop
cargo run -p mercs2_workshop -- --overlay my-mod.wad          # stack a patch WAD on top (repeatable)
cargo run -p mercs2_workshop -- --check                       # headless: load every model end-to-end
cargo run -p mercs2_workshop -- --import-check my_mesh.glb    # will this foreign mesh parse?
cargo run -p mercs2_workshop -- --hash pmc_hum_mattias_v2     # m2-hash a name
cargo run -p mercs2_workshop -- --tex-png <name|0xHASH> out.png
```

⚠️ **Workshop overlay gotcha:** the texture modes (`--tex-check`, `--tex-png`, `--tex-png-block`,
`--tex-scan`, `--tex-scan-blocks`) open the **base WAD only** and ignore `--overlay` entirely. To
inspect a texture that lives in a patch WAD, pass that patch as `--wad`, not `--overlay`.

```bash
# Probes
cargo run -p mercs2_probe -- wad-list                        # blocks
cargo run -p mercs2_probe -- hier --model 0xHASH             # bone tree, names resolved
cargo run -p mercs2_probe -- bone-census --csv out.csv
cargo run -p mercs2_probe -- extract --model 0xHASH out.bin
cargo run -p mercs2_probe -- dump-block <index> out.bin
cargo run -p mercs2_probe --bin mesh_probe -- 0xHASH         # per-group PRMT material lists (Trap 6)
cargo run -p mercs2_probe --bin texcmp -- 0xMODEL            # resident-vs-hires real dims (Trap 7)
```

⚠️ **Probe gotcha:** `mercs2_probe block-grep` greps block **PATH NAMES** only — never contents. It
will confidently tell you "0 matches" for a string that is definitely in the data. The content-side
counterpart is `cargo run -p mercs2_probe --bin block_content_grep -- <needle> [--swap]`.

### Build a model container by hand (conform — see Trap 10)

A `.glb` needs none of this: `add_model` conforms it. These make a container for a multi-part vehicle,
or one to take apart.

```bash
# Rigid single mesh into a static/vehicle template
inject_static barrel_template.ucfx my_crate.blob crate_out.ucfx --name-hash 0xDEADBEEF

# Multi-part vehicle: each part gets its own PRMG group, HIER node and material
inject_parts tank_template.ucfx out.ucfx --name-hash 0xH \
    --part hull.blob:0:12:3 --part turret.blob:1:14:5:spin \
    --node-at 14:0,1.8,0.4 \
    --set-tex 3:2:0xE1F66E9B \
    --replace-mtrl 7:3:0xAABBCCDD

# Silence a finer LOD rung so it can't out-draw your resident mesh (Trap 5)
lod_neuter uh1_P001.ucfx uh1_P001_muted.ucfx --name-hash 0x1A2B3C4D
block_neuter <block.bin> <out.bin>          # for SUB-ENTRY rungs with no ASET row
```

(`inject_static`, `inject_parts`, `lod_neuter`, `block_neuter` are bins of the `mercs2_formats`
crate: `cargo run -p mercs2_formats --bin inject_parts -- ...`.)

### Package it as a Shipment

A mod is a Shipment: a `manifest.yaml` and a `src/` folder that `qm` checks and builds into a patch WAD.
[`manifest_format.md`](manifest_format.md) is the reference; `qm kinds` lists every kind.

| you have | kind | it needs |
|---|---|---|
| a `.glb` / `.gltf` of a prop or vehicle body | [`add_model`](manifest_format.md#add_model) | `name`, `model`, `donor`; `textures:` (PNG) for its own skin; `extras.pixel_shader` in the glTF (below). Rigid: one donor draw group (`group:`). `retarget:` takes the skinned path |
| a `.glb` of a character | [`add_outfit`](manifest_format.md#outfits-are-generated-by-the-link) | `name`, `slug`, `display`, `wearer`; `retarget:` for a rigged mesh |
| a finished container of any type (`.ucfx`) | [`level_asset`](manifest_format.md#level_asset) | `level` (`vz` for the main campaign), `type`, `name`, and `rungs` (each a `block` and a `file`, `_P000` first). `level: vz` only **adds**: a name and type `vz.wad` holds is refused |
| a replacement for a texture the game ships | [`replace_texture`](manifest_format.md#replace_texture) | `target`, `image` (PNG, the target's own dimensions) |
| something that should stand in the world | [`add_placement`](manifest_format.md#add_placement-and-add_layer) | `layer`, `entity` (key, model, position, yaw) |
| something for sale | [`add_shop_item`](manifest_format.md#add_shop_item) | `id`, `name`, `icon`, `shops`, a behaviour |

A new crate and one placed in the world:

```yaml
# my-crate/manifest.yaml
format: 2
shipment: { name: my-crate, version: 1.0.0, target: retail, authors: [me], description: A crate. }
contributions:
  - kind: add_model
    name: my_crate
    model: src/crate.glb
    donor: global_barrela
    textures:                    # a map left out keeps the donor's: the barrel's dents on your crate
      diffuse: src/crate_dm.png
      specular: src/crate_sm.png
      normal: src/crate_nm.png
  - kind: add_placement
    layer: vz_state_pmccon004
    entity: src/crate.yaml
```

```yaml
# my-crate/src/crate.yaml
- key: "0x0F00A001"
  model: my_crate
  pos: [1240.5, 12.0, -880.25]
```

The barrel's material has a diffuse, a specular and a normal map, and retail draws that set with fifteen
pixel shaders, so the model says which one it wants (else `qm build` stops with M0235). In
`src/crate.glb`, the glTF's `materials` carry it as `extras`:

```json
"materials": [{ "extras": { "pixel_shader": "PgDiffSpecNormFP" } }]
```

[`manifest_format.md`](manifest_format.md#which-pixel-shader-and-how-to-declare-it) says which donors need
it, how to find the name and how to put `extras` in a `.glb`.

```bash
qm lint  my-crate                     # no game needed; the shader is checked by the build
qm build my-crate                     # -> my-crate/_build/my-crate.wad
qm link  my-crate other-mod --out set # several Shipments: one set of linked blocks
```

`crates/mercs2_quartermaster/tests/cli_retail.rs` (`the_field_guide_example_builds`) lints and builds this
example. A build recomputes the page counts, CSUMs and ASET rows (Traps 1, 8, 9) and checks the WAD before
writing it. **Nothing is ever injected into `vz.wad` itself.**

### `smuggler`: a scratch patch WAD

[`smuggler`](../cli/smuggler.md) makes a test WAD out of one container, with no Shipment, to load in the
Workshop or the game while working on the container itself:

```bash
# Override an existing model by hash
smuggler --source-wad vz.wad --block-index 3565 \
  --inject-container custom.ucfx --output scratch/tank.wad

# --exact-block is the ONLY way to reach a vehicle's finer LOD rungs
smuggler --source-wad vz.wad --exact-block --block-index 5335 \
  --inject-container ct_P001.ucfx --output scratch/ztz98_p001.wad

# An asset that overrides nothing, with its own ASET row (19 = model, 27 = texture, 35 = script)
smuggler --source-wad vz.wad --extra-only \
  --inject-extra "0xDEADBEEF:19:model.bin" --output scratch/new_model.wad
```

### Edit blocks and whole WADs

```bash
wad_builder identity-test  --block scripts_vz.bin                        # ORACLE: run this first
wad_builder list-blocks    --patch-wad vz-patch.wad                      # paths + packed_field + ASET
wad_builder dump-block     --patch-wad vz-patch.wad --path scripts_vz --out scripts_vz.bin
wad_builder replace-block  --patch-wad vz-patch.wad --path scripts_vz --data new.bin --out out.wad
wad_builder merge-blocks   --patch-wad target.wad --from part.wad --block pmc_hum_sarah --out merged.wad
wad_builder fix-model-mtrl --block model.bin --out model.fixed.bin       # Trap 12
wad_builder set-tex-specular --block gun_sm.bin --out gun_sm.spec.bin    # Trap 3
wad_builder repoint-tex    --block model.bin --remap 0xOLD:0xNEW --out model.rp.bin
wad_builder build-skin     --patch-wad w.wad --luac interior.luac --out w.new.wad   # Trap 15
```

`--path` / `--keep` / `--drop` / `--block` are **case-insensitive substrings** and can match more
than one block. A too-broad substring silently sweeps in neighbours (`--drop tex` drops every path
containing "tex").

### Also available

- **`mercs2-modkit`** — a Tauri/Vue GUI (separate repo) that installs Shipments and deploys and undoes
  the built WADs.

---

## The verification loop (do this, don't eyeball it)

```bash
# 1. Offline: does it violate anything the simulator can see?
wad_simulator --wad my-crate/_build/my-crate.wad --base-wad vz.wad --skip-audio
#    → last line `VERDICT: PASS — no fatal findings (install ring, ASET, consumption)`, exit 0

# 2. Confirm the artifact you tested is the artifact you shipped — BY HASH, not size/mtime.
sha256sum my-crate/_build/my-crate.wad

# 3. Boot, then score the log with loadprobe — never by eye.
#    (0x874E7D is a hard-close, not a crash; loadprobe knows this and you don't.)
loadprobe pmc_blackbox.log
```

Three standing rules:
1. **`wad_simulator` clean ≠ correct.** It is ASET/consumption-level. It does **not** catch the
   collapsed-PRMT destructible crash, and it does **not** catch the multi-material draw-group bug.
   Those only show up in-game.
2. **Verify by DECODING THE SHIPPED CONTAINER** — strip → triangles, winding vs vertex normals,
   index range, AREA count. Every wrong theory in this corpus died the moment the container was
   actually read back.
3. **Get close.** A distant screenshot is not evidence (Trap 5).

**Source.** [`docs/cli/wad_simulator.md`](../cli/wad_simulator.md) · [`docs/cli/loadprobe.md`](../cli/loadprobe.md)

---

## Known-crash quick reference

| Address / status | Meaning | Trap |
|---|---|---|
| `0x00855691` | NULL shader slot at draw time — you grew the MTRL record count | 2 |
| `0x00858DB8` | `Mtrl_Parse` pixel-shader key not registered — made-up key, or `tex_count` disagrees with the hashes | 10 |
| `0x0084DD5B` | MTRL texture-count overrun of the fixed 10-slot array | 12 |
| `0x004CC064` | Engine rejected a hand-authored (from-scratch) UCFX container | 10 |
| `0x00478E43`, `0x00478F2A` (on hit) | PRMT records collapsed to one on a destructible → state machine reads off the end | 10 |
| `0x004719C0` | A resident container with no `HIER` (sourced from a finer rung) | 5 |
| `0x00750BD9` | A texture rung whose mask names mips and whose `BODY` is empty | 7 |
| `0x0085C8D0` | Zero-size vertex buffer (a group whose buffers you emptied), or a failed `CreateVertexBuffer` | 11 |
| `STATUS_BUFFER_TOO_SMALL` (`0xC0000023`) → **livelock/hang** | `packed_field` page count wrong | 8 |
| **Hang** (no fault) in `FUN_005A0B60` | A fixed 1024-slot hash table with no empty slot | 12 |
| `0x874E7D` | **Not a crash** — a hard-close / force-quit | — |

---

## Adjacent knobs (not traps, but you will ask)

- **`data/cdbsizes.ini`** presizes the engine's ECS component pools. It is a presize, not a cap: a full
  pool grows by a page. A copy and its reading are at
  [`docs/game_config/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/game_config/README.md).
- **`ViewDistance` is the camera far plane.** `FUN_007140B0` copies the camera's near, far and fov into
  the view block and, when far is the sentinel 2400.0 (`[0xBEAEF8]`), replaces it with
  `ViewDistance · 0.01 · 2000 + 400` metres (`[0xB97EEC]`, `[0xD2D8BC]`, `[0xBA874C]`): 2400 m at the
  stock 100. `FUN_004665E0` stores it in the per-view record (`+0x54`) and the projection builder
  `0x858F3C` builds the matrix from it (`0x85901F` loads it, `0x85921D`–`0x859239` forms `f / (f − n)`).
  It moves no residency: objects wake and sleep by their own `HibernationControl`
  ([`render_distance_and_density_levers.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_distance_and_density_levers.md)).

---

## What this guide deliberately does not claim

- **Whether CSUM is enforced at runtime** is still an open question in the corpus (Trap 9). Emit a
  correct one regardless.
- **Skinned import beyond characters.** `retarget:` maps a humanoid rig onto a hero's
  ([the skinned path](manifest_format.md#retarget--the-skinned-path-add_model-add_outfit)); an arbitrary
  skinned prop or vehicle takes the rigid conform path. A skin whose weights name more than 48 bones is
  split across donor draw groups; [`single_group:`](manifest_format.md#single_group-add_outfit) packs it
  into one instead, at the price of one baked diffuse atlas. Either way **BLENDINDICES are per-group
  palette-relative**: they index the concatenation of the group's `INFO(56)` bone ranges, not the global
  HIER (`FUN_00479D90` uploads each range's matrices in turn).
- **Texture upscaling is unsupported** — dimensions are baked into the container INFO.
- **Placing entities in `layers_static`.** `add_placement` takes one named layer; a block path such as
  `layers_static` is a build error.
- **16 of the 3,007 retail models have no name** in any of the committed name files
  (`crates/mercs2_workshop/data/*names*.json` and `aset_names.tsv` against the `model` rows of
  [`aset_export.csv`](../data/aset_export.csv)). Address those by hash.
