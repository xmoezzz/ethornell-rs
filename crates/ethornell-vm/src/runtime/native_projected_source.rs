//! Sprite source caches: 42AA60/42AB80/42AED0 and 4293A0 -> 418720.
use super::*;
use std::borrow::Cow;

#[derive(Debug, Clone)]
pub(crate) struct ProjectionMipCache {
    bindings: Vec<(i32, u64, Vec<DecodedImage>)>,
    materialized: bool,
}
pub(super) struct ProjectedSource {
    pub image: Option<DecodedImage>,
    pub level: u32,
    pub anchor_shift: i32,
    pub deformed: bool,
}

/// 419220 averages byte lanes independently, truncating each successive level.
fn half_region(source: &DecodedImage, x: usize, y: usize, width: usize, height: usize) -> DecodedImage {
    let mut out = crate::runtime::native_map_filter::blank(width.div_ceil(2) as u32, height.div_ceil(2) as u32);
    if out.width == 0 || out.height == 0 {
        return out;
    }
    let source_pixels = source.rgba.as_chunks::<4>().0;
    let stride = source.width as usize;
    let out_w = out.width as usize;
    let out_h = out.height as usize;
    let run_rows = |band_y0: usize, band_dst: &mut [[u8; 4]]| {
        for (local_y, dest) in band_dst.chunks_exact_mut(out_w).enumerate() {
            let row_y = band_y0 + local_y;
            let top_start = (y + row_y * 2) * stride + x;
            let bot_start = (y + (row_y * 2 + 1).min(height - 1)) * stride + x;
            let top = &source_pixels[top_start..top_start + width];
            let bottom = &source_pixels[bot_start..bot_start + width];
            for (pixel, (a, b)) in dest.iter_mut().zip(top.chunks(2).zip(bottom.chunks(2))) {
                // Repeating an odd edge preserves the native average.
                let right = a.len() - 1;
                for lane in 0..4 {
                    let total = u16::from(a[0][lane])
                        + u16::from(a[right][lane])
                        + u16::from(b[0][lane])
                        + u16::from(b[right][lane]);
                    pixel[lane] = (total >> 2) as u8;
                }
            }
        }
    };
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
                .min(8)
        }
    };
    let dst_px = out.rgba.as_chunks_mut::<4>().0;
    if max_workers <= 1 || out_h < 32 || out_w * out_h < 32_768 {
        run_rows(0, dst_px);
    } else {
        let rows_per_chunk = out_h.div_ceil(max_workers);
        let chunk_pixels = rows_per_chunk * out_w;
        let jobs: std::sync::Mutex<Vec<(usize, &mut [[u8; 4]])>> = std::sync::Mutex::new(
            dst_px
                .chunks_mut(chunk_pixels)
                .enumerate()
                .map(|(idx, chunk)| (idx * rows_per_chunk, chunk))
                .rev()
                .collect(),
        );
        let run_worker = || loop {
            let job = {
                let mut guard = jobs.lock().unwrap_or_else(|e| e.into_inner());
                guard.pop()
            };
            let Some((band_y0, chunk)) = job else { break };
            run_rows(band_y0, chunk);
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
    out
}

fn half(source: &DecodedImage) -> DecodedImage {
    half_region(source, 0, 0, source.width as usize, source.height as usize)
}

fn pyramid(source: &DecodedImage, region: RuntimeClipRect) -> Vec<DecodedImage> {
    let x = region.x as usize;
    let y = region.y as usize;
    let width = (region.width as usize).min((source.width as usize).saturating_sub(x));
    let height = (region.height as usize).min((source.height as usize).saturating_sub(y));
    let mut levels = Vec::new();
    if width >= 2 && height >= 2 {
        levels.push(half_region(source, x, y, width, height));
    }
    while levels.len() < 4 && let Some(level) = levels.last()
        && level.width >= 2 && level.height >= 2
    {
        levels.push(half(level));
    }
    levels
}
fn selected_level(scale: u32) -> u32 {
    // The original loops forever for zero scale; only four levels can exist.
    if scale == 0 {
        return 4;
    }
    let mut level = 0;
    let mut threshold = 32768;
    while scale <= threshold && level < 4 {
        level += 1;
        threshold >>= 1;
    }
    level
}
pub(super) fn perspective_ratio(z: i32, focal: u32) -> u32 {
    if z == 0 || focal == 0 {
        return 65536;
    }
    if z < 0 {
        (((u64::from(focal) << 16) + u64::from(z.unsigned_abs())) / u64::from(focal)) as u32
    } else {
        ((u64::from(focal) << 32) / ((u64::from(focal) << 16) + z as u64)) as u32
    }
}
fn row_deform(
    source: &DecodedImage,
    wavelength: u32,
    phase: u32,
    amplitude: i32,
) -> Option<DecodedImage> {
    if wavelength == 0 {
        return None;
    }
    let width = source.width.wrapping_add(
        (source
            .width
            .wrapping_mul(amplitude.wrapping_add(65536) as u32)
            .wrapping_shr(16)
            .wrapping_sub(source.width)
            .wrapping_add(1))
            & !1,
    );
    if width == 0 || u64::from(width) * u64::from(source.height) > 16 * 1024 * 1024 {
        return None;
    }
    let mut out = crate::runtime::native_map_filter::blank(width, source.height);
    let start = source.width.wrapping_sub(width).wrapping_shl(15) as i32;
    for y in 0..source.height {
        let angle =
            f64::from(y.wrapping_add(phase)) * std::f64::consts::TAU / f64::from(wavelength);
        let displacement =
            (angle.sin() * f64::from((amplitude as u32).wrapping_mul(source.width))).trunc();
        // x87 FISTP's out-of-range result is the integer-indefinite value.
        let displacement = if displacement < i32::MIN as f64 || displacement > i32::MAX as f64 {
            i32::MIN
        } else {
            displacement as i32
        };
        let offset = start.wrapping_add(displacement >> 1);
        let mut logical = offset >> 16;
        let weight = 16 - ((offset as u32 >> 12) & 15) as i32;
        let mut cursor = 0u32;
        // 418720 advances the source pointer only for an in-bounds logical
        // index. A positive starting offset still reads the first source byte.
        let mut read = |index: i32| -> [u8; 4] {
            if (index as u32) >= source.width || cursor >= source.width {
                return [0; 4];
            }
            let i = ((y * source.width + cursor) * 4) as usize;
            cursor += 1;
            source.rgba[i..i + 4].try_into().unwrap()
        };
        let mut previous = read(logical);
        for x in 0..width {
            logical = logical.wrapping_add(1);
            let next = read(logical);
            let i = ((y * width + x) * 4) as usize;
            for c in 0..4 {
                out.rgba[i + c] = (i32::from(next[c])
                    + ((i32::from(previous[c]) - i32::from(next[c])) * weight >> 4))
                    .clamp(0, 255) as u8;
            }
            previous = next;
        }
    }
    Some(out)
}
impl RuntimeTraceApi {
    pub(super) fn projected_bindings_current(&self, object: i32) -> bool {
        self.native_projection_mips
            .get(&object)
            .is_none_or(|cache| {
                cache.bindings.iter().all(|(id, generation, _)| {
                    self.graph_resources
                        .get(id)
                        .is_some_and(|r| r.generation == *generation)
                })
            })
    }
    pub(super) fn prepare_projected_source(
        &mut self,
        object: i32,
        primary: i32,
        secondary: i32,
        transition: i32,
        scale: u32,
        allow_geometry_only: bool,
    ) -> Option<ProjectedSource> {
        if !self.projected_bindings_current(object) {
            return None;
        }
        let format = self.bitmap_formats.get(&primary).copied().unwrap_or(2);
        if !matches!(format, 1 | 2) {
            return None;
        }
        let bitmaps = [primary, secondary];
        let ids = if secondary == -1 { &bitmaps[..1] } else { &bitmaps[..] };
        let (packed, amplitude) = self
            .graph_object_properties.get(&object)
            .and_then(|properties| properties.properties.get(&0x60))
            .copied().unwrap_or((0, 0));
        let needs_deformation = (packed as u32 >> 16) != 0 && amplitude != 0;
        let dimensions = |id| {
            if let Some((_, rect)) = self.resource_image_region(id) {
                Some((rect.width as u32, rect.height as u32))
            } else {
                self.graph_bitmap_image(id).map(|image| (image.width, image.height))
            }
        };
        let primary_size = dimensions(primary)?;
        if secondary != -1
            && (self.bitmap_formats.get(&secondary).copied().unwrap_or(2) != format
                || primary_size != dimensions(secondary)?)
        {
            return None;
        }
        // The pyramid belongs to the bitmaps it was built from. A Graph90:5C
        // that changes the primary reprojects once with the old bitmap (from
        // the common-state setters) before the new one is recorded; the new
        // binding replaces that pyramid instead of failing against it.
        if self
            .native_projection_mips
            .get(&object)
            .is_some_and(|cache| cache.bindings.iter().map(|b| b.0).ne(ids.iter().copied()))
        {
            self.native_projection_mips.remove(&object);
        }
        // Vita: a character sprite or CG pays 1/3 extra RAM and CPU time for a
        // mip pyramid plus CPU affine resampling that Vita's SGX543 GPU can draw
        // directly with hardware linear filtering. Defer the pyramid for all
        // non-deformed geometry-only sprites (including dual-bitmap crossfades)
        // until CPU pixels or deformation are actually requested.
        let lazy_ok = cfg!(target_os = "vita") && allow_geometry_only && !needs_deformation;
        if !lazy_ok
            && self
                .native_projection_mips
                .get(&object)
                .is_some_and(|cache| !cache.materialized)
        {
            self.native_projection_mips.remove(&object);
        }
        if !self.native_projection_mips.contains_key(&object) {
            let bindings = ids
                .iter()
                .map(|&id| {
                    let generation = self.graph_resources.get(&id)?.generation;
                    if lazy_ok {
                        return Some((id, generation, Vec::new()));
                    }
                    let levels = if let Some((key, rect)) =
                        self.resource_image_region(id).map(|(k, r)| (k.to_string(), r))
                    {
                        self.ensure_graph_image_materialized(&key);
                        pyramid(self.graph_images.get(&key)?, rect)
                    } else {
                        let image = self.graph_bitmap_image(id)?;
                        pyramid(&image, RuntimeClipRect {
                            x: 0.0, y: 0.0, width: image.width as f32, height: image.height as f32,
                        })
                    };
                    Some((id, generation, levels))
                })
                .collect::<Option<Vec<_>>>()?;
            self.native_projection_mips
                .insert(object, ProjectionMipCache { bindings, materialized: !lazy_ok });
        }
        let cache = &self.native_projection_mips[&object];
        let level = selected_level(scale).min(cache.bindings[0].2.len() as u32);
        // Mode 5 reads the original GPU texture at level zero. Build its
        // native mip snapshot even on the first bind, without copying level zero.
        if allow_geometry_only && level == 0 && !needs_deformation {
            return Some(ProjectedSource { image: None, level, anchor_shift: 0, deformed: false });
        }
        let at_level = |i: usize| {
            if level == 0 {
                self.graph_bitmap_pixels(ids[i])
            } else {
                Some(Cow::Borrowed(&cache.bindings[i].2[(level - 1) as usize]))
            }
        };
        let primary_pixels = at_level(0)?;
        let mut image = if secondary != -1 {
            let secondary_pixels = at_level(1)?;
            crate::runtime::bitmap_blend::crossfade_cache(&primary_pixels, &secondary_pixels, format, transition)?
        } else {
            primary_pixels.into_owned()
        };
        if format == 1 {
            for p in image.rgba.as_chunks_mut::<4>().0 {
                p[3] = 255;
            }
        }
        let wavelength = (packed as u32) >> 16;
        let deformed = needs_deformation;
        let mut anchor_shift = 0;
        if deformed {
            let original_width = image.width;
            image = row_deform(
                &image,
                wavelength >> level,
                (packed as u32 & 65535) >> level,
                amplitude,
            )?;
            anchor_shift =
                (image.width.wrapping_sub(original_width).wrapping_shl(15) & 0xffff0000) as i32;
        }
        Some(ProjectedSource {
            image: Some(image),
            level,
            anchor_shift,
            deformed,
        })
    }
    pub(super) fn invalidate_projected_mips(&mut self, object: i32, rect: [i32; 4]) {
        let Some(mut cache) = self.native_projection_mips.remove(&object) else {
            return;
        };
        if !cache.materialized {
            self.native_projection_mips.insert(object, cache);
            return;
        }
        for (id, generation, levels) in &mut cache.bindings {
            if self
                .graph_resources
                .get(id)
                .is_none_or(|r| r.generation != *generation)
            {
                continue;
            }
            let Some(mut source) = self.graph_bitmap_pixels(*id) else {
                continue;
            };
            let [mut left, mut top, width, height] = rect;
            let mut right = left.wrapping_add(width).wrapping_sub(1);
            let mut bottom = top.wrapping_add(height).wrapping_sub(1);
            for image in levels {
                if right.wrapping_sub(left) <= 0 {
                    if left < 1 {
                        right = right.wrapping_add(1);
                    } else {
                        left = left.wrapping_sub(1);
                    }
                }
                if bottom.wrapping_sub(top) <= 0 {
                    if top < 1 {
                        bottom = bottom.wrapping_add(1);
                    } else {
                        top = top.wrapping_sub(1);
                    }
                }
                left = (left & !1) >> 1;
                top = (top & !1) >> 1;
                right = (right | 1) >> 1;
                bottom = (bottom | 1) >> 1;
                let fresh = half(&source);
                for y in top.max(0)..=bottom.min(image.height as i32 - 1) {
                    for x in left.max(0)..=right.min(image.width as i32 - 1) {
                        let i = ((y as u32 * image.width + x as u32) * 4) as usize;
                        image.rgba[i..i + 4].copy_from_slice(&fresh.rgba[i..i + 4]);
                    }
                }
                source = Cow::Borrowed(image);
            }
        }
        self.native_projection_mips.insert(object, cache);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_only_moves_skip_pixels_but_keep_eager_mips_and_mode6_source() {
        let manager = ResourceManager::open_game(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut api = RuntimeTraceApi::new(manager);
        let red = DecodedImage { width: 8, height: 8, rgba: [100, 0, 0, 255].repeat(64) };
        let blue = DecodedImage { width: 8, height: 8, rgba: [0, 0, 100, 255].repeat(64) };
        api.store_runtime_bitmap(10, red.clone(), 2);
        let initial = api.prepare_projected_source(20, 10, -1, 0, 65536, true).unwrap();
        assert!(initial.image.is_none());
        assert!(!api.native_projection_mips[&20].bindings[0].2.is_empty());
        api.store_runtime_bitmap(11, blue.clone(), 2);
        let generation = api.graph_resources[&10].generation;
        api.composite_graph_bitmap(10, 11, 0, 0, 0x80, 0).unwrap();
        assert_eq!(api.graph_resources[&10].generation, generation);
        let moved = api.prepare_projected_source(20, 10, -1, 0, 65536, true).unwrap();
        assert!(moved.image.is_none());
        assert_eq!(moved.level, 0);
        // Mode 6 always needs CPU pixels, even with an existing level-0 cache.
        let perspective = api.prepare_projected_source(20, 10, -1, 0, 65536, false).unwrap();
        assert_eq!(perspective.image.unwrap(), blue);
        // Native mip snapshots retain the original pixels until explicit 5F.
        let reduced = api.prepare_projected_source(20, 10, -1, 0, 32768, true).unwrap();
        assert_eq!(reduced.level, 1);
        assert_eq!(reduced.image.unwrap().rgba, [100, 0, 0, 255].repeat(16));
        api.invalidate_projected_mips(20, [0, 0, 8, 8]);
        let refreshed = api.prepare_projected_source(20, 10, -1, 0, 32768, true).unwrap();
        assert_eq!(refreshed.image.unwrap().rgba, [0, 0, 100, 255].repeat(16));
        // Reused bitmap handles still invalidate the original binding.
        api.store_runtime_bitmap(10, red, 2);
        assert!(api.prepare_projected_source(20, 10, -1, 0, 65536, true).is_none());
    }
}
