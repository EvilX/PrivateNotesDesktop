//! Тексты на двух языках рядом с местом, где они нужны.

use crate::config;
use gtk::glib;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Код языка и его название на нём самом. Первый — язык по умолчанию.
pub const LANGUAGES: [(&str, &str); 2] = [("en", "English"), ("ru", "Русский")];

static CURRENT: AtomicUsize = AtomicUsize::new(0);

const KEY: &str = "language";

pub fn lang() -> &'static str {
    LANGUAGES[index()].0
}

pub fn index() -> usize {
    CURRENT.load(Ordering::Relaxed)
}

/// Читает выбранный язык при запуске.
pub fn load() {
    let code = config::get(KEY).unwrap_or_default();
    let index = LANGUAGES.iter().position(|(c, _)| *c == code).unwrap_or(0);
    CURRENT.store(index, Ordering::Relaxed);
}

/// Запоминает язык. Уже открытые окна его не меняют.
pub fn set(index: usize) -> Result<(), glib::Error> {
    config::set(KEY, LANGUAGES[index].0)?;
    CURRENT.store(index, Ordering::Relaxed);
    Ok(())
}

#[macro_export]
macro_rules! tr {
    ($en:expr, $ru:expr) => {
        if $crate::i18n::lang() == "ru" { $ru } else { $en }
    };
}
