//! Тексты на двух языках рядом с местом, где они нужны.

use gtk::glib;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Код языка и его название на нём самом. Первый — язык по умолчанию.
pub const LANGUAGES: [(&str, &str); 2] = [("en", "English"), ("ru", "Русский")];

static CURRENT: AtomicUsize = AtomicUsize::new(0);

const GROUP: &str = "interface";
const KEY: &str = "language";

/// Отдельно от базы: язык нужен до входа и остаётся после выхода из аккаунта.
fn file() -> PathBuf {
    glib::user_config_dir().join("private-notes").join("settings.ini")
}

pub fn lang() -> &'static str {
    LANGUAGES[index()].0
}

pub fn index() -> usize {
    CURRENT.load(Ordering::Relaxed)
}

/// Читает выбранный язык при запуске.
pub fn load() {
    let settings = glib::KeyFile::new();
    let _ = settings.load_from_file(file(), glib::KeyFileFlags::NONE);
    let code = settings.string(GROUP, KEY).unwrap_or_default();
    let index = LANGUAGES.iter().position(|(c, _)| *c == code).unwrap_or(0);
    CURRENT.store(index, Ordering::Relaxed);
}

/// Запоминает язык. Уже открытые окна его не меняют.
pub fn set(index: usize) -> Result<(), glib::Error> {
    let settings = glib::KeyFile::new();
    let _ = settings.load_from_file(file(), glib::KeyFileFlags::KEEP_COMMENTS);
    settings.set_string(GROUP, KEY, LANGUAGES[index].0);
    if let Some(dir) = file().parent() {
        // Если каталог не создался, об этом скажет запись файла.
        let _ = std::fs::create_dir_all(dir);
    }
    settings.save_to_file(file())?;
    CURRENT.store(index, Ordering::Relaxed);
    Ok(())
}

#[macro_export]
macro_rules! tr {
    ($en:expr, $ru:expr) => {
        if $crate::i18n::lang() == "ru" { $ru } else { $en }
    };
}
