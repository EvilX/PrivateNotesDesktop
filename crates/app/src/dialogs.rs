//! Небольшие диалоги и контекстные меню.

use crate::tr;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use private_notes_core::store::{Category, Id, check_place};

fn dialog(heading: &str, body: Option<&str>, ok: &str) -> adw::AlertDialog {
    let dialog = adw::AlertDialog::new(Some(heading), body);
    dialog.add_response("cancel", tr!("Cancel", "Отмена"));
    dialog.add_response("ok", ok);
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("cancel");
    dialog
}

fn on_ok(dialog: &adw::AlertDialog, action: impl Fn() + 'static) {
    dialog.connect_response(Some("ok"), move |_, _| action());
}

/// Спрашивает имя. Пустое подтвердить нельзя.
pub fn ask_name(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    initial: &str,
    action: impl Fn(&str) + 'static,
) {
    let entry = gtk::Entry::builder().text(initial).max_length(200).activates_default(true).build();
    entry.update_property(&[gtk::accessible::Property::Label(tr!("Name", "Название"))]);
    let dialog = dialog(heading, None, tr!("Save", "Сохранить"));
    dialog.set_extra_child(Some(&entry));
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    let check = {
        let dialog = dialog.downgrade();
        move |entry: &gtk::Entry| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.set_response_enabled("ok", !entry.text().trim().is_empty());
            }
        }
    };
    check(&entry);
    entry.connect_changed(check);
    dialog.set_focus(Some(&entry));
    on_ok(&dialog, move || action(entry.text().trim()));
    dialog.present(Some(parent));
}

pub fn confirm(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    body: &str,
    ok: &str,
    action: impl Fn() + 'static,
) {
    let dialog = dialog(heading, Some(body), ok);
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    on_ok(&dialog, action);
    dialog.present(Some(parent));
}

/// Полные имена категорий в порядке дерева: «Кухня / Техника».
pub fn category_paths(categories: &[Category]) -> Vec<(Id, String)> {
    fn add(all: &[Category], parent: Option<Id>, prefix: &str, out: &mut Vec<(Id, String)>) {
        for category in all.iter().filter(|c| c.parent == parent) {
            let path = format!("{prefix}{}", category.name);
            out.push((category.id, path.clone()));
            add(all, Some(category.id), &format!("{path} / "), out);
        }
    }
    let mut out = Vec::new();
    add(categories, None, "", &mut out);
    out
}

pub fn choose_category(
    parent: &impl IsA<gtk::Widget>,
    categories: &[Category],
    current: Option<Id>,
    action: impl Fn(Option<Id>) + 'static,
) {
    let mut options = vec![(None, tr!("No Category", "Без категории").to_owned())];
    options.extend(category_paths(categories).into_iter().map(|(id, path)| (Some(id), path)));
    choose_place(parent, tr!("Move Note", "Переместить заметку"), options, current, action);
}

/// Куда можно вложить категорию `id`.
pub fn choose_parent(
    parent: &impl IsA<gtk::Widget>,
    categories: &[Category],
    id: Id,
    action: impl Fn(Option<Id>) + 'static,
) {
    let mut options = vec![(None, tr!("Top Level", "Верхний уровень").to_owned())];
    let paths = category_paths(categories).into_iter();
    options.extend(
        paths
            .filter(|(target, _)| check_place(categories, id, Some(*target)).is_ok())
            .map(|(target, path)| (Some(target), path)),
    );
    let current = categories.iter().find(|c| c.id == id).and_then(|c| c.parent);
    let heading = tr!("Move Category", "Переместить категорию");
    choose_place(parent, heading, options, current, move |target| {
        // Тот же родитель — место среди соседей не меняется.
        if target != current {
            action(target);
        }
    });
}

fn choose_place(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    options: Vec<(Option<Id>, String)>,
    current: Option<Id>,
    action: impl Fn(Option<Id>) + 'static,
) {
    let names: Vec<&str> = options.iter().map(|(_, name)| name.as_str()).collect();
    let list = gtk::DropDown::from_strings(&names);
    list.set_selected(options.iter().position(|(id, _)| *id == current).unwrap_or(0) as u32);
    let dialog = dialog(heading, None, tr!("Move", "Переместить"));
    dialog.set_extra_child(Some(&list));
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    on_ok(&dialog, move || action(options[list.selected() as usize].0));
    dialog.present(Some(parent));
}

pub type MenuItem = (&'static str, bool, Box<dyn Fn()>);

/// Контекстное меню у точки `at` или, если её нет, под виджетом.
pub fn popup_menu(parent: &impl IsA<gtk::Widget>, at: Option<(f64, f64)>, items: Vec<MenuItem>) {
    let menu = gio::Menu::new();
    let actions = gio::SimpleActionGroup::new();
    for (i, (label, enabled, run)) in items.into_iter().enumerate() {
        let name = format!("item{i}");
        let action = gio::SimpleAction::new(&name, None);
        action.set_enabled(enabled);
        action.connect_activate(move |_, _| run());
        actions.add_action(&action);
        menu.append(Some(label), Some(&format!("context.{name}")));
    }
    let popover = gtk::PopoverMenu::from_model(Some(&menu));
    popover.insert_action_group("context", Some(&actions));
    popover.set_parent(parent);
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    if let Some((x, y)) = at {
        popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    }
    popover.connect_closed(|popover| {
        // Действие срабатывает после закрытия, поэтому меню убирается чуть позже.
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
}

/// Вызывает `open` по правому щелчку, клавише меню и Shift+F10.
pub fn on_context_menu(
    widget: &impl IsA<gtk::Widget>,
    open: impl Fn(Option<(f64, f64)>) + Clone + 'static,
) {
    let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
    let by_mouse = open.clone();
    click.connect_pressed(move |gesture, _, x, y| {
        gesture.set_state(gtk::EventSequenceState::Claimed);
        by_mouse(Some((x, y)));
    });
    widget.add_controller(click);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |_, key, _, state| {
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        if key == gdk::Key::Menu || (key == gdk::Key::F10 && shift) {
            open(None);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    widget.add_controller(keys);
}
