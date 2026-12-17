# mercs2_vehicle — deferred improvements

Improvements that are **not** faithful to the retail exe (the oracle) live here. Each is tagged
with whether it blocks a faithful reimplementation.

## Backlog

- **Pilot every vehicle / ship (universal drivability).** The retail game gates which templates are
  drivable (seat data + `_CarPhysicsV2`/`_TankPhysics`/… actor presence). Making every ship/vehicle
  pilotable is a *mod feature*, not the oracle behaviour.
  `[faithful-blocker: no]`

- **Analytic (non-round-robin) wheel raycasts every frame.** The exe schedules ONE wheel/frame in
  the round-robin path (`FUN_0044d9b0`) when slow. Raycasting all wheels every frame would be
  higher fidelity to a *modern* sim but diverges from the oracle's amortised scheduler.
  `[faithful-blocker: no]`

- **Rapier/Havok-backed rigid body instead of the trait raycast.** We integrate a minimal chassis
  body against `&dyn PhysicsQuery` (the `PhysicsQuery` seam). Swapping in a full physics engine solver is a
  later integration choice, not required for faithfulness.
  `[faithful-blocker: no]`

- **Vehicle destruction (health → wreckage).** `spawn_vehicle` now gives every vehicle a
  `mercs2_core::Health`, so it takes bullet/blast damage and can reach zero. What happens *then* is
  deliberately out of scope here: the retail chain is per-node `RuntimeNodeHealth` → the destruction
  state machine → `node_enable` toggling model nodes → part detach + debris spawn + burning wreck.
  That lands as its own subsystem (a future `mercs2_destruction` crate), not inside the drive system.
  References: [`docs/reverse_engineer/state_machine_destruction_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/state_machine_destruction_code_map.md) and
  `docs/modernization/vehicle_model_spec.md` §5.
  `[faithful-blocker: yes — a vehicle at 0 HP currently just sits at 0]`

## Faithful blockers (must be resolved by confirm-live, tracked in the code map §5)

These are *not* improvements — they are unread oracle values. Marked `// CONFIRM-LIVE:` in source.

- Tuning engine→model unit bridge (MaxSpeed, suspension/friction/brake), the wheel-block and gearbox
  fields (named in record order by the `_CarPhysicsV2` rows of
  [`docs/data/weapon_fields.tsv`](../../docs/data/weapon_fields.tsv): the gearbox is dwords
  `0x28`–`0x3E`, and `0x4C`–`0x5B` are the bike fields) and the `_TankPhysics` field map — the schema defaults
  themselves are recovered (`tuning::schema`, engine units), but the drive model runs on model-scale
  stand-ins; confirm the unit live (`bp 0x0044a970`, read `+0x180` vs chassis m/s).
  `[faithful-blocker: yes — model-unit stand-ins in `tuning.rs`]`
- The command-ID hash function (`0x3483DBF1` etc. are used verbatim; the *hash* that produced them
  is unknown). Does not block: the constants are what the ring compares. `[faithful-blocker: no]`
- Camera preset float layout + look-axis apply / pitch clamp (`FUN_0060f6d0` mode gate, string
  stripped). `[faithful-blocker: yes — placeholder pose math]`
- `DEFAULT_VEHICLE_HEALTH` (`components.rs`) — retail authors this as `VehicleHealth` (Xbox symbol @
  PDB `0x003b250`); no such field survives in the stripped PC tuning blocks, so every class currently
  shares one placeholder pool. Recover the value and move it onto `VehicleTuning` (per-class).
  `[faithful-blocker: yes — placeholder hit points]`
