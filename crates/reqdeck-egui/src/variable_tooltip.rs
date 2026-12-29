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
const MASK: &str = "••••••";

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

/// Where a value comes from, phrased to follow "from".
fn layer_source(layer: &VarLayer) -> String {
    match layer {
        VarLayer::Script => "a script in this session".into(),
        VarLayer::File => "this file".into(),
        VarLayer::Environment(path) => path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    }
}

/// Compact one-line preview for a value (newlines become `↵`).
pub(crate) fn value_preview(value: &str) -> String {
    env::value_preview(value, MAX_VALUE_CHARS)
}

/// Render a variable value cell as `••••••  masked`, `⟨empty⟩`, or a truncated monospace preview.
pub(crate) fn show_value_preview(
    ui: &mut egui::Ui,
    value: Option<&str>,
    text_color: egui::Color32,
    hover_long: bool,
    p: &Palette,
) {
    match value {
        None => {
            ui.label(
                egui::RichText::new("••••••  masked")
                    .monospace()
                    .small()
                    .color(p.weak),
            );
        }
        Some("") => {
            ui.label(
                egui::RichText::new("⟨empty⟩")
                    .monospace()
                    .small()
                    .color(p.weak),
            );
        }
        Some(val) => {
            let preview = value_preview(val);
            let resp = ui.add(
                egui::Label::new(
                    egui::RichText::new(&preview)
                        .monospace()
                        .small()
                        .color(text_color),
                )
                .truncate(),
            );
            if hover_long && (preview != val || val.len() > 40) {
                resp.on_hover_text(&preview);
            }
        }
    }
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
    Some(row_byte_start + reqdeck_core::code_editor::char_index_to_byte(row_tail, glyph))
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
            tip_error(ui, "This placeholder is not closed", "Add }} to end it.");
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
                show_process_env(ui, env_name, variables);
            });
            return true;
        }
        Err(error) => {
            let _ = response.clone().on_hover_ui_at_pointer(|ui| {
                tip_error(
                    ui,
                    "This environment reference is not valid",
                    error.to_string(),
                );
            });
            return true;
        }
        Ok(None) => {}
    }

    match ResponseRef::parse(name) {
        Ok(Some(reference)) => {
            let _ = response.clone().on_hover_ui_at_pointer(|ui| {
                show_response_reference(ui, &reference, &ctx);
            });
            true
        }
        Err(error) => {
            let _ = response.clone().on_hover_ui_at_pointer(|ui| {
                tip_error(
                    ui,
                    "This response reference is not valid",
                    error.to_string(),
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

/// Main line of a tooltip: the value or problem itself.
fn tip_value(ui: &mut egui::Ui, text: impl Into<String>, color: egui::Color32) {
    ui.label(
        egui::RichText::new(text)
            .monospace()
            .size(12.0)
            .color(color),
    );
}

/// Muted explanation below [`tip_value`].
fn tip_note(ui: &mut egui::Ui, text: impl Into<String>, color: egui::Color32) {
    ui.label(egui::RichText::new(text).small().color(color));
}

fn tip_error(ui: &mut egui::Ui, title: impl Into<String>, note: impl Into<String>) {
    let p = Palette::of(ui.ctx());
    ui.label(egui::RichText::new(title).color(p.danger));
    let note = note.into();
    if !note.is_empty() {
        tip_note(ui, note, p.weak);
    }
}

fn show_process_env(ui: &mut egui::Ui, env_name: &str, variables: &Variables) {
    let p = Palette::of(ui.ctx());
    let Some(info) = variables.inspect_process_env(env_name) else {
        tip_error(
            ui,
            format!("{env_name} is not set"),
            "ReqDeck was started without this system environment variable.",
        );
        return;
    };
    match info.value.as_deref() {
        Some(value) => {
            show_plain_value(ui, value, &p);
            tip_note(ui, "from the system environment", p.weak);
        }
        None => {
            tip_value(ui, MASK, p.text);
            tip_note(ui, "Hidden secret from the system environment", p.weak);
        }
    }
}

fn show_plain_value(ui: &mut egui::Ui, value: &str, p: &Palette) {
    if value.is_empty() {
        tip_value(ui, "⟨empty⟩", p.weak);
    } else {
        tip_value(ui, value_preview(value), p.text);
    }
}

fn show_variable(ui: &mut egui::Ui, name: &str, variables: &Variables) {
    let p = Palette::of(ui.ctx());
    let Some(info) = variables.inspect(name) else {
        tip_error(
            ui,
            format!("{name} is not defined"),
            format!("Choose an environment, or add @{name} = … to this file."),
        );
        return;
    };
    let source = layer_source(&info.layer);
    match info.value.as_deref() {
        Some(value) => {
            show_plain_value(ui, value, &p);
            tip_note(ui, format!("from {source}"), p.weak);
        }
        None => {
            tip_value(ui, MASK, p.text);
            let note = if env::is_masked_var(&info.layer, name) {
                format!("Hidden secret from {source}")
            } else {
                format!("Hidden because it uses a secret, from {source}")
            };
            tip_note(ui, note, p.weak);
        }
    }
    if !info.overrides.is_empty() {
        let overridden = info
            .overrides
            .iter()
            .map(layer_source)
            .collect::<Vec<_>>()
            .join(", ");
        tip_note(ui, format!("Overrides {overridden}"), p.weak);
    }
    if info.value.is_some() && !info.expanded {
        tip_note(
            ui,
            "Contains a variable that is not resolved yet",
            p.warning,
        );
    }
}

fn show_response_reference(ui: &mut egui::Ui, reference: &ResponseRef, ctx: &VariableTooltip<'_>) {
    let p = Palette::of(ui.ctx());
    let target = reference.target_file(ctx.current_file);
    let cached = ctx
        .cached_responses
        .iter()
        .any(|(path, id)| path == target && id == &reference.request_id);
    let id = &reference.request_id;
    let file = reqdeck_core::fs_safe::format_posix_path(target);
    if cached {
        tip_value(ui, format!("@{id}"), p.text);
        tip_note(ui, format!("Uses the cached response, from {file}"), p.weak);
    } else {
        tip_value(ui, format!("@{id}"), p.text);
        tip_note(ui, "Not cached yet. Send this request first.", p.warning);
        tip_note(ui, format!("from {file}"), p.weak);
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
            layer_source(&VarLayer::Environment(PathBuf::from("env/dev.env"))),
            "dev.env"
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
