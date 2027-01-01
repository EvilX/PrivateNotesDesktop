//! Настройки этого компьютера. Лежат отдельно от базы: нужны до входа и остаются
//! после выхода из аккаунта.

use gtk::glib;
use std::path::PathBuf;

const GROUP: &str = "interface";

fn file() -> PathBuf {
    glib::user_config_dir().join("private-notes").join("settings.ini")
}

pub fn get(key: &str) -> Option<String> {
    let settings = glib::KeyFile::new();
    settings.load_from_file(file(), glib::KeyFileFlags::NONE).ok()?;
    settings.string(GROUP, key).ok().map(Into::into)
}

pub fn set(key: &str, value: &str) -> Result<(), glib::Error> {
    let settings = glib::KeyFile::new();
    let _ = settings.load_from_file(file(), glib::KeyFileFlags::KEEP_COMMENTS);
    settings.set_string(GROUP, key, value);
    if let Some(dir) = file().parent() {
        // Если каталог не создался, об этом скажет запись файла.
        let _ = std::fs::create_dir_all(dir);
    }
    settings.save_to_file(file())
}
