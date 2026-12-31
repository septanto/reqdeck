//! ReqDeck's visual design system.
//!
//! Everything that defines how the app looks lives here: the dark and light
//! palettes (including syntax-highlighting colors), the egui [`Visuals`] they
//! produce, panel/modal frames, formatting helpers, and reusable styled widgets.

mod badges;
mod buttons;
mod composites;
mod format;
mod frames;
mod palette;
mod tabs;
mod toolbar_widgets;

pub use badges::*;
pub use buttons::*;
pub use composites::*;
pub use format::*;
pub use frames::*;
pub use palette::*;
pub use tabs::*;
pub use toolbar_widgets::*;
