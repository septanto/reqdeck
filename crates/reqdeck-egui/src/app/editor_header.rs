use super::editor_caches::PairedRequestSummary;
use crate::{
    cards::{BlockMutation, CardViewState, EditorViewMode},
    editor_snippets::SnippetInsertion,
    http_snippets, js_snippets,
    theme::{self, ButtonTone, Palette, Tip as _},
};
use eframe::egui;
use reqdeck_core::{
    editor::EditorBuffer,
    parser,
    script::{ScriptLocation, discover},
    state::UiPreferences,
};
use std::path::{Path, PathBuf};

pub(super) enum EditorHeaderAction {
    OpenFile(PathBuf),
    OpenScript(ScriptLocation),
    /// Drop unsaved edits to the paired script and read it from disk again.
    DiscardScriptEdits,
    CreateSidecar(PathBuf),
    /// Re-run the paired request of the open `.http.js` file.
    SendCurrent,
    SendBlock(usize),
    JumpToBlock(usize),
    SendAll,
    CancelSend,
    SendPairedBlock(PathBuf, usize),
    InsertSnippet(SnippetInsertion),
    CopyCurl {
        index: usize,
        resolve: bool,
    },
    OpenImportCurl,
    CollapseAllFolds,
    ExpandAllFolds,
}

pub(super) struct EditorHeaderCtx<'a> {
    pub is_http: bool,
    pub is_js: bool,
    pub buffer_dirty: bool,
    pub cached_doc: Option<&'a parser::Document>,
    pub raw_target: Option<parser::RawTarget>,
    /// `(previous, next)` request block indices for Raw mode navigation.
    pub raw_nav: (Option<usize>, Option<usize>),
    pub scripts_enabled: bool,
    pub workspace_trusted: bool,
    pub has_sidecar: bool,
    pub paired_http: Option<&'a Path>,
    pub paired_rerun_label: Option<&'a str>,
    pub paired_rerun_index: Option<usize>,
    pub paired_blocks: &'a [PairedRequestSummary],
    pub paired_request_ids: &'a [String],
    pub any_sending: bool,
    pub send_all_progress: Option<(usize, usize)>,
    /// `(can_collapse, can_expand)` for the open code editor.
    pub folds: (bool, bool),
}

#[derive(Default)]
pub(super) struct EditorHeaderOutput {
    pub action: Option<EditorHeaderAction>,
    pub prefs_changed: bool,
    pub mutations: Vec<BlockMutation>,
}

pub(super) struct EditorHeaderState<'a> {
    pub cards: &'a mut CardViewState,
    pub prefs: &'a mut UiPreferences,
    pub js_api_ref_filter: &'a mut String,
    pub http_syntax_ref_filter: &'a mut String,
}

/// Short link next to the file name that explains the paired script and opens it.
struct ScriptLink {
    label: String,
    color: egui::Color32,
    tip: String,
    action: EditorHeaderAction,
}

fn script_link(ctx: &EditorHeaderCtx<'_>, buffer_path: &Path, p: &Palette) -> Option<ScriptLink> {
    if ctx.is_http {
        if !ctx.has_sidecar {
            return None;
        }
        let sidecar = discover::sidecar_path(buffer_path);
        let name = sidecar
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let (label, color, tip) = if !ctx.scripts_enabled {
            (
                "Script off",
                p.weak,
                format!("Open {name}. Scripts are turned off in the main menu."),
            )
        } else if ctx.workspace_trusted {
            ("Script on", p.accent, format!("Open {name}"))
        } else {
            (
                "Script not trusted",
                p.warning,
                format!("Open {name}. You are asked to trust it on the next send."),
            )
        };
        return Some(ScriptLink {
            label: label.to_owned(),
            color,
            tip,
            action: EditorHeaderAction::OpenFile(sidecar),
        });
    }
    ctx.paired_http.map(|http_path| ScriptLink {
        label: format!(
            "← {}",
            http_path.file_name().unwrap_or_default().to_string_lossy()
        ),
        color: p.accent,
        tip: format!(
            "Back to {}",
            reqdeck_core::fs_safe::format_posix_path(http_path)
        ),
        action: EditorHeaderAction::OpenFile(http_path.to_path_buf()),
    })
}

pub(super) fn show_editor_header(
    ui: &mut egui::Ui,
    ctx: &EditorHeaderCtx<'_>,
    buffer: &mut EditorBuffer,
    state: EditorHeaderState<'_>,
    p: &Palette,
) -> EditorHeaderOutput {
    let EditorHeaderState {
        cards,
        prefs,
        js_api_ref_filter,
        http_syntax_ref_filter,
    } = state;
    let mut out = EditorHeaderOutput::default();

    // Row 1: file name and script state, with the Cards | Raw toggle on the right.
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ctx.is_http {
                show_mode_toggle(ui, buffer, cards, prefs, &mut out, p);
            } else if !ctx.is_js {
                show_editor_menu(ui, ctx, buffer.path(), prefs, &mut out, p);
            }
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                show_file_identity(ui, ctx, buffer.path(), &mut out, p);
            });
        });
    });

    // Row 2: actions for the code editor. Cards view renders its own.
    if ctx.is_js || (ctx.is_http && prefs.editor_mode == EditorViewMode::Raw) {
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.set_min_height(theme::CONTROL_HEIGHT);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                show_editor_menu(ui, ctx, buffer.path(), prefs, &mut out, p);
                let insertion = if ctx.is_js {
                    js_snippets::show_insert_button(
                        ui,
                        buffer.text(),
                        ctx.paired_request_ids,
                        js_api_ref_filter,
                        p,
                    )
                } else {
                    http_snippets::show_insert_button(ui, ctx.cached_doc, http_syntax_ref_filter, p)
                };
                if let Some(insertion) = insertion {
                    out.action = Some(EditorHeaderAction::InsertSnippet(insertion));
                }
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    if ctx.is_js {
                        show_rerun_controls(ui, ctx, &mut out, p);
                    } else {
                        show_raw_send(ui, ctx, &mut out, p);
                    }
                });
            });
        });
    }
    out
}

fn show_mode_toggle(
    ui: &mut egui::Ui,
    buffer: &mut EditorBuffer,
    cards: &mut CardViewState,
    prefs: &mut UiPreferences,
    out: &mut EditorHeaderOutput,
    p: &Palette,
) {
    let prev_mode = prefs.editor_mode;
    let (cards_resp, raw_resp) = theme::segmented_toggle(
        ui,
        ("Cards", prev_mode == EditorViewMode::Cards),
        ("Raw", prev_mode == EditorViewMode::Raw),
        p,
    );
    if cards_resp.tip("Edit requests as cards", None).clicked() {
        prefs.editor_mode = EditorViewMode::Cards;
        cards.exit_raw_fallback(buffer.path());
    } else if raw_resp.tip("Edit the file as text", None).clicked() {
        prefs.editor_mode = EditorViewMode::Raw;
    }
    if prefs.editor_mode == prev_mode {
        return;
    }
    out.prefs_changed = true;
    if prefs.editor_mode == EditorViewMode::Raw {
        cards.cancel_request_id_rename();
        if let Some(index) = buffer.edit_text_if_changed(|path, text| {
            let renamed = cards.commit_active_rename(path, text);
            let changed = renamed.is_some();
            (renamed, changed)
        }) {
            out.mutations.push(BlockMutation::Renamed { index });
        }
    }
    ui.ctx().request_repaint();
}

fn show_file_identity(
    ui: &mut egui::Ui,
    ctx: &EditorHeaderCtx<'_>,
    path: &Path,
    out: &mut EditorHeaderOutput,
    p: &Palette,
) {
    ui.spacing_mut().item_spacing.x = 12.0;
    let link = script_link(ctx, path, p);
    let small = egui::FontId::proportional(11.0);
    let link_w = link.as_ref().map_or(0.0, |link| {
        12.0 + theme::text_size(ui, &link.label, &small).x
    });
    let dirty_w = if ctx.buffer_dirty { 20.0 } else { 0.0 };
    // The script state gives way first, so a narrow pane still names the file.
    let available = ui.available_width();
    let show_link = available - link_w - dirty_w >= 72.0;
    let name_max_w = (available - dirty_w - if show_link { link_w } else { 0.0 }).max(24.0);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = theme::galley_truncated(
        ui,
        &name,
        name_max_w,
        &egui::FontId::proportional(15.0),
        p.text,
    );
    ui.add(egui::Label::new(name).selectable(false))
        .tip(reqdeck_core::fs_safe::format_posix_path(path), None);
    if ctx.buffer_dirty {
        let dot = theme::status_dot(ui, p.warning);
        dot.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, "Modified"));
        dot.tip(
            "Unsaved. Saves when you send, switch files, or close.",
            None,
        );
    }
    if show_link
        && let Some(link) = link
        && theme::text_link(ui, &link.label, 11.0, link.color, p)
            .tip(link.tip, None)
            .clicked()
    {
        out.action = Some(link.action);
    }
}

/// `Send` for the request under the cursor and its name (plus stepper/picker when there are
/// several requests), or `Cancel` while sending all.
fn show_raw_send(
    ui: &mut egui::Ui,
    ctx: &EditorHeaderCtx<'_>,
    out: &mut EditorHeaderOutput,
    p: &Palette,
) {
    let blocks = ctx.cached_doc.map_or(&[][..], |doc| doc.blocks.as_slice());
    let multi = blocks.len() >= 2;
    if multi {
        ui.spacing_mut().item_spacing.x = 8.0;
    }

    if let Some((current, total)) = ctx.send_all_progress {
        let label = format!("Cancel ({current}/{total})");
        if theme::text_button(ui, &label, ButtonTone::Primary, false, true, p)
            .tip("Stop sending", None)
            .clicked()
        {
            out.action = Some(EditorHeaderAction::CancelSend);
        }
    } else {
        let enabled = ctx.raw_target.is_some() && !ctx.any_sending;
        let shortcut = theme::shortcut_label("Enter");
        let shortcut = ctx
            .raw_target
            .is_some_and(|target| target.at_cursor)
            .then_some(shortcut.as_str());
        if theme::text_button(ui, "Send", ButtonTone::Primary, false, enabled, p)
            .tip("Send this request", shortcut)
            .clicked()
            && let Some(target) = ctx.raw_target
        {
            out.action = Some(EditorHeaderAction::SendBlock(target.index));
        }
    }
    let block = ctx.raw_target.and_then(|target| blocks.get(target.index));
    let name = block.map_or("No requests in this file", |block| block.name.as_str());

    if !multi {
        ui.add(
            egui::Label::new(egui::RichText::new(name).color(p.weak))
                .selectable(false)
                .truncate(),
        );
        return;
    }

    ui.spacing_mut().item_spacing.x = 6.0;
    let (prev, next) = ctx.raw_nav;
    let prev_tip = theme::alt_shortcut_label("↑");
    let next_tip = theme::alt_shortcut_label("↓");
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        if theme::toolbar_icon_button(
            ui,
            crate::icons::ARROW_UP,
            "Previous request",
            false,
            prev.is_some(),
            p,
        )
        .tip("Previous request", Some(&prev_tip))
        .clicked()
            && let Some(index) = prev
        {
            out.action = Some(EditorHeaderAction::JumpToBlock(index));
        }
        if theme::toolbar_icon_button(
            ui,
            crate::icons::ARROW_DOWN,
            "Next request",
            false,
            next.is_some(),
            p,
        )
        .tip("Next request", Some(&next_tip))
        .clicked()
            && let Some(index) = next
        {
            out.action = Some(EditorHeaderAction::JumpToBlock(index));
        }
    });

    let position = ctx.raw_target.map_or(1, |target| target.index + 1);
    let count_label = format!("{position}/{}", blocks.len());
    ui.add(
        egui::Label::new(
            egui::RichText::new(count_label)
                .small()
                .color(p.tint(p.weak, 175)),
        )
        .selectable(false),
    );

    let picker_id = egui::Id::unique("reqdeck_raw_request_picker");
    let picker_open = egui::Popup::is_id_open(ui.ctx(), picker_id);
    let picker = theme::picker_button(ui, name, "Jump to request", picker_open, true, p)
        .tip("Jump to a request in this file", None);
    egui::Popup::menu(&picker)
        .id(picker_id)
        .align(egui::RectAlign::BOTTOM_START)
        .gap(6.0)
        .width(320.0)
        .frame(theme::dropdown_frame(p))
        .show(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (index, block) in blocks.iter().enumerate() {
                        let (method, _) = block.method_and_url();
                        let selected = ctx
                            .raw_target
                            .is_some_and(|target| target.at_cursor && target.index == index);
                        if theme::dropdown_request_item(
                            ui,
                            method,
                            &block.name,
                            block.request_id.as_deref(),
                            selected,
                            p,
                        )
                        .clicked()
                        {
                            out.action = Some(EditorHeaderAction::JumpToBlock(index));
                            ui.close();
                        }
                    }
                });
        });
}

/// `Re-run` for the request paired with the open script, with a picker when there are several.
fn show_rerun_controls(
    ui: &mut egui::Ui,
    ctx: &EditorHeaderCtx<'_>,
    out: &mut EditorHeaderOutput,
    p: &Palette,
) {
    let (Some(http_path), Some(name)) = (ctx.paired_http, ctx.paired_rerun_label) else {
        ui.label(egui::RichText::new("No paired .http file").color(p.weak));
        return;
    };
    if theme::text_button_accessible(
        ui,
        "Re-run",
        &format!("Re-run {name}"),
        ButtonTone::Primary,
        false,
        !ctx.any_sending,
        p,
    )
    .tip(
        "Save the script and send this request",
        Some(&theme::shortcut_label("Enter")),
    )
    .clicked()
    {
        out.action = Some(EditorHeaderAction::SendCurrent);
    }

    if ctx.paired_blocks.len() < 2 {
        ui.add(
            egui::Label::new(egui::RichText::new(name).color(p.weak))
                .selectable(false)
                .truncate(),
        );
        return;
    }
    ui.spacing_mut().item_spacing.x = 4.0;
    let picker_id = egui::Id::unique("reqdeck_rerun_request_picker");
    let picker_open = egui::Popup::is_id_open(ui.ctx(), picker_id);
    let picker = theme::picker_button(
        ui,
        name,
        "Choose request to re-run",
        picker_open,
        !ctx.any_sending,
        p,
    )
    .tip("Choose which request to run", None);
    egui::Popup::menu(&picker)
        .id(picker_id)
        .align(egui::RectAlign::BOTTOM_START)
        .gap(6.0)
        .width(280.0)
        .frame(theme::dropdown_frame(p))
        .show(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for block in ctx.paired_blocks {
                        let mut label = match &block.method {
                            Some(method) => format!("{method} {}", block.name),
                            None => block.name.clone(),
                        };
                        if let Some(id) = &block.request_id {
                            label.push_str(&format!(" (#{id})"));
                        }
                        let selected = ctx.paired_rerun_index == Some(block.index);
                        if theme::dropdown_check_item(ui, &label, selected, p).clicked() {
                            out.action = Some(EditorHeaderAction::SendPairedBlock(
                                http_path.to_path_buf(),
                                block.index,
                            ));
                            ui.close();
                        }
                    }
                });
        });
}

/// `⋯` menu of the code editor: sending all requests, cURL, the paired script, and view options.
fn show_editor_menu(
    ui: &mut egui::Ui,
    ctx: &EditorHeaderCtx<'_>,
    path: &Path,
    prefs: &mut UiPreferences,
    out: &mut EditorHeaderOutput,
    p: &Palette,
) {
    let popup_id = egui::Id::unique("reqdeck_editor_menu");
    theme::more_menu(ui, popup_id, "More editor actions", false, p, |ui| {
        let mut item =
            |ui: &mut egui::Ui, label: &str, enabled: bool, tip: Option<&str>, action| {
                let mut response = theme::dropdown_item(ui, label, None, enabled, p);
                if let Some(tip) = tip {
                    response = response.tip(tip, None);
                }
                if response.clicked() {
                    out.action = Some(action);
                    ui.close();
                }
            };
        if ctx.is_http {
            let count = ctx.cached_doc.map_or(0, |doc| doc.blocks.len());
            let label = if count > 1 {
                format!("Send all {count} requests")
            } else {
                "Send all requests".to_owned()
            };
            item(
                ui,
                &label,
                count > 1 && !ctx.any_sending,
                Some("Send every request in order, stopping at the first failure"),
                EditorHeaderAction::SendAll,
            );
            theme::dropdown_divider(ui, p);
            let index = ctx.raw_target.map_or(0, |target| target.index);
            let can_copy = ctx
                .cached_doc
                .and_then(|doc| doc.blocks.get(index))
                .is_some_and(|block| block.request.is_ok());
            item(
                ui,
                "Copy as cURL",
                can_copy,
                Some("Keep {{variables}} as written"),
                EditorHeaderAction::CopyCurl {
                    index,
                    resolve: false,
                },
            );
            item(
                ui,
                "Copy as cURL with values",
                can_copy,
                Some("Fill in variables. The result may contain secrets."),
                EditorHeaderAction::CopyCurl {
                    index,
                    resolve: true,
                },
            );
            item(
                ui,
                "Import cURL…",
                true,
                Some("Paste a cURL command as a request"),
                EditorHeaderAction::OpenImportCurl,
            );
            if !ctx.has_sidecar {
                theme::dropdown_divider(ui, p);
                item(
                    ui,
                    "Create script…",
                    true,
                    Some("Add a paired .http.js file with hooks and checks"),
                    EditorHeaderAction::CreateSidecar(path.to_path_buf()),
                );
            }
            theme::dropdown_divider(ui, p);
        }
        if ctx.is_http {
            let (can_collapse, can_expand) = ctx.folds;
            item(
                ui,
                "Fold all",
                can_collapse,
                None,
                EditorHeaderAction::CollapseAllFolds,
            );
            item(
                ui,
                "Unfold all",
                can_expand,
                None,
                EditorHeaderAction::ExpandAllFolds,
            );
        }
        if theme::dropdown_check_item(ui, "Wrap lines", prefs.editor_word_wrap, p).clicked() {
            prefs.editor_word_wrap = !prefs.editor_word_wrap;
            out.prefs_changed = true;
            ui.close();
        }
    });
}
