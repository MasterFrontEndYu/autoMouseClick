use cpui::{Color, Theme};

pub const DIVIDER: Color = Color::hex(0x232d40);
pub const ACCENT: Color = Color::hex(0x7c6cff);
pub const ACCENT_FOREGROUND: Color = Color::hex(0xffffff);
/// Frame around the main window: a deep indigo around the sides and bottom.
pub const WINDOW_FRAME: Color = Color::hex(0x5853c7);
/// Soft drop shadow so the compact window lifts off a busy desktop.
pub const WINDOW_SHADOW: Color = Color::hex(0x000000).alpha(0.58);

pub fn app_theme() -> Theme {
    let mut theme = Theme::dark()
        .with_accent(ACCENT)
        .with_font_size(14.0)
        .with_radius(8.0);

    theme.background = Color::hex(0x0d111a);
    theme.surface = Color::hex(0x101723);
    theme.muted = Color::hex(0x1a2231);
    theme.foreground = Color::hex(0xf2f4fb);
    theme.muted_foreground = Color::hex(0x8994aa);
    theme.border = Color::hex(0x273247);
    theme.border_strong = Color::hex(0x3b4a65);
    theme.accent_hover = Color::hex(0x9285ff);
    theme.accent_active = Color::hex(0x6758ef);
    theme.accent_foreground = ACCENT_FOREGROUND;
    // CPUI uses this only for focus rings. Keep the focused border colour change, but remove
    // the surrounding halo from every control.
    theme.ring = ACCENT.alpha(0.0);
    theme.selection = ACCENT.alpha(0.4);
    theme.font_size_sm = 13.0;
    // `with_radius(8.0)` already sets `radius_sm = 5.0` and `radius = 8.0`; only the larger
    // card radius differs from CPUI's derived value.
    theme.radius_lg = 12.0;
    // Every field (including CPUI's date picker, which has no `.small()` builder) uses
    // the compact control height.
    theme.control_height = 28.0;
    theme.control_height_sm = 28.0;
    theme.control_height_lg = 32.0;
    theme.shadow = Color::hex(0x000000).alpha(0.32);

    theme
}
