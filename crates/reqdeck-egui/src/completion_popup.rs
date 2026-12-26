use crate::{
    code_editor::{CodeEditorOutput, state::CodeEditorState},
    theme::Palette,
};
use eframe::egui::{self, Key};
use reqdeck_core::{
    code_editor::Selection,
    editor::EditorBuffer,
    script::complete::{
        CompletionContext, CompletionItem, CompletionKind, complete, should_auto_trigger,
    },
};
use std::{
    ops::Range,
    path::{Path, PathBuf},
};

const POPUP_WIDTH: f32 = 340.0;
const POPUP_MAX_LIST_HEIGHT: f32 = 210.0;
const POPUP_ESTIMATED_HEIGHT: f32 = 270.0;

/// Floating caret-anchored autocomplete state for Raw-mode JS editing.
#[derive(Default)]
pub struct CompletionPopupState {
    active: bool,
    buffer_path: PathBuf,
    selected_index: usize,
    scroll_to_selected: bool,
    items: Vec<CompletionItem>,
    replace_range: Range<usize>,
    dismissed_at_byte: Option<usize>,
}

impl CompletionPopupState {
    pub fn is_active_for(&self, path: &Path) -> bool {
        self.active && !self.items.is_empty() && self.buffer_path == path
    }

    pub fn close(&mut self) {
        self.active = false;
        self.items.clear();
        self.selected_index = 0;
        self.scroll_to_selected = false;
    }

    #[cfg(test)]
    pub fn items(&self) -> &[CompletionItem] {
        &self.items
    }

    #[cfg(test)]
    pub fn selected_index(&self) -> usize {
        self.selected_index
    }

    /// Process completion navigation/acceptance/trigger keys before `code_editor::show` runs.
    ///
    /// Returns `true` if a completion item was accepted and mutated `buffer`.
    pub fn handle_keys_before_editor(
        &mut self,
        ctx: &egui::Context,
        editor_id: egui::Id,
        buffer: &mut EditorBuffer,
        editor_state: &mut CodeEditorState,
        comp_ctx: CompletionContext<'_>,
    ) -> bool {
        if self.active && self.buffer_path != buffer.path() {
            self.close();
        }
        let editor_focused = ctx.memory(|m| m.has_focus(editor_id));
        let now_ms = (ctx.input(|i| i.time).max(0.0) * 1000.0) as u64;

        // Manual trigger: Ctrl+Space opens completions even on a 0-char prefix.
        let manual_trigger = editor_focused
            && ctx.input(|i| {
                i.events.iter().any(|ev| {
                    matches!(
                        ev,
                        egui::Event::Key {
                            key: Key::Space,
                            pressed: true,
                            modifiers,
                            ..
                        } if modifiers.ctrl && !modifiers.alt
                    )
                })
            });

        if manual_trigger {
            self.dismissed_at_byte = None;
            self.refresh(buffer, editor_state, comp_ctx);
            return false;
        }

        if !self.is_active_for(buffer.path()) {
            return false;
        }

        let mut move_delta: isize = 0;
        let mut accept = false;
        let mut dismiss = false;

        ctx.input(|i| {
            for ev in &i.events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = ev
                    && !modifiers.command
                    && !modifiers.alt
                {
                    match key {
                        Key::ArrowDown => move_delta += 1,
                        Key::ArrowUp => move_delta -= 1,
                        Key::Tab | Key::Enter => accept = true,
                        Key::Escape => dismiss = true,
                        _ => {}
                    }
                }
            }
        });

        if dismiss {
            self.dismissed_at_byte = Some(editor_state.selection.head);
            editor_state.request_focus = true;
            self.close();
            return false;
        }

        if move_delta != 0 && !self.items.is_empty() {
            let len = self.items.len() as isize;
            self.selected_index =
                (self.selected_index as isize + move_delta).rem_euclid(len) as usize;
            self.scroll_to_selected = true;
        }

        if accept {
            return self.accept_selected(buffer, editor_state, now_ms);
        }

        false
    }

    /// Update completion state after `code_editor::show` has processed this frame's edits.
    pub fn update_after_editor(
        &mut self,
        buffer: &EditorBuffer,
        editor_state: &CodeEditorState,
        output: &CodeEditorOutput,
        comp_ctx: CompletionContext<'_>,
    ) {
        if self.active && self.buffer_path != buffer.path() {
            self.close();
        }
        if !output.response.has_focus() {
            if !self.active {
                return;
            }
            // Keep open only if pointer is interacting with the popup itself (handled in show_popup).
            return;
        }

        let caret = editor_state.selection.head;

        if output.changed {
            self.dismissed_at_byte = None;
            if editor_state.selection.is_empty()
                && (self.is_active_for(buffer.path())
                    || should_auto_trigger(buffer.text(), caret, editor_state.cache.spans()))
            {
                self.refresh(buffer, editor_state, comp_ctx);
            } else {
                self.close();
            }
            return;
        }

        if self.is_active_for(buffer.path())
            && (!editor_state.selection.is_empty()
                || caret < self.replace_range.start
                || caret > self.replace_range.end)
        {
            self.close();
        }
    }

    /// Render the floating caret-anchored popup. Returns `true` if the user clicked an item.
    pub fn show_popup(
        &mut self,
        ctx: &egui::Context,
        caret_rect: egui::Rect,
        buffer: &mut EditorBuffer,
        editor_state: &mut CodeEditorState,
    ) -> bool {
        if !self.is_active_for(buffer.path()) {
            return false;
        }

        let screen = ctx.content_rect();
        let space_below = screen.bottom() - caret_rect.bottom();
        let pos_y = if space_below >= POPUP_ESTIMATED_HEIGHT
            || space_below >= caret_rect.top() - screen.top()
        {
            caret_rect.bottom() + 2.0
        } else {
            (caret_rect.top() - POPUP_ESTIMATED_HEIGHT - 2.0).max(screen.top() + 4.0)
        };
        let pos_x = caret_rect.left().clamp(
            screen.left() + 4.0,
            (screen.right() - POPUP_WIDTH - 4.0).max(screen.left() + 4.0),
        );

        let palette = Palette::of(ctx);
        let now_ms = (ctx.input(|i| i.time).max(0.0) * 1000.0) as u64;
        let mut clicked_index: Option<usize> = None;

        let area_resp = egui::Area::new(egui::Id::unique("js_completion_popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(pos_x, pos_y))
            .interactable(true)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .fill(palette.panel)
                    .stroke(egui::Stroke::new(1.0, palette.border))
                    .inner_margin(egui::Margin::same(4))
                    .show(ui, |ui| {
                        ui.set_width(POPUP_WIDTH);
                        egui::ScrollArea::vertical()
                            .max_height(POPUP_MAX_LIST_HEIGHT)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                for (idx, item) in self.items.iter().enumerate() {
                                    let selected = idx == self.selected_index;
                                    let bg = if selected {
                                        palette.adaptive_tint(palette.accent, 65, 55)
                                    } else {
                                        egui::Color32::TRANSPARENT
                                    };
                                    let row_resp = egui::Frame::NONE
                                        .fill(bg)
                                        .corner_radius(3.0)
                                        .inner_margin(egui::Margin::symmetric(6, 3))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                let badge_color = kind_color(item.kind, &palette);
                                                ui.label(
                                                    egui::RichText::new(item.kind.badge())
                                                        .monospace()
                                                        .small()
                                                        .color(badge_color),
                                                );
                                                ui.label(
                                                    egui::RichText::new(&item.label)
                                                        .monospace()
                                                        .strong()
                                                        .color(palette.text),
                                                );
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        ui.add(
                                                            egui::Label::new(
                                                                egui::RichText::new(&item.detail)
                                                                    .small()
                                                                    .color(palette.weak),
                                                            )
                                                            .truncate(),
                                                        );
                                                    },
                                                );
                                            });
                                        })
                                        .response
                                        .interact(egui::Sense::click());

                                    if selected && std::mem::take(&mut self.scroll_to_selected) {
                                        row_resp.scroll_to_me(None);
                                    }
                                    if row_resp.clicked() {
                                        clicked_index = Some(idx);
                                    }
                                }
                            });

                        if let Some(active) = self.items.get(self.selected_index)
                            && !active.doc.is_empty()
                        {
                            ui.separator();
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&active.doc).small().color(palette.weak),
                                )
                                .wrap(),
                            );
                        }
                    });
            });

        if let Some(idx) = clicked_index {
            self.selected_index = idx;
            return self.accept_selected(buffer, editor_state, now_ms);
        }

        // Dismiss if user clicked outside the popup area.
        if ctx.input(|i| i.pointer.primary_pressed())
            && let Some(pos) = ctx.input(|i| i.pointer.interact_pos())
            && !area_resp.response.rect.contains(pos)
        {
            self.close();
        }

        false
    }

    fn refresh(
        &mut self,
        buffer: &EditorBuffer,
        editor_state: &CodeEditorState,
        comp_ctx: CompletionContext<'_>,
    ) {
        let caret = editor_state.selection.head;
        if self.dismissed_at_byte == Some(caret) {
            return;
        }
        if let Some(list) = complete(buffer.text(), caret, editor_state.cache.spans(), comp_ctx) {
            self.active = true;
            self.buffer_path = buffer.path().to_path_buf();
            self.replace_range = list.replace_range;
            self.items = list.items;
            self.selected_index = self.selected_index.min(self.items.len().saturating_sub(1));
            self.scroll_to_selected = true;
        } else {
            self.close();
        }
    }

    fn accept_selected(
        &mut self,
        buffer: &mut EditorBuffer,
        editor_state: &mut CodeEditorState,
        now_ms: u64,
    ) -> bool {
        let Some(item) = self.items.get(self.selected_index).cloned() else {
            self.close();
            return false;
        };
        let range = self.replace_range.clone();
        let caret = range.start + item.cursor_byte_offset.min(item.insert_text.len());
        let changed = editor_state.insert_snippet(
            buffer,
            range,
            &item.insert_text,
            Selection::collapsed(caret),
            now_ms,
        );
        editor_state.request_focus = true;
        self.close();
        changed
    }
}

fn kind_color(kind: CompletionKind, palette: &Palette) -> egui::Color32 {
    match kind {
        CompletionKind::Function | CompletionKind::Matcher | CompletionKind::Method => {
            palette.accent
        }
        CompletionKind::Property | CompletionKind::Variable | CompletionKind::Value => {
            palette.success
        }
        CompletionKind::Snippet | CompletionKind::Directive | CompletionKind::FilePath => {
            palette.warning
        }
        CompletionKind::RequestId | CompletionKind::Header | CompletionKind::Keyword => {
            palette.weak
        }
    }
}
