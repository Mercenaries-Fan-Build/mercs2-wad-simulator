# Mesh & texture pipeline scripts

These convert a source asset (FBX / glTF / PNG) into the blobs `inject_static` and `inject_parts`
read, and into UCFX texture containers.

A mod does not normally need them. A `qm` Shipment takes a `.glb` / `.gltf` and PNG maps directly:
[`add_model`](../../docs/modding/manifest_format.md#add_model) decimates, conforms and packages the
mesh, and `replace_texture` / `textures:` build the texture containers. Use the scripts for an FBX
source, for a vehicle whose parts each need their own draw group and node, or to look at a container
by hand.

## Requirements

- **Python 3** with **numpy** (`pip install numpy`): every script except the two Blender ones.
- **Blender** (any recent 3.x/4.x): `fbx_preprocess.py` and `gltf_parts_preprocess.py`, which run
  *inside* Blender (`blender -b -P script.py -- …`) to use its importers and decimator.

## The scripts

| Script | Needs | Does |
|--------|-------|------|
| `fbx_preprocess.py` | Blender + numpy | FBX → universal mesh `.npz` (pos/nrm/uv/tris). Decimates to a triangle budget, unwelds to per-corner verts. |
| `gltf_parts_preprocess.py` | Blender | glTF → one `.mesh` **per material**, each decimated. For multi-part / multi-material models. |
| `npz_to_mesh.py` | numpy | `.npz` → the **`.mesh`** blob `inject_static` and `inject_parts` read. Sizes the model (`--target-height`, `--ground`). |
| `gltf_to_ucfx_model.py` | numpy | Conform a universal mesh `.npz` into a donor UCFX container. Args: `<donor_container> <model.npz> <out.bin>`. The Python analogue of `inject_static`. |
| `png_to_dds.py` | numpy | PNG/JPEG → uncompressed RGBA `.dds`, resized to a game-sane power-of-two. |
| `dds_to_ucfx_texture.py` | numpy | RGBA `.dds` → UCFX **texture container** (DXT1, fully resident). |
| `nm_to_ucfx_dxt5nm.py` | numpy | Normal map → UCFX texture container (DXT5nm, fully resident). |

Run any of them with no arguments (or `--help` where supported) to print its exact usage.

## From FBX to a container

```bash
# 1. FBX -> universal mesh (decimated to a triangle budget)
blender -b -P scripts/mesh-pipeline/fbx_preprocess.py -- model.fbx model.npz --tris 9000

# 2. universal mesh -> .mesh blob (sized, ground-aligned)
python scripts/mesh-pipeline/npz_to_mesh.py model.npz model.mesh --target-height 1.83 --ground

# 3. the shipped model whose container hosts it
smuggler --source-wad vz.wad --dump-container donor.ucfx --target-name <donor block path>

# 4. conform the mesh into the donor (one mesh: inject_static; a vehicle's parts: inject_parts)
inject_static donor.ucfx model.mesh model.ucfx --name-hash 0xHASH
```

A container authored without a donor is not an option: the engine rejects it
([field guide, Trap 10](../../docs/modding/field_guide.md#trap-10--you-authored-a-clean-ucfx-model-from-scratch-and-the-engine-rejects-it)).

Ship `model.ucfx` as a [`level_asset`](../../docs/modding/manifest_format.md#level_asset) row of a
Shipment (`type: model`), build it with `qm build`, and look at it with
`mercs2_workshop --overlay <patch.wad> --render <name>`.

## From PNG to a texture container

```bash
python scripts/mesh-pipeline/png_to_dds.py skin.png skin.dds
python scripts/mesh-pipeline/dds_to_ucfx_texture.py skin.dds my_skin skin_tex.bin
```

`skin_tex.bin` ships the same way, as a `level_asset` row of `type: texture`.

## Decimation

`fbx_preprocess.py` and `gltf_parts_preprocess.py` use Blender's decimate modifier (quadric
edge-collapse). A source already at a sane triangle count can skip Blender.
