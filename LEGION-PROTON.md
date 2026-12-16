# Experimental Linux / Proton work on RTX 50-series

This is a **source-only experiment**, not a stable release or a replacement for upstream VODKA. The fork's default branch remains upstream. The experimental branch starts at upstream `926b76c`; it does not contain game content, runtime DLLs, SDKs, drivers, shaders compiled for a specific machine, save files, or a ready-to-play package.

## Credits and history

- [Upstream VODKA](https://github.com/skuza-oss/vodka) and its contributors. The upstream GPL license and notices remain in place.
- [NoFilterA1's PR #2425](https://github.com/skuza-oss/vodka/pull/2425), direct NGX frame generation for Wine/Proton, is merged with the original [`30997408`](https://github.com/gimgiwer/vodka/commit/30997408b7797efa589f8cae27b4643b756dbe80) and [`277e1afc`](https://github.com/gimgiwer/vodka/commit/277e1afcc8a1e58364c4d13e2dfb34336d483e3b) commits in this branch's ancestry.
- The opt-in streamed view-age experiment adapts the relevant part of [XmYx's PR #2424](https://github.com/skuza-oss/vodka/pull/2424); it is not the complete PR. [Original source ref](https://github.com/gimgiwer/vodka/tree/credits/pr-2424).
- The configurable committed-geometry block size adapts part of [theolindqvistcode's PR #1146](https://github.com/skuza-oss/vodka/pull/1146), keeping the existing virtual stride. The local geometry overflow experiment is a separate change. [Original source ref](https://github.com/gimgiwer/vodka/tree/credits/pr-1146).
- [amazedturnip's PR #2531](https://github.com/skuza-oss/vodka/pull/2531) adds live Neural Rendering style, strength, detail, and preset controls. It does not enable NR under Proton. This branch's signed-NGX opt-in is separate; #2531 is not merged here. [Original source ref](https://github.com/gimgiwer/vodka/tree/credits/pr-2531).

## Building and interpreting results

Follow [upstream's Linux build instructions](linux/README.md) for the Windows target, LLVM, DXC and required runtimes. For a build that will only run on the compiling CPU, use `RUSTFLAGS='-C target-cpu=native' bash linux/build.sh`, retaining the rest of the upstream toolchain options. When supplying C/C++ cross-build options with clang-cl, the equivalent is `/clang:-march=native`. Use upstream defaults for portable builds. Vendor runtimes are neither rebuilt nor redistributed here.

This branch keeps the experimental geometry overflow and memory diagnostics opt-in. The system-memory overflow cap applies only to **new non-sparse large committed geometry blocks**; it does not migrate live resources, evict active resources, or limit total board VRAM. It can reduce dedicated memory and also lower frame rate. Test it separately from frame generation. The alias diagnostic does not change heap layout.

In isolated testing on one RTX 5060 Laptop configuration, direct NGX FG ×2 and signed Neural Rendering both ran at lower output sizes. At 1920×1200 DLSS Performance the result was about 30 engine / 60 app present FPS in a short stationary interval and 24 / 46 during motion. At 2560×1600 DLSS Ultra Performance, a later no-FG run reached a controllable room at about 23 / 23 FPS during short motion. Other native-size runs had a GPU virtual-address mapping fault. **There is no validated stable 2560×1600 Quality + FG profile.** App presents from a virtual display do not measure physical scanout or input-to-photon latency.

Keep experiments separate from existing game data and drivers. Prefer upstream for normal use.

## Summarizing local diagnostics

The standalone Rust tools use only the standard library. They read an existing log; they don't start or change VODKA. From the repository root on Linux:

```sh
out=$(mktemp -d)
rustc --edition=2024 -O tools/copy-slab-summary.rs -o "$out/copy-slab-summary"
rustc --edition=2024 -O tools/card-times.rs -o "$out/card-times"
rustc --edition=2024 -O tools/copy-queue.rs -o "$out/copy-queue"
rustc --edition=2024 -O tools/mango-window.rs -o "$out/mango-window"
"$out/copy-slab-summary" /path/to/your/run.log
"$out/card-times" /path/to/your/run.log
"$out/copy-queue" /path/to/your/run.log
```

- `copy-slab-summary` reads allocator samples from `LARP_NR_EARLY_MEM_PROBE=90` (or `=1` for the shorter probe). Add `START_MS END_MS` to select an inclusive window relative to the first successful NR evaluation. The accounting remainder is **not** reclaimable VRAM.
- `card-times` reads `LARP_CARD_TIMES=1` timing reports. Add `UTC_FROM UTC_TO` in ISO 8601 with a `Z` suffix to select whole report intervals. Queues and reported gaps can overlap. A gap tagged as behind a copy queue is **not** a measurement of fence wait time.
- `copy-queue` reads the existing copy counters at INFO when `LARP_COPY_QUEUE_PROBE=1` is set. Its copy, list and dependency counts do not measure fence wait time. Add `UTC_FROM UTC_TO` to summarize complete emitted windows. Keep the default 2048-byte `LARP_HEAP_GAP`; a larger gap is not a general speedup. Warm the PSO cache for a fresh executable before comparing runs, then keep the binary, cache and other inputs fixed.
- `mango-window` reads a completed per-frame MangoHud CSV (`log_interval=0`) and summarizes frame intervals known to be wholly inside a supplied window. Give it independently measured logger-origin bounds: use `--raw` when origins and boundaries share `CLOCK_MONOTONIC_RAW`, or supply Unix bounds and an explicit drift bound. Ambiguous edge rows are reported separately. Filenames are not clock anchors, and these app-present samples do not measure screen refresh or input latency. Run the tool without arguments for its argument order and units.

To include the optional Early-mip byte envelope, add `--features larp-gpu/early-mip-probe` to the Cargo build command and run with `LARP_NR_EARLY_MEM_PROBE=90` (or `=1`). It counts known allocator piece bytes booked between successful speculative creation and the first mip drain (or object drop), not resident bytes or VRAM savings. The process high can predate NR and captures short peaks that the sampled current value can miss. The sampling interval does not measure when a mip became visible.

To inspect whole RT positions pools, add `--features larp-gpu/rt-positions-probe` to the Cargo build command and run with `LARP_MEM_LOG=1`. The report shows the highest booked end offset since pool creation, live bytes and allocation misses; it does not cover sparse backing or measure VRAM residency. It does not establish a safe smaller pool size.

Set `LARP_PASS_ATTACHMENT_PROBE=1` to log bounded attachment metadata for two specific mesh/pixel shader pairs. Optionally set `LARP_PASS_ATTACHMENT_FIRST_FRAME` to a nonnegative title-frame hint to begin sampling later. The probe describes recorded bindings and whole resources, not exact view subresources, draw execution, or gameplay phase. It records no resource contents.

Build with `--features larp-gpu/alias-event-probe` and run with `LARP_MEM_LOG=1` to report existing alias-placement event counters. The cumulative counters include placement lookups and refusals, not unique resources, completed fallbacks, resident bytes, or reclaimable VRAM. The probe does not change placement.

Use the same scene and logging settings when comparing reports. Keep raw logs private and review report contents before sharing.
