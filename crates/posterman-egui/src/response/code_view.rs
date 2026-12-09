use super::{
    ResponseView,
    virtual_list::{GutterMetrics, GutterRow, HeightMeasure, VirtualizedList, WrappedHeightCache},
};
use crate::{
    highlight, icons,
    theme::{self, Palette, SyntaxPalette},
};
use eframe::egui::{
    self, FontId, Sense, TextFormat, Vec2,
    text::{LayoutJob, TextWrapping},
};
use posterman_core::{
    highlight::{Span, TokenKind, markup_spans, plain_spans, sse_spans, yaml_spans},
    markup::MarkupDocument,
    response_format::ResponseFormat,
};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

const CODE_ROW_HEIGHT: f32 = 20.0;

/// Syntax spans for a code document, chosen from the detected response format.
pub(super) fn code_spans(format: ResponseFormat, text: &str) -> Vec<Span> {
    match format {
        ResponseFormat::Xml | ResponseFormat::Html => markup_spans(text),
        ResponseFormat::Yaml => yaml_spans(text),
        ResponseFormat::Sse => sse_spans(text),
        _ => plain_spans(text),
    }
}

/// One visible line of a foldable code document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CodeRow {
    /// 0-based line index in the document text.
    pub line: usize,
    /// Fold opening on this line: `(close line, hidden line count)`.
    pub fold: Option<(usize, usize)>,
    /// Whether that fold is currently collapsed.
    pub collapsed: bool,
}

/// Flatten `line_count` lines into visible rows, hiding the interior of every
/// collapsed fold (including folds nested inside it).
pub(super) fn visible_code_rows(
    folds: &HashMap<usize, usize>,
    line_count: usize,
    collapsed: &HashSet<usize>,
) -> Vec<CodeRow> {
    let mut rows = Vec::with_capacity(line_count);
    let mut line = 0usize;
    while line < line_count {
        let fold = folds
            .get(&line)
            .copied()
            .filter(|close| *close > line)
            .map(|close| (close, close - line));
        let is_collapsed = fold.is_some_and(|_| collapsed.contains(&line));
        rows.push(CodeRow {
            line,
            fold,
            collapsed: is_collapsed,
        });
        line = match (fold, is_collapsed) {
            (Some((close, _)), true) => close + 1,
            _ => line + 1,
        };
    }
    rows
}

/// Partition valid folds into `(top_level, nested)` in a single O(F log F) sweep.
fn partition_folds(folds: &HashMap<usize, usize>) -> (Vec<usize>, Vec<usize>) {
    let mut ranges: Vec<(usize, usize)> = folds
        .iter()
        .filter(|(open, close)| close > open)
        .map(|(open, close)| (*open, *close))
        .collect();
    ranges.sort_unstable();
    let mut top = Vec::new();
    let mut nested = Vec::new();
    let mut current_end: Option<usize> = None;
    for (open, close) in ranges {
        match current_end {
            Some(end) if open <= end => nested.push(open),
            _ => {
                top.push(open);
                current_end = Some(close);
            }
        }
    }
    (top, nested)
}

/// Precompute the fold map and "Collapse all" target lines for a markup document.
///
/// Targets nested folds when any exist, otherwise every fold, so top-level elements stay readable.
pub(super) fn precompute_folds(document: &MarkupDocument) -> (HashMap<usize, usize>, Vec<usize>) {
    let folds: HashMap<usize, usize> = document
        .folds
        .iter()
        .map(|fold| (fold.open_line, fold.close_line))
        .collect();
    let (top, nested) = partition_folds(&folds);
    let targets = if nested.is_empty() { top } else { nested };
    (folds, targets)
}

enum CodeAction {
    Toggle(usize),
}

/// Everything a single row needs to lay itself out.
struct CodeRowCtx<'a> {
    text: &'a str,
    spans: &'a [Span],
    palette: &'a SyntaxPalette,
    dark: bool,
    mono_font: &'a FontId,
    gutter: GutterMetrics,
    char_w: f32,
    row_width: f32,
    text_width: f32,
    word_wrap: bool,
}

/// Leading indentation (in characters) and the trimmed content byte range of a line.
///
/// Indentation is laid out as a spacer so the accessible label stays trimmed.
fn row_content_range(text: &str, range: &Range<usize>) -> (usize, Range<usize>) {
    let line = &text[range.clone()];
    let indent_bytes = line.len() - line.trim_start().len();
    let indent_chars = line[..indent_bytes].chars().count();
    (indent_chars, (range.start + indent_bytes)..range.end)
}

/// Syntax-highlighted [`LayoutJob`] for one line, optionally followed by a badge.
fn line_job(
    ctx: &CodeRowCtx<'_>,
    range: Range<usize>,
    wrap_width: f32,
    badge: Option<&str>,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    if wrap_width.is_finite() {
        job.wrap = TextWrapping::wrap_at_width(wrap_width);
    }
    let mut cursor = range.start;
    let start_index = ctx
        .spans
        .partition_point(|span| span.range.end <= range.start);
    for span in &ctx.spans[start_index..] {
        if span.range.start >= range.end {
            break;
        }
        let start = span.range.start.max(range.start);
        let end = span.range.end.min(range.end);
        if start > cursor {
            job.append(
                &ctx.text[cursor..start],
                0.0,
                TextFormat::simple(ctx.mono_font.clone(), ctx.palette.plain),
            );
        }
        if start < end {
            let mut format = TextFormat::simple(
                ctx.mono_font.clone(),
                highlight::token_color(ctx.dark, span.kind),
            );
            if span.kind == TokenKind::Comment {
                format.italics = true;
            }
            job.append(&ctx.text[start..end], 0.0, format);
        }
        cursor = end;
    }
    if cursor < range.end {
        job.append(
            &ctx.text[cursor..range.end],
            0.0,
            TextFormat::simple(ctx.mono_font.clone(), ctx.palette.plain),
        );
    }
    if let Some(badge) = badge {
        job.append(
            &format!("  {badge}"),
            0.0,
            TextFormat::simple(ctx.mono_font.clone(), ctx.palette.comment),
        );
    }
    job
}

impl ResponseView {
    pub(super) fn has_code_folds(&self) -> bool {
        !self.code_folds.is_empty()
    }

    pub(super) fn can_collapse_code(&self) -> bool {
        self.code_collapse_targets
            .iter()
            .any(|open| !self.code_collapsed.contains(open))
    }

    pub(super) fn can_expand_code(&self) -> bool {
        !self.code_collapsed.is_empty()
    }

    pub(super) fn ensure_code_rows(&mut self) {
        if !self.code_rows_dirty {
            return;
        }
        self.code_rows_dirty = false;
        let Some(text) = self.code_text.clone() else {
            self.code_lines.clear();
            self.code_rows.clear();
            self.code_max_line_chars = 0;
            self.code_wrapped_heights = None;
            return;
        };
        let (lines, max_chars) = super::raw::index_raw_lines(&text);
        self.code_lines = lines;
        self.code_max_line_chars = max_chars;
        let query = self.body_filter_query.trim();
        self.code_rows = if query.is_empty() {
            visible_code_rows(
                &self.code_folds,
                self.code_lines.len(),
                &self.code_collapsed,
            )
        } else {
            // Filtering ignores folding so matches inside collapsed elements stay visible.
            self.code_lines
                .iter()
                .enumerate()
                .filter(|(_, range)| {
                    posterman_core::json_tree::contains_ascii_case_insensitive(
                        &text[range.start..range.end],
                        query,
                    )
                })
                .map(|(line, _)| CodeRow {
                    line,
                    fold: None,
                    collapsed: false,
                })
                .collect()
        };
        self.code_wrapped_heights = None;
    }

    pub(super) fn show_code_body_card(&mut self, ui: &mut egui::Ui, p: &Palette) {
        self.ensure_code_rows();
        let Some(text) = self.code_text.clone() else {
            self.show_raw_body_card(ui, p);
            return;
        };
        if self.code_spans.is_none() {
            self.code_spans = Some(Arc::new(code_spans(self.state.format, &text)));
        }
        let Some(spans) = self.code_spans.clone() else {
            return;
        };

        let mono_font = egui::TextStyle::Monospace.resolve(ui.style());
        let palette = SyntaxPalette::new(p.dark);
        let char_w = ui
            .ctx()
            .fonts_mut(|f| f.glyph_width(&mono_font, '0').max(7.0));
        let gutter = GutterMetrics::new(self.code_lines.len(), &mono_font, char_w);
        let content_min_w = gutter.gutter_w + (self.code_max_line_chars as f32) * char_w + 24.0;
        let total_rows = self.code_rows.len();
        let word_wrap = self.word_wrap;
        let filtering = !self.body_filter_query.trim().is_empty();
        let empty_scroll_id = self.scoped_id("response_code_empty");
        let wrapped_scroll_id = self.scoped_id("response_code_wrapped");
        let scroll_id = self.scoped_id("response_code");
        let mut action: Option<CodeAction> = None;
        let mut clear_filter_clicked = false;

        let rows = &self.code_rows;
        let lines = &self.code_lines;
        let wrapped_heights = &mut self.code_wrapped_heights;

        theme::response_card_frame(p).show(ui, |ui| {
            if rows.is_empty() {
                egui::ScrollArea::vertical()
                    .id_salt(empty_scroll_id)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        theme::response_content_frame().show(ui, |ui| {
                            if filtering {
                                if theme::empty_state(
                                    ui,
                                    Some(icons::SEARCH),
                                    "No matching lines",
                                    Some("Try a different line query."),
                                    Some("Clear filter"),
                                    p,
                                ) {
                                    clear_filter_clicked = true;
                                }
                            } else {
                                ui.vertical_centered(|ui| {
                                    ui.add_space(20.0);
                                    ui.label(
                                        egui::RichText::new("Empty body").small().color(p.weak),
                                    );
                                });
                            }
                        });
                    });
                return;
            }

            let mut ctx = CodeRowCtx {
                text: &text,
                spans: &spans,
                palette: &palette,
                dark: p.dark,
                mono_font: &mono_font,
                gutter,
                char_w,
                row_width: 0.0,
                text_width: f32::INFINITY,
                word_wrap,
            };

            if word_wrap {
                egui::ScrollArea::vertical()
                    .id_salt(wrapped_scroll_id)
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport| {
                        let scroll_origin_y = ui.cursor().top();
                        theme::response_content_frame().show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let item_gap = ui.spacing().item_spacing.x;
                            let row_width = ui.available_width().max(80.0);
                            ctx.row_width = row_width;
                            ctx.text_width =
                                (row_width - ctx.gutter.gutter_w - item_gap - 6.0).max(40.0);
                            let font_bits = mono_font.size.to_bits();
                            let width_px = row_width.round() as u32;
                            let prefix_y = WrappedHeightCache::ensure(
                                wrapped_heights,
                                ui,
                                total_rows,
                                width_px,
                                font_bits,
                                |mode| match mode {
                                    HeightMeasure::FastEstimate => {
                                        estimate_wrapped_prefix_y(&ctx, rows, lines)
                                    }
                                    HeightMeasure::Exact => {
                                        compute_wrapped_prefix_y(ui, &ctx, rows, lines)
                                    }
                                },
                            );
                            VirtualizedList::new(viewport, scroll_origin_y, row_width)
                                .show_variable(ui, prefix_y, |ui, index, row_h, _| {
                                    if let Some(row) = rows.get(index)
                                        && let Some(row_action) = show_code_row(
                                            ui,
                                            row,
                                            &ctx,
                                            lines,
                                            row_h.max(CODE_ROW_HEIGHT),
                                            p,
                                        )
                                    {
                                        action = Some(row_action);
                                    }
                                });
                        });
                    });
            } else {
                egui::ScrollArea::both()
                    .id_salt(scroll_id)
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport| {
                        let scroll_origin_y = ui.cursor().top();
                        theme::response_content_frame().show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let row_width = ui.available_width().max(content_min_w);
                            ctx.row_width = row_width;
                            ctx.text_width = f32::INFINITY;
                            VirtualizedList::new(viewport, scroll_origin_y, row_width).show_fixed(
                                ui,
                                total_rows,
                                CODE_ROW_HEIGHT,
                                |ui, index, _| {
                                    if let Some(row) = rows.get(index)
                                        && let Some(row_action) =
                                            show_code_row(ui, row, &ctx, lines, CODE_ROW_HEIGHT, p)
                                    {
                                        action = Some(row_action);
                                    }
                                },
                            );
                        });
                    });
            }
        });

        if let Some(CodeAction::Toggle(line)) = action {
            if !self.code_collapsed.remove(&line) {
                self.code_collapsed.insert(line);
            }
            self.code_rows_dirty = true;
        }
        if clear_filter_clicked {
            self.body_filter_query.clear();
            self.focus_filter = true;
            self.mark_body_filter_dirty();
        }
    }
}

fn estimate_wrapped_prefix_y(
    ctx: &CodeRowCtx<'_>,
    rows: &[CodeRow],
    lines: &[Range<usize>],
) -> Vec<f32> {
    let mut prefix = Vec::with_capacity(rows.len() + 1);
    prefix.push(0.0);
    let mut y = 0.0_f32;
    for row in rows {
        let height = match lines.get(row.line) {
            None => CODE_ROW_HEIGHT,
            Some(range) => {
                let (indent, content) = row_content_range(ctx.text, range);
                let wrap_w = (ctx.text_width - indent as f32 * ctx.char_w).max(40.0);
                let est_chars = content.len() + if row.collapsed { 12 } else { 0 };
                let est_px = est_chars as f32 * ctx.char_w;
                if est_px + 16.0 <= wrap_w {
                    CODE_ROW_HEIGHT
                } else {
                    let wrapped = (est_px / wrap_w).ceil().max(1.0);
                    (wrapped * (CODE_ROW_HEIGHT - 2.0) + 4.0).max(CODE_ROW_HEIGHT)
                }
            }
        };
        y += height;
        prefix.push(y);
    }
    prefix
}

fn compute_wrapped_prefix_y(
    ui: &egui::Ui,
    ctx: &CodeRowCtx<'_>,
    rows: &[CodeRow],
    lines: &[Range<usize>],
) -> Vec<f32> {
    let mut prefix = Vec::with_capacity(rows.len() + 1);
    prefix.push(0.0);
    let mut y = 0.0_f32;
    for row in rows {
        let height = match lines.get(row.line) {
            None => CODE_ROW_HEIGHT,
            Some(range) => {
                let (indent, content) = row_content_range(ctx.text, range);
                let badge = row
                    .collapsed
                    .then(|| fold_badge(row.fold.map_or(0, |(_, hidden)| hidden)));
                let wrap_w = (ctx.text_width - indent as f32 * ctx.char_w).max(40.0);
                let job = line_job(ctx, content, wrap_w, badge.as_deref());
                let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
                (galley.size().y + 4.0).max(CODE_ROW_HEIGHT)
            }
        };
        y += height;
        prefix.push(y);
    }
    prefix
}

fn fold_badge(hidden: usize) -> String {
    if hidden == 1 {
        "… 1 line".to_owned()
    } else {
        format!("… {hidden} lines")
    }
}

fn show_code_row(
    ui: &mut egui::Ui,
    row: &CodeRow,
    ctx: &CodeRowCtx<'_>,
    lines: &[Range<usize>],
    row_h: f32,
    p: &Palette,
) -> Option<CodeAction> {
    let range = lines.get(row.line)?.clone();
    let (indent, content) = row_content_range(ctx.text, &range);
    let badge = row
        .collapsed
        .then(|| fold_badge(row.fold.map_or(0, |(_, hidden)| hidden)));
    let wrap_w = if ctx.word_wrap {
        (ctx.text_width - indent as f32 * ctx.char_w).max(40.0)
    } else {
        f32::INFINITY
    };
    let job = line_job(ctx, content, wrap_w, badge.as_deref());

    let mut action = None;
    ui.allocate_ui_with_layout(
        Vec2::new(ctx.row_width, row_h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            // Gutter: line number plus a chevron when the line opens a fold.
            let (gutter_rect, gutter_response) =
                ui.allocate_exact_size(Vec2::new(ctx.gutter.gutter_w, row_h), Sense::click());
            let has_fold = row.fold.is_some();
            gutter_response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    if has_fold {
                        egui::WidgetType::Button
                    } else {
                        egui::WidgetType::Label
                    },
                    ui.is_enabled(),
                    if has_fold {
                        format!("Fold line {}", row.line + 1)
                    } else {
                        format!("Line {}", row.line + 1)
                    },
                )
            });
            let first_cy = gutter_rect.top() + CODE_ROW_HEIGHT / 2.0;
            ctx.gutter.paint(
                ui,
                GutterRow {
                    left: gutter_rect.left(),
                    center_y: first_cy,
                    line_number: row.line + 1,
                    fold_collapsed: has_fold.then_some(row.collapsed),
                    hovered: gutter_response.hovered(),
                },
                p,
            );
            if has_fold && gutter_response.clicked() {
                action = Some(CodeAction::Toggle(row.line));
            }

            let label = egui::Label::new(Arc::new(job)).selectable(true);
            if indent > 0 {
                ui.add_space(indent as f32 * ctx.char_w);
            }
            ui.scope(|ui| {
                ui.set_max_width(wrap_w);
                if ctx.word_wrap {
                    ui.add(label.wrap());
                } else {
                    ui.add(label.extend());
                }
            });
        },
    );
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folds(pairs: &[(usize, usize)]) -> HashMap<usize, usize> {
        pairs.iter().copied().collect()
    }

    #[test]
    fn collapses_folds_and_hides_nested_interiors() {
        let all = folds(&[(0, 6), (1, 4), (2, 3)]);
        let rows = visible_code_rows(&all, 7, &HashSet::new());
        assert_eq!(rows.len(), 7);
        assert!(rows.iter().all(|row| !row.collapsed));
        assert_eq!(rows[0].fold, Some((6, 6)));
        assert_eq!(rows[1].fold, Some((4, 3)));

        // Collapsing the outer fold hides every interior line, including the close line.
        let outer = visible_code_rows(&all, 7, &HashSet::from([0]));
        assert_eq!(outer.len(), 1);
        assert_eq!(outer[0].line, 0);
        assert!(outer[0].collapsed);

        // Collapsing a nested fold keeps its parent visible.
        let inner = visible_code_rows(&all, 7, &HashSet::from([2]));
        let lines: Vec<usize> = inner.iter().map(|row| row.line).collect();
        assert_eq!(lines, [0, 1, 2, 4, 5, 6]);
        assert!(inner[2].collapsed);
        assert!(!inner[0].collapsed);
    }

    #[test]
    fn partition_folds_separates_top_level_and_nested_folds() {
        let all = folds(&[(0, 10), (2, 4), (6, 8), (12, 14)]);
        let (top, nested) = partition_folds(&all);
        assert_eq!(top, [0, 12]);
        assert_eq!(nested, [2, 6]);

        let (top, nested) = partition_folds(&folds(&[(0, 3)]));
        assert_eq!(top, [0]);
        assert!(nested.is_empty());

        let (top, nested) = partition_folds(&folds(&[(3, 3)]));
        assert!(top.is_empty());
        assert!(nested.is_empty());
    }

    #[test]
    fn line_job_covers_the_line_and_appends_a_collapse_badge() {
        let text = "<a>\n  <b>1</b>\n</a>";
        let spans = markup_spans(text);
        let palette = SyntaxPalette::new(true);
        let font = FontId::monospace(13.0);
        let ctx = CodeRowCtx {
            text,
            spans: &spans,
            palette: &palette,
            dark: true,
            mono_font: &font,
            gutter: GutterMetrics::new(3, &font, 7.8),
            char_w: 7.8,
            row_width: 400.0,
            text_width: f32::INFINITY,
            word_wrap: false,
        };
        let job = line_job(&ctx, 4..14, f32::INFINITY, Some("… 2 lines"));
        assert_eq!(job.text, "  <b>1</b>  … 2 lines");
        assert!(job.sections.len() > 1);
    }

    #[test]
    fn code_spans_picks_a_lexer_from_the_response_format() {
        let markup = code_spans(ResponseFormat::Xml, "<a b=\"1\"/>");
        assert!(markup.iter().any(|span| span.kind == TokenKind::Method));
        let yaml = code_spans(ResponseFormat::Yaml, "key: 1");
        assert!(yaml.iter().any(|span| span.kind == TokenKind::Header));
        let sse = code_spans(ResponseFormat::Sse, "data: x");
        assert!(sse.iter().any(|span| span.kind == TokenKind::Header));
        let plain = code_spans(ResponseFormat::Csv, "a,b");
        assert!(plain.iter().all(|span| span.kind == TokenKind::Plain));
    }
}
