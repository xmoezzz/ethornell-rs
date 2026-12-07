//! Graph90:55 auxiliary bitmap on a mode-5 (transformed) sprite.
//!
//! The aux bitmap is a screen-size grey-scale mask (sub_462A80 rejects any
//! other shape), sampled at each destination pixel. Modes 0/1/6 are handled
//! by `refresh_aux_masked_sprites`, which masks the untransformed source.
//! A mode-5 sprite is rotated, scaled and projected, so its pixels only line
//! up with the mask after rasterizing the transformed footprint into game
//! coordinates. The scenario scripts rely on this for sprites that move
//! behind scenery (e.g. Eustia aiy10090: `aiy10090_03` jumping behind the
//! rooftops of `aiy10090_msk01`).
//!
//! Not yet confirmed against the target's sub_4258D0 case-5 draw; the mask
//! combination below follows the recovered mode 0/1 rules (sub_4156F0 /
//! sub_415790): XRGB takes the mask as alpha, ARGB scales a = m * a >> 8.
use super::*;

#[derive(Debug, Clone)]
pub(crate) struct AuxMaskedMode5Draw {
    key: String,
    input: RuntimeGraphDrawItem,
    revisions: (u64, u64),
    origin: (f32, f32),
    dimensions: (u32, u32),
}

impl RuntimeTraceApi {
    pub(super) fn refresh_aux_masked_mode5_sprites(&mut self) {
        // Build raw draw items: neither last frame's masked raster nor the
        // colour-filter output (filters are re-applied on top of this one).
        let mut previous = std::mem::take(&mut self.aux_masked_mode5_draws);
        let sprites = self
            .graph_object_properties
            .iter()
            .filter_map(|(&sprite, properties)| Some((sprite, properties.aux_resource?)))
            .filter(|&(sprite, _)| self.graph90_sprite_mode(sprite) == Some(5))
            .collect::<BTreeMap<_, _>>();
        if !sprites.is_empty() {
            let filtered = std::mem::take(&mut self.native_sprite_filtered_draws);
            let mut items = BTreeMap::new();
            for item in self.graph_draw_items() {
                if let Some(owner) = item.owner_object
                    && sprites.contains_key(&owner)
                {
                    items.entry(owner).or_insert(item);
                }
            }
            self.native_sprite_filtered_draws = filtered;
            for (sprite, item) in items {
                self.rebuild_aux_masked_mode5_draw(sprite, sprites[&sprite], item, &mut previous);
            }
        }
        for (_, old) in previous {
            self.graph_images.remove(&old.key);
            self.graph_image_revisions.remove(&old.key);
        }
    }

    fn rebuild_aux_masked_mode5_draw(
        &mut self,
        sprite: i32,
        aux: i32,
        item: RuntimeGraphDrawItem,
        previous: &mut BTreeMap<i32, AuxMaskedMode5Draw>,
    ) {
        let Some(mask_key) = self.resolve_resource_key(aux).map(str::to_string) else {
            return;
        };
        let revisions = (
            self.graph_image_revision(&item.key),
            self.graph_image_revision(&mask_key),
        );
        // Opacity and sort fields are applied by the final draw command.
        let mut input = item.clone();
        input.opacity = 1.0;
        input.z = 0;
        input.order_serial = 0;
        input.hit_id = 0;
        if let Some(old) = previous.remove(&sprite) {
            if old.input == input
                && old.revisions == revisions
                && self.graph_images.contains_key(&old.key)
            {
                self.aux_masked_mode5_draws.insert(sprite, old);
                return;
            }
            self.graph_images.remove(&old.key);
            self.graph_image_revisions.remove(&old.key);
        }
        let mask_format = self.bitmap_formats.get(&aux).copied().unwrap_or(3);
        self.materialize_for_cpu_use(&item.key);
        let (Some(source), Some(mask)) = (
            self.graph_image_for_cpu(&item.key),
            self.graph_bitmap_image_cow(aux),
        ) else {
            return;
        };
        let Some((mut image, left, top)) = native_sprite_filters::rasterize_source(&source, &item)
        else {
            return;
        };
        // rasterize_source starts on a whole pixel; image pixel (px, py)
        // covers game pixel (left + px, top + py).
        let (origin_x, origin_y) = (left as i32, top as i32);
        for py in 0..image.height {
            for px in 0..image.width {
                let (sx, sy) = (origin_x + px as i32, origin_y + py as i32);
                let m = if (0..mask.width as i32).contains(&sx)
                    && (0..mask.height as i32).contains(&sy)
                {
                    let at = ((sy as u32 * mask.width + sx as u32) * 4) as usize;
                    if mask_format == 3 {
                        mask.rgba[at]
                    } else {
                        mask.rgba[at + 3]
                    }
                } else {
                    0
                };
                let at = ((py * image.width + px) * 4 + 3) as usize;
                // An XRGB source was rasterized with alpha 255 inside its
                // footprint, so this also yields a = m there.
                image.rgba[at] = ((u32::from(m) * u32::from(image.rgba[at])) >> 8) as u8;
            }
        }
        drop(mask);
        let key = format!("runtime:sprite:{sprite}:aux-masked-mode5");
        let dimensions = (image.width, image.height);
        self.store_graph_image(key.clone(), image);
        self.aux_masked_mode5_draws.insert(
            sprite,
            AuxMaskedMode5Draw {
                key,
                input,
                revisions,
                origin: (left, top),
                dimensions,
            },
        );
    }

    pub(super) fn apply_aux_masked_mode5_draw(&self, item: &mut RuntimeGraphDrawItem) {
        let Some(draw) = item
            .owner_object
            .and_then(|owner| self.aux_masked_mode5_draws.get(&owner))
        else {
            return;
        };
        item.key = draw.key.clone();
        (item.x, item.y) = draw.origin;
        item.width = draw.dimensions.0 as f32;
        item.height = draw.dimensions.1 as f32;
        item.src_x = 0.0;
        item.src_y = 0.0;
        item.src_width = item.width;
        item.src_height = item.height;
        item.ignore_source_alpha = false;
        item.rotation_degrees = 0.0;
        item.destination_quad = None;
        item.linear_sampling = false;
    }

    pub(super) fn discard_aux_masked_mode5_draw(&mut self, sprite: i32) {
        if let Some(draw) = self.aux_masked_mode5_draws.remove(&sprite) {
            self.graph_images.remove(&draw.key);
            self.graph_image_revisions.remove(&draw.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ethornell_vm::{GraphApi, NativeCallFrame, NativeOpcode, Value};

    fn call(api: &mut RuntimeTraceApi, id: u16, args: &[i32]) -> Value {
        GraphApi::call_graph(
            api,
            &mut NativeCallFrame::new(
                NativeOpcode { group: 0x90, id },
                args.iter().copied().map(Value::Int).collect(),
            ),
        )
        .unwrap()
    }

    fn sprite_draw(api: &RuntimeTraceApi, sprite: i32) -> RuntimeGraphDrawItem {
        api.graph_draw_items()
            .into_iter()
            .find(|item| item.owner_object == Some(sprite))
            .expect("sprite draw item")
    }

    /// (game x, alpha) for every pixel of the masked raster's top row.
    fn top_row(api: &RuntimeTraceApi, item: &RuntimeGraphDrawItem) -> Vec<(i32, u8)> {
        let image = &api.graph_images[&item.key];
        (0..image.width)
            .map(|px| (item.x as i32 + px as i32, image.rgba[px as usize * 4 + 3]))
            .collect()
    }

    #[test]
    fn graph90_55_aux_bitmap_masks_a_moving_mode5_sprite_in_screen_space() {
        let manager = ResourceManager::open_game(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut api = RuntimeTraceApi::new(manager);
        api.store_runtime_bitmap(
            100,
            DecodedImage {
                width: 4,
                height: 4,
                rgba: vec![200; 4 * 4 * 4],
            },
            2,
        );
        let sprite = call(&mut api, 0x50, &[]).as_i32();
        let configure = |api: &mut RuntimeTraceApi, x: i32| {
            call(
                api,
                0x5C,
                &[sprite, x << 16, 0, 0, 100, -1, 0, 0, 0, 0, 0, 640, 0, 0, 32, 0, 100],
            );
        };
        configure(&mut api, 0);
        call(&mut api, 0x54, &[sprite, 1]);
        let raw = sprite_draw(&api, sprite);
        let quad = raw.destination_quad.expect("mode-5 quad");
        let left = quad.iter().map(|p| p[0]).fold(f32::INFINITY, f32::min).floor() as i32;

        // Screen-size grey-scale mask: open only left of `split`.
        let split = left + 2;
        let mut mask = vec![0u8; 1280 * 720 * 4];
        for y in 0..720 {
            for x in 0..split as usize {
                mask[(y * 1280 + x) * 4..][..4].copy_from_slice(&[255; 4]);
            }
        }
        api.store_runtime_bitmap(
            101,
            DecodedImage {
                width: 1280,
                height: 720,
                rgba: mask,
            },
            3,
        );
        call(&mut api, 0x55, &[sprite, 101]);
        api.refresh_aux_masked_mode5_sprites();
        let masked = sprite_draw(&api, sprite);
        assert_eq!(masked.key, format!("runtime:sprite:{sprite}:aux-masked-mode5"));
        assert_eq!(masked.destination_quad, None);
        let row = top_row(&api, &masked);
        assert!(row.iter().any(|&(x, a)| x < split && u32::from(a) == (200 * 255) >> 8));
        assert!(row.iter().any(|&(x, _)| x >= split));
        assert!(row.iter().all(|&(x, a)| x < split || a == 0));

        // Moving the sprite fully behind the mask hides every pixel.
        configure(&mut api, 8);
        api.refresh_aux_masked_mode5_sprites();
        let moved = sprite_draw(&api, sprite);
        assert!(moved.x as i32 >= split);
        let image = &api.graph_images[&moved.key];
        assert!(image.rgba.chunks_exact(4).all(|pixel| pixel[3] == 0));

        // -1 drops the mask and restores the ordinary mode-5 draw.
        call(&mut api, 0x55, &[sprite, -1]);
        api.refresh_aux_masked_mode5_sprites();
        assert!(api.aux_masked_mode5_draws.is_empty());
        assert!(sprite_draw(&api, sprite).destination_quad.is_some());
    }
}
