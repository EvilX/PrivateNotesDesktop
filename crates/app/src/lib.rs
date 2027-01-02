pub mod account;
pub mod app;
pub mod categories;
pub mod config;
pub mod dates;
pub mod dialogs;
pub mod dragging;
pub mod editor;
pub mod files;
pub mod home;
pub mod hotkeys;
mod hotkeys_page;
pub mod i18n;
pub mod links;
pub mod login;
pub mod notes;
pub mod online;
pub mod palette;
pub mod placement;
pub mod quick;
pub mod schedule;
pub mod secrets;
pub mod settings;
pub mod shares;
pub mod size;
pub mod tabs;
pub mod trash;
pub mod view_menu;
pub mod window;

pub const APP_ID: &str = "io.github.evilx.PrivateNotes";

/// Добавляется к заголовку своей версии заметки, если её изменили и на сервере.
pub fn conflict_suffix() -> &'static str {
    tr!("(conflict)", "(конфликт)")
}
