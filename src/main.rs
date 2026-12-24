#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod calendar_popup;
mod clicker;
mod clock;
mod config;
mod config_panel;
mod hotkey;
mod hotkey_record;
mod i18n;
mod mouse_input;
mod script;
mod theme;
mod title_bar;

use std::path::Path;
use std::time::Duration;

use cpui::{App, AppControl, Options, Style, TextScale, Ui, Waker, t};

use crate::clicker::Automation;
use crate::config::{ClickConfig, Hotkey, Settings};
use crate::config_panel::ConfigPanel;
use crate::hotkey::HotkeyService;
use crate::hotkey_record::HotkeyRecorder;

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

struct AutoMouseClick {
    config: ClickConfig,
    calendar_armed: bool,
    automation: Automation,
    hotkeys: Option<HotkeyService>,
    hotkey_requested: Option<Hotkey>,
    /// The last hotkey Windows actually registered. A failed change rolls back to this so the
    /// Start/Stop key keeps working.
    hotkey_working: Option<Hotkey>,
    hotkey_recorder: HotkeyRecorder,
    notice: Option<String>,
    last_saved: Settings,
    /// The last settings whose save was attempted. On failure this prevents retrying every
    /// frame and spamming the notice; changing any setting allows a new attempt.
    last_save_attempt: Option<Settings>,
}

impl AutoMouseClick {
    fn new(settings: Settings) -> Self {
        let settings = settings.with_active_language();
        Self {
            config: settings.config.clone(),
            calendar_armed: false,
            automation: Automation::new(),
            hotkeys: None,
            hotkey_requested: None,
            hotkey_working: None,
            hotkey_recorder: HotkeyRecorder::default(),
            notice: None,
            last_saved: settings,
            last_save_attempt: None,
        }
    }

    /// The button and the hotkey are the same switch: an idle app starts a job and an active
    /// app asks the worker to stop. Clicking the button waits three seconds; the hotkey does not.
    fn toggle(&mut self, waker: Waker, delay: Duration) {
        if self.automation.is_active() {
            self.automation.stop();
            waker.wake();
            return;
        }

        // Give a hotkey that failed to register earlier another chance when the user presses
        // Start. If it is already registered this is a no-op in `sync_hotkey`.
        self.hotkey_requested = None;

        if let Err(error) = self.automation.start(&self.config, waker.clone(), delay) {
            self.notice = Some(error);
            waker.wake();
        }
    }

    /// Keeps the global listener on the hotkey currently selected in the form.
    fn sync_hotkey(&mut self, waker: Waker) {
        let desired = self.config.hotkey;
        if self.hotkey_requested == Some(desired) {
            return;
        }

        let service = self
            .hotkeys
            .get_or_insert_with(|| HotkeyService::new(waker.clone()));
        // RecordCustom resolves to None, which suspends global hotkeys until a combination has
        // been captured or Escape restores the previous choice.
        match service.rebind(desired.key_combo()) {
            Ok(()) => {
                self.hotkey_requested = Some(desired);
                if desired != Hotkey::RecordCustom {
                    self.hotkey_working = Some(desired);
                }
            }
            Err(error) => {
                self.notice = Some(error);
                if let Some(previous) = self.hotkey_working {
                    if previous == desired {
                        // The rollback key failed too; stop retrying every frame.
                        self.hotkey_requested = Some(desired);
                    } else {
                        self.config.hotkey = previous;
                        self.hotkey_requested = if service.has_active() {
                            Some(previous)
                        } else {
                            None
                        };
                    }
                } else {
                    // No previously working key to fall back to. Keep the selection visible, but
                    // do not spam the same error every frame; the next Start click retries.
                    self.hotkey_requested = Some(desired);
                }
                waker.wake();
            }
        }
    }

    /// Saves changed settings. While recording a hotkey, the form temporarily holds
    /// `RecordCustom`; persistence is paused so exiting then cannot replace the confirmed key
    /// with the placeholder.
    fn persist_to(&mut self, path: &Path) -> Option<Result<(), String>> {
        if self.hotkey_recorder.is_recording() || self.config.hotkey == Hotkey::RecordCustom {
            return None;
        }
        let settings = Settings::current(&self.config);
        if self.last_saved.same_persisted(&settings) {
            // Returning to the saved settings clears any failed attempt, so changing back to the
            // same unsaved value later is allowed to try again.
            self.last_save_attempt = None;
            return None;
        }
        if self
            .last_save_attempt
            .as_ref()
            .is_some_and(|attempt| attempt.same_persisted(&settings))
        {
            return None;
        }
        self.last_save_attempt = Some(settings.clone());
        match settings.save_to(path) {
            Ok(()) => {
                self.last_saved = settings;
                self.last_save_attempt = None;
                Some(Ok(()))
            }
            Err(error) => {
                let message = t!("error-save-settings", detail = error.to_string()).to_string();
                eprintln!("{message}");
                self.notice = Some(message.clone());
                Some(Err(message))
            }
        }
    }

    /// Returns whether a save was attempted and failed, so `update` can wake the UI for its toast.
    fn persist(&mut self) -> bool {
        let path = Settings::file_path();
        matches!(self.persist_to(&path), Some(Err(_)))
    }
}

impl App for AutoMouseClick {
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
        let mut start_clicked = false;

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

                        start_clicked = ConfigPanel::show(
                            ui,
                            &mut self.config,
                            &mut self.hotkey_recorder,
                            self.automation.is_active(),
                            &mut self.notice,
                        );
                    });
                });
            });
        });

        let waker = ui.waker();
        if start_clicked {
            self.toggle(waker.clone(), clicker::BUTTON_START_DELAY);
        }
        self.sync_hotkey(waker.clone());
        self.persist();

        if let Some(notice) = self.notice.take() {
            eprintln!("{notice}");
            ui.toast(notice).danger();
        }
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if app.windows().is_empty() {
            app.quit();
            return;
        }

        let waker = app.waker();
        self.sync_hotkey(waker.clone());

        if let Some(report) = self.automation.poll()
            && let Some(error) = report.error
        {
            self.notice = Some(error);
            waker.wake();
        }

        let presses = self
            .hotkeys
            .as_ref()
            .map(HotkeyService::take_press_count)
            .unwrap_or(0);
        for _ in 0..presses {
            self.toggle(waker.clone(), Duration::ZERO);
        }
        if self.persist() {
            waker.wake();
        }
    }
}

fn main() -> Result<(), cpui::Error> {
    // Picks the user's preferred available language and makes it switchable at runtime.
    i18n::translations().install();

    let settings = Settings::load();
    if let Some(language) = &settings.language {
        cpui::i18n::set_language(language);
    }

    let options = Options::new(t!("app-title").to_string())
        .size(WINDOW_WIDTH, WINDOW_HEIGHT)
        .min_size(WINDOW_WIDTH, WINDOW_HEIGHT)
        .max_size(WINDOW_WIDTH, WINDOW_HEIGHT)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .text_scale(TextScale::Fixed(1.0))
        .theme(theme::app_theme());

    cpui::run(options, AutoMouseClick::new(settings))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn unique_name(label: &str) -> String {
        format!(
            "autoMouseClick-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )
    }

    #[test]
    fn exiting_while_recording_keeps_the_last_confirmed_hotkey() {
        let path = std::env::temp_dir().join(format!("{}.ini", unique_name("recording")));
        let initial = Settings {
            config: ClickConfig {
                hotkey: Hotkey::F5,
                ..ClickConfig::default()
            },
            language: Some("en-US".to_owned()),
        };
        initial.save_to(&path).unwrap();

        let mut app = AutoMouseClick::new(Settings::load_from(&path));
        let previous = app.config.hotkey;
        assert_eq!(previous, Hotkey::F5);
        // Selecting Custom replaces the form selection with the transient placeholder.
        app.config.hotkey = Hotkey::RecordCustom;
        app.hotkey_recorder.start(previous);
        assert!(app.persist_to(&path).is_none());

        drop(app);
        let reloaded = Settings::load_from(&path);
        let _ = fs::remove_file(&path);
        assert_eq!(reloaded.config.hotkey, Hotkey::F5);
    }

    #[test]
    fn failed_saves_are_reported_and_retried_when_settings_change() {
        let _language = crate::i18n::test_support::english();
        let root = std::env::temp_dir();
        let good_path = root.join(format!("{}.ini", unique_name("save-retry")));
        let bad_path = root.join(unique_name("save-fail-dir"));
        fs::create_dir_all(&bad_path).unwrap();

        let initial = Settings {
            config: ClickConfig {
                interval: 500,
                ..ClickConfig::default()
            },
            language: Some("en-US".to_owned()),
        };
        initial.save_to(&good_path).unwrap();
        let mut app = AutoMouseClick::new(Settings::load_from(&good_path));

        app.config.interval = 750;
        let result = app.persist_to(&bad_path);
        assert!(matches!(result, Some(Err(_))));
        assert_eq!(app.last_saved.config.interval, 500);
        assert!(
            app.notice
                .as_deref()
                .is_some_and(|notice| notice.contains("Could not save settings")),
            "save failure should be shown in the UI: {:?}",
            app.notice
        );

        // Unchanged settings must not retry and spam the notice every frame.
        app.notice = None;
        assert!(app.persist_to(&bad_path).is_none());
        assert!(app.notice.is_none());

        // A later setting change retries; a successful save updates the baseline.
        app.config.interval = 1000;
        let result = app.persist_to(&good_path);
        assert!(matches!(result, Some(Ok(()))));
        assert_eq!(app.last_saved.config.interval, 1000);
        assert!(app.notice.is_none());
        assert_eq!(Settings::load_from(&good_path).config.interval, 1000);

        let _ = fs::remove_file(&good_path);
        let _ = fs::remove_file(bad_path.with_extension("ini.tmp"));
        let _ = fs::remove_dir_all(&bad_path);
    }

    #[test]
    fn trigger_changes_do_not_save_and_first_launch_does_not_write_defaults() {
        let _language = crate::i18n::test_support::english();
        let root = std::env::temp_dir();
        let good_path = root.join(format!("{}.ini", unique_name("trigger-save")));
        let bad_path = root.join(unique_name("trigger-save-fail-dir"));
        fs::create_dir_all(&bad_path).unwrap();

        let initial = Settings {
            config: ClickConfig {
                interval: 500,
                ..ClickConfig::default()
            },
            language: Some("en-US".to_owned()),
        };
        initial.save_to(&good_path).unwrap();
        let mut app = AutoMouseClick::new(Settings::load_from(&good_path));

        // Only the non-persisted trigger changes: this must not try to save, even to a bad path.
        app.config.trigger_date = Some(cpui::Date::new(2099, 1, 1).unwrap());
        app.config.trigger_time = Some(cpui::Time::new(1, 2).unwrap());
        assert!(app.persist_to(&bad_path).is_none());
        assert!(app.last_save_attempt.is_none());
        assert!(app.notice.is_none());

        // Settings loaded without a language compare equal after adopting the active language,
        // so a fresh launch does not write just to persist the fallback.
        let mut fresh = AutoMouseClick::new(Settings {
            config: ClickConfig::default(),
            language: None,
        });
        assert!(fresh.persist_to(&bad_path).is_none());
        assert!(fresh.notice.is_none());

        let _ = fs::remove_file(&good_path);
        let _ = fs::remove_file(bad_path.with_extension("ini.tmp"));
        let _ = fs::remove_dir_all(&bad_path);
    }

    #[test]
    fn a_failed_save_is_retried_after_reverting_and_changing_back() {
        let _language = crate::i18n::test_support::english();
        let root = std::env::temp_dir();
        let good_path = root.join(format!("{}.ini", unique_name("save-revert-retry")));
        let bad_path = root.join(unique_name("save-revert-retry-dir"));
        fs::create_dir_all(&bad_path).unwrap();

        let initial = Settings {
            config: ClickConfig {
                interval: 500,
                ..ClickConfig::default()
            },
            language: Some("en-US".to_owned()),
        };
        initial.save_to(&good_path).unwrap();
        let mut app = AutoMouseClick::new(Settings::load_from(&good_path));

        app.config.interval = 750;
        assert!(matches!(app.persist_to(&bad_path), Some(Err(_))));
        assert!(app.notice.is_some());

        // Reverting to the saved value does not save and clears the failed-attempt marker.
        app.notice = None;
        app.config.interval = 500;
        assert!(app.persist_to(&bad_path).is_none());
        assert!(app.last_save_attempt.is_none());
        assert!(app.notice.is_none());

        // Changing back to the same value that failed before now tries again.
        app.config.interval = 750;
        assert!(matches!(app.persist_to(&bad_path), Some(Err(_))));
        assert!(app.notice.is_some());

        let _ = fs::remove_file(&good_path);
        let _ = fs::remove_file(bad_path.with_extension("ini.tmp"));
        let _ = fs::remove_dir_all(&bad_path);
    }
}
