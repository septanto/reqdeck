//! Hover inspection for `{{variable}}` placeholders in the Raw editor and Cards view.
//!
//! The tooltip resolves a placeholder through the same layered [`env::Variables`] snapshot
//! used by syntax highlighting and request execution, names the winning layer, and masks
//! values that must not be shown (`.env.local` secrets and secret-named process/script vars).

use crate::{editor::HighlightCache, theme::Palette};
use eframe::egui;
use posterman_core::{
    env::{self, ResolvedVar, VarLayer, Variables},
    highlight::TokenKind,
    response_ref::{self, ResponseRef},
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

const MAX_VALUE_CHARS: usize = 320;

/// Everything needed to explain a placeholder under the pointer.
pub struct VariableTooltip<'a> {
    pub variables: &'a Variables,
    pub current_file: &'a Path,
    pub cached_responses: &'a BTreeSet<(PathBuf, String)>,
}

/// Pure, testable result of resolving one placeholder for display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Inspection {
    pub value: String,
    pub layer: VarLayer,
    /// `false` when the stored value could not be fully expanded (for example it contains
    /// a response reference, which has no response context in this preview).
    pub expanded: bool,
}

/// Resolve `name` for a hover preview. Uses [`Variables::interpolate`] so nested `{{...}}`
/// placeholders are expanded; response references inside a value are left unexpanded and
/// reported through [`Inspection::expanded`].
pub(crate) fn inspect(variables: &Variables, name: &str) -> Option<Inspection> {
    let ResolvedVar { value, layer } = variables.get(name)?;
    let expanded = variables.interpolate(&format!("{{{{{name}}}}}")).ok();
    Some(Inspection {
        value: expanded.clone().unwrap_or_else(|| value.clone()),
        layer: layer.clone(),
        expanded: expanded.is_some(),
    })
}

/// Human-readable layer description used in the tooltip heading.
pub(crate) fn layer_label(layer: &VarLayer) -> String {
    match layer {
        VarLayer::File => "File variable · @var in this .http file".into(),
        VarLayer::Script => "Script variable · session overlay".into(),
        VarLayer::Environment(path) => format!(
            "Environment · {}",
            response_ref::display_posix_path(path.as_path())
        ),
        VarLayer::Local => "Local secrets · .env.local".into(),
        VarLayer::Process => "Process environment".into(),
    }
}

/// Whether the value must be hidden in the preview.
pub(crate) fn is_masked(layer: &VarLayer, name: &str) -> bool {
    layer.is_secret()
        || (matches!(layer, VarLayer::Process | VarLayer::Script) && env::is_secret_name(name))
}

/// Compact one-line preview for a value (newlines become `⏎`).
pub(crate) fn value_preview(value: &str) -> String {
    let flattened: String = value
        .chars()
        .map(|ch| match ch {
            '\n' => '⏎',
            '\r' => ' ',
            ch if ch.is_control() => '�',
            ch => ch,
        })
        .collect();
    let mut chars = flattened.chars();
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
fn byte_offset_at_pointer(
    galley: &egui::Galley,
    galley_pos: egui::Pos2,
    pointer: egui::Pos2,
    text: &str,
) -> Option<usize> {
    let rel = pointer - galley_pos;
    let mut char_start = 0usize;
    for row in &galley.rows {
        let rect = row.rect();
        if rel.y < rect.top() || rel.y > rect.bottom() {
            char_start += row.char_count_including_newline().0;
            continue;
        }
        let x = rel.x - row.pos.x;
        let glyph = row.glyphs.iter().position(|glyph| {
            let rect = glyph.logical_rect();
            x >= rect.left() && x < glyph.max_x()
        })?;
        return byte_offset_for_char(text, char_start + glyph);
    }
    None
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
    if output.galley.job.text != text || cache.cached_text() != Some(text) {
        return;
    }
    let Some(pointer) = ui.ctx().pointer_hover_pos() else {
        return;
    };
    let Some(byte_offset) =
        byte_offset_at_pointer(&output.galley, output.galley_pos, pointer, text)
    else {
        return;
    };
    let Some(span) = cache.span_at_byte(byte_offset) else {
        return;
    };
    if !matches!(span.kind, TokenKind::Variable | TokenKind::MissingVariable) {
        return;
    }
    let Some(raw) = text.get(span.range.clone()) else {
        return;
    };
    let Some(inner) = raw.strip_prefix("{{") else {
        return;
    };
    let Some((name, _)) = inner.split_once("}}") else {
        // Anchor tooltips to the pointer (not the TextEdit rect, which can be huge).
        let _ = output
            .response
            .response
            .clone()
            .on_hover_ui_at_pointer(|ui| {
                tooltip_frame(ui, "{{", "", "}}");
                ui.label(
                    egui::RichText::new("Unclosed variable placeholder")
                        .small()
                        .color(Palette::of(ui.ctx()).danger),
                );
            });
        return;
    };
    let name = name.trim();
    if name.is_empty() {
        return;
    }

    match ResponseRef::parse(name) {
        Ok(Some(reference)) => {
            let _ = output
                .response
                .response
                .clone()
                .on_hover_ui_at_pointer(|ui| {
                    show_response_reference(ui, name, &reference, &ctx);
                });
        }
        Err(error) => {
            let _ = output
                .response
                .response
                .clone()
                .on_hover_ui_at_pointer(|ui| {
                    tooltip_frame(ui, "{{", name, "}}");
                    ui.label(
                        egui::RichText::new(format!("Invalid response reference: {error}"))
                            .small()
                            .color(Palette::of(ui.ctx()).danger),
                    );
                });
        }
        Ok(None) => {
            let _ = output
                .response
                .response
                .clone()
                .on_hover_ui_at_pointer(|ui| {
                    show_variable(ui, name, &ctx);
                });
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

fn show_variable(ui: &mut egui::Ui, name: &str, ctx: &VariableTooltip<'_>) {
    let p = Palette::of(ui.ctx());
    tooltip_frame(ui, "{{", name, "}}");
    let Some(info) = inspect(ctx.variables, name) else {
        ui.label(
            egui::RichText::new("Undefined variable")
                .small()
                .strong()
                .color(p.danger),
        );
        ui.label(
            egui::RichText::new(
                "Checked file @vars, the selected env/*.env, .env.local, process env, and script session vars.",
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
    if is_masked(&info.layer, name) {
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
            egui::RichText::new("Secret values from .env.local are never shown in hover previews.")
                .small()
                .color(p.weak),
        );
        return;
    }

    let preview = value_preview(&info.value);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Value").small().color(p.weak));
        if info.value.is_empty() {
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
            let response = ui.add(label);
            if preview != info.value {
                response.on_hover_text(info.value.clone());
            }
        }
    });
    if !info.expanded {
        ui.label(
            egui::RichText::new(
                "Value contains a response reference; run the request to expand it.",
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
        .contains(&(target.to_path_buf(), reference.request_id.clone()));
    ui.label(
        egui::RichText::new("Response reference")
            .small()
            .strong()
            .color(p.text),
    );
    ui.label(
        egui::RichText::new(format!(
            "{}#{}",
            response_ref::display_posix_path(target),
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
    use posterman_core::env::Values;
    use std::path::PathBuf;

    fn vars(file: Values, environment: Values, local: Values, process: Values) -> Variables {
        Variables::from_layers_with_overlay(
            file,
            Values::new(),
            environment,
            Some(PathBuf::from("env/dev.env")),
            local,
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
            Values::new(),
        );
        let info = inspect(&variables, "base").unwrap();
        assert_eq!(info.value, "https://api.test");
        assert_eq!(info.layer, VarLayer::File);
        assert!(info.expanded);
        assert_eq!(
            layer_label(&VarLayer::Environment(PathBuf::from("env/dev.env"))),
            "Environment · env/dev.env"
        );
    }

    #[test]
    fn local_values_are_masked_and_secret_process_or_script_names_are_masked() {
        let variables = vars(
            values(&[("base", "file")]),
            values(&[("env_only", "env")]),
            values(&[("local_secret", "super-secret")]),
            values(&[("PROC_KEY", "process-secret"), ("USER", "ordinary-user")]),
        );
        assert!(is_masked(&VarLayer::Local, "local_secret"));
        assert!(is_masked(&VarLayer::Process, "PROC_KEY"));
        assert!(!is_masked(&VarLayer::Process, "USER"));
        assert!(!is_masked(&VarLayer::File, "local_secret"));
        assert_eq!(
            inspect(&variables, "local_secret").unwrap().value,
            "super-secret"
        );
    }

    #[test]
    fn preview_flattens_newlines_and_truncates_long_values() {
        assert_eq!(value_preview("a\nb\r\nc"), "a⏎b ⏎c");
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
            Values::new(),
        );
        assert!(inspect(&variables, "nope").is_none());
        let broken = inspect(&variables, "nested").unwrap();
        assert!(!broken.expanded);
        assert_eq!(broken.value, "{{missing}}");
        let response = inspect(&variables, "response").unwrap();
        assert!(!response.expanded);
        assert_eq!(response.value, "{{login.response.body.token}}");
    }
}
