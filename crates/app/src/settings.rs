//! Окно настроек.

use crate::{i18n, tr};
use adw::prelude::*;
use gtk::glib;

/// `changed` вызывается, когда выбран другой язык: окно нужно построить заново.
pub fn show(
    parent: &impl IsA<gtk::Widget>,
    changed: impl Fn() + Clone + 'static,
) -> adw::PreferencesDialog {
    let names: Vec<&str> = i18n::LANGUAGES.iter().map(|(_, name)| *name).collect();
    let language = adw::ComboRow::builder()
        .title(tr!("Language", "Язык"))
        .model(&gtk::StringList::new(&names))
        .selected(i18n::index() as u32)
        .build();
    let group = adw::PreferencesGroup::builder().title(tr!("Interface", "Интерфейс")).build();
    group.add(&language);
    let page = adw::PreferencesPage::new();
    page.add(&group);
    let dialog = adw::PreferencesDialog::builder().title(tr!("Settings", "Настройки")).build();
    dialog.add(&page);

    let weak = dialog.downgrade();
    language.connect_selected_notify(move |row| {
        let (Some(dialog), index) = (weak.upgrade(), row.selected() as usize) else { return };
        if index >= i18n::LANGUAGES.len() || index == i18n::index() {
            return;
        }
        if let Err(e) = i18n::set(index) {
            let text = tr!("Could not save the settings", "Не удалось сохранить настройки");
            dialog.add_toast(adw::Toast::new(&glib::markup_escape_text(&format!("{text}: {e}"))));
            row.set_selected(i18n::index() as u32);
            return;
        }
        // Список ещё закрывается, поэтому окно меняется чуть позже.
        let changed = changed.clone();
        glib::idle_add_local_once(move || {
            dialog.force_close();
            changed();
        });
    });
    dialog.present(Some(parent));
    dialog
}
