use super::ResponseView;
use crate::{
    icons,
    theme::{self, Palette},
};
use eframe::egui;
use posterman_core::script::{LogLevel, ScriptLocation};

impl ResponseView {
    /// Render the Scripts tab (hooks, tests, warnings, logs, and click-to-jump `file:line` errors).
    pub(super) fn show_scripts_card(
        &self,
        ui: &mut egui::Ui,
        p: &Palette,
    ) -> Option<ScriptLocation> {
        let mut jump_to = None;
        theme::response_card_frame(p).show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(self.scoped_id("response_scripts"))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    theme::response_content_frame().show(ui, |ui| {
                        let Some(report) = &self.state.script_report else {
                            theme::empty_state(
                                ui,
                                Some(icons::CODE),
                                "No script ran",
                                Some("Add a <file>.http.js sidecar to run before/after hooks."),
                                None,
                                p,
                            );
                            return;
                        };

                        // Script header + summary pills.
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if let Some(path) = &report.script_path {
                                let posix = posterman_core::fs_safe::format_posix_path(path);
                                ui.label(
                                    icons::rich(ui.ctx(), icons::CODE)
                                        .size(13.0)
                                        .color(p.accent),
                                );
                                ui.label(
                                    egui::RichText::new(posix)
                                        .monospace()
                                        .strong()
                                        .color(p.text),
                                );
                            }
                            if let Some(reason) = &report.aborted {
                                theme::pill(
                                    ui,
                                    format!("Aborted: {reason}"),
                                    p.warning,
                                    p.tint(p.warning, if p.dark { 40 } else { 28 }),
                                );
                            }
                            let passed = report.passed_count();
                            let failed = report.failed_test_count();
                            if passed > 0 {
                                theme::pill(
                                    ui,
                                    format!("{passed} passed"),
                                    p.success,
                                    p.tint(p.success, if p.dark { 40 } else { 26 }),
                                );
                            }
                            if failed > 0 {
                                theme::pill(
                                    ui,
                                    format!("{failed} failed"),
                                    p.danger,
                                    p.tint(p.danger, if p.dark { 44 } else { 30 }),
                                );
                            }
                            if !report.warnings.is_empty() {
                                let w = report.warnings.len();
                                let noun = if w == 1 { "warning" } else { "warnings" };
                                theme::pill(
                                    ui,
                                    format!("{w} {noun}"),
                                    p.warning,
                                    p.tint(p.warning, if p.dark { 40 } else { 28 }),
                                );
                            }
                        });

                        // Hooks timeline & errors.
                        if !report.hooks.is_empty() {
                            ui.add_space(6.0);
                            theme::hairline(ui, p);
                            ui.add_space(6.0);
                            ui.label(egui::RichText::new("HOOKS").small().strong().color(p.weak));
                            ui.add_space(4.0);
                            for hook in &report.hooks {
                                let ms = hook.elapsed.as_secs_f64() * 1000.0;
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if hook.error.is_some() {
                                        ui.label(
                                            icons::rich(ui.ctx(), icons::ALERT_CIRCLE)
                                                .size(12.5)
                                                .color(p.danger),
                                        );
                                    } else {
                                        ui.label(
                                            icons::rich(ui.ctx(), icons::CHECK)
                                                .size(12.5)
                                                .color(p.success),
                                        );
                                    }
                                    ui.label(
                                        egui::RichText::new(hook.phase.label())
                                            .monospace()
                                            .strong()
                                            .color(p.text),
                                    );
                                    ui.label(
                                        egui::RichText::new(format!("{ms:.1} ms"))
                                            .small()
                                            .color(p.weak),
                                    );
                                    if let Some(err) = &hook.error
                                        && let Some(loc) = &err.location
                                    {
                                        let loc_label = loc.to_string();
                                        if theme::clickable_pill(
                                            ui,
                                            &loc_label,
                                            p.accent,
                                            p.tint(p.accent, if p.dark { 40 } else { 26 }),
                                        )
                                        .on_hover_text(format!("Jump to {loc_label}"))
                                        .clicked()
                                        {
                                            jump_to = Some(loc.clone());
                                        }
                                    }
                                });
                                if let Some(err) = &hook.error {
                                    ui.indent(("hook_err", hook.phase.label()), |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(err.message.as_str())
                                                    .color(p.danger),
                                            )
                                            .selectable(true)
                                            .wrap(),
                                        );
                                    });
                                }
                            }
                        }

                        // Named tests.
                        if !report.tests.is_empty() {
                            ui.add_space(8.0);
                            theme::hairline(ui, p);
                            ui.add_space(6.0);
                            ui.label(egui::RichText::new("TESTS").small().strong().color(p.weak));
                            ui.add_space(4.0);
                            for (idx, test) in report.tests.iter().enumerate() {
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if test.passed {
                                        theme::pill(
                                            ui,
                                            "PASS",
                                            p.success,
                                            p.tint(p.success, if p.dark { 40 } else { 26 }),
                                        );
                                    } else {
                                        theme::pill(
                                            ui,
                                            "FAIL",
                                            p.danger,
                                            p.tint(p.danger, if p.dark { 44 } else { 30 }),
                                        );
                                    }
                                    ui.label(egui::RichText::new(&test.name).color(p.text));
                                    if !test.passed
                                        && let Some(loc) = &test.location
                                    {
                                        let loc_label = loc.to_string();
                                        if theme::clickable_pill(
                                            ui,
                                            &loc_label,
                                            p.accent,
                                            p.tint(p.accent, if p.dark { 40 } else { 26 }),
                                        )
                                        .on_hover_text(format!("Jump to {loc_label}"))
                                        .clicked()
                                        {
                                            jump_to = Some(loc.clone());
                                        }
                                    }
                                });
                                if !test.passed
                                    && let Some(err) = &test.error
                                {
                                    ui.indent(("test_err", idx), |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(err.as_str())
                                                    .small()
                                                    .color(p.danger),
                                            )
                                            .selectable(true)
                                            .wrap(),
                                        );
                                    });
                                }
                            }
                        }

                        // Warnings.
                        if !report.warnings.is_empty() {
                            ui.add_space(8.0);
                            theme::hairline(ui, p);
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new("WARNINGS")
                                    .small()
                                    .strong()
                                    .color(p.weak),
                            );
                            ui.add_space(4.0);
                            for warning in &report.warnings {
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    ui.label(
                                        icons::rich(ui.ctx(), icons::ALERT_CIRCLE)
                                            .size(12.0)
                                            .color(p.warning),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(warning.as_str())
                                                .small()
                                                .color(p.warning),
                                        )
                                        .selectable(true)
                                        .wrap(),
                                    );
                                });
                            }
                        }

                        // Logs.
                        if !report.logs.is_empty() {
                            ui.add_space(8.0);
                            theme::hairline(ui, p);
                            ui.add_space(6.0);
                            ui.label(egui::RichText::new("LOGS").small().strong().color(p.weak));
                            ui.add_space(4.0);
                            for entry in &report.logs {
                                let (prefix, color) = match entry.level {
                                    LogLevel::Log => ("", p.text),
                                    LogLevel::Warn => ("[warn] ", p.warning),
                                    LogLevel::Error => ("[error] ", p.danger),
                                };
                                let line = if prefix.is_empty() {
                                    entry.message.clone()
                                } else {
                                    format!("{prefix}{}", entry.message)
                                };
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(line).monospace().small().color(color),
                                    )
                                    .selectable(true)
                                    .wrap(),
                                );
                            }
                            if report.logs_truncated {
                                ui.label(
                                    egui::RichText::new("… logs truncated at 256 lines / 64 KiB")
                                        .small()
                                        .italics()
                                        .color(p.weak),
                                );
                            }
                        }
                    });
                });
        });
        jump_to
    }
}
