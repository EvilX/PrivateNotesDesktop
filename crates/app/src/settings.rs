//! Окно настроек.

use crate::palette::{self, PALETTES, Palette};
use crate::{dates, hotkeys_page, i18n, tr};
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
    let time = adw::ComboRow::builder()
        .title(tr!("Time Format", "Формат времени"))
        .model(&gtk::StringList::new(&[
            tr!("As in the System", "Как в системе"),
            tr!("24-Hour", "24 часа"),
            tr!("12-Hour", "12 часов"),
        ]))
        .selected(dates::index() as u32)
        .build();
    group.add(&time);
    let page = adw::PreferencesPage::builder()
        .title(tr!("General", "Общие"))
        .icon_name("preferences-system-symbolic")
        .build();
    page.add(&group);
    let dialog = adw::PreferencesDialog::builder().title(tr!("Settings", "Настройки")).build();
    dialog.add(&page);
    dialog.add(&appearance(&dialog));
    dialog.add(&hotkeys_page::build(&dialog));

    let weak = dialog.downgrade();
    language.connect_selected_notify(move |row| {
        let (Some(dialog), index) = (weak.upgrade(), row.selected() as usize) else { return };
        if index >= i18n::LANGUAGES.len() || index == i18n::index() {
            return;
        }
        if let Err(e) = i18n::set(index) {
            not_saved(&dialog, &e);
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
    let weak = dialog.downgrade();
    time.connect_selected_notify(move |row| {
        let (Some(dialog), index) = (weak.upgrade(), row.selected() as usize) else { return };
        if index >= dates::FORMATS.len() || index == dates::index() {
            return;
        }
        if let Err(e) = dates::set(index) {
            not_saved(&dialog, &e);
            row.set_selected(dates::index() as u32);
            return;
        }
        // В окне входа дат нет, и действия тоже.
        let _ = dialog.activate_action("win.redraw-dates", None);
    });
    dialog.present(Some(parent));
    dialog
}

pub fn not_saved(dialog: &adw::PreferencesDialog, e: &glib::Error) {
    let text = tr!("Could not save the settings", "Не удалось сохранить настройки");
    dialog.add_toast(adw::Toast::new(&glib::markup_escape_text(&format!("{text}: {e}"))));
}

fn appearance(dialog: &adw::PreferencesDialog) -> adw::PreferencesPage {
    let cards = gtk::FlowBox::builder()
        .css_classes(["palettes"])
        .selection_mode(gtk::SelectionMode::Browse)
        .homogeneous(true)
        .min_children_per_line(2)
        .max_children_per_line(3)
        .column_spacing(6)
        .row_spacing(6)
        .build();
    let title = tr!("Palette", "Палитра");
    cards.update_property(&[gtk::accessible::Property::Label(title)]);
    for palette in &PALETTES {
        let child = gtk::FlowBoxChild::builder().child(&card(palette)).build();
        child.update_property(&[gtk::accessible::Property::Label(palette.name)]);
        cards.append(&child);
    }
    let select = |cards: &gtk::FlowBox| {
        if let Some(child) = cards.child_at_index(palette::index() as i32) {
            cards.select_child(&child);
        }
    };
    select(&cards);
    let weak = dialog.downgrade();
    cards.connect_selected_children_changed(move |cards| {
        let chosen = cards.selected_children().first().map(|child| child.index() as usize);
        let Some(index) = chosen.filter(|index| *index != palette::index()) else { return };
        if let Err(e) = palette::set(index) {
            if let Some(dialog) = weak.upgrade() {
                not_saved(&dialog, &e);
            }
            select(cards);
        }
    });
    let group = adw::PreferencesGroup::builder().title(title).build();
    group.add(&cards);
    let page = adw::PreferencesPage::builder()
        .title(tr!("Appearance", "Внешний вид"))
        .icon_name("preferences-desktop-appearance-symbolic")
        .build();
    page.add(&group);
    page
}

/// Образец: название, текст и шесть цветов.
fn card(palette: &Palette) -> gtk::Widget {
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .css_classes(["palette", &format!("palette-{}", palette.id)])
        .build();
    let name = gtk::Label::builder().label(palette.name).xalign(0.0).css_classes(["heading"]);
    card.append(&name.build());
    let sample = tr!(
        "The quick brown
fox jumps over
the lazy dog",
        "Съешь ещё этих
мягких булок
да выпей чаю"
    );
    let sample = gtk::Label::builder().label(sample).xalign(0.0).css_classes(["monospace"]);
    card.append(&sample.build());
    let colors = gtk::Box::builder().spacing(4).homogeneous(true).build();
    for i in 0..palette.light.colors.len() {
        let classes = ["swatch".to_owned(), format!("swatch-{i}")];
        colors.append(&gtk::Box::builder().css_classes(classes).hexpand(true).build());
    }
    card.append(&colors);

    let check = gtk::Image::builder()
        .icon_name("object-select-symbolic")
        .css_classes(["palette-check"])
        .halign(gtk::Align::End)
        .valign(gtk::Align::Start)
        .margin_top(10)
        .margin_end(10)
        .build();
    let overlay = gtk::Overlay::builder().child(&card).build();
    overlay.add_overlay(&check);
    overlay.upcast()
}
