//! 多语言国际化（i18n）模块。
//!
//! - 默认跟随 Windows 系统的用户界面语言（`GetUserDefaultUILanguage`）。
//! - 所有 UI 文案集中维护在 `table.rs`，支持命名占位符 `{name}` 以兼容中英文语序差异。
//! - 扩展新语言只需：1) 在 `Lang` 和 `LANGS` 新增条目；2) 在 `table.rs` 补齐对应列。

use std::sync::atomic::{AtomicUsize, Ordering};

pub mod font;
mod table;

pub use table::Tr;

/// 声明翻译表宏：生成 `Tr` 枚举及其多语言查表方法。
macro_rules! strings {
    ($($key:ident => $($lang:ident: $text:literal),+ $(,)? ;)*) => {
        #[allow(clippy::enum_variant_names)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Tr {
            $($key),*
        }

        impl Tr {
            #[cfg(test)]
            pub const ALL: &'static [Tr] = &[$(Tr::$key),*];

            #[cfg(test)]
            pub fn key_name(self) -> &'static str {
                match self {
                    $(Tr::$key => stringify!($key)),*
                }
            }

            pub fn translations(self) -> &'static [($crate::i18n::Lang, &'static str)] {
                match self {
                    $(Tr::$key => &[$(($crate::i18n::Lang::$lang, $text)),*]),*
                }
            }

            pub fn text_in(self, lang: $crate::i18n::Lang) -> &'static str {
                $crate::i18n::lookup(self.translations(), lang)
            }

            pub fn text(self) -> &'static str {
                self.text_in($crate::i18n::Lang::current())
            }
        }
    };
}
pub(crate) use strings;

/// 获取静态翻译文案（无占位符）。
macro_rules! tr {
    ($key:ident) => {
        $crate::i18n::Tr::$key.text()
    };
}
pub(crate) use tr;

/// 获取带命名占位符的翻译文案，例如 `trf!(QuotaUsage, used = "1.2 GB", limit = "5 GB")`。
macro_rules! trf {
    ($key:ident, lang: $lang:expr, $($name:ident = $value:expr),+ $(,)?) => {{
        let template = $crate::i18n::Tr::$key.text_in($lang);
        $crate::i18n::fill(template, &[$((stringify!($name), &$value.to_string())),+])
    }};
    ($key:ident, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::i18n::fill(
            $crate::i18n::Tr::$key.text(),
            &[$((stringify!($name), &$value.to_string())),+],
        )
    };
}
pub(crate) use trf;

/// 支持的界面语言枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    EnUs,
    ZhCn,
}

/// 语言元数据，用于语言切换器、设置持久化与系统语言自动识别。
pub struct LangInfo {
    pub lang: Lang,
    pub id: &'static str,
    pub native_label: &'static str,
    pub aliases: &'static [&'static str],
    /// Win32 主语言 ID（LANGID 低 10 位）。
    pub windows_primary: &'static [u16],
    /// 排除的完整 LANGID（如繁体中文地区不强行映射为简体中文）。
    pub windows_excluded: &'static [u16],
}

pub static LANGS: &[LangInfo] = &[
    LangInfo {
        lang: Lang::EnUs,
        id: "en-US",
        native_label: "English",
        aliases: &["en", "en-us", "en-gb", "english"],
        windows_primary: &[],
        windows_excluded: &[],
    },
    LangInfo {
        lang: Lang::ZhCn,
        id: "zh-CN",
        native_label: "简体中文",
        aliases: &["zh", "zh-cn", "zh-hans", "chinese"],
        windows_primary: &[0x04],
        windows_excluded: &[0x0404, 0x0C04, 0x1404],
    },
];

static ACTIVE_LANG_IDX: AtomicUsize = AtomicUsize::new(0);

impl Lang {
    pub const ALL: &'static [Lang] = &[Lang::ZhCn, Lang::EnUs];

    fn index(self) -> usize {
        LANGS.iter().position(|info| info.lang == self).unwrap_or(0)
    }

    pub fn info(self) -> &'static LangInfo {
        LANGS
            .iter()
            .find(|info| info.lang == self)
            .unwrap_or(&LANGS[0])
    }

    pub fn id(self) -> &'static str {
        self.info().id
    }

    pub fn native_label(self) -> &'static str {
        self.info().native_label
    }

    pub fn from_id(id: &str) -> Option<Lang> {
        let norm = id.trim().to_ascii_lowercase();
        LANGS
            .iter()
            .find(|info| {
                info.id.eq_ignore_ascii_case(&norm) || info.aliases.contains(&norm.as_str())
            })
            .map(|info| info.lang)
    }

    pub fn current() -> Lang {
        LANGS
            .get(ACTIVE_LANG_IDX.load(Ordering::Relaxed))
            .map_or(Lang::EnUs, |info| info.lang)
    }

    pub fn set(self) {
        ACTIVE_LANG_IDX.store(self.index(), Ordering::Relaxed);
    }

    /// 根据设置值解析目标语言；`"auto"` 或空值自动跟随操作系统语言。
    pub fn resolve(setting: &str) -> Lang {
        let s = setting.trim();
        if s.is_empty() || s.eq_ignore_ascii_case("auto") || s.eq_ignore_ascii_case("system") {
            return Self::detect_system();
        }
        Self::from_id(s).unwrap_or_else(Self::detect_system)
    }

    /// 自动获取当前电脑的界面语言。
    pub fn detect_system() -> Lang {
        Self::from_windows_lang_id(system_ui_language_id())
    }

    pub fn from_windows_lang_id(lang_id: u16) -> Lang {
        let primary = lang_id & 0x03FF;
        LANGS
            .iter()
            .find(|info| {
                info.windows_primary.contains(&primary) && !info.windows_excluded.contains(&lang_id)
            })
            .map_or(Lang::EnUs, |info| info.lang)
    }
}

pub fn apply_language_setting(setting: &str) {
    Lang::set(Lang::resolve(setting));
}

pub fn lookup(translations: &'static [(Lang, &'static str)], lang: Lang) -> &'static str {
    translations
        .iter()
        .find(|(l, _)| *l == lang)
        .or_else(|| translations.iter().find(|(l, _)| *l == Lang::EnUs))
        .or_else(|| translations.first())
        .map_or("", |(_, t)| *t)
}

pub fn fill(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    loop {
        let Some(open) = rest.find('{') else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push('{');
            rest = after;
            continue;
        };
        let key = &after[..close];
        if let Some((_, val)) = args.iter().find(|(k, _)| *k == key) {
            out.push_str(val);
        } else {
            out.push('{');
            out.push_str(key);
            out.push('}');
        }
        rest = &after[close + 1..];
    }
    out
}

#[cfg(windows)]
fn system_ui_language_id() -> u16 {
    unsafe extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    unsafe { GetUserDefaultUILanguage() }
}

#[cfg(not(windows))]
fn system_ui_language_id() -> u16 {
    0x0409
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn extract_placeholders(s: &str) -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        let mut rest = s;
        while let Some(open) = rest.find('{') {
            let after = &rest[open + 1..];
            if let Some(close) = after.find('}') {
                set.insert(after[..close].to_string());
                rest = &after[close + 1..];
            } else {
                break;
            }
        }
        set
    }

    #[test]
    fn every_key_has_all_translations_and_matching_placeholders() {
        for &key in Tr::ALL {
            let en = key.text_in(Lang::EnUs);
            assert!(!en.is_empty(), "empty English text for {}", key.key_name());
            let en_ph = extract_placeholders(en);

            for &lang in Lang::ALL {
                let has = key.translations().iter().any(|(l, _)| *l == lang);
                assert!(has, "missing {:?} translation for {}", lang, key.key_name());
                let text = key.text_in(lang);
                assert!(
                    !text.is_empty(),
                    "empty {:?} text for {}",
                    lang,
                    key.key_name()
                );
                assert_eq!(
                    extract_placeholders(text),
                    en_ph,
                    "placeholder mismatch for {} in {:?}",
                    key.key_name(),
                    lang
                );
            }
        }
    }

    #[test]
    fn detects_windows_lang_ids_accurately() {
        assert_eq!(Lang::from_windows_lang_id(0x0804), Lang::ZhCn); // zh-CN
        assert_eq!(Lang::from_windows_lang_id(0x1004), Lang::ZhCn); // zh-SG
        assert_eq!(Lang::from_windows_lang_id(0x0409), Lang::EnUs); // en-US
        assert_eq!(Lang::from_windows_lang_id(0x0411), Lang::EnUs); // ja-JP fallback
    }
}
