//! Нужен дисплей: xvfb-run -a cargo test -p private-notes --test window

use adw::prelude::*;
use gtk::{gio, glib};
use private_notes::app;
use private_notes::categories::CategoryAction;
use private_notes::notes::NoteAction;
use private_notes::window::Window;
use private_notes_core::http::Tokens;
use private_notes_core::store::{NoteFilter, Store};
use std::rc::Rc;
use std::time::{Duration, Instant};

fn wait(limit: Duration, done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + limit;
    while !done() {
        if Instant::now() > end {
            return false;
        }
        glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

struct Fixture {
    silent: Option<std::net::TcpListener>,
    application: adw::Application,
    store: Rc<Store>,
    window: Rc<Window>,
}

/// Окно с одним проектом и сервером, который принимает соединения и молчит.
fn start(name: &str, fill: impl Fn(&Store)) -> Fixture {
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let server = format!("http://{}", silent.local_addr().unwrap());
    Fixture { silent: Some(silent), ..start_with(name, &server, fill) }
}

fn start_with(name: &str, server: &str, fill: impl Fn(&Store)) -> Fixture {
    // Тест не должен видеть настоящие заметки и хранилище ключей. Каталог GLib
    // запоминает один раз, поэтому он общий, а база в нём стирается.
    static HOME: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    let home = HOME.get_or_init(|| tempfile::tempdir().unwrap()).path();
    unsafe {
        std::env::set_var("XDG_DATA_HOME", home);
        std::env::set_var("XDG_CONFIG_HOME", home.join("config"));
        std::env::set_var("XDG_CACHE_HOME", home.join("cache"));
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent");
    }
    assert!(app::data_dir().starts_with(home));
    adw::init().unwrap();
    let store = Rc::new(Store::open(&app::data_dir()).unwrap());
    store.wipe().unwrap();
    fill(&store);
    for (key, value) in [("server", server), ("email", "a@example.com"), ("user_id", "1")] {
        store.set_meta(key, Some(value)).unwrap();
    }
    let application = adw::Application::builder()
        .application_id(format!("io.github.evilx.PrivateNotes.{name}"))
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.register(gio::Cancellable::NONE).unwrap();
    let account = app::account(&store).unwrap();
    let tokens = Tokens { access: "a".into(), refresh: "r".into() };
    let window = Window::show(&application, store.clone(), account, Some(tokens));
    // Почти все тесты — о заметках, а открывается обзор.
    window.leave_home();
    wait(Duration::from_millis(500), || false);
    Fixture { silent: None, application, store, window }
}

/// Выход подтверждён, сервер молчит, окно закрыли: данные всё равно стираются.
#[gtk::test]
fn logout_finishes_after_the_window_is_closed() {
    let Fixture { application, store, window, silent: _silent, .. } = start("Logout", |store| {
        store.create_project("Дом").unwrap();
    });
    window.logout();
    drop(window);
    wait(Duration::from_millis(100), || false);
    application.windows()[0].close();

    let wiped = || app::account(&store).is_none() && store.projects().unwrap().is_empty();
    assert!(wait(Duration::from_secs(9), wiped), "данные остались");
    wait(Duration::from_millis(300), || false);
    assert!(application.windows().is_empty(), "закрытое окно вернулось");
}

/// Заметку удалили на другом устройстве, пока в ней печатали: следующие буквы
/// не должны попасть в соседнюю.
#[gtk::test]
fn typing_does_not_jump_to_a_neighbour() {
    let f = start("Typing", |store| {
        let project = store.create_project("Дом").unwrap();
        for title in ["a", "b"] {
            let id = store.create_note(project, None).unwrap();
            store.save_note(id, title, "x\n").unwrap();
        }
    });
    let editor = f.window.editor();
    editor.focus_text();
    wait(Duration::from_millis(200), || false);
    assert!(editor.has_focus());
    f.store.delete_note(editor.note().unwrap()).unwrap();
    f.window.reload();
    assert_eq!(editor.note(), None);
    f.application.windows()[0].close();
}

/// Пункт меню значка: в открытом окне заметка создаётся сразу, а без окна — когда
/// оно откроется.
#[gtk::test]
fn dock_menu_creates_a_note() {
    let f = start("DockMenu", |store| {
        store.create_project("Дом").unwrap();
    });
    app::add_actions(&f.application);
    let count = |store: &Store| {
        let project = store.projects().unwrap()[0].id;
        store.notes(project, NoteFilter::All).unwrap().len()
    };
    f.application.activate_action("new-note", None);
    assert_eq!(count(&f.store), 1);
    assert!(f.window.editor().note().is_some());

    f.application.windows()[0].close();
    wait(Duration::from_millis(100), || false);
    f.application.activate_action("new-note", None);
    assert_eq!(count(&f.store), 1);
    app::start(&f.application, f.store.clone());
    assert_eq!(count(&f.store), 2);
    f.application.windows()[0].close();
}

/// Надписи, которые сейчас на экране: у обзора и проекта страницы свои.
fn visible_labels(widget: &gtk::Widget) -> Vec<String> {
    let own = widget.downcast_ref::<gtk::Label>().filter(|l| l.is_mapped());
    let mut all: Vec<String> = own.map(|l| l.label().into()).into_iter().collect();
    let mut child = widget.first_child();
    while let Some(widget) = child {
        all.extend(visible_labels(&widget));
        child = widget.next_sibling();
    }
    all
}

fn labels(widget: &gtk::Widget, out: &mut Vec<String>) {
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        out.push(label.label().into());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        labels(&widget, out);
        child = widget.next_sibling();
    }
}

fn find<T: IsA<gtk::Widget>>(widget: &gtk::Widget) -> Option<T> {
    if let Some(found) = widget.downcast_ref::<T>() {
        return Some(found.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = find(&widget) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

/// Английский по умолчанию; выбор в настройках меняет окно сразу и переживает
/// перезапуск и выход из аккаунта.
#[gtk::test]
fn language_is_chosen_in_settings() {
    use private_notes::i18n;
    let mut f = start("Language", |store| {
        let project = store.create_project("Дом").unwrap();
        let note = store.create_note(project, None).unwrap();
        store.save_note(note, "a", "x\n").unwrap();
    });
    // Сервер недоступен: поток останавливается сразу, диалог ещё не успевает исчезнуть.
    f.silent.take();
    wait(Duration::from_millis(300), || false);
    let shown = |text: &str| {
        let mut all = Vec::new();
        f.application.windows().iter().for_each(|w| labels(w.upcast_ref(), &mut all));
        all.iter().any(|label| label == text)
    };
    assert!(shown("Categories") && !shown("Категории"));
    f.window.editor().focus_text();
    f.window.editor().rich().buffer().insert_at_cursor("y");

    let dialog = f.window.settings();
    wait(Duration::from_millis(200), || false);
    find::<adw::ComboRow>(dialog.upcast_ref()).unwrap().set_selected(1);
    let russian = || shown("Категории") && !shown("Categories");
    assert!(wait(Duration::from_secs(9), russian), "окно не сменило язык");
    assert_eq!(f.application.windows().len(), 1);
    let project = f.store.projects().unwrap()[0].id;
    let note = f.store.notes(project, private_notes_core::store::NoteFilter::All).unwrap()[0].id;
    assert_eq!(f.store.note(note).unwrap().unwrap().text, "yx\n");

    f.store.wipe().unwrap();
    i18n::load();
    assert_eq!(i18n::lang(), "ru");
    i18n::set(0).unwrap();
    f.application.windows()[0].close();
}

/// Заметка не записывается, человек согласился закрыть окно без неё.
#[gtk::test]
fn window_can_be_closed_without_saving() {
    let mut f = start("GiveUp", |store| {
        let project = store.create_project("Дом").unwrap();
        store.create_note(project, None).unwrap();
    });
    f.silent.take();
    let db = rusqlite::Connection::open(app::data_dir().join("notes.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER full BEFORE UPDATE ON note BEGIN SELECT raise(ABORT, 'диск полон'); END",
    )
    .unwrap();
    f.window.editor().rich().buffer().insert_at_cursor("y");
    let window = f.application.windows()[0].clone().downcast::<adw::ApplicationWindow>().unwrap();
    window.close();
    wait(Duration::from_millis(400), || false);
    let dialog = window.visible_dialog().expect("вопрос о закрытии");
    fn press(widget: &gtk::Widget, text: &str) {
        if let Some(button) = widget.downcast_ref::<gtk::Button>() {
            let mut all = Vec::new();
            labels(widget, &mut all);
            if all.iter().any(|label| label == text) {
                button.emit_clicked();
            }
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            press(&widget, text);
            child = widget.next_sibling();
        }
    }
    press(dialog.upcast_ref(), "Close Without Saving");
    let gone = wait(Duration::from_secs(3), || f.application.windows().is_empty());
    db.execute_batch("DROP TRIGGER full").unwrap();
    assert!(gone, "окно осталось");
}

fn by_tip(widget: &gtk::Widget, tip: &str) -> Option<gtk::Widget> {
    if widget.tooltip_text().is_some_and(|t| t == tip) {
        return Some(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = by_tip(&widget, tip) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

/// Вкладки не помещаются: есть стрелки, выбранная вкладка видна, окно не распирает.
#[gtk::test]
fn many_tabs_scroll() {
    let mut f = start("Tabs", |store| {
        store.create_project("00").unwrap();
    });
    f.silent.take();
    let window = f.application.windows()[0].clone();
    let get = |tip: &str| by_tip(window.upcast_ref(), tip).unwrap();
    let pause = || wait(Duration::from_millis(500), || false);
    assert!(!get("Scroll Right").is_visible());
    for i in 1..30 {
        f.store.create_project(&format!("{i:02} проект")).unwrap();
    }
    f.window.reload();
    pause();
    assert!(window.width() <= 1200, "{}", window.width());
    let (left, right) = (get("Scroll Left"), get("Scroll Right"));
    assert!(right.is_visible() && right.is_sensitive() && !left.is_sensitive());
    let area = right.prev_sibling().unwrap();
    let seen = |tip: &str| {
        let b = get(tip).compute_bounds(&area).unwrap();
        b.x() >= -1.0 && b.x() + b.width() <= area.width() as f32 + 1.0
    };
    assert!(seen("00") && !seen("29 проект"));

    right.downcast_ref::<gtk::Button>().unwrap().emit_clicked();
    pause();
    assert!(left.is_sensitive() && !seen("00"));

    get("29 проект").downcast::<gtk::ToggleButton>().unwrap().set_active(true);
    pause();
    assert!(seen("29 проект") && !right.is_sensitive());
    window.close();
}

/// Палитра меняет открытое окно сразу и остаётся после перезапуска.
#[gtk::test]
fn palette_is_chosen_in_settings() {
    use private_notes::palette::{self, PALETTES};
    let mut f = start("Palette", |store| {
        let project = store.create_project("Дом").unwrap();
        let note = store.create_note(project, None).unwrap();
        store
            .save_note(
                note,
                "a",
                "[x](https://example.com)
",
            )
            .unwrap();
    });
    f.silent.take();
    palette::load();
    assert_eq!(PALETTES[palette::index()].id, "gnome");
    let text = f.window.editor().text_view().clone();
    let link = || {
        let tags = text.buffer().start_iter().tags();
        tags.iter().find_map(|tag| tag.foreground_rgba()).unwrap()
    };
    let before = (link(), text.color());

    let dialog = f.window.settings();
    wait(Duration::from_millis(200), || false);
    let cards = find::<gtk::FlowBox>(dialog.upcast_ref()).unwrap();
    assert_eq!(cards.selected_children()[0].index() as usize, palette::index());
    let dracula = PALETTES.iter().position(|p| p.id == "dracula").unwrap();
    cards.select_child(&cards.child_at_index(dracula as i32).unwrap());
    wait(Duration::from_millis(500), || false);
    assert_ne!(link(), before.0);
    assert_ne!(text.color(), before.1);

    palette::load();
    assert_eq!(palette::index(), dracula);
    f.application.windows()[0].close();
}

/// Тема и масштаб из меню действуют сразу и остаются после перезапуска.
#[gtk::test]
fn theme_and_zoom_are_in_the_menu() {
    use private_notes::palette::{self, Theme};
    let mut f = start("View", |store| {
        let project = store.create_project("Дом").unwrap();
        let note = store.create_note(project, None).unwrap();
        store.save_note(note, "a", &"- пункт\n".repeat(200)).unwrap();
    });
    f.silent.take();
    palette::load();
    let window = f.application.windows()[0].clone();
    let pause = || wait(Duration::from_millis(600), || false);
    let button = |tip: &str| by_tip(window.upcast_ref(), tip).unwrap();
    let text = f.window.editor().text_view().clone();
    let indent = || text.iter_location(&text.buffer().start_iter()).x();

    let dark = button("Dark").downcast::<gtk::CheckButton>().unwrap();
    assert!(button("Follow System").downcast::<gtk::CheckButton>().unwrap().is_active());
    dark.set_active(true);
    assert!(adw::StyleManager::default().is_dark());

    let percent = button("Reset Zoom").downcast::<gtk::Button>().unwrap();
    assert!(percent.label().unwrap() == "100%" && !percent.is_sensitive());
    pause();
    let editor = f.window.editor();
    let buffer = text.buffer();
    buffer.place_cursor(&buffer.iter_at_line(150).unwrap());
    // Пока высота длинного текста не досчитана, GTK останавливается раньше.
    for _ in 0..20 {
        editor.scroll_to_cursor();
        pause();
        if editor.top_line() > 50 {
            break;
        }
    }
    let (top, before) = (editor.top_line(), indent());
    assert!(top > 50);
    for _ in 0..20 {
        gtk::prelude::WidgetExt::activate_action(&window, "win.zoom-in", None).unwrap_or(());
    }
    pause();
    assert!(percent.label().unwrap() == "300%" && !button("Zoom In").is_sensitive());
    assert!(indent() > before, "отступ списка не вырос");
    assert!((editor.top_line() - top).abs() <= 1, "{top} -> {}", editor.top_line());

    palette::load();
    assert_eq!((palette::theme(), palette::zoom()), (Theme::Dark, 300));
    percent.emit_clicked();
    pause();
    assert_eq!((palette::zoom(), indent()), (100, before));
    window.close();
}

/// Порядок заметок из меню действует сразу, выбранная остаётся открытой.
#[gtk::test]
fn notes_are_ordered_from_the_menu() {
    let mut f = start("Order", |store| {
        let project = store.create_project("Дом").unwrap();
        for title in ["б", "в", "а"] {
            let id = store.create_note(project, None).unwrap();
            store.save_note(id, title, "x\n").unwrap();
            std::thread::sleep(Duration::from_millis(5));
            if title == "б" {
                store.pin_note(id, true).unwrap();
            }
        }
    });
    f.silent.take();
    let window = f.application.windows()[0].clone();
    let list = find::<gtk::ListView>(window.upcast_ref()).unwrap();
    let titles = || {
        let mut all = Vec::new();
        labels(list.upcast_ref(), &mut all);
        all.into_iter().filter(|l| ["а", "б", "в"].contains(&l.as_str())).collect::<String>()
    };
    assert_eq!(titles(), "бав");
    // Булавка стоит слева от кнопки меню, на одной высоте с ней.
    let pin = by_tip(list.upcast_ref(), "Pinned").unwrap();
    let menu = by_tip(list.upcast_ref(), "Note Actions").unwrap();
    let place = |w: &gtk::Widget| w.compute_bounds(&list).unwrap();
    let (pin, menu) = (place(&pin), place(&menu));
    assert!(pin.x() + pin.width() <= menu.x(), "{pin:?} {menu:?}");
    assert!((pin.center().y() - menu.center().y()).abs() <= 1.0, "{pin:?} {menu:?}");
    let opened = f.window.editor().note();
    let button = by_tip(window.upcast_ref(), "Sort Notes").unwrap();
    button.activate_action("notes.order", Some(&"title".to_variant())).unwrap();
    wait(Duration::from_millis(300), || false);
    assert_eq!(titles(), "бав");
    f.store.pin_note(opened.unwrap(), false).unwrap();
    f.window.reload();
    wait(Duration::from_millis(300), || false);
    assert_eq!(titles(), "абв");
    assert_eq!(f.window.editor().note(), opened);
    window.close();
}

fn shown(f: &Fixture, text: &str) -> bool {
    let mut all = Vec::new();
    f.application.windows().iter().for_each(|w| labels(w.upcast_ref(), &mut all));
    all.iter().any(|label| label.contains(text))
}

/// Поиск идёт по всем проектам и не закрывает открытую заметку.
#[gtk::test]
fn search_finds_notes_of_other_projects() {
    let mut f = start("Search", |store| {
        for (project, title) in [("Дом", "Плита"), ("Работа", "Отчёт")] {
            let project = store.create_project(project).unwrap();
            let id = store.create_note(project, None).unwrap();
            store.save_note(id, title, "x\n").unwrap();
        }
    });
    f.silent.take();
    let window = f.application.windows()[0].clone();
    let opened = f.window.editor().note();
    let entry = find::<gtk::SearchEntry>(window.upcast_ref()).unwrap();
    entry.set_text("отчет");
    assert!(wait(Duration::from_secs(3), || shown(&f, "Search Results") && shown(&f, "Отчёт")));
    assert!(shown(&f, "· Работа"));
    assert_eq!(f.window.editor().note(), opened);

    let list = find::<gtk::ListView>(window.upcast_ref()).unwrap();
    list.model().and_downcast::<gtk::SingleSelection>().unwrap().set_selected(0);
    assert!(wait(Duration::from_secs(3), || f.window.editor().title() == "Отчёт"));
    let tab = by_tip(window.upcast_ref(), "Работа").unwrap().downcast::<gtk::ToggleButton>();
    wait(Duration::from_millis(300), || false);
    assert!(
        tab.unwrap().is_active() || {
            let tab = by_tip(window.upcast_ref(), "Работа").unwrap();
            tab.downcast::<gtk::ToggleButton>().unwrap().is_active()
        }
    );

    entry.set_text("нет такого");
    assert!(wait(Duration::from_secs(3), || shown(&f, "Nothing found")));
    entry.set_text("");
    assert!(wait(Duration::from_secs(3), || !shown(&f, "Search Results")));
    assert_eq!(f.window.editor().title(), "Отчёт");
    window.close();
}

/// Действия с заметкой есть на самой карточке.
#[gtk::test]
fn card_has_a_menu() {
    let mut f = start("Card", |store| {
        let project = store.create_project("Дом").unwrap();
        let id = store.create_note(project, None).unwrap();
        store.save_note(id, "a", "x\n").unwrap();
    });
    f.silent.take();
    let window = f.application.windows()[0].clone();
    let button = by_tip(window.upcast_ref(), "Note Actions").unwrap();
    button.downcast_ref::<gtk::Button>().unwrap().emit_clicked();
    wait(Duration::from_millis(300), || false);
    let popover = find::<gtk::PopoverMenu>(&button).expect("меню");
    let model = popover.menu_model().unwrap();
    let names: Vec<String> = (0..model.n_items())
        .map(|i| model.item_attribute_value(i, "label", None).unwrap().get().unwrap())
        .collect();
    assert_eq!(names, ["Pin", "Public Links…", "Attachments…", "Move to…", "Delete…"]);
    popover.popdown();
    wait(Duration::from_millis(300), || false);
    window.close();
}

/// Заметка, которой ещё нет на сервере: ссылку на неё не создать.
#[gtk::test]
fn links_need_the_note_on_the_server() {
    let f = start("Unsent", |store| {
        let project = store.create_project("Дом").unwrap();
        store.create_note(project, None).unwrap();
    });
    let note = f.window.editor().note().unwrap();
    f.window.share(note);
    let told = || shown(&f, "not on the server yet");
    // Сообщения идут по очереди, первым — о недоступном хранилище ключей.
    assert!(wait(Duration::from_secs(12), told));
    f.application.windows()[0].close();
}

/// Клавиши проектов идут по порядку вкладок, меняются в настройках сразу и
/// остаются после перезапуска.
#[gtk::test]
fn hotkeys_are_chosen_in_settings() {
    use gtk::gdk::{Key, ModifierType as M};
    use private_notes::hotkeys::{Hotkey, Refusal, accels, accept};
    let mut f = start("Hotkeys", |store| {
        for name in ["Дом", "Работа"] {
            store.create_project(name).unwrap();
        }
    });
    f.silent.take();
    let window = f.application.windows()[0].clone().downcast::<adw::ApplicationWindow>().unwrap();
    let pause = || wait(Duration::from_millis(500), || false);
    let keys = |action: &str| -> Vec<String> {
        let keys = f.application.accels_for_action(&format!("win.{action}"));
        keys.into_iter().map(Into::into).collect()
    };
    assert_eq!(keys("new-note"), ["<Control>n"]);
    assert_eq!(keys("sync"), ["<Control>r", "F5"]);
    assert_eq!(
        (keys("project-1"), keys("project-9")),
        (vec!["<Alt>1".into()], vec!["<Alt>9".into()])
    );
    assert_eq!(keys("search"), ["<Control>f"]);

    let active = |name: &str| {
        let tab = by_tip(window.upcast_ref(), name).unwrap();
        tab.downcast::<gtk::ToggleButton>().unwrap().is_active()
    };
    let run = |action: &str| {
        gtk::prelude::WidgetExt::activate_action(&window, &format!("win.{action}"), None).unwrap();
        pause();
    };
    assert!(active("Дом"));
    run("project-2");
    assert!(active("Работа") && !active("Дом"));
    run("project-3");
    assert!(active("Работа"));
    run("project-1");
    assert!(active("Дом"));

    let none = M::empty();
    let (ctrl, alt) = (M::CONTROL_MASK, M::ALT_MASK);
    assert_eq!(accept(Key::N, ctrl | M::LOCK_MASK).unwrap(), "<Control>n");
    assert_eq!(accept(Key::F2, none).unwrap(), "F2");
    assert_eq!(accept(Key::n, none), Err(Refusal::NeedsModifier));
    assert_eq!(accept(Key::N, M::SHIFT_MASK), Err(Refusal::NeedsModifier));
    for (key, state) in [(Key::f, ctrl), (Key::b, ctrl), (Key::c, ctrl), (Key::F5, none)] {
        assert_eq!(accept(key, state), Err(Refusal::Reserved));
    }
    assert_eq!(accept(Key::Left, ctrl), Err(Refusal::Reserved));

    let settings = f.window.settings();
    pause();
    fn row(widget: &gtk::Widget, title: &str) -> Option<adw::ActionRow> {
        if let Some(row) = widget.downcast_ref::<adw::ActionRow>().filter(|r| r.title() == title) {
            return Some(row.clone());
        }
        let mut children = std::iter::successors(widget.first_child(), |w| w.next_sibling());
        children.find_map(|child| row(&child, title))
    }
    let press = |title: &str, key: Key, state: M| {
        row(settings.upcast_ref(), title).unwrap().emit_by_name::<()>("activated", &[]);
        pause();
        assert!(keys("new-note").is_empty() && keys("search").is_empty(), "клавиши не отключены");
        let dialog = window.visible_dialog().unwrap();
        let controllers = dialog.observe_controllers();
        let controller = (0..controllers.n_items())
            .filter_map(|i| controllers.item(i).and_downcast::<gtk::EventControllerKey>())
            .find(|c| c.propagation_phase() == gtk::PropagationPhase::Capture)
            .unwrap();
        let args: [&dyn ToValue; 3] = [&key.into_glib(), &0u32, &state];
        assert!(controller.emit_by_name::<bool>("key-pressed", &args));
        pause();
    };
    use gtk::glib::translate::IntoGlib;
    press("New Note", Key::m, ctrl);
    assert_eq!(keys("new-note"), ["<Control>m"]);
    assert_eq!(keys("search"), ["<Control>f"]);
    assert_eq!(accels("new-note"), ["<Control>m"]);

    // Отказ оставляет окно открытым, Esc ничего не меняет.
    press("Refresh", Key::f, ctrl);
    assert!(shown(&f, "already used by the app"));
    window.visible_dialog().unwrap().close();
    pause();
    press("Refresh", Key::Escape, none);
    assert_eq!(keys("sync"), ["<Control>r", "F5"]);
    press("Refresh", Key::BackSpace, none);
    assert_eq!(keys("sync"), ["F5"]);

    // Занятое сочетание забирается только после согласия.
    press("Project 2", Key::_1, alt);
    assert_eq!((keys("project-1").len(), keys("project-2")), (1, vec!["<Alt>2".into()]));
    let question = window.visible_dialog().unwrap().downcast::<adw::AlertDialog>().unwrap();
    assert!(question.body().contains("Project 1"), "{}", question.body());
    question.emit_by_name_with_details::<()>("response", "ok".into(), &[&"ok"]);
    question.force_close();
    pause();
    assert!(keys("project-1").is_empty());
    assert_eq!(keys("project-2"), ["<Alt>1"]);

    fn button(widget: &gtk::Widget, text: &str) -> Option<gtk::Button> {
        if let Some(b) = widget.downcast_ref::<gtk::Button>()
            && b.label().is_some_and(|l| l == text)
        {
            return Some(b.clone());
        }
        let mut children = std::iter::successors(widget.first_child(), |w| w.next_sibling());
        children.find_map(|child| button(&child, text))
    }
    button(settings.upcast_ref(), "Reset All").unwrap().emit_clicked();
    assert!(Hotkey::all().all(|hotkey| hotkey.is_default()));
    assert_eq!(
        (keys("new-note"), keys("project-1")),
        (vec!["<Control>n".into()], vec!["<Alt>1".into()])
    );
    settings.force_close();
    window.close();
}

/// Панель вложений открывается кнопкой над заметкой и следует за открытой заметкой.
#[gtk::test]
fn attachments_open_beside_the_note() {
    let mut f = start("Attachments", |store| {
        let project = store.create_project("Дом").unwrap();
        let note = store.create_note(project, None).unwrap();
        store.save_note(note, "a", "x\n").unwrap();
    });
    f.silent.take();
    let window = f.application.windows()[0].clone();
    let split = find::<adw::OverlaySplitView>(window.upcast_ref()).unwrap();
    assert!(!split.shows_sidebar() && !split.is_collapsed());
    let show = by_tip(window.upcast_ref(), "Show attachments").unwrap();
    show.downcast_ref::<gtk::ToggleButton>().unwrap().set_active(true);
    assert!(split.shows_sidebar());
    assert!(wait(Duration::from_secs(3), || shown(&f, "The note is not on the server yet")));
    assert!(by_tip(window.upcast_ref(), "Hide attachments").is_some());
    f.window.editor().show_count(Some((3, 3_000_000)));
    assert!(shown(&f, "(3, 2.86MB)"));
    f.window.editor().show_count(None);
    assert!(!shown(&f, "(3, 2.86MB)"));
    window.close();
}

/// Картинка шире поля не раздвигает текст под панель вложений.
#[gtk::test]
fn wide_image_does_not_push_text_under_attachments() {
    let mut f = start("Wide", |store| {
        let project = store.create_project("Дом").unwrap();
        let note = store.create_note(project, None).unwrap();
        let bytes = gtk::glib::Bytes::from_owned(vec![90u8; 700 * 50 * 3]);
        let format = gtk::gdk::MemoryFormat::R8g8b8;
        let image = gtk::gdk::MemoryTexture::new(700, 50, format, &bytes, 700 * 3);
        let id = store.add_image(note, "a.png", &image.save_to_png_bytes()).unwrap();
        let text = format!("{}\n\n![a](attachment:{id})\n", "слово ".repeat(60));
        store.save_note(note, "a", &text).unwrap();
    });
    f.silent.take();
    let window = f.application.windows()[0].clone();
    f.window.editor().show_files(true);
    wait(Duration::from_millis(800), || false);
    let split = find::<adw::OverlaySplitView>(window.upcast_ref()).unwrap();
    let text = f.window.editor().text_view().clone();
    let panel = split.sidebar().unwrap().compute_bounds(&window).unwrap();
    let field = text.compute_bounds(&window).unwrap();
    assert!(field.x() + field.width() <= panel.x() + 1.0, "{field:?} {panel:?}");
    let mut at = text.buffer().start_iter();
    let mut right = 0;
    while at.line() == 0 {
        right = right.max(text.iter_location(&at).x());
        at.forward_char();
    }
    assert!(right <= text.width(), "{right} > {}", text.width());
    window.close();
}

/// Сервер с двумя проектами: заметка «b» второго лежит в корзине, пока её не вернут.
fn server_with_trash() -> String {
    use serde_json::{Value, json};
    let id = |n: u8| format!("0199f000-0000-7000-8000-0000000000{n:02}");
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let note = move |n: u8, project: u8, title: &str| {
        json!({"id": id(n), "project": id(project), "category": null, "title": title, "sort": 0,
            "version": 1, "updated_at": "2027-01-01T10:00:00Z", "text": "x\n", "attachments": []})
    };
    std::thread::spawn(move || {
        let mut restored = false;
        while let Ok(request) = server.recv() {
            let url = request.url().trim_start_matches("/api/v1").to_owned();
            let path = url.split('?').next().unwrap().to_owned();
            let page =
                |items: Vec<Value>| json!({"count": items.len(), "next": null, "results": items});
            let project = |n: u8, name: &str| json!({"id": id(n), "name": name, "color": "#1C71D8", "icon": "", "description": "", "sort": n});
            let answer = match path.as_str() {
                "/projects" => page(vec![project(1, "Дом"), project(2, "Дача")]),
                "/notes" if restored => page(vec![note(3, 1, "a"), note(4, 2, "b")]),
                "/notes" => page(vec![note(3, 1, "a")]),
                "/trash/notes" if !restored => page(vec![json!({"id": id(4), "title": "b",
                    "deleted_at": "2027-01-01T10:00:00Z", "place": "Дача", "place_exists": true})]),
                "/trash/notes" | "/trash/files" => page(vec![]),
                path if path.ends_with("/categories") => json!([]),
                path if path.ends_with("/restore") => {
                    restored = true;
                    note(4, 2, "b")
                }
                path if path.ends_with("03") => note(3, 1, "a"),
                path if path.ends_with("04") && restored => note(4, 2, "b"),
                _ => {
                    let missing =
                        tiny_http::Response::from_string(r#"{"code":"not_found","detail":""}"#);
                    let _ = request.respond(missing.with_status_code(404));
                    continue;
                }
            };
            let _ = request.respond(tiny_http::Response::from_string(answer.to_string()));
        }
    });
    base
}

/// Корзина слева от меню; восстановленная заметка открывается, когда придёт с сервера.
#[gtk::test]
fn restored_note_is_opened() {
    let f = start_with("Trash", &server_with_trash(), |_| ());
    let window = f.application.windows()[0].clone().downcast::<adw::ApplicationWindow>().unwrap();
    assert!(wait(Duration::from_secs(5), || f.window.editor().title() == "a"));
    let x = |tip| by_tip(window.upcast_ref(), tip).unwrap().compute_bounds(&window).unwrap().x();
    let (trash, menu) = (x("Trash"), x("Menu"));
    assert!(trash < menu && menu - trash < 60.0, "{trash} {menu}");
    let button = by_tip(window.upcast_ref(), "Trash").unwrap();
    button.downcast_ref::<gtk::Button>().unwrap().emit_clicked();
    let found = || {
        fn walk(widget: &gtk::Widget) -> Option<gtk::Button> {
            if let Some(b) = widget.downcast_ref::<gtk::Button>()
                && b.label().is_some_and(|l| l == "Restore")
            {
                return Some(b.clone());
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                if let Some(found) = walk(&widget) {
                    return Some(found);
                }
                child = widget.next_sibling();
            }
            None
        }
        walk(window.visible_dialog()?.upcast_ref())
    };
    assert!(wait(Duration::from_secs(5), || found().is_some()));
    found().unwrap().emit_clicked();
    assert!(wait(Duration::from_secs(8), || f.window.editor().title() == "b"));
    wait(Duration::from_millis(300), || false);
    // Список перешёл в её проект, и заметка осталась открытой.
    assert_eq!(f.window.editor().title(), "b");
    let project = f.store.meta("project").unwrap();
    assert!(window.visible_dialog().is_none(), "{project:?}");
    window.close();
    assert_eq!(f.store.projects().unwrap()[1].name, "Дача");
    let saved = f.store.meta("project").unwrap().unwrap();
    assert_eq!(saved, f.store.projects().unwrap()[1].id.to_string());
}

/// Категорию уносят в другой проект: окно идёт следом, если она открыта.
#[gtk::test]
fn opened_category_is_followed_to_another_project() {
    let f = start("Carry", |store| {
        let home = store.create_project("Дом").unwrap();
        store.create_project("Ранчо").unwrap();
        let outer = store.create_category(home, None, "Кухня").unwrap();
        store.create_category(home, None, "Сад").unwrap();
        let note = store.create_note(home, Some(outer)).unwrap();
        store.save_note(note, "Плита", "x\n").unwrap();
    });
    let projects = f.store.projects().unwrap();
    let (home, away) = (projects[0].id, projects[1].id);
    let window = f.application.windows()[0].clone();
    let shown = |name: &str| {
        let mut all = Vec::new();
        labels(window.upcast_ref(), &mut all);
        all.iter().any(|label| label == name)
    };
    let id = |name: &str| {
        f.store.categories(home).unwrap().into_iter().find(|c| c.name == name).unwrap().id
    };
    // Открыты все заметки: проект остаётся прежним.
    f.window.carry_category(id("Сад"), away, None);
    wait(Duration::from_millis(300), || false);
    assert!(!shown("Сад") && shown("Кухня"));

    f.window.category_action(CategoryAction::Select(NoteFilter::Category(id("Кухня"))));
    wait(Duration::from_millis(300), || false);
    let note = f.window.editor().note();
    assert!(note.is_some());
    f.window.carry_category(id("Кухня"), away, None);
    assert!(wait(Duration::from_secs(3), || shown("Сад") && shown("Кухня")));
    assert_eq!(f.window.editor().note(), note);
    window.close();
}

fn press(widget: &gtk::Widget, label: &str) -> bool {
    if let Some(button) = widget.downcast_ref::<gtk::Button>() {
        let mut all = Vec::new();
        labels(widget, &mut all);
        if all.iter().any(|text| text == label) {
            button.emit_clicked();
            return true;
        }
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if press(&widget, label) {
            return true;
        }
        child = widget.next_sibling();
    }
    false
}

/// Диалог переноса открывается на месте, выбранном в прошлый раз.
#[gtk::test]
fn move_dialogs_remember_the_last_place() {
    let f = start("LastPlace", |store| {
        let home = store.create_project("Дом").unwrap();
        let away = store.create_project("Ранчо").unwrap();
        store.create_category(home, None, "Кухня").unwrap();
        store.create_category(home, None, "Сад").unwrap();
        store.create_category(away, None, "Амбар").unwrap();
        for title in ["a", "b"] {
            let id = store.create_note(home, None).unwrap();
            store.save_note(id, title, "x\n").unwrap();
        }
    });
    let window = f.application.windows()[0].clone().downcast::<adw::ApplicationWindow>().unwrap();
    let projects = f.store.projects().unwrap();
    let (home, away) = (projects[0].id, projects[1].id);
    let barn = f.store.categories(away).unwrap()[0].id;
    // Открытый диалог: что выбрано в обеих строках.
    let rows = || {
        let dialog = window.visible_dialog().unwrap();
        let first = find::<adw::ComboRow>(dialog.upcast_ref()).unwrap();
        let second = first.next_sibling().and_downcast::<adw::ComboRow>().unwrap();
        (first, second)
    };
    let chosen = || {
        let name = |row: adw::ComboRow| {
            row.selected_item().and_downcast::<gtk::StringObject>().unwrap().string().to_string()
        };
        let (first, second) = rows();
        (name(first), name(second))
    };
    let answer = |label: &str| {
        let dialog = window.visible_dialog().unwrap();
        press(dialog.upcast_ref(), label);
        assert!(wait(Duration::from_secs(3), || window.visible_dialog().is_none()));
    };
    let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());

    let notes = f.store.notes(home, NoteFilter::All).unwrap();
    f.window.note_action(NoteAction::Move(notes[0].id));
    assert_eq!(chosen(), pair("Дом", "No Category"));
    rows().0.set_selected(1);
    rows().1.set_selected(1);
    answer("Move");
    let info = f.store.note(notes[0].id).unwrap().unwrap().info;
    assert_eq!((info.project, info.category), (away, Some(barn)));
    f.window.note_action(NoteAction::Move(notes[1].id));
    assert_eq!(chosen(), pair("Ранчо", "Амбар"));
    answer("Cancel");

    // У категорий своё место.
    let id = |name: &str| {
        f.store.categories(home).unwrap().into_iter().find(|c| c.name == name).unwrap().id
    };
    f.window.category_action(CategoryAction::Move(id("Сад")));
    assert_eq!(chosen(), pair("Дом", "Top Level"));
    rows().0.set_selected(1);
    rows().1.set_selected(1);
    answer("Move");
    assert!(f.store.categories(away).unwrap().iter().any(|c| c.parent == Some(barn)));
    let kitchen = id("Кухня");
    f.window.category_action(CategoryAction::Move(kitchen));
    assert_eq!(chosen(), pair("Ранчо", "Амбар"));
    answer("Cancel");

    // Того проекта больше нет.
    f.store.delete_project(away).unwrap();
    f.window.reload();
    f.window.category_action(CategoryAction::Move(kitchen));
    assert_eq!(chosen(), pair("Дом", "Top Level"));
    answer("Cancel");
    window.close();
}

/// Возвращение в проект открывает прежние категорию и заметку, и после перезапуска тоже.
#[gtk::test]
fn projects_remember_what_was_open() {
    let f = start("Places", |store| {
        let home = store.create_project("Дом").unwrap();
        let away = store.create_project("Ранчо").unwrap();
        let kitchen = store.create_category(home, None, "Кухня").unwrap();
        for (project, category, title) in [
            (home, None, "лишняя"),
            (home, Some(kitchen), "a"),
            (home, Some(kitchen), "b"),
            (home, Some(kitchen), "c"),
            (away, None, "r"),
        ] {
            let id = store.create_note(project, category).unwrap();
            store.save_note(id, title, "x\n").unwrap();
        }
    });
    let projects = f.store.projects().unwrap();
    let (home, away) = (projects[0].id, projects[1].id);
    let kitchen = f.store.categories(home).unwrap()[0].id;
    let settle = || wait(Duration::from_millis(300), || false);
    let filter = NoteFilter::Category(kitchen);
    f.window.category_action(CategoryAction::Select(filter));
    settle();
    // Средняя: её не выбрали бы ни как первую, ни как последнюю.
    let first = f.window.editor().note().unwrap();
    let inside = f.store.notes(home, filter).unwrap();
    let chosen = inside.iter().find(|n| n.title == "b").unwrap().id;
    assert_ne!(first, chosen);
    f.window.note_action(NoteAction::Select(chosen));

    f.window.select_project(away);
    settle();
    assert_eq!(f.store.note(f.window.editor().note().unwrap()).unwrap().unwrap().info.title, "r");
    f.window.select_project(home);
    settle();
    assert_eq!(f.window.editor().note(), Some(chosen));
    let shown = |text: &str| {
        let windows = f.application.windows();
        windows.iter().any(|w| visible_labels(w.upcast_ref()).iter().any(|label| label == text))
    };
    assert!(shown("c") && !shown("лишняя"), "открыта не та категория");

    // Перезапуск из другого проекта.
    f.window.select_project(away);
    settle();
    f.application.windows()[0].close();
    settle();
    let account = app::account(&f.store).unwrap();
    let again = Window::show(&f.application, f.store.clone(), account, None);
    settle();
    again.select_project(home);
    settle();
    assert_eq!(again.editor().note(), Some(chosen));

    // Заметку и категорию тем временем удалили.
    again.select_project(away);
    settle();
    f.store.delete_category(kitchen).unwrap();
    again.select_project(home);
    settle();
    let info = f.store.note(again.editor().note().unwrap()).unwrap().unwrap().info;
    assert_eq!(info.title, "лишняя");
    f.application.windows()[0].close();
}

const PICTURE: &[u8] = include_bytes!("picture.png");

/// Сервер с заметками «a» и «b». Переносы файлов попадают в список.
fn server_with_files(
    text: &'static str,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use serde_json::json;
    let id = |n: u8| format!("0199f000-0000-7000-8000-0000000000{n:02}");
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let moved = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let log = moved.clone();
    std::thread::spawn(move || {
        while let Ok(mut request) = server.recv() {
            let url = request.url().trim_start_matches("/api/v1").to_owned();
            let path = url.split('?').next().unwrap().to_owned();
            let gone = log.lock().unwrap().iter().filter(|c| c.starts_with("/a")).count();
            // Картинка или нет, видно по тексту заметок.
            let image = text.contains("![");
            let size = if image { PICTURE.len() } else { 5 };
            if path == "/x" {
                log.lock().unwrap().push("download".into());
                let _ = request.respond(tiny_http::Response::from_data(PICTURE));
                continue;
            }
            let file = |n: u8, name: &str| {
                json!({"id": id(n), "filename": name, "size": size,
                "content_type": "x/y", "is_image": image, "url": "/x", "note": id(3)})
            };
            let files = [file(7, "one.pdf"), file(8, "two.pdf")][gone.min(2)..].to_vec();
            let note = |n: u8, title: &str| {
                json!({"id": id(n), "project": id(1), "category": null,
                "title": title, "sort": 0, "version": 1,
                "updated_at": format!("2027-01-01T1{}:00:00Z", 4 - n.min(4)), "text": text, "attachments": if n == 3 { files.clone() } else { vec![] }})
            };
            let page = |items: Vec<serde_json::Value>| {
                json!({"count": items.len(), "next": null,
                "results": items})
            };
            let answer = match path.as_str() {
                "/projects" => page(vec![json!({"id": id(1), "name": "Дом", "color": "#1C71D8",
                    "icon": "", "description": "", "sort": 1})]),
                "/notes" => page(vec![note(3, "a"), note(4, "b")]),
                path if path.ends_with("/categories") => json!([]),
                path if path.starts_with("/attachments/")
                    && *request.method() == tiny_http::Method::Get =>
                {
                    file(7, "one.png")
                }
                path if path.starts_with("/attachments/") => {
                    let mut body = String::new();
                    request.as_reader().read_to_string(&mut body).unwrap();
                    log.lock().unwrap().push(format!("{path} {body}"));
                    file(7, "one.pdf")
                }
                path if path.ends_with("03") => note(3, "a"),
                path if path.ends_with("04") => note(4, "b"),
                _ => {
                    let missing =
                        tiny_http::Response::from_string(r#"{"code":"not_found","detail":""}"#);
                    let _ = request.respond(missing.with_status_code(404));
                    continue;
                }
            };
            let _ = request.respond(tiny_http::Response::from_string(answer.to_string()));
        }
    });
    (base, moved)
}

fn controllers<T: IsA<gtk::EventController> + IsA<gtk::glib::Object>>(
    widget: &gtk::Widget,
) -> Vec<T> {
    let all = widget.observe_controllers();
    (0..all.n_items()).filter_map(|i| all.item(i).and_downcast::<T>()).collect()
}

/// Ближайший предок подписи `text`, у которого есть обработчик `T`.
fn holder<T: IsA<gtk::EventController> + IsA<gtk::glib::Object>>(
    root: &gtk::Widget,
    text: &str,
) -> Option<gtk::Widget> {
    fn label(widget: &gtk::Widget, text: &str) -> Option<gtk::Widget> {
        if widget.downcast_ref::<gtk::Label>().is_some_and(|l| l.text() == text) {
            return Some(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if let Some(found) = label(&widget, text) {
                return Some(found);
            }
            child = widget.next_sibling();
        }
        None
    }
    let mut widget = label(root, text)?;
    while controllers::<T>(&widget).is_empty() {
        widget = widget.parent()?;
    }
    Some(widget)
}

/// Бросает файл из панели на виджет. Мыши в тестах нет, поэтому сигналы подаются вручную.
fn drop_file(window: &gtk::Widget, name: &str, target: &gtk::Widget, x: f64, y: f64) -> bool {
    let source = holder::<gtk::DragSource>(window, name).unwrap();
    let source = controllers::<gtk::DragSource>(&source).remove(0);
    let content = source
        .emit_by_name::<Option<gtk::gdk::ContentProvider>>("prepare", &[&1.0f64, &1.0f64])
        .unwrap();
    let value = content.value(gtk::glib::BoxedAnyObject::static_type()).unwrap();
    let targets = controllers::<gtk::DropTarget>(target);
    targets.iter().any(|t| {
        let boxed = gtk::glib::BoxedValue(value.clone());
        t.emit_by_name::<bool>("drop", &[&boxed, &x, &y])
    })
}

/// Файл из панели бросают в текст: он встаёт туда, где указатель.
fn drop_into_text(name: &str, markdown: bool) {
    let (server, _) = server_with_files("one two\n");
    let f = start_with(name, &server, |_| ());
    let window = f.application.windows()[0].clone();
    let editor = f.window.editor();
    assert!(wait(Duration::from_secs(5), || editor.title() == "a"));
    editor.set_markdown(markdown);
    editor.show_files(true);
    assert!(wait(Duration::from_secs(5), || shown(&f, "one.pdf")));
    wait(Duration::from_millis(400), || false);
    let view = editor.text_view();
    let at = view.iter_location(&view.buffer().iter_at_offset(4));
    let (x, y) = view.buffer_to_window_coords(
        gtk::TextWindowType::Widget,
        at.x() + 1,
        at.y() + at.height() / 2,
    );
    let area = find::<adw::OverlaySplitView>(window.upcast_ref()).unwrap();
    let at = gtk::graphene::Point::new(x as f32, y as f32);
    let at = view.compute_point(&area, &at).unwrap();
    let (x, y) = (at.x() as f64, at.y() as f64);
    assert!(drop_file(window.upcast_ref(), "one.pdf", area.upcast_ref(), x, y));
    editor.flush();
    let text = f.store.note(editor.note().unwrap()).unwrap().unwrap().text;
    let link = "[one.pdf](attachment:0199f000-0000-7000-8000-000000000007)";
    assert_eq!(text, format!("one {link}two\n"), "{markdown}");
    editor.set_markdown(false);
    window.close();
}

#[gtk::test]
fn attachment_is_dropped_into_text() {
    drop_into_text("DropText", false);
}

#[gtk::test]
fn attachment_is_dropped_into_markdown() {
    drop_into_text("DropMarkdown", true);
}

/// Файл бросают на другую заметку. Если он виден в тексте, сначала вопрос.
#[gtk::test]
fn attachment_is_dropped_on_another_note() {
    let (server, moved) =
        server_with_files("[x](attachment:0199f000-0000-7000-8000-000000000008)\n");
    let f = start_with("DropNote", &server, |_| ());
    let window = f.application.windows()[0].clone().downcast::<adw::ApplicationWindow>().unwrap();
    assert!(wait(Duration::from_secs(5), || f.window.editor().title() == "a"));
    f.window.editor().show_files(true);
    assert!(wait(Duration::from_secs(5), || shown(&f, "one.pdf")));
    let root: &gtk::Widget = window.upcast_ref();
    let row = |name| holder::<gtk::DropTarget>(root, name).unwrap();
    // На свою же заметку нельзя.
    assert!(!drop_file(root, "one.pdf", &row("a"), 5.0, 5.0));
    assert!(drop_file(root, "one.pdf", &row("b"), 5.0, 5.0));
    assert!(wait(Duration::from_secs(5), || moved.lock().unwrap().len() == 1));
    let call = moved.lock().unwrap()[0].clone();
    assert!(call.contains("00000007 ") && call.contains("000000000004"), "{call}");
    assert!(wait(Duration::from_secs(5), || !shown(&f, "one.pdf")));

    assert!(wait(Duration::from_secs(5), || shown(&f, "two.pdf")));
    assert!(drop_file(root, "two.pdf", &row("b"), 5.0, 5.0));
    assert!(wait(Duration::from_secs(5), || window.visible_dialog().is_some()));
    assert_eq!(moved.lock().unwrap().len(), 1);
    assert!(press(window.visible_dialog().unwrap().upcast_ref(), "Move"));
    assert!(wait(Duration::from_secs(5), || moved.lock().unwrap().len() == 2));
    window.close();
}

/// Расписание проверок выбирают в настройках, правки уходят и без него.
#[gtk::test]
fn schedule_is_chosen_in_settings() {
    use private_notes::schedule;
    let (server, _) = server_with_files("x\n");
    let f = start_with("Schedule", &server, |_| ());
    assert!(wait(Duration::from_secs(5), || shown(&f, "a")));
    assert_eq!(
        (schedule::interval(), schedule::at_start()),
        (Some(Duration::from_secs(300)), true)
    );

    fn row<T: IsA<gtk::Widget> + IsA<adw::PreferencesRow>>(
        widget: &gtk::Widget,
        title: &str,
    ) -> Option<T> {
        if let Some(row) = widget.downcast_ref::<T>()
            && row.upcast_ref::<adw::PreferencesRow>().title() == title
        {
            return Some(row.clone());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if let Some(found) = row(&widget, title) {
                return Some(found);
            }
            child = widget.next_sibling();
        }
        None
    }
    let settings = f.window.settings();
    wait(Duration::from_millis(200), || false);
    let interval = row::<adw::ComboRow>(settings.upcast_ref(), "Check the Server").unwrap();
    let at_start = row::<adw::SwitchRow>(settings.upcast_ref(), "Synchronize at Startup").unwrap();
    assert!(interval.selected() == 1 && at_start.is_active());
    interval.set_selected(4);
    assert_eq!(schedule::interval(), Some(Duration::from_secs(3600)));
    interval.set_selected(0);
    at_start.set_active(false);
    assert_eq!((schedule::interval(), schedule::at_start()), (None, false));
    settings.force_close();
    f.application.windows()[0].close();
    schedule::set(1).unwrap();
    schedule::set_at_start(true).unwrap();
}

/// Картинка скачивается, когда открыли заметку, и остаётся в кэше, пока его не очистят.
#[gtk::test]
fn images_are_downloaded_on_demand() {
    let (server, log) =
        server_with_files("![x](attachment:0199f000-0000-7000-8000-000000000007)\n");
    let f = start_with("Lazy", &server, |_| ());
    let window = f.application.windows()[0].clone();
    let editor = f.window.editor();
    assert!(wait(Duration::from_secs(5), || editor.title() == "a"));
    let downloads = || log.lock().unwrap().iter().filter(|c| *c == "download").count();
    let size = PICTURE.len() as u64;
    assert!(wait(Duration::from_secs(5), || f.store.images_size().unwrap() == size));
    assert!(wait(Duration::from_secs(5), || shown(&f, "Synchronized: ")));
    let note = editor.note();
    editor.open(None);
    editor.open(note);
    wait(Duration::from_millis(400), || false);
    assert_eq!(downloads(), 1);

    let settings = f.window.settings();
    wait(Duration::from_millis(200), || false);
    assert!(press(settings.upcast_ref(), "Clear Cache"));
    assert_eq!(f.store.images_size().unwrap(), 0);
    settings.force_close();
    editor.open(None);
    editor.open(note);
    assert!(wait(Duration::from_secs(5), || downloads() == 2));
    assert!(wait(Duration::from_secs(5), || f.store.images_size().unwrap() == size));
    window.close();
}

/// Окно открывается там, где его закрыли, и запоминает новое место.
#[gtk::test]
fn window_remembers_its_place() {
    use private_notes::placement;
    let f = start("Place", |store| {
        store.create_project("Дом").unwrap();
        for (key, value) in [("width", "900"), ("height", "600"), ("position", "70 60")] {
            store.set_meta(key, Some(value)).unwrap();
        }
    });
    let window = f.application.windows()[0].clone();
    let stands = |place| {
        wait(Duration::from_secs(3), || {
            window.opacity() == 1.0 && placement::position(&window) == Some(place)
        })
    };
    assert!(stands((70, 60)), "{:?}", placement::position(&window));
    assert_eq!(window.default_size(), (900, 600));

    placement::move_to(&window, (120, 90));
    assert!(stands((120, 90)), "{:?}", placement::position(&window));
    window.close();
    assert_eq!(f.store.meta("position").unwrap().as_deref(), Some("120 90"));
}

/// При запуске открыт обзор с последними заметками, оттуда можно попасть в любую.
#[gtk::test]
fn overview_is_opened_first() {
    let f = start("Overview", |store| {
        let home = store.create_project("Дом").unwrap();
        let away = store.create_project("Ранчо").unwrap();
        let kitchen = store.create_category(home, None, "Кухня").unwrap();
        let shelf = store.create_category(home, Some(kitchen), "Полка").unwrap();
        for i in 0..11 {
            let id = store.create_note(away, None).unwrap();
            store.save_note(id, &format!("r{i}"), "x\n").unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        let id = store.create_note(home, Some(shelf)).unwrap();
        store.save_note(id, "Банки", "# Опись\n\n- **соль**\n- рис\n- мука\n").unwrap();
        store.set_meta("project", Some(&away.to_string())).unwrap();
        store.set_meta("storage", Some("3145728 7")).unwrap();
    });
    f.application.windows()[0].close();
    let account = app::account(&f.store).unwrap();
    let again = Window::show(&f.application, f.store.clone(), account, None);
    let root: gtk::Widget = f.application.windows()[0].clone().upcast();
    let settle = || wait(Duration::from_millis(300), || false);
    settle();
    let texts = || visible_labels(&root);
    let shown = texts();
    let has = |text: &str| shown.iter().any(|t| t == text);
    assert!(has("a@example.com") && has("12") && has("7") && has("3MB"), "{shown:?}");
    assert!(has("Дом / Кухня / Полка") && has("Опись\n• соль\n• рис"), "{shown:?}");
    assert!(has("r10") && has("r2") && !has("r1"), "{shown:?}");

    let tab = by_tip(&root, "Overview").and_downcast::<gtk::ToggleButton>().unwrap();
    assert!(tab.is_active());
    let card = by_class(&root, "note-card").and_downcast::<gtk::Button>().unwrap();
    card.emit_clicked();
    settle();
    assert_eq!(again.editor().title(), "Банки");
    assert!(!tab.is_active() && texts().iter().any(|t| t == "Categories"));
    let house = by_tip(&root, "Дом").and_downcast::<gtk::ToggleButton>().unwrap();
    assert!(house.is_active());

    tab.set_active(true);
    settle();
    assert!(texts().iter().any(|t| t == "Recent Notes"));
    // Возврат в проект открывает прежнюю заметку.
    by_tip(&root, "Дом").and_downcast::<gtk::ToggleButton>().unwrap().set_active(true);
    settle();
    assert_eq!(again.editor().title(), "Банки");
    f.application.windows()[0].close();
}

fn by_class(widget: &gtk::Widget, class: &str) -> Option<gtk::Widget> {
    if widget.has_css_class(class) {
        return Some(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = by_class(&widget, class) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

/// Длинный заголовок виден целиком, в списке заметок — не больше трёх строк.
#[gtk::test]
fn long_title_is_wrapped() {
    let long = "очень длинный заголовок заметки ".repeat(12).trim().to_owned();
    let f = start("LongTitle", |store| {
        let project = store.create_project("Дом").unwrap();
        for title in ["a", &long] {
            let id = store.create_note(project, None).unwrap();
            // Длинный текст не должен отнимать место у заголовка.
            store.save_note(id, title, &"x\n\n".repeat(200)).unwrap();
        }
    });
    let window: gtk::Widget = f.application.windows()[0].clone().upcast();
    fn labels(widget: &gtk::Widget, text: &str, out: &mut Vec<gtk::Label>) {
        out.extend(widget.downcast_ref::<gtk::Label>().filter(|l| l.label() == text).cloned());
        let mut child = widget.first_child();
        while let Some(widget) = child {
            labels(&widget, text, out);
            child = widget.next_sibling();
        }
    }
    let card = |text: &str| {
        let mut found = Vec::new();
        labels(&window, text, &mut found);
        found.into_iter().find(|l| l.is_mapped()).unwrap()
    };
    let (short, tall) = (card("a").height(), card(&long));
    assert_eq!(tall.layout().line_count(), 3);
    assert!(tall.layout().is_ellipsized() && tall.height() > short * 2);

    let project = f.store.projects().unwrap()[0].id;
    let notes = f.store.notes(project, NoteFilter::All).unwrap();
    let height = |title: &str| {
        let id = notes.iter().find(|n| n.title == title).unwrap().id;
        f.window.editor().open(Some(id));
        wait(Duration::from_millis(400), || false);
        f.window.editor().title_view().height()
    };
    let one = height("a");
    assert!(height(&long) > one * 2);
    assert_eq!(height("a"), one);
}
