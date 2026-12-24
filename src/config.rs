use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use cpui::{Date, Key, Time, t};

use crate::clock::LocalNow;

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

    pub(crate) const fn setting_value(self) -> &'static str {
        match self {
            Self::LeftClick => "left-click",
            Self::RightClick => "right-click",
            Self::LeftHold => "left-hold",
            Self::RightHold => "right-hold",
            Self::ScrollUp => "scroll-up",
            Self::ScrollDown => "scroll-down",
            Self::LaunchProgram => "launch-program",
            Self::Custom => "custom",
        }
    }

    fn from_setting_value(value: &str) -> Option<Self> {
        SCRIPT_MODES
            .into_iter()
            .find(|mode| mode.setting_value() == value)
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
    HoldInfo,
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

impl KeyCombo {
    /// Custom combinations must include Ctrl or Alt and use a supported non-modifier main key.
    /// This keeps a combo from capturing ordinary typing (such as Shift+K or a bare letter).
    pub(crate) fn is_valid(self) -> bool {
        (self.ctrl || self.alt) && is_supported_hotkey_key(self.virtual_key)
    }
}

/// Main keys a custom global hotkey can use. Escape and modifier keys are intentionally excluded;
/// the recorder and the settings parser share this set so a hand-edited file cannot register a
/// combination the recorder would refuse.
pub(crate) fn is_supported_hotkey_key(virtual_key: u16) -> bool {
    matches!(
        virtual_key,
        0x08 | 0x09 | 0x0D | 0x20 | 0x21..=0x28 | 0x2D | 0x2E
            | 0x30..=0x39
            | 0x41..=0x5A
            | 0x70..=0x7B
            | 0xBA..=0xC0
            | 0xDB..=0xDE
    )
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

/// Human-readable name for a virtual key, following the active keyboard layout on Windows.
fn key_name(virtual_key: u16) -> String {
    #[cfg(windows)]
    if let Some(name) = windows_key_name(virtual_key) {
        return name;
    }
    fallback_key_name(virtual_key)
}

#[cfg(windows)]
fn windows_key_name(virtual_key: u16) -> Option<String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyNameTextW, MAPVK_VK_TO_VSC, MapVirtualKeyW,
    };

    // SAFETY: MapVirtualKeyW takes plain integer arguments and has no preconditions.
    let scan = unsafe { MapVirtualKeyW(u32::from(virtual_key), MAPVK_VK_TO_VSC) };
    if scan == 0 {
        return None;
    }
    let extended = matches!(
        virtual_key,
        0x21..=0x28 | 0x2D | 0x2E | 0x90 | 0x91 | 0xA3 | 0xA5
    );
    let lparam = (scan << 16) | if extended { 1 << 24 } else { 0 };
    let mut buffer = [0u16; 32];
    // SAFETY: `buffer` is a valid mutable slice for the duration of the call.
    let len = unsafe { GetKeyNameTextW(lparam as i32, &mut buffer) };
    if len <= 0 {
        return None;
    }
    let len = (len as usize).min(buffer.len());
    let name = String::from_utf16_lossy(&buffer[..len]);
    (!name.is_empty()).then_some(name)
}

fn fallback_key_name(virtual_key: u16) -> String {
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

/// Single source of truth for the named keys the recorder, presets and settings share.
pub(crate) fn named_key_virtual_key(key: Key) -> Option<u16> {
    Some(match key {
        Key::Backspace => 0x08,
        Key::Tab => 0x09,
        Key::Enter => 0x0D,
        Key::Space => 0x20,
        Key::PageUp => 0x21,
        Key::PageDown => 0x22,
        Key::End => 0x23,
        Key::Home => 0x24,
        Key::Left => 0x25,
        Key::Up => 0x26,
        Key::Right => 0x27,
        Key::Down => 0x28,
        Key::Insert => 0x2D,
        Key::Delete => 0x2E,
        Key::F1 => 0x70,
        Key::F2 => 0x71,
        Key::F3 => 0x72,
        Key::F4 => 0x73,
        Key::F5 => 0x74,
        Key::F6 => 0x75,
        Key::F7 => 0x76,
        Key::F8 => 0x77,
        Key::F9 => 0x78,
        Key::F10 => 0x79,
        Key::F11 => 0x7A,
        Key::F12 => 0x7B,
        // Editing aliases, Escape (reserved for cancelling) and actions have no place in a
        // global keyboard hotkey.
        _ => return None,
    })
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
    pub fn key_combo(self) -> Option<KeyCombo> {
        let virtual_key = match self {
            Self::F1 => named_key_virtual_key(Key::F1)?,
            Self::F2 => named_key_virtual_key(Key::F2)?,
            Self::F3 => named_key_virtual_key(Key::F3)?,
            Self::F4 => named_key_virtual_key(Key::F4)?,
            Self::F5 => named_key_virtual_key(Key::F5)?,
            Self::F6 => named_key_virtual_key(Key::F6)?,
            Self::F7 => named_key_virtual_key(Key::F7)?,
            Self::F8 => named_key_virtual_key(Key::F8)?,
            Self::F9 => named_key_virtual_key(Key::F9)?,
            Self::F10 => named_key_virtual_key(Key::F10)?,
            Self::F11 => named_key_virtual_key(Key::F11)?,
            Self::F12 => named_key_virtual_key(Key::F12)?,
            Self::Home => named_key_virtual_key(Key::Home)?,
            Self::End => named_key_virtual_key(Key::End)?,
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

    /// The selection matching a registered combination: a fixed preset when one uses the same
    /// key, otherwise a recorded custom combination.
    pub fn from_combo(combo: KeyCombo) -> Self {
        HOTKEYS
            .into_iter()
            .find(|hotkey| hotkey.key_combo() == Some(combo))
            .unwrap_or(Self::Custom(combo))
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
#[derive(Debug, Clone, PartialEq, Eq)]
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
            ScriptMode::LeftClick
            | ScriptMode::RightClick
            | ScriptMode::ScrollUp
            | ScriptMode::ScrollDown => TargetField::Count,
            ScriptMode::LeftHold | ScriptMode::RightHold => TargetField::HoldInfo,
            ScriptMode::LaunchProgram => TargetField::ProgramPath,
            ScriptMode::Custom => TargetField::ScriptFile,
        }
    }

    pub const fn target_label_key(&self) -> &'static str {
        match self.target_field() {
            TargetField::Count => "click-count",
            TargetField::HoldInfo => "hold-behavior",
            TargetField::ProgramPath => "program-path",
            TargetField::ScriptFile => "script-file",
        }
    }

    /// Whether the mode uses the interval between repeated actions.
    pub const fn uses_timing(&self) -> bool {
        matches!(
            self.script_mode,
            ScriptMode::LeftClick
                | ScriptMode::RightClick
                | ScriptMode::ScrollUp
                | ScriptMode::ScrollDown
        )
    }

    /// Whether the settings that are actually written to disk match. The trigger date/time is
    /// deliberately excluded because every launch starts with the startup time.
    fn same_persisted(&self, other: &Self) -> bool {
        self.interval == other.interval
            && self.script_mode == other.script_mode
            && self.click_count == other.click_count
            && self.program_path == other.program_path
            && self.script_file == other.script_file
            && self.hotkey == other.hotkey
            && self.random_jitter == other.random_jitter
            && self.log == other.log
    }

    /// The Start button omits the hotkey suffix while that hotkey is not actually registered.
    pub fn start_button_label_when(&self, hotkey_available: bool) -> String {
        if hotkey_available {
            t!("start", hotkey = self.hotkey.display_label()).to_string()
        } else {
            t!("start-without-hotkey").to_string()
        }
    }

    pub fn stop_button_label_when(&self, hotkey_available: bool) -> String {
        if hotkey_available {
            t!("stop", hotkey = self.hotkey.display_label()).to_string()
        } else {
            t!("stop-without-hotkey").to_string()
        }
    }

    /// Defaults for a fresh launch. The trigger starts at the program's startup time, so a
    /// new job starts immediately unless the user schedules a later date or time.
    fn defaults_with_now(now: Option<LocalNow>) -> Self {
        let (trigger_date, trigger_time) = now.map_or((None, None), |now| {
            (
                Date::new(now.year, now.month, now.day),
                Time::new(now.hour, now.minute),
            )
        });
        Self {
            interval: 500,
            script_mode: ScriptMode::LeftClick,
            trigger_date,
            trigger_time,
            click_count: 1000,
            program_path: String::new(),
            script_file: String::new(),
            hotkey: Hotkey::F1,
            random_jitter: true,
            log: false,
        }
    }
}

impl Default for ClickConfig {
    fn default() -> Self {
        Self::defaults_with_now(crate::clock::local_now())
    }
}

/// Everything persisted between launches. The trigger date/time is deliberately not saved:
/// each launch starts with the startup time, and the user can schedule a later one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub config: ClickConfig,
    pub language: Option<String>,
}

impl Settings {
    pub fn current(config: &ClickConfig) -> Self {
        Self {
            config: config.clone(),
            language: cpui::i18n::language(),
        }
    }

    /// Compares only the values that [`Self::to_text`] persists.
    pub fn same_persisted(&self, other: &Self) -> bool {
        self.language == other.language && self.config.same_persisted(&other.config)
    }

    /// Fills in the active interface language when an existing file had no language entry, so a
    /// first launch does not immediately rewrite the file just to record the fallback language.
    pub fn with_active_language(mut self) -> Self {
        if self.language.is_none() {
            self.language = cpui::i18n::language();
        }
        self
    }

    pub fn file_path() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
            .unwrap_or_else(std::env::temp_dir);
        base.join("autoMouseClick").join("settings.ini")
    }

    pub fn load() -> Self {
        Self::load_from(&Self::file_path())
    }

    /// Reads settings, falling back to defaults for a missing file or invalid entries.
    pub fn load_from(path: &Path) -> Self {
        let mut settings = Self {
            config: ClickConfig::default(),
            language: None,
        };
        let Ok(text) = fs::read_to_string(path) else {
            return settings;
        };
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            settings.apply(key.trim(), value);
        }
        settings
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let text = self.to_text();
        let temporary = path.with_extension("ini.tmp");
        if let Err(error) = fs::write(&temporary, text) {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
        if let Err(error) = fs::rename(&temporary, path) {
            // Never replace a good settings file with a non-atomic copy. Keep its previous
            // contents intact, remove this attempt's temporary file and report the failure so
            // the caller can retry.
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
        Ok(())
    }

    fn apply(&mut self, key: &str, value: &str) {
        let value = value.trim();
        match key {
            "interval" => {
                if let Ok(interval) = value.parse::<u32>()
                    && (1..=3_600_000).contains(&interval)
                {
                    self.config.interval = interval;
                }
            }
            "script_mode" => {
                if let Some(mode) = ScriptMode::from_setting_value(value) {
                    self.config.script_mode = mode;
                }
            }
            "click_count" => {
                if let Ok(count) = value.parse::<u32>()
                    && (1..=1_000_000).contains(&count)
                {
                    self.config.click_count = count;
                }
            }
            "program_path" => self.config.program_path = unescape_value(value),
            "script_file" => self.config.script_file = unescape_value(value),
            "hotkey" => {
                if let Some(hotkey) = parse_hotkey(value) {
                    self.config.hotkey = hotkey;
                }
            }
            "random_jitter" => {
                if let Ok(enabled) = value.parse::<bool>() {
                    self.config.random_jitter = enabled;
                }
            }
            "log" => {
                if let Ok(enabled) = value.parse::<bool>() {
                    self.config.log = enabled;
                }
            }
            "language" => {
                let language = unescape_value(value);
                if !language.is_empty() {
                    self.language = Some(language);
                }
            }
            _ => {}
        }
    }

    fn to_text(&self) -> String {
        let config = &self.config;
        let mut lines = vec![
            format!("interval={}", config.interval),
            format!("script_mode={}", config.script_mode.setting_value()),
            format!("click_count={}", config.click_count),
            format!("program_path={}", escape_value(&config.program_path)),
            format!("script_file={}", escape_value(&config.script_file)),
            format!("hotkey={}", hotkey_setting(config.hotkey)),
            format!("random_jitter={}", config.random_jitter),
            format!("log={}", config.log),
        ];
        if let Some(language) = &self.language {
            lines.push(format!("language={}", escape_value(language)));
        }
        lines.join("\n") + "\n"
    }
}

fn hotkey_setting(hotkey: Hotkey) -> String {
    match hotkey {
        Hotkey::Custom(combo) => format!(
            "Custom:{}:{}:{}:{}",
            u8::from(combo.ctrl),
            u8::from(combo.alt),
            u8::from(combo.shift),
            combo.virtual_key
        ),
        Hotkey::RecordCustom => "F1".to_owned(),
        preset => preset.label().to_owned(),
    }
}

fn parse_hotkey(value: &str) -> Option<Hotkey> {
    if let Some(preset) = HOTKEYS.into_iter().find(|hotkey| hotkey.label() == value) {
        return Some(preset);
    }
    let rest = value.strip_prefix("Custom:")?;
    let mut parts = rest.split(':');
    let ctrl = parse_flag(parts.next()?)?;
    let alt = parse_flag(parts.next()?)?;
    let shift = parse_flag(parts.next()?)?;
    let virtual_key = parts.next()?.parse::<u16>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let combo = KeyCombo {
        ctrl,
        alt,
        shift,
        virtual_key,
    };
    combo.is_valid().then_some(Hotkey::Custom(combo))
}

fn parse_flag(value: &str) -> Option<bool> {
    match value {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

fn escape_value(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            other => escaped.push(other),
        }
    }
    escaped
}

fn unescape_value(text: &str) -> String {
    let mut unescaped = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            unescaped.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => unescaped.push('\n'),
            Some('r') => unescaped.push('\r'),
            Some('\\') => unescaped.push('\\'),
            Some(other) => {
                unescaped.push('\\');
                unescaped.push(other);
            }
            None => unescaped.push('\\'),
        }
    }
    unescaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_mockup() {
        let now = LocalNow {
            year: 2026,
            month: 12,
            day: 24,
            hour: 4,
            minute: 57,
            second: 0,
            millis: 0,
        };
        let config = ClickConfig::defaults_with_now(Some(now));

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
        assert!(config.uses_timing());
    }

    #[test]
    fn default_trigger_is_the_launch_time() {
        #[cfg(windows)]
        {
            let before = crate::clock::local_now().expect("local time on Windows");
            let config = ClickConfig::default();
            let after = crate::clock::local_now().expect("local time on Windows");
            let trigger = (config.trigger_date, config.trigger_time);
            // Allow the minute to roll over between reading the clock and building defaults.
            let matched = [before, after].iter().any(|now| {
                trigger
                    == (
                        Date::new(now.year, now.month, now.day),
                        Time::new(now.hour, now.minute),
                    )
            });
            assert!(matched, "trigger {trigger:?} was not the launch time");
        }
        #[cfg(not(windows))]
        {
            let config = ClickConfig::default();
            assert_eq!(config.trigger_date, None);
            assert_eq!(config.trigger_time, None);
        }
    }

    #[test]
    fn start_button_follows_the_selected_hotkey() {
        let _language = crate::i18n::test_support::set("zh-CN");

        let mut config = ClickConfig::default();
        assert_eq!(config.start_button_label_when(true), "开始 (F1)");
        assert_eq!(config.start_button_label_when(false), "开始");

        config.hotkey = Hotkey::F2;
        assert_eq!(config.start_button_label_when(true), "开始 (F2)");
        assert_eq!(config.stop_button_label_when(true), "停止 (F2)");
        assert_eq!(config.stop_button_label_when(false), "停止");

        assert!(cpui::i18n::set_language("en-US"));
        assert_eq!(config.start_button_label_when(true), "Start (F2)");
        assert_eq!(config.stop_button_label_when(true), "Stop (F2)");
        assert_eq!(config.start_button_label_when(false), "Start");
        assert_eq!(config.stop_button_label_when(false), "Stop");

        let combo = KeyCombo {
            ctrl: true,
            alt: true,
            shift: false,
            virtual_key: 0x4B,
        };
        config.hotkey = Hotkey::Custom(combo);
        assert_eq!(config.start_button_label_when(true), "Start (Ctrl+Alt+K)");
        assert_eq!(config.stop_button_label_when(true), "Stop (Ctrl+Alt+K)");
        assert_eq!(t!("hotkey-custom").to_string(), "Custom");

        assert!(cpui::i18n::set_language("zh-CN"));
        assert_eq!(config.start_button_label_when(true), "开始 (Ctrl+Alt+K)");
        assert_eq!(config.stop_button_label_when(true), "停止 (Ctrl+Alt+K)");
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
        assert!(!launch.uses_timing());

        let custom = ClickConfig {
            script_mode: ScriptMode::Custom,
            ..ClickConfig::default()
        };
        assert_eq!(custom.target_field(), TargetField::ScriptFile);
        assert_eq!(custom.target_label_key(), "script-file");
        assert!(!custom.uses_timing());

        let right_click = ClickConfig {
            script_mode: ScriptMode::RightClick,
            ..ClickConfig::default()
        };
        assert_eq!(right_click.target_field(), TargetField::Count);
        assert_eq!(right_click.target_label_key(), "click-count");
        assert!(right_click.uses_timing());

        for mode in [ScriptMode::LeftHold, ScriptMode::RightHold] {
            let hold = ClickConfig {
                script_mode: mode,
                ..ClickConfig::default()
            };
            assert_eq!(hold.target_field(), TargetField::HoldInfo);
            assert_eq!(hold.target_label_key(), "hold-behavior");
            assert!(!hold.uses_timing());
        }
    }

    #[test]
    fn settings_round_trip_through_a_file() {
        let path = std::env::temp_dir().join(format!(
            "autoMouseClick-settings-test-{}-{}.ini",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let combo = KeyCombo {
            ctrl: true,
            alt: false,
            shift: true,
            virtual_key: 0x4B,
        };
        let settings = Settings {
            config: ClickConfig {
                interval: 250,
                script_mode: ScriptMode::Custom,
                trigger_date: Some(Date::new(2099, 1, 1).unwrap()),
                trigger_time: Some(Time::new(1, 2).unwrap()),
                click_count: 42,
                program_path: "C:\\Program Files\\app.exe".to_owned(),
                script_file: "C:\\scripts\\a=b\\test.msck".to_owned(),
                hotkey: Hotkey::Custom(combo),
                random_jitter: false,
                log: true,
            },
            language: Some("zh-CN".to_owned()),
        };

        settings.save_to(&path).unwrap();
        let loaded = Settings::load_from(&path);
        let _ = fs::remove_file(&path);

        assert_eq!(loaded.config.interval, 250);
        assert_eq!(loaded.config.script_mode, ScriptMode::Custom);
        assert_eq!(loaded.config.click_count, 42);
        assert_eq!(loaded.config.program_path, "C:\\Program Files\\app.exe");
        assert_eq!(loaded.config.script_file, "C:\\scripts\\a=b\\test.msck");
        assert_eq!(loaded.config.hotkey, Hotkey::Custom(combo));
        assert!(!loaded.config.random_jitter);
        assert!(loaded.config.log);
        assert_eq!(loaded.language.as_deref(), Some("zh-CN"));
        // The trigger is not persisted; it starts at this launch's time instead.
        assert_ne!(
            loaded.config.trigger_date,
            Some(Date::new(2099, 1, 1).unwrap())
        );
    }

    #[test]
    fn settings_ignore_invalid_entries() {
        let path = std::env::temp_dir().join(format!(
            "autoMouseClick-settings-invalid-test-{}-{}.ini",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(
            &path,
            "interval=0\nscript_mode=nope\nhotkey=Custom:2:0:0:65\nunknown=1\n",
        )
        .unwrap();
        let loaded = Settings::load_from(&path);
        let _ = fs::remove_file(&path);

        let defaults = ClickConfig::default();
        assert_eq!(loaded.config.interval, defaults.interval);
        assert_eq!(loaded.config.script_mode, defaults.script_mode);
        assert_eq!(loaded.config.hotkey, defaults.hotkey);
    }

    #[test]
    fn custom_hotkeys_require_ctrl_or_alt_and_a_supported_main_key() {
        let valid = KeyCombo {
            ctrl: true,
            alt: false,
            shift: true,
            virtual_key: 0x4B,
        };
        assert_eq!(parse_hotkey("Custom:1:0:1:75"), Some(Hotkey::Custom(valid)));
        assert_eq!(
            parse_hotkey("Custom:0:1:0:123"),
            Some(Hotkey::Custom(KeyCombo {
                ctrl: false,
                alt: true,
                shift: false,
                virtual_key: 0x7B,
            }))
        );

        for invalid in [
            "Custom:0:0:0:65",  // bare letter
            "Custom:0:0:1:65",  // Shift-only letter
            "Custom:1:0:0:16",  // modifier as the main key
            "Custom:1:0:0:27",  // Escape is reserved for cancelling recording
            "Custom:1:0:0:255", // unsupported virtual key
            "Custom:1:0:0:0",   // missing key
        ] {
            assert_eq!(parse_hotkey(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn hotkeys_are_recovered_from_their_registered_combination() {
        let f5 = Hotkey::F5.key_combo().unwrap();
        assert_eq!(Hotkey::from_combo(f5), Hotkey::F5);

        let custom = KeyCombo {
            ctrl: true,
            alt: true,
            shift: false,
            virtual_key: 0x4B,
        };
        assert_eq!(Hotkey::from_combo(custom), Hotkey::Custom(custom));
    }

    #[test]
    fn persistence_comparison_ignores_the_trigger_fields() {
        let mut settings = Settings {
            config: ClickConfig::default(),
            language: Some("en-US".to_owned()),
        };
        let original = settings.clone();
        settings.config.trigger_date = Some(Date::new(2099, 1, 1).unwrap());
        settings.config.trigger_time = Some(Time::new(1, 2).unwrap());
        assert!(settings.same_persisted(&original));

        settings.config.interval += 1;
        assert!(!settings.same_persisted(&original));
    }
}
