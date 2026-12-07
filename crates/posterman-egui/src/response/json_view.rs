use super::{ResponseView, WrappedHeightCache};
use crate::{
    highlight, icons,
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
const CHEVRON_SLOT: f32 = 16.0;

enum JsonRowAction {
    Toggle(usize),
    CollapseChildren(usize),
    ExpandSubtree(usize),
    CollapseAll,
    ExpandAll,
    CopyText(String),
    CopySelection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct JsonCursor {
    pub row_idx: usize,
    pub ccursor: usize,
}

#[derive(Default)]
pub(crate) struct JsonSelection {
    pub anchor: Option<JsonCursor>,
    pub head: Option<JsonCursor>,
    pub is_dragging: bool,
}

impl JsonSelection {
    pub fn clear(&mut self) {
        self.anchor = None;
        self.head = None;
        self.is_dragging = false;
    }

    pub fn has_selection(&self) -> bool {
        matches!((self.anchor, self.head), (Some(a), Some(b)) if a != b)
    }

    pub fn range(&self) -> Option<(JsonCursor, JsonCursor)> {
        let (Some(a), Some(b)) = (self.anchor, self.head) else {
            return None;
        };
        if a == b {
            None
        } else if a <= b {
            Some((a, b))
        } else {
            Some((b, a))
        }
    }
}

struct JsonRowRenderCtx<'a> {
    tree: &'a JsonTree,
    p: &'a Palette,
    colors: &'a highlight::JsonColors,
    mono_font: &'a FontId,
    line_num_font: &'a FontId,
    line_num_w: f32,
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

        let mut action: Option<JsonRowAction> = None;
        let mut clear_filter_clicked = false;
        let mut any_row_pressed = false;
        let mut json_selection = std::mem::take(&mut self.json_selection);
        let cached_as = self.state.cached_as.clone();
        let colors = highlight::json_colors(p.dark);
        let mono_font = egui::TextStyle::Monospace.resolve(ui.style());
        let line_num_font = FontId::monospace((mono_font.size - 1.5).max(10.5));
        let empty_scroll_id = self.scoped_id("response_content_empty_filter");
        let wrapped_scroll_id = self.scoped_id("response_content_wrapped");
        let content_scroll_id = self.scoped_id("response_content");

        theme::response_card_frame(p).show(ui, |ui| {
            if self.visible_rows.is_empty() {
                egui::ScrollArea::vertical()
                    .id_salt(empty_scroll_id)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        theme::response_content_frame().show(ui, |ui| {
                            if theme::empty_state(
                                ui,
                                Some(icons::SEARCH),
                                "No matching JSON fields",
                                Some("Try a different key or value query."),
                                Some("Clear filter"),
                                p,
                            ) {
                                clear_filter_clicked = true;
                            }
                        });
                    });
                return;
            }

            let Some(tree) = &self.json_tree else {
                return;
            };

            let digits = tree.total_lines().to_string().len().max(2);
            let char_w = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap("0".to_owned(), mono_font.clone(), p.text)
                    .size()
                    .x
                    .max(7.0)
            });
            let line_num_w = (digits as f32 * char_w).max(20.0);
            let gutter_w = 4.0 + line_num_w + 6.0 + CHEVRON_SLOT + 4.0;
            let content_min_w = gutter_w + (self.max_row_chars as f32) * char_w + 24.0;
            let total_rows = self.visible_rows.len();

            if self.word_wrap {
                let font_bits = mono_font.size.to_bits();
                egui::ScrollArea::vertical()
                    .id_salt(wrapped_scroll_id)
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport| {
                        theme::response_content_frame().show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let row_width = ui.available_width().max(80.0);
                            let width_px = row_width.round() as u32;
                            let dragging = ui.ctx().input(|i| i.pointer.any_down());
                            let fast_drag = dragging && total_rows > 256;
                            let needs_rebuild = self.wrapped_heights.as_ref().is_none_or(|cache| {
                                cache.width_px != width_px
                                    || cache.font_bits != font_bits
                                    || cache.prefix_y.len() != total_rows + 1
                                    || (!fast_drag && !cache.exact)
                            });
                            if needs_rebuild {
                                let (prefix_y, exact) = if fast_drag {
                                    (
                                        estimate_wrapped_prefix_y(
                                            tree,
                                            &self.visible_rows,
                                            gutter_w,
                                            row_width,
                                            char_w,
                                        ),
                                        false,
                                    )
                                } else {
                                    (
                                        compute_wrapped_prefix_y(
                                            ui,
                                            tree,
                                            &self.visible_rows,
                                            &colors,
                                            &mono_font,
                                            gutter_w,
                                            row_width,
                                            char_w,
                                        ),
                                        true,
                                    )
                                };
                                self.wrapped_heights = Some(WrappedHeightCache {
                                    width_px,
                                    font_bits,
                                    exact,
                                    prefix_y,
                                });
                            }
                            let prefix_y = &self.wrapped_heights.as_ref().unwrap().prefix_y;
                            let total_h = *prefix_y.last().unwrap_or(&0.0);

                            let top_pad = 8.0_f32;
                            let view_top = (viewport.min.y - top_pad).max(0.0);
                            let view_bottom = (viewport.max.y - top_pad).max(view_top);
                            let first_row = prefix_y
                                .partition_point(|&y| y <= view_top)
                                .saturating_sub(1)
                                .min(total_rows);
                            let last_row = (prefix_y.partition_point(|&y| y < view_bottom) + 1)
                                .max((first_row + 1).min(total_rows))
                                .min(total_rows);

                            let top_space = prefix_y[first_row];
                            if top_space > 0.0 {
                                ui.allocate_exact_size(
                                    Vec2::new(row_width, top_space),
                                    Sense::hover(),
                                );
                            }

                            let render_ctx = JsonRowRenderCtx {
                                tree,
                                p,
                                colors: &colors,
                                mono_font: &mono_font,
                                line_num_font: &line_num_font,
                                line_num_w,
                                row_width,
                                word_wrap: true,
                                cached_as: cached_as.as_deref(),
                            };

                            for (offset, row) in
                                self.visible_rows[first_row..last_row].iter().enumerate()
                            {
                                let row_idx = first_row + offset;
                                if let Some(row_action) = show_json_row(
                                    ui,
                                    row_idx,
                                    row_idx == first_row,
                                    row_idx + 1 == last_row,
                                    row,
                                    &render_ctx,
                                    &mut json_selection,
                                    &mut any_row_pressed,
                                ) {
                                    action = Some(row_action);
                                }
                            }

                            let bottom_space = (total_h - prefix_y[last_row]).max(0.0);
                            if bottom_space > 0.0 {
                                ui.allocate_exact_size(
                                    Vec2::new(row_width, bottom_space),
                                    Sense::hover(),
                                );
                            }
                        });
                    });
            } else {
                egui::ScrollArea::both()
                    .id_salt(content_scroll_id)
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport| {
                        theme::response_content_frame().show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let row_width = ui.available_width().max(content_min_w);

                            let top_pad = 8.0_f32;
                            let first_row = (((viewport.min.y - top_pad) / JSON_ROW_HEIGHT)
                                .floor()
                                .max(0.0) as usize)
                                .min(total_rows);
                            let last_row = ((((viewport.max.y - top_pad) / JSON_ROW_HEIGHT)
                                .ceil()
                                .max(0.0) as usize)
                                + 1)
                            .max((first_row + 1).min(total_rows))
                            .min(total_rows);

                            if first_row > 0 {
                                ui.allocate_exact_size(
                                    Vec2::new(row_width, first_row as f32 * JSON_ROW_HEIGHT),
                                    Sense::hover(),
                                );
                            }

                            let render_ctx = JsonRowRenderCtx {
                                tree,
                                p,
                                colors: &colors,
                                mono_font: &mono_font,
                                line_num_font: &line_num_font,
                                line_num_w,
                                row_width,
                                word_wrap: false,
                                cached_as: cached_as.as_deref(),
                            };

                            for (offset, row) in
                                self.visible_rows[first_row..last_row].iter().enumerate()
                            {
                                let row_idx = first_row + offset;
                                if let Some(row_action) = show_json_row(
                                    ui,
                                    row_idx,
                                    row_idx == first_row,
                                    row_idx + 1 == last_row,
                                    row,
                                    &render_ctx,
                                    &mut json_selection,
                                    &mut any_row_pressed,
                                ) {
                                    action = Some(row_action);
                                }
                            }

                            if last_row < total_rows {
                                ui.allocate_exact_size(
                                    Vec2::new(
                                        row_width,
                                        (total_rows - last_row) as f32 * JSON_ROW_HEIGHT,
                                    ),
                                    Sense::hover(),
                                );
                            }
                        });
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
        if (copy_shortcut || matches!(action, Some(JsonRowAction::CopySelection)))
            && let Some((start, end)) = json_selection.range()
            && let Some(tree) = &self.json_tree
        {
            let text = extract_selected_text(tree, &self.visible_rows, start, end);
            if !text.is_empty() {
                self.copy_to_clipboard(ui.ctx(), text, now);
            }
        }
        self.json_selection = json_selection;

        if clear_filter_clicked {
            self.body_filter_query.clear();
            self.focus_filter = true;
            self.rows_dirty = true;
        }

        if let Some(action) = action {
            match action {
                JsonRowAction::Toggle(id) => {
                    if !self.collapsed.remove(&id) {
                        self.collapsed.insert(id);
                    }
                    self.rows_dirty = true;
                }
                JsonRowAction::CollapseChildren(id) => {
                    if let Some(tree) = &self.json_tree {
                        self.collapsed.remove(&id);
                        for desc in tree.foldable_descendants(id) {
                            self.collapsed.insert(desc);
                        }
                        self.rows_dirty = true;
                    }
                }
                JsonRowAction::ExpandSubtree(id) => {
                    if let Some(tree) = &self.json_tree {
                        self.collapsed.remove(&id);
                        for desc in tree.foldable_descendants(id) {
                            self.collapsed.remove(&desc);
                        }
                        self.rows_dirty = true;
                    }
                }
                JsonRowAction::CollapseAll => {
                    if let Some(tree) = &self.json_tree {
                        for id in tree.collapse_all_targets() {
                            self.collapsed.insert(id);
                        }
                        self.rows_dirty = true;
                    }
                }
                JsonRowAction::ExpandAll => {
                    self.collapsed.clear();
                    self.rows_dirty = true;
                }
                JsonRowAction::CopyText(text) => {
                    self.copy_to_clipboard(ui.ctx(), text, now);
                }
                JsonRowAction::CopySelection => {}
            }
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

fn close_token(is_object: bool, has_trailing_comma: bool) -> &'static str {
    match (is_object, has_trailing_comma) {
        (true, true) => "},",
        (true, false) => "}",
        (false, true) => "],",
        (false, false) => "]",
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_wrapped_prefix_y(
    ui: &egui::Ui,
    tree: &JsonTree,
    rows: &[JsonRow],
    colors: &highlight::JsonColors,
    mono_font: &FontId,
    gutter_w: f32,
    row_width: f32,
    char_w: f32,
) -> Vec<f32> {
    let mut prefix = Vec::with_capacity(rows.len() + 1);
    prefix.push(0.0);
    let mut y = 0.0_f32;
    let badge_font = FontId::proportional(10.5);

    for row in rows {
        let max_text_w = (row_width - gutter_w - (row.depth as f32) * JSON_INDENT - 6.0).max(40.0);
        let row_h = match tree.node(row.node_id) {
            None => JSON_ROW_HEIGHT,
            Some(_) if matches!(row.kind, JsonRowKind::ContainerClose) => JSON_ROW_HEIGHT,
            Some(node) => {
                if let Some(ascii_len) = tree.row_fast_ascii_len(row)
                    && (ascii_len as f32) * char_w + 24.0 <= max_text_w
                {
                    JSON_ROW_HEIGHT
                } else if matches!(row.kind, JsonRowKind::ContainerOpen { collapsed: true }) {
                    let prefix_job = build_row_job(node, row.kind, mono_font, colors, max_text_w);
                    let prefix_galley = ui.ctx().fonts_mut(|f| f.layout_job(prefix_job));
                    let summary_text =
                        format!("… {}", node.collapsed_summary().unwrap_or_default());
                    let badge_size = ui.ctx().fonts_mut(|f| {
                        f.layout_no_wrap(summary_text, badge_font.clone(), colors.plain)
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
                    let job = build_row_job(node, row.kind, mono_font, colors, max_text_w);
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

#[allow(clippy::too_many_arguments)]
fn show_json_row(
    ui: &mut egui::Ui,
    row_idx: usize,
    is_first_visible: bool,
    is_last_visible: bool,
    row: &JsonRow,
    ctx: &JsonRowRenderCtx<'_>,
    selection: &mut JsonSelection,
    any_row_pressed: &mut bool,
) -> Option<JsonRowAction> {
    let node = ctx.tree.node(row.node_id)?;
    let p = ctx.p;
    let is_container_open = matches!(row.kind, JsonRowKind::ContainerOpen { .. });
    let gutter_w = 4.0 + ctx.line_num_w + 6.0 + CHEVRON_SLOT + 4.0;
    let max_text_w = if ctx.word_wrap {
        (ctx.row_width - gutter_w - (row.depth as f32) * JSON_INDENT - 6.0).max(40.0)
    } else {
        f32::INFINITY
    };

    let badge_font = FontId::proportional(10.5);
    let (pre_laid, row_h) = match row.kind {
        JsonRowKind::ContainerOpen { collapsed: true } => {
            let prefix_job = build_row_job(node, row.kind, ctx.mono_font, ctx.colors, max_text_w);
            let prefix_galley = ui.ctx().fonts_mut(|f| f.layout_job(prefix_job));
            let summary_text = format!("… {}", node.collapsed_summary().unwrap_or_default());
            let badge_galley = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(summary_text, badge_font.clone(), egui::Color32::PLACEHOLDER)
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
            let h = if stacked {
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
                h,
            )
        }
        _ => {
            let job = build_row_job(node, row.kind, ctx.mono_font, ctx.colors, max_text_w);
            let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
            let h = if ctx.word_wrap {
                (galley.size().y + 4.0).max(JSON_ROW_HEIGHT)
            } else {
                JSON_ROW_HEIGHT
            };
            (PreLaidRow::Simple { galley }, h)
        }
    };

    let allow_drag = ui.input(|i| !i.has_touch_screen());
    let sense = if allow_drag {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ctx.row_width, row_h), sense);
    let hovered = response.hovered();

    let first_cy = rect.top() + JSON_ROW_HEIGHT / 2.0;
    let line_right = rect.left() + 4.0 + ctx.line_num_w;
    let chevron_left = line_right + 6.0;
    let content_x = chevron_left + CHEVRON_SLOT + 4.0;
    let text_x = content_x + (row.depth as f32) * JSON_INDENT;

    let pointer_pos = ui.ctx().pointer_interact_pos();
    let over_text = pointer_pos.is_some_and(|pos| pos.x >= text_x);
    if selection.is_dragging || (hovered && over_text) {
        ui.set_cursor_icon(CursorIcon::Text);
    } else if !is_container_open && hovered {
        ui.set_cursor_icon(CursorIcon::Default);
    }

    // Compute exact text positions so pointer hit-testing and selection painting share one geometry.
    let (prefix_pos, close_pos, simple_pos, row_char_len) = match &pre_laid {
        PreLaidRow::Simple { galley } => {
            let text_y = if galley.rows.len() <= 1 {
                first_cy - galley.size().y / 2.0
            } else {
                rect.top() + 2.0
            };
            (
                egui::Pos2::ZERO,
                egui::Pos2::ZERO,
                egui::pos2(text_x, text_y),
                galley.text().chars().count(),
            )
        }
        PreLaidRow::Collapsed {
            prefix_galley,
            badge_size,
            close_galley,
            stacked,
            ..
        } => {
            let (p_pos, c_pos) = if *stacked {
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
            let len =
                prefix_galley.text().chars().count() + 1 + close_galley.text().chars().count();
            (p_pos, c_pos, egui::Pos2::ZERO, len)
        }
    };

    let ccursor_at = |pos: egui::Pos2| -> usize {
        match &pre_laid {
            PreLaidRow::Simple { galley } => {
                usize::from(galley.cursor_from_pos(pos - simple_pos).index)
            }
            PreLaidRow::Collapsed {
                prefix_galley,
                close_galley,
                ..
            } => {
                let prefix_len = prefix_galley.text().chars().count();
                if pos.x < close_pos.x && pos.y <= prefix_pos.y + prefix_galley.size().y + 2.0 {
                    usize::from(prefix_galley.cursor_from_pos(pos - prefix_pos).index)
                } else {
                    prefix_len
                        + 1
                        + usize::from(close_galley.cursor_from_pos(pos - close_pos).index)
                }
            }
        }
    };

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
            ccursor: row_char_len,
        });
        selection.is_dragging = false;
    } else if response.double_clicked() {
        *any_row_pressed = true;
        if let Some(pos) = pointer_pos {
            let ccursor = ccursor_at(pos);
            let row_text = row_copy_text(&pre_laid);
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
                ccursor: ccursor_at(pos),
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
                ccursor: ccursor_at(pos),
            });
        } else if is_first_visible && pos.y < rect.top() {
            selection.head = Some(JsonCursor {
                row_idx,
                ccursor: 0,
            });
        } else if is_last_visible && pos.y > rect.bottom() {
            selection.head = Some(JsonCursor {
                row_idx,
                ccursor: row_char_len,
            });
        }
    }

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
        painter.rect_filled(
            rect,
            CornerRadius::same(4),
            p.tint(p.text, if p.dark { 14 } else { 10 }),
        );
    }
    if is_container_open {
        theme::paint_focus_ring(painter, rect, CornerRadius::same(4), &response, p);
    }

    let line_str = row.line_number.to_string();
    let line_color = p.tint(p.weak, if p.dark { 140 } else { 165 });
    let line_galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(line_str, ctx.line_num_font.clone(), line_color));
    painter.galley(
        egui::pos2(
            line_right - line_galley.size().x,
            first_cy - line_galley.size().y / 2.0,
        ),
        line_galley,
        line_color,
    );

    if let JsonRowKind::ContainerOpen { collapsed } = row.kind {
        let chevron_rect = egui::Rect::from_center_size(
            egui::pos2(chevron_left + CHEVRON_SLOT / 2.0, first_cy),
            Vec2::splat(16.0),
        );
        if hovered {
            painter.rect_filled(
                chevron_rect,
                CornerRadius::same(4),
                p.tint(p.text, if p.dark { 22 } else { 14 }),
            );
        }
        let glyph = if collapsed {
            icons::CHEVRON_RIGHT
        } else {
            icons::CHEVRON_DOWN
        };
        let chevron_color = if collapsed {
            p.accent
        } else if hovered {
            p.text
        } else {
            p.weak
        };
        let chevron_font = icons::font(ui.ctx(), 11.5);
        let chevron_galley = ui
            .ctx()
            .fonts_mut(|f| f.layout_no_wrap(glyph.to_owned(), chevron_font, chevron_color));
        painter.galley(
            chevron_rect.center() - chevron_galley.size() / 2.0,
            chevron_galley,
            chevron_color,
        );
    }

    if row.depth > 0 {
        let guide_color = p.tint(p.border, if p.dark { 140 } else { 165 });
        let y_range = rect.top()..=rect.bottom();
        for level in 0..row.depth {
            let gx = content_x + (level as f32) * JSON_INDENT + 4.0;
            painter.vline(gx, y_range.clone(), Stroke::new(1.0, guide_color));
        }
    }

    let row_sel = selection.range().and_then(|(start, end)| {
        if row_idx < start.row_idx || row_idx > end.row_idx {
            None
        } else {
            let min_c = if row_idx == start.row_idx {
                start.ccursor.min(row_char_len)
            } else {
                0
            };
            let max_c = if row_idx == end.row_idx {
                end.ccursor.min(row_char_len)
            } else {
                row_char_len
            };
            (min_c < max_c).then_some((min_c, max_c))
        }
    });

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
                p.tint(p.accent, if p.dark { 40 } else { 26 })
            } else {
                p.tint(p.text, if p.dark { 22 } else { 14 })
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

            if stacked {
                let prefix_h = prefix_galley.size().y;
                painter.galley(prefix_pos, prefix_galley, ctx.colors.plain);
                let second_y = prefix_pos.y + prefix_h + 2.0;
                let badge_rect =
                    egui::Rect::from_min_size(egui::pos2(text_x, second_y), badge_size);
                painter.rect_filled(badge_rect, CornerRadius::same(4), badge_bg);
                painter.galley(
                    badge_rect.left_top()
                        + Vec2::new(5.0, (badge_size.y - badge_galley.size().y) / 2.0),
                    badge_galley,
                    badge_fg,
                );
                painter.galley(close_pos, close_galley, ctx.colors.plain);
            } else {
                let prefix_w = prefix_galley.size().x;
                painter.galley(prefix_pos, prefix_galley, ctx.colors.plain);
                let badge_rect = egui::Rect::from_min_size(
                    egui::pos2(text_x + prefix_w + 5.0, first_cy - badge_size.y / 2.0),
                    badge_size,
                );
                painter.rect_filled(badge_rect, CornerRadius::same(4), badge_bg);
                painter.galley(
                    badge_rect.left_top()
                        + Vec2::new(5.0, (badge_size.y - badge_galley.size().y) / 2.0),
                    badge_galley,
                    badge_fg,
                );
                painter.galley(close_pos, close_galley, ctx.colors.plain);
            }
        }
        PreLaidRow::Simple { mut galley } => {
            if let Some((min_c, max_c)) = row_sel {
                paint_galley_selection(&mut galley, ui.visuals(), min_c, max_c);
            }
            painter.galley(simple_pos, galley, ctx.colors.plain);
        }
    }

    response.widget_info(|| {
        let row_label = ctx.tree.row_display_text(row);
        egui::WidgetInfo::labeled(
            if is_container_open {
                egui::WidgetType::Button
            } else {
                egui::WidgetType::Label
            },
            ui.is_enabled(),
            &row_label,
        )
    });

    let mut action = None;
    if is_container_open && response.clicked() {
        action = Some(JsonRowAction::Toggle(row.node_id));
    }

    let has_selection = selection.has_selection();
    response.context_menu(|ui| {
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
            let expr = if path == "$" {
                format!("{{{{{req_id}.response.body}}}}")
            } else {
                format!("{{{{{req_id}.response.body.{path}}}}}")
            };
            action = Some(JsonRowAction::CopyText(expr));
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

fn paint_galley_selection(
    galley: &mut std::sync::Arc<egui::Galley>,
    visuals: &egui::Visuals,
    min_c: usize,
    max_c: usize,
) {
    if min_c >= max_c {
        return;
    }
    let range = egui::text_selection::CCursorRange::two(
        egui::text::CCursor::new(min_c),
        egui::text::CCursor::new(max_c),
    );
    egui::text_selection::visuals::paint_text_selection(galley, visuals, &range, None);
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

fn row_text_for_copy(tree: &JsonTree, row: &JsonRow) -> String {
    if matches!(row.kind, JsonRowKind::ContainerOpen { collapsed: true })
        && let Some(node) = tree.node(row.node_id)
    {
        let mut out = String::new();
        if let Some(key) = node.quoted_key() {
            out.push_str(key);
            out.push_str(": ");
        }
        out.push(if node.is_object() { '{' } else { '[' });
        out.push(' ');
        out.push_str(close_token(node.is_object(), node.has_trailing_comma));
        return out;
    }
    tree.row_display_text(row)
}

fn extract_selected_text(
    tree: &JsonTree,
    rows: &[JsonRow],
    start: JsonCursor,
    end: JsonCursor,
) -> String {
    if start.row_idx >= rows.len() || start > end {
        return String::new();
    }
    let end_row = end.row_idx.min(rows.len() - 1);
    if start.row_idx == end_row {
        let text = row_text_for_copy(tree, &rows[start.row_idx]);
        return slice_chars(&text, start.ccursor, end.ccursor).to_owned();
    }

    let mut out = String::new();
    for (i, row) in rows[start.row_idx..=end_row].iter().enumerate() {
        let row_idx = start.row_idx + i;
        let text = row_text_for_copy(tree, row);
        let char_len = text.chars().count();
        if i > 0 {
            out.push('\n');
        }
        if row_idx == start.row_idx {
            if start.ccursor == 0 {
                for _ in 0..row.depth {
                    out.push_str("  ");
                }
            }
            out.push_str(slice_chars(&text, start.ccursor, char_len));
        } else if row_idx == end_row {
            let slice = slice_chars(&text, 0, end.ccursor);
            if !slice.is_empty() {
                for _ in 0..row.depth {
                    out.push_str("  ");
                }
                out.push_str(slice);
            }
        } else {
            for _ in 0..row.depth {
                out.push_str("  ");
            }
            out.push_str(&text);
        }
    }
    out
}

fn word_range_at(text: &str, ccursor: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return (0, 0);
    }
    let idx = ccursor.min(chars.len().saturating_sub(1));
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    if is_word(chars[idx]) {
        let mut start = idx;
        while start > 0 && is_word(chars[start - 1]) {
            start -= 1;
        }
        let mut end = idx + 1;
        while end < chars.len() && is_word(chars[end]) {
            end += 1;
        }
        (start, end)
    } else {
        (idx, (idx + 1).min(chars.len()))
    }
}

fn slice_chars(s: &str, start_char: usize, end_char: usize) -> &str {
    if start_char >= end_char {
        return "";
    }
    let mut start_byte = s.len();
    let mut end_byte = s.len();
    for (ci, (bi, _)) in s.char_indices().enumerate() {
        if ci == start_char {
            start_byte = bi;
        }
        if ci == end_char {
            end_byte = bi;
            break;
        }
    }
    if start_byte >= end_byte {
        ""
    } else {
        &s[start_byte..end_byte]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_selected_text_handles_single_and_multi_line_with_indentation() {
        let tree = JsonTree::parse(
            "{\n  \"user\": {\n    \"name\": \"Ada\",\n    \"role\": \"admin\"\n  }\n}",
        )
        .unwrap();
        let rows = tree.visible_rows(&Default::default(), "");

        // Single-line substring: no indentation prefix added.
        let single = extract_selected_text(
            &tree,
            &rows,
            JsonCursor {
                row_idx: 2,
                ccursor: 9,
            },
            JsonCursor {
                row_idx: 2,
                ccursor: 12,
            },
        );
        assert_eq!(single, "Ada");

        // Multi-line selection across container open and indented leaves.
        let multi = extract_selected_text(
            &tree,
            &rows,
            JsonCursor {
                row_idx: 1,
                ccursor: 0,
            },
            JsonCursor {
                row_idx: 3,
                ccursor: 15,
            },
        );
        assert_eq!(
            multi,
            "  \"user\": {\n    \"name\": \"Ada\",\n    \"role\": \"admin\""
        );
    }

    #[test]
    fn word_range_at_selects_identifiers_and_punctuation() {
        let line = "\"name\": \"Ada_Lovelace\",";
        assert_eq!(slice_chars(line, 1, 5), "name");
        let (s, e) = word_range_at(line, 2);
        assert_eq!(slice_chars(line, s, e), "name");
        let (s, e) = word_range_at(line, 11);
        assert_eq!(slice_chars(line, s, e), "Ada_Lovelace");
    }
}
