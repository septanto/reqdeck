//! `Before send` and `After response` tabs of an expanded card: the request's own hooks from
//! the paired `<file>.http.js`, with the results of its last run.

use super::{CardAction, CardBlockView, CardFrameState, CardRenderEnv};
use crate::{
    code_editor::{
        self, CodeEditorOptions, EditorLineMarker, EmbeddedView, MarkerSeverity,
        state::CodeEditorState,
    },
    completion_popup::{CompletionPopupState, CompletionProvider},
    editor::EditorHighlightContext,
    theme::{self, Palette, Tip as _},
};
use eframe::egui;
use reqdeck_core::{
    editor::EditorBuffer,
    parser::RequestBlock,
    script::{
        HookPhase, HookReport, ScriptErrorKind, ScriptLocation,
        complete::{CompletionContext, HookScope},
        discover::sidecar_path,
        hooks::{HookLookup, HookPosition, HookSlot, HookText, NotEditableReason},
        paired::{PairedScript, PairedScriptError},
    },
};
use std::collections::HashMap;

/// Failures listed under the script. The rest stay in the response's `Scripts` tab.
const MAX_LISTED_FAILURES: usize = 3;

/// Script editors kept for hidden tabs, so switching back keeps their undo history.
const MAX_RETAINED_EDITORS: usize = 32;

/// A new body for one hook of the paired script.
pub struct HookEdit {
    pub id: String,
    pub slot: HookSlot,
    pub body: String,
}

/// What an expanded card shows below the headers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CardTab {
    #[default]
    Body,
    Script(HookSlot),
}

impl CardTab {
    pub(super) const ALL: [Self; 3] = [
        Self::Body,
        Self::Script(HookSlot::Before),
        Self::Script(HookSlot::After),
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Body => "Body",
            Self::Script(HookSlot::Before) => "Before send",
            Self::Script(HookSlot::After) => "After response",
        }
    }

    /// Accessible name, distinct from the response panel's `Body` tab.
    pub(super) fn accessible_label(self) -> &'static str {
        match self {
            Self::Body => "Request body",
            _ => self.label(),
        }
    }
}

/// Whether the next send runs the scripts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptRunMode {
    Enabled,
    Off,
    NotTrusted,
}

/// The paired script and its results, as Cards view needs them.
#[derive(Clone, Copy)]
pub struct CardScripts<'a> {
    pub script: Option<Result<&'a PairedScript, &'a PairedScriptError>>,
    pub run_mode: ScriptRunMode,
    /// Report of each request's last run in this session, by `# @name` id.
    pub last_reports: &'a HashMap<&'a str, &'a HookReport>,
}

impl CardScripts<'_> {
    fn open(&self) -> Option<&PairedScript> {
        self.script.and_then(Result::ok)
    }

    /// Whether the script has its own `request(...)` for this block.
    pub(super) fn has_request(&self, block: &RequestBlock) -> bool {
        block
            .request_id
            .as_deref()
            .zip(self.open())
            .is_some_and(|(id, script)| script.hooks().has_request(id))
    }

    /// Whether this block has code in `slot`.
    pub(super) fn has_hook(&self, block: &RequestBlock, slot: HookSlot) -> bool {
        let Some((id, script)) = block.request_id.as_deref().zip(self.open()) else {
            return false;
        };
        match script.hooks().lookup(id, slot) {
            HookLookup::Found { body, .. } => !script.buffer().text()[body].trim().is_empty(),
            HookLookup::NotEditable { .. } => script.hooks().has_request(id),
            HookLookup::Missing { .. } => false,
        }
    }
}

/// Outcome of one hook in its last run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct HookResult {
    passed: usize,
    failures: Vec<HookFailure>,
    aborted: bool,
    /// The script changed after this run, so its line numbers no longer apply.
    stale: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HookFailure {
    message: String,
    /// 1-based script line, unless the result is stale.
    line: Option<usize>,
}

impl HookResult {
    pub(super) fn from_report(
        report: &HookReport,
        slot: HookSlot,
        script_fingerprint: Option<u64>,
    ) -> Self {
        let phase = match slot {
            HookSlot::Before => HookPhase::RequestBefore,
            HookSlot::After => HookPhase::RequestAfter,
        };
        let stale = report.source_fingerprint != script_fingerprint;
        let line = |location: &Option<ScriptLocation>| {
            location.as_ref().filter(|_| !stale).map(|loc| loc.line)
        };
        let tests = report.tests.iter().filter(|test| test.phase == phase);
        let mut failures: Vec<HookFailure> = tests
            .clone()
            .filter(|test| !test.passed)
            .map(|test| HookFailure {
                message: match &test.error {
                    Some(error) => format!("{}: {error}", test.name),
                    None => test.name.clone(),
                },
                line: line(&test.location),
            })
            .collect();
        let errors = || {
            report
                .hooks
                .iter()
                .filter(|hook| hook.phase == phase)
                .filter_map(|hook| hook.error.as_ref())
        };
        failures.extend(errors().map(|error| HookFailure {
            message: error.message.clone(),
            line: line(&error.location),
        }));
        Self {
            passed: tests.filter(|test| test.passed).count(),
            failures,
            aborted: errors().any(|error| error.kind == ScriptErrorKind::Aborted),
            stale,
        }
    }

    /// Short text next to the tabs, such as `1 failed`. `None` when the hook reported nothing.
    fn summary(&self) -> Option<String> {
        let text = if self.aborted {
            "Request stopped".to_owned()
        } else if !self.failures.is_empty() {
            format!("{} failed", self.failures.len())
        } else if self.passed > 0 {
            format!("{} passed", self.passed)
        } else {
            return None;
        };
        Some(if self.stale {
            format!("Last run: {}", text.to_lowercase())
        } else {
            text
        })
    }

    fn color(&self, p: &Palette) -> egui::Color32 {
        if self.stale {
            p.weak
        } else if self.failures.is_empty() {
            p.success
        } else {
            p.danger
        }
    }
}

pub(super) fn show_result_summary(
    ui: &mut egui::Ui,
    p: &Palette,
    env: CardRenderEnv<'_>,
    block: &RequestBlock,
    slot: HookSlot,
) {
    if let Some(result) = hook_result(env, block, slot)
        && let Some(summary) = result.summary()
    {
        ui.add(
            egui::Label::new(egui::RichText::new(summary).small().color(result.color(p)))
                .selectable(false)
                .truncate(),
        );
    }
}

fn hook_result(env: CardRenderEnv<'_>, block: &RequestBlock, slot: HookSlot) -> Option<HookResult> {
    let report = env.scripts.last_reports.get(block.request_id.as_deref()?)?;
    let fingerprint = env.scripts.open().map(PairedScript::fingerprint);
    Some(HookResult::from_report(report, slot, fingerprint))
}

/// What a script tab has to show.
enum HookPane {
    Code(Box<HookCode>),
    /// Code that can only be edited in the script file, as the single line responsible.
    ReadOnly {
        reason: NotEditableReason,
        line: usize,
    },
    Empty,
}

struct HookCode {
    text: HookText,
    position: HookPosition,
    params: Vec<String>,
    /// Hook body in the script, as last read or written here.
    body: String,
}

/// Retained editor of one script tab.
pub(super) struct HookEditor {
    last_frame: u64,
    request_id: String,
    script_revision: u64,
    pane: HookPane,
    buffer: EditorBuffer,
    state: CodeEditorState,
}

impl HookEditor {
    fn new(script: &PairedScript, id: &str, slot: HookSlot) -> Self {
        let source = script.buffer().text();
        let (pane, content) = match script.hooks().lookup(id, slot) {
            HookLookup::Found { body, params } => {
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
            HookLookup::NotEditable { reason, at } => {
                let start = source[..at].rfind('\n').map_or(0, |newline| newline + 1);
                let code = source[start..].lines().next().unwrap_or("").trim();
                let line = source[..start].matches('\n').count() + 1;
                (HookPane::ReadOnly { reason, line }, code.to_owned())
            }
            HookLookup::Missing { .. } => (HookPane::Empty, String::new()),
        };
        Self {
            last_frame: 0,
            request_id: id.to_owned(),
            script_revision: script.buffer().revision(),
            pane,
            buffer: EditorBuffer::in_memory(script.buffer().path(), content),
            state: CodeEditorState::default(),
        }
    }

    /// Follow changes to the script. The editor is rebuilt, which clears its undo history,
    /// only when something else changed this hook.
    fn sync(&mut self, script: &PairedScript, id: &str, slot: HookSlot) {
        let revision = script.buffer().revision();
        if self.request_id == id && self.script_revision == revision {
            return;
        }
        let source = script.buffer().text();
        if self.request_id == id
            && let HookPane::Code(code) = &mut self.pane
            && let HookLookup::Found { body, params } = script.hooks().lookup(id, slot)
            && source[body.clone()] == code.body
        {
            code.position = code.text.position(source, body.start);
            code.params = params;
            self.script_revision = revision;
            return;
        }
        *self = Self::new(script, id, slot);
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
        editors.retain(|_, editor| is_shown(editor));
    }
    for editor in editors.values_mut().filter(|editor| !is_shown(editor)) {
        editor.state.clear_render_caches();
    }
}

pub(super) fn show_script_tab(
    ui: &mut egui::Ui,
    p: &Palette,
    env: CardRenderEnv<'_>,
    state: &mut CardFrameState<'_>,
    card: CardBlockView<'_>,
    slot: HookSlot,
) {
    let result = hook_result(env, card.block, slot).unwrap_or_default();
    let mut open_line = None;
    let mut note = None;
    match (env.scripts.script, card.block.request_id.as_deref()) {
        (Some(Err(error)), _) => {
            show_empty_pane(ui, p, "The script file could not be opened.");
            ui.add_space(8.0);
            ui.label(egui::RichText::new(&error.message).small().color(p.danger));
        }
        (_, None) => show_empty_pane(
            ui,
            p,
            "Add # @name above this request to give it its own scripts.",
        ),
        (None, Some(_)) => show_empty_pane(ui, p, "No script yet."),
        (Some(Ok(script)), Some(id)) => {
            let editor_id =
                egui::Id::unique(("card_hook", env.root, env.buffer_path, card.block_id, slot));
            let editor = state
                .hook_editors
                .entry(editor_id)
                .or_insert_with(|| HookEditor::new(script, id, slot));
            editor.sync(script, id, slot);
            editor.last_frame = env.current_frame;
            let revision = editor.buffer.revision();
            let label = CardTab::Script(slot).label();
            let response = match &editor.pane {
                HookPane::Empty => {
                    show_empty_pane(ui, p, "No script yet.");
                    None
                }
                HookPane::Code(code) => {
                    open_line = Some(code.position.first_line);
                    let provider = CompletionProvider::Js(CompletionContext {
                        paired_request_ids: &[],
                        known_vars: env.known,
                        hook: Some(HookScope {
                            slot,
                            params: &code.params,
                        }),
                    });
                    Some(show_code(
                        ui,
                        p,
                        editor_id,
                        &mut editor.buffer,
                        &mut editor.state,
                        CodePane {
                            first_line: code.position.first_line,
                            header: code.position.header.as_deref(),
                            failures: &result.failures,
                            label,
                            completion: Some((state.completion, provider)),
                        },
                    ))
                }
                &HookPane::ReadOnly { reason, line } => {
                    open_line = Some(line);
                    note = Some(format!("{}, so edit it in the file", reason.message()));
                    Some(show_code(
                        ui,
                        p,
                        editor_id,
                        &mut editor.buffer,
                        &mut editor.state,
                        CodePane {
                            first_line: line,
                            header: None,
                            failures: &[],
                            label,
                            completion: None,
                        },
                    ))
                }
            };
            if editor.buffer.revision() != revision
                && let HookPane::Code(code) = &mut editor.pane
            {
                code.body = code.text.edit(editor.buffer.text());
                state.hook_edits.push(HookEdit {
                    id: id.to_owned(),
                    slot,
                    body: code.body.clone(),
                });
            }
            if let Some(response) = response
                && (response.gained_focus() || response.clicked())
            {
                state.activate_block(env, card.block_id, card.block.body_bytes.start);
            }
            if let Some(error) = script.save_error() {
                show_save_error(ui, p, state, error);
                return;
            }
        }
    }
    show_failures(ui, p, &result);
    ui.add_space(8.0);
    let note = run_mode_note(env.scripts.run_mode)
        .map(str::to_owned)
        .filter(|_| env.scripts.script.is_some())
        .or(note)
        .or_else(|| file_hook_note(env, slot).map(str::to_owned));
    let sidecar = sidecar_path(env.buffer_path);
    let name = sidecar.file_name().unwrap_or_default().to_string_lossy();
    let (label, action) = if env.scripts.script.is_some() {
        let location = ScriptLocation {
            file: reqdeck_core::fs_safe::format_posix_path(&sidecar),
            line: open_line.unwrap_or(1),
        };
        (format!("Open {name}"), CardAction::OpenScript(location))
    } else {
        (format!("Create {name}"), CardAction::CreateScript)
    };
    show_footer(ui, p, state, note.as_deref(), &label, action);
}

/// Shown in place of the results while the script can't be saved.
fn show_save_error(ui: &mut egui::Ui, p: &Palette, state: &mut CardFrameState<'_>, error: &str) {
    // The rest of the message repeats the footer.
    let reason = error.split(". ").next().unwrap_or(error);
    ui.add_space(8.0);
    let text = egui::RichText::new(format!("Not saved: {reason}"))
        .size(13.0)
        .color(p.danger);
    ui.add(egui::Label::new(text).wrap()).on_hover_text(error);
    ui.add_space(8.0);
    show_footer(
        ui,
        p,
        state,
        Some("Your edit is kept here. Sending is paused."),
        "Discard edit and reload",
        CardAction::DiscardScriptEdits,
    );
}

fn run_mode_note(mode: ScriptRunMode) -> Option<&'static str> {
    match mode {
        ScriptRunMode::Enabled => None,
        ScriptRunMode::Off => Some("Scripts are turned off in the main menu"),
        ScriptRunMode::NotTrusted => Some("Scripts run once you trust them on the next send"),
    }
}

fn file_hook_note(env: CardRenderEnv<'_>, slot: HookSlot) -> Option<&'static str> {
    env.scripts
        .open()
        .filter(|script| script.hooks().has_file_hook(slot))
        .map(|_| match slot {
            HookSlot::Before => "beforeEach runs first, for every request in this file",
            HookSlot::After => "afterEach runs next, for every request in this file",
        })
}

fn show_empty_pane(ui: &mut egui::Ui, p: &Palette, text: &str) {
    theme::card_field_frame_focused(p, false).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(egui::RichText::new(text).color(p.weak));
    });
}

struct CodePane<'a> {
    first_line: usize,
    /// Line that opens the hook. The brace that closes it is shown too.
    header: Option<&'a str>,
    failures: &'a [HookFailure],
    label: &'a str,
    /// Completion for editable code. `None` makes the code read-only.
    completion: Option<(&'a mut CompletionPopupState, CompletionProvider<'a>)>,
}

fn show_code(
    ui: &mut egui::Ui,
    p: &Palette,
    id: egui::Id,
    buffer: &mut EditorBuffer,
    state: &mut CodeEditorState,
    mut pane: CodePane<'_>,
) -> egui::Response {
    let read_only = pane.completion.is_none();
    let enabled = ui.is_enabled();
    let mut completion_open = false;
    if let Some((popup, provider)) = pane.completion.as_mut().filter(|_| enabled) {
        completion_open = popup.is_active_in(id);
        popup.handle_keys_before_editor(ui.ctx(), id, buffer, state, *provider);
        completion_open |= popup.is_active_in(id);
    }
    let line_count = buffer.text().matches('\n').count() + 1;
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
            egui::ScrollArea::horizontal()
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
                                label: pane.label,
                                read_only,
                            }),
                        },
                    );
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
                .inner
        })
        .inner
}

fn show_failures(ui: &mut egui::Ui, p: &Palette, result: &HookResult) {
    for failure in result.failures.iter().take(MAX_LISTED_FAILURES) {
        ui.add_space(8.0);
        let (text, color) = match failure.line {
            _ if result.stale => (format!("Last run: {}", failure.message), p.weak),
            Some(line) => (format!("Line {line}: {}", failure.message), p.danger),
            None => (failure.message.clone(), p.danger),
        };
        ui.add(egui::Label::new(egui::RichText::new(text).size(13.0).color(color)).wrap());
    }
    let hidden = result.failures.len().saturating_sub(MAX_LISTED_FAILURES);
    if hidden > 0 {
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(format!("{hidden} more in the response's Scripts tab"))
                .small()
                .color(p.weak),
        );
    }
}

fn show_footer(
    ui: &mut egui::Ui,
    p: &Palette,
    state: &mut CardFrameState<'_>,
    note: Option<&str>,
    link: &str,
    action: CardAction,
) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::text_link(ui, link, 11.0, p.accent, p).clicked() {
                *state.action = Some(action);
            }
            if let Some(note) = note {
                ui.add_space(12.0);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(note).small().color(p.weak))
                            .selectable(false)
                            .truncate(),
                    )
                    .tip(note, None);
                });
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqdeck_core::script::{HookExecution, ScriptError, TestResult};
    use std::time::Duration;

    fn test(phase: HookPhase, passed: bool, line: usize) -> TestResult {
        TestResult {
            name: "t".into(),
            passed,
            error: (!passed).then(|| "expected 200, got 401".into()),
            location: Some(ScriptLocation {
                file: "a.http.js".into(),
                line,
            }),
            phase,
        }
    }

    #[test]
    fn results_count_only_their_own_hook() {
        let report = HookReport {
            source_fingerprint: Some(1),
            hooks: vec![HookExecution {
                phase: HookPhase::RequestBefore,
                elapsed: Duration::ZERO,
                error: Some(ScriptError::new(ScriptErrorKind::Runtime, "boom")),
            }],
            tests: vec![
                test(HookPhase::RequestAfter, true, 3),
                test(HookPhase::RequestAfter, false, 4),
                test(HookPhase::AfterEach, false, 9),
            ],
            ..HookReport::default()
        };
        let after = HookResult::from_report(&report, HookSlot::After, Some(1));
        assert_eq!(after.summary().as_deref(), Some("1 failed"));
        assert_eq!(after.failures[0].line, Some(4));
        assert_eq!(after.failures[0].message, "t: expected 200, got 401");
        let before = HookResult::from_report(&report, HookSlot::Before, Some(1));
        assert_eq!(before.failures.len(), 1);
        assert_eq!(before.failures[0].message, "boom");

        // Once the script changes, the outcome stays but its lines are dropped.
        let stale = HookResult::from_report(&report, HookSlot::After, Some(2));
        assert_eq!(stale.summary().as_deref(), Some("Last run: 1 failed"));
        assert_eq!(stale.failures[0].line, None);
        assert_eq!(HookResult::default().summary(), None);
    }

    #[test]
    fn requests_stopped_by_a_script_are_named_as_such() {
        let report = HookReport {
            hooks: vec![HookExecution {
                phase: HookPhase::RequestBefore,
                elapsed: Duration::ZERO,
                error: Some(ScriptError::new(ScriptErrorKind::Aborted, "not in prod")),
            }],
            ..HookReport::default()
        };
        let result = HookResult::from_report(&report, HookSlot::Before, None);
        assert_eq!(result.summary().as_deref(), Some("Request stopped"));
    }
}
