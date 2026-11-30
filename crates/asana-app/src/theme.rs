//! The application colour scheme.
//!
//! Catppuccin Macchiato, applied over the component library's dark theme so every
//! token the widgets read comes from the palette instead of the library default.
//! One function, called once after the component layer is initialised.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;

/// Catppuccin Macchiato, as the colours this shell uses.
///
/// Kept as plain hex integers so the mapping below reads like the palette table.
mod palette {
    pub const BASE: u32 = 0x24273a;
    pub const MANTLE: u32 = 0x1e2030;
    pub const CRUST: u32 = 0x181926;
    pub const TEXT: u32 = 0xcad3f5;
    pub const SUBTEXT1: u32 = 0xb8c0e0;
    pub const SUBTEXT0: u32 = 0xa5adcb;
    pub const OVERLAY1: u32 = 0x8087a2;
    pub const SURFACE2: u32 = 0x5b6078;
    pub const SURFACE1: u32 = 0x494d64;
    pub const SURFACE0: u32 = 0x363a4f;
    pub const BLUE: u32 = 0x8aadf4;
    pub const SAPPHIRE: u32 = 0x7dc4e4;
    pub const SKY: u32 = 0x91d7e3;
    pub const TEAL: u32 = 0x8bd5ca;
    pub const BLUE_GREEN: u32 = 0x86d5bd;
    pub const GREEN: u32 = 0xa6da95;
    pub const YELLOW: u32 = 0xeed49f;
    pub const YELLOW_ORANGE: u32 = 0xf2c48f;
    pub const YELLOW_GREEN: u32 = 0xc7d79b;
    pub const PEACH: u32 = 0xf5a97f;
    pub const MAROON: u32 = 0xee99a0;
    pub const RED: u32 = 0xed8796;
    pub const LAVENDER: u32 = 0xb7bdf8;
    pub const MAUVE: u32 = 0xc6a0f6;
    pub const MAGENTA: u32 = 0xe8a6e0;
    pub const HOT_PINK: u32 = 0xf5a3c7;
    pub const PINK: u32 = 0xf5bde6;
}

fn colour(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// Asana's annotation colour names, mapped onto the palette.
///
/// Custom-field enum options and status pills carry a colour name; this is the
/// one place that turns those names into pixels.
pub fn annotation(name: &str) -> Hsla {
    match name {
        "yellow" | "cream" => colour(palette::YELLOW),
        "yellow-orange" => colour(palette::YELLOW_ORANGE),
        "yellow-green" => colour(palette::YELLOW_GREEN),
        "orange" | "peach" => colour(palette::PEACH),
        "red" | "red-orange" | "crimson" => colour(palette::RED),
        "pink" | "salmon" => colour(palette::PINK),
        "hot-pink" => colour(palette::HOT_PINK),
        "magenta" => colour(palette::MAGENTA),
        "purple" | "violet" => colour(palette::MAUVE),
        "indigo" => colour(palette::LAVENDER),
        "blue" => colour(palette::BLUE),
        "blue-green" => colour(palette::BLUE_GREEN),
        "teal" => colour(palette::TEAL),
        "sky" | "turquoise" | "aqua" | "cyan" => colour(palette::SKY),
        "green" | "lime" => colour(palette::GREEN),
        "cool-gray" | "cool_gray" | "gray" | "grey" => colour(palette::SUBTEXT0),
        _ => colour(palette::OVERLAY1),
    }
}

/// A stable avatar colour for a person, and the foreground to match.
///
/// Hashing the name keeps the colour the same across runs and sessions, which is
/// what makes an avatar recognisable at a glance.
pub fn avatar(name: &str) -> (Hsla, Hsla) {
    const COLOURS: [u32; 8] = [
        palette::BLUE,
        palette::MAUVE,
        palette::GREEN,
        palette::PEACH,
        palette::SKY,
        palette::PINK,
        palette::TEAL,
        palette::YELLOW,
    ];
    let hash = name.bytes().fold(0u32, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(byte as u32)
    });
    let background = colour(COLOURS[(hash as usize) % COLOURS.len()]);
    (background, colour(palette::CRUST))
}

/// Switches to Catppuccin Macchiato.
///
/// The component layer's dark theme is applied first so every token it derives
/// internally exists, then the palette replaces the colours the shell reads.
pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.background = colour(palette::BASE);
        theme.foreground = colour(palette::TEXT);
        theme.border = colour(palette::SURFACE1);
        theme.muted = colour(palette::SURFACE0);
        theme.muted_foreground = colour(palette::SUBTEXT0);
        theme.secondary = colour(palette::SURFACE0);
        theme.secondary_hover = colour(palette::SURFACE1);
        theme.secondary_active = colour(palette::SURFACE2);
        theme.secondary_foreground = colour(palette::SUBTEXT1);
        theme.accent = colour(palette::SURFACE1);
        theme.accent_foreground = colour(palette::TEXT);
        theme.popover = colour(palette::MANTLE);
        theme.popover_foreground = colour(palette::TEXT);
        theme.primary = colour(palette::BLUE);
        theme.primary_hover = colour(palette::SAPPHIRE);
        theme.primary_active = colour(palette::LAVENDER);
        theme.primary_foreground = colour(palette::CRUST);
        theme.ring = colour(palette::BLUE);
        theme.selection = colour(palette::SURFACE2);
        theme.caret = colour(palette::BLUE);
        theme.link = colour(palette::BLUE);
        theme.link_hover = colour(palette::SAPPHIRE);
        theme.link_active = colour(palette::LAVENDER);
        theme.input = colour(palette::SURFACE0);

        theme.danger = colour(palette::RED);
        theme.danger_hover = colour(palette::MAROON);
        theme.danger_active = colour(palette::MAROON);
        theme.danger_foreground = colour(palette::CRUST);
        theme.warning = colour(palette::YELLOW);
        theme.warning_hover = colour(palette::PEACH);
        theme.warning_active = colour(palette::PEACH);
        theme.warning_foreground = colour(palette::CRUST);
        theme.success = colour(palette::GREEN);
        theme.success_hover = colour(palette::TEAL);
        theme.success_active = colour(palette::TEAL);
        theme.success_foreground = colour(palette::CRUST);
        theme.info = colour(palette::SKY);
        theme.info_hover = colour(palette::TEAL);
        theme.info_active = colour(palette::TEAL);
        theme.info_foreground = colour(palette::CRUST);

        theme.sidebar = colour(palette::MANTLE);
        theme.sidebar_foreground = colour(palette::TEXT);
        theme.sidebar_border = colour(palette::SURFACE0);
        theme.sidebar_accent = colour(palette::SURFACE0);
        theme.sidebar_accent_foreground = colour(palette::TEXT);
        theme.sidebar_primary = colour(palette::BLUE);
        theme.sidebar_primary_foreground = colour(palette::CRUST);
        theme.status_bar = colour(palette::CRUST);
        theme.status_bar_border = colour(palette::SURFACE0);
        theme.title_bar = colour(palette::MANTLE);
        theme.title_bar_border = colour(palette::SURFACE0);
        theme.window_border = colour(palette::SURFACE0);

        theme.scrollbar_thumb = colour(palette::SURFACE2);
        theme.scrollbar_thumb_hover = colour(palette::OVERLAY1);
        theme.skeleton = colour(palette::SURFACE1);

        // Theme has its own list settings field, so the colour group is explicit.
        theme.colors.list = colour(palette::BASE);
        theme.colors.list_hover = colour(palette::SURFACE0);
        theme.colors.list_active = colour(palette::SURFACE1);
        theme.colors.list_active_border = colour(palette::BLUE);
        theme.colors.list_head = colour(palette::MANTLE);
        theme.colors.list_even = colour(palette::BASE);
        theme.colors.list_highlight_foreground = colour(palette::TEXT);

        theme.table = colour(palette::BASE);
        theme.table_hover = colour(palette::SURFACE0);
        theme.table_active = colour(palette::SURFACE1);
        theme.table_even = colour(palette::BASE);
        theme.table_head = colour(palette::MANTLE);
        theme.table_row_border = colour(palette::SURFACE0);

        theme.button = colour(palette::SURFACE0);
        theme.button_hover = colour(palette::SURFACE1);
        theme.button_active = colour(palette::SURFACE2);
        theme.button_foreground = colour(palette::TEXT);
        theme.button_primary = colour(palette::BLUE);
        theme.button_primary_hover = colour(palette::SAPPHIRE);
        theme.button_primary_active = colour(palette::LAVENDER);
        theme.button_primary_foreground = colour(palette::CRUST);
        theme.button_secondary = colour(palette::SURFACE0);
        theme.button_secondary_hover = colour(palette::SURFACE1);
        theme.button_secondary_active = colour(palette::SURFACE2);
        theme.button_secondary_foreground = colour(palette::TEXT);
        theme.button_danger = colour(palette::RED);
        theme.button_danger_hover = colour(palette::MAROON);
        theme.button_danger_active = colour(palette::MAROON);
        theme.button_danger_foreground = colour(palette::CRUST);
        theme.button_success = colour(palette::GREEN);
        theme.button_success_hover = colour(palette::TEAL);
        theme.button_success_active = colour(palette::TEAL);
        theme.button_success_foreground = colour(palette::CRUST);
        theme.button_warning = colour(palette::YELLOW);
        theme.button_warning_hover = colour(palette::PEACH);
        theme.button_warning_active = colour(palette::PEACH);
        theme.button_warning_foreground = colour(palette::CRUST);
        theme.button_info = colour(palette::SKY);
        theme.button_info_hover = colour(palette::TEAL);
        theme.button_info_active = colour(palette::TEAL);
        theme.button_info_foreground = colour(palette::CRUST);

        theme.switch = colour(palette::SURFACE2);
        theme.switch_thumb = colour(palette::TEXT);
        theme.slider_bar = colour(palette::SURFACE2);
        theme.slider_thumb = colour(palette::TEXT);
        theme.progress_bar = colour(palette::BLUE);
        theme.tab = colour(palette::SURFACE0);
        theme.tab_active = colour(palette::BASE);
        theme.tab_foreground = colour(palette::SUBTEXT0);
        theme.tab_active_foreground = colour(palette::TEXT);
        theme.tab_bar = colour(palette::MANTLE);
        theme.tab_bar_segmented = colour(palette::SURFACE0);
        theme.group_box = colour(palette::MANTLE);
        theme.group_box_foreground = colour(palette::TEXT);
        theme.drag_border = colour(palette::BLUE);
        theme.drop_target = colour(palette::BLUE);
    });
}

#[cfg(test)]
mod tests {
    use super::annotation;

    /// Every colour the API emits for an enum option, plus the labels Asana uses
    /// when a field has no colour.
    const ANNOTATIONS: [&str; 20] = [
        "yellow",
        "yellow-orange",
        "orange",
        "red",
        "crimson",
        "pink",
        "hot-pink",
        "magenta",
        "purple",
        "violet",
        "indigo",
        "blue",
        "aqua",
        "teal",
        "green",
        "yellow-green",
        "blue-green",
        "cool-gray",
        "cream",
        "lime",
    ];

    #[test]
    fn every_annotation_has_its_own_colour() {
        let unknown = annotation("");
        for name in ANNOTATIONS {
            assert_ne!(annotation(name), unknown, "{name} fell back to grey");
        }
    }

    #[test]
    fn neighbouring_annotations_stay_distinct() {
        for (left, right) in [
            ("yellow", "yellow-orange"),
            ("yellow-orange", "orange"),
            ("yellow-green", "green"),
            ("pink", "hot-pink"),
            ("magenta", "purple"),
            ("indigo", "blue"),
            ("teal", "blue-green"),
        ] {
            assert_ne!(annotation(left), annotation(right), "{left} vs {right}");
        }
    }
}
