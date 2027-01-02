use crate::render::{FontFallback, FontProvider, TextureId};
use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use crate::core::{EthornellError, Result};
use crate::image::DecodedImage;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphCacheKey {
    font_ptr: usize,
    glyph_id: u16,
    scale_x: u32,
    scale_y: u32,
    sub_x: u8,
    sub_y: u8,
}

struct CachedGlyph {
    min_x: i32,
    min_y: i32,
    width: u32,
    height: u32,
    coverage: Vec<u8>,
}

/// Bounded per-renderer cache of rasterized glyph coverage bitmaps so
/// character-by-character dialogue reveal and multi-slot UI menus do not
/// re-evaluate vector glyph outlines for already-seen characters every frame.
#[derive(Default)]
pub(crate) struct GlyphBitmapCache {
    entries: HashMap<GlyphCacheKey, CachedGlyph>,
}

impl GlyphBitmapCache {
    const MAX_ENTRIES: usize = 2048;

    fn get_or_rasterize(
        &mut self,
        font: &FontArc,
        glyph_id: ab_glyph::GlyphId,
        scale: PxScale,
        sub_x: u8,
        sub_y: u8,
    ) -> &CachedGlyph {
        let key = GlyphCacheKey {
            font_ptr: font.font_data().as_ptr() as usize,
            glyph_id: glyph_id.0,
            scale_x: scale.x.to_bits(),
            scale_y: scale.y.to_bits(),
            sub_x,
            sub_y,
        };
        if !self.entries.contains_key(&key) {
            if self.entries.len() >= Self::MAX_ENTRIES {
                self.entries.clear();
            }
            let glyph = glyph_id.with_scale_and_position(
                scale,
                ab_glyph::point(f32::from(sub_x) * 0.25, f32::from(sub_y) * 0.25),
            );
            let cached = if let Some(outlined) = font.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                let bw = bounds.width().ceil().max(0.0) as u32;
                let bh = bounds.height().ceil().max(0.0) as u32;
                let mut coverage = vec![0u8; bw as usize * bh as usize];
                outlined.draw(|gx, gy, cov| {
                    if gx < bw && gy < bh {
                        coverage[gy as usize * bw as usize + gx as usize] =
                            (cov.clamp(0.0, 1.0) * 255.0).round() as u8;
                    }
                });
                CachedGlyph {
                    min_x: bounds.min.x as i32,
                    min_y: bounds.min.y as i32,
                    width: bw,
                    height: bh,
                    coverage,
                }
            } else {
                CachedGlyph {
                    min_x: 0,
                    min_y: 0,
                    width: 0,
                    height: 0,
                    coverage: Vec::new(),
                }
            };
            self.entries.insert(key, cached);
        }
        &self.entries[&key]
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextStyleSpan {
    pub start_char: usize,
    pub end_char: usize,
    pub packed_rgb: Option<u32>,
    pub bold: bool,
    pub italic: bool,
}

/// A glow under drawn text: the target's text style mode 2 (`sub_434E30`).
/// The glyphs move `radius_x`, `radius_y` pixels right and down onto a halo
/// in `rgb` whose alpha is their coverage summed over a box of twice the
/// radius (capped at opaque), blended at `concentration / 256`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextGlow {
    pub radius_x: u32,
    pub radius_y: u32,
    pub rgb: [u8; 3],
    pub concentration: u32,
}

impl TextGlow {
    pub(crate) fn at_raster_scale(mut self, scale: f32) -> Self {
        if scale != 1.0 {
            self.radius_x = (self.radius_x as f32 * scale).round() as u32;
            self.radius_y = (self.radius_y as f32 * scale).round() as u32;
        }
        self
    }
}

pub(crate) fn text_raster_scale(hidpi_text: bool, scale_x: f32, scale_y: f32) -> f32 {
    if hidpi_text {
        // Round up to eighths to reuse rasterizations while resizing. Bound
        // cached text textures to about four times their original pixel area.
        (scale_x.max(scale_y).clamp(1.0, 2.0) * 8.0).ceil() / 8.0
    } else {
        1.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RenderCommand {
    Clear {
        color: [f32; 4],
    },
    DrawTexture {
        texture: TextureId,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        /// Normalized texture coordinates in 0..=1, already divided by image size.
        src_x: f32,
        src_y: f32,
        src_width: f32,
        src_height: f32,
        opacity: f32,
        /// Ignore sampled texture alpha. Native bitmap format 1 is XRGB; its
        /// fourth byte is not source coverage, while object transparency is
        /// still supplied separately through `opacity`.
        ignore_source_alpha: bool,
        /// Native CDspObj blend selector. Common recovered modes are routed
        /// to dedicated pipelines; unknown values retain ordinary alpha.
        blend_mode: i32,
        rotation_degrees: f32,
        /// Optional affine destination footprint in virtual/game coordinates,
        /// ordered TL, BL, BR, TR. Native mode 5 supplies this directly from
        /// the inverse of sub_416750 rather than rotating a raster bbox.
        destination_quad: Option<[[f32; 2]; 4]>,
        /// Texture interpolation selector. Native mode 5 recovers this from
        /// CDspObjSprite+0x280 (0 nearest, nonzero bilinear).
        linear_sampling: bool,
        clip: Option<[f32; 4]>,
        z: i32,
    },
    DrawText {
        /// A system family selected by the game, or the session default.
        font_family: Option<String>,
        text: String,
        x: f32,
        y: f32,
        color: [f32; 4],
        size: f32,
        /// Distance between the tops of consecutive lines, e.g. a window's
        /// font height plus its Graph91:89 spacing; `None` for the font's own
        /// line height.
        line_height: Option<f32>,
        styles: Vec<TextStyleSpan>,
        glow: Option<TextGlow>,
        clip: Option<[f32; 4]>,
        z: i32,
    },
}

#[derive(Debug, Clone)]
pub struct TextureHandle {
    pub id: TextureId,
    pub width: u32,
    pub height: u32,
}

/// How the game frame fills the surface in full screen (sub_45F110 /
/// sub_45EE30 by the effective Sys81:61 mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentationScale {
    /// Mode 0: uniform scale, centred (letterbox).
    Fit,
    /// Mode 1: each axis scaled to the surface.
    Stretch,
    /// Mode 2: 1:1, centred.
    Center,
}

pub(crate) fn presentation_viewport(
    mode: PresentationScale,
    surface_width: f32,
    surface_height: f32,
    virtual_width: f32,
    virtual_height: f32,
) -> (f32, f32, f32, f32) {
    match mode {
        PresentationScale::Fit => {
            let (scale, offset_x, offset_y) =
                viewport_transform(surface_width, surface_height, virtual_width, virtual_height);
            (scale, scale, offset_x, offset_y)
        }
        PresentationScale::Stretch => (
            (surface_width / virtual_width).max(0.01),
            (surface_height / virtual_height).max(0.01),
            0.0,
            0.0,
        ),
        PresentationScale::Center => (
            1.0,
            1.0,
            ((surface_width - virtual_width) * 0.5).floor(),
            ((surface_height - virtual_height) * 0.5).floor(),
        ),
    }
}

pub(crate) fn viewport_to_virtual_point(
    x: f32,
    y: f32,
    (scale_x, scale_y, offset_x, offset_y): (f32, f32, f32, f32),
    virtual_width: f32,
    virtual_height: f32,
) -> Option<(f32, f32)> {
    let virtual_x = (x - offset_x) / scale_x;
    let virtual_y = (y - offset_y) / scale_y;
    ((0.0..=virtual_width).contains(&virtual_x) && (0.0..=virtual_height).contains(&virtual_y))
        .then_some((virtual_x, virtual_y))
}

/// A clip rectangle in game coordinates as a surface scissor, cut to the
/// game frame: nothing is drawn into the letterbox bars.
#[cfg(test)]
pub(crate) fn game_clip_to_scissor(
    clip: [f32; 4],
    surface_width: f32,
    surface_height: f32,
    virtual_width: f32,
    virtual_height: f32,
) -> Option<(u32, u32, u32, u32)> {
    let viewport = presentation_viewport(
        PresentationScale::Fit,
        surface_width,
        surface_height,
        virtual_width,
        virtual_height,
    );
    game_clip_to_scissor_in(
        clip,
        viewport,
        surface_width,
        surface_height,
        virtual_width,
        virtual_height,
    )
}

pub(crate) fn game_clip_to_scissor_in(
    clip: [f32; 4],
    (scale_x, scale_y, offset_x, offset_y): (f32, f32, f32, f32),
    surface_width: f32,
    surface_height: f32,
    virtual_width: f32,
    virtual_height: f32,
) -> Option<(u32, u32, u32, u32)> {
    let left = clip[0].max(0.0);
    let top = clip[1].max(0.0);
    let right = (clip[0] + clip[2]).min(virtual_width);
    let bottom = (clip[1] + clip[3]).min(virtual_height);
    if right <= left || bottom <= top {
        return None;
    }
    let x0 = (offset_x + left * scale_x)
        .floor()
        .max(0.0)
        .min(surface_width) as u32;
    let y0 = (offset_y + top * scale_y)
        .floor()
        .max(0.0)
        .min(surface_height) as u32;
    let x1 = (offset_x + right * scale_x)
        .ceil()
        .max(0.0)
        .min(surface_width) as u32;
    let y1 = (offset_y + bottom * scale_y)
        .ceil()
        .max(0.0)
        .min(surface_height) as u32;
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1 - x0, y1 - y0))
}

pub(crate) fn viewport_transform(
    surface_width: f32,
    surface_height: f32,
    virtual_width: f32,
    virtual_height: f32,
) -> (f32, f32, f32) {
    let scale = (surface_width / virtual_width)
        .min(surface_height / virtual_height)
        .max(0.01);
    let offset_x = (surface_width - virtual_width * scale) * 0.5;
    let offset_y = (surface_height - virtual_height * scale) * 0.5;
    (scale, offset_x, offset_y)
}

#[cfg(test)]
pub(crate) fn surface_to_virtual_point(
    x: f32,
    y: f32,
    surface_width: f32,
    surface_height: f32,
    virtual_width: f32,
    virtual_height: f32,
) -> Option<(f32, f32)> {
    let (scale, offset_x, offset_y) =
        viewport_transform(surface_width, surface_height, virtual_width, virtual_height);
    let virtual_x = (x - offset_x) / scale;
    let virtual_y = (y - offset_y) / scale;
    if (0.0..=virtual_width).contains(&virtual_x) && (0.0..=virtual_height).contains(&virtual_y) {
        Some((virtual_x, virtual_y))
    } else {
        None
    }
}

/// Loads the text font: the file named by `ETHORNELL_FONT` when it is set
/// and usable, else the first usable system font of the candidate list.
/// Games ask for fonts such as MS Gothic by name, which other systems lack;
/// a port can point this at a substitute with the same metrics.
pub fn load_system_cjk_font() -> Result<FontArc> {
    load_text_font(std::env::var_os("ETHORNELL_FONT"))
}

/// Loads the text font from `requested` (the value of `ETHORNELL_FONT`) when
/// it names a usable font file, else the first usable system font.
pub fn load_text_font(requested: Option<std::ffi::OsString>) -> Result<FontArc> {
    if let Some(path) = requested {
        let path = std::path::PathBuf::from(path);
        match std::fs::read(&path)
            .map_err(|err| err.to_string())
            .and_then(|bytes| FontArc::try_from_vec(bytes).map_err(|err| err.to_string()))
        {
            Ok(font) => {
                tracing::info!(path = %path.display(), "loaded text font from ETHORNELL_FONT");
                return Ok(font);
            }
            Err(err) => tracing::warn!(
                path = %path.display(),
                %err,
                "ETHORNELL_FONT is unusable; using a system font"
            ),
        }
    }
    FontProvider::load_system_cjk_font()
}

#[cfg(test)]
pub(crate) fn rasterize_text(
    font: &FontArc,
    fallback: &FontFallback,
    text: &str,
    px_height: f32,
    line_pitch: Option<f32>,
    color: [f32; 4],
    styles: &[TextStyleSpan],
) -> DecodedImage {
    rasterize_text_with_cache(font, fallback, text, px_height, line_pitch, color, styles, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn rasterize_text_with_cache(
    font: &FontArc,
    fallback: &FontFallback,
    text: &str,
    px_height: f32,
    line_pitch: Option<f32>,
    color: [f32; 4],
    styles: &[TextStyleSpan],
    mut glyph_cache: Option<&mut GlyphBitmapCache>,
) -> DecodedImage {
    let lines: Vec<&str> = text.split('\n').collect();
    let cell_metrics = font.as_scaled(PxScale::from(px_height.max(1.0)));
    let line_height = (cell_metrics.ascent() - cell_metrics.descent() + cell_metrics.line_gap())
        .ceil()
        .max(px_height.ceil()) as u32;
    let line_pitch = line_pitch
        .filter(|pitch| pitch.is_finite() && *pitch > 0.0)
        .unwrap_or(line_height as f32);
    let widths: Vec<u32> = lines
        .iter()
        .map(|line| measure_line(font, fallback, line, px_height))
        .collect();
    let style_overhang = styles
        .iter()
        .any(|style| style.bold || style.italic)
        .then_some((px_height * 0.25).ceil() as u32 + 1)
        .unwrap_or_default();
    let width = widths
        .iter()
        .copied()
        .max()
        .unwrap_or(1)
        .saturating_add(style_overhang)
        .max(1);
    let height = ((lines.len().max(1) - 1) as f32 * line_pitch).ceil() as u32 + line_height;
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    let dst_px = rgba.as_chunks_mut::<4>().0;
    let dst_w = width as usize;
    let dst_h = height as usize;
    let base_rgba = [
        (color[0].clamp(0.0, 1.0) * 255.0) as u8,
        (color[1].clamp(0.0, 1.0) * 255.0) as u8,
        (color[2].clamp(0.0, 1.0) * 255.0) as u8,
        (color[3].clamp(0.0, 1.0) * 255.0) as u8,
    ];

    let mut char_index = 0usize;
    for (line_index, line) in lines.iter().enumerate() {
        let baseline_y =
            (line_index as f32 * line_pitch).round() + FontProvider::cell_ascent(font, px_height);
        let qy = (baseline_y * 4.0).round() as i32;
        let origin_y = qy.div_euclid(4);
        let sub_y = qy.rem_euclid(4) as u8;
        let mut cursor_x = 0.0f32;
        for ch in line.chars() {
            let style = if styles.is_empty() {
                None
            } else {
                text_style_at(styles, char_index)
            };
            let rgba_color = style
                .and_then(|style| style.packed_rgb)
                .map(|packed| {
                    [
                        ((packed >> 16) & 0xff) as u8,
                        ((packed >> 8) & 0xff) as u8,
                        (packed & 0xff) as u8,
                        base_rgba[3],
                    ]
                })
                .unwrap_or(base_rgba);
            let resolved = fallback.resolve(font, ch);
            let Some(id) = resolved.id else {
                char_index += 1;
                continue;
            };
            let scale = resolved.scale(px_height);
            let qx = (cursor_x * 4.0).round() as i32;
            let origin_x = qx.div_euclid(4);
            let sub_x = qx.rem_euclid(4) as u8;
            let advance = resolved.advance(px_height);
            if let Some(cache) = glyph_cache.as_deref_mut() {
                let cached =
                    cache.get_or_rasterize(&resolved.font, id, scale, sub_x, sub_y);
                let bw = cached.width as usize;
                let bh = cached.height as usize;
                if bw > 0 && bh > 0 {
                    let gx0 = origin_x + cached.min_x;
                    let gy0 = origin_y + cached.min_y;
                    let is_italic = style.is_some_and(|s| s.italic);
                    let is_bold = style.is_some_and(|s| s.bold);
                    if !is_italic && !is_bold {
                        let y_start = (-gy0).max(0) as usize;
                        let y_end = (dst_h as i32 - gy0).clamp(0, bh as i32) as usize;
                        let x_start = (-gx0).max(0) as usize;
                        let x_end = (dst_w as i32 - gx0).clamp(0, bw as i32) as usize;
                        if x_start < x_end && y_start < y_end {
                            let color_a = rgba_color[3];
                            for gy in y_start..y_end {
                                let src_row = &cached.coverage[gy * bw + x_start..gy * bw + x_end];
                                let dst_row_start =
                                    (gy0 + gy as i32) as usize * dst_w + (gx0 + x_start as i32) as usize;
                                let dst_row = &mut dst_px[dst_row_start..dst_row_start + (x_end - x_start)];
                                if color_a == 255 {
                                    for (&cov, dst) in src_row.iter().zip(dst_row.iter_mut()) {
                                        if cov != 0 && cov >= dst[3] {
                                            *dst = [rgba_color[0], rgba_color[1], rgba_color[2], cov];
                                        }
                                    }
                                } else {
                                    let ca = u32::from(color_a);
                                    for (&cov, dst) in src_row.iter().zip(dst_row.iter_mut()) {
                                        if cov == 0 {
                                            continue;
                                        }
                                        let prod = u32::from(cov) * ca + 127;
                                        let alpha = ((prod + 1 + (prod >> 8)) >> 8) as u8;
                                        if alpha >= dst[3] {
                                            *dst = [rgba_color[0], rgba_color[1], rgba_color[2], alpha];
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        let bold_width = usize::from(is_bold);
                        let ca = u32::from(rgba_color[3]);
                        for gy in 0..bh {
                            let py = gy0 + gy as i32;
                            if py < 0 || py >= dst_h as i32 {
                                continue;
                            }
                            let italic_dx = if is_italic {
                                ((bh as f32 - gy as f32).max(0.0) * 0.20).round() as i32
                            } else {
                                0
                            };
                            let src_row = &cached.coverage[gy * bw..(gy + 1) * bw];
                            let dst_row = &mut dst_px[py as usize * dst_w..(py as usize + 1) * dst_w];
                            for (gx, &cov) in src_row.iter().enumerate() {
                                if cov == 0 {
                                    continue;
                                }
                                let alpha = if rgba_color[3] == 255 {
                                    cov
                                } else {
                                    let prod = u32::from(cov) * ca + 127;
                                    ((prod + 1 + (prod >> 8)) >> 8) as u8
                                };
                                let base_px = gx0 + gx as i32 + italic_dx;
                                for bold_dx in 0..=bold_width {
                                    let px = base_px + bold_dx as i32;
                                    if px < 0 || px >= dst_w as i32 {
                                        continue;
                                    }
                                    let dst = &mut dst_row[px as usize];
                                    if alpha >= dst[3] {
                                        *dst = [rgba_color[0], rgba_color[1], rgba_color[2], alpha];
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                let glyph = id.with_scale_and_position(scale, ab_glyph::point(cursor_x, baseline_y));
                if let Some(outlined) = resolved.font.outline_glyph(glyph) {
                    let bounds = outlined.px_bounds();
                    outlined.draw(|gx, gy, coverage| {
                        let italic_dx = style
                            .filter(|style| style.italic)
                            .map(|_| ((bounds.height() - gy as f32).max(0.0) * 0.20).round() as i32)
                            .unwrap_or_default();
                        let px = bounds.min.x as i32 + gx as i32 + italic_dx;
                        let py = bounds.min.y as i32 + gy as i32;
                        let bold_width = usize::from(style.is_some_and(|style| style.bold));
                        for bold_dx in 0..=bold_width {
                            let px = px + bold_dx as i32;
                            if px < 0 || py < 0 || px >= width as i32 || py >= height as i32 {
                                continue;
                            }
                            let dst = &mut dst_px[py as usize * dst_w + px as usize];
                            let alpha = (coverage * rgba_color[3] as f32).round() as u8;
                            if alpha >= dst[3] {
                                *dst = [rgba_color[0], rgba_color[1], rgba_color[2], alpha];
                            }
                        }
                    });
                }
            }
            cursor_x += advance;
            char_index += 1;
        }
        char_index += usize::from(line_index + 1 < lines.len());
    }

    DecodedImage {
        width,
        height,
        rgba,
    }
}

/// Puts rasterized text (straight alpha) on its glow; see [`TextGlow`]. Like
/// the target's per-glyph records, the halo at (x, y) sums the text's
/// coverage over x - 2 * radius_x ..= x and y - 2 * radius_y ..= y, and the
/// text lands at (radius_x, radius_y).
pub(crate) fn apply_text_glow(text: &DecodedImage, glow: TextGlow) -> DecodedImage {
    let (text_width, text_height) = (text.width as usize, text.height as usize);
    let (rx, ry) = (glow.radius_x as usize, glow.radius_y as usize);
    let (width, height) = (text_width + 2 * rx, text_height + 2 * ry);
    // Summed-area table of the text's alpha, one extra row and column.
    let stride = text_width + 1;
    let mut table = vec![0u32; stride * (text_height + 1)];
    let src_px = text.rgba.as_chunks::<4>().0;
    for y in 0..text_height {
        let mut row = 0u32;
        let src_row = &src_px[y * text_width..(y + 1) * text_width];
        let (prev_part, curr_part) = table.split_at_mut((y + 1) * stride);
        let prev_sat = &prev_part[y * stride + 1..(y + 1) * stride];
        let curr_sat = &mut curr_part[1..stride];
        for ((px, &above), dst) in src_row.iter().zip(prev_sat).zip(curr_sat) {
            row += u32::from(px[3]);
            *dst = above + row;
        }
    }
    let concentration = glow.concentration.min(256);
    let mut rgba = vec![0u8; width * height * 4];
    let dst_px = rgba.as_chunks_mut::<4>().0;
    let [gr, gg, gb] = glow.rgb;
    for y in 0..height {
        let y0 = y.saturating_sub(2 * ry).min(text_height);
        let y1 = (y + 1).min(text_height);
        let row0 = &table[y0 * stride..(y0 + 1) * stride];
        let row1 = &table[y1 * stride..(y1 + 1) * stride];
        let dst_row = &mut dst_px[y * width..(y + 1) * width];
        for (x, dst) in dst_row.iter_mut().enumerate() {
            let x0 = x.saturating_sub(2 * rx).min(text_width);
            let x1 = (x + 1).min(text_width);
            let sum = row1[x1] + row0[x0] - row0[x1] - row1[x0];
            if sum == 0 {
                *dst = [gr, gg, gb, 0];
                continue;
            }
            let halo_alpha = ((sum.min(255) * concentration) >> 8) as u8;
            *dst = [gr, gg, gb, halo_alpha];
        }
    }
    for y in 0..text_height {
        let src_row = &src_px[y * text_width..(y + 1) * text_width];
        let dst_row = &mut dst_px[(y + ry) * width + rx..(y + ry) * width + rx + text_width];
        for (&source, dst) in src_row.iter().zip(dst_row.iter_mut()) {
            let source_alpha = u32::from(source[3]);
            if source_alpha == 0 {
                continue;
            }
            let dst_alpha = u32::from(dst[3]);
            if source_alpha == 255 || dst_alpha == 0 {
                *dst = source;
                continue;
            }
            let prod = dst_alpha * (255 - source_alpha);
            // Exact integer division by 255 for all 0..=65025 without udiv.
            let below_alpha = (prod + 1 + (prod >> 8)) >> 8;
            let alpha = source_alpha + below_alpha;
            dst[0] = ((u32::from(source[0]) * source_alpha + u32::from(dst[0]) * below_alpha)
                / alpha) as u8;
            dst[1] = ((u32::from(source[1]) * source_alpha + u32::from(dst[1]) * below_alpha)
                / alpha) as u8;
            dst[2] = ((u32::from(source[2]) * source_alpha + u32::from(dst[2]) * below_alpha)
                / alpha) as u8;
            dst[3] = alpha as u8;
        }
    }
    DecodedImage {
        width: width as u32,
        height: height as u32,
        rgba,
    }
}

fn text_style_at(styles: &[TextStyleSpan], char_index: usize) -> Option<TextStyleSpan> {
    styles
        .iter()
        .copied()
        .find(|style| style.start_char <= char_index && char_index < style.end_char)
}

fn measure_line(font: &FontArc, fallback: &FontFallback, text: &str, px_height: f32) -> u32 {
    text.chars()
        .map(|ch| fallback.resolve(font, ch).advance(px_height))
        .sum::<f32>()
        .ceil()
        .max(1.0) as u32
}

#[cfg(test)]
mod font_size_tests {
    use super::*;

    #[test]
    fn text_raster_scale_follows_the_viewport_when_enabled() {
        assert_eq!(text_raster_scale(false, 2.0, 2.0), 1.0);
        assert_eq!(text_raster_scale(true, 0.8, 0.8), 1.0);
        assert_eq!(text_raster_scale(true, 1.4, 1.4), 1.5);
        assert_eq!(text_raster_scale(true, 1.5, 1.75), 1.75);
        assert_eq!(text_raster_scale(true, 3.0, 3.0), 2.0);
    }

    #[test]
    #[ignore = "requires ETHORNELL_FONT_TEST_SOURCE pointing to a runtime CJK font"]
    fn full_width_text_keeps_script_size_and_line_pitch() {
        let path = std::env::var_os("ETHORNELL_FONT_TEST_SOURCE").expect("runtime CJK font path");
        let font = FontProvider::load_file(path, 0).unwrap();
        FontProvider::require_coverage(&font, "日鬱語").unwrap();
        let image = rasterize_text(&font, &FontFallback::default(), "日鬱語", 24.0, None, [1.0; 4], &[]);
        // Full-width advances remain 24 logical pixels even with a face whose
        // hhea ascender/descender box is substantially taller than its em.
        assert!((72..=73).contains(&image.width), "width={}", image.width);
        assert!(image.height >= 24);
        for ch in "日鬱語".chars() {
            let glyph = font.glyph_id(ch).with_scale_and_position(
                FontProvider::pixel_em_scale(&font, 24.0),
                ab_glyph::point(0.0, FontProvider::cell_ascent(&font, 24.0)),
            );
            let bounds = font.outline_glyph(glyph).unwrap().px_bounds();
            assert!(
                bounds.min.y >= 0.0 && bounds.max.y <= 24.0,
                "clipped {ch}: {bounds:?}"
            );
        }
        for cell in 0..3 {
            let ink_rows = (0..image.height)
                .filter(|&y| {
                    (cell * 24..(cell + 1) * 24)
                        .any(|x| image.rgba[((y * image.width + x) * 4 + 3) as usize] > 32)
                })
                .count();
            assert!(ink_rows >= 18, "cell {cell}: only {ink_rows} ink rows");
        }
        let multiline = rasterize_text(&font, &FontFallback::default(), "日\n月", 24.0, Some(32.0), [1.0; 4], &[]);
        assert_eq!(multiline.height, image.height + 32);
    }
}

pub(crate) const SYSTEM_CJK_FONT_CANDIDATES: &[&str] = &[
    "/system/fonts/NotoSansCJK-Regular.ttc",
    "/system/fonts/NotoSerifCJK-Regular.ttc",
    "/system/fonts/NotoSansJP-Regular.otf",
    "/system/fonts/NotoSansSC-Regular.otf",
    "/system/fonts/DroidSansFallback.ttf",
    "/System/Library/Fonts/ヒラギノ角ゴシック W4.ttc",
    "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
    "/System/Library/Fonts/Core/HiraginoKakuGothic.ttc",
    "/System/Library/Fonts/AppleSDGothicNeo.ttc",
    "/System/Library/Fonts/Hiragino Sans GB.ttc",
    "/System/Library/Fonts/STHeiti Medium.ttc",
    "/System/Library/Fonts/Supplemental/AppleGothic.ttf",
    "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    "/Library/Fonts/Arial Unicode.ttf",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/droid/DroidSansFallback.ttf",
    "/usr/share/fonts/droid/DroidSansFallback.ttf",
    "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
    "/usr/share/fonts/wenquanyi/wqy-zenhei/wqy-zenhei.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
    "C:/Windows/Fonts/msgothic.ttc",
    "C:/Windows/Fonts/msyh.ttc",
];

pub(crate) fn validate_rgba(image: &DecodedImage) -> Result<()> {
    if image.width == 0 || image.height == 0 {
        return Err(EthornellError::Parse("zero-sized texture".into()));
    }
    let expected_len = (image.width as usize)
        .checked_mul(image.height as usize)
        .and_then(|pixels| pixels.checked_mul(4));
    if expected_len != Some(image.rgba.len()) {
        return Err(EthornellError::Parse("texture RGBA size mismatch".into()));
    }
    Ok(())
}
