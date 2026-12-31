use super::super::{
    selection::JsonSelection,
    virtual_list::{GutterMetrics, build_prefix_y},
};
use crate::{highlight, theme::Palette};
use eframe::egui::{
    self, FontId, TextFormat, Vec2,
    text::{LayoutJob, TextWrapping},
};
use reqdeck_core::json_tree::{JsonNode, JsonNodeKind, JsonRow, JsonRowKind, JsonTree};
use std::{collections::HashMap, sync::Arc};

pub(super) const JSON_INDENT: f32 = 16.0;
const MAX_CACHED_JSON_ROWS: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct JsonRowCacheKey {
    pub dark: bool,
    pub font_size_bits: u32,
    pub font_revision: u64,
    pub wrap_width_bits: Option<u32>,
    pub view_rev: u64,
}

/// Bounded per-row galley cache so visible JSON tree rows are not reshaped on every frame.
#[derive(Default)]
pub(in crate::response) struct JsonRowCache {
    key: Option<JsonRowCacheKey>,
    rows: HashMap<usize, (PreLaidRow, f32)>,
}

impl JsonRowCache {
    pub(in crate::response) fn clear(&mut self) {
        self.key = None;
        self.rows.clear();
    }

    pub(super) fn sync_key(&mut self, key: JsonRowCacheKey) {
        if self.key != Some(key) {
            self.key = Some(key);
            self.rows.clear();
        }
    }

    pub(super) fn get_or_layout(
        &mut self,
        row_idx: usize,
        ui: &egui::Ui,
        node: &JsonNode,
        kind: JsonRowKind,
        ctx: &JsonRowRenderCtx<'_>,
        max_text_w: f32,
    ) -> (PreLaidRow, f32) {
        if let Some(entry) = self.rows.get(&row_idx) {
            return entry.clone();
        }
        let laid = layout_json_row(ui, node, kind, ctx, max_text_w);
        if self.rows.len() >= MAX_CACHED_JSON_ROWS {
            self.rows.clear();
        }
        self.rows.insert(row_idx, laid.clone());
        laid
    }
}

pub(super) struct JsonRowRenderCtx<'a> {
    pub tree: &'a JsonTree,
    pub p: &'a Palette,
    pub colors: &'a highlight::JsonColors,
    pub mono_font: &'a FontId,
    pub row_height: f32,
    pub gutter: &'a GutterMetrics,
    pub row_width: f32,
    pub word_wrap: bool,
    pub cached_as: Option<&'a str>,
}

#[derive(Clone)]
pub(super) enum PreLaidRow {
    Simple {
        galley: Arc<egui::Galley>,
    },
    Collapsed {
        prefix_galley: Arc<egui::Galley>,
        badge_galley: Arc<egui::Galley>,
        badge_size: Vec2,
        close_galley: Arc<egui::Galley>,
        stacked: bool,
    },
}

pub(super) fn estimate_wrapped_prefix_y(
    tree: &JsonTree,
    rows: &[JsonRow],
    gutter_w: f32,
    row_width: f32,
    char_w: f32,
    row_height: f32,
) -> Vec<f32> {
    build_prefix_y(rows.len(), |i| {
        let row = &rows[i];
        let max_text_w = (row_width - gutter_w - (row.depth as f32) * JSON_INDENT - 6.0).max(40.0);
        match row.kind {
            JsonRowKind::ContainerClose => row_height,
            _ => {
                let est_chars = tree.row_fast_ascii_len(row).unwrap_or(64);
                let est_px = (est_chars as f32) * char_w;
                if est_px + 24.0 <= max_text_w {
                    row_height
                } else {
                    let wrapped = (est_px / max_text_w).ceil().max(1.0);
                    (wrapped * (row_height - 2.0) + 4.0).max(row_height)
                }
            }
        }
    })
}

pub(super) fn compute_wrapped_prefix_y(
    ui: &egui::Ui,
    rows: &[JsonRow],
    ctx: &JsonRowRenderCtx<'_>,
    char_w: f32,
) -> Vec<f32> {
    build_prefix_y(rows.len(), |i| {
        let row = &rows[i];
        let max_text_w =
            (ctx.row_width - ctx.gutter.gutter_w - (row.depth as f32) * JSON_INDENT - 6.0)
                .max(40.0);
        match ctx.tree.node(row.node_id) {
            None => ctx.row_height,
            Some(_) if matches!(row.kind, JsonRowKind::ContainerClose) => ctx.row_height,
            Some(node) => {
                if let Some(ascii_len) = ctx.tree.row_fast_ascii_len(row)
                    && (ascii_len as f32) * char_w + 24.0 <= max_text_w
                {
                    ctx.row_height
                } else {
                    layout_json_row(ui, node, row.kind, ctx, max_text_w).1
                }
            }
        }
    })
}

pub(super) struct RowTextLayout {
    pub prefix_pos: egui::Pos2,
    pub close_pos: egui::Pos2,
    pub simple_pos: egui::Pos2,
    pub char_len: usize,
}

impl RowTextLayout {
    pub(super) fn compute(
        pre_laid: &PreLaidRow,
        rect: egui::Rect,
        text_x: f32,
        first_cy: f32,
    ) -> Self {
        match pre_laid {
            PreLaidRow::Simple { galley } => {
                let text_y = if galley.rows.len() <= 1 {
                    first_cy - galley.size().y / 2.0
                } else {
                    rect.top() + 2.0
                };
                Self {
                    prefix_pos: egui::Pos2::ZERO,
                    close_pos: egui::Pos2::ZERO,
                    simple_pos: egui::pos2(text_x, text_y),
                    char_len: galley.text().chars().count(),
                }
            }
            PreLaidRow::Collapsed {
                prefix_galley,
                badge_size,
                close_galley,
                stacked,
                ..
            } => {
                let (prefix_pos, close_pos) = if *stacked {
                    let prefix_y = rect.top() + 2.0;
                    let second_y = prefix_y + prefix_galley.size().y + 2.0;
                    (
                        egui::pos2(text_x, prefix_y),
                        egui::pos2(
                            text_x + badge_size.x + 5.0,
                            second_y + badge_size.y / 2.0 - close_galley.size().y / 2.0,
                        ),
                    )
                } else {
                    let badge_x = text_x + prefix_galley.size().x + 5.0;
                    (
                        egui::pos2(text_x, first_cy - prefix_galley.size().y / 2.0),
                        egui::pos2(
                            badge_x + badge_size.x + 5.0,
                            first_cy - close_galley.size().y / 2.0,
                        ),
                    )
                };
                let char_len =
                    prefix_galley.text().chars().count() + 1 + close_galley.text().chars().count();
                Self {
                    prefix_pos,
                    close_pos,
                    simple_pos: egui::Pos2::ZERO,
                    char_len,
                }
            }
        }
    }

    pub(super) fn ccursor_at(&self, pre_laid: &PreLaidRow, pos: egui::Pos2) -> usize {
        match pre_laid {
            PreLaidRow::Simple { galley } => {
                usize::from(galley.cursor_from_pos(pos - self.simple_pos).index)
            }
            PreLaidRow::Collapsed {
                prefix_galley,
                close_galley,
                stacked,
                ..
            } => {
                let prefix_len = prefix_galley.text().chars().count();
                let on_prefix = if *stacked {
                    pos.y <= self.prefix_pos.y + prefix_galley.size().y + 2.0
                } else {
                    pos.x < self.close_pos.x
                };
                if on_prefix {
                    usize::from(prefix_galley.cursor_from_pos(pos - self.prefix_pos).index)
                } else {
                    prefix_len
                        + 1
                        + usize::from(close_galley.cursor_from_pos(pos - self.close_pos).index)
                }
            }
        }
    }

    pub(super) fn selection_range(
        &self,
        selection: &JsonSelection,
        row_idx: usize,
    ) -> Option<(usize, usize)> {
        let (start, end) = selection.range()?;
        if row_idx < start.row_idx || row_idx > end.row_idx {
            return None;
        }
        let min_c = if row_idx == start.row_idx {
            start.char_offset.min(self.char_len)
        } else {
            0
        };
        let max_c = if row_idx == end.row_idx {
            end.char_offset.min(self.char_len)
        } else {
            self.char_len
        };
        (min_c < max_c).then_some((min_c, max_c))
    }
}

pub(super) fn row_copy_text(pre_laid: &PreLaidRow) -> String {
    match pre_laid {
        PreLaidRow::Simple { galley } => galley.text().to_owned(),
        PreLaidRow::Collapsed {
            prefix_galley,
            close_galley,
            ..
        } => format!("{} {}", prefix_galley.text(), close_galley.text()),
    }
}

fn build_row_job(
    node: &JsonNode,
    kind: JsonRowKind,
    font: &FontId,
    colors: &highlight::JsonColors,
    wrap_width: f32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    if wrap_width.is_finite() {
        job.wrap = TextWrapping::wrap_at_width(wrap_width);
    }
    match kind {
        JsonRowKind::ContainerOpen { .. } => {
            append_key_prefix(&mut job, node, font, colors);
            let open_ch = if node.is_object() { "{" } else { "[" };
            job.append(open_ch, 0.0, TextFormat::simple(font.clone(), colors.plain));
        }
        JsonRowKind::ContainerClose => {
            let close_str =
                reqdeck_core::json_tree::close_token(node.is_object(), node.has_trailing_comma);
            job.append(
                close_str,
                0.0,
                TextFormat::simple(font.clone(), colors.plain),
            );
        }
        JsonRowKind::Leaf => {
            append_key_prefix(&mut job, node, font, colors);
            if let Some(val_str) = node.scalar_display() {
                let val_color = match &node.kind {
                    JsonNodeKind::String(_) => colors.string,
                    JsonNodeKind::Number(_) => colors.number,
                    JsonNodeKind::Bool(_) | JsonNodeKind::Null => colors.keyword,
                    JsonNodeKind::Object { .. } | JsonNodeKind::Array { .. } => colors.plain,
                };
                job.append(val_str, 0.0, TextFormat::simple(font.clone(), val_color));
            }
            if node.has_trailing_comma {
                job.append(",", 0.0, TextFormat::simple(font.clone(), colors.plain));
            }
        }
    }
    job
}

fn layout_json_row(
    ui: &egui::Ui,
    node: &JsonNode,
    kind: JsonRowKind,
    ctx: &JsonRowRenderCtx<'_>,
    max_text_w: f32,
) -> (PreLaidRow, f32) {
    match kind {
        JsonRowKind::ContainerOpen { collapsed: true } => {
            let badge_font = FontId::proportional(10.5);
            let prefix_job = build_row_job(node, kind, ctx.mono_font, ctx.colors, max_text_w);
            let prefix_galley = ui.ctx().fonts_mut(|f| f.layout_job(prefix_job));
            let summary_text = format!("… {}", node.collapsed_summary().unwrap_or_default());
            let badge_galley = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(summary_text, badge_font, egui::Color32::PLACEHOLDER)
            });
            let badge_size = badge_galley.size() + Vec2::new(10.0, 3.0);
            let close_str =
                reqdeck_core::json_tree::close_token(node.is_object(), node.has_trailing_comma);
            let close_galley = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(
                    close_str.to_owned(),
                    ctx.mono_font.clone(),
                    ctx.colors.plain,
                )
            });
            let stacked = ctx.word_wrap
                && (prefix_galley.rows.len() > 1
                    || prefix_galley.size().x + 5.0 + badge_size.x + 5.0 + close_galley.size().x
                        > max_text_w);
            let row_h = if stacked {
                (prefix_galley.size().y + 2.0 + badge_size.y + 4.0).max(ctx.row_height)
            } else {
                ctx.row_height
            };
            (
                PreLaidRow::Collapsed {
                    prefix_galley,
                    badge_galley,
                    badge_size,
                    close_galley,
                    stacked,
                },
                row_h,
            )
        }
        _ => {
            let job = build_row_job(node, kind, ctx.mono_font, ctx.colors, max_text_w);
            let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
            let row_h = if ctx.word_wrap {
                (galley.size().y + 4.0).max(ctx.row_height)
            } else {
                ctx.row_height
            };
            (PreLaidRow::Simple { galley }, row_h)
        }
    }
}

fn append_key_prefix(
    job: &mut LayoutJob,
    node: &JsonNode,
    font: &FontId,
    colors: &highlight::JsonColors,
) {
    if let Some(quoted) = node.quoted_key() {
        job.append(quoted, 0.0, TextFormat::simple(font.clone(), colors.key));
        job.append(": ", 0.0, TextFormat::simple(font.clone(), colors.plain));
    }
}
