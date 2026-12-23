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
}

impl Hotkey {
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
        }
    }
}

pub const HOTKEYS: &[(Hotkey, &str)] = &[
    (Hotkey::F1, "F1"),
    (Hotkey::F2, "F2"),
    (Hotkey::F3, "F3"),
    (Hotkey::F4, "F4"),
    (Hotkey::F5, "F5"),
    (Hotkey::F6, "F6"),
    (Hotkey::F7, "F7"),
    (Hotkey::F8, "F8"),
    (Hotkey::F9, "F9"),
    (Hotkey::F10, "F10"),
    (Hotkey::F11, "F11"),
    (Hotkey::F12, "F12"),
    (Hotkey::Home, "Home"),
    (Hotkey::End, "End"),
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
        t!("start", hotkey = self.hotkey.label()).to_string()
    }

    pub fn stop_button_label(&self) -> String {
        t!("stop", hotkey = self.hotkey.label()).to_string()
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
