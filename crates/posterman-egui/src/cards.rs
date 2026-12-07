use crate::{
    editor::{self, EditBuffer, HighlightCache, SliceConfig, SliceSyntax, VariableFieldConfig},
    icons,
    theme::{self, Palette},
};
use eframe::egui;
use posterman_core::{
    editor::{EditorBuffer, SyntaxKind},
    highlight::{ResponseHighlightContext, TokenKind, headers_json_content_type},
    json_tree::contains_ascii_case_insensitive,
    parser::{self, Document, Request, RequestBlock},
};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};

const STANDARD_METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

fn is_write_method(method: &str) -> bool {
    matches!(
        method.to_ascii_uppercase().as_str(),
        "POST" | "PUT" | "PATCH"
    )
}

fn validate_url_draft(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Some("URL cannot be empty")
    } else if trimmed.chars().any(char::is_whitespace) {
        Some("URL cannot contain spaces")
    } else {
        None
    }
}

fn validate_header_name(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Some("Header name cannot be empty")
    } else if trimmed.contains(':') {
        Some("Header name cannot contain ':'")
    } else if trimmed.starts_with('#') || trimmed.starts_with("//") {
        Some("Header name cannot start with '#' or '//'")
    } else if trimmed.starts_with(['?', '&']) {
        Some("Header name cannot start with '?' or '&'")
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditorViewMode {
    #[default]
    Cards,
    Raw,
}

#[derive(Default)]
struct BlockEditDraft {
    /// Transient URL while the user clears or types whitespace mid-edit.
    url: Option<String>,
    /// Transient header names keyed by header row index (empty / invalid / trailing whitespace).
    header_names: HashMap<usize, String>,
    /// Transient header values keyed by header row index (leading/trailing whitespace mid-typing).
    header_values: HashMap<usize, String>,
    /// Pending new header row added via `+ Header` before a valid non-empty name is typed.
    pending_header: Option<(String, String)>,
    /// Request focus on the pending header's Name field on the next render.
    focus_pending_header: bool,
    /// Request focus on the request Body field right after clicking `+ Body`.
    focus_body: bool,
}

impl BlockEditDraft {
    /// Remove the draft entries for `removed` and shift indices above it down by 1 so
    /// unsaved drafts on other headers in the same card remain intact.
    fn remove_header_at(&mut self, removed: usize) {
        self.header_names = self
            .header_names
            .drain()
            .filter_map(|(k, v)| match k.cmp(&removed) {
                std::cmp::Ordering::Less => Some((k, v)),
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some((k - 1, v)),
            })
            .collect();
        self.header_values = self
            .header_values
            .drain()
            .filter_map(|(k, v)| match k.cmp(&removed) {
                std::cmp::Ordering::Less => Some((k, v)),
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some((k - 1, v)),
            })
            .collect();
    }
}

#[derive(Default)]
pub struct FileCardState {
    pub initialized: bool,
    pub preamble_expanded: bool,
    pub expanded_blocks: BTreeSet<usize>,
    pub body_shown_blocks: BTreeSet<usize>,
    pub active_block: Option<usize>,
    pub filter: String,
    /// Stay in raw editor fallback while the user is actively typing in a
    /// newly opened empty/preamble-only file so typing `### Name` never loses focus.
    pub raw_fallback: bool,
    drafts: HashMap<usize, BlockEditDraft>,
    /// Cached `(buffer_revision, byte_offset, char_offset)` to avoid O(file_len)
    /// `chars().count()` scans on every frame while a card field is focused.
    cached_char_offset: Option<(u64, usize, usize)>,
    /// Cached matching block indices keyed by `(buffer_revision, filter_text)`.
    cached_matching: Option<(u64, String, Vec<usize>)>,
    /// Measured card heights (including trailing gap) for off-screen culling in large files.
    card_heights: HashMap<usize, f32>,
    collapsed_card_height: f32,
}

impl FileCardState {
    fn char_offset_for(&mut self, buffer_rev: u64, source: &str, byte_offset: usize) -> usize {
        if let Some((rev, cached_byte, cached_char)) = self.cached_char_offset
            && rev == buffer_rev
            && cached_byte == byte_offset
        {
            return cached_char;
        }
        let char_offset = source[..byte_offset].chars().count();
        self.cached_char_offset = Some((buffer_rev, byte_offset, char_offset));
        char_offset
    }
}

struct RenameState {
    path: PathBuf,
    block_index: usize,
    draft: String,
    initial: String,
    needs_focus: bool,
}

#[derive(Default)]
pub struct CardViewState {
    pub mode: EditorViewMode,
    per_file: HashMap<PathBuf, FileCardState>,
    caches: HashMap<egui::Id, (u64, HighlightCache)>,
    frame_counter: u64,
    cached_file: Option<(Option<PathBuf>, PathBuf)>,
    pending_focus_block: Option<usize>,
    pending_scroll_block: Option<usize>,
    renaming: Option<RenameState>,
    /// Tracks the previous click on a card title (including pointer position) so
    /// double-clicking in place on the title still triggers inline rename even when
    /// click 1 hides/shows the method pill and shifts the title horizontally, while
    /// clicks elsewhere on the header never falsely trigger rename.
    last_title_click: Option<(PathBuf, usize, f64, egui::Pos2)>,
}

pub enum CardAction {
    Send(usize),
    TogglePin(usize),
}

#[derive(Default)]
pub struct CardShowOutput {
    pub action: Option<CardAction>,
    pub blocks_inserted: Option<(usize, usize)>,
    pub renamed_block: Option<usize>,
}

pub struct CardShowContext<'a> {
    pub root: Option<&'a Path>,
    pub buffer: &'a mut EditorBuffer,
    pub doc: &'a Document,
    pub raw_cache: &'a mut HighlightCache,
    pub known: Option<&'a BTreeSet<String>>,
    pub known_rev: u64,
    pub cached_responses: &'a BTreeSet<(PathBuf, String)>,
    pub responses_rev: u64,
    pub cursor_index: &'a mut usize,
    pub focus_editor: &'a mut bool,
    pub any_sending: bool,
    pub sending_block: Option<usize>,
    pub pinned_blocks: &'a BTreeSet<usize>,
}

enum PendingEdit {
    Preamble {
        new_preamble: String,
    },
    BlockRaw {
        index: usize,
        new_body: String,
    },
    SetMethod {
        index: usize,
        method: String,
    },
    SetUrl {
        index: usize,
        url: String,
    },
    SetHeader {
        index: usize,
        header_index: usize,
        name: String,
        value: String,
    },
    AddHeader {
        index: usize,
        name: String,
        value: String,
    },
    RemoveHeader {
        index: usize,
        header_index: usize,
    },
    SetBody {
        index: usize,
        new_body: String,
    },
    Append,
}

impl CardViewState {
    pub fn clear(&mut self) {
        self.per_file.clear();
        self.caches.clear();
        self.cached_file = None;
        self.pending_focus_block = None;
        self.pending_scroll_block = None;
        self.renaming = None;
        self.last_title_click = None;
    }

    pub fn on_file_opened(&mut self, path: &Path) {
        if let Some(state) = self.per_file.get_mut(path) {
            state.raw_fallback = false;
        }
        self.pending_focus_block = None;
        self.pending_scroll_block = None;
        self.renaming = None;
        self.last_title_click = None;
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
        self.renaming = None;
        self.last_title_click = None;
    }

    pub fn on_file_renamed(&mut self, old: &Path, new: &Path) {
        if let Some(state) = self.per_file.remove(old) {
            self.per_file.insert(new.to_path_buf(), state);
        }
        if self.renaming.as_ref().is_some_and(|r| r.path == old) {
            self.renaming = None;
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
            .renaming
            .as_ref()
            .is_some_and(|r| r.path.starts_with(old))
        {
            self.renaming = None;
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
        if self.renaming.as_ref().is_some_and(|r| r.path == path) {
            self.renaming = None;
        }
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
            .renaming
            .as_ref()
            .is_some_and(|r| r.path.starts_with(path))
        {
            self.renaming = None;
        }
        if self
            .cached_file
            .as_ref()
            .is_some_and(|(_, cached)| cached.starts_with(path))
        {
            self.caches.clear();
            self.cached_file = None;
        }
    }

    /// Commit any active inline title rename for `path` into `text`, returning the renamed block
    /// index if `text` changed.
    pub fn commit_active_rename(&mut self, path: &Path, text: &mut String) -> Option<usize> {
        let state = self.renaming.take()?;
        if state.path != path || state.draft == state.initial {
            return None;
        }
        let doc = parser::parse_document(text);
        let block = doc.blocks.get(state.block_index)?;
        parser::rename_block(text, block, &state.draft).then_some(state.block_index)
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
        self.frame_counter = self.frame_counter.wrapping_add(1);
        let current_frame = self.frame_counter;
        let CardShowContext {
            root,
            buffer,
            doc,
            raw_cache,
            known,
            known_rev,
            cached_responses,
            responses_rev,
            cursor_index,
            focus_editor,
            any_sending,
            sending_block,
            pinned_blocks,
        } = ctx;

        self.ensure_cache_file(root, &buffer.path);
        let buffer_rev = buffer.revision();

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
            self.renaming = None;
            let mut append_clicked = false;
            ui.horizontal(|ui| {
                if doc.blocks.is_empty() {
                    ui.label(
                        egui::RichText::new("Type a request below, or click + to add a card.")
                            .small()
                            .color(p.weak),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::accent_icon_button(ui, icons::PLUS, "+ Request", true, &p)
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
                        known,
                        Some(known_rev),
                        Some(cached_responses),
                        Some(responses_rev),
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
                buffer.mark_modified();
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
        file_state
            .body_shown_blocks
            .retain(|&idx| idx < doc.blocks.len());
        file_state.drafts.retain(|&idx, _| idx < doc.blocks.len());
        file_state
            .card_heights
            .retain(|&idx, _| idx < doc.blocks.len());
        if let Some(active) = file_state.active_block
            && active >= doc.blocks.len()
        {
            file_state.active_block = (!doc.blocks.is_empty()).then_some(doc.blocks.len() - 1);
        }
        if file_state.active_block.is_none() && !doc.blocks.is_empty() {
            file_state.active_block = Some(0);
        }

        let needs_matching_rebuild = file_state
            .cached_matching
            .as_ref()
            .is_none_or(|(rev, filter, _)| *rev != buffer_rev || filter != &file_state.filter);
        if needs_matching_rebuild {
            let computed: Vec<usize> = doc
                .blocks
                .iter()
                .enumerate()
                .filter_map(|(index, block)| {
                    block_matches_filter(block, &file_state.filter).then_some(index)
                })
                .collect();
            file_state.cached_matching = Some((buffer_rev, file_state.filter.clone(), computed));
        }
        let matching: Vec<usize> = file_state
            .cached_matching
            .as_ref()
            .map(|(_, _, list)| list.clone())
            .unwrap_or_default();

        if self.renaming.as_ref().is_some_and(|r| {
            r.path != buffer.path
                || r.block_index >= doc.blocks.len()
                || !matching.contains(&r.block_index)
        }) {
            self.renaming = None;
        }

        let mut pending_edits: Vec<PendingEdit> = Vec::new();
        let mut action: Option<CardAction> = None;
        let mut start_rename: Option<usize> = None;
        let mut commit_rename = false;
        let mut cancel_rename = false;

        // Card action bar: Explorer-style inline filter + compact Lucide icon actions.
        let can_expand = matching
            .iter()
            .any(|idx| !file_state.expanded_blocks.contains(idx))
            || (file_state.filter.trim().is_empty()
                && doc.preamble.is_some()
                && !file_state.preamble_expanded);
        let can_collapse = matching
            .iter()
            .any(|idx| file_state.expanded_blocks.contains(idx))
            || file_state.preamble_expanded;

        ui.horizontal(|ui| {
            let filter_id = egui::Id::new(("card_filter", root, &buffer.path));
            let filter_focused = ui.ctx().memory(|mem| mem.has_focus(filter_id));
            let icons_reserve = 92.0;
            let bar_width = (ui.available_width() - icons_reserve).clamp(110.0, 340.0);
            theme::inline_input_frame(&p, filter_focused).show(ui, |ui| {
                ui.set_width((bar_width - 16.0).max(94.0));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.label(
                        icons::rich(ui.ctx(), icons::SEARCH)
                            .size(12.5)
                            .color(if filter_focused { p.accent } else { p.weak }),
                    );
                    let has_query = !file_state.filter.is_empty();
                    let clear_reserve = if has_query { 22.0 } else { 0.0 };
                    let edit_w = (ui.available_width() - clear_reserve).max(40.0);
                    let output = egui::TextEdit::singleline(&mut file_state.filter)
                        .id(filter_id)
                        .frame(egui::Frame::NONE)
                        .hint_text(egui::RichText::new("Filter requests…").color(p.weak))
                        .desired_width(edit_w)
                        .show(ui);
                    if (output.response.has_focus() || output.response.lost_focus())
                        && !file_state.filter.is_empty()
                        && ui
                            .ctx()
                            .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                    {
                        file_state.filter.clear();
                    }
                    if has_query {
                        let clear_resp = ui.add(
                            egui::Button::new(
                                icons::rich(ui.ctx(), icons::X).size(12.0).color(p.weak),
                            )
                            .frame(false)
                            .min_size(egui::Vec2::splat(16.0)),
                        );
                        clear_resp.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                ui.is_enabled(),
                                "×",
                            )
                        });
                        if clear_resp.on_hover_text("Clear filter").clicked() {
                            file_state.filter.clear();
                        }
                    }
                });
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 3.0;

                if theme::accent_icon_button(ui, icons::PLUS, "+ Request", true, &p)
                    .on_hover_text("Append a new request block")
                    .clicked()
                {
                    pending_edits.push(PendingEdit::Append);
                }

                theme::vertical_hairline(ui, 14.0, &p);

                if theme::icon_button(
                    ui,
                    icons::CHEVRONS_DOWN_UP,
                    "Collapse all",
                    false,
                    can_collapse,
                    &p,
                )
                .on_hover_text("Collapse all shown request cards")
                .clicked()
                {
                    for &index in &matching {
                        file_state.expanded_blocks.remove(&index);
                    }
                    file_state.preamble_expanded = false;
                }

                if theme::icon_button(
                    ui,
                    icons::CHEVRONS_UP_DOWN,
                    "Expand all",
                    false,
                    can_expand,
                    &p,
                )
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
            });
        });
        ui.add_space(4.0);

        let response_highlight = ResponseHighlightContext {
            current_file: &buffer.path,
            cached_responses,
        };

        let show_preamble = doc.preamble.as_ref().is_some_and(|preamble| {
            let query = file_state.filter.trim();
            if query.is_empty() {
                return true;
            }
            preamble
                .variable_names
                .iter()
                .any(|name| contains_ascii_case_insensitive(name, query))
        });

        let pending_focus_block = &mut self.pending_focus_block;
        let pending_scroll_block = &mut self.pending_scroll_block;
        let caches = &mut self.caches;
        let renaming = &mut self.renaming;
        let last_title_click = &mut self.last_title_click;
        let now = ui.input(|i| i.time);

        egui::ScrollArea::vertical()
            .id_salt(("cards_vscroll", root, &buffer.path))
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                let scroll_origin_y = ui.cursor().top();
                // Preamble card.
                if show_preamble && let Some(preamble) = &doc.preamble {
                    let preamble_bg_idx = ui.painter().add(egui::Shape::Noop);
                    let preamble_scope = ui.scope_builder(
                        egui::UiBuilder::new()
                            .id_salt(("preamble_card", root, &buffer.path))
                            .sense(egui::Sense::hover()),
                        |ui| {
                            theme::preamble_container_frame().show(ui, |ui| {
                                let header_bg_idx = ui.painter().add(egui::Shape::Noop);
                                let header_scope = ui.scope_builder(
                                    egui::UiBuilder::new()
                                        .id_salt(("preamble_header", root, &buffer.path))
                                        .sense(egui::Sense::click()),
                                    |ui| {
                                        ui.set_min_width(ui.available_width().max(1.0));
                                        ui.horizontal(|ui| {
                                            let chevron = if file_state.preamble_expanded {
                                                icons::CHEVRON_DOWN
                                            } else {
                                                icons::CHEVRON_RIGHT
                                            };
                                            ui.add(
                                                egui::Label::new(
                                                    icons::rich(ui.ctx(), chevron)
                                                        .size(12.0)
                                                        .color(p.weak),
                                                )
                                                .selectable(false),
                                            );
                                            let var_color = if preamble.variable_names.is_empty() {
                                                p.weak
                                            } else {
                                                p.accent
                                            };
                                            ui.add(
                                                egui::Label::new(
                                                    icons::rich(ui.ctx(), icons::VARIABLE)
                                                        .size(13.0)
                                                        .color(var_color),
                                                )
                                                .selectable(false),
                                            );
                                            let title = if preamble.variable_names.is_empty() {
                                                "File header"
                                            } else {
                                                "File variables"
                                            };
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(title)
                                                        .strong()
                                                        .color(p.text),
                                                )
                                                .selectable(false),
                                            );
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
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&preview)
                                                            .monospace()
                                                            .small()
                                                            .color(p.weak),
                                                    )
                                                    .selectable(false)
                                                    .truncate(),
                                                )
                                                .on_hover_text(&preview);
                                            }
                                            let remaining = ui.available_width().max(0.0);
                                            if remaining > 0.0 {
                                                ui.allocate_space(egui::vec2(
                                                    remaining,
                                                    ui.spacing().interact_size.y,
                                                ));
                                            }
                                        });
                                    },
                                );
                                let header_resp = header_scope.response;
                                let header_rect = header_resp.rect.expand2(egui::vec2(4.0, 2.0));
                                if header_resp.hovered() {
                                    ui.painter().set(
                                        header_bg_idx,
                                        egui::Shape::rect_filled(
                                            header_rect,
                                            egui::CornerRadius::same(6),
                                            p.tint(p.text, if p.dark { 10 } else { 7 }),
                                        ),
                                    );
                                }
                                theme::paint_focus_ring(
                                    ui.painter(),
                                    header_rect,
                                    egui::CornerRadius::same(6),
                                    &header_resp,
                                    &p,
                                );
                                if header_resp.clicked() {
                                    file_state.preamble_expanded = !file_state.preamble_expanded;
                                }

                                if file_state.preamble_expanded {
                                    ui.add_space(3.0);
                                    theme::hairline(ui, &p);
                                    ui.add_space(4.0);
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
                                    let mut edit_buf = EditBuffer::new(initial_slice);
                                    let line_count =
                                        initial_slice.bytes().filter(|&b| b == b'\n').count() + 1;
                                    let editor_id =
                                        egui::Id::new(("preamble_editor", root, &buffer.path));
                                    let editor_focused =
                                        ui.ctx().memory(|mem| mem.has_focus(editor_id));
                                    let entry = caches.entry(editor_id).or_default();
                                    entry.0 = current_frame;
                                    let cache = &mut entry.1;
                                    let output = theme::card_field_frame_focused(&p, editor_focused)
                                        .show(ui, |ui| {
                                            egui::ScrollArea::horizontal()
                                                .id_salt(("preamble_hscroll", root, &buffer.path))
                                                .max_width(ui.available_width())
                                                .auto_shrink([false, true])
                                                .show(ui, |ui| {
                                                    editor::show_slice(
                                                        ui,
                                                        &mut edit_buf,
                                                        cache,
                                                        SliceConfig {
                                                            syntax: SliceSyntax::File(
                                                                SyntaxKind::Http,
                                                            ),
                                                            id: editor_id,
                                                            known,
                                                            known_rev: Some(known_rev),
                                                            responses: Some(response_highlight),
                                                            responses_rev: Some(responses_rev),
                                                            first_line_number: 1,
                                                            desired_rows: line_count.max(2),
                                                            min_gutter_digits: 1,
                                                            show_line_numbers: false,
                                                            hint_text: None,
                                                            frame: false,
                                                        },
                                                    )
                                                })
                                                .inner
                                        })
                                        .inner;
                                    if (output.response.has_focus()
                                        || output.response.gained_focus()
                                        || output.response.clicked())
                                        && let Some(range) = output.cursor_range
                                    {
                                        *cursor_index = range.primary.index.0;
                                    }
                                    if let Some(mut edit_text) = edit_buf.into_changed() {
                                        if trimmed_nl {
                                            edit_text.push('\n');
                                        }
                                        pending_edits.push(PendingEdit::Preamble {
                                            new_preamble: edit_text,
                                        });
                                    }
                                }
                            });
                        },
                    );
                    let preamble_resp = preamble_scope.response;
                    theme::paint_preamble_surface(
                        ui.painter(),
                        preamble_bg_idx,
                        preamble_resp.rect,
                        preamble_resp.hovered(),
                        &p,
                    );
                    ui.add_space(5.0);
                }

                // Request cards.
                if matching.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(28.0);
                        ui.label(
                            icons::rich(ui.ctx(), icons::SEARCH)
                                .size(22.0)
                                .color(p.weak),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new("No matching requests")
                                .strong()
                                .color(p.text),
                        );
                        ui.label(
                            egui::RichText::new("Try a different name, method, or URL.")
                                .small()
                                .color(p.weak),
                        );
                        ui.add_space(8.0);
                        if ui.small_button("Clear filter").clicked() {
                            file_state.filter.clear();
                        }
                    });
                } else {
                    let send_btn_size = theme::labeled_icon_button_size(ui, icons::SEND, "Send");
                    let enable_culling = matching.len() > 20;
                    let default_collapsed_h = if file_state.collapsed_card_height > 0.0 {
                        file_state.collapsed_card_height
                    } else {
                        44.0
                    };
                    let overscan = 250.0_f32;
                    for &index in &matching {
                        let block = &doc.blocks[index];
                        let is_expanded = file_state.expanded_blocks.contains(&index);
                        let is_active = file_state.active_block == Some(index);
                        let is_sending = sending_block == Some(index);
                        let is_pinned = pinned_blocks.contains(&index);
                        let is_renaming = renaming
                            .as_ref()
                            .is_some_and(|r| r.block_index == index);

                        if enable_culling
                            && !is_expanded
                            && !is_renaming
                            && *pending_scroll_block != Some(index)
                            && *pending_focus_block != Some(index)
                            && !(*focus_editor && is_active)
                        {
                            let est_h = file_state
                                .card_heights
                                .get(&index)
                                .copied()
                                .unwrap_or(default_collapsed_h);
                            let rel_y = ui.cursor().top() - scroll_origin_y;
                            if rel_y + est_h < viewport.min.y - overscan
                                || rel_y > viewport.max.y + overscan
                            {
                                ui.allocate_space(egui::vec2(ui.available_width().max(1.0), est_h));
                                continue;
                            }
                        }

                        let bg_idx = ui.painter().add(egui::Shape::Noop);
                        let card_scope = ui.scope_builder(
                            egui::UiBuilder::new()
                                .id_salt(("card_box", root, &buffer.path, index))
                                .sense(egui::Sense::hover()),
                            |ui| {
                                theme::card_container_frame().show(ui, |ui| {
                                    let mut toggled = false;
                                    let mut title_click_pos: Option<egui::Pos2> = None;
                                    let mut non_title_click_pos: Option<egui::Pos2> = None;
                                    ui.horizontal(|ui| {
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.x = 3.0;
                                                if is_sending {
                                                    ui.allocate_ui_with_layout(
                                                        send_btn_size,
                                                        egui::Layout::centered_and_justified(
                                                            egui::Direction::LeftToRight,
                                                        ),
                                                        |ui| {
                                                            ui.spinner().on_hover_text(
                                                                "Sending request…",
                                                            );
                                                        },
                                                    );
                                                } else if theme::accent_labeled_icon_button(
                                                    ui,
                                                    icons::SEND,
                                                    "Send",
                                                    !any_sending,
                                                    &p,
                                                )
                                                .on_hover_text("Send this request · saves first")
                                                .clicked()
                                                {
                                                    file_state.active_block = Some(index);
                                                    action = Some(CardAction::Send(index));
                                                }

                                                if theme::labeled_icon_button(
                                                    ui,
                                                    icons::PIN,
                                                    if is_pinned { "Pinned" } else { "Pin" },
                                                    is_pinned,
                                                    true,
                                                    &p,
                                                )
                                                .on_hover_text(if is_pinned {
                                                    "Unpin this request from sidebar"
                                                } else {
                                                    "Pin this request to sidebar"
                                                })
                                                .clicked()
                                                {
                                                    action = Some(CardAction::TogglePin(index));
                                                }

                                                ui.add_space(4.0);

                                                let header_bg_idx =
                                                    ui.painter().add(egui::Shape::Noop);
                                                let header_sense = if is_renaming {
                                                    egui::Sense::hover()
                                                } else {
                                                    egui::Sense::click()
                                                };
                                                let header_scope = ui.scope_builder(
                                                    egui::UiBuilder::new()
                                                        .id_salt((
                                                            "card_header",
                                                            root,
                                                            &buffer.path,
                                                            index,
                                                        ))
                                                        .sense(header_sense),
                                                    |ui| {
                                                        ui.set_min_size(egui::vec2(
                                                            ui.available_width().max(1.0),
                                                            26.0,
                                                        ));
                                                        ui.with_layout(
                                                            egui::Layout::left_to_right(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                ui.spacing_mut().item_spacing.x =
                                                                    7.0;
                                                                let chevron = if is_expanded {
                                                                    icons::CHEVRON_DOWN
                                                                } else {
                                                                    icons::CHEVRON_RIGHT
                                                                };
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        icons::rich(
                                                                            ui.ctx(),
                                                                            chevron,
                                                                        )
                                                                        .size(12.0)
                                                                        .color(p.weak),
                                                                    )
                                                                    .selectable(false),
                                                                );

                                                                if !is_expanded
                                                                    || block.request.is_err()
                                                                {
                                                                    let pill_resp = match &block
                                                                        .request
                                                                    {
                                                                        Ok(req) => {
                                                                            theme::method_pill(
                                                                                ui,
                                                                                &req.method,
                                                                                &p,
                                                                            )
                                                                        }
                                                                        Err(err) => {
                                                                            theme::error_pill(
                                                                                ui, &p,
                                                                            )
                                                                            .on_hover_text(err)
                                                                        }
                                                                    };
                                                                    if pill_resp.clicked() {
                                                                        toggled = true;
                                                                        non_title_click_pos =
                                                                            pill_resp
                                                                                .interact_pointer_pos()
                                                                                .or(Some(
                                                                                    pill_resp
                                                                                        .rect
                                                                                        .center(),
                                                                                ));
                                                                    }
                                                                    attach_card_context_menu(
                                                                        &pill_resp,
                                                                        index,
                                                                        is_expanded,
                                                                        &mut toggled,
                                                                        &mut start_rename,
                                                                    );
                                                                }

                                                                if is_renaming {
                                                                    if let Some(rename) =
                                                                        renaming.as_mut()
                                                                    {
                                                                        let rename_id =
                                                                            egui::Id::new((
                                                                                "card_rename",
                                                                                root,
                                                                                &buffer.path,
                                                                                index,
                                                                            ));
                                                                        let escape_pressed =
                                                                            ui.input(|i| {
                                                                                i.key_pressed(
                                                                                    egui::Key::Escape,
                                                                                )
                                                                            });
                                                                        let enter_pressed =
                                                                            ui.input(|i| {
                                                                                i.key_pressed(
                                                                                    egui::Key::Enter,
                                                                                )
                                                                            });
                                                                        let max_width = ui
                                                                            .available_width()
                                                                            .max(80.0);
                                                                        let desired_width =
                                                                            (max_width * 0.6)
                                                                                .clamp(140.0, 260.0)
                                                                                .min(max_width);
                                                                        let mut output =
                                                                            theme::inline_input_frame(&p, true)
                                                                                .show(ui, |ui| {
                                                                                    egui::TextEdit::singleline(
                                                                                        &mut rename.draft,
                                                                                    )
                                                                                    .id(rename_id)
                                                                                    .frame(egui::Frame::NONE)
                                                                                    .hint_text("Request title…")
                                                                                    .desired_width(
                                                                                        (desired_width - 14.0)
                                                                                            .max(66.0),
                                                                                    )
                                                                                    .show(ui)
                                                                                })
                                                                                .inner;
                                                                        let just_focused =
                                                                            rename.needs_focus;
                                                                        if rename.needs_focus {
                                                                            output
                                                                                .response
                                                                                .request_focus();
                                                                            let len = rename
                                                                                .draft
                                                                                .chars()
                                                                                .count();
                                                                            output
                                                                                .state
                                                                                .cursor
                                                                                .set_char_range(Some(
                                                                                    egui::text::CCursorRange::two(
                                                                                        egui::text::CCursor::new(0),
                                                                                        egui::text::CCursor::new(
                                                                                            len,
                                                                                        ),
                                                                                    ),
                                                                                ));
                                                                            output.state.store(
                                                                                ui.ctx(),
                                                                                output.response.id,
                                                                            );
                                                                            rename.needs_focus =
                                                                                false;
                                                                        }
                                                                        if !just_focused {
                                                                            if escape_pressed {
                                                                                cancel_rename =
                                                                                    true;
                                                                            } else if output
                                                                                .response
                                                                                .lost_focus()
                                                                                || (output
                                                                                    .response
                                                                                    .has_focus()
                                                                                    && enter_pressed)
                                                                            {
                                                                                commit_rename =
                                                                                    true;
                                                                            }
                                                                        }
                                                                    }
                                                                } else {
                                                                    let title_resp = ui
                                                                        .add(
                                                                            egui::Label::new(
                                                                                egui::RichText::new(
                                                                                    &block.name,
                                                                                )
                                                                                .strong()
                                                                                .color(p.text),
                                                                            )
                                                                            .selectable(false)
                                                                            .sense(
                                                                                egui::Sense::click(),
                                                                            ),
                                                                        )
                                                                        .on_hover_text(
                                                                            "Double-click to rename",
                                                                        );
                                                                    if title_resp.double_clicked()
                                                                        || title_resp
                                                                            .triple_clicked()
                                                                    {
                                                                        // Revert the expand/collapse toggle triggered by the first click.
                                                                        toggled = true;
                                                                        start_rename = Some(index);
                                                                        *last_title_click = None;
                                                                    } else if title_resp.clicked() {
                                                                        toggled = true;
                                                                        title_click_pos =
                                                                            title_resp
                                                                                .interact_pointer_pos()
                                                                                .or(Some(
                                                                                    title_resp
                                                                                        .rect
                                                                                        .center(),
                                                                                ));
                                                                    }
                                                                    attach_card_context_menu(
                                                                        &title_resp,
                                                                        index,
                                                                        is_expanded,
                                                                        &mut toggled,
                                                                        &mut start_rename,
                                                                    );
                                                                }

                                                                if let Some(request_id) =
                                                                    &block.request_id
                                                                {
                                                                    let is_cached = cached_responses
                                                                        .contains(&(
                                                                            buffer.path.clone(),
                                                                            request_id.clone(),
                                                                        ));
                                                                    let (fg, bg, tip) = if is_cached
                                                                    {
                                                                        (
                                                                            p.success,
                                                                            p.tint(
                                                                                p.success,
                                                                                if p.dark {
                                                                                    42
                                                                                } else {
                                                                                    28
                                                                                },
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
                                                                    let id_resp =
                                                                        theme::clickable_pill(
                                                                            ui,
                                                                            format!(
                                                                                "@{request_id}"
                                                                            ),
                                                                            fg,
                                                                            bg,
                                                                        )
                                                                        .on_hover_text(tip);
                                                                    if id_resp.clicked() {
                                                                        toggled = true;
                                                                        non_title_click_pos =
                                                                            id_resp
                                                                                .interact_pointer_pos()
                                                                                .or(Some(
                                                                                    id_resp
                                                                                        .rect
                                                                                        .center(),
                                                                                ));
                                                                    }
                                                                    attach_card_context_menu(
                                                                        &id_resp,
                                                                        index,
                                                                        is_expanded,
                                                                        &mut toggled,
                                                                        &mut start_rename,
                                                                    );
                                                                }

                                                                if !is_expanded
                                                                    || block.request.is_err()
                                                                {
                                                                    match &block.request {
                                                                        Ok(req) => {
                                                                            ui.add(
                                                                                egui::Label::new(
                                                                                    egui::RichText::new(
                                                                                        &req.url,
                                                                                    )
                                                                                    .monospace()
                                                                                    .small()
                                                                                    .color(p.weak),
                                                                                )
                                                                                .selectable(false)
                                                                                .truncate(),
                                                                            )
                                                                            .on_hover_text(
                                                                                &req.url,
                                                                            );
                                                                        }
                                                                        Err(err) => {
                                                                            ui.add(
                                                                                egui::Label::new(
                                                                                    egui::RichText::new(
                                                                                        err,
                                                                                    )
                                                                                    .small()
                                                                                    .color(p.danger),
                                                                                )
                                                                                .selectable(false)
                                                                                .truncate(),
                                                                            )
                                                                            .on_hover_text(err);
                                                                        }
                                                                    }
                                                                }
                                                            },
                                                        );
                                                    },
                                                );

                                                let header_resp = header_scope.response;
                                                let header_rect =
                                                    header_resp.rect.expand2(egui::vec2(4.0, 1.0));
                                                if !is_renaming {
                                                    if header_resp.hovered() {
                                                        ui.painter().set(
                                                            header_bg_idx,
                                                            egui::Shape::rect_filled(
                                                                header_rect,
                                                                egui::CornerRadius::same(6),
                                                                p.tint(
                                                                    p.text,
                                                                    if p.dark { 10 } else { 7 },
                                                                ),
                                                            ),
                                                        );
                                                    }
                                                    theme::paint_focus_ring(
                                                        ui.painter(),
                                                        header_rect,
                                                        egui::CornerRadius::same(6),
                                                        &header_resp,
                                                        &p,
                                                    );
                                                    if header_resp.clicked() {
                                                        toggled = true;
                                                        non_title_click_pos = header_resp
                                                            .interact_pointer_pos()
                                                            .or(Some(header_resp.rect.center()));
                                                    }
                                                    attach_card_context_menu(
                                                        &header_resp,
                                                        index,
                                                        is_expanded,
                                                        &mut toggled,
                                                        &mut start_rename,
                                                    );
                                                }
                                            },
                                        );
                                    });

                                    // Double-click-to-rename requires the gesture to start on the
                                    // title label and either land on the title again or at the
                                    // exact same spot where the title was before click 1 shifted it.
                                    if let Some(pos) = title_click_pos {
                                        let is_second_title_click = last_title_click
                                            .as_ref()
                                            .is_some_and(|(path, idx, prev_time, _)| {
                                                path == &buffer.path
                                                    && *idx == index
                                                    && (now - prev_time) <= 0.35
                                            });
                                        if is_second_title_click {
                                            start_rename = Some(index);
                                            *last_title_click = None;
                                        } else {
                                            *last_title_click =
                                                Some((buffer.path.clone(), index, now, pos));
                                        }
                                    } else if let Some(pos) = non_title_click_pos {
                                        let same_spot_after_title = last_title_click
                                            .as_ref()
                                            .is_some_and(|(path, idx, prev_time, prev_pos)| {
                                                path == &buffer.path
                                                    && *idx == index
                                                    && (now - prev_time) <= 0.35
                                                    && pos.distance(*prev_pos) <= 6.0
                                            });
                                        if same_spot_after_title {
                                            start_rename = Some(index);
                                        }
                                        *last_title_click = None;
                                    }

                                    if toggled {
                                        file_state.active_block = Some(index);
                                        if is_expanded {
                                            file_state.expanded_blocks.remove(&index);
                                        } else {
                                            file_state.expanded_blocks.insert(index);
                                        }
                                    }

                                    if is_expanded {
                                        ui.add_space(3.0);
                                        theme::hairline(ui, &p);
                                        ui.add_space(4.0);
                                        match &block.request {
                                            Ok(req) => show_structured_card_body(
                                                ui,
                                                &p,
                                                StructuredCardParams {
                                                    root,
                                                    buffer_path: &buffer.path,
                                                    buffer_rev,
                                                    source: &buffer.text,
                                                    index,
                                                    block,
                                                    req,
                                                    is_active,
                                                    known,
                                                    known_rev,
                                                    response_highlight,
                                                    responses_rev,
                                                    current_frame,
                                                    file_state,
                                                    caches,
                                                    cursor_index,
                                                    pending_focus_block,
                                                    focus_editor,
                                                    pending_edits: &mut pending_edits,
                                                },
                                            ),
                                            Err(err) => show_malformed_card_body(
                                                ui,
                                                &p,
                                                MalformedCardParams {
                                                    root,
                                                    buffer_path: &buffer.path,
                                                    buffer_rev,
                                                    source: &buffer.text,
                                                    index,
                                                    block,
                                                    err,
                                                    is_active,
                                                    known,
                                                    known_rev,
                                                    response_highlight,
                                                    responses_rev,
                                                    current_frame,
                                                    file_state,
                                                    caches,
                                                    cursor_index,
                                                    pending_focus_block,
                                                    focus_editor,
                                                    pending_edits: &mut pending_edits,
                                                },
                                            ),
                                        }
                                    }
                                });
                            },
                        );
                        let card_resp = card_scope.response;
                        theme::paint_card_surface(
                            ui.painter(),
                            bg_idx,
                            card_resp.rect,
                            is_active,
                            card_resp.hovered(),
                            &p,
                        );
                        let measured_h = card_resp.rect.height() + 5.0;
                        if !is_expanded {
                            file_state.card_heights.insert(index, measured_h);
                            file_state.collapsed_card_height = measured_h;
                        }
                        if *pending_scroll_block == Some(index) {
                            card_resp.scroll_to_me(Some(egui::Align::Center));
                            *pending_scroll_block = None;
                        }
                        ui.add_space(5.0);
                    }
                }
            });

        // Evict stale highlight caches for collapsed cards / removed headers.
        self.caches
            .retain(|_, (last_frame, _)| current_frame.saturating_sub(*last_frame) <= 2);

        // Clear any unconsumed focus request (e.g. when a multi-request file opens collapsed).
        *focus_editor = false;

        let mut blocks_inserted = None;
        let mut renamed_block = None;

        // Resolve inline rename cancel/commit before applying buffer mutations.
        let mut committed_rename = None;
        if cancel_rename {
            self.renaming = None;
            ui.ctx().request_repaint();
        } else if commit_rename && let Some(state) = self.renaming.take() {
            if state.draft != state.initial {
                committed_rename = Some((state.block_index, state.draft));
            }
            ui.ctx().request_repaint();
        }

        // Apply any slice edits, renames, or appends AFTER rendering all cards so byte ranges in
        // `doc` stay valid throughout the frame.
        let mut buffer_mutated = false;
        let mut current_doc: Option<Document> = None;
        let mut edits_iter = pending_edits.into_iter().peekable();
        while let Some(edit) = edits_iter.next() {
            let active_doc = current_doc.as_ref().unwrap_or(doc);
            let mut mutated = false;
            match edit {
                PendingEdit::Preamble { new_preamble } => {
                    if let Some(preamble) = &active_doc.preamble {
                        parser::replace_preamble(&mut buffer.text, preamble, &new_preamble);
                        mutated = true;
                    }
                }
                PendingEdit::BlockRaw { index, new_body } => {
                    if let Some(block) = active_doc.blocks.get(index) {
                        let old_count = active_doc.blocks.len();
                        parser::replace_block_body(&mut buffer.text, block, &new_body);
                        let parsed = parser::parse_document(&buffer.text);
                        if parsed.blocks.len() > old_count {
                            let delta = parsed.blocks.len() - old_count;
                            shift_card_indices(file_state, index, delta);
                            blocks_inserted = Some((index, delta));
                            self.renaming = None;
                        }
                        current_doc = Some(parsed);
                        buffer_mutated = true;
                        continue;
                    }
                }
                PendingEdit::SetMethod { index, method } => {
                    if let Some(block) = active_doc.blocks.get(index)
                        && parser::set_request_method(&mut buffer.text, block, &method)
                    {
                        mutated = true;
                    }
                }
                PendingEdit::SetUrl { index, url } => {
                    if let Some(block) = active_doc.blocks.get(index)
                        && parser::set_request_url(&mut buffer.text, block, &url)
                    {
                        mutated = true;
                    }
                }
                PendingEdit::SetHeader {
                    index,
                    header_index,
                    name,
                    value,
                } => {
                    if let Some(block) = active_doc.blocks.get(index)
                        && parser::set_request_header(
                            &mut buffer.text,
                            block,
                            header_index,
                            &name,
                            &value,
                        )
                    {
                        mutated = true;
                    }
                }
                PendingEdit::AddHeader { index, name, value } => {
                    if let Some(block) = active_doc.blocks.get(index)
                        && parser::add_request_header(&mut buffer.text, block, &name, &value)
                    {
                        mutated = true;
                    }
                }
                PendingEdit::RemoveHeader {
                    index,
                    header_index,
                } => {
                    if let Some(block) = active_doc.blocks.get(index)
                        && parser::remove_request_header(&mut buffer.text, block, header_index)
                    {
                        mutated = true;
                    }
                }
                PendingEdit::SetBody { index, new_body } => {
                    if let Some(block) = active_doc.blocks.get(index) {
                        let old_count = active_doc.blocks.len();
                        if parser::set_request_body(&mut buffer.text, block, &new_body) {
                            let parsed = parser::parse_document(&buffer.text);
                            if parsed.blocks.len() > old_count {
                                let delta = parsed.blocks.len() - old_count;
                                shift_card_indices(file_state, index, delta);
                                blocks_inserted = Some((index, delta));
                                self.renaming = None;
                            }
                            current_doc = Some(parsed);
                            buffer_mutated = true;
                            continue;
                        }
                    }
                }
                PendingEdit::Append => {
                    if let Some((index, new_name)) = committed_rename.take()
                        && let Some(block) = active_doc.blocks.get(index)
                        && parser::rename_block(&mut buffer.text, block, &new_name)
                    {
                        renamed_block = Some(index);
                    }
                    let new_idx = parser::append_request(&mut buffer.text, "New request");
                    file_state.filter.clear();
                    file_state.raw_fallback = false;
                    file_state.expanded_blocks.insert(new_idx);
                    file_state.active_block = Some(new_idx);
                    self.pending_focus_block = Some(new_idx);
                    mutated = true;
                }
            }
            if mutated {
                buffer_mutated = true;
                if edits_iter.peek().is_some() {
                    current_doc = Some(parser::parse_document(&buffer.text));
                }
            }
        }

        if let Some((index, new_name)) = committed_rename {
            let changed = if buffer_mutated {
                let fresh = parser::parse_document(&buffer.text);
                fresh
                    .blocks
                    .get(index)
                    .is_some_and(|block| parser::rename_block(&mut buffer.text, block, &new_name))
            } else {
                doc.blocks
                    .get(index)
                    .is_some_and(|block| parser::rename_block(&mut buffer.text, block, &new_name))
            };
            if changed {
                renamed_block = Some(index);
                buffer_mutated = true;
            }
        }

        if buffer_mutated {
            buffer.mark_modified();
        }
        if let Some(index) = start_rename {
            let initial = if buffer_mutated {
                let fresh = parser::parse_document(&buffer.text);
                fresh
                    .blocks
                    .get(index)
                    .and_then(|block| parser::explicit_block_title(&buffer.text, block))
                    .unwrap_or("")
                    .to_owned()
            } else {
                doc.blocks
                    .get(index)
                    .and_then(|block| parser::explicit_block_title(&buffer.text, block))
                    .unwrap_or("")
                    .to_owned()
            };
            file_state.active_block = Some(index);
            self.renaming = Some(RenameState {
                path: buffer.path.clone(),
                block_index: index,
                draft: initial.clone(),
                initial,
                needs_focus: true,
            });
            ui.ctx().request_repaint();
        } else if buffer_mutated {
            ui.ctx().request_repaint();
        }

        CardShowOutput {
            action,
            blocks_inserted,
            renamed_block,
        }
    }
}

fn shift_card_indices(file_state: &mut FileCardState, index: usize, delta: usize) {
    let shifted_expanded: BTreeSet<usize> = file_state
        .expanded_blocks
        .iter()
        .map(|&i| if i > index { i + delta } else { i })
        .collect();
    file_state.expanded_blocks = shifted_expanded;
    for new_i in (index + 1)..=(index + delta) {
        file_state.expanded_blocks.insert(new_i);
    }
    let shifted_body: BTreeSet<usize> = file_state
        .body_shown_blocks
        .iter()
        .map(|&i| if i > index { i + delta } else { i })
        .collect();
    file_state.body_shown_blocks = shifted_body;
    file_state.drafts.clear();
}

struct StructuredCardParams<'a> {
    root: Option<&'a Path>,
    buffer_path: &'a Path,
    buffer_rev: u64,
    source: &'a str,
    index: usize,
    block: &'a RequestBlock,
    req: &'a Request,
    is_active: bool,
    known: Option<&'a BTreeSet<String>>,
    known_rev: u64,
    response_highlight: ResponseHighlightContext<'a>,
    responses_rev: u64,
    current_frame: u64,
    file_state: &'a mut FileCardState,
    caches: &'a mut HashMap<egui::Id, (u64, HighlightCache)>,
    cursor_index: &'a mut usize,
    pending_focus_block: &'a mut Option<usize>,
    focus_editor: &'a mut bool,
    pending_edits: &'a mut Vec<PendingEdit>,
}

fn show_structured_card_body(ui: &mut egui::Ui, p: &Palette, params: StructuredCardParams<'_>) {
    let StructuredCardParams {
        root,
        buffer_path,
        buffer_rev,
        source,
        index,
        block,
        req,
        is_active,
        known,
        known_rev,
        response_highlight,
        responses_rev,
        current_frame,
        file_state,
        caches,
        cursor_index,
        pending_focus_block,
        focus_editor,
        pending_edits,
    } = params;

    let block_byte_start = block.body_bytes.start;

    // 1. Method selector + dedicated URL field.
    let url_error_before = file_state
        .drafts
        .get(&index)
        .and_then(|d| d.url.as_deref())
        .and_then(validate_url_draft);
    ui.horizontal(|ui| {
        let mut selected_method = req.method.clone();
        let method_color = theme::method_color(&selected_method, p);
        let combo = egui::ComboBox::from_id_salt(("card_method", root, buffer_path, index))
            .width(88.0)
            .selected_text(
                egui::RichText::new(&selected_method)
                    .monospace()
                    .strong()
                    .color(method_color),
            )
            .show_ui(ui, |ui| {
                for &method in STANDARD_METHODS {
                    let color = theme::method_color(method, p);
                    ui.selectable_value(
                        &mut selected_method,
                        method.to_owned(),
                        egui::RichText::new(method)
                            .monospace()
                            .strong()
                            .color(color),
                    );
                }
                if !STANDARD_METHODS
                    .iter()
                    .any(|&m| m.eq_ignore_ascii_case(&req.method))
                {
                    let color = theme::method_color(&req.method, p);
                    ui.selectable_value(
                        &mut selected_method,
                        req.method.clone(),
                        egui::RichText::new(&req.method)
                            .monospace()
                            .strong()
                            .color(color),
                    );
                }
            });
        if combo.response.clicked() || combo.response.has_focus() {
            file_state.active_block = Some(index);
            *cursor_index = file_state.char_offset_for(buffer_rev, source, block_byte_start);
        }
        if selected_method != req.method {
            file_state.active_block = Some(index);
            *cursor_index = file_state.char_offset_for(buffer_rev, source, block_byte_start);
            pending_edits.push(PendingEdit::SetMethod {
                index,
                method: selected_method,
            });
        }

        let url_id = egui::Id::new(("card_url", root, buffer_path, index));
        let url_focused = ui.ctx().memory(|mem| mem.has_focus(url_id));
        let url_outer_w = ui.available_width().max(120.0);
        let url_cache_entry = caches.entry(url_id).or_default();
        url_cache_entry.0 = current_frame;
        let url_cache = &mut url_cache_entry.1;
        let (url_output, url_changed) = {
            let initial_url = file_state
                .drafts
                .get(&index)
                .and_then(|d| d.url.as_deref())
                .unwrap_or(req.url.as_str());
            let mut url_buf = EditBuffer::new(initial_url);
            let output =
                theme::inline_input_frame_state(p, url_focused, url_error_before.is_some())
                    .show(ui, |ui| {
                        editor::show_variable_singleline(
                            ui,
                            &mut url_buf,
                            url_cache,
                            VariableFieldConfig {
                                id: url_id,
                                base_kind: TokenKind::Url,
                                known,
                                known_rev: Some(known_rev),
                                responses: Some(response_highlight),
                                responses_rev: Some(responses_rev),
                                hint_text: "Request URL…",
                                desired_width: (url_outer_w - 16.0).max(104.0),
                                frame: false,
                            },
                        )
                    })
                    .inner;
            (output, url_buf.into_changed())
        };

        let url_resp = if let Some(err) = url_error_before {
            url_output
                .response
                .response
                .on_hover_text(format!("{err} · press Esc to revert"))
        } else {
            url_output.response.response
        };

        if url_resp.has_focus() || url_resp.gained_focus() || url_resp.clicked() {
            file_state.active_block = Some(index);
            *cursor_index = file_state.char_offset_for(buffer_rev, source, block_byte_start);
        }
        if *pending_focus_block == Some(index) {
            url_resp.request_focus();
            url_resp.scroll_to_me(Some(egui::Align::Center));
            *pending_focus_block = None;
        } else if *focus_editor && is_active {
            url_resp.request_focus();
            *focus_editor = false;
        }

        let escape_revert = url_error_before.is_some()
            && (url_resp.has_focus() || url_resp.lost_focus())
            && ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if escape_revert {
            if let Some(draft) = file_state.drafts.get_mut(&index) {
                draft.url = None;
            }
        } else if let Some(url_text) = url_changed {
            if validate_url_draft(&url_text).is_some() {
                file_state.drafts.entry(index).or_default().url = Some(url_text);
            } else {
                let trimmed = url_text.trim();
                if url_text != trimmed {
                    file_state.drafts.entry(index).or_default().url = Some(url_text.clone());
                } else if let Some(draft) = file_state.drafts.get_mut(&index) {
                    draft.url = None;
                }
                pending_edits.push(PendingEdit::SetUrl {
                    index,
                    url: trimmed.to_owned(),
                });
            }
        }
        // On focus loss, keep invalid drafts visible with feedback; only drop valid whitespace drafts.
        if url_resp.lost_focus()
            && let Some(draft) = file_state.drafts.get_mut(&index)
            && draft
                .url
                .as_deref()
                .is_some_and(|u| validate_url_draft(u).is_none())
        {
            draft.url = None;
        }
    });
    if let Some(err) = file_state
        .drafts
        .get(&index)
        .and_then(|d| d.url.as_deref())
        .and_then(validate_url_draft)
    {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.label(
                icons::rich(ui.ctx(), icons::ALERT_CIRCLE)
                    .size(11.5)
                    .color(p.danger),
            );
            ui.label(
                egui::RichText::new(format!("{err} · Esc to revert"))
                    .small()
                    .color(p.danger),
            );
        });
    }

    // 2. Headers column view.
    ui.add_space(6.0);
    show_headers_table(
        ui,
        p,
        root,
        buffer_path,
        buffer_rev,
        source,
        block_byte_start,
        index,
        req,
        known,
        known_rev,
        response_highlight,
        responses_rev,
        current_frame,
        file_state,
        caches,
        cursor_index,
        pending_edits,
    );

    // 3. Request body field (no line numbers).
    ui.add_space(6.0);
    let editable_body = parser::editable_request_body(source, block);
    let has_body = editable_body.is_some();
    let show_body =
        has_body || is_write_method(&req.method) || file_state.body_shown_blocks.contains(&index);
    let json_content_type = headers_json_content_type(&req.headers);

    if show_body {
        let (initial_body, trimmed_nl) = editable_body.unwrap_or(("", false));
        let trimmed_start = initial_body.trim_start();
        let is_json_badge = json_content_type == Some(true)
            || (json_content_type.is_none()
                && !trimmed_start.starts_with("{{")
                && trimmed_start.starts_with(['{', '[']));

        ui.horizontal(|ui| {
            theme::section(ui, "Body");
            if is_json_badge {
                theme::pill(
                    ui,
                    "JSON",
                    p.accent,
                    p.tint(p.accent, if p.dark { 40 } else { 26 }),
                );
            }
        });
        ui.add_space(2.0);

        let mut body_buf = EditBuffer::new(initial_body);
        let line_count = initial_body.bytes().filter(|&b| b == b'\n').count() + 1;
        let body_id = egui::Id::new(("card_body_editor", root, buffer_path, index));
        let body_focused = ui.ctx().memory(|mem| mem.has_focus(body_id));
        let entry = caches.entry(body_id).or_default();
        entry.0 = current_frame;
        let cache = &mut entry.1;
        let output = theme::card_field_frame_focused(p, body_focused)
            .show(ui, |ui| {
                egui::ScrollArea::horizontal()
                    .id_salt(("card_body_hscroll", root, buffer_path, index))
                    .max_width(ui.available_width())
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        editor::show_slice(
                            ui,
                            &mut body_buf,
                            cache,
                            SliceConfig {
                                syntax: SliceSyntax::Body { json_content_type },
                                id: body_id,
                                known,
                                known_rev: Some(known_rev),
                                responses: Some(response_highlight),
                                responses_rev: Some(responses_rev),
                                first_line_number: 1,
                                desired_rows: line_count.max(3),
                                min_gutter_digits: 1,
                                show_line_numbers: false,
                                hint_text: Some("Request body…"),
                                frame: false,
                            },
                        )
                    })
                    .inner
            })
            .inner;

        if file_state
            .drafts
            .get_mut(&index)
            .is_some_and(|d| std::mem::take(&mut d.focus_body))
        {
            output.response.request_focus();
        }
        if output.response.has_focus()
            || output.response.gained_focus()
            || output.response.clicked()
        {
            file_state.active_block = Some(index);
            *cursor_index = file_state.char_offset_for(buffer_rev, source, block_byte_start);
        }

        if let Some(mut body_text) = body_buf.into_changed() {
            if body_text.is_empty() {
                file_state.body_shown_blocks.insert(index);
            } else if trimmed_nl {
                body_text.push('\n');
            }
            pending_edits.push(PendingEdit::SetBody {
                index,
                new_body: body_text,
            });
        }
    } else {
        ui.horizontal(|ui| {
            theme::section(ui, "Body");
            ui.label(egui::RichText::new("None").small().color(p.weak));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::ghost_action_button(ui, icons::PLUS, "Body", "+ Body", p)
                    .on_hover_text("Add a request body")
                    .clicked()
                {
                    file_state.active_block = Some(index);
                    *cursor_index =
                        file_state.char_offset_for(buffer_rev, source, block_byte_start);
                    file_state.body_shown_blocks.insert(index);
                    file_state.drafts.entry(index).or_default().focus_body = true;
                }
            });
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn show_headers_table(
    ui: &mut egui::Ui,
    p: &Palette,
    root: Option<&Path>,
    buffer_path: &Path,
    buffer_rev: u64,
    source: &str,
    block_byte_start: usize,
    index: usize,
    req: &Request,
    known: Option<&BTreeSet<String>>,
    known_rev: u64,
    response_highlight: ResponseHighlightContext<'_>,
    responses_rev: u64,
    current_frame: u64,
    file_state: &mut FileCardState,
    caches: &mut HashMap<egui::Id, (u64, HighlightCache)>,
    cursor_index: &mut usize,
    pending_edits: &mut Vec<PendingEdit>,
) {
    let has_pending_header = file_state
        .drafts
        .get(&index)
        .is_some_and(|d| d.pending_header.is_some());

    ui.horizontal(|ui| {
        theme::section(ui, "Headers");
        if !req.headers.is_empty() {
            theme::pill(
                ui,
                req.headers.len().to_string(),
                p.weak,
                p.tint(p.text, if p.dark { 20 } else { 12 }),
            );
        } else if !has_pending_header {
            ui.label(egui::RichText::new("None").small().color(p.weak));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::ghost_action_button(ui, icons::PLUS, "Header", "+ Header", p)
                .on_hover_text("Add an HTTP request header")
                .clicked()
            {
                file_state.active_block = Some(index);
                *cursor_index = file_state.char_offset_for(buffer_rev, source, block_byte_start);
                let draft = file_state.drafts.entry(index).or_default();
                if draft.pending_header.is_none() {
                    draft.pending_header = Some((String::new(), String::new()));
                }
                draft.focus_pending_header = true;
            }
        });
    });

    let has_pending_header = file_state
        .drafts
        .get(&index)
        .is_some_and(|d| d.pending_header.is_some());
    if req.headers.is_empty() && !has_pending_header {
        return;
    }

    ui.add_space(2.0);
    let total_w = ui.available_width().max(220.0);
    let inner_w = (total_w - 2.0 - 16.0).max(180.0);
    let item_gap = ui.spacing().item_spacing.x;
    let action_w = 22.0;
    let sep_w = 1.0;
    // Row has 4 children (name, sep, value, action) -> 3 horizontal gaps.
    let fixed_w = action_w + sep_w + item_gap * 3.0;
    let name_w = (inner_w * 0.34)
        .clamp(100.0, 240.0)
        .min((inner_w - fixed_w - 60.0).max(60.0));
    let val_w = (inner_w - fixed_w - name_w).max(60.0);
    let mono_font = egui::TextStyle::Monospace.resolve(ui.style());

    theme::card_table_frame(p).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;

        // Column header strip.
        theme::table_header_frame(p).show(ui, |ui| {
            ui.set_min_width(inner_w);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(name_w, 16.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_width(name_w);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new("NAME").small().strong().color(p.weak),
                            )
                            .truncate(),
                        );
                    },
                );
                let (sep_rect, _) =
                    ui.allocate_exact_size(egui::vec2(sep_w, 14.0), egui::Sense::hover());
                ui.painter().vline(
                    sep_rect.center().x,
                    sep_rect.y_range(),
                    egui::Stroke::new(1.0, p.border),
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(val_w, 16.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_width(val_w);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new("VALUE").small().strong().color(p.weak),
                            )
                            .truncate(),
                        );
                    },
                );
                ui.allocate_exact_size(egui::vec2(action_w, 16.0), egui::Sense::hover());
            });
        });

        let row_h = ui.spacing().interact_size.y;

        // Existing header rows.
        for (h_idx, (orig_name, orig_val)) in req.headers.iter().enumerate() {
            theme::hairline(ui, p);
            let name_error_before = file_state
                .drafts
                .get(&index)
                .and_then(|d| d.header_names.get(&h_idx))
                .and_then(|n| validate_header_name(n));
            theme::table_row_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    let name_id = egui::Id::new(("card_hdr_name", root, buffer_path, index, h_idx));
                    let val_id = egui::Id::new(("card_hdr_val", root, buffer_path, index, h_idx));
                    let val_cache_entry = caches.entry(val_id).or_default();
                    val_cache_entry.0 = current_frame;
                    let val_cache = &mut val_cache_entry.1;

                    let (name_resp, val_output, remove_clicked, name_changed, val_changed) = {
                        let initial_name = file_state
                            .drafts
                            .get(&index)
                            .and_then(|d| d.header_names.get(&h_idx))
                            .map(String::as_str)
                            .unwrap_or(orig_name.as_str());
                        let initial_val = file_state
                            .drafts
                            .get(&index)
                            .and_then(|d| d.header_values.get(&h_idx))
                            .map(String::as_str)
                            .unwrap_or(orig_val.as_str());

                        let mut name_buf = EditBuffer::new(initial_name);
                        let mut val_buf = EditBuffer::new(initial_val);

                        let name_resp = ui.add(
                            egui::TextEdit::singleline(&mut name_buf)
                                .id(name_id)
                                .font(mono_font.clone())
                                .frame(egui::Frame::NONE)
                                .margin(egui::Margin::symmetric(0, 2))
                                .hint_text("Header name")
                                .desired_width(name_w),
                        );
                        if let Some(err) = name_error_before {
                            ui.painter().rect_stroke(
                                name_resp.rect.expand2(egui::vec2(2.0, 0.0)),
                                egui::CornerRadius::same(4),
                                egui::Stroke::new(1.0, p.danger),
                                egui::StrokeKind::Inside,
                            );
                            let _ = name_resp
                                .clone()
                                .on_hover_text(format!("{err} · press Esc to revert"));
                        }

                        let (sep_rect, _) =
                            ui.allocate_exact_size(egui::vec2(sep_w, row_h), egui::Sense::hover());
                        ui.painter().vline(
                            sep_rect.center().x,
                            sep_rect.y_range(),
                            egui::Stroke::new(1.0, p.border),
                        );

                        let val_output = editor::show_variable_singleline(
                            ui,
                            &mut val_buf,
                            val_cache,
                            VariableFieldConfig {
                                id: val_id,
                                base_kind: TokenKind::Plain,
                                known,
                                known_rev: Some(known_rev),
                                responses: Some(response_highlight),
                                responses_rev: Some(responses_rev),
                                hint_text: "Value",
                                desired_width: val_w,
                                frame: false,
                            },
                        );

                        let remove_clicked = theme::danger_icon_button(
                            ui,
                            icons::X,
                            "×",
                            egui::vec2(action_w, row_h),
                            p,
                        )
                        .on_hover_text("Remove header")
                        .clicked();

                        (
                            name_resp,
                            val_output,
                            remove_clicked,
                            name_buf.into_changed(),
                            val_buf.into_changed(),
                        )
                    };

                    if name_resp.has_focus()
                        || name_resp.clicked()
                        || val_output.response.has_focus()
                        || val_output.response.clicked()
                    {
                        file_state.active_block = Some(index);
                        *cursor_index =
                            file_state.char_offset_for(buffer_rev, source, block_byte_start);
                    }

                    let escape_revert = name_error_before.is_some()
                        && (name_resp.has_focus() || name_resp.lost_focus())
                        && ui
                            .ctx()
                            .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));

                    if remove_clicked {
                        file_state.active_block = Some(index);
                        *cursor_index =
                            file_state.char_offset_for(buffer_rev, source, block_byte_start);
                        if let Some(draft) = file_state.drafts.get_mut(&index) {
                            draft.remove_header_at(h_idx);
                        }
                        pending_edits.push(PendingEdit::RemoveHeader {
                            index,
                            header_index: h_idx,
                        });
                    } else if escape_revert {
                        if let Some(draft) = file_state.drafts.get_mut(&index) {
                            draft.header_names.remove(&h_idx);
                            draft.header_values.remove(&h_idx);
                        }
                    } else if name_changed.is_some() || val_changed.is_some() {
                        let name_buf = name_changed.unwrap_or_else(|| {
                            file_state
                                .drafts
                                .get(&index)
                                .and_then(|d| d.header_names.get(&h_idx))
                                .cloned()
                                .unwrap_or_else(|| orig_name.clone())
                        });
                        let val_buf = val_changed.unwrap_or_else(|| {
                            file_state
                                .drafts
                                .get(&index)
                                .and_then(|d| d.header_values.get(&h_idx))
                                .cloned()
                                .unwrap_or_else(|| orig_val.clone())
                        });
                        if validate_header_name(&name_buf).is_some() {
                            let draft = file_state.drafts.entry(index).or_default();
                            draft.header_names.insert(h_idx, name_buf);
                            if val_buf != *orig_val {
                                draft.header_values.insert(h_idx, val_buf);
                            }
                        } else {
                            let trimmed_name = name_buf.trim();
                            let draft = file_state.drafts.entry(index).or_default();
                            if name_buf != trimmed_name {
                                draft.header_names.insert(h_idx, name_buf.clone());
                            } else {
                                draft.header_names.remove(&h_idx);
                            }
                            let trimmed_val = val_buf.trim();
                            if val_buf != trimmed_val {
                                draft.header_values.insert(h_idx, val_buf.clone());
                            } else {
                                draft.header_values.remove(&h_idx);
                            }
                            pending_edits.push(PendingEdit::SetHeader {
                                index,
                                header_index: h_idx,
                                name: trimmed_name.to_owned(),
                                value: trimmed_val.to_owned(),
                            });
                        }
                    }

                    // Keep invalid drafts visible on focus loss; clear only valid whitespace drafts.
                    if name_resp.lost_focus()
                        && let Some(draft) = file_state.drafts.get_mut(&index)
                        && draft
                            .header_names
                            .get(&h_idx)
                            .is_some_and(|n| validate_header_name(n).is_none())
                    {
                        draft.header_names.remove(&h_idx);
                    }
                    if val_output.response.lost_focus()
                        && let Some(draft) = file_state.drafts.get_mut(&index)
                        && draft
                            .header_names
                            .get(&h_idx)
                            .is_none_or(|n| validate_header_name(n).is_none())
                    {
                        draft.header_values.remove(&h_idx);
                    }
                });
                if let Some(err) = file_state
                    .drafts
                    .get(&index)
                    .and_then(|d| d.header_names.get(&h_idx))
                    .and_then(|n| validate_header_name(n))
                {
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        ui.label(
                            icons::rich(ui.ctx(), icons::ALERT_CIRCLE)
                                .size(11.0)
                                .color(p.danger),
                        );
                        ui.label(
                            egui::RichText::new(format!("{err} · Esc to revert"))
                                .small()
                                .color(p.danger),
                        );
                    });
                }
            });
        }

        // Pending new header row rendered at slot `req.headers.len()` so committing keeps the
        // exact same egui::Id without losing keyboard focus.
        if let Some((mut p_name, mut p_val)) = file_state
            .drafts
            .get_mut(&index)
            .and_then(|d| d.pending_header.take())
        {
            let slot = req.headers.len();
            let focus_now = file_state
                .drafts
                .get_mut(&index)
                .is_some_and(|d| std::mem::take(&mut d.focus_pending_header));

            theme::hairline(ui, p);
            let mut keep_pending = true;
            theme::table_row_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    let pending_name_err_before = if !p_name.is_empty() {
                        validate_header_name(&p_name)
                    } else {
                        None
                    };
                    let missing_name_warn_before =
                        p_name.trim().is_empty() && !p_val.trim().is_empty();

                    let name_id = egui::Id::new(("card_hdr_name", root, buffer_path, index, slot));
                    let name_resp = ui.add(
                        egui::TextEdit::singleline(&mut p_name)
                            .id(name_id)
                            .font(mono_font.clone())
                            .frame(egui::Frame::NONE)
                            .margin(egui::Margin::symmetric(0, 2))
                            .hint_text("Header name")
                            .desired_width(name_w),
                    );
                    if let Some(err) = pending_name_err_before {
                        ui.painter().rect_stroke(
                            name_resp.rect.expand2(egui::vec2(2.0, 0.0)),
                            egui::CornerRadius::same(4),
                            egui::Stroke::new(1.0, p.danger),
                            egui::StrokeKind::Inside,
                        );
                        let _ = name_resp.clone().on_hover_text(err);
                    } else if missing_name_warn_before {
                        ui.painter().rect_stroke(
                            name_resp.rect.expand2(egui::vec2(2.0, 0.0)),
                            egui::CornerRadius::same(4),
                            egui::Stroke::new(1.0, p.warning),
                            egui::StrokeKind::Inside,
                        );
                        let _ = name_resp
                            .clone()
                            .on_hover_text("Enter a header name to save this header");
                    }
                    if focus_now {
                        name_resp.request_focus();
                    }

                    let (sep_rect, _) =
                        ui.allocate_exact_size(egui::vec2(sep_w, row_h), egui::Sense::hover());
                    ui.painter().vline(
                        sep_rect.center().x,
                        sep_rect.y_range(),
                        egui::Stroke::new(1.0, p.border),
                    );

                    let val_id = egui::Id::new(("card_hdr_val", root, buffer_path, index, slot));
                    let val_cache_entry = caches.entry(val_id).or_default();
                    val_cache_entry.0 = current_frame;
                    let val_cache = &mut val_cache_entry.1;
                    let val_output = editor::show_variable_singleline(
                        ui,
                        &mut p_val,
                        val_cache,
                        VariableFieldConfig {
                            id: val_id,
                            base_kind: TokenKind::Plain,
                            known,
                            known_rev: Some(known_rev),
                            responses: Some(response_highlight),
                            responses_rev: Some(responses_rev),
                            hint_text: "Value",
                            desired_width: val_w,
                            frame: false,
                        },
                    );

                    let cancel_clicked = theme::danger_icon_button(
                        ui,
                        icons::X,
                        "×",
                        egui::vec2(action_w, row_h),
                        p,
                    )
                    .on_hover_text("Remove header")
                    .clicked();

                    if name_resp.has_focus()
                        || name_resp.clicked()
                        || val_output.response.has_focus()
                        || val_output.response.clicked()
                    {
                        file_state.active_block = Some(index);
                        *cursor_index =
                            file_state.char_offset_for(buffer_rev, source, block_byte_start);
                    }

                    if cancel_clicked {
                        keep_pending = false;
                    } else if validate_header_name(&p_name).is_none() {
                        let trimmed_name = p_name.trim();
                        let trimmed_val = p_val.trim();
                        let draft = file_state.drafts.entry(index).or_default();
                        if p_name != trimmed_name {
                            draft.header_names.insert(slot, p_name.clone());
                        }
                        if p_val != trimmed_val {
                            draft.header_values.insert(slot, p_val.clone());
                        }
                        pending_edits.push(PendingEdit::AddHeader {
                            index,
                            name: trimmed_name.to_owned(),
                            value: trimmed_val.to_owned(),
                        });
                        keep_pending = false;
                    }
                });
                if keep_pending {
                    let pending_err = if !p_name.is_empty() {
                        validate_header_name(&p_name)
                    } else {
                        None
                    };
                    if let Some(err) = pending_err {
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(
                                icons::rich(ui.ctx(), icons::ALERT_CIRCLE)
                                    .size(11.0)
                                    .color(p.danger),
                            );
                            ui.label(egui::RichText::new(err).small().color(p.danger));
                        });
                    } else if p_name.trim().is_empty() && !p_val.trim().is_empty() {
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(
                                icons::rich(ui.ctx(), icons::ALERT_CIRCLE)
                                    .size(11.0)
                                    .color(p.warning),
                            );
                            ui.label(
                                egui::RichText::new("Enter a header name to save this header")
                                    .small()
                                    .color(p.warning),
                            );
                        });
                    }
                }
            });

            if keep_pending {
                file_state.drafts.entry(index).or_default().pending_header = Some((p_name, p_val));
            }
        }
    });
}

struct MalformedCardParams<'a> {
    root: Option<&'a Path>,
    buffer_path: &'a Path,
    buffer_rev: u64,
    source: &'a str,
    index: usize,
    block: &'a RequestBlock,
    err: &'a str,
    is_active: bool,
    known: Option<&'a BTreeSet<String>>,
    known_rev: u64,
    response_highlight: ResponseHighlightContext<'a>,
    responses_rev: u64,
    current_frame: u64,
    file_state: &'a mut FileCardState,
    caches: &'a mut HashMap<egui::Id, (u64, HighlightCache)>,
    cursor_index: &'a mut usize,
    pending_focus_block: &'a mut Option<usize>,
    focus_editor: &'a mut bool,
    pending_edits: &'a mut Vec<PendingEdit>,
}

fn show_malformed_card_body(ui: &mut egui::Ui, p: &Palette, params: MalformedCardParams<'_>) {
    let MalformedCardParams {
        root,
        buffer_path,
        buffer_rev,
        source,
        index,
        block,
        err,
        is_active,
        known,
        known_rev,
        response_highlight,
        responses_rev,
        current_frame,
        file_state,
        caches,
        cursor_index,
        pending_focus_block,
        focus_editor,
        pending_edits,
    } = params;

    ui.label(egui::RichText::new(err).small().color(p.danger));
    ui.add_space(4.0);

    let has_following = block.body_bytes.end < source.len();
    let raw_slice = &source[block.body_bytes.clone()];
    let (initial_slice, trimmed_nl) = if has_following {
        match raw_slice.strip_suffix('\n') {
            Some(stripped) => (stripped, true),
            None => (raw_slice, false),
        }
    } else {
        (raw_slice, false)
    };
    let mut edit_buf = EditBuffer::new(initial_slice);
    let line_count = initial_slice.bytes().filter(|&b| b == b'\n').count() + 1;
    let editor_id = egui::Id::new(("card_editor", root, buffer_path, index));
    let editor_focused = ui.ctx().memory(|mem| mem.has_focus(editor_id));
    let entry = caches.entry(editor_id).or_default();
    entry.0 = current_frame;
    let cache = &mut entry.1;
    let output = theme::card_field_frame_focused(p, editor_focused)
        .show(ui, |ui| {
            egui::ScrollArea::horizontal()
                .id_salt(("card_hscroll", root, buffer_path, index))
                .max_width(ui.available_width())
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    editor::show_slice(
                        ui,
                        &mut edit_buf,
                        cache,
                        SliceConfig {
                            syntax: SliceSyntax::File(SyntaxKind::Http),
                            id: editor_id,
                            known,
                            known_rev: Some(known_rev),
                            responses: Some(response_highlight),
                            responses_rev: Some(responses_rev),
                            first_line_number: block.body_start_line + 1,
                            desired_rows: line_count.max(3),
                            min_gutter_digits: 1,
                            show_line_numbers: false,
                            hint_text: None,
                            frame: false,
                        },
                    )
                })
                .inner
        })
        .inner;

    if output.response.has_focus() || output.response.gained_focus() || output.response.clicked() {
        file_state.active_block = Some(index);
        if let Some(range) = output.cursor_range {
            let prefix_chars =
                file_state.char_offset_for(buffer_rev, source, block.body_bytes.start);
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

    if let Some(mut edit_text) = edit_buf.into_changed() {
        if trimmed_nl {
            edit_text.push('\n');
        }
        pending_edits.push(PendingEdit::BlockRaw {
            index,
            new_body: edit_text,
        });
    }
}

fn attach_card_context_menu(
    response: &egui::Response,
    index: usize,
    is_expanded: bool,
    toggled: &mut bool,
    start_rename: &mut Option<usize>,
) {
    response.context_menu(|ui| {
        if ui.button("Rename").clicked() {
            *start_rename = Some(index);
            ui.close();
        }
        let toggle_label = if is_expanded { "Collapse" } else { "Expand" };
        if ui.button(toggle_label).clicked() {
            *toggled = true;
            ui.close();
        }
    });
}

pub fn block_matches_filter(block: &RequestBlock, filter: &str) -> bool {
    let query = filter.trim();
    if query.is_empty() {
        return true;
    }
    if contains_ascii_case_insensitive(&block.name, query) {
        return true;
    }
    if block
        .request_id
        .as_deref()
        .is_some_and(|id| contains_ascii_case_insensitive(id, query))
    {
        return true;
    }
    if let Ok(req) = &block.request
        && (contains_ascii_case_insensitive(&req.method, query)
            || contains_ascii_case_insensitive(&req.url, query))
    {
        return true;
    }
    false
}
