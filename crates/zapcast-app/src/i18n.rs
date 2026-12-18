//! UI language: Traditional Chinese (Taiwan) is the source text; English and
//! Simplified Chinese come from `i18n.tsv` (key, en, zh-CN). Keys are the
//! zh-TW strings themselves, so a missing row falls back to Traditional Chinese.
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    ZhTw = 0,
    En = 1,
    ZhCn = 2,
}

impl Lang {
    /// Settings code: "zh-TW", "en", "zh-CN".
    pub fn code(self) -> &'static str {
        match self {
            Lang::ZhTw => "zh-TW",
            Lang::En => "en",
            Lang::ZhCn => "zh-CN",
        }
    }

    pub fn from_code(c: &str) -> Option<Lang> {
        match c {
            "zh-TW" => Some(Lang::ZhTw),
            "en" => Some(Lang::En),
            "zh-CN" => Some(Lang::ZhCn),
            _ => None,
        }
    }

    /// Map a BCP-47 locale such as "zh-Hant-TW", "zh_CN" or "en-US".
    pub fn from_locale(loc: &str) -> Lang {
        let l = loc.to_ascii_lowercase().replace('_', "-");
        if !l.starts_with("zh") {
            return Lang::En;
        }
        if l.contains("hans") || l.contains("-cn") || l.contains("-sg") || l.contains("-my") {
            Lang::ZhCn
        } else {
            Lang::ZhTw
        }
    }

    pub fn system() -> Lang {
        sys_locale::get_locale().map(|l| Lang::from_locale(&l)).unwrap_or(Lang::En)
    }
}

static LANG: AtomicU8 = AtomicU8::new(0);

pub fn set(lang: Lang) {
    LANG.store(lang as u8, Ordering::Relaxed);
}

pub fn current() -> Lang {
    match LANG.load(Ordering::Relaxed) {
        1 => Lang::En,
        2 => Lang::ZhCn,
        _ => Lang::ZhTw,
    }
}

fn table() -> &'static HashMap<&'static str, (&'static str, &'static str)> {
    static T: OnceLock<HashMap<&'static str, (&'static str, &'static str)>> = OnceLock::new();
    T.get_or_init(|| {
        include_str!("i18n.tsv")
            .lines()
            .filter_map(|l| {
                let mut p = l.split('\t');
                Some((p.next()?, (p.next()?, p.next()?)))
            })
            .collect()
    })
}

/// Translate a fixed string.
pub fn t(key: &'static str) -> &'static str {
    match current() {
        Lang::ZhTw => key,
        lang => match table().get(key) {
            Some((en, cn)) => if lang == Lang::En { en } else { cn },
            None => key,
        },
    }
}

/// Translate a template and fill `{name}` placeholders.
pub fn tf(key: &'static str, args: &[(&str, &dyn Display)]) -> String {
    let mut s = t(key).to_string();
    for (k, v) in args {
        s = s.replace(&format!("{{{k}}}"), &v.to_string());
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_map_to_taiwan_or_mainland_wording() {
        assert_eq!(Lang::from_locale("zh-TW"), Lang::ZhTw);
        assert_eq!(Lang::from_locale("zh-Hant-HK"), Lang::ZhTw);
        assert_eq!(Lang::from_locale("zh_CN"), Lang::ZhCn);
        assert_eq!(Lang::from_locale("zh-Hans"), Lang::ZhCn);
        assert_eq!(Lang::from_locale("en-US"), Lang::En);
        assert_eq!(Lang::from_locale("ja-JP"), Lang::En);
    }

    #[test]
    fn every_row_has_three_columns_and_placeholders_match() {
        for l in include_str!("i18n.tsv").lines() {
            let cols: Vec<&str> = l.split('\t').collect();
            assert_eq!(cols.len(), 3, "{l}");
            let holes = |s: &str| {
                let mut v: Vec<String> = s.split('{').skip(1).filter_map(|p| p.split('}').next().map(String::from)).collect();
                v.sort();
                v
            };
            assert_eq!(holes(cols[0]), holes(cols[1]), "{l}");
            assert_eq!(holes(cols[0]), holes(cols[2]), "{l}");
        }
    }

    #[test]
    fn translate_and_fill() {
        set(Lang::En);
        assert_eq!(tf("投影到 {name}", &[("name", &"TV")]), "Cast to TV");
        set(Lang::ZhCn);
        assert_eq!(t("設定"), "设置");
        set(Lang::ZhTw);
        assert_eq!(t("設定"), "設定");
    }

    /// Every string literal passed to `t` or `tf` in this crate has a row, so no
    /// screen silently falls back to Traditional Chinese.
    #[test]
    fn every_ui_string_has_a_row() {
        let keys: std::collections::HashSet<&str> = include_str!("i18n.tsv").lines().filter_map(|l| l.split('\t').next()).collect();
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut missing = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap();
            for call in ["t(\"", "tf(\""] {
                for (at, _) in src.match_indices(call) {
                    let before = src[..at].chars().next_back();
                    if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let rest = &src[at + call.len()..];
                    let key = &rest[..rest.find('"').unwrap()];
                    if !keys.contains(key) {
                        missing.push(format!("{}: {key}", path.file_name().unwrap().to_string_lossy()));
                    }
                }
            }
        }
        assert!(missing.is_empty(), "rows missing from i18n.tsv:\n{}", missing.join("\n"));
    }
}
