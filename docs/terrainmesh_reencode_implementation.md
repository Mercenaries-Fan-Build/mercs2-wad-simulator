---
status: current
evidence: proven
verified_on: 2026-07-21
witness: "Re-measured end-to-end against retail bytes. Fixture provenance: `terrain_provenance` resolves 0xCA67E07B/0xD0E2F48D/0x81348F94 through ASET to blocks 756/757/758 (`blocks\\vz\\c30010..12_P000_Q3.block`) in BOTH game-files/vz.wad and game-files/xbox-vz.wad and matches all six `output/_scratch/terrain_A/*_{be,pc}.bin` fixtures byte-for-byte (common_prefix == full length). Claims re-derived with `cargo run --release -p ucfx_byteswap --bin terrain_audit -- output/_scratch/terrain_A`, which re-runs the CURRENT converter over the BE fixtures. Confirmed exactly: sizes 1248592→1419036 / 974880→1110508 / 911644→1021982; dao=6640 ndesc=331; stride rule 78/78; POSITION per-u16-swap 53142/53142; FLOAT16_2 10430/10430; chunkdiff info byte-eq 1→78, data size-eq 1→78, decl 78/78, POFF 48/48, INFO 129 size-eq / 48 byte-eq, MTRL first-diff 236→568, info 87.8% (1096/1248), INFO 87.7% (4947/5640); container +183034/+119990/+178040; NORMAL 11-11-10 mean 0.0463° max 0.1251° over 53142 pairs; byte-exact ≤1.22%; `--strict` on real BE block 756 exits 0; 400 terrainmesh entries in each WAD."
covers: [crates/mercs2_formats/src/be_to_le/convert.rs]
---

# Terrainmesh (mesh_A / `0x7C569307`) Xbox 360 → PC re-encode — implementation

The transform is `apply_terrainmesh_reencode` in
[`crates/mercs2_formats/src/be_to_le/convert.rs`](../crates/mercs2_formats/src/be_to_le/convert.rs). It
runs last in `convert_container`, after the generic body sweep, `apply_decl_translate` and
`apply_strm_vertex_fix`, for a big-endian terrainmesh (`TYPE_HASH_TERRAIN_MESH`, `0x7C569307`) or low-res
terrain tile (`TYPE_HASH_LOWRES_TERRAIN`, `0x1602815C`); for a model (`TYPE_HASH_MODEL`) it runs with the
terrain draw rebuild off.

PC retail terrainmesh is a **genuine re-encode** (+170 KB / +136 KB / +110 KB on the three worked
terrainmeshes, `0xCA67E07B`, `0xD0E2F48D` and `0x81348F94`), not a byte-swap. The pass rebuilds the container's data area chunk-by-chunk and reframes
every descriptor offset (PC bodies are contiguous, zero-gap, no alignment pad —
verified across the worked corpus, so a simple concatenation reproduces the shape).

## The DEC3N normal — pinned empirically

The bit split is per usage. TANGENT and BINORMAL are **10-10-10** (`D3DDECLTYPE_DEC3N` proper:
X=sx(bits[0:10])/511, Y=sx(bits[10:20])/511, Z=sx(bits[20:30])/511, top 2 bits = W, ignored); NORMAL is
11-11-10. Measured over the whole worked corpus (78 STRM groups, 63,572 packed→FLOAT16_4 pairs):

| decl usage | n | 11-11-10 mean / max | 10-10-10 mean / max |
|---|---|---|---|
| 3 = NORMAL  | 53,142 | **0.0463° / 0.1251°** | 105.10° / 180.0° |
| 6 = TANGENT | 10,430 | 93.19° / 179.46° | **0.0685° / 0.1545°** |

`dec3n_to_half4_le(u, ten_ten_ten)` selects 10-10-10 for `usage != 3`. A worked tangent (stride-32
vertex): `0x613ffb79` → (−0.264, −0.0039, −0.9648).
Reproduce: `cargo run --release -p ucfx_byteswap --bin terrain_audit --
output/_scratch/terrain_A` → "per-usage angular error, 11-11-10 vs 10-10-10".

The Xbox 4-byte packed NORMAL is **11-11-10 signed-normalized** (the Xbox
360 `D3DDECLTYPE_DEC3N` / "HEND3N" variant), read from the raw big-endian u32:

```
X = sign_extend(bits[0:11])  / 1023        (11-bit signed)
Y = sign_extend(bits[11:22]) / 1023        (11-bit signed)
Z = sign_extend(bits[22:32]) / 511         (10-bit signed)
W = 1.0
```

then the vector is normalized and each component re-encoded to IEEE-754 binary16.

**Evidence.** A per-axis brute force over `(start, width, divisor, sign)` on the
`(raw-Xbox-BE-u32 ↔ PC-FLOAT16_4)` NORMAL pairs of the three worked terrainmeshes (27,734 distinct)
found this layout with per-axis RMS ≈ 0.0005. Worked decodes (raw BE u32 → unit normal):

| Xbox u32 | decoded normal | PC normal (f16) |
|---|---|---|
| `0x001ff007` | (0.0068, 1.000, 0.002) | (0.0076, 1.000, 0.0004) |
| `0x055ff007` | (0.0068, 0.999, 0.041) | (0.0077, 0.999, 0.0421) |
| `0x1c5c4659` | (−0.413, 0.883, 0.221) | (−0.4131, 0.8833, 0.2216) |

The decode is **geometry-correct, not byte-exact**: PC's FLOAT16_4 normals were
quantized from the original high-precision source mesh, so they differ from this
lossy-Xbox decode by ≤1–2 half-float ULP. The exact half-float bytes are not invertible
from the lossy 4-byte Xbox value: 773 of the 63,572 pairs (1.22%) come out byte-exact.

Implemented in `dec3n_to_half4_le` + `f32_to_f16_bits` (round-to-nearest-even,
matches `f32 as f16`). Unit tests: `dec3n_decodes_known_normals`,
`dec3n_tangent_uses_10_10_10`, `f16_encode_roundtrip_matches_std`.

## Per-chunk transforms

| chunk | transform | result |
|---|---|---|
| `decl`, `POFF`, GEOM `INFO` (clean words) | unchanged (already byte-exact) | **byte-exact** |
| STRM `info` (12B) | rewrite stride field: `pc_stride = be_stride + 4×(#FLOAT16_4 in decl)` | **byte-exact** |
| STRM `data` — POSITION (FLOAT16_4 @0) | undo the generic u32-swap = swap each u16 half | **byte-exact** |
| STRM `data` — FLOAT16_2 | same u16-half undo | **byte-exact** |
| STRM `data` — D3DCOLOR/UBYTE4 | copy the generic-swapped bytes verbatim (the generic u32-reverse already equals PC component order) | **byte-exact** |
| STRM `data` — NORMAL/TANGENT (FLOAT16_4) | DEC3N 4B → 8B widen (above) | **geometry-correct** (~0.05°), not byte-exact |
| IBUF `data` + PRMT | `terrain_strips`: PC draws every 20-byte PRMT record as its own strip, `[start, start + prim_count + 2)`, with no restart ([`terrain_cell_format.md`](terrain_cell_format.md) §5.2). Each Xbox draw range is rebuilt on its own: a `0xFFFF` restart becomes degenerate triangles, padded so the next segment starts on an even position of the draw, and the record's start and prim count are rewritten. A range two records share is emitted once. | **geometry-correct**, not byte-exact |
| IBUF `info` (4B) | rewrite to the new index count | follows the strip |
| MTRL | per-record count-pair walker (fix transposed `[count][0]`→`[0][count]`) | **engine-correct**, not byte-exact (PC also shrinks) |

`rebuild_terrain_vertices` drives the vertex widening off the (already
PC-translated) `decl`: position prefix (8B) + each declared element, emitting the
wider PC stride. `convert_mtrl` walks the material records (stride `116 + count*4`, the
flags/count u16 pair at `record+104`) and swaps each field at its own width.

### Per-offset agreement (stride 20)

Over all 42,712 stride-20 vertices of the three assets the diff counts per byte offset are
`[0..11] = 0`, `[12]=37650 [13]=3275 [14]=14374 [15]=102 [16]=37668 [17]=3276`,
`[18]=[19]=0`. So POSITION (0–7), D3DCOLOR (8–11) and the normal's W-half (18–19)
are byte-exact, and every diff is in bytes 12–17. Overall STRM `data` byte agreement vs PC is
**87.18%** (1,035,723 / 1,188,000): 88.7% for the stride-20 class and 83.2% for the stride-32 class.
Reproduce: `terrain_audit` → "NEWCONV STRM data byte agreement vs PC".

## Agreement with PC, per chunk

No terrainmesh can match PC by whole-asset hash: the normals, the index stitch and the MTRL body are
each not reproducible from the Xbox data. Per chunk, on the three worked assets, measured 2026-07-21
(the IBUF and PRMT figures of that date are of a converter that wrote a triangle list;
`terrain_strips` has not been re-measured this way):

| tag | n | same size | byte-equal | byte agreement on same-size |
|---|---|---|---|---|
| `decl` | 78 | 78 | 78 | 100% |
| `POFF` | 48 | 48 | 48 | 100% |
| `info` (STRM 12B + IBUF 4B) | 156 | 156 | 78 | 87.8% (1096/1248) |
| `data` (STRM + IBUF) | 156 | 78 | 0 | STRM 87.18% (the rest is the lossy normal) |
| `MTRL` | 3 | 0 | 0 | first difference at 568 (`0xCA67E07B`), 0 (`0x81348F94`) |
| `INFO` (32/44B) | 129 | 129 | 48 | 87.7% (4947/5640) |

The bodies of all three PC containers, and of the Xbox ones, are contiguous: 0 gaps, 0 overlap, 0 tail
bytes. Both WADs hold exactly 400 entries of `type_hash == 0x7C569307` (`terrain_count`). Xbox base
block 756 converts with `ucfx_byteswap be_block_756.bin -o le_block_756.bin --strict`, exit 0.

## What is byte-exact vs geometry-correct vs unsolved

- **Byte-exact:** `decl`, `POFF`, STRM `info` (stride), and the POSITION /
  FLOAT16_2 / D3DCOLOR vertex elements of STRM `data`.
- **Geometry-correct (not byte-exact):**
  - **NORMAL/TANGENT** — DEC3N decode is direction-correct to 0.05°; PC's exact
    half-floats come from the lost source-mesh precision (not invertible).
  - **IBUF indices** — one strip per PRMT draw (`terrain_strips`), with the Xbox segments'
    triangles and winding. PC's own stitch and triangle order differ.

> **PC's index buffers, measured 2026-07-21.** PC is a strip, not a list: 41 of the 78 index buffers in the
> worked corpus have an index count **not divisible by 3** (e.g. 10,723 / 10,813 /
> 8,761), and ~70% of chunk-aligned triples are degenerate — impossible for a
> triangle list. But there is **no vertex re-index**: the set of index *values* used
> by PC equals the Xbox set in **78/78** buffers, and the vertex buffers themselves
> are in the same order (POSITION bytes match 1:1 for all 53,142 vertices). In
> **32/78** buffers the PC stream, with consecutive duplicates collapsed, is
> *literally* the Xbox strip's non-restart index sequence — e.g. `81348F94` IBUF#12:
> Xbox `0,1,2 |FFFF| 3,4,5,1 |FFFF| 6,7,8` → PC `0,1,2, 2,3,3, 3,4,5,1, 1,6,6, 7,8`.
> PC replaces the `0xFFFF` primitive-restart (unavailable on D3D9 PC) with repeated
> boundary indices. What is left to reverse is the **stitch/parity rule and the
> triangle ordering**, not a cache optimizer over re-numbered vertices.
> Reproduce: `terrain_audit` → "IBUF collapse-dupes seq match / index-value-SET match".
- **Engine-correct but not byte-exact:**
  - **MTRL** — the per-record count-pair transposition is fixed (records walk via
    stride `116 + count*4`); but PC additionally **drops sub-records / shrinks the
    body ~14.7 KB**, which is not reproducible from the Xbox data.

## Follow-ups / not done

- **PRMG/GEOM `INFO` (44B) count words** — the words that differ from PC are `{0,2,3,4,6,9,10}`.
  Words 4 and 10 are `[u16][u16]` pairs; words 0, 2, 3, 6, 9 are **geometry-recomputed counts** (e.g.
  the root INFO's word 6, 304 → 267) that follow PC's index re-encode.
- **PRMT** — 20-byte draw-call records; PC drops/merges records (shrinks ~5 KB). The converter
  keeps every record and rewrites its start and prim count.
- **Index re-strip to match PC byte-for-byte** — would require the PC mesh
  compiler's stitch and triangle order; out of scope.

## Reproduction

The fixtures are the retail entry bodies of the three assets, `<hash>_be.bin` and `<hash>_pc.bin`, in one
directory (`terrain_provenance` checks them against a WAD, byte for byte). `terrain_audit` also reads a
saved conversion, `<hash>_conv.bin`.

```
# every number above, from the fixtures and a fresh run of the converter over the BE ones
cargo run --release -p ucfx_byteswap --bin terrain_audit -- <fixture dir>

cargo run --release -p ucfx_byteswap --bin terrain_provenance -- <vz.wad> <fixture dir> _pc.bin CA67E07B D0E2F48D 81348F94
cargo run --release -p ucfx_byteswap --bin terrain_provenance -- <xbox-vz.wad> <fixture dir> _be.bin CA67E07B D0E2F48D 81348F94

# the converter's unit tests
cargo test -p mercs2_formats be_to_le
```
