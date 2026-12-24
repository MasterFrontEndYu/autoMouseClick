use cpui::Locale;
use cpui::i18n::Translations;

pub const ZH_CN: &str = "zh-CN";
pub const EN_US: &str = "en-US";

/// The embedded message catalogs. The first language is the source language and the fallback.
pub fn translations() -> Translations {
    Translations::new()
        .add(ZH_CN, include_str!("../locales/zh-CN.ftl"))
        .add(EN_US, include_str!("../locales/en-US.ftl"))
        // The built-in Chinese locale uses a 24-hour clock. Keep the app's 12-hour clock with
        // its morning/afternoon labels when the language is Chinese.
        .locale(ZH_CN, chinese_locale())
}

fn chinese_locale() -> Locale {
    let mut locale = Locale::zh_cn();
    locale.twelve_hour_clock = true;
    locale
}

/// The name of the language the switch button will activate. Language names are always shown
/// in their own language.
pub fn switch_label() -> &'static str {
    if is_chinese() { "English" } else { "中文" }
}

pub fn other_language() -> &'static str {
    if is_chinese() { EN_US } else { ZH_CN }
}

pub(crate) fn is_chinese() -> bool {
    cpui::i18n::language().is_some_and(|tag| tag.starts_with("zh"))
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::{Mutex, MutexGuard};

    use super::*;

    static LANGUAGE_LOCK: Mutex<()> = Mutex::new(());

    /// Serializes tests that format localized text and pins the active language for their
    /// whole run, restoring a fresh catalog each time.
    pub(crate) struct LanguageGuard {
        _guard: MutexGuard<'static, ()>,
    }

    pub(crate) fn set(tag: &str) -> LanguageGuard {
        let guard = LANGUAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        translations().install();
        cpui::i18n::set_language(tag);
        LanguageGuard { _guard: guard }
    }

    pub(crate) fn english() -> LanguageGuard {
        set(EN_US)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogs_have_the_same_messages_and_variables() {
        assert_eq!(translations().check(), Vec::<String>::new());
    }
}
