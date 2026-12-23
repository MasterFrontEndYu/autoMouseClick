use cpui::{Date, Time};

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

pub const SCRIPT_MODES: &[(ScriptMode, &str)] = &[
    (ScriptMode::LeftClick, "左键 (Left)"),
    (ScriptMode::RightClick, "右键 (Right)"),
    (ScriptMode::LeftHold, "左键长按 (Left Long Press)"),
    (ScriptMode::RightHold, "右键长按 (Right Long Press)"),
    (ScriptMode::ScrollUp, "向上滚动 (Scroll Up)"),
    (ScriptMode::ScrollDown, "向下滚动 (Scroll Down)"),
    (ScriptMode::LaunchProgram, "启动程序 (Launch Program)"),
    (ScriptMode::Custom, "自定义脚本 (Custom Script)"),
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
    pub interval: String,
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

    pub const fn target_label(&self) -> &'static str {
        match self.target_field() {
            TargetField::Count => "点击次数 (Count)",
            TargetField::ProgramPath => "程序路径 (Path)",
            TargetField::ScriptFile => "脚本文件 (File)",
        }
    }

    pub fn start_button_label(&self) -> String {
        format!("开始 ({})", self.hotkey.label())
    }
}

impl Default for ClickConfig {
    fn default() -> Self {
        Self {
            interval: "50".to_owned(),
            script_mode: ScriptMode::LeftClick,
            trigger_date: Date::new(2026, 12, 24),
            trigger_time: Time::new(4, 57),
            click_count: 1000,
            program_path: String::new(),
            script_file: r"E:\SuCai\script\kinden rush.msck".to_owned(),
            hotkey: Hotkey::F1,
            random_jitter: true,
            log: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_mockup() {
        let config = ClickConfig::default();

        assert_eq!(config.interval, "50");
        assert_eq!(config.script_mode, ScriptMode::LeftClick);
        assert_eq!(config.trigger_date, Date::new(2026, 12, 24));
        assert_eq!(config.trigger_time, Time::new(4, 57));
        assert_eq!(config.click_count, 1000);
        assert_eq!(config.hotkey, Hotkey::F1);
        assert!(config.random_jitter);
        assert!(!config.log);
        assert_eq!(config.target_field(), TargetField::Count);
        assert_eq!(config.target_label(), "点击次数 (Count)");
    }

    #[test]
    fn start_button_follows_the_selected_hotkey() {
        let mut config = ClickConfig::default();
        assert_eq!(config.start_button_label(), "开始 (F1)");

        config.hotkey = Hotkey::F2;
        assert_eq!(config.start_button_label(), "开始 (F2)");
    }

    #[test]
    fn target_field_follows_the_script_mode() {
        let launch = ClickConfig {
            script_mode: ScriptMode::LaunchProgram,
            ..ClickConfig::default()
        };
        assert_eq!(launch.target_field(), TargetField::ProgramPath);
        assert_eq!(launch.target_label(), "程序路径 (Path)");

        let custom = ClickConfig {
            script_mode: ScriptMode::Custom,
            ..ClickConfig::default()
        };
        assert_eq!(custom.target_field(), TargetField::ScriptFile);
        assert_eq!(custom.target_label(), "脚本文件 (File)");

        let right_click = ClickConfig {
            script_mode: ScriptMode::RightClick,
            ..ClickConfig::default()
        };
        assert_eq!(right_click.target_field(), TargetField::Count);
        assert_eq!(right_click.target_label(), "点击次数 (Count)");
    }
}
