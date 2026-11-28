//! Named layout constants (heights, widths, radii) from the design system. Views read sizes only
//! from here, never as a literal scattered in a view, so every size traces back to one place.
//!
//! The sizes of the standard components and the radius scale come from telaio; the rest are
//! Vano's own layout.
#![allow(dead_code)]

pub use telaio_ui::metrics::*;

/// Height of the title bar.
pub const TITLE_BAR_HEIGHT: f32 = 40.0;
/// Height of the status bar.
pub const STATUS_BAR_HEIGHT: f32 = 24.0;
/// Side length of the status bar's keyboard shortcuts button, a little under its height.
pub const STATUS_BAR_BUTTON: f32 = 20.0;
/// Height of the small title bar controls (target switcher, gear, Rescan).
pub const ENV_PILL_HEIGHT: f32 = 26.0;

/// Width of the Move to Trash confirmation.
pub const CONFIRM_WIDTH: f32 = 482.0;

/// Tallest the confirmation's list of items grows before it scrolls, about five rows.
pub const CONFIRM_LIST_MAX_HEIGHT: f32 = 270.0;

/// Padding around the screen content, and the gap between its cards.
pub const PAGE_PADDING: f32 = 16.0;
/// Width of the right column (Recommendations, Found so far).
pub const SIDE_PANEL_WIDTH: f32 = 342.0;
/// Height of a stat cell of the stats strip.
pub const STAT_HEIGHT: f32 = 90.0;
/// Height of a bar of the results' disk usage panel.
pub const USAGE_BAR_HEIGHT: f32 = 14.0;
/// Height of the usage bar of a disk card on the home screen.
pub const DRIVE_BAR_HEIGHT: f32 = 8.0;
/// Width of the label column of the disk usage panel, enough for "used" and "free", or "used"
/// and "in the Trash", in full.
pub const USAGE_LABEL_WIDTH: f32 = 240.0;
/// Width of the percentage column of the disk usage panel.
pub const USAGE_PERCENT_WIDTH: f32 = 60.0;
/// Share of the panel the three stats next to the disk usage bars take at least. A narrow window
/// gives them more, as wide as their texts, and takes it from the bars.
pub const USAGE_STATS_MIN_SHARE: f32 = 0.38;
/// Lowest the explorer and the recommendations get: under this, the results page scrolls.
pub const EXPLORER_MIN_HEIGHT: f32 = 360.0;
/// Width of the Delete button of the recommendations.
pub const RECS_DELETE_WIDTH: f32 = 180.0;
/// Least width of a card header's title, under which the control next to it drops to a new row.
pub const CARD_TITLE_MIN_WIDTH: f32 = 180.0;
/// Least height of a card header (title and subtitle).
pub const CARD_HEADER_HEIGHT: f32 = 68.0;
/// Height of the explorer's breadcrumb row.
pub const BREADCRUMB_HEIGHT: f32 = 38.0;
/// Height of a recommendation row.
pub const REC_ROW_HEIGHT: f32 = 56.0;
/// Height of a ranking row.
pub const RANK_ROW_HEIGHT: f32 = 42.0;
/// Outer diameter of the live view's ring.
pub const RING_SIZE: f32 = 250.0;
/// Thickness of the ring.
pub const RING_THICKNESS: f32 = 20.0;

/// Width of the home screen's column: two disk cards side by side.
pub const HOME_COLUMN_WIDTH: f32 = 780.0;
/// Side length of the home screen's logo square.
pub const HOME_LOGO_SIZE: f32 = 40.0;
/// Width under which the home folder and folder picker cards wrap to one per row.
pub const FOLDER_CARD_MIN_WIDTH: f32 = 280.0;
/// Height of the home screen's Scan button.
pub const SCAN_BUTTON_HEIGHT: f32 = 40.0;
/// Minimum width of the home screen's Scan button.
pub const SCAN_BUTTON_MIN_WIDTH: f32 = 220.0;
/// Height of a WSL distribution row.
pub const WSL_ROW_HEIGHT: f32 = 38.0;
/// Height of a recent scan row.
pub const RECENT_ROW_HEIGHT: f32 = 32.0;
