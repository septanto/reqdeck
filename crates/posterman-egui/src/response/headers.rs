use super::ResponseView;
use crate::{
    highlight, icons,
    theme::{self, Palette},
};
use eframe::egui::{self, CornerRadius, Sense, Stroke, Vec2};
use posterman_core::json_tree::contains_ascii_case_insensitive;

impl ResponseView {
    pub(super) fn show_headers_card(&mut self, ui: &mut egui::Ui, p: &Palette, now: f64) {
        let key_color = highlight::json_colors(p.dark).key;
        let mut copy_text: Option<String> = None;
        let mut clear_filter_clicked = false;
        let scroll_id = self.scoped_id("response_headers");
        let row_salt = self.scoped_id("resp_hdr_row");

        if let Some(response) = &self.state.response {
            let url = response.url.as_str();
            let headers = response.headers.as_slice();
            let query = self.headers_filter_query.trim();
            let filtered: Vec<&(String, String)> = if query.is_empty() {
                headers.iter().collect()
            } else {
                headers
                    .iter()
                    .filter(|(name, value)| {
                        contains_ascii_case_insensitive(name, query)
                            || contains_ascii_case_insensitive(value, query)
                    })
                    .collect()
            };

            theme::response_card_frame(p).show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(scroll_id)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        theme::response_content_frame().show(ui, |ui| {
                            // URL bar preserving exact `URL: <url>` selectable label.
                            ui.horizontal(|ui| {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if theme::icon_button(
                                            ui,
                                            icons::COPY,
                                            "Copy URL",
                                            false,
                                            true,
                                            p,
                                        )
                                        .on_hover_text("Copy response URL")
                                        .clicked()
                                        {
                                            copy_text = Some(url.to_owned());
                                        }
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(format!("URL: {url}"))
                                                            .monospace()
                                                            .small()
                                                            .color(p.weak),
                                                    )
                                                    .selectable(true)
                                                    .truncate(),
                                                )
                                                .on_hover_text(url);
                                            },
                                        );
                                    },
                                );
                            });

                            ui.add_space(6.0);

                            if headers.is_empty() {
                                ui.vertical_centered(|ui| {
                                    ui.add_space(16.0);
                                    ui.label(
                                        egui::RichText::new("No response headers")
                                            .small()
                                            .color(p.weak),
                                    );
                                });
                                return;
                            }

                            if filtered.is_empty() {
                                if theme::empty_state(
                                    ui,
                                    Some(icons::SEARCH),
                                    "No matching headers",
                                    None,
                                    Some("Clear filter"),
                                    p,
                                ) {
                                    clear_filter_clicked = true;
                                }
                                return;
                            }

                            let total_w = ui.available_width().max(180.0);
                            let inner_w = (total_w - 2.0 - 16.0).max(150.0);
                            let item_gap = ui.spacing().item_spacing.x;
                            let sep_w = 1.0;
                            let action_w = 22.0;
                            let fixed_w = sep_w + action_w + item_gap * 3.0;
                            let name_w = (inner_w * 0.34)
                                .clamp(90.0, 240.0)
                                .min((inner_w - fixed_w - 50.0).max(50.0));
                            let val_w = (inner_w - fixed_w - name_w).max(50.0);

                            theme::card_table_frame(p).show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;

                                theme::kv_table_header(
                                    ui, "HEADER", "VALUE", inner_w, name_w, val_w, sep_w, action_w,
                                    p,
                                );

                                for (row_idx, (name, value)) in filtered.into_iter().enumerate() {
                                    theme::hairline(ui, p);
                                    let row_bg_idx = ui.painter().add(egui::Shape::Noop);
                                    let row_h = ui.spacing().interact_size.y;
                                    let mut sep_x = 0.0_f32;
                                    let row_scope = ui.scope_builder(
                                        egui::UiBuilder::new()
                                            .id_salt((row_salt, row_idx))
                                            .sense(Sense::hover()),
                                        |ui| {
                                            theme::table_row_frame().show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    ui.allocate_ui_with_layout(
                                                        Vec2::new(name_w, row_h),
                                                        egui::Layout::left_to_right(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.set_width(name_w);
                                                            ui.add(
                                                                egui::Label::new(
                                                                    egui::RichText::new(name)
                                                                        .monospace()
                                                                        .color(key_color),
                                                                )
                                                                .selectable(true)
                                                                .truncate(),
                                                            )
                                                            .on_hover_text(name);
                                                        },
                                                    );

                                                    let (sep_rect, _) = ui.allocate_exact_size(
                                                        Vec2::new(sep_w, row_h),
                                                        Sense::hover(),
                                                    );
                                                    sep_x = sep_rect.center().x;

                                                    ui.allocate_ui_with_layout(
                                                        Vec2::new(val_w, row_h),
                                                        egui::Layout::left_to_right(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.set_width(val_w);
                                                            ui.add(
                                                                egui::Label::new(
                                                                    egui::RichText::new(value)
                                                                        .monospace()
                                                                        .color(p.text),
                                                                )
                                                                .selectable(true)
                                                                .wrap(),
                                                            );
                                                        },
                                                    );

                                                    if theme::icon_button(
                                                        ui,
                                                        icons::COPY,
                                                        &format!("Copy {name}"),
                                                        false,
                                                        true,
                                                        p,
                                                    )
                                                    .on_hover_text(format!("Copy {name} value"))
                                                    .clicked()
                                                    {
                                                        copy_text = Some(value.clone());
                                                    }
                                                });
                                            });
                                        },
                                    );

                                    let row_rect = row_scope.response.rect;
                                    ui.painter().vline(
                                        sep_x,
                                        row_rect.y_range(),
                                        Stroke::new(1.0, p.border),
                                    );

                                    if row_scope.response.hovered() {
                                        ui.painter().set(
                                            row_bg_idx,
                                            egui::Shape::rect_filled(
                                                row_rect,
                                                CornerRadius::ZERO,
                                                p.tint(p.text, if p.dark { 10 } else { 7 }),
                                            ),
                                        );
                                    }
                                }
                            });
                        });
                    });
            });
        }

        if clear_filter_clicked {
            self.headers_filter_query.clear();
            self.focus_filter = true;
        }
        if let Some(text) = copy_text {
            self.copy_to_clipboard(ui.ctx(), text, now);
        }
    }
}
