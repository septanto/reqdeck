//! Posterman's visual design system.
//!
//! Everything that defines how the app looks lives here: the dark and light
//! palettes (including syntax-highlighting colors), the egui [`Visuals`] they
//! produce, panel/modal frames, formatting helpers, and reusable styled widgets.

mod format;
mod frames;
mod palette;
mod toolbar_widgets;
mod widgets;

pub use format::*;
pub use frames::*;
pub use palette::*;
pub use toolbar_widgets::*;
pub use widgets::*;
