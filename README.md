# ethornell-rs

`ethornell-rs` is a reimplementation of the Ethornell / BURIKO General Interpreter (a.k.a. "BGI") visual novel engine.

<table>
  <tr>
    <td width="50%" align="center">
      <img src="./images/desktop-title.jpg" width="100%"><br>
      <b>Desktop</b><br>
      <sub>千の刃濤、桃花染の皇姫 体験版 (BGI 1.622), title screen.</sub>
    </td>
    <td width="50%" align="center">
      <img src="./images/desktop-scene.jpg" width="100%"><br>
      <b>Desktop</b><br>
      <sub>Character sprites, face window and message window.</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="./images/web.jpg" width="100%"><br>
      <b>Web</b><br>
      <sub>The same game in Chrome (WebAssembly, WebGL2).</sub>
    </td>
    <td width="50%"></td>
  </tr>
</table>

The runtime detects the native game identifier from the comparison in
`system.arc:ipl._bp`. If detection is unavailable, the identifier falls back to
`Tayutama2TV`. For example:

```sh
cargo run -p ethornell-cli -- run --game /path/to/game
```

`--game` locates the resource archives, loose files, and user data.

Movie playback includes MPEG/BMV and MP4. MP4 supports H.264, VP9 and AV1 video
with AAC-LC audio through Rust decoders. No additional feature flags are needed.

Without arguments (a double-click), `ethornell` asks for the game folder;
`ethornell /path/to/sun_flower` plays it directly.

Builds for Windows (x86_64), Linux (x86_64 and AArch64),
macOS (a universal `Ethornell.app`), Android (APK), iOS (unsigned IPA), the
web (a static page), Nintendo Switch (NRO) and PS Vita (VPK) are published on
[GitHub Releases](https://github.com/xmoezzz/ethornell-rs/releases).
The `pre-release` entry follows `main`; `v*` tags publish versioned releases.
See [`platform/`](platform/README.md) for building and using each platform,
including the Android and iOS apps and the console ports.

The window uses the game's icon from `icon.png`, an `.ico` file, or the icon
resources embedded in its Windows executable, in that order.

## Embedding the VM

Copy [`crates/ethornell-vm`](crates/ethornell-vm) with its `deps/` directory
into your project, or point Cargo at the same directory in this checkout.
The default feature set exports `Vm`, `SysApi`, and the `archive`, `core`,
`image` and `script` modules without a window, GPU or audio backend.

For a host that owns the event loop, enable `runtime`.

```toml
[dependencies]
ethornell-vm = { path = "crates/ethornell-vm", features = ["runtime"] }
```

Create a session with `ethornell_vm::runtime::HostRuntime::create` and a
`HostConfig`. A desktop host can pass its own wgpu surface to
`ethornell_vm::render::Renderer::from_surface`, attach the renderer with
`attach_renderer`, then forward input and call `step` each frame.

| Feature | Adds |
| --- | --- |
| `runtime` | Game sessions, rendering, audio and movie playback |
| `desktop` | Window and launcher used by the separate `ethornell-cli` |
| `mobile` | Android JNI and iOS C interfaces |
| `web` | Browser worker bindings for WebAssembly |
| `console` | Native GPU interface for Switch and Vita |
| `nfs`, `smb` | Optional network resources on supported hosts |

Each platform feature enables `runtime`. The [platform build scripts](platform/README.md)
select the library format for each host. Ordinary Cargo dependencies build an rlib.

## Game configuration

An optional `config.toml` sits in the game directory beside its ARC files.
For a translation with GBK BCS strings and CP932 system files, use this example.

```toml
[game]
system_nls = "sjis"
nls = "gbk"
```

- `system_nls` is the default code page for system script strings and archive
  entry names. It defaults to `sjis` (CP932).
- `nls` is the code page for the BCS string pool. Use one encoding for the
  entire pool. When omitted, it uses the detected publisher default if
  available and otherwise inherits `system_nls`.

Both keys accept `sjis`, `gbk`, `big5`, and `utf8`. On Android and iOS, the launcher's
GBK preference supplies a per-game fallback when `nls` is omitted. A value in
`config.toml` takes precedence. See [ADR 0009](src/adr/0009-game-text-encodings.md)
for details.

When an executable cannot identify the native API set, the engine can use
BP scripts to select one. After a successful VM startup, the engine saves
the result as `api-profile-<fingerprint>.toml` in the writable user data
directory. The filename identifies the analyzed BP scripts and the analysis
revision. The file contains the selected `api-set` ID. See
[ADR 0010](src/adr/0010-bp-api-set-detection-cache.md) for platform paths.

When several API sets fit the scripts, you can select a verified one in the
game's `config.toml`. For Wonderful Everyday Steam build 2269636 discussed in
[#159](https://github.com/xmoezzz/ethornell-rs/issues/159), add this setting to
the existing `[game]` table.

```toml
[game]
api-set = "wonderful-everyday-steam-2269636"
```

The old ID `anipani` still works. Several game names can share one API set.
For example, `Magical Charming!`, `magicha`, `PrismRhythm` and `プリズムリズム`
select the same verified settings. ASCII case, whitespace, hyphens, underscores
and exclamation marks are optional. See the [game list](crates/ethornell-vm/src/runtime/known_game.rs)
for aliases. The engine checks your choice against the BP scripts. A confirmed
executable or resource profile takes precedence. Renaming the game directory
does not change detection.

## Claims
<p align="center">
  <img src="icon/crysirror.svg" width="160" height="160" alt="CrySirror logo">
</p>

This project belongs to `CrySirror` [project](https://github.com/xmoezzz/CrySirror), which is a unified engine backend for visual novels and 3D games. 

1. Bug fixes and improvements for the original Ethornell / BURIKO General Interpreter (a.k.a. "BGI") engine is acceptable in this repository. 

2. If you want to support a new platform (e.g. game console), please create an issue or pull request in the `CrySirror` repository instead of this one. 

## License

Licensed under the [Mozilla Public License 2.0](LICENSE).
