use eframe::egui;
use posterman_core::{
    http::HttpResponse,
    response::{ResponseState, ResponseTab},
};
use std::ops::{Deref, DerefMut};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SplitDirection {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Default)]
pub struct ResponseView {
    state: ResponseState,
    json_job: Option<(egui::FontId, bool, egui::text::LayoutJob)>,
}

impl Deref for ResponseView {
    type Target = ResponseState;

    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

impl DerefMut for ResponseView {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.state
    }
}

impl ResponseView {
    pub fn begin(&mut self, origin: String) {
        self.state.begin(origin);
        self.json_job = None;
    }

    pub fn finish(&mut self, result: anyhow::Result<HttpResponse>) {
        self.state.finish(result);
        if self.state.response.is_none() {
            self.json_job = None;
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, split: &mut SplitDirection) {
        let p = crate::theme::Palette::of(ui.ctx());
        ui.horizontal(|ui| {
            crate::theme::section(ui, "Response");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let previous = *split;
                let vertical = ui
                    .selectable_value(
                        split,
                        SplitDirection::Vertical,
                        egui::RichText::new("Vertical").small(),
                    )
                    .on_hover_text("Vertical split · request on left, response on right");
                let horizontal = ui
                    .selectable_value(
                        split,
                        SplitDirection::Horizontal,
                        egui::RichText::new("Horizontal").small(),
                    )
                    .on_hover_text("Horizontal split · request on top, response on bottom");
                if (vertical.clicked() || horizontal.clicked()) && *split != previous {
                    ui.ctx().request_repaint();
                }
                ui.label(egui::RichText::new("Split:").small().color(p.weak));

                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if self.state.pending {
                        ui.spinner();
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new("Sending… (30 s timeout)").color(p.weak),
                            )
                            .truncate(),
                        );
                    } else if let Some(response) = &self.state.response {
                        let color = crate::theme::status_color(response.status, &p);
                        crate::theme::pill(
                            ui,
                            format!("{} {}", response.status, response.reason),
                            color,
                            p.tint(color, if p.dark { 44 } else { 30 }),
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!(
                                    "{:.0} ms · {} bytes",
                                    response.elapsed.as_secs_f64() * 1000.0,
                                    response.body.len()
                                ))
                                .small()
                                .color(p.weak),
                            )
                            .truncate(),
                        );
                        if let Some(request_id) = &self.state.cached_as {
                            crate::theme::pill(
                                ui,
                                format!("Cached as @{request_id}"),
                                p.accent,
                                p.tint(p.accent, if p.dark { 40 } else { 26 }),
                            );
                        }
                    }
                });
            });
        });
        if !self.state.origin.is_empty() {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(self.state.origin.as_str())
                        .small()
                        .color(p.weak),
                )
                .truncate(),
            )
            .on_hover_text(&self.state.origin);
        }
        if let Some(error) = &self.state.error {
            ui.add_space(2.0);
            crate::theme::response_card_frame(&p).show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("response_error")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        crate::theme::response_content_frame().show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(error.as_str()).color(p.danger),
                                )
                                .selectable(true)
                                .wrap(),
                            );
                        });
                    });
            });
            return;
        }
        let Some(response) = &self.state.response else {
            ui.add_space(2.0);
            crate::theme::response_card_frame(&p).show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("response_empty")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        crate::theme::response_content_frame().show(ui, |ui| {
                            if !self.state.pending {
                                ui.label(
                                    egui::RichText::new(
                                        "Place the cursor in a request and press Ctrl+Enter, or click Send.",
                                    )
                                    .color(p.weak),
                                );
                            }
                        });
                    });
            });
            return;
        };
        let has_pretty = response.pretty_json.is_some();
        let copy_text = {
            let mut copy = None;
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.state.tab, ResponseTab::Body, "Body");
                ui.selectable_value(&mut self.state.tab, ResponseTab::Headers, "Headers");
                if self.state.tab == ResponseTab::Body && has_pretty {
                    ui.checkbox(&mut self.state.raw, "Raw")
                        .on_hover_text("Show the exact received text instead of pretty JSON");
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Copy").clicked() {
                        copy = self.state.copy_text();
                    }
                });
            });
            copy
        };
        if let Some(text) = copy_text {
            ui.ctx().copy_text(text);
        }
        let Some(response) = &self.state.response else {
            return;
        };
        crate::theme::response_card_frame(&p).show(ui, |ui| {
            egui::ScrollArea::both()
                .id_salt("response_content")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    crate::theme::response_content_frame().show(ui, |ui| match self.state.tab {
                        ResponseTab::Body => {
                            if self.state.binary {
                                ui.label(
                                    egui::RichText::new(
                                        "Binary/non-UTF-8 body · hex preview (first 4096 bytes)",
                                    )
                                    .small()
                                    .color(p.weak),
                                );
                            }
                            if let Some(pretty) =
                                response.pretty_json.as_ref().filter(|_| !self.state.raw)
                            {
                                let font = egui::TextStyle::Monospace.resolve(ui.style());
                                let dark = ui.visuals().dark_mode;
                                if self.json_job.as_ref().is_none_or(
                                    |(cached_font, cached_dark, job)| {
                                        cached_font != &font
                                            || *cached_dark != dark
                                            || job.text != *pretty
                                    },
                                ) {
                                    self.json_job = Some((
                                        font.clone(),
                                        dark,
                                        crate::highlight::json_layout(pretty, font, dark),
                                    ));
                                }
                                ui.add(
                                    egui::Label::new(self.json_job.as_ref().unwrap().2.clone())
                                        .selectable(true)
                                        .extend(),
                                );
                            } else if self.state.body_text.is_empty() {
                                ui.label(egui::RichText::new("Empty body").color(p.weak));
                            } else {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(self.state.body_text.as_str())
                                            .monospace(),
                                    )
                                    .selectable(true)
                                    .extend(),
                                );
                            }
                        }
                        ResponseTab::Headers => {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(format!("URL: {}", response.url))
                                        .monospace(),
                                )
                                .selectable(true)
                                .extend(),
                            );
                            for (name, value) in &response.headers {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(format!("{name}: {value}")).monospace(),
                                    )
                                    .selectable(true)
                                    .extend(),
                                );
                            }
                        }
                    });
                });
        });
    }
}
