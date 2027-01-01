//! Небольшие диалоги и контекстные меню.

use crate::online::row;
use crate::tabs::color_dot;
use crate::tr;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use private_notes_core::store::{Category, Id, NoteInfo, Project, Store, check_place};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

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
    let entry = name_entry(initial);
    name_dialog(parent, heading, &entry, &entry, move |name| action(name));
}

/// Цвета проектов, как в веб-клиенте.
pub const COLORS: [&str; 9] = [
    "#1C71D8", "#2190A4", "#3A944A", "#C88800", "#ED5B00", "#E62D42", "#D56199", "#9141AC",
    "#6F8396",
];

/// Спрашивает имя и цвет проекта. Без `current` — для нового.
pub fn ask_project(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    current: Option<(&str, &str)>,
    action: impl Fn(&str, &str) + 'static,
) {
    let (name, color) = current.unwrap_or(("", COLORS[0]));
    let color = color.to_uppercase();
    let mut colors: Vec<String> = COLORS.iter().map(|c| (*c).to_owned()).collect();
    if !colors.contains(&color) {
        colors.insert(0, color.clone());
    }
    let entry = name_entry(name);
    let palette = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .max_children_per_line(5)
        .min_children_per_line(5)
        .css_classes(["colors"])
        .build();
    palette.update_property(&[gtk::accessible::Property::Label(tr!("Color", "Цвет"))]);
    let chosen = Rc::new(RefCell::new(color.clone()));
    let mut group: Option<gtk::ToggleButton> = None;
    for value in colors {
        let Ok(rgba) = gdk::RGBA::parse(&value) else { continue };
        let button = gtk::ToggleButton::builder()
            .child(&color_dot(rgba, 22))
            .tooltip_text(&value)
            .active(value == color)
            .halign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        button.update_property(&[gtk::accessible::Property::Label(&value)]);
        button.set_group(group.as_ref());
        let chosen = chosen.clone();
        button.connect_toggled(move |button| {
            if button.is_active() {
                chosen.replace(value.clone());
            }
        });
        let child = gtk::FlowBoxChild::builder().child(&button).focusable(false).build();
        palette.append(&child);
        group = Some(button);
    }
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.append(&entry);
    content.append(&palette);
    name_dialog(parent, heading, &entry, &content, move |name| action(name, &chosen.borrow()));
}

fn name_entry(initial: &str) -> gtk::Entry {
    let entry = gtk::Entry::builder().text(initial).max_length(200).activates_default(true).build();
    entry.update_property(&[gtk::accessible::Property::Label(tr!("Name", "Название"))]);
    entry
}

fn name_dialog(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    entry: &gtk::Entry,
    content: &impl IsA<gtk::Widget>,
    action: impl Fn(&str) + 'static,
) {
    let dialog = dialog(heading, None, tr!("Save", "Сохранить"));
    dialog.set_extra_child(Some(content));
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    let check = {
        let dialog = dialog.downgrade();
        move |entry: &gtk::Entry| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.set_response_enabled("ok", !entry.text().trim().is_empty());
            }
        }
    };
    check(entry);
    entry.connect_changed(check);
    dialog.set_focus(Some(entry));
    let entry = entry.clone();
    on_ok(&dialog, move || action(entry.text().trim()));
    dialog.present(Some(parent));
}

/// Вопрос о действии, которое можно отменить.
pub fn ask(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    body: &str,
    ok: &str,
    action: impl Fn() + 'static,
) {
    let dialog = dialog(heading, Some(body), ok);
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    on_ok(&dialog, action);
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

/// Категории с полными именами, первой идёт «Без категории».
type Places = Vec<(Option<Id>, String)>;

/// Спрашивает проект и категорию в нём. `places` — все проекты с их категориями.
pub fn choose_note_place(
    parent: &impl IsA<gtk::Widget>,
    (heading, ok): (&str, &str),
    places: Vec<(Project, Vec<Category>)>,
    (project, category): (Id, Option<Id>),
    action: impl Fn(Id, Option<Id>) + 'static,
) {
    let names: Vec<&str> = places.iter().map(|(project, _)| project.name.as_str()).collect();
    let projects = adw::ComboRow::builder()
        .title(tr!("Project", "Проект"))
        .model(&gtk::StringList::new(&names))
        .build();
    let categories = adw::ComboRow::builder().title(tr!("Category", "Категория")).build();
    let options: Rc<Vec<(Id, Places)>> = Rc::new(
        places
            .iter()
            .map(|(project, categories)| {
                let mut options = vec![(None, tr!("No Category", "Без категории").to_owned())];
                let paths = category_paths(categories).into_iter();
                options.extend(paths.map(|(id, path)| (Some(id), path)));
                (project.id, options)
            })
            .collect(),
    );
    let fill = {
        let (options, categories) = (options.clone(), categories.clone());
        move |row: &adw::ComboRow| {
            let Some((id, options)) = options.get(row.selected() as usize) else { return };
            let names: Vec<&str> = options.iter().map(|(_, name)| name.as_str()).collect();
            categories.set_model(Some(&gtk::StringList::new(&names)));
            let current = options.iter().position(|(c, _)| *id == project && *c == category);
            categories.set_selected(current.unwrap_or(0) as u32);
        }
    };
    projects.set_selected(options.iter().position(|(id, _)| *id == project).unwrap_or(0) as u32);
    fill(&projects);
    projects.connect_selected_notify(fill);
    let group = adw::PreferencesGroup::new();
    group.add(&projects);
    group.add(&categories);
    let dialog = dialog(heading, None, ok);
    dialog.set_extra_child(Some(&group));
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    on_ok(&dialog, move || {
        let Some((project, options)) = options.get(projects.selected() as usize) else { return };
        if let Some((category, _)) = options.get(categories.selected() as usize) {
            action(*project, *category);
        }
    });
    dialog.present(Some(parent));
}

/// Сколько заметок показывать: остальные находит поиск.
const CHOICES: usize = 100;

/// Спрашивает заметку из всех проектов: недавнюю или найденную. `action` получает её
/// id на сервере; заметок, которых там ещё нет, в списке не бывает.
pub fn choose_note(
    parent: &impl IsA<gtk::Widget>,
    store: &Rc<Store>,
    heading: &str,
    ok: &str,
    hint: Option<&str>,
    exclude: Option<Id>,
    action: impl Fn(Id) + 'static,
) {
    let dialog = dialog(heading, hint, ok);
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    dialog.set_response_enabled("ok", false);
    let placeholder = tr!("Search", "Поиск");
    let search = gtk::SearchEntry::builder().placeholder_text(placeholder).build();
    search.update_property(&[gtk::accessible::Property::Label(placeholder)]);
    let list =
        gtk::ListBox::builder().css_classes(["boxed-list"]).valign(gtk::Align::Start).build();
    list.set_placeholder(Some(
        &gtk::Label::builder()
            .label(tr!("Nothing found", "Ничего не найдено"))
            .margin_top(18)
            .margin_bottom(18)
            .css_classes(["dim-label"])
            .build(),
    ));
    let names: HashMap<Id, String> =
        store.projects().unwrap_or_default().into_iter().map(|p| (p.id, p.name)).collect();
    let found: Rc<RefCell<Vec<Id>>> = Rc::default();
    let fill = {
        let (store, list, found) = (store.clone(), list.clone(), found.clone());
        move |query: &str| {
            let notes: Vec<NoteInfo> = match query.trim() {
                "" => store.recent(CHOICES as u32 + 1),
                query => store.search(query),
            }
            .unwrap_or_default();
            let notes = notes.into_iter().filter(|note| Some(note.id) != exclude);
            let known = notes.filter_map(|note| Some((store.server_note(note.id).ok()??, note)));
            let notes: Vec<_> = known.take(CHOICES).collect();
            list.remove_all();
            for (_, note) in &notes {
                let title = match note.title.as_str() {
                    "" => tr!("Untitled", "Без названия"),
                    title => title,
                };
                let row = row(title, names.get(&note.project).map_or("", String::as_str));
                row.set_title_lines(1);
                list.append(&row);
            }
            list.unselect_all();
            *found.borrow_mut() = notes.into_iter().map(|(server, _)| server).collect();
        }
    };
    fill("");
    search.connect_search_changed(move |search| fill(&search.text()));
    let weak = dialog.downgrade();
    list.connect_selected_rows_changed(move |list| {
        if let Some(dialog) = weak.upgrade() {
            dialog.set_response_enabled("ok", list.selected_row().is_some());
        }
    });
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(300)
        .child(&list)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.append(&search);
    content.append(&scrolled);
    dialog.set_extra_child(Some(&content));
    dialog.set_focus(Some(&search));
    on_ok(&dialog, move || {
        let index = list.selected_row().map(|row| row.index() as usize);
        if let Some(note) = index.and_then(|index| found.borrow().get(index).copied()) {
            action(note);
        }
    });
    dialog.present(Some(parent));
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
