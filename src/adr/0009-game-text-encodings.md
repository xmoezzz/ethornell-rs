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
  (Windows CP932) and applies to system strings and ARC directory names.
  Engine interfaces whose ABI defines a particular encoding keep that encoding.
- `nls` applies when reading the BCS string pool. It inherits `system_nls`
  when omitted. BCS header metadata follows `system_nls`. BP strings and ARC
  directory names are outside the scope of `nls`.

Supported code pages are `sjis`, `gbk`, and `utf8`. The engine reads the
configured code page directly. A missing file uses the defaults. A malformed
configuration or unsupported code page is a startup error.

Native execution retains BCS bytes at their original offsets. Typed reads
decode those bytes with the resource's code page. Guest string and block
copies carry that code page when they copy a complete string. Native string conversion,
formatting, and history operations use the code page associated with the
source bytes. A native conversion that explicitly produces UTF-8 records
that result as UTF-8, including when native UTF-8 mode is disabled.
Fragment records preserve the message's encoding and count bytes without
splitting characters.

The desktop command-line and environment encoding overrides apply to
`nls`. The hosted GBK switch remains a fallback for `nls` when that key
is absent.

For a translation that replaces only some scripts, `[game.script_nls]` can
override `nls` for individual BCS resources. Its keys are the archive entry
names, including any extension. Lookup is ASCII case-insensitive. Resources
without an entry inherit the scenario default.

## Consequences

The same game configuration works across desktop and hosted builds. A BCS pool
that mixes code pages within one file cannot be represented by a single
`nls` setting. A translation that rebuilds the pool must encode its resource
references in the same code page as the rest of that pool. Resolved Unicode
names are looked up in the independently decoded archive index.
