//! Lightweight runtime locale resolution and bilingual (zh-CN / en-US) helpers.
use crate::config::Language;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Locale {
    Zh,
    En,
}

const LOCALE_ZH: u8 = 0;
const LOCALE_EN: u8 = 1;
static ACTIVE_LOCALE: AtomicU8 = AtomicU8::new(LOCALE_ZH);

/// Pure helper so language resolution can be tested deterministically across platforms.
pub fn resolve_lang_id(language: Language, primary_lang_id: u16) -> Locale {
    match language {
        Language::ZhCn => Locale::Zh,
        Language::EnUs => Locale::En,
        Language::System => {
            // Win32 LANG_CHINESE = 0x04 in the lower 10 bits of LANGID.
            if (primary_lang_id & 0x03ff) == 0x04 {
                Locale::Zh
            } else {
                Locale::En
            }
        }
    }
}

#[cfg(windows)]
extern "system" {
    fn GetUserDefaultUILanguage() -> u16;
}

pub fn resolve(language: Language) -> Locale {
    #[cfg(windows)]
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    #[cfg(not(windows))]
    let lang_id = 0x0804;
    resolve_lang_id(language, lang_id)
}

pub fn set_language(language: Language) -> Locale {
    let locale = resolve(language);
    set_locale(locale);
    locale
}

pub fn set_locale(locale: Locale) {
    let raw = match locale {
        Locale::Zh => LOCALE_ZH,
        Locale::En => LOCALE_EN,
    };
    ACTIVE_LOCALE.store(raw, Ordering::Relaxed);
}

pub fn current() -> Locale {
    match ACTIVE_LOCALE.load(Ordering::Relaxed) {
        LOCALE_EN => Locale::En,
        _ => Locale::Zh,
    }
}

pub fn tr<'a>(locale: Locale, zh: &'a str, en: &'a str) -> &'a str {
    match locale {
        Locale::Zh => zh,
        Locale::En => en,
    }
}

pub fn t<'a>(zh: &'a str, en: &'a str) -> &'a str {
    tr(current(), zh, en)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_lang_id_maps_chinese_and_non_chinese_locales() {
        assert_eq!(resolve_lang_id(Language::System, 0x0804), Locale::Zh); // zh-CN
        assert_eq!(resolve_lang_id(Language::System, 0x0404), Locale::Zh); // zh-TW
        assert_eq!(resolve_lang_id(Language::System, 0x0409), Locale::En); // en-US
        assert_eq!(resolve_lang_id(Language::System, 0x0411), Locale::En); // ja-JP -> En fallback
        assert_eq!(resolve_lang_id(Language::ZhCn, 0x0409), Locale::Zh);
        assert_eq!(resolve_lang_id(Language::EnUs, 0x0804), Locale::En);
    }

    #[test]
    fn tr_returns_exact_variant() {
        assert_eq!(tr(Locale::Zh, "设置", "Settings"), "设置");
        assert_eq!(tr(Locale::En, "设置", "Settings"), "Settings");
    }
}
