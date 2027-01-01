//! Тексты на двух языках рядом с местом, где они нужны.

use std::sync::OnceLock;

/// Язык по значениям переменных окружения, от важной к менее важной.
pub fn pick<'a>(values: impl IntoIterator<Item = &'a str>) -> &'static str {
    let first = values.into_iter().find(|v| !v.is_empty()).unwrap_or("");
    let first = first.split([':', '_', '.', '@']).next().unwrap_or("");
    if first == "ru" { "ru" } else { "en" }
}

pub fn lang() -> &'static str {
    static LANG: OnceLock<&str> = OnceLock::new();
    LANG.get_or_init(|| {
        let values = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
            .map(|name| std::env::var(name).unwrap_or_default());
        pick(values.iter().map(String::as_str))
    })
}

#[macro_export]
macro_rules! tr {
    ($en:expr, $ru:expr) => {
        if $crate::i18n::lang() == "ru" { $ru } else { $en }
    };
}
