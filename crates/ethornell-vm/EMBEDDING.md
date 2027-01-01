# Embedding Ethornell

Use the same VM as the standalone player. The host owns the event loop,
window, input devices, audio output and storage. The VM handles game logic,
asset lookup, native saves, composition and mixing.

```toml
[dependencies]
ethornell-vm = { git = "https://github.com/xmoezzz/ethornell-rs", default-features = false, features = ["embedded"] }
```

Commit the host's `Cargo.lock`. Run `cargo update -p ethornell-vm` to pick up
upstream changes and run the host's integration tests before committing the
new lockfile. For local development, replace `git` with
`path = "../ethornell-rs/crates/ethornell-vm"` relative to the host manifest.

The `embedded` feature excludes winit, CPAL and Ruffle. Add `flash` for the
Ruffle backend on supported targets. The existing `runtime` feature includes
`embedded`, `flash` and `device-audio`. Embedded constructors always use
host PCM or silent output, even when another crate enables desktop audio.

## Start a session

The [first-frame example](examples/embedded.rs) uses only the public API.
On Unix systems with directory descriptors, pass the game directory and
a separate existing directory for saves.

```sh
cargo run -p ethornell-vm --no-default-features --features embedded --example embedded -- /path/to/game /path/to/saves
```

- Use `HostRuntime::create_embedded(HostConfig::new(game, saves))` for local
  files. Use `create_with_bootstrap` to specify an `archive:entry` or loose
  script. The default `system.arc:ipl._bp` enables native locale selection.
- Use `create_with_storage` for host-managed storage, including Windows and
  remote files. Pass a config, bootstrap string, resource provider, save
  store and the initial list of saved paths and bytes. Each session needs
  its own writable store. Keep the host's storage available until drop.
- To supply a font, set `font_data` and `font_face_index` on the config.
  Font bytes take precedence over `font_path` and automatic discovery.

The [integration tests](tests/embedded.rs) show both storage traits in
`ethornell_vm::runtime::hosted_files`. Implement `ResourceFiles::list` with
relative slash-separated names and byte lengths. Return a seekable
`ArchiveSource` from `open` so the engine can read part of an archive.
`UserStore::persist` receives each changed file or `None` for deletion.
Override `try_persist` to report write failures and `persist_cache` if cache
writes need separate treatment. For games that save to custom paths
under the install root, return true from `UserStore::overlay_install_root`.
This redirects native user-file operations to private storage. It leaves
the resource provider read-only.

Hosts can opt into installed font selection with
`ResourceFiles::allow_system_fonts`. To apply indexed loose translation files
before matching archive entries, enable `ResourceFiles::prefer_loose_resources`.
These settings default to false and are scoped to the session. The resource
provider stays read-only. Save routing and backups belong to the host's
`UserStore`.

## Drive the game

1. Call `step(now_ns)` with an absolute monotonic timestamp in nanoseconds.
   The first call sets the clock origin. Use `pause(1)` to suspend and
   `pause(0)` to resume.
2. Send `input(kind, x, y, code, value)` in logical game coordinates from
   `logical_size()`, including when the GPU target is scaled. Kinds 1–7
   represent motion, button down, button up, key down, key up, wheel and
   cancel. Button 1 is left click. Key code 13 is Enter.
3. Drain `take_pcm()` after every step, even when the image is unchanged.
   It returns accumulated stereo pairs of f32 samples at 48 kHz. Set
   `silent = true` to run without mixing.
   A host with an independent audio clock can call `take_pcm_renderer()`
   once at startup and pull stereo samples through `PcmRenderer::render`
   while the VM is busy. After a successful transfer, stepping the VM
   no longer produces PCM for `take_pcm()`.
4. Drain `poll_event()`. Kind 1 reports status, 3 signals closure and 4
   updates the window title. Answer confirmation requests (2) with
   `complete_request`. Read a dialog (5) with `request_payload` and return
   the JSON response through `complete_dialog` using the same request ID.
5. To exit, call `request_close()` and keep stepping and handling requests
   so the game can run its own close procedure. Drop the session after
   `is_closed()` returns true. A game can cancel the close.

## Present a frame

The default CPU path returns the latest changed RGBA frame from
`take_frame()`. Keep the previous image when it returns `None`.

For direct rendering with wgpu 30.0.1, call
`attach_graphics(&device, &queue, format, width, height)`. After stepping,
call `render_to(&view, &mut encoder)` with a matching single-sample render
attachment. Hosts retaining a complete game texture can skip encoding when
`needs_render()` is false. Keep stepping, handling events and mixing audio.
Always encode when a fresh destination needs contents. Append any host
overlays, submit the encoder and present in the host. Call
`resize_surface` when the target size changes. Use
`detach_graphics()` to resume CPU output.
