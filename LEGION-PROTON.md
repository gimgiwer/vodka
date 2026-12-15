# Experimental Linux / Proton work on RTX 50-series

This is a **source-only experiment**, not a stable release or a replacement for upstream VODKA. The fork's default branch remains upstream. The experimental branch starts at upstream `926b76c`; it does not contain game content, runtime DLLs, SDKs, drivers, shaders compiled for a specific machine, save files, or a ready-to-play package.

## Credits and history

- [Upstream VODKA](https://github.com/skuza-oss/vodka) and its contributors. The upstream GPL license and notices remain in place.
- [PR #2425](https://github.com/skuza-oss/vodka/pull/2425), direct NGX frame generation for Wine/Proton, is merged with the original `30997408b7797efa589f8cae27b4643b756dbe80` and `277e1afcc8a1e58364c4d13e2dfb34336d483e3b` commits in this branch's ancestry.
- The opt-in streamed view-age experiment adapts the relevant part of [PR #2424](https://github.com/skuza-oss/vodka/pull/2424); it is not the complete PR.
- The configurable committed-geometry block size adapts part of [PR #1146](https://github.com/skuza-oss/vodka/pull/1146), keeping the existing virtual stride. The local geometry overflow experiment is a separate change.
- The earlier [PR #2531](https://github.com/skuza-oss/vodka/pull/2531) is related work on Proton Neural Rendering. This branch's signed-NGX opt-in is a separate commit and is not a merge of that PR.

## Building and interpreting results

Follow [upstream's Linux build instructions](linux/README.md) for the Windows target, LLVM, DXC and required runtimes. For a build that will only run on the compiling CPU, use `RUSTFLAGS='-C target-cpu=native' bash linux/build.sh`, retaining the rest of the upstream toolchain options. When supplying C/C++ cross-build options with clang-cl, the equivalent is `/clang:-march=native`. Use upstream defaults for portable builds. Vendor runtimes are neither rebuilt nor redistributed here.

This branch keeps the experimental geometry overflow and memory diagnostics opt-in. The system-memory overflow cap applies only to **new non-sparse large committed geometry blocks**; it does not migrate live resources, evict active resources, or limit total board VRAM. It can reduce dedicated memory and also lower frame rate. Test it separately from frame generation. The alias diagnostic does not change heap layout.

In isolated testing on one RTX 5060 Laptop configuration, direct NGX FG ×2 and signed Neural Rendering both ran at lower output sizes. At 1920×1200 DLSS Performance the result was about 30 engine / 60 app present FPS in a short stationary interval and 24 / 46 during motion. At 2560×1600 DLSS Ultra Performance, a later no-FG run reached a controllable room at about 23 / 23 FPS during short motion. Other native-size runs had a GPU virtual-address mapping fault. **There is no validated stable 2560×1600 Quality + FG profile.** App presents from a virtual display do not measure physical scanout or input-to-photon latency.

Keep experiments separate from existing game data and drivers. Prefer upstream for normal use.
