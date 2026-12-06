use crate::shared::{
    apply_text_glow, game_clip_to_scissor_in, presentation_viewport, rasterize_text_with_cache,
    validate_rgba, viewport_to_virtual_point,
};
use crate::{FontFallback, PresentationScale, RenderCommand, TextGlow, TextStyleSpan, TextureHandle, TextureId};
use ab_glyph::FontArc;
use block2::RcBlock;
use ethornell_core::{EthornellError, NativeBlendPath, Result, classify_native_blend};
use ethornell_image::DecodedImage;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::NSView;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGColorSpace, kCGColorSpaceSRGB};
use objc2_foundation::NSString;
use objc2_metal::{
    MTLBlendFactor, MTLBlendOperation, MTLBlitCommandEncoder, MTLBuffer, MTLClearColor,
    MTLColorWriteMask, MTLCommandBuffer, MTLCommandBufferHandler, MTLCommandBufferStatus,
    MTLCommandEncoder, MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLDrawable,
    MTLLibrary, MTLLoadAction, MTLOrigin, MTLPixelFormat, MTLPrimitiveType, MTLRegion,
    MTLRenderCommandEncoder, MTLRenderPassDescriptor, MTLRenderPipelineDescriptor,
    MTLRenderPipelineState, MTLResourceOptions, MTLSamplerAddressMode, MTLSamplerDescriptor,
    MTLSamplerMinMagFilter, MTLSamplerState, MTLScissorRect, MTLSize, MTLStorageMode,
    MTLStoreAction, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};
use objc2_quartz_core::{CALayer, CAMetalDrawable, CAMetalLayer, CATransaction};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
#[cfg(feature = "desktop-window")]
use winit::window::Window;

const METAL_SHADER_SOURCE: &str = include_str!("metal_shaders.metal");
const MAX_TEXTURE_DIMENSION_2D: u32 = 16_384;
const VERTEX_BUFFER_SLOTS: usize = 8;
const UPLOAD_STAGING_SLOTS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenFilter {
    pub mode: i32,
    pub color: i32,
    pub level: i32,
    pub shift: i32,
    pub mask: Option<TextureId>,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FilterUniform {
    viewport: [f32; 4],
    color: [i32; 4],
    settings: [i32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    position: [f32; 2],
    texcoord: [f32; 2],
    opacity: f32,
    ignore_source_alpha: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ClearColor {
    r: f64,
    g: f64,
    b: f64,
    a: f64,
}

impl ClearColor {
    const BLACK: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };

    fn to_mtl(self) -> MTLClearColor {
        MTLClearColor {
            red: self.r,
            green: self.g,
            blue: self.b,
            alpha: self.a,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativePipelineKind {
    Alpha,
    Replace,
    Additive,
    Subtractive,
    ConstantInterpolation,
}

fn native_pipeline_kind(blend_mode: i32, opacity: f32, texture_opaque: bool) -> NativePipelineKind {
    match classify_native_blend(blend_mode) {
        NativeBlendPath::DefaultCopy if opacity >= 0.999 && texture_opaque => {
            NativePipelineKind::Replace
        }
        NativeBlendPath::Additive => NativePipelineKind::Additive,
        NativeBlendPath::Subtractive => NativePipelineKind::Subtractive,
        NativeBlendPath::ConstantInterpolation => NativePipelineKind::ConstantInterpolation,
        NativeBlendPath::DefaultCopy | NativeBlendPath::Unrecovered(_) => NativePipelineKind::Alpha,
    }
}

fn backing_text_scale(x: f32, y: f32) -> f32 {
    (x.max(y).clamp(1.0, 2.0) * 8.0).ceil() / 8.0
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct TextCacheKey {
    text: String,
    size_bits: u32,
    line_height_bits: Option<u32>,
    color_bits: [u32; 4],
    styles: Vec<TextStyleSpan>,
    glow: Option<TextGlow>,
}

impl TextCacheKey {
    fn new(
        text: &str,
        size: f32,
        line_height: Option<f32>,
        color: [f32; 4],
        styles: &[TextStyleSpan],
        glow: Option<TextGlow>,
    ) -> Self {
        Self {
            text: text.to_string(),
            size_bits: size.to_bits(),
            line_height_bits: line_height.map(f32::to_bits),
            color_bits: color.map(f32::to_bits),
            styles: styles.to_vec(),
            glow,
        }
    }
}

type DrawItem = (
    TextureId,
    std::ops::Range<u32>,
    Option<(u32, u32, u32, u32)>,
    NativePipelineKind,
    f32,
    bool,
);

#[derive(Default)]
struct GpuSyncState {
    completed_submission: AtomicU64,
    gpu_fault: Mutex<Option<String>>,
}

struct SubmissionTracker {
    next_id: u64,
    submissions: u64,
    sync: Arc<GpuSyncState>,
}

impl SubmissionTracker {
    fn new() -> Self {
        Self {
            next_id: 1,
            submissions: 0,
            sync: Arc::new(GpuSyncState::default()),
        }
    }

    fn completed(&self) -> u64 {
        self.sync.completed_submission.load(Ordering::Acquire)
    }

    fn check_gpu(&self) -> Result<()> {
        let fault = self
            .sync
            .gpu_fault
            .lock()
            .map_err(|_| EthornellError::Other("Metal GPU fault mutex poisoned".into()))?;
        if let Some(msg) = fault.as_ref() {
            return Err(EthornellError::Other(msg.clone()));
        }
        Ok(())
    }

    fn commit(&mut self, cmd: &ProtocolObject<dyn MTLCommandBuffer>, label: &'static str) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let sync = Arc::clone(&self.sync);
        let block = RcBlock::new(move |cb_ptr: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
            // SAFETY: Metal invokes completedHandler with a valid live MTLCommandBuffer pointer.
            let cb = unsafe { cb_ptr.as_ref() };
            if cb.status() == MTLCommandBufferStatus::Error {
                let detail = cb
                    .error()
                    .map(|err| err.localizedDescription().to_string())
                    .unwrap_or_else(|| "unknown Metal command buffer error".to_string());
                tracing::error!(submission_id = id, label, %detail, "Metal command buffer failed");
                if let Ok(mut fault) = sync.gpu_fault.lock() {
                    fault.get_or_insert_with(|| {
                        format!("Metal GPU error on {label} (submission #{id}): {detail}")
                    });
                }
            }
            sync.completed_submission.fetch_max(id, Ordering::Release);
        });
        // SAFETY: Objective-C addCompletedHandler retains/copies the block.
        unsafe {
            cmd.addCompletedHandler(RcBlock::as_ptr(&block) as MTLCommandBufferHandler);
        }
        cmd.commit();
        self.submissions += 1;
        id
    }
}

struct TrackedBuffer {
    buffer: Retained<ProtocolObject<dyn MTLBuffer>>,
    capacity: usize,
    last_used_submission: u64,
}

struct BufferPool {
    slots: Vec<TrackedBuffer>,
    max_slots: usize,
    label: &'static str,
}

impl BufferPool {
    fn new(max_slots: usize, label: &'static str) -> Self {
        Self {
            slots: Vec::with_capacity(max_slots),
            max_slots: max_slots.max(1),
            label,
        }
    }

    fn acquire(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        min_bytes: usize,
        tracker: &SubmissionTracker,
    ) -> Result<usize> {
        let needed = min_bytes.max(16);
        let alloc_size = needed.next_power_of_two().max(4096);
        let completed = tracker.completed();

        // 1. Prefer an idle slot already large enough (smallest fit).
        if let Some((idx, _)) = self
            .slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.last_used_submission <= completed && slot.capacity >= needed)
            .min_by_key(|(_, slot)| (slot.capacity, slot.last_used_submission))
        {
            return Ok(idx);
        }

        // 2. Reuse any idle slot by growing its buffer.
        if let Some((idx, _)) = self
            .slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.last_used_submission <= completed)
            .min_by_key(|(_, slot)| slot.last_used_submission)
        {
            let buffer = device
                .newBufferWithLength_options(alloc_size, MTLResourceOptions::StorageModeShared)
                .ok_or_else(|| {
                    EthornellError::Other(format!("failed to grow Metal {} buffer", self.label))
                })?;
            self.slots[idx].buffer = buffer;
            self.slots[idx].capacity = alloc_size;
            tracing::trace!(pool = self.label, slot = idx, size = alloc_size, "grew Metal buffer slot");
            return Ok(idx);
        }

        // 3. Allocate a new slot while below max_slots without blocking the CPU.
        if self.slots.len() < self.max_slots {
            let buffer = device
                .newBufferWithLength_options(alloc_size, MTLResourceOptions::StorageModeShared)
                .ok_or_else(|| {
                    EthornellError::Other(format!("failed to allocate Metal {} buffer", self.label))
                })?;
            self.slots.push(TrackedBuffer {
                buffer,
                capacity: alloc_size,
                last_used_submission: 0,
            });
            let idx = self.slots.len() - 1;
            tracing::trace!(pool = self.label, slot = idx, size = alloc_size, "allocated Metal buffer slot");
            return Ok(idx);
        }

        // 4. All slots are currently in flight; wait briefly for the oldest one to complete.
        let (oldest_idx, target_sub) = self
            .slots
            .iter()
            .enumerate()
            .min_by_key(|(_, slot)| slot.last_used_submission)
            .map(|(i, s)| (i, s.last_used_submission))
            .expect("non-empty pool");
        let start = Instant::now();
        while tracker.completed() < target_sub {
            tracker.check_gpu()?;
            if start.elapsed() > Duration::from_secs(5) {
                return Err(EthornellError::Other(format!(
                    "timed out waiting for Metal {} slot #{oldest_idx} (submission {target_sub})",
                    self.label
                )));
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        if self.slots[oldest_idx].capacity < needed {
            let buffer = device
                .newBufferWithLength_options(alloc_size, MTLResourceOptions::StorageModeShared)
                .ok_or_else(|| {
                    EthornellError::Other(format!("failed to grow waited Metal {} buffer", self.label))
                })?;
            self.slots[oldest_idx].buffer = buffer;
            self.slots[oldest_idx].capacity = alloc_size;
        }
        Ok(oldest_idx)
    }

    fn buffer(&self, slot: usize) -> &ProtocolObject<dyn MTLBuffer> {
        &self.slots[slot].buffer
    }

    fn write(&self, slot: usize, offset: usize, data: &[u8]) {
        let entry = &self.slots[slot];
        debug_assert!(offset.saturating_add(data.len()) <= entry.capacity);
        // SAFETY: slot is idle (acquired after completion check) and bounds are verified.
        unsafe {
            let dst = entry.buffer.contents().as_ptr().cast::<u8>().add(offset);
            std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
        }
    }

    fn mark_used(&mut self, slot: usize, submission_id: u64) {
        self.slots[slot].last_used_submission = submission_id;
    }
}

struct TextureRecord {
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
    width: u32,
    height: u32,
    opaque: bool,
    render_target: bool,
    content_revision: u64,
    last_sampled_submission: u64,
}

struct MovieYuv {
    output: TextureHandle,
    planes: [Retained<ProtocolObject<dyn MTLTexture>>; 3],
}

struct ScreenFilterTargets {
    size: (u32, u32),
    textures: [Retained<ProtocolObject<dyn MTLTexture>>; 2],
}

/// Independent native macOS Apple Metal 2D renderer.
///
/// Renders directly via `MTLDevice`, `MTLCommandQueue`, MSL shaders, and a
/// viewport-sized `CAMetalLayer` sublayer without `wgpu` or `wgpu-hal`.
pub struct Renderer<'w> {
    adapter_name: String,
    presentation_scale: PresentationScale,
    present_pending: bool,
    logical_scene: Option<TextureHandle>,
    logical_stamp: Option<(ClearColor, Vec<(RenderCommand, Option<u64>)>)>,
    tracker: SubmissionTracker,
    presentations: u64,
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    root_layer: Retained<CALayer>,
    metal_layer: Retained<CAMetalLayer>,
    surface_width: u32,
    surface_height: u32,
    layer_backing_rect: (u32, u32, u32, u32),
    last_root_bounds: Option<CGRect>,
    clear_color: ClearColor,
    alpha_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    replace_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    additive_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    subtractive_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    constant_interpolation_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    screen_filter_bgra_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    crossfade_rgba_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    movie_yuv_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    linear_sampler: Retained<ProtocolObject<dyn MTLSamplerState>>,
    nearest_sampler: Retained<ProtocolObject<dyn MTLSamplerState>>,
    textures: BTreeMap<TextureId, TextureRecord>,
    text_cache: BTreeMap<TextCacheKey, TextureHandle>,
    next_texture_id: TextureId,
    commands: Vec<RenderCommand>,
    font: FontArc,
    font_fallback: FontFallback,
    virtual_width: f32,
    virtual_height: f32,
    surface_suspended: bool,
    surface_config_pending: bool,
    vertex_pool: BufferPool,
    upload_pool: BufferPool,
    screen_filters: BTreeMap<TextureId, ScreenFilter>,
    screen_filter_targets: Option<ScreenFilterTargets>,
    movie_yuv: Option<MovieYuv>,
    #[cfg(feature = "desktop-window")]
    _window: Option<Arc<dyn Window>>,
    _marker: PhantomData<&'w ()>,
}

impl Drop for Renderer<'_> {
    fn drop(&mut self) {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.metal_layer.removeFromSuperlayer();
        CATransaction::commit();
    }
}

impl<'w> Renderer<'w> {
    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    #[cfg(feature = "desktop-window")]
    pub async fn new(window: Arc<dyn Window>) -> Result<Self> {
        Self::new_with_font(window, crate::load_system_cjk_font()?).await
    }

    #[cfg(feature = "desktop-window")]
    pub async fn new_with_font(window: Arc<dyn Window>, font: FontArc) -> Result<Self> {
        let size = window.surface_size();
        let handle = window
            .window_handle()
            .map_err(|err| EthornellError::Other(format!("window handle failed: {err}")))?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return Err(EthornellError::Other(
                "native Metal renderer requires an AppKit NSView window handle".into(),
            ));
        };
        let ns_view_ptr = appkit.ns_view.as_ptr().cast::<NSView>();
        // SAFETY: winit guarantees ns_view is a valid live NSView on the main thread.
        let ns_view: &NSView = unsafe {
            ns_view_ptr
                .as_ref()
                .ok_or_else(|| EthornellError::Other("null AppKit NSView".into()))?
        };
        let mut renderer = Self::from_ns_view(ns_view, size.width, size.height, font)?;
        renderer._window = Some(window);
        Ok(renderer)
    }

    fn from_ns_view(ns_view: &NSView, width: u32, height: u32, font: FontArc) -> Result<Self> {
        validate_surface_size(width, height, MAX_TEXTURE_DIMENSION_2D)?;
        let device = MTLCreateSystemDefaultDevice()
            .ok_or_else(|| EthornellError::Other("no Apple Metal device available".into()))?;
        let adapter_name = device.name().to_string();
        let queue = device
            .newCommandQueue()
            .ok_or_else(|| EthornellError::Other("failed to create Metal command queue".into()))?;
        tracing::info!(
            backend = "NativeMetal",
            adapter = %adapter_name,
            "selected native Apple Metal graphics device (independent of wgpu)"
        );

        let library = compile_shader_library(&device)?;
        let pipelines = build_pipelines(&device, &library)?;
        let linear_sampler = create_sampler(&device, MTLSamplerMinMagFilter::Linear)?;
        let nearest_sampler = create_sampler(&device, MTLSamplerMinMagFilter::Nearest)?;

        ns_view.setWantsLayer(true);
        let root_layer = ns_view
            .layer()
            .ok_or_else(|| EthornellError::Other("NSView has no backing CALayer".into()))?;
        let metal_layer = CAMetalLayer::new();
        configure_layers(&device, &root_layer, &metal_layer)?;

        let mut renderer = Self {
            adapter_name,
            presentation_scale: PresentationScale::Fit,
            present_pending: true,
            logical_scene: None,
            logical_stamp: None,
            tracker: SubmissionTracker::new(),
            presentations: 0,
            device,
            queue,
            root_layer,
            metal_layer,
            surface_width: width,
            surface_height: height,
            layer_backing_rect: (0, 0, width, height),
            last_root_bounds: None,
            clear_color: ClearColor::BLACK,
            alpha_pipeline: pipelines.alpha,
            replace_pipeline: pipelines.replace,
            additive_pipeline: pipelines.additive,
            subtractive_pipeline: pipelines.subtractive,
            constant_interpolation_pipeline: pipelines.constant_interpolation,
            screen_filter_bgra_pipeline: pipelines.screen_filter_bgra,
            crossfade_rgba_pipeline: pipelines.crossfade_rgba,
            movie_yuv_pipeline: pipelines.movie_yuv,
            linear_sampler,
            nearest_sampler,
            textures: BTreeMap::new(),
            text_cache: BTreeMap::new(),
            next_texture_id: 1,
            commands: Vec::new(),
            font,
            font_fallback: FontFallback::default(),
            virtual_width: 1280.0,
            virtual_height: 720.0,
            surface_suspended: false,
            surface_config_pending: true,
            vertex_pool: BufferPool::new(VERTEX_BUFFER_SLOTS, "vertex"),
            upload_pool: BufferPool::new(UPLOAD_STAGING_SLOTS, "upload"),
            screen_filters: BTreeMap::new(),
            screen_filter_targets: None,
            movie_yuv: None,
            #[cfg(feature = "desktop-window")]
            _window: None,
            _marker: PhantomData,
        };
        renderer.sync_metal_layer_geometry();
        renderer.surface_config_pending = false;
        Ok(renderer)
    }

    pub fn set_presentation_scale(&mut self, scale: PresentationScale) {
        if self.presentation_scale != scale {
            self.presentation_scale = scale;
            self.surface_config_pending = true;
            self.present_pending = true;
        }
    }

    fn viewport(&self) -> (f32, f32, f32, f32) {
        presentation_viewport(
            self.presentation_scale,
            self.surface_width as f32,
            self.surface_height as f32,
            self.virtual_width,
            self.virtual_height,
        )
    }

    fn drawable_viewport(&self) -> (f32, f32, f32, f32) {
        let (sx, sy, ox, oy) = self.viewport();
        let (lx, ly, _, _) = self.layer_backing_rect;
        (sx, sy, ox - lx as f32, oy - ly as f32)
    }

    fn sync_metal_layer_geometry(&mut self) {
        let rect = compute_layer_backing_rect(
            self.presentation_scale,
            self.surface_width,
            self.surface_height,
            self.virtual_width,
            self.virtual_height,
        );
        self.layer_backing_rect = rect;
        let (lx, ly, lw, lh) = rect;

        let root_bounds = self.root_layer.bounds();
        self.last_root_bounds = Some(root_bounds);
        let (frame, contents_scale) = if root_bounds.size.width > 0.0 && root_bounds.size.height > 0.0
        {
            let scale_x_pt = root_bounds.size.width / self.surface_width.max(1) as f64;
            let scale_y_pt = root_bounds.size.height / self.surface_height.max(1) as f64;
            let fx = root_bounds.origin.x + lx as f64 * scale_x_pt;
            let fw = lw as f64 * scale_x_pt;
            let fh = lh as f64 * scale_y_pt;
            let fy = if self.root_layer.isGeometryFlipped() {
                root_bounds.origin.y + ly as f64 * scale_y_pt
            } else {
                root_bounds.origin.y
                    + self.surface_height.saturating_sub(ly + lh) as f64 * scale_y_pt
            };
            let backing_scale = (self.surface_width as f64 / root_bounds.size.width)
                .max(self.surface_height as f64 / root_bounds.size.height)
                .max(1.0);
            (
                CGRect::new(CGPoint::new(fx, fy), CGSize::new(fw, fh)),
                backing_scale,
            )
        } else {
            let backing_scale = self.root_layer.contentsScale().max(1.0);
            (
                CGRect::new(
                    CGPoint::new(lx as f64 / backing_scale, ly as f64 / backing_scale),
                    CGSize::new(lw as f64 / backing_scale, lh as f64 / backing_scale),
                ),
                backing_scale,
            )
        };

        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.metal_layer.setContentsScale(contents_scale);
        self.metal_layer.setFrame(frame);
        self.metal_layer
            .setDrawableSize(CGSize::new(lw as f64, lh as f64));
        CATransaction::commit();

        tracing::trace!(
            surface = ?(self.surface_width, self.surface_height),
            layer_px = ?rect,
            contents_scale,
            "configured native CAMetalLayer viewport"
        );
    }

    pub fn set_virtual_size(&mut self, width: f32, height: f32) {
        let (width, height) = (width.max(1.0), height.max(1.0));
        if (self.virtual_width, self.virtual_height) != (width, height) {
            self.virtual_width = width;
            self.virtual_height = height;
            self.surface_config_pending = true;
            self.present_pending = true;
        }
    }

    pub fn surface_size(&self) -> (u32, u32) {
        (self.surface_width, self.surface_height)
    }

    pub fn graphics_memory_metric(&self) -> i32 {
        let side = u64::from(MAX_TEXTURE_DIMENSION_2D);
        side.saturating_mul(side).min(i32::MAX as u64) as i32
    }

    pub fn game_to_surface_rect(
        &self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) -> (f32, f32, f32, f32) {
        let (scale_x, scale_y, offset_x, offset_y) = self.viewport();
        (
            offset_x + x * scale_x,
            offset_y + y * scale_y,
            width * scale_x,
            height * scale_y,
        )
    }

    pub fn surface_to_game_point(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let (scale_x, scale_y, offset_x, offset_y) = self.viewport();
        viewport_to_virtual_point(
            x,
            y,
            (scale_x, scale_y, offset_x, offset_y),
            self.virtual_width,
            self.virtual_height,
        )
    }

    pub fn release_movie_yuv(&mut self) {
        if let Some(movie) = self.movie_yuv.take() {
            self.remove_texture(movie.output.id);
        }
    }

    pub fn upload_movie_yuv420(
        &mut self,
        width: u32,
        height: u32,
        planes: [&[u8]; 3],
        strides: [usize; 3],
    ) -> Result<TextureHandle> {
        self.check_gpu()?;
        validate_surface_size(width, height, MAX_TEXTURE_DIMENSION_2D)?;
        if width % 2 != 0 || height % 2 != 0 {
            return Err(EthornellError::Other("invalid YUV420 dimensions".into()));
        }
        let sizes = [(width, height), (width / 2, height / 2), (width / 2, height / 2)];
        for ((data, stride), (w, h)) in planes.into_iter().zip(strides).zip(sizes) {
            let needed = stride
                .checked_mul(h as usize - 1)
                .and_then(|n| n.checked_add(w as usize));
            if stride < w as usize
                || u32::try_from(stride).is_err()
                || needed.is_none_or(|bytes| bytes > data.len())
            {
                return Err(EthornellError::Other("invalid YUV420 plane layout".into()));
            }
        }

        if self
            .movie_yuv
            .as_ref()
            .is_none_or(|movie| movie.output.width != width || movie.output.height != height)
        {
            self.release_movie_yuv();
            let plane_textures = [
                create_texture(
                    &self.device,
                    sizes[0].0,
                    sizes[0].1,
                    MTLPixelFormat::R8Uint,
                    MTLStorageMode::Private,
                    MTLTextureUsage::ShaderRead,
                )?,
                create_texture(
                    &self.device,
                    sizes[1].0,
                    sizes[1].1,
                    MTLPixelFormat::R8Uint,
                    MTLStorageMode::Private,
                    MTLTextureUsage::ShaderRead,
                )?,
                create_texture(
                    &self.device,
                    sizes[2].0,
                    sizes[2].1,
                    MTLPixelFormat::R8Uint,
                    MTLStorageMode::Private,
                    MTLTextureUsage::ShaderRead,
                )?,
            ];
            let id = self.allocate_texture_id()?;
            let output_tex = create_texture(
                &self.device,
                width,
                height,
                MTLPixelFormat::RGBA8Unorm,
                MTLStorageMode::Private,
                MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
            )?;
            self.textures.insert(
                id,
                TextureRecord {
                    texture: output_tex,
                    width,
                    height,
                    opaque: true,
                    render_target: true,
                    content_revision: 0,
                    last_sampled_submission: 0,
                },
            );
            self.movie_yuv = Some(MovieYuv {
                output: TextureHandle { id, width, height },
                planes: plane_textures,
            });
        }

        // Pack all 3 YUV planes into one completion-tracked staging buffer so
        // rapid frames never overwrite GPU-in-flight plane storage in place.
        let mut plane_layout = [(0usize, 0usize); 3];
        let mut total_staging = 0usize;
        for (i, (w, h)) in sizes.into_iter().enumerate() {
            total_staging = align_up(total_staging, 16);
            let row_bytes = align_up(w as usize, 4);
            plane_layout[i] = (total_staging, row_bytes);
            total_staging += row_bytes * h as usize;
        }
        let staging_slot = self
            .upload_pool
            .acquire(&self.device, total_staging, &self.tracker)?;
        for (i, (w, h)) in sizes.into_iter().enumerate() {
            let (base_offset, dst_row_bytes) = plane_layout[i];
            let w_usize = w as usize;
            let src_stride = strides[i];
            if src_stride == dst_row_bytes && src_stride == w_usize {
                self.upload_pool
                    .write(staging_slot, base_offset, &planes[i][..w_usize * h as usize]);
            } else {
                for row in 0..h as usize {
                    let src_start = row * src_stride;
                    self.upload_pool.write(
                        staging_slot,
                        base_offset + row * dst_row_bytes,
                        &planes[i][src_start..src_start + w_usize],
                    );
                }
            }
        }

        let movie = self.movie_yuv.as_ref().unwrap();
        let output_id = movie.output.id;
        let output_handle = movie.output.clone();
        let sub_id = autoreleasepool(|_| -> Result<u64> {
            let cmd = self.queue.commandBuffer().ok_or_else(|| {
                EthornellError::Other("failed to create Metal command buffer for movie YUV".into())
            })?;
            let blit = cmd.blitCommandEncoder().ok_or_else(|| {
                EthornellError::Other("failed to create Metal blit encoder for movie YUV".into())
            })?;
            let staging_buf = self.upload_pool.buffer(staging_slot);
            for (i, (w, h)) in sizes.into_iter().enumerate() {
                let (offset, row_bytes) = plane_layout[i];
                let image_bytes = row_bytes * h as usize;
                // SAFETY: staging_buf is idle until `sub_id` completes, and bounds are verified.
                unsafe {
                    blit.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                        staging_buf,
                        offset,
                        row_bytes,
                        image_bytes,
                        MTLSize {
                            width: w as usize,
                            height: h as usize,
                            depth: 1,
                        },
                        &*movie.planes[i],
                        0,
                        0,
                        MTLOrigin { x: 0, y: 0, z: 0 },
                    );
                }
            }
            blit.endEncoding();

            let pass_desc = make_render_pass_descriptor(
                &self.textures[&output_id].texture,
                MTLLoadAction::Clear,
                ClearColor::BLACK,
            );
            let encoder = cmd.renderCommandEncoderWithDescriptor(&pass_desc).ok_or_else(|| {
                EthornellError::Other("failed to create Metal encoder for movie YUV".into())
            })?;
            encoder.setRenderPipelineState(&self.movie_yuv_pipeline);
            unsafe {
                encoder.setFragmentTexture_atIndex(Some(&*movie.planes[0]), 0);
                encoder.setFragmentTexture_atIndex(Some(&*movie.planes[1]), 1);
                encoder.setFragmentTexture_atIndex(Some(&*movie.planes[2]), 2);
                encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
            }
            encoder.endEncoding();
            Ok(self.tracker.commit(&cmd, "movie-yuv420"))
        })?;
        self.upload_pool.mark_used(staging_slot, sub_id);
        if let Some(record) = self.textures.get_mut(&output_id) {
            record.content_revision = record.content_revision.wrapping_add(1);
            record.last_sampled_submission = sub_id;
        }
        self.present_pending = true;
        tracing::trace!(width, height, submission = sub_id, "converted MPEG YUV420 on native Metal");
        Ok(output_handle)
    }

    pub fn insert_rgba(&mut self, image: &DecodedImage) -> Result<TextureHandle> {
        self.insert_rgba_with_opaque(image, None)
    }

    pub fn insert_opaque_rgba(&mut self, image: &DecodedImage) -> Result<TextureHandle> {
        self.insert_rgba_with_opaque(image, Some(true))
    }

    fn insert_rgba_with_opaque(
        &mut self,
        image: &DecodedImage,
        known_opaque: Option<bool>,
    ) -> Result<TextureHandle> {
        self.check_gpu()?;
        validate_rgba(image)?;
        validate_surface_size(image.width, image.height, MAX_TEXTURE_DIMENSION_2D)?;
        let id = self.allocate_texture_id()?;
        let record = self.create_texture_record(image, known_opaque)?;
        self.textures.insert(id, record);
        Ok(TextureHandle {
            id,
            width: image.width,
            height: image.height,
        })
    }

    pub fn update_rgba(
        &mut self,
        handle: &TextureHandle,
        image: &DecodedImage,
    ) -> Result<TextureHandle> {
        self.update_rgba_with_opaque(handle, image, None)
    }

    pub fn update_opaque_rgba(
        &mut self,
        handle: &TextureHandle,
        image: &DecodedImage,
    ) -> Result<TextureHandle> {
        self.update_rgba_with_opaque(handle, image, Some(true))
    }

    fn update_rgba_with_opaque(
        &mut self,
        handle: &TextureHandle,
        image: &DecodedImage,
        known_opaque: Option<bool>,
    ) -> Result<TextureHandle> {
        self.check_gpu()?;
        validate_rgba(image)?;
        validate_surface_size(image.width, image.height, MAX_TEXTURE_DIMENSION_2D)?;
        let in_flight = self.textures.get(&handle.id).is_some_and(|record| {
            record.width == image.width
                && record.height == image.height
                && !record.render_target
                && record.last_sampled_submission > self.tracker.completed()
        });
        let can_reuse = self.textures.get(&handle.id).is_some_and(|record| {
            record.width == image.width
                && record.height == image.height
                && !record.render_target
        });
        if can_reuse {
            let mut upload_sub = None;
            if in_flight {
                let bytes_per_row = image.width as usize * 4;
                let staging_slot =
                    self.upload_pool
                        .acquire(&self.device, image.rgba.len(), &self.tracker)?;
                self.upload_pool.write(staging_slot, 0, &image.rgba);
                let staging_buf = self.upload_pool.buffer(staging_slot);
                let target_tex = &self.textures[&handle.id].texture;
                let sub_id = autoreleasepool(|_| -> Result<u64> {
                    let cmd = self.queue.commandBuffer().ok_or_else(|| {
                        EthornellError::Other(
                            "failed to create Metal command buffer for RGBA update".into(),
                        )
                    })?;
                    let blit = cmd.blitCommandEncoder().ok_or_else(|| {
                        EthornellError::Other(
                            "failed to create Metal blit encoder for RGBA update".into(),
                        )
                    })?;
                    // SAFETY: staging_buf is idle until `sub_id` completes; image_bytes == image.rgba.len().
                    unsafe {
                        blit.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                            staging_buf,
                            0,
                            bytes_per_row,
                            image.rgba.len(),
                            MTLSize {
                                width: image.width as usize,
                                height: image.height as usize,
                                depth: 1,
                            },
                            target_tex,
                            0,
                            0,
                            MTLOrigin { x: 0, y: 0, z: 0 },
                        );
                    }
                    blit.endEncoding();
                    Ok(self.tracker.commit(&cmd, "rgba-texture-update"))
                })?;
                self.upload_pool.mark_used(staging_slot, sub_id);
                upload_sub = Some(sub_id);
                tracing::trace!(texture = handle.id, submission = sub_id, "ordered blit update for in-flight RGBA texture");
            } else {
                let record = self
                    .textures
                    .get(&handle.id)
                    .ok_or_else(|| EthornellError::Parse("unknown texture handle".into()))?;
                upload_texture_bytes(
                    &record.texture,
                    image.width,
                    image.height,
                    &image.rgba,
                    image.width as usize * 4,
                );
            }
            if let Some(record) = self.textures.get_mut(&handle.id) {
                record.content_revision = record.content_revision.wrapping_add(1);
                record.opaque = known_opaque.unwrap_or_else(|| is_rgba_opaque(&image.rgba));
                if let Some(sub_id) = upload_sub {
                    record.last_sampled_submission = sub_id;
                }
            }
        } else {
            let mut record = self.create_texture_record(image, known_opaque)?;
            record.content_revision = self
                .textures
                .get(&handle.id)
                .map_or(0, |old| old.content_revision.wrapping_add(1));
            self.textures.insert(handle.id, record);
        }
        self.present_pending = true;
        Ok(TextureHandle {
            id: handle.id,
            width: image.width,
            height: image.height,
        })
    }

    pub fn remove_texture(&mut self, texture: TextureId) {
        self.present_pending |= self.textures.remove(&texture).is_some();
        self.text_cache.retain(|_, handle| handle.id != texture);
    }

    pub fn check_gpu(&self) -> Result<()> {
        self.tracker.check_gpu()
    }

    pub fn supports_screen_filters(&self) -> bool {
        true
    }

    pub fn set_screen_filters(&mut self, filters: BTreeMap<TextureId, ScreenFilter>) {
        if self.screen_filters == filters {
            return;
        }
        self.present_pending = true;
        if filters.is_empty() {
            self.screen_filter_targets = None;
        }
        self.screen_filters = filters;
    }

    pub fn compose_crossfade(
        &mut self,
        previous: Option<&TextureHandle>,
        primary: &TextureHandle,
        secondary: &TextureHandle,
        format: i32,
        level: i32,
    ) -> Result<TextureHandle> {
        let (width, height) = (primary.width, primary.height);
        if (width, height) != (secondary.width, secondary.height) {
            return Err(EthornellError::Other("GPU crossfade size mismatch".into()));
        }
        validate_surface_size(width, height, MAX_TEXTURE_DIMENSION_2D)?;
        if !self.textures.contains_key(&primary.id) || !self.textures.contains_key(&secondary.id) {
            return Err(EthornellError::Other(
                "missing crossfade source texture".into(),
            ));
        }
        let id = if let Some(handle) = previous {
            handle.id
        } else {
            self.allocate_texture_id()?
        };
        let revision = self
            .textures
            .get(&id)
            .map_or(0, |old| old.content_revision.wrapping_add(1));
        let suitable_target = self.textures.get(&id).is_some_and(|record| {
            (record.width, record.height) == (width, height) && record.render_target
        });
        if !suitable_target {
            let texture = create_texture(
                &self.device,
                width,
                height,
                MTLPixelFormat::RGBA8Unorm,
                MTLStorageMode::Private,
                MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
            )?;
            self.textures.insert(
                id,
                TextureRecord {
                    texture,
                    width,
                    height,
                    opaque: false,
                    render_target: true,
                    content_revision: 0,
                    last_sampled_submission: 0,
                },
            );
        }

        let uniform = FilterUniform {
            viewport: [0.0; 4],
            color: [(format >> 16) & 255, (format >> 8) & 255, format & 255, 0],
            settings: [-2, level, 0, 1],
        };
        let sub_id = autoreleasepool(|_| -> Result<u64> {
            let cmd = self.queue.commandBuffer().ok_or_else(|| {
                EthornellError::Other("failed to create Metal command buffer for crossfade".into())
            })?;
            encode_screen_filter_pass(
                &cmd,
                &self.crossfade_rgba_pipeline,
                &self.textures[&primary.id].texture,
                &self.textures[&secondary.id].texture,
                &self.textures[&id].texture,
                &uniform,
            )?;
            Ok(self.tracker.commit(&cmd, "sprite-crossfade"))
        })?;
        for tex_id in [primary.id, secondary.id, id] {
            if let Some(record) = self.textures.get_mut(&tex_id) {
                record.last_sampled_submission = sub_id;
            }
        }
        if let Some(record) = self.textures.get_mut(&id) {
            record.content_revision = revision;
        }
        self.present_pending = true;
        tracing::trace!(width, height, submission = sub_id, "encoded sprite crossfade on native Metal");
        Ok(TextureHandle { id, width, height })
    }

    pub fn invalidate_presentation(&mut self) {
        self.surface_config_pending = true;
        self.present_pending = true;
    }

    pub fn needs_present(&self) -> bool {
        self.present_pending
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if let Err(err) = self.try_resize(width, height) {
            tracing::warn!(%err, "renderer resize rejected");
        }
    }

    pub fn try_resize(&mut self, width: u32, height: u32) -> Result<()> {
        if width == 0 || height == 0 {
            self.surface_suspended = true;
            return Ok(());
        }
        validate_surface_size(width, height, MAX_TEXTURE_DIMENSION_2D)?;
        if self.surface_suspended || (width, height) != self.surface_size() {
            self.surface_width = width;
            self.surface_height = height;
            self.surface_config_pending = true;
            self.present_pending = true;
        }
        self.surface_suspended = false;
        Ok(())
    }

    pub fn submit(&mut self, commands: &[RenderCommand]) {
        if self.commands == commands {
            return;
        }
        self.present_pending = true;
        self.commands.clear();
        for command in commands {
            if let RenderCommand::Clear { color } = command {
                self.clear_color = ClearColor {
                    r: color[0] as f64,
                    g: color[1] as f64,
                    b: color[2] as f64,
                    a: color[3] as f64,
                };
            }
            self.commands.push(command.clone());
        }
    }

    pub fn presentation_counts(&self) -> (u64, u64) {
        (self.tracker.submissions, self.presentations)
    }

    pub fn render(&mut self) -> Result<()> {
        self.present_pending = true;
        self.check_gpu()?;
        if self.surface_suspended {
            return Ok(());
        }
        let bounds_changed = self.last_root_bounds != Some(self.root_layer.bounds());
        if std::mem::take(&mut self.surface_config_pending) || bounds_changed {
            self.sync_metal_layer_geometry();
        }
        let (_, _, drawable_w, drawable_h) = self.layer_backing_rect;
        let drawable_viewport = self.drawable_viewport();

        let mut draw_items = Vec::new();
        let mut frame_vertices = Vec::<Vertex>::new();
        let mut active_text_keys = BTreeSet::new();
        let mut draw_commands: Vec<_> = self
            .commands
            .iter()
            .filter_map(|command| match command {
                RenderCommand::DrawTexture { z, .. } => Some((*z, command.clone())),
                RenderCommand::DrawText { z, .. } => Some((*z, command.clone())),
                RenderCommand::Clear { .. } => None,
            })
            .collect();
        draw_commands.sort_by_key(|(z, _)| *z);
        let (scale_x, scale_y, _, _) = self.viewport();
        let text_raster_scale = backing_text_scale(scale_x, scale_y);
        let scene = self.prepare_logical_scene(&draw_commands, scale_x, scale_y)?;

        let scene_split = scene.as_ref().map_or(0, |(_, split)| *split);
        let scene_stamp = scene.as_ref().map(|_| {
            let layers = draw_commands[..scene_split]
                .iter()
                .map(|(_, command)| {
                    let revision = match command {
                        RenderCommand::DrawTexture { texture, .. } => {
                            self.textures.get(texture).map(|record| record.content_revision)
                        }
                        _ => None,
                    };
                    (command.clone(), revision)
                })
                .collect::<Vec<_>>();
            (self.clear_color, layers)
        });
        let refresh_scene = scene_stamp.is_some() && scene_stamp != self.logical_stamp;

        let mut logical_vertex_end = 0u32;
        for (index, (_, command)) in draw_commands.into_iter().enumerate() {
            let logical = index < scene_split;
            if logical && !refresh_scene {
                continue;
            }
            let (
                texture,
                x,
                y,
                width,
                height,
                src_x,
                src_y,
                src_width,
                src_height,
                opacity,
                ignore_source_alpha,
                blend_mode,
                rotation_degrees,
                destination_quad,
                linear_sampling,
                clip,
            ) = match command {
                RenderCommand::DrawTexture {
                    texture,
                    x,
                    y,
                    width,
                    height,
                    src_x,
                    src_y,
                    src_width,
                    src_height,
                    opacity,
                    ignore_source_alpha,
                    blend_mode,
                    rotation_degrees,
                    destination_quad,
                    linear_sampling,
                    clip,
                    ..
                } => {
                    if !self.textures.contains_key(&texture) {
                        continue;
                    }
                    (
                        texture,
                        x,
                        y,
                        width,
                        height,
                        src_x,
                        src_y,
                        src_width,
                        src_height,
                        opacity,
                        ignore_source_alpha,
                        blend_mode,
                        rotation_degrees,
                        destination_quad,
                        linear_sampling,
                        clip,
                    )
                }
                RenderCommand::DrawText {
                    text,
                    x,
                    y,
                    color,
                    size,
                    line_height,
                    styles,
                    glow,
                    clip,
                    ..
                } => {
                    let raster_size = size * text_raster_scale;
                    let raster_pitch = line_height.map(|pitch| pitch * text_raster_scale);
                    let raster_glow = glow.map(|mut glow| {
                        glow.radius_x = (glow.radius_x as f32 * text_raster_scale).round() as u32;
                        glow.radius_y = (glow.radius_y as f32 * text_raster_scale).round() as u32;
                        glow
                    });
                    let key = TextCacheKey::new(
                        &text,
                        raster_size,
                        raster_pitch,
                        color,
                        &styles,
                        raster_glow,
                    );
                    active_text_keys.insert(key.clone());
                    let handle = if let Some(handle) = self.text_cache.get(&key).cloned() {
                        handle
                    } else {
                        self.font_fallback.require_coverage(&self.font, &text)?;
                        let mut image = rasterize_text_with_cache(
                            &self.font,
                            &self.font_fallback,
                            &text,
                            raster_size,
                            raster_pitch,
                            color,
                            &styles,
                            None,
                        );
                        if let Some(glow) = raster_glow {
                            image = apply_text_glow(&image, glow);
                        }
                        let handle = self.insert_rgba(&image)?;
                        self.text_cache.insert(key, handle.clone());
                        tracing::trace!(
                            text_raster_scale,
                            width = handle.width,
                            height = handle.height,
                            "cached Retina text texture on native Metal"
                        );
                        handle
                    };
                    (
                        handle.id,
                        x,
                        y,
                        handle.width as f32 / text_raster_scale,
                        handle.height as f32 / text_raster_scale,
                        0.0,
                        0.0,
                        1.0,
                        1.0,
                        1.0,
                        false,
                        1,
                        0.0,
                        None,
                        true,
                        clip,
                    )
                }
                RenderCommand::Clear { .. } => continue,
            };

            let (target_width, target_height, viewport) = if logical {
                (self.virtual_width, self.virtual_height, (1.0, 1.0, 0.0, 0.0))
            } else {
                (drawable_w as f32, drawable_h as f32, drawable_viewport)
            };
            let (sx, sy, ox, oy) = viewport;
            let surface_destination_quad =
                destination_quad.map(|quad| quad.map(|[px, py]| [ox + px * sx, oy + py * sy]));
            let (x, y, width, height) = (ox + x * sx, oy + y * sy, width * sx, height * sy);
            let scissor = match game_clip_to_scissor_in(
                clip.unwrap_or([0.0, 0.0, self.virtual_width, self.virtual_height]),
                viewport,
                target_width,
                target_height,
                self.virtual_width,
                self.virtual_height,
            ) {
                Some(scissor) => Some(scissor),
                None => continue,
            };
            let texture_opaque = self
                .textures
                .get(&texture)
                .map(|record| record.opaque)
                .unwrap_or(false);
            let pipeline_kind =
                native_pipeline_kind(blend_mode, opacity, texture_opaque || ignore_source_alpha);
            let shader_opacity = if pipeline_kind == NativePipelineKind::ConstantInterpolation {
                1.0
            } else {
                opacity
            };
            let vertices = if let Some(points) = surface_destination_quad {
                quad_vertices_from_points(
                    points,
                    src_x,
                    src_y,
                    src_width,
                    src_height,
                    shader_opacity,
                    ignore_source_alpha,
                    target_width,
                    target_height,
                )
            } else {
                quad_vertices(
                    x,
                    y,
                    width,
                    height,
                    src_x,
                    src_y,
                    src_width,
                    src_height,
                    shader_opacity,
                    ignore_source_alpha,
                    rotation_degrees,
                    target_width,
                    target_height,
                )
            };
            let vertex_start = frame_vertices.len() as u32;
            frame_vertices.extend_from_slice(&vertices);
            let vertex_range = vertex_start..vertex_start + vertices.len() as u32;
            if logical {
                logical_vertex_end = vertex_range.end;
            }
            draw_items.push((
                texture,
                vertex_range,
                scissor,
                pipeline_kind,
                opacity,
                linear_sampling,
            ));
        }

        let logical_draws = if let Some((texture, _)) = scene.as_ref() {
            let split = draw_items
                .partition_point(|(_, range, _, _, _, _)| range.start < logical_vertex_end);
            let (sx, sy, ox, oy) = drawable_viewport;
            let x = ox;
            let y = oy;
            let w = self.virtual_width * sx;
            let h = self.virtual_height * sy;
            let start = frame_vertices.len() as u32;
            frame_vertices.extend_from_slice(&quad_vertices(
                x,
                y,
                w,
                h,
                0.0,
                0.0,
                1.0,
                1.0,
                1.0,
                true,
                0.0,
                drawable_w as f32,
                drawable_h as f32,
            ));
            let scissor = game_clip_to_scissor_in(
                [0.0, 0.0, self.virtual_width, self.virtual_height],
                drawable_viewport,
                drawable_w as f32,
                drawable_h as f32,
                self.virtual_width,
                self.virtual_height,
            );
            draw_items.insert(
                split,
                (
                    texture.id,
                    start..frame_vertices.len() as u32,
                    scissor,
                    NativePipelineKind::Replace,
                    1.0,
                    true,
                ),
            );
            split
        } else {
            0
        };

        let stale_text_keys = self
            .text_cache
            .keys()
            .filter(|key| !active_text_keys.contains(*key))
            .cloned()
            .collect::<Vec<_>>();
        for key in stale_text_keys {
            if let Some(handle) = self.text_cache.remove(&key) {
                self.textures.remove(&handle.id);
            }
        }

        let vertex_slot = if !frame_vertices.is_empty() {
            let bytes: &[u8] = bytemuck::cast_slice(&frame_vertices);
            let slot = self
                .vertex_pool
                .acquire(&self.device, bytes.len(), &self.tracker)?;
            self.vertex_pool.write(slot, 0, bytes);
            Some(slot)
        } else {
            None
        };

        let submission_id = autoreleasepool(|_| -> Result<Option<u64>> {
            let Some(drawable) = self.metal_layer.nextDrawable() else {
                tracing::trace!("CAMetalLayer::nextDrawable returned nil; deferring present");
                return Ok(None);
            };
            let output_texture = drawable.texture();
            let cmd = self.queue.commandBuffer().ok_or_else(|| {
                EthornellError::Other("failed to create Metal command buffer".into())
            })?;

            let rendered_with_filters = self.encode_screen_filters(
                &cmd,
                &output_texture,
                &draw_items,
                vertex_slot,
                (drawable_w, drawable_h),
                drawable_viewport,
            )?;

            if !rendered_with_filters {
                if let Some((texture, _)) = scene.as_ref()
                    && refresh_scene
                {
                    let scene_tex = self.textures[&texture.id].texture.clone();
                    self.encode_draw_items(
                        &cmd,
                        &scene_tex,
                        MTLLoadAction::Clear,
                        &draw_items[..logical_draws],
                        vertex_slot,
                        (texture.width, texture.height),
                    )?;
                }
                self.encode_draw_items(
                    &cmd,
                    &output_texture,
                    MTLLoadAction::Clear,
                    &draw_items[logical_draws..],
                    vertex_slot,
                    (drawable_w, drawable_h),
                )?;
            }

            let drawable_ref: &ProtocolObject<dyn MTLDrawable> =
                ProtocolObject::from_ref(&*drawable);
            cmd.presentDrawable(drawable_ref);
            Ok(Some(self.tracker.commit(&cmd, "render-frame")))
        })?;

        let Some(sub_id) = submission_id else {
            return Ok(());
        };
        if let Some(slot) = vertex_slot {
            self.vertex_pool.mark_used(slot, sub_id);
        }
        for (tex_id, _, _, _, _, _) in &draw_items {
            if let Some(record) = self.textures.get_mut(tex_id) {
                record.last_sampled_submission = sub_id;
            }
        }
        for filter in self.screen_filters.values() {
            if let Some(mask_id) = filter.mask
                && let Some(record) = self.textures.get_mut(&mask_id)
            {
                record.last_sampled_submission = sub_id;
            }
        }
        self.presentations += 1;
        self.logical_stamp = scene_stamp;
        self.present_pending = false;
        tracing::trace!(
            submissions = self.tracker.submissions,
            presentations = self.presentations,
            "presented native Metal frame"
        );
        Ok(())
    }

    fn prepare_logical_scene(
        &mut self,
        commands: &[(i32, RenderCommand)],
        sx: f32,
        sy: f32,
    ) -> Result<Option<(TextureHandle, usize)>> {
        let split = commands
            .iter()
            .position(|(_, c)| matches!(c, RenderCommand::DrawText { .. }))
            .unwrap_or(commands.len());
        let enabled = split > 0
            && sx > 1.001
            && sy > 1.001
            && self.screen_filters.is_empty()
            && self.movie_yuv.is_none()
            && commands[split..]
                .iter()
                .all(|(_, c)| matches!(c, RenderCommand::DrawText { .. }));
        if !enabled {
            self.logical_stamp = None;
            if let Some(old) = self.logical_scene.take() {
                self.remove_texture(old.id);
            }
            return Ok(None);
        }
        let (width, height) = (self.virtual_width as u32, self.virtual_height as u32);
        if self
            .logical_scene
            .as_ref()
            .is_none_or(|t| (t.width, t.height) != (width, height))
        {
            validate_surface_size(width, height, MAX_TEXTURE_DIMENSION_2D)?;
            let texture = create_texture(
                &self.device,
                width,
                height,
                MTLPixelFormat::BGRA8Unorm,
                MTLStorageMode::Private,
                MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
            )?;
            if let Some(old) = self.logical_scene.take() {
                self.remove_texture(old.id);
            }
            let id = self.allocate_texture_id()?;
            self.textures.insert(
                id,
                TextureRecord {
                    texture,
                    width,
                    height,
                    opaque: true,
                    render_target: true,
                    content_revision: 0,
                    last_sampled_submission: 0,
                },
            );
            self.logical_scene = Some(TextureHandle { id, width, height });
            self.logical_stamp = None;
            tracing::debug!(width, height, "allocated logical scene on native Metal");
        }
        Ok(self.logical_scene.clone().map(|texture| (texture, split)))
    }

    fn encode_draw_items(
        &self,
        cmd: &ProtocolObject<dyn MTLCommandBuffer>,
        target: &ProtocolObject<dyn MTLTexture>,
        load_action: MTLLoadAction,
        draw_items: &[DrawItem],
        vertex_slot: Option<usize>,
        target_size: (u32, u32),
    ) -> Result<()> {
        let pass_desc = make_render_pass_descriptor(target, load_action, self.clear_color);
        let encoder = cmd
            .renderCommandEncoderWithDescriptor(&pass_desc)
            .ok_or_else(|| {
                EthornellError::Other("failed to create Metal render command encoder".into())
            })?;
        if let Some(slot) = vertex_slot {
            let buffer = self.vertex_pool.buffer(slot);
            unsafe {
                encoder.setVertexBuffer_offset_atIndex(Some(buffer), 0, 0);
            }
        }
        let mut bound_pipeline = None;
        let mut bound_scissor = None;
        let mut bound_texture: Option<TextureId> = None;
        let mut bound_linear: Option<bool> = None;

        for (texture, vertex_range, scissor, pipeline_kind, opacity, linear_sampling) in draw_items {
            let Some(record) = self.textures.get(texture) else {
                continue;
            };
            if bound_pipeline != Some(*pipeline_kind) {
                let pipeline = match pipeline_kind {
                    NativePipelineKind::Replace => &self.replace_pipeline,
                    NativePipelineKind::Additive => &self.additive_pipeline,
                    NativePipelineKind::Subtractive => &self.subtractive_pipeline,
                    NativePipelineKind::Alpha => &self.alpha_pipeline,
                    NativePipelineKind::ConstantInterpolation => {
                        &self.constant_interpolation_pipeline
                    }
                };
                encoder.setRenderPipelineState(pipeline);
                bound_pipeline = Some(*pipeline_kind);
            }
            if *pipeline_kind == NativePipelineKind::ConstantInterpolation {
                let factor = opacity.clamp(0.0, 1.0);
                encoder.setBlendColorRed_green_blue_alpha(factor, factor, factor, factor);
            }
            let rect = clamp_scissor_rect(
                scissor.unwrap_or((0, 0, target_size.0, target_size.1)),
                target_size,
            );
            if rect.2 == 0 || rect.3 == 0 {
                continue;
            }
            if bound_scissor != Some(rect) {
                encoder.setScissorRect(MTLScissorRect {
                    x: rect.0 as usize,
                    y: rect.1 as usize,
                    width: rect.2 as usize,
                    height: rect.3 as usize,
                });
                bound_scissor = Some(rect);
            }
            if bound_texture != Some(*texture) {
                unsafe {
                    encoder.setFragmentTexture_atIndex(Some(&*record.texture), 0);
                }
                bound_texture = Some(*texture);
            }
            if bound_linear != Some(*linear_sampling) {
                let sampler = if *linear_sampling {
                    &self.linear_sampler
                } else {
                    &self.nearest_sampler
                };
                unsafe {
                    encoder.setFragmentSamplerState_atIndex(Some(&**sampler), 0);
                }
                bound_linear = Some(*linear_sampling);
            }
            let count = vertex_range.end.saturating_sub(vertex_range.start) as usize;
            if count > 0 {
                unsafe {
                    encoder.drawPrimitives_vertexStart_vertexCount(
                        MTLPrimitiveType::Triangle,
                        vertex_range.start as usize,
                        count,
                    );
                }
            }
        }
        encoder.endEncoding();
        Ok(())
    }

    fn encode_screen_filters(
        &mut self,
        cmd: &ProtocolObject<dyn MTLCommandBuffer>,
        output: &ProtocolObject<dyn MTLTexture>,
        draw_items: &[DrawItem],
        vertex_slot: Option<usize>,
        drawable_size: (u32, u32),
        drawable_viewport: (f32, f32, f32, f32),
    ) -> Result<bool> {
        let Some(last_filter) = draw_items
            .iter()
            .rposition(|item| self.screen_filters.contains_key(&item.0))
        else {
            return Ok(false);
        };
        if self
            .screen_filter_targets
            .as_ref()
            .is_none_or(|targets| targets.size != drawable_size)
        {
            let t0 = create_texture(
                &self.device,
                drawable_size.0,
                drawable_size.1,
                MTLPixelFormat::BGRA8Unorm,
                MTLStorageMode::Private,
                MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
            )?;
            let t1 = create_texture(
                &self.device,
                drawable_size.0,
                drawable_size.1,
                MTLPixelFormat::BGRA8Unorm,
                MTLStorageMode::Private,
                MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
            )?;
            self.screen_filter_targets = Some(ScreenFilterTargets {
                size: drawable_size,
                textures: [t0, t1],
            });
        }

        let targets = [
            self.screen_filter_targets.as_ref().unwrap().textures[0].clone(),
            self.screen_filter_targets.as_ref().unwrap().textures[1].clone(),
        ];
        let (sx, sy, ox, oy) = drawable_viewport;
        let viewport = [ox, oy, self.virtual_width * sx, self.virtual_height * sy];

        let mut current = 0usize;
        let mut start = 0usize;
        let mut load_action = MTLLoadAction::Clear;

        for (index, item) in draw_items.iter().enumerate() {
            let Some(filter) = self.screen_filters.get(&item.0).copied() else {
                continue;
            };
            if index > start || start == 0 {
                self.encode_draw_items(
                    cmd,
                    &targets[current],
                    load_action,
                    &draw_items[start..index],
                    vertex_slot,
                    drawable_size,
                )?;
            }
            let mask_tex = filter
                .mask
                .and_then(|id| self.textures.get(&id))
                .map(|record| &*record.texture);
            let uniform = FilterUniform {
                viewport,
                color: [
                    (filter.color >> 16) & 255,
                    (filter.color >> 8) & 255,
                    filter.color & 255,
                    0,
                ],
                settings: [
                    filter.mode,
                    filter.level,
                    filter.shift,
                    i32::from(mask_tex.is_some()),
                ],
            };
            let mask_binding = mask_tex.unwrap_or(&*targets[current]);
            if index == last_filter && index + 1 == draw_items.len() {
                encode_screen_filter_pass(
                    cmd,
                    &self.screen_filter_bgra_pipeline,
                    &targets[current],
                    mask_binding,
                    output,
                    &uniform,
                )?;
                tracing::trace!("encoded scene filters on native Metal");
                return Ok(true);
            }
            encode_screen_filter_pass(
                cmd,
                &self.screen_filter_bgra_pipeline,
                &targets[current],
                mask_binding,
                &targets[1 - current],
                &uniform,
            )?;
            current = 1 - current;
            start = index + 1;
            load_action = MTLLoadAction::Load;
        }
        if start < draw_items.len() {
            self.encode_draw_items(
                cmd,
                &targets[current],
                load_action,
                &draw_items[start..],
                vertex_slot,
                drawable_size,
            )?;
        }
        let passthrough = FilterUniform {
            viewport,
            color: [0; 4],
            settings: [-1, 0, 0, 0],
        };
        encode_screen_filter_pass(
            cmd,
            &self.screen_filter_bgra_pipeline,
            &targets[current],
            &targets[current],
            output,
            &passthrough,
        )?;
        tracing::trace!("encoded scene filters on native Metal");
        Ok(true)
    }

    fn allocate_texture_id(&mut self) -> Result<TextureId> {
        let id = self.next_texture_id;
        self.next_texture_id = id
            .checked_add(1)
            .ok_or_else(|| EthornellError::Other("texture ID space exhausted".into()))?;
        Ok(id)
    }

    fn create_texture_record(
        &self,
        image: &DecodedImage,
        known_opaque: Option<bool>,
    ) -> Result<TextureRecord> {
        let texture = create_texture(
            &self.device,
            image.width,
            image.height,
            MTLPixelFormat::RGBA8Unorm,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
        )?;
        upload_texture_bytes(
            &texture,
            image.width,
            image.height,
            &image.rgba,
            image.width as usize * 4,
        );
        let opaque = known_opaque.unwrap_or_else(|| is_rgba_opaque(&image.rgba));
        Ok(TextureRecord {
            texture,
            width: image.width,
            height: image.height,
            opaque,
            render_target: false,
            content_revision: 0,
            last_sampled_submission: 0,
        })
    }
}

fn align_up(value: usize, align: usize) -> usize {
    debug_assert!(align.is_power_of_two());
    (value + align - 1) & !(align - 1)
}

struct Pipelines {
    alpha: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    replace: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    additive: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    subtractive: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    constant_interpolation: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    screen_filter_bgra: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    crossfade_rgba: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    movie_yuv: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
}

fn compile_shader_library(
    device: &ProtocolObject<dyn MTLDevice>,
) -> Result<Retained<ProtocolObject<dyn MTLLibrary>>> {
    let source = NSString::from_str(METAL_SHADER_SOURCE);
    device
        .newLibraryWithSource_options_error(&source, None)
        .map_err(|err| EthornellError::Other(format!("Metal shader compilation failed: {err}")))
}

fn build_pipelines(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
) -> Result<Pipelines> {
    let load_fn = |name: &str| {
        library
            .newFunctionWithName(&NSString::from_str(name))
            .ok_or_else(|| EthornellError::Other(format!("missing Metal shader function: {name}")))
    };
    let quad_vs = load_fn("quad_vs")?;
    let quad_fs = load_fn("quad_fs")?;
    let fullscreen_vs = load_fn("fullscreen_vs")?;
    let screen_filter_fs = load_fn("screen_filter_fs")?;
    let movie_yuv_fs = load_fn("movie_yuv_fs")?;

    let build_quad = |kind: NativePipelineKind| -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>> {
        let desc = MTLRenderPipelineDescriptor::new();
        desc.setVertexFunction(Some(&*quad_vs));
        desc.setFragmentFunction(Some(&*quad_fs));
        let att = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
        att.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        att.setWriteMask(MTLColorWriteMask::All);
        match kind {
            NativePipelineKind::Replace => {
                att.setBlendingEnabled(false);
            }
            NativePipelineKind::Alpha => {
                att.setBlendingEnabled(true);
                att.setSourceRGBBlendFactor(MTLBlendFactor::SourceAlpha);
                att.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
                att.setRgbBlendOperation(MTLBlendOperation::Add);
                att.setSourceAlphaBlendFactor(MTLBlendFactor::One);
                att.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
                att.setAlphaBlendOperation(MTLBlendOperation::Add);
            }
            NativePipelineKind::Additive => {
                att.setBlendingEnabled(true);
                att.setSourceRGBBlendFactor(MTLBlendFactor::SourceAlpha);
                att.setDestinationRGBBlendFactor(MTLBlendFactor::One);
                att.setRgbBlendOperation(MTLBlendOperation::Add);
                att.setSourceAlphaBlendFactor(MTLBlendFactor::One);
                att.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
                att.setAlphaBlendOperation(MTLBlendOperation::Add);
            }
            NativePipelineKind::Subtractive => {
                att.setBlendingEnabled(true);
                att.setSourceRGBBlendFactor(MTLBlendFactor::SourceAlpha);
                att.setDestinationRGBBlendFactor(MTLBlendFactor::One);
                att.setRgbBlendOperation(MTLBlendOperation::ReverseSubtract);
                att.setSourceAlphaBlendFactor(MTLBlendFactor::One);
                att.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
                att.setAlphaBlendOperation(MTLBlendOperation::Add);
            }
            NativePipelineKind::ConstantInterpolation => {
                att.setBlendingEnabled(true);
                att.setSourceRGBBlendFactor(MTLBlendFactor::BlendColor);
                att.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusBlendColor);
                att.setRgbBlendOperation(MTLBlendOperation::Add);
                att.setSourceAlphaBlendFactor(MTLBlendFactor::BlendAlpha);
                att.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusBlendAlpha);
                att.setAlphaBlendOperation(MTLBlendOperation::Add);
            }
        }
        device
            .newRenderPipelineStateWithDescriptor_error(&desc)
            .map_err(|err| EthornellError::Other(format!("Metal 2D pipeline failed: {err}")))
    };

    let build_fullscreen = |fs: &ProtocolObject<dyn objc2_metal::MTLFunction>,
                            format: MTLPixelFormat|
     -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>> {
        let desc = MTLRenderPipelineDescriptor::new();
        desc.setVertexFunction(Some(&*fullscreen_vs));
        desc.setFragmentFunction(Some(fs));
        let att = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
        att.setPixelFormat(format);
        att.setWriteMask(MTLColorWriteMask::All);
        att.setBlendingEnabled(false);
        device
            .newRenderPipelineStateWithDescriptor_error(&desc)
            .map_err(|err| EthornellError::Other(format!("Metal fullscreen pipeline failed: {err}")))
    };

    Ok(Pipelines {
        alpha: build_quad(NativePipelineKind::Alpha)?,
        replace: build_quad(NativePipelineKind::Replace)?,
        additive: build_quad(NativePipelineKind::Additive)?,
        subtractive: build_quad(NativePipelineKind::Subtractive)?,
        constant_interpolation: build_quad(NativePipelineKind::ConstantInterpolation)?,
        screen_filter_bgra: build_fullscreen(&*screen_filter_fs, MTLPixelFormat::BGRA8Unorm)?,
        crossfade_rgba: build_fullscreen(&*screen_filter_fs, MTLPixelFormat::RGBA8Unorm)?,
        movie_yuv: build_fullscreen(&*movie_yuv_fs, MTLPixelFormat::RGBA8Unorm)?,
    })
}

fn create_sampler(
    device: &ProtocolObject<dyn MTLDevice>,
    filter: MTLSamplerMinMagFilter,
) -> Result<Retained<ProtocolObject<dyn MTLSamplerState>>> {
    let desc = MTLSamplerDescriptor::new();
    desc.setMinFilter(filter);
    desc.setMagFilter(filter);
    desc.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
    desc.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
    device
        .newSamplerStateWithDescriptor(&desc)
        .ok_or_else(|| EthornellError::Other("failed to create Metal sampler state".into()))
}

fn configure_layers(
    device: &ProtocolObject<dyn MTLDevice>,
    root_layer: &CALayer,
    metal_layer: &CAMetalLayer,
) -> Result<()> {
    let srgb = unsafe { CGColorSpace::with_name(Some(kCGColorSpaceSRGB)) };
    let black = CGColor::new_srgb(0.0, 0.0, 0.0, 1.0);

    CATransaction::begin();
    CATransaction::setDisableActions(true);
    root_layer.setOpaque(true);
    root_layer.setBackgroundColor(Some(&black));

    metal_layer.setDevice(Some(device));
    metal_layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    metal_layer.setFramebufferOnly(true);
    metal_layer.setOpaque(true);
    metal_layer.setMaximumDrawableCount(2);
    metal_layer.setDisplaySyncEnabled(true);
    if let Some(cs) = srgb.as_deref() {
        metal_layer.setColorspace(Some(cs));
        tracing::debug!("tagged native CAMetalLayer with sRGB ColorSync colorspace");
    }
    root_layer.addSublayer(metal_layer);
    CATransaction::commit();
    Ok(())
}

fn create_texture(
    device: &ProtocolObject<dyn MTLDevice>,
    width: u32,
    height: u32,
    format: MTLPixelFormat,
    storage_mode: MTLStorageMode,
    usage: MTLTextureUsage,
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>> {
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format,
            width as usize,
            height as usize,
            false,
        )
    };
    desc.setStorageMode(storage_mode);
    desc.setUsage(usage);
    device
        .newTextureWithDescriptor(&desc)
        .ok_or_else(|| EthornellError::Other("failed to allocate Metal texture".into()))
}

fn upload_texture_bytes(
    texture: &ProtocolObject<dyn MTLTexture>,
    width: u32,
    height: u32,
    bytes: &[u8],
    bytes_per_row: usize,
) {
    let region = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width: width as usize,
            height: height as usize,
            depth: 1,
        },
    };
    // SAFETY: bytes has been validated to hold at least (height - 1) * bytes_per_row + row_bytes.
    unsafe {
        let ptr = NonNull::new_unchecked(bytes.as_ptr() as *mut std::ffi::c_void);
        texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, ptr, bytes_per_row);
    }
}

fn make_render_pass_descriptor(
    target: &ProtocolObject<dyn MTLTexture>,
    load_action: MTLLoadAction,
    clear_color: ClearColor,
) -> Retained<MTLRenderPassDescriptor> {
    let desc = MTLRenderPassDescriptor::new();
    let att = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
    att.setTexture(Some(target));
    att.setLoadAction(load_action);
    att.setStoreAction(MTLStoreAction::Store);
    if load_action == MTLLoadAction::Clear {
        att.setClearColor(clear_color.to_mtl());
    }
    desc
}

fn encode_screen_filter_pass(
    cmd: &ProtocolObject<dyn MTLCommandBuffer>,
    pipeline: &ProtocolObject<dyn MTLRenderPipelineState>,
    source: &ProtocolObject<dyn MTLTexture>,
    mask: &ProtocolObject<dyn MTLTexture>,
    target: &ProtocolObject<dyn MTLTexture>,
    uniform: &FilterUniform,
) -> Result<()> {
    let pass_desc = make_render_pass_descriptor(target, MTLLoadAction::Clear, ClearColor::BLACK);
    let encoder = cmd
        .renderCommandEncoderWithDescriptor(&pass_desc)
        .ok_or_else(|| {
            EthornellError::Other("failed to create Metal encoder for screen filter".into())
        })?;
    encoder.setRenderPipelineState(pipeline);
    unsafe {
        encoder.setFragmentTexture_atIndex(Some(source), 0);
        encoder.setFragmentTexture_atIndex(Some(mask), 1);
        let uniform_bytes = bytemuck::bytes_of(uniform);
        let ptr = NonNull::new_unchecked(uniform_bytes.as_ptr() as *mut std::ffi::c_void);
        encoder.setFragmentBytes_length_atIndex(ptr, uniform_bytes.len(), 0);
        encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
    }
    encoder.endEncoding();
    Ok(())
}

fn is_rgba_opaque(rgba: &[u8]) -> bool {
    rgba.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255)
}

fn validate_surface_size(width: u32, height: u32, max_dimension: u32) -> Result<()> {
    if width == 0 || height == 0 {
        return Err(EthornellError::Other("zero-sized render surface".into()));
    }
    if width > max_dimension || height > max_dimension {
        return Err(EthornellError::Other(format!(
            "render surface {width}x{height} exceeds Metal limit {max_dimension}"
        )));
    }
    Ok(())
}

/// Computes the clamped backing-pixel rectangle `(x, y, width, height)` for the
/// child `CAMetalLayer` so letterbox/pillarbox regions stay in the black host
/// `NSView` layer and Metal allocates drawables only for the game viewport.
fn compute_layer_backing_rect(
    scale: PresentationScale,
    surface_width: u32,
    surface_height: u32,
    virtual_width: f32,
    virtual_height: f32,
) -> (u32, u32, u32, u32) {
    let (sx, sy, ox, oy) = presentation_viewport(
        scale,
        surface_width as f32,
        surface_height as f32,
        virtual_width,
        virtual_height,
    );
    let sw = surface_width.max(1);
    let sh = surface_height.max(1);
    let x0 = ox.floor().clamp(0.0, sw as f32) as u32;
    let y0 = oy.floor().clamp(0.0, sh as f32) as u32;
    let x1 = (ox + virtual_width * sx).ceil().clamp(0.0, sw as f32) as u32;
    let y1 = (oy + virtual_height * sy).ceil().clamp(0.0, sh as f32) as u32;
    let w = x1.saturating_sub(x0).max(1).min(sw.saturating_sub(x0).max(1));
    let h = y1.saturating_sub(y0).max(1).min(sh.saturating_sub(y0).max(1));
    (x0.min(sw - 1), y0.min(sh - 1), w, h)
}

fn clamp_scissor_rect(
    (x, y, w, h): (u32, u32, u32, u32),
    (target_w, target_h): (u32, u32),
) -> (u32, u32, u32, u32) {
    let x0 = x.min(target_w);
    let y0 = y.min(target_h);
    let max_w = target_w.saturating_sub(x0);
    let max_h = target_h.saturating_sub(y0);
    (x0, y0, w.min(max_w), h.min(max_h))
}

#[allow(clippy::too_many_arguments)]
fn quad_vertices(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    src_x: f32,
    src_y: f32,
    src_w: f32,
    src_h: f32,
    opacity: f32,
    ignore_source_alpha: bool,
    rotation_degrees: f32,
    sw: f32,
    sh: f32,
) -> [Vertex; 6] {
    let center_x = x + w * 0.5;
    let center_y = y + h * 0.5;
    let radians = rotation_degrees.to_radians();
    let sin = radians.sin();
    let cos = radians.cos();
    let rotate = |px: f32, py: f32| {
        let dx = px - center_x;
        let dy = py - center_y;
        [
            center_x + dx * cos - dy * sin,
            center_y + dx * sin + dy * cos,
        ]
    };
    quad_vertices_from_points(
        [
            rotate(x, y),
            rotate(x, y + h),
            rotate(x + w, y + h),
            rotate(x + w, y),
        ],
        src_x,
        src_y,
        src_w,
        src_h,
        opacity,
        ignore_source_alpha,
        sw,
        sh,
    )
}

fn quad_vertices_from_points(
    points: [[f32; 2]; 4],
    src_x: f32,
    src_y: f32,
    src_w: f32,
    src_h: f32,
    opacity: f32,
    ignore_source_alpha: bool,
    sw: f32,
    sh: f32,
) -> [Vertex; 6] {
    let to_ndc = |[px, py]: [f32; 2]| [px / sw * 2.0 - 1.0, 1.0 - py / sh * 2.0];
    let [top_left, bottom_left, bottom_right, top_right] = points.map(to_ndc);
    let u0 = src_x.clamp(0.0, 1.0);
    let v0 = src_y.clamp(0.0, 1.0);
    let u1 = (src_x + src_w).clamp(0.0, 1.0);
    let v1 = (src_y + src_h).clamp(0.0, 1.0);
    let ignore_source_alpha = if ignore_source_alpha { 1.0 } else { 0.0 };
    [
        Vertex {
            position: top_left,
            texcoord: [u0, v0],
            opacity,
            ignore_source_alpha,
        },
        Vertex {
            position: bottom_left,
            texcoord: [u0, v1],
            opacity,
            ignore_source_alpha,
        },
        Vertex {
            position: bottom_right,
            texcoord: [u1, v1],
            opacity,
            ignore_source_alpha,
        },
        Vertex {
            position: top_left,
            texcoord: [u0, v0],
            opacity,
            ignore_source_alpha,
        },
        Vertex {
            position: bottom_right,
            texcoord: [u1, v1],
            opacity,
            ignore_source_alpha,
        },
        Vertex {
            position: top_right,
            texcoord: [u1, v0],
            opacity,
            ignore_source_alpha,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_backing_rect_excludes_letterbox_bars() {
        // 16:10 MacBook Retina fullscreen (3024x1964) showing 4:3 (1280x960)
        let (x, y, w, h) =
            compute_layer_backing_rect(PresentationScale::Fit, 3024, 1964, 1280.0, 960.0);
        assert_eq!(y, 0);
        assert_eq!(h, 1964);
        assert!(x >= 200 && x <= 205, "unexpected pillarbox x={x}");
        assert!(w >= 2618 && w <= 2622, "unexpected viewport w={w}");
        assert!(w < 3024, "drawable should exclude black pillarboxes");
    }

    #[test]
    fn layer_backing_rect_stretch_fills_surface() {
        let rect = compute_layer_backing_rect(PresentationScale::Stretch, 3024, 1964, 1280.0, 960.0);
        assert_eq!(rect, (0, 0, 3024, 1964));
    }

    #[test]
    fn layer_backing_rect_center_clamps_to_surface() {
        let rect = compute_layer_backing_rect(PresentationScale::Center, 800, 600, 1280.0, 960.0);
        assert_eq!(rect, (0, 0, 800, 600));
    }

    #[test]
    fn native_blend_pipeline_selection_matches_bgi() {
        assert_eq!(native_pipeline_kind(128, 1.0, true), NativePipelineKind::Replace);
        assert_eq!(native_pipeline_kind(128, 1.0, false), NativePipelineKind::Alpha);
        assert_eq!(native_pipeline_kind(1, 0.5, true), NativePipelineKind::Alpha);
        assert_eq!(native_pipeline_kind(2, 1.0, true), NativePipelineKind::Additive);
        assert_eq!(native_pipeline_kind(3, 1.0, true), NativePipelineKind::Subtractive);
        assert_eq!(
            native_pipeline_kind(0xf0, 0.5, false),
            NativePipelineKind::ConstantInterpolation
        );
    }

    #[test]
    fn backing_text_scale_quantizes_and_caps() {
        assert_eq!(backing_text_scale(1.0, 1.0), 1.0);
        assert_eq!(backing_text_scale(2.0, 2.0), 2.0);
        assert_eq!(backing_text_scale(3.0, 3.0), 2.0);
        assert_eq!(backing_text_scale(1.5, 1.5), 1.5);
    }

    #[test]
    fn metal_gpu_pipelines_crossfade_yuv_and_filter_smoke() {
        let device = MTLCreateSystemDefaultDevice().expect("Metal device available on macOS");
        let queue = device.newCommandQueue().expect("Metal command queue");
        let library = compile_shader_library(&device).expect("compile MSL library");
        let pipelines = build_pipelines(&device, &library).expect("build Metal pipelines");

        // 1. Test sprite crossfade (mode = -2, format = 0, level = 128): avg(100, 200) = 150
        let tex_a = create_texture(
            &device,
            4,
            4,
            MTLPixelFormat::RGBA8Unorm,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
        )
        .unwrap();
        let tex_b = create_texture(
            &device,
            4,
            4,
            MTLPixelFormat::RGBA8Unorm,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
        )
        .unwrap();
        let tex_out = create_texture(
            &device,
            4,
            4,
            MTLPixelFormat::RGBA8Unorm,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
        )
        .unwrap();
        upload_texture_bytes(&tex_a, 4, 4, &[100, 50, 0, 255].repeat(16), 16);
        upload_texture_bytes(&tex_b, 4, 4, &[200, 150, 100, 255].repeat(16), 16);

        let uniform = FilterUniform {
            viewport: [0.0; 4],
            color: [0, 0, 0, 0],
            settings: [-2, 128, 0, 1],
        };
        let cmd = queue.commandBuffer().unwrap();
        encode_screen_filter_pass(
            &cmd,
            &pipelines.crossfade_rgba,
            &tex_a,
            &tex_b,
            &tex_out,
            &uniform,
        )
        .unwrap();
        cmd.commit();
        cmd.waitUntilCompleted();

        let mut out_bytes = [0u8; 4 * 4 * 4];
        unsafe {
            let region = MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: MTLSize {
                    width: 4,
                    height: 4,
                    depth: 1,
                },
            };
            tex_out.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new_unchecked(out_bytes.as_mut_ptr().cast()),
                16,
                region,
                0,
            );
        }
        assert_eq!(&out_bytes[0..4], &[150, 100, 50, 255]);

        // 2. Test BT.601 YUV420 -> RGBA8Unorm conversion: Y=235, Cb=128, Cr=128 -> pure white
        let y_tex = create_texture(
            &device,
            4,
            4,
            MTLPixelFormat::R8Uint,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
        )
        .unwrap();
        let cb_tex = create_texture(
            &device,
            2,
            2,
            MTLPixelFormat::R8Uint,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
        )
        .unwrap();
        let cr_tex = create_texture(
            &device,
            2,
            2,
            MTLPixelFormat::R8Uint,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
        )
        .unwrap();
        upload_texture_bytes(&y_tex, 4, 4, &[235u8; 16], 4);
        upload_texture_bytes(&cb_tex, 2, 2, &[128u8; 4], 2);
        upload_texture_bytes(&cr_tex, 2, 2, &[128u8; 4], 2);

        let cmd2 = queue.commandBuffer().unwrap();
        let pass_desc =
            make_render_pass_descriptor(&tex_out, MTLLoadAction::Clear, ClearColor::BLACK);
        let encoder = cmd2.renderCommandEncoderWithDescriptor(&pass_desc).unwrap();
        encoder.setRenderPipelineState(&pipelines.movie_yuv);
        unsafe {
            encoder.setFragmentTexture_atIndex(Some(&*y_tex), 0);
            encoder.setFragmentTexture_atIndex(Some(&*cb_tex), 1);
            encoder.setFragmentTexture_atIndex(Some(&*cr_tex), 2);
            encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
        }
        encoder.endEncoding();
        cmd2.commit();
        cmd2.waitUntilCompleted();

        unsafe {
            let region = MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: MTLSize {
                    width: 4,
                    height: 4,
                    depth: 1,
                },
            };
            tex_out.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new_unchecked(out_bytes.as_mut_ptr().cast()),
                16,
                region,
                0,
            );
        }
        assert_eq!(&out_bytes[0..4], &[255, 255, 255, 255]);

        // 3. Test screen_filter (mode = 0 tint/fade: level = 128 toward black on BGRA8Unorm)
        let bgra_src = create_texture(
            &device,
            4,
            4,
            MTLPixelFormat::BGRA8Unorm,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
        )
        .unwrap();
        let bgra_dst = create_texture(
            &device,
            4,
            4,
            MTLPixelFormat::BGRA8Unorm,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
        )
        .unwrap();
        // BGRA byte order: B=200, G=100, R=50, A=255
        upload_texture_bytes(&bgra_src, 4, 4, &[200, 100, 50, 255].repeat(16), 16);
        let filter_uniform = FilterUniform {
            viewport: [0.0, 0.0, 4.0, 4.0],
            color: [0, 0, 0, 0],
            settings: [0, 128, 0, 0],
        };
        let cmd3 = queue.commandBuffer().unwrap();
        encode_screen_filter_pass(
            &cmd3,
            &pipelines.screen_filter_bgra,
            &bgra_src,
            &bgra_src,
            &bgra_dst,
            &filter_uniform,
        )
        .unwrap();
        cmd3.commit();
        cmd3.waitUntilCompleted();
        unsafe {
            let region = MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: MTLSize {
                    width: 4,
                    height: 4,
                    depth: 1,
                },
            };
            bgra_dst.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new_unchecked(out_bytes.as_mut_ptr().cast()),
                16,
                region,
                0,
            );
        }
        // Halved toward black: B=100, G=50, R=25, A=255
        assert_eq!(&out_bytes[0..4], &[100, 50, 25, 255]);
    }

    #[test]
    fn buffer_pool_reuses_completed_slots_and_never_overwrites_inflight() {
        let device = MTLCreateSystemDefaultDevice().expect("Metal device available");
        let tracker = SubmissionTracker::new();
        let mut pool = BufferPool::new(4, "test");

        // Four in-flight allocations fill the 4-slot pool without overwriting earlier slots.
        let s0 = pool.acquire(&device, 128, &tracker).unwrap();
        pool.mark_used(s0, 1);
        let s1 = pool.acquire(&device, 128, &tracker).unwrap();
        pool.mark_used(s1, 2);
        let s2 = pool.acquire(&device, 128, &tracker).unwrap();
        pool.mark_used(s2, 3);
        let s3 = pool.acquire(&device, 128, &tracker).unwrap();
        pool.mark_used(s3, 4);
        assert_eq!((s0, s1, s2, s3), (0, 1, 2, 3));

        // Once submission #2 completes, slots 0 and 1 are safe to reuse.
        tracker.sync.completed_submission.store(2, Ordering::Release);
        let reuse = pool.acquire(&device, 128, &tracker).unwrap();
        assert!(reuse == 0 || reuse == 1);
        pool.mark_used(reuse, 5);
        let reuse2 = pool.acquire(&device, 8192, &tracker).unwrap();
        assert!(reuse2 == 0 || reuse2 == 1);
        assert_ne!(reuse, reuse2);
        assert!(pool.slots[reuse2].capacity >= 8192);
    }

    #[test]
    fn gpu_completion_fault_is_surfaced_by_check_gpu() {
        let tracker = SubmissionTracker::new();
        assert!(tracker.check_gpu().is_ok());
        {
            let mut fault = tracker.sync.gpu_fault.lock().unwrap();
            *fault = Some("simulated Metal GPU fault".to_string());
        }
        let err = tracker.check_gpu().unwrap_err().to_string();
        assert!(err.contains("simulated Metal GPU fault"));
    }

    #[test]
    fn consecutive_movie_yuv420_blit_and_convert_wraparound() {
        let device = MTLCreateSystemDefaultDevice().expect("Metal device available");
        let queue = device.newCommandQueue().expect("Metal command queue");
        let library = compile_shader_library(&device).expect("compile MSL library");
        let pipelines = build_pipelines(&device, &library).expect("build pipelines");

        let mut tracker = SubmissionTracker::new();
        let mut pool = BufferPool::new(4, "movie-wrap");
        // Width 6 exercises non-4-aligned chroma width (3) with align_up(w, 4) stride!
        let (width, height) = (6u32, 4u32);
        let y_tex = create_texture(
            &device,
            width,
            height,
            MTLPixelFormat::R8Uint,
            MTLStorageMode::Private,
            MTLTextureUsage::ShaderRead,
        )
        .unwrap();
        let cb_tex = create_texture(
            &device,
            width / 2,
            height / 2,
            MTLPixelFormat::R8Uint,
            MTLStorageMode::Private,
            MTLTextureUsage::ShaderRead,
        )
        .unwrap();
        let cr_tex = create_texture(
            &device,
            width / 2,
            height / 2,
            MTLPixelFormat::R8Uint,
            MTLStorageMode::Private,
            MTLTextureUsage::ShaderRead,
        )
        .unwrap();
        let out_tex = create_texture(
            &device,
            width,
            height,
            MTLPixelFormat::RGBA8Unorm,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
        )
        .unwrap();

        let sizes = [(width, height), (width / 2, height / 2), (width / 2, height / 2)];
        // 20 frames wrap a 4-slot pool 5 times back-to-back without waiting per frame.
        // Limited-range BT.601 inputs -> expected output RGB check on the final frame.
        let expected_y = [16u8, 40, 80, 120, 180, 235];
        let mut last_y = 16u8;
        for frame in 0..20 {
            let y_val = expected_y[frame % expected_y.len()];
            last_y = y_val;
            let y_plane = vec![y_val; (width * height) as usize];
            let cb_plane = vec![128u8; ((width / 2) * (height / 2)) as usize];
            let cr_plane = vec![128u8; ((width / 2) * (height / 2)) as usize];
            let planes = [y_plane.as_slice(), cb_plane.as_slice(), cr_plane.as_slice()];

            let mut layout = [(0usize, 0usize); 3];
            let mut total = 0usize;
            for (i, (w, h)) in sizes.into_iter().enumerate() {
                total = align_up(total, 16);
                let row_bytes = align_up(w as usize, 4);
                layout[i] = (total, row_bytes);
                total += row_bytes * h as usize;
            }
            let slot = pool.acquire(&device, total, &tracker).unwrap();
            for (i, (w, h)) in sizes.into_iter().enumerate() {
                let (base, row_bytes) = layout[i];
                for row in 0..h as usize {
                    let s = row * w as usize;
                    pool.write(slot, base + row * row_bytes, &planes[i][s..s + w as usize]);
                }
            }

            let cmd = queue.commandBuffer().unwrap();
            let blit = cmd.blitCommandEncoder().unwrap();
            let buf = pool.buffer(slot);
            let plane_texs = [&y_tex, &cb_tex, &cr_tex];
            for (i, (w, h)) in sizes.into_iter().enumerate() {
                let (offset, row_bytes) = layout[i];
                unsafe {
                    blit.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                        buf,
                        offset,
                        row_bytes,
                        row_bytes * h as usize,
                        MTLSize {
                            width: w as usize,
                            height: h as usize,
                            depth: 1,
                        },
                        plane_texs[i],
                        0,
                        0,
                        MTLOrigin { x: 0, y: 0, z: 0 },
                    );
                }
            }
            blit.endEncoding();

            let pass_desc =
                make_render_pass_descriptor(&out_tex, MTLLoadAction::Clear, ClearColor::BLACK);
            let enc = cmd.renderCommandEncoderWithDescriptor(&pass_desc).unwrap();
            enc.setRenderPipelineState(&pipelines.movie_yuv);
            unsafe {
                enc.setFragmentTexture_atIndex(Some(&*y_tex), 0);
                enc.setFragmentTexture_atIndex(Some(&*cb_tex), 1);
                enc.setFragmentTexture_atIndex(Some(&*cr_tex), 2);
                enc.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
            }
            enc.endEncoding();
            let sub_id = tracker.commit(&cmd, "test-yuv-wrap");
            pool.mark_used(slot, sub_id);
        }

        // Synchronize on GPU after the burst to verify completion callback & pixels.
        let fence = queue.commandBuffer().unwrap();
        let final_id = tracker.commit(&fence, "fence");
        fence.waitUntilCompleted();
        let deadline = Instant::now();
        while tracker.completed() < final_id && deadline.elapsed() < Duration::from_secs(2) {
            std::thread::yield_now();
        }
        assert!(tracker.completed() >= final_id);
        tracker.check_gpu().unwrap();

        let mut out_bytes = vec![0u8; (width * height * 4) as usize];
        unsafe {
            out_tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new_unchecked(out_bytes.as_mut_ptr().cast()),
                width as usize * 4,
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width: width as usize,
                        height: height as usize,
                        depth: 1,
                    },
                },
                0,
            );
        }
        let c = i32::from(last_y).saturating_sub(16);
        let expected_rgb = (((298 * c + 128) >> 8).clamp(0, 255)) as u8;
        assert_eq!(&out_bytes[0..4], &[expected_rgb, expected_rgb, expected_rgb, 255]);
    }

    #[test]
    fn consecutive_inflight_rgba_blit_updates_preserve_order() {
        let device = MTLCreateSystemDefaultDevice().expect("Metal device available");
        let queue = device.newCommandQueue().expect("Metal command queue");
        let mut tracker = SubmissionTracker::new();
        let mut pool = BufferPool::new(4, "rgba-wrap");

        let (width, height) = (8u32, 8u32);
        let tex = create_texture(
            &device,
            width,
            height,
            MTLPixelFormat::RGBA8Unorm,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
        )
        .unwrap();

        for i in 1u8..=16 {
            let rgba = [i * 10, i * 11, i * 12, 255].repeat((width * height) as usize);
            let slot = pool.acquire(&device, rgba.len(), &tracker).unwrap();
            pool.write(slot, 0, &rgba);
            let cmd = queue.commandBuffer().unwrap();
            let blit = cmd.blitCommandEncoder().unwrap();
            unsafe {
                blit.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                    pool.buffer(slot),
                    0,
                    width as usize * 4,
                    rgba.len(),
                    MTLSize {
                        width: width as usize,
                        height: height as usize,
                        depth: 1,
                    },
                    &*tex,
                    0,
                    0,
                    MTLOrigin { x: 0, y: 0, z: 0 },
                );
            }
            blit.endEncoding();
            let sub_id = tracker.commit(&cmd, "rgba-wrap");
            pool.mark_used(slot, sub_id);
        }

        let fence = queue.commandBuffer().unwrap();
        let final_id = tracker.commit(&fence, "fence");
        fence.waitUntilCompleted();
        let deadline = Instant::now();
        while tracker.completed() < final_id && deadline.elapsed() < Duration::from_secs(2) {
            std::thread::yield_now();
        }
        assert!(tracker.completed() >= final_id);
        tracker.check_gpu().unwrap();

        let mut out_bytes = vec![0u8; (width * height * 4) as usize];
        unsafe {
            tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new_unchecked(out_bytes.as_mut_ptr().cast()),
                width as usize * 4,
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width: width as usize,
                        height: height as usize,
                        depth: 1,
                    },
                },
                0,
            );
        }
        assert_eq!(&out_bytes[0..4], &[160, 176, 192, 255]);
    }

    #[test]
    fn scissor_rect_clamps_to_target_and_zeroes_overflow() {
        assert_eq!(clamp_scissor_rect((10, 20, 100, 80), (1280, 960)), (10, 20, 100, 80));
        assert_eq!(clamp_scissor_rect((1200, 900, 200, 200), (1280, 960)), (1200, 900, 80, 60));
        assert_eq!(clamp_scissor_rect((1400, 1000, 50, 50), (1280, 960)), (1280, 960, 0, 0));
    }

    #[test]
    fn vertex_pool_wraparound_and_quad_vertices_preserve_ndc_and_uv() {
        let Some(device) = MTLCreateSystemDefaultDevice() else {
            return;
        };
        let mut pool = BufferPool::new(8, "vertex-test");
        let tracker = SubmissionTracker::new();
        let verts = quad_vertices(0.0, 0.0, 640.0, 480.0, 0.0, 0.0, 0.5, 0.5, 0.75, false, 0.0, 1280.0, 960.0);
        assert_eq!(verts.len(), 6);
        assert!((verts[0].position[0] + 1.0).abs() < 1e-5);
        assert!((verts[0].position[1] - 1.0).abs() < 1e-5);
        assert!((verts[0].opacity - 0.75).abs() < 1e-5);
        assert!((verts[2].texcoord[0] - 0.5).abs() < 1e-5);
        assert!((verts[2].texcoord[1] - 0.5).abs() < 1e-5);

        let byte_len = std::mem::size_of_val(&verts);
        let mut seen_indices = BTreeSet::new();
        for sub_id in 1..=16u64 {
            if sub_id > 3 {
                tracker.sync.completed_submission.store(sub_id - 3, Ordering::Release);
            }
            let slot = pool
                .acquire(&*device, byte_len, &tracker)
                .expect("acquire vertex slot");
            seen_indices.insert(slot);
            pool.mark_used(slot, sub_id);
        }
        assert!(seen_indices.len() <= 4);
        assert!(pool.slots.len() <= 8);
    }
}
