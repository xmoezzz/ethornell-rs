# 0012. Use the largest verified capacity for equivalent BGI calls

**Status** — Accepted

**Date** — 2026-12-26

## Context

BGI builds can expose the same operation with different capacities. In
BGI 1.29 build 337.2, the snow count handler at `0x419E60` accepts pattern
indices 0–7 and a total of 4,096 particles per screen. The
[later particle implementation](../engine/particle.c) supports indices
0–63 per kind and 32,768 particles in total per screen.

## Decision

Resolve each game's handlers independently as described in
[ADR 0008](0008-bgi-versioned-compatibility.md). When equivalent calls
differ only in an upper bound, use the largest verified capacity across
those implementations. A smaller historical capacity alone does not
justify a separate API set or a version-specific check.

Confirm that argument order, types, units, pointer handling, results and
side effects agree over the shared range. Equal argument counts alone
are insufficient. Preserve any differences in how a handler interprets
values, including sentinels and fixed-point scaling.

For example, early `C0:10` and later `C0:20` both set the snow count
and emission interval for a pattern on a particle screen. They share
the larger capacities. The snow style calls still interpret the final
DWORD differently. Early `C0:15` uses the dereferenced value directly,
while later `C0:25` shifts it right by eight bits.

## Consequences

Scripts can use the larger range even when their original engine would
have rejected the request. This is an intentional exception to exact
reproduction of historical capacity errors. Keep validation, storage
and iteration consistent with the shared capacity. For snow, pattern 8
and a screen total of 4,097 are valid. Pattern 64 and a total of 32,769
remain invalid.
