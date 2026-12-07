# Platforms

The engine is the same Rust code everywhere. Desktop systems run it as the
`ethornell` program with its own window (winit); the mobile apps drive it
through the host-driven C ABI of `crates/ethornell-mobile`, and the web page
through the same host-driven runtime compiled to WebAssembly
(`crates/ethornell-web`).

| Platform | Directory | Package | Build |
| --- | --- | --- | --- |
| Windows | — | `ethornell.exe` | `cargo build --release -p ethornell-cli` |
| Linux | — | `ethornell` | `cargo build --release -p ethornell-cli` |
| FreeBSD | — | `ethornell` | `cargo build --release -p ethornell-cli` |
| macOS | `macos/` | `Ethornell.app` (universal) | `macos/package.sh` |
| Android | `android/` | APK | `android/build.sh` |
| iOS | `ios/` | app / IPA | `ios/build.sh` |
| Nintendo Switch | `switch/` | NRO | `switch/build.sh` |
| PS Vita | `vita/` | VPK | `vita/build.sh` |
| Web | `wasm/` | static page (zip) | `wasm/build.sh` |

CI builds all nine (`.github/workflows/release.yml`) and publishes them on
the releases page. See [Switch](switch/README.md) and
[PS Vita](vita/README.md) for setup and controls.

## Desktop

Start `ethornell` (or open `Ethornell.app`) without arguments and it asks for
the game folder; `ethornell <game folder>`, or a folder dropped on the
program, plays that game. The tools and options are under
`ethornell --help`; `ethornell run --game <folder>` is the full form.

On Linux and FreeBSD the folder dialog uses `zenity` or `kdialog`, and sound needs ALSA.
The macOS app is signed ad hoc: open it the first time with right-click >
Open.

## HiDPI text

HiDPI text is a launcher setting that is off by default. With a viewport scale
above 1×, it rasterizes text at a higher resolution and draws it in game
coordinates. The setting applies when starting a game.

- Desktop: pass `--hidpi-text` to `ethornell`. Use `--hidpi-text=false` to force it off.
- macOS bundle: set `hidpi_text = true` in `platform/macos/launcher.toml`
  before packaging. The packager places it at
  `Ethornell.app/Contents/Resources/launcher.toml`. Command-line values
  override the bundle default.
- iOS and Android: use **HiDPI text** on the game list. The app remembers
  the setting across launches.
- Web: use **HiDPI text** under **Options**. The browser stores it for the
  launcher site.
- Switch and PS Vita: set `hidpi_text = true` in the launcher's
  `launcher.toml`, beside its `saves` folder. The paths are
  `sdmc:/switch/ethornell/launcher.toml` and
  `ux0:data/ethornell/launcher.toml`, respectively.

## Mobile

`android/README.md` and `ios/README.md` (the web page: `wasm/README.md`). Both apps keep a list of imported
games, store saves apart from the game files, and map touches to the mouse:
a tap is a left click, a two-finger tap a right click, a two-finger drag the
wheel.
