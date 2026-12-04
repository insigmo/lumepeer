# ADR 0178 — The per-frame colour conversions run in vectors

Status: accepted
Date: 2026-12-03

Builds on [ADR 0059](0059-the-host-encodes-for-latency-and-measures-congestion-honestly.md)
(BGRA to NV12 in one pass) and
[ADR 0157](0157-a-host-without-a-gpu-keeps-its-picture-sharp.md) (that pass
split across cores).

## Report

Two conversions run on every frame. The first is BGRA to NV12 in
`encode::nv12`. It runs ahead of every encoder that takes its picture from
main memory: libaom always, Media Foundation without the zero-copy path,
VA-API, and VideoToolbox when the capturer hands it BGRA. The second is I420 to
RGBA in `decode::aom`, the decoder worker of a guest whose webview cannot
decode AV1. Both were scalar loops. Building them for AVX2
(`-C target-cpu=x86-64-v3`) showed that LLVM does not vectorise either one:
NV12 gained 17% and RGBA got slower. The RGBA conversion also ran on one
core: 7 to 37 ms over a 1080p picture, depending on how often its clamps fire.

## Decision

### 1. One module of vector kernels, the scalar loops stay the reference

`crates/media/src/pixel_simd.rs` holds the kernels and depends on nothing else
in the crate. Each entry point converts the longest prefix of a row it can in
whole 16-pixel steps and returns how many pixels that was; the caller's
existing scalar loop finishes the row. The scalar loops are split out as
`convert_blocks` (NV12) and `rgba_pixels` (RGBA), and they define the bytes:
the vector code matches them exactly, rounding and clamps included, so the
GPU reduction that is held to the same bytes (ADR 0139) and every pinned test
are unaffected.

- **x86-64:** AVX2, chosen at run time with `is_x86_feature_detected!`.
  Release builds target the baseline x86-64 and have to run on a CPU without
  AVX2, which falls back to the scalar loop. NV12 widens each pixel to 16 bits
  and takes luma and both chroma samples with `madd`. A block's U and V
  weights sit in the two halves of one register, so one `madd` yields both.
  RGBA computes one pixel per 32-bit lane.
- **aarch64:** NEON, which every aarch64 target has. NV12 uses `vld4q`
  de-interleaving with 16-bit luma (the weighted sum stays under 2^16) and
  signed 16-bit chroma. RGBA uses 32-bit sums narrowed with saturation, then
  `vst4q`.
- **Every other target:** the scalar loop alone.

`unsafe` is limited to the loads and stores, each over an array of
statically known length (`as_chunks`). The arithmetic runs in safe
`#[target_feature]` functions. The module opts out of `unsafe_code` at its
`mod` line in `lib.rs`, as the other opted-in modules do.

### 2. The decoder's conversion is split across cores

`i420_to_rgba` splits rows across `scale::workers` threads, as the host's NV12
conversion already did (ADR 0157). The macOS decoder sandbox is
`(deny default)`, which may also deny the sysctl the core count comes from.
`decode::macos_sandbox::confine` therefore reads the count once before it
calls `sandbox_init`. Linux seccomp and the Windows AppContainer allow thread
creation, and libaom's own four decode threads already rely on that.

## Measurements

One core, best of 30, release build, the repo's own `pixel_simd.rs` against
the scalar loops (scratch harness, not in the repo):

| | x86-64, AVX2 | Raspberry Pi (aarch64), NEON |
|---|---|---|
| BGRA→NV12 1080p | 2.9 → 1.0 ms (2.9x) | 8.4 → 4.2 ms (2.0x) |
| BGRA→NV12 4K | 10.0 → 4.7 ms (2.2x, memory-bound) | 32.9 → 16.3 ms (2.0x) |
| I420→RGBA 1080p | 7–37 → 1.2–1.5 ms | 15.7–18.5 → 3.7 ms (4.2x) |
| I420→RGBA 4K | 113–131 → 4.8–5.1 ms | 62.7–74.0 → 14.8 ms (4.2x) |

The scalar RGBA time depends on the data: clamps on random chroma mispredict
branches, and studio-range output from an encoder does so far less. The
vector time does not depend on the data. On top of this, the decoder now
spreads its conversion over up to four cores.

## Consequences

- `encode::nv12::tests::the_vector_conversion_matches_the_scalar_one` and
  `decode::aom::tests::the_vector_conversion_matches_the_scalar_one` compare
  both paths on random pictures at every width a 16-pixel step leaves a
  different tail at. `pixel_simd::tests::the_vector_code_runs_where_the_cpu_has_it`
  fails if a machine that has the vector unit never ran the vector code. On
  a machine without it, the comparisons would otherwise pass while testing
  only the scalar loop.
- The NEON kernels were checked byte for byte against copies of the scalar
  loops on the Raspberry Pi test host. The crate's own tests have not run
  on aarch64. `cargo clippy --target aarch64-pc-windows-msvc` passes with the
  workspace lints.
- The macOS sandbox change compiles (`--target x86_64-apple-darwin`). It has
  not run on a Mac.
- A CPU without AVX2 converts exactly as before.
