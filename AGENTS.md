# Agent instructions: OpenWave Studio

Applies to every agent working in this repository (builders, critics, mergers).

## Builds and tests

The machine is shared and the Imperium App release has priority for the processor.

- Build output stays on `F:`. Set `CARGO_TARGET_DIR` to the build folder you were lent (a zerg train lends `F:/Build-Targets/openwave-1` or `openwave-2`); outside a train, use `F:/Build-Targets/openwave-<worktree name>` for a worktree that is not on `F:`.
- At most 4 jobs: `export CARGO_BUILD_JOBS=4 RUST_TEST_THREADS=4 RAYON_NUM_THREADS=4`, `cargo ... -j 4`, `pnpm exec vitest run --maxWorkers=4`. This machine's `~/.cargo/config.toml` sets 20 jobs; the variables override it.
- Every build or test suite runs under the hardware lock: acquire `cpu` 4 (plus `ram` and the disk you build on) before it, release after. Exception: the RT-safety suite with `OW_TEST_WORKERS=8` takes `cpu` 8, because its result depends on eight threads really running at once. Never start a second build or suite while one of yours runs.
- On a refused or queued lock, do other work and report `needs proof` with the head and the commands instead of breaking the lock.
- When `F:` runs low, delete build output no longer needed, oldest first; never source, never a folder another session uses.

Per-area commands and the full join check: [plan README, Builder checks](docs/plans/openwave-studio/README.md#builder-checks).

## Plan

The plan of record is the plan tool store in [docs/plans/openwave-studio/](docs/plans/openwave-studio/README.md). Change it only with the plan tool; `render/` is generated.
