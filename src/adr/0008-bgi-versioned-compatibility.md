# 0008. Select native behavior by BGI compatibility and engine version

**Status:** Accepted

**Date:** 2026-11-15

## Context

BGI builds with the same `Compatibility` value can have different BP stack
effects. For example, builds 1.653.3 and 1.686.4 both declare 1.72 and pop
three operands for `90:9A`. Only the latter pushes a status. Choosing the
wrong contract shifts the stack for subsequent instructions.

## Decision

Read the runtime executable as data. Keep the engine version, build,
architecture and optional `Compatibility` declaration distinct. Preserve
missing fields as unknown and report contradictory declarations. When a
launcher embeds a runtime, verify the runtime's identity and dispatch layout.

Use compatibility to narrow the candidates. Confirm the pointer layout,
BP instruction format and native dispatch groups independently. A preset
supplies defaults. Override individual handlers when the executable or a
verified build establishes their behavior. Check operands, results, value
interpretation, suspension and error paths against the original engine.

The classic x86 signatures used by [ADR 0010](0010-bp-api-set-detection-cache.md)
are independent. A partial match establishes only the matching handlers.

| Instruction | Observed behavior |
|---|---|
| BP `69` | Compare strings byte by byte. |
| BP `6C` | Return three values. |
| `80:EE` | Pop zero operands and push one result. |
| `80:EF` | Pop one operand and push one result. |
| `90:9A` | Pop three operands and push no result. |

When the executable layout is unavailable, follow ADR 0010 for resource
fingerprints, configured API sets and script analysis. Game names are
configuration aliases. Keep confirmed executable evidence during fallback.

## Consequences

The runtime and BP inspection tools must use the same resolved contracts,
including for nested modules. Keep build-specific evidence and regression
tests alongside the handlers. A successful launch verifies only the paths
exercised by that game.

This decision extends the value model in ADR 0005 and the profile selection
policy in ADR 0006.
