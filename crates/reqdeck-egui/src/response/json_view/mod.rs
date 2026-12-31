mod layout;
mod row;

pub(in crate::response) use layout::JsonRowCache;

use super::{
    ResponseView,
    virtual_list::{
        GutterMetrics, HeightMeasure, VirtualizedList, WrappedHeightCache, mono_char_width,
        show_filtered_empty_state, show_response_viewport,
    },
};
use crate::{
    highlight,
    theme::{self, Palette},
};
use eframe::egui;
use layout::{
    JsonRowCacheKey, JsonRowRenderCtx, compute_wrapped_prefix_y, estimate_wrapped_prefix_y,
};
use row::{JsonRowAction, JsonRowDrawArgs, show_json_row};

impl ResponseView {
    pub(super) fn show_json_body_card(&mut self, ui: &mut egui::Ui, p: &Palette, now: f64) {
        let flat = self.flat;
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

        theme::response_card_frame(p, flat).show(ui, |ui| {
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
            let row_height = theme::code_line_height(&mono_font);
            let char_w = mono_char_width(ui, &mono_font);
            let gutter = GutterMetrics::new(tree.total_lines(), &mono_font, char_w);
            let content_min_w = gutter.gutter_w + (json.max_row_chars as f32) * char_w + 24.0;
            let total_rows = json.visible_rows.len();
            let visible_rows = &json.visible_rows;
            let wrapped_heights = &mut json.wrapped_heights;
            let row_cache = &mut json.row_cache;
            let view_rev = json.view_rev;
            let font_bits = mono_font.size.to_bits();
            let font_revision = crate::fonts::revision(ui.ctx());

            if word_wrap {
                show_response_viewport(ui, wrapped_scroll_id, false, |ui, viewport, origin_y| {
                    let row_width = ui.available_width().max(80.0);
                    let width_px = row_width.round() as u32;
                    row_cache.sync_key(JsonRowCacheKey {
                        dark: p.dark,
                        font_size_bits: font_bits,
                        font_revision,
                        wrap_width_bits: Some(width_px),
                        view_rev,
                    });
                    let render_ctx = JsonRowRenderCtx {
                        tree,
                        p,
                        colors: &colors,
                        mono_font: &mono_font,
                        row_height,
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
                                row_height,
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
                                    JsonRowDrawArgs {
                                        row_idx,
                                        visible,
                                        row,
                                    },
                                    &render_ctx,
                                    row_cache,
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
                    row_cache.sync_key(JsonRowCacheKey {
                        dark: p.dark,
                        font_size_bits: font_bits,
                        font_revision,
                        wrap_width_bits: None,
                        view_rev,
                    });
                    let render_ctx = JsonRowRenderCtx {
                        tree,
                        p,
                        colors: &colors,
                        mono_font: &mono_font,
                        row_height,
                        gutter: &gutter,
                        row_width,
                        word_wrap: false,
                        cached_as: cached_as.as_deref(),
                    };
                    VirtualizedList::new(viewport, origin_y, row_width).show_fixed(
                        ui,
                        total_rows,
                        row_height,
                        |ui, row_idx, visible| {
                            if let Some(row) = visible_rows.get(row_idx)
                                && let Some(row_action) = show_json_row(
                                    ui,
                                    JsonRowDrawArgs {
                                        row_idx,
                                        visible,
                                        row,
                                    },
                                    &render_ctx,
                                    row_cache,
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
            let text = json.tree.extract_text_range(&json.visible_rows, start, end);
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
