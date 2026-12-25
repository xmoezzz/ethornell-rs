# 0008. Select native behavior by BGI compatibility and engine version

**Status:** Accepted

**Date:** 2026-11-15

## Context

BGI declares both an engine version and, in later executables, a
`Compatibility` version. These are BGI's own identifiers. `Modern`,
`ModernFused` and the other Rust profile names are internal implementation
labels, not versions declared by BGI.

Equal compatibility declarations do not establish identical native call
contracts. The inspected original engines 1.653.3, 1.686.4 and 1.687 all
declare `Compatibility 1.72`. Their `90:9A` handlers consume three operands,
but 1.653.3 pushes no result while the two inspected x64 builds push a
status. No verified public BURIKO specification establishes complete native
ABI equivalence for equal `Compatibility` values. This observation does not
establish that BGI violates its own compatibility promise; the promise's
precise scope is not known.

Older engines also vary in their declarations and dispatch layouts. Version
and compatibility fields can be separated by a newline or a hyphen. Some
early engines have no compatibility declaration. Early 1.69 dispatchers can
lack group `81`, so requiring a later dispatch shape rejects valid old games.

## Decision

Use BGI's declared compatibility version as the compatibility-family baseline.
Refine that baseline using the actual engine version, build and architecture,
then confirm the relevant behavior against the original engine. Future support
must be organized by these engine identities rather than individual games.

1. Read the runtime's version resources as bounded data. Keep `FileVersion`,
   the fixed file-version components and `Compatibility` distinct. Do not use
   `ProductVersion` as a substitute for the engine version. Preserve build
   components and accept the observed legacy text formats. Do not interpret
   dotted versions as floating-point numbers or assume SemVer guarantees.
2. Identify the actual runtime, including a validated embedded runtime when
   the outer executable is only a launcher. Missing compatibility metadata
   stays unknown; an engine version of `1.69` must not become an invented
   `Compatibility 1.69` declaration.
3. Select a versioned behavior family using compatibility, engine version/build
   and architecture together. Shared behavior belongs in common code; confirmed
   changes belong in explicit version-family overrides. Do not infer a
   transition point or a supported version interval from one sample.
4. Confirm opcode availability, pointer representation and the relevant native
   handlers independently. A matching version string, instruction subset or
   imported DLL alone does not prove an entire ABI. File names, directory
   names, game titles, language and replacement media do not select a profile.
5. For each changed native contract, confirm operand consumption, immediate
   outputs, value interpretation, procedure/wait behavior and error paths.
   Distinguish BP stack effects from the host function's calling convention.
   Identical selectors may share an implementation only where their contracts
   agree. Correct a mistaken common contract centrally instead of adding a
   game-specific exception.
6. Report conflicting declarations or unsupported layouts explicitly. Do not
   silently select the nearest version or broaden an ABI because one game
   reaches its title. Existing resource-based recognition may remain a legacy
   fallback for already supported formats when executable metadata is absent;
   it is not a substitute for version-based onboarding of new engines.

Keep the selected identity and observed capabilities available in diagnostics.
Keep detailed native findings beside the relevant code. This ADR defines the
selection policy, not a per-game allowlist or a claim that every operation in
a compatibility family has been implemented.

BP `getchar` (0x6C) returns three values through engine 1.653.x. Starting
with 1.654 it pushes the decoded character's byte length before those values.
Both generations can declare Compatibility 1.72. The runtime and BP tools
use the executable's engine version when available and fall back to known
resource or ABI evidence when it is unavailable.
[OpenBGI handler](https://github.com/Cytlan/openbgi/blob/main/src/vm/ops_base.c#L624-L638),
[engine version table](https://github.com/Cytlan/openbgi/blob/main/docs/dev/versions.md#L27-L36).

### Missing compatibility declarations

An absent `Compatibility` field is not an error by itself. Preserve it as
unknown and use the actual engine version/build, architecture and recognized
dispatch layout. For example, the early 1.69 reference has a usable engine
version without declaring a compatibility level. Do not reject it solely for
that omission or assign a later compatibility level to make it pass.

If no runtime layout can be confirmed, the engine can use established
resource fingerprints or analyze BP scripts against known API sets. See
[ADR 0010](0010-bp-api-set-detection-cache.md) for the ordering, cache, and
error behavior. Script-based selection identifies a supported API set for
the observed scripts and does not establish a new native engine version.

Keep an available original runtime executable alongside the game resources
for static identification. Reading its metadata does not load or execute its
native code.

Malformed declarations, contradictory version information and known
unsupported layouts remain errors. An unreadable dispatch layout is eligible
for the script analysis described in ADR 0010.

## Implementation and confirmation

[Native profile detection](../../crates/ethornell-app/src/native_profile.rs)
reads and checks the declarations, inspects embedded executables and verifies
dispatch layouts. The current compact-family recognition explicitly covers
the inspected 1.685.3, 1.686.4 and 1.687 builds; that does not certify all
later builds declaring 1.72. Existing structural matchers and legacy resource
fallback remain implementation boundaries to refine under this policy.

[Native ABI contracts](../../crates/ethornell-script/src/native_abi.rs)
keep common contracts and profile overrides separate. For example, `80:41`
consumes no operands and pushes one result in all four inspected reference
engines; its former one-operand entry was our common-table error. `90:9A`
requires the version-family distinction described above.

When changing selection rules, check declaration parsing and conflicts,
caller-stack preservation, and representative older and newer families.
Keep compilation, contract assertions and scoped game execution evidence
separate. A successful startup or screenshot does not establish full-game,
full-ABI or cross-platform compatibility. Documentation-only changes do not
require rerunning game replays.

### Shared calls and version-specific instructions

Keep the 695 original native registrations available for reference. Resolve
version-specific meanings first, then shared extensions and the reference
table. A script can use movie calls `91:F8` through `91:FB` or text metrics
`92:94` independently of its BP instruction format. Preserve argument
counts, result counts and suspension behavior together. A procedure that
fails to start must let the caller resume.

The x86 builds 1.494 (PrismRhythm) and 1.573.2 (Magical Charming!)
share five handler signatures. BP `69` compares bytes and BP `6C` produces
three results. System `80:EE` and `80:EF` consume zero and one operands
respectively and each pushes one result. The portable host returns zero
for these unavailable services. Graph `90:9A` consumes three operands and
returns no status. Match the handlers independently in a unique BP table.
For nested dispatch, verify that the table load and indirect call use
the same address. An unrecognized body leaves the existing contract intact.

Build 1.494 selects display mode 2 at startup (445C19 calls 43D4B0).
Initialize the legacy canvas from that mode even when the bootstrap omits
`80:60`. An explicit mode change still takes effect, as in 1.573.2,
which switches from 800 × 600 to 1280 × 720.

The early WaveMaster build 265.5 uses `40` and `41` for sine and cosine.
Later scripts use `40` for selection and `48` and `49` for trigonometry.
Accept the early header's two 16-bit lengths when they account for the
entire module body and string pool. Keep `80:4C` and `80:4D` distinct in
this build. Its `90:9A` consumes one operand and returns nothing. The later
three-operand forms follow the return conventions described above.

WaveMaster II 1.08 build 297.25 (Lamb) already uses the later BP grammar.
Confirm the runtime banner, sparse BP table and BP04 frame tag together.
The 297.22 launcher is a separate executable. Without the runtime, match
the decoded bootstrap and title scripts together. The optional game name
for this profile is `lamb`.

Keep the 297.25 contracts separate from 265.5. The runtime loads 32 SE
channels and accepts BW files carrying Ogg audio. The system call `80:80`
returns only the load status. The bitmap query `90:17` writes a six-DWORD
record. Both `90:20` and `90:21` call the recursive draw setter before the
first animation tick (40C4F8). This makes a previously hidden dialogue
group visible when it fades in, including its window and background.
On this build, the eighth argument to `90:43` sets transparency. When
`90:B4` replaces an icon batch, redraw it over the retained `90:86`
background so the configuration screen keeps its labels and sliders.

Build 396.2 declares version 1.63 in its ASCII banner. Confirm the sparse
x86 BP table and BP04 frame tag together with this banner. The build uses
the legacy BP grammar. Its window operations still use Graph90 for font
selection, line spacing, isolated composition and background visibility.
Graph90 and Graph91 each have a six-argument bitmap operation at `8D`.
Later runtimes reuse some of those slots for other operations. Keep each
override local to its own dispatch group.

Builds 396.2 (1.63) and 398.3 (1.64, Nursery Rhyme) share the Graph90
control behavior. Before the first animation tick, `90:20` through `90:23`
and `90:28` call the recursive draw setter with true (4165B9 and 416DF9).
The three-point path `90:24` does the same after it validates the path
(416D55 and 417595). Nursery Rhyme hides its dialogue group with `90:E4`
and relies on `90:22` to show the group and its windows again.

In this Graph91 layout, animated messages (`91:90`, `91:92`) and immediate
text (`91:91`, `91:93`) share the third operand for RGB. The extended forms
take a fourth operand to disable the global shadow. Nursery Rhyme passes
the same style to both paths in `scrmsg._bp` when switching skip mode.

System `80:EC` in build 396.2 takes no arguments and pushes the result of
the installation registration check. The host must verify registration
through a trusted provider. Without a provider, report the unavailable
check and return failure to the script, which controls retry and cancel.
A disc marker or a local file alone cannot establish registration.
The portable host currently has no provider for this build.

Instruction `76` formats a message with one argument and suspends until
the dialog closes. It leaves no result. For packed immediate stores
(`0E`), consume all bytes through the terminator and reproduce the original
32-bit shift counts. This preserves both the stored value and the next
instruction boundary for six-byte encodings.

A registered call describes the VM interface. Host behavior can differ
from Windows. For example, the portable WaveMaster installer (`80:F2`)
uses one resource root for the file list and assumes all discs are present.

## Consequences

New games using an already confirmed engine family reuse its behavior without
another title-specific patch. A new build in the same compatibility family
still requires confirmation of its changed behavior before enabling new
contracts. Older families retain their own layouts and return conventions.

This extends ADR 0005's reference value model to version-family selection and
updates the selection policy of ADR 0006. The native limits and behavior
findings in those records remain valid within their stated reference scope.
