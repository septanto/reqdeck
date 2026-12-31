use super::{
    super::{
        selection::{JsonSelection, paint_galley_selection},
        virtual_list::GutterRow,
    },
    layout::{
        JSON_INDENT, JsonRowCache, JsonRowRenderCtx, PreLaidRow, RowTextLayout, row_copy_text,
    },
};
use crate::theme;
use eframe::egui::{self, CornerRadius, CursorIcon, Sense, Stroke, Vec2};
use reqdeck_core::json_tree::{JsonNode, JsonRow, JsonRowKind, JsonTextCursor, word_range_at};

pub(super) enum JsonRowAction {
    Toggle(usize),
    CollapseChildren(usize),
    ExpandSubtree(usize),
    CollapseAll,
    ExpandAll,
    CopyText(String),
    CopySelection,
}

pub(super) struct JsonRowDrawArgs<'a> {
    pub row_idx: usize,
    pub visible: std::ops::Range<usize>,
    pub row: &'a JsonRow,
}

struct JsonRowFrame<'a> {
    row: &'a JsonRow,
    row_idx: usize,
    visible: std::ops::Range<usize>,
    rect: egui::Rect,
    first_cy: f32,
    content_x: f32,
    text_x: f32,
    is_container_open: bool,
}

pub(super) fn show_json_row(
    ui: &mut egui::Ui,
    args: JsonRowDrawArgs<'_>,
    ctx: &JsonRowRenderCtx<'_>,
    row_cache: &mut JsonRowCache,
    selection: &mut JsonSelection,
    any_row_pressed: &mut bool,
) -> Option<JsonRowAction> {
    let JsonRowDrawArgs {
        row_idx,
        visible,
        row,
    } = args;
    let node = ctx.tree.node(row.node_id)?;
    let is_container_open = matches!(row.kind, JsonRowKind::ContainerOpen { .. });
    let gutter_w = ctx.gutter.gutter_w;
    let max_text_w = if ctx.word_wrap {
        (ctx.row_width - gutter_w - (row.depth as f32) * JSON_INDENT - 6.0).max(40.0)
    } else {
        f32::INFINITY
    };

    let (pre_laid, row_h) = row_cache.get_or_layout(row_idx, ui, node, row.kind, ctx, max_text_w);
    let sense = if ui.input(|i| !i.has_touch_screen()) {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ctx.row_width, row_h), sense);
    let hovered = response.hovered();
    let first_cy = rect.top() + ctx.row_height / 2.0;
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
    let frame = JsonRowFrame {
        row,
        row_idx,
        visible,
        rect,
        first_cy,
        content_x,
        text_x,
        is_container_open,
    };
    update_row_selection(
        ui,
        &response,
        &frame,
        &pre_laid,
        &layout,
        selection,
        any_row_pressed,
    );

    let row_sel = layout.selection_range(selection, row_idx);
    paint_json_row(ui, &frame, &response, pre_laid, &layout, row_sel, ctx);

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

fn update_row_selection(
    ui: &egui::Ui,
    response: &egui::Response,
    frame: &JsonRowFrame<'_>,
    pre_laid: &PreLaidRow,
    layout: &RowTextLayout,
    selection: &mut JsonSelection,
    any_row_pressed: &mut bool,
) {
    let row_idx = frame.row_idx;
    let rect = frame.rect;
    let pointer_pos = ui.ctx().pointer_interact_pos();
    let is_first_visible = row_idx == frame.visible.start;
    let is_last_visible = row_idx + 1 == frame.visible.end;
    let primary_pressed = ui.input(|i| i.pointer.primary_pressed());
    let primary_down = ui.input(|i| i.pointer.primary_down());
    let shift_down = ui.input(|i| i.modifiers.shift);

    if response.triple_clicked() {
        *any_row_pressed = true;
        selection.anchor = Some(JsonTextCursor {
            row_idx,
            char_offset: 0,
        });
        selection.head = Some(JsonTextCursor {
            row_idx,
            char_offset: layout.char_len,
        });
        selection.is_dragging = false;
    } else if response.double_clicked() {
        *any_row_pressed = true;
        if let Some(pos) = pointer_pos {
            let ccursor = layout.ccursor_at(pre_laid, pos);
            let row_text = row_copy_text(pre_laid);
            let (ws, we) = word_range_at(&row_text, ccursor);
            selection.anchor = Some(JsonTextCursor {
                row_idx,
                char_offset: ws,
            });
            selection.head = Some(JsonTextCursor {
                row_idx,
                char_offset: we,
            });
            selection.is_dragging = false;
        }
    } else if response.contains_pointer() && primary_pressed {
        *any_row_pressed = true;
        if let Some(pos) = pointer_pos {
            let cursor = JsonTextCursor {
                row_idx,
                char_offset: layout.ccursor_at(pre_laid, pos),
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
            selection.head = Some(JsonTextCursor {
                row_idx,
                char_offset: layout.ccursor_at(pre_laid, pos),
            });
        } else if is_first_visible && pos.y < rect.top() {
            selection.head = Some(JsonTextCursor {
                row_idx,
                char_offset: 0,
            });
        } else if is_last_visible && pos.y > rect.bottom() {
            selection.head = Some(JsonTextCursor {
                row_idx,
                char_offset: layout.char_len,
            });
        }
    }
}

fn paint_json_row(
    ui: &egui::Ui,
    frame: &JsonRowFrame<'_>,
    response: &egui::Response,
    pre_laid: PreLaidRow,
    layout: &RowTextLayout,
    row_sel: Option<(usize, usize)>,
    ctx: &JsonRowRenderCtx<'_>,
) {
    let &JsonRowFrame {
        row,
        rect,
        first_cy,
        content_x,
        text_x,
        is_container_open,
        ..
    } = frame;
    let hovered = response.hovered();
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
        let expr = reqdeck_core::response_ref::ResponseRef::format_body_placeholder(req_id, &path);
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
