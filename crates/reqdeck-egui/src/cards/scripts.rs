//! `Before send` and `After response` tabs of an expanded card: the request's own hooks from
//! the paired `<file>.http.js`, with the results of its last run.

use super::{
    CardAction, CardBlockView, CardFrameState, CardRenderEnv, PendingEdit,
    hook_editor::{CodePane, HookEditor, HookPane, default_params, show_code},
};
use crate::{
    completion_popup::CompletionProvider,
    editor_snippets::SnippetInsertion,
    js_snippets,
    theme::{self, Palette, Tip as _},
};
use eframe::egui;
use reqdeck_core::{
    parser::{RequestBlock, UNNAMED_REQUEST},
    response_ref::suggest_request_id,
    script::{
        HookReport, HookResult, ScriptLocation,
        complete::{CompletionContext, HookScope},
        discover::sidecar_path,
        hooks::{HookLookup, HookSlot},
        paired::{PairedScript, PairedScriptError},
    },
};
use std::{borrow::Cow, collections::HashMap, path::Path};

/// Failures listed under the script. The rest stay in the response's `Scripts` tab.
const MAX_LISTED_FAILURES: usize = 3;

/// An edit to one hook of the paired script.
pub struct HookEdit {
    pub id: String,
    pub slot: HookSlot,
    pub change: HookChange,
}

pub enum HookChange {
    /// Replace the body of an existing hook.
    SetBody(String),
    /// Add the hook with this code, and the script file if there is none.
    Create(String),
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
fn hook_result_color(result: &HookResult, p: &Palette) -> egui::Color32 {
    if result.stale {
        p.weak
    } else if result.failures.is_empty() {
        p.success
    } else {
        p.danger
    }
}

pub(super) fn show_result_summary(ui: &mut egui::Ui, p: &Palette, result: Option<&HookResult>) {
    if let Some(result) = result
        && let Some(summary) = result.summary()
    {
        ui.add(
            egui::Label::new(
                egui::RichText::new(summary)
                    .small()
                    .color(hook_result_color(result, p)),
            )
            .selectable(false)
            .truncate(),
        );
    }
}

pub(super) fn hook_result(
    env: CardRenderEnv<'_>,
    block: &RequestBlock,
    slot: HookSlot,
) -> Option<HookResult> {
    let report = env.scripts.last_reports.get(block.request_id.as_deref()?)?;
    let fingerprint = env.scripts.open().map(PairedScript::fingerprint);
    Some(HookResult::from_report(report, slot, fingerprint))
}

/// Id of the request's hooks: its `# @name`, or the name its first script will add.
fn hook_request_id<'a>(env: CardRenderEnv<'a>, block: &'a RequestBlock) -> Cow<'a, str> {
    if let Some(id) = &block.request_id {
        return Cow::Borrowed(id);
    }
    let title = match block.name.as_str() {
        UNNAMED_REQUEST => "",
        name => name,
    };
    let is_taken = |id: &str| {
        let has_id = |other: &RequestBlock| other.request_id.as_deref() == Some(id);
        env.doc.blocks.iter().any(has_id)
            || (env.scripts.open()).is_some_and(|script| script.hooks().has_request(id))
    };
    Cow::Owned(suggest_request_id(title, is_taken))
}

fn hook_editor_id(env: CardRenderEnv<'_>, card: CardBlockView<'_>, slot: HookSlot) -> egui::Id {
    egui::Id::unique(("card_hook", env.root, env.buffer_path, card.block_id, slot))
}

/// `Insert` menu for the open script tab. Hidden when the hook can't be edited here.
pub(super) fn show_insert_button(
    ui: &mut egui::Ui,
    p: &Palette,
    env: CardRenderEnv<'_>,
    card: CardBlockView<'_>,
    slot: HookSlot,
    filter: &mut String,
) -> Option<SnippetInsertion> {
    let params = match env.scripts.script {
        Some(Err(_)) => return None,
        None => default_params(slot),
        Some(Ok(script)) => {
            let id = hook_request_id(env, card.block);
            match script.hooks().lookup(&id, slot) {
                HookLookup::Found { params, .. } => params,
                HookLookup::Missing { .. } => default_params(slot),
                HookLookup::NotEditable { .. } => return None,
            }
        }
    };
    let id = hook_editor_id(env, card, slot);
    js_snippets::show_hook_insert_button(ui, id, slot, &params, filter, p)
}

pub(super) struct ScriptTabArgs<'a> {
    pub slot: HookSlot,
    pub result: Option<&'a HookResult>,
    pub insertion: Option<SnippetInsertion>,
}

pub(super) fn show_script_tab(
    ui: &mut egui::Ui,
    p: &Palette,
    env: CardRenderEnv<'_>,
    state: &mut CardFrameState<'_>,
    card: CardBlockView<'_>,
    args: ScriptTabArgs<'_>,
) {
    let ScriptTabArgs {
        slot,
        result,
        insertion,
    } = args;
    let default_result = HookResult::default();
    let result = result.unwrap_or(&default_result);
    let script = match env.scripts.script {
        Some(Err(error)) => {
            show_unreadable_script(ui, p, state, env, error);
            return;
        }
        Some(Ok(script)) => Some(script),
        None => None,
    };
    let sidecar = sidecar_path(env.buffer_path);
    let id = hook_request_id(env, card.block);
    let editor_id = hook_editor_id(env, card, slot);
    let editor = state
        .hook_editors
        .entry(editor_id)
        .or_insert_with(|| HookEditor::new(script, &sidecar, &id, slot));
    editor.sync(script, &sidecar, &id, slot);
    editor.last_frame = env.current_frame;

    let revision = editor.buffer.revision();
    let now_ms = (ui.input(|i| i.time).max(0.0) * 1000.0) as u64;
    if let Some(insertion) = insertion {
        editor.insert(&insertion, now_ms);
    }
    let new_params;
    let mut pane = CodePane {
        first_line: 1,
        header: None,
        numbered: true,
        failures: &[],
        label: CardTab::Script(slot).label(),
        completion: None,
        starters: None,
    };
    let mut open_line = None;
    let mut note = None;
    let params = match &editor.pane {
        HookPane::Code(code) => {
            pane.first_line = code.position.first_line;
            pane.header = code.position.header.as_deref();
            pane.failures = &result.failures;
            Some(code.params.as_slice())
        }
        &HookPane::ReadOnly { reason, line } => {
            pane.first_line = line;
            note = Some(format!("{}, so edit it in the file", reason.message()));
            None
        }
        HookPane::Draft => {
            pane.numbered = false;
            note = first_edit_note(env, card.block, &id, &sidecar);
            new_params = default_params(slot);
            Some(new_params.as_slice())
        }
    };
    if pane.numbered {
        open_line = Some(pane.first_line);
    }
    if let Some(params) = params {
        let provider = CompletionProvider::Js(CompletionContext {
            paired_request_ids: &[],
            known_vars: env.known,
            hook: Some(HookScope { slot, params }),
        });
        pane.completion = Some((state.completion, provider));
        pane.starters = Some((slot, params));
    }
    let output = show_code(
        ui,
        p,
        editor_id,
        &mut editor.buffer,
        &mut editor.state,
        pane,
    );
    if let Some(starter) = output.starter {
        editor.insert(&starter, now_ms);
        ui.ctx().request_repaint();
    }

    if editor.buffer.revision() != revision {
        let content = editor.buffer.text();
        let change = match &mut editor.pane {
            HookPane::Code(code) => {
                code.body = code.text.edit(content);
                Some(HookChange::SetBody(code.body.clone()))
            }
            HookPane::Draft if !content.trim().is_empty() => {
                if card.block.request_id.is_none() {
                    state.pending_edits.push(PendingEdit::AddRequestId {
                        block_id: card.block_id,
                        id: id.to_string(),
                    });
                }
                Some(HookChange::Create(content.to_owned()))
            }
            HookPane::Draft | HookPane::ReadOnly { .. } => None,
        };
        state.hook_edits.extend(change.map(|change| HookEdit {
            id: id.to_string(),
            slot,
            change,
        }));
    }
    if output.response.gained_focus() || output.response.clicked() {
        state.activate_block(env, card.block_id, card.block.body_bytes.start);
    }
    if let Some(error) = script.and_then(PairedScript::save_error) {
        show_save_error(ui, p, state, error);
        return;
    }
    show_failures(ui, p, result);
    ui.add_space(8.0);
    // Keep draft / read-only explanations ahead of general script-run notes.
    let run_note = run_mode_note(env.scripts.run_mode)
        .filter(|_| script.is_some())
        .map(str::to_owned);
    let note = note
        .or(run_note)
        .or_else(|| file_hook_note(env, slot).map(str::to_owned));
    let link = script.map(|_| open_script_link(&sidecar, open_line));
    show_footer(ui, p, state, note.as_deref(), link);
}

/// What the first edit adds besides the script itself.
fn first_edit_note(
    env: CardRenderEnv<'_>,
    block: &RequestBlock,
    id: &str,
    sidecar: &Path,
) -> Option<String> {
    let name = sidecar.file_name().unwrap_or_default().to_string_lossy();
    match (block.request_id.is_none(), env.scripts.script.is_none()) {
        (true, true) => Some(format!(
            "The first edit adds # @name {id} and creates {name}"
        )),
        (true, false) => Some(format!("The first edit adds # @name {id}")),
        (false, true) => Some(format!("The first edit creates {name}")),
        (false, false) => None,
    }
}

fn open_script_link(sidecar: &Path, line: Option<usize>) -> (String, CardAction) {
    let name = sidecar.file_name().unwrap_or_default().to_string_lossy();
    let location = ScriptLocation {
        file: reqdeck_core::fs_safe::format_posix_path(sidecar),
        line: line.unwrap_or(1),
    };
    (format!("Open {name}"), CardAction::OpenScript(location))
}

fn show_unreadable_script(
    ui: &mut egui::Ui,
    p: &Palette,
    state: &mut CardFrameState<'_>,
    env: CardRenderEnv<'_>,
    error: &PairedScriptError,
) {
    theme::card_field_frame_focused(p, false).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(egui::RichText::new("The script file could not be opened.").color(p.weak));
    });
    ui.add_space(8.0);
    ui.label(egui::RichText::new(&error.message).small().color(p.danger));
    ui.add_space(8.0);
    let link = open_script_link(&sidecar_path(env.buffer_path), None);
    show_footer(ui, p, state, None, Some(link));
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
        Some((
            "Discard edit and reload".to_owned(),
            CardAction::DiscardScriptEdits,
        )),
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
    link: Option<(String, CardAction)>,
) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some((label, action)) = link {
                if theme::text_link(ui, &label, 11.0, p.accent, p).clicked() {
                    *state.action = Some(action);
                }
                ui.add_space(12.0);
            }
            if let Some(note) = note {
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
    use reqdeck_core::script::{
        HookExecution, HookPhase, ScriptError, ScriptErrorKind, TestResult,
    };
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
