use crate::code_editor::{
    layout::{EditorMetrics, LayoutQuery, byte_to_rect, pos_to_byte},
    state::{CodeEditorState, DragMode, ScrollRequest},
};
use eframe::egui::{self, Event, FontId, ImeEvent, Key};
use reqdeck_core::{
    code_editor::{
        Selection, next_char_boundary, ops, prev_char_boundary,
        selection::{
            line_range_at, move_doc_end, move_doc_start, move_left, move_line_end, move_line_start,
            move_right, move_word_left, move_word_right, select_all, word_range_at,
        },
    },
    editor::{EditorBuffer, SyntaxKind},
};
use std::ops::Range;

/// Result of processing pointer, keyboard, clipboard, and IME input for one frame.
pub struct InputResult {
    pub changed: bool,
}

/// Process pointer clicks/drags, focus lock, keyboard shortcuts, clipboard, and IME events.
#[allow(clippy::too_many_arguments)]
pub fn handle_input(
    ui: &egui::Ui,
    response: &egui::Response,
    buffer: &mut EditorBuffer,
    state: &mut CodeEditorState,
    font: &FontId,
    dark: bool,
    syntax: SyntaxKind,
    metrics: &EditorMetrics,
    content_origin: egui::Pos2,
    viewport_rect: egui::Rect,
    suppress_completion_keys: bool,
) -> InputResult {
    let mut changed = false;
    let now = ui.input(|i| i.time);
    let now_ms = (now.max(0.0) * 1000.0) as u64;
    let shift_held = ui.input(|i| i.modifiers.shift);

    // 1. Hover cursor icon (I-beam over text area, default arrow in gutter).
    if let Some(hover_pos) = response.hover_pos()
        && hover_pos.x >= content_origin.x + metrics.text_x_offset
    {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
    }

    // 2. Pointer clicks & drags.
    let pointer_pos = response
        .interact_pointer_pos()
        .or_else(|| ui.input(|i| i.pointer.interact_pos()));

    if let Some(pos) = pointer_pos {
        if response.triple_clicked() {
            response.request_focus();
            let byte = pos_to_byte_from_state(
                ui,
                buffer.text(),
                state,
                font,
                dark,
                syntax,
                metrics,
                content_origin,
                pos,
            );
            let range = line_range_at(&state.line_index, byte);
            state.selection = Selection::new(range.start, range.end);
            state.drag_mode = DragMode::Line(range);
            on_pointer_selection(state, now);
        } else if response.double_clicked() {
            response.request_focus();
            let byte = pos_to_byte_from_state(
                ui,
                buffer.text(),
                state,
                font,
                dark,
                syntax,
                metrics,
                content_origin,
                pos,
            );
            let range = word_range_at(buffer.text(), byte);
            state.selection = Selection::new(range.start, range.end);
            state.drag_mode = DragMode::Word(range);
            on_pointer_selection(state, now);
        } else if response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed())
        {
            response.request_focus();
            let byte = pos_to_byte_from_state(
                ui,
                buffer.text(),
                state,
                font,
                dark,
                syntax,
                metrics,
                content_origin,
                pos,
            );
            state.selection = state.selection.move_to(byte, shift_held);
            state.drag_mode = DragMode::Char;
            on_pointer_selection(state, now);
        } else if response.dragged_by(egui::PointerButton::Primary) {
            let byte = pos_to_byte_from_state(
                ui,
                buffer.text(),
                state,
                font,
                dark,
                syntax,
                metrics,
                content_origin,
                pos,
            );
            match state.drag_mode.clone() {
                DragMode::Char => {
                    state.selection.head = byte;
                }
                DragMode::Word(anchor_range) => {
                    let word = word_range_at(buffer.text(), byte);
                    state.selection = union_drag_range(&anchor_range, &word);
                }
                DragMode::Line(anchor_range) => {
                    let line = line_range_at(&state.line_index, byte);
                    state.selection = union_drag_range(&anchor_range, &line);
                }
            }
            state.preferred_x = None;
            state.last_activity_time = now;
            state.scroll_request = Some(ScrollRequest::Minimal);
        }
    }

    if !ui.memory(|m| m.has_focus(response.id)) {
        if state.ime_preedit.is_some() {
            state.ime_preedit = None;
            state.ime_interrupt = true;
        }
        return InputResult { changed };
    }

    // 3. Keyboard, clipboard, and IME events.
    let events = ui.input(|i| i.events.clone());
    for event in events {
        match event {
            Event::Copy => {
                if !state.selection.is_empty() {
                    let text = ops::selected_text(buffer, state.selection).to_owned();
                    ui.ctx().copy_text(text);
                }
            }
            Event::Cut => {
                if let Some(removed) = ops::cut(
                    buffer,
                    &mut state.line_index,
                    &mut state.selection,
                    &mut state.history,
                    now_ms,
                ) {
                    ui.ctx().copy_text(removed);
                    state.record_internal_rev(buffer);
                    mark_edit_activity(state, now);
                    changed = true;
                }
            }
            Event::Paste(text) => {
                if ops::paste(
                    buffer,
                    &mut state.line_index,
                    &mut state.selection,
                    &mut state.history,
                    &text,
                    now_ms,
                ) {
                    state.record_internal_rev(buffer);
                    mark_edit_activity(state, now);
                    changed = true;
                }
            }
            Event::Text(text) => {
                if text.is_empty() || text.chars().all(|c| c.is_control()) {
                    continue;
                }
                // Don't insert a literal space when Ctrl+Space triggers manual completion.
                if matches!(syntax, SyntaxKind::Js | SyntaxKind::Http)
                    && text == " "
                    && ui.input(|i| i.modifiers.ctrl && !i.modifiers.alt)
                {
                    continue;
                }
                state.ime_preedit = None;
                if matches!(syntax, SyntaxKind::Js | SyntaxKind::Http) && text.chars().count() == 1
                {
                    let ch = text.chars().next().unwrap();
                    let action = if syntax == SyntaxKind::Js {
                        ops::insert_pair_or_overtype(
                            buffer,
                            &mut state.line_index,
                            &mut state.selection,
                            &mut state.history,
                            ch,
                            now_ms,
                        )
                    } else {
                        let in_json = reqdeck_core::http_lang::is_cursor_in_json_body(
                            buffer.text(),
                            state.selection.head,
                        );
                        ops::insert_http_pair_or_overtype(
                            buffer,
                            &mut state.line_index,
                            &mut state.selection,
                            &mut state.history,
                            ch,
                            in_json,
                            now_ms,
                        )
                    };
                    match action {
                        ops::PairAction::Mutated => {
                            state.record_internal_rev(buffer);
                            mark_edit_activity(state, now);
                            changed = true;
                            continue;
                        }
                        ops::PairAction::SkippedOver => {
                            mark_nav_activity(state, now, true);
                            continue;
                        }
                        ops::PairAction::NotHandled => {}
                    }
                }
                if ops::insert_text(
                    buffer,
                    &mut state.line_index,
                    &mut state.selection,
                    &mut state.history,
                    &text,
                    now_ms,
                ) {
                    state.record_internal_rev(buffer);
                    mark_edit_activity(state, now);
                    changed = true;
                }
            }
            Event::Ime(ime_event) => match ime_event {
                ImeEvent::Preedit { text, .. } => {
                    state.ime_preedit = (!text.is_empty()).then_some(text);
                    state.last_activity_time = now;
                    state.scroll_request = Some(ScrollRequest::Minimal);
                }
                ImeEvent::Commit(text) => {
                    state.ime_preedit = None;
                    if ops::insert_text(
                        buffer,
                        &mut state.line_index,
                        &mut state.selection,
                        &mut state.history,
                        &text,
                        now_ms,
                    ) {
                        state.record_internal_rev(buffer);
                        mark_edit_activity(state, now);
                        changed = true;
                    }
                }
                ImeEvent::DeleteSurrounding {
                    before_chars,
                    after_chars,
                } => {
                    state.ime_preedit = None;
                    let head = state.selection.clamp(buffer.text()).head;
                    let mut start = head;
                    for _ in 0..before_chars {
                        start = prev_char_boundary(buffer.text(), start);
                    }
                    let mut end = head;
                    for _ in 0..after_chars {
                        end = next_char_boundary(buffer.text(), end);
                    }
                    if start < end
                        && ops::replace_range_with_selection(
                            buffer,
                            &mut state.line_index,
                            &mut state.selection,
                            &mut state.history,
                            start..end,
                            "",
                            Selection::collapsed(start),
                            now_ms,
                        )
                    {
                        state.record_internal_rev(buffer);
                        mark_edit_activity(state, now);
                        changed = true;
                    }
                }
                #[allow(deprecated)]
                ImeEvent::Enabled => {}
                #[allow(deprecated)]
                ImeEvent::Disabled => {
                    state.ime_preedit = None;
                }
            },
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                if suppress_completion_keys
                    && matches!(
                        key,
                        Key::ArrowUp | Key::ArrowDown | Key::Enter | Key::Tab | Key::Escape
                    )
                    && !modifiers.command
                    && !modifiers.alt
                {
                    continue;
                }
                let cmd = modifiers.command;
                let shift = modifiers.shift;
                let alt = modifiers.alt;
                let word_mod = modifiers.ctrl || alt;

                match key {
                    Key::Z if cmd && !alt => {
                        let restored = if shift {
                            state.history.redo(buffer, &mut state.line_index)
                        } else {
                            state.history.undo(buffer, &mut state.line_index)
                        };
                        if let Some(sel) = restored {
                            state.selection = sel;
                            state.record_internal_rev(buffer);
                            mark_edit_activity(state, now);
                            changed = true;
                        }
                    }
                    Key::Y if cmd && !shift && !alt => {
                        if let Some(sel) = state.history.redo(buffer, &mut state.line_index) {
                            state.selection = sel;
                            state.record_internal_rev(buffer);
                            mark_edit_activity(state, now);
                            changed = true;
                        }
                    }
                    Key::A if cmd && !shift && !alt => {
                        state.selection = select_all(buffer.text());
                        state.history.break_group();
                        state.preferred_x = None;
                        state.last_activity_time = now;
                    }
                    Key::K if cmd && shift && !alt => {
                        if ops::delete_line(
                            buffer,
                            &mut state.line_index,
                            &mut state.selection,
                            &mut state.history,
                            now_ms,
                        ) {
                            state.record_internal_rev(buffer);
                            mark_edit_activity(state, now);
                            changed = true;
                        }
                    }
                    Key::Slash if cmd && !shift && !alt => {
                        if ops::toggle_line_comment(
                            buffer,
                            &mut state.line_index,
                            &mut state.selection,
                            &mut state.history,
                            syntax,
                            now_ms,
                        ) {
                            state.record_internal_rev(buffer);
                            mark_edit_activity(state, now);
                            changed = true;
                        }
                    }
                    Key::Enter if !cmd && !alt => {
                        if ops::insert_newline_auto_indent(
                            buffer,
                            &mut state.line_index,
                            &mut state.selection,
                            &mut state.history,
                            now_ms,
                        ) {
                            state.record_internal_rev(buffer);
                            mark_edit_activity(state, now);
                            changed = true;
                        }
                    }
                    Key::Tab if !cmd && !alt => {
                        let edited = if shift {
                            ops::outdent_selection(
                                buffer,
                                &mut state.line_index,
                                &mut state.selection,
                                &mut state.history,
                                now_ms,
                            )
                        } else {
                            ops::indent_selection(
                                buffer,
                                &mut state.line_index,
                                &mut state.selection,
                                &mut state.history,
                                now_ms,
                            )
                        };
                        if edited {
                            state.record_internal_rev(buffer);
                            mark_edit_activity(state, now);
                            changed = true;
                        }
                    }
                    Key::Backspace => {
                        let edited = if word_mod {
                            ops::delete_word_backward(
                                buffer,
                                &mut state.line_index,
                                &mut state.selection,
                                &mut state.history,
                                now_ms,
                            )
                        } else {
                            let paired = match syntax {
                                SyntaxKind::Js => ops::backspace_pair(
                                    buffer,
                                    &mut state.line_index,
                                    &mut state.selection,
                                    &mut state.history,
                                    now_ms,
                                ),
                                SyntaxKind::Http => {
                                    let in_json = reqdeck_core::http_lang::is_cursor_in_json_body(
                                        buffer.text(),
                                        state.selection.head,
                                    );
                                    ops::backspace_http_pair(
                                        buffer,
                                        &mut state.line_index,
                                        &mut state.selection,
                                        &mut state.history,
                                        in_json,
                                        now_ms,
                                    )
                                }
                                _ => false,
                            };
                            paired
                                || ops::backspace(
                                    buffer,
                                    &mut state.line_index,
                                    &mut state.selection,
                                    &mut state.history,
                                    now_ms,
                                )
                        };
                        if edited {
                            state.record_internal_rev(buffer);
                            mark_edit_activity(state, now);
                            changed = true;
                        }
                    }
                    Key::Delete => {
                        let edited = if word_mod {
                            ops::delete_word_forward(
                                buffer,
                                &mut state.line_index,
                                &mut state.selection,
                                &mut state.history,
                                now_ms,
                            )
                        } else {
                            ops::delete_forward(
                                buffer,
                                &mut state.line_index,
                                &mut state.selection,
                                &mut state.history,
                                now_ms,
                            )
                        };
                        if edited {
                            state.record_internal_rev(buffer);
                            mark_edit_activity(state, now);
                            changed = true;
                        }
                    }
                    Key::ArrowLeft => {
                        state.selection = if modifiers.mac_cmd {
                            move_line_start(
                                buffer.text(),
                                &state.line_index,
                                state.selection,
                                shift,
                            )
                        } else if word_mod {
                            move_word_left(buffer.text(), state.selection, shift)
                        } else {
                            move_left(buffer.text(), state.selection, shift)
                        };
                        mark_nav_activity(state, now, true);
                    }
                    Key::ArrowRight => {
                        state.selection = if modifiers.mac_cmd {
                            move_line_end(buffer.text(), &state.line_index, state.selection, shift)
                        } else if word_mod {
                            move_word_right(buffer.text(), state.selection, shift)
                        } else {
                            move_right(buffer.text(), state.selection, shift)
                        };
                        mark_nav_activity(state, now, true);
                    }
                    Key::Home => {
                        state.selection = if cmd {
                            move_doc_start(state.selection, shift)
                        } else {
                            move_line_start(
                                buffer.text(),
                                &state.line_index,
                                state.selection,
                                shift,
                            )
                        };
                        mark_nav_activity(state, now, true);
                    }
                    Key::End => {
                        state.selection = if cmd {
                            move_doc_end(buffer.text(), state.selection, shift)
                        } else {
                            move_line_end(buffer.text(), &state.line_index, state.selection, shift)
                        };
                        mark_nav_activity(state, now, true);
                    }
                    Key::ArrowUp if cmd => {
                        state.selection = move_doc_start(state.selection, shift);
                        mark_nav_activity(state, now, true);
                    }
                    Key::ArrowDown if cmd => {
                        state.selection = move_doc_end(buffer.text(), state.selection, shift);
                        mark_nav_activity(state, now, true);
                    }
                    Key::ArrowUp | Key::ArrowDown | Key::PageUp | Key::PageDown => {
                        let page_delta = (viewport_rect.height() * 0.9).max(metrics.row_height);
                        let delta_y = match key {
                            Key::ArrowUp => -metrics.row_height,
                            Key::ArrowDown => metrics.row_height,
                            Key::PageUp => -page_delta,
                            Key::PageDown => page_delta,
                            _ => 0.0,
                        };
                        move_vertical(
                            ui,
                            buffer.text(),
                            state,
                            font,
                            dark,
                            syntax,
                            metrics,
                            content_origin,
                            delta_y,
                            shift,
                        );
                        mark_nav_activity(state, now, false);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    InputResult { changed }
}

fn on_pointer_selection(state: &mut CodeEditorState, now: f64) {
    state.history.break_group();
    state.preferred_x = None;
    if state.ime_preedit.is_some() {
        state.ime_preedit = None;
        state.ime_interrupt = true;
    }
    state.last_activity_time = now;
    state.scroll_request = Some(ScrollRequest::Minimal);
}

fn mark_edit_activity(state: &mut CodeEditorState, now: f64) {
    state.preferred_x = None;
    state.last_activity_time = now;
    state.scroll_request = Some(ScrollRequest::Minimal);
}

fn mark_nav_activity(state: &mut CodeEditorState, now: f64, clear_preferred_x: bool) {
    state.history.break_group();
    if clear_preferred_x {
        state.preferred_x = None;
    }
    state.last_activity_time = now;
    state.scroll_request = Some(ScrollRequest::Minimal);
}

fn union_drag_range(anchor_range: &Range<usize>, current_range: &Range<usize>) -> Selection {
    if current_range.start < anchor_range.start {
        Selection::new(anchor_range.end, current_range.start)
    } else {
        Selection::new(anchor_range.start, current_range.end)
    }
}

#[allow(clippy::too_many_arguments)]
fn pos_to_byte_from_state(
    ui: &egui::Ui,
    text: &str,
    state: &mut CodeEditorState,
    font: &FontId,
    dark: bool,
    syntax: SyntaxKind,
    metrics: &EditorMetrics,
    content_origin: egui::Pos2,
    pos: egui::Pos2,
) -> usize {
    let query = LayoutQuery {
        text,
        line_index: &state.line_index,
        font,
        dark,
        syntax,
        metrics,
        origin: content_origin,
    };
    let table = metrics.wrap_width.map(|_| &mut state.height_table);
    pos_to_byte(ui, &query, &mut state.cache, table, pos)
}

#[allow(clippy::too_many_arguments)]
fn move_vertical(
    ui: &egui::Ui,
    text: &str,
    state: &mut CodeEditorState,
    font: &FontId,
    dark: bool,
    syntax: SyntaxKind,
    metrics: &EditorMetrics,
    content_origin: egui::Pos2,
    delta_y: f32,
    extend: bool,
) {
    let caret_rect = {
        let query = LayoutQuery {
            text,
            line_index: &state.line_index,
            font,
            dark,
            syntax,
            metrics,
            origin: content_origin,
        };
        let table = metrics.wrap_width.map(|_| &mut state.height_table);
        byte_to_rect(ui, &query, &mut state.cache, table, state.selection.head)
    };

    let target_x = *state.preferred_x.get_or_insert(caret_rect.left());
    let target_y = caret_rect.center().y + delta_y;

    let next_byte = if target_y < content_origin.y {
        0
    } else if target_y >= content_origin.y + metrics.total_height {
        text.len()
    } else {
        pos_to_byte_from_state(
            ui,
            text,
            state,
            font,
            dark,
            syntax,
            metrics,
            content_origin,
            egui::pos2(target_x, target_y),
        )
    };
    state.selection = state.selection.move_to(next_byte, extend);
}
