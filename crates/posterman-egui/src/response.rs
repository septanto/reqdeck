use eframe::egui;
use posterman_core::{
    http::HttpResponse,
    response::{ResponseState, ResponseTab},
};
use std::ops::{Deref, DerefMut};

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

    pub fn show(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Response");
            if self.state.pending {
                ui.spinner();
                ui.label("Sending… (30 s timeout)");
            } else if let Some(response) = &self.state.response {
                ui.strong(format!("{} {}", response.status, response.reason));
                ui.label(format!(
                    "· {:.0} ms · {} bytes",
                    response.elapsed.as_secs_f64() * 1000.0,
                    response.body.len()
                ));
            }
        });
        if !self.state.origin.is_empty() {
            ui.add(egui::Label::new(&self.state.origin).truncate())
                .on_hover_text(&self.state.origin);
        }
        if let Some(error) = &self.state.error {
            egui::ScrollArea::vertical()
                .id_salt("response_error")
                .show(ui, |ui| {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                });
            return;
        }
        let Some(response) = &self.state.response else {
            if !self.state.pending {
                ui.weak("Place the cursor in a request and press Ctrl+Enter, or click Send.");
            }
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
                if ui.small_button("Copy").clicked() {
                    copy = self.state.copy_text();
                }
            });
            copy
        };
        if let Some(text) = copy_text {
            ui.ctx().copy_text(text);
        }
        ui.separator();
        let Some(response) = &self.state.response else {
            return;
        };
        egui::ScrollArea::both()
            .id_salt("response_content")
            .auto_shrink([false, false])
            .show(ui, |ui| match self.state.tab {
                ResponseTab::Body => {
                    if self.state.binary {
                        ui.weak("Binary/non-UTF-8 body · hex preview (first 4096 bytes)");
                    }
                    if let Some(pretty) = response.pretty_json.as_ref().filter(|_| !self.state.raw)
                    {
                        let font = egui::TextStyle::Monospace.resolve(ui.style());
                        let dark = ui.visuals().dark_mode;
                        if self
                            .json_job
                            .as_ref()
                            .is_none_or(|(cached_font, cached_dark, job)| {
                                cached_font != &font || *cached_dark != dark || job.text != *pretty
                            })
                        {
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
                        ui.weak("Empty body");
                    } else {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&self.state.body_text).monospace(),
                            )
                            .selectable(true)
                            .extend(),
                        );
                    }
                }
                ResponseTab::Headers => {
                    ui.label(format!("URL: {}", response.url));
                    for (name, value) in &response.headers {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!("{name}: {value}")).monospace(),
                            )
                            .selectable(true),
                        );
                    }
                }
            });
    }
}
