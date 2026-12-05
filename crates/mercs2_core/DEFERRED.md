# mercs2_core — deferred improvements

Non-blocking improvements intentionally left for a later system. Each is tagged
`[faithful-blocker: no]` — i.e. omitting it does NOT make the current behaviour less faithful to the
exe oracle; it is scope/quality, not correctness. Faithful blockers (things the exe does that we do
NOT yet, needed for parity) belong in the code maps' confirm-live lists, not here.

## Streaming / region cache / prop-LOD

- **Full `PopulationSystem`** `[faithful-blocker: no]` — the ambient spawner families
  (Window/NoModel/Hardpoint/Path), the death check/compute pair, density decay, and the spawn-queue
  drain (`population_spawner_code_map.md` §4/§6).

- **Configurable crowd / lump sizes** `[faithful-blocker: no]` — expose the ambient-density budgets
  (DensityUpdate 10/10/2/2, DeathCheck 20/frame) as tunables once the population system exists. Pure
  ergonomics; the exe's values are fixed constants.

