# BGI native API reference

Look up a call by its two hexadecimal bytes. The first selects the group and the second selects the operation. Search the group page for the full number, such as `90:56`.

**867 selectors** across 11 groups. **109** have multiple known variants. The 1.622 audit covers 741 of them. The other 126 come from earlier handlers, extensions and diagnostic tables.

| Group | Operations | Selectors | With multiple variants |
|:--|:--|--:|--:|
| [7F](7f.md) | [Sorting and buffers](7f.md) | 12 | 0 |
| [80](80.md) | [System, files and input](80.md) | 189 | 43 |
| [81](81.md) | [System services and streams](81.md) | 93 | 8 |
| [90](90.md) | [Graphics and controls](90.md) | 195 | 39 |
| [91](91.md) | [Effects, text and movies](91.md) | 113 | 4 |
| [92](92.md) | [Rendering and typography](92.md) | 47 | 1 |
| [A0](a0.md) | [Music and sound effects](a0.md) | 30 | 5 |
| [B0](b0.md) | [Windows, fonts and tools](b0.md) | 70 | 6 |
| [C0](c0.md) | [Particles and weather](c0.md) | 47 | 1 |
| [D0](d0.md) | [Maps, physics and routing](d0.md) | 58 | 0 |
| [E0](e0.md) | [Diagnostics](e0.md) | 13 | 2 |

## Reading the entries

Arguments appear in script order, first pushed first. **In → out** counts stack values consumed and returned immediately. **+ wait** means the handler can install a cooperative procedure. A result written through a pointer or delivered on completion does not count as an immediate stack value.

Parameter names precede their types. Where only the role of an argument is known, its type is left open.

Each selector has one entry. Each row describes one variant. Builds that share a variant appear together, with separate states when the evidence differs. For example, [90:56](90.md#9056) has three variants. Both 1.08 and 1.29 use the nine-argument blend.

Builds are examples. A game can mix handlers. Where the exact build is unknown, the table names the handler. **Extension** marks a call known to the VM with incomplete build information.

| State | Evidence |
|:--|:--|
| Verified | The [1.622 audit](../adr/0003-selector-audit.csv) marked this selector verified. This does not certify other builds. |
| Tested | A focused VM test exercises this form. It covers the tested arguments and effects. |
| Handler | The port has a dispatch path. Fidelity to the original has not been established for this entry. |
| Partial | The port implements part of the operation or records only the request. |
| Host | The outcome depends on a service supplied by the host. |
| Fallback | The portable path supplies a substitute result. |
| Unimplemented | The call is documented and the port has no handler for this variant yet. |
| Review | Evidence is incomplete or the implementation and reference disagree. |

## Recording a discovery

Update the group page in the same change that identifies a new call or variant. Keep one heading per selector. Add a row for a change in purpose, argument order, types, units, return values, wait behavior or side effects. Record the build or handler, implementation state and evidence. Mark a missing handler **Unimplemented** and unresolved behavior **Review**.

When another build uses a known variant, add its evidence to that row. Record capacity differences alongside the shared variant under [ADR 0012](../adr/0012-shared-api-capacities.md). A script call identifies the selector alone. Update the index counts when a selector is added or gains its second variant.

## Build evidence

**Script calls in** lists builds whose archived BP scripts contain the selector. Static use alone cannot establish which branches run. An omitted build has no recorded call site in this scan. The call catalog includes logic and diagnostic selectors. Use `call-catalog --all-registered` to include unused VM entries. A VM entry can be available to scripts even when a particular executable leaves its slot empty.

| BGI | Sample |
|:--|:--|
| 1.00 build 265.5 | Platinum Wind |
| 1.08 build 297.25 | Lamb |
| 1.29 build 337.2 | Purism × Egoist |
| 1.63 build 396.2 | Yoake Mae yori Ruriiro na |
| 1.64 build 398.3 | Nursery Rhyme |
| 1.494 | Prism Rhythm |
| 1.550 | Hanairo Heptagram (web trial) |
| 1.553.3 | Hanairo Heptagram (first edition) |
| 1.573.2 | Magical Charming! |
| 1.656.3 | Harem Kingdom |
| 1.689.1 | One Night After |

The [1.00 build 265.5 audit](../adr/wave-master-265-5-abi-audit.md) covers the stack and procedure descriptors of 205 native calls.

The following comparison counts nonempty slots in each executable, the slots with a VM argument and return contract, and distinct selectors in the BP scripts. A matching contract alone cannot establish behavior.

| Build | Sample | Executable slots | With a VM contract | Used in BP |
|:--|:--|--:|--:|--:|
| 1.656.2 | Amairo Chocolata | 780 | 780 | 398 |
| 1.687 | Triple Pairing | 840 | 840 | 424 |
| 1.689.1 | One Night After | 842 | 842 | 425 |

One Night After adds [90:3E](90.md#903e) and [B0:C9](b0.md#b0c9) to the table seen in Triple Pairing. Neither appears in the Japanese or Chinese BP scripts. Focused VM tests exercise both calls. Amairo Chocolata scripts reference [91:F6](91.md#91f6) even though the executable leaves that slot empty.

Additional comparisons come from [build detection](../../crates/ethornell-vm/src/runtime/native_profile.rs) and [dispatch contracts](../../crates/ethornell-vm/src/script/native_abi.rs). The 1.58 and 1.66 labels refer to builds 389.2 and 428.6. Fused refers to the BP layout found in builds such as 1.686.4 and 1.687. Earlier layouts can expose individual extensions.

This reference covers native group and selector pairs known to the port. Standalone BP instructions, BCS commands and external plugin functions have separate calling conventions. Undiscovered builds may add further forms.
