# Havok Wavelet Skeletal-Animation Decode — Live-Capture Verification

**Status: SOLVED + NUMERICALLY VALIDATED (2026-07-01).**
Source of record: memory `wavelet-decode-solved-live-capture`.

The wavelet skeletal-animation decode was the long-standing blocker that made the
engine's `--animate` path explode into stretched-poly fans (formerly only ~25/64
rotations matched). It is now re-ported from the decomp and validated numerically
against a matched triple captured from the **running game**.

## Why it needed a live oracle

The Xbox sample/blend math is VMX128 and does not decompile cleanly, so the on-disk
decomp alone under-constrains the pipeline. A single output pose also under-constrains
it (many decoder bugs cancel at one frame). The fix was to capture the **intermediate
coefficient buffer** as well, splitting the pipeline into two independently-checkable
stages.

## Capture method (x32dbg on the live, unpacked process)

Break-pointed and dumped a matched `(raw clip bytes → coefficients → pose)` triple:

- `LtSampleWave` = `FUN_009f5e40` **entry** — raw quantized clip block + runtime state.
- `StRecomposeW` call site — breakpoint at **`0x9f6396`**, just after
  `call FUN_009fb870` — the intermediate coefficient buffer (`iVar5`) and the recomposed
  pose.

Capture is the 2.5673-second clip. Fixtures live at
[`tools/wad_simulator/crates/mercs2_formats/tests/fixtures/wavelet_capture_2p567s/`](../../crates/mercs2_formats/tests/fixtures/wavelet_capture_2p567s/)
(`meta.json` + `pose_out.hex`). `meta.json` records the runtime state (numPoses=78,
DOFcount=246, blockSize=8, …) and the `vz.wad` clip it is (0x16ADA7C0, found by its data
buffer's CRC-32).

## Validation

| Gate | Oracle | Result |
|------|--------|--------|
| `tests/anim_sample_retail.rs` `live_capture_pose_matches_bit_for_bit` | the live capture's pose | 600/600 words equal |
| `tests/anim_sample_retail.rs` (wavelet, interleaved, delta) | the exe's `sampleTracks` run in the notes emulator on the mid-mission capture's animations ([`wavelet_sample_gate.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/prop_behaviours/gates/wavelet_sample_gate.py)) | 199,440/199,440 words equal |

## The four decode bugs (all fixed in `mercs2_formats/src/anim.rs`)

1. **frame/frac split treated `framepos` as frame units — it is TIME in seconds.**
   `g = f32((time / duration) · (numPoses-1))`, frame = `g` truncated toward zero, clamped
   (unsigned) to `numPoses-2` with frac 1 (`FUN_009f0ee0`). (Ghidra mistyped the duration
   f32 as an int.)
2. **`wv_entropy_advance` used `bw·n`, not `bw·present`.** `present` = count of
   stream-read / non-fill codes only; using the full `n` drifts the per-DOF quant pointer.
   The re-port makes `wv_entropy_unpack` return `(codes, fill_bitmap)` so advance counts
   only present codes.
3. **`wv_dequant` had a `dc_mode` sign-flip hack.** The `+0.5` is real: `0xBEA940` is the
   double 0.5 (`fld qword` at `0x9FDF14`, `0x9FDF97`, `0x9FE0C7`), so a code dequantises as
   `(code + 0.5)·(2^(-bw)·mult) + off` (`FUN_009fdd50`, gated bit for bit).
4. **`mult` / `addend` arrays were swapped.** On-disk `scale_idx` (QFMT+12) = the
   multiplier (runtime obj+0x38); `offset_idx` (QFMT+8) = the additive offset (obj+0x34).
   The swap took the oracle clip from 19/64 → 64/64.

W-sentinel quats reconstruct via `sqrt(f32(1 - s))`, `s = f32((x² + y²) + z²)` (0 when
`s > 1`), when the stored W is `±2.0` (`_DAT_00b6b6b8`). `StRecomposeW` leaves the
translation-w lane (component 3) untouched in the non-identity path (prior `StStaticW` value).

The sampler blends each dynamic DOF between two frames and recomposes once; the run-fill code
truncates toward zero; the inverse wavelet accumulates column by column with f32 partial sums
(addresses and formulas: `mercs2_formats::anim`).

## Coverage

- Every wavelet clip of the shipped `vz.wad` has block size 8; a clip with another block size is
  a decode error (the exe's lifting passes for larger blocks are not ported).
- Delta-compressed clips (56 in `vz.wad`) are decoded by `decode_delta` and gated with the
  wavelet ones.

## Relationship to the "warped hands" that persisted after this fix

The residual hand/finger deformation seen after the decode was fixed was **not** a decode
error — it was the per-group BLENDINDICES bug, since fixed. See
`skinning_animation_spec.md` §1.4 and memory `blendindices-per-group-palette`. The
compose side (sampleAndCombine / hkQsTransform) was verified separately via the
`--poseoracle` isolation test.
