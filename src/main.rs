mod calendar_popup;
mod config;
mod config_panel;
mod i18n;
mod theme;
mod title_bar;

use cpui::{App, Options, Style, TextScale, Ui, t};

use crate::config::ClickConfig;
use crate::config_panel::ConfigPanel;

/// The content area: the smallest size that fits the shared control grid and the widest label
/// in either language. It stays fixed when the interface language changes.
const CONTENT_WIDTH: f32 = 388.0;
const CONTENT_HEIGHT: f32 = 238.0;

/// A subtly rounded, coloured frame around the content. Its top edge is thicker and uses the
/// brighter accent, while the sides and bottom use the deeper frame colour.
const WINDOW_RADIUS: f32 = 2.0;
const WINDOW_SIDE_BORDER: f32 = 1.0;
const WINDOW_TOP_BORDER: f32 = 3.0;
/// Transparent room around the card for its drop shadow, inside the window bounds.
const SHADOW_PADDING: f32 = 20.0;
const SHADOW_BLUR: f32 = 18.0;
const SHADOW_OFFSET_Y: f32 = 3.0;

const CARD_WIDTH: f32 = CONTENT_WIDTH + 2.0 * WINDOW_SIDE_BORDER;
const CARD_HEIGHT: f32 = CONTENT_HEIGHT + WINDOW_TOP_BORDER + WINDOW_SIDE_BORDER;
const WINDOW_WIDTH: f32 = CARD_WIDTH + 2.0 * SHADOW_PADDING;
const WINDOW_HEIGHT: f32 = CARD_HEIGHT + 2.0 * SHADOW_PADDING;

#[derive(Default)]
struct MouseClickTool {
    config: ClickConfig,
    calendar_armed: bool,
}

impl App for MouseClickTool {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        if ui.window() == calendar_popup::window() {
            // Close on blur, but only after the popup has actually received focus once.
            if !ui.window_focused() && self.calendar_armed {
                ui.close_window();
                return;
            }
            if ui.window_focused() {
                self.calendar_armed = true;
            }
            calendar_popup::show(ui, &mut self.config.trigger_date);
            return;
        }

        if !ui.is_window_open(calendar_popup::window()) {
            self.calendar_armed = false;
        }

        let theme = theme::app_theme();

        // The window itself is transparent. The card is smaller than this root so its shadow
        // has room to spread outside the card without being clipped.
        ui.container(
            Style::column()
                .w_fill()
                .h_fill()
                .items_center()
                .justify_center(),
        )
        .children(|ui| {
            // Shadow on the outer box; the rounded frame lives on the clipped inner box so the
            // shadow can still spread outside the card.
            ui.container(
                Style::column()
                    .w(CARD_WIDTH)
                    .h(CARD_HEIGHT)
                    .rounded(WINDOW_RADIUS)
                    .shadow(SHADOW_BLUR, SHADOW_OFFSET_Y, theme::WINDOW_SHADOW),
            )
            .children(|ui| {
                ui.container(
                    Style::column()
                        .w_fill()
                        .h_fill()
                        .rounded(WINDOW_RADIUS)
                        .bg(theme::WINDOW_FRAME)
                        .px(WINDOW_SIDE_BORDER)
                        .pb(WINDOW_SIDE_BORDER)
                        .overflow_hidden(),
                )
                .children(|ui| {
                    // A thicker, brighter top edge separates the window from other windows.
                    ui.container(Style::row().w_fill().h(WINDOW_TOP_BORDER).bg(theme::ACCENT));
                    ui.container(
                        Style::column()
                            .w_fill()
                            .h_fill()
                            .bg(theme.background)
                            .overflow_hidden(),
                    )
                    .children(|ui| {
                        title_bar::show(ui, &theme);

                        ui.container(Style::row().w_fill().h(1).bg(theme::DIVIDER));

                        ConfigPanel::show(ui, &mut self.config);
                    });
                });
            });
        });
    }
}

fn main() -> Result<(), cpui::Error> {
    // Picks the user's preferred available language and makes it switchable at runtime.
    i18n::translations().install();

    let options = Options::new(t!("app-title").to_string())
        .size(WINDOW_WIDTH, WINDOW_HEIGHT)
        .min_size(WINDOW_WIDTH, WINDOW_HEIGHT)
        .max_size(WINDOW_WIDTH, WINDOW_HEIGHT)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .text_scale(TextScale::Fixed(1.0))
        .theme(theme::app_theme());

    cpui::run(options, MouseClickTool::default())
}
