//! meowm-ui: the small toolkit meowm-shell (and meowm, for its own
//! labels and the lock screen) draws with.
//!
//! Drawing is on the CPU into shared-memory buffers: tiny-skia for shapes
//! and icons, cosmic-text and swash for text. Views are rebuilt from state
//! when it changes and laid out into a [`view::Scene`] of draw ops and
//! interactive regions; a bar or a panel redraws in well under a
//! millisecond.

pub mod icons;
pub mod image;
pub mod text;
pub mod time;
pub mod view;

pub use icons::Icon;
pub use image::Image;
pub use meowm_config::Color;
pub use text::{Text, TextStyle};
pub use view::{
    Access, AccessRole, Align, Button, Field, Fonts, Node, Op, Paragraph, Rect, Region, Scaled,
    Scene, Slider, Stack, Toggle, layout_bar, layout_panel, measure, paint, wrap,
};
