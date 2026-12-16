//! `[gestures]`: touchpad gestures meowm handles itself. Swipes, pinches
//! and holds that nothing here or in `[binds]` claims go to the app under
//! the pointer (pinch-to-zoom, swipe back in browsers).

use serde::{Deserialize, Deserializer};

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Gestures {
    pub workspace_swipe: WorkspaceSwipe,
}

/// Switching workspaces by swiping: the workspaces follow the fingers, and
/// letting go settles on the nearest one (a quick flick goes to the next).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkspaceSwipe {
    pub enable: bool,
    #[serde(deserialize_with = "fingers")]
    pub fingers: u8,
    /// The way the fingers move. Unset: along `[layout]
    /// workspace_direction`, so the workspaces move with the fingers.
    pub direction: Option<SwipeAxis>,
    /// Content follows the fingers (like scrolling a page). Off: swiping
    /// left goes to the workspace on the left.
    pub natural: bool,
    /// How far the workspaces move per finger distance.
    #[serde(deserialize_with = "sensitivity")]
    pub sensitivity: f64,
}

impl Default for WorkspaceSwipe {
    fn default() -> Self {
        Self {
            enable: true,
            fingers: 3,
            direction: None,
            natural: true,
            sensitivity: 1.0,
        }
    }
}

/// Side by side or one above the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SwipeAxis {
    Horizontal,
    Vertical,
}

fn fingers<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    crate::ranged(d, 3, 5, "fingers")
}

fn sensitivity<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    crate::ranged(d, 0.1, 10.0, "sensitivity")
}
