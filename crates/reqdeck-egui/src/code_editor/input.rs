use crate::code_editor::{
    layout::{EditorMetrics, LayoutQuery, byte_to_rect, pos_to_byte},
    state::{CodeEditorState, DragMode, ScrollRequest},
};
use eframe::egui::{self, Event, FontId, ImeEvent, Key, Modifiers};
use reqdeck_core::{
    code_editor::{
        FoldMap, LineEditDelta, PairAction, PairPolicy, Selection, next_char_boundary, ops,
        prev_char_boundary,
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

/// Geometry, style, and behavior context for processing a frame of editor input.
pub(crate) struct InputContext<'a> {
    pub font: &'a FontId,
    pub dark: bool,
    pub syntax: SyntaxKind,
    pub metrics: &'a EditorMetrics,
    pub content_origin: egui::Pos2,
    pub viewport_rect: egui::Rect,
    pub suppress_completion_keys: bool,
    pub read_only: bool,
}

#[derive(Clone, Copy)]
struct FrameTime {
    now: f64,
    now_ms: u64,
}

impl<'a> InputContext<'a> {
    fn layout_query<'b>(
        &self,
        text: &'b str,
        line_index: &'b reqdeck_core::code_editor::LineIndex,
        fold_map: &'b FoldMap,
    ) -> LayoutQuery<'b>
    where
        'a: 'b,
    {
        LayoutQuery {
            text,
            line_index,
            fold_map,
            font: self.font,
            dark: self.dark,
            syntax: self.syntax,
            metrics: self.metrics,
            origin: self.content_origin,
        }
    }
}

/// Process pointer clicks/drags, focus lock, keyboard shortcuts, clipboard, and IME events.
pub(crate) fn handle_input(
    ui: &egui::Ui,
    response: &egui::Response,
    buffer: &mut EditorBuffer,
    state: &mut CodeEditorState,
    ctx: &InputContext<'_>,
) -> InputResult {
    let mut changed = false;
    let now = ui.input(|i| i.time);
    let time = FrameTime {
        now,
        now_ms: (now.max(0.0) * 1000.0) as u64,
    };

    handle_pointer_input(ui, response, buffer.text(), state, ctx, time.now);

    if !ui.memory(|m| m.has_focus(response.id)) {
        if state.ime_preedit.is_some() {
            state.ime_preedit = None;
            state.ime_interrupt = true;
        }
        return InputResult { changed };
    }

    let events = ui.input(|i| i.events.clone());
    for event in events {
        if ctx.read_only && !is_read_only_event(&event) {
            continue;
        }
        state.refresh_stale_folds(buffer);
        match event {
            Event::Copy => {
                if !state.selection.is_empty() {
                    let text = ops::selected_text(buffer, state.selection).to_owned();
                    ui.ctx().copy_text(text);
                }
            }
            Event::Cut => {
                if let Some(removed) = state.edit_ctx(buffer).cut(time.now_ms) {
                    ui.ctx().copy_text(removed);
                    finish_edit(state, buffer, time.now, &mut changed);
                }
            }
            Event::Paste(text) => {
                if state.edit_ctx(buffer).paste(&text, time.now_ms) {
                    finish_edit(state, buffer, time.now, &mut changed);
                }
            }
            Event::Text(text) => {
                handle_text_event(ui, buffer, state, ctx, &text, time, &mut changed);
            }
            Event::Ime(ime_event) => {
                handle_ime_event(buffer, state, ime_event, time, &mut changed);
            }
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                handle_key_event(ui, buffer, state, ctx, (key, modifiers), time, &mut changed);
            }
            _ => {}
        }
    }

    InputResult { changed }
}

/// Whether `event` only copies, selects, or moves the caret.
fn is_read_only_event(event: &Event) -> bool {
    match event {
        Event::Copy => true,
        Event::Key { key, modifiers, .. } => match key {
            Key::A => modifiers.command,
            Key::ArrowLeft
            | Key::ArrowRight
            | Key::ArrowUp
            | Key::ArrowDown
            | Key::Home
            | Key::End
            | Key::PageUp
            | Key::PageDown => true,
            _ => false,
        },
        _ => false,
    }
}

fn handle_pointer_input(
    ui: &egui::Ui,
    response: &egui::Response,
    text: &str,
    state: &mut CodeEditorState,
    ctx: &InputContext<'_>,
    now: f64,
) {
    // 1. Hover cursor icon (I-beam over text area, default arrow in gutter).
    if let Some(hover_pos) = response.hover_pos()
        && hover_pos.x >= ctx.content_origin.x + ctx.metrics.text_x_offset
    {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
    }

    // 2. Pointer clicks & drags.
    let pointer_pos = response
        .interact_pointer_pos()
        .or_else(|| ui.input(|i| i.pointer.interact_pos()));
    let Some(pos) = pointer_pos else {
        return;
    };
    let shift_held = ui.input(|i| i.modifiers.shift);

    if response.triple_clicked() {
        response.request_focus();
        let byte = pos_to_byte_from_state(ui, text, state, ctx, pos);
        let range = line_range_at(&state.line_index, byte);
        state.selection = Selection::new(range.start, range.end);
        state.drag_mode = DragMode::Line(range);
        on_pointer_selection(state, now);
    } else if response.double_clicked() {
        response.request_focus();
        let byte = pos_to_byte_from_state(ui, text, state, ctx, pos);
        let range = word_range_at(text, byte);
        state.selection = Selection::new(range.start, range.end);
        state.drag_mode = DragMode::Word(range);
        on_pointer_selection(state, now);
    } else if response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
        response.request_focus();
        let byte = pos_to_byte_from_state(ui, text, state, ctx, pos);
        state.selection = state.selection.move_to(byte, shift_held);
        state.drag_mode = DragMode::Char;
        on_pointer_selection(state, now);
    } else if response.dragged_by(egui::PointerButton::Primary) {
        let byte = pos_to_byte_from_state(ui, text, state, ctx, pos);
        match state.drag_mode.clone() {
            DragMode::Char => {
                state.selection.head = byte;
            }
            DragMode::Word(anchor_range) => {
                let word = word_range_at(text, byte);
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

fn handle_text_event(
    ui: &egui::Ui,
    buffer: &mut EditorBuffer,
    state: &mut CodeEditorState,
    ctx: &InputContext<'_>,
    text: &str,
    time: FrameTime,
    changed: &mut bool,
) {
    if text.is_empty() || text.chars().all(|c| c.is_control()) {
        return;
    }
    // Don't insert a literal space when Ctrl+Space triggers manual completion.
    if matches!(ctx.syntax, SyntaxKind::Js | SyntaxKind::Http)
        && text == " "
        && ui.input(|i| i.modifiers.ctrl && !i.modifiers.alt)
    {
        return;
    }
    state.ime_preedit = None;
    if text.chars().count() == 1
        && let Some(policy) = pair_policy(ctx.syntax, buffer.text(), state.selection.head)
    {
        let ch = text.chars().next().unwrap();
        match state
            .edit_ctx(buffer)
            .insert_pair_or_overtype(policy, ch, time.now_ms)
        {
            PairAction::Mutated => {
                finish_edit(state, buffer, time.now, changed);
                return;
            }
            PairAction::SkippedOver => {
                mark_nav_activity(state, time.now, true);
                return;
            }
            PairAction::NotHandled => {}
        }
    }
    if state.edit_ctx(buffer).insert_text(text, time.now_ms) {
        finish_edit(state, buffer, time.now, changed);
    }
}

fn handle_ime_event(
    buffer: &mut EditorBuffer,
    state: &mut CodeEditorState,
    ime_event: ImeEvent,
    time: FrameTime,
    changed: &mut bool,
) {
    match ime_event {
        ImeEvent::Preedit { text, .. } => {
            state.ime_preedit = (!text.is_empty()).then_some(text);
            state.last_activity_time = time.now;
            state.scroll_request = Some(ScrollRequest::Minimal);
        }
        ImeEvent::Commit(text) => {
            state.ime_preedit = None;
            if state.edit_ctx(buffer).insert_text(&text, time.now_ms) {
                finish_edit(state, buffer, time.now, changed);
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
                && state.edit_ctx(buffer).replace_range_with_selection(
                    start..end,
                    "",
                    Selection::collapsed(start),
                    time.now_ms,
                )
            {
                finish_edit(state, buffer, time.now, changed);
            }
        }
        #[allow(deprecated)]
        ImeEvent::Enabled => {}
        #[allow(deprecated)]
        ImeEvent::Disabled => {
            state.ime_preedit = None;
        }
    }
}

fn handle_key_event(
    ui: &egui::Ui,
    buffer: &mut EditorBuffer,
    state: &mut CodeEditorState,
    ctx: &InputContext<'_>,
    (key, modifiers): (Key, Modifiers),
    time: FrameTime,
    changed: &mut bool,
) {
    let FrameTime { now, now_ms } = time;
    if ctx.suppress_completion_keys
        && matches!(
            key,
            Key::ArrowUp | Key::ArrowDown | Key::Enter | Key::Tab | Key::Escape
        )
        && !modifiers.command
        && !modifiers.alt
    {
        return;
    }
    let cmd = modifiers.command;
    let shift = modifiers.shift;
    let alt = modifiers.alt;
    let word_mod = modifiers.ctrl || alt;

    match key {
        Key::Z if cmd && !alt => {
            let pending_delta = if shift {
                state.history.peek_redo().map(|entry| {
                    LineEditDelta::from_edit(
                        &state.line_index,
                        entry.range.clone(),
                        &entry.inserted,
                    )
                })
            } else {
                state.history.peek_undo().and_then(|entry| {
                    let post_end = entry.range.start.checked_add(entry.inserted.len())?;
                    Some(LineEditDelta::from_edit(
                        &state.line_index,
                        entry.range.start..post_end,
                        &entry.removed,
                    ))
                })
            };
            let restored = if shift {
                state.history.redo(buffer, &mut state.line_index)
            } else {
                state.history.undo(buffer, &mut state.line_index)
            };
            if let Some(sel) = restored {
                if let Some(delta) = pending_delta {
                    state.record_fold_edit(delta);
                }
                state.selection = sel;
                finish_edit(state, buffer, now, changed);
            }
        }
        Key::Y if cmd && !shift && !alt => {
            let pending_delta = state.history.peek_redo().map(|entry| {
                LineEditDelta::from_edit(&state.line_index, entry.range.clone(), &entry.inserted)
            });
            if let Some(sel) = state.history.redo(buffer, &mut state.line_index) {
                if let Some(delta) = pending_delta {
                    state.record_fold_edit(delta);
                }
                state.selection = sel;
                finish_edit(state, buffer, now, changed);
            }
        }
        // Shift turns `[` / `]` into `{` / `}` as the logical key on US layouts.
        Key::OpenBracket | Key::OpenCurlyBracket
            if cmd && shift && !alt && !ctx.suppress_completion_keys =>
        {
            let caret_line = state.line_index.byte_to_line(state.selection.head);
            if let Some(fold) = state
                .folds
                .iter()
                .copied()
                .filter(|fold| {
                    fold.open_line <= caret_line
                        && caret_line <= fold.close_line
                        && !state.collapsed_folds.contains(&fold.open_line)
                })
                .min_by_key(|fold| fold.close_line - fold.open_line)
            {
                state.collapse_fold(fold.open_line);
                state.clamp_caret_out_of_fold(buffer.text());
                state.last_activity_time = now;
                ui.ctx().request_repaint();
            }
        }
        Key::CloseBracket | Key::CloseCurlyBracket
            if cmd && shift && !alt && !ctx.suppress_completion_keys =>
        {
            let caret_line = state.line_index.byte_to_line(state.selection.head);
            let target = if state.collapsed_folds.contains(&caret_line) {
                Some(caret_line)
            } else {
                state
                    .fold_map
                    .enclosing_collapsed_opener(caret_line)
                    .or_else(|| {
                        // Collapsing from the closing line leaves the caret there.
                        state
                            .folds
                            .iter()
                            .find(|fold| {
                                fold.close_line == caret_line
                                    && state.collapsed_folds.contains(&fold.open_line)
                            })
                            .map(|fold| fold.open_line)
                    })
            };
            if let Some(open_line) = target {
                state.expand_fold(open_line);
                state.last_activity_time = now;
                ui.ctx().request_repaint();
            }
        }
        Key::A if cmd && !shift && !alt => {
            state.selection = select_all(buffer.text());
            state.history.break_group();
            state.preferred_x = None;
            state.last_activity_time = now;
        }
        Key::K if cmd && shift && !alt => {
            if state.edit_ctx(buffer).delete_line(now_ms) {
                finish_edit(state, buffer, now, changed);
            }
        }
        Key::Slash if cmd && !shift && !alt => {
            if state
                .edit_ctx(buffer)
                .toggle_line_comment(ctx.syntax, now_ms)
            {
                finish_edit(state, buffer, now, changed);
            }
        }
        Key::Enter if !cmd && !alt => {
            if state.edit_ctx(buffer).insert_newline_auto_indent(now_ms) {
                finish_edit(state, buffer, now, changed);
            }
        }
        Key::Tab if !cmd && !alt => {
            let mut edit = state.edit_ctx(buffer);
            let edited = if shift {
                edit.outdent_selection(now_ms)
            } else {
                edit.indent_selection(now_ms)
            };
            if edited {
                finish_edit(state, buffer, now, changed);
            }
        }
        Key::Backspace => {
            let edited = if word_mod {
                state.edit_ctx(buffer).delete_word_backward(now_ms)
            } else {
                let policy = pair_policy(ctx.syntax, buffer.text(), state.selection.head);
                let mut edit = state.edit_ctx(buffer);
                policy.is_some_and(|p| edit.backspace_pair(p, now_ms)) || edit.backspace(now_ms)
            };
            if edited {
                finish_edit(state, buffer, now, changed);
            }
        }
        Key::Delete => {
            let mut edit = state.edit_ctx(buffer);
            let edited = if word_mod {
                edit.delete_word_forward(now_ms)
            } else {
                edit.delete_forward(now_ms)
            };
            if edited {
                finish_edit(state, buffer, now, changed);
            }
        }
        Key::ArrowLeft => {
            state.selection = if modifiers.mac_cmd {
                move_line_start(buffer.text(), &state.line_index, state.selection, shift)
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
                move_line_start(buffer.text(), &state.line_index, state.selection, shift)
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
            let page_delta = (ctx.viewport_rect.height() * 0.9).max(ctx.metrics.row_height);
            let delta_y = match key {
                Key::ArrowUp => -ctx.metrics.row_height,
                Key::ArrowDown => ctx.metrics.row_height,
                Key::PageUp => -page_delta,
                Key::PageDown => page_delta,
                _ => 0.0,
            };
            move_vertical(ui, buffer.text(), state, ctx, delta_y, shift);
            mark_nav_activity(state, now, false);
        }
        _ => {}
    }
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

fn pair_policy(syntax: SyntaxKind, text: &str, cursor_byte: usize) -> Option<PairPolicy> {
    match syntax {
        SyntaxKind::Js => Some(PairPolicy::Js),
        SyntaxKind::Http => Some(PairPolicy::Http {
            in_json_body: reqdeck_core::http_lang::is_cursor_in_json_body(text, cursor_byte),
        }),
        _ => None,
    }
}

fn finish_edit(state: &mut CodeEditorState, buffer: &EditorBuffer, now: f64, changed: &mut bool) {
    state.apply_pending_fold_edits();
    state.mark_folds_stale();
    state.record_internal_rev(buffer);
    state.request_reveal_byte(state.selection.head);
    state.preferred_x = None;
    state.last_activity_time = now;
    state.scroll_request = Some(ScrollRequest::Minimal);
    *changed = true;
}

fn mark_nav_activity(state: &mut CodeEditorState, now: f64, clear_preferred_x: bool) {
    state.history.break_group();
    state.reveal_byte(state.selection.head);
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

fn pos_to_byte_from_state(
    ui: &egui::Ui,
    text: &str,
    state: &mut CodeEditorState,
    ctx: &InputContext<'_>,
    pos: egui::Pos2,
) -> usize {
    let query = ctx.layout_query(text, &state.line_index, &state.fold_map);
    let table = ctx.metrics.wrap_width.map(|_| &mut state.height_table);
    pos_to_byte(ui, &query, &mut state.cache, table, pos)
}

fn move_vertical(
    ui: &egui::Ui,
    text: &str,
    state: &mut CodeEditorState,
    ctx: &InputContext<'_>,
    delta_y: f32,
    extend: bool,
) {
    let caret_rect = {
        let query = ctx.layout_query(text, &state.line_index, &state.fold_map);
        let table = ctx.metrics.wrap_width.map(|_| &mut state.height_table);
        byte_to_rect(ui, &query, &mut state.cache, table, state.selection.head)
    };

    let target_x = *state.preferred_x.get_or_insert(caret_rect.left());
    let target_y = caret_rect.center().y + delta_y;

    let next_byte = if target_y < ctx.content_origin.y {
        0
    } else if target_y >= ctx.content_origin.y + ctx.metrics.total_height {
        text.len()
    } else {
        pos_to_byte_from_state(ui, text, state, ctx, egui::pos2(target_x, target_y))
    };
    state.selection = state.selection.move_to(next_byte, extend);
}
