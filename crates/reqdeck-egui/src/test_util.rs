//! Shared test-only egui input helpers.

use eframe::egui;

pub(crate) fn key_input(key: egui::Key) -> egui::RawInput {
    key_input_with_modifiers(key, egui::Modifiers::NONE)
}

pub(crate) fn key_input_with_modifiers(
    key: egui::Key,
    modifiers: egui::Modifiers,
) -> egui::RawInput {
    egui::RawInput {
        events: vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }],
        ..Default::default()
    }
}
