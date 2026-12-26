# BGI native API reference

Look up a call by its two hexadecimal bytes. The first selects the group and the second selects the operation. Search the group page for the full number, such as `90:56`.

**864 selectors** across 11 groups, with side-by-side comparisons for **87** of them. The 1.622 audit covers 741 of them. The other 123 come from earlier handlers, extensions and diagnostic tables. Each selector has one entry even when its meaning changes.

| Group | Operations | Selectors | With version comparisons |
|:--|:--|--:|--:|
| [7F](7f.md) | [Sorting and buffers](7f.md) | 12 | 0 |
| [80](80.md) | [System, files and input](80.md) | 189 | 37 |
| [81](81.md) | [System services and streams](81.md) | 93 | 5 |
| [90](90.md) | [Graphics and controls](90.md) | 194 | 28 |
| [91](91.md) | [Effects, text and movies](91.md) | 113 | 4 |
| [92](92.md) | [Rendering and typography](92.md) | 46 | 0 |
| [A0](a0.md) | [Music and sound effects](a0.md) | 30 | 4 |
| [B0](b0.md) | [Windows, fonts and tools](b0.md) | 69 | 6 |
| [C0](c0.md) | [Particles and weather](c0.md) | 47 | 1 |
| [D0](d0.md) | [Maps, physics and routing](d0.md) | 58 | 0 |
| [E0](e0.md) | [Diagnostics](e0.md) | 13 | 2 |

## Where versions disagree

| Selector | What to check |
|:--|:--|
| [`80:1C`](80.md#801c) | A key test, a six-argument cursor move and a class mask query share a number. |
| [`80:31`](80.md#8031) | Version 1.00 writes a file. Later handlers read a range from raw or decoded data. |
| [`80:80`](80.md#8080) | Some builds return only the load status. Others also push window coordinates. |
| [`90:1C`](90.md#901c) | Compare whole-image copying, scaled thumbnails and rectangle scaling. |
| [`90:43`](90.md#9043) | Two eight-argument forms disagree on the last value. It can be a mask parameter or transparency. |
| [`90:56`](90.md#9056) | The same number replaces a bitmap, blends two bitmaps or configures a single sprite. |
| [`91:98`](91.md#9198) | The four-, five- and six-argument text layouts place ruby settings in different slots. |
| [`C0:15`](c0.md#c015) | Both snow style calls read a pointer. Only the later form shifts the value. |

## Reading the entries

Arguments appear in script order, first pushed first. **In → out** counts stack values consumed and returned immediately. **+ wait** means the handler can install a cooperative procedure. A result written through a pointer or delivered on completion does not count as an immediate stack value.

Parameter names precede their types. Where only the role of an argument is known, its type is left open.

The first row describes the 1.622 reference where available. Each additional row replaces it for the indicated handler. Version numbers identify specific builds or examples, never a continuous range. A game can mix handlers. **Extension** means the VM defines the call but the available evidence does not identify every build that shipped it.

| State | Evidence |
|:--|:--|
| Verified | The [1.622 audit](../adr/0003-selector-audit.csv) marked this selector verified. This does not certify other builds. |
| Tested | A focused VM test exercises this form. It covers the tested arguments and effects. |
| Handler | The port has a dispatch path. Fidelity to the original has not been established for this entry. |
| Partial | The port implements part of the operation or records only the request. |
| Host | The outcome depends on a service supplied by the host. |
| Fallback | The portable path supplies a substitute result. |
| Review | Evidence is incomplete or the implementation and reference disagree. |

## Build evidence

**Script calls in** lists builds whose archived BP scripts contain the selector. Static use alone cannot establish which branches run. An omitted build has no recorded call site in this scan. The script scanner does not enumerate every diagnostic or logic entry.

| BGI | Sample |
|:--|:--|
| 1.00 build 265.5 | Platinum Wind |
| 1.08 build 297.25 | Lamb |
| 1.29 build 337.2 | Purism × Egoist |
| 1.63 build 396.2 | Yoake Mae yori Ruriiro na |
| 1.64 build 398.3 | Nursery Rhyme |
| 1.494 | Prism Rhythm |
| 1.573.2 | Magical Charming! |
| 1.656.3 | Harem Kingdom |
| 1.689.1 | One Night After |

Additional comparisons come from [build detection](../../crates/ethornell-vm/src/runtime/native_profile.rs) and [dispatch contracts](../../crates/ethornell-vm/src/script/native_abi.rs). The 1.58 and 1.66 labels refer to builds 389.2 and 428.6. Fused refers to the BP layout found in builds such as 1.686.4 and 1.687. Earlier layouts can expose individual extensions.

This reference covers native group and selector pairs known to the port. Standalone BP instructions, BCS commands and external plugin functions have separate calling conventions. Undiscovered builds may add further forms.
