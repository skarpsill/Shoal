//! Embedded catalogs. Translate UI strings only, never device IDs, paths or tags.
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        OnceLock,
    },
};
use unicode_bidi::BidiInfo;

type Map = HashMap<String, String>;
struct Catalog {
    raw: Map,
    display: Map,
}
pub struct Language {
    pub code: &'static str,
    pub name: &'static str,
    data: &'static str,
    catalog: OnceLock<Catalog>,
}
macro_rules! language {
    ($code:literal,$name:literal) => {
        Language {
            code: $code,
            name: $name,
            data: include_str!(concat!("../assets/i18n/", $code, ".json")),
            catalog: OnceLock::new(),
        }
    };
}
pub static LANGUAGES: [Language; 7] = [
    language!("ru", "Русский"),
    language!("en", "English"),
    language!("zh-CN", "简体中文"),
    language!("es", "Español"),
    language!("fr", "Français"),
    language!("pt", "Português"),
    language!("ar", "العربية"),
];
static CURRENT: AtomicUsize = AtomicUsize::new(0);
pub fn decimal_point() -> &'static str {
    match current().code {
        "en" | "zh-CN" | "ar" => ".",
        _ => ",",
    }
}
pub fn current() -> &'static Language {
    &LANGUAGES[CURRENT.load(Ordering::Relaxed)]
}
pub fn set(code: &str) {
    if let Some(i) = LANGUAGES
        .iter()
        .position(|l| l.code.eq_ignore_ascii_case(code))
    {
        CURRENT.store(i, Ordering::Relaxed);
    }
}

// egui 0.38 shapes each fallback font run with HarfRust. Arabic words
// therefore need logical character order, but the words themselves need
// visual ordering relative to Latin abbreviations, numbers and spaces.
pub fn visual(value: &str) -> String {
    let arabic = |c: char| ('\u{600}'..='\u{6ff}').contains(&c);
    if !value.chars().any(arabic) {
        return value.to_owned();
    }
    let bidi = BidiInfo::new(value, None);
    let mut out = String::with_capacity(value.len());
    for p in &bidi.paragraphs {
        let line = bidi.reorder_line(p, p.range.clone());
        let mut word = Vec::new();
        for c in line.chars() {
            if arabic(c) && !c.is_numeric() {
                word.push(c)
            } else {
                out.extend(word.drain(..).rev());
                out.push(c)
            }
        }
        out.extend(word.into_iter().rev());
    }
    out
}
impl Language {
    pub fn preview(&self) -> String {
        let c = self.catalog();
        ["view.library.title", "view.now_playing.title"]
            .map(|k| c.display.get(k).unwrap_or(&c.raw[k]).as_str())
            .join("  ·  ")
    }

    fn catalog(&self) -> &Catalog {
        self.catalog.get_or_init(|| {
            let raw: Map = serde_json::from_str(self.data).expect("invalid embedded UI catalog");
            let display = raw
                .iter()
                .filter(|(_, v)| self.code == "ar" && !v.contains('{'))
                .map(|(k, v)| (k.clone(), visual(v)))
                .collect();
            Catalog { raw, display }
        })
    }
}
pub fn raw(key: &'static str) -> &'static str {
    current()
        .catalog()
        .raw
        .get(key)
        .or_else(|| LANGUAGES[1].catalog().raw.get(key))
        .map(String::as_str)
        .unwrap_or(key)
}
/// Text in logical order for terminal and other non-egui frontends.
pub use raw as t_logical;
pub fn t(key: &'static str) -> &'static str {
    current()
        .catalog()
        .display
        .get(key)
        .map(String::as_str)
        .unwrap_or_else(|| raw(key))
}
fn substitute(template: &str, args: &[(&str, String)]) -> String {
    let mut result = String::new();
    let mut tail = template;
    while let Some((before, rest)) = tail.split_once('{') {
        let Some((key, after)) = rest.split_once('}') else {
            break;
        };
        result.push_str(before);
        if let Some((_, val)) = args.iter().find(|(k, _)| *k == key) {
            result.push_str(val)
        } else {
            debug_assert!(false, "missing argument {key} in {template}");
            result.push_str(key)
        }
        tail = after;
    }
    result.push_str(tail);
    result
}
pub fn format(key: &'static str, args: &[(&str, String)]) -> String {
    let text = format_logical(key, args);
    if current().code == "ar" {
        visual(&text)
    } else {
        text
    }
}
pub fn format_logical(key: &'static str, args: &[(&str, String)]) -> String {
    substitute(raw(key), args)
}
#[macro_export]
macro_rules! tr {
 ($key:literal,$($name:ident=$value:expr),+ $(,)?)=>{$crate::i18n::format($key,&[$((stringify!($name),($value).to_string())),+])};
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalogs_match() {
        fn fields(v: &str) -> Vec<&str> {
            let mut keys: Vec<_> = v
                .split('{')
                .skip(1)
                .map(|s| s.split_once('}').unwrap().0)
                .collect();
            keys.sort();
            keys
        }
        let en = &LANGUAGES[1].catalog().raw;
        for lang in &LANGUAGES {
            let map = &lang.catalog().raw;
            assert_eq!(map.len(), en.len());
            for (k, v) in en {
                assert!(!map[k].is_empty());
                assert_eq!(fields(&map[k]), fields(v), "{} {k}", lang.code);
            }
        }
        assert_eq!(
            substitute("{a} {b}", &[("a", "{b}".into()), ("b", "2".into())]),
            "{b} 2"
        );
        assert!(visual("الصوت PCM 192").contains("PCM 192"));
    }
}
