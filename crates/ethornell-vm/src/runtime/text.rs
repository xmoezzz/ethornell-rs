use super::{NATIVE_DISPLAY_Z, RuntimeTraceApi, bitmap_blend, snapshot, value_to_i32};
use crate::runtime::display_tree::NativeDisplayKind;
use crate::runtime::graph::{RuntimeGraphLayer, RuntimeUserControl};
use crate::runtime::graph_defaults::MessageTextStyle;
use crate::runtime::ruby_registry::RubyRegistry;
use crate::runtime::text_anim::{
    ParsedMessageMarkup, RuntimeLinkSpan, RuntimeRubySpan, RuntimeTextStyle, RuntimeTextStyleSpan,
    RuntimeTimelineMark, normalize_message_text, parse_message_markup_with,
};
use crate::render::ZERO_WIDTH_SPACE;
use std::collections::BTreeMap;

/// Shared by proportional measurement (91:9B) and bitmap layout (91/92:9C).
pub(super) fn bitmap_glyph_advance(
    ch: char,
    size: f32,
    width_percent: f32,
    transform: Option<super::native_graph_sys91::Graph91FontTransform>,
) -> f32 {
    let tracking = transform.map_or(0.0, |t| t.advance_adjustment(size));
    (snapshot::glyph_advance(ch, size, width_percent) + tracking).max(0.0)
}

const MESSAGE_TEXT_NODE_ID: i32 = -20_000;
const MESSAGE_NAME_TEXT_NODE_ID: i32 = -20_001;
const MESSAGE_OVERLAY_TEXT_NODE_ID: i32 = -20_050;
/// Reserved text-node ids for the sixteen native Window slots. Each window
/// keeps its own message page: a message on another window must not move or
/// clear text the first window still shows.
const MESSAGE_WINDOW_TEXT_NODE_BASE: i32 = -30_000;
pub(crate) const MESSAGE_WINDOW_LAYER_ID: i32 = -20_010;
pub(crate) const MESSAGE_NAME_WINDOW_LAYER_ID: i32 = -20_011;
pub(crate) const MESSAGE_WINDOW_KEY: &str = "sysgrp.arc:SGMsgWnd800000";
const MESSAGE_WINDOW_RESOURCE: &str = "SGMsgWnd800000";
pub(crate) const MESSAGE_NAME_WINDOW_KEY: &str = "sysgrp.arc:SGMsgWnd700000";
const MESSAGE_NAME_WINDOW_RESOURCE: &str = "SGMsgWnd700000";
const MESSAGE_WINDOW_Z: i32 = 900;
const MESSAGE_NAME_WINDOW_Z: i32 = 901;
pub(crate) const MESSAGE_TEXT_Z: i32 = 3_000;
pub(crate) const MESSAGE_NAME_TEXT_Z: i32 = 3_001;
const MESSAGE_INPUT_OBJECT_ID: i32 = 50_000;
const MESSAGE_NAME_WINDOW_X: f32 = 0.0;
const MESSAGE_NAME_WINDOW_Y: f32 = 466.0;
const MESSAGE_NAME_TEXT_X: f32 = 72.0;
const MESSAGE_NAME_TEXT_Y: f32 = 525.0;
pub(crate) const MESSAGE_CONTROL_OWNER_ID: i32 = -20_020;
const MESSAGE_CONTROL_NORMAL_RESOURCE: &str = "SGMsgWnd000000";
const MESSAGE_CONTROL_HOVER_RESOURCE: &str = "SGMsgWnd000001";
const MESSAGE_CONTROL_ACTIVE_RESOURCE: &str = "SGMsgWnd000002";
const MESSAGE_CONTROL_DISABLED_RESOURCE: &str = "SGMsgWnd000003";

const MESSAGE_CONTROL_TEMPLATES: [MessageControlTemplate; 11] = [
    MessageControlTemplate::new(1036, 8, 6.0, 553.0, 380.0, 60.0),
    MessageControlTemplate::new(1052, 9, 413.0, 549.0, 65.0, 55.0),
    MessageControlTemplate::new(1048, 10, 488.0, 549.0, 55.0, 55.0),
    MessageControlTemplate::new(1056, 11, 554.0, 549.0, 55.0, 55.0),
    MessageControlTemplate::new(1060, 12, 620.0, 549.0, 81.0, 55.0),
    MessageControlTemplate::new(1024, 13, 731.0, 549.0, 65.0, 55.0),
    MessageControlTemplate::new(1040, 14, 803.0, 549.0, 76.0, 55.0),
    MessageControlTemplate::new(1028, 15, 890.0, 549.0, 67.0, 55.0),
    MessageControlTemplate::new(1044, 16, 963.0, 549.0, 79.0, 55.0),
    MessageControlTemplate::new(1032, 17, 1075.0, 549.0, 75.0, 55.0),
    MessageControlTemplate::new(1072, 18, 1168.0, 549.0, 67.0, 55.0),
];

#[derive(Debug, Clone, Copy)]
struct MessageControlTemplate {
    layer_id: i32,
    payload: i32,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl MessageControlTemplate {
    const fn new(layer_id: i32, payload: i32, x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            layer_id,
            payload,
            x,
            y,
            width,
            height,
        }
    }
}

/// Child sprite 0 of the message window while a message waits at its end
/// (`sub_433F40`): frame `index` of the caret table, shown since `shown_at`
/// at the window-local `(x, y)`; `frame` is `None` for a -1 (hidden) frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MessageCaret {
    pub(crate) window: i32,
    pub(crate) index: usize,
    pub(crate) frame: Option<i32>,
    pub(crate) shown_at: u32,
    pub(crate) x: f32,
    pub(crate) y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MessageTextEnd {
    pub(crate) window: i32,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) line_start_x: f32,
    pub(crate) line_height: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RuntimeTextNode {
    pub(crate) text: String,
    pub(crate) enabled: bool,
    pub(crate) owner_object: Option<i32>,
    pub(crate) screen_attached: bool,
    pub(crate) target_surface: Option<i32>,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) size: f32,
    pub(crate) line_height: f32,
    pub(crate) formatted_layout: bool,
    pub(crate) reserve_ruby_band: bool,
    pub(crate) color: [f32; 4],
    pub(crate) z: i32,
    pub(crate) ruby_spans: Vec<RuntimeRubySpan>,
    pub(crate) style_spans: Vec<RuntimeTextStyleSpan>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RuntimeFormattedTextLayout {
    pub(crate) body_y_offset: f32,
    pub(crate) line_height: f32,
    ruby_height: f32,
    ruby_x_offset: f32,
    ruby_y_offset: f32,
}

impl RuntimeFormattedTextLayout {
    pub(crate) fn plain(node: &RuntimeTextNode) -> Self {
        Self {
            body_y_offset: 0.0,
            line_height: node.line_height.max(node.size).max(1.0),
            ruby_height: 0.0,
            ruby_x_offset: 0.0,
            ruby_y_offset: 0.0,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct TextState {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) font_size: f32,
    pub(crate) color: [f32; 4],
    pub(crate) line_height: f32,
}

impl Default for TextState {
    fn default() -> Self {
        Self {
            x: 54.0,
            y: 616.0,
            width: 1160.0,
            height: 82.0,
            font_size: 26.0,
            color: [1.0, 1.0, 1.0, 1.0],
            line_height: 32.0,
        }
    }
}

/// The message text a window holds since it was last cleared. CProcDspMsg
/// draws each glyph into the window's bitmap at the window's text cursor and
/// advances it (sub_433A70, sub_42C6E0); only Graph92:8E (sub_440F80) and a
/// page feed byte 0x0C in a message (vtable+40, sub_433890) clear the bitmap
/// and send the cursor home. A message started without either continues the
/// text already there, so a line can be extended in parts.
#[derive(Debug, Clone, Default)]
pub(crate) struct MessagePage {
    origin_x: f32,
    origin_y: f32,
    /// The parsed, unwrapped text of every message drawn on the page.
    markup: ParsedMessageMarkup,
    /// Full-message offsets, fixed before typewriter reveal (Itsusora 41F0E0).
    line_offsets: Vec<f32>,
    cursor_moved: bool,
    /// Revealed glyphs already handled by a bitmap operation on this layer.
    painted_prefix: usize,
}

impl TextState {
    pub(crate) fn message_window() -> Self {
        Self::default()
    }
}

impl RuntimeTraceApi {
    pub(crate) fn observe_user_message(
        &mut self,
        group: u8,
        id: u16,
        stack: &[crate::Value],
    ) {
        if (group, id) != (0xb0, 0x80) {
            return;
        }
        let text = stack.iter().rev().find_map(value_to_text_string);
        self.trace_graph(format!("native message box suppressed text={text:?}"));
    }

    pub(crate) fn render_graph_text(&mut self, args: &[crate::Value]) {
        let text = match args.len() {
            // Graph91:9C/9D immediate bitmap text. pop_args stores native
            // arguments in top-to-bottom pop order; 9D has one additional
            // leading style-mode pop.
            14 => args.get(10).and_then(value_to_text_string),
            15 => args.get(11).and_then(value_to_text_string),
            // RenderText(target, x, y, text, ...).
            21 => args.get(17).and_then(value_to_text_string),
            _ => args.iter().find_map(value_to_text_string),
        };
        let Some(text) = text else {
            self.trace_graph(format!(
                "RenderText without string args={:?}",
                args.iter().map(value_to_i32).collect::<Vec<_>>()
            ));
            return;
        };
        if text.is_empty() {
            return;
        }
        if args.len() == 21 {
            let target = args.get(20).map(value_to_i32).unwrap_or_default();
            if target != -1 && self.graph_surfaces.contains_key(&target) {
                let x = args.get(19).map(value_to_i32).unwrap_or_default() as f32;
                let y = args.get(18).map(value_to_i32).unwrap_or_default() as f32;
                // sub_4867D0 pops source args 20..0. Source arg 9 is
                // therefore pop slot 11 and is the font-height operand paired
                // with source arg 10 by sub_4035A0.
                let size = args
                    .get(11)
                    .map(value_to_i32)
                    .filter(|size| (4..=256).contains(size))
                    .unwrap_or(self.text_state.font_size as i32) as f32;
                // Source arg 4 is pop slot 16 and is the primary packed RGB
                // text color. Zero is valid black and must not be treated as
                // an absent/default color.
                let color = args
                    .get(16)
                    .map(value_to_i32)
                    .filter(|color| (0..=0xFF_FFFF).contains(color))
                    .map(|color| {
                        [
                            ((color >> 16) & 0xff) as f32 / 255.0,
                            ((color >> 8) & 0xff) as f32 / 255.0,
                            (color & 0xff) as f32 / 255.0,
                            1.0,
                        ]
                    })
                    .unwrap_or(self.text_state.color);
                let normalized = normalize_message_text(&text);
                self.store_bitmap_text_run(
                    target,
                    RuntimeTextNode {
                        text: normalized.clone(),
                        enabled: true,
                        owner_object: None,
                        screen_attached: false,
                        target_surface: None,
                        x,
                        y,
                        size,
                        line_height: size * 1.35,
                        formatted_layout: false,
                        reserve_ruby_band: false,
                        color,
                        z: target,
                        ruby_spans: Vec::new(),
                        style_spans: Vec::new(),
                    },
                );
                tracing::info!(target, x, y, size, text = %normalized, "RenderBitmapText");
                self.trace_graph(format!(
                    "render text into bitmap #{target} at ({x:.0},{y:.0}) {normalized:?}"
                ));
                return;
            }
        }
        if matches!(args.len(), 14 | 15) {
            // Graph91:9C/sub_484A30 and 91:9D/sub_484C40 both select source
            // argument 0 as the destination, then call sub_403B10 ->
            // sub_434BA0 -> sub_434C50. 9D adds one final source-order style
            // selector, which becomes args[0] in reverse-pop order and shifts
            // the renderer fields by one slot. Neither target path creates a
            // display-tree text node: glyphs are committed immediately to the
            // selected bitmap.
            let shift = if args.len() == 15 { 1 } else { 0 };
            let target = args.get(13 + shift).map(value_to_i32).unwrap_or_default();
            if target != -1 && self.graph_surfaces.contains_key(&target) {
                let x = args.get(12 + shift).map(value_to_i32).unwrap_or_default();
                let y = args.get(11 + shift).map(value_to_i32).unwrap_or_default();
                let size = args
                    .get(6 + shift)
                    .map(value_to_i32)
                    .filter(|size| (8..=96).contains(size))
                    .unwrap_or(self.text_state.font_size as i32);
                let horizontal_scale = args
                    .get(5 + shift)
                    .map(value_to_i32)
                    .filter(|scale| *scale > 0)
                    .unwrap_or(100);
                let spacing = args.get(2 + shift).map(value_to_i32).unwrap_or_default();
                let packed_color = args
                    .get(shift)
                    .map(value_to_i32)
                    .filter(|color| (0..=0xFF_FFFF).contains(color))
                    .unwrap_or_else(|| {
                        let color = self.text_state.color;
                        ((color[0].clamp(0.0, 1.0) * 255.0).round() as i32) << 16
                            | ((color[1].clamp(0.0, 1.0) * 255.0).round() as i32) << 8
                            | (color[2].clamp(0.0, 1.0) * 255.0).round() as i32
                    });
                let color = [
                    ((packed_color >> 16) & 0xff) as f32 / 255.0,
                    ((packed_color >> 8) & 0xff) as f32 / 255.0,
                    (packed_color & 0xff) as f32 / 255.0,
                    1.0,
                ];
                let normalized = normalize_message_text(&text);
                let _face = self.select_font_id(value_to_i32(&args[7 + shift]));
                let rasterized = !normalized.is_empty()
                    && self
                        .rasterize_graph_bitmap_text(
                            target,
                            &normalized,
                            x,
                            y,
                            size as f32,
                            spacing as f32,
                            horizontal_scale as f32,
                            color,
                        )
                        .is_some();
                if tracing::enabled!(tracing::Level::INFO) {
                    tracing::info!(
                        target,
                        x,
                        y,
                        size,
                        spacing,
                        horizontal_scale,
                        style_mode = ?(args.len() == 15).then(|| value_to_i32(&args[0])),
                        packed_color = format_args!("0x{packed_color:06X}"),
                        rasterized,
                        pixel_stats = ?self.graph_bitmap_pixel_stats(target),
                        text = %normalized,
                        "GraphDrawBitmapText"
                    );
                }
                self.trace_graph(format!(
                    "draw text into bitmap #{target} at ({x},{y}) rasterized={rasterized} {normalized:?}"
                ));
                return;
            }
        }
        let target = self.ensure_message_text_node();
        self.apply_text_to_node(target, normalize_message_text(&text));
        tracing::info!(
            target,
            text = %normalize_message_text(&text),
            state = ?self.text_state,
            "RenderTextNode"
        );
        self.trace_graph(format!(
            "render text node #{target} {:?}",
            normalize_message_text(&text)
        ));
    }

    /// Draw markup text into a bitmap the way `sub_435290` lays it out and
    /// return the number of lines it needed (what `Graph91:9C`/`Graph92:9C`
    /// hand back to the script) together with the final cursor.
    ///
    /// `kinsoku` is the script argument; the global `dword_565CF0` must also be
    /// set for the kinsoku rules to apply.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_wrapped_bitmap_text(
        &mut self,
        bitmap: i32,
        raw_text: &str,
        x: i32,
        y: i32,
        size: f32,
        horizontal_scale: f32,
        pitch_percent: i32,
        kinsoku: bool,
        color: [f32; 4],
        shadow: Option<crate::runtime::snapshot::TextShadow>,
        font: i32,
        encoding: Option<&'static encoding_rs::Encoding>,
    ) -> Option<(i32, (i32, i32))> {
        let link_color = (self.system92_text_render_override != -1)
            .then(|| (self.system92_text_render_override as u32) & 0x00ff_ffff);
        let parsed = crate::runtime::text_anim::parse_message_markup_for_encoding(
            raw_text,&mut self.graph_defaults.ruby_registry,link_color,
            self.native_abi.text==crate::NativeAbiProfile::ModernFused, encoding,
        );
        let mut image = self.graph_bitmap_image(bitmap)?;
        let params = crate::runtime::text_layout::LayoutParams {
            x: x as f32,
            y: y as f32,
            size,
            bitmap_width: image.width as f32,
            spacing: self.graph_defaults.text_layout.character_spacing as f32,
            pitch_percent,
            kinsoku,
            indent_brackets: self.graph_defaults.text_layout.mode_flag != 0,
        };
        let _face = self.select_font_id(font);
        let transform = self.named_font_transform_for_id(font);
        let style_of=|index:usize|parsed.style_spans.iter().find(|span|span.start_char<=index&&index<span.end_char).map(|span|span.style).unwrap_or_default();
        let size_of=|index:usize|style_of(index).font_size.map_or(size,|n|n as f32);
        let width_of=|index:usize|horizontal_scale*(1u32<<style_of(index).width_power) as f32;
        let capture=self.graph_config.text_global_properties.get(&0x8000_0009).copied().unwrap_or(0)!=0;
        let (layout,line_heights) = crate::runtime::text_layout::layout_text_variable(&parsed.text, &params, &|index,ch| {
            bitmap_glyph_advance(ch, size_of(index), width_of(index), transform)
        },&size_of,&parsed.line_metrics,capture);
        let spans = parsed.style_spans.clone();
        let color_of = move |index: usize| {
            spans
                .iter()
                .find(|span| span.start_char <= index && index < span.end_char)
                .and_then(|span| span.style.packed_rgb)
                .map(|rgb| {
                    [
                        ((rgb >> 16) & 0xff) as f32 / 255.0,
                        ((rgb >> 8) & 0xff) as f32 / 255.0,
                        (rgb & 0xff) as f32 / 255.0,
                        1.0,
                    ]
                })
        };
        let format = self.bitmap_formats.get(&bitmap).copied().unwrap_or(2);
        crate::runtime::snapshot::rasterize_styled_glyph_records(
            &mut image,
            format,
            &layout.glyphs,
            size,
            color,
            &color_of,
            shadow,
            transform,
            &|index| {let style=style_of(index);(size_of(index),width_of(index)/100.,style.bold,style.italic)},
        );
        // `<l>` fragments feed Graph92:9E with the position the layout gave
        // the first glyph of each link.
        self.system92_text_fragment_records = parsed
            .link_spans
            .iter()
            .filter_map(|link| {
                let first = layout.glyphs.iter().find(|g| g.index >= link.start_char)?;
                Some(crate::System92TextFragmentRecord {
                    text: link.text.clone(),
                    encoding: link.encoding,
                    x: first.x.round() as i32,
                    y: first.y.round() as i32,
                })
            })
            .collect();
        if !self.replace_graph_bitmap_pixels(bitmap, image) {
            return None;
        }
        self.clear_bitmap_text(bitmap);
        // 1.687 140074BC0 / 140077950: optional line-height capture
        // returns a token instead of the line count. 92:94 can query its
        // size without consuming it, then copy and remove the DWORDs.
        let result = if capture {
            self.store_line_height_record(line_heights)
        } else {layout.lines};
        Some((result, (layout.end_x.round() as i32, layout.end_y.round() as i32)))
    }

    /// `Graph91:9C` / `Graph91:9D` (`sub_484A30`, `sub_484C40`): draw markup text
    /// into a bitmap and return the number of lines. `shift` is 0 for 9C and 1
    /// for 9D, which pops one extra leading flag (non-zero disables the shadow).
    /// In pop order after the shift:
    /// `[0]` colour, `[1]` line-spacing percent, `[2]` kinsoku, `[3]` vertical,
    /// `[5]` horizontal percent, `[6]` font height, `[8]` ruby-record text,
    /// `[10]` text, `[11]` y, `[12]` x, `[13]` target bitmap.
    /// 91:9C/9D (sub_485530 / sub_485740): sub_4986D0 on the bitmap,
    /// sub_498660 on the font number (p6), then sub_403B10: a missing
    /// bitmap, size outside 4..=200 (p7) or width outside 25..=200 (p8) are
    /// script errors.
    pub(crate) fn graph91_draw_text(
        &mut self,
        args: &[crate::Value],
        shift: usize,
    ) -> crate::VmResult<i32> {
        let at = |index: usize| args.get(index + shift).map(value_to_i32).unwrap_or_default();
        let target = at(13);
        let fail = |text: String| Err(crate::VmError::Runtime(text));
        crate::runtime::target_checks::bitmap(target)?;
        let font = at(7);
        if self.native_user.font_face(font).is_none() {
            return fail(format!("無効なフォント番号 [ {font} ] が指定されました"));
        }
        if crate::GraphApi::query_bitmap_info(self, target).is_none() {
            return fail(format!("指定されたビットマップ [ {target} ] は存在しません"));
        }
        if !(4..=200).contains(&at(6)) {
            return fail(format!("指定されたフォントサイズ [ {} ] は無効です", at(6)));
        }
        if !(25..=200).contains(&at(5)) {
            return fail(format!("指定されたフォント幅 [ {} ] は無効です", at(5)));
        }
        let (x, y) = (at(12), at(11));
        let text = args.get(10 + shift).and_then(value_to_text_string);
        let size = Some(at(6))
            .filter(|size| (4..=256).contains(size))
            .unwrap_or(self.text_state.font_size.max(1.0) as i32);
        let horizontal_scale = Some(at(5)).filter(|value| *value > 0).unwrap_or(100);
        let packed_color = args.get(shift).map(value_to_i32).unwrap_or(0x00ff_ffff);
        let color = [
            ((packed_color >> 16) & 0xff) as f32 / 255.0,
            ((packed_color >> 8) & 0xff) as f32 / 255.0,
            (packed_color & 0xff) as f32 / 255.0,
            1.0,
        ];
        // sub_403B10 advances the X it was handed; sub_485530 returns it.
        let end_x = match text.as_deref().filter(|text| !text.is_empty()) {
            Some(text) => self
                .draw_wrapped_bitmap_text(
                    target,
                    text,
                    x,
                    y,
                    size as f32,
                    horizontal_scale as f32,
                    at(1),
                    at(2) != 0,
                    color,
                    None,
                    font,
                    None,
                )
                .map_or(x, |(_, (end_x, _))| end_x),
            None => x,
        };
        tracing::info!(target, text = ?text, size, kinsoku = at(2) != 0, pitch_percent = at(1), end_x, "GraphDrawTextEx");
        Ok(end_x)
    }

    pub(crate) fn store_bitmap_text_run(&mut self, bitmap: i32, node: RuntimeTextNode) {
        self.text_nodes.insert(bitmap, node.clone());
        self.bitmap_text_runs.entry(bitmap).or_default().push(node);
        self.refresh_bitmap_nodes(bitmap);
    }

    pub(crate) fn clear_bitmap_text(&mut self, bitmap: i32) {
        self.bitmap_text_runs.remove(&bitmap);
        self.text_nodes.remove(&bitmap);
        self.refresh_bitmap_nodes(bitmap);
    }

    pub(crate) fn composite_bitmap_text(
        &mut self,
        destination: i32,
        source: i32,
        x: i32,
        y: i32,
        alpha: i32,
    ) {
        if destination <= 0 || source <= 0 || destination == source {
            return;
        }
        let mut runs = self
            .bitmap_text_runs
            .get(&source)
            .cloned()
            .or_else(|| self.text_nodes.get(&source).cloned().map(|node| vec![node]))
            .unwrap_or_default();
        if runs.is_empty() {
            return;
        }
        // GraphObjectApply uses 1 for the ordinary opaque copy path and 128
        // for explicit half-byte alpha. Both forms are emitted by logwnd._bp.
        let opacity = if alpha == 1 {
            1.0
        } else {
            (alpha as f32 / 128.0).clamp(0.0, 1.0)
        };
        for run in &mut runs {
            run.x += x as f32;
            run.y += y as f32;
            run.color[3] *= opacity;
            run.screen_attached = false;
            run.target_surface = None;
        }
        self.text_nodes
            .insert(destination, runs.last().cloned().unwrap());
        self.bitmap_text_runs
            .entry(destination)
            .or_default()
            .extend(runs);
        self.refresh_bitmap_nodes(destination);
        self.trace_graph(format!(
            "bitmap text apply source=#{source} destination=#{destination} x={x} y={y} alpha={alpha}"
        ));
    }

    pub(crate) fn copy_bitmap_text(&mut self, source: i32, destination: i32) -> usize {
        if source <= 0 || destination <= 0 || source == destination {
            return 0;
        }
        let runs = self
            .bitmap_text_runs
            .get(&source)
            .cloned()
            .or_else(|| self.text_nodes.get(&source).cloned().map(|node| vec![node]))
            .unwrap_or_default();
        if runs.is_empty() {
            self.bitmap_text_runs.remove(&destination);
            self.text_nodes.remove(&destination);
            self.refresh_bitmap_nodes(destination);
            return 0;
        }
        self.text_nodes
            .insert(destination, runs.last().cloned().unwrap());
        let count = runs.len();
        self.bitmap_text_runs.insert(destination, runs);
        self.refresh_bitmap_nodes(destination);
        count
    }

    /// Portable text runs stand in for glyphs already rasterized into target
    /// bitmap storage. Region creation must therefore clip and translate them
    /// with the same source rectangle as the pixel copy.
    pub(crate) fn copy_bitmap_text_region(
        &mut self,
        source: i32,
        destination: i32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> usize {
        if source <= 0 || destination <= 0 || source == destination || width <= 0 || height <= 0 {
            return 0;
        }
        let source_left = x as f32;
        let source_top = y as f32;
        let source_right = source_left + width as f32;
        let source_bottom = source_top + height as f32;
        let mut runs = self
            .bitmap_text_runs
            .get(&source)
            .cloned()
            .or_else(|| self.text_nodes.get(&source).cloned().map(|node| vec![node]))
            .unwrap_or_default();
        runs.retain(|run| {
            let mut line_width = 0.0f32;
            let mut maximum_width = 0.0f32;
            let mut line_count = 1usize;
            for ch in run.text.chars() {
                if ch == '\n' {
                    maximum_width = maximum_width.max(line_width);
                    line_width = 0.0;
                    line_count += 1;
                } else {
                    line_width += wrap_char_units(ch) * run.size;
                }
            }
            maximum_width = maximum_width.max(line_width).max(run.size);
            let run_height = line_count as f32 * run.line_height.max(run.size).max(1.0);
            run.x < source_right
                && run.x + maximum_width > source_left
                && run.y < source_bottom
                && run.y + run_height > source_top
        });
        for run in &mut runs {
            run.x -= source_left;
            run.y -= source_top;
            run.owner_object = None;
            run.screen_attached = false;
            run.target_surface = None;
        }
        if runs.is_empty() {
            self.bitmap_text_runs.remove(&destination);
            self.text_nodes.remove(&destination);
            self.refresh_bitmap_nodes(destination);
            return 0;
        }
        self.text_nodes
            .insert(destination, runs.last().cloned().unwrap());
        let count = runs.len();
        self.bitmap_text_runs.insert(destination, runs);
        self.refresh_bitmap_nodes(destination);
        count
    }

    pub(crate) fn configure_bitmap_text_node(
        &mut self,
        node: i32,
        bitmap: i32,
        values: &[i32],
        owner_object: Option<i32>,
    ) -> bool {
        self.release_screen_text_node(node);
        let runs = self
            .bitmap_text_runs
            .get(&bitmap)
            .cloned()
            .or_else(|| self.text_nodes.get(&bitmap).cloned().map(|node| vec![node]))
            .unwrap_or_default();
        if runs.is_empty() {
            return false;
        }
        let flags = values.first().copied().unwrap_or_default();
        let (bitmap_width, bitmap_height) = self
            .graph_surfaces
            .get(&bitmap)
            .map(|surface| (surface.width, surface.height))
            .unwrap_or((0.0, 0.0));
        let origin_x = values.get(5).copied().unwrap_or_default() as f32;
        let origin_y = values.get(4).copied().unwrap_or_default() as f32;
        let z = values.first().copied().unwrap_or(NATIVE_DISPLAY_Z);
        let mut children = Vec::with_capacity(runs.len());
        for (index, mut run) in runs.into_iter().enumerate() {
            let child = if index == 0 {
                node
            } else {
                while self.text_nodes.contains_key(&self.next_screen_text_child) {
                    self.next_screen_text_child = self.next_screen_text_child.saturating_sub(1);
                }
                let child = self.next_screen_text_child;
                self.next_screen_text_child = self.next_screen_text_child.saturating_sub(1);
                child
            };
            run.screen_attached = true;
            run.owner_object = owner_object;
            run.target_surface = None;
            run.x += origin_x;
            run.y += origin_y;
            if flags & 0x4 == 0 {
                run.x -= bitmap_width;
            }
            if flags & 0x2 != 0 {
                run.y -= bitmap_height;
            }
            run.z = z;
            self.register_display_layer(child, owner_object);
            self.text_nodes.insert(child, run);
            children.push(child);
        }
        self.screen_text_children.insert(node, children);
        true
    }

    pub(crate) fn configure_image_bitmap_text_node(
        &mut self,
        node: i32,
        bitmap: i32,
        origin_x: f32,
        origin_y: f32,
        z: i32,
        owner_object: Option<i32>,
    ) -> bool {
        self.release_screen_text_node(node);
        // The compatibility text is part of the bitmap's visual output.
        // Honor the draw gate on initial configuration and bitmap swaps.
        if self
            .graph_layers
            .get(&node)
            .is_some_and(|layer| !layer.draw_enabled)
        {
            return false;
        }
        let runs = self
            .bitmap_text_runs
            .get(&bitmap)
            .cloned()
            .or_else(|| self.text_nodes.get(&bitmap).cloned().map(|node| vec![node]))
            .unwrap_or_default();
        if runs.is_empty() {
            return false;
        }
        let mut children = Vec::with_capacity(runs.len());
        for (index, mut run) in runs.into_iter().enumerate() {
            let child = if index == 0 {
                node
            } else {
                while self.text_nodes.contains_key(&self.next_screen_text_child) {
                    self.next_screen_text_child = self.next_screen_text_child.saturating_sub(1);
                }
                let child = self.next_screen_text_child;
                self.next_screen_text_child = self.next_screen_text_child.saturating_sub(1);
                child
            };
            run.screen_attached = true;
            run.owner_object = owner_object;
            run.target_surface = None;
            run.x += origin_x;
            run.y += origin_y;
            run.z = z;
            self.register_display_layer(child, owner_object);
            self.text_nodes.insert(child, run);
            children.push(child);
        }
        self.screen_text_children.insert(node, children);
        true
    }

    pub(crate) fn configure_transition_bitmap_text_node(
        &mut self,
        node: i32,
        primary: i32,
        secondary: i32,
        alpha_parameter: i32,
        origin_x: f32,
        origin_y: f32,
        z: i32,
        owner_object: Option<i32>,
    ) -> bool {
        self.release_screen_text_node(node);
        let primary_runs = self
            .bitmap_text_runs
            .get(&primary)
            .cloned()
            .or_else(|| {
                self.text_nodes
                    .get(&primary)
                    .cloned()
                    .map(|node| vec![node])
            })
            .unwrap_or_default();
        let secondary_runs = self
            .bitmap_text_runs
            .get(&secondary)
            .cloned()
            .or_else(|| {
                self.text_nodes
                    .get(&secondary)
                    .cloned()
                    .map(|node| vec![node])
            })
            .unwrap_or_default();
        if primary_runs.is_empty() && secondary_runs.is_empty() {
            return false;
        }

        let same_content = primary_runs.len() == secondary_runs.len()
            && primary_runs
                .iter()
                .zip(&secondary_runs)
                .all(|(left, right)| {
                    left.text == right.text
                        && left.x == right.x
                        && left.y == right.y
                        && left.size == right.size
                        && left.color == right.color
                        && left.ruby_spans == right.ruby_spans
                        && left.style_spans == right.style_spans
                });
        let mut runs = if same_content {
            primary_runs
        } else {
            let secondary_weight = alpha_parameter.clamp(0, 256) as f32 / 256.0;
            let primary_weight = 1.0 - secondary_weight;
            let mut runs = primary_runs;
            for run in &mut runs {
                run.color[3] *= primary_weight;
            }
            let mut secondary_runs = secondary_runs;
            for run in &mut secondary_runs {
                run.color[3] *= secondary_weight;
            }
            runs.extend(secondary_runs);
            runs
        };
        runs.retain(|run| run.color[3] > 0.001);

        let mut children = Vec::with_capacity(runs.len());
        for (index, mut run) in runs.into_iter().enumerate() {
            // When the bitmap transition belongs to a real CDspObjSprite,
            // never reuse that native sprite handle as the compatibility text
            // node. Doing so makes release_screen_text_node() tear the sprite
            // itself out of the display tree on the next 90:58 configure.
            let use_root_handle = index == 0 && owner_object != Some(node);
            let child = if use_root_handle {
                node
            } else {
                while self.text_nodes.contains_key(&self.next_screen_text_child) {
                    self.next_screen_text_child = self.next_screen_text_child.saturating_sub(1);
                }
                let child = self.next_screen_text_child;
                self.next_screen_text_child = self.next_screen_text_child.saturating_sub(1);
                child
            };
            run.screen_attached = true;
            run.owner_object = owner_object;
            run.target_surface = None;
            run.x += origin_x;
            run.y += origin_y;
            run.z = z;
            self.register_display_layer(child, owner_object);
            self.text_nodes.insert(child, run);
            children.push(child);
        }
        if children.is_empty() {
            return false;
        }
        self.screen_text_children.insert(node, children);
        true
    }

    /// Graph90:A1 (sub_43BA30). The Window's text layer is cleared
    /// (sub_42BDA0), then item `i` goes to row `i / columns` and column
    /// `i % columns`. Column `c` starts at `left + c * width / columns` of the
    /// text area; a centred item sits at that column's middle minus half its
    /// width. Rows are one line pitch (glyph height plus line spacing) apart.
    /// A glyph advances the full glyph height for a double-byte character and
    /// half of it otherwise. The target can colour items from a per-Window
    /// table (CDspObjWindow+0x394), which is not modelled; `color` is used.
    pub(crate) fn draw_window_item_grid(
        &mut self,
        window: i32,
        items: &[String],
        columns: i32,
        centered: bool,
        color: i32,
    ) -> bool {
        if !Self::is_window_surface_handle(window) || columns < 1 {
            return false;
        }
        let Some(surface) = self.graph_surfaces.get(&window) else {
            return false;
        };
        let (left, top) = (surface.valid_left, surface.valid_top);
        let area_width = surface.valid_right - left + 1;
        let spacing_percent = surface.line_spacing_percent;
        let state = self.window_text_state(Some(window));
        let glyph = state.font_size.round().max(1.0) as i32;
        let pitch = glyph + glyph * spacing_percent / 100;


        for node in self.item_grid_nodes.remove(&window).unwrap_or_default() {
            self.text_nodes.remove(&node);
        }
        self.clear_bitmap_text(window);

        let mut nodes = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            let item_color = self.graph_item_selection_column_layouts.get(&window).map_or(color, |colors| colors[index]);
            let color = [((item_color >> 16) & 255) as f32 / 255.0, ((item_color >> 8) & 255) as f32 / 255.0, (item_color & 255) as f32 / 255.0, 1.0];
            let index = index as i32;
            let column = index % columns;
            let column_left = left + column * area_width / columns;
            let width: i32 = item
                .chars()
                .map(|ch| {
                    let double_byte = encoding_rs::SHIFT_JIS.encode(ch.encode_utf8(&mut [0; 4])).0.len() > 1;
                    if double_byte { glyph } else { glyph / 2 }
                })
                .sum();
            let x = if centered {
                column_left + area_width / columns / 2 - (width as u32 >> 1) as i32
            } else {
                column_left
            };
            let y = top + pitch * (index / columns);
            while self.text_nodes.contains_key(&self.next_screen_text_child) {
                self.next_screen_text_child = self.next_screen_text_child.saturating_sub(1);
            }
            let node = self.next_screen_text_child;
            self.next_screen_text_child = self.next_screen_text_child.saturating_sub(1);
            self.text_nodes.insert(
                node,
                RuntimeTextNode {
                    text: item.clone(),
                    enabled: true,
                    owner_object: None,
                    screen_attached: false,
                    target_surface: Some(window),
                    x: x as f32,
                    y: y as f32,
                    size: glyph as f32,
                    line_height: pitch as f32,
                    formatted_layout: false,
                    reserve_ruby_band: false,
                    color,
                    z: MESSAGE_TEXT_Z,
                    ruby_spans: Vec::new(),
                    style_spans: Vec::new(),
                },
            );
            nodes.push(node);
        }
        tracing::debug!(window, items = items.len(), columns, centered, "GraphDrawItemSelectionGrid");
        self.item_grid_nodes.insert(window, nodes);
        true
    }

    pub(crate) fn release_screen_text_node(&mut self, node: i32) -> bool {
        let root_was_text = self.text_nodes.remove(&node).is_some();
        let mut removed = root_was_text;
        // A screen-text compatibility root may share its numeric key with a
        // real native display object (notably CDspObjSprite mode 1). Only
        // remove a display-tree object when this routine actually owned a
        // text node at that handle.
        if root_was_text {
            self.display_tree.remove(node);
        }
        if let Some(children) = self.screen_text_children.remove(&node) {
            for child in children {
                let child_was_text = self.text_nodes.remove(&child).is_some();
                removed |= child_was_text;
                if child_was_text {
                    self.display_tree.remove(child);
                }
            }
        }
        removed
    }

    pub(crate) fn clear_transient_screen_text_nodes(&mut self) -> usize {
        let roots = self
            .screen_text_children
            .keys()
            .copied()
            .collect::<Vec<_>>();
        let mut removed = 0;
        for root in roots {
            let count = self
                .screen_text_children
                .get(&root)
                .map(Vec::len)
                .unwrap_or_default()
                .max(usize::from(self.text_nodes.contains_key(&root)));
            if self.release_screen_text_node(root) {
                removed += count;
            }
            self.remove_bitmap_node_binding(root);
        }

        let orphaned = self
            .text_nodes
            .iter()
            .filter_map(|(&id, node)| {
                (node.screen_attached
                    && id != MESSAGE_TEXT_NODE_ID
                    && id != MESSAGE_NAME_TEXT_NODE_ID
                    && id != MESSAGE_OVERLAY_TEXT_NODE_ID)
                    .then_some(id)
            })
            .collect::<Vec<_>>();
        removed += orphaned.len();
        for id in orphaned {
            self.text_nodes.remove(&id);
            self.display_tree.remove(id);
            self.remove_bitmap_node_binding(id);
        }
        removed
    }

    pub(crate) fn set_screen_text_node_surface(&mut self, node: i32, surface: Option<i32>) {
        if let Some(record) = self.text_nodes.get_mut(&node) {
            record.target_surface = surface;
        }
        if let Some(children) = self.screen_text_children.get(&node) {
            for child in children {
                if let Some(record) = self.text_nodes.get_mut(child) {
                    record.target_surface = surface;
                }
            }
        }
    }

    pub(crate) fn set_screen_text_node_enabled(&mut self, node: i32, enabled: bool) {
        if let Some(record) = self.text_nodes.get_mut(&node) {
            record.enabled = enabled;
        }
        if let Some(children) = self.screen_text_children.get(&node) {
            for child in children {
                if let Some(record) = self.text_nodes.get_mut(child) {
                    record.enabled = enabled;
                }
            }
        }
    }

    pub(crate) fn start_scenario_message(&mut self, speaker: Option<String>, text: String) {
        if text.is_empty() {
            return;
        }
        self.text_state = TextState::message_window();
        self.ensure_message_window_layer();
        self.ensure_message_control_layers();
        if let Some(speaker) = speaker.filter(|speaker| !speaker.is_empty()) {
            self.ensure_message_name_layer();
            let target = self.ensure_message_name_text_node();
            self.apply_name_to_node(target, speaker);
        } else {
            self.hide_message_name();
        }
        let target = self.ensure_message_text_node();
        if let Some(node) = self.text_nodes.get_mut(&target) {
            node.line_height = self.text_state.line_height.max(node.size);
            node.formatted_layout = true;
        }
        let parsed = self.parse_message_with_registry(&text, &self.text_state.clone());
        self.text_runtime
            .set_glyph_delay_ms(self.graph_defaults.text_animation.glyph_delay_ms);
        self.text_runtime.start_styled_message(parsed, target);
        self.apply_text_to_node(target, String::new());
        self.apply_visible_ruby_to_node(target);
        tracing::info!(target, text = %normalize_message_text(&text), "ScenarioMessage");
        self.trace_graph(format!(
            "scenario message node #{target} start {:?}",
            normalize_message_text(&text)
        ));
    }

    pub(crate) fn window_text_state(&self, target_surface: Option<i32>) -> TextState {
        self.window_text_state_for_layout(target_surface, true)
    }

    fn window_text_state_for_layout(
        &self,
        target_surface: Option<i32>,
        apply_boundary_offset: bool,
    ) -> TextState {
        let mut state = self.text_state.clone();
        if let Some(surface) = target_surface.and_then(|id| self.graph_surfaces.get(&id)) {
            let cursor = self
                .surface_text_states
                .get(&surface.id)
                .copied()
                .unwrap_or_default();
            // sub_435640 / sub_438790: a line starting on the valid edge is
            // pushed in by the ruby margin (91:98 p4, dword_565BEC) at
            // layout time; sub_42C990 itself resets to the bare edge.
            let margin = self.graph_defaults.text_layout.boundary_offset;
            let (mut x, mut y) = (cursor.cursor_x, cursor.cursor_y);
            if surface.message_variant == 1 {
                if y == surface.valid_top {
                    y = y.saturating_add(margin);
                }
            } else if apply_boundary_offset && x == surface.valid_left {
                x = x.saturating_add(margin);
            }
            state.x = x as f32;
            state.y = y as f32;
            state.width = (surface.valid_right as f32 + 1.0 - state.x).max(1.0);
            state.height = (surface.valid_bottom as f32 + 1.0 - state.y).max(1.0);
            if cursor.font_size > 0 {
                state.font_size = cursor.font_size as f32;
            }
            // sub_42C4C0: height + height * spacing / 100 in integers.
            state.line_height = crate::runtime::text_layout::line_pitch(
                state.font_size,
                surface.line_spacing_percent,
            );
        }
        if let Some(style) = target_surface
            .and_then(|id| self.surface_text_states.get(&id))
            .and_then(|cursor| cursor.message_style)
        {
            state.color = style.color(state.color[3]);
        }
        state
    }

    /// The native colour query observes even a control-only call. The drawing
    /// style is applied separately, once the formatter knows what it draws.
    pub(crate) fn message_text_style(
        &mut self,
        target: i32,
        packed_rgb: i32,
        style: [i32; 5],
    ) -> MessageTextStyle {
        self.system92_text_colour = packed_rgb;
        let font_size = self.window_text_state(Some(target)).font_size.round() as i32;
        MessageTextStyle::from_operands(packed_rgb, style, font_size)
    }

    fn apply_new_message_style(
        &mut self,
        window: i32,
        state: &mut TextState,
        style: Option<MessageTextStyle>,
        mut new_chars: impl Iterator<Item = char>,
    ) {
        // The target has already blitted committed glyphs to the window.
        // A wait or layout control alone cannot repaint them.
        if let Some(style) = style
            && new_chars.any(|ch| !matches!(ch, '\n' | ZERO_WIDTH_SPACE))
        {
            self.surface_text_states
                .entry(window)
                .or_default()
                .message_style = Some(style);
            state.color = style.color(state.color[3]);
        }
    }

    /// The shadow a text node is drawn with: its window's message style when
    /// a 92:90/92:91 call set one, else the process-wide drop shadow.
    pub(crate) fn text_node_shadow(
        &self,
        node: &RuntimeTextNode,
    ) -> crate::runtime::snapshot::TextNodeShadow {
        match node
            .target_surface
            .and_then(|surface| self.surface_text_states.get(&surface))
            .and_then(|state| state.message_style)
        {
            Some(style) => crate::runtime::snapshot::TextNodeShadow::Message(style.effect),
            None => {
                crate::runtime::snapshot::TextNodeShadow::Default(self.graph_defaults.shadow_parameters())
            }
        }
    }

    /// sub_42C990: horizontal windows restart at the valid rectangle's
    /// top-left, vertical ones (variant 1) at its top-right.
    pub(crate) fn reset_window_text_cursor(&mut self, target: i32) {
        self.break_window_message_page(target);
        if let Some(surface) = self.graph_surfaces.get(&target) {
            let x = if surface.message_variant == 1 { surface.valid_right } else { surface.valid_left };
            let state = self.surface_text_states.entry(target).or_default();
            state.cursor_x = x;
            state.cursor_y = surface.valid_top;
        }
    }

    pub(super) fn break_window_message_page(&mut self, window: i32) {
        if let Some(page) = self.message_pages.get_mut(&window) {
            page.cursor_moved = true;
        }
    }

    /// What Graph92:8E (`sub_440F80`) and a page feed (`sub_433890`) both do
    /// to a window: `sub_42B9B0` clears its text bitmap, which holds the text
    /// Graph92:91 drew into it as well as the messages', and `sub_42C5B0`
    /// sends its text cursor home.
    pub(crate) fn clear_window_text(&mut self, window: i32) {
        self.clear_window_text_layer(window);
        self.reset_window_text_cursor(window);
    }

    pub(super) fn clear_window_text_layer(&mut self, window: i32) {
        let key = snapshot::window_text_bitmap_key(window);
        self.graph_images.remove(&key);
        self.graph_image_revisions.remove(&key);
        self.clear_window_immediate_text(window);
        self.clear_window_message_text_node(window);
    }

    fn clear_window_immediate_text(&mut self, window: i32) {
        for node in self.item_grid_nodes.remove(&window).unwrap_or_default() {
            self.text_nodes.remove(&node);
        }
        self.clear_bitmap_text(window);
        self.surface_text_buffers.insert(window, String::new());
    }

    /// Drop the message text owned by `window` without touching another
    /// window's page. Window handles are reused slots, so the node id is
    /// derived from the slot and needs no separate registry.
    fn clear_window_message_text_node(&mut self, window: i32) {
        if !Self::is_window_surface_handle(window) {
            return;
        }
        self.message_pages.remove(&window);
        let node = Self::message_text_node_id(Some(window));
        self.text_nodes.remove(&node);
        if self.text_runtime.target_node == Some(node) {
            self.reset_native_message_text();
        }
    }

    fn commit_window_message_page(&mut self, window: i32) {
        let node = Self::message_text_node_id(Some(window));
        let painted_prefix = self.message_pages[&window].painted_prefix;
        if self.text_nodes.get(&node).is_some_and(|node| node.text.chars().count() > painted_prefix) {
            let key = snapshot::window_text_bitmap_key(window);
            let surface = &self.graph_surfaces[&window];
            let Some(mut image) = self.graph_images.remove(&key).or_else(|| {
                snapshot::new_raster(surface.width as u32, surface.height as u32)
            }) else {
                return;
            };
            snapshot::premultiply_text_bitmap(&mut image);
            snapshot::draw_window_text_node(self, &mut image, node, &self.text_nodes[&node], None);
            snapshot::unpremultiply_text_bitmap(&mut image);
            self.store_graph_image(key, image);
        }
        self.message_pages.remove(&window);
        self.text_nodes.remove(&node);
    }

    pub(super) fn composite_window_text_bitmap(
        &mut self,
        window: i32,
        source: i32,
        x: i32,
        y: i32,
        mode: i32,
        level: i32,
    ) -> bool {
        let Some((source_key, _)) = self.resource_image_region(source) else {
            return false;
        };
        let source_key = source_key.to_owned();
        if !self.ensure_graph_image_materialized(&source_key) {
            return false;
        }
        let surface = &self.graph_surfaces[&window];
        let (width, height) = (surface.width as u32, surface.height as u32);
        let key = snapshot::window_text_bitmap_key(window);
        let image = self.graph_images.remove(&key);
        let Some(source_pixels) = self.graph_bitmap_pixels(source) else {
            if let Some(image) = image {
                self.graph_images.insert(key, image);
            }
            return false;
        };
        let overlap = x < width as i32 && y < height as i32
            && x.saturating_add(source_pixels.width as i32) > 0
            && y.saturating_add(source_pixels.height as i32) > 0;
        if !overlap {
            if let Some(image) = image {
                self.graph_images.insert(key, image);
            }
            return true;
        }
        let replaces_layer = mode == 0x80 && x <= 0 && y <= 0
            && x.saturating_add(source_pixels.width as i32) >= width as i32
            && y.saturating_add(source_pixels.height as i32) >= height as i32;
        let source_format = self.bitmap_formats.get(&source).copied().unwrap_or(2);
        if replaces_layer && source_format == 2
            && source_pixels.rgba.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0)
        {
            self.graph_image_revisions.remove(&key);
            self.consume_window_text_into_bitmap(window);
            return true;
        }
        let Some(mut image) = image.or_else(|| snapshot::new_raster(width, height)) else {
            return false;
        };
        let message = Self::message_text_node_id(Some(window));
        let nodes = [message, window].into_iter()
            .chain(self.item_grid_nodes.get(&window).into_iter().flatten().copied())
            .filter_map(|id| self.text_nodes.get(&id).map(|node| (id, node)))
            .filter(|(_, node)| node.enabled && !node.text.is_empty());
        snapshot::premultiply_text_bitmap(&mut image);
        for (id, node) in nodes {
            snapshot::draw_window_text_node(self, &mut image, id, node, None);
        }
        snapshot::unpremultiply_text_bitmap(&mut image);
        bitmap_blend::blit_mode_with_options(
            &mut image, 2, &source_pixels, source_format, x, y, mode, level,
            self.native_additive_coverage,
        );
        self.consume_window_text_into_bitmap(window);
        self.store_graph_image(key, image);
        true
    }

    fn consume_window_text_into_bitmap(&mut self, window: i32) {
        self.clear_window_immediate_text(window);
        let id = Self::message_text_node_id(Some(window));
        if let (Some(page), Some(node)) = (self.message_pages.get_mut(&window), self.text_nodes.get(&id)) {
            // Subsequent typewriter ticks can still paint glyphs after this
            // prefix. A new message starts its own run at the current cursor.
            page.painted_prefix = node.text.chars().count();
            page.cursor_moved = true;
        }
    }

    /// Lay out a message drawn on `window` after the text its page already
    /// holds. Returns the layout state (the page's origin), the page's whole
    /// wrapped text and how many of its characters were already drawn. The
    /// window's text cursor moves to the end, where the next message starts.
    fn continue_message_page(
        &mut self,
        window: i32,
        text: &str,
        encoding: Option<&'static encoding_rs::Encoding>,
        style: Option<MessageTextStyle>,
        apply_boundary_offset: bool,
    ) -> (TextState, ParsedMessageMarkup, usize) {
        let text = match text.rfind('\x0c') {
            Some(page_feed) => {
                self.clear_window_text(window);
                &text[page_feed + 1..]
            }
            None => text,
        };
        if self.message_pages.get(&window).is_some_and(|page| page.cursor_moved) {
            self.commit_window_message_page(window);
        }
        // `92:9F` stores dword_507650; -1 leaves link glyphs uncoloured.
        let link_color = (self.system92_text_render_override != -1)
            .then(|| (self.system92_text_render_override as u32) & 0x00ff_ffff);
        let next = crate::runtime::text_anim::parse_message_markup_for_encoding(
            text, &mut self.graph_defaults.ruby_registry, link_color,
            self.native_abi.text == crate::NativeAbiProfile::ModernFused, encoding,
        );
        let _face = self.select_surface_font(Some(window));
        let mut state = self.window_text_state_for_layout(Some(window), apply_boundary_offset);
        let (page_chars, markup) = match self.message_pages.get(&window) {
            Some(page) => {
                // window_text_state measured the room from the cursor; the
                // page is laid out from its origin.
                state.width += state.x - page.origin_x;
                state.height += state.y - page.origin_y;
                state.x = page.origin_x;
                state.y = page.origin_y;
                (
                    page.markup.text.chars().count(),
                    append_message_markup(&page.markup, next),
                )
            }
            None => (0, next),
        };
        let (parsed, map) = wrap_parsed_message(markup.clone(), &state);
        self.system92_text_fragment_records = link_fragment_records(&parsed, &state);
        let committed_chars = map.get(page_chars).copied().unwrap_or_default();
        self.apply_new_message_style(
            window,
            &mut state,
            style,
            parsed.text.chars().skip(committed_chars),
        );
        let line_offsets = self.message_line_offsets(window, &parsed.text, &state);
        let (mut cursor_x, cursor_y) = message_end_cursor(&parsed.text, &state);
        if cursor_x > state.x as i32 {
            cursor_x = cursor_x.saturating_add(line_offsets.last().copied().unwrap_or(0.0) as i32);
        }
        let cursor = self.surface_text_states.entry(window).or_default();
        cursor.cursor_x = cursor_x;
        cursor.cursor_y = cursor_y;
        if !parsed.text.is_empty() {
            cursor.last_text_extent = cursor_x.wrapping_sub(state.x as i32);
        }
        self.message_pages.insert(
            window,
            MessagePage {
                origin_x: state.x,
                origin_y: state.y,
                markup,
                line_offsets,
                cursor_moved: false,
                painted_prefix: 0,
            },
        );
        (state, parsed, committed_chars)
    }

    /// CProcDspMsgEx::Align (Itsusora 1.66, 41F0E0): align each completed
    /// line using its inclusive right edge, the end-cell reservation and
    /// shadow displacement. Measure the whole message, never its reveal prefix.
    fn message_line_offsets(&self, window: i32, text: &str, state: &TextState) -> Vec<f32> {
        let Some(surface) = self.graph_surfaces.get(&window) else {
            return Vec::new();
        };
        let cursor = self
            .surface_text_states
            .get(&window)
            .copied()
            .unwrap_or_default();
        if cursor.text_layout_mode == 0 || surface.message_variant != 0 {
            return Vec::new();
        }
        let shadow_x = cursor.message_style.map_or(0, |s| s.alignment_dx);
        text.split('\n')
            .map(|line| {
                let width: f32 = line
                    .chars()
                    .map(|ch| crate::runtime::snapshot::glyph_advance(ch, state.font_size, 100.0))
                    .sum();
                let right = state.x as i32 + width.round() as i32 - 1;
                let reserve = if cursor.alignment_reserve_cell && right < surface.valid_right {
                    state.font_size as i32
                } else {
                    0
                };
                let remaining = shadow_x + surface.valid_right - right;
                if cursor.text_layout_mode == 1 {
                    ((remaining - reserve - self.graph_defaults.text_layout.boundary_offset) >> 1)
                        as f32
                } else {
                    (remaining - self.graph_defaults.text_layout.layout_advance) as f32
                }
            })
            .collect()
    }

    /// Both GPU presentation and CPU captures consume these same per-line
    /// runs. Keep colours, ruby and character indices after splitting a page.
    pub(crate) fn presentation_text_nodes<'a>(
        &self,
        node_id: i32,
        node: &'a RuntimeTextNode,
    ) -> Vec<std::borrow::Cow<'a, RuntimeTextNode>> {
        use std::borrow::Cow;
        let Some(page) = node.target_surface
            .filter(|&window| Self::message_text_node_id(Some(window)) == node_id)
            .and_then(|window| self.message_pages.get(&window))
            .filter(|page| !page.line_offsets.is_empty() || page.painted_prefix != 0)
        else {
            return vec![Cow::Borrowed(node)];
        };
        let layout = self.formatted_text_layout(node);
        let _face = self.select_surface_font(node.target_surface);
        let spacing = self.named_font_transform(node.target_surface)
            .map_or(0.0, |transform| transform.advance_adjustment(node.size));
        let mut start = 0;
        node.text
            .split('\n')
            .enumerate()
            .filter_map(|(row, text)| {
                let line_start = start;
                let end = line_start + text.chars().count();
                start = end + 1;
                let visible_start = line_start.max(page.painted_prefix);
                if page.painted_prefix != 0 && visible_start >= end {
                    return None;
                }
                let skip = visible_start - line_start;
                let mut line = node.clone();
                line.text = text.chars().skip(skip).collect();
                line.x += page.line_offsets.get(row).copied().unwrap_or_default();
                let size = node.size.max(12.0);
                line.x += text.chars().take(skip)
                    .filter(|&ch| ch != ZERO_WIDTH_SPACE)
                    .map(|ch| snapshot::glyph_advance(ch, size, 100.0) + spacing)
                    .sum::<f32>();
                line.ruby_spans = node
                    .ruby_spans
                    .iter()
                    .filter_map(|span| {
                        (span.start_char >= visible_start && span.end_char <= end).then(|| {
                            RuntimeRubySpan {
                                start_char: span.start_char - visible_start,
                                end_char: span.end_char - visible_start,
                                reading: span.reading.clone(),
                            }
                        })
                    })
                    .collect();
                line.style_spans = node
                    .style_spans
                    .iter()
                    .filter_map(|span| {
                        let a = span.start_char.max(visible_start);
                        let b = span.end_char.min(end);
                        (a < b).then(|| RuntimeTextStyleSpan {
                            start_char: a - visible_start,
                            end_char: b - visible_start,
                            style: span.style,
                        })
                    })
                    .collect();
                line.y += row as f32 * layout.line_height + layout.body_y_offset
                    - self.formatted_text_layout(&line).body_y_offset;
                Some(Cow::Owned(line))
            })
            .collect()
    }

    /// Parse and wrap one message against the process-wide ruby registry.
    ///
    /// The target's layout (`sub_435290`) resets the `<l>` fragment table at
    /// its start and refills it as it runs, so every parse replaces the
    /// records `92:9E` drains.
    fn parse_message_with_registry(
        &mut self,
        text: &str,
        state: &TextState,
    ) -> ParsedMessageMarkup {
        // `92:9F` stores dword_507650; -1 leaves link glyphs uncoloured.
        let link_color = (self.system92_text_render_override != -1)
            .then(|| (self.system92_text_render_override as u32) & 0x00ff_ffff);
        let parsed = parse_and_wrap_with_registry(
            text,
            state,
            &mut self.graph_defaults.ruby_registry,
            link_color,
        );
        self.system92_text_fragment_records = link_fragment_records(&parsed, state);
        parsed
    }

    /// The message text node, laid out from `state` on `target_surface`'s
    /// page (or on the screen).
    fn place_message_text_node(&mut self, target_surface: Option<i32>, state: &TextState) -> i32 {
        let target = self.ensure_message_text_node_for(target_surface);
        if let Some(node) = self.text_nodes.get_mut(&target) {
            node.owner_object = target_surface;
            node.screen_attached = target_surface.is_none();
            node.target_surface = target_surface;
            node.x = state.x;
            node.y = state.y;
            node.size = state.font_size.max(1.0);
            node.line_height = state.line_height.max(node.size);
            node.formatted_layout = true;
            node.color = state.color;
            node.z = target_surface
                .and_then(|surface| self.graph_surfaces.get(&surface))
                .map(|surface| surface.z)
                .unwrap_or(MESSAGE_TEXT_Z);
        }
        target
    }

    /// Whether the shared text runtime can take `window`'s page without
    /// interrupting a message that is still animating on another window.
    pub(crate) fn message_text_node_is_free_for(&self, window: i32) -> bool {
        self.text_runtime
            .target_node
            .and_then(|node| self.text_nodes.get(&node))
            .map_or(true, |node| {
                node.target_surface == Some(window) || node.text.is_empty()
            })
    }

    /// Graph92:91 on a window (`sub_486500` -> `sub_42B710`): the text is
    /// drawn at once into the window's text bitmap at its text cursor, and
    /// the cursor is left after it (`sub_42C700`), as a message's glyphs
    /// are. So it joins the window's page: a message or another draw after
    /// it continues after it, and Graph92:8E or a page feed clears it with
    /// the rest of the page. Returns the text drawn, as laid out on the page.
    pub(crate) fn draw_window_text_at_once(
        &mut self,
        window: i32,
        text: &str,
        encoding: Option<&'static encoding_rs::Encoding>,
        style: Option<MessageTextStyle>,
        apply_boundary_offset: bool,
    ) -> String {
        let (state, parsed, committed_chars) =
            self.continue_message_page(window, text, encoding, style, apply_boundary_offset);
        let drawn = parsed.text.chars().skip(committed_chars).collect();
        let page_chars = parsed.text.chars().count();
        self.native_message_surface_target = Some(window);
        let target = self.place_message_text_node(Some(window), &state);
        self.text_runtime
            .start_continued_message(parsed, target, page_chars);
        let text = self.text_runtime.current_visible_text();
        self.apply_text_to_node(target, text);
        self.apply_visible_ruby_to_node(target);
        self.apply_visible_styles_to_node(target);
        drawn
    }

    /// Immediate window text shared by Graph91:91/93 and Graph92:91. A
    /// control-only string still belongs to the window page and advances its
    /// cursor; it must never replace the page with a screen-space text node.
    pub(crate) fn draw_formatted_window_text(
        &mut self,
        target: i32,
        text: &str,
        encoding: Option<&'static encoding_rs::Encoding>,
        style: Option<MessageTextStyle>,
        apply_boundary_offset: bool,
    ) {
        if !text.is_empty() {
            // sub_486500 and the message procedure both enter
            // sub_42B710, so direct formatted draws must preserve the
            // same ruby spans and kinsoku wrapping as 92:90.
            if self.graph_surfaces.contains_key(&target)
                && self.message_text_node_is_free_for(target)
            {
                // Into the window's text bitmap, at its cursor, as
                // a message draws. It is laid out on the window's
                // page: from a cursor in mid-line it goes on to the
                // window's right edge and wraps to its left edge.
                let drawn = self.draw_window_text_at_once(
                    target,
                    text,
                    encoding,
                    style,
                    apply_boundary_offset,
                );
                self.surface_text_buffers
                    .entry(target)
                    .or_default()
                    .push_str(&drawn);
            } else {
                let mut state =
                    self.window_text_state_for_layout(Some(target), apply_boundary_offset);
                let _face = self.select_surface_font(Some(target));
                let parsed = parse_and_wrap_styled_message(text, &state);
                self.apply_new_message_style(target, &mut state, style, parsed.text.chars());
                self.surface_text_buffers
                    .entry(target)
                    .or_default()
                    .push_str(&parsed.text);
                let x = state.x;
                let y = state.y;
                // The window composes this text into its own
                // surface, so it is drawn at the window's priority,
                // as a 92:90 message is. The handle is not a
                // priority: 0xB0000000 put the text under the whole
                // scene.
                let z = self
                    .graph_surfaces
                    .get(&target)
                    .map(|surface| surface.z)
                    .unwrap_or(target);
                self.store_bitmap_text_run(
                    target,
                    RuntimeTextNode {
                        text: parsed.text.clone(),
                        enabled: true,
                        owner_object: Some(target),
                        screen_attached: false,
                        target_surface: Some(target),
                        x,
                        y,
                        size: state.font_size,
                        line_height: state.line_height,
                        formatted_layout: true,
                        reserve_ruby_band: false,
                        color: state.color,
                        z,
                        ruby_spans: parsed.ruby_spans,
                        style_spans: parsed.style_spans,
                    },
                );
            }
        }
    }

    /// H2O 453020/4531A0 -> 43C7F0 -> 42ED00 -> 41BB70: the older
    /// immediate calls use their RGB operand and the global shadow record;
    /// 91:93's extra source operand 3 suppresses that shadow when nonzero.
    pub(crate) fn draw_legacy_window_text(
        &mut self,
        target: i32,
        text: &str,
        rgb: i32,
        no_shadow: bool,
    ) {
        if text.is_empty() {
            return;
        }
        let style = self.legacy_window_text_style(target, rgb, no_shadow);
        self.surface_text_states.entry(target).or_default().message_style = Some(style);
        self.draw_formatted_window_text(target, text, None, None, true);
    }

    pub(super) fn legacy_window_text_style(
        &self,
        target: i32,
        rgb: i32,
        no_shadow: bool,
    ) -> MessageTextStyle {
        let size = self.window_text_state(Some(target)).font_size as i32;
        let shadow = if no_shadow {
            None
        } else {
            self.graph_defaults.shadow_parameters()
        };
        let style = shadow.map_or([0; 5], |(x, y, alpha)| [1, x, y, 0, alpha]);
        MessageTextStyle::from_operands(rgb, style, size)
    }

    pub(crate) fn start_native_message(
        &mut self,
        text: String,
        target_surface: Option<i32>,
    ) -> i32 {
        self.start_native_message_with_encoding(text, target_surface, None, None, true)
    }

    pub(crate) fn start_native_message_with_encoding(
        &mut self,
        text: String,
        target_surface: Option<i32>,
        encoding: Option<&'static encoding_rs::Encoding>,
        style: Option<MessageTextStyle>,
        apply_boundary_offset: bool,
    ) -> i32 {
        let (state, parsed, committed_chars) = match target_surface {
            Some(window) => {
                self.continue_message_page(window, &text, encoding, style, apply_boundary_offset)
            }
            None => {
                let state = self.window_text_state(None);
                let _face = self.select_surface_font(None);
                let parsed = self.parse_message_with_registry(&text, &state);
                (state, parsed, 0)
            }
        };
        // The target wrapper installs CProcDspMsg even for an empty or
        // control-only string. In particular, a lone 0x0A is a zero-delay
        // layout control, not a synthetic one-glyph message.
        self.user_controls.remove(&MESSAGE_INPUT_OBJECT_ID);
        // The caret belongs to the previous message's wait.
        self.message_caret = None;
        let target = self.place_message_text_node(target_surface, &state);
        self.text_runtime
            .set_glyph_delay_ms(self.graph_defaults.text_animation.glyph_delay_ms);
        let message_text = parsed
            .text
            .chars()
            .skip(committed_chars)
            .collect::<String>();
        self.text_runtime
            .start_continued_message(parsed, target, committed_chars);
        // Graph90:9B is owned by CProcDspMsg (+0x44/+0x48).  Do not also
        // delay the glyph runtime: doing so applies the native procedure
        // wait twice and incorrectly postpones typewriter reveal.
        // CProcDspMsg control-only records (notably 0x0A/newline) mutate
        // formatter/procedure state without replacing the glyphs already
        // committed to the destination surface.  Graph92:8E is the explicit
        // text-surface reset.  Treating a control-only Graph92:90 invocation
        // as a new visible string makes the completed sentence disappear as
        // soon as the following newline/wait record starts.
        let has_visible_glyph =
            target_surface.is_some() || message_text.chars().any(|ch| ch != '\n');
        let initial_visible_text = self.text_runtime.current_visible_text();
        if let Some(node) = self.text_nodes.get_mut(&target) {
            if has_visible_glyph {
                node.text = initial_visible_text;
            }
            node.enabled = true;
        }
        self.apply_visible_ruby_to_node(target);
        self.apply_visible_styles_to_node(target);
        self.native_message_active = true;
        let duration_ms = self.text_runtime.duration_ms();
        tracing::info!(target, duration_ms, text = %message_text, "NativeMessage");
        self.trace_graph(format!(
            "native message node #{target} duration={duration_ms}ms {:?}",
            message_text
        ));
        duration_ms
    }

    /// The style spans a text node is drawn with. A window's Graph91:88
    /// style makes its font bold (sub_42F0F0 -> sub_42DF40 asks CreateFontA
    /// for weight 700 when it is non-zero, 100 otherwise), so every
    /// character drawn in that window is bold; markup colours and italics
    /// are kept.
    pub(crate) fn text_node_style_spans(
        &self,
        node: &RuntimeTextNode,
    ) -> Vec<RuntimeTextStyleSpan> {
        let bold_font = node
            .target_surface
            .and_then(|surface| self.surface_text_states.get(&surface))
            .is_some_and(|state| state.font_style != 0);
        if !bold_font {
            return node.style_spans.clone();
        }
        let bold = |start_char, end_char, style: RuntimeTextStyle| RuntimeTextStyleSpan {
            start_char,
            end_char,
            style: RuntimeTextStyle {
                bold: true,
                ..style
            },
        };
        let mut spans = Vec::with_capacity(node.style_spans.len() * 2 + 1);
        let mut covered = 0;
        for span in &node.style_spans {
            if span.start_char > covered {
                spans.push(bold(covered, span.start_char, RuntimeTextStyle::default()));
            }
            spans.push(bold(span.start_char, span.end_char, span.style));
            covered = covered.max(span.end_char);
        }
        let chars = node.text.chars().count();
        if chars > covered {
            spans.push(bold(covered, chars, RuntimeTextStyle::default()));
        }
        spans
    }

    pub(crate) fn formatted_text_layout(
        &self,
        node: &RuntimeTextNode,
    ) -> RuntimeFormattedTextLayout {
        if !node.formatted_layout {
            return RuntimeFormattedTextLayout::plain(node);
        }
        let explicit_height = self.graph_defaults.text_style.ruby_height;
        let ruby_height = if explicit_height > 0 {
            explicit_height
        } else {
            (node.size.max(0.0) as i32).saturating_mul(self.graph_defaults.text_layout.font_percent)
                / 100
        }
        .max(4) as f32;
        let ruby_x_offset = self.graph_defaults.text_style.ruby_x_offset as f32;
        let ruby_y_offset = self.graph_defaults.text_style.ruby_y_offset as f32;
        let apply_y_offset = self
            .graph_config
            .text_global_properties
            .get(&0x8000_0002)
            .copied()
            .unwrap_or_default()
            != 0;
        let body_y_offset = if node.reserve_ruby_band || !node.ruby_spans.is_empty() {
            ruby_height - if apply_y_offset { ruby_y_offset } else { 0.0 }
        } else {
            0.0
        };
        RuntimeFormattedTextLayout {
            body_y_offset,
            line_height: node.line_height.max(node.size).max(1.0),
            ruby_height,
            ruby_x_offset,
            ruby_y_offset,
        }
    }

    pub(crate) fn native_message_procedure_config(
        &self,
        class: crate::NativeMessageProcedureClass,
        display_object: i32,
    ) -> crate::NativeMessageProcedureConfig {
        crate::NativeMessageProcedureConfig {
            class,
            initial_delay_enabled: self.graph_defaults.message_delay_enabled,
            initial_delay_ms: self
                .graph_defaults
                .message_delay_enabled
                .then_some(self.graph_defaults.message_delay_ms.max(0))
                .unwrap_or(0),
            reveal_duration_ms: self.text_runtime.duration_ms(),
            reveal_steps: self.graph_defaults.text_animation.reveal_steps,
            reveal_step_delay_ms: self.graph_defaults.text_animation.reveal_step_delay_ms,
            settle_steps: self.graph_defaults.text_animation.settle_steps,
            settle_step_delay_ms: self.graph_defaults.text_animation.settle_step_delay_ms,
            auto_advance_delay_ms: self
                .graph_defaults
                .text_animation
                .auto_advance_enabled
                .then_some(
                    self.graph_defaults
                        .text_animation
                        .auto_advance_delay_ms
                        .max(0),
                ),
            input_scope: self
                .graph_defaults
                .resolved_message_input_scope(display_object),
            completion_control: 0,
            end_wait_policy: 0,
            allow_high_bit_input: false,
            allow_auxiliary_input: true,
            auxiliary_input_mask: self.message_auxiliary_input_mask,
            input_forces_completion: self.graph_defaults.message_input_forces_completion,
        }
    }

    pub(crate) fn render_native_message_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.ensure_message_window_layer();
        self.ensure_message_control_layers();
        let target = self.ensure_message_text_node();
        let parsed = self.parse_message_with_registry(text, &self.text_state.clone());
        self.apply_text_to_node(target, parsed.text);
        if let Some(node) = self.text_nodes.get_mut(&target) {
            node.line_height = self.text_state.line_height.max(node.size);
            node.formatted_layout = true;
            node.ruby_spans = parsed.ruby_spans;
            node.style_spans = parsed.style_spans;
        }
        self.native_message_active = true;
    }

    pub(crate) fn reset_native_message_text(&mut self) {
        let target = self.text_runtime.target_node;
        self.text_runtime = Default::default();
        self.text_runtime
            .set_glyph_delay_ms(self.graph_defaults.text_animation.glyph_delay_ms);
        if let Some(target) = target
            && let Some(node) = self.text_nodes.get_mut(&target)
        {
            node.text.clear();
            node.ruby_spans.clear();
            node.reserve_ruby_band = false;
            node.style_spans.clear();
        }
        self.native_message_active = false;
        self.message_caret = None;
    }

    /// One tick of `sub_433F40` while the message waits at its end: the
    /// first tick shows frame 0 of the Graph90:98 table, every later tick
    /// at least the Graph90:99 delay after the previous frame shows the next
    /// one, wrapping. A -1 frame hides the sprite (the blink). The sprite is
    /// child 0 of the message window, at the text cursor plus the Graph90:9A
    /// offset, or at the offset itself in mode 1.
    pub(crate) fn tick_message_caret(&mut self, now_tick: u32) {
        let frames = &self.graph_defaults.caret_frames;
        let Some(end) = (!frames.is_empty())
            .then(|| self.message_text_end())
            .flatten()
        else {
            self.message_caret = None;
            return;
        };
        let delay = self.graph_defaults.caret_frame_delay_ms.max(0) as u32;
        let index = match self.message_caret {
            Some(caret) if caret.window == end.window => {
                if now_tick.wrapping_sub(caret.shown_at) < delay {
                    return;
                }
                (caret.index + 1) % frames.len()
            }
            _ => 0,
        };
        let defaults = &self.graph_defaults;
        let (x, y) = if self.native_abi.arg_count(0x90, 0x9a) == Some(1) {
            if self.wave_master_caret_at_text_end {
                (end.x, end.y)
            } else if let (Some(surface), Some(&(width, height))) = (
                self.graph_surfaces.get(&end.window),
                frames[index].and_then(|frame| self.bitmap_dimensions.get(&frame)),
            ) {
                (
                    surface.valid_right as f32 + 1.0 - width as f32,
                    surface.valid_bottom as f32 + 1.0 - height as f32,
                )
            } else {
                (end.x, end.y)
            }
        } else if defaults.caret_mode == 1 {
            (defaults.caret_x as f32, defaults.caret_y as f32)
        } else {
            // sub_42C680: the widest frame must fit before the valid
            // rectangle's right edge, else sub_42C600 starts a new line.
            let widest = frames
                .iter()
                .flatten()
                .filter_map(|frame| self.bitmap_dimensions.get(frame))
                .map(|(width, _)| *width as f32)
                .fold(0.0f32, f32::max);
            let right = self
                .graph_surfaces
                .get(&end.window)
                .map_or(f32::INFINITY, |surface| surface.valid_right as f32 + 1.0);
            let (x, y) = if end.x + widest > right {
                (end.line_start_x, end.y + end.line_height)
            } else {
                (end.x, end.y)
            };
            (x + defaults.caret_x as f32, y + defaults.caret_y as f32)
        };
        self.message_caret = Some(MessageCaret {
            window: end.window,
            index,
            frame: frames[index],
            shown_at: now_tick,
            x,
            y,
        });
    }

    /// Where the message window's text ends: the window-local cell top after
    /// the last glyph, where the next glyph would go.
    pub(crate) fn message_text_end(&self) -> Option<MessageTextEnd> {
        let node = self.text_nodes.get(&self.text_runtime.target_node?)?;
        let window = node.target_surface?;
        let layout = self.formatted_text_layout(node);
        let lines = node.text.split('\n').collect::<Vec<_>>();
        let last = lines.last().copied().unwrap_or_default();
        let _face = self.select_surface_font(node.target_surface);
        let advance = last
            .chars()
            .map(|ch| crate::runtime::snapshot::glyph_advance(ch, node.size, 100.0))
            .sum::<f32>();
        let aligned_x = node.target_surface.and_then(|w| self.message_pages.get(&w))
            .and_then(|page| page.line_offsets.get(lines.len() - 1)).copied().unwrap_or_default();
        Some(MessageTextEnd {
            window,
            x: node.x + aligned_x + advance,
            y: node.y + layout.body_y_offset + (lines.len() - 1) as f32 * layout.line_height,
            line_start_x: node.x,
            line_height: layout.line_height,
        })
    }

    /// The caret's frame, drawn by its window after the window's own image
    /// (the window composes its child sprites over its bitmap).
    pub(crate) fn push_message_caret_draw_item(
        &self,
        items: &mut Vec<crate::runtime::graph::RuntimeGraphDrawItem>,
    ) {
        let Some(caret) = self.message_caret else {
            return;
        };
        let Some(frame) = caret.frame else {
            return;
        };
        let Some(surface) = self.graph_surfaces.get(&caret.window) else {
            return;
        };
        if !self.surface_display_chain_visible(surface.id, surface) {
            return;
        }
        let Some((key, region)) = self.resource_image_region(frame) else {
            return;
        };
        let (window_x, window_y) = self.surface_world_position(surface.id);
        items.push(crate::runtime::graph::RuntimeGraphDrawItem {
            owner_object: Some(surface.id),
            key: key.to_string(),
            x: window_x + caret.x,
            y: window_y + caret.y,
            width: region.width,
            height: region.height,
            src_x: region.x,
            src_y: region.y,
            src_width: region.width,
            src_height: region.height,
            opacity: self.surface_display_opacity(surface.id),
            ignore_source_alpha: self.bitmap_formats.get(&frame).copied() == Some(1),
            rotation_degrees: 0.0,
            destination_quad: None,
            linear_sampling: true,
            clip: self.surface_chain_clip(surface.id),
            z: self.display_tree.effective_depth(surface.id, surface.z),
            blend_mode: 128,
            order_serial: self.display_order_serial(surface.id, None).saturating_add(1),
            hit_id: 0,
        });
    }

    pub(crate) fn tick_text(&mut self, elapsed_ms: u64) {
        if let Some((target, text)) = self.text_runtime.tick(elapsed_ms) {
            self.apply_text_to_node(target, text);
            self.apply_visible_ruby_to_node(target);
            self.apply_visible_styles_to_node(target);
        }
        self.post_message_timeline_events();
    }

    /// `<ev N>` records enqueue host event `0x30000001` (`sub_496540`), which
    /// scripts read back through the system event queue (`80:A0`).
    fn post_message_timeline_events(&mut self) {
        for event in self.text_runtime.take_fired_events() {
            self.queued_system_events.push_back(event);
        }
    }

    pub(crate) fn handle_message_control_input(&mut self) -> bool {
        // Native BCS programs own message-window control dispatch through
        // GraphPollObjectEvent. These fallback actions are only for the
        // optional shadow scenario interpreter.
        if self.scenario_playback.is_none() {
            return false;
        }
        let Some(point) = self.pending_click else {
            return false;
        };
        let Some(control) = self
            .user_controls
            .values()
            .rev()
            .find(|control| {
                control.owner_id == MESSAGE_CONTROL_OWNER_ID
                    && control.contains(point, false)
                    && self.has_active_message_window()
            })
            .copied()
        else {
            return false;
        };

        self.pending_click = None;
        self.pending_object_state = None;
        self.pending_input_state = None;
        self.pending_input_descriptor = None;
        self.pending_input_consumed = false;
        self.mouse_pressed = false;
        self.last_hit_control = control.id;
        self.last_hit_payload = control.payload;

        match control.payload {
            8 => {
                if let Some(sound) = self.last_scenario_sound.clone() {
                    self.queue_scenario_sound(&sound);
                    self.trace_graph(format!("message control voice replay {sound}"));
                } else {
                    self.trace_graph("message control voice replay without cached voice");
                }
            }
            9 => {
                self.scenario_auto_mode = !self.scenario_auto_mode;
                self.scenario_skip_mode = false;
                self.scenario_auto_wait_frames = 0;
                self.trace_graph(format!(
                    "message control auto mode={}",
                    self.scenario_auto_mode
                ));
            }
            10 => {
                self.scenario_skip_mode = !self.scenario_skip_mode;
                self.scenario_auto_mode = false;
                self.scenario_auto_wait_frames = 0;
                self.trace_graph(format!(
                    "message control skip mode={}",
                    self.scenario_skip_mode
                ));
            }
            11 => {
                self.show_message_history_overlay();
            }
            12 => {
                self.hide_message_overlay();
                self.scenario_auto_mode = false;
                self.scenario_skip_mode = false;
                self.trace_graph("message control return");
            }
            13 => {
                self.show_message_overlay(
                    "SAVE",
                    "Save data slots are available from this menu path.\nPersistent slot encoding is still pending.",
                );
                self.trace_graph("message control save overlay");
            }
            14 => {
                self.show_message_overlay(
                    "QUICK SAVE",
                    "Quick save request accepted.\nPersistent slot encoding is still pending.",
                );
                self.trace_graph("message control quick-save overlay");
            }
            15 => {
                self.show_message_overlay(
                    "LOAD",
                    "Load slots are available from this menu path.\nPersistent slot decoding is still pending.",
                );
                self.trace_graph("message control load overlay");
            }
            16 => {
                self.show_message_overlay(
                    "QUICK LOAD",
                    "Quick load request accepted.\nPersistent slot decoding is still pending.",
                );
                self.trace_graph("message control quick-load overlay");
            }
            17 => {
                let auto = if self.scenario_auto_mode { "ON" } else { "OFF" };
                let skip = if self.scenario_skip_mode { "ON" } else { "OFF" };
                self.show_message_overlay(
                    "SYSTEM",
                    &format!("Auto: {auto}\nSkip: {skip}\nUse RETURN to close this panel."),
                );
                self.trace_graph("message control system overlay");
            }
            18 => {
                self.show_message_overlay("LEAF", "Leaf/system menu request accepted.");
                self.trace_graph("message control leaf overlay");
            }
            _ => {
                self.trace_graph(format!(
                    "message control payload={} ignored",
                    control.payload
                ));
            }
        }
        true
    }

    pub(crate) fn reveal_text_on_input(&mut self) {
        if let Some((target, text)) = self.text_runtime.reveal_all() {
            self.apply_text_to_node(target, text);
            self.apply_visible_ruby_to_node(target);
            self.apply_visible_styles_to_node(target);
            self.trace_graph(format!("message node #{target} reveal all"));
        }
        self.post_message_timeline_events();
    }

    fn message_text_node_id(target_surface: Option<i32>) -> i32 {
        match target_surface {
            Some(window) if Self::is_window_surface_handle(window) => {
                MESSAGE_WINDOW_TEXT_NODE_BASE
                    - (window as u32).wrapping_sub(0xB000_0000) as i32
            }
            _ => MESSAGE_TEXT_NODE_ID,
        }
    }

    fn ensure_message_text_node_for(&mut self, target_surface: Option<i32>) -> i32 {
        let target = Self::message_text_node_id(target_surface);
        if !self.text_nodes.contains_key(&target) {
            self.text_nodes.insert(
                target,
                RuntimeTextNode {
                    text: String::new(),
                    enabled: true,
                    owner_object: target_surface,
                    screen_attached: target_surface.is_none(),
                    target_surface,
                    x: self.text_state.x,
                    y: self.text_state.y,
                    size: self.text_state.font_size,
                    line_height: self.text_state.line_height,
                    formatted_layout: false,
                    reserve_ruby_band: false,
                    color: self.text_state.color,
                    z: MESSAGE_TEXT_Z,
                    ruby_spans: Vec::new(),
                    style_spans: Vec::new(),
                },
            );
            self.trace_graph(format!(
                "create message text node #{target} for target={target_surface:?}"
            ));
        }
        target
    }

    fn ensure_message_text_node(&mut self) -> i32 {
        let target = self.ensure_message_text_node_for(None);
        self.text_runtime.target_node = Some(target);
        target
    }

    fn apply_text_to_node(&mut self, target: i32, text: String) {
        let _face = self.select_surface_font(None);
        let state = self.text_state.clone();
        let node = self
            .text_nodes
            .entry(target)
            .or_insert_with(|| RuntimeTextNode {
                text: String::new(),
                enabled: true,
                owner_object: None,
                screen_attached: true,
                target_surface: None,
                x: state.x,
                y: state.y,
                size: state.font_size,
                line_height: state.line_height,
                formatted_layout: false,
                reserve_ruby_band: false,
                color: state.color,
                z: MESSAGE_TEXT_Z,
                ruby_spans: Vec::new(),
                style_spans: Vec::new(),
            });
        if node.target_surface.is_some() {
            node.text = text;
            node.enabled = true;
            return;
        }
        node.text = wrap_text_to_state(&text, &state);
        node.enabled = true;
        node.x = if state.x > 0.0 { state.x } else { 36.0 };
        node.y = if state.y > 0.0 { state.y } else { 520.0 };
        node.size = state.font_size.max(18.0);
        node.line_height = state.line_height.max(node.size);
        node.color = state.color;
        node.z = MESSAGE_TEXT_Z;
    }

    fn apply_visible_ruby_to_node(&mut self, target: i32) {
        let spans = self.text_runtime.visible_ruby_spans();
        if let Some(node) = self.text_nodes.get_mut(&target) {
            node.reserve_ruby_band = !self.text_runtime.ruby_spans.is_empty();
            node.ruby_spans = spans;
        }
    }

    fn apply_visible_styles_to_node(&mut self, target: i32) {
        let spans = self.text_runtime.visible_style_spans();
        if let Some(node) = self.text_nodes.get_mut(&target) {
            node.style_spans = spans;
        }
    }

    fn ensure_message_window_layer(&mut self) {
        if !self.graph_images.contains_key(MESSAGE_WINDOW_KEY) {
            self.load_graph_image_resource(0, "sysgrp.arc", MESSAGE_WINDOW_RESOURCE);
        }
        let Some(image) = self.graph_images.get(MESSAGE_WINDOW_KEY) else {
            return;
        };
        let width = image.width as f32;
        let height = image.height as f32;
        self.scenario_scene_layers.insert(MESSAGE_WINDOW_LAYER_ID);
        self.display_tree
            .register(MESSAGE_WINDOW_LAYER_ID, NativeDisplayKind::Sprite);
        self.graph_layers.insert(
            MESSAGE_WINDOW_LAYER_ID,
            RuntimeGraphLayer {
                hit_id: 0,
                owner_object: None,
                key: MESSAGE_WINDOW_KEY.to_string(),
                target_surface: None,
                x: 0.0,
                y: 720.0 - height,
                width,
                height,
                src_x: 0.0,
                src_y: 0.0,
                opacity: 1.0,
                z: MESSAGE_WINDOW_Z,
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
        if self.scenario_playback.is_some() {
            self.user_controls.insert(
                MESSAGE_INPUT_OBJECT_ID,
                RuntimeUserControl {
                    id: MESSAGE_INPUT_OBJECT_ID,
                    owner_id: MESSAGE_INPUT_OBJECT_ID,
                    payload: MESSAGE_INPUT_OBJECT_ID,
                    x: 0.0,
                    y: 720.0 - height,
                    width,
                    height,
                    normal_resource: -1,
                    selected_resource: -1,
                    enabled: true,
                    title_only: false,
                },
            );
        }
        self.trace_graph(format!(
            "ensure message window layer #{MESSAGE_WINDOW_LAYER_ID} {MESSAGE_WINDOW_KEY} y={:.1}",
            720.0 - height
        ));
    }

    fn ensure_message_name_layer(&mut self) {
        if !self.graph_images.contains_key(MESSAGE_NAME_WINDOW_KEY) {
            self.load_graph_image_resource(0, "sysgrp.arc", MESSAGE_NAME_WINDOW_RESOURCE);
        }
        let Some(image) = self.graph_images.get(MESSAGE_NAME_WINDOW_KEY) else {
            return;
        };
        let width = image.width as f32;
        let height = image.height as f32;
        self.scenario_scene_layers
            .insert(MESSAGE_NAME_WINDOW_LAYER_ID);
        self.display_tree
            .register(MESSAGE_NAME_WINDOW_LAYER_ID, NativeDisplayKind::Sprite);
        self.graph_layers.insert(
            MESSAGE_NAME_WINDOW_LAYER_ID,
            RuntimeGraphLayer {
                hit_id: 0,
                owner_object: None,
                key: MESSAGE_NAME_WINDOW_KEY.to_string(),
                target_surface: None,
                x: MESSAGE_NAME_WINDOW_X,
                y: MESSAGE_NAME_WINDOW_Y,
                width,
                height,
                src_x: 0.0,
                src_y: 0.0,
                opacity: 1.0,
                z: MESSAGE_NAME_WINDOW_Z,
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
        self.trace_graph(format!(
            "ensure message name layer #{MESSAGE_NAME_WINDOW_LAYER_ID} {MESSAGE_NAME_WINDOW_KEY} x={MESSAGE_NAME_WINDOW_X:.1} y={MESSAGE_NAME_WINDOW_Y:.1}"
        ));
    }

    fn ensure_message_name_text_node(&mut self) -> i32 {
        let target = MESSAGE_NAME_TEXT_NODE_ID;
        self.text_nodes.entry(target).or_insert(RuntimeTextNode {
            text: String::new(),
            enabled: true,
            owner_object: None,
            screen_attached: true,
            target_surface: None,
            x: MESSAGE_NAME_TEXT_X,
            y: MESSAGE_NAME_TEXT_Y,
            size: 24.0,
            line_height: 32.0,
            formatted_layout: false,
            reserve_ruby_band: false,
            color: [1.0, 1.0, 1.0, 1.0],
            z: MESSAGE_NAME_TEXT_Z,
            ruby_spans: Vec::new(),
            style_spans: Vec::new(),
        });
        target
    }

    fn apply_name_to_node(&mut self, target: i32, text: String) {
        let node = self.text_nodes.entry(target).or_insert(RuntimeTextNode {
            text: String::new(),
            enabled: true,
            owner_object: None,
            screen_attached: true,
            target_surface: None,
            x: MESSAGE_NAME_TEXT_X,
            y: MESSAGE_NAME_TEXT_Y,
            size: 24.0,
            line_height: 32.0,
            formatted_layout: false,
            reserve_ruby_band: false,
            color: [1.0, 1.0, 1.0, 1.0],
            z: MESSAGE_NAME_TEXT_Z,
            ruby_spans: Vec::new(),
            style_spans: Vec::new(),
        });
        node.text = normalize_message_text(&text);
        node.enabled = true;
        node.x = MESSAGE_NAME_TEXT_X;
        node.y = MESSAGE_NAME_TEXT_Y;
        node.size = 24.0;
        node.color = [1.0, 1.0, 1.0, 1.0];
        node.z = MESSAGE_NAME_TEXT_Z;
    }

    fn hide_message_name(&mut self) {
        if let Some(layer) = self.graph_layers.get_mut(&MESSAGE_NAME_WINDOW_LAYER_ID) {
            layer.enabled = false;
        }
        if let Some(node) = self.text_nodes.get_mut(&MESSAGE_NAME_TEXT_NODE_ID) {
            node.enabled = false;
            node.text.clear();
        }
    }

    fn ensure_message_control_layers(&mut self) {
        for resource in [
            MESSAGE_CONTROL_NORMAL_RESOURCE,
            MESSAGE_CONTROL_HOVER_RESOURCE,
            MESSAGE_CONTROL_ACTIVE_RESOURCE,
            MESSAGE_CONTROL_DISABLED_RESOURCE,
        ] {
            let key = format!("sysgrp.arc:{resource}");
            if !self.graph_images.contains_key(&key) {
                self.load_graph_image_resource(0, "sysgrp.arc", resource);
            }
        }
        for template in MESSAGE_CONTROL_TEMPLATES {
            let key = format!("sysgrp.arc:{MESSAGE_CONTROL_NORMAL_RESOURCE}");
            if !self.graph_images.contains_key(&key) {
                continue;
            }
            self.display_tree
                .register(template.layer_id, NativeDisplayKind::Sprite);
            self.graph_layers.insert(
                template.layer_id,
                RuntimeGraphLayer {
                    hit_id: template.layer_id,
                    owner_object: None,
                    key,
                    target_surface: None,
                    x: template.x,
                    y: template.y,
                    width: template.width,
                    height: template.height,
                    src_x: template.x,
                    src_y: template.y,
                    opacity: 1.0,
                    z: template.layer_id,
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
            self.user_controls.insert(
                template.layer_id,
                RuntimeUserControl {
                    id: template.layer_id,
                    owner_id: MESSAGE_CONTROL_OWNER_ID,
                    payload: template.payload,
                    x: template.x,
                    y: template.y,
                    width: template.width,
                    height: template.height,
                    normal_resource: -1,
                    selected_resource: -1,
                    enabled: true,
                    title_only: false,
                },
            );
        }
        self.trace_graph(format!(
            "ensure message controls count={}",
            MESSAGE_CONTROL_TEMPLATES.len()
        ));
    }

    pub(crate) fn has_active_message_window(&self) -> bool {
        if self.native_message_active
            && self.native_message_surface_target.is_some_and(|surface| {
                self.graph_surfaces
                    .get(&surface)
                    .is_some_and(|record| self.surface_display_chain_visible(surface, record))
            })
        {
            return true;
        }
        let layer_enabled = self
            .graph_layers
            .get(&MESSAGE_WINDOW_LAYER_ID)
            .is_some_and(|layer| layer.enabled);
        if !layer_enabled {
            return false;
        }
        if self
            .text_nodes
            .get(&MESSAGE_OVERLAY_TEXT_NODE_ID)
            .is_some_and(|node| node.enabled && !node.text.is_empty())
        {
            return true;
        }
        if !self.text_runtime.has_current_message() {
            return false;
        }
        if self.native_message_active {
            return true;
        }
        if self.text_runtime.is_animating() {
            return true;
        }
        if self.scenario_bootstrapped {
            return self
                .scenario_playback
                .as_ref()
                .is_some_and(|playback| playback.is_waiting_for_input());
        }
        true
    }

    pub(crate) fn should_draw_message_control_layer(&self, layer: &RuntimeGraphLayer) -> bool {
        if !self.has_active_message_window() {
            return false;
        }
        self.user_controls
            .get(&layer.hit_id)
            .is_some_and(|control| control.owner_id == MESSAGE_CONTROL_OWNER_ID && control.enabled)
    }

    pub(crate) fn message_control_layer_draw_key(
        &self,
        layer_id: i32,
        layer: &RuntimeGraphLayer,
    ) -> Option<&'static str> {
        if self.surface_controls.contains_layer(layer_id) {
            return None;
        }
        let control = self.user_controls.get(&layer.hit_id)?;
        if control.owner_id != MESSAGE_CONTROL_OWNER_ID {
            return None;
        }
        if !control.enabled || !self.has_active_message_window() {
            return Some("sysgrp.arc:SGMsgWnd000003");
        }
        let hovered = self
            .mouse_pos
            .is_some_and(|point| control.contains(point, false));
        if hovered && self.mouse_pressed {
            Some("sysgrp.arc:SGMsgWnd000002")
        } else if (control.payload == 9 && self.scenario_auto_mode)
            || (control.payload == 10 && self.scenario_skip_mode)
        {
            Some("sysgrp.arc:SGMsgWnd000002")
        } else if hovered {
            Some("sysgrp.arc:SGMsgWnd000001")
        } else {
            Some("sysgrp.arc:SGMsgWnd000000")
        }
    }

    fn show_message_history_overlay(&mut self) {
        let history = self
            .text_runtime
            .history
            .iter()
            .rev()
            .take(8)
            .rev()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        let text = if history.is_empty() {
            "(no history)".to_string()
        } else {
            history
        };
        self.show_message_overlay("LOG", &text);
        self.trace_graph("message control history overlay");
    }

    fn show_message_overlay(&mut self, title: &str, body: &str) {
        self.text_nodes.insert(
            MESSAGE_OVERLAY_TEXT_NODE_ID,
            RuntimeTextNode {
                text: format!("{title}\n{body}"),
                enabled: true,
                owner_object: None,
                screen_attached: true,
                target_surface: None,
                x: 64.0,
                y: 80.0,
                size: 24.0,
                line_height: 32.0,
                formatted_layout: false,
                reserve_ruby_band: false,
                color: [1.0, 1.0, 1.0, 1.0],
                z: 20_000,
                ruby_spans: Vec::new(),
                style_spans: Vec::new(),
            },
        );
    }

    fn hide_message_overlay(&mut self) {
        self.text_nodes.remove(&MESSAGE_OVERLAY_TEXT_NODE_ID);
    }
}

pub(crate) fn wrap_text_to_state(text: &str, state: &TextState) -> String {
    wrap_text_to_state_with_map(text, &[], state).0
}

pub(crate) fn parse_and_wrap_message(
    text: &str,
    state: &TextState,
) -> (String, Vec<RuntimeRubySpan>) {
    let parsed = parse_and_wrap_styled_message(text, state);
    (parsed.text, parsed.ruby_spans)
}

pub(crate) fn parse_and_wrap_styled_message(text: &str, state: &TextState) -> ParsedMessageMarkup {
    parse_and_wrap_with_registry(text, state, &mut RubyRegistry::default(), None)
}

/// Parse message markup against the process-wide ruby registry, then wrap.
/// Every character index the parser produced is remapped through the wrap so
/// ruby, style, link and timeline records stay attached to their glyphs.
pub(crate) fn parse_and_wrap_with_registry(
    text: &str,
    state: &TextState,
    registry: &mut RubyRegistry,
    link_color: Option<u32>,
) -> ParsedMessageMarkup {
    let parsed = parse_message_markup_with(text, registry, link_color);
    wrap_parsed_message(parsed, state).0
}

/// Wrap parsed message text to the window. Returns the map from each
/// character index of the parsed text to its index in the wrapped text.
fn wrap_parsed_message(
    parsed: ParsedMessageMarkup,
    state: &TextState,
) -> (ParsedMessageMarkup, Vec<usize>) {
    let (wrapped, map) = wrap_text_to_state_with_map(&parsed.text, &parsed.ruby_spans, state);
    let ruby_spans = parsed
        .ruby_spans
        .into_iter()
        .filter_map(|span| {
            Some(RuntimeRubySpan {
                start_char: *map.get(span.start_char)?,
                end_char: *map.get(span.end_char)?,
                reading: span.reading,
            })
        })
        .collect();
    let style_spans = parsed
        .style_spans
        .into_iter()
        .filter_map(|span| {
            let start_char = *map.get(span.start_char)?;
            let end_char = *map.get(span.end_char)?;
            (start_char < end_char).then_some(RuntimeTextStyleSpan {
                start_char,
                end_char,
                style: span.style,
            })
        })
        .collect();
    let link_spans = parsed
        .link_spans
        .into_iter()
        .filter_map(|span| {
            Some(RuntimeLinkSpan {
                start_char: *map.get(span.start_char)?,
                end_char: *map.get(span.end_char)?,
                text: span.text,
                encoding: span.encoding,
            })
        })
        .collect();
    let remap = |at_char: usize| map.get(at_char).copied().unwrap_or(wrapped.chars().count());
    let timeline = parsed
        .timeline
        .into_iter()
        .map(|mark| match mark {
            RuntimeTimelineMark::SetTime { at_char, units } => RuntimeTimelineMark::SetTime {
                at_char: remap(at_char),
                units,
            },
            RuntimeTimelineMark::Event {
                at_char,
                ordinal,
                id,
            } => RuntimeTimelineMark::Event {
                at_char: remap(at_char),
                ordinal,
                id,
            },
        })
        .collect();
    let line_metrics=parsed.line_metrics.into_iter().map(|(at,set,size)|(remap(at),set,size)).collect();
    let wrapped = ParsedMessageMarkup {
        text: wrapped,
        ruby_spans,
        style_spans,
        link_spans,
        timeline,
        line_metrics,
    };
    (wrapped, map)
}

/// `next` drawn after `page`: its spans move past the page's text. Only
/// `next`'s timeline records are kept; the page's have already run.
fn append_message_markup(
    page: &ParsedMessageMarkup,
    next: ParsedMessageMarkup,
) -> ParsedMessageMarkup {
    let offset = page.text.chars().count();
    let mut out = ParsedMessageMarkup {
        timeline: Vec::new(),
        ..page.clone()
    };
    out.text.push_str(&next.text);
    out.line_metrics.extend(next.line_metrics.iter().map(|&(at,set,size)|(at+offset,set,size)));
    out.ruby_spans
        .extend(next.ruby_spans.into_iter().map(|span| RuntimeRubySpan {
            start_char: span.start_char + offset,
            end_char: span.end_char + offset,
            reading: span.reading,
        }));
    out.style_spans.extend(
        next.style_spans
            .into_iter()
            .map(|span| RuntimeTextStyleSpan {
                start_char: span.start_char + offset,
                end_char: span.end_char + offset,
                style: span.style,
            }),
    );
    out.link_spans
        .extend(next.link_spans.into_iter().map(|span| RuntimeLinkSpan {
            start_char: span.start_char + offset,
            end_char: span.end_char + offset,
            text: span.text,
            encoding: span.encoding,
        }));
    out.timeline = next
        .timeline
        .into_iter()
        .map(|mark| match mark {
            RuntimeTimelineMark::SetTime { at_char, units } => RuntimeTimelineMark::SetTime {
                at_char: at_char + offset,
                units,
            },
            RuntimeTimelineMark::Event {
                at_char,
                ordinal,
                id,
            } => RuntimeTimelineMark::Event {
                at_char: at_char + offset,
                ordinal,
                id,
            },
        })
        .collect();
    out
}

/// Where the text cursor stands after `text` (wrapped) is drawn from the
/// state's origin, measured with the advances text is drawn with.
fn message_end_cursor(text: &str, state: &TextState) -> (i32, i32) {
    let row = text.matches('\n').count();
    let last_line = text.rsplit('\n').next().unwrap_or_default();
    let size = state.font_size.max(1.0);
    let advance: f32 = last_line
        .chars()
        .map(|ch| crate::runtime::snapshot::glyph_advance(ch, size, 100.0))
        .sum();
    (
        (state.x + advance).round() as i32,
        (state.y + row as f32 * state.line_height).round() as i32,
    )
}

/// Fragment records for `92:9E`. Position is estimated from the portable wrap
/// model (row and per-character advance); the target records the exact cursor.
fn link_fragment_records(
    parsed: &ParsedMessageMarkup,
    state: &TextState,
) -> Vec<crate::System92TextFragmentRecord> {
    let chars = parsed.text.chars().collect::<Vec<_>>();
    parsed
        .link_spans
        .iter()
        .map(|span| {
            let before = &chars[..span.start_char.min(chars.len())];
            let row = before.iter().filter(|&&ch| ch == '\n').count();
            let line_start = before
                .iter()
                .rposition(|&ch| ch == '\n')
                .map_or(0, |index| index + 1);
            let advance: f32 = before[line_start..]
                .iter()
                .map(|&ch| wrap_char_units(ch) * state.font_size)
                .sum();
            crate::System92TextFragmentRecord {
                text: span.text.clone(),
                encoding: span.encoding,
                x: (state.x + advance).round() as i32,
                y: (state.y + row as f32 * state.line_height).round() as i32,
            }
        })
        .collect()
}

/// Break `text` into the lines the window draws, from its cursor to the
/// right edge of its valid rectangle (`state.width`): a glyph goes on the
/// line while it ends at or before that edge (`sub_42C680`), measured with
/// the glyph advances text is drawn with. Wide (CJK) glyphs break anywhere,
/// with the kinsoku rules. Other glyphs form words separated by spaces or
/// zero-width spaces. As in Wonderful Everyday's English build, a word goes
/// on the line if it ends at least one font height before the edge, or at
/// the edge when it ends in hanging punctuation (`sub_435290`). A space
/// never starts a new line: it stays at the end of the line it follows. A
/// word longer than a whole line breaks by glyph.
fn wrap_text_to_state_with_map(
    text: &str,
    protected_spans: &[RuntimeRubySpan],
    state: &TextState,
) -> (String, Vec<usize>) {
    let size = state.font_size.max(1.0);
    let bound = state.width.max(120.0);
    let advance = |ch: char| crate::runtime::snapshot::glyph_advance(ch, size, 100.0);
    let max_lines = ((state.height.max(state.line_height) / state.line_height.max(1.0)).floor()
        as usize)
        .max(1);
    let chars = text.chars().collect::<Vec<_>>();
    let mut protected_ends = BTreeMap::new();
    for span in protected_spans {
        if span.start_char < span.end_char && span.end_char <= chars.len() {
            protected_ends.insert(span.start_char, span.end_char);
        }
    }
    let mut out = String::new();
    let mut map = vec![0usize; chars.len() + 1];
    let mut output_chars = 0usize;
    let mut line_x = 0.0f32;
    let mut lines = 1usize;
    let mut index = 0usize;
    while index < chars.len() {
        map[index] = output_chars;
        if chars[index] == '\n' {
            if lines >= max_lines {
                break;
            }
            out.push('\n');
            output_chars += 1;
            line_x = 0.0;
            lines += 1;
            index += 1;
            continue;
        }

        let chunk_end = protected_ends.get(&index).copied().unwrap_or(index + 1);
        let chunk_width = chars[index..chunk_end]
            .iter()
            .map(|ch| advance(*ch))
            .sum::<f32>();
        let single = chunk_end == index + 1;
        let word_start =
            single && is_word_char(chars[index]) && (index == 0 || !is_word_char(chars[index - 1]));
        let needed = if single && matches!(chars[index], ' ' | ZERO_WIDTH_SPACE) {
            0.0
        } else if word_start {
            let length = chars[index..]
                .iter()
                .take_while(|ch| is_word_char(**ch))
                .count();
            let word = chars[index..index + length]
                .iter()
                .map(|ch| advance(*ch))
                .sum::<f32>();
            // sub_435290's rule for bitmap text: keep one font height free
            // at the right edge unless the word ends in hanging punctuation.
            let reserve = if crate::runtime::text_layout::HANGING.contains(chars[index + length - 1]) {
                0.0
            } else {
                size
            };
            if word + reserve > bound { chunk_width } else { word + reserve }
        } else if single && is_kinsoku_line_end(chars[index]) {
            chunk_width
                + chars
                    .get(chunk_end)
                    .filter(|ch| **ch != '\n')
                    .map(|ch| advance(*ch))
                    .unwrap_or_default()
        } else {
            chunk_width
                + chars[chunk_end..]
                    .iter()
                    .take_while(|ch| **ch != '\n' && is_kinsoku_line_start(**ch))
                    .map(|ch| advance(*ch))
                    .sum::<f32>()
        };
        if line_x > 0.0 && line_x + needed > bound {
            if lines >= max_lines {
                break;
            }
            out.push('\n');
            output_chars += 1;
            line_x = 0.0;
            lines += 1;
        }
        for ch in &chars[index..chunk_end] {
            map[index] = output_chars;
            out.push(*ch);
            output_chars += 1;
            line_x += advance(*ch);
            index += 1;
        }
    }
    map[index..].fill(output_chars);
    (out, map)
}

/// Glyphs a line keeps together as a word: all but whitespace and the wide
/// CJK glyphs (CJK symbols, kana, ideographs, Hangul, full- and half-width
/// forms).
fn is_word_char(ch: char) -> bool {
    ch != ZERO_WIDTH_SPACE
        && !ch.is_whitespace()
        && !matches!(
            ch as u32,
            0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF
        )
}

fn is_kinsoku_line_start(ch: char) -> bool {
    "\"':;?!ﾞﾟ･，．、。：；？！”゛゜‐]})）〕］｝〉≫》」』】ヽヾゝゞ々ー～っゃゅょッャュョ"
        .contains(ch)
}

fn is_kinsoku_line_end(ch: char) -> bool {
    "[{(（〔［｛〈≪《「『【“".contains(ch)
}

pub(crate) fn ruby_draw_runs(
    node: &RuntimeTextNode,
    layout: RuntimeFormattedTextLayout,
) -> Vec<(String, f32, f32, f32)> {
    let chars = node.text.chars().collect::<Vec<_>>();
    if layout.ruby_height <= 0.0 {
        return Vec::new();
    }
    node.ruby_spans
        .iter()
        .filter_map(|span| {
            if span.start_char >= span.end_char || span.end_char > chars.len() {
                return None;
            }
            let mut x_units = 0.0f32;
            let mut line = 0usize;
            for ch in &chars[..span.start_char] {
                if *ch == '\n' {
                    x_units = 0.0;
                    line += 1;
                } else {
                    x_units += wrap_char_units(*ch);
                }
            }
            if chars[span.start_char..span.end_char].contains(&'\n') {
                return None;
            }
            let body_units = chars[span.start_char..span.end_char]
                .iter()
                .map(|ch| wrap_char_units(*ch))
                .sum::<f32>();
            let reading_units = span.reading.chars().map(wrap_char_units).sum::<f32>();
            let body_width = body_units * node.size;
            let reading_width = reading_units * layout.ruby_height;
            let x = node.x
                + x_units * node.size
                + (body_width - reading_width) * 0.5
                + node.size * 0.125
                + layout.ruby_x_offset;
            let main_y = node.y + layout.body_y_offset + line as f32 * layout.line_height;
            let y = main_y + layout.ruby_y_offset - layout.ruby_height;
            Some((span.reading.clone(), x, y, layout.ruby_height))
        })
        .collect()
}

fn wrap_char_units(ch: char) -> f32 {
    if ch.is_ascii() {
        if ch.is_ascii_whitespace() { 0.35 } else { 0.55 }
    } else {
        1.0
    }
}

fn value_to_text_string(value: &crate::Value) -> Option<String> {
    match value {
        crate::Value::Str(text) => Some(text.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        TextState, link_fragment_records, parse_and_wrap_message, parse_and_wrap_styled_message,
        parse_and_wrap_with_registry, wrap_text_to_state,
    };
    use crate::runtime::ruby_registry::RubyRegistry;
    use crate::runtime::text_anim::RuntimeTimelineMark;

    fn narrow_text_state() -> TextState {
        TextState {
            x: 0.0,
            y: 0.0,
            width: 120.0,
            height: 100.0,
            font_size: 15.0,
            color: [1.0; 4],
            line_height: 20.0,
        }
    }

    fn latin_text_state() -> TextState {
        // 20 half-width glyphs of 10 px (a 20 px font) per line.
        TextState {
            width: 200.0,
            font_size: 20.0,
            ..narrow_text_state()
        }
    }

    #[test]
    fn latin_words_wrap_at_spaces() {
        // Wonderful Everyday's message window moves a word that doesn't fit
        // to the next line; it was cut after its first letters.
        assert_eq!(
            wrap_text_to_state("aaaa bbbb cccc dd eeeeee ff", &latin_text_state()),
            "aaaa bbbb cccc dd \neeeeee ff"
        );
        // A word must end one font height (20 px) before the edge...
        assert_eq!(
            wrap_text_to_state("aaaa bbbb cccc dddd eeee", &latin_text_state()),
            "aaaa bbbb cccc \ndddd eeee"
        );
        assert_eq!(
            wrap_text_to_state("aaaa bbbb cccc ddd eeee", &latin_text_state()),
            "aaaa bbbb cccc ddd \neeee"
        );
        // ...unless it ends in hanging punctuation.
        assert_eq!(
            wrap_text_to_state("aaaa bbbb cccc dddd! eeee", &latin_text_state()),
            "aaaa bbbb cccc dddd! \neeee"
        );
        // Apostrophes and punctuation belong to their word.
        assert_eq!(
            wrap_text_to_state("aaaa bbbb cccc dd ee\u{2019}e.", &latin_text_state()),
            "aaaa bbbb cccc dd \nee\u{2019}e."
        );
    }

    #[test]
    fn zero_width_space_provides_a_word_break_without_advance() {
        assert_eq!(
            wrap_text_to_state("aaaa bbbb cccc ddd\u{200b}eeee", &latin_text_state()),
            "aaaa bbbb cccc ddd\u{200b}\neeee"
        );
    }

    #[test]
    fn wonderful_everydays_message_line_wraps_as_in_the_original() {
        // The message window: 1,128 px from the cursor to the valid edge,
        // 14 px per glyph. The original's first line of a narration ends
        // with a word at 1,036 px (74 glyphs) and moves the next word, which
        // would end at 1,106 px, to the next line; a line of 78 glyphs (1,092
        // px) that ends the text stays on one line.
        let state = TextState {
            width: 1128.0,
            font_size: 28.0,
            line_height: 35.0,
            height: 208.0,
            ..narrow_text_state()
        };
        let first = format!("aaaa{}", " aaaa".repeat(14));
        assert_eq!(first.len(), 74);
        assert_eq!(
            wrap_text_to_state(&format!("{first} bbbb cc dddddd."), &state),
            format!("{first} \nbbbb cc dddddd.")
        );
        let single = format!("{first} bbb");
        assert_eq!(wrap_text_to_state(&single, &state), single);
    }

    #[test]
    fn a_word_longer_than_a_line_wraps_by_glyph() {
        assert_eq!(
            wrap_text_to_state(&"a".repeat(25), &latin_text_state()),
            format!("{}\n{}", "a".repeat(20), "a".repeat(5))
        );
    }

    #[test]
    fn wrapping_keeps_target_line_start_punctuation_with_its_predecessor() {
        assert_eq!(
            wrap_text_to_state("甲乙丙丁戊己庚辛。壬", &narrow_text_state()),
            "甲乙丙丁戊己庚\n辛。壬"
        );
    }

    #[test]
    fn wrapping_does_not_leave_an_opening_bracket_at_line_end() {
        assert_eq!(
            wrap_text_to_state("甲乙丙丁戊己庚「辛壬", &narrow_text_state()),
            "甲乙丙丁戊己庚\n「辛壬"
        );
    }

    #[test]
    fn wrapping_moves_a_ruby_base_as_one_target_text_fragment() {
        let (text, spans) =
            parse_and_wrap_message("甲乙丙丁戊己庚<Rしんじん>辛壬</R>癸", &narrow_text_state());
        assert_eq!(text, "甲乙丙丁戊己庚\n辛壬癸");
        assert_eq!(spans.len(), 1);
        assert_eq!((spans[0].start_char, spans[0].end_char), (8, 10));
        assert_eq!(spans[0].reading, "しんじん");
    }

    #[test]
    fn wrapping_remaps_target_style_spans_across_inserted_newlines() {
        let parsed =
            parse_and_wrap_styled_message("甲乙丙丁戊己庚<b>辛壬</b>癸", &narrow_text_state());
        assert_eq!(parsed.text, "甲乙丙丁戊己庚辛\n壬癸");
        assert_eq!(parsed.style_spans.len(), 1);
        assert_eq!(
            (
                parsed.style_spans[0].start_char,
                parsed.style_spans[0].end_char
            ),
            (7, 10)
        );
        assert!(parsed.style_spans[0].style.bold);
    }

    #[test]
    fn registry_ruby_wraps_as_one_fragment_like_a_tag_ruby() {
        let mut registry = RubyRegistry::default();
        registry.register("辛壬", "しんじん", false);
        let parsed = parse_and_wrap_with_registry(
            "甲乙丙丁戊己庚辛壬癸",
            &narrow_text_state(),
            &mut registry,
            None,
        );
        assert_eq!(parsed.text, "甲乙丙丁戊己庚\n辛壬癸");
        assert_eq!(parsed.ruby_spans.len(), 1);
        assert_eq!(
            (
                parsed.ruby_spans[0].start_char,
                parsed.ruby_spans[0].end_char
            ),
            (8, 10)
        );
    }

    #[test]
    fn wrapping_remaps_link_and_timeline_records_across_inserted_newlines() {
        let parsed = parse_and_wrap_with_registry(
            "甲乙丙丁戊己庚<t 3><l>辛壬</l><ev 5>癸",
            &narrow_text_state(),
            &mut RubyRegistry::default(),
            None,
        );
        assert_eq!(parsed.text, "甲乙丙丁戊己庚辛\n壬癸");
        assert_eq!(
            (
                parsed.link_spans[0].start_char,
                parsed.link_spans[0].end_char
            ),
            (7, 10)
        );
        assert_eq!(
            parsed.timeline,
            vec![
                RuntimeTimelineMark::SetTime {
                    at_char: 7,
                    units: 3
                },
                RuntimeTimelineMark::Event {
                    at_char: 10,
                    ordinal: 0,
                    id: 5
                },
            ]
        );
        let records = link_fragment_records(&parsed, &narrow_text_state());
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].text, "辛壬");
        // Seven full-width glyphs at 15 px on the first row.
        assert_eq!((records[0].x, records[0].y), (105, 0));
    }
}
