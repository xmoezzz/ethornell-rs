//! CDspObjMap (423C50..4246C0) and CDspObjFilter (420D40..421100).
//! The map owns copied u16 data and a tile cache. Filters consume the display
//! chain prefix at their own sort position, rather than sampling a bitmap.
use super::*;
use crate::GraphApi;

#[derive(Debug, Clone, Default)]
pub(crate) struct NativeMap {
    grid: Option<[u32; 4]>,
    source: Option<([u32; 2], Vec<u16>)>,
    atlas: Option<(i32, u64)>,
    viewport: Option<[u32; 4]>,
    current: Vec<u16>,
    desired: Vec<u16>,
    cache: Option<DecodedImage>,
    dirty: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NativeFilter {
    mode: i32,
    color: i32,
    shift: i32,
    mask: Option<(i32, u64)>,
}
#[derive(PartialEq)]
pub(crate) struct FilterCacheSignature {
    size: (u32, u32),
    items: Vec<RuntimeGraphDrawItem>,
    revisions: Vec<(String, u64)>,
    filters: Vec<(i32, NativeFilter, i32, Option<(String, u64, Option<RuntimeClipRect>)>)>,
    effectors: Vec<crate::runtime::native_effector::EffectorCacheKey>,
}

/// The composited display prefix below the first destination-reading effect.
/// A fade animates only the filter's own parameter; the scene under it is
/// unchanged, so it need not be composited again on every frame.
pub(crate) struct FilterBaseFrame {
    size: (u32, u32),
    items: Vec<RuntimeGraphDrawItem>,
    revisions: Vec<u64>,
    frame: DecodedImage,
}

pub(super) fn blank(w: u32, h: u32) -> DecodedImage {
    DecodedImage {
        width: w,
        height: h,
        rgba: vec![0; w as usize * h as usize * 4],
    }
}

impl RuntimeTraceApi {
    pub(super) fn initialize_native_map(&mut self, object: i32, grid: [u32; 4]) {
        let [cols, rows, _, _] = grid;
        let len = (cols as usize + 1) * (rows as usize + 1);
        let map = self.native_maps.entry(object).or_default();
        map.grid = Some(grid);
        map.atlas = None;
        map.viewport = None;
        map.current = vec![u16::MAX; len];
        map.desired = vec![0; len];
        map.cache = None;
        map.dirty = false;
        self.graph_layers.remove(&object);
    }

    pub(super) fn configure_native_map(
        &mut self,
        id: u16,
        a: &[i32],
    ) -> crate::VmResult<()> {
        let err = |message: String| crate::VmError::Runtime(message);
        let object = a[0];
        // sub_47E210: priority, transparency, blend mode, bitmap checks
        // come before the map lookup.
        if id == 0x75 {
            target_checks::priority(a[6])?;
            target_checks::effect_level(a[5])?;
            target_checks::graph_effect_mode(self.native_abi.graph90, a[4])?;
            target_checks::bitmap(a[3])?;
        }
        if self.display_tree.kind(object) != Some(NativeDisplayKind::Map) {
            return Err(err("無効なマップハンドルが指定されました".into()));
        }
        let unfit = || err(format!("ビットマップ [ {} ] は指定されたマップオブジェクトに適合しません", a[3]));
        match id {
            0x75 => {
                let info = self.query_bitmap_info(a[3]).ok_or_else(unfit)?;
                let generation = self.graph_resources.get(&a[3]).ok_or_else(unfit)?.generation;
                let map = self.native_maps.entry(object).or_default();
                let Some([_, _, cw, ch]) = map.grid else {
                    return Err(unfit());
                };
                if info.width / cw == 0 || info.height / ch == 0 {
                    return Err(unfit());
                }
                // 409200 allocates a new private bitmap with the atlas format.
                let [cols, rows, _, _] = map.grid.unwrap();
                map.cache = Some(blank((cols + 1) * cw, (rows + 1) * ch));
                map.atlas = Some((a[3], generation));
                map.dirty = true;
                self.graph_object_properties
                    .entry(object)
                    .or_default()
                    .format_resource = Some(a[3]);
                self.graph90_set_common_state(
                    object,
                    Some((a[1], a[2])),
                    Some(a[4]),
                    Some(a[5]),
                    Some(a[6]),
                );
                self.set_graph_object_draw_enabled_raw(object, true);
            }
            0x76 => {
                let (cols, rows, cw, ch) = (a[1] as u32, a[2] as u32, a[3] as u32, a[4] as u32);
                if cw.wrapping_sub(1) > 255 || ch.wrapping_sub(1) > 255 {
                    return Err(err(format!("無効なチップサイズ [ {} , {} ] が指定されました", a[3], a[4])));
                }
                if cols == 0 || rows == 0 || cols > 1024 / cw || rows > 768 / ch {
                    return Err(err(format!("無効なビューサイズ [ {} , {} ] が指定されました", a[1], a[2])));
                }
                self.initialize_native_map(object, [cols, rows, cw, ch]);
            }
            0x77 | 0x79 => {
                let map = self.native_maps.entry(object).or_default();
                let invalid = || {
                    err(format!(
                        "無効なマップ表示座標が指定されました\n\nマップ座標 [ {} , {} ] , チップ座標 [ {} , {} ]",
                        a[1], a[2], a[3], a[4]
                    ))
                };
                let Some([cols, rows, cw, ch]) = map.grid else {
                    return Err(invalid());
                };
                let Some(([sw, sh], data)) = &map.source else {
                    return Err(invalid());
                };
                let [sx, sy, ox, oy] = [a[1] as u32, a[2] as u32, a[3] as u32, a[4] as u32];
                // 406EE0 requires the spare row and column to fit. Offsets
                // may reach the cell edge. Later 79 allows wrapped grids.
                let wrap = id == 0x79 && a[5] != 0;
                let valid = if id == 0x77 {
                    sx < sw.saturating_sub(cols) && sy < sh.saturating_sub(rows)
                        && ox <= cw && oy <= ch
                } else {
                    sx < *sw && sy < *sh && ox < cw && oy < ch
                };
                if !valid {
                    return Err(invalid());
                }
                // Wrap is consulted only when the source cell changes. Changing
                // it alone preserves the old cached secondary grid (4240A0).
                if map.viewport.is_none_or(|v| v[0] != sx || v[1] != sy) {
                    if !wrap {
                        map.desired.fill(u16::MAX);
                    }
                    for y in 0..=rows {
                        let mut yy = sy + y;
                        if yy >= *sh {
                            if !wrap {
                                break;
                            }
                            yy %= *sh;
                        }
                        for x in 0..=cols {
                            let mut xx = sx + x;
                            if xx >= *sw {
                                if !wrap {
                                    break;
                                }
                                xx %= *sw;
                            }
                            map.desired[(y * (cols + 1) + x) as usize] =
                                data[(yy * sw + xx) as usize];
                        }
                    }
                    map.dirty = true;
                }
                map.viewport = Some([sx, sy, ox, oy]);
            }
            0x7a => {
                let map = self.native_maps.entry(object).or_default();
                if map.grid.is_none() {
                    return Err(err("指定されたオブジェクトは初期化が完了していません".into()));
                }
                // 424278..424288 advances ESI twice on a match. The
                // native overread past the allocation is defined as zero here.
                let mut cursor = 0;
                for current in &mut map.current {
                    if i32::from(*current) == a[1] {
                        *current = !map.desired.get(cursor).copied().unwrap_or(0);
                        cursor += 1;
                    }
                    cursor += 1;
                }
                map.dirty = true;
            }
            _ => unreachable!(),
        }
        self.refresh_native_map(object);
        Ok(())
    }
    pub(super) fn upload_native_map(
        &mut self,
        object: i32,
        width: u32,
        height: u32,
        tiles: &[u16],
    ) -> bool {
        if self.display_tree.kind(object) != Some(NativeDisplayKind::Map)
            || width == 0
            || height == 0
            || width
                .checked_mul(height)
                .is_none_or(|n| n as usize != tiles.len())
        {
            return false;
        }
        let map = self.native_maps.entry(object).or_default();
        if self.native_abi.graph90 == crate::NativeAbiProfile::WaveMaster
            && map.grid.is_none_or(|[cols, rows, _, _]| width <= cols || height <= rows)
        {
            return false;
        }
        map.source = Some(([width, height], tiles.to_vec()));
        map.viewport = None;
        for (current, desired) in map.current.iter_mut().zip(&map.desired) {
            *current = !*desired;
        }
        self.graph_layers.remove(&object);
        true
    }
    pub(super) fn refresh_native_map(&mut self, object: i32) {
        let Some(mut map) = self.native_maps.remove(&object) else {
            return;
        };
        let result = (|| {
            let [cols, rows, cw, ch] = map.grid?;
            let [_, _, ox, oy] = map.viewport?;
            let (atlas, generation) = map.atlas?;
            let current = self
                .graph_resources
                .get(&atlas)
                .is_some_and(|r| r.generation == generation);
            if map.dirty {
                if current {
                    let atlas_image = self.graph_bitmap_image(atlas)?;
                    let across = atlas_image.width / cw;
                    let count = across * (atlas_image.height / ch);
                    let cache = map.cache.as_mut()?;
                    for y in 0..=rows {
                        for x in 0..=cols {
                            let index = (y * (cols + 1) + x) as usize;
                            if map.current[index] == map.desired[index] {
                                continue;
                            }
                            let tile = u32::from(map.desired[index]);
                            for dy in 0..ch {
                                for dx in 0..cw {
                                    let out =
                                        (((y * ch + dy) * cache.width + x * cw + dx) * 4) as usize;
                                    if tile == 65535 || tile >= count {
                                        cache.rgba[out..out + 4].fill(0);
                                    } else {
                                        let source = ((((tile / across) * ch + dy)
                                            * atlas_image.width
                                            + (tile % across) * cw
                                            + dx)
                                            * 4)
                                            as usize;
                                        cache.rgba[out..out + 4]
                                            .copy_from_slice(&atlas_image.rgba[source..source + 4]);
                                    }
                                }
                            }
                            map.current[index] = map.desired[index];
                        }
                    }
                } else if let Some(cache) = map.cache.as_mut() {
                    cache.rgba.fill(0);
                }
                map.dirty = false;
            }
            let cache = map.cache.as_ref()?;
            let mut image = blank(cols * cw, rows * ch);
            for y in 0..image.height {
                let source = (((y + oy) * cache.width + ox) * 4) as usize;
                let dest = (y * image.width * 4) as usize;
                let bytes = (image.width * 4) as usize;
                image.rgba[dest..dest + bytes].copy_from_slice(&cache.rgba[source..source + bytes]);
            }
            let key = format!("runtime:map:{object}");
            self.store_graph_image(key.clone(), image);
            self.install_native_map_filter_layer(object, key, cols * cw, rows * ch);
            Some(())
        })();
        if result.is_none() {
            self.graph_layers.remove(&object);
        }
        self.native_maps.insert(object, map);
    }
    pub(super) fn install_native_map_filter_layer(
        &mut self,
        object: i32,
        key: String,
        w: u32,
        h: u32,
    ) {
        let (x, y, z) = self
            .graph_layers
            .get(&object)
            .map(|l| (l.x, l.y, l.z))
            .unwrap_or_else(|| {
                let p = self.graph_object_properties.get(&object);
                p.map_or((0., 0., 0), |p| {
                    (
                        p.native.position_x as f32,
                        p.native.position_y as f32,
                        p.native.priority as i32,
                    )
                })
            });
        self.graph_layers.insert(
            object,
            RuntimeGraphLayer {
                hit_id: object,
                owner_object: Some(object),
                key,
                target_surface: None,
                x,
                y,
                width: w as f32,
                height: h as f32,
                src_x: 0.,
                src_y: 0.,
                opacity: 1.,
                z,
                enabled: true,
                draw_enabled: true,
                transform_x: 0.,
                transform_y: 0.,
                transform_z: 0,
                scale_x: 1.,
                scale_y: 1.,
                rotation_degrees: 0.,
                clip: None,
            },
        );
    }
    pub(super) fn configure_native_filter(
        &mut self,
        id: u16,
        a: &[i32],
    ) -> crate::VmResult<()> {
        // sub_47DE90 / sub_47DF00: priority and transparency checks, then
        // sub_462AE0: unknown filter (255), mask missing (1), not grey-scale
        // (2), not screen-sized (3).
        let err = |message: String| crate::VmError::Runtime(message);
        let object = a[0];
        let (mode, color, mask, shift, alpha, priority) = if id == 0x65 {
            (0, a[1], -1, 0, a[2], a[3])
        } else {
            (a[1], a[2], a[3], a[4], a[5], a[6])
        };
        target_checks::priority(priority)?;
        target_checks::effect_level(alpha)?;
        if self.display_tree.kind(object) != Some(NativeDisplayKind::Filter) {
            return Err(err("無効なフィルターハンドルが指定されました".into()));
        }
        let (w, h) = snapshot::runtime_frame_size(self);
        let missing = || err(format!("無効なビットマップ番号 [ {mask} ] が指定されました"));
        let mask = if mask == -1 {
            None
        } else {
            let info = self.query_bitmap_info(mask).ok_or_else(missing)?;
            if info.format != 3 {
                return Err(err(format!("指定されたビットマップ [ {mask} ] はグレイスケールではありません")));
            }
            if info.width != w || info.height != h {
                return Err(err(format!("指定されたビットマップ [ {mask} ] はスクリーンサイズではありません")));
            }
            Some((mask, self.graph_resources.get(&mask).ok_or_else(missing)?.generation))
        };
        self.graph90_set_common_state(object, None, None, Some(alpha), Some(priority));
        self.native_filters.insert(
            object,
            NativeFilter {
                mode,
                color,
                shift,
                mask,
            },
        );
        let key = format!("runtime:filter:{object}");
        self.store_graph_image(key.clone(), blank(w, h));
        self.install_native_map_filter_layer(object, key, w, h);
        self.set_graph_object_draw_enabled_raw(object, true);
        self.refresh_native_filters();
        Ok(())
    }
    /// Rebuild each filter from precisely the prefix preceding it. Later
    /// filters see earlier filters' results, never their own previous raster.
    pub(super) fn refresh_native_filters(&mut self) {
        // Every frame and capture path refreshes filters before reading the
        // display list, so this is where a stale BackML composite lands.
        self.flush_native_backml();
        if self.native_filters.is_empty()
            && self.native_effector_rasters.is_empty()
            && self.native_landscapes.is_empty()
        {
            return;
        }
        let mut items = self.graph_output_draw_items();
        // Only the prefix up to the last visible destination-reading effect
        // contributes to any result. Registered but hidden filters need no
        // CPU frame, and ordinary sprites after the last filter are GPU work.
        let is_effect = |item: &RuntimeGraphDrawItem| {
            item.owner_object.is_some_and(|object| {
                self.native_filters.contains_key(&object)
                    || self.native_effector_rasters.contains_key(&object)
            }) || item.key.starts_with("runtime:landscape:")
        };
        let Some(last_effect) = items.iter().rposition(is_effect) else { return; };
        let first_effect = items.iter().position(is_effect).unwrap_or(last_effect);
        items.truncate(last_effect + 1);
        let (w, h) = snapshot::runtime_frame_size(self);
        // Feedback effectors (mode 4) and landscapes must keep ticking even with
        // unchanged inputs. Cache ordinary filters and pure effectors (modes 0..=3),
        // whose output is a pure function of this display prefix and their inputs.
        let cacheable = items.iter().all(|item| {
            !item.key.starts_with("runtime:landscape:")
                && !item.owner_object.is_some_and(|o| {
                    self.native_effector_rasters.contains_key(&o)
                        && self.effector_cache_key(o).is_none()
                })
        });
        let mut signature = cacheable.then(|| {
            let mut revisions = items.iter().map(|item| {
                (item.key.clone(), self.graph_image_revision(&item.key))
            }).collect::<Vec<_>>();
            let filters = items.iter().filter_map(|item| {
                let object = item.owner_object?;
                let state = self.native_filters.get(&object)?.clone();
                let parameter = self.graph_object_properties.get(&object)
                    .map_or(0, |p| p.transparency_parameter());
                let mask = state.mask.and_then(|(bitmap, _)| self.graph_resources.get(&bitmap))
                    .map(|resource| (resource.key.clone(), resource.generation, resource.source_rect));
                if let Some((key, _, _)) = &mask {
                    revisions.push((key.clone(), self.graph_image_revision(key)));
                }
                Some((object, state, parameter, mask))
            }).collect();
            let effectors = items.iter().filter_map(|item| {
                let object = item.owner_object?;
                if !self.native_effector_rasters.contains_key(&object) {
                    return None;
                }
                self.effector_cache_key(object)
            }).collect();
            FilterCacheSignature { size: (w, h), items: items.clone(), revisions, filters, effectors }
        });
        if signature.is_some() && self.native_filter_cache == signature {
            return;
        }
        self.native_filter_cache = None;
        let base_items = &items[..first_effect];
        let base_revisions = base_items
            .iter()
            .map(|item| self.graph_image_revision(&item.key))
            .collect::<Vec<_>>();
        let base_hits = self.native_filter_base.as_ref().is_some_and(|base| {
            base.size == (w, h) && base.items == base_items && base.revisions == base_revisions
        });
        if !base_hits {
            let mut base_frame = blank(w, h);
            for px in base_frame.rgba.as_chunks_mut::<4>().0 {
                px[3] = 255;
            }
            // Skip layers fully occluded by a later opaque full-frame layer.
            let start_idx = base_items
                .iter()
                .rposition(|item| {
                    item.ignore_source_alpha
                        && item.opacity >= 1.0
                        && item.blend_mode == 128
                        && item.rotation_degrees == 0.0
                        && item.destination_quad.is_none()
                        && item.clip.is_none()
                        && item.x <= 0.0
                        && item.y <= 0.0
                        && item.x + item.width >= w as f32
                        && item.y + item.height >= h as f32
                })
                .unwrap_or(0);
            for item in &base_items[start_idx..] {
                if let Some(image) = self.graph_images.get(&item.key) {
                    snapshot::composite_runtime_item(&mut base_frame, image, item);
                }
            }
            self.native_filter_base = Some(FilterBaseFrame {
                size: (w, h),
                items: base_items.to_vec(),
                revisions: base_revisions,
                frame: base_frame,
            });
        }
        let last = items.len() - 1;
        // When only a single effect sits at the end of the prefix, nothing
        // mutates `frame`, so borrow the cached base frame directly instead of
        // cloning the whole framebuffer every animation frame.
        let mut owned_frame = if first_effect < last {
            Some(self.native_filter_base.as_ref().unwrap().frame.clone())
        } else {
            None
        };
        let cached_base = if owned_frame.is_none() {
            self.native_filter_base.take()
        } else {
            None
        };
        for (index, item) in items.into_iter().enumerate().skip(first_effect) {
            if let Some(object) = item
                .owner_object
                .filter(|o| self.native_filters.contains_key(o))
            {
                let state = self.native_filters[&object].clone();
                let mut image = blank(item.src_width as u32, item.src_height as u32);
                let parameter = self
                    .graph_object_properties
                    .get(&object)
                    .map_or(0, |p| p.transparency_parameter());
                let mask = state.mask.and_then(|(bitmap, generation)| {
                    let resource = self
                        .graph_resources
                        .get(&bitmap)
                        .filter(|r| r.generation == generation)?;
                    // A fading filter reuses the same mask across refreshes.
                    if self.lazy_graph_images.contains_key(&resource.key) {
                        let key = resource.key.clone();
                        if !self.ensure_graph_image_materialized(&key) {
                            return None;
                        }
                    }
                    self.graph_bitmap_image_cow(bitmap)
                });
                let frame_ref = owned_frame
                    .as_ref()
                    .unwrap_or_else(|| &cached_base.as_ref().unwrap().frame);
                apply_filter_to_image(
                    frame_ref,
                    w,
                    h,
                    &item,
                    &state,
                    parameter,
                    mask.as_deref(),
                    &mut image,
                );
                if index != last {
                    if let Some(frame) = owned_frame.as_mut() {
                        snapshot::composite_runtime_item(frame, &image, &item);
                    }
                }
                self.store_graph_image(item.key.clone(), image);
            } else if let Some(object) = item
                .owner_object
                .filter(|o| self.native_effector_rasters.contains_key(o))
            {
                let frame_ref = owned_frame
                    .as_ref()
                    .unwrap_or_else(|| &cached_base.as_ref().unwrap().frame);
                if let Some(image) = self.render_native_effector(object, frame_ref) {
                    if index != last {
                        if let Some(frame) = owned_frame.as_mut() {
                            snapshot::composite_runtime_item(frame, &image, &item);
                        }
                    }
                    self.store_graph_image(item.key.clone(), image);
                }
            } else if item.key.starts_with("runtime:landscape:") {
                if let (Some(object), Some(depth)) = (
                    item.owner_object,
                    item.key
                        .rsplit(':')
                        .next()
                        .and_then(|s| s.parse::<u32>().ok()),
                ) {
                    let frame_ref = owned_frame
                        .as_ref()
                        .unwrap_or_else(|| &cached_base.as_ref().unwrap().frame);
                    if let Some(image) = self.render_native_landscape_stage(object, depth, frame_ref) {
                        if index != last {
                            if let Some(frame) = owned_frame.as_mut() {
                                snapshot::composite_runtime_item(frame, &image, &item);
                            }
                        }
                        self.store_graph_image(item.key.clone(), image);
                    }
                }
            } else {
                if index != last {
                    if let Some(frame) = owned_frame.as_mut() {
                        if let Some(image) = self.graph_images.get(&item.key) {
                            snapshot::composite_runtime_item(frame, image, &item);
                        }
                    }
                }
            }
        }
        if let Some(base) = cached_base {
            self.native_filter_base = Some(base);
        }
        if let Some(signature) = signature.as_mut() {
            // These include generated filter outputs. Record their revisions
            // after producing them so our own writes do not invalidate reuse.
            for (key, revision) in &mut signature.revisions {
                *revision = self.graph_image_revision(key);
            }
        }
        self.native_filter_cache = signature;
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_filter_to_image(
    frame: &DecodedImage,
    w: u32,
    h: u32,
    item: &RuntimeGraphDrawItem,
    state: &NativeFilter,
    parameter: i32,
    mask: Option<&DecodedImage>,
    image: &mut DecodedImage,
) {
    let iw = image.width as usize;
    let ih = image.height as usize;
    let fw = w as usize;
    let fh = h as usize;
    let ix = item.x as i64;
    let iy = item.y as i64;
    let x_lo = (-ix).clamp(0, iw as i64) as usize;
    let x_hi = ((fw as i64) - ix).clamp(x_lo as i64, iw as i64) as usize;
    let y_lo = (-iy).clamp(0, ih as i64) as usize;
    let y_hi = ((fh as i64) - iy).clamp(y_lo as i64, ih as i64) as usize;
    let span = x_hi - x_lo;
    if span == 0 || y_lo >= y_hi {
        return;
    }
    let dx0 = (ix + x_lo as i64) as usize;
    let frame_px = frame.rgba.as_chunks::<4>().0;
    let img_px = image.rgba.as_chunks_mut::<4>().0;
    for y in y_lo..y_hi {
        let dy = (iy + y as i64) as usize;
        let src_row = &frame_px[dy * fw + dx0..dy * fw + dx0 + span];
        let dst_row = &mut img_px[y * iw + x_lo..y * iw + x_hi];
        dst_row.copy_from_slice(src_row);
    }
    // A filter whose mask has gone away only copies the frame.
    if state.mask.is_some() && mask.is_none() {
        return;
    }
    let color = [
        ((state.color as u32 >> 16) & 255) as i32,
        ((state.color as u32 >> 8) & 255) as i32,
        (state.color as u32 & 255) as i32,
    ];
    let run_rows = |band_y0: usize, band_dst: &mut [[u8; 4]]| {
        let band_rows = band_dst.len() / iw;
        if let Some(mask_img) = mask {
            let shift = (state.shift as u32) & 31;
            let base_keep = 256i32.wrapping_sub(
                parameter.wrapping_mul(1i32.wrapping_shl(shift).wrapping_add(1)),
            );
            let mut keep_lut = [0i32; 256];
            for m in 0..256usize {
                keep_lut[m] = base_keep.wrapping_add((m as i32).wrapping_shl(shift));
            }
            let mask_px = mask_img.rgba.as_chunks::<4>().0;
            let mw = mask_img.width as usize;
            let mask_len = mask_px.len();
            let c0 = color[0] as u8;
            let c1 = color[1] as u8;
            let c2 = color[2] as u8;
            for local_y in 0..band_rows {
                let y = band_y0 + local_y;
                let dst_row = &mut band_dst[local_y * iw + x_lo..local_y * iw + x_hi];
                let mask_base = y * mw + x_lo;
                if mask_base + span <= mask_len {
                    let mask_row = &mask_px[mask_base..mask_base + span];
                    for (pixel, m) in dst_row.iter_mut().zip(mask_row.iter()) {
                        let keep = keep_lut[usize::from(m[0])];
                        if keep >= 256 {
                            continue;
                        }
                        if keep <= 0 {
                            pixel[0] = c0;
                            pixel[1] = c1;
                            pixel[2] = c2;
                        } else {
                            let kh = keep >> 1;
                            pixel[0] = (color[0] + ((i32::from(pixel[0]) - color[0]) * kh >> 7))
                                .clamp(0, 255) as u8;
                            pixel[1] = (color[1] + ((i32::from(pixel[1]) - color[1]) * kh >> 7))
                                .clamp(0, 255) as u8;
                            pixel[2] = (color[2] + ((i32::from(pixel[2]) - color[2]) * kh >> 7))
                                .clamp(0, 255) as u8;
                        }
                    }
                } else {
                    for (idx, pixel) in dst_row.iter_mut().enumerate() {
                        let mask_val = mask_px.get(mask_base + idx).map(|p| p[0]);
                        filter_pixel(
                            pixel,
                            state.mode,
                            state.color,
                            parameter,
                            state.shift,
                            mask_val,
                        );
                    }
                }
            }
        } else {
            match state.mode {
                0 | 1 | 3 => {
                    let mut lut = [[0u8; 256]; 3];
                    let p = parameter;
                    let p_half = p >> 1;
                    let is_black = color == [0, 0, 0];
                    for c in 0..3 {
                        for old in 0..256usize {
                            let old_i = old as i32;
                            let value = match state.mode {
                                0 => (old_i * (256 - p) + color[c] * p) >> 8,
                                1 => {
                                    if is_black {
                                        old_i - ((255 * p) >> 8)
                                    } else {
                                        old_i + ((color[c] * p) >> 8)
                                    }
                                }
                                3 => old_i + (((old_i ^ color[c]) - old_i) * p_half >> 7),
                                _ => unreachable!(),
                            };
                            lut[c][old] = value.clamp(0, 255) as u8;
                        }
                    }
                    for local_y in 0..band_rows {
                        let dst_row = &mut band_dst[local_y * iw + x_lo..local_y * iw + x_hi];
                        for pixel in dst_row {
                            pixel[0] = lut[0][usize::from(pixel[0])];
                            pixel[1] = lut[1][usize::from(pixel[1])];
                            pixel[2] = lut[2][usize::from(pixel[2])];
                        }
                    }
                }
                2 => {
                    let p_half = parameter >> 1;
                    for local_y in 0..band_rows {
                        let dst_row = &mut band_dst[local_y * iw + x_lo..local_y * iw + x_hi];
                        for pixel in dst_row {
                            let lum = 77 * i32::from(pixel[0])
                                + 150 * i32::from(pixel[1])
                                + 29 * i32::from(pixel[2]);
                            for c in 0..3 {
                                let old = i32::from(pixel[c]);
                                let value =
                                    old + (((lum * color[c] >> 16) - old) * p_half >> 7);
                                pixel[c] = value.clamp(0, 255) as u8;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    };

    let row_count = y_hi - y_lo;
    let total_pixels = row_count * span;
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
    let dst_band_all = &mut img_px[y_lo * iw..y_hi * iw];
    if max_workers <= 1 || row_count < 32 || total_pixels < 256 * 1024 {
        run_rows(y_lo, dst_band_all);
    } else {
        let rows_per_job = 32usize;
        let chunk_pixels = rows_per_job * iw;
        let jobs: std::sync::Mutex<Vec<(usize, &mut [[u8; 4]])>> = std::sync::Mutex::new(
            dst_band_all
                .chunks_mut(chunk_pixels)
                .enumerate()
                .map(|(idx, chunk)| (y_lo + idx * rows_per_job, chunk))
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
}
/// Scalar equivalents of 4116F0/4118E0/411A00/4111E0/410D80/411B50.
/// A mask overrides the filter mode and performs only a color blend.
#[inline]
fn filter_pixel(pixel: &mut [u8], mode: i32, color: i32, p: i32, shift: i32, mask: Option<u8>) {
    let color = [
        ((color as u32 >> 16) & 255) as i32,
        ((color as u32 >> 8) & 255) as i32,
        (color as u32 & 255) as i32,
    ];
    if let Some(mask) = mask {
        let shift = (shift as u32) & 31;
        let keep = 256i32
            .wrapping_sub(p.wrapping_mul(1i32.wrapping_shl(shift).wrapping_add(1)))
            .wrapping_add(i32::from(mask).wrapping_shl(shift));
        if keep >= 256 {
            return;
        }
        for c in 0..3 {
            pixel[c] = if keep <= 0 {
                color[c] as u8
            } else {
                (color[c] + ((i32::from(pixel[c]) - color[c]) * (keep >> 1) >> 7)).clamp(0, 255)
                    as u8
            };
        }
        return;
    }
    let luminance = 77 * i32::from(pixel[0]) + 150 * i32::from(pixel[1]) + 29 * i32::from(pixel[2]);
    for c in 0..3 {
        let old = i32::from(pixel[c]);
        let value = match mode {
            0 => (old * (256 - p) + color[c] * p) >> 8,
            1 => {
                if color == [0, 0, 0] {
                    old - ((255 * p) >> 8)
                } else {
                    old + ((color[c] * p) >> 8)
                }
            }
            2 => old + (((luminance * color[c] >> 16) - old) * (p >> 1) >> 7),
            3 => old + (((old ^ color[c]) - old) * (p >> 1) >> 7),
            _ => old,
        };
        pixel[c] = value.clamp(0, 255) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NativeCallFrame, NativeOpcode, Value};

    #[test]
    fn screen_filter_materializes_and_reuses_a_deferred_archive_mask() {
        const MASK_KEY: &str = "ui.arc:mask";
        let root =
            std::env::temp_dir().join(format!("ethornell-lazy-filter-mask-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();

        let mut mask = vec![0; 24];
        mask[0..2].copy_from_slice(&4u16.to_le_bytes());
        mask[2..4].copy_from_slice(&2u16.to_le_bytes());
        mask[4..6].copy_from_slice(&8u16.to_le_bytes());
        let mut archive = b"PackFile    ".to_vec();
        archive.extend(1u32.to_le_bytes());
        let mut record = [0; 0x20];
        record[..4].copy_from_slice(b"mask");
        record[0x14..0x18].copy_from_slice(&(mask.len() as u32).to_le_bytes());
        archive.extend(record);
        archive.extend(mask);
        std::fs::write(root.join("ui.arc"), archive).unwrap();

        let manager = ResourceManager::open_game(&root).unwrap();
        let entry = manager.find_in_archive("ui.arc", "mask").unwrap();
        let mut api = RuntimeTraceApi::new(manager);
        api.screen_width = 4;
        api.screen_height = 2;
        api.store_graph_image(
            "test:background".into(),
            DecodedImage {
                width: 4,
                height: 2,
                rgba: [80, 0, 0, 255].repeat(8),
            },
        );
        api.install_native_map_filter_layer(10, "test:background".into(), 4, 2);
        api.graph_layers.get_mut(&10).unwrap().z = 10;
        assert!(api.load_graph_image_resource(101, "ui.arc", "mask"));
        // Exercise Vita's deferred backing on the host too.
        if api.graph_images.remove(MASK_KEY).is_some() {
            api.lazy_graph_images.insert(
                MASK_KEY.into(),
                crate::runtime::LazyGraphImage::Archive {
                    entry,
                    width: 4,
                    height: 2,
                },
            );
        }
        let revision = api.graph_image_revision(MASK_KEY);
        let filter = GraphApi::call_graph(
            &mut api,
            &mut NativeCallFrame::new(
                NativeOpcode { group: 0x90, id: 0x60 },
                Vec::new(),
            ),
        )
        .unwrap()
        .as_i32();
        let filter_key = format!("runtime:filter:{filter}");
        api.configure_native_filter(0x66, &[filter, 3, 0x0000ff, 101, 0, 256, 32])
            .unwrap();
        assert_eq!(api.graph_images[&filter_key].rgba, [0, 0, 255, 255].repeat(8));
        assert!(api.graph_images.contains_key(MASK_KEY));
        assert!(!api.lazy_graph_images.contains_key(MASK_KEY));
        assert_eq!(api.graph_image_revision(MASK_KEY), revision);

        api.graph_object_properties
            .get_mut(&filter)
            .unwrap()
            .set_alpha_parameter(64);
        api.refresh_native_filters();
        assert_eq!(
            api.graph_images[&filter_key].rgba,
            [40, 0, 127, 255].repeat(8)
        );
        assert_eq!(api.graph_image_revision(MASK_KEY), revision);
        drop(api);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wave_master_map_reads_header_and_owns_the_spare_cells() {
        use crate::{NativeAbiProfile, Vm};
        let manager = ResourceManager::open_game(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut api = RuntimeTraceApi::new(manager);
        api.native_abi = NativeAbiProfile::WaveMaster.into();
        let mut vm = Vm::new();
        vm.set_native_abi(api.native_abi);
        let call = |vm: &mut Vm, api: &mut RuntimeTraceApi, id, args: &[i32]| {
            let program = crate::script::parse_bp_program_profile(
                None, &[0x90, id], NativeAbiProfile::WaveMaster,
            );
            vm.stack.extend(args.iter().copied().map(Value::Int));
            vm.dispatch(&program.instructions[0], api)
        };
        vm.stack.push(Value::Int(123));
        call(&mut vm, &mut api, 0x70, &[1, 1, 8]).unwrap();
        let map = vm.stack.pop().unwrap().as_i32();
        vm.memory[0x3000..0x3006].copy_from_slice(&[2, 0, 2, 0, 2, 0]);
        vm.memory[0x3010..0x3018].copy_from_slice(&[1, 0, 2, 0, 3, 0, 4, 0]);
        call(&mut vm, &mut api, 0x76, &[map, 0x3000]).unwrap();
        vm.memory[0x3010] = 7;
        call(&mut vm, &mut api, 0x77, &[map, 0, 0, 8, 8]).unwrap();
        assert_eq!(api.native_maps[&map].desired, [1, 2, 3, 4]);
        assert!(call(&mut vm, &mut api, 0x77, &[map, 1, 0, 0, 0]).is_err());
        vm.memory[0x3004] = 4;
        assert!(call(&mut vm, &mut api, 0x76, &[map, 0x3000]).is_err());
        assert_eq!(vm.stack, [Value::Int(123)]);
    }

    #[test]
    fn map_scroll_cache_invalidation_and_filter_chain_execute_pixels() {
        let manager = ResourceManager::open_game(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut api = RuntimeTraceApi::new(manager);
        api.screen_width = 4;
        api.screen_height = 2;
        let call = |api: &mut RuntimeTraceApi, id, args: &[i32]| {
            GraphApi::call_graph(
                api,
                &mut NativeCallFrame::new(
                    NativeOpcode { group: 0x90, id },
                    args.iter().copied().map(Value::Int).collect(),
                ),
            )
            .unwrap()
        };
        // Two 2x2 atlas cells. The map owns an independent copy of its IDs.
        api.store_runtime_bitmap(
            100,
            DecodedImage {
                width: 4,
                height: 2,
                rgba: [vec![200, 0, 0, 0].repeat(2), vec![0, 100, 0, 0].repeat(2)]
                    .concat()
                    .repeat(2),
            },
            1,
        );
        let map = call(&mut api, 0x70, &[]).as_i32();
        call(&mut api, 0x76, &[map, 2, 1, 2, 2]);
        assert!(GraphApi::upload_map_tile_data(&mut api, map, 2, 1, &[0, 1]));
        call(&mut api, 0x75, &[map, 0, 0, 100, 0x80, 0, 0]);
        call(&mut api, 0x79, &[map, 0, 0, 1, 0, 1]);
        let frame = snapshot::compose_runtime_frame(&api, false);
        assert_eq!(
            &frame.rgba[..16],
            &[
                200, 0, 0, 255, 0, 100, 0, 255, 0, 100, 0, 255, 200, 0, 0, 255
            ]
        );
        // Source pixels change without re-rendering an already-cached tile.
        api.store_graph_image(
            api.graph_resources[&100].key.clone(),
            DecodedImage {
                width: 4,
                height: 2,
                rgba: [vec![0, 0, 240, 0].repeat(2), vec![0, 100, 0, 0].repeat(2)]
                    .concat()
                    .repeat(2),
            },
        );
        api.refresh_native_map(map);
        assert_eq!(api.graph_images[&format!("runtime:map:{map}")].rgba[0], 200);
        call(&mut api, 0x7a, &[map, 0]);
        assert_eq!(api.graph_images[&format!("runtime:map:{map}")].rgba[2], 240);
        let filter = call(&mut api, 0x60, &[]).as_i32();
        call(&mut api, 0x65, &[filter, 0xff0000, 128, 1]);
        let frame = snapshot::compose_runtime_frame(&api, false);
        assert_eq!(&frame.rgba[..4], &[127, 0, 120, 255]);
        // A subsequent full inverse filter sees the first one's result.
        let inverse = call(&mut api, 0x60, &[]).as_i32();
        call(&mut api, 0x66, &[inverse, 3, 0xffffff, -1, 0, 256, 2]);
        let frame = snapshot::compose_runtime_frame(&api, false);
        assert_eq!(&frame.rgba[..4], &[128, 255, 135, 255]);
        // Mask mode ignores filter selector and blends using native 7-bit keep.
        api.store_runtime_bitmap(
            101,
            DecodedImage {
                width: 4,
                height: 2,
                rgba: [0, 0, 0, 255].repeat(8),
            },
            3,
        );
        call(&mut api, 0x66, &[inverse, 3, 0x0000ff, 101, 0, 256, 2]);
        assert_eq!(
            &snapshot::compose_runtime_frame(&api, false).rgba[..4],
            &[0, 0, 255, 255]
        );
    }

    #[test]
    fn lower_priority_filters_stay_behind_backgrounds() {
        let manager = ResourceManager::open_game(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut api = RuntimeTraceApi::new(manager);
        api.screen_width = 1;
        api.screen_height = 1;
        for (background, kind) in [
            (10, NativeDisplayKind::BackF),
            (11, NativeDisplayKind::BackMl),
        ] {
            api.display_tree.register(background, kind);
            api.store_graph_image(
                "verify:opaque-bg".into(),
                DecodedImage {
                    width: 1,
                    height: 1,
                    rgba: vec![0, 0, 0, 255],
                },
            );
            api.install_native_map_filter_layer(background, "verify:opaque-bg".into(), 1, 1);
            api.graph_layers.get_mut(&background).unwrap().z = 1152;
            let filter = GraphApi::call_graph(
                &mut api,
                &mut NativeCallFrame::new(
                    NativeOpcode {
                        group: 0x90,
                        id: 0x60,
                    },
                    Vec::new(),
                ),
            )
            .unwrap()
            .as_i32();
            api.configure_native_filter(0x66, &[filter, 3, 0xffffff, -1, 0, 256, 200])
                .unwrap();
            let raw = api.graph_draw_items();
            assert_eq!(
                raw.iter().map(|item| item.owner_object).collect::<Vec<_>>(),
                [Some(filter), Some(background)]
            );
            assert_eq!(
                snapshot::compose_runtime_frame(&api, false).rgba,
                [0, 0, 0, 255],
                "{kind:?}"
            );
            api.graph_layers.remove(&background);
            api.graph_layers.remove(&filter);
        }
    }

    #[test]
    fn filter_base_keeps_layers_below_additive_and_transparent_items() {
        let manager = ResourceManager::open_game(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut api = RuntimeTraceApi::new(manager);
        api.screen_width = 1;
        api.screen_height = 1;
        for (layer, key, pixel) in [
            (10, "verify:under", [80, 0, 0, 255]),
            (11, "verify:over", [0, 40, 0, 0]),
        ] {
            api.store_graph_image(
                key.into(),
                DecodedImage {
                    width: 1,
                    height: 1,
                    rgba: pixel.to_vec(),
                },
            );
            api.install_native_map_filter_layer(layer, key.into(), 1, 1);
            api.graph_layers.get_mut(&layer).unwrap().z = layer;
        }
        let overlay = api.graph_object_properties.entry(11).or_default();
        overlay.blend_mode = 2;
        overlay.format_resource = Some(22);
        api.bitmap_formats.insert(22, 1);
        let filter = GraphApi::call_graph(
            &mut api,
            &mut NativeCallFrame::new(
                NativeOpcode {
                    group: 0x90,
                    id: 0x60,
                },
                Vec::new(),
            ),
        )
        .unwrap()
        .as_i32();
        api.configure_native_filter(0x66, &[filter, 0, 0, -1, 0, 0, 32])
            .unwrap();
        let additive = api.native_filter_base.as_ref().unwrap().frame.rgba.clone();
        let overlay = api.graph_object_properties.get_mut(&11).unwrap();
        overlay.blend_mode = 128;
        overlay.format_resource = None;
        api.refresh_native_filters();
        let transparent = api.native_filter_base.as_ref().unwrap().frame.rgba.clone();
        assert_eq!(
            (additive, transparent),
            (vec![80, 40, 0, 255], vec![80, 0, 0, 255])
        );
    }

    #[test]
    fn a_released_filter_leaves_the_display_list() {
        // senmomo's scene start fades in through filter 0x90000002 and
        // releases it; its last raster (black) must not stay on screen.
        let manager = ResourceManager::open_game(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut api = RuntimeTraceApi::new(manager);
        api.screen_width = 4;
        api.screen_height = 2;
        let call = |api: &mut RuntimeTraceApi, id, args: &[i32]| {
            GraphApi::call_graph(
                api,
                &mut NativeCallFrame::new(
                    NativeOpcode { group: 0x90, id },
                    args.iter().copied().map(Value::Int).collect(),
                ),
            )
            .unwrap()
        };
        let filter = call(&mut api, 0x60, &[]).as_i32();
        call(&mut api, 0x66, &[filter, 0, 0, -1, 0, 0, 1216]);
        call(&mut api, 0x64, &[filter, 1]);
        assert!(api.graph_output_draw_items().iter().any(|item| item.owner_object == Some(filter)));
        call(&mut api, 0x61, &[filter]);
        assert!(!api.graph_layers.contains_key(&filter));
        assert!(api.graph_output_draw_items().iter().all(|item| item.owner_object != Some(filter)));
    }
}
