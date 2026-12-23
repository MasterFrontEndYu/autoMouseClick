mod calendar_popup;
mod config;
mod config_panel;
mod theme;
mod title_bar;

use cpui::{App, Locale, Options, Style, TextScale, Ui};

use crate::config::ClickConfig;
use crate::config_panel::ConfigPanel;

const WINDOW_WIDTH: f32 = 620.0;
const WINDOW_HEIGHT: f32 = 238.0;
const MIN_WINDOW_WIDTH: f32 = 540.0;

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

        ui.container(Style::column().w_fill().h_fill().bg(theme.background))
            .children(|ui| {
                title_bar::show(ui, &theme);

                ui.container(Style::row().w_fill().h(1).bg(theme::DIVIDER));

                ConfigPanel::show(ui, &mut self.config);
            });
    }
}

fn app_locale() -> Locale {
    // Chinese dates and labels, with the time shown on a 12-hour clock (上午 / 下午).
    let mut locale = Locale::zh_cn();
    locale.twelve_hour_clock = true;
    locale
}

fn main() -> Result<(), cpui::Error> {
    let options = Options::new("MouseClickTool")
        .size(WINDOW_WIDTH, WINDOW_HEIGHT)
        .min_size(MIN_WINDOW_WIDTH, WINDOW_HEIGHT)
        .max_size(WINDOW_WIDTH, WINDOW_HEIGHT)
        .resizable(true)
        .decorations(false)
        .text_scale(TextScale::Fixed(1.0))
        .locale(app_locale())
        .theme(theme::app_theme());

    cpui::run(options, MouseClickTool::default())
}
