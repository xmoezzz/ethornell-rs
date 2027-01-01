use crate::runtime::{
    RuntimeTraceApi,
    text::RuntimeTextNode,
    graph::{RuntimeClipRect, RuntimeGraphDrawItem, RuntimeGraphLayer},
};
use ab_glyph::{Font, FontArc, PxScale, point};
use crate::core::{
    EthornellError, NativeBlendPath, Result, classify_native_blend, composite_native_rgba,
};
use crate::image::{DecodedImage, write_rgba_png};
use crate::render::{FontFallback, FontProvider, ResolvedGlyph, ZERO_WIDTH_SPACE};
use std::path::Path;

thread_local! {
    static SESSION_FONT: std::cell::RefCell<Option<FontArc>> = const { std::cell::RefCell::new(None) };
    static SESSION_FONT_FALLBACK: std::cell::RefCell<Option<FontFallback>> = const { std::cell::RefCell::new(None) };
    static MISSING_GLYPHS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static RASTER_ERROR: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn session_system_fonts() -> std::sync::Arc<crate::render::SystemFonts> {
    SESSION_FONT_FALLBACK.with_borrow(|fallback| {
        fallback
            .as_ref()
            .and_then(FontFallback::system_fonts)
            .cloned()
            .unwrap_or_default()
    })
}

/// Scope measurement and rasterization to one face without resetting the
/// session's missing-glyph flag, raster errors or per-character fallback.
#[must_use]
pub(super) struct SelectedFont {
    previous: FontArc,
    _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl Drop for SelectedFont {
    fn drop(&mut self) {
        SESSION_FONT.set(Some(self.previous.clone()));
    }
}

impl RuntimeTraceApi {
    // The bootstrap face already represents stock Gothic, including any
    // explicit host override. Embedded hosts must opt in to installed faces.
    fn system_family(family: Option<&str>) -> Option<&str> {
        family.filter(|name| {
            !name.is_empty()
                && *name != super::native_user::STOCK_FONT_FACES[0]
                && super::file_policy::system_fonts_allowed()
        })
    }

    pub(super) fn render_family(&self, surface: Option<i32>) -> Option<&str> {
        Self::system_family(self.text_family(surface))
    }

    pub(super) fn select_surface_font(&self, surface: Option<i32>) -> Option<SelectedFont> {
        self.select_font(self.render_family(surface))
    }

    fn select_font(&self, family: Option<&str>) -> Option<SelectedFont> {
        let family = family?;
        if SESSION_FONT.with_borrow(Option::is_none) {
            return None;
        }
        let face = self.system_fonts.load(family)?;
        let previous = SESSION_FONT.replace(Some(face))?;
        Some(SelectedFont {
            previous,
            _not_send: std::marker::PhantomData,
        })
    }

    pub(super) fn select_font_id(&self, id: i32) -> Option<SelectedFont> {
        self.select_font(Self::system_family(self.native_user.font_face(id)))
    }
}

pub(crate) fn take_missing_glyphs() -> bool {
    MISSING_GLYPHS.with(|m| m.replace(false))
}

pub(crate) fn take_raster_error() -> Option<String> {
    RASTER_ERROR.with(|error| error.borrow_mut().take())
}

pub(super) fn record_raster_error(message: impl Into<String>) {
    RASTER_ERROR.with(|error| {
        let mut error = error.borrow_mut();
        if error.is_none() {
            *error = Some(message.into());
        }
    });
}

fn resolve_glyph(font: &FontArc, ch: char) -> ResolvedGlyph<'_> {
    let resolved = SESSION_FONT_FALLBACK.with(|current| {
        current
            .borrow()
            .as_ref()
            .map_or_else(
                || FontFallback::default().resolve(font, ch),
                |fallback| fallback.resolve(font, ch),
            )
    });
    if resolved.missing {
        MISSING_GLYPHS.with(|missing| missing.set(true));
    }
    resolved
}

/// Desktop/headless configuration is read once at the session boundary. An
/// explicitly selected invalid font must fail, not silently select another.
pub(crate) fn load_default_font() -> Result<FontArc> {
    if let Some(font) = SESSION_FONT.with(|session| session.borrow().clone()) {
        return Ok(font);
    }
    default_font(
        std::env::var_os("ETHORNELL_SNAPSHOT_FONT"),
        std::env::var_os("ETHORNELL_FONT"),
    )
}

/// Desktop selection: explicit fonts, then a usable game-folder font, then
/// BGI's default text face if it is installed, then any system font. The
/// chosen face is shared by GPU text, bitmap text and metrics.
pub(crate) fn load_game_font(root: &Path, gbk: bool) -> Result<FontArc> {
    if let Some(font) = SESSION_FONT.with(|session| session.borrow().clone()) {
        return Ok(font);
    }
    if let Some(path) = std::env::var_os("ETHORNELL_SNAPSHOT_FONT") {
        return crate::render::FontProvider::load_file(path, 0);
    }
    if let Some(path) = std::env::var_os("ETHORNELL_FONT") {
        match crate::render::FontProvider::load_file(&path, 0) {
            Ok(font) => return Ok(font),
            Err(error) => tracing::warn!(?path, %error, "explicit text font unusable; trying game and system fonts"),
        }
    }
    let required = if gbk { "A日本語中文简体繁體" } else { "A日本語中文" };
    if let Some(font) = super::game_font::load(root, required, false) {
        return Ok(font);
    }
    crate::render::FontProvider::load_system_for_text_preferring(
        &[crate::runtime::native_user::STOCK_FONT_FACES[0]],
        required,
    )
}

/// The snapshot font when one is named, else the text font: the file
/// `ETHORNELL_FONT` names (a substitute for the font the game asks for), else
/// a system font. The window's renderer draws with this session font too.
fn default_font(
    snapshot: Option<std::ffi::OsString>,
    text: Option<std::ffi::OsString>,
) -> Result<FontArc> {
    match snapshot {
        Some(path) => crate::render::FontProvider::load_file(path, 0),
        None => crate::render::load_text_font(text),
    }
}

pub(crate) struct FontSessionGuard {
    previous: Option<FontArc>,
    previous_fallback: Option<FontFallback>,
    previous_missing: bool,
    previous_error: Option<String>,
    // TLS scopes must be exited on the thread which entered them.
    _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl Drop for FontSessionGuard {
    fn drop(&mut self) {
        SESSION_FONT.with(|s| *s.borrow_mut() = self.previous.take());
        SESSION_FONT_FALLBACK.with(|s| *s.borrow_mut() = self.previous_fallback.take());
        MISSING_GLYPHS.with(|missing| missing.set(self.previous_missing));
        RASTER_ERROR.with(|error| *error.borrow_mut() = self.previous_error.take());
    }
}

/// Hold through bootstrap, VM ticks, CPU snapshots and teardown. No font bytes
/// or failed provider lookup survive this scope unless owned by the caller.
pub(crate) fn enter_font_session(font: &FontArc) -> FontSessionGuard {
    enter_font_session_with_fallback(font, None)
}

pub(super) fn enter_font_session_with_fallback(font: &FontArc, fallback: Option<FontFallback>) -> FontSessionGuard {
    FontSessionGuard {
        previous: SESSION_FONT.with(|s| s.replace(Some(font.clone()))),
        previous_fallback: SESSION_FONT_FALLBACK.with(|s| s.replace(fallback)),
        previous_missing: MISSING_GLYPHS.with(|missing| missing.replace(false)),
        previous_error: take_raster_error(),
        _not_send: std::marker::PhantomData,
    }
}

#[cfg(test)]
pub(crate) fn with_font<T>(font: &FontArc, f: impl FnOnce() -> T) -> T {
    let _restore = enter_font_session(font);
    f()
}

pub(crate) fn with_font_fallback<T>(font: &FontArc, fallback: &FontFallback, f: impl FnOnce() -> T) -> T {
    let _restore = enter_font_session_with_fallback(font, Some(fallback.clone()));
    f()
}

const MAX_TEXT_CELL_BYTES: usize = 128 * 1024 * 1024;
const MAX_TEXT_GLYPHS: usize = 65_536;

// Large images are valid transition targets. Report allocation requests
// separately from validation so sampling an image never repeats the warning.
const RASTER_WARNING_BYTES: usize = 512 * 1024 * 1024;

fn trace_raster_allocation(width: u32, height: u32, bytes: usize, bitmap: Option<i32>) {
    if bytes > RASTER_WARNING_BYTES {
        tracing::warn!(width, height, bytes, ?bitmap, "large CPU raster allocation requested");
    }
}

fn rgba_byte_len(width: u32, height: u32) -> Option<usize> {
    (width as usize).checked_mul(height as usize)?.checked_mul(4)
}

pub(crate) fn raster_byte_len(width: u32, height: u32) -> Result<usize> {
    rgba_byte_len(width, height)
        .filter(|_| width <= 16_384 && height <= 16_384)
        .ok_or_else(|| EthornellError::Other("invalid CPU raster dimensions".into()))
}

fn allocate_raster(
    width: u32,
    height: u32,
    bytes: usize,
    bitmap: Option<i32>,
) -> Result<DecodedImage> {
    trace_raster_allocation(width, height, bytes, bitmap);
    let failed = || EthornellError::Other(format!(
        "CPU raster allocation failed for {width}x{height} ({bytes} bytes)"
    ));
    // Keep the demand-zero behavior of vec![0; bytes] for large native
    // bitmaps without aborting when the allocator returns null.
    let rgba = if bytes == 0 {
        Vec::new()
    } else {
        let layout = std::alloc::Layout::array::<u8>(bytes).map_err(|_| failed())?;
        // SAFETY: the layout is nonempty and valid for the global allocator.
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        if ptr.is_null() {
            return Err(failed());
        }
        // SAFETY: this is a unique, fully initialized allocation with exactly
        // the layout Vec<u8> uses for this length and capacity.
        unsafe { Vec::from_raw_parts(ptr, bytes, bytes) }
    };
    Ok(DecodedImage { width, height, rgba })
}

pub(super) fn allocate_native_bitmap(bitmap: i32, width: u32, height: u32) -> Result<DecodedImage> {
    // Native bitmap storage has its own dimensions, independent of the CPU viewport.
    let bytes = rgba_byte_len(width, height)
        .ok_or_else(|| EthornellError::Other("bitmap byte count overflow".into()))?;
    allocate_raster(width, height, bytes, Some(bitmap))
}

pub(super) fn new_raster(width: u32, height: u32) -> Option<DecodedImage> {
    let result = raster_byte_len(width, height)
        .and_then(|bytes| allocate_raster(width, height, bytes, None));
    match result {
        Ok(image) => Some(image),
        Err(error) => {
            record_raster_error(error.to_string());
            None
        }
    }
}

fn valid_text_raster(size: f32, glyph_count: usize) -> bool {
    if !size.is_finite() || !(0.0..=1024.0).contains(&size) || glyph_count > MAX_TEXT_GLYPHS {
        record_raster_error("CPU text raster budget exceeded");
        return false;
    }
    true
}

fn valid_raster(image: &DecodedImage) -> bool {
    if raster_byte_len(image.width, image.height).ok() != Some(image.rgba.len()) {
        record_raster_error("invalid CPU raster RGBA image");
        return false;
    }
    true
}

fn valid_text_position(x: f32, y: f32) -> bool {
    if !x.is_finite() || !y.is_finite() || x.abs() > 1_000_000.0 || y.abs() > 1_000_000.0 {
        record_raster_error("CPU text position out of range");
        return false;
    }
    true
}

fn valid_glyph_bounds(bounds: ab_glyph::Rect) -> bool {
    let width = bounds.width();
    let height = bounds.height();
    if !valid_text_position(bounds.min.x, bounds.min.y)
        || !valid_text_position(bounds.max.x, bounds.max.y)
        || !(0.0..=4096.0).contains(&width)
        || !(0.0..=4096.0).contains(&height)
        || width * height > 4_194_304.0
    {
        record_raster_error("glyph outline raster budget exceeded");
        return false;
    }
    true
}

const SNAPSHOT_WIDTH: u32 = 1280;
const SNAPSHOT_HEIGHT: u32 = 720;

#[derive(Clone)]
pub(crate) struct RuntimeFrameComposition {
    pub(crate) framebuffer: DecodedImage,
    pub(crate) render_tree_nodes: usize,
    pub(crate) framebuffer_hash: u64,
}

pub(crate) fn write_runtime_snapshot(api: &RuntimeTraceApi, path: &Path) -> Result<()> {
    let out = compose_runtime_frame(api, true);
    if let Some(error) = take_raster_error() {
        return Err(EthornellError::Other(error));
    }
    write_composed_runtime_snapshot(api, &out, path)
}

pub(crate) fn write_composed_runtime_snapshot(
    api: &RuntimeTraceApi,
    framebuffer: &DecodedImage,
    path: &Path,
) -> Result<()> {
    if !valid_raster(framebuffer) {
        return Err(EthornellError::Other("invalid snapshot framebuffer".into()));
    }
    if let Some(directory) = std::env::var_os("ETHORNELL_HEADLESS_DUMP_IMAGES_DIR") {
        let directory = std::path::PathBuf::from(directory);
        let selected_keys = std::env::var("ETHORNELL_HEADLESS_DUMP_IMAGE_KEYS")
            .ok()
            .map(|value| {
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|key| !key.is_empty())
                    .map(str::to_owned)
                    .collect::<std::collections::BTreeSet<_>>()
            });
        std::fs::create_dir_all(&directory)?;
        for (key, image) in &api.graph_images {
            if selected_keys
                .as_ref()
                .is_some_and(|selected| !selected.contains(key.as_str()))
            {
                continue;
            }
            let name = key
                .chars()
                .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
                .collect::<String>();
            write_rgba_png(image, &directory.join(format!("{name}.png")))?;
        }
    }
    for (idx, item) in api.graph_output_draw_items().iter().enumerate() {
        tracing::debug!(
            idx,
            owner = ?item.owner_object,
            key = %item.key,
            x = item.x,
            y = item.y,
            w = item.width,
            h = item.height,
            z = item.z,
            opacity = item.opacity,
            blend_mode = item.blend_mode,
            "SnapshotDrawItem"
        );
    }
    write_rgba_png(framebuffer, path)
}

pub(crate) fn runtime_frame_size(api: &RuntimeTraceApi) -> (u32, u32) {
    let width = u32::try_from(api.screen_width)
        .ok()
        .filter(|width| *width > 0)
        .unwrap_or(SNAPSHOT_WIDTH);
    let height = u32::try_from(api.screen_height)
        .ok()
        .filter(|height| *height > 0)
        .unwrap_or(SNAPSHOT_HEIGHT);
    (width, height)
}

pub(crate) fn compose_runtime_frame(api: &RuntimeTraceApi, include_text: bool) -> DecodedImage {
    compose_runtime_frame_through_priority(api, include_text, None)
}

/// DCTraditionalVR clears its video surface and presents samples independently
/// of the display tree. No scene objects/text are evaluated on this path.
pub(crate) fn compose_global_movie_frame(api: &RuntimeTraceApi) -> DecodedImage {
    let (width, height) = runtime_frame_size(api);
    let Some(mut out) = new_raster(width, height) else {
        return DecodedImage { width: 0, height: 0, rgba: Vec::new() };
    };
    for pixel in out.rgba.as_chunks_mut::<4>().0 {
        *pixel = [0, 0, 0, 255];
    }
    if let Some(item) = api.directshow_movie_draw_item()
        && let Some(source) = api.graph_images.get(&item.key)
    {
        composite_runtime_item(&mut out, source, &item);
    }
    out
}

pub(crate) fn compose_runtime_frame_with_diagnostics(
    api: &RuntimeTraceApi,
    include_text: bool,
) -> RuntimeFrameComposition {
    let render_tree_nodes = api.graph_output_draw_items().len();
    let mut framebuffer = compose_runtime_frame(api, include_text);
    // Auxiliary host controls are presentation UI, not part of the engine's
    // bitmap capture API. Keep them out of save/transition source captures.
    for item in api.native_control_draw_items() {
        if let Some(image)=api.graph_images.get(&item.key) {composite_runtime_item(&mut framebuffer,image,&item);}
    }
    if include_text {
        for (text,x,y,size) in api.user_modeless_dialog_text_lines() {
            rasterize_bitmap_text(&mut framebuffer,&text,x as i32,y as i32,size,0.,100.,[0.95,0.95,0.95,1.]);
        }
    }
    let framebuffer_hash = stable_framebuffer_hash(&framebuffer);
    RuntimeFrameComposition {
        framebuffer,
        render_tree_nodes,
        framebuffer_hash,
    }
}

pub(crate) fn stable_framebuffer_hash(framebuffer: &DecodedImage) -> u64 {
    // A fixed FNV-1a digest keeps frame diagnostics stable across platforms and
    // process invocations without introducing a rendering dependency.
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in framebuffer
        .width
        .to_le_bytes()
        .into_iter()
        .chain(framebuffer.height.to_le_bytes())
        .chain(framebuffer.rgba.iter().copied())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

pub(crate) fn compose_runtime_frame_through_priority(
    api: &RuntimeTraceApi,
    include_text: bool,
    maximum_priority: Option<i32>,
) -> DecodedImage {
    compose_runtime_region(api, include_text, maximum_priority, [0, 0], runtime_frame_size(api))
}

pub(super) struct MaskedWindowText {
    pub(super) image: DecodedImage,
    pub(super) item: RuntimeGraphDrawItem,
    pub(super) nodes: Vec<i32>,
}

pub(super) const MASKED_WINDOW_TEXT_PREFIX: &str = "runtime:masked-window-text:";
pub(super) const WINDOW_TEXT_BITMAP_PREFIX: &str = "runtime:window-text:";

pub(super) fn window_text_bitmap_key(window: i32) -> String {
    format!("{WINDOW_TEXT_BITMAP_PREFIX}{window}")
}

pub(super) fn window_text_bitmap_item(
    api: &RuntimeTraceApi,
    window: i32,
    capture: bool,
) -> Option<RuntimeGraphDrawItem> {
    let surface = api.graph_surfaces.get(&window)?;
    if !api.window_text_visible(window)
        || !api.object_enabled_for_layer(Some(window))
        || (!capture && !api.surface_display_chain_visible(window, surface))
    {
        return None;
    }
    let key = window_text_bitmap_key(window);
    let image = api.graph_images.get(&key)?;
    Some(window_text_bitmap_draw_item(api, window, capture, key, image, surface.z))
}

fn window_text_bitmap_draw_item(
    api: &RuntimeTraceApi,
    window: i32,
    capture: bool,
    key: String,
    image: &DecodedImage,
    z: i32,
) -> RuntimeGraphDrawItem {
    let (x, y) = api.surface_world_position(window);
    let width = image.width as f32;
    let height = image.height as f32;
    RuntimeGraphDrawItem {
        key,
        owner_object: Some(window),
        x,
        y,
        width,
        height,
        src_x: 0.0,
        src_y: 0.0,
        src_width: width,
        src_height: height,
        opacity: if capture { 1.0 } else { api.surface_display_opacity(window) },
        ignore_source_alpha: false,
        rotation_degrees: 0.0,
        destination_quad: None,
        linear_sampling: false,
        clip: api.surface_chain_clip(window),
        z,
        blend_mode: 128,
        order_serial: 0,
        hit_id: 0,
    }
}

pub(super) fn draw_window_text_node(
    api: &RuntimeTraceApi,
    dest: &mut DecodedImage,
    node_id: i32,
    node: &RuntimeTextNode,
    clip: Option<RuntimeClipRect>,
) {
    for positioned in api.presentation_text_nodes(node_id, node) {
        let mut positioned = positioned.into_owned();
        positioned.style_spans = api.text_node_style_spans(&positioned);
        let _face = api.select_surface_font(node.target_surface);
        draw_transformed_text_node(
            dest,
            &positioned,
            api.formatted_text_layout(&positioned),
            api.text_node_shadow(&positioned),
            clip,
            api.named_font_transform(node.target_surface),
        );
    }
}

pub(super) fn premultiply_text_bitmap(image: &mut DecodedImage) {
    for pixel in image.rgba.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        for channel in &mut pixel[..3] {
            *channel = ((u32::from(*channel) * alpha + 127) / 255) as u8;
        }
    }
}

pub(super) fn unpremultiply_text_bitmap(image: &mut DecodedImage) {
    for pixel in image.rgba.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        if alpha != 0 && alpha != 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
}

/// Rasterize only windows with active selection items. The retained text stays
/// intact so moving or blinking an item restores the previous pixels.
pub(super) fn mask_window_text(
    api: &RuntimeTraceApi,
    window: i32,
    capture: bool,
    maximum_priority: Option<i32>,
) -> Option<MaskedWindowText> {
    let surface = api.graph_surfaces.get(&window)?;
    if !surface.punch_items || !api.window_text_visible(window) {
        return None;
    }
    let visible = |node: &RuntimeTextNode| {
        node.target_surface == Some(window)
            && maximum_priority.is_none_or(|limit| node.z <= limit)
            && if capture {
                node.enabled && api.object_enabled_for_layer(node.owner_object) && !node.text.is_empty()
            } else {
                api.should_draw_text_node(node)
            }
    };
    let overlays = api.window_selection_overlays(window)
        .filter(|&(id, _)| {
            api.text_nodes.get(&id).is_some_and(visible)
                || api.graph_layers.get(&id).is_some_and(|layer| {
                    layer.target_surface == Some(window)
                        && layer.enabled && layer.draw_enabled
                        && maximum_priority.is_none_or(|limit| layer.z <= limit)
                        && (capture || api.should_draw_graph_layer(id, layer))
                })
        })
        .collect::<Vec<_>>();
    if overlays.is_empty() {
        return None;
    }
    let nodes: Vec<_> = api.text_nodes.iter()
        .filter(|(id, node)| visible(node) && !overlays.iter().any(|&(overlay, _)| overlay == **id))
        .map(|(&id, _)| id)
        .collect();
    let bitmap = window_text_bitmap_item(api, window, capture)
        .filter(|item| maximum_priority.is_none_or(|limit| item.z <= limit));
    let z = nodes.iter().map(|id| api.text_nodes[id].z)
        .chain(bitmap.iter().map(|item| item.z)).max()?;
    let mut image = if let Some(item) = bitmap {
        let mut image = api.graph_images[&item.key].clone();
        premultiply_text_bitmap(&mut image);
        image
    } else {
        new_raster(surface.width.round() as u32, surface.height.round() as u32)?
    };
    let (x, y) = api.surface_world_position(window);
    let clip = api.surface_chain_clip(window).map(|mut clip| {
        clip.x -= x;
        clip.y -= y;
        clip
    });
    let draw = |dest: &mut DecodedImage, id: i32| {
        draw_window_text_node(api, dest, id, &api.text_nodes[&id], clip);
    };
    for id in &nodes {
        draw(&mut image, *id);
    }
    for (id, format) in overlays {
        if let Some(layer) = api.graph_layers.get(&id)
            && layer.enabled
            && let Some(mask) = api.graph_images.get(&layer.key)
        {
            super::bitmap_blend::blit_mask_clear(
                &mut image, mask, format, layer.x as i32, layer.y as i32, surface.punch_items_mask_parameter,
            );
        }
        if let Some(node) = api.text_nodes.get(&id)
            && node.enabled
        {
            let mut mask = new_raster(image.width, image.height)?;
            draw(&mut mask, id);
            super::bitmap_blend::blit_mask_clear(&mut image, &mask, 2, 0, 0, surface.punch_items_mask_parameter);
        }
    }
    // Glyphs blended onto a transparent raster have premultiplied RGB.
    // Both the CPU compositor and GPU textures expect straight alpha.
    unpremultiply_text_bitmap(&mut image);
    let item = window_text_bitmap_draw_item(
        api, window, capture, format!("{MASKED_WINDOW_TEXT_PREFIX}{window}"), &image, z,
    );
    Some(MaskedWindowText {
        image,
        nodes,
        item,
    })
}

/// The same retained scene traversal, in a caller-supplied bitmap viewport.
/// Graph91:05 captures at (-x,-y); objects beyond the screen edge can still
/// contribute to the offscreen destination.
pub(crate) fn compose_runtime_region(
    api: &RuntimeTraceApi,
    include_text: bool,
    maximum_priority: Option<i32>,
    origin: [i32; 2],
    size: (u32, u32),
) -> DecodedImage {
    let (width, height) = size;
    let Some(mut out) = new_raster(width, height) else {
        return DecodedImage {
            width: 0,
            height: 0,
            rgba: Vec::new(),
        };
    };
    clear_region(&mut out);
    draw_runtime_region(
        api, include_text, maximum_priority, origin, api.graph_output_draw_items(), &mut out,
    );
    out
}

fn clear_region(out: &mut DecodedImage) {
    for pixel in out.rgba.as_chunks_mut::<4>().0 {
        *pixel = [0, 0, 0, 255];
    }
}

/// Graph91:05 writes into the bitmap allocated by Graph90:11. A zoomed
/// background can be much larger than the screen or a scratch raster.
pub(super) fn capture_runtime_region(
    api: &mut RuntimeTraceApi,
    bitmap: i32,
    priority: i32,
    origin: [i32; 2],
    size: (u32, u32),
) -> crate::VmResult<()> {
    let missing = || crate::VmError::Runtime("native scene capture destination disappeared".into());
    // Keep errors available to the frontend even when the VM stops here.
    let raster_error = || RASTER_ERROR.with(|error| error.borrow().clone());
    let scratch = || -> crate::VmResult<DecodedImage> {
        let mut image = new_raster(size.0, size.1).ok_or_else(|| {
            crate::VmError::Runtime(raster_error().unwrap_or_else(|| "scene capture failed".into()))
        })?;
        clear_region(&mut image);
        Ok(image)
    };

    // Clear before refreshing filters so that references to the destination
    // see opaque black, never the previous scene. Keep atlas storage intact.
    let key = api
        .resolve_graph_resource(bitmap)
        .filter(|resource| resource.source_rect.is_none())
        .map(|resource| resource.key.clone());
    let cleared = if let Some(key) = &key
        && let Some(image) = api.graph_images.get(key)
    {
        if (image.width, image.height) != size
            || raster_byte_len(size.0, size.1).ok() != Some(image.rgba.len())
        {
            return Err(crate::VmError::Runtime("invalid scene capture bitmap storage".into()));
        }
        let mut image = api.graph_images.remove(key).ok_or_else(missing)?;
        clear_region(&mut image);
        image
    } else {
        scratch()?
    };
    if !api.replace_graph_bitmap_pixels(bitmap, cleared) {
        return Err(missing());
    }
    api.clear_bitmap_text(bitmap);
    api.refresh_aux_masked_mode5_sprites();
    api.refresh_linked_sprite_masks();
    api.refresh_native_sprite_filters();
    api.refresh_native_filters();

    let items = api.graph_output_draw_items();
    // A visible alias or a selection mask must still read the cleared bitmap
    // while the rest of the scene is composited. Only detach an unshared target.
    let is_source = |key: &str| {
        items.iter().any(|item| item.key == key)
            || api.graph_surfaces.iter().any(|(&window, surface)| {
                surface.punch_items && api.window_selection_overlays(window).any(|(id, _)| {
                    api.graph_layers.get(&id).is_some_and(|layer| layer.key == key)
                })
            })
    };
    let mut out = match key {
        Some(key) if !is_source(&key) => api.graph_images.remove(&key).ok_or_else(missing)?,
        _ => scratch()?,
    };
    draw_runtime_region(api, true, Some(priority), origin, items, &mut out);
    if !api.replace_graph_bitmap_pixels(bitmap, out) {
        return Err(missing());
    }
    api.clear_bitmap_text(bitmap);
    if let Some(error) = raster_error() {
        return Err(crate::VmError::Runtime(error));
    }
    Ok(())
}

fn draw_runtime_region(
    api: &RuntimeTraceApi,
    include_text: bool,
    maximum_priority: Option<i32>,
    origin: [i32; 2],
    draw_items: Vec<RuntimeGraphDrawItem>,
    out: &mut DecodedImage,
) {
    // sub_430D30 draws the same CObjectManager list as the frame, stopping at
    // the priority bound; stale Back-class resources are not part of it.
    //
    // A bounded capture starts from the current background whatever its own
    // priority. Wonderful Everyday's scrgrp2._bp captures the two frames of a
    // scene change up to priority 71 (90:05 into 130 and 128) while its BackF
    // holds the background at 72, the default priority when it was built,
    // above the scene's sprites (16 + n). Without it both captures, and so
    // the whole transition, were black.
    let (backgrounds, others): (Vec<_>, Vec<_>) = draw_items.into_iter().partition(|item| {
        maximum_priority.is_some()
            && item
                .owner_object
                .and_then(|owner| api.graph_object_properties.get(&owner))
                .is_some_and(|properties| properties.background.is_some())
    });
    let others = others
        .into_iter()
        .filter(|item| maximum_priority.is_none_or(|maximum| item.z <= maximum));
    for item in backgrounds.into_iter().chain(others) {
        let Some(src) = api.graph_images.get(&item.key) else {
            continue;
        };
        let item = translated_item(item, origin);
        composite_runtime_item(out, src, &item);
    }

    if include_text && std::env::var_os("ETHORNELL_SNAPSHOT_HIDE_TEXT").is_none() {
        let mut masked_nodes = std::collections::BTreeSet::new();
        for &window in api.graph_surfaces.keys() {
            if let Some(plane) = mask_window_text(api, window, false, maximum_priority) {
                masked_nodes.extend(plane.nodes);
                let item = translated_item(plane.item, origin);
                composite_runtime_item(out, &plane.image, &item);
            } else if let Some(item) = window_text_bitmap_item(api, window, false)
                && maximum_priority.is_none_or(|limit| item.z <= limit)
            {
                let image = &api.graph_images[&item.key];
                composite_runtime_item(out, image, &translated_item(item, origin));
            }
        }
        for node in api.text_nodes.iter()
            .filter(|(id, _)| !masked_nodes.contains(*id))
            .flat_map(|(&id, node)| api.presentation_text_nodes(id, node))
        {
            if maximum_priority.is_none_or(|maximum| node.z <= maximum)
                && api.should_draw_text_node(&node)
            {
                let mut positioned = (*node).clone();
                positioned.style_spans = api.text_node_style_spans(&node);
                if let Some(surface) = node
                    .target_surface
                    .filter(|surface| api.graph_surfaces.contains_key(surface))
                {
                    let (surface_x, surface_y) = api.surface_world_position(surface);
                    positioned.x += surface_x;
                    positioned.y += surface_y;
                    positioned.color[3] *= api.surface_display_opacity(surface);
                }
                positioned.x -= origin[0] as f32;
                positioned.y -= origin[1] as f32;
                let clip = node
                    .target_surface
                    .and_then(|surface| api.surface_chain_clip(surface))
                    .map(|mut clip| { clip.x -= origin[0] as f32; clip.y -= origin[1] as f32; clip });
                let _face = api.select_surface_font(node.target_surface);
                draw_transformed_text_node(
                    out,
                    &positioned,
                    api.formatted_text_layout(&positioned),
                    api.text_node_shadow(&positioned),
                    clip,
                    api.named_font_transform(node.target_surface),
                );
            }
        }
    }

    // A playing DirectShow movie covers the whole frame, text included. It
    // is not part of the object list, so a bounded capture leaves it out.
    if maximum_priority.is_none()
        && let Some(item) = api.directshow_movie_draw_item()
        && let Some(src) = api.graph_images.get(&item.key)
    {
        let item = translated_item(item, origin);
        composite_runtime_item(out, src, &item);
    }
}

pub(crate) fn compose_window_bitmap(api: &RuntimeTraceApi, window: i32) -> Option<DecodedImage> {
    // The window's local bitmap includes its text. Child sprites are separate
    // drawables, and presentation opacity and viewport offsets apply later.
    let surface = api.graph_surfaces.get(&window)?;
    let mut image = api.graph_bitmap_image(surface.resource_id.unwrap_or(window))?;
    for node in api
        .text_nodes
        .iter()
        .filter(|(_, node)| node.target_surface == Some(window))
        .flat_map(|(&id, node)| api.presentation_text_nodes(id, node))
        .filter(|node| node.enabled && !node.text.is_empty())
    {
        let mut positioned = (*node).clone();
        positioned.style_spans = api.text_node_style_spans(&node);
        let _face = api.select_surface_font(node.target_surface);
        draw_transformed_text_node(
            &mut image,
            &positioned,
            api.formatted_text_layout(&positioned),
            api.text_node_shadow(&positioned),
            None,
            api.named_font_transform(Some(window)),
        );
    }
    Some(image)
}

pub(crate) fn compose_graph_object(
    api: &RuntimeTraceApi,
    object: i32,
    target_size: Option<(u32, u32)>,
) -> Option<DecodedImage> {
    let surface = api.graph_surfaces.get(&object);
    let selected_layers = api
        .graph_layers
        .iter()
        .filter(|(id, layer)| {
            surface.is_some_and(|_| layer.target_surface == Some(object))
                || **id == object
                || layer.owner_object == Some(object)
        })
        .collect::<Vec<_>>();
    let selected_text = api
        .text_nodes
        .iter()
        .filter(|(_, node)| node.target_surface.is_none_or(|id| api.window_text_visible(id)))
        .filter(|(_, node)| {
            surface.is_some_and(|_| node.target_surface == Some(object))
                || node.owner_object == Some(object)
        })
        .collect::<Vec<_>>();

    let (origin_x, origin_y, content_width, content_height) = if let Some(surface) = surface {
        let (world_x, world_y) = api.surface_world_position(surface.id);
        (
            world_x,
            world_y,
            surface.viewport_width.max(surface.width).max(1.0),
            surface.viewport_height.max(surface.height).max(1.0),
        )
    } else {
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for (layer_id, layer) in &selected_layers {
            let (x, y, _) = api.layer_world_transform(**layer_id, layer);
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x + (layer.width * layer.scale_x).abs());
            max_y = max_y.max(y + (layer.height * layer.scale_y).abs());
        }
        for (_, node) in &selected_text {
            let (surface_x, surface_y) = node
                .target_surface
                .filter(|id| api.graph_surfaces.contains_key(id))
                .map(|id| api.surface_world_position(id))
                .unwrap_or_default();
            let x = surface_x + node.x;
            let y = surface_y + node.y;
            let line_count = node.text.lines().count().max(1) as f32;
            let max_line_chars = node
                .text
                .lines()
                .map(|line| line.chars().count())
                .max()
                .unwrap_or_default() as f32;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x + (max_line_chars * node.size * 0.6).max(node.size));
            max_y = max_y.max(y + (line_count * node.size * 1.35).max(node.size));
        }
        if !min_x.is_finite() || !min_y.is_finite() {
            return None;
        }
        (
            min_x,
            min_y,
            (max_x - min_x).ceil().max(1.0),
            (max_y - min_y).ceil().max(1.0),
        )
    };
    let (width, height) = target_size
        .filter(|(width, height)| *width > 0 && *height > 0)
        .unwrap_or((content_width.ceil() as u32, content_height.ceil() as u32));
    let mut out = new_raster(width.max(1), height.max(1))?;

    if let Some(surface) = surface
        && api.window_background_enabled(surface.id)
        && let Some(resource_id) = surface.resource_id
        && let Some((key, region)) = api.resource_image_region(resource_id)
        && let Some(source) = api.graph_images.get(key)
    {
        let viewport_x = surface.viewport_x.max(0.0);
        let viewport_y = surface.viewport_y.max(0.0);
        let draw_width = surface
            .viewport_width
            .min(region.width - viewport_x)
            .max(0.0);
        let draw_height = surface
            .viewport_height
            .min(region.height - viewport_y)
            .max(0.0);
        composite_nearest(
            &mut out,
            source,
            0.0,
            0.0,
            draw_width,
            draw_height,
            region.x + viewport_x,
            region.y + viewport_y,
            draw_width,
            draw_height,
            surface.opacity,
            api.graph_object_properties
                .get(&surface.id)
                .map(|properties| properties.blend_mode)
                .unwrap_or(128),
            None,
        );
    }

    let mut draw_items = selected_layers
        .into_iter()
        .filter_map(|(id, layer)| capture_draw_item(api, *id, layer, origin_x, origin_y))
        .collect::<Vec<_>>();
    draw_items.sort_by_key(crate::runtime::graph::native_draw_order);
    for item in draw_items {
        let Some(source) = api.graph_images.get(&item.key) else {
            continue;
        };
        composite_runtime_item(&mut out, source, &item);
    }

    let masked = mask_window_text(api, object, true, None);
    let text_bitmap = masked.as_ref().map(|plane| (plane.item.clone(), &plane.image))
        .or_else(|| {
            let item = window_text_bitmap_item(api, object, true)?;
            let image = &api.graph_images[&item.key];
            Some((item, image))
        });
    if let Some((mut item, image)) = text_bitmap {
        item.x -= origin_x;
        item.y -= origin_y;
        if let Some(clip) = &mut item.clip {
            clip.x -= origin_x;
            clip.y -= origin_y;
        }
        composite_runtime_item(&mut out, image, &item);
    }
    for node in selected_text.into_iter()
        .filter(|(id, _)| masked.as_ref().is_none_or(|plane| !plane.nodes.contains(id)))
        .flat_map(|(&id, node)| api.presentation_text_nodes(id, node))
    {
        if !node.enabled || !api.object_enabled_for_layer(node.owner_object) || node.text.is_empty()
        {
            continue;
        }
        let mut positioned = (*node).clone();
        positioned.style_spans = api.text_node_style_spans(&node);
        if let Some(surface) = node
            .target_surface
            .filter(|surface| api.graph_surfaces.contains_key(surface))
        {
            let (surface_x, surface_y) = api.surface_world_position(surface);
            positioned.x += surface_x;
            positioned.y += surface_y;
        }
        positioned.x -= origin_x;
        positioned.y -= origin_y;
        let clip = node
            .target_surface
            .and_then(|surface| api.surface_chain_clip(surface))
            .map(|clip| crate::runtime::graph::RuntimeClipRect {
                x: clip.x - origin_x,
                y: clip.y - origin_y,
                width: clip.width,
                height: clip.height,
            });
        let _face = api.select_surface_font(node.target_surface);
        draw_transformed_text_node(
            &mut out,
            &positioned,
            api.formatted_text_layout(&positioned),
            api.text_node_shadow(&positioned),
            clip,
            api.named_font_transform(node.target_surface),
        );
    }

    Some(out)
}

fn translated_item(mut item: RuntimeGraphDrawItem, origin: [i32; 2]) -> RuntimeGraphDrawItem {
    item.x -= origin[0] as f32;
    item.y -= origin[1] as f32;
    if let Some(quad) = item.destination_quad.as_mut() {
        for point in quad { point[0] -= origin[0] as f32; point[1] -= origin[1] as f32; }
    }
    if let Some(clip) = item.clip.as_mut() { clip.x -= origin[0] as f32; clip.y -= origin[1] as f32; }
    item
}

fn capture_draw_item(
    api: &RuntimeTraceApi,
    layer_id: i32,
    layer: &RuntimeGraphLayer,
    origin_x: f32,
    origin_y: f32,
) -> Option<RuntimeGraphDrawItem> {
    if layer.owner_object.unwrap_or(layer_id) == layer_id
        && api.display_tree.kind(layer_id) == Some(crate::runtime::display_tree::NativeDisplayKind::Sprite)
    {
        // Sprite captures use the same masked/filtered output as presentation.
        // Work-bitmap copies never capture the hidden mask as a second image.
        let mut item = api.graph_output_draw_items().into_iter()
            .find(|item| item.owner_object == Some(layer_id))?;
        item.x -= origin_x;
        item.y -= origin_y;
        if let Some(quad) = item.destination_quad.as_mut() {
            for point in quad { point[0] -= origin_x; point[1] -= origin_y; }
        }
        if let Some(clip) = item.clip.as_mut() { clip.x -= origin_x; clip.y -= origin_y; }
        return Some(item);
    }
    if !layer.draw_enabled
        || !layer.enabled
        || !api.object_enabled_for_layer(layer.owner_object)
    {
        return None;
    }
    let object_opacity =
        api.object_chain_opacity(layer.owner_object.filter(|object| *object != layer_id));
    let node_properties = api.graph_object_properties.get(&layer_id);
    let owner_properties = layer
        .owner_object
        .and_then(|object| api.graph_object_properties.get(&object));
    let node_opacity = if api.graph_transition_nodes.contains_key(&layer_id) {
        1.0
    } else {
        node_properties
            .map(crate::runtime::graph::RuntimeGraphObjectProperties::opacity)
            .unwrap_or(1.0)
    };
    let blend_mode = node_properties
        .or(owner_properties)
        .map(|properties| properties.blend_mode)
        .unwrap_or(128);
    let opacity = layer.opacity * node_opacity * object_opacity;
    if opacity <= 0.001 {
        return None;
    }
    let draw_key = api
        .message_control_layer_draw_key(layer_id, layer)
        .unwrap_or(layer.key.as_str());
    let image = api.graph_images.get(draw_key)?;
    if layer.width <= 0.0 || layer.height <= 0.0 {
        return None;
    }
    let src_x = layer.src_x.clamp(0.0, image.width.saturating_sub(1) as f32);
    let src_y = layer
        .src_y
        .clamp(0.0, image.height.saturating_sub(1) as f32);
    let src_width = layer.width.min(image.width as f32 - src_x).max(0.0);
    let src_height = layer.height.min(image.height as f32 - src_y).max(0.0);
    let width = (src_width * layer.scale_x).abs();
    let height = (src_height * layer.scale_y).abs();
    let (world_x, world_y, world_z) = api.layer_world_transform(layer_id, layer);
    let item_x = world_x - origin_x;
    let item_y = world_y - origin_y;
    // Mode5 render state belongs to the sprite's primary layer, whose layer
    // id is the sprite id. Do not leak that affine transform into any nested
    // auxiliary layer that merely shares the same owner.
    let mode5_render_state = api.graph_mode5_render_states.get(&layer_id).copied();
    let destination_quad = mode5_render_state.map(|state| {
        state
            .local_affine_quad
            .map(|[local_x, local_y]| [item_x + local_x, item_y + local_y])
    });
    let mut draw_clip = api
        .layer_display_clip(layer)
        .map(|clip| crate::runtime::graph::RuntimeClipRect {
            x: clip.x - origin_x,
            y: clip.y - origin_y,
            width: clip.width,
            height: clip.height,
        });
    if mode5_render_state.is_some() {
        let raster_clip = crate::runtime::graph::RuntimeClipRect {
            x: item_x,
            y: item_y,
            width,
            height,
        };
        draw_clip = Some(match draw_clip {
            Some(existing) => existing.intersection(raster_clip),
            None => raster_clip,
        });
    }
    (src_width > 0.0 && src_height > 0.0).then(|| RuntimeGraphDrawItem {
        owner_object: layer.owner_object.or(Some(layer_id)),
        key: draw_key.to_string(),
        x: item_x,
        y: item_y,
        width,
        height,
        src_x,
        src_y,
        src_width,
        src_height,
        opacity,
        ignore_source_alpha: api.graph_layer_ignores_source_alpha(layer_id, layer),
        rotation_degrees: layer.rotation_degrees,
        destination_quad,
        linear_sampling: mode5_render_state
            .map(|state| state.linear_sampling)
            .unwrap_or(true),
        clip: draw_clip,
        z: world_z,
        blend_mode,
        order_serial: api.display_order_serial(layer_id, layer.owner_object),
        hit_id: layer.hit_id,
    })
}

pub(crate) fn draw_text_node(
    dst: &mut DecodedImage,
    node: &crate::runtime::text::RuntimeTextNode,
    layout: crate::runtime::text::RuntimeFormattedTextLayout,
    shadow: TextNodeShadow,
    clip: Option<crate::runtime::graph::RuntimeClipRect>,
) {
    draw_transformed_text_node(dst, node, layout, shadow, clip, None);
}

fn draw_transformed_text_node(
    dst: &mut DecodedImage,
    node: &crate::runtime::text::RuntimeTextNode,
    layout: crate::runtime::text::RuntimeFormattedTextLayout,
    shadow: TextNodeShadow,
    clip: Option<crate::runtime::graph::RuntimeClipRect>,
    transform: Option<crate::runtime::native_graph_sys91::Graph91FontTransform>,
) {
    if !valid_raster(dst)
        || !valid_text_position(node.x, node.y)
        || !valid_text_raster(node.size, node.text.chars().count())
    {
        return;
    }
    let Some(font) = snapshot_font() else {
        draw_fallback_text(dst, node, clip);
        return;
    };
    let (default_shadow, message_effect) = match shadow {
        TextNodeShadow::Default(shadow) => (shadow, None),
        TextNodeShadow::Message(effect) => (None, effect),
    };
    let size = node.size.max(12.0);
    let line_height = layout.line_height;
    let max_x = (dst.width as f32 - 36.0).max(node.x + 64.0);
    let mut x = node.x;
    let ascent = FontProvider::cell_ascent(&font, size);
    let mut y = node.y + layout.body_y_offset + ascent;
    let mut char_index = 0usize;

    for ch in node.text.chars() {
        if ch == '\n' {
            x = node.x;
            y += line_height;
            char_index += 1;
            continue;
        }
        let style = runtime_text_style_at(&node.style_spans, char_index);
        let color = runtime_text_style_color(node.color, style);
        let bold = style.is_some_and(|style| style.style.bold);
        let italic = style.is_some_and(|style| style.style.italic);
        let resolved = resolve_glyph(&font, ch);
        let Some(id) = resolved.id else {
            char_index += 1;
            continue;
        };
        let advance = resolved.advance(size)
            + transform.map_or(0.0, |t| t.advance_adjustment(node.size));
        if x + advance > max_x {
            x = node.x;
            y += line_height;
        }
        if let Some(effect) = message_effect.filter(|effect| effect.mode == 2) {
            let placed = crate::runtime::text_layout::PlacedGlyph {
                ch,
                index: char_index,
                x,
                y: y - ascent,
            };
            rasterize_transformed_glyph_records(
                dst,
                1,
                &[placed],
                size,
                color,
                &|_| None,
                Some(effect),
                transform,
            );
            x += advance;
            char_index += 1;
            continue;
        }
        let glyph = id.with_scale_and_position(resolved.scale(size), point(x, y));
        if let Some(effect) = message_effect {
            let shadow_color = [
                ((effect.rgb >> 16) & 0xff) as f32 / 255.0,
                ((effect.rgb >> 8) & 0xff) as f32 / 255.0,
                (effect.rgb & 0xff) as f32 / 255.0,
                color[3] * effect.concentration as f32 / 256.0,
            ];
            draw_transformed_glyph(
                dst,
                &resolved.font,
                glyph.clone(),
                shadow_color,
                effect.dx,
                effect.dy,
                bold,
                italic,
                clip,
                transform,
            );
        } else if let Some((shadow_x, shadow_y, shadow_alpha)) =
            resolve_text_shadow(default_shadow, node.size)
        {
            draw_transformed_glyph(
                dst,
                &resolved.font,
                glyph.clone(),
                [0.0, 0.0, 0.0, color[3] * shadow_alpha],
                shadow_x,
                shadow_y,
                bold,
                italic,
                clip,
                transform,
            );
        }
        draw_transformed_glyph(dst, &resolved.font, glyph, color, 0, 0, bold, italic, clip, transform);
        x += advance;
        char_index += 1;
    }

    for (ruby, x, y, size) in crate::runtime::text::ruby_draw_runs(node, layout) {
        draw_text_run(
            dst,
            &font,
            &ruby,
            x,
            y,
            size,
            node.color,
            default_shadow,
            clip,
        );
    }
}

fn draw_text_run(
    dst: &mut DecodedImage,
    font: &FontArc,
    text: &str,
    mut x: f32,
    y: f32,
    size: f32,
    color: [f32; 4],
    shadow: Option<(i32, i32, i32)>,
    clip: Option<crate::runtime::graph::RuntimeClipRect>,
) {
    if !valid_text_position(x, y) || !valid_text_raster(size, text.chars().count()) {
        return;
    }
    let baseline = y + FontProvider::cell_ascent(font, size);
    for ch in text.chars() {
        let resolved = resolve_glyph(font, ch);
        let Some(id) = resolved.id else { continue };
        let advance = resolved.advance(size);
        let glyph = id.with_scale_and_position(resolved.scale(size), point(x, baseline));
        if let Some((shadow_x, shadow_y, shadow_alpha)) = resolve_text_shadow(shadow, size) {
            draw_glyph(
                dst,
                &resolved.font,
                glyph.clone(),
                [0.0, 0.0, 0.0, color[3] * shadow_alpha],
                shadow_x,
                shadow_y,
                false,
                false,
                clip,
            );
        }
        draw_glyph(dst, &resolved.font, glyph, color, 0, 0, false, false, clip);
        x += advance;
    }
}

fn resolve_text_shadow(
    shadow: Option<(i32, i32, i32)>,
    font_height: f32,
) -> Option<(i32, i32, f32)> {
    let (x_percent, y_percent, concentration) = shadow?;
    let height = font_height.max(0.0).round() as i32;
    Some((
        height.saturating_mul(x_percent) / 100,
        height.saturating_mul(y_percent) / 100,
        (256 - concentration.clamp(0, 256)) as f32 / 256.0,
    ))
}

fn snapshot_font() -> Option<FontArc> {
    // Production frontends select the primary face at session startup.
    let font = SESSION_FONT.with(|s| s.borrow().clone());
    if font.is_none() {
        record_raster_error("CPU font session not initialized");
    }
    font
}

/// Rasterize the target's direct bitmap-text path into an existing RGBA
/// bitmap. Unlike `draw_text_node`, this routine intentionally has no
/// message-window margin or automatic wrapping: Graph92:9C/sub_434C50 writes
/// glyphs into the caller-provided bitmap at the supplied coordinates and
/// advances only on explicit newlines.
pub(crate) fn rasterize_bitmap_text(
    dst: &mut DecodedImage,
    text: &str,
    start_x: i32,
    start_y: i32,
    size: f32,
    spacing: f32,
    horizontal_scale_percent: f32,
    color: [f32; 4],
) -> (i32, i32) {
    if !valid_raster(dst)
        || !valid_text_position(start_x as f32, start_y as f32)
        || !valid_text_raster(size, text.chars().count())
    {
        return (start_x, start_y);
    }
    if !spacing.is_finite() || !horizontal_scale_percent.is_finite() {
        record_raster_error("non-finite CPU bitmap text spacing/scale");
        return (start_x, start_y);
    }
    let size = size.max(1.0);
    let horizontal_scale = if horizontal_scale_percent > 0.0 {
        horizontal_scale_percent / 100.0
    } else {
        1.0
    };
    let line_height = size.max(1.0);
    let mut x = start_x as f32;
    let mut line_y = start_y as f32;

    let Some(font) = snapshot_font() else {
        let char_w = (size * 0.55).max(1.0);
        let char_h = (size * 0.85).max(1.0) as i32;
        for ch in text.chars().filter(|&ch| ch != ZERO_WIDTH_SPACE) {
            if ch == '\n' {
                x = start_x as f32;
                line_y += line_height;
                continue;
            }
            let width = (char_w * horizontal_scale).max(1.0).round() as i32;
            fill_rect(
                dst,
                x.round() as i32,
                line_y.round() as i32,
                width,
                char_h,
                color,
                None,
            );
            x += char_w * horizontal_scale + spacing;
        }
        return (x.round() as i32, line_y.round() as i32);
    };

    for ch in text.chars() {
        if ch == '\n' {
            x = start_x as f32;
            line_y += line_height;
            continue;
        }
        let resolved = resolve_glyph(&font, ch);
        let Some(id) = resolved.id else { continue };
        let advance = resolved.advance(size);
        let baseline = line_y + FontProvider::cell_ascent(&font, size);
        let glyph = id.with_scale_and_position(resolved.scale(size), point(x, baseline));
        draw_glyph(dst, &resolved.font, glyph, color, 0, 0, false, false, None);
        // Config resources use 100%; preserve the target's horizontal-scale
        // advance contract for other callers even though ab_glyph does not
        // provide an inexpensive per-glyph X-only transform here.
        x += advance * horizontal_scale + spacing;
    }
    (x.round() as i32, line_y.round() as i32)
}

/// One glyph of the Graph92:1E direct text path: a `width` x `height`
/// format-2 cell (ink is `color | 0xFF000000`, the rest transparent) to be
/// blitted with mode 0 at (`x`, `y`).
pub(crate) struct DirectTextGlyph {
    pub x: i32,
    pub y: i32,
    pub cell: DecodedImage,
}

#[derive(Clone, Copy)]
pub(crate) enum BitmapText<'a> {
    ShiftJis(&'a [u8]),
    Unicode(&'a str),
}

#[derive(Clone, Copy)]
enum BitmapTextGlyph {
    Native(u32),
    Unicode(char),
}

impl BitmapTextGlyph {
    fn code(self) -> u32 {
        match self {
            Self::Native(code) => code,
            Self::Unicode(ch) => u32::from(ch),
        }
    }

    fn text(self) -> String {
        match self {
            Self::Unicode(ch) => ch.to_string(),
            Self::Native(code) if code < 0x100 => {
                encoding_rs::SHIFT_JIS.decode(&[code as u8]).0.into_owned()
            }
            Self::Native(code) => encoding_rs::SHIFT_JIS
                .decode(&[(code >> 8) as u8, code as u8]).0.into_owned(),
        }
    }
}

impl BitmapText<'_> {
    fn len(self) -> usize {
        match self {
            Self::ShiftJis(bytes) => bytes.len(),
            Self::Unicode(text) => text.chars().count(),
        }
    }

    fn next(&mut self) -> Option<(BitmapTextGlyph, bool)> {
        match self {
            Self::ShiftJis(bytes) => {
                let (&lead, tail) = bytes.split_first()?;
                if lead == 0 {
                    return None;
                }
                let double = lead >= 0x80 && !(0xa0..0xe0).contains(&lead);
                let code = if double {
                    (u32::from(lead) << 8) | u32::from(tail.first().copied().unwrap_or(0))
                } else {
                    u32::from(lead)
                };
                *bytes = if double && !tail.is_empty() { &tail[1..] } else { tail };
                Some((BitmapTextGlyph::Native(code), double))
            }
            Self::Unicode(text) => {
                let ch = text.chars().next()?;
                if ch == '\0' {
                    return None;
                }
                *text = &text[ch.len_utf8()..];
                let mut buf = [0; 4];
                let (bytes, _, errors) = encoding_rs::SHIFT_JIS.encode(ch.encode_utf8(&mut buf));
                if errors {
                    Some((BitmapTextGlyph::Unicode(ch), true))
                } else {
                    // Keep legacy half-width cells and custom glyph codes
                    // for characters in the native repertoire.
                    BitmapText::ShiftJis(&bytes).next()
                }
            }
        }
    }

    fn take_pitch(&mut self) -> i32 {
        match self {
            Self::ShiftJis(bytes) => bytes.split_first().map_or(0, |(&pitch, tail)| {
                *bytes = tail;
                i32::from(pitch)
            }),
            Self::Unicode(text) => text.chars().next().map_or(0, |ch| {
                *text = &text[ch.len_utf8()..];
                i32::from(u8::try_from(ch).unwrap_or(0))
            }),
        }
    }
}

/// Use the native glyph codes where the text fits CP932. Otherwise retain
/// the Unicode characters that the caller has already decoded.
pub(crate) fn with_bitmap_text<T>(
    text: &str,
    layout: impl FnOnce(BitmapText<'_>) -> T,
) -> T {
    let (encoded, _, errors) = encoding_rs::SHIFT_JIS.encode(text);
    if errors {
        layout(BitmapText::Unicode(text))
    } else {
        layout(BitmapText::ShiftJis(&encoded))
    }
}

/// sub_403840: lay out Shift-JIS `bytes` from (`start_x`, `start_y`).
/// Every character occupies a fixed cell: `size` wide for a double-byte
/// code, `size / 2` for a single byte, advancing by that width plus
/// `spacing`. 0x03 <n> sets the line pitch to n percent of `size`, 0x04
/// wraps at the bitmap width, 0x0A starts a new line; other control bytes
/// are skipped. Layout stops at the first glyph that does not overlap the
/// `bitmap_width` x `bitmap_height` bitmap (sub_40A530 returns 4).
/// Returns the glyphs and the accumulated advance.
pub(crate) fn layout_direct_bitmap_text(
    mut text: BitmapText<'_>,
    start_x: i32,
    start_y: i32,
    size: u32,
    bold: bool,
    spacing: i32,
    packed_rgb: u32,
    bitmap_width: u32,
    bitmap_height: u32,
) -> (Vec<DirectTextGlyph>, i32) {
    if !valid_text_raster(size as f32, text.len()) {
        return (Vec::new(), 0);
    }
    let size_i = size as i32;
    let mut glyphs = Vec::new();
    let mut x = start_x;
    let mut y = start_y;
    let mut line_percent = 100_i32;
    let mut wrap: u32 = 0;
    let mut total = 0_i32;
    let mut allocated = 0usize;
    while let Some((glyph, double)) = text.next() {
        if matches!(glyph, BitmapTextGlyph::Unicode(ZERO_WIDTH_SPACE)) {
            continue;
        }
        let code = glyph.code();
        if code >= 0x20 {
            let width = if double { size } else { size >> 1 };
            if wrap != 0 && (x as i64 + i64::from(width)) > i64::from(wrap) {
                x = start_x;
                y = y.wrapping_add(size_i * line_percent / 100);
            }
            let visible = i64::from(x) < i64::from(bitmap_width)
                && i64::from(x) + i64::from(width) > 0
                && i64::from(y) < i64::from(bitmap_height)
                && i64::from(y) + i64::from(size) > 0;
            if !visible {
                break;
            }
            let cell_bytes = width.max(1) as usize * size as usize * 4;
            allocated = allocated.saturating_add(cell_bytes);
            if allocated > MAX_TEXT_CELL_BYTES {
                record_raster_error("direct text cell budget exceeded");
                return (Vec::new(), 0);
            }
            let ink = direct_text_glyph_cell(glyph, size, bold);
            if ink.is_empty() && size != 0 {
                return (Vec::new(), 0);
            }
            let Some(mut cell) = new_raster(width.max(1), size) else {
                return (Vec::new(), 0);
            };
            let rgba = [
                (packed_rgb >> 16) as u8,
                (packed_rgb >> 8) as u8,
                packed_rgb as u8,
                0xFF,
            ];
            for row in 0..size {
                for col in 0..width {
                    if ink[(row * size + col) as usize] {
                        let at = ((row * cell.width + col) * 4) as usize;
                        cell.rgba[at..at + 4].copy_from_slice(&rgba);
                    }
                }
            }
            if width > 0 {
                glyphs.push(DirectTextGlyph { x, y, cell });
            }
            x = x.wrapping_add((width as i32).wrapping_add(spacing));
            total = total.wrapping_add((width as i32).wrapping_add(spacing));
        } else {
            match code {
                3 => line_percent = text.take_pitch(),
                4 => wrap = bitmap_width,
                10 => {
                    x = start_x;
                    y = y.wrapping_add(size_i * line_percent / 100);
                }
                _ => {}
            }
        }
    }
    (glyphs, total)
}

/// 403600/403680 -> 4097F0: immediate plain SJIS text. Font width is a
/// percentage, bold is Boolean, the ninth operand selects proportional cells,
/// and the tenth is packed RGB. Wrapping reserves one full cell at the right.
pub(crate) fn layout_styled_bitmap_text(
    mut text:BitmapText<'_>,origin:[i32;2],size:u32,width_percent:i32,bold:bool,
    proportional:bool,packed_rgb:u32,wrap:bool,line_pitch_percent:i32,bitmap:[u32;2]
)->(Vec<DirectTextGlyph>,i32) {
    const HANGING:&str=",.､｡:;?!ﾞﾟ･、。，．：；？！゛゜‐]})）〕］｝〉》」』】‘“";
    let mut glyphs=Vec::new();let (mut x,mut y)=(origin[0],origin[1]);let mut lines=1i32;
    let (mut result,mut maximum)=(0i32,0i32);let mut hanging=false;
    let full=(size as i32).wrapping_mul(width_percent)/100;
    let right=bitmap[0].wrapping_sub(full as u32);
    let line_step=(size as i32).wrapping_add((size as i32).wrapping_mul(line_pitch_percent)/100);
    let font=snapshot_font();let rgb=[(packed_rgb>>16) as u8,(packed_rgb>>8) as u8,packed_rgb as u8];
    let mut allocated=0usize;
    while let Some((glyph, double)) = text.next() {
        let text = glyph.text();
        let ch = text.chars().next().unwrap_or('\0');
        if ch == ZERO_WIDTH_SPACE {
            continue;
        }
        let lead = glyph.code();
        if lead==10 {lines=lines.wrapping_add(1);x=origin[0];y=y.wrapping_add(line_step);hanging=false;if !wrap {maximum=maximum.max(result);result=0;}continue;}
        let nominal=if double {full}else{full/2};
        let Some(mut cell)=new_raster((2*full).max(1) as u32,size) else{return (Vec::new(),0);};
        allocated=allocated.saturating_add(cell.rgba.len());if allocated>MAX_TEXT_CELL_BYTES {record_raster_error("styled text cell budget exceeded");return (Vec::new(),0);}
        let mut ink_left=cell.width;let mut ink_right=0u32;let mut has_ink=false;
        if let Some(font)=&font {
            let resolved = resolve_glyph(font, ch);
            let base = resolved.scale(size as f32);
            let scale = PxScale { x: base.x * width_percent as f32 / 100.0, y: base.y };
            let baseline = FontProvider::cell_ascent(font, size as f32);
            if let Some(outlined)=resolved.id.and_then(|id| resolved.font.outline_glyph(id.with_scale_and_position(scale,point(0.0,baseline)))) {
                let bounds=outlined.px_bounds();
                if valid_glyph_bounds(bounds) {outlined.draw(|gx,gy,coverage|{
                    let py=bounds.min.y as i32+gy as i32;let px=bounds.min.x as i32+gx as i32;
                    let alpha=(coverage.clamp(0.0,1.0)*255.0).round() as u8;
                    if py<0||py>=size as i32||alpha==0 {return;}
                    for dx in 0..=i32::from(bold) {let px=px+dx;if px<0||px>=cell.width as i32 {continue;}
                        let at=(py as usize*cell.width as usize+px as usize)*4;
                        if alpha>cell.rgba[at+3] {cell.rgba[at..at+4].copy_from_slice(&[rgb[0],rgb[1],rgb[2],alpha]);}
                        has_ink=true;ink_left=ink_left.min(px as u32);ink_right=ink_right.max(px as u32);
                    }
                });}
            }
        }
        let (cell_width,crop_x,padding)=if proportional {
            let ink_width=if has_ink {(ink_right-ink_left+1) as i32}else{nominal.max(0)};
            let ratio=16*ink_width/(size as i32).max(1);let padding=if ratio>=8 {1}else{[4,4,4,3,3,3,3,2][ratio.max(0) as usize]};
            (ink_width,if has_ink {ink_left as i32}else{0},padding)
        }else{(nominal,0,0)};
        let step=cell_width.wrapping_add(2*padding);
        if wrap && x.wrapping_add(step) as u32>right {
            if hanging||!HANGING.contains(ch) {y=y.wrapping_add(line_step);lines=lines.wrapping_add(1);x=origin[0];hanging=false;}else{hanging=true;}
        }
        let draw_x=x.wrapping_add(padding);
        if draw_x as i64>=bitmap[0] as i64||y as i64>=bitmap[1] as i64||draw_x as i64+cell_width as i64<=0||y as i64+size as i64<=0 {break;}
        let cropped=crate::runtime::graph::crop_decoded_image(&cell,crate::runtime::graph::RuntimeClipRect{x:crop_x as f32,y:0.0,width:cell_width.max(1) as f32,height:size as f32});
        glyphs.push(DirectTextGlyph{x:draw_x,y,cell:cropped});x=x.wrapping_add(step);
        if wrap {result=lines;}else{result=result.wrapping_add(step);}
    }
    (glyphs,if wrap {result}else{maximum.max(result)})
}

/// sub_42F790: draw one code with TextOut at (0, 0) into the font's
/// monochrome `size` x `size` DIB. 0x7F is drawn as U+2014 and 0xEF40 as
/// two U+2014; other codes at or above 0xEF40 draw nothing.
fn direct_text_glyph_cell(glyph: BitmapTextGlyph, size: u32, bold: bool) -> Vec<bool> {
    if !valid_text_raster(size as f32, 1) {
        return Vec::new();
    }
    let mut ink = vec![false; (size * size) as usize];
    let text = match glyph {
        BitmapTextGlyph::Native(0x7f) => "\u{2014}".into(),
        BitmapTextGlyph::Native(0xef40) => "\u{2014}\u{2014}".into(),
        BitmapTextGlyph::Native(code) if code >= 0xef40 => return ink,
        _ => glyph.text(),
    };
    let Some(font) = snapshot_font() else {
        return ink;
    };
    let mut pen = 0.0_f32;
    for ch in text.chars() {
        let resolved = resolve_glyph(&font, ch);
        let Some(id) = resolved.id else { continue };
        let glyph = id.with_scale_and_position(
            resolved.scale(size as f32), point(pen, FontProvider::cell_ascent(&font, size as f32)),
        );
        pen += resolved.advance(size as f32);
        let Some(outlined) = resolved.font.outline_glyph(glyph) else {
            continue;
        };
        let bounds = outlined.px_bounds();
        if !valid_glyph_bounds(bounds) {
            return Vec::new();
        }
        outlined.draw(|gx, gy, coverage| {
            if coverage < 0.5 {
                return;
            }
            let y = bounds.min.y as i32 + gy as i32;
            for dx in 0..=i32::from(bold) {
                let x = bounds.min.x as i32 + gx as i32 + dx;
                if (0..size as i32).contains(&x) && (0..size as i32).contains(&y) {
                    ink[(y as u32 * size + x as u32) as usize] = true;
                }
            }
        });
    }
    ink
}

/// Horizontal advance of one glyph, scaled by the horizontal percentage.
pub(crate) fn glyph_advance(ch: char, size: f32, horizontal_scale_percent: f32) -> f32 {
    if ch == ZERO_WIDTH_SPACE || !valid_text_raster(size, 1) {
        return 0.0;
    }
    let scale = if horizontal_scale_percent > 0.0 {
        horizontal_scale_percent / 100.0
    } else {
        1.0
    };
    let size = size.max(1.0);
    let base = match snapshot_font() {
        Some(font) => resolve_glyph(&font, ch).advance(size),
        None if ch.is_ascii() => size * 0.5,
        None => size,
    };
    base * scale
}

/// Draw glyphs placed by [`crate::runtime::text_layout::layout_text`]. `color_of` may
/// override the colour of a character (markup colour spans).
pub(crate) fn rasterize_placed_glyphs(
    dst: &mut DecodedImage,
    glyphs: &[crate::runtime::text_layout::PlacedGlyph],
    size: f32,
    color: [f32; 4],
    color_of: &dyn Fn(usize) -> Option<[f32; 4]>,
) {
    if !valid_raster(dst) || !valid_text_raster(size, glyphs.len()) {
        return;
    }
    let size = size.max(1.0);
    let font = snapshot_font();
    for glyph in glyphs {
        if glyph.ch == ZERO_WIDTH_SPACE {
            continue;
        }
        if !valid_text_position(glyph.x, glyph.y) {
            return;
        }
        let color = color_of(glyph.index).unwrap_or(color);
        match font.as_ref() {
            Some(font) => {
                let baseline = glyph.y + FontProvider::cell_ascent(font, size);
                let resolved = resolve_glyph(font, glyph.ch);
                let Some(id) = resolved.id else { continue };
                let placed = id.with_scale_and_position(resolved.scale(size), point(glyph.x, baseline));
                draw_glyph(dst, &resolved.font, placed, color, 0, 0, false, false, None);
            }
            None => fill_rect(
                dst,
                glyph.x.round() as i32,
                glyph.y.round() as i32,
                (size * 0.5).max(1.0) as i32,
                (size * 0.85).max(1.0) as i32,
                color,
                None,
            ),
        }
    }
}

/// How a text node's shadow is drawn: the process-wide drop shadow (x and y
/// as percent of the font size, concentration), or the style that a
/// 92:90/92:91 message call gave the node's window (`None`: no shadow).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextNodeShadow {
    Default(Option<(i32, i32, i32)>),
    Message(Option<TextShadow>),
}

/// The shadow style of the target text layout (`sub_434E30`): `mode` 1 is a
/// drop shadow offset by (`dx`, `dy`), mode 2 a glow of radius (`dx`, `dy`);
/// both use `rgb` and are blended with parameter `256 - concentration`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TextShadow {
    pub mode: i32,
    pub dx: i32,
    pub dy: i32,
    pub rgb: u32,
    pub concentration: i32,
}

/// One glyph as a format-2 image (straight alpha = coverage) and its
/// top-left position.
fn glyph_cell(
    font: &FontArc,
    ch: char,
    x: f32,
    y: f32,
    size: f32,
    rgb: [u8; 3],
    horizontal_scale:f32,
    bold:bool,
    italic:bool,
    transform: Option<crate::runtime::native_graph_sys91::Graph91FontTransform>,
) -> Option<(DecodedImage, i32, i32)> {
    if !valid_text_position(x, y) {
        return None;
    }
    let ratios = transform.map_or([1.0; 2], |t| t.scales());
    let resolved = resolve_glyph(font, ch);
    let base = resolved.scale(size);
    let scale = PxScale { x: base.x * horizontal_scale * ratios[0], y: base.y * ratios[1] };
    let baseline = (y + FontProvider::cell_ascent(font, size)) * ratios[1];
    let outlined = resolved.font.outline_glyph(
        resolved.id?
            .with_scale_and_position(scale, point(x * ratios[0], baseline)),
    )?;
    let bounds = outlined.px_bounds();
    if !valid_glyph_bounds(bounds) {
        return None;
    }
    let (left, top) = (bounds.min.x as i32, bounds.min.y as i32);
    let height = (bounds.max.y as i32 - top).max(1) as u32;
    let width = (bounds.max.x as i32 - left).max(1) as u32
        +u32::from(bold)+if italic {(height as f32*0.2).ceil() as u32} else {0};
    let mut cell = new_raster(width, height)?;
    outlined.draw(|gx, gy, coverage| {
        let gx=gx+if italic {((height-gy) as f32*0.2).round() as u32} else {0};
        for stroke in 0..=u32::from(bold) {
            let gx=gx+stroke;
            if gx < width && gy < height {
                let at = ((gy * width + gx) * 4) as usize;
                let alpha = (coverage.clamp(0.0, 1.0) * 255.0).round() as u8;
                if alpha > cell.rgba[at + 3] {cell.rgba[at..at + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], alpha]);}
            }
        }
    });
    if let Some(transform) = transform {
        let cell = crate::runtime::font_transform::reduce_glyph_coverage(&cell, ratios);
        let left = (left as f32 / ratios[0] + size * transform.offset_x as f32 / 65536.0).floor() as i32;
        let top = (top as f32 / ratios[1] + size * transform.offset_y as f32 / 65536.0).floor() as i32;
        Some((cell, left, top))
    } else { Some((cell, left, top)) }
}

/// sub_435290's per-character records, blitted onto `dst` (format
/// `dst_format`) in order by sub_437940 with mode 0. With a shadow, each
/// record is a transparent format-2 image holding the shadow (blend mode 1,
/// parameter 256 - concentration) and then the glyph (mode 0): mode 1 puts
/// the recoloured glyph (sub_4188D0) at (+dx, +dy); mode 2 draws the glyph
/// at (+dx, +dy) over a glow whose alpha is the clamped box sum of glyph
/// coverage within (dx, dy) (sub_433180).
pub(crate) fn rasterize_placed_glyph_records(
    dst: &mut DecodedImage,
    dst_format: i32,
    glyphs: &[crate::runtime::text_layout::PlacedGlyph],
    size: f32,
    color: [f32; 4],
    color_of: &dyn Fn(usize) -> Option<[f32; 4]>,
    shadow: Option<TextShadow>,
) {
    rasterize_transformed_glyph_records(dst, dst_format, glyphs, size, color, color_of, shadow, None);
}

pub(crate) fn rasterize_transformed_glyph_records(
    dst: &mut DecodedImage,
    dst_format: i32,
    glyphs: &[crate::runtime::text_layout::PlacedGlyph],
    size: f32,
    color: [f32; 4],
    color_of: &dyn Fn(usize) -> Option<[f32; 4]>,
    shadow: Option<TextShadow>,
    transform: Option<crate::runtime::native_graph_sys91::Graph91FontTransform>,
) {
    rasterize_styled_glyph_records(dst,dst_format,glyphs,size,color,color_of,shadow,transform,&|_|(size,1.,false,false));
}

pub(crate) fn rasterize_styled_glyph_records(
    dst:&mut DecodedImage,dst_format:i32,glyphs:&[crate::runtime::text_layout::PlacedGlyph],size:f32,
    color:[f32;4],color_of:&dyn Fn(usize)->Option<[f32;4]>,shadow:Option<TextShadow>,
    transform:Option<crate::runtime::native_graph_sys91::Graph91FontTransform>,
    metrics:&dyn Fn(usize)->(f32,f32,bool,bool),
) {
    if !valid_raster(dst) || !valid_text_raster(size, glyphs.len()) {
        return;
    }
    let Some(font) = snapshot_font() else {
        rasterize_placed_glyphs(dst, glyphs, size, color, color_of);
        return;
    };
    let byte = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    let shadow = shadow.filter(|shadow| matches!(shadow.mode, 1 | 2));
    for glyph in glyphs {
        let (size,width,bold,italic)=metrics(glyph.index);
        if !valid_text_raster(size,1)||!width.is_finite()||width<=0.||width>128. {record_raster_error("invalid styled glyph metrics");return;}
        let color = color_of(glyph.index).unwrap_or(color);
        let rgb = [byte(color[0]), byte(color[1]), byte(color[2])];
        let Some((cell, left, top)) = glyph_cell(&font, glyph.ch, glyph.x, glyph.y, size, rgb,width,bold,italic,transform)
        else {
            continue;
        };
        let Some(shadow) = shadow else {
            crate::runtime::bitmap_blend::blit_mode(dst, dst_format, &cell, 2, left, top, 0, 0);
            continue;
        };
        if shadow.dx > 1024 || shadow.dy > 1024 {
            record_raster_error("text shadow raster budget exceeded");
            return;
        }
        let (dx, dy) = (shadow.dx.max(0), shadow.dy.max(0));
        let shadow_rgb = [
            (shadow.rgb >> 16) as u8,
            (shadow.rgb >> 8) as u8,
            shadow.rgb as u8,
        ];
        let parameter = 256i32.saturating_sub(shadow.concentration);
        let (spread_x, spread_y) = if shadow.mode == 1 {
            (dx, dy)
        } else {
            (2 * dx, 2 * dy)
        };
        let width = cell.width + spread_x as u32;
        let height = cell.height + spread_y as u32;
        if shadow.mode == 2
            && u64::from(width) * u64::from(height) * (2 * dx + 1) as u64 * (2 * dy + 1) as u64
                > 50_000_000
        {
            record_raster_error("text glow work budget exceeded");
            return;
        }
        let Some(mut record) = new_raster(width, height) else {
            return;
        };
        if shadow.mode == 1 {
            let mut tinted = cell.clone();
            for pixel in tinted.rgba.as_chunks_mut::<4>().0 {
                pixel[..3].copy_from_slice(&shadow_rgb);
            }
            crate::runtime::bitmap_blend::blit_mode(&mut record, 2, &tinted, 2, dx, dy, 1, parameter);
            crate::runtime::bitmap_blend::blit_mode(&mut record, 2, &cell, 2, 0, 0, 0, 0);
        } else {
            let mut glow = record.clone();
            let cw = cell.width as usize;
            let ch = cell.height as usize;
            let sat_w = cw + 1;
            let mut sat = vec![0u32; sat_w * (ch + 1)];
            for cy in 0..ch {
                let mut row_sum = 0u32;
                let src_row = cy * cw;
                let prev_sat_row = cy * sat_w;
                let curr_sat_row = (cy + 1) * sat_w;
                for cx in 0..cw {
                    row_sum += u32::from(cell.rgba[(src_row + cx) * 4 + 3]);
                    sat[curr_sat_row + cx + 1] = sat[prev_sat_row + cx + 1] + row_sum;
                }
            }
            let cw_i = cw as i32;
            let ch_i = ch as i32;
            for y in 0..height as i32 {
                let y0 = (y - 2 * dy).clamp(0, ch_i) as usize;
                let y1 = (y + 1).clamp(0, ch_i) as usize;
                let row_at = (y as usize * width as usize) * 4;
                for x in 0..width as i32 {
                    let x0 = (x - 2 * dx).clamp(0, cw_i) as usize;
                    let x1 = (x + 1).clamp(0, cw_i) as usize;
                    let sum = if x0 < x1 && y0 < y1 {
                        sat[y1 * sat_w + x1] + sat[y0 * sat_w + x0]
                            - sat[y0 * sat_w + x1]
                            - sat[y1 * sat_w + x0]
                    } else {
                        0
                    };
                    let at = row_at + x as usize * 4;
                    glow.rgba[at..at + 4].copy_from_slice(&[
                        shadow_rgb[0],
                        shadow_rgb[1],
                        shadow_rgb[2],
                        sum.min(255) as u8,
                    ]);
                }
            }
            crate::runtime::bitmap_blend::blit_mode(&mut record, 2, &glow, 2, 0, 0, 1, parameter);
            crate::runtime::bitmap_blend::blit_mode(&mut record, 2, &cell, 2, dx, dy, 0, 0);
        }
        crate::runtime::bitmap_blend::blit_mode(dst, dst_format, &record, 2, left, top, 0, 0);
    }
}

pub(crate) fn measure_text_advance(text: &str, size: f32, spacing: f32) -> i32 {
    if !valid_text_raster(size, text.chars().count()) {
        return 0;
    }
    let characters = || text.chars().filter(|&ch| ch != ZERO_WIDTH_SPACE);
    let glyph_count = characters().count();
    if glyph_count == 0 {
        return 0;
    }
    let width = if let Some(font) = snapshot_font() {
        characters()
            .map(|character| resolve_glyph(&font, character).advance(size))
            .sum::<f32>()
    } else {
        characters()
            .map(|character| {
                if character.is_ascii() {
                    size * 0.5
                } else {
                    size
                }
            })
            .sum::<f32>()
    };
    (width + spacing * glyph_count as f32).round() as i32
}

fn draw_glyph(
    dst: &mut DecodedImage,
    font: &FontArc,
    glyph: ab_glyph::Glyph,
    color: [f32; 4],
    dx: i32,
    dy: i32,
    bold: bool,
    italic: bool,
    clip: Option<crate::runtime::graph::RuntimeClipRect>,
) {
    if !valid_text_position(glyph.position.x, glyph.position.y) {
        return;
    }
    let Some(outlined) = font.outline_glyph(glyph) else {
        return;
    };
    let bounds = outlined.px_bounds();
    if !valid_glyph_bounds(bounds) {
        return;
    }
    outlined.draw(|gx, gy, coverage| {
        let italic_dx = if italic {
            ((bounds.height() - gy as f32).max(0.0) * 0.20).round() as i32
        } else {
            0
        };
        let x = (bounds.min.x as i32)
            .saturating_add(gx as i32)
            .saturating_add(dx)
            .saturating_add(italic_dx);
        let y = (bounds.min.y as i32)
            .saturating_add(gy as i32)
            .saturating_add(dy);
        for bold_dx in 0..=i32::from(bold) {
            let x = x.saturating_add(bold_dx);
            if x < 0
                || y < 0
                || x >= dst.width as i32
                || y >= dst.height as i32
                || !point_in_clip(x, y, clip)
            {
                continue;
            }
            let alpha = (coverage * color[3]).clamp(0.0, 1.0);
            let src = [
                (color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                (color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                (color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                (alpha * 255.0).round() as u8,
            ];
            let i = ((y as u32 * dst.width + x as u32) * 4) as usize;
            blend_pixel_native(&mut dst.rgba[i..i + 4], &src, 1.0, 0);
        }
    });
}

fn draw_transformed_glyph(
    dst: &mut DecodedImage,
    font: &FontArc,
    glyph: ab_glyph::Glyph,
    color: [f32; 4],
    dx: i32,
    dy: i32,
    bold: bool,
    italic: bool,
    clip: Option<crate::runtime::graph::RuntimeClipRect>,
    transform: Option<crate::runtime::native_graph_sys91::Graph91FontTransform>,
) {
    let Some(transform) = transform else {
        return draw_glyph(dst, font, glyph, color, dx, dy, bold, italic, clip);
    };
    if !valid_text_position(glyph.position.x, glyph.position.y) { return; }
    let ratios = transform.scales();
    let size = glyph.scale.y;
    let logical_size = size / FontProvider::pixel_em_scale(font, 1.0).y;
    let high = ab_glyph::Glyph {
        scale: PxScale { x: glyph.scale.x * ratios[0], y: size * ratios[1] },
        position: point(glyph.position.x * ratios[0], glyph.position.y * ratios[1]),
        ..glyph
    };
    let Some(outline) = font.outline_glyph(high) else { return; };
    let bounds = outline.px_bounds();
    if !valid_glyph_bounds(bounds) { return; }
    let Some(mut cell) = new_raster(bounds.width() as u32, bounds.height() as u32) else { return; };
    outline.draw(|x, y, coverage| {
        let at = ((y * cell.width + x) * 4) as usize;
        cell.rgba[at..at+4].copy_from_slice(&[255, 255, 255, (coverage * 255.0).round() as u8]);
    });
    let cell = crate::runtime::font_transform::reduce_glyph_coverage(&cell, ratios);
    let left = (bounds.min.x / ratios[0] + logical_size * transform.offset_x as f32 / 65536.0).floor() as i32;
    let top = (bounds.min.y / ratios[1] + logical_size * transform.offset_y as f32 / 65536.0).floor() as i32;
    for gy in 0..cell.height {
        for gx in 0..cell.width {
            let coverage = cell.rgba[((gy * cell.width + gx) * 4 + 3) as usize] as f32 / 255.0;
            let italic_dx = if italic { ((cell.height - gy) as f32 * 0.20).round() as i32 } else { 0 };
            let y = top.saturating_add(gy as i32).saturating_add(dy);
            for bold_dx in 0..=i32::from(bold) {
                let x = left.saturating_add(gx as i32).saturating_add(dx).saturating_add(italic_dx).saturating_add(bold_dx);
                if x < 0 || y < 0 || x >= dst.width as i32 || y >= dst.height as i32 || !point_in_clip(x,y,clip) { continue; }
                let src = [
                    (color[0].clamp(0.0,1.0)*255.0).round() as u8,
                    (color[1].clamp(0.0,1.0)*255.0).round() as u8,
                    (color[2].clamp(0.0,1.0)*255.0).round() as u8,
                    (coverage*color[3]).clamp(0.0,1.0).mul_add(255.0,0.0).round() as u8,
                ];
                let at = ((y as u32*dst.width+x as u32)*4) as usize;
                blend_pixel_native(&mut dst.rgba[at..at+4],&src,1.0,0);
            }
        }
    }
}

fn runtime_text_style_at(
    styles: &[crate::runtime::text_anim::RuntimeTextStyleSpan],
    char_index: usize,
) -> Option<&crate::runtime::text_anim::RuntimeTextStyleSpan> {
    styles
        .iter()
        .find(|style| style.start_char <= char_index && char_index < style.end_char)
}

fn runtime_text_style_color(
    base: [f32; 4],
    style: Option<&crate::runtime::text_anim::RuntimeTextStyleSpan>,
) -> [f32; 4] {
    style
        .and_then(|style| style.style.packed_rgb)
        .map(|packed| {
            [
                ((packed >> 16) & 0xff) as f32 / 255.0,
                ((packed >> 8) & 0xff) as f32 / 255.0,
                (packed & 0xff) as f32 / 255.0,
                base[3],
            ]
        })
        .unwrap_or(base)
}

fn draw_fallback_text(
    dst: &mut DecodedImage,
    node: &crate::runtime::text::RuntimeTextNode,
    clip: Option<crate::runtime::graph::RuntimeClipRect>,
) {
    let mut x = node.x as i32;
    let mut y = node.y as i32;
    let char_w = (node.size * 0.55).max(8.0) as i32;
    let char_h = (node.size * 0.85).max(12.0) as i32;
    for (char_index, ch) in node.text.chars().enumerate() {
        if ch == ZERO_WIDTH_SPACE {
            continue;
        }
        if ch == '\n' || x + char_w >= dst.width as i32 - 36 {
            x = node.x as i32;
            y += (node.size * 1.35).max(18.0) as i32;
            if ch == '\n' {
                continue;
            }
        }
        let style = runtime_text_style_at(&node.style_spans, char_index);
        fill_rect(
            dst,
            x,
            y,
            char_w - 2 + i32::from(style.is_some_and(|style| style.style.bold)),
            char_h,
            runtime_text_style_color(node.color, style),
            clip,
        );
        x += char_w;
    }
}

fn fill_rect(
    dst: &mut DecodedImage,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    color: [f32; 4],
    clip: Option<crate::runtime::graph::RuntimeClipRect>,
) {
    for py in y.max(0)..y.saturating_add(height).min(dst.height as i32) {
        for px in x.max(0)..x.saturating_add(width).min(dst.width as i32) {
            if !point_in_clip(px, py, clip) {
                continue;
            }
            let src = [
                (color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                (color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                (color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                (color[3].clamp(0.0, 1.0) * 255.0).round() as u8,
            ];
            let i = ((py as u32 * dst.width + px as u32) * 4) as usize;
            blend_pixel_native(&mut dst.rgba[i..i + 4], &src, 1.0, 0);
        }
    }
}

fn point_in_clip(x: i32, y: i32, clip: Option<crate::runtime::graph::RuntimeClipRect>) -> bool {
    clip.is_none_or(|clip| {
        let x = x as f32;
        let y = y as f32;
        x >= clip.x && y >= clip.y && x < clip.x + clip.width && y < clip.y + clip.height
    })
}

pub(crate) fn composite_runtime_item(dst: &mut DecodedImage, src: &DecodedImage, item: &RuntimeGraphDrawItem) {
    if !valid_raster(dst) || !valid_raster(src) {
        return;
    }
    if let Some(quad) = crate::runtime::native_sprite_filters::item_quad(item) {
        composite_affine_mode5(
            dst,
            src,
            quad,
            item.src_x,
            item.src_y,
            item.src_width,
            item.src_height,
            item.opacity,
            item.blend_mode,
            item.clip,
            item.linear_sampling,
            item.ignore_source_alpha,
        );
    } else {
        composite_nearest_with_format(
            dst,
            src,
            item.x,
            item.y,
            item.width,
            item.height,
            item.src_x,
            item.src_y,
            item.src_width,
            item.src_height,
            item.opacity,
            item.blend_mode,
            item.clip,
            item.ignore_source_alpha,
        );
    }
}

fn composite_affine_mode5(
    dst: &mut DecodedImage,
    src: &DecodedImage,
    quad: [[f32; 2]; 4],
    src_x: f32,
    src_y: f32,
    src_width: f32,
    src_height: f32,
    opacity: f32,
    blend_mode: i32,
    clip: Option<crate::runtime::graph::RuntimeClipRect>,
    linear_sampling: bool,
    ignore_source_alpha: bool,
) {
    if src.width == 0 || src.height == 0 || src_width <= 0.0 || src_height <= 0.0 || opacity <= 0.0
    {
        return;
    }
    let [top_left, bottom_left, _bottom_right, top_right] = quad;
    let ux = top_right[0] - top_left[0];
    let uy = top_right[1] - top_left[1];
    let vx = bottom_left[0] - top_left[0];
    let vy = bottom_left[1] - top_left[1];
    let determinant = ux * vy - uy * vx;
    if determinant.abs() <= f32::EPSILON {
        return;
    }

    let min_x = quad
        .iter()
        .map(|point| point[0])
        .fold(f32::INFINITY, f32::min);
    let max_x = quad
        .iter()
        .map(|point| point[0])
        .fold(f32::NEG_INFINITY, f32::max);
    let min_y = quad
        .iter()
        .map(|point| point[1])
        .fold(f32::INFINITY, f32::min);
    let max_y = quad
        .iter()
        .map(|point| point[1])
        .fold(f32::NEG_INFINITY, f32::max);
    let clip_x0 = clip.map(|clip| clip.x).unwrap_or(0.0);
    let clip_y0 = clip.map(|clip| clip.y).unwrap_or(0.0);
    let clip_x1 = clip
        .map(|clip| clip.x + clip.width)
        .unwrap_or(dst.width as f32);
    let clip_y1 = clip
        .map(|clip| clip.y + clip.height)
        .unwrap_or(dst.height as f32);
    let x0 = min_x.floor().max(0.0).max(clip_x0) as i32;
    let y0 = min_y.floor().max(0.0).max(clip_y0) as i32;
    let x1 = max_x.ceil().min(dst.width as f32).min(clip_x1) as i32;
    let y1 = max_y.ceil().min(dst.height as f32).min(clip_y1) as i32;
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let alpha_scale = opacity.clamp(0.0, 1.0);
    let inv_det = 1.0 / determinant;
    let du_dx = vy * inv_det;
    let dv_dx = -uy * inv_det;
    let dst_w = dst.width as usize;
    let dst_px = dst.rgba.as_chunks_mut::<4>().0;
    let src_w = src.width as i32;
    let src_h = src.height as i32;
    let src_wu = src.width as usize;
    let src_px = src.rgba.as_chunks::<4>().0;
    let x0_u = x0 as usize;
    let x1_u = x1 as usize;
    let y0_u = y0 as usize;
    let y1_u = y1 as usize;
    let span_f = (x1 - x0) as f32;
    let x0_px = x0 as f32 + 0.5 - top_left[0];
    let direct_opaque_copy = ignore_source_alpha && alpha_scale == 1.0 && blend_mode == 128;
    let skip_zero_source_alpha = can_skip_zero_source_alpha(blend_mode, alpha_scale);
    let fixed_src_ok = src.width <= 16384 && src.height <= 16384;

    let render_rows = |band_y0: usize, band_dst: &mut [[u8; 4]]| {
        const ONE_Q24: u32 = 1 << 24;
        const SCALE_Q24: f64 = 16_777_216.0;
        const SCALE_Q16: f64 = 65_536.0;
        let band_rows = band_dst.len() / dst_w;
        let du_fp = (f64::from(du_dx) * SCALE_Q24).round() as i32;
        let dv_fp = (f64::from(dv_dx) * SCALE_Q24).round() as i32;
        let dsx_fp = (f64::from(du_dx) * f64::from(src_width) * SCALE_Q16).round() as i32;
        let dsy_fp = (f64::from(dv_dx) * f64::from(src_height) * SCALE_Q16).round() as i32;

        for row_idx in 0..band_rows {
            let dy = (band_y0 + row_idx) as i32;
            let py = dy as f32 + 0.5 - top_left[1];
            let u0 = (x0_px * vy - py * vx) * inv_det;
            let v0 = (ux * py - uy * x0_px) * inv_det;
            let dst_row = &mut band_dst[row_idx * dst_w + x0_u..row_idx * dst_w + x1_u];

            let use_fixed = fixed_src_ok
                && (u0.abs() + (du_dx * span_f).abs()) < 64.0
                && (v0.abs() + (dv_dx * span_f).abs()) < 64.0;
            if use_fixed {
                let mut u_fp = (f64::from(u0) * SCALE_Q24).round() as i32;
                let mut v_fp = (f64::from(v0) * SCALE_Q24).round() as i32;
                let mut sx_fp =
                    ((f64::from(src_x) + f64::from(u0) * f64::from(src_width) - 0.5) * SCALE_Q16)
                        .round() as i32;
                let mut sy_fp =
                    ((f64::from(src_y) + f64::from(v0) * f64::from(src_height) - 0.5) * SCALE_Q16)
                        .round() as i32;

                if linear_sampling && direct_opaque_copy {
                    for dst_cell in dst_row.iter_mut() {
                        if ((u_fp as u32) | (v_fp as u32)) < ONE_Q24 {
                            let ix = sx_fp >> 16;
                            let iy = sy_fp >> 16;
                            let fx = ((sx_fp >> 12) & 15) as u32;
                            let fy = ((sy_fp >> 12) & 15) as u32;
                            let (p00, p10, p01, p11) =
                                if ix >= 0 && iy >= 0 && ix + 1 < src_w && iy + 1 < src_h {
                                    let r0 = iy as usize * src_wu + ix as usize;
                                    let r1 = r0 + src_wu;
                                    (src_px[r0], src_px[r0 + 1], src_px[r1], src_px[r1 + 1])
                                } else {
                                    (
                                        source_pixel_or_zero(src, ix, iy),
                                        source_pixel_or_zero(src, ix + 1, iy),
                                        source_pixel_or_zero(src, ix, iy + 1),
                                        source_pixel_or_zero(src, ix + 1, iy + 1),
                                    )
                                };
                            if p00 != [0; 4] || p10 != [0; 4] || p01 != [0; 4] || p11 != [0; 4] {
                                let inv_fx = 16 - fx;
                                let inv_fy = 16 - fy;
                                let w00 = inv_fx * inv_fy;
                                let w10 = fx * inv_fy;
                                let w01 = inv_fx * fy;
                                let w11 = fx * fy;
                                *dst_cell = [
                                    ((u32::from(p00[0]) * w00
                                        + u32::from(p10[0]) * w10
                                        + u32::from(p01[0]) * w01
                                        + u32::from(p11[0]) * w11)
                                        >> 8) as u8,
                                    ((u32::from(p00[1]) * w00
                                        + u32::from(p10[1]) * w10
                                        + u32::from(p01[1]) * w01
                                        + u32::from(p11[1]) * w11)
                                        >> 8) as u8,
                                    ((u32::from(p00[2]) * w00
                                        + u32::from(p10[2]) * w10
                                        + u32::from(p01[2]) * w01
                                        + u32::from(p11[2]) * w11)
                                        >> 8) as u8,
                                    255,
                                ];
                            }
                        }
                        u_fp = u_fp.wrapping_add(du_fp);
                        v_fp = v_fp.wrapping_add(dv_fp);
                        sx_fp = sx_fp.wrapping_add(dsx_fp);
                        sy_fp = sy_fp.wrapping_add(dsy_fp);
                    }
                } else if linear_sampling {
                    for dst_cell in dst_row.iter_mut() {
                        if ((u_fp as u32) | (v_fp as u32)) < ONE_Q24 {
                            let ix = sx_fp >> 16;
                            let iy = sy_fp >> 16;
                            let fx = ((sx_fp >> 12) & 15) as u32;
                            let fy = ((sy_fp >> 12) & 15) as u32;
                            let (p00, p10, p01, p11) =
                                if ix >= 0 && iy >= 0 && ix + 1 < src_w && iy + 1 < src_h {
                                    let r0 = iy as usize * src_wu + ix as usize;
                                    let r1 = r0 + src_wu;
                                    (src_px[r0], src_px[r0 + 1], src_px[r1], src_px[r1 + 1])
                                } else {
                                    (
                                        source_pixel_or_zero(src, ix, iy),
                                        source_pixel_or_zero(src, ix + 1, iy),
                                        source_pixel_or_zero(src, ix, iy + 1),
                                        source_pixel_or_zero(src, ix + 1, iy + 1),
                                    )
                                };
                            if p00 != [0; 4] || p10 != [0; 4] || p01 != [0; 4] || p11 != [0; 4] {
                                let inv_fx = 16 - fx;
                                let inv_fy = 16 - fy;
                                let w00 = inv_fx * inv_fy;
                                let w10 = fx * inv_fy;
                                let w01 = inv_fx * fy;
                                let w11 = fx * fy;
                                let source = [
                                    ((u32::from(p00[0]) * w00
                                        + u32::from(p10[0]) * w10
                                        + u32::from(p01[0]) * w01
                                        + u32::from(p11[0]) * w11)
                                        >> 8) as u8,
                                    ((u32::from(p00[1]) * w00
                                        + u32::from(p10[1]) * w10
                                        + u32::from(p01[1]) * w01
                                        + u32::from(p11[1]) * w11)
                                        >> 8) as u8,
                                    ((u32::from(p00[2]) * w00
                                        + u32::from(p10[2]) * w10
                                        + u32::from(p01[2]) * w01
                                        + u32::from(p11[2]) * w11)
                                        >> 8) as u8,
                                    if ignore_source_alpha {
                                        255
                                    } else {
                                        ((u32::from(p00[3]) * w00
                                            + u32::from(p10[3]) * w10
                                            + u32::from(p01[3]) * w01
                                            + u32::from(p11[3]) * w11)
                                            >> 8) as u8
                                    },
                                ];
                                if source[3] != 0 || !skip_zero_source_alpha {
                                    composite_native_rgba(
                                        dst_cell,
                                        source,
                                        alpha_scale,
                                        blend_mode,
                                    );
                                }
                            }
                        }
                        u_fp = u_fp.wrapping_add(du_fp);
                        v_fp = v_fp.wrapping_add(dv_fp);
                        sx_fp = sx_fp.wrapping_add(dsx_fp);
                        sy_fp = sy_fp.wrapping_add(dsy_fp);
                    }
                } else {
                    for dst_cell in dst_row.iter_mut() {
                        if ((u_fp as u32) | (v_fp as u32)) < ONE_Q24 {
                            let ix = sx_fp >> 16;
                            let iy = sy_fp >> 16;
                            if ix >= 0 && iy >= 0 && ix < src_w && iy < src_h {
                                let mut source = src_px[iy as usize * src_wu + ix as usize];
                                if ignore_source_alpha {
                                    source[3] = 255;
                                }
                                if direct_opaque_copy {
                                    *dst_cell = source;
                                } else if source[3] != 0 || !skip_zero_source_alpha {
                                    composite_native_rgba(
                                        dst_cell,
                                        source,
                                        alpha_scale,
                                        blend_mode,
                                    );
                                }
                            }
                        }
                        u_fp = u_fp.wrapping_add(du_fp);
                        v_fp = v_fp.wrapping_add(dv_fp);
                        sx_fp = sx_fp.wrapping_add(dsx_fp);
                        sy_fp = sy_fp.wrapping_add(dsy_fp);
                    }
                }
                continue;
            }

            let mut u = u0;
            let mut v = v0;
            for dst_cell in dst_row.iter_mut() {
                if (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v) {
                    let source_x = src_x + u * src_width - 0.5;
                    let source_y = src_y + v * src_height - 0.5;
                    let source = if linear_sampling {
                        sample_mode5_bilinear(src, source_x, source_y)
                    } else {
                        sample_mode5_nearest(src, source_x, source_y)
                    };
                    if let Some(mut source) = source {
                        if ignore_source_alpha {
                            source[3] = 255;
                        }
                        if source[3] != 0 || !skip_zero_source_alpha {
                            composite_native_rgba(dst_cell, source, alpha_scale, blend_mode);
                        }
                    }
                }
                u += du_dx;
                v += dv_dx;
            }
        }
    };

    let row_count = y1_u - y0_u;
    let total_pixels = row_count * (x1_u - x0_u);
    let max_workers = {
        #[cfg(target_os = "vita")]
        {
            3usize
        }
        #[cfg(not(target_os = "vita"))]
        {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
                .min(4)
        }
    };
    let dst_band_all = &mut dst_px[y0_u * dst_w..y1_u * dst_w];
    if max_workers <= 1 || row_count < 32 || total_pixels < 256 * 1024 {
        render_rows(y0_u, dst_band_all);
    } else {
        let rows_per_job = 32usize;
        let chunk_pixels = rows_per_job * dst_w;
        let jobs: std::sync::Mutex<Vec<(usize, &mut [[u8; 4]])>> = std::sync::Mutex::new(
            dst_band_all
                .chunks_mut(chunk_pixels)
                .enumerate()
                .map(|(idx, chunk)| (y0_u + idx * rows_per_job, chunk))
                .rev()
                .collect(),
        );
        let run_worker = || loop {
            let job = {
                let mut guard = jobs.lock().unwrap_or_else(|e| e.into_inner());
                guard.pop()
            };
            let Some((band_y0, chunk)) = job else {
                break;
            };
            render_rows(band_y0, chunk);
        };
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(max_workers.saturating_sub(1));
            for _ in 0..max_workers.saturating_sub(1) {
                if let Ok(handle) = std::thread::Builder::new()
                    .stack_size(128 * 1024)
                    .spawn_scoped(scope, || run_worker())
                {
                    handles.push(handle);
                }
            }
            run_worker();
            for handle in handles {
                let _ = handle.join();
            }
        });
    }
}

fn sample_mode5_nearest(src: &DecodedImage, x: f32, y: f32) -> Option<[u8; 4]> {
    let x = x.floor() as i32;
    let y = y.floor() as i32;
    source_pixel_or_none(src, x, y)
}

fn sample_mode5_bilinear(src: &DecodedImage, x: f32, y: f32) -> Option<[u8; 4]> {
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    // sub_417C50 uses the high four bits of each 16-bit fractional word for
    // its MMX interpolation table. Quantize to the same 1/16 steps.
    let fx = ((x - x.floor()) * 16.0).floor().clamp(0.0, 15.0) / 16.0;
    let fy = ((y - y.floor()) * 16.0).floor().clamp(0.0, 15.0) / 16.0;
    let p00 = source_pixel_or_zero(src, x0, y0);
    let p10 = source_pixel_or_zero(src, x0 + 1, y0);
    let p01 = source_pixel_or_zero(src, x0, y0 + 1);
    let p11 = source_pixel_or_zero(src, x0 + 1, y0 + 1);
    if p00 == [0; 4] && p10 == [0; 4] && p01 == [0; 4] && p11 == [0; 4] {
        return None;
    }
    let mut out = [0u8; 4];
    for channel in 0..4 {
        let top = p00[channel] as f32 * (1.0 - fx) + p10[channel] as f32 * fx;
        let bottom = p01[channel] as f32 * (1.0 - fx) + p11[channel] as f32 * fx;
        out[channel] = (top * (1.0 - fy) + bottom * fy).floor().clamp(0.0, 255.0) as u8;
    }
    Some(out)
}

fn source_pixel_or_none(src: &DecodedImage, x: i32, y: i32) -> Option<[u8; 4]> {
    if x < 0 || y < 0 || x >= src.width as i32 || y >= src.height as i32 {
        return None;
    }
    let index = ((y as u32 * src.width + x as u32) * 4) as usize;
    src.rgba.get(index..index + 4)?.try_into().ok()
}

fn source_pixel_or_zero(src: &DecodedImage, x: i32, y: i32) -> [u8; 4] {
    source_pixel_or_none(src, x, y).unwrap_or([0; 4])
}

fn composite_nearest(
    dst: &mut DecodedImage,
    src: &DecodedImage,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    src_x: f32,
    src_y: f32,
    src_width: f32,
    src_height: f32,
    opacity: f32,
    blend_mode: i32,
    clip: Option<crate::runtime::graph::RuntimeClipRect>,
) {
    composite_nearest_with_format(dst,src,x,y,width,height,src_x,src_y,src_width,src_height,opacity,blend_mode,clip,false);
}

fn composite_nearest_with_format(
    dst: &mut DecodedImage,
    src: &DecodedImage,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    src_x: f32,
    src_y: f32,
    src_width: f32,
    src_height: f32,
    opacity: f32,
    blend_mode: i32,
    clip: Option<crate::runtime::graph::RuntimeClipRect>,
    ignore_source_alpha:bool,
) {
    if !valid_raster(dst) || !valid_raster(src) {
        return;
    }
    if src.width == 0
        || src.height == 0
        || width <= 0.0
        || height <= 0.0
        || src_width <= 0.0
        || src_height <= 0.0
        || opacity <= 0.0
    {
        return;
    }
    let alpha_scale = opacity.clamp(0.0, 1.0);
    let clip_x0 = clip.map(|clip| clip.x).unwrap_or(0.0);
    let clip_y0 = clip.map(|clip| clip.y).unwrap_or(0.0);
    let clip_x1 = clip
        .map(|clip| clip.x + clip.width)
        .unwrap_or(dst.width as f32);
    let clip_y1 = clip
        .map(|clip| clip.y + clip.height)
        .unwrap_or(dst.height as f32);
    let x0 = x.floor().max(0.0).max(clip_x0) as i32;
    let y0 = y.floor().max(0.0).max(clip_y0) as i32;
    let x1 = (x + width).ceil().min(dst.width as f32).min(clip_x1) as i32;
    let y1 = (y + height).ceil().min(dst.height as f32).min(clip_y1) as i32;
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    // The common screen/background copy has no scaling or fractional source
    // coordinates. Walk contiguous rows instead of dividing/clamping UVs and
    // evaluating the full floating-point blend pipeline for every pixel.
    if alpha_scale == 1.0 && blend_mode == 128
        && width == src_width && height == src_height
        && [x, y, src_x, src_y, width, height].iter()
            .all(|value| value.abs() <= 32768.0 && value.fract() == 0.0)
    {
        let left = src_x as i64 + i64::from(x0) - x as i64;
        let top = src_y as i64 + i64::from(y0) - y as i64;
        let rows = (y1 - y0) as usize;
        let columns = (x1 - x0) as usize;
        if left >= 0 && top >= 0 && left + columns as i64 <= i64::from(src.width)
            && top + rows as i64 <= i64::from(src.height)
        {
            for row in 0..rows {
                let source_start = ((top as usize + row) * src.width as usize + left as usize) * 4;
                let destination_start = ((y0 as usize + row) * dst.width as usize + x0 as usize) * 4;
                let source = &src.rgba[source_start..source_start + columns * 4];
                let destination = &mut dst.rgba[destination_start..destination_start + columns * 4];
                for (pixel, sample) in destination.as_chunks_mut::<4>().0.iter_mut()
                    .zip(source.as_chunks::<4>().0)
                {
                    if ignore_source_alpha || sample[3] == 255 {
                        *pixel = *sample;
                        pixel[3] = 255;
                    } else if sample[3] != 0 {
                        composite_native_rgba(pixel, *sample, 1.0, blend_mode);
                    }
                }
            }
            return;
        }
    }
    let inv_w = 1.0 / width;
    let inv_h = 1.0 / height;
    let skip_zero_source_alpha = can_skip_zero_source_alpha(blend_mode, alpha_scale);
    let max_sx = src.width.saturating_sub(1) as f32;
    let max_sy = src.height.saturating_sub(1) as f32;
    let src_wu = src.width as usize;
    let dst_wu = dst.width as usize;
    let src_px = src.rgba.as_chunks::<4>().0;
    let dst_px = dst.rgba.as_chunks_mut::<4>().0;
    for dy in y0..y1 {
        let v = ((dy as f32 + 0.5 - y) * inv_h).clamp(0.0, 0.999_999);
        let sy = (src_y + v * src_height).clamp(0.0, max_sy) as usize;
        let src_row = &src_px[sy * src_wu..];
        let dst_row = &mut dst_px[dy as usize * dst_wu..];
        for dx in x0..x1 {
            let u = ((dx as f32 + 0.5 - x) * inv_w).clamp(0.0, 0.999_999);
            let sx = (src_x + u * src_width).clamp(0.0, max_sx) as usize;
            let mut sample = src_row[sx];
            if ignore_source_alpha {
                sample[3] = 255;
            }
            if sample[3] != 0 || !skip_zero_source_alpha {
                composite_native_rgba(&mut dst_row[dx as usize], sample, alpha_scale, blend_mode);
            }
        }
    }
}

fn can_skip_zero_source_alpha(blend_mode: i32, opacity: f32) -> bool {
    // Preserve the reference compositor's behavior when zero times opacity is NaN.
    !opacity.is_nan()
        && matches!(
            classify_native_blend(blend_mode),
            NativeBlendPath::DefaultCopy
                | NativeBlendPath::Additive
                | NativeBlendPath::Subtractive
                | NativeBlendPath::Unrecovered(_)
        )
}

fn blend_pixel_native(dst: &mut [u8], src: &[u8], alpha_scale: f32, blend_mode: i32) {
    let destination: &mut [u8; 4] = dst.try_into().expect("RGBA destination pixel");
    let source: [u8; 4] = src.try_into().expect("RGBA source pixel");
    composite_native_rgba(destination, source, alpha_scale, blend_mode);
}

#[cfg(test)]
mod font_session_tests {
    use super::*;

    // Preserve real font metrics/outlines while hiding cmap, giving a valid
    // font with deliberately absent glyph coverage (including SJIS ASCII).
    fn missing_font(font: &FontArc) -> FontArc {
        let mut bytes = font.font_data().to_vec();
        let face = if bytes.starts_with(b"ttcf") {
            u32::from_be_bytes(bytes[12..16].try_into().unwrap()) as usize
        } else {
            0
        };
        let tables = u16::from_be_bytes(bytes[face + 4..face + 6].try_into().unwrap()) as usize;
        let cmap = (0..tables)
            .map(|index| face + 12 + index * 16)
            .find(|offset| &bytes[*offset..*offset + 4] == b"cmap")
            .expect("cmap table");
        let cmap_offset =
            u32::from_be_bytes(bytes[cmap + 8..cmap + 12].try_into().unwrap()) as usize;
        // Keep the sorted directory intact; zero cmap encoding subtables.
        bytes[cmap_offset + 2..cmap_offset + 4].copy_from_slice(&[0, 0]);
        crate::render::FontProvider::load_bytes(bytes, 0).expect("font without cmap")
    }

    #[test]
    fn the_session_font_is_the_requested_text_font() {
        // ETHORNELL_FONT names a substitute for the font a game asks for. The
        // window draws with the session font, so the request has to reach it.
        let system =
            crate::render::FontProvider::load_system_cjk_font().expect("system CJK font");
        assert_ne!(system.glyph_id('A').0, 0);
        let path = std::env::temp_dir().join(format!(
            "ethornell-requested-text-font-{}.ttf",
            std::process::id()
        ));
        std::fs::write(&path, missing_font(&system).font_data()).unwrap();
        let font = default_font(None, Some(path.clone().into_os_string()));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(font.expect("requested text font").glyph_id('A').0, 0);
    }

    #[test]
    fn session_font_is_reused_and_diagnostics_are_nested_and_cleared() {
        let font = crate::render::FontProvider::load_system_cjk_font().expect("system CJK font");
        let before = SESSION_FONT.with(|font| font.borrow().is_some());
        {
            let _session = enter_font_session(&font);
            for _ in 0..100 {
                assert_eq!(
                    glyph_advance('A', 20.0, 100.0),
                    glyph_advance('A', 20.0, 100.0)
                );
            }
            assert!(take_raster_error().is_none());
            assert!(resolve_glyph(&font, '\u{10ffff}').missing);
            record_raster_error("outer");
            with_font(&font, || {
                assert!(!take_missing_glyphs());
                assert!(take_raster_error().is_none());
                assert!(resolve_glyph(&font, '\u{10ffff}').missing);
                record_raster_error("inner");
            });
            assert!(take_missing_glyphs());
            assert_eq!(take_raster_error().as_deref(), Some("outer"));
        }
        assert_eq!(SESSION_FONT.with(|font| font.borrow().is_some()), before);
        with_font(&font, || {
            assert!(!take_missing_glyphs());
            assert!(take_raster_error().is_none());
        });
    }

    #[test]
    fn latin_glyph_advances_stay_proportional() {
        let font = crate::render::FontProvider::load_system_cjk_font().expect("system CJK font");
        let _session = enter_font_session(&font);
        let size = 40.0;
        let i = glyph_advance('i', size, 100.0);
        let m = glyph_advance('m', size, 100.0);
        assert!(i < size * 0.5, "narrow glyph was padded to half an em: {i}");
        assert!(m > i);
        let mut image = new_raster(400, 80).unwrap();
        let (end_x, _) =
            rasterize_bitmap_text(&mut image, "im", 0, 0, size, 0.0, 100.0, [1.0; 4]);
        assert_eq!(end_x, measure_text_advance("im", size, 0.0));
    }

    #[test]
    fn cpu_bitmap_node_and_placed_glyph_paths_report_missing_coverage() {
        let font = crate::render::FontProvider::load_system_cjk_font().expect("system CJK font");
        let incomplete = missing_font(&font);
        with_font(&incomplete, || {
            direct_text_glyph_cell(BitmapTextGlyph::Native(u32::from(b'A')), 20, false);
            assert!(take_missing_glyphs());
            glyph_advance('A', 20.0, 100.0);
            assert!(take_missing_glyphs());
        });
        with_font(&font, || {
            let mut image = new_raster(40, 40).unwrap();
            rasterize_bitmap_text(&mut image, "\u{10ffff}", 0, 0, 20.0, 0.0, 100.0, [1.0; 4]);
            assert!(take_missing_glyphs());
            let node = crate::runtime::text::RuntimeTextNode {
                text: "\u{10ffff}".into(),
                enabled: true,
                owner_object: None,
                screen_attached: true,
                target_surface: None,
                x: 0.0,
                y: 0.0,
                size: 20.0,
                line_height: 20.0,
                formatted_layout: false,
                reserve_ruby_band: false,
                color: [1.0; 4],
                z: 0,
                ruby_spans: vec![],
                style_spans: vec![],
            };
            draw_text_node(
                &mut image,
                &node,
                crate::runtime::text::RuntimeFormattedTextLayout::plain(&node),
                TextNodeShadow::Default(None),
                None,
            );
            assert!(take_missing_glyphs());
            let glyph = crate::runtime::text_layout::PlacedGlyph {
                ch: '\u{10ffff}',
                index: 0,
                x: 0.0,
                y: 0.0,
            };
            rasterize_placed_glyphs(&mut image, &[glyph], 20.0, [1.0; 4], &|_| None);
            assert!(take_missing_glyphs());
        });
        with_font(&font, || {
            glyph_advance('A', 20.0, 100.0);
            assert!(
                !take_missing_glyphs(),
                "previous session must not poison this font"
            );
        });
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn zero_width_space_keeps_bitmap_text_positions_and_pixels() {
        let font = FontProvider::load_system_cjk_font().unwrap();
        with_font_fallback(&font, &FontFallback::system(&font), || {
            let mut plain = new_raster(96, 40).unwrap();
            let mut separated = new_raster(96, 40).unwrap();
            let end = rasterize_bitmap_text(&mut plain, "AB", 0, 0, 24.0, 3.0, 100.0, [1.0; 4]);
            let separated_end = rasterize_bitmap_text(
                &mut separated, "A\u{200b}B", 0, 0, 24.0, 3.0, 100.0, [1.0; 4],
            );
            assert_eq!(separated_end, end);
            assert_eq!(separated.rgba, plain.rgba);
            assert_eq!(measure_text_advance("A\u{200b}B", 24.0, 3.0), end.0);
            assert!(!take_missing_glyphs());
        });
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn desktop_missing_choice_glyphs_are_drawn_with_system_fonts() {
        let font = FontProvider::load_system_cjk_font().unwrap();
        let primary = missing_font(&font);
        with_font_fallback(&primary, &FontFallback::system(&primary), || {
            let text = "中文";
            let mut image = new_raster(96, 40).unwrap();
            let (end_x, _) =
                rasterize_bitmap_text(&mut image, text, 0, 0, 24.0, 0.0, 100.0, [1.0; 4]);
            assert_eq!(end_x, measure_text_advance(text, 24.0, 0.0));
            assert!(end_x > 0 && image.rgba.chunks_exact(4).any(|pixel| pixel[3] != 0));
            assert!(!take_missing_glyphs());
        });
    }

    #[cfg(target_os = "ios")]
    #[test]
    fn ios_cpu_text_uses_the_fallback_face_for_layout_and_drawing() {
        let font = FontFallback::ios_primary(true).unwrap();
        let incomplete = missing_font(&font);
        let fallback = FontFallback::ios(true, true);
        with_font_fallback(&incomplete, &fallback, || {
            let text = "A♪♥ゔ";
            let mut image = new_raster(160, 40).unwrap();
            let (end_x, _) =
                rasterize_bitmap_text(&mut image, text, 0, 0, 20.0, 0.0, 100.0, [1.0; 4]);
            assert_eq!(end_x, measure_text_advance(text, 20.0, 0.0));
            assert!(end_x > 0 && image.rgba.chunks_exact(4).any(|pixel| pixel[3] != 0));
            assert!(!take_missing_glyphs());
        });
    }

    #[test]
    fn raster_allocation_preserves_empty_and_zeroed_images() {
        assert!(allocate_native_bitmap(128, 0, 1).unwrap().rgba.is_empty());
        assert_eq!(allocate_native_bitmap(128, 3, 2).unwrap().rgba, vec![0; 24]);
    }

    #[test]
    fn large_raster_diagnostics_do_not_reject_valid_dimensions() {
        // Check the boundary without allocating a half-gigabyte test image.
        assert_eq!(raster_byte_len(16_384, 8192).unwrap(), RASTER_WARNING_BYTES);
        let bytes = raster_byte_len(16_384, 8193).unwrap();
        assert!(bytes > RASTER_WARNING_BYTES);
        trace_raster_allocation(16_384, 8193, bytes, Some(128));
        assert_eq!(take_raster_error(), None);
        assert!(raster_byte_len(16_385, 1).is_err());
    }

    #[test]
    fn cpu_allocation_and_text_budgets_fail_without_panicking() {
        assert!(raster_byte_len(u32::MAX, u32::MAX).is_err());
        assert!(new_raster(u32::MAX, u32::MAX).is_none());
        assert!(take_raster_error().is_some());
        assert!(direct_text_glyph_cell(BitmapTextGlyph::Native(65), u32::MAX, false).is_empty());
        assert!(take_raster_error().is_some());
        assert!(
            layout_direct_bitmap_text(BitmapText::ShiftJis(b"A"), i32::MAX, i32::MAX, u32::MAX, false, i32::MAX, 0, 1, 1)
                .0
                .is_empty()
        );
        assert!(take_raster_error().is_some());
    }
}

#[cfg(test)]
mod native_compositor_tests {
    use super::{composite_affine_mode5, composite_nearest, stable_framebuffer_hash};
    use crate::runtime::graph::RuntimeClipRect;
    use crate::image::DecodedImage;

    fn pixel(r: u8, g: u8, b: u8, a: u8) -> DecodedImage {
        DecodedImage {
            width: 1,
            height: 1,
            rgba: vec![r, g, b, a],
        }
    }

    #[test]
    fn integer_copy_matches_pixel_reference_with_crop_clip_and_source_alpha() {
        let source = DecodedImage {
            width: 7, height: 5,
            rgba: (0..35).flat_map(|index| [index * 7, 100, 30, [0, 1, 64, 128, 254, 255][index as usize % 6]]).collect(),
        };
        for ignore_alpha in [false, true] {
            for (x, y) in [(-1, -1), (0, 0), (1, 2)] {
                for clip in [None, Some(RuntimeClipRect { x: 2.0, y: 1.0, width: 3.0, height: 4.0 })] {
                    let mut actual = DecodedImage { width: 9, height: 7, rgba: [40, 70, 90, 64].repeat(63) };
                    let mut expected = actual.clone();
                    super::composite_nearest_with_format(&mut actual, &source,
                        x as f32, y as f32, 5.0, 3.0, 1.0, 1.0, 5.0, 3.0,
                        1.0, 128, clip, ignore_alpha);
                    for dy in 0..7i32 {
                        for dx in 0..9i32 {
                            if dx < x || dx >= x + 5 || dy < y || dy >= y + 3
                                || !super::point_in_clip(dx, dy, clip) { continue; }
                            let offset = (((dy - y + 1) * 7 + dx - x + 1) * 4) as usize;
                            let mut pixel: [u8; 4] = source.rgba[offset..offset + 4].try_into().unwrap();
                            if ignore_alpha { pixel[3] = 255; }
                            let target = ((dy * 9 + dx) * 4) as usize;
                            crate::core::composite_native_rgba(
                                (&mut expected.rgba[target..target + 4]).try_into().unwrap(), pixel, 1.0, 128);
                        }
                    }
                    assert_eq!(actual, expected, "offset=({x},{y}) clip={clip:?} ignore_alpha={ignore_alpha}");
                }
            }
        }
    }

    #[test]
    fn mode5_identity_affine_preserves_source_rows() {
        let source = DecodedImage {
            width: 2,
            height: 2,
            rgba: vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        };
        let mut destination = DecodedImage {
            width: 2,
            height: 2,
            rgba: vec![0; 2 * 2 * 4],
        };
        composite_affine_mode5(
            &mut destination,
            &source,
            [[0.0, 0.0], [0.0, 2.0], [2.0, 2.0], [2.0, 0.0]],
            0.0,
            0.0,
            2.0,
            2.0,
            1.0,
            1,
            None,
            false,
            false,
        );
        assert_eq!(destination.rgba, source.rgba);
    }

    #[test]
    fn additive_mode_accumulates_source_color() {
        let mut destination = pixel(10, 20, 30, 255);
        let source = pixel(100, 80, 60, 128);
        composite_nearest(
            &mut destination,
            &source,
            0.0,
            0.0,
            1.0,
            1.0,
            0.0,
            0.0,
            1.0,
            1.0,
            1.0,
            2,
            None,
        );
        assert_eq!(destination.rgba, [60, 60, 60, 255]);
    }

    #[test]
    fn subtractive_mode_removes_source_color() {
        let mut destination = pixel(100, 100, 100, 255);
        let source = pixel(80, 40, 20, 128);
        composite_nearest(
            &mut destination,
            &source,
            0.0,
            0.0,
            1.0,
            1.0,
            0.0,
            0.0,
            1.0,
            1.0,
            1.0,
            3,
            None,
        );
        assert_eq!(destination.rgba, [60, 80, 90, 255]);
    }

    #[test]
    fn constant_interpolation_uses_transparent_source_color() {
        let source = pixel(200, 0, 0, 0);
        let background = pixel(0, 0, 255, 255);
        let expected = [100, 0, 127, 127];
        let mut nearest = background.clone();
        composite_nearest(
            &mut nearest,
            &source,
            0.0,
            0.0,
            1.0,
            1.0,
            0.0,
            0.0,
            1.0,
            1.0,
            0.5,
            0xf0,
            None,
        );
        assert_eq!(nearest.rgba, expected);

        for linear_sampling in [false, true] {
            let mut affine = background.clone();
            composite_affine_mode5(
                &mut affine,
                &source,
                [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]],
                0.0,
                0.0,
                1.0,
                1.0,
                0.5,
                0xf0,
                None,
                linear_sampling,
                false,
            );
            assert_eq!(affine.rgba, expected, "linear_sampling={linear_sampling}");
        }
    }

    #[test]
    fn zero_source_alpha_fast_paths_match_the_reference_blender() {
        let samples = [[200, 20, 40, 0], [10, 20, 30, 128]];
        let background_pixel = [33, 65, 127, 191];
        let background = DecodedImage {
            width: 2,
            height: 1,
            rgba: background_pixel.repeat(2),
        };
        let source = DecodedImage {
            width: 2,
            height: 1,
            rgba: samples.concat(),
        };
        // A wide source exercises the floating-point affine fallback.
        let mut wide_source = source.clone();
        wide_source.width = 16_385;
        wide_source.rgba.resize(wide_source.width as usize * 4, 0);
        for blend_mode in [128, 2, 3, 0xf0, 1] {
            for opacity in [0.0, 0.5, 1.0, f32::NAN] {
                for ignore_source_alpha in [false, true] {
                    let expected = samples.map(|mut sample| {
                        if ignore_source_alpha {
                            sample[3] = 255;
                        }
                        let mut destination = background_pixel;
                        crate::core::composite_native_rgba(
                            &mut destination,
                            sample,
                            opacity,
                            blend_mode,
                        );
                        destination
                    });
                    let expected = expected.as_flattened();
                    let mut nearest = background.clone();
                    super::composite_nearest_with_format(
                        &mut nearest, &source, 0.0, 0.0, 2.0, 1.0, 0.0, 0.0, 2.0, 1.0,
                        opacity, blend_mode, None, ignore_source_alpha,
                    );
                    assert_eq!(
                        nearest.rgba, expected,
                        "nearest: mode={blend_mode:#x}, opacity={opacity}, ignore_source_alpha={ignore_source_alpha}",
                    );

                    for source in [&source, &wide_source] {
                        for linear_sampling in [false, true] {
                            let mut affine = background.clone();
                            composite_affine_mode5(
                                &mut affine,
                                source,
                                [[0.0, 0.0], [0.0, 1.0], [2.0, 1.0], [2.0, 0.0]],
                                0.0, 0.0, 2.0, 1.0, opacity, blend_mode, None,
                                linear_sampling, ignore_source_alpha,
                            );
                            assert_eq!(
                                affine.rgba, expected,
                                "affine: mode={blend_mode:#x}, opacity={opacity}, ignore_source_alpha={ignore_source_alpha}, linear_sampling={linear_sampling}, source_width={}",
                                source.width,
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn compositor_respects_surface_clip() {
        let mut destination = DecodedImage {
            width: 2,
            height: 1,
            rgba: vec![0, 0, 0, 255, 0, 0, 0, 255],
        };
        let source = pixel(255, 255, 255, 255);
        composite_nearest(
            &mut destination,
            &source,
            0.0,
            0.0,
            2.0,
            1.0,
            0.0,
            0.0,
            1.0,
            1.0,
            1.0,
            1,
            Some(RuntimeClipRect {
                x: 1.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            }),
        );
        assert_eq!(destination.rgba, [0, 0, 0, 255, 255, 255, 255, 255]);
    }

    #[test]
    fn framebuffer_hash_covers_geometry_and_pixels() {
        let black = pixel(0, 0, 0, 255);
        let mut white = pixel(0, 0, 0, 255);
        white.rgba[0] = 255;
        let wider = DecodedImage {
            width: 2,
            height: 1,
            rgba: vec![0, 0, 0, 255, 0, 0, 0, 255],
        };

        assert_eq!(
            stable_framebuffer_hash(&black),
            stable_framebuffer_hash(&black)
        );
        assert_ne!(
            stable_framebuffer_hash(&black),
            stable_framebuffer_hash(&white)
        );
        assert_ne!(
            stable_framebuffer_hash(&black),
            stable_framebuffer_hash(&wider)
        );
    }
}

#[cfg(test)]
mod styled_text_snapshot_tests {
    use super::{TextNodeShadow, TextShadow, draw_text_node};
    use crate::runtime::text::{RuntimeFormattedTextLayout, RuntimeTextNode};
    use crate::runtime::text_anim::{RuntimeTextStyle, RuntimeTextStyleSpan};
    use crate::image::DecodedImage;

    #[test]
    fn message_glow_draws_a_light_halo_around_dark_text() {
        let font = super::load_default_font().expect("test requires system CJK font");
        let _font_session = super::enter_font_session(&font);
        let node = RuntimeTextNode {
            text: "AB".into(),
            enabled: true,
            owner_object: None,
            screen_attached: true,
            target_surface: None,
            x: 8.0,
            y: 8.0,
            size: 32.0,
            line_height: 40.0,
            formatted_layout: false,
            reserve_ruby_band: false,
            color: [0.0, 0.0, 0.0, 1.0],
            z: 0,
            ruby_spans: Vec::new(),
            style_spans: Vec::new(),
        };
        let layout = RuntimeFormattedTextLayout::plain(&node);
        let mut image = DecodedImage {
            width: 128,
            height: 64,
            rgba: [128, 128, 128, 255].repeat(128 * 64),
        };
        let glow = TextShadow {
            mode: 2,
            dx: 1,
            dy: 1,
            rgb: 0xffffff,
            concentration: 192,
        };

        draw_text_node(
            &mut image,
            &node,
            layout,
            TextNodeShadow::Message(Some(glow)),
            None,
        );

        let pixels = || image.rgba.chunks_exact(4);
        assert!(pixels().any(|pixel| pixel[0] < 40), "dark glyphs");
        assert!(pixels().any(|pixel| pixel[0] > 200), "light halo");
    }

    #[test]
    fn cpu_framebuffer_applies_the_same_per_character_color_span() {
        let font = super::load_default_font().expect("test requires system CJK font");
        let _font_session = super::enter_font_session(&font);
        let node = RuntimeTextNode {
            text: "AB".into(),
            enabled: true,
            owner_object: None,
            screen_attached: true,
            target_surface: None,
            x: 8.0,
            y: 8.0,
            size: 32.0,
            line_height: 40.0,
            formatted_layout: false,
            reserve_ruby_band: false,
            color: [1.0; 4],
            z: 0,
            ruby_spans: Vec::new(),
            style_spans: vec![RuntimeTextStyleSpan {
                start_char: 1,
                end_char: 2,
                style: RuntimeTextStyle {
                    packed_rgb: Some(0xff0000),
                    bold: true,
                    italic: true,
                    ..RuntimeTextStyle::default()
                },
            }],
        };
        let layout = RuntimeFormattedTextLayout::plain(&node);
        let mut image = DecodedImage {
            width: 128,
            height: 64,
            rgba: vec![0; 128 * 64 * 4],
        };
        draw_text_node(
            &mut image,
            &node,
            layout,
            TextNodeShadow::Default(None),
            None,
        );
        assert!(
            image
                .rgba
                .chunks_exact(4)
                .any(|pixel| pixel[0] > 200 && pixel[1] > 200 && pixel[2] > 200 && pixel[3] > 0)
        );
        assert!(
            image
                .rgba
                .chunks_exact(4)
                .any(|pixel| pixel[0] > 200 && pixel[1] < 20 && pixel[2] < 20 && pixel[3] > 0)
        );
    }
}

#[cfg(test)]
mod glyph_record_tests {
    use super::{TextShadow, rasterize_placed_glyph_records};
    use crate::runtime::text_layout::PlacedGlyph;
    use crate::image::DecodedImage;

    fn render(shadow: Option<TextShadow>) -> DecodedImage {
        let font = super::load_default_font().expect("test requires system CJK font");
        let _session = super::enter_font_session(&font);
        let mut image = DecodedImage {
            width: 40,
            height: 40,
            rgba: vec![0; 40 * 40 * 4],
        };
        let glyph = PlacedGlyph {
            ch: '■',
            index: 0,
            x: 5.0,
            y: 5.0,
        };
        rasterize_placed_glyph_records(&mut image, 2, &[glyph], 20.0, [1.0; 4], &|_| None, shadow);
        image
    }

    fn ink(image: &DecodedImage) -> Vec<(u32, u32, [u8; 4])> {
        (0..image.height)
            .flat_map(|y| (0..image.width).map(move |x| (x, y)))
            .map(|(x, y)| {
                let at = ((y * image.width + x) * 4) as usize;
                let pixel: [u8; 4] = image.rgba[at..at + 4].try_into().unwrap();
                (x, y, pixel)
            })
            .filter(|(_, _, pixel)| pixel[3] != 0)
            .collect()
    }

    #[test]
    fn drop_shadow_and_glow_extend_the_glyph_in_the_shadow_colour() {
        let plain = ink(&render(None));
        if plain.is_empty() {
            return; // no system font
        }
        let max_x = plain.iter().map(|p| p.0).max().unwrap();
        let max_y = plain.iter().map(|p| p.1).max().unwrap();
        let blue = |dx, dy, mode| {
            ink(&render(Some(TextShadow {
                mode,
                dx,
                dy,
                rgb: 0x0000FF,
                concentration: 128,
            })))
        };
        // Mode 1: blue at half strength right of and below the glyph.
        let drop = blue(2, 2, 1);
        let edge = drop
            .iter()
            .filter(|p| p.0 > max_x && p.1 <= max_y)
            .max_by_key(|p| p.2[3])
            .expect("shadow edge");
        assert_eq!(&edge.2[..3], &[0, 0, 255]);
        assert!((120..=135).contains(&edge.2[3]), "{:?}", edge.2);
        // Mode 2: the glyph moves by (dx, dy) and the glow surrounds it.
        let glow = blue(2, 2, 2);
        assert!(glow.iter().any(|p| p.0 == max_x + 4 && p.2[2] == 255));
        let min_x = plain.iter().map(|p| p.0).min().unwrap();
        // The glow reaches dx left of the moved glyph, i.e. the old edge.
        assert_eq!(glow.iter().map(|p| p.0).min().unwrap(), min_x);
    }
}

#[cfg(test)]
mod direct_bitmap_text_tests {
    use super::{BitmapText, layout_direct_bitmap_text};

    fn sjis(text: &str) -> Vec<u8> {
        encoding_rs::SHIFT_JIS.encode(text).0.into_owned()
    }

    #[test]
    fn styled_text_uses_width_color_native_wrapping_and_plain_strings() {
        let font=super::load_default_font().expect("test requires session font");let _session=super::enter_font_session(&font);
        let (glyphs,advance)=super::layout_styled_bitmap_text(BitmapText::ShiftJis(b"AA\nA"),[0,0],20,200,false,false,0x123456,false,0,[200,100]);
        assert_eq!(advance,40);assert_eq!((glyphs[1].x,glyphs[2].y),(20,20));
        assert!(glyphs.iter().flat_map(|g|g.cell.rgba.as_chunks::<4>().0).any(|p|p[3]>0&&p[..3]==[0x12,0x34,0x56]));
        let (wrapped,lines)=super::layout_styled_bitmap_text(BitmapText::ShiftJis(b"AAA"),[0,0],20,200,false,false,0x123456,true,50,[70,100]);
        assert_eq!(lines,3);assert_eq!(wrapped.iter().map(|g|g.y).collect::<Vec<_>>(),[0,30,60]);
        let (_,literal)=super::layout_styled_bitmap_text(BitmapText::ShiftJis(b"<b>"),[0,0],20,200,false,false,0xFFFFFF,false,0,[200,100]);assert_eq!(literal,60);
    }

    #[test]
    fn cells_are_fixed_width_and_stop_at_the_first_invisible_glyph() {
        let (glyphs, advance) =
            layout_direct_bitmap_text(BitmapText::ShiftJis(&sjis("あa")), 0, 0, 12, false, 1, 0xFFFFFF, 100, 20);
        assert_eq!(glyphs.len(), 2);
        assert_eq!((glyphs[0].x, glyphs[0].cell.width), (0, 12));
        assert_eq!((glyphs[1].x, glyphs[1].cell.width), (13, 6));
        assert_eq!(advance, 13 + 7);
        // The third glyph starts at x=30, past a 30-pixel bitmap: stop.
        let (glyphs, advance) =
            layout_direct_bitmap_text(BitmapText::ShiftJis(&sjis("あいう")), 0, 0, 12, false, 3, 0xFFFFFF, 30, 20);
        assert_eq!(glyphs.len(), 2);
        assert_eq!(advance, 30);
    }

    #[test]
    fn control_codes_wrap_and_set_the_line_pitch() {
        let (glyphs, _) =
            layout_direct_bitmap_text(BitmapText::ShiftJis(&sjis("\u{4}あいう")), 0, 0, 12, false, 0, 0, 30, 60);
        assert_eq!((glyphs[2].x, glyphs[2].y), (0, 12));
        let mut bytes = vec![3, 150];
        bytes.extend(sjis("あ\nあ"));
        let (glyphs, _) = layout_direct_bitmap_text(BitmapText::ShiftJis(&bytes), 5, 0, 12, false, 0, 0, 40, 80);
        assert_eq!((glyphs[1].x, glyphs[1].y), (5, 18));
    }

    #[test]
    fn bitmap_text_keeps_unmappable_characters_in_full_cells() {
        assert!(encoding_rs::SHIFT_JIS.encode("简").2);
        super::with_bitmap_text("简a", |mut text| {
            let (glyph, full_width) = text.next().unwrap();
            assert_eq!(glyph.text(), "简");
            assert!(full_width);

            let (direct, advance) = layout_direct_bitmap_text(
                BitmapText::Unicode("简a"), 0, 0, 12, false, 0, 0xffffff, 80, 20,
            );
            assert_eq!(advance, 18);
            assert_eq!(direct.iter().map(|glyph| glyph.x).collect::<Vec<_>>(), [0, 12]);

            let (_, advance) = super::layout_styled_bitmap_text(
                BitmapText::Unicode("简a"), [0, 0], 12, 100, false, false,
                0xffffff, false, 0, [80, 20],
            );
            assert_eq!(advance, 18);
        });
    }

    #[test]
    fn angle_brackets_are_glyphs_not_markup() {
        let (glyphs, advance) =
            layout_direct_bitmap_text(BitmapText::ShiftJis(b"<b>x</b>"), 0, 0, 12, false, 0, 0, 80, 20);
        assert_eq!(glyphs.len(), 8);
        assert_eq!(advance, 48);
    }
}
