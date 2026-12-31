//! Retained embedded JS editor state and code-pane rendering for card script hooks.

use crate::{
    code_editor::{
        self, CodeEditorOptions, EditorHighlightContext, EditorLineMarker, EmbeddedView,
        MarkerSeverity, state::CodeEditorState,
    },
    completion_popup::{CompletionPopupState, CompletionProvider},
    editor_snippets::{SnippetInsertion, plan_snippet_insertion},
    js_snippets,
    theme::{self, ButtonTone, Palette, Tip as _},
};
use eframe::egui;
use reqdeck_core::{
    code_editor::{Selection, byte_to_char_index},
    editor::EditorBuffer,
    script::{
        HookFailure, catalog,
        hooks::{HookLookup, HookPosition, HookSlot, HookText, NotEditableReason},
        paired::PairedScript,
    },
};
use std::{collections::HashMap, path::Path};

/// Script editors kept for hidden tabs, so switching back keeps their undo history.
const MAX_RETAINED_EDITORS: usize = 32;

/// Snippets offered while a hook is empty, as button label and catalog trigger.
fn starters(slot: HookSlot) -> [(&'static str, &'static str); 3] {
    match slot {
        HookSlot::Before => [
            ("Set header", "reqId"),
            ("Set query", "queryCursor"),
            ("Sign body", "hmac"),
        ],
        HookSlot::After => [
            ("Test response", "test"),
            ("Check time", "expectFast"),
            ("Save variable", "varsSet"),
        ],
    }
}

pub(super) fn default_params(slot: HookSlot) -> Vec<String> {
    let names = slot.default_params();
    names.iter().map(|&name| name.to_owned()).collect()
}

/// What a script tab has to show.
pub(super) enum HookPane {
    Code(Box<HookCode>),
    /// Code that can only be edited in the script file, as the single line responsible.
    ReadOnly {
        reason: NotEditableReason,
        line: usize,
    },
    /// No hook yet. The first edit creates it.
    Draft,
}

pub(super) struct HookCode {
    pub text: HookText,
    pub position: HookPosition,
    pub params: Vec<String>,
    /// Hook body in the script, as last read or written here.
    pub body: String,
}

/// Retained editor of one script tab.
pub(super) struct HookEditor {
    pub last_frame: u64,
    request_id: String,
    /// `None` when there is no script file.
    script_revision: Option<u64>,
    pub pane: HookPane,
    pub buffer: EditorBuffer,
    pub state: CodeEditorState,
}

impl HookEditor {
    pub(super) fn new(
        script: Option<&PairedScript>,
        path: &Path,
        id: &str,
        slot: HookSlot,
    ) -> Self {
        let source = script.map_or("", |script| script.buffer().text());
        let lookup = script.map(|script| script.hooks().lookup(id, slot));
        let (pane, content) = match lookup {
            Some(HookLookup::Found { body, params }) => {
                let text = HookText::new(source, &body);
                let content = text.content().to_owned();
                let code = HookCode {
                    position: text.position(source, body.start),
                    text,
                    params,
                    body: source[body].to_owned(),
                };
                (HookPane::Code(Box::new(code)), content)
            }
            Some(HookLookup::NotEditable { reason, at }) => {
                let start = source[..at].rfind('\n').map_or(0, |newline| newline + 1);
                let code = source[start..].lines().next().unwrap_or("").trim();
                let line = source[..start].matches('\n').count() + 1;
                (HookPane::ReadOnly { reason, line }, code.to_owned())
            }
            Some(HookLookup::Missing { .. }) | None => (HookPane::Draft, String::new()),
        };
        // Snippets go after the existing code until the caret is moved.
        let mut state = CodeEditorState::default();
        state.selection = Selection::collapsed(content.len());
        Self {
            last_frame: 0,
            request_id: id.to_owned(),
            script_revision: script.map(|script| script.buffer().revision()),
            pane,
            buffer: EditorBuffer::in_memory(path, content),
            state,
        }
    }

    /// Follow changes to the script and to the request's id. The editor is rebuilt, which clears
    /// its undo history, only when something else changed this hook.
    pub(super) fn sync(
        &mut self,
        script: Option<&PairedScript>,
        path: &Path,
        id: &str,
        slot: HookSlot,
    ) {
        let revision = script.map(|script| script.buffer().revision());
        if self.request_id == id && self.script_revision == revision {
            return;
        }
        if !self.follow(script, id, slot) {
            *self = Self::new(script, path, id, slot);
        }
        self.request_id = id.to_owned();
        self.script_revision = revision;
    }

    /// Update positions if this hook still holds what was written here.
    fn follow(&mut self, script: Option<&PairedScript>, id: &str, slot: HookSlot) -> bool {
        let Some(script) = script else {
            return matches!(self.pane, HookPane::Draft);
        };
        let source = script.buffer().text();
        match (script.hooks().lookup(id, slot), &mut self.pane) {
            (HookLookup::Missing { .. }, HookPane::Draft) => true,
            (HookLookup::Found { body, params }, HookPane::Code(code))
                if source[body.clone()] == code.body =>
            {
                code.position = code.text.position(source, body.start);
                code.params = params;
                true
            }
            (HookLookup::Found { body, params }, pane @ HookPane::Draft) => {
                let created = HookText::created_from(source, &body, self.buffer.text());
                let Some(text) = created else {
                    return false;
                };
                *pane = HookPane::Code(Box::new(HookCode {
                    position: text.position(source, body.start),
                    text,
                    params,
                    body: source[body].to_owned(),
                }));
                true
            }
            _ => false,
        }
    }

    /// Insert a snippet at the caret. Whole statements get a line of their own.
    pub(super) fn insert(&mut self, insertion: &SnippetInsertion, now_ms: u64) {
        let text = self.buffer.text();
        let mut at = self.state.selection.clamp(text).head;
        let mut insertion = insertion.clone();
        let line_start = text[..at].rfind('\n').map_or(0, |newline| newline + 1);
        let line_end = text[at..]
            .find('\n')
            .map_or(text.len(), |newline| at + newline);
        if insertion.template.ends_with([';', '}']) && !text[line_start..line_end].trim().is_empty()
        {
            at = line_end;
            insertion.template.insert(0, '\n');
        }
        let cursor = byte_to_char_index(text, at);
        let plan = plan_snippet_insertion(text, cursor, &insertion);
        self.state.insert_snippet(
            &mut self.buffer,
            plan.range,
            &plan.replacement,
            plan.selection,
            now_ms,
        );
        self.state.request_focus = true;
    }
}

/// Free what hidden script editors don't need, and close a completion list whose editor is gone.
pub(super) fn evict_hidden_editors(
    editors: &mut HashMap<egui::Id, HookEditor>,
    current_frame: u64,
    completion: &mut CompletionPopupState,
) {
    let is_shown = |editor: &HookEditor| editor.last_frame == current_frame;
    if completion
        .active_editor()
        .is_some_and(|id| !editors.get(&id).is_some_and(is_shown))
    {
        completion.close();
    }
    if editors.len() > MAX_RETAINED_EDITORS {
        let mut hidden: Vec<(egui::Id, u64)> = editors
            .iter()
            .filter(|(_, editor)| !is_shown(editor))
            .map(|(&id, editor)| (id, editor.last_frame))
            .collect();
        hidden.sort_unstable_by_key(|&(_, last_frame)| last_frame);
        let to_drop = editors.len().saturating_sub(MAX_RETAINED_EDITORS);
        for (id, _) in hidden.into_iter().take(to_drop) {
            editors.remove(&id);
        }
    }
    for editor in editors.values_mut().filter(|editor| !is_shown(editor)) {
        editor.state.clear_render_caches();
    }
}

pub(super) struct CodePane<'a> {
    pub first_line: usize,
    /// Line that opens the hook. The brace that closes it is shown too.
    pub header: Option<&'a str>,
    /// Show script line numbers.
    pub numbered: bool,
    pub failures: &'a [HookFailure],
    pub label: &'a str,
    /// Completion for editable code. `None` makes the code read-only.
    pub completion: Option<(&'a mut CompletionPopupState, CompletionProvider<'a>)>,
    /// Slot and parameters of an editable hook, to offer starters while it is empty.
    pub starters: Option<(HookSlot, &'a [String])>,
}

pub(super) struct CodePaneOutput {
    pub response: egui::Response,
    pub starter: Option<SnippetInsertion>,
}

pub(super) fn show_code(
    ui: &mut egui::Ui,
    p: &Palette,
    id: egui::Id,
    buffer: &mut EditorBuffer,
    state: &mut CodeEditorState,
    mut pane: CodePane<'_>,
) -> CodePaneOutput {
    let read_only = pane.completion.is_none();
    let enabled = ui.is_enabled();
    let mut completion_open = false;
    if let Some((popup, provider)) = pane.completion.as_mut().filter(|_| enabled) {
        completion_open = popup.is_active_in(id);
        popup.handle_keys_before_editor(ui.ctx(), id, buffer, state, *provider);
        completion_open |= popup.is_active_in(id);
    }
    state.sync_buffer(buffer);
    let line_count = state.line_index.line_count();
    let end_line = pane.first_line + line_count;
    let markers: Vec<EditorLineMarker> = pane
        .failures
        .iter()
        .filter_map(|failure| {
            let line = failure
                .line
                .filter(|line| (pane.first_line..end_line).contains(line))?;
            Some(EditorLineMarker {
                line: line - pane.first_line,
                severity: MarkerSeverity::Error,
                message: failure.message.clone(),
            })
        })
        .collect();
    let focused = ui.ctx().memory(|mem| mem.has_focus(id));
    theme::card_field_frame_focused(p, focused)
        .show(ui, |ui| {
            let response = egui::ScrollArea::horizontal()
                .id_salt(id.with("hscroll"))
                .max_width(ui.available_width())
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let font = egui::TextStyle::Monospace.resolve(ui.style());
                    let row = egui::vec2(ui.available_width(), code_editor::code_row_height(&font));
                    let header_rect = pane
                        .header
                        .map(|_| ui.allocate_exact_size(row, egui::Sense::hover()).0);
                    let output = code_editor::show_with_options(
                        ui,
                        buffer,
                        state,
                        CodeEditorOptions {
                            id,
                            highlight: EditorHighlightContext {
                                known: None,
                                known_rev: None,
                                cached_responses: None,
                                responses_rev: None,
                                word_wrap: false,
                            },
                            variables: None,
                            line_markers: &markers,
                            gutter_actions: &[],
                            active_lines: None,
                            suppress_completion_keys: completion_open,
                            embedded: Some(EmbeddedView {
                                first_line_number: pane.first_line,
                                last_line_number: end_line,
                                show_line_numbers: pane.numbered,
                                label: pane.label,
                                read_only,
                            }),
                        },
                    );
                    if !read_only && buffer.text().is_empty() {
                        ui.painter().text(
                            egui::pos2(output.gutter.text_left(), output.response.rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            "Type JavaScript, or start with one of these",
                            egui::FontId::proportional(13.0),
                            p.weak,
                        );
                    }
                    if let (Some(header), Some(header_rect)) = (pane.header, header_rect) {
                        let (footer_rect, _) = ui.allocate_exact_size(row, egui::Sense::hover());
                        for (rect, line, text) in [
                            (header_rect, pane.first_line - 1, header),
                            (footer_rect, end_line, "}"),
                        ] {
                            output
                                .gutter
                                .paint_line(ui, rect, line, text, p.gutter_line_number());
                        }
                    }
                    if let Some((popup, provider)) = pane.completion.filter(|_| enabled) {
                        popup.update_after_editor(buffer, state, &output, provider);
                        popup.show_popup(ui.ctx(), id, output.caret_rect, buffer, state);
                    }
                    output.response
                })
                .inner;
            let starter = pane
                .starters
                .filter(|_| buffer.text().trim().is_empty())
                .and_then(|(slot, params)| show_starters(ui, p, slot, params));
            CodePaneOutput { response, starter }
        })
        .inner
}

/// Buttons that insert a first snippet into an empty hook.
fn show_starters(
    ui: &mut egui::Ui,
    p: &Palette,
    slot: HookSlot,
    params: &[String],
) -> Option<SnippetInsertion> {
    let mut chosen = None;
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for (label, trigger) in starters(slot) {
            let snippet = catalog::all_snippets()
                .iter()
                .find(|snippet| snippet.trigger == trigger)
                .expect("starters are in the catalog");
            let missing = snippet.missing_param(params);
            let enabled = missing.is_none();
            let tip = match missing {
                Some(name) => js_snippets::missing_param_tooltip(name, slot),
                None => snippet.description.to_owned(),
            };
            let tone = ButtonTone::Secondary;
            if theme::text_button(ui, label, tone, false, enabled, p)
                .tip(&tip, None)
                .clicked()
                && enabled
            {
                chosen = Some(SnippetInsertion {
                    template: snippet.body.to_owned(),
                    top_level: false,
                    label: snippet.label.to_owned(),
                });
            }
        }
    });
    chosen
}
