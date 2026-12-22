//! User-facing copy shared by the headless tray host and egui.
//! Keep identifiers, commands, stored metadata and log entries language independent.
use std::{borrow::Cow, collections::BTreeMap, sync::LazyLock};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    #[default]
    Russian,
    English,
    Chinese,
    Persian,
}

#[derive(Debug)]
struct Entry {
    source: &'static str,
    english: &'static str,
    chinese: &'static str,
    persian: &'static str,
}

const TABLE: &str = include_str!("strings.tsv");

/// Group by initial character and try longer phrases before short labels
/// such as "Запись". Dynamic values between phrases are copied verbatim.
static STRINGS: LazyLock<BTreeMap<char, Vec<Entry>>> = LazyLock::new(|| {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for row in TABLE.lines() {
        let mut cols = row.split('\t');
        if let (Some(source), Some(english), Some(chinese), Some(persian), None) =
            (cols.next(), cols.next(), cols.next(), cols.next(), cols.next())
            && let Some(c) = source.chars().next()
        {
            groups.entry(c).or_default().push(Entry { source, english, chinese, persian });
        }
    }
    for entries in groups.values_mut() {
        entries.sort_unstable_by_key(|r| std::cmp::Reverse(r.source.len()));
    }
    groups
});

impl Language {
    pub const OPTIONS: [(&'static str, &'static str); 4] =
        [("ru", "Русский"), ("en", "English"), ("zh-CN", "简体中文"), ("fa", "فارسی")];

    #[must_use]
    pub fn from_code(code: &str) -> Self {
        match code {
            "en" => Self::English,
            "zh-CN" => Self::Chinese,
            "fa" => Self::Persian,
            _ => Self::Russian,
        }
    }
    #[must_use]
    pub const fn rtl(self) -> bool {
        matches!(self, Self::Persian)
    }

    /// Also used by the Win32 host to identify the overlay during a language change.
    #[must_use]
    pub fn overlay_title(self) -> Cow<'static, str> {
        self.text("VOID · Оверлей")
    }

    #[must_use]
    pub fn text(self, s: &str) -> Cow<'_, str> {
        if self == Self::Russian || !s.contains(|c: char| matches!(c, 'А'..='я' | 'ё' | 'Ё')) {
            return Cow::Borrowed(s);
        }
        let mut output = String::new();
        let mut rest = s;
        let mut boundary = true;
        while let Some(c) = rest.chars().next() {
            // A technical message can include a Windows path after the caption.
            // Its folder names may be identical to labels (e.g. "Видео").
            if boundary
                && (rest.starts_with(r"\\")
                    || c.is_ascii_alphabetic()
                        && matches!(rest.as_bytes(), [_, b':', b'\\' | b'/', ..]))
            {
                let end = rest.find(" · ").unwrap_or(rest.len());
                let (path, tail) = rest.split_at(end);
                output.push_str(path);
                rest = tail;
                boundary = true;
                continue;
            }
            if boundary
                && let Some(entry) = STRINGS.get(&c).into_iter().flatten().find(|r| {
                    rest.strip_prefix(r.source)
                        .is_some_and(|tail| !tail.starts_with(char::is_alphabetic))
                })
            {
                let translation = match self {
                    Self::Russian => entry.source,
                    Self::English => entry.english,
                    Self::Chinese => entry.chinese,
                    Self::Persian => entry.persian,
                };
                if entry.source == s {
                    return Cow::Borrowed(translation);
                }
                output.push_str(translation);
                rest = rest.strip_prefix(entry.source).unwrap_or_default();
                if self == Self::Chinese && rest == "." {
                    output.push('。');
                    break;
                }
                boundary = false;
                continue;
            }
            output.push(c);
            boundary = !c.is_alphabetic();
            rest = rest.strip_prefix(c).unwrap_or_default();
        }
        Cow::Owned(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;

    #[test]
    fn complete_and_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for row in TABLE.lines() {
            let columns = row.split('\t').collect::<Vec<_>>();
            assert_eq!(columns.len(), 4, "{row}");
            let key = columns.first().unwrap();
            assert!(seen.insert(*key), "duplicate {key}");
            assert!(columns.iter().all(|s| !s.trim().is_empty()), "{row}");
            for ((code, _), target) in Language::OPTIONS.into_iter().zip(columns.iter()) {
                assert_eq!(Language::from_code(code).text(key), *target, "{key} in {code}");
                for slot in ["%key%", "%seconds%", "%exe%", "%duration%"] {
                    assert_eq!(
                        key.matches(slot).count(),
                        target.matches(slot).count(),
                        "placeholder {slot} changed in {code}: {key}"
                    );
                }
            }
        }
    }
    #[test]
    fn language_preference_roundtrips_with_legacy_profiles() {
        let (old, _) =
            Settings::from_profile(br#"{"source":"m:123","notifications":false}"#).unwrap();
        assert_eq!(old.language, "ru");
        for (code, _) in Language::OPTIONS {
            let mut cfg = old.clone();
            cfg.language = code.to_owned();
            let (loaded, _) = Settings::from_profile(&serde_json::to_vec(&cfg).unwrap()).unwrap();
            assert_eq!(loaded.language, code);
            assert_eq!(loaded.source, old.source);
            assert!(!loaded.notifications);
        }
        let (bad, changed) =
            Settings::from_profile(br#"{"language":null,"notifications":true}"#).unwrap();
        assert!(changed);
        assert_eq!(bad.language, "ru");
    }
    #[test]
    fn overlay_titles_are_distinct_and_fit_the_native_window_buffer() {
        let mut titles = std::collections::BTreeSet::new();
        for (code, _) in Language::OPTIONS {
            let title = Language::from_code(code).overlay_title();
            assert!(title.encode_utf16().count() < 64);
            assert!(!title.contains('\0'));
            assert!(titles.insert(title));
        }
    }

    #[test]
    fn dynamic_captions_keep_values_and_shortcuts() {
        assert_eq!(Language::English.text("Сохранить клип · PgDn"), "Save clip · PgDn");
        assert_eq!(
            Language::Chinese.text("Авто · 1080p60 · 20 Мбит/с"),
            "自动 · 1080p60 · 20 Mbps"
        );
        assert_eq!(Language::Persian.text("Клип сохранён"), "کلیپ ذخیره شد");
        assert_eq!(
            Language::English.text(r"Нет файла D:\Захват\Видео\Запись.mp4"),
            r"File missing D:\Захват\Видео\Запись.mp4"
        );
        assert_eq!(
            Language::Chinese.text("Проверьте драйвер или выберите «Авто»."),
            "请检查驱动程序或选择自动。"
        );
    }
}
