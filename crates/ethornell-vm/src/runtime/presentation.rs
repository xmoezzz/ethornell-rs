//! Native scene presentation and global movie samples have separate producers.
//! Tayutama sub_48EF80 installs DCTraditionalVR; sub_45B860 presents each
//! delivered sample directly, while sub_461450 excludes ordinary scene drawing
//! during global playback. DCVideoImageSender (sub_45BD00) only updates a
//! bitmap and posts its event, so bitmap movies do not bypass Graph90:01.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MovieStamp {
    handle: i32,
    revision: Option<u64>,
    size: (i32, i32),
    canvas: (i32, i32),
}

/// Some portable producers (notably text reveal and bitmap animation)
/// mutate visible state without an explicit Graph90:00. Compare the inputs
/// to composition, never the pixels of a newly rendered frame.
#[derive(PartialEq)]
struct SceneStamp {
    canvas: (i32, i32),
    images: Vec<(RuntimeGraphDrawItem, Option<u64>)>,
    text: Vec<TextStamp>,
    masks: Vec<(i32, i32, Vec<(i32, i32)>)>,
}

#[derive(PartialEq)]
struct TextStamp {
    node: RuntimeTextNode,
    family: Option<String>,
    clip: Option<RuntimeClipRect>,
    shadow: snapshot::TextNodeShadow,
    layout: text::RuntimeFormattedTextLayout,
    transform: Option<native_graph_sys91::Graph91FontTransform>,
}

impl SceneStamp {
    fn capture(api: &RuntimeTraceApi) -> Self {
        let mut items = api.graph_output_draw_items();
        items.extend(api.native_control_draw_items());
        let mut masks = Vec::new();
        for (&id, surface) in &api.graph_surfaces {
            if let Some(item) = snapshot::window_text_bitmap_item(api, id, false) {
                items.push(item);
            }
            if surface.punch_items {
                masks.push((
                    id,
                    surface.punch_items_mask_parameter,
                    api.window_selection_overlays(id).collect(),
                ));
            }
        }
        let images = items
            .into_iter()
            .map(|item| {
                let revision = api
                    .graph_images
                    .contains_key(&item.key)
                    .then(|| api.graph_image_revision(&item.key));
                (item, revision)
            })
            .collect();
        let mut text = Vec::new();
        for (&id, node) in &api.text_nodes {
            for run in api.presentation_text_nodes(id, node) {
                if !api.should_draw_text_node(&run) {
                    continue;
                }
                let mut node = run.into_owned();
                node.style_spans = api.text_node_style_spans(&node);
                if let Some(window) = node.target_surface {
                    let (x, y) = api.surface_world_position(window);
                    node.x += x;
                    node.y += y;
                    node.color[3] *= api.surface_display_opacity(window);
                }
                text.push(TextStamp {
                    clip: node
                        .target_surface
                        .and_then(|id| api.surface_chain_clip(id)),
                    shadow: api.text_node_shadow(&node),
                    layout: api.formatted_text_layout(&node),
                    family: api.render_family(node.target_surface).map(str::to_owned),
                    transform: api.named_font_transform(node.target_surface),
                    node,
                });
            }
        }
        Self {
            canvas: (api.screen_width, api.screen_height),
            images,
            text,
            masks,
        }
    }
}

pub(super) struct FramePlan {
    scene: Option<SceneStamp>,
    pub(super) refresh_scene: bool,
    pub(super) present: bool,
    pub(super) movie_active: bool,
    movie: Option<MovieStamp>,
}

#[derive(Default)]
pub(super) struct FrameSchedule {
    scene: Option<SceneStamp>,
    movie: Option<MovieStamp>,
    initialized: bool,
}

/// The sign of sub_46BD50 distinguishes idle, draw and raster-waited draw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum DrawResult {
    #[default]
    Idle,
    Presented,
    Waited,
}

impl DrawResult {
    pub(super) fn account_for_present_wait(&mut self, wait: Duration) {
        if *self == Self::Presented && wait >= timing::SHORT_WAIT {
            *self = Self::Waited;
        }
    }
}

impl FrameSchedule {
    pub(super) fn showing_movie(&self) -> bool {
        self.movie.is_some()
    }

    pub(super) fn plan(&self, api: &mut RuntimeTraceApi) -> FramePlan {
        let movie = api.active_global_movie_handle().and_then(|handle| {
            (api.graph_effects.state(handle) == 0).then(|| {
                let key = format!("runtime:movie:{handle}");
                MovieStamp {
                    handle,
                    revision: api
                        .graph_images
                        .contains_key(&key)
                        .then(|| api.graph_image_revision(&key)),
                    size: if api.version_graph.mf_handle == Some(handle) {
                        (0, 0)
                    } else {
                        api.global_movie_size
                    },
                    canvas: (api.screen_width, api.screen_height),
                }
            })
        });
        // Do not consume the scene deadline while its presenter is suspended.
        let mut scene = None;
        if movie.is_none() && (self.scene.is_none() || api.scene_deadline_due()) {
            let current = SceneStamp::capture(api);
            if self.scene.as_ref() != Some(&current) {
                api.graph_redraw_requested.get_or_insert(false);
            }
            if api.take_present_due() || self.scene.is_none() {
                scene = Some(current);
            }
        }
        let refresh_scene = scene.is_some();
        // 91:00 can submit the retained back buffer without traversing
        // the scene or moving the next Graph90:02 refresh deadline.
        let forced = movie.is_none() && api.graph_force_present != 0;
        api.draw_result = if refresh_scene || forced {
            DrawResult::Presented
        } else {
            DrawResult::Idle
        };
        FramePlan {
            scene,
            refresh_scene,
            present: refresh_scene || forced || !self.initialized || movie != self.movie,
            movie_active: movie.is_some(),
            movie,
        }
    }

    pub(super) fn commit(&mut self, plan: FramePlan) {
        if plan.scene.is_some() {
            self.scene = plan.scene;
        }
        self.movie = plan.movie;
        self.initialized = true;
    }
}

/// CPU equivalent of the GPU presenter's retained scene and independent video
/// plane. Only a new sample/state or a due scene frame triggers composition.
#[derive(Default)]
pub(super) struct CpuPresenter {
    schedule: FrameSchedule,
    scene: Option<snapshot::RuntimeFrameComposition>,
    video: Option<snapshot::RuntimeFrameComposition>,
}

impl CpuPresenter {
    pub(super) fn frame(
        &mut self,
        api: &mut RuntimeTraceApi,
    ) -> &snapshot::RuntimeFrameComposition {
        self.frame_with_change(api).0
    }

    pub(super) fn frame_with_change(
        &mut self,
        api: &mut RuntimeTraceApi,
    ) -> (&snapshot::RuntimeFrameComposition, bool) {
        let plan = self.schedule.plan(api);
        let changed = plan.present;
        if plan.present {
            api.performance_profile.begin();
        }
        if plan.refresh_scene {
            self.scene = Some(snapshot::compose_runtime_frame_with_diagnostics(api, true));
        }
        if plan.present {
            self.video = plan.movie_active.then(|| {
                let framebuffer = snapshot::compose_global_movie_frame(api);
                let framebuffer_hash = snapshot::stable_framebuffer_hash(&framebuffer);
                snapshot::RuntimeFrameComposition {
                    framebuffer,
                    framebuffer_hash,
                    render_tree_nodes: usize::from(api.directshow_movie_draw_item().is_some()),
                }
            });
            self.schedule.commit(plan);
            api.performance_profile.end(true);
        }
        (self.output().expect("initial presentation"), changed)
    }

    pub(super) fn output(&self) -> Option<&snapshot::RuntimeFrameComposition> {
        self.video.as_ref().or(self.scene.as_ref())
    }
}
