//! `Before send` and `After response` tabs of an expanded card: the request's own hooks from
//! the paired `<file>.http.js`, with the results of its last run.

use super::{CardAction, CardBlockView, CardFrameState, CardRenderEnv, PendingEdit};
use crate::{
    code_editor::{
        self, CodeEditorOptions, EditorLineMarker, EmbeddedView, MarkerSeverity,
        state::CodeEditorState,
    },
    completion_popup::{CompletionPopupState, CompletionProvider},
    editor::EditorHighlightContext,
    editor_snippets::{SnippetInsertion, plan_snippet_insertion},
    js_snippets,
    theme::{self, ButtonTone, Palette, Tip as _},
};
use eframe::egui;
use reqdeck_core::{
    code_editor::{Selection, byte_to_char_index},
    editor::EditorBuffer,
    parser::{RequestBlock, UNNAMED_REQUEST},
    response_ref::suggest_request_id,
    script::{
        HookPhase, HookReport, ScriptErrorKind, ScriptLocation, catalog,
        complete::{CompletionContext, HookScope},
        discover::sidecar_path,
        hooks::{HookLookup, HookPosition, HookSlot, HookText, NotEditableReason},
        paired::{PairedScript, PairedScriptError},
    },
};
use std::{borrow::Cow, collections::HashMap, path::Path};

/// Failures listed under the script. The rest stay in the response's `Scripts` tab.
const MAX_LISTED_FAILURES: usize = 3;

/// Script editors kept for hidden tabs, so switching back keeps their undo history.
const MAX_RETAINED_EDITORS: usize = 32;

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
    /// No hook yet. The first edit creates it.
    Draft,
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
    /// `None` when there is no script file.
    script_revision: Option<u64>,
    pane: HookPane,
    buffer: EditorBuffer,
    state: CodeEditorState,
}

impl HookEditor {
    fn new(script: Option<&PairedScript>, path: &Path, id: &str, slot: HookSlot) -> Self {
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
    fn sync(&mut self, script: Option<&PairedScript>, path: &Path, id: &str, slot: HookSlot) {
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
    fn insert(&mut self, insertion: &SnippetInsertion, now_ms: u64) {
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

fn default_params(slot: HookSlot) -> Vec<String> {
    let names = slot.default_params();
    names.iter().map(|&name| name.to_owned()).collect()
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
    insertion: Option<SnippetInsertion>,
) {
    let result = hook_result(env, card.block, slot).unwrap_or_default();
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
    show_failures(ui, p, &result);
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

struct CodePane<'a> {
    first_line: usize,
    /// Line that opens the hook. The brace that closes it is shown too.
    header: Option<&'a str>,
    /// Show script line numbers.
    numbered: bool,
    failures: &'a [HookFailure],
    label: &'a str,
    /// Completion for editable code. `None` makes the code read-only.
    completion: Option<(&'a mut CompletionPopupState, CompletionProvider<'a>)>,
    /// Slot and parameters of an editable hook, to offer starters while it is empty.
    starters: Option<(HookSlot, &'a [String])>,
}

struct CodePaneOutput {
    response: egui::Response,
    starter: Option<SnippetInsertion>,
}

fn show_code(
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
                Some(name) => format!(
                    "Needs `{name}`. Add it to {}(…) in the script file.",
                    slot.key()
                ),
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
