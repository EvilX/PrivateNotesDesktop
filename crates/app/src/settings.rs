//! Окно настроек.

use crate::online::toast;
use crate::palette::{self, PALETTES, Palette};
use crate::size::format_size;
use crate::{dates, files, hotkeys_page, i18n, quick, schedule, tr};
use adw::prelude::*;
use gtk::glib;
use private_notes_core::store::{self, Store};
use std::rc::Rc;

/// `store` нет в окне входа: там ещё нечего хранить. `changed` вызывается, когда выбран другой язык: окно нужно построить заново.
pub fn show(
    parent: &impl IsA<gtk::Widget>,
    store: Option<Rc<Store>>,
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
    let interval = adw::ComboRow::builder()
        .title(tr!("Check the Server", "Проверять сервер"))
        .subtitle(tr!(
            "Your changes are always sent right away",
            "Ваши правки всегда отправляются сразу"
        ))
        .model(&gtk::StringList::new(&[
            tr!("Manually", "Вручную"),
            tr!("Every 5 Minutes", "Раз в 5 минут"),
            tr!("Every 15 Minutes", "Раз в 15 минут"),
            tr!("Every 30 Minutes", "Раз в 30 минут"),
            tr!("Every Hour", "Раз в час"),
        ]))
        .selected(schedule::index() as u32)
        .build();
    let at_start = adw::SwitchRow::builder()
        .title(tr!("Synchronize at Startup", "Синхронизация при старте"))
        .active(schedule::at_start())
        .build();
    let sync =
        adw::PreferencesGroup::builder().title(tr!("Synchronization", "Синхронизация")).build();
    sync.add(&interval);
    sync.add(&at_start);
    page.add(&sync);
    let dialog = adw::PreferencesDialog::builder().title(tr!("Settings", "Настройки")).build();
    dialog.add(&page);
    if let Some(store) = store {
        page.add(&quick_notes(&dialog, &store));
        page.add(&cache(&dialog, store));
    }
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
    let weak = dialog.downgrade();
    interval.connect_selected_notify(move |row| {
        let (Some(dialog), index) = (weak.upgrade(), row.selected() as usize) else { return };
        if index >= schedule::MINUTES.len() || index == schedule::index() {
            return;
        }
        if let Err(e) = schedule::set(index) {
            not_saved(&dialog, &e);
            row.set_selected(schedule::index() as u32);
            return;
        }
        // В окне входа синхронизации ещё нет, и действия тоже.
        let _ = dialog.activate_action("win.reschedule", None);
    });
    let weak = dialog.downgrade();
    at_start.connect_active_notify(move |row| {
        let Some(dialog) = weak.upgrade().filter(|_| row.is_active() != schedule::at_start())
        else {
            return;
        };
        if let Err(e) = schedule::set_at_start(row.is_active()) {
            not_saved(&dialog, &e);
            row.set_active(schedule::at_start());
        }
    });
    dialog.present(Some(parent));
    dialog
}

pub fn not_saved(dialog: &adw::PreferencesDialog, e: &glib::Error) {
    let text = tr!("Could not save the settings", "Не удалось сохранить настройки");
    dialog.add_toast(adw::Toast::new(&glib::markup_escape_text(&format!("{text}: {e}"))));
}

fn quick_notes(dialog: &adw::PreferencesDialog, store: &Rc<Store>) -> adw::PreferencesGroup {
    let place = adw::ActionRow::builder()
        .title(tr!("Category for Quick Notes", "Категория для быстрых заметок"))
        .use_markup(false)
        .activatable(true)
        .build();
    place.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    let show =
        {
            let (place, store) = (place.downgrade(), store.clone());
            move || {
                let Some(row) = place.upgrade() else { return };
                let places = quick::places(&store).unwrap_or_default();
                let name = quick::place(&store, &places).map(|p| quick::place_name(&places, p));
                row.set_subtitle(&name.unwrap_or_else(|| {
                    tr!("Ask when saving", "Спросить при сохранении").to_owned()
                }));
            }
        };
    show();
    let (weak, store) = (dialog.downgrade(), store.clone());
    place.connect_activated(move |_| {
        let Some(dialog) = weak.upgrade() else { return };
        let (weak, show) = (weak.clone(), show.clone());
        quick::choose_place(&dialog, &store, move |chosen| match (chosen, weak.upgrade()) {
            (Ok(_), _) => show(),
            (Err(store::Error::NotFound), Some(dialog)) => {
                toast(&dialog, tr!("There are no projects yet", "Проектов ещё нет"));
            }
            (Err(e), Some(dialog)) => toast(&dialog, &e.to_string()),
            _ => {}
        });
    });
    let corner = adw::ComboRow::builder()
        .title(tr!("Quick Note Window", "Окно быстрых заметок"))
        .subtitle(tr!("Where to open it", "Где открывать"))
        .model(&gtk::StringList::new(&[
            tr!("Center", "По центру"),
            tr!("Top Left", "Слева сверху"),
            tr!("Top Right", "Справа сверху"),
            tr!("Bottom Left", "Слева снизу"),
            tr!("Bottom Right", "Справа снизу"),
        ]))
        .selected(quick::corner() as u32)
        .build();
    let weak = dialog.downgrade();
    corner.connect_selected_notify(move |row| {
        let (Some(dialog), index) = (weak.upgrade(), row.selected() as usize) else { return };
        if index >= quick::CORNERS.len() || index == quick::corner() {
            return;
        }
        if let Err(e) = quick::set_corner(index) {
            not_saved(&dialog, &e);
            row.set_selected(quick::corner() as u32);
        }
    });
    let group = adw::PreferencesGroup::builder()
        .title(tr!("Quick Notes", "Быстрые заметки"))
        .description(tr!(
            "Opened with the command private-notes --quick",
            "Открываются командой private-notes --quick"
        ))
        .build();
    group.add(&place);
    group.add(&corner);
    group
}

/// Сколько занимают скачанные файлы и кнопка, которая их удаляет.
fn cache(dialog: &adw::PreferencesDialog, store: Rc<Store>) -> adw::PreferencesGroup {
    let row = adw::ActionRow::builder()
        .title(tr!("File Cache", "Кэш файлов"))
        .subtitle(tr!(
            "Files are downloaded when you open them",
            "Файлы скачиваются, когда вы их открываете"
        ))
        .build();
    let size = gtk::Label::builder().css_classes(["dim-label", "numeric"]).build();
    let clear = gtk::Button::builder()
        .label(tr!("Clear Cache", "Очистить кэш"))
        .valign(gtk::Align::Center)
        .build();
    row.add_suffix(&size);
    row.add_suffix(&clear);
    let count = {
        let (size, store, clear) = (size.clone(), store.clone(), clear.downgrade());
        move || {
            let bytes =
                store.images_size().unwrap_or_default() + files::cache_size(&files::cache_dir());
            size.set_label(&format_size(bytes));
            if let Some(clear) = clear.upgrade() {
                clear.set_sensitive(bytes > 0);
            }
        }
    };
    count();
    let weak = dialog.downgrade();
    clear.connect_clicked(move |_| {
        let images = store.clear_images().map_err(|e| e.to_string());
        let others = files::clear_cache(&files::cache_dir()).map_err(|e| e.to_string());
        if let (Err(e), Some(dialog)) = (images.and(others), weak.upgrade()) {
            let text = tr!("Could not clear the cache", "Не удалось очистить кэш");
            toast(&dialog, &format!("{text}: {e}"));
        }
        count();
    });
    let group = adw::PreferencesGroup::new();
    group.add(&row);
    group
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
