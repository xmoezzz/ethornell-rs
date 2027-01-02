use super::*;
use winit::application::ApplicationHandler;
use winit::data_transfer::TypeHint;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{
    ButtonSource, ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent,
};
use winit::event_loop::DndAction;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{ModifiersState, PhysicalKey};
use winit::monitor::Fullscreen;
use winit::window::{
    ImeCapabilities, ImeEnableRequest, ImeRequest, ImeRequestData, ImeRequestError, Window,
    WindowAttributes, WindowId,
};

struct Graphics {
    renderer: Renderer<'static>,
    window: Arc<dyn Window>,
    texture: Option<TextureHandle>,
    graph_textures: BTreeMap<String, CachedGraphTexture>,
    presenter: frame_presenter::GpuPresenter,
    /// The game size the window was last fitted to.
    fitted_game_size: Option<(i32, i32)>,
    /// Last time monitor geometry/refresh rate was polled from the OS.
    last_monitor_sync: Option<Instant>,
    scheduled_redraw: bool,
    occluded: bool,
    ime: Option<EditIme>,
    paste: EditPaste,
}

/// Tracks the control registered with the window, independently of whether
/// the OS is currently composing a character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EditIme {
    generation: u64,
    position: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
}

impl EditIme {
    fn new(generation: u64, (x, y, w, h): (f32, f32, f32, f32)) -> Self {
        Self {
            generation,
            position: PhysicalPosition::new(x.round() as i32, y.round() as i32),
            size: PhysicalSize::new(w.round().max(1.) as u32, h.round().max(1.) as u32),
        }
    }

    fn sync(
        current: &mut Option<Self>,
        target: Option<Self>,
        mut request: impl FnMut(ImeRequest) -> std::result::Result<(), ImeRequestError>,
    ) {
        if *current == target {
            return;
        }
        if current.is_some() && current.map(|c| c.generation) != target.map(|c| c.generation) {
            let _ = request(ImeRequest::Disable);
            *current = None;
        }
        let Some(next) = target else { return };
        let data =
            ImeRequestData::default().with_cursor_area(next.position.into(), next.size.into());
        let change = if current.is_some() {
            ImeRequest::Update(data)
        } else {
            let capabilities = ImeCapabilities::new().with_cursor_area();
            let Some(enable) = ImeEnableRequest::new(capabilities, data) else {
                return;
            };
            ImeRequest::Enable(enable)
        };
        match request(change) {
            Ok(()) => *current = target,
            Err(ImeRequestError::NotEnabled) => *current = None,
            Err(error) => tracing::debug!(%error, "edit control IME request failed"),
        }
    }

    fn handle(&self, api: &mut RuntimeTraceApi, event: Ime) {
        // Focus and visibility can change between two redraws. Never forward a
        // late commit to another control or to a newly focused inspector.
        if api.native_edit_ime_target().map(|(id, _)| id) != Some(self.generation) {
            return;
        }
        match event {
            Ime::Preedit(text, _) => api.set_native_edit_preedit(text),
            Ime::Commit(text) => {
                api.clear_native_edit_preedit();
                api.append_native_edit_text(&text);
            }
            Ime::Disabled => api.clear_native_edit_preedit(),
            _ => {}
        }
    }
}

#[derive(Default)]
struct EditPaste {
    modifiers: ModifiersState,
    consumed_v: bool,
}

impl EditPaste {
    fn press(
        &mut self,
        api: &mut RuntimeTraceApi,
        code: KeyCode,
        synthetic: bool,
        read: impl FnOnce() -> Option<String>,
    ) -> bool {
        if code != KeyCode::KeyV {
            return false;
        }
        let shortcut = self.modifiers.control_key()
            || (cfg!(target_os = "macos") && self.modifiers.meta_key());
        self.consumed_v = shortcut && !self.modifiers.alt_key() && api.native_edit_is_focused();
        // Focus restoration can synthesize key presses. Only a real shortcut
        // outside an active IME composition should access the clipboard.
        if self.consumed_v && !synthetic && !api.handle_native_edit_key(code)
            && let Some(text) = read()
        {
            api.append_native_edit_text(&text);
        }
        self.consumed_v
    }

    fn release(&mut self, code: KeyCode) -> bool {
        // The modifier may have been released first.
        code == KeyCode::KeyV && std::mem::take(&mut self.consumed_v)
    }
}

fn clipboard_text() -> Option<String> {
    arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard.get_text())
        .ok()
}

struct WindowApp {
    title: String,
    image: Option<DecodedImage>,
    text: Option<String>,
    image_size: Option<(u32, u32)>,
    runtime: Option<RuntimeEngine>,
    hidpi_text: bool,
    startup: Option<WindowStartup>,
    graphics: Option<Graphics>,
    audio: Option<AudioSystem>,
    cursor_surface_pos: Option<(f32, f32)>,
    pending_input_events: VecDeque<RuntimeInputEvent>,
    pending_drop: Option<winit::event_loop::AsyncRequestSerial>,
    frame_pacing: RuntimeFramePacing,
    next_frame: Instant,
    next_poll: Option<Instant>,
    host_clock_origin: Instant,
    last_engine_clock_ms: u64,
    last_audio_clock_ms: u64,
    frame_index: usize,
    input_script: Option<HeadlessInputScript>,
    trackpad_scroll: TrackpadScroll,
    /// Alt is held: keys go out as WM_SYSKEYDOWN/WM_SYSKEYUP.
    alt_held: bool,
    failure: Arc<Mutex<Option<String>>>,
    fonts: Option<WindowFonts>,
}

type WindowStartup = Box<dyn FnOnce() -> Result<Option<WindowLaunch>>>;

/// Logical points of trackpad travel that make one wheel notch.
const TRACKPAD_POINTS_PER_NOTCH: f64 = 32.0;
/// macOS starts the momentum of a swipe right after the fingers lift, and
/// winit reports both a touch and a momentum as `Started`: a start this
/// soon after a lift is momentum.
const TRACKPAD_MOMENTUM_START: Duration = Duration::from_millis(60);

/// Turns trackpad scrolling into wheel notches. The target takes each
/// WM_MOUSEWHEEL as one step (a line, a log entry), while a trackpad sends
/// a stream of small pixel deltas and, after the fingers lift, momentum.
/// Counting every event as a notch made a short swipe scroll the log by
/// dozens of entries, and its momentum ran on past the end of the log,
/// which the game takes as closing it. Finger travel now adds up to one
/// notch per `TRACKPAD_POINTS_PER_NOTCH`, and momentum is left out.
#[derive(Debug, Default)]
struct TrackpadScroll {
    travel: f64,
    momentum: bool,
    lifted_at: Option<Instant>,
}

impl TrackpadScroll {
    /// Wheel notches for one pixel delta of `points` logical points
    /// (positive up, like a wheel), signed.
    fn notches(&mut self, points: f64, phase: TouchPhase, now: Instant) -> i32 {
        match phase {
            TouchPhase::Started => {
                self.momentum = self.lifted_at.take().is_some_and(|lifted| {
                    now.saturating_duration_since(lifted) <= TRACKPAD_MOMENTUM_START
                });
                self.travel = 0.0;
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                if !self.momentum {
                    self.lifted_at = Some(now);
                }
                self.momentum = false;
                self.travel = 0.0;
                return 0;
            }
            TouchPhase::Moved => {}
        }
        if self.momentum {
            return 0;
        }
        self.travel += points;
        let notches = (self.travel / TRACKPAD_POINTS_PER_NOTCH).trunc();
        self.travel -= notches * TRACKPAD_POINTS_PER_NOTCH;
        notches as i32
    }
}

impl ApplicationHandler for WindowApp {
    fn can_create_surfaces(&mut self, target: &dyn ActiveEventLoop) {
        if self.graphics.is_some() {
            return;
        }
        if let Some(startup) = self.startup.take() {
            match startup() {
                Ok(Some(launch)) => {
                    if let Err(error) = self.apply_launch(launch) {
                        *self.failure.lock().unwrap() = Some(error.to_string());
                        target.exit();
                        return;
                    }
                }
                Ok(None) => {
                    target.exit();
                    return;
                }
                Err(error) => {
                    *self.failure.lock().unwrap() = Some(error.to_string());
                    target.exit();
                    return;
                }
            }
        }
        match self.create_graphics(target) {
            Ok(graphics) => self.graphics = Some(graphics),
            Err(error) => {
                *self.failure.lock().unwrap() = Some(error.to_string());
                target.exit();
            }
        }
    }

    fn destroy_surfaces(&mut self, _target: &dyn ActiveEventLoop) {
        if let Some(graphics) = self.graphics.as_mut() {
            EditIme::sync(&mut graphics.ime, None, |request| {
                graphics.window.request_ime_update(request)
            });
        }
        if let Some(runtime) = self.runtime.as_mut() {
            runtime.api.clear_native_edit_preedit();
        }
        self.graphics = None;
    }

    fn window_event(&mut self, target: &dyn ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Self {
            graphics,
            runtime,
            text,
            image_size,
            audio,
            cursor_surface_pos,
            pending_input_events,
            pending_drop,
            frame_pacing,
            next_frame,
            next_poll,
            host_clock_origin,
            last_engine_clock_ms,
            last_audio_clock_ms,
            frame_index,
            input_script,
            trackpad_scroll,
            alt_held,
            failure,
            ..
        } = self;
        let Some(Graphics {
            renderer,
            window,
            texture,
            graph_textures,
            presenter,
            fitted_game_size,
            last_monitor_sync,
            scheduled_redraw,
            occluded,
            ime,
            paste,
        }) = graphics.as_mut()
        else {
            return;
        };
        if id != window.id() {
            return;
        }
        match event {
            WindowEvent::CloseRequested => {
                let allow_native_close = runtime
                    .as_mut()
                    .is_none_or(|runtime| runtime.api.handle_host_window_close("window"));
                if allow_native_close {
                    target.exit();
                }
            }
            WindowEvent::Occluded(hidden) if cfg!(target_os = "macos") => {
                *occluded = hidden;
                if !hidden {
                    renderer.invalidate_presentation();
                }
            }
            WindowEvent::SurfaceResized(size) => {
                *last_monitor_sync = None;
                renderer.resize(size.width, size.height);
                if let Some(runtime) = runtime.as_mut() {
                    runtime.api.window_surface_width = size.width.min(i32::MAX as u32) as i32;
                    runtime.api.window_surface_height = size.height.min(i32::MAX as u32) as i32;
                }
            }
            WindowEvent::Moved(position) => {
                *last_monitor_sync = None;
                // WM_WINDOWPOSCHANGING: while Sys81:65 is set, a windowed game
                // window is put back at the centre of its monitor
                // (sub_461B40).
                if let Some(runtime) = runtime.as_ref()
                    && runtime.api.window_center_lock != 0
                    && window.fullscreen().is_none()
                    && let Some(monitor) = window.current_monitor()
                    && let Some(mode) = monitor.current_video_mode()
                {
                    let origin = monitor.position().unwrap_or_default();
                    let size = window.outer_size();
                    let x = origin.x + (mode.size().width as i32 - size.width as i32) / 2;
                    let y = origin.y + (mode.size().height as i32 - size.height as i32) / 2;
                    if (position.x, position.y) != (x, y) {
                        window.set_outer_position(PhysicalPosition::new(x, y).into());
                    }
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                paste.modifiers = modifiers.state();
            }
            WindowEvent::Focused(focused) => {
                // Alt+Tab away delivers the Alt release to the other window,
                // so a stale flag would turn the next Enter into Alt+Enter.
                *alt_held = false;
                if !focused {
                    *paste = EditPaste::default();
                }
                if let Some(runtime) = runtime.as_mut() {
                    runtime
                        .api
                        .sync_host_window_state(focused, window.is_minimized().unwrap_or(false));
                    if !focused {
                        runtime.api.clear_native_edit_preedit();
                        EditIme::sync(ime, None, |request| window.request_ime_update(request));
                    }
                    if !focused && runtime.api.input_requires_focus {
                        pending_input_events.clear();
                        runtime.api.pending_input_state = None;
                        runtime.api.pending_input_descriptor = None;
                        runtime.api.pending_click = None;
                        runtime.api.pending_object_state = None;
                        runtime.api.input_down_descriptors.clear();
                        runtime.api.input_down_reported.clear();
                        runtime.api.mouse_pressed = false;
                        runtime.api.finish_graph_knob_drag();
                    }
                }
            }
            WindowEvent::Ime(event) => {
                if let (Some(ime), Some(runtime)) = (ime.as_ref(), runtime.as_mut()) {
                    ime.handle(&mut runtime.api, event);
                }
            }
            WindowEvent::DragEntered { id, .. } => {
                if runtime
                    .as_ref()
                    .is_some_and(|runtime| runtime.api.native_system.drag_drop_enabled)
                    && target
                        .data_transfer(id)
                        .is_ok_and(|data| data.has_type(&TypeHint::UriList))
                {
                    let _ = target.set_valid_dnd_actions(id, &[DndAction::Copy]);
                }
            }
            WindowEvent::DragDropped { id, .. } => {
                if runtime
                    .as_ref()
                    .is_some_and(|runtime| runtime.api.native_system.drag_drop_enabled)
                {
                    *pending_drop = target.fetch_data_transfer(id, &TypeHint::UriList).ok();
                }
            }
            WindowEvent::DataTransferReceived { serial, value, .. } => {
                if *pending_drop == Some(serial) {
                    *pending_drop = None;
                    if let Some(runtime) = runtime.as_mut()
                        && runtime.api.native_system.drag_drop_enabled
                        && let Ok(paths) = value.try_as_file_paths()
                    {
                        // WM_DROPFILES (sub_499930): event {16, 0, 0}, then
                        // sub_464010 keeps the first path when there is one.
                        runtime.api.queued_system_events.push_back([16, 0, 0]);
                        if !paths.is_empty() {
                            runtime.api.dropped_files = paths
                                .iter()
                                .map(|path| path.to_string_lossy().into_owned())
                                .collect();
                        }
                    }
                }
            }
            WindowEvent::PointerMoved { position, .. } => {
                *cursor_surface_pos = Some((position.x as f32, position.y as f32));
                let cursor_game_pos =
                    renderer.surface_to_game_point(position.x as f32, position.y as f32);
                if runtime.is_some()
                    && let Some((x, y)) = cursor_game_pos
                {
                    queue_runtime_input_event(
                        pending_input_events,
                        RuntimeInputEvent::MouseMove { x, y },
                    );
                }
            }
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        physical_key: PhysicalKey::Code(code),
                        state: ElementState::Pressed,
                        text,
                        repeat,
                        ..
                    },
                is_synthetic,
                ..
            } => {
                if matches!(code, KeyCode::AltLeft | KeyCode::AltRight) {
                    *alt_held = true;
                }
                let modeless_consumed = runtime
                    .as_ref()
                    .is_some_and(|runtime| runtime.api.has_visible_user_modeless_dialog());
                let edit_consumed = runtime.as_mut().is_some_and(|runtime| {
                    paste.press(&mut runtime.api, code, is_synthetic, clipboard_text)
                        || runtime.api.handle_native_edit_key(code)
                        || text
                            .as_deref()
                            .is_some_and(|text| runtime.api.append_native_edit_text(text))
                });
                if !edit_consumed
                    && !modeless_consumed
                    && let Some(descriptor) = input_descriptor_for_keycode(code)
                {
                    if runtime.is_some() {
                        // Windows delivers Alt, F10 and keys pressed while Alt
                        // is held as WM_SYSKEYDOWN.
                        let event = if *alt_held || descriptor == 0x79 {
                            RuntimeInputEvent::SysKeyPress { descriptor, repeat }
                        } else {
                            RuntimeInputEvent::KeyPress { descriptor }
                        };
                        queue_runtime_input_event(pending_input_events, event);
                    }
                    tracing::info!(descriptor, "keyboard advance");
                }
            }
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        physical_key: PhysicalKey::Code(code),
                        state: ElementState::Released,
                        ..
                    },
                ..
            } => {
                if paste.release(code) {
                    return;
                }
                let system = *alt_held || code == KeyCode::F10;
                if matches!(code, KeyCode::AltLeft | KeyCode::AltRight) {
                    *alt_held = false;
                }
                if let Some(descriptor) = input_descriptor_for_keycode(code)
                    && let Some(runtime) = runtime.as_mut()
                    && !runtime.api.has_visible_user_modeless_dialog()
                {
                    let event = if system {
                        RuntimeInputEvent::SysKeyRelease { descriptor }
                    } else {
                        RuntimeInputEvent::KeyRelease { descriptor }
                    };
                    queue_runtime_input_event(pending_input_events, event);
                }
            }
            WindowEvent::MouseWheel { delta, phase, .. } => {
                if let MouseScrollDelta::LineDelta(x, _) = delta
                    && x != 0.0
                    && runtime.is_some()
                {
                    queue_runtime_input_event(
                        pending_input_events,
                        RuntimeInputEvent::MouseHorizontalWheel { delta_x: x },
                    );
                }
                let (delta_y, count) = match delta {
                    MouseScrollDelta::LineDelta(_, y) => (y, 1),
                    MouseScrollDelta::PixelDelta(position) => {
                        let points = position.y / window.scale_factor();
                        let notches = trackpad_scroll.notches(points, phase, Instant::now());
                        (notches.signum() as f32, notches.unsigned_abs())
                    }
                    _ => return,
                };
                if delta_y != 0.0 && runtime.is_some() {
                    for _ in 0..count {
                        queue_runtime_input_event(
                            pending_input_events,
                            RuntimeInputEvent::MouseWheel { delta_y },
                        );
                    }
                }
            }
            WindowEvent::PointerButton {
                state: ElementState::Pressed,
                button: ButtonSource::Mouse(MouseButton::Left),
                position,
                ..
            } => {
                *cursor_surface_pos = Some((position.x as f32, position.y as f32));
                let cursor_game_pos =
                    renderer.surface_to_game_point(position.x as f32, position.y as f32);
                if let Some(runtime) = runtime.as_mut() {
                    if let Some((x, y)) = cursor_game_pos.or(runtime.api.mouse_pos) {
                        if !runtime.api.handle_user_modeless_pointer(x, y, true) {
                            queue_runtime_input_event(
                                pending_input_events,
                                RuntimeInputEvent::MousePress { x, y },
                            );
                        }
                    } else {
                        tracing::warn!("mouse press ignored before a cursor position was observed");
                    }
                }
                tracing::info!(?cursor_game_pos, "mouse advance");
            }
            WindowEvent::PointerButton {
                state: ElementState::Released,
                button: ButtonSource::Mouse(MouseButton::Left),
                position,
                ..
            } => {
                *cursor_surface_pos = Some((position.x as f32, position.y as f32));
                let cursor_game_pos =
                    renderer.surface_to_game_point(position.x as f32, position.y as f32);
                if let Some(runtime) = runtime.as_mut() {
                    if let Some((x, y)) = cursor_game_pos.or(runtime.api.mouse_pos) {
                        if !runtime.api.handle_user_modeless_pointer(x, y, false) {
                            queue_runtime_input_event(
                                pending_input_events,
                                RuntimeInputEvent::MouseRelease { x, y },
                            );
                        }
                    } else {
                        tracing::warn!(
                            "mouse release ignored before a cursor position was observed"
                        );
                    }
                }
            }
            WindowEvent::PointerButton {
                state,
                button:
                    ButtonSource::Mouse(
                        button @ (MouseButton::Right
                        | MouseButton::Middle
                        | MouseButton::Back
                        | MouseButton::Forward),
                    ),
                position,
                ..
            } => {
                // WndProc descriptors: right 2, middle 4, XBUTTON1 5, XBUTTON2 6.
                let descriptor = match button {
                    MouseButton::Right => 2,
                    MouseButton::Middle => 4,
                    MouseButton::Back => 5,
                    _ => 6,
                };
                *cursor_surface_pos = Some((position.x as f32, position.y as f32));
                let cursor_game_pos =
                    renderer.surface_to_game_point(position.x as f32, position.y as f32);
                if let Some(runtime) = runtime.as_mut()
                    && let Some((x, y)) = cursor_game_pos.or(runtime.api.mouse_pos)
                {
                    queue_runtime_input_event(
                        pending_input_events,
                        if state == ElementState::Pressed {
                            RuntimeInputEvent::ButtonPress {
                                button: descriptor,
                                x,
                                y,
                            }
                        } else {
                            RuntimeInputEvent::ButtonRelease {
                                button: descriptor,
                                x,
                                y,
                            }
                        },
                    );
                }
            }
            WindowEvent::RedrawRequested => {
                if !std::mem::take(scheduled_redraw) {
                    renderer.invalidate_presentation();
                }

                // The shared scheduler resolves BP deadlines within the
                // elapsed host interval before requesting a scene sample.
                let mut yielded = false;
                let frame_now = Instant::now();
                frame_pacing.between_samples = frame_now < *next_frame;
                if !frame_pacing.between_samples {
                    *frame_index = frame_index.saturating_add(1);
                    while *next_frame <= frame_now {
                        *next_frame += Duration::from_millis(NATIVE_TICK_MS);
                    }
                }
                let host_clock_ms = frame_now
                    .saturating_duration_since(*host_clock_origin)
                    .as_millis()
                    .min(u128::from(u64::MAX)) as u64;
                let raw_elapsed_ms = host_clock_ms.saturating_sub(*last_engine_clock_ms);
                *last_engine_clock_ms = host_clock_ms;
                // sub_499290 drops gaps above the Sys81:04 threshold in
                // `run_frame`.
                let elapsed_ms = raw_elapsed_ms;
                let audio_elapsed_ms = host_clock_ms.saturating_sub(*last_audio_clock_ms);
                *last_audio_clock_ms = host_clock_ms;
                if let Some(runtime) = runtime.as_mut() {
                    let focused = runtime.api.window_focused;
                    runtime
                        .api
                        .sync_host_window_state(focused, window.is_minimized().unwrap_or(false));
                    // A stable session-local token, never the OS window pointer.
                    runtime.api.portable_window_identity = 1;
                    let should_sync_monitors = last_monitor_sync
                        .is_none_or(|synced| frame_now.saturating_duration_since(synced) >= Duration::from_secs(1));
                    if should_sync_monitors {
                        *last_monitor_sync = Some(frame_now);
                        // GetAdapterDisplayMode (dword_5177C0..C8): the monitor's
                        // size and refresh rate (sub_45E9E0).
                        let video_mode = window
                            .current_monitor()
                            .and_then(|monitor| monitor.current_video_mode());
                        runtime.api.performance_profile.refresh_rate = video_mode
                            .as_ref()
                            .and_then(|mode| mode.refresh_rate_millihertz())
                            .map_or(0, |rate| (u32::from(rate) + 500) / 1000);
                        if let Some(mode) = video_mode.as_ref() {
                            runtime.api.desktop_display_size = (mode.size().width, mode.size().height);
                        }
                        // EnumDisplayMonitors (dword_566854) and the current
                        // monitor for sub_46FE90 / sub_461B40.
                        let monitor_rect = |monitor: &winit::monitor::MonitorHandle| {
                            let origin = monitor.position()?;
                            let size = monitor.current_video_mode()?.size();
                            Some([origin.x, origin.y, origin.x + size.width as i32, origin.y + size.height as i32])
                        };
                        runtime.api.monitor_rects =
                            window.available_monitors().filter_map(|monitor| monitor_rect(&monitor)).collect();
                        runtime.api.current_monitor_rect =
                            window.current_monitor().and_then(|monitor| monitor_rect(&monitor));
                    }
                    if let Ok(position) = window.outer_position() {
                        runtime.api.window_outer_position = (position.x, position.y);
                    }
                    let (outer, inner) = (window.outer_size(), window.surface_size());
                    runtime.api.window_decoration_size = (
                        outer.width.saturating_sub(inner.width) as i32,
                        outer.height.saturating_sub(inner.height) as i32,
                    );
                    let frame_report = runtime_frontend::drive_runtime_frame(
                        runtime,
                        pending_input_events,
                        input_script,
                        *frame_pacing,
                        // sub_499290 returns the frozen time inside a pause
                        // section that froze the clock.
                        if runtime.api.engine_clock_frozen { 0 } else { elapsed_ms },
                        audio_elapsed_ms,
                        audio.as_mut(),
                        "window",
                    );
                    let raster_error = snapshot::take_raster_error().or_else(|| {
                        snapshot::take_missing_glyphs()
                            .then(|| "font lacks required CPU text glyphs".to_owned())
                    });
                    if let Some(error) = raster_error {
                        if let Ok(mut slot) = failure.lock() {
                            *slot = Some(error);
                        }
                        target.exit();
                        return;
                    }
                    renderer.set_presentation_scale(runtime.api.presentation_scale());
                    if runtime.api.screen_width > 0 && runtime.api.screen_height > 0 {
                        renderer.set_virtual_size(
                            runtime.api.screen_width as f32,
                            runtime.api.screen_height as f32,
                        );
                        // A window, not full screen: size it to the game once
                        // per game size (the target's window is the game's
                        // size), shrunk to fit the screen. The player may
                        // resize it afterwards.
                        let game_size = (runtime.api.screen_width, runtime.api.screen_height);
                        if runtime.api.window_mode == 0 && *fitted_game_size != Some(game_size) {
                            *fitted_game_size = Some(game_size);
                            let screen = window.current_monitor().and_then(|monitor| {
                                let scale = monitor.scale_factor();
                                let mode = monitor.current_video_mode()?;
                                Some((
                                    f64::from(mode.size().width) / scale,
                                    f64::from(mode.size().height) / scale,
                                ))
                            });
                            let (width, height) = fitted_window_size(
                                (game_size.0 as u32, game_size.1 as u32),
                                screen,
                            );
                            if let Some(size) = window.request_surface_size(
                                winit::dpi::LogicalSize::new(width, height).into(),
                            ) {
                                renderer.resize(size.width, size.height);
                                runtime.api.window_surface_width =
                                    size.width.min(i32::MAX as u32) as i32;
                                runtime.api.window_surface_height =
                                    size.height.min(i32::MAX as u32) as i32;
                            }
                        }
                    }
                    if frame_report.scheduler_passes != 0 {
                        *next_poll = None;
                        yielded = frame_report.yields != 0 && frame_report.can_resume();
                    }
                    let last_report = frame_report.last_report;
                    if std::mem::take(&mut runtime.api.pending_window_close_request)
                        && runtime.api.handle_host_window_close("Sys80:69")
                    {
                        target.exit();
                        return;
                    }
                    if let Some(resizable)=runtime.api.pending_window_resizable.take() {window.set_resizable(resizable);}
                    if let Some(title) = runtime.api.pending_window_title.take() {
                        window.set_title(&title);
                    }
                    if let Some((x, y)) = runtime.api.pending_window_position.take() {
                        window.set_outer_position(PhysicalPosition::new(x as f64, y as f64).into());
                    }
                    if let Some(fullscreen) = runtime.api.pending_fullscreen.take() {
                        // dword_50721C (Sys81:62): 1 takes the adapter of the
                        // window's monitor (sub_45EA30), 0 adapter 0.
                        let monitor = if runtime.api.window_monitor_adapter_mode == 1 {
                            window.current_monitor()
                        } else {
                            window.primary_monitor()
                        };
                        window.set_fullscreen(fullscreen.then(|| Fullscreen::Borderless(monitor)));
                    }
                    if runtime.api.window_mode == 0 {
                        if let Some((width, height)) = runtime.api.pending_window_size.take() {
                            if let Some(size) =
                                window.request_surface_size(PhysicalSize::new(width, height).into())
                            {
                                renderer.resize(size.width, size.height);
                                runtime.api.window_surface_width =
                                    size.width.min(i32::MAX as u32) as i32;
                                runtime.api.window_surface_height =
                                    size.height.min(i32::MAX as u32) as i32;
                            }
                        }
                    }
                    if let Some(visible) = runtime.api.pending_window_visible.take() {
                        window.set_visible(visible);
                    }
                    if std::mem::take(&mut runtime.api.pending_window_minimize) {
                        window.set_minimized(true);
                    }
                    let ime_target = runtime.api.native_edit_ime_target().map(|(generation, rect)| {
                        let [x, y, w, h] = rect.map(|v| v as f32);
                        EditIme::new(generation, renderer.game_to_surface_rect(x, y, w, h))
                    });
                    EditIme::sync(ime, ime_target, |request| window.request_ime_update(request));
                    if let Some(visible) = runtime.api.pending_cursor_visible.take() {
                        window.set_cursor_visible(visible);
                    }
                    if let Some((x, y)) = runtime.api.pending_cursor_position.take() {
                        let (surface_x, surface_y, _, _) =
                            renderer.game_to_surface_rect(x, y, 0.0, 0.0);
                        let position = PhysicalPosition::new(surface_x as f64, surface_y as f64);
                        if let Err(error) = window.set_cursor_position(position.into()) {
                            tracing::warn!(%error, x, y, "failed to apply target cursor motion to host cursor");
                        } else {
                            *cursor_surface_pos = Some((surface_x, surface_y));
                        }
                    }
                    if runtime.api.debug_graph {
                        let report = last_report.as_ref();
                        tracing::info!(
                            steps = frame_report.total_steps,
                            between_samples = frame_pacing.between_samples,
                            program = report.map(|report| report.program.as_str()),
                            pc = report.map(|report| report.pc),
                            offset = ?report.and_then(|report| report.offset),
                            reason = ?report.map(|report| &report.stop_reason),
                            scheduler_passes = frame_report.scheduler_passes,
                            yield_blockers = ?runtime.api.vm_after_yield_blockers(),
                            stack = runtime.vm.stack.len(),
                            "runtime frame VM tick"
                        );
                        if let Some(report) = report {
                            runtime
                                .api
                                .trace_render_snapshot(*frame_index, Some(report));
                            if report.stop_reason.is_fatal() {
                                tracing::warn!(
                                    recent_trace = ?report.recent_trace,
                                    "runtime VM halted with error"
                                );
                            }
                        }
                    }
                    if runtime.options.fail_on_stub
                        && last_report
                            .as_ref()
                            .is_some_and(|report| report.stop_reason.is_fatal())
                    {
                        let report = last_report.as_ref().expect("checked above");
                        let message = format!(
                            "VM halted under --fail-on-stub at {} pc={} offset={:?}; stubs={:?}",
                            report.program, report.pc, report.offset, report.stubs
                        );
                        tracing::error!(%message, "GUI runtime stopped on stub");
                        if let Ok(mut slot) = failure.lock() {
                            *slot = Some(message);
                        }
                        target.exit();
                        return;
                    }
                    // WinMain leaves its loop once the root interpreter ends:
                    // Sys80:6A (status 6), the end of ipl._bp, or a script
                    // error (sub_464C50 reports it, then the process exits).
                    if runtime.vm.halted
                        && runtime.api.native_system.restart.is_none()
                        && last_report.as_ref().is_some_and(|report| {
                            matches!(
                                report.stop_reason,
                                crate::VmStopReason::InterpreterTerminated
                                    | crate::VmStopReason::Completed
                            ) || report.stop_reason.is_fatal()
                        })
                    {
                        let report = last_report.as_ref().expect("checked above");
                        if report.stop_reason.is_fatal() {
                            let message = format!(
                                "script stopped at {} pc={} offset={:?}: {:?}",
                                report.program,
                                report.pc,
                                report.offset,
                                report.recent_trace.last()
                            );
                            tracing::error!(%message, "runtime stopped");
                            if let Ok(mut slot) = failure.lock() {
                                *slot = Some(message);
                            }
                        } else {
                            tracing::info!(reason = ?report.stop_reason, "root interpreter ended");
                        }
                        target.exit();
                        return;
                    }
                    if runtime.api.quit_requested || runtime.api.native_system.restart.is_some() && runtime.vm.halted {
                        tracing::info!("runtime quit event received");
                        runtime.api.run_scheduled_restart();
                        target.exit();
                        return;
                    }
                }
                if let Some(runtime) = runtime.as_mut() {
                    runtime.api.performance_profile.begin();
                }
                let commands = if let Some(runtime) = runtime.as_mut() {
                    match frame_presenter::prepare_frame(renderer, &mut runtime.api, graph_textures, presenter) {
                        Ok(commands) => commands,
                        Err(error) => {
                            if let Ok(mut slot) = failure.lock() {
                                *slot = Some(error.to_string());
                            }
                            target.exit();
                            return;
                        }
                    }
                } else {
                    let mut commands = vec![RenderCommand::Clear {
                        color: [0.0, 0.0, 0.0, 1.0],
                    }];
                    // The decoded standalone image is only a startup fallback for
                    // games whose runtime script could not be created. A running
                    // BP runtime must render exclusively from its graph draw list.
                    if let (Some(texture), Some((image_width, image_height))) =
                        (texture.as_ref(), *image_size)
                    {
                        push_fit_texture_command(&mut commands, texture, image_width, image_height);
                    }
                    if let Some(text) = text.as_ref() {
                        commands.push(RenderCommand::DrawText {
                            font_family: None,
                            text: text.clone(),
                            x: 38.0,
                            y: 38.0,
                            color: [0.0, 0.0, 0.0, 0.75],
                            size: 28.0,
                            line_height: None,
                            styles: Vec::new(),
                            glow: None,
                            clip: None,
                            z: 9,
                        });
                        commands.push(RenderCommand::DrawText {
                            font_family: None,
                            text: text.clone(),
                            x: 36.0,
                            y: 36.0,
                            color: [1.0, 1.0, 1.0, 1.0],
                            size: 28.0,
                            line_height: None,
                            styles: Vec::new(),
                            glow: None,
                            clip: None,
                            z: 10,
                        });
                    }
                    Some(commands.into())
                };
                let changed = commands.is_some();
                if let Some(commands) = commands {
                    renderer.submit(&commands);
                }
                if let Some(runtime) = runtime.as_mut() {
                    runtime.api.performance_profile.end(changed);
                    #[cfg(target_os = "macos")]
                    if std::mem::take(&mut runtime.api.presentation_requested) {
                        renderer.invalidate_presentation();
                    }
                }
                if !*occluded && renderer.needs_present() {
                    window.pre_present_notify();
                    match renderer.render_frame(self.hidpi_text) {
                        Ok(presented) => {
                            if (presented || !cfg!(target_os = "macos"))
                                && let Some(runtime) = runtime.as_mut()
                            {
                                if presented {
                                    runtime.api.draw_result.account_for_present_wait(renderer.present_wait());
                                }
                                runtime.api.presentation_state = runtime
                                    .api
                                    .clock_base_ms
                                    .wrapping_add(runtime.api.engine_time_ms as u32)
                                    as i32;
                            }
                        }
                        Err(err) => {
                            tracing::error!(%err, "render failed");
                            if let Ok(mut slot) = failure.lock() {
                                *slot = Some(err.to_string());
                            }
                            target.exit();
                            return;
                        }
                    }
                }
                #[cfg(target_os = "macos")]
                renderer.flush_texture_uploads();
                // A yielded BP thread can resume between animation samples.
                // Sleeping procedures already have their own deadlines.
                if yielded && let Some(runtime) = runtime.as_ref() {
                    *next_poll = Some(Instant::now() + runtime.next_poll_delay());
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, target: &dyn ActiveEventLoop) {
        let now = Instant::now();
        if let Some(graphics) = self.graphics.as_mut() {
            // Request an earlier host update for real BP deadlines or
            // queued input. The OS can coalesce requests, so run_frame
            // also handles every deadline crossed by a late callback.
            let mut wake = self.next_frame;
            if let Some(runtime) = self.runtime.as_ref() {
                if !self.pending_input_events.is_empty() {
                    wake = now;
                } else if !runtime.vm.halted
                    && !runtime.api.engine_clock_frozen
                    && !runtime.api.native_user.has_blocking_message()
                    && runtime.api.host.pending.is_empty()
                {
                    if let Some(poll) = self.next_poll {
                        wake = wake.min(poll);
                    }
                    if let Some(delay) = runtime.vm.next_timer_ms() {
                        let due = self.last_engine_clock_ms.saturating_add(delay);
                        wake = wake.min(self.host_clock_origin + Duration::from_millis(due));
                    }
                }
            }
            if now >= wake && !graphics.scheduled_redraw {
                graphics.scheduled_redraw = true;
                graphics.window.request_redraw();
            }
            target.set_control_flow(if graphics.scheduled_redraw {
                ControlFlow::Wait
            } else {
                ControlFlow::WaitUntil(wake)
            });
        } else {
            target.set_control_flow(ControlFlow::Wait);
        }
    }
}

impl WindowApp {
    fn apply_launch(&mut self, launch: WindowLaunch) -> Result<()> {
        let mut audio = AudioSystem::new()?;
        self.title = launch.title;
        self.image_size = launch.image.as_ref().map(|image| (image.width, image.height));
        self.image = launch.image;
        self.text = launch.text;
        self.runtime = launch.runtime;
        self.hidpi_text = launch.hidpi_text;
        self.fonts = Some(match launch.fonts {
            Some(fonts) => fonts,
            None => WindowFonts::default_face()?,
        });
        if self.runtime.is_none()
            && let Some(bgm) = launch.bgm
        {
            match audio.play_from_bytes(&bgm) {
                Ok(()) => tracing::info!("title BGM playback started"),
                Err(err) => tracing::warn!(%err, "title BGM playback failed"),
            }
        }
        self.audio = Some(audio);
        Ok(())
    }

    fn create_graphics(&mut self, target: &dyn ActiveEventLoop) -> Result<Graphics> {
        let attributes = WindowAttributes::default()
            .with_title(&self.title)
            .with_surface_size(winit::dpi::LogicalSize::new(1280.0, 720.0));
        let attributes = if let Some(runtime) = self.runtime.as_ref() {
            super::window_icon::configure(attributes, &game_root_path(&runtime.api.manager))
        } else {
            attributes
        };
        let window: Arc<dyn Window> = target
            .create_window(attributes)
            .map_err(|err| EthornellError::Other(format!("window init failed: {err}")))?
            .into();
        let fonts = self
            .fonts
            .as_ref()
            .ok_or_else(|| {
                EthornellError::Other("window fonts missing before surface creation".into())
            })?;
        let mut renderer = pollster::block_on(Renderer::new_with_font_fallback(
            window.clone(),
            fonts.face.clone(),
            fonts.fallback.clone(),
        ))?;
        if let Some(runtime) = self.runtime.as_mut() {
            runtime.api.display_adapter_description = renderer.adapter_name().to_owned();
            let size = window.surface_size();
            runtime.api.window_surface_width = size.width.min(i32::MAX as u32) as i32;
            runtime.api.window_surface_height = size.height.min(i32::MAX as u32) as i32;
        }
        let texture = self
            .image
            .as_ref()
            .map(|image| renderer.insert_rgba(image))
            .transpose()?;
        #[cfg(target_os = "macos")]
        {
            // Winit activates the application at launch. Reassert key-window
            // focus once the visible game window exists, after any startup
            // dialog and game loading, so its first frame is presented in front.
            window.focus_window();
        }
        self.next_frame = Instant::now();
        self.next_poll = None;
        Ok(Graphics {
            renderer,
            window,
            texture,
            graph_textures: BTreeMap::new(),
            presenter: frame_presenter::GpuPresenter::default(),
            fitted_game_size: None,
            last_monitor_sync: None,
            scheduled_redraw: false,
            occluded: false,
            ime: None,
            paste: EditPaste::default(),
        })
    }
}

/// The window size, in points, for a game of `game` pixels: the game's own
/// size, or, when that doesn't fit a screen of `screen` points with room
/// left for the menu bar, the title bar and the Dock, the largest size of the
/// same aspect that does.
fn fitted_window_size(game: (u32, u32), screen: Option<(f64, f64)>) -> (f64, f64) {
    let (width, height) = (f64::from(game.0.max(1)), f64::from(game.1.max(1)));
    let Some((screen_width, screen_height)) = screen else {
        return (width, height);
    };
    let scale = (screen_width * 0.95 / width)
        .min(screen_height * 0.85 / height)
        .min(1.0);
    ((width * scale).floor(), (height * scale).floor())
}

#[cfg(test)]
mod fitted_window_tests {
    use super::fitted_window_size;

    #[test]
    fn the_window_takes_the_game_size_when_it_fits() {
        assert_eq!(
            fitted_window_size((1280, 960), Some((1920.0, 1200.0))),
            (1280.0, 960.0)
        );
        assert_eq!(fitted_window_size((1280, 960), None), (1280.0, 960.0));
    }

    #[test]
    fn a_smaller_screen_gets_the_largest_window_of_the_game_aspect() {
        // A 13-inch MacBook Air: 1440x900 points.
        assert_eq!(
            fitted_window_size((1280, 960), Some((1440.0, 900.0))),
            (1020.0, 765.0)
        );
    }
}

impl Drop for WindowApp {
    fn drop(&mut self) {
        let runtime = &self.runtime;

        if let Some(runtime) = runtime.as_ref() {
            runtime.api.write_call_coverage_if_requested();
            if let Some(path) = std::env::var_os("ETHORNELL_GUI_SNAPSHOT").map(PathBuf::from) {
                match snapshot::write_runtime_snapshot(&runtime.api, &path) {
                    Ok(()) => tracing::info!(
                        path = %path.display(),
                        "GUI runtime snapshot written"
                    ),
                    Err(err) => tracing::warn!(
                        path = %path.display(),
                        %err,
                        "GUI runtime snapshot failed"
                    ),
                }
            }
        }
    }
}

pub(super) fn run_window(launch: WindowLaunch) -> Result<()> {
    run_window_with_startup(move || Ok(Some(launch)))
}

/// Starts winit's event loop, resolves its content from inside the running
/// handler, and then creates the window. Returning `Ok(None)` cancels startup
/// without creating a window; an error is reported after the loop exits.
pub(super) fn run_window_with_startup<F>(startup: F) -> Result<()>
where
    F: FnOnce() -> Result<Option<WindowLaunch>> + 'static,
{
    let event_loop =
        EventLoop::new().map_err(|err| EthornellError::Other(format!("event loop: {err}")))?;
    let failure = Arc::new(Mutex::new(None));
    let app = WindowApp {
        title: String::new(),
        image: None,
        text: None,
        image_size: None,
        runtime: None,
        hidpi_text: false,
        startup: Some(Box::new(startup)),
        audio: None,
        graphics: None,
        cursor_surface_pos: None,
        pending_input_events: VecDeque::new(),
        pending_drop: None,
        frame_pacing: RuntimeFramePacing::from_env(),
        next_frame: Instant::now(),
        next_poll: None,
        host_clock_origin: Instant::now(),
        last_engine_clock_ms: 0,
        last_audio_clock_ms: 0,
        frame_index: 0,
        input_script: HeadlessInputScript::from_env(),
        trackpad_scroll: TrackpadScroll::default(),
        alt_held: false,
        failure: failure.clone(),
        fonts: None,
    };
    event_loop
        .run_app(app)
        .map_err(|err| EthornellError::Other(format!("event loop failed: {err}")))?;
    if let Some(error) = failure.lock().unwrap().take() {
        return Err(EthornellError::Other(error));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{TRACKPAD_POINTS_PER_NOTCH, TrackpadScroll};
    use std::time::{Duration, Instant};
    use winit::event::TouchPhase;

    #[cfg(target_os = "macos")]
    #[test]
    fn presentation_query_requests_a_frame_without_changing_the_last_present_time() {
        let manager =
            crate::archive::ResourceManager::open_game(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut api = super::RuntimeTraceApi::new(manager);
        api.presentation_state = 42;
        api.engine_time_ms = 80;
        assert!(!api.presentation_requested);
        assert_eq!(crate::SysApi::presentation_state(&mut api), 42);
        assert!(api.presentation_requested);
        assert_eq!(api.presentation_state, 42);
    }

    #[test]
    fn trackpad_travel_adds_up_to_notches_and_momentum_is_left_out() {
        let mut scroll = TrackpadScroll::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let step = TRACKPAD_POINTS_PER_NOTCH / 4.0;

        assert_eq!(scroll.notches(0.0, TouchPhase::Started, at(0)), 0);
        let swipe = (1..=10)
            .map(|ms| scroll.notches(-step, TouchPhase::Moved, at(ms)))
            .collect::<Vec<_>>();
        assert_eq!(swipe, [0, 0, 0, -1, 0, 0, 0, -1, 0, 0]);
        assert_eq!(scroll.notches(0.0, TouchPhase::Ended, at(11)), 0);

        // The swipe's momentum: started right after the lift.
        assert_eq!(scroll.notches(-step, TouchPhase::Started, at(12)), 0);
        for ms in 13..40 {
            assert_eq!(scroll.notches(-step * 3.0, TouchPhase::Moved, at(ms)), 0);
        }
        assert_eq!(scroll.notches(0.0, TouchPhase::Ended, at(40)), 0);

        // A new touch later counts again, from zero, upwards.
        assert_eq!(scroll.notches(0.0, TouchPhase::Started, at(500)), 0);
        assert_eq!(
            scroll.notches(TRACKPAD_POINTS_PER_NOTCH * 2.5, TouchPhase::Moved, at(501)),
            2
        );
    }

}

#[cfg(test)]
mod edit_tests {
    use super::{EditIme, EditPaste, Ime, ImeRequest, KeyCode, ModifiersState, RuntimeTraceApi};
    use crate::{NativeCallFrame, NativeOpcode, SoundApi, Value, archive::ResourceManager};

    fn dispatch(api: &mut RuntimeTraceApi, id: u16, args: &[i32]) {
        let args = args.iter().copied().map(Value::Int).collect();
        let mut call = NativeCallFrame::new(NativeOpcode { group: 0xB0, id }, args);
        api.dispatch_native_user(&mut call).unwrap().unwrap();
    }

    fn create(api: &mut RuntimeTraceApi, max_chars: i32) -> EditIme {
        dispatch(api, 0x20, &[10, 20, 296, 56, 0, 30, max_chars, 1]);
        let (generation, rect) = api.native_edit_ime_target().unwrap();
        assert_eq!(rect, [10, 20, 296, 56]);
        EditIme::new(generation, (10., 20., 296., 56.))
    }

    fn editor() -> (RuntimeTraceApi, EditIme) {
        let manager = ResourceManager::open_game(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut api = RuntimeTraceApi::new(manager);
        let ime = create(&mut api, 18);
        (api, ime)
    }

    #[test]
    fn paste_uses_the_platform_shortcut_and_consumes_the_matching_release() {
        let (mut api, _) = editor();
        let mut paste = EditPaste::default();
        for (mods, expected) in [
            (ModifiersState::empty(), false),
            (ModifiersState::CONTROL, true),
            (ModifiersState::META, cfg!(target_os = "macos")),
            (ModifiersState::CONTROL | ModifiersState::ALT, false),
            (ModifiersState::META | ModifiersState::ALT, false),
        ] {
            paste.modifiers = mods;
            assert!(!paste.press(&mut api, KeyCode::KeyC, false, || panic!()));
            let mut read = false;
            let consumed = paste.press(&mut api, KeyCode::KeyV, false, || {
                read = true;
                Some("V".into())
            });
            assert_eq!((consumed, read), (expected, expected));
            paste.modifiers = ModifiersState::empty();
            assert!(!paste.release(KeyCode::ControlLeft));
            assert_eq!(paste.release(KeyCode::KeyV), expected);
            assert!(!paste.release(KeyCode::KeyV));
        }
    }

    #[test]
    fn paste_respects_focus_and_leaves_ime_composition_intact() {
        let (mut api, ime) = editor();
        let mut paste = EditPaste {
            modifiers: ModifiersState::CONTROL,
            ..Default::default()
        };
        let no_read = || panic!("unexpected clipboard access");
        assert!(paste.press(&mut api, KeyCode::KeyV, true, no_read));
        ime.handle(&mut api, Ime::Preedit("に".into(), None));
        assert!(paste.press(&mut api, KeyCode::KeyV, false, no_read));
        assert!(api.handle_native_edit_key(KeyCode::Enter));
        ime.handle(&mut api, Ime::Commit("日".into()));
        assert_eq!(api.current_user_text(), "日");
        api.sync_host_window_state(false, false);
        assert!(!paste.press(&mut api, KeyCode::KeyV, false, no_read));
        api.sync_host_window_state(true, false);
        dispatch(&mut api, 0x24, &[0]);
        assert!(!paste.press(&mut api, KeyCode::KeyV, false, no_read));
        dispatch(&mut api, 0x24, &[1]);
        assert!(api.handle_native_edit_key(KeyCode::Enter));
        assert!(!paste.press(&mut api, KeyCode::KeyV, false, no_read));
    }

    #[test]
    fn paste_uses_the_same_filter_and_length_checks_as_typing() {
        let (mut api, _) = editor();
        let mut paste = EditPaste {
            modifiers: ModifiersState::CONTROL,
            ..Default::default()
        };
        assert!(paste.press(&mut api, KeyCode::KeyV, false, || None));
        assert_eq!(api.current_user_text(), "");
        dispatch(&mut api, 0x29, &[1]);
        assert!(paste.press(&mut api, KeyCode::KeyV, false, || Some("Aあ\nB".into())));
        assert_eq!(api.current_user_text(), "あ");
        dispatch(&mut api, 0x29, &[0]);
        assert!(paste.press(&mut api, KeyCode::KeyV, false, || Some("a\r\nb".repeat(12))));
        assert_eq!(api.current_user_text(), format!("あ{}a", "ab".repeat(8)));
        let (mut api, _) = editor();
        create(&mut api, 256);
        assert!(paste.press(&mut api, KeyCode::KeyV, false, || Some("あ".repeat(128))));
        assert_eq!(api.current_user_text(), "あ".repeat(127));
    }

    #[test]
    fn ime_preedit_stays_out_of_script_text_and_commit_is_applied_once() {
        let (mut api, ime) = editor();
        assert!(api.append_native_edit_text("A"));
        ime.handle(&mut api, Ime::Preedit("にほ".into(), Some((6, 6))));
        assert!(api.handle_native_edit_key(KeyCode::Backspace));
        assert!(api.handle_native_edit_key(KeyCode::Enter));
        assert!(api.native_edit_ime_target().is_some());
        assert_eq!(api.current_user_text(), "A");
        ime.handle(&mut api, Ime::Preedit(String::new(), None));
        ime.handle(&mut api, Ime::Commit("日本".into()));
        assert_eq!(api.current_user_text(), "A日本");
        assert!(api.handle_native_edit_key(KeyCode::Backspace));
        assert_eq!(api.current_user_text(), "A日");
        assert!(api.handle_native_edit_key(KeyCode::Enter));
        assert!(api.native_edit_ime_target().is_none());
    }

    #[test]
    fn ime_commit_obeys_b0_29_and_existing_edit_limits() {
        let (mut api, ime) = editor();
        dispatch(&mut api, 0x29, &[1]);
        ime.handle(&mut api, Ime::Commit("aあb".into()));
        dispatch(&mut api, 0x29, &[0]);
        ime.handle(&mut api, Ime::Commit("Z😀".into()));
        assert_eq!(api.current_user_text(), "あZ😀");
        ime.handle(&mut api, Ime::Commit("い".repeat(20)));
        assert_eq!(api.current_user_text(), format!("あZ😀{}", "い".repeat(15)));
        let (mut api, _) = editor();
        let ime = create(&mut api, 256);
        ime.handle(&mut api, Ime::Commit("あ".repeat(128)));
        assert_eq!(api.current_user_text(), "あ".repeat(127));
    }

    #[test]
    fn ime_late_commits_cannot_cross_focus_or_control_changes() {
        let (mut api, ime) = editor();
        ime.handle(&mut api, Ime::Preedit("x".into(), None));
        api.sync_host_window_state(false, false);
        ime.handle(&mut api, Ime::Commit("a".into()));
        api.sync_host_window_state(true, false);
        dispatch(&mut api, 0x24, &[0]);
        ime.handle(&mut api, Ime::Commit("b".into()));
        dispatch(&mut api, 0x24, &[1]);
        ime.handle(&mut api, Ime::Commit("c".into()));
        let replacement = create(&mut api, 18);
        ime.handle(&mut api, Ime::Commit("d".into()));
        replacement.handle(&mut api, Ime::Commit("e".into()));
        assert!(api.handle_native_edit_key(KeyCode::Tab));
        replacement.handle(&mut api, Ime::Commit("f".into()));
        assert_eq!(api.current_user_text(), "e");
    }

    #[test]
    fn ime_disabled_cancels_the_preview_without_deleting_committed_text() {
        let (mut api, ime) = editor();
        ime.handle(&mut api, Ime::Commit("AB".into()));
        ime.handle(&mut api, Ime::Preedit("あ".into(), None));
        ime.handle(&mut api, Ime::Disabled);
        assert!(api.handle_native_edit_key(KeyCode::Backspace));
        assert_eq!(api.current_user_text(), "A");
    }

    #[test]
    fn ime_requests_follow_resize_and_replacement_even_at_the_same_position() {
        let mut current = None;
        let mut requests = Vec::new();
        let area = EditIme::new(1, (2.6, 3.2, 300., 64.));
        let moved = EditIme::new(1, (12., 16., 600., 128.));
        let replacement = EditIme {
            generation: 2,
            ..moved
        };
        assert_eq!((area.position.x, area.position.y), (3, 3));
        for target in [Some(area), Some(area), Some(moved), Some(replacement), None] {
            EditIme::sync(&mut current, target, |request| {
                requests.push(request);
                Ok(())
            });
        }
        assert!(matches!(
            requests.as_slice(),
            [
                ImeRequest::Enable(_),
                ImeRequest::Update(_),
                ImeRequest::Disable,
                ImeRequest::Enable(_),
                ImeRequest::Disable
            ]
        ));
    }
}
