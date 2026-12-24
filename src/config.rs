use std::fmt;

use cpui::{Date, Time, t};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptMode {
    LeftClick,
    RightClick,
    LeftHold,
    RightHold,
    ScrollUp,
    ScrollDown,
    LaunchProgram,
    Custom,
}

impl ScriptMode {
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::LeftClick => "mode-left-click",
            Self::RightClick => "mode-right-click",
            Self::LeftHold => "mode-left-hold",
            Self::RightHold => "mode-right-hold",
            Self::ScrollUp => "mode-scroll-up",
            Self::ScrollDown => "mode-scroll-down",
            Self::LaunchProgram => "mode-launch-program",
            Self::Custom => "mode-custom",
        }
    }
}

/// Every choice, in the order shown in the script-mode select.
pub const SCRIPT_MODES: [ScriptMode; 8] = [
    ScriptMode::LeftClick,
    ScriptMode::RightClick,
    ScriptMode::LeftHold,
    ScriptMode::RightHold,
    ScriptMode::ScrollUp,
    ScriptMode::ScrollDown,
    ScriptMode::LaunchProgram,
    ScriptMode::Custom,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetField {
    Count,
    ProgramPath,
    ScriptFile,
}

/// A keyboard combination that can be given to Windows' `RegisterHotKey`.
///
/// `virtual_key` is the Windows virtual-key code, so the value is independent of how the
/// combination is shown in the current interface language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyCombo {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub virtual_key: u16,
}

impl fmt::Display for KeyCombo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ctrl {
            f.write_str("Ctrl+")?;
        }
        if self.alt {
            f.write_str("Alt+")?;
        }
        if self.shift {
            f.write_str("Shift+")?;
        }
        f.write_str(&key_name(self.virtual_key))
    }
}

/// Human-readable name for the virtual keys the recorder and the preset hotkeys can produce.
fn key_name(virtual_key: u16) -> String {
    match virtual_key {
        0x08 => "Backspace".to_owned(),
        0x09 => "Tab".to_owned(),
        0x0D => "Enter".to_owned(),
        0x20 => "Space".to_owned(),
        0x21 => "PageUp".to_owned(),
        0x22 => "PageDown".to_owned(),
        0x23 => "End".to_owned(),
        0x24 => "Home".to_owned(),
        0x25 => "Left".to_owned(),
        0x26 => "Up".to_owned(),
        0x27 => "Right".to_owned(),
        0x28 => "Down".to_owned(),
        0x2D => "Insert".to_owned(),
        0x2E => "Delete".to_owned(),
        // Main-row letters and digits use the character's ASCII code as their virtual key.
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(u32::from(virtual_key))
            .map_or_else(|| format!("VK_{virtual_key:02X}"), |key| key.to_string()),
        0x70..=0x7B => format!("F{}", virtual_key - 0x6F),
        // Punctuation keys (US layout names; Windows keys remain layout independent).
        0xBA => ";".to_owned(),
        0xBB => "=".to_owned(),
        0xBC => ",".to_owned(),
        0xBD => "-".to_owned(),
        0xBE => ".".to_owned(),
        0xBF => "/".to_owned(),
        0xC0 => "`".to_owned(),
        0xDB => "[".to_owned(),
        0xDC => "\\".to_owned(),
        0xDD => "]".to_owned(),
        0xDE => "'".to_owned(),
        other => format!("VK_{other:02X}"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hotkey {
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    Home,
    End,
    /// A combination recorded by the user, for example Ctrl+Alt+K.
    Custom(KeyCombo),
    /// Sentinel shown only while the select is in its recording state. It is never registered;
    /// a successful recording turns it into [`Hotkey::Custom`] and cancelling restores the
    /// previous choice.
    RecordCustom,
}

impl Hotkey {
    /// Label of the fixed preset keys. Custom combinations are labelled by their [`KeyCombo`].
    pub const fn label(self) -> &'static str {
        match self {
            Self::F1 => "F1",
            Self::F2 => "F2",
            Self::F3 => "F3",
            Self::F4 => "F4",
            Self::F5 => "F5",
            Self::F6 => "F6",
            Self::F7 => "F7",
            Self::F8 => "F8",
            Self::F9 => "F9",
            Self::F10 => "F10",
            Self::F11 => "F11",
            Self::F12 => "F12",
            Self::Home => "Home",
            Self::End => "End",
            Self::Custom(_) | Self::RecordCustom => "Custom",
        }
    }

    /// The key sent to `RegisterHotKey`, or `None` while a recording is in progress.
    pub const fn key_combo(self) -> Option<KeyCombo> {
        let virtual_key = match self {
            Self::F1 => 0x70,
            Self::F2 => 0x71,
            Self::F3 => 0x72,
            Self::F4 => 0x73,
            Self::F5 => 0x74,
            Self::F6 => 0x75,
            Self::F7 => 0x76,
            Self::F8 => 0x77,
            Self::F9 => 0x78,
            Self::F10 => 0x79,
            Self::F11 => 0x7A,
            Self::F12 => 0x7B,
            Self::Home => 0x24,
            Self::End => 0x23,
            Self::Custom(combo) => return Some(combo),
            Self::RecordCustom => return None,
        };
        Some(KeyCombo {
            ctrl: false,
            alt: false,
            shift: false,
            virtual_key,
        })
    }

    /// The text used in the Start/Stop button. For a recorded combination this is the
    /// combination itself, e.g. `Ctrl+Alt+K`.
    pub fn display_label(self) -> String {
        match self {
            Self::Custom(combo) => combo.to_string(),
            Self::RecordCustom => t!("hotkey-custom").to_string(),
            preset => preset.label().to_owned(),
        }
    }
}

/// The fixed hotkey choices, in the order shown before the dynamic custom choices.
pub const HOTKEYS: [Hotkey; 14] = [
    Hotkey::F1,
    Hotkey::F2,
    Hotkey::F3,
    Hotkey::F4,
    Hotkey::F5,
    Hotkey::F6,
    Hotkey::F7,
    Hotkey::F8,
    Hotkey::F9,
    Hotkey::F10,
    Hotkey::F11,
    Hotkey::F12,
    Hotkey::Home,
    Hotkey::End,
];

/// The values shown in the configuration panel.
pub struct ClickConfig {
    pub interval: u32,
    pub script_mode: ScriptMode,
    pub trigger_date: Option<Date>,
    pub trigger_time: Option<Time>,
    pub click_count: u32,
    pub program_path: String,
    pub script_file: String,
    pub hotkey: Hotkey,
    pub random_jitter: bool,
    pub log: bool,
}

impl ClickConfig {
    /// Which field takes the third row for the selected script mode.
    pub const fn target_field(&self) -> TargetField {
        match self.script_mode {
            ScriptMode::LaunchProgram => TargetField::ProgramPath,
            ScriptMode::Custom => TargetField::ScriptFile,
            _ => TargetField::Count,
        }
    }

    pub const fn target_label_key(&self) -> &'static str {
        match self.target_field() {
            TargetField::Count => "click-count",
            TargetField::ProgramPath => "program-path",
            TargetField::ScriptFile => "script-file",
        }
    }

    pub fn start_button_label(&self) -> String {
        t!("start", hotkey = self.hotkey.display_label()).to_string()
    }

    pub fn stop_button_label(&self) -> String {
        t!("stop", hotkey = self.hotkey.display_label()).to_string()
    }
}

impl Default for ClickConfig {
    fn default() -> Self {
        Self {
            interval: 500,
            script_mode: ScriptMode::LeftClick,
            trigger_date: Date::new(2026, 12, 24),
            trigger_time: Time::new(4, 57),
            click_count: 1000,
            program_path: String::new(),
            script_file: String::new(),
            hotkey: Hotkey::F1,
            random_jitter: true,
            log: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static LANGUAGE_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn defaults_match_the_mockup() {
        let config = ClickConfig::default();

        assert_eq!(config.interval, 500);
        assert_eq!(config.script_mode, ScriptMode::LeftClick);
        assert_eq!(config.trigger_date, Date::new(2026, 12, 24));
        assert_eq!(config.trigger_time, Time::new(4, 57));
        assert_eq!(config.click_count, 1000);
        assert_eq!(config.hotkey, Hotkey::F1);
        assert!(config.random_jitter);
        assert!(!config.log);
        assert!(config.program_path.is_empty());
        assert!(config.script_file.is_empty());
        assert_eq!(config.target_field(), TargetField::Count);
        assert_eq!(config.target_label_key(), "click-count");
    }

    #[test]
    fn start_button_follows_the_selected_hotkey() {
        let _guard = LANGUAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::i18n::translations().install();

        let mut config = ClickConfig::default();
        assert!(cpui::i18n::set_language("zh-CN"));
        assert_eq!(config.start_button_label(), "开始 (F1)");

        config.hotkey = Hotkey::F2;
        assert_eq!(config.start_button_label(), "开始 (F2)");
        assert_eq!(config.stop_button_label(), "停止 (F2)");

        assert!(cpui::i18n::set_language("en-US"));
        assert_eq!(config.start_button_label(), "Start (F2)");
        assert_eq!(config.stop_button_label(), "Stop (F2)");

        let combo = KeyCombo {
            ctrl: true,
            alt: true,
            shift: false,
            virtual_key: 0x4B,
        };
        config.hotkey = Hotkey::Custom(combo);
        assert_eq!(config.start_button_label(), "Start (Ctrl+Alt+K)");
        assert_eq!(config.stop_button_label(), "Stop (Ctrl+Alt+K)");
        assert_eq!(t!("hotkey-custom").to_string(), "Custom");

        assert!(cpui::i18n::set_language("zh-CN"));
        assert_eq!(config.start_button_label(), "开始 (Ctrl+Alt+K)");
        assert_eq!(config.stop_button_label(), "停止 (Ctrl+Alt+K)");
        assert_eq!(t!("hotkey-custom").to_string(), "自定义");
    }

    #[test]
    fn target_field_follows_the_script_mode() {
        let launch = ClickConfig {
            script_mode: ScriptMode::LaunchProgram,
            ..ClickConfig::default()
        };
        assert_eq!(launch.target_field(), TargetField::ProgramPath);
        assert_eq!(launch.target_label_key(), "program-path");

        let custom = ClickConfig {
            script_mode: ScriptMode::Custom,
            ..ClickConfig::default()
        };
        assert_eq!(custom.target_field(), TargetField::ScriptFile);
        assert_eq!(custom.target_label_key(), "script-file");

        let right_click = ClickConfig {
            script_mode: ScriptMode::RightClick,
            ..ClickConfig::default()
        };
        assert_eq!(right_click.target_field(), TargetField::Count);
        assert_eq!(right_click.target_label_key(), "click-count");
    }
}
