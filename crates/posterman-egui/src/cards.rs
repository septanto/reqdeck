use crate::{
    editor::{self, HighlightCache, SliceConfig},
    theme::{self, Palette},
};
use eframe::egui;
use posterman_core::{
    editor::{EditorBuffer, SyntaxKind},
    highlight::ResponseHighlightContext,
    parser::{self, Document, RequestBlock},
};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditorViewMode {
    #[default]
    Cards,
    Raw,
}

#[derive(Default)]
pub struct FileCardState {
    pub initialized: bool,
    pub preamble_expanded: bool,
    pub expanded_blocks: BTreeSet<usize>,
    pub active_block: Option<usize>,
    pub filter: String,
    /// Stay in raw editor fallback while the user is actively typing in a
    /// newly opened empty/preamble-only file so typing `### Name` never loses focus.
    pub raw_fallback: bool,
}

#[derive(Default)]
pub struct CardViewState {
    pub mode: EditorViewMode,
    per_file: HashMap<PathBuf, FileCardState>,
    caches: HashMap<egui::Id, HighlightCache>,
    cached_file: Option<(Option<PathBuf>, PathBuf)>,
    pending_focus_block: Option<usize>,
    pending_scroll_block: Option<usize>,
}

pub enum CardAction {
    Send(usize),
    TogglePin(usize),
}

#[derive(Default)]
pub struct CardShowOutput {
    pub action: Option<CardAction>,
    pub blocks_inserted: Option<(usize, usize)>,
}

pub struct CardShowContext<'a> {
    pub root: Option<&'a Path>,
    pub buffer: &'a mut EditorBuffer,
    pub doc: &'a Document,
    pub raw_cache: &'a mut HighlightCache,
    pub layers: Option<&'a BTreeSet<String>>,
    pub cached_responses: &'a BTreeSet<(PathBuf, String)>,
    pub cursor_index: &'a mut usize,
    pub focus_editor: &'a mut bool,
    pub any_sending: bool,
    pub sending_block: Option<usize>,
    pub pinned_blocks: &'a BTreeSet<usize>,
}

enum PendingEdit {
    Preamble { new_preamble: String },
    Block { index: usize, new_body: String },
    Append,
}

impl CardViewState {
    pub fn clear(&mut self) {
        self.per_file.clear();
        self.caches.clear();
        self.cached_file = None;
        self.pending_focus_block = None;
        self.pending_scroll_block = None;
    }

    pub fn on_file_opened(&mut self, path: &Path) {
        if let Some(state) = self.per_file.get_mut(path) {
            state.raw_fallback = false;
        }
        self.pending_focus_block = None;
        self.pending_scroll_block = None;
    }

    pub fn jump_to_block(&mut self, path: &Path, block_index: usize, block: &RequestBlock) {
        let state = self.per_file.entry(path.to_path_buf()).or_default();
        state.initialized = true;
        state.raw_fallback = false;
        if !block_matches_filter(block, &state.filter) {
            state.filter.clear();
        }
        state.expanded_blocks.insert(block_index);
        state.active_block = Some(block_index);
        self.pending_focus_block = None;
        self.pending_scroll_block = Some(block_index);
    }

    pub fn on_file_renamed(&mut self, old: &Path, new: &Path) {
        if let Some(state) = self.per_file.remove(old) {
            self.per_file.insert(new.to_path_buf(), state);
        }
        if self
            .cached_file
            .as_ref()
            .is_some_and(|(_, path)| path == old)
        {
            self.caches.clear();
            self.cached_file = None;
        }
    }

    pub fn on_dir_renamed(&mut self, old: &Path, new: &Path) {
        let mut migrated = Vec::new();
        self.per_file.retain(|key, value| {
            if let Ok(rest) = key.strip_prefix(old) {
                migrated.push((new.join(rest), std::mem::take(value)));
                false
            } else {
                true
            }
        });
        for (key, value) in migrated {
            self.per_file.insert(key, value);
        }
        if self
            .cached_file
            .as_ref()
            .is_some_and(|(_, path)| path.starts_with(old))
        {
            self.caches.clear();
            self.cached_file = None;
        }
    }

    pub fn on_file_deleted(&mut self, path: &Path) {
        self.per_file.remove(path);
        if self
            .cached_file
            .as_ref()
            .is_some_and(|(_, cached)| cached == path)
        {
            self.caches.clear();
            self.cached_file = None;
        }
    }

    pub fn on_dir_deleted(&mut self, path: &Path) {
        self.per_file.retain(|key, _| !key.starts_with(path));
        if self
            .cached_file
            .as_ref()
            .is_some_and(|(_, cached)| cached.starts_with(path))
        {
            self.caches.clear();
            self.cached_file = None;
        }
    }

    pub fn active_block(&self, path: &Path) -> Option<usize> {
        self.per_file.get(path).and_then(|state| state.active_block)
    }

    pub fn is_raw_fallback(&self, path: &Path) -> bool {
        self.per_file
            .get(path)
            .is_some_and(|state| state.raw_fallback)
    }

    pub fn exit_raw_fallback(&mut self, path: &Path) {
        if let Some(state) = self.per_file.get_mut(path) {
            state.raw_fallback = false;
        }
    }

    #[cfg(test)]
    pub fn file_state(&self, path: &Path) -> Option<&FileCardState> {
        self.per_file.get(path)
    }

    /// Summary string for the editor header right-hand side in Cards mode.
    /// Returns `None` when the raw fallback editor is active (caller shows `line N`).
    pub fn header_summary(&self, path: &Path, doc: &Document) -> Option<String> {
        if doc.blocks.is_empty() || self.is_raw_fallback(path) {
            return None;
        }
        let total = doc.blocks.len();
        let filter = self
            .per_file
            .get(path)
            .map(|state| state.filter.as_str())
            .unwrap_or("");
        if filter.trim().is_empty() {
            let noun = if total == 1 { "request" } else { "requests" };
            Some(format!("{total} {noun}"))
        } else {
            let shown = doc
                .blocks
                .iter()
                .filter(|block| block_matches_filter(block, filter))
                .count();
            Some(format!("{shown} / {total} shown"))
        }
    }

    fn ensure_cache_file(&mut self, root: Option<&Path>, path: &Path) {
        let key = (root.map(Path::to_path_buf), path.to_path_buf());
        if self.cached_file.as_ref() != Some(&key) {
            self.caches.clear();
            self.cached_file = Some(key);
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, ctx: CardShowContext<'_>) -> CardShowOutput {
        let p = Palette::of(ui.ctx());
        let CardShowContext {
            root,
            buffer,
            doc,
            raw_cache,
            layers,
            cached_responses,
            cursor_index,
            focus_editor,
            any_sending,
            sending_block,
            pinned_blocks,
        } = ctx;

        self.ensure_cache_file(root, &buffer.path);

        let raw_id = egui::Id::new((root, &buffer.path));
        let raw_has_focus = ui.ctx().memory(|memory| memory.has_focus(raw_id));

        let file_state = self.per_file.entry(buffer.path.clone()).or_default();
        if !file_state.initialized {
            file_state.initialized = true;
            match doc.blocks.len() {
                0 => {
                    file_state.raw_fallback = true;
                    file_state.active_block = None;
                }
                1 => {
                    file_state.raw_fallback = false;
                    file_state.expanded_blocks.insert(0);
                    file_state.active_block = Some(0);
                }
                _ => {
                    file_state.raw_fallback = false;
                    file_state.preamble_expanded = false;
                    file_state.expanded_blocks.clear();
                    file_state.active_block = Some(0);
                }
            }
        } else if doc.blocks.is_empty() {
            file_state.raw_fallback = true;
            file_state.active_block = None;
        } else if file_state.raw_fallback && !raw_has_focus && !*focus_editor {
            file_state.raw_fallback = false;
            if file_state.expanded_blocks.is_empty() && doc.blocks.len() == 1 {
                file_state.expanded_blocks.insert(0);
            }
            if file_state.active_block.is_none() {
                file_state.active_block = Some(0);
            }
        }

        if file_state.raw_fallback {
            let mut append_clicked = false;
            ui.horizontal(|ui| {
                if doc.blocks.is_empty() {
                    ui.label(
                        egui::RichText::new(
                            "Type a request below, or click + Request to add a card.",
                        )
                        .small()
                        .color(p.weak),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("+ Request")
                        .on_hover_text("Append a new request block")
                        .clicked()
                    {
                        append_clicked = true;
                    }
                });
            });
            ui.add_space(2.0);
            egui::ScrollArea::both()
                .id_salt((root, &buffer.path))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let output = editor::show(
                        ui,
                        buffer,
                        raw_cache,
                        raw_id,
                        layers,
                        Some(cached_responses),
                    );
                    if let Some(range) = output.cursor_range {
                        *cursor_index = range.primary.index.0;
                    }
                    if *focus_editor {
                        output.response.request_focus();
                        *focus_editor = false;
                    }
                });
            if append_clicked {
                let new_idx = parser::append_request(&mut buffer.text, "New request");
                file_state.filter.clear();
                file_state.raw_fallback = false;
                file_state.expanded_blocks.insert(new_idx);
                file_state.active_block = Some(new_idx);
                self.pending_focus_block = Some(new_idx);
                ui.ctx().request_repaint();
            }
            return CardShowOutput::default();
        }

        // Clamp persisted indices against the latest parse.
        file_state
            .expanded_blocks
            .retain(|&idx| idx < doc.blocks.len());
        if let Some(active) = file_state.active_block
            && active >= doc.blocks.len()
        {
            file_state.active_block = (!doc.blocks.is_empty()).then_some(doc.blocks.len() - 1);
        }
        if file_state.active_block.is_none() && !doc.blocks.is_empty() {
            file_state.active_block = Some(0);
        }

        let matching: Vec<usize> = doc
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(index, block)| {
                block_matches_filter(block, &file_state.filter).then_some(index)
            })
            .collect();

        let mut pending_edit: Option<PendingEdit> = None;
        let mut action: Option<CardAction> = None;

        // Card action bar (wraps cleanly in narrow vertical-split panes).
        let bar_width = ui.available_width();
        let filter_width = (bar_width - 250.0).clamp(110.0, 220.0);
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut file_state.filter)
                    .id(egui::Id::new(("card_filter", root, &buffer.path)))
                    .hint_text("Filter requests…")
                    .desired_width(filter_width),
            );
            if !file_state.filter.is_empty()
                && ui.small_button("×").on_hover_text("Clear filter").clicked()
            {
                file_state.filter.clear();
            }
            if ui
                .small_button("Expand all")
                .on_hover_text("Expand all shown request cards")
                .clicked()
            {
                for &index in &matching {
                    file_state.expanded_blocks.insert(index);
                }
                if file_state.filter.trim().is_empty() && doc.preamble.is_some() {
                    file_state.preamble_expanded = true;
                }
            }
            if ui
                .small_button("Collapse all")
                .on_hover_text("Collapse all shown request cards")
                .clicked()
            {
                for &index in &matching {
                    file_state.expanded_blocks.remove(&index);
                }
                file_state.preamble_expanded = false;
            }
            if ui
                .small_button("+ Request")
                .on_hover_text("Append a new request block")
                .clicked()
            {
                pending_edit = Some(PendingEdit::Append);
            }
        });
        ui.add_space(4.0);

        let known = editor::known_variables(&buffer.text, layers);
        let response_highlight = ResponseHighlightContext {
            current_file: &buffer.path,
            cached_responses,
        };
        let min_gutter_digits = (buffer.text.bytes().filter(|&b| b == b'\n').count() + 1)
            .to_string()
            .len();

        let show_preamble = doc.preamble.as_ref().is_some_and(|preamble| {
            let query = file_state.filter.trim();
            if query.is_empty() {
                return true;
            }
            let query = query.to_ascii_lowercase();
            preamble
                .variable_names
                .iter()
                .any(|name| name.to_ascii_lowercase().contains(&query))
        });

        let pending_focus_block = &mut self.pending_focus_block;
        let pending_scroll_block = &mut self.pending_scroll_block;
        let caches = &mut self.caches;

        egui::ScrollArea::vertical()
            .id_salt(("cards_vscroll", root, &buffer.path))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Preamble card.
                if show_preamble && let Some(preamble) = &doc.preamble {
                    theme::preamble_frame(&p).show(ui, |ui| {
                        let mut toggled = false;
                        ui.horizontal(|ui| {
                            let chevron = if file_state.preamble_expanded {
                                "▾"
                            } else {
                                "▸"
                            };
                            if ui
                                .add(
                                    egui::Label::new(egui::RichText::new(chevron).color(p.weak))
                                        .sense(egui::Sense::click()),
                                )
                                .clicked()
                            {
                                toggled = true;
                            }
                            let title = if preamble.variable_names.is_empty() {
                                "File header"
                            } else {
                                "File variables"
                            };
                            if ui
                                .add(
                                    egui::Label::new(
                                        egui::RichText::new(title).strong().color(p.text),
                                    )
                                    .sense(egui::Sense::click()),
                                )
                                .clicked()
                            {
                                toggled = true;
                            }
                            if !preamble.variable_names.is_empty() {
                                let count = preamble.variable_names.len();
                                let badge = if count == 1 {
                                    "1 var".to_owned()
                                } else {
                                    format!("{count} vars")
                                };
                                theme::pill(
                                    ui,
                                    badge,
                                    p.accent,
                                    p.tint(p.accent, if p.dark { 40 } else { 28 }),
                                );
                                let preview = preamble
                                    .variable_names
                                    .iter()
                                    .map(|name| format!("@{name}"))
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                if ui
                                    .add(
                                        egui::Label::new(
                                            egui::RichText::new(&preview)
                                                .monospace()
                                                .small()
                                                .color(p.weak),
                                        )
                                        .truncate()
                                        .sense(egui::Sense::click()),
                                    )
                                    .on_hover_text(&preview)
                                    .clicked()
                                {
                                    toggled = true;
                                }
                            }
                            let remaining = ui.available_width().max(0.0);
                            if remaining > 0.0
                                && ui
                                    .allocate_response(
                                        egui::vec2(remaining, ui.spacing().interact_size.y),
                                        egui::Sense::click(),
                                    )
                                    .clicked()
                            {
                                toggled = true;
                            }
                        });
                        if toggled {
                            file_state.preamble_expanded = !file_state.preamble_expanded;
                        }

                        if file_state.preamble_expanded {
                            ui.add_space(4.0);
                            ui.separator();
                            ui.add_space(2.0);
                            let has_following = preamble.bytes.end < buffer.text.len();
                            let raw_slice = &buffer.text[preamble.bytes.clone()];
                            let (initial_slice, trimmed_nl) = if has_following {
                                match raw_slice.strip_suffix('\n') {
                                    Some(stripped) => (stripped, true),
                                    None => (raw_slice, false),
                                }
                            } else {
                                (raw_slice, false)
                            };
                            let mut edit_text = initial_slice.to_owned();
                            let line_count = edit_text.bytes().filter(|&b| b == b'\n').count() + 1;
                            let editor_id = egui::Id::new(("preamble_editor", root, &buffer.path));
                            let cache = caches.entry(editor_id).or_default();
                            let output = egui::ScrollArea::horizontal()
                                .id_salt(("preamble_hscroll", root, &buffer.path))
                                .max_width(ui.available_width())
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    editor::show_slice(
                                        ui,
                                        &mut edit_text,
                                        cache,
                                        SliceConfig {
                                            kind: SyntaxKind::Http,
                                            id: editor_id,
                                            known: known.as_ref(),
                                            responses: Some(response_highlight),
                                            first_line_number: 1,
                                            desired_rows: line_count.max(2),
                                            min_gutter_digits,
                                        },
                                    )
                                })
                                .inner;
                            if (output.response.has_focus()
                                || output.response.gained_focus()
                                || output.response.clicked())
                                && let Some(range) = output.cursor_range
                            {
                                *cursor_index = range.primary.index.0;
                            }
                            if edit_text != initial_slice {
                                if trimmed_nl {
                                    edit_text.push('\n');
                                }
                                pending_edit = Some(PendingEdit::Preamble {
                                    new_preamble: edit_text,
                                });
                            }
                        }
                    });
                    ui.add_space(6.0);
                }

                // Request cards.
                if matching.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(24.0);
                        ui.label(
                            egui::RichText::new("No requests match the filter.").color(p.weak),
                        );
                        ui.add_space(6.0);
                        if ui.small_button("Clear filter").clicked() {
                            file_state.filter.clear();
                        }
                    });
                } else {
                    for &index in &matching {
                        let block = &doc.blocks[index];
                        let is_expanded = file_state.expanded_blocks.contains(&index);
                        let is_active = file_state.active_block == Some(index);
                        let is_sending = sending_block == Some(index);
                        let is_pinned = pinned_blocks.contains(&index);

                        let card_resp = theme::card_frame(&p, is_active)
                            .show(ui, |ui| {
                                let mut toggled = false;
                                ui.horizontal(|ui| {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if is_sending {
                                                ui.add_enabled(
                                                    false,
                                                    egui::Button::new("Sending…").small(),
                                                );
                                                ui.spinner();
                                            } else if ui
                                                .add_enabled(
                                                    !any_sending,
                                                    egui::Button::new("Send").small(),
                                                )
                                                .on_hover_text("Send this request · saves first")
                                                .clicked()
                                            {
                                                file_state.active_block = Some(index);
                                                action = Some(CardAction::Send(index));
                                            }

                                            if ui
                                                .add(theme::pin_button(&p, is_pinned))
                                                .on_hover_text(if is_pinned {
                                                    "Unpin this request from sidebar"
                                                } else {
                                                    "Pin this request to sidebar"
                                                })
                                                .clicked()
                                            {
                                                action = Some(CardAction::TogglePin(index));
                                            }

                                            ui.with_layout(
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    let chevron =
                                                        if is_expanded { "▾" } else { "▸" };
                                                    if ui
                                                        .add(
                                                            egui::Label::new(
                                                                egui::RichText::new(chevron)
                                                                    .color(p.weak),
                                                            )
                                                            .sense(egui::Sense::click()),
                                                        )
                                                        .clicked()
                                                    {
                                                        toggled = true;
                                                    }

                                                    match &block.request {
                                                        Ok(req) => {
                                                            if theme::method_pill(
                                                                ui,
                                                                &req.method,
                                                                &p,
                                                            )
                                                            .clicked()
                                                            {
                                                                toggled = true;
                                                            }
                                                        }
                                                        Err(err) => {
                                                            if theme::error_pill(ui, &p)
                                                                .on_hover_text(err)
                                                                .clicked()
                                                            {
                                                                toggled = true;
                                                            }
                                                        }
                                                    }

                                                    if ui
                                                        .add(
                                                            egui::Label::new(
                                                                egui::RichText::new(&block.name)
                                                                    .strong()
                                                                    .color(p.text),
                                                            )
                                                            .sense(egui::Sense::click()),
                                                        )
                                                        .clicked()
                                                    {
                                                        toggled = true;
                                                    }

                                                    if let Some(request_id) = &block.request_id {
                                                        let is_cached = cached_responses.contains(
                                                            &(
                                                                buffer.path.clone(),
                                                                request_id.clone(),
                                                            ),
                                                        );
                                                        let (fg, bg, tip) = if is_cached {
                                                            (
                                                                p.success,
                                                                p.tint(
                                                                    p.success,
                                                                    if p.dark { 42 } else { 28 },
                                                                ),
                                                                format!(
                                                                    "Named request @{request_id} · response cached in memory"
                                                                ),
                                                            )
                                                        } else {
                                                            (
                                                                p.weak,
                                                                p.widget,
                                                                format!(
                                                                    "Named request @{request_id} · run to cache response"
                                                                ),
                                                            )
                                                        };
                                                        if theme::clickable_pill(
                                                            ui,
                                                            format!("@{request_id}"),
                                                            fg,
                                                            bg,
                                                        )
                                                        .on_hover_text(tip)
                                                        .clicked()
                                                        {
                                                            toggled = true;
                                                        }
                                                    }

                                                    match &block.request {
                                                        Ok(req) => {
                                                            if ui
                                                                .add(
                                                                    egui::Label::new(
                                                                        egui::RichText::new(
                                                                            &req.url,
                                                                        )
                                                                        .monospace()
                                                                        .small()
                                                                        .color(p.weak),
                                                                    )
                                                                    .truncate()
                                                                    .sense(egui::Sense::click()),
                                                                )
                                                                .on_hover_text(&req.url)
                                                                .clicked()
                                                            {
                                                                toggled = true;
                                                            }
                                                        }
                                                        Err(err) => {
                                                            if ui
                                                                .add(
                                                                    egui::Label::new(
                                                                        egui::RichText::new(err)
                                                                            .small()
                                                                            .color(p.danger),
                                                                    )
                                                                    .truncate()
                                                                    .sense(egui::Sense::click()),
                                                                )
                                                                .on_hover_text(err)
                                                                .clicked()
                                                            {
                                                                toggled = true;
                                                            }
                                                        }
                                                    }

                                                    let remaining = ui.available_width().max(0.0);
                                                    if remaining > 0.0
                                                        && ui
                                                            .allocate_response(
                                                                egui::vec2(
                                                                    remaining,
                                                                    ui.spacing().interact_size.y,
                                                                ),
                                                                egui::Sense::click(),
                                                            )
                                                            .clicked()
                                                    {
                                                        toggled = true;
                                                    }
                                                },
                                            );
                                        },
                                    );
                                });

                                if toggled {
                                    file_state.active_block = Some(index);
                                    if is_expanded {
                                        file_state.expanded_blocks.remove(&index);
                                    } else {
                                        file_state.expanded_blocks.insert(index);
                                    }
                                }

                                if is_expanded {
                                    ui.add_space(4.0);
                                    ui.separator();
                                    ui.add_space(2.0);
                                    let has_following = block.body_bytes.end < buffer.text.len();
                                    let raw_slice = &buffer.text[block.body_bytes.clone()];
                                    let (initial_slice, trimmed_nl) = if has_following {
                                        match raw_slice.strip_suffix('\n') {
                                            Some(stripped) => (stripped, true),
                                            None => (raw_slice, false),
                                        }
                                    } else {
                                        (raw_slice, false)
                                    };
                                    let mut edit_text = initial_slice.to_owned();
                                    let line_count =
                                        edit_text.bytes().filter(|&b| b == b'\n').count() + 1;
                                    let editor_id =
                                        egui::Id::new(("card_editor", root, &buffer.path, index));
                                    let cache = caches.entry(editor_id).or_default();
                                    let output = egui::ScrollArea::horizontal()
                                        .id_salt(("card_hscroll", root, &buffer.path, index))
                                        .max_width(ui.available_width())
                                        .auto_shrink([false, true])
                                        .show(ui, |ui| {
                                            editor::show_slice(
                                                ui,
                                                &mut edit_text,
                                                cache,
                                                SliceConfig {
                                                    kind: SyntaxKind::Http,
                                                    id: editor_id,
                                                    known: known.as_ref(),
                                                    responses: Some(response_highlight),
                                                    first_line_number: block.body_start_line + 1,
                                                    desired_rows: line_count.max(3),
                                                    min_gutter_digits,
                                                },
                                            )
                                        })
                                        .inner;

                                    if output.response.has_focus()
                                        || output.response.gained_focus()
                                        || output.response.clicked()
                                    {
                                        file_state.active_block = Some(index);
                                        if let Some(range) = output.cursor_range {
                                            let prefix_chars = buffer.text
                                                [..block.body_bytes.start]
                                                .chars()
                                                .count();
                                            *cursor_index = prefix_chars + range.primary.index.0;
                                        }
                                    }

                                    if *pending_focus_block == Some(index) {
                                        output.response.request_focus();
                                        output.response.scroll_to_me(Some(egui::Align::Center));
                                        *pending_focus_block = None;
                                    } else if *focus_editor && is_active {
                                        output.response.request_focus();
                                        *focus_editor = false;
                                    }

                                    if edit_text != initial_slice {
                                        if trimmed_nl {
                                            edit_text.push('\n');
                                        }
                                        pending_edit = Some(PendingEdit::Block {
                                            index,
                                            new_body: edit_text,
                                        });
                                    }
                                }
                            })
                            .response;
                        if *pending_scroll_block == Some(index) {
                            card_resp.scroll_to_me(Some(egui::Align::Center));
                            *pending_scroll_block = None;
                        }
                        ui.add_space(6.0);
                    }
                }
            });

        // Clear any unconsumed focus request (e.g. when a multi-request file opens collapsed).
        *focus_editor = false;

        let mut blocks_inserted = None;

        // Apply any slice edit or append AFTER rendering all cards so byte ranges in `doc`
        // stay valid throughout the frame.
        if let Some(edit) = pending_edit {
            match edit {
                PendingEdit::Preamble { new_preamble } => {
                    if let Some(preamble) = &doc.preamble {
                        parser::replace_preamble(&mut buffer.text, preamble, &new_preamble);
                    }
                }
                PendingEdit::Block { index, new_body } => {
                    let old_count = doc.blocks.len();
                    parser::replace_block_body(&mut buffer.text, &doc.blocks[index], &new_body);
                    let new_count = parser::parse_document(&buffer.text).blocks.len();
                    if new_count > old_count {
                        let delta = new_count - old_count;
                        let shifted: BTreeSet<usize> = file_state
                            .expanded_blocks
                            .iter()
                            .map(|&i| if i > index { i + delta } else { i })
                            .collect();
                        file_state.expanded_blocks = shifted;
                        for new_i in (index + 1)..=(index + delta) {
                            file_state.expanded_blocks.insert(new_i);
                        }
                        blocks_inserted = Some((index, delta));
                    }
                }
                PendingEdit::Append => {
                    let new_idx = parser::append_request(&mut buffer.text, "New request");
                    file_state.filter.clear();
                    file_state.raw_fallback = false;
                    file_state.expanded_blocks.insert(new_idx);
                    file_state.active_block = Some(new_idx);
                    self.pending_focus_block = Some(new_idx);
                }
            }
            ui.ctx().request_repaint();
        }

        CardShowOutput {
            action,
            blocks_inserted,
        }
    }
}

pub fn block_matches_filter(block: &RequestBlock, filter: &str) -> bool {
    let query = filter.trim();
    if query.is_empty() {
        return true;
    }
    let query = query.to_ascii_lowercase();
    if block.name.to_ascii_lowercase().contains(&query) {
        return true;
    }
    if block
        .request_id
        .as_deref()
        .is_some_and(|id| id.to_ascii_lowercase().contains(&query))
    {
        return true;
    }
    if let Ok(req) = &block.request
        && (req.method.to_ascii_lowercase().contains(&query)
            || req.url.to_ascii_lowercase().contains(&query))
    {
        return true;
    }
    false
}
