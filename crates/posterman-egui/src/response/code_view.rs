use super::{ResponseView, WrappedHeightCache};
use crate::{
    highlight, icons,
    theme::{self, Palette, SyntaxPalette},
};
use eframe::egui::{
    self, CornerRadius, FontId, Sense, TextFormat, Vec2,
    text::{LayoutJob, TextWrapping},
};
use posterman_core::{
    highlight::{Span, TokenKind, markup_spans, plain_spans, sse_spans, yaml_spans},
    response_format::ResponseFormat,
};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

const CODE_ROW_HEIGHT: f32 = 20.0;
const CHEVRON_SLOT: f32 = 16.0;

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

/// Folds that are not nested inside another fold.
pub(super) fn top_level_folds(folds: &HashMap<usize, usize>) -> Vec<usize> {
    let mut ranges: Vec<(usize, usize)> = folds
        .iter()
        .filter(|(open, close)| close > open)
        .map(|(open, close)| (*open, *close))
        .collect();
    ranges.sort_unstable();
    let mut top = Vec::new();
    let mut current_end: Option<usize> = None;
    for (open, close) in ranges {
        match current_end {
            Some(end) if open <= end => {}
            _ => {
                top.push(open);
                current_end = Some(close);
            }
        }
    }
    top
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
    line_num_font: &'a FontId,
    line_num_w: f32,
    char_w: f32,
    row_width: f32,
    word_wrap: bool,
}

/// Leading indentation (in bytes) and the trimmed content range of a line.
///
/// Indentation is laid out as a spacer so the accessible label stays trimmed.
fn row_content_range(text: &str, range: &Range<usize>) -> (usize, Range<usize>) {
    let line = &text[range.clone()];
    let indent = line.len() - line.trim_start().len();
    (indent, (range.start + indent)..range.end)
}

/// Syntax-highlighted [`LayoutJob`] for one line, optionally followed by a badge.
#[allow(clippy::too_many_arguments)]
fn line_job(
    text: &str,
    spans: &[Span],
    range: Range<usize>,
    font: &FontId,
    palette: &SyntaxPalette,
    dark: bool,
    wrap_width: f32,
    badge: Option<&str>,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    if wrap_width.is_finite() {
        job.wrap = TextWrapping::wrap_at_width(wrap_width);
    }
    let mut cursor = range.start;
    let start_index = spans.partition_point(|span| span.range.end <= range.start);
    for span in &spans[start_index..] {
        if span.range.start >= range.end {
            break;
        }
        let start = span.range.start.max(range.start);
        let end = span.range.end.min(range.end);
        if start > cursor {
            job.append(
                &text[cursor..start],
                0.0,
                TextFormat::simple(font.clone(), palette.plain),
            );
        }
        if start < end {
            let mut format =
                TextFormat::simple(font.clone(), highlight::token_color(dark, span.kind));
            if span.kind == TokenKind::Comment {
                format.italics = true;
            }
            job.append(&text[start..end], 0.0, format);
        }
        cursor = end;
    }
    if cursor < range.end {
        job.append(
            &text[cursor..range.end],
            0.0,
            TextFormat::simple(font.clone(), palette.plain),
        );
    }
    if let Some(badge) = badge {
        job.append(
            &format!("  {badge}"),
            0.0,
            TextFormat::simple(font.clone(), palette.comment),
        );
    }
    job
}

impl ResponseView {
    /// Folds of the prepared markup document, keyed by opening line.
    pub(super) fn code_folds(&self) -> HashMap<usize, usize> {
        self.markup
            .as_ref()
            .map(|document| {
                document
                    .folds
                    .iter()
                    .map(|fold| (fold.open_line, fold.close_line))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Opening lines targeted by "Collapse all": nested folds when any exist, otherwise
    /// every fold, so the top-level elements stay readable.
    pub(super) fn code_collapse_targets(&self) -> Vec<usize> {
        let folds = self.code_folds();
        let top = top_level_folds(&folds);
        let nested: Vec<usize> = folds
            .keys()
            .copied()
            .filter(|open| !top.contains(open))
            .collect();
        if nested.is_empty() { top } else { nested }
    }

    pub(super) fn has_code_folds(&self) -> bool {
        !self.code_folds().is_empty()
    }

    pub(super) fn can_collapse_code(&self) -> bool {
        self.code_collapse_targets()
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
                &self.code_folds(),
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
        let line_num_font = FontId::monospace((mono_font.size - 1.5).max(10.5));
        let palette = SyntaxPalette::new(p.dark);
        let digits = self.code_lines.len().to_string().len().max(2);
        let char_w = ui
            .ctx()
            .fonts_mut(|f| f.glyph_width(&mono_font, '0').max(7.0));
        let line_num_w = (digits as f32 * char_w).max(20.0);
        let gutter_w = 4.0 + line_num_w + 6.0 + CHEVRON_SLOT + 4.0;
        let content_min_w = gutter_w + (self.code_max_line_chars as f32) * char_w + 24.0;
        let total_rows = self.code_rows.len();
        let word_wrap = self.word_wrap;
        let rows = self.code_rows.clone();
        let lines = self.code_lines.clone();
        let filtering = !self.body_filter_query.trim().is_empty();
        let mut action: Option<CodeAction> = None;
        let mut clear_filter_clicked = false;

        theme::response_card_frame(p).show(ui, |ui| {
            if rows.is_empty() {
                egui::ScrollArea::vertical()
                    .id_salt(self.scoped_id("response_code_empty"))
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
                line_num_font: &line_num_font,
                line_num_w,
                char_w,
                row_width: 0.0,
                word_wrap,
            };

            if word_wrap {
                let scroll_id = self.scoped_id("response_code_wrapped");
                egui::ScrollArea::vertical()
                    .id_salt(scroll_id)
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport| {
                        theme::response_content_frame().show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let row_width = ui.available_width().max(80.0);
                            ctx.row_width = row_width;
                            let text_width = (row_width - gutter_w - 6.0).max(40.0);
                            let font_bits = mono_font.size.to_bits();
                            let width_px = row_width.round() as u32;
                            let needs_rebuild =
                                self.code_wrapped_heights.as_ref().is_none_or(|cache| {
                                    cache.width_px != width_px
                                        || cache.font_bits != font_bits
                                        || cache.prefix_y.len() != total_rows + 1
                                });
                            if needs_rebuild {
                                let prefix_y =
                                    compute_wrapped_prefix_y(ui, &ctx, &rows, &lines, text_width);
                                self.code_wrapped_heights = Some(WrappedHeightCache {
                                    width_px,
                                    font_bits,
                                    exact: true,
                                    prefix_y,
                                });
                            }
                            let prefix_y = self
                                .code_wrapped_heights
                                .as_ref()
                                .map(|cache| cache.prefix_y.clone())
                                .unwrap_or_default();
                            if prefix_y.len() == total_rows + 1 {
                                let total_h = *prefix_y.last().unwrap_or(&0.0);
                                let top_pad = 8.0_f32;
                                let view_top = (viewport.min.y - top_pad).max(0.0);
                                let view_bottom = (viewport.max.y - top_pad).max(view_top);
                                let first_row = prefix_y
                                    .partition_point(|&y| y <= view_top)
                                    .saturating_sub(1)
                                    .min(total_rows);
                                let last_row = (prefix_y.partition_point(|&y| y < view_bottom) + 1)
                                    .max((first_row + 1).min(total_rows))
                                    .min(total_rows);

                                let top_space = prefix_y[first_row];
                                if top_space > 0.0 {
                                    ui.allocate_exact_size(
                                        Vec2::new(row_width, top_space),
                                        Sense::hover(),
                                    );
                                }
                                for (offset, row) in rows[first_row..last_row].iter().enumerate() {
                                    let index = first_row + offset;
                                    let row_h = (prefix_y[index + 1] - prefix_y[index])
                                        .max(CODE_ROW_HEIGHT);
                                    if let Some(row_action) = show_code_row(
                                        ui, row, &ctx, &lines, gutter_w, text_width, row_h, p,
                                    ) {
                                        action = Some(row_action);
                                    }
                                }
                                let bottom_space = (total_h - prefix_y[last_row]).max(0.0);
                                if bottom_space > 0.0 {
                                    ui.allocate_exact_size(
                                        Vec2::new(row_width, bottom_space),
                                        Sense::hover(),
                                    );
                                }
                            }
                        });
                    });
            } else {
                let scroll_id = self.scoped_id("response_code");
                egui::ScrollArea::both()
                    .id_salt(scroll_id)
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport| {
                        theme::response_content_frame().show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let row_width = ui.available_width().max(content_min_w);
                            ctx.row_width = row_width;
                            let top_pad = 8.0_f32;
                            let first_row = (((viewport.min.y - top_pad) / CODE_ROW_HEIGHT)
                                .floor()
                                .max(0.0) as usize)
                                .min(total_rows);
                            let last_row = ((((viewport.max.y - top_pad) / CODE_ROW_HEIGHT)
                                .ceil()
                                .max(0.0) as usize)
                                + 1)
                            .max((first_row + 1).min(total_rows))
                            .min(total_rows);

                            if first_row > 0 {
                                ui.allocate_exact_size(
                                    Vec2::new(row_width, first_row as f32 * CODE_ROW_HEIGHT),
                                    Sense::hover(),
                                );
                            }
                            for row in &rows[first_row..last_row] {
                                if let Some(row_action) = show_code_row(
                                    ui,
                                    row,
                                    &ctx,
                                    &lines,
                                    gutter_w,
                                    f32::INFINITY,
                                    CODE_ROW_HEIGHT,
                                    p,
                                ) {
                                    action = Some(row_action);
                                }
                            }
                            if last_row < total_rows {
                                ui.allocate_exact_size(
                                    Vec2::new(
                                        row_width,
                                        (total_rows - last_row) as f32 * CODE_ROW_HEIGHT,
                                    ),
                                    Sense::hover(),
                                );
                            }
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
            self.code_rows_dirty = true;
        }
    }
}

fn compute_wrapped_prefix_y(
    ui: &egui::Ui,
    ctx: &CodeRowCtx<'_>,
    rows: &[CodeRow],
    lines: &[Range<usize>],
    text_width: f32,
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
                let job = line_job(
                    ctx.text,
                    ctx.spans,
                    content,
                    ctx.mono_font,
                    ctx.palette,
                    ctx.dark,
                    (text_width - indent as f32 * ctx.char_w).max(40.0),
                    badge.as_deref(),
                );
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

#[allow(clippy::too_many_arguments)]
fn show_code_row(
    ui: &mut egui::Ui,
    row: &CodeRow,
    ctx: &CodeRowCtx<'_>,
    lines: &[Range<usize>],
    gutter_w: f32,
    text_width: f32,
    row_h: f32,
    p: &Palette,
) -> Option<CodeAction> {
    let range = lines.get(row.line)?.clone();
    let (indent, content) = row_content_range(ctx.text, &range);
    let badge = row
        .collapsed
        .then(|| fold_badge(row.fold.map_or(0, |(_, hidden)| hidden)));
    let job = line_job(
        ctx.text,
        ctx.spans,
        content,
        ctx.mono_font,
        ctx.palette,
        ctx.dark,
        if ctx.word_wrap {
            (text_width - indent as f32 * ctx.char_w).max(40.0)
        } else {
            f32::INFINITY
        },
        badge.as_deref(),
    );

    let mut action = None;
    ui.allocate_ui_with_layout(
        Vec2::new(ctx.row_width, row_h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            // Gutter: line number plus a chevron when the line opens a fold.
            let (gutter_rect, gutter_response) =
                ui.allocate_exact_size(Vec2::new(gutter_w, row_h), Sense::click());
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
            let center_y = gutter_rect.center().y;
            let line_right = gutter_rect.left() + 4.0 + ctx.line_num_w;
            let line_color = p.tint(p.weak, if p.dark { 140 } else { 165 });
            let line_galley = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(
                    (row.line + 1).to_string(),
                    ctx.line_num_font.clone(),
                    line_color,
                )
            });
            ui.painter().galley(
                egui::pos2(
                    line_right - line_galley.size().x,
                    center_y - line_galley.size().y / 2.0,
                ),
                line_galley,
                line_color,
            );

            if row.fold.is_some() {
                let chevron_left = line_right + 6.0;
                let chevron_rect = egui::Rect::from_center_size(
                    egui::pos2(chevron_left + CHEVRON_SLOT / 2.0, center_y),
                    Vec2::splat(16.0),
                );
                let hovered = gutter_response.hovered();
                if hovered {
                    ui.painter().rect_filled(
                        chevron_rect,
                        CornerRadius::same(4),
                        p.tint(p.text, if p.dark { 22 } else { 14 }),
                    );
                }
                let glyph = if row.collapsed {
                    icons::CHEVRON_RIGHT
                } else {
                    icons::CHEVRON_DOWN
                };
                let chevron_color = if row.collapsed {
                    p.accent
                } else if hovered {
                    p.text
                } else {
                    p.weak
                };
                let chevron_font = icons::font(ui.ctx(), 11.5);
                let chevron_galley = ui
                    .ctx()
                    .fonts_mut(|f| f.layout_no_wrap(glyph.to_owned(), chevron_font, chevron_color));
                ui.painter().galley(
                    chevron_rect.center() - chevron_galley.size() / 2.0,
                    chevron_galley,
                    chevron_color,
                );
                if gutter_response.clicked() {
                    action = Some(CodeAction::Toggle(row.line));
                }
            }

            let label = egui::Label::new(Arc::new(job)).selectable(true);
            if indent > 0 {
                ui.add_space(indent as f32 * ctx.char_w);
            }
            ui.scope(|ui| {
                ui.set_max_width((text_width - indent as f32 * ctx.char_w).max(40.0));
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
    fn top_level_folds_exclude_nested_ones() {
        let all = folds(&[(0, 10), (2, 4), (6, 8), (12, 14)]);
        assert_eq!(top_level_folds(&all), [0, 12]);
        assert_eq!(top_level_folds(&folds(&[(0, 3)])), [0]);
        assert!(top_level_folds(&folds(&[(3, 3)])).is_empty());
    }

    #[test]
    fn line_job_covers_the_line_and_appends_a_collapse_badge() {
        let text = "<a>\n  <b>1</b>\n</a>";
        let spans = markup_spans(text);
        let palette = SyntaxPalette::new(true);
        let font = FontId::monospace(13.0);
        let job = line_job(
            text,
            &spans,
            4..14,
            &font,
            &palette,
            true,
            f32::INFINITY,
            Some("… 2 lines"),
        );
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
