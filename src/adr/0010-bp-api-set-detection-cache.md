# 0010. Cache BP API set detection by script fingerprint

**Status** — Accepted

**Date** — 2026-12-02

## Context

An API set is a known combination of BP instruction formats and native call
contracts, including argument counts, immediate results, and procedures.
ADR 0008 identifies these contracts from the original BGI executable. A
wrapper such as SteamStub can leave the version resource readable while
the native dispatch code is unavailable to the static inspector. The game
archives can still provide BP scripts for API set selection.

## Decision

Use a confirmed executable layout first, including a compatible sibling
runtime. An exact match for a previously confirmed pair of BP resources
can also supply the profile when the executable layout is unavailable.
For other games, compare the bootstrap and visible archived BP modules
against the known API sets. Check instruction boundaries and static branch
targets, call availability, and stack effects in the straight-line
bootstrap prefix where the incoming stack is known.
Keep independently confirmed executable capabilities in the selected profile.
A legacy pointer layout can coexist with newer native call contracts. Use an
extended legacy dispatch table to rule out fused BP, then use the scripts to
select the call contracts. This preserves the executable's pointer layout
when the scripts need the newer calls.
For an audited wrapped build, the executable's version and a matching
readable dispatch table can establish the layout when the handler code
is unavailable.

The analyzer parses each module separately for WaveMaster,
legacy and fused BP as needed. Reject candidates that violate instruction
boundaries, confirmed dispatch constraints or known stack effects. After
checking every module, use historical table registrations to break ties
only if at least one surviving candidate matches those registrations.
A movie call alone cannot identify fused BP. Explicitly configured sets
must pass the same structural checks. The early WaveMaster API set uses
the ID `wave-master`. Version 1.63 build 396.2 uses `legacy-163` and shares
the legacy parser. A confirmed extended BP table or a System81 call
excludes this earlier build.

For an extended legacy dispatch, Compatibility 1.69 or 1.71 can resolve a
remaining tie only when all five classic handlers in ADR 0008 match and
the Tayutama candidate still agrees with script structure and registrations.
Keep individual verified handlers even when the other signatures differ.
Compatibility alone cannot supply a missing handler or restore an eliminated
candidate.

Select an API set when exactly one candidate matches. Cache a new result
after the VM reaches a successful startup milestone. When analysis is
inconclusive, report the original layout error for an identified Ethornell
executable. Games without executable evidence retain the legacy default in
that case. Conflicting declarations and other hard executable errors are
reported directly. This extends the fallback in ADR 0008.

A game may declare a verified `api-set` under `[game]` in its `config.toml`.
Use it after executable and resource recognition and before the generated
cache or automatic candidate selection. Validate the configured set against
the bootstrap and archived BP modules with the same checks as automatic
selection. A configured set must agree with confirmed executable dispatch
capabilities. Report an incompatible script and offset as a configuration error.

The [game registry](../../crates/ethornell-vm/src/runtime/known_game.rs) maps a
release's names to one preset, including any verified per-instruction
differences. Multiple releases can share a preset. Only the underlying API
sets participate in candidate selection, so aliases cannot create ties.
Automatic recognition matches the lengths and FNV-1a hashes of both decoded
`system.arc:ipl._bp` and `sysprg.arc:title._bp`. Names are for configuration
only. These fingerprints identify resources and grant no permissions.

The generated file is named `api-profile-<fingerprint>.toml`. The fingerprint
is a 16-digit lowercase hexadecimal FNV-1a digest. Its inputs are the
analysis revision, confirmed dispatch restrictions including the compatibility
hint and handler evidence for extended legacy dispatch, the bootstrap name
and decoded bytes, and each analyzed BP module's archive-relative path,
entry name, and decoded bytes in sorted order. Each input is length-prefixed.
Update the analysis revision when the selection rules or relevant API set
contracts change.
The TOML body contains one key, `api-set`, with the stable ID from the
repository's API set table.

### Storage by platform

| Platform | Generated file location |
|---|---|
| Nintendo Switch | `sdmc:/switch/ethornell/saves/api-profile-<fingerprint>.toml` |
| PS Vita | `ux0:data/ethornell/saves/api-profile-<fingerprint>.toml` |
| iOS | App container `Library/Application Support/userdata/<game>/api-profile-<fingerprint>.toml` |
| Android | App files directory `userdata/<game>/api-profile-<fingerprint>.toml` |
| macOS | `~/Library/Application Support/Ethornell/api-profiles/` |
| Windows | `%LOCALAPPDATA%/Ethornell/api-profiles/` |
| Linux and FreeBSD | `$XDG_STATE_HOME/ethornell/api-profiles/` or `~/.local/state/ethornell/api-profiles/` |
| Web | The user storage supplied by the page |

Console builds use the existing saves backend and its interrupted-write
recovery. Cache writes are best-effort. The portable game configuration,
`config.toml`, stays alongside the game archives as defined by ADR 0009.

## Consequences

Games can reuse the selected API set across launches. Replacing a game in
the Switch or Vita `game/` directory, changing a BP translation, or
updating the analysis revision produces a different cache filename. Cache
hits still read and decode the BP inputs to calculate the fingerprint, then
skip the candidate analysis pass.

The selected API set describes the behavior needed to run the observed
scripts. New or ambiguous native contracts still require separate
verification. See [the BP profile implementation](../../crates/ethornell-vm/src/runtime/script_api_profile.rs).
