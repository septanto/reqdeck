use super::{ResponseView, virtual_list::VirtualizedList};
use crate::theme::{self, Palette};
use eframe::egui::{self, CornerRadius, Sense, Vec2};
use posterman_core::{
    csv_table::{CsvTable, format_record},
    json_tree::contains_ascii_case_insensitive,
};
use std::borrow::Cow;

const CELL_HEIGHT: f32 = 22.0;
/// Total vertical step per rendered row: 1px hairline + 6px `table_row_frame` vertical margin + cell height.
const ROW_STEP: f32 = 1.0 + 6.0 + CELL_HEIGHT;
const CELL_PADDING: f32 = 12.0;
const MIN_COLUMN_WIDTH: f32 = 64.0;
const MAX_COLUMN_CHARS: usize = 48;
const ROW_NUMBER_CHARS: usize = 6;
/// Combined left + right inner margin of `table_header_frame` / `table_row_frame` (`Margin::symmetric(8, _)`).
const TABLE_ROW_MARGIN_X: f32 = 16.0;

/// Flatten embedded line breaks for single-line table cell display while keeping the
/// zero-allocation fast path for ordinary single-line cells.
fn single_line_cell(cell: &str) -> Cow<'_, str> {
    if !cell.contains(['\n', '\r']) {
        return Cow::Borrowed(cell);
    }
    let mut flattened = String::with_capacity(cell.len());
    let mut chars = cell.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                flattened.push('⏎');
            }
            '\n' => flattened.push('⏎'),
            other => flattened.push(other),
        }
    }
    Cow::Owned(flattened)
}

/// Precompute the clamped widest character count for every column in one pass over the table.
pub(super) fn column_max_chars(table: &CsvTable) -> Vec<usize> {
    let mut max_chars = vec![0usize; table.column_count];
    if table.has_header {
        for (max_w, header) in max_chars.iter_mut().zip(&table.headers) {
            *max_w = header.chars().count().min(MAX_COLUMN_CHARS);
        }
    }
    for row in &table.rows {
        for (max_w, cell) in max_chars.iter_mut().zip(row) {
            if *max_w < MAX_COLUMN_CHARS {
                *max_w = (*max_w).max(cell.chars().count()).min(MAX_COLUMN_CHARS);
            }
        }
    }
    max_chars
}

/// Pixel widths derived in O(columns) from precomputed per-column character counts.
fn column_widths_from_chars(max_chars: &[usize], char_w: f32) -> Vec<f32> {
    max_chars
        .iter()
        .map(|&widest| (widest as f32 * char_w + CELL_PADDING).max(MIN_COLUMN_WIDTH))
        .collect()
}

/// Column labels: the header row when present, otherwise 1-based column numbers.
pub(super) fn column_labels(table: &CsvTable) -> Vec<String> {
    if table.has_header {
        table.headers.clone()
    } else {
        (1..=table.column_count)
            .map(|index| index.to_string())
            .collect()
    }
}

impl ResponseView {
    pub(super) fn ensure_table_rows(&mut self) {
        let super::BodyViewState::Table(state) = &mut self.body_view else {
            return;
        };
        if !state.rows_dirty {
            return;
        }
        state.rows_dirty = false;
        let query = self.body_filter_query.trim();
        state.visible_rows = if query.is_empty() {
            (0..state.table.rows.len()).collect()
        } else {
            state
                .table
                .rows
                .iter()
                .enumerate()
                .filter(|(_, row)| {
                    row.iter()
                        .any(|cell| contains_ascii_case_insensitive(cell, query))
                })
                .map(|(index, _)| index)
                .collect()
        };
    }

    pub(super) fn show_table_body_card(&mut self, ui: &mut egui::Ui, p: &Palette, now: f64) {
        self.ensure_table_rows();
        let scroll_id = self.scoped_id("response_table");
        let row_salt = self.scoped_id("response_table_row");
        let filtering = !self.body_filter_query.trim().is_empty();
        let super::BodyViewState::Table(state) = &self.body_view else {
            self.show_raw_body_card(ui, p);
            return;
        };
        let table = &state.table;
        let mut copy_text: Option<String> = None;
        let mut clear_filter_clicked = false;
        let mono_font = egui::TextStyle::Monospace.resolve(ui.style());
        let char_w = ui
            .ctx()
            .fonts_mut(|f| f.glyph_width(&mono_font, '0').max(7.0));
        let widths = column_widths_from_chars(&state.col_max_chars, char_w);
        let row_num_w = ROW_NUMBER_CHARS as f32 * char_w + CELL_PADDING;
        let item_gap = ui.spacing().item_spacing.x;
        let total_w: f32 = row_num_w
            + widths.iter().sum::<f32>()
            + (widths.len() as f32) * item_gap
            + TABLE_ROW_MARGIN_X
            + 2.0;
        let labels = &state.labels;
        let visible_rows = &state.visible_rows;
        let total_rows = visible_rows.len();
        let key_color = crate::highlight::json_colors(p.dark).key;

        theme::response_card_frame(p).show(ui, |ui| {
            egui::ScrollArea::both()
                .id_salt(scroll_id)
                .auto_shrink([false, false])
                .show_viewport(ui, |ui, viewport| {
                    let scroll_origin_y = ui.cursor().top();
                    theme::response_content_frame().show(ui, |ui| {
                        if table.truncated {
                            theme::pill(
                                ui,
                                format!(
                                    "Showing the first {} rows and {} columns",
                                    table.rows.len(),
                                    table.column_count
                                ),
                                p.warning,
                                p.pill_bg(p.warning),
                            );
                            ui.add_space(6.0);
                        }

                        let content_w = ui.available_width().max(total_w);
                        theme::card_table_frame(p).show(ui, |ui| {
                            ui.set_min_width(content_w);
                            ui.spacing_mut().item_spacing.y = 0.0;

                            // Header row (column labels) scrolls with the content.
                            theme::table_header_frame(p).show(ui, |ui| {
                                ui.set_min_width(content_w);
                                ui.horizontal(|ui| {
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(row_num_w, 16.0),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.set_width(row_num_w);
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new("#")
                                                        .small()
                                                        .strong()
                                                        .color(p.weak),
                                                )
                                                .truncate(),
                                            );
                                        },
                                    );
                                    for (index, label) in labels.iter().enumerate() {
                                        let width =
                                            widths.get(index).copied().unwrap_or(MIN_COLUMN_WIDTH);
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(width, 16.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.set_width(width);
                                                let header_display = single_line_cell(label);
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(
                                                            header_display.as_ref(),
                                                        )
                                                        .small()
                                                        .strong()
                                                        .color(key_color),
                                                    )
                                                    .truncate(),
                                                )
                                                .on_hover_text(label);
                                            },
                                        );
                                    }
                                });
                            });

                            if total_rows == 0 {
                                if !filtering {
                                    ui.vertical_centered(|ui| {
                                        ui.add_space(16.0);
                                        ui.label(
                                            egui::RichText::new("No data rows")
                                                .small()
                                                .color(p.weak),
                                        );
                                    });
                                } else if theme::empty_state(
                                    ui,
                                    Some(crate::icons::SEARCH),
                                    "No matching rows",
                                    Some("Try a different row query."),
                                    Some("Clear filter"),
                                    p,
                                ) {
                                    clear_filter_clicked = true;
                                }
                                return;
                            }

                            VirtualizedList::new(viewport, scroll_origin_y, content_w).show_fixed(
                                ui,
                                total_rows,
                                ROW_STEP,
                                |ui, visible_index, _| {
                                    let Some(&row_index) = visible_rows.get(visible_index) else {
                                        return;
                                    };
                                    let Some(row) = table.rows.get(row_index) else {
                                        return;
                                    };
                                    theme::hairline(ui, p);
                                    let row_bg_idx = ui.painter().add(egui::Shape::Noop);
                                    let row_scope = ui.scope_builder(
                                        egui::UiBuilder::new()
                                            .id_salt((row_salt, row_index))
                                            .sense(Sense::hover()),
                                        |ui| {
                                            theme::table_row_frame().show(ui, |ui| {
                                                ui.set_height(CELL_HEIGHT);
                                                ui.horizontal(|ui| {
                                                    ui.allocate_ui_with_layout(
                                                        Vec2::new(row_num_w, CELL_HEIGHT),
                                                        egui::Layout::left_to_right(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.set_width(row_num_w);
                                                            ui.add(
                                                                egui::Label::new(
                                                                    egui::RichText::new(
                                                                        (row_index + 1).to_string(),
                                                                    )
                                                                    .monospace()
                                                                    .small()
                                                                    .color(p.weak),
                                                                )
                                                                .truncate(),
                                                            );
                                                        },
                                                    );
                                                    for (column, width) in widths.iter().enumerate()
                                                    {
                                                        let cell = row
                                                            .get(column)
                                                            .map(String::as_str)
                                                            .unwrap_or_default();
                                                        let display = single_line_cell(cell);
                                                        let cell_response = ui
                                                            .allocate_ui_with_layout(
                                                                Vec2::new(*width, CELL_HEIGHT),
                                                                egui::Layout::left_to_right(
                                                                    egui::Align::Center,
                                                                ),
                                                                |ui| {
                                                                    ui.set_width(*width);
                                                                    ui.add(
                                                                        egui::Label::new(
                                                                            egui::RichText::new(
                                                                                display.as_ref(),
                                                                            )
                                                                            .monospace()
                                                                            .color(p.text),
                                                                        )
                                                                        .selectable(true)
                                                                        .truncate(),
                                                                    )
                                                                },
                                                            )
                                                            .inner;
                                                        if !cell.is_empty() {
                                                            cell_response
                                                                .clone()
                                                                .on_hover_text(cell);
                                                        }
                                                        cell_response.context_menu(|ui| {
                                                            if ui.button("Copy cell").clicked() {
                                                                copy_text = Some(cell.to_owned());
                                                                ui.close();
                                                            }
                                                            if ui.button("Copy row").clicked() {
                                                                copy_text = Some(format_record(
                                                                    row,
                                                                    table.delimiter,
                                                                ));
                                                                ui.close();
                                                            }
                                                        });
                                                    }
                                                });
                                            });
                                        },
                                    );
                                    let row_rect = row_scope.response.rect;
                                    if row_scope.response.hovered() {
                                        ui.painter().set(
                                            row_bg_idx,
                                            egui::Shape::rect_filled(
                                                row_rect,
                                                CornerRadius::ZERO,
                                                p.subtle_hover_bg(),
                                            ),
                                        );
                                    }
                                },
                            );
                        });
                    });
                });
        });

        if let Some(text) = copy_text {
            self.copy_to_clipboard(ui.ctx(), text, now);
        }
        if clear_filter_clicked {
            self.body_filter_query.clear();
            self.focus_filter = true;
            self.mark_body_filter_dirty();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use posterman_core::csv_table::{CsvDelimiter, parse_table};

    fn parse(text: &str) -> CsvTable {
        parse_table(text, Some(CsvDelimiter::Comma)).expect("table")
    }

    fn column_widths(table: &CsvTable, char_w: f32) -> Vec<f32> {
        column_widths_from_chars(&column_max_chars(table), char_w)
    }

    #[test]
    fn column_widths_follow_the_widest_cell_within_bounds() {
        let table = parse("id,name\n1,Ada\n22,Grace\n");
        // A wide monospace cell keeps both columns above the minimum width.
        let widths = column_widths(&table, 20.0);
        assert_eq!(widths.len(), 2);
        // "name" / "Grace" (5 chars) is wider than "id" / "22" (2 chars).
        assert!(widths[1] > widths[0]);
        assert!(widths[0] >= MIN_COLUMN_WIDTH);

        let narrow = column_widths(&table, 8.0);
        assert!(narrow.iter().all(|width| *width >= MIN_COLUMN_WIDTH));

        let long = parse(&format!("a\n{}\n", "x".repeat(200)));
        let width = column_widths(&long, 8.0)[0];
        assert!((width - (MAX_COLUMN_CHARS as f32 * 8.0 + CELL_PADDING)).abs() < 0.01);
    }

    #[test]
    fn column_labels_fall_back_to_numbers_without_a_header() {
        assert_eq!(column_labels(&parse("1,2\n3,4\n")), ["1", "2"]);
        assert_eq!(column_labels(&parse("id,name\n1,Ada\n")), ["id", "name"]);
    }

    #[test]
    fn ragged_rows_render_within_the_column_count() {
        let table = parse("a,b,c\n1\n2,3,4\n");
        let widths = column_widths(&table, 8.0);
        assert_eq!(widths.len(), table.column_count);
        assert_eq!(table.column_count, 3);
        assert_eq!(table.rows[0].len(), 3);
    }

    #[test]
    fn single_line_cell_flattens_line_breaks_without_allocating_plain_cells() {
        assert!(matches!(single_line_cell("plain"), Cow::Borrowed("plain")));
        assert_eq!(single_line_cell("a\nb\r\nc\rd").as_ref(), "a⏎b⏎c⏎d");
    }
}
