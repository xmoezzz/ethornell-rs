# WaveMaster build 265.5 ABI audit

This audit covers the BGI 1.00 build 265.5 x86 executable shipped with
Platinum Wind. It does not establish compatibility with any other early BGI
build. All addresses are original PE virtual addresses.

The sample executable's SHA-256 is
`46f5801521466a9c89eb57b3dd5d72a77d0234a7a58c7994c82ede77b09c9163`.

## Results

The [selector ledger](wave-master-265-5-abi-audit.csv) covers all 205 non-null
native selectors. Its Rust columns record the WaveMaster contract before the
build-specific changes described below.

| Native table | Address | Selectors | Stack count mismatches |
| --- | --- | ---: | ---: |
| System `80` | `0x436968` | 97 | 20 |
| Graphics `90` | `0x434F94` | 97 | 3 |
| Sound `A0` | `0x43634C` | 11 | 1 |
| Total | | 205 | 24 |

180 selectors matched the inspected stack counts. `80:54` also matched on
normal execution, with a different pop count on the original allocation
failure path. The audit found 14 additional incompatibilities among selectors
with matching stack counts. For example, `80:02` advances the RNG differently
and `80:45` terminates the current thread in build 265.5.

The original `90:10` and `A0:20` handlers load synchronously. The previous
ABI metadata declared procedures. The ledger also names the recovered
procedures for the original wait, control, and selection calls. Deferred
procedure outputs are separate from the immediate stack counts.

The top-level table at `0x434940` contains 57 BP opcodes and the three native
group dispatchers. The existing WaveMaster implementation covers the fixed
point sine and cosine opcodes `BP40` and `BP41`. This ledger is scoped to the
native selectors, and does not certify the other BP opcodes.

## Confirmed stack differences

The counts below give inputs followed by immediate outputs.

| Selectors | Build 265.5 | Previous port |
| --- | --- | --- |
| `80:11`, `80:12`, `80:59`, `80:F9` | 1 → 0 | 1 → 1 for the first three, 2 → 1 for `F9` |
| `80:13`, `80:98` | 0 → 0 | 0 → 1, 3 → 1 |
| `80:14` | 1 → 1 | 1 → 0 |
| `80:31`, `80:3F` | 3 → 1 | 5 → 1, 4 → 1 |
| `80:32`, `80:F8` | 2 → 1 | 3 → 1 for both |
| `80:38`, `80:39`, `80:F7` | 0 → 1 | 2 → 1, 1 → 1, 3 → 1 |
| `80:80` | 0 → 1 | 0 → 3 |
| `80:94` | 12 → 0 | 13 → 0 |
| `80:9C` | 2 → 0 | 2 → 1 |
| `80:F0`, `80:F1`, `80:F2` | 7 → 1, 5 → 1, 11 → 1 | 8 → 1, 6 → 1, 14 → 1 |
| `90:1C`, `90:1F`, `90:9A` | 2 → 0, 1 → 0, 1 → 0 | 10 → 0, 6 → 0, 3 → 0 |
| `A0:14` | 3 → 0 | 2 → 0 |

`80:31` is a file write and `80:32` is a file delete in this build. The previous
port routed them to range reading and writing, respectively. The old `80:80`
returns one load status. The real `ipl._bp` immediately consumes one value,
so the previous extra results could remain on its operand stack. The original
`A0:14` starts a volume ramp, and `ssound._bp` contains a call to it.

## Differences between engine builds

The comparison applies to the port's WaveMaster profile. Some differences
come from reusing handlers with later executable semantics. The build 265.5
bitmap creation handler `90:11` accepts formats 0 through 3. The later
handler also accepts formats 4 through 7, as documented for the later native
handler. Build 265.5's `41F090` accepts values 0 through 255 for display
priority and input scope. The port's later validator also accepts values up
to 65,535 on the seven affected graphics selectors. Likewise, the port uses
a later 16-channel BGM check on three selectors that accept eight channels
in build 265.5. [ADR 0012](0012-shared-api-capacities.md) keeps the larger
shared priority, input scope and channel ranges. The bitmap format and
blend mode arguments select different operations and retain their own
sets of valid values.

## Build 265.5 implementation

The VM checks individually identified handlers first. The WaveMaster
table supplies the 205 build-specific descriptors. Explicit shared extensions
remain available in mixed scripts. A missing entry cannot inherit an
unrelated 1.622 descriptor by its selector number alone.
The profile uses build 265.5's input and timer contracts, file selectors,
settings block, structured history, indexed text lists, graphics validations,
and BGM and SE calls. The bitmap and SE load calls complete synchronously for
this profile.

`80:F2` uses the original eleven-input, one-output descriptor. The installer
copies its file lists from locally extracted volumes. Its path marker and
secondary media lookup are covered in
[ADR 0013](0013-wave-master-local-media-installation.md).

Legacy save-file interoperability and the remaining delegated behavior in
the ledger still need end-to-end validation.

The regression test `wave_master_265_5_matches_the_audited_tables` checks
all 205 normal stack and procedure descriptors against the ledger.
This covers the wrapper contracts. For example, [90:17](../api/90.md#9017)
still needs review of the output pointer and the delegated bitmap check.

## Script evidence and reproduction

The original `call-catalog` scan inspected 51 BP modules. It reported 1,367 syntactic
sites, of which 1,364 mapped to a registered selector from this executable.
Three hits outside the tables were manually verified to be Shift-JIS string
pool bytes in `ipl._bp` and `exit._bp`. The ledger records syntactic site
counts. Sites were found for 26 of the 38 confirmed incompatible selectors.
A repeat scan after the VM migration found 1,363 sites across 161 registered
selectors. All argument counts matched. The new scan reports one site for
`80:82` where the original ledger recorded two. Reachability and the values
used at those sites require separate checks.

The table addresses come from the original indirect dispatchers at
`41CBF0`, `41AAB0` and `41AF20`. The stack comparison uses `410090` for a
pop, `41D390` for a pop followed by pointer resolution, and `4100B0` for a
push. Assembly was checked against the Hex-Rays wrapper decompilation where
available. Decode at the table entry address if an earlier inline jump table
desynchronizes linear disassembly. Both `90:A2` and `90:A3` consume their 14
operands in their shared helper at `419F10`.

The ledger records targeted regression coverage and identifies wrappers whose
delegated behavior still needs checking. Integrity-sensitive entries are
recorded at the wrapper boundary.
