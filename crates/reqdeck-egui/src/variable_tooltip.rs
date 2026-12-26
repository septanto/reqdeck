//! Hover inspection for `{{variable}}`, `{{$env.NAME}}`, and response-reference placeholders
//! in the Raw editor and Cards view.
//!
//! The tooltip resolves a placeholder through the same layered [`env::Variables`] snapshot
//! used by syntax highlighting and request execution, names the winning layer, and masks
//! secret-named values from `env/*.env`, script session overlays, and `$env.*` process vars.

use crate::{editor::HighlightCache, theme::Palette};
use eframe::egui;
use reqdeck_core::{
    env::{self, VarLayer, Variables},
    highlight::TokenKind,
    response_ref::ResponseRef,
};
use std::{
    cell::OnceCell,
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_VALUE_CHARS: usize = 320;

/// On-demand loader for layered [`Variables`] used by hover tooltips.
///
/// Avoids synchronous disk + OS environment reads on every keystroke; only loads
/// when the pointer actually hovers a `{{variable}}` placeholder.
pub struct LazyVariables {
    cell: OnceCell<Option<Arc<Variables>>>,
    deferred: Option<(PathBuf, Option<PathBuf>, env::Values)>,
}

impl LazyVariables {
    pub fn cached(variables: Option<Arc<Variables>>) -> Self {
        let cell = OnceCell::new();
        let _ = cell.set(variables);
        Self {
            cell,
            deferred: None,
        }
    }

    pub fn deferred(root: PathBuf, selected_env: Option<PathBuf>, overlay: env::Values) -> Self {
        Self {
            cell: OnceCell::new(),
            deferred: Some((root, selected_env, overlay)),
        }
    }

    pub fn get(&self, file_source: &str) -> Option<&Variables> {
        self.cell
            .get_or_init(|| {
                let (root, selected_env, overlay) = self.deferred.as_ref()?;
                Variables::load_with_overlay_lossy(
                    root,
                    selected_env.as_deref(),
                    file_source,
                    overlay,
                )
                .ok()
                .map(Arc::new)
            })
            .as_deref()
    }

    /// Returns `Some(result)` if a deferred load executed during this frame.
    pub fn into_newly_loaded(self) -> Option<Option<Arc<Variables>>> {
        self.deferred?;
        self.cell.into_inner()
    }
}

/// Everything needed to explain a placeholder under the pointer.
pub struct VariableTooltip<'a> {
    pub variables: &'a LazyVariables,
    pub file_source: &'a str,
    pub current_file: &'a Path,
    pub cached_responses: &'a BTreeSet<(PathBuf, String)>,
}

/// Human-readable layer description used in the tooltip heading.
fn layer_label(layer: &VarLayer) -> String {
    match layer {
        VarLayer::Script => "Session variable · vars.set()".into(),
        VarLayer::File => "File variable · @var in this .http file".into(),
        VarLayer::Environment(path) => format!(
            "Environment · {}",
            reqdeck_core::fs_safe::format_posix_path(path.as_path())
        ),
    }
}

fn short_layer_name(layer: &VarLayer) -> String {
    match layer {
        VarLayer::Script => "Session".into(),
        VarLayer::File => "File @var".into(),
        VarLayer::Environment(path) => reqdeck_core::fs_safe::format_posix_path(path.as_path()),
    }
}

fn masked_caption(layer: &VarLayer, name: &str) -> &'static str {
    if env::is_masked_var(layer, name) {
        match layer {
            VarLayer::Script => "Secret-named session variables are never shown in hover previews.",
            VarLayer::Environment(_) => {
                "Secret-named environment values are never shown in hover previews."
            }
            VarLayer::File => "Secret-named values are never shown in hover previews.",
        }
    } else {
        "References a secret value and is masked in hover previews."
    }
}

/// Compact one-line preview for a value (newlines become `↵`).
pub(crate) fn value_preview(value: &str) -> String {
    let mut chars = value.chars().map(|ch| match ch {
        '\n' => '↵',
        '\r' => ' ',
        ch if ch.is_control() => '·',
        ch => ch,
    });
    let mut preview: String = chars.by_ref().take(MAX_VALUE_CHARS).collect();
    if chars.next().is_some() {
        preview.push('…');
    }
    preview
}

fn byte_offset_for_char(text: &str, char_index: usize) -> Option<usize> {
    if char_index == 0 {
        return Some(0);
    }
    text.char_indices()
        .nth(char_index)
        .map(|(byte, _)| byte)
        .or(Some(text.len()))
}

/// Return the byte offset under `pointer`, but only when it is over an actual glyph.
pub(crate) fn byte_offset_at_pointer(
    galley: &egui::Galley,
    galley_pos: egui::Pos2,
    pointer: egui::Pos2,
    cache: &HighlightCache,
) -> Option<usize> {
    let rel = pointer - galley_pos;
    let row_index = galley
        .rows
        .partition_point(|row| row.rect().bottom() < rel.y);
    let row = galley.rows.get(row_index)?;
    let rect = row.rect();
    if rel.y < rect.top() || rel.y > rect.bottom() {
        return None;
    }
    let x = rel.x - row.pos.x;
    let glyph = row.glyphs.iter().position(|glyph| {
        let rect = glyph.logical_rect();
        x >= rect.left() && x < glyph.max_x()
    })?;
    let row_byte_start = cache.row_byte_start(row_index)?;
    let row_tail = galley.job.text.get(row_byte_start..)?;
    Some(row_byte_start + byte_offset_for_char(row_tail, glyph)?)
}

/// Show the variable provenance tooltip when the pointer hovers a placeholder in `output`.
pub fn show(
    ui: &egui::Ui,
    output: &egui::text_edit::TextEditOutput,
    cache: &HighlightCache,
    text: &str,
    ctx: VariableTooltip<'_>,
) {
    if !output.response.hovered() {
        return;
    }
    if !cache.matches_galley(&output.galley) || output.galley.job.text.len() != text.len() {
        return;
    }
    let Some(pointer) = ui.ctx().pointer_hover_pos() else {
        return;
    };
    let Some(byte_offset) =
        byte_offset_at_pointer(&output.galley, output.galley_pos, pointer, cache)
    else {
        return;
    };
    let _ = show_for_span(
        &output.response,
        output.galley.job.text.as_str(),
        cache.span_at_byte(byte_offset),
        ctx,
    );
}

/// Show the variable provenance tooltip for a precomputed hovered highlight span
/// (used by the retained `code_editor` widget). Returns `true` when a tooltip was shown.
pub fn show_for_span(
    response: &egui::Response,
    text: &str,
    span: Option<&reqdeck_core::highlight::Span>,
    ctx: VariableTooltip<'_>,
) -> bool {
    if !response.hovered() {
        return false;
    }
    let Some(span) = span else {
        return false;
    };
    if !matches!(span.kind, TokenKind::Variable | TokenKind::MissingVariable) {
        return false;
    }
    let Some(raw) = text.get(span.range.clone()) else {
        return false;
    };
    let Some(inner) = raw.strip_prefix("{{") else {
        return false;
    };
    let Some((name, _)) = inner.split_once("}}") else {
        // Anchor tooltips to the pointer (not the editor rect, which can be huge).
        let _ = response.clone().on_hover_ui_at_pointer(|ui| {
            tooltip_frame(ui, "{{", "", "}}");
            ui.label(
                egui::RichText::new("Unclosed variable placeholder")
                    .small()
                    .color(Palette::of(ui.ctx()).danger),
            );
        });
        return true;
    };
    let name = name.trim();
    if name.is_empty() {
        return false;
    }

    match env::parse_process_env_ref(name) {
        Ok(Some(env_name)) => {
            let Some(variables) = ctx.variables.get(ctx.file_source) else {
                return false;
            };
            let _ = response.clone().on_hover_ui_at_pointer(|ui| {
                show_process_env(ui, name, env_name, variables);
            });
            return true;
        }
        Err(error) => {
            let _ = response.clone().on_hover_ui_at_pointer(|ui| {
                tooltip_frame(ui, "{{", name, "}}");
                ui.label(
                    egui::RichText::new(format!("Invalid process environment reference: {error}"))
                        .small()
                        .color(Palette::of(ui.ctx()).danger),
                );
            });
            return true;
        }
        Ok(None) => {}
    }

    match ResponseRef::parse(name) {
        Ok(Some(reference)) => {
            let _ = response.clone().on_hover_ui_at_pointer(|ui| {
                show_response_reference(ui, name, &reference, &ctx);
            });
            true
        }
        Err(error) => {
            let _ = response.clone().on_hover_ui_at_pointer(|ui| {
                tooltip_frame(ui, "{{", name, "}}");
                ui.label(
                    egui::RichText::new(format!("Invalid response reference: {error}"))
                        .small()
                        .color(Palette::of(ui.ctx()).danger),
                );
            });
            true
        }
        Ok(None) => {
            let Some(variables) = ctx.variables.get(ctx.file_source) else {
                return false;
            };
            let _ = response.clone().on_hover_ui_at_pointer(|ui| {
                show_variable(ui, name, variables);
            });
            true
        }
    }
}

fn tooltip_frame(ui: &mut egui::Ui, open: &str, name: &str, close: &str) {
    let p = Palette::of(ui.ctx());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.label(egui::RichText::new(open).monospace().color(p.weak));
        ui.label(
            egui::RichText::new(name)
                .monospace()
                .strong()
                .color(p.accent),
        );
        if !close.is_empty() {
            ui.label(egui::RichText::new(close).monospace().color(p.weak));
        }
    });
    ui.add_space(2.0);
}

fn show_process_env(ui: &mut egui::Ui, expr: &str, env_name: &str, variables: &Variables) {
    let p = Palette::of(ui.ctx());
    tooltip_frame(ui, "{{", expr, "}}");
    let Some(info) = variables.inspect_process_env(env_name) else {
        ui.label(
            egui::RichText::new("Undefined process environment variable")
                .small()
                .strong()
                .color(p.danger),
        );
        ui.label(
            egui::RichText::new(format!(
                "'{env_name}' is not set in the current OS process environment."
            ))
            .small()
            .color(p.weak),
        );
        return;
    };

    ui.label(
        egui::RichText::new(format!("Process environment · $env.{env_name}"))
            .small()
            .strong()
            .color(p.text),
    );
    let Some(value) = info.value.as_deref() else {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Value").small().color(p.weak));
            ui.label(
                egui::RichText::new("••••••  masked")
                    .monospace()
                    .small()
                    .color(p.weak),
            );
        });
        ui.label(
            egui::RichText::new(
                "Secret-named process environment values are never shown in hover previews.",
            )
            .small()
            .color(p.weak),
        );
        return;
    };

    let preview = value_preview(value);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Value").small().color(p.weak));
        if value.is_empty() {
            ui.label(
                egui::RichText::new("⟨empty⟩")
                    .monospace()
                    .small()
                    .color(p.weak),
            );
        } else {
            let label = egui::Label::new(
                egui::RichText::new(&preview)
                    .monospace()
                    .small()
                    .color(p.text),
            )
            .truncate();
            ui.add(label);
        }
    });
}

fn show_variable(ui: &mut egui::Ui, name: &str, variables: &Variables) {
    let p = Palette::of(ui.ctx());
    tooltip_frame(ui, "{{", name, "}}");
    let Some(info) = variables.inspect(name) else {
        ui.label(
            egui::RichText::new("Undefined variable")
                .small()
                .strong()
                .color(p.danger),
        );
        ui.label(
            egui::RichText::new(
                "Checked session vars, file @vars, and the selected env/*.env. Use {{$env.NAME}} for OS env.",
            )
            .small()
            .color(p.weak),
        );
        return;
    };

    ui.label(
        egui::RichText::new(layer_label(&info.layer))
            .small()
            .strong()
            .color(p.text),
    );
    if !info.overrides.is_empty() {
        let overridden = info
            .overrides
            .iter()
            .map(short_layer_name)
            .collect::<Vec<_>>()
            .join(", ");
        ui.label(
            egui::RichText::new(format!("Overrides {overridden}"))
                .small()
                .color(p.weak),
        );
    }
    let Some(value) = info.value.as_deref() else {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Value").small().color(p.weak));
            ui.label(
                egui::RichText::new("••••••  masked")
                    .monospace()
                    .small()
                    .color(p.weak),
            );
        });
        ui.label(
            egui::RichText::new(masked_caption(&info.layer, name))
                .small()
                .color(p.weak),
        );
        return;
    };

    let preview = value_preview(value);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Value").small().color(p.weak));
        if value.is_empty() {
            ui.label(
                egui::RichText::new("⟨empty⟩")
                    .monospace()
                    .small()
                    .color(p.weak),
            );
        } else {
            let label = egui::Label::new(
                egui::RichText::new(&preview)
                    .monospace()
                    .small()
                    .color(p.text),
            )
            .truncate();
            ui.add(label);
        }
    });
    if !info.expanded {
        ui.label(
            egui::RichText::new(
                "Showing raw value (contains an unresolved placeholder, response reference, or cycle).",
            )
            .small()
            .color(p.warning),
        );
    }
}

fn show_response_reference(
    ui: &mut egui::Ui,
    name: &str,
    reference: &ResponseRef,
    ctx: &VariableTooltip<'_>,
) {
    let p = Palette::of(ui.ctx());
    tooltip_frame(ui, "{{", name, "}}");
    let target = reference.target_file(ctx.current_file);
    let cached = ctx
        .cached_responses
        .iter()
        .any(|(path, id)| path == target && id == &reference.request_id);
    ui.label(
        egui::RichText::new("Response reference")
            .small()
            .strong()
            .color(p.text),
    );
    ui.label(
        egui::RichText::new(format!(
            "{}#{}",
            reqdeck_core::fs_safe::format_posix_path(target),
            reference.request_id
        ))
        .monospace()
        .small()
        .color(p.weak),
    );
    if cached {
        ui.label(
            egui::RichText::new("Cached in this session")
                .small()
                .color(p.success),
        );
    } else {
        ui.label(
            egui::RichText::new("Not cached yet · run this request first")
                .small()
                .color(p.warning),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqdeck_core::env::Values;
    use std::path::PathBuf;

    fn vars(file: Values, environment: Values, process: Values) -> Variables {
        Variables::from_layers_with_overlay(
            file,
            Values::new(),
            environment,
            Some(PathBuf::from("env/dev.env")),
            process,
        )
    }

    fn values(entries: &[(&str, &str)]) -> Values {
        entries
            .iter()
            .map(|(name, value)| ((*name).into(), (*value).into()))
            .collect()
    }

    #[test]
    fn inspection_reports_layer_and_expands_nested_variables() {
        let variables = vars(
            values(&[("base", "https://{{host}}")]),
            values(&[("host", "api.test")]),
            Values::new(),
        );
        let info = variables.inspect("base").unwrap();
        assert_eq!(info.value.as_deref(), Some("https://api.test"));
        assert_eq!(info.layer, VarLayer::File);
        assert!(info.expanded);
        assert!(!info.masked);
        assert_eq!(
            layer_label(&VarLayer::Environment(PathBuf::from("env/dev.env"))),
            "Environment · env/dev.env"
        );
    }

    #[test]
    fn secret_env_and_nested_secret_references_are_masked() {
        let variables = vars(
            values(&[
                ("base", "file"),
                ("auth", "Bearer {{env_secret}}"),
                ("proc_wrapped", "Key {{$env.PROC_KEY}}"),
            ]),
            values(&[("env_only", "env"), ("env_secret", "super-secret")]),
            values(&[("PROC_KEY", "process-secret"), ("USER", "ordinary-user")]),
        );
        assert!(env::is_masked_var(
            &VarLayer::Environment(PathBuf::from("env/dev.env")),
            "env_secret"
        ));
        assert!(!env::is_masked_var(
            &VarLayer::Environment(PathBuf::from("env/dev.env")),
            "env_only"
        ));
        assert!(!env::is_masked_var(&VarLayer::File, "env_secret"));

        let env_secret = variables.inspect("env_secret").unwrap();
        assert!(env_secret.masked);
        assert!(env_secret.value.is_none());

        let auth = variables.inspect("auth").unwrap();
        assert_eq!(auth.layer, VarLayer::File);
        assert!(auth.masked);
        assert!(auth.value.is_none());
        assert_eq!(
            masked_caption(&auth.layer, "auth"),
            "References a secret value and is masked in hover previews."
        );

        let proc_wrapped = variables.inspect("proc_wrapped").unwrap();
        assert!(proc_wrapped.masked);
        assert!(proc_wrapped.value.is_none());

        let proc_user = variables.inspect_process_env("USER").unwrap();
        assert_eq!(proc_user.value.as_deref(), Some("ordinary-user"));
        assert!(!proc_user.masked);

        let proc_key = variables.inspect_process_env("PROC_KEY").unwrap();
        assert!(proc_key.masked);
        assert!(proc_key.value.is_none());
    }

    #[test]
    fn preview_flattens_newlines_and_truncates_long_values() {
        assert_eq!(value_preview("a\nb\r\nc"), "a↵b ↵c");
        let long = "x".repeat(MAX_VALUE_CHARS + 10);
        let preview = value_preview(&long);
        assert!(preview.ends_with('…'));
        assert_eq!(preview.chars().count(), MAX_VALUE_CHARS + 1);
    }

    #[test]
    fn missing_and_response_backed_values_are_reported() {
        let variables = vars(
            values(&[
                ("nested", "{{missing}}"),
                ("response", "{{login.response.body.token}}"),
            ]),
            Values::new(),
            Values::new(),
        );
        assert!(variables.inspect("nope").is_none());
        let broken = variables.inspect("nested").unwrap();
        assert!(!broken.expanded);
        assert_eq!(broken.value.as_deref(), Some("{{missing}}"));
        let response = variables.inspect("response").unwrap();
        assert!(!response.expanded);
        assert_eq!(
            response.value.as_deref(),
            Some("{{login.response.body.token}}")
        );
    }

    #[test]
    fn byte_offset_at_pointer_resolves_utf8_rows_via_cached_row_starts() {
        let mut text = "### Café\nGET https://{{host}}/🚀\n".to_owned();
        let mut cache = HighlightCache::default();
        let ctx = egui::Context::default();
        let mut captured = None;
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 300.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let output = crate::editor::show_slice(
                        ui,
                        &mut text,
                        &mut cache,
                        crate::editor::SliceConfig {
                            syntax: crate::editor::SliceSyntax::Http,
                            id: egui::Id::unique("hover_test"),
                            known: None,
                            known_rev: None,
                            responses: None,
                            responses_rev: None,
                            desired_rows: 3,
                            hint_text: None,
                        },
                    );
                    captured = Some((Arc::clone(&output.galley), output.galley_pos));
                });
            },
        )
        .textures_delta
        .clear();

        let (galley, galley_pos) = captured.unwrap();
        // Row 1 is "GET https://{{host}}/🚀\n"; glyph 14 is 'h' inside "{{host}}".
        let row1 = &galley.rows[1];
        let glyph = &row1.glyphs[14];
        let pointer = egui::pos2(
            galley_pos.x + row1.pos.x + (glyph.logical_rect().left() + glyph.max_x()) * 0.5,
            galley_pos.y + row1.rect().center().y,
        );
        let offset = byte_offset_at_pointer(&galley, galley_pos, pointer, &cache).unwrap();
        assert_eq!(&text[offset..offset + 4], "host");
    }
}
