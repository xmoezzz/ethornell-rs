# 0011. Scope image and text performance trade-offs to PS Vita

**Status** — Accepted

**Date** — 2026-12-03

## Context

On PS Vita, opening save and load menus can require decoding large raw BGI
atlases. Incremental dialogue also rerasterizes glyphs already on screen as
the text changes. The platform needs ways to avoid that work while keeping
temporary memory use predictable.

## Decision

- **Deferred archive images and crops.** On Vita, eligible raw BGI archive
  images load their header first and decode their pixels on demand. A
  `Graph90:1F` crop of a deferred bitmap can also remain deferred. It captures
  the source recipe and revision at the time of the copy. If the source
  changes or is released, the crop uses the captured recipe to reconstruct
  the original pixels. Other targets decode these images when loaded and
  copy crop pixels when requested.
- **Decoded archive image LRU.** Keep this cache on Vita only. It retains
  eligible, unreferenced archive images as decoded RGBA in least-recently-used
  order, up to 64 MiB total and 16 MiB per image. The cache grows as images are
  retained. Other targets release unreferenced decoded pixels and decode the
  archive entry again on a later load.
- **Glyph bitmap cache.** Vita keeps the renderer's glyph bitmap cache and
  quarter-pixel position quantization. The key includes the resolved font
  face, including a fallback face when selected. Other targets rasterize at
  the original floating-point positions. The text glow optimization is
  shared across platforms.

## Consequences

On Apple M5, two 2070×1230 CBG samples reloaded from a warm filesystem cache
in 2.87–4.07 ms without the decoded image LRU. A decoded cache hit took under
0.001 ms and each retained image used about 9.7 MiB of RGBA storage. The
measurements cover individual image loads and exclude texture upload.

An exact glyph-cache prototype saved approximately 0.02–0.03 ms per text
update on the same machine in two dialogue reveal samples. The quarter-pixel
cache changes edge coverage, and a regression test verifies that deferred
crops preserve their source pixels after replacement or release. Comparisons
of precise text rasterization and text glow matched the existing renderer
byte for byte in the tested samples.

The Vita LRU limits cover retained decoded images. Active images, transient
decode allocations, and GPU textures consume separate memory. Evaluate its
budget using repeated menu opens followed by a large scene load on hardware.
When a source has already been released, several deferred crops can each
decode the same captured atlas. That case remains an opportunity for reuse.

See [PR #175](https://github.com/xmoezzz/ethornell-rs/pull/175) for the original
Vita measurements and the implementation history.
