# 0009. Configure system and BCS text encodings separately

**Status** — Accepted

## Context

A game can retain CP932 system programs and archive names while a translation
rebuilds the BCS string pool as GBK or UTF-8. BCS string instructions reference
null-terminated bytes by offset. The file provides no code-page declaration.
The same pool can contain dialogue, choices, and resource names.

## Decision

Read `config.toml` from the game directory, beside the archives. The
`[game]` table accepts two code pages:

```toml
[game]
system_nls = "sjis"
nls = "gbk"
```

- `system_nls` is the game-wide default code page. It defaults to `sjis`
  (Windows CP932) and applies to BP and other system strings, BCS header
  metadata, and ARC directory entry names.
- `nls` controls ordinary decoding of the BCS string pool, including dialogue,
  choices, and resource references stored there. It inherits `system_nls`
  when omitted.

Supported code pages are `sjis`, `gbk`, `big5`, and `utf8`. The engine reads the
configured code page directly. A missing file uses the defaults. A malformed
configuration or unsupported code page is a startup error.

The localized LOVEPICAL-POPPY! launchers declare their edition through the
`InitUtility_*` import from `util.dll`. The CN and TC editions use CP936 and
CP950 for graph text and as the fallback for `nls`. The runtime exposes the
selected archives under their untagged names when the script enumerates and
registers composite archives. BP control strings and ARC entry names retain
the configured `system_nls`.

Native execution retains BCS bytes at their original offsets. Typed reads
decode those bytes with `nls`, and guest string and block copies carry the
BCS code page when they copy a complete string. Formatting, history, and
conversion operations that use the source code page honor that metadata.
When a native instruction defines a specific input encoding, it decodes the
original bytes using the encoding required by that ABI. A native conversion
that explicitly produces UTF-8 records its result as UTF-8, including when
native UTF-8 mode is disabled. Fragment records preserve the message's
encoding and count bytes without splitting characters.

A block copy that omits the terminating zero carries neither the decoded
BCS string nor its encoding tag. The destination keeps the copied bytes.
In One Night After (BGI 1.689.1), the script appends the zero separately
and calls BP `strlen` before copying each byte into a display buffer.
[92:9C](../api/92.md#929c) probes this untagged message for UTF-8 before
falling back to CP932.

In Amairo Chocolate 2 (BGI 1.667.3), `Sys81:21` converts CP932 sentence keys
to UTF-8 before the translation lookup. It reads those keys as CP932 even
when `nls` is `gbk`. Ordinary BCS string reads in the same session use GBK.

The desktop command-line and environment encoding overrides apply to
`nls`. The hosted GBK switch remains a fallback for `nls` when that key
is absent.

## Consequences

The same game configuration works across desktop and hosted builds. Strings
read through the ordinary BCS path share one `nls` code page. For example, a
GBK resource reference in the BCS pool can name an entry in a CP932 ARC index.
The engine decodes each side using its own code page and looks up the
resulting Unicode name.
