# ethornell-rs

A Rust implementation of the Ethornell / BURIKO General Interpreter (BGI)
for playing visual novels.

[Download a release](https://github.com/xmoezzz/ethornell-rs/releases) ·
[Platform setup and build instructions](platform/README.md) ·
[Embed the engine](crates/ethornell-vm/EMBEDDING.md)

| Desktop · Title screen | Desktop · Dialogue | Web · Chrome |
|:---:|:---:|:---:|
| ![千の刃濤、桃花染の皇姫 体験版 title screen](images/desktop-title.jpg) | ![Character sprites and message window](images/desktop-scene.jpg) | ![The same game running in Chrome](images/web.jpg) |

## Play a game

On Windows, macOS, Linux or FreeBSD, open Ethornell and select the game
folder containing the `.arc` files. You can also pass the folder directly
from a terminal.

```sh
ethornell "/path/to/game"
```

To build and run from source, run this command in the repository root.

```sh
cargo run --release -p ethornell-cli -- "/path/to/game"
```

See the [platform guide](platform/README.md) for Android, iOS, web,
Nintendo Switch and PS Vita.

## Game configuration

If text appears garbled, create `config.toml` beside the game's `.arc` files.
This example uses GBK for translated dialogue and CP932 for the original
Japanese system files.

```toml
[game]
system_nls = "sjis"
nls = "gbk"
```

`system_nls` controls system text and archive filenames. `nls` controls
BCS scenario text. Both accept `sjis` (CP932), `gbk`, `big5` and `utf8`.
If a string fails to decode, the VM tries UTF-8, CP932, GBK and Big5 in that
order, skipping the encoding it already tried. This leaves the original
script bytes and offsets intact.

### Desktop fonts

Games with a font menu can select installed TrueType and OpenType families,
including faces in TTC and OTC collections. The two stock entries stay first.
For families with multiple names, the menu prefers Simplified Chinese, then
Traditional Chinese, Japanese and English. Other names recorded by the font
remain valid for lookup. Restart the game to pick up newly installed fonts.

Set `ETHORNELL_FONT` to a font file to choose the default face. If a selected
family is unavailable or lacks a character, the renderer tries the default
face and then other installed fonts for missing glyphs.

## Contributing

<p align="center">
  <img src="icon/crysirror.svg" width="120" height="120" alt="CrySirror logo">
</p>

This project is part of [CrySirror](https://github.com/xmoezzz/CrySirror).
Open issues and pull requests here for BGI fixes and improvements.
For new platform ports, use the CrySirror repository.

## License

[Mozilla Public License 2.0](LICENSE)
