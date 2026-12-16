//! meowm-ui: the small toolkit meowm-shell draws with.
//!
//! Drawing is on the CPU into shared-memory buffers: tiny-skia for shapes,
//! cosmic-text and swash for text. Views are rebuilt from state when it
//! changes and laid out into a [`view::Scene`]; with a handful of widgets
//! on a bar, redrawing it whole costs well under a millisecond.

pub mod text;
pub mod view;

pub use meowm_config::Color;
pub use text::{Text, TextStyle};
pub use view::{Button, Fonts, Node, Op, Rect, Region, Scaled, Scene, layout_bar, paint};
