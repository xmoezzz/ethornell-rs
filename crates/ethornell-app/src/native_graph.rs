use super::*;
use ethornell_vm::GraphApi;

const GRAPH90_SPRITE_TAG: u32 = 0x8000_0000;
const GRAPH90_FILTER_TAG: u32 = 0x9000_0000;
const GRAPH90_MAP_TAG: u32 = 0xA000_0000;
const GRAPH90_CLASS_SPRITE: i32 = 1;
const GRAPH90_CLASS_FILTER: i32 = 2;
const GRAPH90_CLASS_MAP: i32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
struct BackfResourceSig {
    key: String,
    revision: u64,
    rect_bits: [u32; 4],
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BackfModeSig {
    MaskedFormat1 {
        mask: Option<BackfResourceSig>,
        primary_x: i32,
        primary_y: i32,
        mask_parameter: i32,
        transparency: i32,
        extra_control: i32,
    },
    MaskedOtherFormat,
    Sentinel {
        sentinel: i32,
        transparency: i32,
    },
    OpaqueView,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BackfPrimaryCache {
    primary: BackfResourceSig,
    primary_format: i32,
    mode: BackfModeSig,
    width: u32,
    height: u32,
    rgb_preserved: bool,
}

impl RuntimeTraceApi {
    fn wave_master_blit_window(
        &mut self,
        [bitmap, x, y, window, mode, level]: [i32; 6],
    ) -> ethornell_vm::VmResult<()> {
        let fail = |message: String| ethornell_vm::VmError::Runtime(message);
        // 419900 validates the bitmap slot, effect mode and level first.
        if !(0..1024).contains(&bitmap) {
            return Err(fail(format!("Invalid bitmap handle {bitmap}")));
        }
        if !matches!(mode, 0..=2 | 0x40 | 0x80 | 0xc0 | 0xc1 | 0xf0) {
            return Err(fail(format!("Invalid WaveMaster effect mode {mode}")));
        }
        target_checks::effect_level(level)?;
        self.graph92_require_window(window)?;
        let info = self
            .query_bitmap_info(bitmap)
            .ok_or_else(|| fail(format!("Output bitmap {bitmap} does not exist")))?;
        let surface = &self.graph_surfaces[&window];
        if x >= info.width as i32
            || y >= info.height as i32
            || x.saturating_add(surface.width as i32) <= 0
            || y.saturating_add(surface.height as i32) <= 0
        {
            return Err(fail(format!("Output position ({x}, {y}) is outside bitmap {bitmap}")));
        }
        if !matches!(info.format, 1 | 2) {
            return Err(fail(format!("Output bitmap {bitmap} has an incompatible pixel format")));
        }
        let source = snapshot::compose_window_bitmap(self, window)
            .ok_or_else(|| fail(format!("Window {window} has no bitmap")))?;
        let mut destination = self
            .graph_bitmap_image(bitmap)
            .ok_or_else(|| fail(format!("Output bitmap {bitmap} does not exist")))?;
        bitmap_blend::blit_wave_master_window(
            &mut destination, &source, x, y, info.format == 2, mode, level as u32,
        );
        if !self.replace_graph_bitmap_pixels(bitmap, destination) {
            return Err(fail(format!("Could not draw window {window} into bitmap {bitmap}")));
        }
        Ok(())
    }

    fn graph90_source_args(stack: &mut Vec<ethornell_vm::Value>, count: usize) -> Vec<i32> {
        let mut values = pop_args(stack, count)
            .iter()
            .map(value_to_i32)
            .collect::<Vec<_>>();
        values.reverse();
        values
    }

    fn graph90_tag_matches(handle: i32, tag: u32, slots: u32) -> bool {
        (handle as u32).wrapping_sub(tag) < slots
    }

    fn graph90_allocate_object(
        &mut self,
        tag: u32,
        slots: u32,
        class: i32,
        kind: NativeDisplayKind,
        initial_mode: i32,
    ) -> i32 {
        for slot in 0..slots {
            let handle = (tag | slot) as i32;
            if self.graph_handle_exists(handle) {
                continue;
            }
            self.display_tree.register(handle, kind);
            self.graph_object_enabled.insert(handle, true);
            self.graph_object_draw_enabled.insert(handle, false);
            self.graph_object_layers.entry(handle).or_default();
            {
                let properties = self.graph_object_properties.entry(handle).or_default();
                properties
                    .named_properties
                    .insert("target-class".to_string(), class);
                properties
                    .named_properties
                    .insert("target-object-mode".to_string(), initial_mode);
                properties.native.enabled = 1;
                properties.native.draw_enabled = 0;
            }
            // The concrete constructors pass a per-registry monotonically
            // increasing ECX value to CDspObj::CDspObj; it is not the reusable
            // public slot encoded in the handle.
            self.graph90_initialize_native_constructor_sort(handle, kind);
            return handle;
        }
        0
    }

    pub(super) fn graph90_is_sprite_handle(&self, handle: i32) -> bool {
        self.graph90_object_matches(handle, GRAPH90_SPRITE_TAG, 512, GRAPH90_CLASS_SPRITE)
    }

    fn graph90_object_matches(&self, handle: i32, tag: u32, slots: u32, class: i32) -> bool {
        if !Self::graph90_tag_matches(handle, tag, slots) || !self.graph_handle_exists(handle) {
            return false;
        }
        self.graph_object_properties
            .get(&handle)
            .and_then(|properties| properties.named_properties.get("target-class"))
            .is_none_or(|actual| *actual == class)
    }

    fn graph90_release_object(&mut self, handle: i32, tag: u32, slots: u32, class: i32) -> bool {
        if !self.graph90_object_matches(handle, tag, slots, class) {
            return false;
        }
        self.graph_transition_nodes.remove(&handle);
        self.remove_graph_object(handle)
    }

    fn graph90_current_object(&mut self) -> i32 {
        let object = self.current_graph_object.unwrap_or(0);
        self.display_tree.register_inferred(object);
        self.graph_object_enabled.entry(object).or_insert(true);
        self.graph_object_draw_enabled.entry(object).or_insert(true);
        self.graph_object_properties.entry(object).or_default();
        object
    }

    fn graph90_record_call(&mut self, object: i32, selector: u16, args: &[i32]) {
        let properties = self.graph_object_properties.entry(object).or_default();
        properties
            .named_properties
            .insert("target-last-selector".to_string(), selector as i32);
        for (index, value) in args.iter().copied().enumerate() {
            properties
                .named_properties
                .insert(format!("target-90-{selector:02X}-arg-{index}"), value);
        }
        self.trace_graph(format!(
            "target graph 90:{selector:02X} object=#{object} args={args:?}"
        ));
    }

    fn graph90_set_enabled(&mut self, object: i32, enabled: bool) {
        self.graph_object_enabled.insert(object, enabled);
        self.display_tree.set_enabled(object, enabled);
        let properties = self.graph_object_properties.entry(object).or_default();
        properties.native.enabled = u32::from(enabled);
    }

    fn graph90_set_mode(&mut self, object: i32, mode: i32) {
        if mode != 5 {
            self.graph_mode5_render_states.remove(&object);
        }
        let properties = self.graph_object_properties.entry(object).or_default();
        properties
            .named_properties
            .insert("target-object-mode".to_string(), mode);
        if matches!(mode, 5 | 6) {
            // sub_427170/sub_427220 explicitly call sub_41BEA0(this, 0)
            // before their vtable+60 fixed-position write. No recovered path
            // restores the base-constructor value when the sprite later
            // changes mode, so this is intentionally one-way.
            properties.native.fixed_position_updates_integer_position = 0;
        }
    }

    /// Begins one of the target CDspObjSprite mode configuration paths.
    ///
    /// The native mode constructors rebuild the Sprite's mode-specific state
    /// before applying the base CDspObj alpha.  In particular, mode 0
    /// `sub_427410`, mode 2 `sub_427790`, and mode 5 `sub_427170` write
    /// `Sprite+0x244 = -1` before the subsequent SetAlpha call.  Mode 1
    /// `sub_4274A0` installs its new selector before `sub_426FA0` applies the
    /// base alpha directly through `sub_41B620`.
    ///
    /// A stale portable `graph_transition_nodes` entry therefore must never
    /// participate in the alpha setter for a new configuration.  Leaving it
    /// alive makes an old selector-1 Sprite route `SetAlpha(256)` into the
    /// transition value instead of the base transparency, producing the
    /// visible one-frame `opaque -> transparent -> fade in` flash seen on
    /// title images.
    fn graph90_begin_sprite_configuration(&mut self, object: i32, mode: i32) {
        self.graph_transition_nodes.remove(&object);
        self.native_sprite_masks.remove(&object);
        self.native_mode6_rasters.remove(&object);
        self.native_projection_mips.remove(&object);
        if matches!(mode,5|6) {
            let p=self.graph_object_properties.entry(object).or_default();
            p.properties.retain(|key,_|!matches!(*key,0x40|0x41|0x42|0x43|0x80|0x81|0x82|0x83|0x8f));
            p.named_properties.remove("mode6-transition-current");
        }
        self.graph90_set_mode(object, mode);
    }

    fn graph90_require_transparency_parameter(
        selector: u16,
        parameter: i32,
    ) -> ethornell_vm::VmResult<()> {
        // sub_498920.
        let _ = selector;
        target_checks::effect_level(parameter)
    }

    pub(super) fn graph90_require_registered_object(
        &mut self,
        selector: u16,
        object: i32,
    ) -> ethornell_vm::VmResult<()> {
        if self.display_tree.contains(object) {
            return Ok(());
        }

        // The target resolves CDspObj handles through its class-specific
        // managers (sub_443270), not through our portable display-tree
        // bookkeeping. Tagged handles use the full unsigned bit pattern: the
        // first Sprite allocated by Graph90:50 is exactly 0x80000000, which is
        // i32::MIN in the BP VM. If portable render bookkeeping is temporarily
        // missing while native object state still exists, rebuild that mirror
        // instead of rejecting a live target object.
        let native_state_exists = self.graph_object_properties.contains_key(&object)
            || self.graph_object_enabled.contains_key(&object)
            || self.graph_object_draw_enabled.contains_key(&object)
            || self.graph_object_layers.contains_key(&object)
            || self.graph_layers.contains_key(&object)
            || self.graph_surfaces.contains_key(&object)
            || self.graph_knob_states.contains_key(&object)
            || self.graph_groups.contains_key(&object)
            || self.graph91_effectors.contains_key(&object)
            || self.graph91_landscapes.contains_key(&object);
        if native_state_exists {
            self.display_tree.register_inferred(object);
            return Ok(());
        }

        // sub_443640 found nothing: dword_4E8C10.
        let _ = selector;
        Err(ethornell_vm::VmError::Runtime(
            "無効なオブジェクトハンドルが指定されました".into(),
        ))
    }

    fn graph90_require_priority(selector: u16, priority: i32) -> ethornell_vm::VmResult<()> {
        // sub_498720.
        let _ = selector;
        target_checks::priority(priority)
    }

    fn graph90_set_mask_alpha_recursive(&mut self, object: i32, mask_alpha: i32) {
        let objects = self.graph_native_descendants_inclusive(object);
        for &object in &objects {
            let properties = self.graph_object_properties.entry(object).or_default();
            properties.mask_alpha = mask_alpha;
            properties.native.mask_alpha = mask_alpha;
        }
        for object in objects {
            let _ = self.graph90_refresh_backf_primary(object);
        }
    }

    fn graph90_set_fixed_parameter_recursive(&mut self, object: i32, value: i32) {
        let fixed = value << 16;
        self.graph90_set_fixed_parameter_raw_recursive(object, fixed);
    }

    pub(super) fn graph90_set_fixed_parameter_raw_recursive(&mut self, object: i32, fixed: i32) {
        let objects = self.graph_native_descendants_inclusive(object);
        let mut geometry_refresh = Vec::new();
        for &object in &objects {
            let properties = self.graph_object_properties.entry(object).or_default();
            properties.properties.insert(0x35, (fixed, 0));
            properties.native.fixed_parameter_16_16 = fixed;
            let mode = properties
                .named_properties
                .get("target-object-mode")
                .copied()
                .unwrap_or_default();
            let secondary_parameter = match mode {
                5 => properties
                    .named_properties
                    .get("mode5-secondary-parameter")
                    .copied(),
                6 => properties
                    .named_properties
                    .get("mode6-secondary-parameter")
                    .copied(),
                _ => None,
            };
            // CDspObjSprite::SetFixedParameter (sub_428470) mirrors
            // CDspObj+0xB8's unsigned high word into the mode-5/mode-6
            // transition control at +0x240 when +0x244 == 3, then rebuilds
            // the projected/cache state through sub_428E70.
            if matches!(mode, 5 | 6) && secondary_parameter == Some(3) {
                let transition = ((fixed as u32 >> 16) & 0xffff) as i32;
                let key = if mode == 5 {
                    "mode5-transition-current"
                } else {
                    "mode6-transition-current"
                };
                properties
                    .named_properties
                    .insert(key.to_string(), transition);
                tracing::info!(
                    sprite = object,
                    mode,
                    transition_value = transition,
                    fixed_parameter_16_16 = fixed,
                    "GraphUpdateSpriteTransitionFromFixedParameter"
                );
            }
            // CDspObjSprite::SetFixedParameter (sub_428470) always rebuilds
            // mode 5 through sub_4299A0/sub_428E70/sub_429000 and mode 6
            // through sub_428E70/sub_429000/sub_42A090. +0x244 == 3 only
            // controls transition mirroring; it is not a geometry gate.
            if matches!(mode, 5 | 6) {
                geometry_refresh.push(object);
            }
        }
        for object in objects {
            let _ = self.graph90_refresh_backf_primary(object);
            self.refresh_sprite_mask(object);
            self.sync_native_effector_parameters(object);
            if self.graph90_background_class(object)==Some(NativeBackgroundClass::BackMl){self.refresh_native_backml();}
        }
        for object in geometry_refresh {
            let _ = self.graph90_resync_fixed_sprite_geometry(object);
        }

    }

    fn graph90_set_alpha_multiplier_recursive(&mut self, object: i32, multiplier: i32) {
        let objects = self.graph_native_descendants_inclusive(object);
        for &object in &objects {
            let before = self
                .graph_object_properties
                .get(&object)
                .map(|properties| {
                    (
                        properties.alpha_multiplier,
                        properties.transparency_parameter(),
                        properties.opacity(),
                    )
                })
                .unwrap_or((256, 0, 1.0));
            {
                let properties = self.graph_object_properties.entry(object).or_default();
                properties.alpha_multiplier = multiplier;
                properties.native.alpha_multiplier = multiplier;
            }
            let after = self
                .graph_object_properties
                .get(&object)
                .map(|properties| {
                    (
                        properties.alpha_multiplier,
                        properties.transparency_parameter(),
                        properties.opacity(),
                    )
                })
                .unwrap_or((256, 0, 1.0));
            tracing::info!(
                object,
                requested_multiplier = multiplier,
                before = ?before,
                after = ?after,
                native_owner = ?self.graph_native_owners.get(&object),
                display_parent = ?self.display_tree.parent(object),
                "GraphObjectAlphaMultiplierChanged"
            );
        }
        for object in objects {
            let _ = self.graph90_refresh_backf_primary(object);
        }
    }

    fn graph90_set_child_link_offset(&mut self, parent: i32, child: i32, offset: (i32, i32)) {
        if let Some(member) = self
            .graph_groups
            .get_mut(&parent)
            .and_then(|group| group.members.get_mut(&child))
        {
            *member = offset;
            return;
        }
        if let Some(transform) = self.graph91_object_transforms.get_mut(&child) {
            transform.attachment_offset = [offset.0, offset.1];
        }
    }

    fn graph90_child_link_offset(&self, parent: i32, child: i32) -> (i32, i32) {
        if let Some(offset) = self
            .graph_groups
            .get(&parent)
            .and_then(|group| group.members.get(&child))
        {
            return *offset;
        }
        if self.graph_native_owners.get(&child) == Some(&parent)
            && let Some(transform) = self.graph91_object_transforms.get(&child)
        {
            return (
                transform.attachment_offset[0],
                transform.attachment_offset[1],
            );
        }
        if let Some(surface) = self
            .graph_surfaces
            .get(&child)
            .filter(|surface| surface.parent_surface == Some(parent))
        {
            return (
                surface.local_x.round() as i32,
                surface.local_y.round() as i32,
            );
        }
        self.display_tree
            .local_position(child)
            .map(|(x, y)| (x.round() as i32, y.round() as i32))
            .unwrap_or_default()
    }

    pub(super) fn graph90_set_position_recursive(&mut self, object: i32, x: i32, y: i32) {
        if self.graph90_set_specialized_position(object, x, y) {
            return;
        }
        // sub_41B1D0 with its update flag set: sub_41C130 rewrites the
        // parent's member record for this object (CDspObj+0x11C parent,
        // record list at +0x12C) to the new offset from the parent.
        let relink = self.graph_native_owners.get(&object).copied().and_then(|parent| {
            let (parent_x, parent_y) = self.graph_native_base_position(parent)?;
            Some((parent, (x.wrapping_sub(parent_x), y.wrapping_sub(parent_y))))
        });
        let mut pending = vec![(object, x, y, relink.map(|(_, offset)| offset))];
        if let Some((parent, offset)) = relink {
            self.graph90_set_child_link_offset(parent, object, offset);
        }
        let mut visited = BTreeSet::new();
        while let Some((current, absolute_x, absolute_y, local)) = pending.pop() {
            if !visited.insert(current) {
                continue;
            }
            // Target sub_41B1D0 walks only the CDspObj member records at
            // +0x12C. Portable surface ownership and display-tree relations
            // are not transform parents for this setter.
            let children = self
                .graph_native_member_children(current)
                .into_iter()
                .map(|child| (child, self.graph90_child_link_offset(current, child)))
                .collect::<Vec<_>>();
            self.set_graph_object_position(current, absolute_x as f32, absolute_y as f32);
            if let Some((local_x, local_y)) = local {
                self.display_tree
                    .set_local_position(current, local_x as f32, local_y as f32);
            }
            for (child, (local_x, local_y)) in children.into_iter().rev() {
                pending.push((
                    child,
                    absolute_x.wrapping_add(local_x),
                    absolute_y.wrapping_add(local_y),
                    Some((local_x, local_y)),
                ));
            }
        }
    }

    /// Returns true when the object's vtable +44 override consumed the call.
    /// This includes target no-op overrides, which must not fall through to
    /// the base CDspObj child-propagating implementation.
    fn graph90_set_specialized_position(&mut self, object: i32, x: i32, y: i32) -> bool {
        if let Some(class) = self
            .graph_object_properties
            .get(&object)
            .and_then(|properties| properties.background.map(|state| state.class))
        {
            let changed = self
                .graph_object_properties
                .get_mut(&object)
                .and_then(|properties| properties.background.as_mut())
                .is_some_and(|state| {
                    state.set_position(x, y, self.screen_width, self.screen_height)
                });
            if changed {
                match class {
                    NativeBackgroundClass::BackS => {
                        self.graph90_layout_backs_layers(object, x, y);
                    }
                    NativeBackgroundClass::BackF => {
                        if let Some(layer) = self.graph_layers.get_mut(&object) {
                            layer.x = -x as f32;
                            layer.y = -y as f32;
                        }
                        let _ = self.graph90_refresh_backf_primary(object);
                    }
                    NativeBackgroundClass::BackRpl => {
                        let _ = self.graph90_refresh_vm_effect(object);
                        self.refresh_background_effect(object);
                    }
                    NativeBackgroundClass::BackMl => {
                        let properties = self.graph_object_properties.entry(object).or_default();
                        properties.native.fixed_position_x_16_16 = x;
                        properties.native.fixed_position_y_16_16 = y;
                        self.graph91_multilayer_background.object_x_16_16 = x;
                        self.graph91_multilayer_background.object_y_16_16 = y;
                        let index=self.graph91_multilayer_background.selected_layer;
                        self.graph91_multilayer_background.layers[index].x_16_16=x;
                        self.graph91_multilayer_background.layers[index].y_16_16=y;
                        self.graph91_sync_all_multilayer_render_layers();
                    }
                    _ => {}
                }
                self.refresh_background_effect(object);
            }
            return true;
        }

        if self.display_tree.kind(object) == Some(NativeDisplayKind::Landscape) {
            if let Some(landscape) = self.graph91_landscapes.get_mut(&object) {
                landscape.x = x;
                landscape.y = y;
            }
            let properties = self.graph_object_properties.entry(object).or_default();
            properties.native.fixed_position_x_16_16 = x << 16;
            properties.native.fixed_position_y_16_16 = y << 16;
            self.set_graph_object_position(object, x as f32, y as f32);
            return true;
        }

        false
    }

    fn graph90_set_offset_recursive(&mut self, object: i32, selector: u16, x: i32, y: i32) {
        // sub_41B2D0/sub_41B320 recurse only through CDspObj member records at
        // +0x12C. Portable display-tree/surface ownership must not inherit
        // these native offset banks.
        for object in self.graph_native_descendants_inclusive(object) {
            let (offset_x, offset_y) = {
                let properties = self.graph_object_properties.entry(object).or_default();
                properties.properties.insert(u32::from(selector), (x, y));
                match selector {
                    0x36 => {
                        properties.native.secondary_offset_x = x;
                        properties.native.secondary_offset_y = y;
                    }
                    0x37 => {
                        properties.native.primary_offset_x = x;
                        properties.native.primary_offset_y = y;
                    }
                    _ => unreachable!("only target offset selectors use this helper"),
                }
                (
                    properties
                        .native
                        .primary_offset_x
                        .saturating_add(properties.native.secondary_offset_x),
                    properties
                        .native
                        .primary_offset_y
                        .saturating_add(properties.native.secondary_offset_y),
                )
            };
            for layer_id in self.graph_target_layers(object) {
                if let Some(layer) = self.graph_layers.get_mut(&layer_id) {
                    layer.transform_x = offset_x as f32;
                    layer.transform_y = offset_y as f32;
                }
            }
        }
    }

    pub(super) fn graph90_prepare_current_background(
        &mut self,
        class: NativeBackgroundClass,
    ) -> i32 {
        let object = self.graph90_current_object();
        let previous_class = self
            .graph_object_properties
            .get(&object)
            .and_then(|properties| properties.background.map(|state| state.class));
        if previous_class != Some(class) {
            // sub_43E190 removes and destroys the prior singleton before it
            // allocates the requested concrete class. Drop class-owned render
            // materialization and restore fresh CDspObj constructor state.
            if let Some(layers) = self.graph_object_layers.remove(&object) {
                for layer in layers {
                    self.graph_layers.remove(&layer);
                }
            }
            self.graph_layers.remove(&object);
            let mut properties = RuntimeGraphObjectProperties::default();
            let mut background = NativeBackgroundState::new(class);
            // sub_43E190 re-applies the manager's stored Graph90:4C pair.
            background.active = self.graph_config.renderer_options.1;
            properties.background = Some(background);
            if class == NativeBackgroundClass::BackMl {
                // CDspObjBackML::CDspObjBackML (sub_41DB20) clears +0x7C
                // after the base constructor, matching transformed sprites.
                properties.native.fixed_position_updates_integer_position = 0;
            }
            if class == NativeBackgroundClass::BackF {
                // CDspObjBackF::CDspObjBackF (`sub_41D210`) calls
                // sub_41B600(this, 1) after the base constructor. This is
                // observable through GetMaskAlpha as soon as mask alpha or
                // alpha multiplier differs from its constructor default.
                properties.blend_mode = 1;
            }
            properties.native.priority = self.graph_default_priority.max(0) as u32;
            properties
                .named_properties
                .insert("target-current-class".to_string(), class as i32);
            properties
                .named_properties
                .insert("target-object-mode".to_string(), class as i32);
            self.graph_object_properties.insert(object, properties);
        }
        if previous_class != Some(class) {
            let draw = self.graph_config.renderer_options.0 != 0;
            self.set_graph_object_draw_enabled(object, draw);
        }
        self.display_tree.replace_kind(object, class.display_kind());
        let priority = self.graph_object_properties[&object].native.priority as i32;
        self.display_tree.set_chain_depth(object, priority);
        self.graph90_refresh_native_sort_key(object);
        object
    }

    fn graph90_sync_primary_layer(&mut self, object: i32, resource: i32, x: i32, y: i32) -> bool {
        let Some((key, source)) = self
            .resource_image_region(resource)
            .map(|(key, source)| (key.to_string(), source))
        else {
            return false;
        };
        let properties = self.graph_object_properties.entry(object).or_default();
        if let Some(background) = properties.background.as_mut() {
            background.set_position(x, y, self.screen_width, self.screen_height);
        }
        // CDspObjBackF::Draw (`sub_41D590`) passes
        // `-(parent + this[79/80])` to the bitmap blitter. These fields are
        // source-origin offsets, so their renderer-facing translation has the
        // opposite sign.
        let render_x = -x;
        let render_y = -y;
        let z = properties.native.priority as i32;
        self.display_tree.set_chain_depth(object, z);
        self.graph_object_layers
            .entry(object)
            .or_default()
            .insert(object);
        let layer = self
            .graph_layers
            .entry(object)
            .or_insert_with(|| RuntimeGraphLayer {
                hit_id: object,
                owner_object: Some(object),
                key: key.clone(),
                target_surface: None,
                x: render_x as f32,
                y: render_y as f32,
                width: source.width,
                height: source.height,
                src_x: source.x,
                src_y: source.y,
                opacity: 1.0,
                z,
                enabled: true,
                draw_enabled: true,
                transform_x: 0.0,
                transform_y: 0.0,
                transform_z: 0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_degrees: 0.0,
                clip: None,
            });
        layer.key = key;
        layer.x = render_x as f32;
        layer.y = render_y as f32;
        layer.width = source.width;
        layer.height = source.height;
        layer.src_x = source.x;
        layer.src_y = source.y;
        layer.z = z;
        layer.enabled = true;
        true
    }

    fn graph90_background_secondary(&self, secondary: i32) -> i32 {
        use ethornell_vm::NativeAbiProfile::WaveMaster;

        match (self.bp_profile, secondary) {
            (WaveMaster, 0x7fff) => 0x7000,
            (WaveMaster, 0x7ffe) => 0x7001,
            _ => secondary,
        }
    }

    fn graph90_sync_backf_layers(
        &mut self,
        object: i32,
        primary_x: i32,
        primary_y: i32,
        primary: i32,
        secondary_x: i32,
        secondary_y: i32,
        secondary: i32,
        mask: i32,
        mask_parameter: i32,
    ) -> std::result::Result<(), String> {
        let secondary = self.graph90_background_secondary(secondary);
        let Some(primary_generation) = self
            .graph_resources
            .get(&primary)
            .map(|resource| resource.generation)
        else {
            return Err(format!("primary bitmap #{primary} is not registered"));
        };
        let primary_image_region = self
            .resource_image_region(primary)
            .map(|(key, source)| (key.to_string(), source));

        let (secondary_binding, mut secondary_image) = match secondary {
            0x7000 | 0x7001 | 0x7fff | -1 => {
                (NativeBackgroundSecondaryResource::Sentinel(secondary), None)
            }
            _ => {
                let Some(generation) = self
                    .graph_resources
                    .get(&secondary)
                    .map(|resource| resource.generation)
                else {
                    return Err(format!("secondary bitmap #{secondary} is not registered"));
                };
                let image_region = self
                    .resource_image_region(secondary)
                    .map(|(key, source)| (key.to_string(), source));
                (
                    NativeBackgroundSecondaryResource::Bitmap {
                        handle: secondary,
                        generation,
                    },
                    image_region,
                )
            }
        };

        // Target format 1 is the XRGB-style path. Its high byte is copied as
        // payload by the software routines but is not source-alpha coverage.
        // The GPU compatibility renderer does interpret byte 3 as alpha, so
        // only for a format-1 secondary carrying non-opaque legacy bytes,
        // materialize a BackF-local opaque view. This keeps selector 128 as a
        // true copy without mutating the source bitmap or changing generation.
        if secondary_image.is_some()
            && self.bitmap_formats.get(&secondary).copied() == Some(1)
            && let Some(mut image) = self.graph_bitmap_image(secondary)
        {
            let needs_opaque_view = image
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] != 0xff);
            if needs_opaque_view {
                for pixel in image.rgba.as_chunks_mut::<4>().0 {
                    pixel[3] = 0xff;
                }
                let width = image.width;
                let height = image.height;
                let key = format!("runtime:backf:{object}:secondary");
                self.store_graph_image(key.clone(), image);
                secondary_image = Some((
                    key,
                    crate::graph::RuntimeClipRect {
                        x: 0.0,
                        y: 0.0,
                        width: width as f32,
                        height: height as f32,
                    },
                ));
            }
        }

        let z = self.graph_object_properties[&object].native.priority as i32;
        let properties = self.graph_object_properties.entry(object).or_default();
        properties.format_resource = Some(primary);
        let Some(background) = properties.background.as_mut() else {
            return Err("BackF object has no native background state".to_string());
        };
        background.set_position(primary_x, primary_y, self.screen_width, self.screen_height);
        background.resource_binding = Some((primary, primary_generation));
        background.secondary_resource_binding = Some(secondary_binding);
        let Some(backf) = background.backf.as_mut() else {
            return Err("BackF object lost its subclass state".to_string());
        };
        backf.secondary_x = secondary_x;
        backf.secondary_y = secondary_y;

        self.display_tree.set_chain_depth(object, z);
        let mut owned_layers = BTreeSet::new();
        if let Some((primary_key, primary_source)) = primary_image_region {
            owned_layers.insert(object);
            self.graph_layers.insert(
                object,
                RuntimeGraphLayer {
                    hit_id: object,
                    owner_object: Some(object),
                    key: primary_key,
                    target_surface: None,
                    x: -primary_x as f32,
                    y: -primary_y as f32,
                    width: primary_source.width,
                    height: primary_source.height,
                    src_x: primary_source.x,
                    src_y: primary_source.y,
                    opacity: 1.0,
                    z,
                    enabled: true,
                    draw_enabled: true,
                    transform_x: 0.0,
                    transform_y: 0.0,
                    transform_z: 0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_degrees: 0.0,
                    clip: None,
                },
            );
        } else {
            // Target configuration stores the bitmap handle/generation even
            // when no renderer-facing image has materialized yet. Do not turn
            // that legal staging state into a VM error or keep drawing stale
            // pixels from the previous BackF binding.
            self.graph_layers.remove(&object);
        }
        if let Some((key, source)) = secondary_image {
            owned_layers.insert(BACK_F_SECONDARY_LAYER_ID);
            self.graph_layers.insert(
                BACK_F_SECONDARY_LAYER_ID,
                RuntimeGraphLayer {
                    hit_id: object,
                    owner_object: Some(object),
                    key,
                    target_surface: None,
                    x: -secondary_x as f32,
                    y: -secondary_y as f32,
                    width: source.width,
                    height: source.height,
                    src_x: source.x,
                    src_y: source.y,
                    opacity: 1.0,
                    z,
                    enabled: true,
                    draw_enabled: true,
                    transform_x: 0.0,
                    transform_y: 0.0,
                    transform_z: 0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_degrees: 0.0,
                    clip: None,
                },
            );
        } else if matches!(secondary, 0x7000 | 0x7001) {
            // sub_41D590 uses 0x7000/0x7001 as black/white sentinel
            // backgrounds. It conditionally clears only when the primary
            // fails to cover the current draw context; materializing the
            // solid layer unconditionally is equivalent because the primary
            // pass is opaque wherever it covers that layer.
            let width = self.screen_width.max(1) as u32;
            let height = self.screen_height.max(1) as u32;
            let channel: u8 = if secondary == 0x7001 { 0xff } else { 0x00 };
            let key = format!("runtime:backf:{object}:sentinel:{secondary}");
            self.store_graph_image(
                key.clone(),
                DecodedImage {
                    width,
                    height,
                    rgba: [channel, channel, channel, 0xff]
                        .repeat(width as usize * height as usize),
                },
            );
            owned_layers.insert(BACK_F_SECONDARY_LAYER_ID);
            self.graph_layers.insert(
                BACK_F_SECONDARY_LAYER_ID,
                RuntimeGraphLayer {
                    hit_id: object,
                    owner_object: Some(object),
                    key,
                    target_surface: None,
                    x: 0.0,
                    y: 0.0,
                    width: width as f32,
                    height: height as f32,
                    src_x: 0.0,
                    src_y: 0.0,
                    opacity: 1.0,
                    z,
                    enabled: true,
                    draw_enabled: true,
                    transform_x: 0.0,
                    transform_y: 0.0,
                    transform_z: 0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_degrees: 0.0,
                    clip: None,
                },
            );
        } else {
            self.graph_layers.remove(&BACK_F_SECONDARY_LAYER_ID);
        }
        self.graph_object_layers.insert(object, owned_layers);

        // sub_43D750 applies sub_41D350 (primary/secondary) before
        // sub_41D440 (mask). If mask validation fails, the target keeps the
        // newly committed primary/secondary fields and the previous mask
        // fields, and it does not apply the new alpha. Preserve that staged
        // mutation instead of making 90:43 an all-or-nothing transaction.
        let mask_binding = if mask == -1 {
            None
        } else {
            let Some(generation) = self
                .graph_resources
                .get(&mask)
                .map(|resource| resource.generation)
            else {
                let _ = self.graph90_refresh_backf_primary(object);
                return Err(format!("mask bitmap #{mask} is not registered"));
            };
            let format = self.bitmap_formats.get(&mask).copied().unwrap_or(2);
            if format != 3 {
                let _ = self.graph90_refresh_backf_primary(object);
                return Err(format!(
                    "mask bitmap #{mask} has target format {format}, expected format 3"
                ));
            }
            Some((mask, generation))
        };
        let properties = self.graph_object_properties.entry(object).or_default();
        let Some(backf) = properties
            .background
            .as_mut()
            .and_then(|background| background.backf.as_mut())
        else {
            return Err("BackF object lost its subclass state".to_string());
        };
        backf.mask_resource_binding = mask_binding;
        // sub_41D440's mask==-1 fast path changes only +0x15c. The old
        // parameter/generation fields remain physically present but are
        // ignored while the handle is -1.
        if mask_binding.is_some() {
            backf.mask_parameter = mask_parameter;
        }
        Ok(())
    }

    fn graph90_backf_mask_control_value(
        properties: &RuntimeGraphObjectProperties,
        backf: crate::native_background::NativeBackFState,
    ) -> i32 {
        if backf.mask_control_enabled == 0 {
            return 0;
        }
        let transparency = properties.transparency_parameter();
        let mode_zero_parameter =
            ((properties.native.fixed_parameter_16_16 as u32 >> 16) & 0xffff) as i32;
        match backf.mask_control_mode {
            1 => 256 - transparency,
            2 => mode_zero_parameter,
            3 => 256 - mode_zero_parameter,
            _ => transparency,
        }
    }

    fn backf_resource_sig(&self, handle: i32) -> Option<BackfResourceSig> {
        let (key, rect) = self.resource_image_region(handle)?;
        Some(BackfResourceSig {
            key: key.to_string(),
            revision: self.graph_image_revision(key),
            rect_bits: [
                rect.x.to_bits(),
                rect.y.to_bits(),
                rect.width.to_bits(),
                rect.height.to_bits(),
            ],
        })
    }

    /// Rebuilds the renderer-facing BackF primary when the target takes a
    /// pixel path that cannot be represented by a single ordinary layer.
    /// The source resource itself is never modified: target generation checks
    /// continue to refer to the original bitmap handle.
    pub(super) fn graph90_refresh_backf_primary(
        &mut self,
        object: i32,
    ) -> std::result::Result<(), String> {
        if self.defer_backf_refresh {
            if !self.deferred_backf_objects.contains(&object) {
                self.deferred_backf_objects.push(object);
            }
            return Ok(());
        }
        let (background, transparency, extra_control) = {
            let Some(properties) = self.graph_object_properties.get(&object) else {
                return Ok(());
            };
            let Some(background) = properties.background else {
                return Ok(());
            };
            if background.class != NativeBackgroundClass::BackF {
                return Ok(());
            }
            let Some(backf) = background.backf else {
                return Err("BackF object lost its subclass state".to_string());
            };
            (
                background,
                properties.transparency_parameter(),
                Self::graph90_backf_mask_control_value(properties, backf),
            )
        };
        let Some(backf) = background.backf else {
            return Err("BackF object lost its subclass state".to_string());
        };
        let Some((primary, _generation)) = background.resource_binding else {
            return Ok(());
        };
        let (primary_x, primary_y) = match background.position {
            crate::native_background::NativeBackgroundPosition::BackFSource { x, y } => (x, y),
            _ => (0, 0),
        };
        let primary_format = self.bitmap_formats.get(&primary).copied().unwrap_or(2);
        let key = format!("runtime:backf:{object}:primary");
        let primary_sig = self.backf_resource_sig(primary);

        let clear_backf_layer = |this: &mut Self| {
            this.backf_primary_cache.remove(&object);
            this.graph_layers.remove(&object);
            if let Some(layers) = this.graph_object_layers.get_mut(&object) {
                layers.remove(&object);
            }
        };

        let sync_runtime_layer = |this: &mut Self, width: u32, height: u32, key: String| {
            if let Some(layer) = this.graph_layers.get_mut(&object) {
                layer.key = key;
                layer.src_x = 0.0;
                layer.src_y = 0.0;
                layer.width = width as f32;
                layer.height = height as f32;
            }
        };

        let runtime_result: Option<(DecodedImage, Option<BackfPrimaryCache>)> =
            if let Some((mask, _generation)) = backf.mask_resource_binding {
                if primary_format != 1 {
                    let mode = BackfModeSig::MaskedOtherFormat;
                    if let (Some(psig), Some(cached)) =
                        (primary_sig.as_ref(), self.backf_primary_cache.get(&object))
                        && cached.primary == *psig
                        && cached.primary_format == primary_format
                        && cached.mode == mode
                        && self.graph_images.contains_key(&key)
                    {
                        let (w, h) = (cached.width, cached.height);
                        sync_runtime_layer(self, w, h, key);
                        return Ok(());
                    }
                    let existing = self.graph_images.remove(&key);
                    let Some(primary_image) = self.graph_bitmap_pixels(primary) else {
                        clear_backf_layer(self);
                        return Ok(());
                    };
                    let mut out = match existing {
                        Some(mut buf)
                            if buf.width == primary_image.width
                                && buf.height == primary_image.height
                                && buf.rgba.len() == primary_image.rgba.len() =>
                        {
                            buf.rgba.copy_from_slice(&primary_image.rgba);
                            buf
                        }
                        _ => primary_image.into_owned(),
                    };
                    for pixel in out.rgba.as_chunks_mut::<4>().0 {
                        pixel[3] = 0;
                    }
                    let cache_entry = primary_sig.map(|psig| BackfPrimaryCache {
                        primary: psig,
                        primary_format,
                        mode,
                        width: out.width,
                        height: out.height,
                        rgb_preserved: false,
                    });
                    Some((out, cache_entry))
                } else {
                    let mask_sig = self.backf_resource_sig(mask);
                    let mode = BackfModeSig::MaskedFormat1 {
                        mask: mask_sig.clone(),
                        primary_x,
                        primary_y,
                        mask_parameter: backf.mask_parameter,
                        transparency,
                        extra_control,
                    };
                    if let (Some(psig), Some(cached)) =
                        (primary_sig.as_ref(), self.backf_primary_cache.get(&object))
                        && cached.primary == *psig
                        && cached.primary_format == primary_format
                        && cached.mode == mode
                        && mask_sig.is_some()
                        && self.graph_images.contains_key(&key)
                    {
                        let (w, h) = (cached.width, cached.height);
                        sync_runtime_layer(self, w, h, key);
                        return Ok(());
                    }
                    let rgb_already_baked = match (
                        primary_sig.as_ref(),
                        self.backf_primary_cache.get(&object),
                    ) {
                        (Some(psig), Some(cached)) => {
                            cached.rgb_preserved && cached.primary == *psig
                        }
                        _ => false,
                    };
                    let existing = self.graph_images.remove(&key);
                    let reuse_rgb = rgb_already_baked
                        && existing.as_ref().is_some_and(|buf| {
                            self.resource_image_region(primary).is_some_and(|(_, r)| {
                                buf.width == r.width as u32 && buf.height == r.height as u32
                            })
                        });
                    let mut out = if reuse_rgb {
                        existing.expect("checked above")
                    } else {
                        let Some(primary_image) = self.graph_bitmap_pixels(primary) else {
                            clear_backf_layer(self);
                            return Ok(());
                        };
                        match existing {
                            Some(mut buf)
                                if buf.width == primary_image.width
                                    && buf.height == primary_image.height
                                    && buf.rgba.len() == primary_image.rgba.len() =>
                            {
                                buf.rgba.copy_from_slice(&primary_image.rgba);
                                buf
                            }
                            _ => primary_image.into_owned(),
                        }
                    };
                    let Some(mask_image) = self.graph_bitmap_pixels(mask) else {
                        clear_backf_layer(self);
                        return Ok(());
                    };
                    let mut alpha_lut = [0u8; 256];
                    for mask_byte in 0..256usize {
                        let weight = backf_mask_weight(
                            mask_byte as u8,
                            backf.mask_parameter,
                            transparency,
                            extra_control,
                        );
                        alpha_lut[mask_byte] = ((u32::from(weight) * 255 + 128) >> 8).min(255) as u8;
                    }
                    let dst_w = out.width as usize;
                    let dst_h = out.height as usize;
                    let mask_w = mask_image.width as usize;
                    let mask_h = mask_image.height as usize;
                    if primary_x == 0 && primary_y == 0 && mask_w == dst_w && mask_h == dst_h {
                        let dst_px = out.rgba.as_chunks_mut::<4>().0;
                        let mask_px = mask_image.rgba.as_chunks::<4>().0;
                        for (dst, m) in dst_px.iter_mut().zip(mask_px.iter()) {
                            dst[3] = alpha_lut[usize::from(m[3])];
                        }
                    } else {
                        let dst_px = out.rgba.as_chunks_mut::<4>().0;
                        let mask_px = mask_image.rgba.as_chunks::<4>().0;
                        let x_lo = primary_x.clamp(0, dst_w as i32) as usize;
                        let x_hi = (primary_x.saturating_add(mask_w as i32))
                            .clamp(x_lo as i32, dst_w as i32)
                            as usize;
                        let mask_x_start = (x_lo as i32 - primary_x) as usize;
                        for y in 0..dst_h {
                            let dst_row = &mut dst_px[y * dst_w..(y + 1) * dst_w];
                            let dest_y = y as i32 - primary_y;
                            if dest_y >= 0 && (dest_y as usize) < mask_h && x_lo < x_hi {
                                for dst in &mut dst_row[..x_lo] {
                                    dst[3] = 0;
                                }
                                let mask_row =
                                    &mask_px[(dest_y as usize) * mask_w..(dest_y as usize + 1) * mask_w];
                                let mask_slice =
                                    &mask_row[mask_x_start..mask_x_start + (x_hi - x_lo)];
                                for (dst, m) in dst_row[x_lo..x_hi].iter_mut().zip(mask_slice.iter())
                                {
                                    dst[3] = alpha_lut[usize::from(m[3])];
                                }
                                for dst in &mut dst_row[x_hi..] {
                                    dst[3] = 0;
                                }
                            } else {
                                for dst in dst_row {
                                    dst[3] = 0;
                                }
                            }
                        }
                    }
                    let cache_entry = primary_sig.map(|psig| BackfPrimaryCache {
                        primary: psig,
                        primary_format,
                        mode,
                        width: out.width,
                        height: out.height,
                        rgb_preserved: true,
                    });
                    Some((out, cache_entry))
                }
            } else if let Some(NativeBackgroundSecondaryResource::Sentinel(sentinel)) =
                background.secondary_resource_binding
            {
                let toward_white = sentinel == 0x7001;
                let needs_black_fade = matches!(sentinel, 0x7000) || transparency != 0;
                if primary_format != 1 || !(toward_white || needs_black_fade) {
                    if self.graph_bitmap_pixels(primary).is_none() {
                        clear_backf_layer(self);
                        return Ok(());
                    }
                    None
                } else {
                    let mode = BackfModeSig::Sentinel {
                        sentinel,
                        transparency,
                    };
                    if let (Some(psig), Some(cached)) =
                        (primary_sig.as_ref(), self.backf_primary_cache.get(&object))
                        && cached.primary == *psig
                        && cached.primary_format == primary_format
                        && cached.mode == mode
                        && self.graph_images.contains_key(&key)
                    {
                        let (w, h) = (cached.width, cached.height);
                        sync_runtime_layer(self, w, h, key);
                        return Ok(());
                    }
                    let existing = self.graph_images.remove(&key);
                    let Some(primary_image) = self.graph_bitmap_pixels(primary) else {
                        clear_backf_layer(self);
                        return Ok(());
                    };
                    let inverse = 256 - transparency;
                    let bias = if toward_white {
                        (255 * transparency) >> 8
                    } else {
                        0
                    };
                    let mut rgb_lut = [0u8; 256];
                    for c in 0..256usize {
                        rgb_lut[c] = ((((c as i32) * inverse) >> 8) + bias).clamp(0, 255) as u8;
                    }
                    let mut out = match existing {
                        Some(buf)
                            if buf.width == primary_image.width
                                && buf.height == primary_image.height
                                && buf.rgba.len() == primary_image.rgba.len() =>
                        {
                            buf
                        }
                        _ => DecodedImage {
                            width: primary_image.width,
                            height: primary_image.height,
                            rgba: vec![0; primary_image.rgba.len()],
                        },
                    };
                    let dst_px = out.rgba.as_chunks_mut::<4>().0;
                    let src_px = primary_image.rgba.as_chunks::<4>().0;
                    for (dst, src) in dst_px.iter_mut().zip(src_px.iter()) {
                        dst[0] = rgb_lut[usize::from(src[0])];
                        dst[1] = rgb_lut[usize::from(src[1])];
                        dst[2] = rgb_lut[usize::from(src[2])];
                        dst[3] = 0xff;
                    }
                    let cache_entry = primary_sig.map(|psig| BackfPrimaryCache {
                        primary: psig,
                        primary_format,
                        mode,
                        width: out.width,
                        height: out.height,
                        rgb_preserved: false,
                    });
                    Some((out, cache_entry))
                }
            } else {
                let secondary_format = match background.secondary_resource_binding {
                    Some(NativeBackgroundSecondaryResource::Bitmap { handle, .. }) => {
                        self.bitmap_formats.get(&handle).copied().unwrap_or(2)
                    }
                    _ => 2,
                };
                if primary_format == 1 && secondary_format != 1 {
                    let mode = BackfModeSig::OpaqueView;
                    if let (Some(psig), Some(cached)) =
                        (primary_sig.as_ref(), self.backf_primary_cache.get(&object))
                        && cached.primary == *psig
                        && cached.primary_format == primary_format
                        && cached.mode == mode
                        && self.graph_images.contains_key(&key)
                    {
                        let (w, h) = (cached.width, cached.height);
                        sync_runtime_layer(self, w, h, key);
                        return Ok(());
                    }
                    let Some(primary_image) = self.graph_bitmap_pixels(primary) else {
                        clear_backf_layer(self);
                        return Ok(());
                    };
                    let needs_opaque_view = primary_image
                        .rgba
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .any(|pixel| pixel[3] != 0xff);
                    if needs_opaque_view {
                        let mut out = primary_image.into_owned();
                        for pixel in out.rgba.as_chunks_mut::<4>().0 {
                            pixel[3] = 0xff;
                        }
                        let cache_entry = primary_sig.map(|psig| BackfPrimaryCache {
                            primary: psig,
                            primary_format,
                            mode,
                            width: out.width,
                            height: out.height,
                            rgb_preserved: false,
                        });
                        Some((out, cache_entry))
                    } else {
                        None
                    }
                } else {
                    if self.graph_bitmap_pixels(primary).is_none() {
                        clear_backf_layer(self);
                        return Ok(());
                    }
                    None
                }
            };

        if let Some((image, cache_entry)) = runtime_result {
            let width = image.width;
            let height = image.height;
            self.store_graph_image(key.clone(), image);
            if let Some(cache_entry) = cache_entry {
                self.backf_primary_cache.insert(object, cache_entry);
            } else {
                self.backf_primary_cache.remove(&object);
            }
            sync_runtime_layer(self, width, height, key);
        } else {
            self.backf_primary_cache.remove(&object);
            // Restore the original primary resource when no special pixel
            // path is active (normal secondary + no mask, or zero-alpha
            // -1/0x7fff sentinel).
            let Some((key, source)) = self
                .resource_image_region(primary)
                .map(|(key, source)| (key.to_string(), source))
            else {
                clear_backf_layer(self);
                return Ok(());
            };
            let Some(layer) = self.graph_layers.get_mut(&object) else {
                return Ok(());
            };
            layer.key = key;
            layer.src_x = source.x;
            layer.src_y = source.y;
            layer.width = source.width;
            layer.height = source.height;
        }
        Ok(())
    }

    fn graph90_sync_backn_layer(&mut self, object: i32, resource: i32) -> bool {
        let generation = self
            .graph_resources
            .get(&resource)
            .map(|resource| resource.generation);
        let Some((key, source)) = self
            .resource_image_region(resource)
            .map(|(key, source)| (key.to_string(), source))
        else {
            return false;
        };
        let properties = self.graph_object_properties.entry(object).or_default();
        properties.format_resource = Some(resource);
        if let Some(background) = properties.background.as_mut() {
            background.resource_binding = generation.map(|generation| (resource, generation));
        }
        let z = properties.native.priority as i32;
        self.graph_object_layers
            .entry(object)
            .or_default()
            .insert(object);
        self.display_tree.set_chain_depth(object, z);
        self.graph_layers.insert(
            object,
            RuntimeGraphLayer {
                hit_id: object,
                owner_object: Some(object),
                key,
                target_surface: None,
                x: 0.0,
                y: 0.0,
                width: source.width,
                height: source.height,
                src_x: source.x,
                src_y: source.y,
                opacity: 1.0,
                z,
                enabled: true,
                draw_enabled: true,
                transform_x: 0.0,
                transform_y: 0.0,
                transform_z: 0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_degrees: 0.0,
                clip: None,
            },
        );
        true
    }

    fn graph90_sync_backb_layers(&mut self, object: i32, primary: i32, secondary: i32) -> bool {
        let secondary = self.graph90_background_secondary(secondary);
        let Some(primary_generation) = self
            .graph_resources
            .get(&primary)
            .map(|resource| resource.generation)
        else {
            return false;
        };
        let Some((primary_key, primary_source)) = self
            .resource_image_region(primary)
            .map(|(key, source)| (key.to_string(), source))
        else {
            return false;
        };
        let (secondary_binding, secondary_image) = match secondary {
            0x7000 | 0x7001 => (NativeBackgroundSecondaryResource::Sentinel(secondary), None),
            _ => {
                let Some(generation) = self
                    .graph_resources
                    .get(&secondary)
                    .map(|resource| resource.generation)
                else {
                    return false;
                };
                let Some((key, source)) = self
                    .resource_image_region(secondary)
                    .map(|(key, source)| (key.to_string(), source))
                else {
                    return false;
                };
                (
                    NativeBackgroundSecondaryResource::Bitmap {
                        handle: secondary,
                        generation,
                    },
                    Some((key, source)),
                )
            }
        };

        let properties = self.graph_object_properties.entry(object).or_default();
        properties.format_resource = Some(primary);
        if let Some(background) = properties.background.as_mut() {
            background.resource_binding = Some((primary, primary_generation));
            background.secondary_resource_binding = Some(secondary_binding);
        }
        let z = properties.native.priority as i32;
        self.display_tree.set_chain_depth(object, z);
        let mut owned_layers = BTreeSet::from([object]);
        self.graph_layers.insert(
            object,
            RuntimeGraphLayer {
                hit_id: object,
                owner_object: Some(object),
                key: primary_key,
                target_surface: None,
                x: 0.0,
                y: 0.0,
                width: primary_source.width,
                height: primary_source.height,
                src_x: primary_source.x,
                src_y: primary_source.y,
                opacity: 1.0,
                z,
                enabled: true,
                draw_enabled: true,
                transform_x: 0.0,
                transform_y: 0.0,
                transform_z: 0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_degrees: 0.0,
                clip: None,
            },
        );
        if let Some((key, source)) = secondary_image {
            owned_layers.insert(BACK_B_SECONDARY_LAYER_ID);
            self.graph_layers.insert(
                BACK_B_SECONDARY_LAYER_ID,
                RuntimeGraphLayer {
                    hit_id: object,
                    owner_object: Some(object),
                    key,
                    target_surface: None,
                    x: 0.0,
                    y: 0.0,
                    width: source.width,
                    height: source.height,
                    src_x: source.x,
                    src_y: source.y,
                    opacity: 1.0,
                    z,
                    enabled: true,
                    draw_enabled: true,
                    transform_x: 0.0,
                    transform_y: 0.0,
                    transform_z: 0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_degrees: 0.0,
                    clip: None,
                },
            );
        } else {
            self.graph_layers.remove(&BACK_B_SECONDARY_LAYER_ID);
        }
        self.graph_object_layers.insert(object, owned_layers);
        true
    }

    fn graph90_back_resource_matches_screen(&self, resource: i32) -> bool {
        if !self.graph_resources.contains_key(&resource) {
            return false;
        }
        let Some((_key, source)) = self.resource_image_region(resource) else {
            return false;
        };
        let width = self.screen_width.max(1) as f32;
        let height = self.screen_height.max(1) as f32;
        if source.width != width || source.height != height {
            return false;
        }
        match (
            self.bitmap_formats.get(&resource),
            self.bitmap_formats.get(&NATIVE_SCREEN_BITMAP),
        ) {
            (Some(resource), Some(screen)) => resource == screen,
            _ => true,
        }
    }

    fn graph90_sync_backs_layers(
        &mut self,
        object: i32,
        resources: [i32; 4],
        x: i32,
        y: i32,
    ) -> bool {
        if !resources
            .into_iter()
            .all(|resource| self.graph90_back_resource_matches_screen(resource))
        {
            return false;
        }
        let bindings =
            resources.map(|resource| (resource, self.graph_resources[&resource].generation));
        let properties = self.graph_object_properties.entry(object).or_default();
        properties.format_resource = Some(resources[0]);
        if let Some(background) = properties.background.as_mut() {
            background.resource_binding = Some(bindings[0]);
            background.quad_resource_bindings = Some(bindings);
        }
        self.graph90_layout_backs_layers(object, x, y);
        true
    }

    fn graph90_layout_backs_layers(&mut self, object: i32, x: i32, y: i32) {
        let Some(bindings) = self
            .graph_object_properties
            .get(&object)
            .and_then(|properties| properties.background)
            .and_then(|background| background.quad_resource_bindings)
        else {
            return;
        };
        let resources = bindings.map(|(resource, _generation)| resource);
        let Some(images) = resources
            .into_iter()
            .map(|resource| {
                self.resource_image_region(resource)
                    .map(|(key, source)| (key.to_string(), source))
            })
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        let width = self.screen_width.max(1);
        let height = self.screen_height.max(1);
        let quadrants = [
            (0, 0, x, y, width - x, height - y),
            (width - x, 0, 0, y, x, height - y),
            (0, height - y, x, 0, width - x, y),
            (width - x, height - y, 0, 0, x, y),
        ];
        let z = self.graph_object_properties[&object].native.priority as i32;
        let layer_ids = [
            object,
            BACK_S_ADDITIONAL_LAYER_IDS[0],
            BACK_S_ADDITIONAL_LAYER_IDS[1],
            BACK_S_ADDITIONAL_LAYER_IDS[2],
        ];
        self.display_tree.set_chain_depth(object, z);
        self.graph_object_layers
            .insert(object, layer_ids.into_iter().collect());
        for (index, layer_id) in layer_ids.into_iter().enumerate() {
            let (dest_x, dest_y, source_x, source_y, draw_width, draw_height) = quadrants[index];
            let (key, source) = &images[index];
            self.graph_layers.insert(
                layer_id,
                RuntimeGraphLayer {
                    hit_id: object,
                    owner_object: Some(object),
                    key: key.clone(),
                    target_surface: None,
                    x: dest_x as f32,
                    y: dest_y as f32,
                    width: draw_width as f32,
                    height: draw_height as f32,
                    src_x: source.x + source_x as f32,
                    src_y: source.y + source_y as f32,
                    opacity: 1.0,
                    z,
                    enabled: true,
                    draw_enabled: true,
                    transform_x: 0.0,
                    transform_y: 0.0,
                    transform_z: 0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_degrees: 0.0,
                    clip: None,
                },
            );
        }
    }

    pub(super) fn graph90_refresh_background_screen_layout(&mut self) {
        let backs = self
            .graph_object_properties
            .iter()
            .filter_map(|(&object, properties)| {
                let background = properties.background?;
                (background.class == NativeBackgroundClass::BackS).then(|| {
                    background
                        .integer_position()
                        .map(|position| (object, position))
                })?
            })
            .collect::<Vec<_>>();
        for (object, (x, y)) in backs {
            self.graph90_layout_backs_layers(object, x, y);
        }
    }

    /// Shared Sprite rebuild (old sub_4272F0; BGI 1.622 sub_427670).
    /// Both Graph90:57 and property 0x10 use this path. Inert modes succeed
    /// without looking up the bitmap. A rebuild must update the stored mode
    /// arguments too, since later vtable setters rebuild from that state.
    pub(super) fn graph90_replace_sprite_primary(
        &mut self,
        object: i32,
        bitmap: i32,
    ) -> std::result::Result<bool, ()> {
        let mode = self.graph90_sprite_mode(object).ok_or(())?;
        if !matches!(mode, 0 | 2 | 5 | 6) {
            return Ok(false);
        }
        if self.query_bitmap_info(bitmap).is_none() {
            return Err(());
        }
        if mode == 0 {
            let position = self
                .graph_native_base_position(object)
                .map(|(x, y)| (x as f32, y as f32));
            self.graph_object_properties
                .entry(object)
                .or_default()
                .format_resource = Some(bitmap);
            self.graph_transition_nodes.remove(&object);
            return self
                .graph90_sync_sprite_primary_layer(object, bitmap, position)
                .then_some(true)
                .ok_or(());
        }
        let (selector, argc) = match mode {
            2 => (0x59, 13),
            5 => (0x5C, 17),
            _ => (0x5D, 20),
        };
        let mut args = self
            .graph90_recorded_source_args(object, selector, argc)
            .ok_or(())?;
        if mode == 2 {
            if let Some((x, y)) = self.graph_native_base_position(object) {
                args[1] = x;
                args[2] = y;
            }
            args[3] = bitmap;
            if let Some(properties) = self.graph_object_properties.get(&object) {
                if let Some(&(x, y)) = properties.properties.get(&0x40) {
                    args[4] = x;
                    args[5] = y;
                }
                if let Some(&(rotation, _)) = properties.properties.get(&0x41) {
                    args[6] = rotation;
                }
            }
        } else {
            let properties = self.graph_object_properties.get(&object).ok_or(())?;
            args[1] = properties.native.fixed_position_x_16_16;
            args[2] = properties.native.fixed_position_y_16_16;
            args[3] = properties.native.fixed_position_z_16_16;
            args[4] = bitmap;
            args[5] = -1;
            args[6] = 0;
            args[7] = -1;
        }
        let properties = self.graph_object_properties.entry(object).or_default();
        properties.format_resource = Some(bitmap);
        if matches!(mode, 5 | 6) {
            for (suffix, value) in [
                ("secondary-bitmap", -1),
                ("transition-value", 0),
                ("transition-current", 0),
                ("secondary-parameter", -1),
            ] {
                properties
                    .named_properties
                    .insert(format!("mode{mode}-{suffix}"), value);
            }
        }
        self.graph_transition_nodes.remove(&object);
        // Persist before reprojecting: geometry queries and later moves use
        // the same primary and cleared secondary as the native sprite.
        self.graph90_record_call(object, selector, &args);
        self.native_projection_mips.remove(&object);
        if mode==6 {self.native_mode6_rasters.remove(&object);}
        let rebuilt = match mode {
            2 => self.graph90_sync_mode2_primary_layer(&args),
            5 => self.graph90_sync_mode5_primary_layer(&args),
            _ => self.graph90_sync_mode6_primary_layer(&args),
        };
        rebuilt.then_some(true).ok_or(())
    }

    fn graph90_sync_sprite_primary_layer(
        &mut self,
        object: i32,
        resource: i32,
        configured_position: Option<(f32, f32)>,
    ) -> bool {
        let Some((key, source)) = self
            .resource_image_region(resource)
            .map(|(key, source)| (key.to_string(), source))
        else {
            return false;
        };
        let properties = self.graph_object_properties.entry(object).or_default();
        let (x, y) = configured_position
            .or_else(|| {
                self.graph_layers
                    .get(&object)
                    .map(|layer| (layer.x, layer.y))
            })
            .unwrap_or((
                properties.native.position_x as f32,
                properties.native.position_y as f32,
            ));
        let z = properties.native.priority as i32;
        // `RuntimeGraphLayer::enabled` is a host/materialization-local gate.
        // Native CDspObj visibility is evaluated dynamically by
        // `object_enabled_for_layer()` from the separate +0x04 enabled and
        // +0x14 draw-enabled fields. Caching either native gate here makes a
        // bitmap replacement performed while hidden permanently latch the
        // materialized layer off until some later rebuild.
        let layer_enabled = true;

        self.display_tree
            .register(object, NativeDisplayKind::Sprite);
        self.display_tree.set_local_position(object, x, y);
        self.display_tree.set_chain_depth(object, z);
        self.graph_object_layers
            .entry(object)
            .or_default()
            .insert(object);
        let layer = self
            .graph_layers
            .entry(object)
            .or_insert_with(|| RuntimeGraphLayer {
                hit_id: object,
                owner_object: Some(object),
                key: key.clone(),
                target_surface: None,
                x,
                y,
                width: source.width,
                height: source.height,
                src_x: source.x,
                src_y: source.y,
                opacity: 1.0,
                z,
                enabled: layer_enabled,
                draw_enabled: true,
                transform_x: 0.0,
                transform_y: 0.0,
                transform_z: 0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_degrees: 0.0,
                clip: None,
            });
        layer.hit_id = object;
        layer.owner_object = Some(object);
        layer.key = key;
        layer.x = x;
        layer.y = y;
        layer.width = source.width;
        layer.height = source.height;
        layer.src_x = source.x;
        layer.src_y = source.y;
        layer.z = z;
        layer.enabled = layer_enabled;
        true
    }

    fn graph90_sync_mode2_primary_layer(&mut self, args: &[i32]) -> bool {
        if args.len() != 13 {
            return false;
        }
        let object = args[0];
        let resource = args[3];
        let Some((_, resource_region)) = self.resource_image_region(resource) else {
            return false;
        };

        // Current target sub_4275B0 does not interpret args 4..9 as a source
        // rectangle and destination extent. It configures an affine transform
        // over the *entire* bitmap:
        //   args[4]/[5] -> pixel transform/pivot terms, converted to 16.16
        //   args[6]     -> signed 16.16 rotation in degrees
        //   args[7]/[8] -> signed 16.16 X/Y stretch ratios
        //   args[9]     -> raster/blit flag stored at Sprite+0x280
        // sub_4291E0/sub_429220 then compute a raster-origin offset and
        // sub_4281E0 draws at ordinary object position minus that origin.
        //
        // The portable quad renderer can represent the same ordinary affine
        // geometry for positive stretch ratios by converting the target pivot
        // transform into an equivalent center-rotated quad. This preserves the
        // critical distinction between CDspObj position (args 1/2) and raster
        // top-left; it deliberately does not invent source cropping.
        let scale_x = args[7] as f32 / 65_536.0;
        let scale_y = args[8] as f32 / 65_536.0;
        if !scale_x.is_finite() || !scale_y.is_finite() || scale_x <= 0.0 || scale_y <= 0.0 {
            return false;
        }
        let rotation_degrees = args[6] as f32 / 65_536.0;
        let pivot_x = args[4] as f32;
        let pivot_y = args[5] as f32;
        let source_width = resource_region.width.max(0.0);
        let source_height = resource_region.height.max(0.0);
        if source_width <= 0.0 || source_height <= 0.0 {
            return false;
        }

        if !self.graph90_sync_sprite_primary_layer(
            object,
            resource,
            Some((args[1] as f32, args[2] as f32)),
        ) {
            return false;
        }

        let source_center_x = source_width * 0.5;
        let source_center_y = source_height * 0.5;
        let local_center_x = (source_center_x - pivot_x) * scale_x;
        let local_center_y = (source_center_y - pivot_y) * scale_y;
        let radians = rotation_degrees.to_radians();
        let (sin, cos) = radians.sin_cos();
        let rotated_center_x = local_center_x * cos - local_center_y * sin;
        let rotated_center_y = local_center_x * sin + local_center_y * cos;
        let world_center_x = args[1] as f32 + pivot_x + rotated_center_x;
        let world_center_y = args[2] as f32 + pivot_y + rotated_center_y;
        let destination_width = source_width * scale_x;
        let destination_height = source_height * scale_y;

        if let Some(layer) = self.graph_layers.get_mut(&object) {
            layer.src_x = resource_region.x;
            layer.src_y = resource_region.y;
            layer.width = source_width;
            layer.height = source_height;
            layer.scale_x = scale_x;
            layer.scale_y = scale_y;
            layer.rotation_degrees = rotation_degrees;
            // Runtime renderer rotates around the destination quad center.
            // Choose the unrotated top-left so that this center equals the
            // target transform of the source bitmap center about args[4]/[5].
            layer.x = world_center_x - destination_width * 0.5;
            layer.y = world_center_y - destination_height * 0.5;
        }
        let raster_x = world_center_x - destination_width * 0.5;
        let raster_y = world_center_y - destination_height * 0.5;
        let properties = self.graph_object_properties.entry(object).or_default();
        properties.native.position_x = args[1];
        properties.native.position_y = args[2];
        // sub_4281E0 obtains the ordinary composite position and subtracts
        // Sprite+0x2DC/+0x2E0 for mode 2. Preserve that separation so a later
        // vtable+0x28 position animation moves the object anchor without
        // discarding its affine raster origin.
        properties.named_properties.insert(
            "mode2-origin-offset-x".to_string(),
            (args[1] as f32 - raster_x).round() as i32,
        );
        properties.named_properties.insert(
            "mode2-origin-offset-y".to_string(),
            (args[2] as f32 - raster_y).round() as i32,
        );
        true
    }

    fn graph90_sync_mode3_primary_layer(&mut self, args: &[i32]) -> bool {
        if args.len() != 10 {
            return false;
        }
        self.graph90_sync_sprite_primary_layer(
            args[0],
            args[3],
            Some((args[1] as f32, args[2] as f32)),
        )
    }

    fn graph90_bind_vm_effect(&mut self,object:i32,primary:i32,vector:i32) {
        let bindings=[primary,vector].map(|bitmap|(bitmap,self.graph_resources.get(&bitmap).map_or(0,|r|r.generation)));
        self.native_vm_effect_bindings.insert(object,bindings);
    }

    pub(super) fn graph90_set_vm_wave_window(&mut self, object: i32, alpha: i32, offset: i32) -> std::result::Result<(), i32> {
        let properties = self.graph_object_properties.get(&object).ok_or(254)?;
        let back = self.graph90_background_class(object) == Some(NativeBackgroundClass::BackRpl);
        if !back && properties.named_properties.get("target-object-mode") != Some(&4) { return Ok(()); }
        let get = |name: &str| properties.named_properties.get(name).copied().unwrap_or(0);
        let slot = get(if back { "target-record-pointer" } else { "mode4-record-pointer" });
        let count = get(if back { "target-record-count" } else { "mode4-record-count" });
        let alpha = if alpha as u32 <= 256 { alpha } else { properties.alpha_parameter() };
        if self.effects.vm_wave_samples(slot,count,offset,alpha).is_none() { return Err(254); }
        let properties = self.graph_object_properties.get_mut(&object).unwrap();
        properties.properties.insert(0x100,(alpha,offset));
        properties.set_alpha_parameter(alpha);
        self.graph90_refresh_vm_effect(object).map_err(|_| 254)?;
        Ok(())
    }

    pub(super) fn graph90_refresh_vm_effect(&mut self, object: i32) -> std::result::Result<bool, String> {
        let Some(properties) = self.graph_object_properties.get(&object) else { return Ok(false); };
        let background = self.graph90_background_class(object) == Some(NativeBackgroundClass::BackRpl);
        let sprite = !background && properties.named_properties.get("target-object-mode") == Some(&4);
        if !background && !sprite { return Ok(false); }
        let get = |name: &str| properties.named_properties.get(name).copied().unwrap_or(0);
        let primary = properties.format_resource.ok_or("missing VM primary bitmap")?;
        let vector = get(if background { "target-auxiliary-resource" } else { "mode4-effect-resource" });
        let count = get(if background { "target-record-count" } else { "mode4-record-count" });
        let slot = get(if background { "target-record-pointer" } else { "mode4-record-pointer" });
        let alpha = properties.alpha_parameter();
        let offset = properties.properties.get(&0x100).map_or(0, |v| v.1);
        let filter = background && properties.properties.get(&255).is_some_and(|v| v.0 != 0);
        let origin = if background { properties.background.and_then(|b| b.integer_position()).map(|(x,y)| [x,y]).unwrap_or([0,0]) } else { [0,0] };
        let source_info = self.query_bitmap_info(primary).ok_or("missing VM primary bitmap")?;
        let vector_info = self.query_bitmap_info(vector).ok_or("missing VM vector bitmap")?;
        if vector_info.format != 6 { return Err("VM auxiliary bitmap must have format 6".into()); }
        let size = if background { [self.screen_width.max(1) as u32, self.screen_height.max(1) as u32] } else { [source_info.width,source_info.height] };
        if (background && (vector_info.width < size[0] || vector_info.height < size[1])) || (!background && (vector_info.width != size[0] || vector_info.height != size[1])) { return Err("VM vector bitmap dimensions do not match the drawable".into()); }
        let waves = self.effects.vm_wave_samples(slot,count,offset,alpha).ok_or("VM wave slot is absent or too short")?;
        let source = self.graph_bitmap_image(primary).ok_or("missing VM primary pixels")?;
        let image = self.effects.warp_vector_map(vector,&source,&waves,origin,size,!background,filter).ok_or("missing VM vector pixels")?;
        let key = format!("runtime:vm-effect:{object}");
        if self.graph_images.get(&key) == Some(&image) && self.graph_layers.get(&object).is_some_and(|l| l.key == key) { return Ok(true); }
        let width = image.width as f32;
        let height = image.height as f32;
        self.store_graph_image(key.clone(),image);
        if background {
            let saved = self.graph_object_properties[&object].background;
            self.graph90_sync_primary_layer(object,primary,0,0);
            self.graph_object_properties.get_mut(&object).unwrap().background = saved;
        }
        if let Some(layer) = self.graph_layers.get_mut(&object) {
            layer.key=key; layer.src_x=0.0; layer.src_y=0.0; layer.width=width; layer.height=height;
        }
        self.graph_redraw_requested=Some(false);
        Ok(true)
    }

    fn graph90_sync_mode4_primary_layer(&mut self, args: &[i32]) -> bool {
        if args.len() != 10 {
            return false;
        }
        self.graph90_sync_sprite_primary_layer(
            args[0],
            args[3],
            Some((args[1] as f32, args[2] as f32)),
        )
    }

    /// sub_41B4C0 resolves the mode-5/mode-6 transform vector by adding
    /// CDspObj +0x4C/+0x50/+0x54, +0x5C/+0x60/+0x64 and
    /// +0x6C/+0x70/+0x74.  The latter two banks are Graph91:37 and 91:36;
    /// they participate before perspective projection and must not be applied
    /// later as an ordinary renderer translation.
    pub(super) fn graph90_resolve_projected_sprite_vector(
        &self,
        mut args: NativeMode5NodeArgs,
    ) -> NativeMode5NodeArgs {
        if let Some(transform) = self.graph91_object_transforms.get(&args.node_id) {
            args.position_x = args
                .position_x
                .wrapping_add(transform.primary_vector[0])
                .wrapping_add(transform.secondary_vector[0]);
            args.position_y = args
                .position_y
                .wrapping_add(transform.primary_vector[1])
                .wrapping_add(transform.secondary_vector[1]);
            args.position_z = args
                .position_z
                .wrapping_add(transform.primary_vector[2])
                .wrapping_add(transform.secondary_vector[2]);
        }
        args
    }

    fn graph90_sync_mode6_primary_layer(&mut self,args:&[i32])->bool {self.sync_mode6_raster(args)}

    pub(super) fn graph90_mode5_dynamic_state(&self, object: i32) -> NativeMode5DynamicState {
        let Some(properties) = self.graph_object_properties.get(&object) else {
            return NativeMode5DynamicState::default();
        };
        let pair = |property: u32| {
            properties
                .properties
                .get(&property)
                .copied()
                .unwrap_or((0, 0))
        };
        let (offset_delta_x_16_16, offset_delta_y_16_16) = pair(0x80);
        let (rotation_delta_16_16, uniform_scale_delta_16_16) = pair(0x81);
        let (scale_delta_x_16_16, scale_delta_y_16_16) = pair(0x82);
        let curve = pair(0x8f).0;
        // Property 0x60 -> sub_428540 stores HIWORD(arg0) at Sprite+0x300
        // and arg1 at +0x308. sub_4299A0 passes +0x308 to sub_429220
        // only while +0x300 is non-zero.
        let (packed_width_adjust_gate, width_adjust_value) = pair(0x60);
        let width_adjust_16_16 = if ((packed_width_adjust_gate as u32) >> 16) != 0 {
            width_adjust_value
        } else {
            0
        };
        let (raw_scale_x, raw_scale_y) = properties
            .properties
            .get(&0x42)
            .copied()
            .unwrap_or((0x10000, 0));
        let base_scale_x_16_16 = if raw_scale_x == 0 { 1 } else { raw_scale_x };
        let (base_scale_y_16_16, coupled_scale) = if raw_scale_y != 0 {
            (raw_scale_y, true)
        } else {
            (base_scale_x_16_16, false)
        };
        NativeMode5DynamicState {
            progress_8_24: properties.native.fixed_parameter_16_16,
            offset_delta_x_16_16,
            offset_delta_y_16_16,
            rotation_delta_16_16,
            scale_delta_x_16_16,
            scale_delta_y_16_16,
            uniform_scale_delta_16_16,
            curve,
            base_scale_x_16_16,
            base_scale_y_16_16,
            coupled_scale,
            width_adjust_16_16,
        }
    }

    fn graph90_sync_mode5_primary_layer(&mut self, args: &[i32]) -> bool {
        let Some(mut raw_mode5) = NativeMode5NodeArgs::from_source_args(args) else {
            return false;
        };
        // A failed rebuild must not leave renderer geometry from an earlier
        // mode-5 configuration attached to the reusable sprite handle.
        self.graph_mode5_render_states.remove(&raw_mode5.node_id);
        // Sprite property 0x40 replaces the constructor's integer base offset
        // pair; 0x41 replaces the base rotation and immediately rebuilds mode
        // 5 in the target. Keep the recorded constructor arguments immutable
        // and fold these virtual-property overrides only while projecting.
        if let Some(properties) = self.graph_object_properties.get(&raw_mode5.node_id) {
            if let Some((x, y)) = properties.properties.get(&0x40).copied() {
                raw_mode5.anchor_x = x;
                raw_mode5.anchor_y = y;
            }
            if let Some((rotation, _)) = properties.properties.get(&0x41).copied() {
                raw_mode5.rotation = rotation;
            }
        }
        let mode5 = self.graph90_resolve_projected_sprite_vector(raw_mode5);
        let Some((_, source)) = self.resource_image_region(mode5.resource_id) else {
            return false;
        };
        let (screen_width, screen_height) = if self.screen_width > 0 && self.screen_height > 0 {
            (self.screen_width, self.screen_height)
        } else {
            (1280, 720)
        };
        let use_graph_center = self
            .graph_object_properties
            .get(&mode5.node_id)
            .is_none_or(|properties| properties.native.use_graph_center != 0);
        let dynamic = self.graph90_mode5_dynamic_state(mode5.node_id);
        let geometry = mode5.screen_geometry_mode5_exact(
            source.width,
            source.height,
            screen_width as f32,
            screen_height as f32,
            self.graph_config.center,
            use_graph_center,
            dynamic,
        );

        let secondary = args.get(5).copied().unwrap_or(-1);
        let transition_value = self
            .graph_object_properties
            .get(&mode5.node_id)
            .and_then(|properties| {
                properties
                    .named_properties
                    .get("mode5-transition-current")
                    .copied()
            })
            .unwrap_or_else(|| args.get(6).copied().unwrap_or_default());

        // CDspObjSprite mode 5 does not draw `primary_bitmap` directly when
        // an optional secondary bitmap exists. sub_428E70 resolves both
        // descriptors and sub_40C0F0 builds the cache at sprite+0x220; the
        // case-5 draw path consumes that cache. Materialize the same logical
        // image before binding the renderer layer.
        if secondary != -1 {
            let primary_format = self.bitmap_formats.get(&mode5.resource_id).copied();
            let secondary_format = self.bitmap_formats.get(&secondary).copied();
            if primary_format != secondary_format || !matches!(primary_format, Some(1 | 2)) {
                tracing::warn!(
                    sprite = mode5.node_id,
                    primary = mode5.resource_id,
                    secondary,
                    ?primary_format,
                    ?secondary_format,
                    "mode-5 dual bitmap formats do not match the native cache path"
                );
                return false;
            }
            let p_dims = self.resource_image_region(mode5.resource_id).map(|(_, r)| (r.width as u32, r.height as u32));
            let s_dims = self.resource_image_region(secondary).map(|(_, r)| (r.width as u32, r.height as u32));
            if p_dims.is_none() || p_dims != s_dims {
                tracing::warn!(
                    sprite = mode5.node_id,
                    primary = mode5.resource_id,
                    secondary,
                    primary_size = ?p_dims,
                    secondary_size = ?s_dims,
                    "mode-5 dual bitmap dimensions do not match"
                );
                return false;
            }
        }

        let [anchor_x,anchor_y,angle,scale_x,scale_y]=mode5.mode5_transform_parameters(dynamic);
        let Some(mut prepared)=self.prepare_projected_source(mode5.node_id,mode5.resource_id,secondary,transition_value,scale_x as u32,true) else {
            self.graph_layers.remove(&mode5.node_id);
            return false;
        };
        let direct_level0_endpoint = secondary != -1
            && prepared.level == 0
            && !prepared.deformed
            && !self.debug_graph
            && (transition_value == 0 || transition_value == 256);
        let needs_level0_cache = secondary != -1
            && !direct_level0_endpoint
            && ((prepared.level == 0 && !prepared.deformed) || self.debug_graph);
        let mode5_cache = if needs_level0_cache {
            let primary_format = self.bitmap_formats.get(&mode5.resource_id).copied().unwrap_or_default();
            if let Some((pk, _)) = self.resource_image_region(mode5.resource_id).map(|(k, r)| (k.to_string(), r)) {
                self.ensure_graph_image_materialized(&pk);
            }
            if let Some((sk, _)) = self.resource_image_region(secondary).map(|(k, r)| (k.to_string(), r)) {
                self.ensure_graph_image_materialized(&sk);
            }
            let cache_key = format!("runtime:sprite-mode5:{}:cache", mode5.node_id);
            let mut cache_image = self.graph_images.remove(&cache_key).unwrap_or(DecodedImage {
                width: 0,
                height: 0,
                rgba: Vec::new(),
            });
            let blended = {
                let Some(primary_image) = self.graph_bitmap_pixels(mode5.resource_id) else {
                    return false;
                };
                let Some(secondary_image) = self.graph_bitmap_pixels(secondary) else {
                    return false;
                };
                crate::bitmap_blend::crossfade_cache_into(
                    &mut cache_image,
                    &primary_image,
                    &secondary_image,
                    primary_format,
                    transition_value,
                )
            };
            if !blended {
                return false;
            }
            if self.debug_graph {
                let mut nonzero_alpha = 0usize;
                let mut max_alpha = 0u8;
                for pixel in cache_image.rgba.as_chunks::<4>().0 {
                    if pixel[3] != 0 {
                        nonzero_alpha += 1;
                        max_alpha = max_alpha.max(pixel[3]);
                    }
                }
                let properties = self
                    .graph_object_properties
                    .entry(mode5.node_id)
                    .or_default();
                properties.named_properties.insert(
                    "mode5-cache-nonzero-alpha".to_string(),
                    nonzero_alpha.min(i32::MAX as usize) as i32,
                );
                properties
                    .named_properties
                    .insert("mode5-cache-max-alpha".to_string(), i32::from(max_alpha));
            }
            self.store_graph_image(cache_key.clone(), cache_image);
            Some(cache_key)
        } else {
            None
        };
        let vita_gpu_mip = if cfg!(target_os = "vita") && prepared.level > 0 && !prepared.deformed {
            prepared.image.take().map(|image| {
                let dims = (image.width, image.height);
                let cache_key = format!("runtime:sprite-mode5:{}:cache", mode5.node_id);
                self.store_graph_image(cache_key.clone(), image);
                (cache_key, dims)
            })
        } else {
            None
        };
        let rasterized=if vita_gpu_mip.is_none() && (prepared.level>0 || prepared.deformed) {
            let width=geometry.width as u32;
            let height=geometry.height as u32;
            if width==0 || height==0 || u64::from(width)*u64::from(height)>16*1024*1024 {return false;}
            let mut ax=(anchor_x >> prepared.level).wrapping_add(prepared.anchor_shift);
            let mut ay=anchor_y >> prepared.level;
            let sx=scale_x.wrapping_shl(prepared.level);
            let sy=scale_y.wrapping_shl(prepared.level);
            let mut temp=sx as u32;
            let mut n=1;
            while temp<65536 && temp!=0 && n<32 {
                let delta=if temp>=32768 {(65536-temp)>>n} else {32768>>n};
                ax=ax.wrapping_add(delta as i32);ay=ay.wrapping_add(delta as i32);
                temp=temp.wrapping_mul(2);n+=1;
            }
            let project=|p:i32| if mode5.project_position {((i64::from(p)*i64::from(mode5.perspective_scale_fixed()))>>16) as i32} else {p};
            let destination=[
                (geometry.origin_offset_x as i32).wrapping_shl(16).wrapping_add(project(mode5.position_x)&65535),
                (geometry.origin_offset_y as i32).wrapping_shl(16).wrapping_add(project(mode5.position_y)&65535),
            ];
            let Some(image) = prepared.image.as_ref() else { return false; };
            let raster=crate::native_effector::native_inverse_affine(image,[width,height],destination,[ax,ay,angle,sx,sy],mode5.interpolation);
            let key=format!("runtime:sprite-mode5-raster:{}",mode5.node_id);
            self.store_graph_image(key.clone(),raster);
            Some(key)
        }else{None};

        let display_resource = if direct_level0_endpoint && transition_value == 256 {
            secondary
        } else {
            mode5.resource_id
        };
        let synced = self.graph90_sync_sprite_primary_layer(
            mode5.node_id,
            display_resource,
            Some((geometry.x, geometry.y)),
        );
        if synced {
            self.graph_mode5_render_states.insert(
                mode5.node_id,
                RuntimeMode5RenderState {
                    local_affine_quad: geometry.local_affine_quad,
                    linear_sampling: mode5.interpolation,
                },
            );
            if let Some(layer) = self.graph_layers.get_mut(&mode5.node_id) {
                if let Some((cache_key, (mw, mh))) = vita_gpu_mip {
                    layer.key = cache_key;
                    layer.src_x = 0.0;
                    layer.src_y = 0.0;
                    layer.width = mw as f32;
                    layer.height = mh as f32;
                    layer.scale_x = geometry.width / (mw.max(1) as f32);
                    layer.scale_y = geometry.height / (mh.max(1) as f32);
                } else {
                    if let Some(cache_key) = mode5_cache {
                        layer.key = cache_key;
                        layer.src_x = 0.0;
                        layer.src_y = 0.0;
                    }
                    layer.scale_x = geometry.width / source.width.max(1.0);
                    layer.scale_y = geometry.height / source.height.max(1.0);
                }
                layer.rotation_degrees = geometry.rotation_degrees;
                if let Some(key)=rasterized {
                    layer.key=key;
                    layer.width=geometry.width;
                    layer.height=geometry.height;
                    layer.src_x=0.;layer.src_y=0.;
                    layer.scale_x=1.;layer.scale_y=1.;
                    layer.rotation_degrees=0.;
                }
                // Graph91:37/36 (+0x5C..+0x64 / +0x6C..+0x74) were
                // consumed by sub_41B4C0 before projection. Graph90:37/36 are
                // different fields: integer CDspObj offset banks at
                // +0x38/+0x3C and +0x40/+0x44. sub_41B260 adds those *after*
                // the projected ordinary position, so preserve them as the
                // renderer translation on every mode-5 resync.
                let native = self
                    .graph_object_properties
                    .get(&mode5.node_id)
                    .map(|properties| properties.native)
                    .unwrap_or_default();
                layer.transform_x = native
                    .primary_offset_x
                    .saturating_add(native.secondary_offset_x)
                    as f32;
                layer.transform_y = native
                    .primary_offset_y
                    .saturating_add(native.secondary_offset_y)
                    as f32;
                layer.transform_z = 0;
            }
            let properties = self
                .graph_object_properties
                .entry(mode5.node_id)
                .or_default();
            // +0x4C/+0x50/+0x54 retain the raw vtable+60 vector.  The
            // resolved mode5 value above additionally includes the +0x5C and
            // +0x6C vector banks and must not be written back here, otherwise
            // a later resync would add those banks twice.
            properties.native.fixed_position_x_16_16 = raw_mode5.position_x;
            properties.native.fixed_position_y_16_16 = raw_mode5.position_y;
            properties.native.fixed_position_z_16_16 = raw_mode5.position_z;
            // sub_429AF0 writes the ordinary CDspObj position separately
            // from the +0x4C/+0x50/+0x54 fixed-point vector.  Keep that
            // distinction: renderer raster placement uses ordinary position
            // minus the mode-5 origin offset, while later vtable+60 updates
            // continue from the fixed-point vector.
            properties.native.position_x = geometry.object_x.floor() as i32;
            properties.native.position_y = geometry.object_y.floor() as i32;
            properties.named_properties.insert(
                "mode5-origin-offset-x".to_string(),
                geometry.origin_offset_x.round() as i32,
            );
            properties.named_properties.insert(
                "mode5-origin-offset-y".to_string(),
                geometry.origin_offset_y.round() as i32,
            );
            properties.named_properties.insert(
                "mode5-perspective-scale-16-16".to_string(),
                (geometry.scale * 65_536.0).round() as i32,
            );
            properties
                .named_properties
                .insert("mode5-transition-current".to_string(), transition_value);
            self.display_tree.set_local_position(
                mode5.node_id,
                geometry.object_x,
                geometry.object_y,
            );
        }
        synced
    }

    /// Common state for the mode-5/mode-6 constructors.  The target reaches
    /// CDspObj vtable +60 (sub_41B370) here, so X/Y/Z are signed 16.16.  They
    /// must not pass through the ordinary +44 integer-pixel position setter.
    fn graph90_set_fixed_common_state(
        &mut self,
        object: i32,
        x_16_16: i32,
        y_16_16: i32,
        z_16_16: i32,
        blend_mode: Option<i32>,
        alpha_parameter: Option<i32>,
        priority: Option<i32>,
    ) {
        self.graph90_set_common_state(object, None, blend_mode, alpha_parameter, priority);
        // sub_427170/sub_427220 call the object's vtable+60 setter rather
        // than writing +0x4C/+0x50/+0x54 directly. Route construction through
        // the same helper used by animation so +0x80/+0x84 rounding, +0x7C
        // mirroring, and native member propagation stay identical.
        self.graph91_set_object_fixed_position(object, x_16_16, y_16_16, z_16_16);
        self.graph90_refresh_native_sort_key(object);
    }

    /// The mode-5 projection inputs and result exactly as
    /// `graph90_sync_mode5_primary_layer` computes them (constructor args with
    /// the current fixed position and the 0x40/0x41 property overrides).
    fn graph90_mode5_projection(
        &self,
        object: i32,
    ) -> Option<(
        NativeMode5NodeArgs,
        NativeMode5DynamicState,
        crate::graph::NativeMode5Geometry,
    )> {
        let properties = self.graph_object_properties.get(&object)?;
        let mut args = self.graph90_recorded_source_args(object, 0x5C, 17)?;
        args[1] = properties.native.fixed_position_x_16_16;
        args[2] = properties.native.fixed_position_y_16_16;
        args[3] = properties.native.fixed_position_z_16_16;
        let mut raw = NativeMode5NodeArgs::from_source_args(&args)?;
        if let Some((x, y)) = properties.properties.get(&0x40).copied() {
            raw.anchor_x = x;
            raw.anchor_y = y;
        }
        if let Some((rotation, _)) = properties.properties.get(&0x41).copied() {
            raw.rotation = rotation;
        }
        let mode5 = self.graph90_resolve_projected_sprite_vector(raw);
        let (_, source) = self.resource_image_region(mode5.resource_id)?;
        let (screen_width, screen_height) = if self.screen_width > 0 && self.screen_height > 0 {
            (self.screen_width, self.screen_height)
        } else {
            (1280, 720)
        };
        let dynamic = self.graph90_mode5_dynamic_state(object);
        let geometry = mode5.screen_geometry_mode5_exact(
            source.width,
            source.height,
            screen_width as f32,
            screen_height as f32,
            self.graph_config.center,
            properties.native.use_graph_center != 0,
            dynamic,
        );
        Some((mode5, dynamic, geometry))
    }

    /// Sprite [148] / [151]: the base rotation that Graph91:38 parameter
    /// 0x41 reports when property 0x41 never replaced it.
    pub(crate) fn graph90_sprite_base_rotation(&self, object: i32) -> Option<i32> {
        let (selector,count,index)=match self.graph90_sprite_mode(object)? {2=>(0x59,13,6),5=>(0x5C,17,10),6=>(0x5D,20,12),_=>return None};
        self.graph90_recorded_source_args(object,selector,count)?.get(index).copied()
    }

    /// Graph91:38 parameter 0x10000000 for a mode-5 sprite (sub_4296C0).
    pub(crate) fn graph90_sprite_transform_parameters(&self, object: i32) -> Option<Vec<i32>> {
        if self.graph90_sprite_mode(object)==Some(6) {
            let args=self.graph90_recorded_source_args(object,0x5D,20)?;
            let p=self.mode6_transform_parameters(&args)?;
            return Some(vec![p[0],p[1],p[4],p[5],p[6]]);
        }
        let (mode5, dynamic, _) = self.graph90_mode5_projection(object)?;
        Some(mode5.mode5_transform_parameters(dynamic).to_vec())
    }

    /// Sprite [181]/[182]: the projected raster size from sub_4291E0.
    pub(crate) fn graph90_sprite_projected_extent(&self, object: i32) -> Option<(i32, i32)> {
        if self.graph90_sprite_mode(object)==Some(6) {
            let p=&self.graph_object_properties.get(&object)?.named_properties;
            return Some((*p.get("mode6-projected-width")?,*p.get("mode6-projected-height")?));
        }
        let (_, _, geometry) = self.graph90_mode5_projection(object)?;
        Some((geometry.width as i32, geometry.height as i32))
    }

    fn graph90_recorded_source_args(
        &self,
        object: i32,
        selector: u16,
        argc: usize,
    ) -> Option<Vec<i32>> {
        let properties = self.graph_object_properties.get(&object)?;
        let mut args = Vec::with_capacity(argc);
        for index in 0..argc {
            let key = format!("target-90-{selector:02X}-arg-{index}");
            args.push(*properties.named_properties.get(&key)?);
        }
        Some(args)
    }

    /// Rebuilds mode-5/mode-6 renderer geometry after the native vtable +60
    /// X/Y/Z setter changes a transformed sprite.  CProcCtrlDspObjBC uses
    /// this path, and mode 5 must recompute sub_41AAA0/sub_429220 when Z
    /// changes rather than merely translating the already-projected layer.
    pub(super) fn graph90_resync_fixed_sprite_geometry(&mut self, object: i32) -> bool {
        let Some((mode, x, y, z)) =
            self.graph_object_properties
                .get(&object)
                .and_then(|properties| {
                    Some((
                        *properties.named_properties.get("target-object-mode")?,
                        properties.native.fixed_position_x_16_16,
                        properties.native.fixed_position_y_16_16,
                        properties.native.fixed_position_z_16_16,
                    ))
                })
        else {
            return false;
        };
        let (selector, argc) = match mode {
            5 => (0x5C_u16, 17_usize),
            6 => (0x5D_u16, 20_usize),
            _ => return false,
        };
        let Some(mut args) = self.graph90_recorded_source_args(object, selector, argc) else {
            return false;
        };
        args[1] = x;
        args[2] = y;
        args[3] = z;
        if mode == 5 {
            if self.defer_mode5_resync {
                if !self.deferred_mode5_objects.contains(&object) {
                    self.deferred_mode5_objects.push(object);
                }
                return true;
            }
            self.graph90_sync_mode5_primary_layer(&args)
        } else {
            self.graph90_sync_mode6_primary_layer(&args)
        }
    }

    /// The argument checks every Graph90 sprite-configure handler runs before
    /// its helper: priority < 0x10000 (sub_497BB0), alpha <= 0x100
    /// (sub_497DB0), a known blit mode (sub_497C40) and bitmap handles below
    /// 0x4000 (sub_497B60). Each failure is a script error.
    pub(super) fn graph90_validate_sprite_arguments(
        selector: u16,
        priority: i32,
        alpha: i32,
        blend_mode: i32,
        bitmaps: &[i32],
    ) -> std::result::Result<(), ethornell_vm::VmError> {
        // sub_498720, sub_498920, sub_4987B0, sub_4986D0 in that order.
        let _ = selector;
        target_checks::priority(priority)?;
        target_checks::effect_level(alpha)?;
        target_checks::effect_mode(blend_mode)?;
        for bitmap in bitmaps {
            target_checks::bitmap(*bitmap)?;
        }
        Ok(())
    }

    pub(super) fn graph90_set_common_state(
        &mut self,
        object: i32,
        position: Option<(i32, i32)>,
        blend_mode: Option<i32>,
        alpha_parameter: Option<i32>,
        priority: Option<i32>,
    ) {
        // The configure helpers (e.g. sub_426F50) call vtable+44 SetPosition
        // (sub_41B1B0 -> sub_41B1D0, propagating to member children), then
        // sub_41B600 (blit mode +0xA8), SetAlpha and SetPriority.
        if let Some((x, y)) = position {
            self.graph90_set_position_recursive(object, x, y);
        }
        if let Some(blend_mode) = blend_mode {
            let properties = self.graph_object_properties.entry(object).or_default();
            properties.blend_mode = blend_mode;
            properties.native.blend_mode = blend_mode;
        }
        if let Some(alpha_parameter) = alpha_parameter {
            self.set_graph_object_alpha_recursive(object, alpha_parameter);
        }
        if let Some(priority) = priority.filter(|value| (0..0x1_0000).contains(value)) {
            self.graph_object_properties
                .entry(object)
                .or_default()
                .native
                .priority = priority as u32;
            self.display_tree.set_chain_depth(object, priority);
            self.graph90_refresh_native_sort_key(object);
        }
    }

    pub(super) fn dispatch_native_graph(
        &mut self,
        call: &mut ethornell_vm::NativeCallFrame,
    ) -> Option<ethornell_vm::VmResult<ethornell_vm::Value>> {
        let (group, id) = (call.group(), call.id());
        let stack = call.args_mut();
        let value = match (group, id) {
            (0x90, 0x0A) => {
                // Native pop order is redraw mode then enable gate; helper
                // sub_4319E0 stores enable in dword_50768C and redraw mode in
                // dword_565B78.
                let full_redraw = pop_int_value(stack).unwrap_or_default() != 0;
                let enabled = pop_int_value(stack).unwrap_or_default() != 0;
                self.graph_object_update_redraw_enabled = enabled;
                self.graph_object_update_redraw_full = full_redraw;
                self.trace_graph(format!(
                    "object-update redraw enabled={enabled} full={full_redraw} (90:0A)"
                ));
                ethornell_vm::Value::None
            }
            (0x90, 0x0B) => {
                // Target sub_401B70 -> sub_407BB0 writes the supplied bitmap
                // handle to the bitmap manager's current/primary slot.
                let bitmap = pop_int_value(stack).unwrap_or_default();
                self.primary_bitmap = Some(bitmap);
                self.trace_graph(format!("primary bitmap=#{bitmap} (90:0B)"));
                ethornell_vm::Value::None
            }
            (0x90, 0x9A) if self.bp_profile == ethornell_vm::NativeAbiProfile::WaveMaster => {
                self.wave_master_caret_at_text_end = pop_int_value(stack).unwrap_or_default() != 0;
                ethornell_vm::Value::None
            }
            (0x90, 0x1F) if self.bp_profile == ethornell_vm::NativeAbiProfile::WaveMaster => {
                self.graph_bitmap_unblend_color = pop_int_value(stack).unwrap_or_default();
                ethornell_vm::Value::None
            }
            (0x90, 0x1C) if self.bp_profile == ethornell_vm::NativeAbiProfile::WaveMaster => {
                let source = pop_int_value(stack).unwrap_or_default();
                let destination = pop_int_value(stack).unwrap_or_default();
                if let Err(error) = self.wave_master_grayscale_bitmap(destination, source) {
                    return Some(Err(error));
                }
                ethornell_vm::Value::None
            }
            (0x90, 0x0F) => {
                let color = pop_int_value(stack).unwrap_or_default();
                self.graph_bitmap_unblend_color = color;
                ethornell_vm::Value::None
            }
            (0x90, 0x19..=0x1D) => {
                let count=match id {0x19=>7,0x1A=>6,0x1B|0x1D=>4,0x1C=>10,_=>unreachable!()};
                let args=Self::graph90_source_args(stack,count);
                if let Err(error)=self.execute_bitmap_transform(0x90,id,&args) {return Some(Err(error));}
                ethornell_vm::Value::None
            }
            (0x90, 0x21) => {
                // Target selector 0x21 dispatches to sub_47A890 ->
                // sub_491B40 -> sub_431D50.  The executable ABI descriptor
                // records nine source arguments: object, x, y, position
                // curve, alpha, duration, update_denominator, input_enabled,
                // input_descriptor. Native pop order is reversed.
                let args = pop_args(stack, 9);
                let ints = args.iter().map(value_to_i32).collect::<Vec<_>>();
                let [
                    input_descriptor,
                    input_enabled,
                    update_denominator,
                    duration_ms,
                    target_transparency,
                    position_curve,
                    target_y,
                    target_x,
                    object,
                ] = ints.as_slice()
                else {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "Graph90:21 expected nine arguments".to_string(),
                    )));
                };
                let control_id = match self.schedule_native_cdspobj_control(
                    *object,
                    Some((*target_x, *target_y)),
                    *position_curve,
                    *target_transparency,
                    0,
                    None,
                    *duration_ms,
                    *update_denominator,
                    0,
                    *input_enabled != 0,
                    *input_descriptor,
                    "Graph90:21",
                ) {
                    Ok(control_id) => control_id,
                    Err(error) => return Some(Err(error)),
                };
                call.start_graph_control_procedure(*object, control_id);
                ethornell_vm::Value::None
            }
            (0x90, 0x24) => {
                // Target sub_47AAF0 pops source arguments in reverse order.
                // sub_491C40/sub_432970 then build a sampled three-point
                // path from the object's current position, the script middle
                // point and the script final point.
                let args = pop_args(stack, 12);
                let ints = args.iter().map(value_to_i32).collect::<Vec<_>>();
                let [
                    input_descriptor,
                    input_enabled,
                    max_catchup_steps,
                    sample_rate_hz,
                    duration_ms,
                    target_transparency,
                    position_curve,
                    target_y,
                    target_x,
                    middle_y,
                    middle_x,
                    object,
                ] = ints.as_slice()
                else {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "Graph90:24 expected twelve arguments".to_string(),
                    )));
                };
                let control_id = match self.schedule_native_cdspobj_special_path(
                    *object,
                    (*middle_x, *middle_y),
                    (*target_x, *target_y),
                    *position_curve,
                    *target_transparency,
                    *duration_ms,
                    *sample_rate_hz,
                    *max_catchup_steps,
                    *input_enabled != 0,
                    *input_descriptor,
                    "Graph90:24",
                ) {
                    Ok(control_id) => control_id,
                    Err(error) => return Some(Err(error)),
                };
                call.start_graph_control_procedure(*object, control_id);
                ethornell_vm::Value::None
            }
            (0x90, 0x2C) => {
                // Target path: sub_47AF80 -> sub_491F90 -> CProcShakeDspObj.
                // This selector is an object shake control, not the spline
                // procedure previously assigned to it in the portable map.
                let args = pop_args(stack, 9);
                let ints = args.iter().map(value_to_i32).collect::<Vec<_>>();
                let [
                    input_descriptor,
                    input_enabled,
                    sample_rate_hz,
                    decay_percent,
                    cycles,
                    frequency_hz,
                    amplitude,
                    mode,
                    object,
                ] = ints.as_slice()
                else {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "Graph90:2C expected nine arguments".to_string(),
                    )));
                };
                let control_id = match self.schedule_native_cdspobj_shake(
                    *object,
                    *mode,
                    *amplitude,
                    *frequency_hz,
                    *cycles,
                    *decay_percent,
                    *sample_rate_hz,
                    *input_enabled != 0,
                    *input_descriptor,
                    "Graph90:2C",
                ) {
                    Ok(control_id) => control_id,
                    Err(error) => return Some(Err(error)),
                };
                call.start_graph_control_procedure(*object, control_id);
                ethornell_vm::Value::None
            }
            (0x90, 0x33) => {
                let y = pop_int_value(stack).unwrap_or_default();
                let x = pop_int_value(stack).unwrap_or_default();
                let object = pop_int_value(stack).unwrap_or_default();
                if let Err(error) = self.graph90_require_registered_object(id, object) {
                    return Some(Err(error));
                }
                let kind = self.display_tree.kind(object);
                let parent = self.display_tree.parent(object);
                self.trace_graph(format!(
                    "target graph 90:33 object=#{object} kind={kind:?} parent={parent:?} position=({x},{y})"
                ));
                self.graph90_set_position_recursive(object, x, y);
                tracing::debug!(object, x, y, "GraphSetObjectPosition");
                ethornell_vm::Value::None
            }
            (0x90, 0x34) => {
                let mask_alpha = pop_int_value(stack).unwrap_or_default();
                let object = pop_int_value(stack).unwrap_or_default();
                if let Err(error) = Self::graph90_require_transparency_parameter(id, mask_alpha)
                    .and_then(|()| self.graph90_require_registered_object(id, object))
                {
                    return Some(Err(error));
                }
                self.graph90_set_mask_alpha_recursive(object, mask_alpha);
                tracing::debug!(object, mask_alpha, "GraphSetObjectMaskAlpha");
                ethornell_vm::Value::None
            }
            (0x90, 0x35) => {
                let value = pop_int_value(stack).unwrap_or_default();
                let object = pop_int_value(stack).unwrap_or_default();
                if let Err(error) = Self::graph90_require_transparency_parameter(id, value)
                    .and_then(|()| self.graph90_require_registered_object(id, object))
                {
                    return Some(Err(error));
                }
                self.graph90_set_fixed_parameter_recursive(object, value);
                tracing::debug!(
                    object,
                    value,
                    fixed = value << 16,
                    "GraphSetObjectFixedParameter"
                );
                ethornell_vm::Value::None
            }
            (0x90, 0x36 | 0x37) => {
                let y = pop_int_value(stack).unwrap_or_default();
                let x = pop_int_value(stack).unwrap_or_default();
                let object = pop_int_value(stack).unwrap_or_default();
                if let Err(error) = self.graph90_require_registered_object(id, object) {
                    return Some(Err(error));
                }
                self.graph90_set_offset_recursive(object, id, x, y);
                let native = self
                    .graph_object_properties
                    .get(&object)
                    .map(|properties| properties.native)
                    .unwrap_or_default();
                let world_state = self.graph_layers.get(&object).map(|layer| {
                    let (world_x, world_y, world_z) = self.layer_world_transform(object, layer);
                    (world_x, world_y, world_z)
                });
                tracing::info!(
                    object,
                    x,
                    y,
                    selector = id,
                    primary_offset = ?(native.primary_offset_x, native.primary_offset_y),
                    secondary_offset = ?(native.secondary_offset_x, native.secondary_offset_y),
                    ?world_state,
                    "GraphSetObjectOffset"
                );
                ethornell_vm::Value::None
            }
            (0x90, 0x39) => {
                let multiplier = pop_int_value(stack).unwrap_or_default();
                let object = pop_int_value(stack).unwrap_or_default();
                if let Err(error) = Self::graph90_require_transparency_parameter(id, multiplier)
                    .and_then(|()| self.graph90_require_registered_object(id, object))
                {
                    return Some(Err(error));
                }
                self.graph90_set_alpha_multiplier_recursive(object, multiplier);
                tracing::debug!(object, multiplier, "GraphSetObjectAlphaMultiplier");
                ethornell_vm::Value::None
            }
            (0x90, 0x3A) => {
                let priority = pop_int_value(stack).unwrap_or_default();
                let object = pop_int_value(stack).unwrap_or_default();
                if let Err(error) = Self::graph90_require_priority(id, priority)
                    .and_then(|()| self.graph90_require_registered_object(id, object))
                {
                    return Some(Err(error));
                }
                self.graph_object_properties
                    .entry(object)
                    .or_default()
                    .native
                    .priority = priority as u32;
                self.display_tree.set_chain_depth(object, priority);
                self.graph90_refresh_native_sort_key(object);
                for layer_id in self.graph_target_layers(object) {
                    if let Some(layer) = self.graph_layers.get_mut(&layer_id) {
                        layer.z = priority;
                    }
                }
                tracing::debug!(object, priority, "GraphSetObjectPriority");
                ethornell_vm::Value::None
            }
            (0x90, 0x3F) => {
                let object = pop_int_value(stack).unwrap_or_default();
                // Every CDspObj-derived vtable in this target points slot +108
                // at sub_41BE90, which returns 0x80000001. The public handler
                // maps that to its target script error; a missing object uses
                // the separate 255 path. Preserve the fact that this selector
                // is not a handle-existence query or a successful no-op.
                let message = if self.graph_handle_exists(object) {
                    "指定されたディスプレイオブジェクトはイメージキャッシュをサポートしていません"
                } else {
                    "無効なオブジェクトハンドルが指定されました"
                };
                return Some(Err(ethornell_vm::VmError::Runtime(message.into())));
            }
            (0x90, 0x40) => {
                let bitmap = pop_int_value(stack).unwrap_or_default();
                let object = self.graph90_prepare_current_background(NativeBackgroundClass::BackN);
                let properties = self.graph_object_properties.entry(object).or_default();
                properties.format_resource = Some(bitmap);
                properties
                    .named_properties
                    .insert("target-primary-bitmap".to_string(), bitmap);
                if !self.graph90_sync_backn_layer(object, bitmap) {
                    return Some(Err(ethornell_vm::VmError::Runtime(format!(
                        "指定されたビットマップ [ {bitmap} ] は存在しないか、背景には使用できません"
                    ))));
                }
                self.graph90_record_call(object, id, &[bitmap]);
                ethornell_vm::Value::None
            }
            (0x90, 0x41) => {
                let args = Self::graph90_source_args(stack, 3);
                // sub_47C130: transparency check first.
                if let Some(&alpha) = args.get(2)
                    && let Err(error) = target_checks::effect_level(alpha)
                {
                    return Some(Err(error));
                }
                let object = self.graph90_prepare_current_background(NativeBackgroundClass::BackB);
                if let [primary, secondary, alpha] = args.as_slice() {
                    self.graph90_set_common_state(object, None, None, Some(*alpha), None);
                    if !self.graph90_sync_backb_layers(object, *primary, *secondary) {
                        return Some(Err(ethornell_vm::VmError::Runtime(format!(
                            "指定されたビットマップ [ {primary} , {secondary} ] のいずれかは存在しないか、背景には使用できません"
                        ))));
                    }
                }
                self.graph90_record_call(object, id, &args);
                ethornell_vm::Value::None
            }
            (0x90, 0x42) => {
                let args = Self::graph90_source_args(stack, 6);
                let object = self.graph90_prepare_current_background(NativeBackgroundClass::BackS);
                if let [bitmap_0, bitmap_1, bitmap_2, bitmap_3, x, y] = args.as_slice() {
                    let position_valid = self
                        .graph_object_properties
                        .get_mut(&object)
                        .and_then(|properties| properties.background.as_mut())
                        .is_some_and(|background| {
                            background.set_position(*x, *y, self.screen_width, self.screen_height)
                        });
                    if !position_valid {
                        return Some(Err(ethornell_vm::VmError::Runtime(format!(
                            "背景（Sモード）に対して無効な表示座標 [ {x} , {y} ] が指定されました"
                        ))));
                    }
                    if !self.graph90_sync_backs_layers(
                        object,
                        [*bitmap_0, *bitmap_1, *bitmap_2, *bitmap_3],
                        *x,
                        *y,
                    ) {
                        // sub_43D6F0 writes the seam through sub_41F540
                        // before sub_41F4A0 validates the four resources.
                        // A failed rebind therefore keeps the old handles but
                        // draws them with the newly accepted seam.
                        self.graph90_layout_backs_layers(object, *x, *y);
                        return Some(Err(ethornell_vm::VmError::Runtime(format!(
                            "指定されたビットマップ [ {bitmap_0} , {bitmap_1} , {bitmap_2} , {bitmap_3} ] のいずれかは存在しないか、背景には使用できません"
                        ))));
                    }
                }
                self.graph90_record_call(object, id, &args);
                ethornell_vm::Value::None
            }
            (0x90, 0x43) => {
                let count = if self.bp_profile == ethornell_vm::NativeAbiProfile::WaveMaster {
                    8
                } else {
                    9
                };
                let args = Self::graph90_source_args(stack, count);
                // sub_47B7C0 checks the alpha (sub_497DB0) before anything else.
                if let Some(&alpha) = args.get(8)
                    && alpha as u32 > 0x100
                {
                    return Some(Err(ethornell_vm::VmError::Runtime(format!(
                        "無効なエフェクトレベル／トランスペアレンシィ／オパシティ／アディションレベル [ {alpha} ] が指定されました"
                    ))));
                }
                let object = self.graph90_prepare_current_background(NativeBackgroundClass::BackF);
                if let [
                    primary_x,
                    primary_y,
                    primary,
                    secondary_x,
                    secondary_y,
                    secondary,
                    mask,
                    mask_parameter,
                    alpha_parameter @ ..,
                ] = args.as_slice()
                    && args.len() == count
                {
                    if let Err(reason) = self.graph90_sync_backf_layers(
                        object,
                        *primary_x,
                        *primary_y,
                        *primary,
                        *secondary_x,
                        *secondary_y,
                        *secondary,
                        *mask,
                        *mask_parameter,
                    ) {
                        // sub_43DB10's codes: primary (1), secondary (2),
                        // mask missing (3) or not grey-scale (4).
                        let message = if reason.starts_with("primary") {
                            format!("指定されたビットマップ [ {primary} ] は存在しません")
                        } else if reason.starts_with("secondary") {
                            format!("指定されたビットマップ [ {secondary} ] は存在しません")
                        } else if reason.contains("expected format 3") {
                            format!("指定されたビットマップ [ {mask} ] はグレイスケールではありません")
                        } else {
                            format!("指定されたビットマップ [ {mask} ] は存在しません")
                        };
                        return Some(Err(ethornell_vm::VmError::Runtime(message)));
                    }
                    // sub_43D750 applies vtable+0x48 only after both resource
                    // configuration stages have succeeded (the range was
                    // checked by sub_497DB0 above).
                    if let [alpha] = alpha_parameter {
                        self.set_graph_object_alpha_recursive_raw(object, *alpha);
                    }
                    if let Err(reason) = self.graph90_refresh_backf_primary(object) {
                        return Some(Err(ethornell_vm::VmError::Runtime(format!(
                            "Graph90:43 CDspObjBackF draw state rejected: {reason}"
                        ))));
                    }
                    let properties = self.graph_object_properties.entry(object).or_default();
                    properties
                        .named_properties
                        .insert("target-secondary-resource".to_string(), *secondary);
                    properties
                        .named_properties
                        .insert("target-mask-resource".to_string(), *mask);
                    properties
                        .named_properties
                        .insert("target-mask-parameter".to_string(), *mask_parameter);
                    self.trace_graph(format!(
                        "target graph 90:43 CDspObjBackF object=#{object} primary=#{} secondary=#{} mask=#{} mask_parameter={} alpha={:?}",
                        primary, secondary, mask, mask_parameter, alpha_parameter.first()
                    ));
                }
                self.graph90_record_call(object, id, &args);
                ethornell_vm::Value::None
            }
            (0x90, 0x44) => {
                unreachable!("BackD frame table is decoded by the VM pointer bridge")
            }
            (0x90, 0x45) => {
                let args = Self::graph90_source_args(stack, 5);
                let object =
                    self.graph90_prepare_current_background(NativeBackgroundClass::BackDst);
                if args.len() == 5 {
                    self.graph90_set_common_state(object, None, None, Some(args[3]), None);
                    let properties = self.graph_object_properties.entry(object).or_default();
                    properties.format_resource = Some(args[0]);
                    properties
                        .named_properties
                        .insert("target-resource-1".to_string(), args[1]);
                    properties
                        .named_properties
                        .insert("target-resource-2".to_string(), args[2]);
                    properties
                        .named_properties
                        .insert("target-extension-0x154".to_string(), args[4]);
                }
                if let Err(error)=self.configure_background_effect(id,&args,&[]) {return Some(Err(error));}
                self.graph90_record_call(object, id, &args);
                ethornell_vm::Value::None
            }
            (0x90, 0x46) => {
                let args = Self::graph90_source_args(stack, 3);
                let object =
                    self.graph90_prepare_current_background(NativeBackgroundClass::BackGrd);
                if args.len() == 3 {
                    self.graph90_set_common_state(object, None, None, Some(args[2]), None);
                    self.graph90_set_mode(object, args[1]);
                    self.graph_object_properties
                        .entry(object)
                        .or_default()
                        .format_resource = Some(args[0]);
                }
                if let Err(error)=self.configure_background_effect(id,&args,&[]) {return Some(Err(error));}
                self.graph90_record_call(object, id, &args);
                ethornell_vm::Value::None
            }
            (0x90, 0x47) => {
                let args = Self::graph90_source_args(stack, 5);
                // sub_47C7C0: transparency check first.
                if let Some(&alpha) = args.get(4)
                    && let Err(error) = target_checks::effect_level(alpha)
                {
                    return Some(Err(error));
                }
                let object =
                    self.graph90_prepare_current_background(NativeBackgroundClass::BackRpl);
                if args.len() == 5 {
                    self.graph90_set_common_state(object, None, None, Some(args[4]), None);
                    let properties = self.graph_object_properties.entry(object).or_default();
                    properties.format_resource = Some(args[0]);
                    properties
                        .named_properties
                        .insert("target-auxiliary-resource".to_string(), args[1]);
                    properties
                        .named_properties
                        .insert("target-record-count".to_string(), args[2]);
                    properties
                        .named_properties
                        .insert("target-record-pointer".to_string(), args[3]);
                }
                self.graph90_bind_vm_effect(object,args[0],args[1]);
                if let Err(reason) = self.graph90_refresh_vm_effect(object) {
                    // sub_462740's codes in the target's texts.
                    let message = if reason.contains("primary") {
                        format!("指定されたビットマップ [ {} ] は存在しません", args[0])
                    } else if reason == "missing VM vector bitmap" {
                        format!("指定されたベクトル＆ディスタンスマップ [ {} ] は存在しません", args[1])
                    } else if reason.contains("vector") || reason.contains("auxiliary") {
                        format!(
                            "指定されたビットマップ [ {} ] はベクトル＆ディスタンスマップではない、或いはスクリーンサイズとピクセル数が一致していません",
                            args[1]
                        )
                    } else {
                        format!("指定された波紋 [ {} ] は登録されていません", args[3])
                    };
                    return Some(Err(ethornell_vm::VmError::Runtime(message)));
                }
                self.graph90_record_call(object, id, &args);
                ethornell_vm::Value::None
            }
            (0x90, 0x48) => {
                let args = Self::graph90_source_args(stack, 5);
                let object =
                    self.graph90_prepare_current_background(NativeBackgroundClass::BackStr);
                if args.len() == 5 {
                    self.graph90_set_common_state(
                        object,
                        Some((args[1], args[2])),
                        None,
                        None,
                        None,
                    );
                    let properties = self.graph_object_properties.entry(object).or_default();
                    properties.format_resource = Some(args[0]);
                    properties
                        .named_properties
                        .insert("target-width".to_string(), args[3]);
                    properties
                        .named_properties
                        .insert("target-height".to_string(), args[4]);
                }
                if let Err(error)=self.configure_background_effect(id,&args,&[]) {return Some(Err(error));}
                self.graph90_record_call(object, id, &args);
                ethornell_vm::Value::None
            }
            (0x90, 0x49) => {
                let args = Self::graph90_source_args(stack, 3);
                let object =
                    self.graph90_prepare_current_background(NativeBackgroundClass::BackRtt);
                if args.len() == 3 {
                    let properties = self.graph_object_properties.entry(object).or_default();
                    properties.format_resource = Some(args[0]);
                    properties
                        .named_properties
                        .insert("target-width".to_string(), args[1]);
                    properties
                        .named_properties
                        .insert("target-height".to_string(), args[2]);
                }
                if let Err(error)=self.configure_background_effect(id,&args,&[]) {return Some(Err(error));}
                self.graph90_record_call(object, id, &args);
                ethornell_vm::Value::None
            }
            (0x90, 0x4A) => {
                let args = Self::graph90_source_args(stack, 5);
                let object =
                    self.graph90_prepare_current_background(NativeBackgroundClass::BackMsc);
                if args.len() == 5 {
                    self.graph90_set_common_state(object, None, None, Some(args[3]), None);
                    let properties = self.graph_object_properties.entry(object).or_default();
                    properties.format_resource = Some(args[0]);
                    properties
                        .named_properties
                        .insert("target-secondary-resource".to_string(), args[1]);
                    properties
                        .named_properties
                        .insert("target-source-mode".to_string(), args[2]);
                    properties
                        .named_properties
                        .insert("target-source-flag".to_string(), args[4]);
                }
                if let Err(error)=self.configure_background_effect(id,&args,&[]) {return Some(Err(error));}
                self.graph90_record_call(object, id, &args);
                ethornell_vm::Value::None
            }
            (0x90, 0x4C) => {
                let args = Self::graph90_source_args(stack, 2);
                let object = self.graph90_current_object();
                if args.len() == 2 {
                    // sub_43E490: the manager keeps (draw, active) for later
                    // background classes; the current one gets vtable+4
                    // (draw gate with member propagation) and vtable+120
                    // (CDspObjBack+0x138).
                    self.graph_config.renderer_options = (args[0], args[1]);
                    self.set_graph_object_draw_enabled(object, args[0] != 0);
                    if let Some(background) = self
                        .graph_object_properties
                        .entry(object)
                        .or_default()
                        .background
                        .as_mut()
                    {
                        background.active = args[1];
                    }
                    self.graph_redraw_requested = Some(true);
                }
                self.graph90_record_call(object, id, &args);
                ethornell_vm::Value::None
            }
            (0x90, 0x4D) => {
                let object = self.graph90_current_object();
                let mode = self
                    .graph_object_properties
                    .get(&object)
                    .and_then(|properties| properties.named_properties.get("target-object-mode"))
                    .copied()
                    .unwrap_or_default();
                ethornell_vm::Value::Int(mode)
            }
            (0x90, 0x50) => {
                let handle = self.graph90_allocate_object(
                    GRAPH90_SPRITE_TAG,
                    512,
                    GRAPH90_CLASS_SPRITE,
                    NativeDisplayKind::Sprite,
                    // CDspObjSprite::CDspObjSprite (sub_4256C0) initializes
                    // Sprite+0x134 / a2[77] to mode 0. A fresh Sprite must
                    // therefore accept Graph90:57 primary replacement through
                    // the mode-0 path even before a full 90:56 configure.
                    0,
                );
                if handle == 0 {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "これ以上、スプライトオブジェクトを生成する事は出来ません".into(),
                    )));
                }
                self.display_changes += 1;
                tracing::info!(sprite = handle, "GraphCreateSpriteObject");
                ethornell_vm::Value::Int(handle)
            }
            (0x90, 0x51) => {
                // sub_47C110: drop the object's input registration
                // (sub_496300), then refuse a sprite still locked by an input
                // processor (+0x130, sub_41AD50) or attached as a child
                // (+0x11C parent, sub_41ACE0), and finally release the slot
                // (sub_43E610); every refusal is a script error.
                let handle = pop_int_value(stack).unwrap_or_default();
                if self.graph_sprite_targets.unregister_sprite(handle) {
                    self.unregister_pointer_object_node(handle);
                }
                if self
                    .graph_input_objects
                    .values()
                    .any(|processor| processor.is_live() && processor.layer == handle)
                {
                    return Some(Err(ethornell_vm::VmError::Runtime(format!(
                        "指定されたスプライトには協調しているプロシージャが存在します"
                    ))));
                }
                if self.graph_native_owners.contains_key(&handle) {
                    return Some(Err(ethornell_vm::VmError::Runtime(format!(
                        "指定されたスプライトにはオーナーが存在します"
                    ))));
                }
                let released = self.graph90_release_object(
                    handle,
                    GRAPH90_SPRITE_TAG,
                    512,
                    GRAPH90_CLASS_SPRITE,
                );
                if !released {
                    return Some(Err(ethornell_vm::VmError::Runtime("無効なスプライトハンドルが指定されました".to_string())));
                }
                self.display_changes += 1;
                tracing::debug!(handle, "GraphReleaseSpriteObject");
                ethornell_vm::Value::None
            }
            (0x90, 0x53) => {
                // sub_47C170 -> sub_43EEE0 -> sub_428C00. Script order
                // (sprite, x, y, width, height); a missing sprite is fatal.
                // Modes 0/1/3 invalidate the rectangle on screen and reject
                // a non-positive width/height (status 10, fatal); mode 5
                // re-rasterizes its projected cache there; other modes
                // rebuild (mode 6, sub_42A650) and invalidate the sprite.
                let args = Self::graph90_source_args(stack, 5);
                let [handle, _x, _y, width, height] = args[..] else {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "Graph90:53 expected five arguments".into(),
                    )));
                };
                if !self.graph90_object_matches(handle, GRAPH90_SPRITE_TAG, 512, GRAPH90_CLASS_SPRITE)
                {
                    return Some(Err(ethornell_vm::VmError::Runtime("無効なスプライトハンドルが指定されました".to_string())));
                }
                let mode = self
                    .graph_object_properties
                    .get(&handle)
                    .and_then(|properties| properties.named_properties.get("target-object-mode"))
                    .copied()
                    .unwrap_or_default();
                if matches!(mode, 0 | 1 | 3) && (width <= 0 || height <= 0) {
                    return Some(Err(ethornell_vm::VmError::Runtime(format!(
                        "無効な更新領域情報が指定されました"
                    ))));
                }
                if matches!(mode, 5 | 6) {
                    self.invalidate_projected_mips(handle, [_x,_y,width,height]);
                    let _ = self.graph90_resync_fixed_sprite_geometry(handle);
                }
                self.graph_redraw_requested = Some(false);
                self.graph90_record_call(handle, id, &args);
                ethornell_vm::Value::None
            }
            (0x90, 0x54) => {
                let args = Self::graph90_source_args(stack, 2);
                // sub_47CCF0 -> sub_462AA0: an unknown sprite is fatal.
                if let [handle, _] = args.as_slice()
                    && !self.graph90_object_matches(*handle, GRAPH90_SPRITE_TAG, 512, GRAPH90_CLASS_SPRITE)
                {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "無効なスプライトハンドルが指定されました".into(),
                    )));
                }
                if let [handle, enabled] = args.as_slice()
                    && self.graph90_object_matches(
                        *handle,
                        GRAPH90_SPRITE_TAG,
                        512,
                        GRAPH90_CLASS_SPRITE,
                    )
                {
                    // Tayutama2_trial_TG.exe: 0x47C1F0 -> sub_462540
                    // -> sub_43EE70. The latter dispatches Sprite
                    // vtable+0x04, i.e. CDspObj::SetDrawEnabled
                    // (sub_41AE00, field +0x14). This is the same virtual
                    // used by generic Graph90:30 and by CDspObjKnob's
                    // Graph90:D4 forwarding path. It is NOT the separate
                    // CDspObj enabled field changed by Graph90:31.
                    self.set_graph_object_draw_enabled(*handle, *enabled != 0);
                    self.graph90_record_call(*handle, id, &args);
                }
                ethornell_vm::Value::None
            }
            (0x90, 0x55) => {
                let args = Self::graph90_source_args(stack, 2);
                // sub_47C230 -> sub_43ED20 -> sub_427F80: missing sprite
                // (255), missing bitmap (1) and a bitmap that is neither
                // 8-bit nor ARGB (2) are script errors; -1 clears the aux
                // bitmap. Setting one drops an aux-object relation.
                if let [handle, bitmap] = args.as_slice() {
                    if !self.graph90_object_matches(*handle, GRAPH90_SPRITE_TAG, 512, GRAPH90_CLASS_SPRITE)
                    {
                        return Some(Err(ethornell_vm::VmError::Runtime("無効なスプライトハンドルが指定されました".to_string())));
                    }
                    if *bitmap != -1 {
                        match self.query_bitmap_info(*bitmap) {
                            None => {
                                return Some(Err(ethornell_vm::VmError::Runtime(format!(
                                    "無効なビットマップ [ {bitmap} ] が指定されました"
                                ))));
                            }
                            Some(info) if !matches!(info.format, 2 | 3) => {
                                return Some(Err(ethornell_vm::VmError::Runtime(format!(
                                    "ビットマップ [ {bitmap} ] はスクリーンサイズのグレイスケールではありません"
                                ))));
                            }
                            Some(_) => {}
                        }
                    }
                }
                if let [handle, bitmap] = args.as_slice()
                    && self.graph90_object_matches(
                        *handle,
                        GRAPH90_SPRITE_TAG,
                        512,
                        GRAPH90_CLASS_SPRITE,
                    )
                {
                    // 1.622 sub_428320: -1 only lowers the mask flag; a bitmap
                    // first tries sub_429070(sprite, 0) to drop a 91:55 link.
                    if *bitmap == -1 {
                        self.graph91_clear_sprite_mask(*handle);
                    } else {
                        let _ = self.graph91_unlink_sprite(*handle);
                    }
                    let properties = self.graph_object_properties.entry(*handle).or_default();
                    // Target sub_43ED20 -> sub_427F80 stores an independent
                    // auxiliary bitmap at Sprite+0x13C and generation at
                    // +0x140. It never overwrites the mode's primary bitmap
                    // at Sprite+0x150.
                    properties.aux_resource = (*bitmap != -1).then_some(*bitmap);
                    tracing::info!(
                        sprite = *handle,
                        bitmap = *bitmap,
                        primary = ?properties.format_resource,
                        aux = ?properties.aux_resource,
                        "GraphSetSpriteAuxBitmap"
                    );
                    self.graph90_record_call(*handle, id, &args);
                }
                ethornell_vm::Value::None
            }
            (0x90, 0x56) => {
                // The VM maps build 265.5 sprite setup (90:55) here.
                // sub_47C2D0 pops priority, alpha, blend mode, bitmap, y, x,
                // sprite; sub_43E690 refuses a missing sprite or bitmap.
                let args = Self::graph90_source_args(stack, 7);
                if args.len() != 7 {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "Graph90:56 expected seven arguments".into(),
                    )));
                }
                if let Err(error) = target_checks::graph_priority(self.bp_profile, args[6])
                    .and_then(|()| target_checks::effect_level(args[5]))
                    .and_then(|()| target_checks::graph_effect_mode(self.bp_profile, args[4]))
                    .and_then(|()| target_checks::bitmap(args[3]))
                {
                    return Some(Err(error));
                }
                if !self.graph90_object_matches(
                    args[0],
                    GRAPH90_SPRITE_TAG,
                    512,
                    GRAPH90_CLASS_SPRITE,
                ) {
                    return Some(Err(ethornell_vm::VmError::Runtime("無効なスプライトハンドルが指定されました".to_string())));
                }
                if self.resource_image_region(args[3]).is_none() {
                    return Some(Err(ethornell_vm::VmError::Runtime(format!(
                        "指定されたビットマップ [ {} ] は無効です",
                        args[3]
                    ))));
                }
                {
                    self.graph90_begin_sprite_configuration(args[0], 0);
                    self.graph90_set_common_state(
                        args[0],
                        Some((args[1], args[2])),
                        Some(args[4]),
                        Some(args[5]),
                        Some(args[6]),
                    );
                    self.graph_object_properties
                        .entry(args[0])
                        .or_default()
                        .format_resource = Some(args[3]);
                    let configured = self.graph90_sync_sprite_primary_layer(
                        args[0],
                        args[3],
                        Some((args[1] as f32, args[2] as f32)),
                    );
                    let layer = self.graph_layers.get(&args[0]);
                    let effective_opacity = self
                        .graph_object_properties
                        .get(&args[0])
                        .map(RuntimeGraphObjectProperties::opacity);
                    tracing::info!(
                        sprite = args[0],
                        x = args[1],
                        y = args[2],
                        primary = args[3],
                        blend_mode = args[4],
                        alpha_parameter = args[5],
                        ?effective_opacity,
                        priority = args[6],
                        configured,
                        layer_x = ?layer.map(|layer| layer.x),
                        layer_y = ?layer.map(|layer| layer.y),
                        layer_width = ?layer.map(|layer| layer.width),
                        layer_height = ?layer.map(|layer| layer.height),
                        draw_eligible = layer.is_some_and(|layer| self.should_draw_graph_layer(args[0], layer)),
                        parent = ?self.display_tree.parent(args[0]),
                        "GraphConfigureSpriteMode0"
                    );
                    self.graph90_record_call(args[0], id, &args);
                }
                ethornell_vm::Value::None
            }
            (0x90, 0x57) => {
                let args = Self::graph90_source_args(stack, 2);
                if let [object, primary_bitmap] = args.as_slice() {
                    // Current Tayutama2_trial_TG.exe:
                    //   sub_47C3E0 -> sub_462510 -> sub_43ECA0 -> sub_4272F0
                    // resolves an existing CDspObjSprite and replaces its
                    // primary bitmap. sub_4272F0 switches on Sprite+0x134 and
                    // rebuilds modes 0/2/5/6 with the *existing* mode-specific
                    // geometry. It is not an offscreen-render operation.
                    //
                    // Mode 5/6 take the native replacement path through
                    // sub_427AA0/sub_427D90 with secondary=-1, transition=0
                    // and secondary_parameter=-1 while retaining the current
                    // fixed-point position and projection/quad parameters.
                    let sprite_valid = self.graph90_object_matches(
                        *object,
                        GRAPH90_SPRITE_TAG,
                        512,
                        GRAPH90_CLASS_SPRITE,
                    );
                    let bitmap_valid = self.query_bitmap_info(*primary_bitmap).is_some();
                    let mode = self
                        .graph_object_properties
                        .get(object)
                        .and_then(|properties| {
                            properties.named_properties.get("target-object-mode")
                        })
                        .copied()
                        .unwrap_or_default();
                    let old_primary = self
                        .graph_object_properties
                        .get(object)
                        .and_then(|properties| properties.format_resource)
                        .unwrap_or(-1);

                    // sub_497B60 rejects handles >= 0x4000; sub_43ECA0
                    // returns 255 for a missing sprite and 1 when the mode
                    // 0/2/5/6 rebuild cannot find the bitmap (sub_407F20).
                    // Modes 1/3/4 ignore the bitmap and succeed.
                    if *primary_bitmap as u32 >= 0x4000 {
                        return Some(Err(ethornell_vm::VmError::Runtime(format!(
                            "無効なビットマップ番号 [ {primary_bitmap} ] が指定されました"
                        ))));
                    }
                    if !sprite_valid {
                        return Some(Err(ethornell_vm::VmError::Runtime("無効なスプライトハンドルが指定されました".to_string())));
                    }
                    if matches!(mode, 0 | 2 | 5 | 6) && !bitmap_valid {
                        return Some(Err(ethornell_vm::VmError::Runtime(format!(
                            "指定されたビットマップ [ {primary_bitmap} ] は無効です"
                        ))));
                    }
                    let replaced = self.graph90_replace_sprite_primary(*object, *primary_bitmap)
                        .map_err(|_| ethornell_vm::VmError::Runtime(format!(
                            "指定されたビットマップ [ {primary_bitmap} ] は無効です"
                        )));
                    let replaced = match replaced {
                        Ok(replaced) => replaced,
                        Err(error) => return Some(Err(error)),
                    };
                    if tracing::enabled!(tracing::Level::INFO) {
                        let layer_state = self.graph_layers.get(object).map(|layer| {
                            (
                                layer.x,
                                layer.y,
                                layer.width,
                                layer.height,
                                layer.opacity,
                                layer.z,
                                layer.enabled,
                            )
                        });
                        let chain_drawable = self.display_tree.chain_drawable(*object);
                        let draw_eligible = self
                            .graph_layers
                            .get(object)
                            .is_some_and(|layer| self.should_draw_graph_layer(*object, layer));
                        let bitmap_format = self.bitmap_formats.get(primary_bitmap).copied();
                        let bitmap_alpha = self.graph_bitmap_pixels(*primary_bitmap).map(|image| {
                            let mut nonzero = 0usize;
                            let mut max = 0u8;
                            for pixel in image.rgba.as_chunks::<4>().0 {
                                if pixel[3] != 0 {
                                    nonzero += 1;
                                }
                                max = max.max(pixel[3]);
                            }
                            (nonzero, max)
                        });
                        let effective_opacity = self
                            .graph_object_properties
                            .get(object)
                            .map(RuntimeGraphObjectProperties::opacity);
                        let ignore_source_alpha = self
                            .graph_layers
                            .get(object)
                            .is_some_and(|layer| self.graph_layer_ignores_source_alpha(*object, layer));
                        tracing::info!(
                            object = *object,
                            mode,
                            old_primary,
                            primary_bitmap = *primary_bitmap,
                            sprite_valid,
                            bitmap_valid,
                            replaced,
                            ?layer_state,
                            native_position = ?self.graph_native_base_position(*object),
                            owner = ?self.graph_native_owners.get(object),
                            parent = ?self.display_tree.parent(*object),
                            chain_drawable,
                            draw_eligible,
                            ?bitmap_format,
                            ?bitmap_alpha,
                            ?effective_opacity,
                            ignore_source_alpha,
                            "GraphReplaceSpritePrimaryBitmap"
                        );
                    }
                    if replaced {
                        self.graph_redraw_requested = Some(false);
                    }
                    self.graph90_record_call(*object, id, &args);
                }
                ethornell_vm::Value::None
            }
            (0x90, 0x58) => {
                let args = Self::graph90_source_args(stack, 9);
                // sub_47C470: bitmap handles < 0x4000, transition and value
                // <= 256, priority < 0x10000; sub_462390 then fails on a
                // missing sprite (255), a missing bitmap (1) and bitmaps of
                // different sizes (2) in the legacy ABI.
                if args.len() != 9 {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "Graph90:58 expected nine arguments".into(),
                    )));
                }
                let fail = |what: String| Some(Err(ethornell_vm::VmError::Runtime(what)));
                // sub_47CF70: both bitmaps, mixing ratio (sub_498970),
                // transparency (sub_4989C0), priority, then sub_4628F0.
                if let Err(error) = target_checks::bitmap(args[3])
                    .and_then(|()| target_checks::bitmap(args[4]))
                    .and_then(|()| target_checks::mixing_ratio(args[5]))
                    .and_then(|()| target_checks::transparency(args[6]))
                    .and_then(|()| target_checks::priority(args[7]))
                {
                    return Some(Err(error));
                }
                if !self.graph90_object_matches(args[0], GRAPH90_SPRITE_TAG, 512, GRAPH90_CLASS_SPRITE)
                {
                    return fail("無効なスプライトハンドルが指定されました".into());
                }
                let sizes = [args[3], args[4]].map(|bitmap| {
                    self.query_bitmap_info(bitmap).map(|info| (info.width, info.height))
                });
                if sizes.iter().any(Option::is_none) {
                    return fail(format!(
                        "指定されたビットマップ [ {} , {} ] のいずれかが無効です",
                        args[3], args[4]
                    ));
                }
                if sizes[0] != sizes[1] {
                    // BGI 1.678.0 (493150) and 1.680.0 (496100) map the
                    // size mismatch to status 9. Their BP handlers ignore
                    // that status and leave the transition unconfigured.
                    if self.bp_profile == ethornell_vm::NativeAbiProfile::Modern {
                        return Some(Ok(ethornell_vm::Value::None));
                    }
                    return fail(format!(
                        "ビットマップ [ {} , {} ] のサイズが一致しません",
                        args[3], args[4]
                    ));
                }
                {
                    self.graph90_begin_sprite_configuration(args[0], 1);
                    self.graph90_set_common_state(
                        args[0],
                        Some((args[1], args[2])),
                        Some(1),
                        Some(args[6]),
                        Some(args[7]),
                    );
                    let configured = self.configure_transition_node(
                        args[0], args[1], args[2], args[3], args[4], args[5], args[6], args[7],
                        args[8],
                    );
                    self.graph90_record_call(args[0], id, &args);
                    let layer = self.graph_layers.get(&args[0]);
                    let layer_key = layer.map(|layer| layer.key.as_str());
                    let layer_enabled = layer.map(|layer| layer.enabled).unwrap_or(false);
                    let object_enabled = self
                        .graph_object_enabled
                        .get(&args[0])
                        .copied()
                        .unwrap_or(true);
                    let draw_enabled = self
                        .graph_object_draw_enabled
                        .get(&args[0])
                        .copied()
                        .unwrap_or(true);
                    let chain_drawable = self.display_tree.chain_drawable(args[0]);
                    let draw_eligible =
                        layer.is_some_and(|layer| self.should_draw_graph_layer(args[0], layer));
                    let primary_size = self.bitmap_dimensions.get(&args[3]).copied();
                    let secondary_size = self.bitmap_dimensions.get(&args[4]).copied();
                    tracing::info!(
                        sprite = args[0],
                        x = args[1],
                        y = args[2],
                        primary = args[3],
                        secondary = args[4],
                        ?primary_size,
                        ?secondary_size,
                        transition_value = args[5],
                        alpha = args[6],
                        priority = args[7],
                        transition_mode = args[8],
                        configured,
                        ?layer_key,
                        layer_enabled,
                        object_enabled,
                        draw_enabled,
                        chain_drawable,
                        draw_eligible,
                        parent = ?self.display_tree.parent(args[0]),
                        "GraphConfigureSpriteDualBitmap"
                    );
                }
                ethornell_vm::Value::None
            }
            (0x90, 0x59) => {
                let args = Self::graph90_source_args(stack, 13);
                // sub_47D0D0: priority, transparency, blend mode, then
                // sub_43EBB0: unknown sprite (255), bitmap (1), a scaled
                // extent below two pixels (8).
                if args.len() == 13 {
                    if let Err(error) =
                        Self::graph90_validate_sprite_arguments(id, args[12], args[11], args[10], &[])
                    {
                        return Some(Err(error));
                    }
                    if !self.graph90_object_matches(args[0], GRAPH90_SPRITE_TAG, 512, GRAPH90_CLASS_SPRITE) {
                        return Some(Err(ethornell_vm::VmError::Runtime(
                            "無効なスプライトハンドルが指定されました".into(),
                        )));
                    }
                    let Some(info) = self.query_bitmap_info(args[3]) else {
                        return Some(Err(ethornell_vm::VmError::Runtime(format!(
                            "無効なビットマップ [ {} ] が指定されました",
                            args[3]
                        ))));
                    };
                    let width = (i64::from(info.width) * i64::from(args[7])) >> 16;
                    let height = (i64::from(info.height) * i64::from(args[8])) >> 16;
                    if width < 2 || height < 2 {
                        return Some(Err(ethornell_vm::VmError::Runtime(format!(
                            "無効な伸縮倍率 [ {} , {} ] が指定されました",
                            args[7], args[8]
                        ))));
                    }
                }
                if args.len() == 13
                    && self.graph90_object_matches(
                        args[0],
                        GRAPH90_SPRITE_TAG,
                        512,
                        GRAPH90_CLASS_SPRITE,
                    )
                {
                    self.graph90_begin_sprite_configuration(args[0], 2);
                    self.graph90_set_common_state(
                        args[0],
                        Some((args[1], args[2])),
                        Some(args[10]),
                        Some(args[11]),
                        Some(args[12]),
                    );
                    self.graph_object_properties
                        .entry(args[0])
                        .or_default()
                        .format_resource = Some(args[3]);
                    {
                        let properties = self.graph_object_properties.entry(args[0]).or_default();
                        properties
                            .named_properties
                            .insert("mode2-transform-x".to_string(), args[4]);
                        properties
                            .named_properties
                            .insert("mode2-transform-y".to_string(), args[5]);
                        properties
                            .named_properties
                            .insert("mode2-rotation-16-16".to_string(), args[6]);
                        properties
                            .named_properties
                            .insert("mode2-scale-x-16-16".to_string(), args[7]);
                        properties
                            .named_properties
                            .insert("mode2-scale-y-16-16".to_string(), args[8]);
                        properties
                            .named_properties
                            .insert("mode2-raster-mode-flag".to_string(), args[9]);
                    }
                    let configured = self.graph90_sync_mode2_primary_layer(&args);
                    let layer = self.graph_layers.get(&args[0]);
                    tracing::info!(
                        sprite = args[0],
                        x = args[1],
                        y = args[2],
                        primary = args[3],
                        transform_x = args[4],
                        transform_y = args[5],
                        rotation_16_16 = args[6],
                        scale_x_16_16 = args[7],
                        scale_y_16_16 = args[8],
                        raster_mode_flag = args[9],
                        alpha_parameter = args[11],
                        priority = args[12],
                        configured,
                        layer_x = ?layer.map(|layer| layer.x),
                        layer_y = ?layer.map(|layer| layer.y),
                        layer_width = ?layer.map(|layer| layer.width),
                        layer_height = ?layer.map(|layer| layer.height),
                        draw_eligible = layer.is_some_and(|layer| self.should_draw_graph_layer(args[0], layer)),
                        parent = ?self.display_tree.parent(args[0]),
                        "GraphConfigureSpriteMode2"
                    );
                    self.graph90_record_call(args[0], id, &args);
                }
                ethornell_vm::Value::None
            }
            (0x90, 0x5A) => {
                let args = Self::graph90_source_args(stack, 10);
                if args.len() == 10 {
                    if let Err(error) = target_checks::priority(args[9])
                        .and_then(|()| target_checks::effect_level(args[8]))
                        .and_then(|()| target_checks::effect_mode(args[7]))
                        .and_then(|()| target_checks::effect_level(args[6]))
                    {
                        return Some(Err(error));
                    }
                    if !self.graph90_object_matches(args[0], GRAPH90_SPRITE_TAG, 512, GRAPH90_CLASS_SPRITE) {
                        return Some(Err(ethornell_vm::VmError::Runtime(
                            "無効なスプライトハンドルが指定されました".into(),
                        )));
                    }
                }
                if args.len() == 10
                    && self.graph90_object_matches(
                        args[0],
                        GRAPH90_SPRITE_TAG,
                        512,
                        GRAPH90_CLASS_SPRITE,
                    )
                {
                    self.graph90_begin_sprite_configuration(args[0], 3);
                    self.graph90_set_common_state(
                        args[0],
                        Some((args[1], args[2])),
                        Some(args[7]),
                        Some(args[8]),
                        Some(args[9]),
                    );
                    let properties = self.graph_object_properties.entry(args[0]).or_default();
                    properties.format_resource = Some(args[3]);
                    properties.native.fixed_parameter_16_16 = args[6].wrapping_shl(16);
                    properties
                        .named_properties
                        .insert("mode3-mask-resource".to_string(), args[4]);
                    properties
                        .named_properties
                        .insert("mode3-mask-parameter".to_string(), args[5]);
                    properties
                        .named_properties
                        .insert("mode3-fixed-parameter".to_string(), args[6]);
                    self.graph90_sync_mode3_primary_layer(&args);
                    if let Err(error)=self.configure_sprite_mask(&args) {return Some(Err(error));}
                    self.graph90_record_call(args[0], id, &args);
                }
                ethornell_vm::Value::None
            }
            (0x90, 0x5B) => {
                let args = Self::graph90_source_args(stack, 10);
                // sub_47D3F0: both bitmaps, transparency (sub_4989C0) and
                // priority, then sub_462990's codes.
                if args.len() == 10 {
                    if let Err(error) = target_checks::bitmap(args[3])
                        .and_then(|()| target_checks::bitmap(args[4]))
                        .and_then(|()| target_checks::transparency(args[8]))
                        .and_then(|()| target_checks::priority(args[9]))
                    {
                        return Some(Err(error));
                    }
                    if !self.graph90_object_matches(args[0], GRAPH90_SPRITE_TAG, 512, GRAPH90_CLASS_SPRITE) {
                        return Some(Err(ethornell_vm::VmError::Runtime(
                            "無効なスプライトハンドルが指定されました".into(),
                        )));
                    }
                }
                if args.len() == 10
                    && self.graph90_object_matches(
                        args[0],
                        GRAPH90_SPRITE_TAG,
                        512,
                        GRAPH90_CLASS_SPRITE,
                    )
                {
                    self.graph90_begin_sprite_configuration(args[0], 4);
                    // sub_427490 -> sub_427C30: p7 goes to vtable+72
                    // (SetAlpha, no range check), p8 to sub_41B9C0 (the
                    // +196 mask alpha checked by sub_4989C0), p5 is the
                    // maximum distance and p6 the ripple number.
                    self.graph90_set_common_state(
                        args[0],
                        Some((args[1], args[2])),
                        Some(1),
                        None,
                        Some(args[9]),
                    );
                    self.set_graph_object_alpha_recursive_raw(args[0], args[7]);
                    let properties = self.graph_object_properties.entry(args[0]).or_default();
                    properties.format_resource = Some(args[3]);
                    properties.mask_alpha = args[8];
                    properties.native.mask_alpha = args[8];
                    properties
                        .named_properties
                        .insert("mode4-effect-resource".to_string(), args[4]);
                    properties
                        .named_properties
                        .insert("mode4-record-count".to_string(), args[5]);
                    properties
                        .named_properties
                        .insert("mode4-record-pointer".to_string(), args[6]);
                    self.graph90_sync_mode4_primary_layer(&args);
                    self.graph90_bind_vm_effect(args[0],args[3],args[4]);
                    if let Err(reason) = self.graph90_refresh_vm_effect(args[0]) {
                        let message = if reason.contains("primary") {
                            format!("無効なビットマップ [ {} ] が指定されました", args[3])
                        } else if reason == "missing VM vector bitmap" {
                            format!(
                                "ベクトル＆ディスタンスマップとして指定されたビットマップ [ {} ] は無効です",
                                args[4]
                            )
                        } else if reason.contains("vector") || reason.contains("auxiliary") {
                            format!(
                                "指定されたビットマップ [ {} ] はベクトル＆ディスタンスマップではない、\n\n或いはビットマップ [ {} ] とサイズが一致していません",
                                args[4], args[3]
                            )
                        } else {
                            format!("指定された波紋 [ {} ] は登録されていません", args[6])
                        };
                        return Some(Err(ethornell_vm::VmError::Runtime(message)));
                    }
                    self.graph90_record_call(args[0], id, &args);
                }
                ethornell_vm::Value::None
            }
            (0x90, 0x5C) => {
                let args = Self::graph90_source_args(stack, 17);
                if args.len() != 17 {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "Graph90:5C expected seventeen arguments".into(),
                    )));
                }
                // sub_47D710: bitmap, mixing ratio (sub_498970), blend mode,
                // transparency, priority.
                if let Err(error) = target_checks::bitmap(args[4])
                    .and_then(|()| target_checks::mixing_ratio(args[6]))
                    .and_then(|()| target_checks::effect_mode(args[14]))
                    .and_then(|()| target_checks::effect_level(args[15]))
                    .and_then(|()| target_checks::priority(args[16]))
                {
                    return Some(Err(error));
                }
                // sub_43EAB0 / sub_427AA0 result codes: 255 missing sprite,
                // 0x80000001/2 missing primary/secondary bitmap (fatal),
                // 0x80000003 secondary of another size or format (silent,
                // after the common state was applied), 0x80000004 projected
                // extent below 2 (fatal).
                if !self.graph90_object_matches(
                    args[0],
                    GRAPH90_SPRITE_TAG,
                    512,
                    GRAPH90_CLASS_SPRITE,
                ) {
                    return Some(Err(ethornell_vm::VmError::Runtime("無効なスプライトハンドルが指定されました".to_string())));
                }
                let primary = self.query_bitmap_info(args[4]);
                let secondary = (args[5] != -1).then(|| self.query_bitmap_info(args[5]));
                if primary.is_none() || secondary.as_ref().is_some_and(Option::is_none) {
                    return Some(Err(ethornell_vm::VmError::Runtime(format!(
                        "指定されたビットマップ [ {} , {} ] のいずれかが無効です",
                        args[4], args[5]
                    ))));
                }
                if let (Some(primary), Some(Some(secondary))) = (&primary, &secondary)
                    && (primary.width, primary.height, primary.format)
                        != (secondary.width, secondary.height, secondary.format)
                {
                    self.graph90_set_fixed_common_state(
                        args[0],
                        args[1],
                        args[2],
                        args[3],
                        Some(args[14]),
                        Some(args[15]),
                        Some(args[16]),
                    );
                    return Some(Ok(ethornell_vm::Value::None));
                }
                {
                    self.graph90_begin_sprite_configuration(args[0], 5);
                    self.graph90_set_fixed_common_state(
                        args[0],
                        args[1],
                        args[2],
                        args[3],
                        Some(args[14]),
                        Some(args[15]),
                        Some(args[16]),
                    );
                    let properties = self.graph_object_properties.entry(args[0]).or_default();
                    properties.format_resource = Some(args[4]);
                    properties
                        .named_properties
                        .insert("mode5-z-16-16".to_string(), args[3]);
                    properties
                        .named_properties
                        .insert("mode5-secondary-bitmap".to_string(), args[5]);
                    properties
                        .named_properties
                        .insert("mode5-transition-value".to_string(), args[6]);
                    properties
                        .named_properties
                        .insert("mode5-transition-current".to_string(), args[6]);
                    properties
                        .named_properties
                        .insert("mode5-secondary-parameter".to_string(), args[7]);
                    properties
                        .named_properties
                        .insert("mode5-fixed-parameter-x".to_string(), args[8]);
                    properties
                        .named_properties
                        .insert("mode5-fixed-parameter-y".to_string(), args[9]);
                    for (index, value) in args[10..=13].iter().copied().enumerate() {
                        properties
                            .named_properties
                            .insert(format!("mode5-transform-parameter-{index}"), value);
                    }
                    let configured = self.graph90_sync_mode5_primary_layer(&args);
                    let primary_size = self
                        .resource_image_region(args[4])
                        .map(|(_, region)| (region.width, region.height));
                    let layer_state = self.graph_layers.get(&args[0]).map(|layer| {
                        (
                            layer.x,
                            layer.y,
                            layer.width,
                            layer.height,
                            layer.scale_x,
                            layer.scale_y,
                            layer.opacity,
                            layer.z,
                            layer.enabled,
                        )
                    });
                    let object_enabled = self
                        .graph_object_enabled
                        .get(&args[0])
                        .copied()
                        .unwrap_or(true);
                    let draw_enabled = self
                        .graph_object_draw_enabled
                        .get(&args[0])
                        .copied()
                        .unwrap_or(true);
                    let chain_drawable = self.display_tree.chain_drawable(args[0]);
                    let draw_eligible = self
                        .graph_layers
                        .get(&args[0])
                        .is_some_and(|layer| self.should_draw_graph_layer(args[0], layer));
                    let cache_nonzero_alpha =
                        self.graph_object_properties
                            .get(&args[0])
                            .and_then(|properties| {
                                properties
                                    .named_properties
                                    .get("mode5-cache-nonzero-alpha")
                                    .copied()
                            });
                    let cache_max_alpha =
                        self.graph_object_properties
                            .get(&args[0])
                            .and_then(|properties| {
                                properties
                                    .named_properties
                                    .get("mode5-cache-max-alpha")
                                    .copied()
                            });
                    let property_40 = self
                        .graph_object_properties
                        .get(&args[0])
                        .and_then(|properties| properties.properties.get(&0x40).copied());
                    let global_offset_gate = self
                        .graph_object_properties
                        .get(&args[0])
                        .map(|properties| properties.native.global_display_offset_enabled)
                        .unwrap_or_default();
                    let world_state = self.graph_layers.get(&args[0]).map(|layer| {
                        let (x, y, z) = self.layer_world_transform(args[0], layer);
                        (x, y, z)
                    });
                    let origin_offset =
                        self.graph_object_properties
                            .get(&args[0])
                            .map(|properties| {
                                (
                                    properties
                                        .named_properties
                                        .get("mode5-origin-offset-x")
                                        .copied(),
                                    properties
                                        .named_properties
                                        .get("mode5-origin-offset-y")
                                        .copied(),
                                )
                            });
                    tracing::info!(
                        sprite = args[0],
                        x_16_16 = args[1],
                        y_16_16 = args[2],
                        z_16_16 = args[3],
                        primary = args[4],
                        secondary = args[5],
                        transition_value = args[6],
                        secondary_parameter = args[7],
                        constructor_base_x = args[8],
                        constructor_base_y = args[9],
                        rotation_16_16 = args[10],
                        perspective = args[11],
                        project_position = args[12],
                        transform_parameter_3 = args[13],
                        ?property_40,
                        graph_center = ?self.graph_config.center,
                        global_display_offset = ?self.graph_global_offset,
                        global_offset_gate,
                        ?origin_offset,
                        ?world_state,
                        ?primary_size,
                        alpha_parameter = args[15],
                        priority = args[16],
                        configured,
                        ?layer_state,
                        object_enabled,
                        draw_enabled,
                        chain_drawable,
                        draw_eligible,
                        ?cache_nonzero_alpha,
                        ?cache_max_alpha,
                        layer_key = ?self.graph_layers.get(&args[0]).map(|layer| layer.key.as_str()),
                        parent = ?self.display_tree.parent(args[0]),
                        "GraphConfigureSpriteMode5"
                    );
                    self.graph90_record_call(args[0], id, &args);
                    if let Some((width, height)) = self.graph90_sprite_projected_extent(args[0])
                        && (width < 2 || height < 2)
                    {
                        return Some(Err(ethornell_vm::VmError::Runtime(format!(
                            "無効な投射スケール [ {} ] が指定されました",
                            args[11]
                        ))));
                    }
                }
                ethornell_vm::Value::None
            }
            (0x90, 0x5D) => {
                let args = Self::graph90_source_args(stack, 20);
                if args.len()!=20 {return Some(Err(ethornell_vm::VmError::Runtime("90:5D expected twenty arguments".into())));}
                // sub_47DA60: bitmap, mixing ratio, blend mode, transparency,
                // priority; sub_462A10: unknown sprite (255), bitmaps (1),
                // projection scale (8).
                if let Err(error) = target_checks::bitmap(args[4])
                    .and_then(|()| target_checks::mixing_ratio(args[6]))
                    .and_then(|()| target_checks::effect_mode(args[17]))
                    .and_then(|()| target_checks::effect_level(args[18]))
                    .and_then(|()| target_checks::priority(args[19]))
                {
                    return Some(Err(error));
                }
                if !self.graph90_object_matches(args[0], GRAPH90_SPRITE_TAG, 512, GRAPH90_CLASS_SPRITE) {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "無効なスプライトハンドルが指定されました".into(),
                    )));
                }
                if args.len() == 20
                    && self.graph90_object_matches(
                        args[0],
                        GRAPH90_SPRITE_TAG,
                        512,
                        GRAPH90_CLASS_SPRITE,
                    )
                {
                    self.graph90_set_fixed_common_state(
                        args[0],
                        args[1],
                        args[2],
                        args[3],
                        Some(args[17]),
                        Some(args[18]),
                        Some(args[19]),
                    );
                    let primary_info=self.query_bitmap_info(args[4]);
                    let secondary_info=if args[5]==-1 {None}else{self.query_bitmap_info(args[5])};
                    if primary_info.is_none() || args[5]!=-1 && secondary_info.is_none() {return Some(Err(ethornell_vm::VmError::Runtime(format!("指定されたビットマップ [ {} , {} ] のいずれかが無効です", args[4], args[5]))));}
                    if let (Some(primary),Some(secondary))=(primary_info,secondary_info) {
                        if primary.width!=secondary.width || primary.height!=secondary.height || primary.format!=secondary.format {return Some(Ok(ethornell_vm::Value::None));}
                    }
                    self.graph90_begin_sprite_configuration(args[0], 6);
                    let properties = self.graph_object_properties.entry(args[0]).or_default();
                    properties.format_resource = Some(args[4]);
                    properties
                        .named_properties
                        .insert("mode6-z-16-16".to_string(), args[3]);
                    properties
                        .named_properties
                        .insert("mode6-secondary-bitmap".to_string(), args[5]);
                    properties
                        .named_properties
                        .insert("mode6-transition-value".to_string(), args[6]);
                    properties
                        .named_properties
                        .insert("mode6-secondary-parameter".to_string(), args[7]);
                    properties
                        .named_properties
                        .insert("mode6-fixed-parameter-x".to_string(), args[8]);
                    properties
                        .named_properties
                        .insert("mode6-fixed-parameter-y".to_string(), args[9]);
                    for (index, value) in args[10..=16].iter().copied().enumerate() {
                        properties
                            .named_properties
                            .insert(format!("mode6-transform-parameter-{index}"), value);
                    }
                    self.native_mode6_rasters.remove(&args[0]);
                    let configured = self.graph90_sync_mode6_primary_layer(&args);
                    let primary_size = self
                        .resource_image_region(args[4])
                        .map(|(_, region)| (region.width, region.height));
                    let layer_state = self.graph_layers.get(&args[0]).map(|layer| {
                        (
                            layer.x,
                            layer.y,
                            layer.width,
                            layer.height,
                            layer.scale_x,
                            layer.scale_y,
                            layer.opacity,
                            layer.z,
                            layer.enabled,
                        )
                    });
                    let object_enabled = self
                        .graph_object_enabled
                        .get(&args[0])
                        .copied()
                        .unwrap_or(true);
                    let draw_enabled = self
                        .graph_object_draw_enabled
                        .get(&args[0])
                        .copied()
                        .unwrap_or(true);
                    let chain_drawable = self.display_tree.chain_drawable(args[0]);
                    let draw_eligible = self
                        .graph_layers
                        .get(&args[0])
                        .is_some_and(|layer| self.should_draw_graph_layer(args[0], layer));
                    tracing::info!(
                        sprite = args[0],
                        x_16_16 = args[1],
                        y_16_16 = args[2],
                        z_16_16 = args[3],
                        primary = args[4],
                        ?primary_size,
                        alpha_parameter = args[18],
                        priority = args[19],
                        configured,
                        ?layer_state,
                        object_enabled,
                        draw_enabled,
                        chain_drawable,
                        draw_eligible,
                        parent = ?self.display_tree.parent(args[0]),
                        "GraphConfigureSpriteMode6"
                    );
                    if let Some((width, height)) = self.graph90_sprite_projected_extent(args[0])
                        && (width < 2 || height < 2)
                    {
                        return Some(Err(ethornell_vm::VmError::Runtime(format!(
                            "無効な投射スケール [ {} ] が指定されました",
                            args[14]
                        ))));
                    }
                    self.graph90_record_call(args[0], id, &args);
                } else {return Some(Err(ethornell_vm::VmError::Runtime("90:5D invalid sprite object".into())));}
                ethornell_vm::Value::None
            }
            (0x90, 0x60) => {
                let handle = self.graph90_allocate_object(
                    GRAPH90_FILTER_TAG,
                    8,
                    GRAPH90_CLASS_FILTER,
                    NativeDisplayKind::Filter,
                    7,
                );
                if handle == 0 {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "これ以上、フィルターオブジェクトを生成する事は出来ません".into(),
                    )));
                }
                self.graph_object_properties
                    .entry(handle)
                    .or_default()
                    .blend_mode = 192;
                ethornell_vm::Value::Int(handle)
            }
            (0x90, 0x61) => {
                let handle = pop_int_value(stack).unwrap_or_default();
                let released = self.graph90_release_object(
                    handle,
                    GRAPH90_FILTER_TAG,
                    8,
                    GRAPH90_CLASS_FILTER,
                );
                if !released {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "無効なフィルターハンドルが指定されました".into(),
                    )));
                }
                ethornell_vm::Value::None
            }
            (0x90, 0x64) => {
                let args = Self::graph90_source_args(stack, 2);
                if let [handle, _] = args.as_slice()
                    && !self.graph90_object_matches(*handle, GRAPH90_FILTER_TAG, 8, GRAPH90_CLASS_FILTER)
                {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "無効なフィルターハンドルが指定されました".into(),
                    )));
                }
                if let [handle, enabled] = args.as_slice()
                    && self.graph90_object_matches(
                        *handle,
                        GRAPH90_FILTER_TAG,
                        8,
                        GRAPH90_CLASS_FILTER,
                    )
                {
                    self.graph90_set_enabled(*handle, *enabled != 0);
                    self.graph90_record_call(*handle, id, &args);
                }
                ethornell_vm::Value::None
            }
            (0x90, 0x65 | 0x66) => {
                let args=Self::graph90_source_args(stack,if id==0x65{4}else{7});
                if let Err(error)=self.configure_native_filter(id,&args){return Some(Err(error));}
                self.graph90_record_call(args[0],id,&args);
                ethornell_vm::Value::None
            }
            (0x90, 0x70) => {
                let grid = if self.bp_profile == ethornell_vm::NativeAbiProfile::WaveMaster {
                    // 419130 initializes the view and its square tile size at creation.
                    let args = Self::graph90_source_args(stack, 3);
                    let [cols, rows, tile] = args.as_slice() else {
                        return Some(Err(ethornell_vm::VmError::Runtime("Missing WaveMaster map dimensions".into())));
                    };
                    let [cols, rows, tile] = [*cols as u32, *rows as u32, *tile as u32];
                    let raster_extent = |cells: u32| cells.checked_add(1)?.checked_mul(tile);
                    let valid = cols != 0 && rows != 0 && tile != 0 && tile % 4 == 0
                        && raster_extent(cols)
                            .zip(raster_extent(rows))
                            .is_some_and(|(w, h)| snapshot::raster_byte_len(w, h).is_ok());
                    if !valid {
                        return Some(Err(ethornell_vm::VmError::Runtime("Invalid WaveMaster map dimensions".into())));
                    }
                    Some([cols, rows, tile, tile])
                } else {
                    None
                };
                let handle = self.graph90_allocate_object(
                    GRAPH90_MAP_TAG,
                    8,
                    GRAPH90_CLASS_MAP,
                    NativeDisplayKind::Map,
                    1,
                );
                if handle == 0 {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "これ以上、マップオブジェクトを生成する事は出来ません".into(),
                    )));
                }
                if let Some(grid) = grid {
                    self.initialize_native_map(handle, grid);
                }
                ethornell_vm::Value::Int(handle)
            }
            (0x90, 0x71) => {
                let handle = pop_int_value(stack).unwrap_or_default();
                let released =
                    self.graph90_release_object(handle, GRAPH90_MAP_TAG, 8, GRAPH90_CLASS_MAP);
                if !released {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "無効なマップハンドルが指定されました".into(),
                    )));
                }
                ethornell_vm::Value::None
            }
            (0x90, 0x74) => {
                let args = Self::graph90_source_args(stack, 2);
                if let [handle, _] = args.as_slice()
                    && !self.graph90_object_matches(*handle, GRAPH90_MAP_TAG, 8, GRAPH90_CLASS_MAP)
                {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "無効なマップハンドルが指定されました".into(),
                    )));
                }
                if let [handle, enabled] = args.as_slice()
                    && self.graph90_object_matches(*handle, GRAPH90_MAP_TAG, 8, GRAPH90_CLASS_MAP)
                {
                    self.graph90_set_enabled(*handle, *enabled != 0);
                    self.graph90_record_call(*handle, id, &args);
                }
                ethornell_vm::Value::None
            }
            (0x90, 0x75 | 0x76 | 0x79 | 0x7A) => {
                let count=match id{0x75=>7,0x76=>5,0x79=>6,_=>2};
                let args=Self::graph90_source_args(stack,count);
                if let Err(error)=self.configure_native_map(id,&args){return Some(Err(error));}
                self.graph90_record_call(args[0],id,&args);
                ethornell_vm::Value::None
            }
            (0x90, 0x77) if self.bp_profile == ethornell_vm::NativeAbiProfile::WaveMaster => {
                let args = Self::graph90_source_args(stack, 5);
                if args.len() != 5 {
                    return Some(Err(ethornell_vm::VmError::Runtime("Missing WaveMaster map viewport arguments".into())));
                }
                if let Err(error) = self.configure_native_map(id, &args) {
                    return Some(Err(error));
                }
                self.graph90_record_call(args[0], id, &args);
                ethornell_vm::Value::None
            }
            (0x90, 0x78) => unreachable!("90:78 uses the VM u16 tile-table bridge"),
            (0x90, 0x8d) if self.bp_profile == ethornell_vm::NativeAbiProfile::WaveMaster => {
                let Ok(args) = Self::graph90_source_args(stack, 6).try_into() else {
                    return Some(Err(ethornell_vm::VmError::Runtime("Missing WaveMaster window blit arguments".into())));
                };
                return Some(self.wave_master_blit_window(args).map(|()| ethornell_vm::Value::None));
            }
            (0x90, 0x91) => {
                let scope_value = pop_int_value(stack).unwrap_or_default();
                let mode = pop_int_value(stack).unwrap_or_default();
                let accepted = self
                    .graph_defaults
                    .configure_message_input_scope(mode, scope_value);
                tracing::info!(mode, scope_value, accepted, "GraphSetMessageInputScope");
                ethornell_vm::Value::None
            }
            (0x90, 0x92) => {
                let enabled = pop_int_value(stack).unwrap_or_default();
                self.graph_defaults.message_input_filter_enabled = enabled != 0;
                tracing::info!(enabled, "GraphSetMessageInputFilter");
                ethornell_vm::Value::None
            }
            (0x90, 0x9E) => {
                // Script order is (character_count, bitmap): sub_47EEA0's
                // second pop is the count it checks first (sub_433320). The
                // strip becomes private full-width glyphs from U+FF01.
                let bitmap = pop_int_value(stack).unwrap_or_default();
                let character_count = pop_int_value(stack).unwrap_or_default();
                // sub_433320: count > 0xFF (unsigned) (1), missing bitmap
                // (2), width not divisible (3) are fatal; 0 clears.
                let fail = |message: String| Some(Err(ethornell_vm::VmError::Runtime(message)));
                if character_count as u32 > 0xFF {
                    return fail(format!("無効な文字数 [ {character_count} ] が指定されました"));
                }
                if character_count == 0 {
                    self.fullwidth_glyph_bitmap = None;
                    self.fullwidth_glyph_count = 0;
                    self.fullwidth_glyph_cell_width = 0;
                } else {
                    let Some((width, _height)) = self.bitmap_dimensions.get(&bitmap).copied() else {
                        return fail(format!("無効なビットマップ [ {bitmap} ] が指定されました"));
                    };
                    let count = character_count as u32;
                    if width % count != 0 {
                        return fail(format!("指定されたビットマップ [ {bitmap} ] は適合しません"));
                    }
                    self.fullwidth_glyph_bitmap = Some(bitmap);
                    self.fullwidth_glyph_count = character_count;
                    self.fullwidth_glyph_cell_width = (width / count) as i32;
                }
                tracing::info!(
                    bitmap,
                    character_count,
                    cell_width = self.fullwidth_glyph_cell_width,
                    "GraphRegisterFullwidthGlyphStrip"
                );
                ethornell_vm::Value::None
            }
            (0x90, 0xA0) | (0x90, 0xA2) | (0x90, 0xA3) => {
                unreachable!("CProcSelect parameters are decoded by the VM pointer bridge")
            }
            (0x90, 0xA4) => {
                let style_b = pop_int_value(stack).unwrap_or_default();
                let style_a = pop_int_value(stack).unwrap_or_default();
                self.graph_item_selection_highlight_styles = [style_a, style_b];
                tracing::info!(style_a, style_b, "GraphSetItemSelectionHighlightStyles");
                ethornell_vm::Value::None
            }
            (0x90, 0xA5) => {
                let input_mask = pop_int_value(stack).unwrap_or_default();
                self.graph_item_selection_input_mask = input_mask;
                tracing::info!(
                    input_mask = format_args!("0x{input_mask:08X}"),
                    "GraphSetItemSelectionInputMask"
                );
                ethornell_vm::Value::None
            }
            (0x90, 0xA6) => {
                let arg3 = pop_int_value(stack).unwrap_or_default();
                let arg2 = pop_int_value(stack).unwrap_or_default();
                let arg1 = pop_int_value(stack).unwrap_or_default();
                let alternate_key_mode = pop_int_value(stack).unwrap_or_default();
                self.graph_item_selection_navigation = [alternate_key_mode, arg1, arg2, arg3];
                tracing::info!(
                    alternate_key_mode,
                    arg1,
                    arg2,
                    arg3,
                    "GraphSetItemSelectionNavigationParameters"
                );
                ethornell_vm::Value::None
            }
            (0x90, 0xA7) => {
                // The VM owns the BP pointer conversion and exact 16-DWORD
                // copy before calling set_item_selection_column_layout().
                // This fallback only consumes a direct API call safely.
                let args = pop_args(stack, 2);
                tracing::debug!(args = ?summarize_values(&args), "GraphSetItemSelectionColumnLayout fallback");
                ethornell_vm::Value::None
            }
            (0x90, 0xAF) => {
                let value = pop_int_value(stack).unwrap_or_default();
                self.graph_interactive_procedure_poll_gate = value;
                tracing::info!(value, "GraphSetInteractiveProcedurePollGate");
                ethornell_vm::Value::None
            }
            (0x90, 0xB0) | (0x90, 0xB1) => {
                unreachable!("CProcSelect parameters are decoded by the VM pointer bridge")
            }
            (0x90, 0xBD) => {
                let _args = pop_args(stack, 2);
                ethornell_vm::Value::Int(0)
            }
            (0x90, 0xC0) => {
                // sub_47FB40 -> sub_401EF0: reads only the 48-byte BG/BMP
                // header, creates the bitmap in its size and pixel format
                // (plus the embedded point) and clears it to zero. A missing
                // file (-1) and a non-BG header are fatal.
                let file = pop_string_value(stack).unwrap_or_default();
                let archive = pop_string_value(stack).unwrap_or_default();
                let target = pop_int_value(stack).unwrap_or_default();
                if let Err(error) = target_checks::bitmap(target) {
                    return Some(Err(error));
                }
                let Some(entry) = find_runtime_resource(&self.manager, &archive, &file) else {
                    return Some(Err(ethornell_vm::VmError::Runtime(format!(
                        "指定されたファイル [ {archive} : {file} ] は存在しません"
                    ))));
                };
                let is_bg = self.manager.read_by_entry_raw(&entry).is_ok_and(|bytes| {
                    ethornell_image::is_cbg_header(&bytes) || bytes.starts_with(b"BM")
                });
                if !is_bg || !self.load_graph_image_resource(target, &archive, &file) {
                    return Some(Err(ethornell_vm::VmError::Runtime(format!(
                        "指定されたファイル [ {archive} : {file} ] はBG形式ではありません"
                    ))));
                }
                if let Some(&(width, height)) = self.bitmap_dimensions.get(&target) {
                    let format = self.bitmap_formats.get(&target).copied().unwrap_or(2);
                    let pixel = if format == 2 { [0, 0, 0, 0] } else { [0, 0, 0, 255] };
                    let key = format!("runtime:bitmap:{target}");
                    self.store_graph_image(
                        key.clone(),
                        DecodedImage { width, height, rgba: pixel.repeat(width as usize * height as usize) },
                    );
                    if let Some(resource) = self.graph_resources.get_mut(&target) {
                        resource.key = key;
                    }
                }
                ethornell_vm::Value::None
            }
            (0x90, 0xC2) => {
                // sub_47FC00: both bitmap checks, then sub_405590's codes.
                let direction = pop_int_value(stack).unwrap_or_default();
                let source = pop_int_value(stack).unwrap_or_default();
                let destination = pop_int_value(stack).unwrap_or_default();
                if let Err(error) =
                    target_checks::bitmap(destination).and_then(|()| target_checks::bitmap(source))
                {
                    return Some(Err(error));
                }
                if let Err(code) = self.flip_graph_bitmap(destination, source, direction) {
                    return Some(Err(ethornell_vm::VmError::Runtime(match code {
                        0x8000_0009 => format!("出力先に指定されたビットマップ [ {destination} ] は無効です"),
                        0x8000_000A => format!("参照元に指定されたビットマップ [ {source} ] は無効です"),
                        _ => format!("無効な方向 [ {direction} ] が指定されました"),
                    })));
                }
                ethornell_vm::Value::None
            }
            (0x90, 0xC3) => {
                // sub_47FCF0: both bitmap checks, then sub_405090's codes.
                let source = pop_int_value(stack).unwrap_or_default();
                let destination = pop_int_value(stack).unwrap_or_default();
                if let Err(error) =
                    target_checks::bitmap(destination).and_then(|()| target_checks::bitmap(source))
                {
                    return Some(Err(error));
                }
                if let Err(code) = self.downsample_graph_bitmap_half(destination, source) {
                    return Some(Err(ethornell_vm::VmError::Runtime(match code {
                        0x8000_0006 => format!("参照元に指定されたビットマップ [ {source} ] は小さすぎます"),
                        _ => format!("参照元に指定されたビットマップ [ {source} ] は無効です"),
                    })));
                }
                ethornell_vm::Value::None
            }
            (0x90, 0xC4) => {
                if file_policy::restricted() {return Some(Err(ethornell_vm::VmError::Runtime("unsupported external bitmap descriptor import".into())));}
                let pixel_mode = pop_int_value(stack).unwrap_or_default();
                let file = pop_string_value(stack).unwrap_or_default();
                let destination = pop_int_value(stack).unwrap_or_default();
                let status = if !matches!(pixel_mode, -1 | 1 | 2 | 3) {
                    -1
                } else if let Some(bytes) = read_runtime_bytes(&self.manager, "", &file) {
                    match Some(bytes)
                        .and_then(|bytes| decode_image(&bytes).ok())
                    {
                        Some(image) => {
                            // The target writes a GDI+ bitmap descriptor through
                            // the BP destination. VM-owned pointer emission is
                            // intentionally not guessed in this host fallback.
                            tracing::debug!(
                                destination,
                                width = image.width,
                                height = image.height,
                                "GraphImportExternalImage decoded"
                            );
                            0
                        }
                        None => 2,
                    }
                } else {
                    1
                };
                tracing::debug!(
                    destination,
                    file,
                    pixel_mode,
                    status,
                    "GraphImportExternalImage"
                );
                ethornell_vm::Value::Int(status)
            }
            (0x90, 0xC5) => {
                if file_policy::restricted() {return Some(Err(ethornell_vm::VmError::Runtime("unsupported external bitmap export; atomic user-save API required".into())));}
                let bitmap = pop_int_value(stack).unwrap_or_default();
                let quality = pop_int_value(stack).unwrap_or_default();
                let format = pop_int_value(stack).unwrap_or_default();
                let file = pop_string_value(stack).unwrap_or_default();
                let status = if !(0..=4).contains(&format) {
                    4
                } else if let Some(image) = self.graph_bitmap_image(bitmap) {
                    if format == 4 {
                        let path =
                            runtime_file_path_from_root(&self.manager, &self.native_root, &file)
                                .unwrap_or_else(|| std::path::PathBuf::from(&file));
                        if ethornell_image::write_rgba_png(&image, &path).is_ok() {
                            0
                        } else {
                            5
                        }
                    } else {
                        // Portable fallback only has a lossless PNG writer;
                        // target GDI+ BMP/JPEG/GIF/TIFF encoders remain partial.
                        5
                    }
                } else {
                    -1
                };
                tracing::debug!(
                    bitmap,
                    file,
                    format,
                    quality,
                    status,
                    "GraphSaveBitmapToImageFile"
                );
                ethornell_vm::Value::Int(status)
            }
            (0x90, 0xC6) => {
                // The real BP byte-range bridge is handled in the VM before
                // this host fallback is reached.
                let size = pop_int_value(stack).unwrap_or_default();
                let source_pointer = pop_int_value(stack).unwrap_or_default();
                let name = pop_string_value(stack).unwrap_or_default();
                let namespace = pop_string_value(stack).unwrap_or_default();
                tracing::debug!(
                    namespace,
                    name,
                    source_pointer,
                    size,
                    "GraphRegisterBgResourceData fallback"
                );
                ethornell_vm::Value::Int(0)
            }
            (0x90, 0xC7) => {
                let consume = pop_int_value(stack).unwrap_or_default() != 0;
                let name = pop_string_value(stack).unwrap_or_default();
                let namespace = pop_string_value(stack).unwrap_or_default();
                let bitmap = pop_int_value(stack).unwrap_or_default();
                // sub_47FF80 checks the bitmap number (sub_4986D0) before
                // sub_401CE0 looks anything up.
                if let Err(error) = target_checks::bitmap(bitmap) {
                    return Some(Err(error));
                }
                let key = (Some(namespace.to_ascii_lowercase()), name.to_ascii_lowercase());
                // sub_401CE0: the BG registry first, then the DCCache.
                let bytes = if consume {
                    self.graph_blob_cache.remove(&key)
                } else {
                    self.graph_blob_cache.get(&key).cloned()
                }
                .or_else(|| {
                    let now = self.clock_base_ms.wrapping_add(self.engine_time_ms as u32);
                    self.graph_dc_cache
                        .as_mut()
                        .and_then(|cache| cache.lookup(Some(&namespace), Some(&name), now))
                });
                // sub_402330: the BG's own pixel format (sub_401C10).
                let loaded = bytes
                    .and_then(|bytes| {
                        let format = crate::image_buffer_format(&bytes);
                        decode_image(&bytes).ok().map(|image| (image, format))
                    })
                    .map(|(image, format)| {
                        self.store_runtime_bitmap(bitmap, image, format);
                        true
                    })
                    .unwrap_or(false);
                tracing::debug!(
                    bitmap,
                    namespace,
                    name,
                    consume,
                    loaded,
                    "GraphLoadCachedBgBitmap"
                );
                ethornell_vm::Value::Int(i32::from(loaded))
            }
            (0x90, 0xC8) => {
                // sub_47FFF0 pops in reverse push order; `arg(n)` is the n-th
                // pushed operand: destination, x, y, source, anchor x/y,
                // scale x/y, translation x/y/z, pitch, heading, bank, axis
                // order, perspective distance, blend mode, blend parameter.
                let args = pop_args(stack, 18).iter().map(value_to_i32).collect::<Vec<_>>();
                let arg = |pushed: usize| args.get(17 - pushed).copied().unwrap_or_default();
                let (destination, source) = (arg(0), arg(3));
                let blit = crate::perspective_blit::PerspectiveBlit {
                    dest_x: arg(1),
                    dest_y: arg(2),
                    anchor_x: arg(4),
                    anchor_y: arg(5),
                    scale_x: arg(6),
                    scale_y: arg(7),
                    translate_x: arg(8),
                    translate_y: arg(9),
                    translate_z: arg(10),
                    pitch: arg(11),
                    heading: arg(12),
                    bank: arg(13),
                    order: arg(14),
                    distance: arg(15),
                    mode: arg(16),
                    parameter: arg(17),
                };
                // sub_404FE0 reports a missing destination or source as a
                // script error.
                let Some(mut target) = self.graph_bitmap_image(destination) else {
                    return Some(Err(ethornell_vm::VmError::Runtime(format!(
                        "生成先に指定されたビットマップ [ {destination} ] は無効です"
                    ))));
                };
                let Some(source_image) = self.graph_bitmap_image(source) else {
                    return Some(Err(ethornell_vm::VmError::Runtime(format!(
                        "参照元に指定されたビットマップ [ {source} ] は無効です"
                    ))));
                };
                let target_format = self.bitmap_formats.get(&destination).copied().unwrap_or(2);
                let source_format = self.bitmap_formats.get(&source).copied().unwrap_or(2);
                let corners = crate::perspective_blit::project_corners(
                    source_image.width,
                    source_image.height,
                    &blit,
                );
                let spans = crate::perspective_blit::rasterize(&corners, target.height as i32);
                let surface = crate::perspective_blit::Surface {
                    image: &source_image,
                    format: source_format,
                };
                let changed = crate::perspective_blit::draw(
                    &mut target,
                    target_format,
                    &surface,
                    spans.as_ref(),
                    &blit,
                );
                tracing::debug!(destination, source, ?blit, changed, "GraphTransformBitmapGeneral");
                if changed {
                    self.store_runtime_bitmap(destination, target, target_format);
                }
                ethornell_vm::Value::None
            }
            (0x90, 0xCA) => {
                let source = pop_int_value(stack).unwrap_or_default();
                let destination = pop_int_value(stack).unwrap_or_default();
                // sub_4801C0 -> sub_405120: destination (9) then source (10)
                // must exist.
                if self.resource_image_region(destination).is_none() {
                    return Some(Err(ethornell_vm::VmError::Runtime(format!(
                        "出力先に指定されたビットマップ [ {destination} ] は無効です"
                    ))));
                }
                if self.resource_image_region(source).is_none() {
                    return Some(Err(ethornell_vm::VmError::Runtime(format!(
                        "参照元に指定されたビットマップ [ {source} ] は無効です"
                    ))));
                }
                let scaled = self.aspect_fit_graph_bitmap(destination, source);
                tracing::debug!(destination, source, scaled, "GraphScaleBitmapAspectFit");
                ethornell_vm::Value::None
            }
            // 90:CC/CD are handled by the typed GraphApi path because CC
            // needs the VM BP-pointer bridge and CD uses the registered LUT.
            (0x90, 0xCE) => {
                // The VM owns destination/size pointers; direct host calls can
                // only consume the ABI without manufacturing guest addresses.
                let parameter = pop_int_value(stack).unwrap_or_default();
                let format = pop_int_value(stack).unwrap_or_default();
                let bitmap = pop_int_value(stack).unwrap_or_default();
                let size_out = pop_int_value(stack).unwrap_or_default();
                let destination = pop_int_value(stack).unwrap_or_default();
                tracing::debug!(
                    destination,
                    size_out,
                    bitmap,
                    format,
                    parameter,
                    "GraphEncodeBitmapToBuffer fallback"
                );
                ethornell_vm::Value::None
            }
            (0x90, 0xF8) => {
                // sub_496270 unregisters every Sprite input region and resets
                // the monotonic target-number counter to zero.
                for (_, sprite) in self.graph_sprite_targets.entries() {
                    self.unregister_pointer_object_node(sprite);
                }
                self.graph_sprite_targets.clear();
                ethornell_vm::Value::None
            }
            (0x90, 0xFA) => {
                let sprite = pop_int_value(stack).unwrap_or_default();
                if !self.graph90_is_sprite_handle(sprite) {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "指定されたハンドルは無効、若しくはスプライトハンドルではありません".into(),
                    )));
                }
                let target_number = self.graph_sprite_targets.register(sprite);
                // sub_4962A0 also adds the sprite to the pointer chain.
                self.register_pointer_object_node(sprite);
                tracing::debug!(sprite, target_number, "GraphRegisterSpriteTarget");
                ethornell_vm::Value::None
            }
            (0x90, 0xFB) => {
                let sprite = pop_int_value(stack).unwrap_or_default();
                if !self.graph_sprite_targets.unregister_sprite(sprite) {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "指定されたハンドルが示すオブジェクトは登録されていません".into(),
                    )));
                }
                self.unregister_pointer_object_node(sprite);
                tracing::debug!(sprite, "GraphUnregisterSpriteTarget");
                ethornell_vm::Value::None
            }
            (0x90, 0xFC) => {
                let entries = self.graph_sprite_targets.entries();
                let target_number = entries
                    .into_iter()
                    .find(|(_, sprite)| {
                        self.graph_object_pointer_hit(*sprite).unwrap_or_default() != 0
                    })
                    .map(|(target_number, _)| target_number)
                    .unwrap_or(-1);
                ethornell_vm::Value::Int(target_number)
            }
            (0x90, 0xFD) => {
                let target_number = pop_int_value(stack).unwrap_or_default();
                let Some(state) = self.graph_sprite_targets.sampled_state(target_number) else {
                    return Some(Err(ethornell_vm::VmError::Runtime(
                        "無効なターゲット番号が指定されました".into(),
                    )));
                };
                ethornell_vm::Value::Int(state)
            }
            _ => return None,
        };
        Some(Ok(value))
    }

    pub(super) fn render_native_text_args(&mut self, args: &[ethornell_vm::Value]) {
        if args
            .iter()
            .any(|value| matches!(value, ethornell_vm::Value::Str(text) if !text.is_empty()))
        {
            self.render_graph_text(args);
        }
    }

    fn apply_native_transition_args(&mut self, args: &[ethornell_vm::Value]) {
        let values = args.iter().map(value_to_i32).collect::<Vec<_>>();
        let Some(target) = values
            .iter()
            .rev()
            .copied()
            .find(|value| self.graph_handle_exists(*value))
        else {
            return;
        };
        let Some(transparency) = values
            .iter()
            .copied()
            .find(|value| *value != target && (0..=256).contains(value))
        else {
            return;
        };

        // All CDspObj transition records use transparency, not opacity. The
        // previous generic path inverted the visible result (0 hid an object
        // and 256 showed it), which is particularly visible in the warning
        // fade sequence. Keep object state in native units so blend-specific
        // GetMaskAlpha behavior remains centralized in `opacity()`.
        let is_object = self.display_tree.contains(target)
            || self.graph_object_layers.contains_key(&target)
            || self.graph_object_properties.contains_key(&target);
        if is_object {
            self.set_graph_object_alpha_recursive(target, transparency);
        } else {
            let opacity = (1.0 - transparency as f32 / 256.0).clamp(0.0, 1.0);
            for layer in self.graph_target_layers(target) {
                if let Some(layer) = self.graph_layers.get_mut(&layer) {
                    layer.opacity = opacity;
                }
            }
            if let Some(surface) = self.graph_surfaces.get_mut(&target) {
                surface.opacity = opacity;
            }
        }
    }

}
