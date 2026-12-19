use super::{
    ResponseView,
    selection::{
        JsonCursor, JsonSelection, extract_selected_text, paint_galley_selection, word_range_at,
    },
    virtual_list::{
        GutterMetrics, GutterRow, HeightMeasure, VirtualizedList, WrappedHeightCache,
        mono_char_width, show_filtered_empty_state, show_response_viewport,
    },
};
use crate::{
    highlight,
    theme::{self, Palette},
};
use eframe::egui::{
    self, CornerRadius, CursorIcon, FontId, Sense, Stroke, TextFormat, Vec2,
    text::{LayoutJob, TextWrapping},
};
use posterman_core::json_tree::{JsonNode, JsonNodeKind, JsonRow, JsonRowKind, JsonTree};
use std::sync::Arc;

const JSON_ROW_HEIGHT: f32 = 20.0;
const JSON_INDENT: f32 = 16.0;

enum JsonRowAction {
    Toggle(usize),
    CollapseChildren(usize),
    ExpandSubtree(usize),
    CollapseAll,
    ExpandAll,
    CopyText(String),
    CopySelection,
}

struct JsonRowRenderCtx<'a> {
    tree: &'a JsonTree,
    p: &'a Palette,
    colors: &'a highlight::JsonColors,
    mono_font: &'a FontId,
    gutter: &'a GutterMetrics,
    row_width: f32,
    word_wrap: bool,
    cached_as: Option<&'a str>,
}

enum PreLaidRow {
    Simple {
        galley: Arc<egui::Galley>,
    },
    Collapsed {
        prefix_galley: Arc<egui::Galley>,
        badge_galley: Arc<egui::Galley>,
        badge_size: Vec2,
        close_galley: Arc<egui::Galley>,
        stacked: bool,
    },
}

impl ResponseView {
    pub(super) fn show_json_body_card(&mut self, ui: &mut egui::Ui, p: &Palette, now: f64) {
        self.ensure_visible_rows();

        let cached_as = self.state.cached_as.clone();
        let word_wrap = self.word_wrap;
        let colors = highlight::json_colors(p.dark);
        let mono_font = egui::TextStyle::Monospace.resolve(ui.style());
        let empty_scroll_id = self.scoped_id("response_content_empty_filter");
        let wrapped_scroll_id = self.scoped_id("response_content_wrapped");
        let content_scroll_id = self.scoped_id("response_content");

        let super::BodyViewState::Json(json) = &mut self.body_view else {
            return;
        };

        let mut action: Option<JsonRowAction> = None;
        let mut clear_filter_clicked = false;
        let mut any_row_pressed = false;
        let mut json_selection = std::mem::take(&mut json.selection);

        theme::response_card_frame(p).show(ui, |ui| {
            if json.visible_rows.is_empty() {
                egui::ScrollArea::vertical()
                    .id_salt(empty_scroll_id)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        theme::response_content_frame().show(ui, |ui| {
                            if show_filtered_empty_state(
                                ui,
                                "No matching JSON fields",
                                Some("Try a different key or value query."),
                                p,
                            ) {
                                clear_filter_clicked = true;
                            }
                        });
                    });
                return;
            }

            let tree = &json.tree;
            let char_w = mono_char_width(ui, &mono_font);
            let gutter = GutterMetrics::new(tree.total_lines(), &mono_font, char_w);
            let content_min_w = gutter.gutter_w + (json.max_row_chars as f32) * char_w + 24.0;
            let total_rows = json.visible_rows.len();
            let visible_rows = &json.visible_rows;
            let wrapped_heights = &mut json.wrapped_heights;

            if word_wrap {
                let font_bits = mono_font.size.to_bits();
                show_response_viewport(ui, wrapped_scroll_id, false, |ui, viewport, origin_y| {
                    let row_width = ui.available_width().max(80.0);
                    let width_px = row_width.round() as u32;
                    let render_ctx = JsonRowRenderCtx {
                        tree,
                        p,
                        colors: &colors,
                        mono_font: &mono_font,
                        gutter: &gutter,
                        row_width,
                        word_wrap: true,
                        cached_as: cached_as.as_deref(),
                    };
                    let prefix_y = WrappedHeightCache::ensure(
                        wrapped_heights,
                        ui,
                        total_rows,
                        width_px,
                        font_bits,
                        |mode| match mode {
                            HeightMeasure::FastEstimate => estimate_wrapped_prefix_y(
                                tree,
                                visible_rows,
                                gutter.gutter_w,
                                row_width,
                                char_w,
                            ),
                            HeightMeasure::Exact => {
                                compute_wrapped_prefix_y(ui, visible_rows, &render_ctx, char_w)
                            }
                        },
                    );
                    VirtualizedList::new(viewport, origin_y, row_width).show_variable(
                        ui,
                        prefix_y,
                        |ui, row_idx, _, visible| {
                            if let Some(row) = visible_rows.get(row_idx)
                                && let Some(row_action) = show_json_row(
                                    ui,
                                    row_idx,
                                    visible,
                                    row,
                                    &render_ctx,
                                    &mut json_selection,
                                    &mut any_row_pressed,
                                )
                            {
                                action = Some(row_action);
                            }
                        },
                    );
                });
            } else {
                show_response_viewport(ui, content_scroll_id, true, |ui, viewport, origin_y| {
                    let row_width = ui.available_width().max(content_min_w);
                    let render_ctx = JsonRowRenderCtx {
                        tree,
                        p,
                        colors: &colors,
                        mono_font: &mono_font,
                        gutter: &gutter,
                        row_width,
                        word_wrap: false,
                        cached_as: cached_as.as_deref(),
                    };
                    VirtualizedList::new(viewport, origin_y, row_width).show_fixed(
                        ui,
                        total_rows,
                        JSON_ROW_HEIGHT,
                        |ui, row_idx, visible| {
                            if let Some(row) = visible_rows.get(row_idx)
                                && let Some(row_action) = show_json_row(
                                    ui,
                                    row_idx,
                                    visible,
                                    row,
                                    &render_ctx,
                                    &mut json_selection,
                                    &mut any_row_pressed,
                                )
                            {
                                action = Some(row_action);
                            }
                        },
                    );
                });
            }
        });

        if any_row_pressed {
            ui.ctx().memory_mut(|m| {
                if let Some(focused) = m.focused() {
                    m.surrender_focus(focused);
                }
            });
        }
        if ui.input(|i| i.pointer.any_released()) {
            json_selection.is_dragging = false;
        }
        if ui.input(|i| i.pointer.primary_pressed() && !i.modifiers.shift) && !any_row_pressed {
            json_selection.clear();
        }
        if !ui.ctx().egui_wants_keyboard_input() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            json_selection.clear();
        }

        let copy_shortcut = !ui.ctx().egui_wants_keyboard_input()
            && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)));
        let mut copy_text: Option<String> = None;
        if (copy_shortcut || matches!(action, Some(JsonRowAction::CopySelection)))
            && let Some((start, end)) = json_selection.range()
        {
            let text = extract_selected_text(&json.tree, &json.visible_rows, start, end);
            if !text.is_empty() {
                copy_text = Some(text);
            }
        }
        json.selection = json_selection;

        if let Some(action) = action {
            match action {
                JsonRowAction::Toggle(id) => {
                    if !json.collapsed.remove(&id) {
                        json.collapsed.insert(id);
                    }
                    json.rows_dirty = true;
                }
                JsonRowAction::CollapseChildren(id) => {
                    json.collapsed.remove(&id);
                    for desc in json.tree.foldable_descendants(id) {
                        json.collapsed.insert(desc);
                    }
                    json.rows_dirty = true;
                }
                JsonRowAction::ExpandSubtree(id) => {
                    json.collapsed.remove(&id);
                    for desc in json.tree.foldable_descendants(id) {
                        json.collapsed.remove(&desc);
                    }
                    json.rows_dirty = true;
                }
                JsonRowAction::CollapseAll => {
                    for id in json.tree.collapse_all_targets() {
                        json.collapsed.insert(id);
                    }
                    json.rows_dirty = true;
                }
                JsonRowAction::ExpandAll => {
                    json.collapsed.clear();
                    json.rows_dirty = true;
                }
                JsonRowAction::CopyText(text) => {
                    copy_text = Some(text);
                }
                JsonRowAction::CopySelection => {}
            }
        }

        if let Some(text) = copy_text {
            self.copy_to_clipboard(ui.ctx(), text, now);
        }

        if clear_filter_clicked {
            self.clear_body_filter();
        }
    }
}

fn estimate_wrapped_prefix_y(
    tree: &JsonTree,
    rows: &[JsonRow],
    gutter_w: f32,
    row_width: f32,
    char_w: f32,
) -> Vec<f32> {
    let mut prefix = Vec::with_capacity(rows.len() + 1);
    prefix.push(0.0);
    let mut y = 0.0_f32;
    for row in rows {
        let max_text_w = (row_width - gutter_w - (row.depth as f32) * JSON_INDENT - 6.0).max(40.0);
        let row_h = match row.kind {
            JsonRowKind::ContainerClose => JSON_ROW_HEIGHT,
            _ => {
                let est_chars = tree.row_fast_ascii_len(row).unwrap_or(64);
                let est_px = (est_chars as f32) * char_w;
                if est_px + 24.0 <= max_text_w {
                    JSON_ROW_HEIGHT
                } else {
                    let wrapped = (est_px / max_text_w).ceil().max(1.0);
                    (wrapped * (JSON_ROW_HEIGHT - 2.0) + 4.0).max(JSON_ROW_HEIGHT)
                }
            }
        };
        y += row_h;
        prefix.push(y);
    }
    prefix
}

fn build_row_job(
    node: &JsonNode,
    kind: JsonRowKind,
    font: &FontId,
    colors: &highlight::JsonColors,
    wrap_width: f32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    if wrap_width.is_finite() {
        job.wrap = TextWrapping::wrap_at_width(wrap_width);
    }
    match kind {
        JsonRowKind::ContainerOpen { .. } => {
            append_key_prefix(&mut job, node, font, colors);
            let open_ch = if node.is_object() { "{" } else { "[" };
            job.append(open_ch, 0.0, TextFormat::simple(font.clone(), colors.plain));
        }
        JsonRowKind::ContainerClose => {
            let close_str = close_token(node.is_object(), node.has_trailing_comma);
            job.append(
                close_str,
                0.0,
                TextFormat::simple(font.clone(), colors.plain),
            );
        }
        JsonRowKind::Leaf => {
            append_key_prefix(&mut job, node, font, colors);
            if let Some(val_str) = node.scalar_display() {
                let val_color = match &node.kind {
                    JsonNodeKind::String(_) => colors.string,
                    JsonNodeKind::Number(_) => colors.number,
                    JsonNodeKind::Bool(_) | JsonNodeKind::Null => colors.keyword,
                    JsonNodeKind::Object { .. } | JsonNodeKind::Array { .. } => colors.plain,
                };
                job.append(val_str, 0.0, TextFormat::simple(font.clone(), val_color));
            }
            if node.has_trailing_comma {
                job.append(",", 0.0, TextFormat::simple(font.clone(), colors.plain));
            }
        }
    }
    job
}

pub(super) fn close_token(is_object: bool, has_trailing_comma: bool) -> &'static str {
    match (is_object, has_trailing_comma) {
        (true, true) => "},",
        (true, false) => "}",
        (false, true) => "],",
        (false, false) => "]",
    }
}

fn compute_wrapped_prefix_y(
    ui: &egui::Ui,
    rows: &[JsonRow],
    ctx: &JsonRowRenderCtx<'_>,
    char_w: f32,
) -> Vec<f32> {
    let mut prefix = Vec::with_capacity(rows.len() + 1);
    prefix.push(0.0);
    let mut y = 0.0_f32;
    let badge_font = FontId::proportional(10.5);

    for row in rows {
        let max_text_w =
            (ctx.row_width - ctx.gutter.gutter_w - (row.depth as f32) * JSON_INDENT - 6.0)
                .max(40.0);
        let row_h = match ctx.tree.node(row.node_id) {
            None => JSON_ROW_HEIGHT,
            Some(_) if matches!(row.kind, JsonRowKind::ContainerClose) => JSON_ROW_HEIGHT,
            Some(node) => {
                if let Some(ascii_len) = ctx.tree.row_fast_ascii_len(row)
                    && (ascii_len as f32) * char_w + 24.0 <= max_text_w
                {
                    JSON_ROW_HEIGHT
                } else if matches!(row.kind, JsonRowKind::ContainerOpen { collapsed: true }) {
                    let prefix_job =
                        build_row_job(node, row.kind, ctx.mono_font, ctx.colors, max_text_w);
                    let prefix_galley = ui.ctx().fonts_mut(|f| f.layout_job(prefix_job));
                    let summary_text =
                        format!("… {}", node.collapsed_summary().unwrap_or_default());
                    let badge_size = ui.ctx().fonts_mut(|f| {
                        f.layout_no_wrap(summary_text, badge_font.clone(), ctx.colors.plain)
                            .size()
                    }) + Vec2::new(10.0, 3.0);
                    let close_w = char_w * 2.0;
                    let fits_inline = prefix_galley.rows.len() <= 1
                        && prefix_galley.size().x + 5.0 + badge_size.x + 5.0 + close_w
                            <= max_text_w;
                    if fits_inline {
                        JSON_ROW_HEIGHT
                    } else {
                        (prefix_galley.size().y + 2.0 + badge_size.y + 4.0).max(JSON_ROW_HEIGHT)
                    }
                } else {
                    let job = build_row_job(node, row.kind, ctx.mono_font, ctx.colors, max_text_w);
                    let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
                    (galley.size().y + 4.0).max(JSON_ROW_HEIGHT)
                }
            }
        };
        y += row_h;
        prefix.push(y);
    }
    prefix
}

struct RowTextLayout {
    prefix_pos: egui::Pos2,
    close_pos: egui::Pos2,
    simple_pos: egui::Pos2,
    char_len: usize,
}

impl RowTextLayout {
    fn compute(pre_laid: &PreLaidRow, rect: egui::Rect, text_x: f32, first_cy: f32) -> Self {
        match pre_laid {
            PreLaidRow::Simple { galley } => {
                let text_y = if galley.rows.len() <= 1 {
                    first_cy - galley.size().y / 2.0
                } else {
                    rect.top() + 2.0
                };
                Self {
                    prefix_pos: egui::Pos2::ZERO,
                    close_pos: egui::Pos2::ZERO,
                    simple_pos: egui::pos2(text_x, text_y),
                    char_len: galley.text().chars().count(),
                }
            }
            PreLaidRow::Collapsed {
                prefix_galley,
                badge_size,
                close_galley,
                stacked,
                ..
            } => {
                let (prefix_pos, close_pos) = if *stacked {
                    let prefix_y = rect.top() + 2.0;
                    let second_y = prefix_y + prefix_galley.size().y + 2.0;
                    (
                        egui::pos2(text_x, prefix_y),
                        egui::pos2(
                            text_x + badge_size.x + 5.0,
                            second_y + badge_size.y / 2.0 - close_galley.size().y / 2.0,
                        ),
                    )
                } else {
                    let badge_x = text_x + prefix_galley.size().x + 5.0;
                    (
                        egui::pos2(text_x, first_cy - prefix_galley.size().y / 2.0),
                        egui::pos2(
                            badge_x + badge_size.x + 5.0,
                            first_cy - close_galley.size().y / 2.0,
                        ),
                    )
                };
                let char_len =
                    prefix_galley.text().chars().count() + 1 + close_galley.text().chars().count();
                Self {
                    prefix_pos,
                    close_pos,
                    simple_pos: egui::Pos2::ZERO,
                    char_len,
                }
            }
        }
    }

    fn ccursor_at(&self, pre_laid: &PreLaidRow, pos: egui::Pos2) -> usize {
        match pre_laid {
            PreLaidRow::Simple { galley } => {
                usize::from(galley.cursor_from_pos(pos - self.simple_pos).index)
            }
            PreLaidRow::Collapsed {
                prefix_galley,
                close_galley,
                stacked,
                ..
            } => {
                let prefix_len = prefix_galley.text().chars().count();
                let on_prefix = if *stacked {
                    pos.y <= self.prefix_pos.y + prefix_galley.size().y + 2.0
                } else {
                    pos.x < self.close_pos.x
                };
                if on_prefix {
                    usize::from(prefix_galley.cursor_from_pos(pos - self.prefix_pos).index)
                } else {
                    prefix_len
                        + 1
                        + usize::from(close_galley.cursor_from_pos(pos - self.close_pos).index)
                }
            }
        }
    }

    fn selection_range(&self, selection: &JsonSelection, row_idx: usize) -> Option<(usize, usize)> {
        let (start, end) = selection.range()?;
        if row_idx < start.row_idx || row_idx > end.row_idx {
            return None;
        }
        let min_c = if row_idx == start.row_idx {
            start.ccursor.min(self.char_len)
        } else {
            0
        };
        let max_c = if row_idx == end.row_idx {
            end.ccursor.min(self.char_len)
        } else {
            self.char_len
        };
        (min_c < max_c).then_some((min_c, max_c))
    }
}

fn layout_json_row(
    ui: &egui::Ui,
    node: &JsonNode,
    kind: JsonRowKind,
    ctx: &JsonRowRenderCtx<'_>,
    max_text_w: f32,
) -> (PreLaidRow, f32) {
    match kind {
        JsonRowKind::ContainerOpen { collapsed: true } => {
            let badge_font = FontId::proportional(10.5);
            let prefix_job = build_row_job(node, kind, ctx.mono_font, ctx.colors, max_text_w);
            let prefix_galley = ui.ctx().fonts_mut(|f| f.layout_job(prefix_job));
            let summary_text = format!("… {}", node.collapsed_summary().unwrap_or_default());
            let badge_galley = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(summary_text, badge_font, egui::Color32::PLACEHOLDER)
            });
            let badge_size = badge_galley.size() + Vec2::new(10.0, 3.0);
            let close_str = close_token(node.is_object(), node.has_trailing_comma);
            let close_galley = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(
                    close_str.to_owned(),
                    ctx.mono_font.clone(),
                    ctx.colors.plain,
                )
            });
            let stacked = ctx.word_wrap
                && (prefix_galley.rows.len() > 1
                    || prefix_galley.size().x + 5.0 + badge_size.x + 5.0 + close_galley.size().x
                        > max_text_w);
            let row_h = if stacked {
                (prefix_galley.size().y + 2.0 + badge_size.y + 4.0).max(JSON_ROW_HEIGHT)
            } else {
                JSON_ROW_HEIGHT
            };
            (
                PreLaidRow::Collapsed {
                    prefix_galley,
                    badge_galley,
                    badge_size,
                    close_galley,
                    stacked,
                },
                row_h,
            )
        }
        _ => {
            let job = build_row_job(node, kind, ctx.mono_font, ctx.colors, max_text_w);
            let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
            let row_h = if ctx.word_wrap {
                (galley.size().y + 4.0).max(JSON_ROW_HEIGHT)
            } else {
                JSON_ROW_HEIGHT
            };
            (PreLaidRow::Simple { galley }, row_h)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn update_row_selection(
    ui: &egui::Ui,
    response: &egui::Response,
    row_idx: usize,
    visible: &std::ops::Range<usize>,
    rect: egui::Rect,
    pointer_pos: Option<egui::Pos2>,
    pre_laid: &PreLaidRow,
    layout: &RowTextLayout,
    selection: &mut JsonSelection,
    any_row_pressed: &mut bool,
) {
    let is_first_visible = row_idx == visible.start;
    let is_last_visible = row_idx + 1 == visible.end;
    let primary_pressed = ui.input(|i| i.pointer.primary_pressed());
    let primary_down = ui.input(|i| i.pointer.primary_down());
    let shift_down = ui.input(|i| i.modifiers.shift);

    if response.triple_clicked() {
        *any_row_pressed = true;
        selection.anchor = Some(JsonCursor {
            row_idx,
            ccursor: 0,
        });
        selection.head = Some(JsonCursor {
            row_idx,
            ccursor: layout.char_len,
        });
        selection.is_dragging = false;
    } else if response.double_clicked() {
        *any_row_pressed = true;
        if let Some(pos) = pointer_pos {
            let ccursor = layout.ccursor_at(pre_laid, pos);
            let row_text = row_copy_text(pre_laid);
            let (ws, we) = word_range_at(&row_text, ccursor);
            selection.anchor = Some(JsonCursor {
                row_idx,
                ccursor: ws,
            });
            selection.head = Some(JsonCursor {
                row_idx,
                ccursor: we,
            });
            selection.is_dragging = false;
        }
    } else if response.contains_pointer() && primary_pressed {
        *any_row_pressed = true;
        if let Some(pos) = pointer_pos {
            let cursor = JsonCursor {
                row_idx,
                ccursor: layout.ccursor_at(pre_laid, pos),
            };
            if shift_down && selection.anchor.is_some() {
                selection.head = Some(cursor);
            } else {
                selection.anchor = Some(cursor);
                selection.head = Some(cursor);
            }
            selection.is_dragging = true;
        }
    } else if selection.is_dragging
        && primary_down
        && let Some(pos) = pointer_pos
    {
        if pos.y >= rect.top() && pos.y <= rect.bottom() {
            selection.head = Some(JsonCursor {
                row_idx,
                ccursor: layout.ccursor_at(pre_laid, pos),
            });
        } else if is_first_visible && pos.y < rect.top() {
            selection.head = Some(JsonCursor {
                row_idx,
                ccursor: 0,
            });
        } else if is_last_visible && pos.y > rect.bottom() {
            selection.head = Some(JsonCursor {
                row_idx,
                ccursor: layout.char_len,
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_json_row(
    ui: &egui::Ui,
    row: &JsonRow,
    rect: egui::Rect,
    first_cy: f32,
    content_x: f32,
    text_x: f32,
    hovered: bool,
    is_container_open: bool,
    response: &egui::Response,
    pre_laid: PreLaidRow,
    layout: &RowTextLayout,
    row_sel: Option<(usize, usize)>,
    ctx: &JsonRowRenderCtx<'_>,
) {
    let p = ctx.p;
    let painter = ui.painter();

    if row.matched {
        painter.rect_filled(
            rect,
            CornerRadius::same(4),
            p.tint(p.accent, if p.dark { 30 } else { 20 }),
        );
        let bar = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 1.0, rect.top() + 3.0),
            egui::pos2(rect.left() + 3.5, rect.bottom() - 3.0),
        );
        painter.rect_filled(bar, CornerRadius::same(2), p.accent);
    } else if hovered {
        painter.rect_filled(rect, CornerRadius::same(4), p.hover_bg());
    }
    if is_container_open {
        theme::paint_focus_ring(painter, rect, CornerRadius::same(4), response, p);
    }

    let fold_collapsed = match row.kind {
        JsonRowKind::ContainerOpen { collapsed } => Some(collapsed),
        _ => None,
    };
    ctx.gutter.paint(
        ui,
        GutterRow {
            left: rect.left(),
            center_y: first_cy,
            line_number: row.line_number,
            fold_collapsed,
            hovered,
        },
        p,
    );

    if row.depth > 0 {
        let guide_color = p.tint(p.border, if p.dark { 140 } else { 165 });
        let y_range = rect.top()..=rect.bottom();
        for level in 0..row.depth {
            let gx = content_x + (level as f32) * JSON_INDENT + 4.0;
            painter.vline(gx, y_range.clone(), Stroke::new(1.0, guide_color));
        }
    }

    match pre_laid {
        PreLaidRow::Collapsed {
            mut prefix_galley,
            badge_galley,
            badge_size,
            mut close_galley,
            stacked,
        } => {
            let badge_fg = if hovered { p.accent } else { p.weak };
            let badge_bg = if hovered {
                p.pill_bg(p.accent)
            } else {
                p.surface_hover()
            };

            if let Some((min_c, max_c)) = row_sel {
                let prefix_len = prefix_galley.text().chars().count();
                let close_offset = prefix_len + 1;
                if min_c < prefix_len {
                    paint_galley_selection(
                        &mut prefix_galley,
                        ui.visuals(),
                        min_c,
                        max_c.min(prefix_len),
                    );
                }
                if max_c > close_offset {
                    let close_len = close_galley.text().chars().count();
                    paint_galley_selection(
                        &mut close_galley,
                        ui.visuals(),
                        min_c.saturating_sub(close_offset).min(close_len),
                        (max_c - close_offset).min(close_len),
                    );
                }
            }

            let badge_pos = if stacked {
                let second_y = layout.prefix_pos.y + prefix_galley.size().y + 2.0;
                egui::pos2(text_x, second_y)
            } else {
                egui::pos2(
                    text_x + prefix_galley.size().x + 5.0,
                    first_cy - badge_size.y / 2.0,
                )
            };
            painter.galley(layout.prefix_pos, prefix_galley, ctx.colors.plain);
            let badge_rect = egui::Rect::from_min_size(badge_pos, badge_size);
            painter.rect_filled(badge_rect, CornerRadius::same(4), badge_bg);
            painter.galley(
                badge_rect.left_top()
                    + Vec2::new(5.0, (badge_size.y - badge_galley.size().y) / 2.0),
                badge_galley,
                badge_fg,
            );
            painter.galley(layout.close_pos, close_galley, ctx.colors.plain);
        }
        PreLaidRow::Simple { mut galley } => {
            if let Some((min_c, max_c)) = row_sel {
                paint_galley_selection(&mut galley, ui.visuals(), min_c, max_c);
            }
            painter.galley(layout.simple_pos, galley, ctx.colors.plain);
        }
    }
}

fn show_json_row_context_menu(
    ui: &mut egui::Ui,
    row: &JsonRow,
    node: &JsonNode,
    ctx: &JsonRowRenderCtx<'_>,
    has_selection: bool,
) -> Option<JsonRowAction> {
    let mut action = None;
    if has_selection {
        if ui.button("Copy selection").clicked() {
            action = Some(JsonRowAction::CopySelection);
            ui.close();
        }
        ui.separator();
    }
    if ui.button("Copy value").clicked() {
        action = Some(JsonRowAction::CopyText(ctx.tree.copy_value(row.node_id)));
        ui.close();
    }
    if let Some(key) = &node.key
        && ui.button("Copy key").clicked()
    {
        action = Some(JsonRowAction::CopyText(key.clone()));
        ui.close();
    }
    let path = ctx.tree.json_path(row.node_id);
    if ui.button("Copy path").clicked() {
        action = Some(JsonRowAction::CopyText(path.clone()));
        ui.close();
    }
    if let Some(req_id) = ctx.cached_as
        && ui.button("Copy response ref").clicked()
    {
        let expr =
            posterman_core::response_ref::ResponseRef::format_body_placeholder(req_id, &path);
        action = Some(JsonRowAction::CopyText(expr));
        ui.close();
    }
    if ui.button("Copy as expect(...)").clicked() {
        action = Some(JsonRowAction::CopyText(
            ctx.tree.format_js_expect(row.node_id),
        ));
        ui.close();
    }
    if ui.button("Copy as vars.set(...)").clicked() {
        action = Some(JsonRowAction::CopyText(
            ctx.tree.format_js_vars_set(row.node_id),
        ));
        ui.close();
    }

    if let JsonRowKind::ContainerOpen { collapsed } = row.kind {
        ui.separator();
        let toggle_label = if collapsed { "Expand" } else { "Collapse" };
        if ui.button(toggle_label).clicked() {
            action = Some(JsonRowAction::Toggle(row.node_id));
            ui.close();
        }
        if !ctx.tree.foldable_descendants(row.node_id).is_empty() {
            if ui.button("Collapse children").clicked() {
                action = Some(JsonRowAction::CollapseChildren(row.node_id));
                ui.close();
            }
            if ui.button("Expand subtree").clicked() {
                action = Some(JsonRowAction::ExpandSubtree(row.node_id));
                ui.close();
            }
        }
    }

    if ctx.tree.has_foldable_nodes() {
        ui.separator();
        if ui.button("Expand all").clicked() {
            action = Some(JsonRowAction::ExpandAll);
            ui.close();
        }
        if ui.button("Collapse all").clicked() {
            action = Some(JsonRowAction::CollapseAll);
            ui.close();
        }
    }
    action
}

fn show_json_row(
    ui: &mut egui::Ui,
    row_idx: usize,
    visible: std::ops::Range<usize>,
    row: &JsonRow,
    ctx: &JsonRowRenderCtx<'_>,
    selection: &mut JsonSelection,
    any_row_pressed: &mut bool,
) -> Option<JsonRowAction> {
    let node = ctx.tree.node(row.node_id)?;
    let is_container_open = matches!(row.kind, JsonRowKind::ContainerOpen { .. });
    let gutter_w = ctx.gutter.gutter_w;
    let max_text_w = if ctx.word_wrap {
        (ctx.row_width - gutter_w - (row.depth as f32) * JSON_INDENT - 6.0).max(40.0)
    } else {
        f32::INFINITY
    };

    let (pre_laid, row_h) = layout_json_row(ui, node, row.kind, ctx, max_text_w);
    let sense = if ui.input(|i| !i.has_touch_screen()) {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ctx.row_width, row_h), sense);
    let hovered = response.hovered();
    let first_cy = rect.top() + JSON_ROW_HEIGHT / 2.0;
    let content_x = rect.left() + gutter_w;
    let text_x = content_x + (row.depth as f32) * JSON_INDENT;

    let pointer_pos = ui.ctx().pointer_interact_pos();
    let over_text = pointer_pos.is_some_and(|pos| pos.x >= text_x);
    if selection.is_dragging || (hovered && over_text) {
        ui.set_cursor_icon(CursorIcon::Text);
    } else if !is_container_open && hovered {
        ui.set_cursor_icon(CursorIcon::Default);
    }

    let layout = RowTextLayout::compute(&pre_laid, rect, text_x, first_cy);
    update_row_selection(
        ui,
        &response,
        row_idx,
        &visible,
        rect,
        pointer_pos,
        &pre_laid,
        &layout,
        selection,
        any_row_pressed,
    );

    let row_sel = layout.selection_range(selection, row_idx);
    paint_json_row(
        ui,
        row,
        rect,
        first_cy,
        content_x,
        text_x,
        hovered,
        is_container_open,
        &response,
        pre_laid,
        &layout,
        row_sel,
        ctx,
    );

    response.widget_info(|| {
        let row_label = ctx.tree.row_display_text(row);
        egui::WidgetInfo::labeled(
            if is_container_open {
                egui::Role::Button
            } else {
                egui::Role::Label
            },
            ui.is_enabled(),
            &row_label,
        )
    });

    let shift_down = ui.input(|i| i.modifiers.shift);
    let mut action = if is_container_open
        && response.clicked()
        && !response.double_clicked()
        && !response.triple_clicked()
        && !shift_down
        && !selection.has_selection()
    {
        Some(JsonRowAction::Toggle(row.node_id))
    } else {
        None
    };

    let has_selection = selection.has_selection();
    response.context_menu(|ui| {
        if let Some(menu_action) = show_json_row_context_menu(ui, row, node, ctx, has_selection) {
            action = Some(menu_action);
        }
    });

    action
}

fn append_key_prefix(
    job: &mut LayoutJob,
    node: &JsonNode,
    font: &FontId,
    colors: &highlight::JsonColors,
) {
    if let Some(quoted) = node.quoted_key() {
        job.append(quoted, 0.0, TextFormat::simple(font.clone(), colors.key));
        job.append(": ", 0.0, TextFormat::simple(font.clone(), colors.plain));
    }
}

fn row_copy_text(pre_laid: &PreLaidRow) -> String {
    match pre_laid {
        PreLaidRow::Simple { galley } => galley.text().to_owned(),
        PreLaidRow::Collapsed {
            prefix_galley,
            close_galley,
            ..
        } => format!("{} {}", prefix_galley.text(), close_galley.text()),
    }
}
