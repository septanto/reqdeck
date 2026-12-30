//! Retained-mode, virtualized code editor widget built on `egui::Painter`
//! and a per-line `Arc<egui::Galley>` cache.

mod galley_cache;
mod input;
mod layout;
mod paint;
pub mod state;

use eframe::egui::{self, FontId};
use galley_cache::{LexRequest, LineGalleyCache};
use input::InputContext;
pub use layout::code_row_height;
use layout::{
    EditorMetrics, EditorMetricsInput, LayoutQuery, LineHeightTable, hovered_byte_at_pos,
};
pub use paint::{EditorGutterAction, EditorLineMarker, MarkerSeverity};
use paint::{ImePreedit, PaintArgs, paint_editor};
#[cfg(test)]
use reqdeck_core::code_editor::Selection;
use reqdeck_core::code_editor::{FoldMap, LineIndex};
use reqdeck_core::{
    editor::{EditorBuffer, SyntaxKind},
    highlight::ResponseHighlightContext,
};
use state::{CodeEditorState, ScrollRequest};
use std::collections::BTreeSet;
#[cfg(test)]
use std::collections::HashMap;
use std::ops::Range;
use std::time::Duration;

/// Excerpt of a file shown inside other content. It is as tall as its text instead of filling
/// the available height.
#[derive(Clone, Copy)]
pub struct EmbeddedView<'a> {
    pub first_line_number: usize,
    /// Highest line number the gutter must have room for.
    pub last_line_number: usize,
    pub show_line_numbers: bool,
    /// Accessible name of the editor.
    pub label: &'a str,
    pub read_only: bool,
}

/// Position of the line-number gutter, for painting extra lines above or below the editor.
#[derive(Clone, Copy)]
pub struct GutterGeometry {
    number_right: f32,
    text_left: f32,
}

impl GutterGeometry {
    /// Left edge of the code.
    pub fn text_left(&self) -> f32 {
        self.text_left
    }

    /// Paint a numbered line of code in `rect`, aligned with the editor's own lines.
    pub fn paint_line(
        &self,
        ui: &egui::Ui,
        rect: egui::Rect,
        number: usize,
        text: &str,
        color: egui::Color32,
    ) {
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        ui.painter().text(
            egui::pos2(self.number_right, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            number.to_string(),
            layout::gutter_number_font(&font),
            color,
        );
        ui.painter().text(
            egui::pos2(self.text_left, rect.center().y),
            egui::Align2::LEFT_CENTER,
            text,
            font,
            color,
        );
    }
}

/// Configuration for rendering the retained code editor viewport.
pub struct CodeEditorConfig<'a> {
    pub id: egui::Id,
    pub syntax: SyntaxKind,
    #[cfg(test)]
    pub buffer_rev: u64,
    pub known: Option<&'a BTreeSet<String>>,
    pub known_rev: Option<u64>,
    pub responses: Option<ResponseHighlightContext<'a>>,
    pub responses_rev: Option<u64>,
    pub first_line_number: usize,
    pub min_gutter_digits: usize,
    pub show_line_numbers: bool,
    pub word_wrap: bool,
    pub line_markers: &'a [EditorLineMarker],
    pub gutter_actions: &'a [EditorGutterAction],
    pub active_lines: Option<Range<usize>>,
    pub suppress_completion_keys: bool,
    pub embedded: Option<EmbeddedView<'a>>,
}

/// Output from rendering a frame of the interactive retained code editor.
pub struct CodeEditorOutput {
    pub response: egui::Response,
    pub changed: bool,
    pub caret_rect: egui::Rect,
    pub hovered_byte: Option<usize>,
    pub clicked_gutter_action: Option<usize>,
    pub gutter: GutterGeometry,
    hovered_marker_line: Option<(usize, bool)>,
}

struct SyncMetricsArgs<'a> {
    text: &'a str,
    buffer_rev: u64,
    line_index: &'a LineIndex,
    fold_map: &'a FoldMap,
    has_gutter_items: bool,
    font: &'a FontId,
    dark: bool,
    available_width: f32,
    max_unwrapped_width: f32,
    config: &'a CodeEditorConfig<'a>,
}

fn sync_and_compute_metrics(
    ui: &egui::Ui,
    args: &SyncMetricsArgs<'_>,
    cache: &mut LineGalleyCache,
    height_table: Option<&mut LineHeightTable>,
) -> EditorMetrics {
    let metrics_input = EditorMetricsInput {
        font: args.font,
        line_count: args.line_index.line_count(),
        first_line_number: args.config.first_line_number,
        min_gutter_digits: args.config.min_gutter_digits,
        show_line_numbers: args.config.show_line_numbers,
        has_gutter_actions: args.has_gutter_items,
        word_wrap: args.config.word_wrap,
        available_width: args.available_width,
        max_unwrapped_width: args.max_unwrapped_width,
    };
    let prelim = EditorMetrics::compute(ui, &metrics_input, None, args.fold_map);
    cache.sync_style(
        ui.ctx(),
        args.font,
        args.dark,
        prelim.wrap_width,
        args.config.syntax,
    );

    if let (Some(wrap_w), Some(table)) = (prelim.wrap_width, height_table) {
        table.sync(
            args.text,
            args.line_index,
            args.buffer_rev,
            wrap_w,
            prelim.row_height,
            prelim.char_width,
        );
        EditorMetrics::compute(ui, &metrics_input, Some(table), args.fold_map)
    } else {
        prelim
    }
}

fn sync_lex_and_folds(
    buffer: &EditorBuffer,
    state: &mut CodeEditorState,
    config: &CodeEditorConfig<'_>,
) {
    state.cache.sync_lex(LexRequest {
        text: buffer.text(),
        buffer_rev: buffer.revision(),
        syntax: config.syntax,
        known: config.known,
        known_rev: config.known_rev,
        responses: config.responses,
        responses_rev: config.responses_rev,
    });
    state.sync_folds(buffer.text(), buffer.revision(), config.syntax);
}

/// Synchronize syntax spans and JSON fold regions for `buffer` ahead of rendering the Raw
/// mode header so Collapse/Expand JSON buttons stay in sync with zero 1-frame lag.
pub fn sync_folds(
    buffer: &EditorBuffer,
    state: &mut CodeEditorState,
    highlight: crate::editor::EditorHighlightContext<'_>,
) {
    state.sync_buffer(buffer);
    let syntax = buffer.syntax_kind();
    let current_file = buffer.path().to_path_buf();
    let responses = highlight
        .cached_responses
        .map(|cached_responses| ResponseHighlightContext {
            current_file: &current_file,
            cached_responses,
        });
    state.cache.sync_lex(LexRequest {
        text: buffer.text(),
        buffer_rev: buffer.revision(),
        syntax,
        known: highlight.known,
        known_rev: highlight.known_rev,
        responses,
        responses_rev: highlight.responses_rev,
    });
    state.sync_folds(buffer.text(), buffer.revision(), syntax);
}

/// Render the interactive retained code editor over `buffer` and `state`.
pub fn show(
    ui: &mut egui::Ui,
    buffer: &mut EditorBuffer,
    state: &mut CodeEditorState,
    config: &CodeEditorConfig<'_>,
) -> CodeEditorOutput {
    state.sync_buffer(buffer);

    let font: FontId = egui::TextStyle::Monospace.resolve(ui.style());
    let dark = ui.visuals().dark_mode;
    let available = ui.available_size();

    state.cache.begin_frame();
    sync_lex_and_folds(buffer, state, config);
    let has_gutter_items = !config.gutter_actions.is_empty() || !state.folds.is_empty();
    let mut metrics = sync_and_compute_metrics(
        ui,
        &SyncMetricsArgs {
            text: buffer.text(),
            buffer_rev: buffer.revision(),
            line_index: &state.line_index,
            fold_map: &state.fold_map,
            has_gutter_items,
            font: &font,
            dark,
            available_width: available.x,
            max_unwrapped_width: state.max_unwrapped_width,
            config,
        },
        &mut state.cache,
        config.word_wrap.then_some(&mut state.height_table),
    );

    let read_only = config.embedded.is_some_and(|view| view.read_only);
    let min_height = if config.embedded.is_some() {
        0.0
    } else {
        available.y
    };
    let desired_size = egui::vec2(
        metrics.content_width.max(available.x),
        metrics.total_height.max(min_height),
    );
    let (rect, _) = ui.allocate_exact_size(desired_size, egui::Sense::hover());
    let text_rect = egui::Rect::from_min_max(
        egui::pos2(rect.min.x + metrics.gutter_width, rect.min.y),
        rect.max,
    );
    let mut response = ui.interact(text_rect, config.id, egui::Sense::click_and_drag());
    let just_requested_focus = std::mem::take(&mut state.request_focus);
    if just_requested_focus {
        response.request_focus();
    }
    let viewport_rect = rect.intersect(ui.clip_rect());

    // Process pointer, keyboard, clipboard, and IME events.
    let input_ctx = InputContext {
        font: &font,
        dark,
        syntax: config.syntax,
        metrics: &metrics,
        content_origin: rect.min,
        viewport_rect,
        suppress_completion_keys: config.suppress_completion_keys,
        read_only,
    };
    let input_result = input::handle_input(ui, &response, buffer, state, &input_ctx);

    if just_requested_focus || ui.memory(|m| m.has_focus(response.id)) {
        ui.memory_mut(|mem| {
            mem.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    tab: !read_only,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: config.suppress_completion_keys,
                },
            );
        });
    }

    // If the buffer changed this frame, re-sync lex/folds/height-table immediately so painting has zero lag.
    if input_result.changed {
        response.mark_changed();
        if config.embedded.is_some() {
            ui.ctx().request_repaint();
        }
        sync_lex_and_folds(buffer, state, config);
        let has_gutter_items = !config.gutter_actions.is_empty() || !state.folds.is_empty();
        metrics = sync_and_compute_metrics(
            ui,
            &SyncMetricsArgs {
                text: buffer.text(),
                buffer_rev: buffer.revision(),
                line_index: &state.line_index,
                fold_map: &state.fold_map,
                has_gutter_items,
                font: &font,
                dark,
                available_width: available.x,
                max_unwrapped_width: state.max_unwrapped_width,
                config,
            },
            &mut state.cache,
            config.word_wrap.then_some(&mut state.height_table),
        );
    }

    let local_y_min = (viewport_rect.top() - rect.top()).max(0.0);
    let local_y_max = (viewport_rect.bottom() - rect.top()).max(0.0);
    let mut visible_lines = Vec::new();
    metrics.visible_lines(
        local_y_min,
        local_y_max,
        config.word_wrap.then_some(&mut state.height_table),
        &state.fold_map,
        &mut visible_lines,
    );

    let focused = response.has_focus();
    let now = ui.input(|i| i.time);
    let elapsed = (now - state.last_activity_time).max(0.0);
    let show_caret =
        focused && !read_only && (elapsed < 0.5 || ((elapsed * 2.0) as u64).is_multiple_of(2));
    if focused && !read_only {
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }

    let preedit_owned = state.ime_preedit.clone();
    let paint_result = paint_editor(
        ui,
        &PaintArgs {
            text: buffer.text(),
            line_index: &state.line_index,
            fold_map: &state.fold_map,
            folds_by_open: &state.folds_by_open,
            collapsed_folds: &state.collapsed_folds,
            font: &font,
            syntax: config.syntax,
            metrics: &metrics,
            viewport_rect,
            content_origin: rect.min,
            visible_lines: &visible_lines,
            selection: state.selection.clamp(buffer.text()),
            show_line_numbers: config.show_line_numbers,
            show_active_line: !read_only && (config.embedded.is_none() || focused),
            focused,
            show_caret,
            ime_preedit: preedit_owned.as_deref().map(|text| ImePreedit { text }),
            line_markers: config.line_markers,
            active_lines: config.active_lines.clone(),
        },
        &mut state.cache,
        config.word_wrap.then_some(&mut state.height_table),
    );

    if !config.word_wrap {
        state.max_unwrapped_width = state
            .max_unwrapped_width
            .max(paint_result.max_visible_line_width);
    }

    if focused && !read_only {
        let should_interrupt = std::mem::take(&mut state.ime_interrupt);
        ui.ctx().output_mut(|out| {
            out.ime = Some(egui::output::IMEOutput {
                purpose: egui::IMEPurpose::Normal,
                rect: viewport_rect,
                cursor_rect: paint_result.caret_rect,
                should_interrupt_composition: should_interrupt,
            });
        });
    }

    if let Some(scroll_req) = state.scroll_request.take() {
        let target_rect = paint_result
            .caret_rect
            .expand2(egui::vec2(12.0, metrics.row_height * 0.5));
        let align = match scroll_req {
            ScrollRequest::Minimal => None,
            ScrollRequest::Center => Some(egui::Align::Center),
        };
        ui.scroll_to_rect(target_rect, align);
    }

    let hovered_byte = response.hover_pos().and_then(|pos| {
        let query = LayoutQuery {
            text: buffer.text(),
            line_index: &state.line_index,
            fold_map: &state.fold_map,
            font: &font,
            dark,
            syntax: config.syntax,
            metrics: &metrics,
            origin: rect.min,
        };
        hovered_byte_at_pos(
            ui,
            &query,
            &mut state.cache,
            config.word_wrap.then_some(&mut state.height_table),
            pos,
        )
    });

    let hovered_marker_line = if !config.line_markers.is_empty()
        && let Some(pointer_pos) = ui.input(|i| i.pointer.hover_pos())
        && viewport_rect.contains(pointer_pos)
    {
        let local_y = pointer_pos.y - rect.top();
        if local_y >= 0.0 && local_y < metrics.total_height {
            let hovered_line = metrics.line_at_y(
                local_y,
                config.word_wrap.then_some(&mut state.height_table),
                &state.fold_map,
            );
            let in_gutter = pointer_pos.x < rect.min.x + metrics.gutter_width;
            (in_gutter || hovered_byte.is_some()).then_some((hovered_line, in_gutter))
        } else {
            None
        }
    } else {
        None
    };

    let mut clicked_gutter_action = None;
    let mut toggled_fold_line = None;
    let mut expand_badge_line = None;
    if config.show_line_numbers
        && metrics.gutter_action_width > 0.0
        && (!config.gutter_actions.is_empty() || !state.folds.is_empty())
    {
        let palette = crate::theme::Palette::of(ui.ctx());
        let painter = ui.painter_at(viewport_rect);
        let gutter_right = rect.min.x + metrics.gutter_width;
        let btn_x_max = gutter_right - 4.0;
        let btn_x_min = btn_x_max - metrics.gutter_action_width;
        let icon_font = crate::icons::font(ui.ctx(), 12.0);
        let gutter_hovered = ui
            .ctx()
            .pointer_hover_pos()
            .is_some_and(|pos| viewport_rect.contains(pos) && pos.x < gutter_right);
        for action in config.gutter_actions {
            if !visible_lines.contains(&action.line) {
                continue;
            }
            let line_top = metrics.line_top(
                action.line,
                config.word_wrap.then_some(&mut state.height_table),
                &state.fold_map,
            );
            let line_y = rect.min.y + line_top;
            let btn_rect = egui::Rect::from_min_max(
                egui::pos2(btn_x_min, line_y),
                egui::pos2(btn_x_max, line_y + metrics.row_height),
            );
            if !viewport_rect.intersects(btn_rect) {
                continue;
            }
            let interact_rect = btn_rect.intersect(viewport_rect);
            let sense = if action.enabled {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            };
            let btn_resp = ui.interact(
                interact_rect,
                config.id.with(("gutter_action", action.index)),
                sense,
            );
            btn_resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, action.enabled, &action.tooltip)
            });
            if btn_resp.hovered() && action.enabled {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if btn_resp.clicked() && action.enabled {
                clicked_gutter_action = Some(action.index);
            }
            let pill_rect = egui::Rect::from_center_size(btn_rect.center(), egui::vec2(16.0, 16.0));
            let icon_color = if action.active {
                painter.rect_filled(pill_rect, 3.0, palette.tint(palette.accent, 45));
                palette.accent
            } else if btn_resp.hovered() && action.enabled {
                painter.rect_filled(pill_rect, 3.0, palette.tint(palette.accent, 35));
                palette.accent
            } else if action.enabled {
                if action.current {
                    palette.accent
                } else {
                    palette.weak
                }
            } else {
                palette.weak.gamma_multiply(0.5)
            };
            painter.text(
                btn_rect.center(),
                egui::Align2::CENTER_CENTER,
                crate::icons::PLAY,
                icon_font.clone(),
                icon_color,
            );
            btn_resp.on_hover_text(&action.tooltip);
        }

        // Fold chevrons share the 18px gutter slot with request PLAY buttons (never on the same line).
        if !state.folds_by_open.is_empty() {
            for &line in &visible_lines {
                let Some(fold) = state.folds_by_open.get(&line) else {
                    continue;
                };
                if config.gutter_actions.iter().any(|a| a.line == line) {
                    continue;
                }
                let line_top = metrics.line_top(
                    line,
                    config.word_wrap.then_some(&mut state.height_table),
                    &state.fold_map,
                );
                let line_y = rect.min.y + line_top;
                let btn_rect = egui::Rect::from_min_max(
                    egui::pos2(btn_x_min, line_y),
                    egui::pos2(btn_x_max, line_y + metrics.row_height),
                );
                if !viewport_rect.intersects(btn_rect) {
                    continue;
                }
                let collapsed = state.collapsed_folds.contains(&line);
                let hidden = fold.hidden_line_count();
                let noun = if hidden == 1 { "line" } else { "lines" };
                let label = if collapsed {
                    format!("Unfold line {}", line + 1)
                } else {
                    format!("Fold line {}", line + 1)
                };
                let tooltip = if collapsed {
                    format!("Unfold JSON ({hidden} {noun})")
                } else {
                    format!("Fold JSON ({hidden} {noun})")
                };
                let btn_resp = ui.interact(
                    btn_rect.intersect(viewport_rect),
                    config.id.with(("fold_chevron", line)),
                    egui::Sense::click(),
                );
                btn_resp
                    .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
                if btn_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if btn_resp.clicked() {
                    toggled_fold_line = Some(line);
                }
                let pill_rect =
                    egui::Rect::from_center_size(btn_rect.center(), egui::vec2(16.0, 16.0));
                if btn_resp.hovered() {
                    painter.rect_filled(pill_rect, 3.0, palette.surface_hover());
                }
                // Open folds stay out of the way until the pointer reaches the gutter.
                let shown = collapsed || btn_resp.has_focus() || gutter_hovered;
                let (glyph, color) = if collapsed {
                    (crate::icons::CHEVRON_RIGHT, palette.accent)
                } else if btn_resp.hovered() {
                    (crate::icons::CHEVRON_DOWN, palette.text)
                } else {
                    (crate::icons::CHEVRON_DOWN, palette.weak)
                };
                if shown {
                    painter.text(
                        btn_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        glyph,
                        icon_font.clone(),
                        color,
                    );
                }
                btn_resp.on_hover_text(tooltip);
            }
        }
    }

    for badge in &paint_result.fold_badges {
        if !viewport_rect.intersects(badge.rect) {
            continue;
        }
        let noun = if badge.hidden_count == 1 {
            "line"
        } else {
            "lines"
        };
        let badge_resp = ui.interact(
            badge.rect.intersect(viewport_rect),
            config.id.with(("fold_badge", badge.open_line)),
            egui::Sense::click(),
        );
        badge_resp.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                format!("Unfold {} {noun}", badge.hidden_count),
            )
        });
        if badge_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if badge_resp.clicked() {
            expand_badge_line = Some(badge.open_line);
        }
        badge_resp.on_hover_text(format!("Click to unfold ({} {noun})", badge.hidden_count));
    }

    if let Some(open_line) = toggled_fold_line {
        if state.toggle_fold(open_line) {
            state.clamp_caret_out_of_fold(buffer.text());
        }
        ui.ctx().request_repaint();
    } else if let Some(open_line) = expand_badge_line {
        state.expand_fold(open_line);
        ui.ctx().request_repaint();
    }

    response.widget_info(|| {
        egui::WidgetInfo::text_edit(ui.is_enabled(), buffer.text(), buffer.text(), "")
    });
    ui.ctx().accesskit_node_builder(response.id, |builder| {
        builder.set_role(egui::accesskit::Role::MultilineTextInput);
        builder.set_label(config.embedded.map_or("Code editor", |view| view.label));
        if read_only {
            builder.set_read_only();
        }
    });
    CodeEditorOutput {
        response,
        changed: input_result.changed,
        caret_rect: paint_result.caret_rect,
        hovered_byte,
        clicked_gutter_action,
        gutter: GutterGeometry {
            number_right: rect.left() + metrics.gutter_width
                - layout::GUTTER_RIGHT_PAD
                - metrics.gutter_action_width,
            text_left: rect.left() + metrics.text_x_offset,
        },
        hovered_marker_line,
    }
}

/// Options for rendering the retained code editor with tooltips, markers, and gutter actions.
pub struct CodeEditorOptions<'a> {
    pub id: egui::Id,
    pub highlight: crate::editor::EditorHighlightContext<'a>,
    pub variables: Option<&'a crate::variable_tooltip::LazyVariables>,
    pub line_markers: &'a [EditorLineMarker],
    pub gutter_actions: &'a [EditorGutterAction],
    pub active_lines: Option<Range<usize>>,
    pub suppress_completion_keys: bool,
    pub embedded: Option<EmbeddedView<'a>>,
}

/// Render the retained code editor with JS API / `.http` / `{{variable}}` hover tooltips
/// (used by Cards raw-fallback in `cards/mod.rs`).
pub fn show_with_tooltip(
    ui: &mut egui::Ui,
    buffer: &mut EditorBuffer,
    state: &mut CodeEditorState,
    id: egui::Id,
    highlight: crate::editor::EditorHighlightContext<'_>,
    variables: Option<&crate::variable_tooltip::LazyVariables>,
) -> CodeEditorOutput {
    show_with_options(
        ui,
        buffer,
        state,
        CodeEditorOptions {
            id,
            highlight,
            variables,
            line_markers: &[],
            gutter_actions: &[],
            active_lines: None,
            suppress_completion_keys: false,
            embedded: None,
        },
    )
}

/// Map a diagnostic/marker line onto the line where it is displayed: markers hidden
/// inside a collapsed fold surface on that fold's opener line.
pub(super) fn marker_display_line(
    fold_map: &reqdeck_core::code_editor::FoldMap,
    line: usize,
) -> usize {
    fold_map.enclosing_collapsed_opener(line).unwrap_or(line)
}

/// Render the retained code editor with hover tooltips, optional diagnostic/runtime line
/// markers, optional gutter action buttons, and optional key suppression while a floating
/// completion popup is open.
pub fn show_with_options(
    ui: &mut egui::Ui,
    buffer: &mut EditorBuffer,
    state: &mut CodeEditorState,
    options: CodeEditorOptions<'_>,
) -> CodeEditorOutput {
    let CodeEditorOptions {
        id,
        highlight,
        variables,
        line_markers,
        gutter_actions,
        active_lines,
        suppress_completion_keys,
        embedded,
    } = options;
    let syntax = buffer.syntax_kind();
    let current_file = buffer.path().to_path_buf();
    let responses = highlight
        .cached_responses
        .map(|cached_responses| ResponseHighlightContext {
            current_file: &current_file,
            cached_responses,
        });
    let config = CodeEditorConfig {
        id,
        syntax,
        #[cfg(test)]
        buffer_rev: buffer.revision(),
        known: highlight.known,
        known_rev: highlight.known_rev,
        responses,
        responses_rev: highlight.responses_rev,
        first_line_number: embedded.map_or(1, |view| view.first_line_number),
        min_gutter_digits: embedded.map_or(1, |view| view.last_line_number.to_string().len()),
        show_line_numbers: embedded.is_none_or(|view| view.show_line_numbers),
        word_wrap: highlight.word_wrap,
        line_markers,
        gutter_actions,
        active_lines,
        suppress_completion_keys,
        embedded,
    };
    let output = show(ui, buffer, state, &config);
    let mut tooltip_shown = false;
    if syntax == SyntaxKind::Js {
        tooltip_shown = crate::js_tooltip::show_for_byte(
            &output.response,
            buffer.text(),
            state.cache.spans(),
            output.hovered_byte,
        );
    } else {
        if let (Some(variables), Some(cached_responses)) = (variables, highlight.cached_responses) {
            let span = output
                .hovered_byte
                .and_then(|byte| state.cache.span_at_byte(byte));
            tooltip_shown = crate::variable_tooltip::show_for_span(
                &output.response,
                buffer.text(),
                span,
                crate::variable_tooltip::VariableTooltip {
                    variables,
                    file_source: buffer.text(),
                    current_file: buffer.path(),
                    cached_responses,
                },
            );
        }
        if !tooltip_shown && syntax == SyntaxKind::Http {
            tooltip_shown = crate::http_tooltip::show_for_byte(
                &output.response,
                buffer.text(),
                state.cache.spans(),
                output.hovered_byte,
            );
        }
    }

    if let Some((hovered_line, in_gutter)) = output.hovered_marker_line
        && (in_gutter || !tooltip_shown)
    {
        let matching: Vec<&EditorLineMarker> = line_markers
            .iter()
            .filter(|m| marker_display_line(&state.fold_map, m.line) == hovered_line)
            .collect();
        if !matching.is_empty() {
            let palette = crate::theme::Palette::of(ui.ctx());
            egui::Tooltip::always_open(
                ui.ctx().clone(),
                ui.layer_id(),
                id.with("line_marker_tooltip"),
                egui::PopupAnchor::Pointer,
            )
            .show(|ui| {
                ui.set_max_width(420.0);
                for (idx, marker) in matching.iter().enumerate() {
                    if idx > 0 {
                        ui.separator();
                    }
                    let (badge, color) = match marker.severity {
                        MarkerSeverity::Error => ("ERROR", palette.danger),
                        MarkerSeverity::Warning => ("WARN", palette.warning),
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new(badge).small().strong().color(color));
                        ui.label(&marker.message);
                    });
                }
            });
        }
    }
    output
}

/// Output from rendering a frame of the read-only retained code editor.
#[cfg(test)]
pub struct CodeEditorViewOutput {
    pub visible_lines: Range<usize>,
}

/// Render a read-only virtualized viewport of `text` using `egui::Painter` + per-line `Galley` cache.
#[cfg(test)]
fn show_readonly(
    ui: &mut egui::Ui,
    text: &str,
    line_index: &LineIndex,
    selection: Selection,
    cache: &mut LineGalleyCache,
    mut height_table: Option<&mut LineHeightTable>,
    config: &CodeEditorConfig<'_>,
) -> CodeEditorViewOutput {
    let font: FontId = egui::TextStyle::Monospace.resolve(ui.style());
    let dark = ui.visuals().dark_mode;
    let available = ui.available_size();

    let empty_fold_map = FoldMap::empty(line_index.line_count());
    let empty_folds = HashMap::new();
    let empty_collapsed = BTreeSet::new();
    cache.begin_frame();
    cache.sync_lex(LexRequest {
        text,
        buffer_rev: config.buffer_rev,
        syntax: config.syntax,
        known: config.known,
        known_rev: config.known_rev,
        responses: config.responses,
        responses_rev: config.responses_rev,
    });
    let metrics = sync_and_compute_metrics(
        ui,
        &SyncMetricsArgs {
            text,
            buffer_rev: config.buffer_rev,
            line_index,
            fold_map: &empty_fold_map,
            has_gutter_items: !config.gutter_actions.is_empty(),
            font: &font,
            dark,
            available_width: available.x,
            max_unwrapped_width: 0.0,
            config,
        },
        cache,
        height_table.as_deref_mut(),
    );

    let desired_size = egui::vec2(
        metrics.content_width.max(available.x),
        metrics.total_height.max(available.y),
    );
    let (rect, response) = ui.allocate_exact_size(desired_size, egui::Sense::click_and_drag());
    let viewport_rect = rect.intersect(ui.clip_rect());

    let local_y_min = (viewport_rect.top() - rect.top()).max(0.0);
    let local_y_max = (viewport_rect.bottom() - rect.top()).max(0.0);
    let mut visible_lines = Vec::new();
    metrics.visible_lines(
        local_y_min,
        local_y_max,
        height_table.as_deref_mut(),
        &empty_fold_map,
        &mut visible_lines,
    );

    let _ = paint_editor(
        ui,
        &PaintArgs {
            text,
            line_index,
            fold_map: &empty_fold_map,
            folds_by_open: &empty_folds,
            collapsed_folds: &empty_collapsed,
            font: &font,
            syntax: config.syntax,
            metrics: &metrics,
            viewport_rect,
            content_origin: rect.min,
            visible_lines: &visible_lines,
            selection: selection.clamp(text),
            show_line_numbers: config.show_line_numbers,
            show_active_line: true,
            focused: response.has_focus(),
            show_caret: response.has_focus(),
            ime_preedit: None::<ImePreedit<'_>>,
            line_markers: config.line_markers,
            active_lines: None,
        },
        cache,
        height_table,
    );

    let visible_range = visible_lines
        .first()
        .copied()
        .zip(visible_lines.last().copied())
        .map_or(0..0, |(s, e)| s..(e + 1));
    CodeEditorViewOutput {
        visible_lines: visible_range,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_editor::layout::{byte_to_rect, pos_to_byte, selection_rects};

    fn make_input(width: f32, height: f32) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, height),
            )),
            ..Default::default()
        }
    }

    #[test]
    fn ten_thousand_line_virtualization_shapes_only_visible_lines() {
        let mut text = String::with_capacity(200_000);
        for i in 0..10_000 {
            text.push_str(&format!("GET https://example.com/items/{i}\n"));
        }
        let line_index = LineIndex::from_text(&text);
        let mut cache = LineGalleyCache::default();
        let ctx = egui::Context::default();

        let config = CodeEditorConfig {
            id: egui::Id::unique("virt_10k"),
            syntax: SyntaxKind::Http,
            buffer_rev: 1,
            known: None,
            known_rev: Some(1),
            responses: None,
            responses_rev: Some(1),
            first_line_number: 1,
            min_gutter_digits: 4,
            show_line_numbers: true,
            word_wrap: false,
            line_markers: &[],
            gutter_actions: &[],
            active_lines: None,
            suppress_completion_keys: false,
            embedded: None,
        };

        // Frame 1: top of 10,000-line file in a 400x300 viewport.
        let mut visible_frame1 = 0..0;
        ctx.run_ui(make_input(400.0, 300.0), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let out = show_readonly(
                            ui,
                            &text,
                            &line_index,
                            Selection::collapsed(0),
                            &mut cache,
                            None,
                            &config,
                        );
                        visible_frame1 = out.visible_lines;
                    });
            });
        })
        .textures_delta
        .clear();

        assert_eq!(cache.lex_count, 1);
        assert!(
            cache.shape_count > 0 && cache.shape_count < 60,
            "expected only visible lines shaped, got shape_count={} (visible={visible_frame1:?})",
            cache.shape_count
        );
        let shapes_after_frame1 = cache.shape_count;

        // Frame 2: identical state -> zero re-lex and zero re-shape.
        ctx.run_ui(make_input(400.0, 300.0), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        show_readonly(
                            ui,
                            &text,
                            &line_index,
                            Selection::collapsed(0),
                            &mut cache,
                            None,
                            &config,
                        );
                    });
            });
        })
        .textures_delta
        .clear();

        assert_eq!(cache.lex_count, 1);
        assert_eq!(cache.shape_count, shapes_after_frame1);

        // Frame 3: scrolled deep into the file -> still 1 lex, bounded cache, only newly visible shaped.
        let mut visible_scrolled = 0..0;
        ctx.run_ui(make_input(400.0, 300.0), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .vertical_scroll_offset(80_000.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let out = show_readonly(
                            ui,
                            &text,
                            &line_index,
                            Selection::collapsed(0),
                            &mut cache,
                            None,
                            &config,
                        );
                        visible_scrolled = out.visible_lines;
                    });
            });
        })
        .textures_delta
        .clear();

        assert_eq!(cache.lex_count, 1);
        assert!(
            visible_scrolled.start > 1_000,
            "expected scrolled visible lines > 1000, got {visible_scrolled:?}"
        );
        assert!(
            cache.shape_count < shapes_after_frame1 + 60,
            "expected only newly visible lines shaped after scroll, got {}",
            cache.shape_count
        );
        assert!(cache.cached_line_count() <= 1024);
    }

    #[test]
    fn word_wrap_resize_reshapes_without_relexing() {
        let text = format!(
            "### Title\nGET https://example.com/{}\nX-End: 1\n",
            "a".repeat(260)
        );
        let line_index = LineIndex::from_text(&text);
        let mut cache = LineGalleyCache::default();
        let mut height_table = LineHeightTable::default();
        let ctx = egui::Context::default();

        let config = CodeEditorConfig {
            id: egui::Id::unique("wrap_resize"),
            syntax: SyntaxKind::Http,
            buffer_rev: 1,
            known: None,
            known_rev: Some(1),
            responses: None,
            responses_rev: Some(1),
            first_line_number: 1,
            min_gutter_digits: 1,
            show_line_numbers: true,
            word_wrap: true,
            line_markers: &[],
            gutter_actions: &[],
            active_lines: None,
            suppress_completion_keys: false,
            embedded: None,
        };

        ctx.run_ui(make_input(400.0, 300.0), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                show_readonly(
                    ui,
                    &text,
                    &line_index,
                    Selection::collapsed(0),
                    &mut cache,
                    Some(&mut height_table),
                    &config,
                );
            });
        })
        .textures_delta
        .clear();

        assert_eq!(cache.lex_count, 1);
        let h_at_400 = height_table.line_height(1);
        let h_line0 = height_table.line_height(0);
        assert!(
            h_at_400 > h_line0 * 1.5,
            "long line should wrap to multiple rows at width 400: line1={h_at_400}, line0={h_line0}"
        );

        // Resize narrower: re-shapes lines, does NOT re-lex.
        ctx.run_ui(make_input(220.0, 300.0), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                show_readonly(
                    ui,
                    &text,
                    &line_index,
                    Selection::collapsed(0),
                    &mut cache,
                    Some(&mut height_table),
                    &config,
                );
            });
        })
        .textures_delta
        .clear();

        assert_eq!(cache.lex_count, 1);
        let h_at_220 = height_table.line_height(1);
        assert!(
            h_at_220 > h_at_400,
            "narrower viewport should produce taller wrapped line: {h_at_220} vs {h_at_400}"
        );
    }

    #[test]
    fn utf8_hit_testing_and_multiline_selection_rects() {
        let text = "café\n\n世界🚀end";
        let line_index = LineIndex::from_text(text);
        let mut cache = LineGalleyCache::default();
        let ctx = egui::Context::default();

        let rocket_byte = "café\n\n世界".len();
        let mut round_trip_byte = 0;
        let mut gutter_hover = Some(999);
        let mut single_rects = Vec::new();
        let mut multi_rects = Vec::new();

        ctx.run_ui(make_input(400.0, 300.0), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let font = egui::TextStyle::Monospace.resolve(ui.style());
                let dark = ui.visuals().dark_mode;
                cache.begin_frame();
                cache.sync_lex(LexRequest {
                    text,
                    buffer_rev: 1,
                    syntax: SyntaxKind::Plain,
                    known: None,
                    known_rev: None,
                    responses: None,
                    responses_rev: None,
                });
                cache.sync_style(ui.ctx(), &font, dark, None, SyntaxKind::Plain);

                let empty_fold_map = FoldMap::empty(line_index.line_count());
                let metrics = EditorMetrics::compute(
                    ui,
                    &EditorMetricsInput {
                        font: &font,
                        line_count: line_index.line_count(),
                        first_line_number: 1,
                        min_gutter_digits: 2,
                        show_line_numbers: true,
                        has_gutter_actions: false,
                        word_wrap: false,
                        available_width: 400.0,
                        max_unwrapped_width: 0.0,
                    },
                    None,
                    &empty_fold_map,
                );
                let origin = egui::pos2(0.0, 0.0);
                let query = LayoutQuery {
                    text,
                    line_index: &line_index,
                    fold_map: &empty_fold_map,
                    font: &font,
                    dark,
                    syntax: SyntaxKind::Plain,
                    metrics: &metrics,
                    origin,
                };

                let caret = byte_to_rect(ui, &query, &mut cache, None, rocket_byte);
                round_trip_byte = pos_to_byte(
                    ui,
                    &query,
                    &mut cache,
                    None,
                    egui::pos2(caret.left() + 0.5, caret.center().y),
                );
                gutter_hover = hovered_byte_at_pos(
                    ui,
                    &query,
                    &mut cache,
                    None,
                    egui::pos2(4.0, caret.center().y),
                );

                single_rects = selection_rects(
                    ui,
                    &query,
                    &mut cache,
                    None,
                    Selection::new(0, "café".len()),
                    &[0, 1, 2],
                );
                multi_rects = selection_rects(
                    ui,
                    &query,
                    &mut cache,
                    None,
                    Selection::new(2, rocket_byte + 4),
                    &[0, 1, 2],
                );
            });
        })
        .textures_delta
        .clear();

        assert_eq!(round_trip_byte, rocket_byte);
        assert_eq!(gutter_hover, None);
        assert_eq!(single_rects.len(), 1);
        assert_eq!(
            multi_rects.len(),
            3,
            "expected 3 selection rects (line 0, empty line 1, line 2)"
        );
    }

    fn make_temp_buffer(name: &str, content: &str) -> (tempfile::TempDir, EditorBuffer) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(name), content).unwrap();
        let buffer = EditorBuffer::load(dir.path(), std::path::Path::new(name)).unwrap();
        (dir, buffer)
    }

    fn run_editor_frame(
        ctx: &egui::Context,
        buffer: &mut EditorBuffer,
        state: &mut CodeEditorState,
        id: egui::Id,
        events: Vec<egui::Event>,
        time: f64,
        request_focus: bool,
    ) -> (egui::FullOutput, bool, egui::Rect) {
        let mut input = make_input(480.0, 320.0);
        input.events = events;
        input.time = Some(time);
        let mut changed = false;
        let mut caret_rect = egui::Rect::NOTHING;
        let mut full = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                if request_focus {
                    state.request_focus = true;
                }
                let config = CodeEditorConfig {
                    id,
                    syntax: buffer.syntax_kind(),
                    buffer_rev: buffer.revision(),
                    known: None,
                    known_rev: Some(1),
                    responses: None,
                    responses_rev: Some(1),
                    first_line_number: 1,
                    min_gutter_digits: 2,
                    show_line_numbers: true,
                    word_wrap: false,
                    line_markers: &[],
                    gutter_actions: &[],
                    active_lines: None,
                    suppress_completion_keys: false,
                    embedded: None,
                };
                let out = show(ui, buffer, state, &config);
                changed = out.changed;
                caret_rect = out.caret_rect;
            });
        });
        full.textures_delta.clear();
        (full, changed, caret_rect)
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn interactive_typing_tab_enter_backspace_and_undo_redo() {
        let (_dir, mut buffer) = make_temp_buffer("edit.http", "");
        let mut state = CodeEditorState::new();
        let ctx = egui::Context::default();
        let id = egui::Id::unique("edit_test");

        // Frame 1: request focus; Frame 2: settle focus so egui registers the focus lock filter.
        run_editor_frame(&ctx, &mut buffer, &mut state, id, vec![], 1.0, true);
        run_editor_frame(&ctx, &mut buffer, &mut state, id, vec![], 1.05, false);

        // Frame 3: type "GET", Enter, Tab, "X".
        let (_, changed, _) = run_editor_frame(
            &ctx,
            &mut buffer,
            &mut state,
            id,
            vec![
                egui::Event::Text("GET".into()),
                key_event(egui::Key::Enter, egui::Modifiers::NONE),
                key_event(egui::Key::Tab, egui::Modifiers::NONE),
                egui::Event::Text("X".into()),
            ],
            1.1,
            false,
        );
        assert!(changed);
        assert_eq!(buffer.text(), "GET\n  X");
        assert!(buffer.is_dirty());

        // Frame 3: Backspace removes "X", then Ctrl+Z undoes backspace, then Ctrl+Shift+Z redoes it.
        run_editor_frame(
            &ctx,
            &mut buffer,
            &mut state,
            id,
            vec![key_event(egui::Key::Backspace, egui::Modifiers::NONE)],
            2.0,
            false,
        );
        assert_eq!(buffer.text(), "GET\n  ");

        let cmd = egui::Modifiers {
            command: true,
            ctrl: true,
            ..Default::default()
        };
        run_editor_frame(
            &ctx,
            &mut buffer,
            &mut state,
            id,
            vec![key_event(egui::Key::Z, cmd)],
            2.5,
            false,
        );
        assert_eq!(buffer.text(), "GET\n  X");

        let cmd_shift = egui::Modifiers { shift: true, ..cmd };
        run_editor_frame(
            &ctx,
            &mut buffer,
            &mut state,
            id,
            vec![key_event(egui::Key::Z, cmd_shift)],
            3.0,
            false,
        );
        assert_eq!(buffer.text(), "GET\n  ");
    }

    #[test]
    fn vertical_navigation_preserves_preferred_x_across_short_line() {
        let (_dir, mut buffer) = make_temp_buffer("nav.txt", "0123456789\nab\n0123456789");
        let mut state = CodeEditorState::new();
        let ctx = egui::Context::default();
        let id = egui::Id::unique("nav_test");

        state.jump_to(&buffer, 8, None, ScrollRequest::Minimal);
        run_editor_frame(&ctx, &mut buffer, &mut state, id, vec![], 1.0, true);

        // Down onto short line "ab" -> lands at end of line 1 (byte 13).
        run_editor_frame(
            &ctx,
            &mut buffer,
            &mut state,
            id,
            vec![key_event(egui::Key::ArrowDown, egui::Modifiers::NONE)],
            1.1,
            false,
        );
        assert_eq!(
            state
                .line_index
                .byte_to_line_col(buffer.text(), state.selection.head),
            (1, 2)
        );

        // Down again onto line 2 -> restores column ~8 via preferred_x.
        run_editor_frame(
            &ctx,
            &mut buffer,
            &mut state,
            id,
            vec![key_event(egui::Key::ArrowDown, egui::Modifiers::NONE)],
            1.2,
            false,
        );
        let (line, col) = state
            .line_index
            .byte_to_line_col(buffer.text(), state.selection.head);
        assert_eq!(line, 2);
        assert!(
            (7..=9).contains(&col),
            "expected column near 8 via preferred_x, got {col}"
        );
    }

    #[test]
    fn clipboard_copy_cut_paste_and_ime_flow() {
        let (_dir, mut buffer) = make_temp_buffer("clip.txt", "hello world");
        let mut state = CodeEditorState::new();
        let ctx = egui::Context::default();
        let id = egui::Id::unique("clip_test");

        state.jump_to(&buffer, 0, Some(5), ScrollRequest::Minimal);
        run_editor_frame(&ctx, &mut buffer, &mut state, id, vec![], 1.0, true);

        // Copy "hello"
        let (full, changed, _) = run_editor_frame(
            &ctx,
            &mut buffer,
            &mut state,
            id,
            vec![egui::Event::Copy],
            1.1,
            false,
        );
        assert!(!changed);
        assert!(full.platform_output.commands.iter().any(|cmd| matches!(
            cmd,
            egui::OutputCommand::CopyText(s) if s == "hello"
        )));

        // Cut "hello" + Paste "hi\r\nthere"
        let (full, changed, _) = run_editor_frame(
            &ctx,
            &mut buffer,
            &mut state,
            id,
            vec![egui::Event::Cut, egui::Event::Paste("hi\r\nthere".into())],
            1.2,
            false,
        );
        assert!(changed);
        assert_eq!(buffer.text(), "hi\nthere world");
        assert!(full.platform_output.commands.iter().any(|cmd| matches!(
            cmd,
            egui::OutputCommand::CopyText(s) if s == "hello"
        )));

        // IME preedit -> emits IMEOutput & sets preedit; IME commit -> inserts text and clears preedit.
        let (full, changed, _) = run_editor_frame(
            &ctx,
            &mut buffer,
            &mut state,
            id,
            vec![egui::Event::Ime(egui::ImeEvent::Preedit {
                text: "せかい".into(),
                active_range_chars: None,
            })],
            1.3,
            false,
        );
        assert!(!changed);
        assert_eq!(state.ime_preedit.as_deref(), Some("せかい"));
        assert!(full.platform_output.ime.is_some());

        let (_, changed, _) = run_editor_frame(
            &ctx,
            &mut buffer,
            &mut state,
            id,
            vec![egui::Event::Ime(egui::ImeEvent::Commit("世界".into()))],
            1.4,
            false,
        );
        assert!(changed);
        assert_eq!(state.ime_preedit, None);
        assert_eq!(buffer.text(), "hi\nthere世界 world");
    }

    #[test]
    fn external_buffer_mutation_resyncs_line_index_and_clamps_selection() {
        let (_dir, mut buffer) = make_temp_buffer("ext.http", "line one\nline two\nline three");
        let mut state = CodeEditorState::new();
        let ctx = egui::Context::default();
        let id = egui::Id::unique("ext_test");

        state.jump_to(&buffer, buffer.text().len(), None, ScrollRequest::Minimal);
        run_editor_frame(&ctx, &mut buffer, &mut state, id, vec![], 1.0, true);

        // External mutation shrinks the buffer dramatically.
        buffer.edit_text(|t| *t = "short".into());
        run_editor_frame(&ctx, &mut buffer, &mut state, id, vec![], 1.1, false);
        assert_eq!(state.line_index.line_count(), 1);
        assert_eq!(state.selection, Selection::collapsed(5));
    }
}
