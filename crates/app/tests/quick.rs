//! Окно быстрой заметки. Нужен дисплей:
//! xvfb-run -a cargo test -p private-notes --test quick

use adw::prelude::*;
use gtk::{gio, glib};
use private_notes::login::Account;
use private_notes::quick::{self, CORNERS, Quick};
use private_notes::{app, config, settings};
use private_notes_core::http::{TokenStore, Tokens};
use private_notes_core::store::{Id, NoteFilter, Store};
use serde_json::{Value, json};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PICTURE: &[u8] = include_bytes!("picture.png");
const PROJECT: &str = "0199f000-0000-7000-8000-000000000001";
const CATEGORY: &str = "0199f000-0000-7000-8000-000000000002";
const NOTE: &str = "0199f000-0000-7000-8000-000000000003";

struct Fixed;

impl TokenStore for Fixed {
    fn load(&self) -> Option<Tokens> {
        Some(Tokens { access: "a".into(), refresh: "r".into() })
    }
    fn save(&self, _: &Tokens) {}
    fn clear(&self) {}
}

#[derive(Default)]
struct Saved {
    note: Option<Value>,
    files: Vec<Value>,
}

/// Сервер с одним проектом: хранит одну созданную заметку и её файлы.
fn server() -> (String, Arc<Mutex<Saved>>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let saved = Arc::new(Mutex::new(Saved::default()));
    let state = saved.clone();
    std::thread::spawn(move || {
        while let Ok(mut request) = server.recv() {
            let path = request.url().trim_start_matches("/api/v1").to_owned();
            let path = path.split('?').next().unwrap().to_owned();
            let mut body = Vec::new();
            request.as_reader().read_to_end(&mut body).unwrap();
            let mut state = state.lock().unwrap();
            let page =
                |items: Vec<Value>| json!({"count": items.len(), "next": null, "results": items});
            let answer = match (request.method().as_str(), path.as_str()) {
                ("GET", "/projects") => page(vec![json!({"id": PROJECT, "name": "Дом",
                    "color": "#1C71D8", "icon": "", "description": "", "sort": 1})]),
                ("GET", "/notes") => page(state.note.iter().cloned().collect()),
                ("GET", path) if path.ends_with("/categories") => json!([{"id": CATEGORY,
                    "project": PROJECT, "parent": null, "name": "Разное", "color": "#1C71D8",
                    "icon": "", "sort": 1, "children": []}]),
                (_, path) if path.ends_with("/attachments") => {
                    let id = format!("0199f000-0000-7000-8000-0000000001{:02}", state.files.len());
                    let text = String::from_utf8_lossy(&body);
                    let name = text.split("filename=\"").nth(1).unwrap().split('"').next().unwrap();
                    let file = json!({"id": id, "filename": name, "size": 5, "content_type": "x/y",
                        "is_image": true, "url": "/x", "note": NOTE});
                    state.files.push(file.clone());
                    file
                }
                (method @ ("POST" | "PATCH"), path) if path.starts_with("/notes") => {
                    let fields: Value = serde_json::from_slice(&body).unwrap();
                    let version = if method == "POST" { 0 } else { 1 };
                    let mut note = state.note.take().unwrap_or_else(|| {
                        json!({"id": NOTE, "project": PROJECT, "category": null, "title": "",
                        "sort": 0, "version": version, "text": "",
                        "updated_at": "2027-01-01T10:00:00Z"})
                    });
                    for (key, value) in fields.as_object().unwrap() {
                        if key != "version" {
                            note[key] = value.clone();
                        }
                    }
                    note["version"] = json!(note["version"].as_u64().unwrap() + 1);
                    note["attachments"] = json!(state.files);
                    state.note = Some(note.clone());
                    note
                }
                ("GET", path) if path.starts_with("/notes/") => state.note.clone().unwrap(),
                _ => page(vec![]),
            };
            let _ = request.respond(tiny_http::Response::from_string(answer.to_string()));
        }
    });
    (base, saved)
}

fn wait(done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while !done() {
        if Instant::now() > end {
            return false;
        }
        glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

fn pause(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    wait(|| Instant::now() > end);
}

struct Setup {
    app: adw::Application,
    store: Rc<Store>,
    project: Id,
}

/// Своя пустая папка данных: настоящие заметки, настройки и шина не затрагиваются.
fn setup(name: &str) -> Setup {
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
    Store::open(&quick::draft_dir()).unwrap().wipe().unwrap();
    let _ = std::fs::remove_dir_all(home.join("config"));
    let project = store.create_project("Дом").unwrap();
    let app = adw::Application::builder()
        .application_id(format!("io.github.evilx.PrivateNotes.Quick{name}"))
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    Setup { app, store, project }
}

impl Setup {
    fn open(&self, server: &str) -> Rc<Quick> {
        let account =
            Account { server: server.into(), email: "me@example.com".into(), user_id: "1".into() };
        let quick = Quick::show(
            &self.app,
            self.store.clone(),
            &quick::draft_dir(),
            account,
            Arc::new(Fixed),
        );
        let quick = quick.unwrap();
        pause(300);
        quick
    }

    fn place(&self, category: Option<Id>) {
        let category = category.map(|id| id.to_string()).unwrap_or_default();
        self.store.set_meta("quick-place", Some(&format!("{} {category}", self.project))).unwrap();
    }

    fn notes(&self) -> usize {
        self.store.notes(self.project, NoteFilter::All).unwrap().len()
    }
}

const NOWHERE: &str = "http://127.0.0.1:1";

fn all<T: IsA<gtk::Widget>>(widget: &impl IsA<gtk::Widget>) -> Vec<T> {
    fn walk<T: IsA<gtk::Widget>>(widget: &gtk::Widget, out: &mut Vec<T>) {
        if !widget.is_visible() {
            return;
        }
        out.extend(widget.downcast_ref::<T>().cloned());
        let mut child = widget.first_child();
        while let Some(widget) = child {
            walk(&widget, out);
            child = widget.next_sibling();
        }
    }
    let mut out = Vec::new();
    walk(widget.upcast_ref(), &mut out);
    out
}

fn shows(widget: &impl IsA<gtk::Widget>, text: &str) -> bool {
    all::<gtk::Label>(widget).iter().any(|l| l.label().contains(text))
}

fn press(widget: &impl IsA<gtk::Widget>, name: &str) {
    let buttons = all::<gtk::Button>(widget);
    let button = buttons.iter().find(|b| {
        b.label().is_some_and(|l| l == name)
            || all::<gtk::Label>(*b).iter().any(|l| l.label() == name)
    });
    button.unwrap_or_else(|| panic!("нет кнопки {name}")).emit_clicked();
}

fn write(quick: &Quick, title: &str, text: &str) {
    let entries = all::<gtk::Entry>(quick.window());
    entries[0].set_text(title);
    quick.editor().text_view().buffer().insert_at_cursor(text);
}

#[test]
fn window_keeps_the_margin() {
    let at = |name: &str, size| {
        let corner = CORNERS.iter().find(|(n, _)| *n == name).unwrap().1;
        quick::position(corner, (100, 30, 1000, 800), size)
    };
    let size = (400, 300);
    assert_eq!(at("top-left", size), (120, 50));
    assert_eq!(at("top-right", size), (680, 50));
    assert_eq!(at("bottom-left", size), (120, 510));
    assert_eq!(at("bottom-right", size), (680, 510));
    assert_eq!(at("center", size), (400, 280));
    // Окно больше экрана: заголовок всё равно виден.
    assert_eq!(at("bottom-right", (2000, 2000)), (120, 50));
}

/// Закрытое окно возвращает ту же заметку, отменённое — пустую.
#[gtk::test]
fn draft_lives_until_cancelled() {
    let setup = setup("Draft");
    let quick = setup.open(NOWHERE);
    write(&quick, "список", "молоко");
    quick.add_files(&[("a.pdf".into(), b"%PDF".to_vec())]);
    quick.window().close();
    drop(quick);
    pause(100);
    assert_eq!(setup.notes(), 0, "заметка не сохраняется сама");

    let quick = setup.open(NOWHERE);
    assert_eq!(quick.editor().title(), "список");
    let focus = gtk::prelude::GtkWindowExt::focus(quick.window()).unwrap();
    assert!(focus.is::<gtk::TextView>(), "заголовок не выделен: {focus:?}");
    press(quick.window(), "Cancel");
    pause(300);
    assert!(quick.window().is_visible(), "сначала вопрос");
    press(quick.window(), "Discard");
    assert!(wait(|| !quick.window().is_visible()));
    drop(quick);

    let quick = setup.open(NOWHERE);
    assert_eq!(quick.editor().title(), "");
    press(quick.window(), "Cancel");
    assert!(wait(|| !quick.window().is_visible()), "пустую удаляют без вопроса");
    assert_eq!(setup.notes(), 0);
}

#[gtk::test]
fn size_is_remembered() {
    let setup = setup("Size");
    let quick = setup.open(NOWHERE);
    quick.window().set_default_size(610, 470);
    pause(300);
    quick.window().close();
    drop(quick);
    let quick = setup.open(NOWHERE);
    assert_eq!(quick.window().default_size(), (610, 470));
    quick.window().close();
}

/// Файлы уходят на сервер только при сохранении, окно ждёт их под загрузчиком.
#[gtk::test]
fn save_sends_note_with_files() {
    let setup = setup("Save");
    setup.store.wipe().unwrap();
    let (base, saved) = server();
    // Проект и категория приходят с сервера.
    let remote =
        private_notes_core::http::HttpRemote::new(base.clone(), Arc::new(Fixed), "en".into());
    private_notes_core::sync::sync_once(&setup.store, &remote, "", &|| ()).unwrap();
    let project = setup.store.projects().unwrap()[0].id;
    let category = setup.store.categories(project).unwrap()[0].id;
    setup.store.set_meta("quick-place", Some(&format!("{project} {category}"))).unwrap();

    let quick = setup.open(&base);
    assert!(shows(quick.window(), "Дом / Разное"));
    write(&quick, "быстрая", "текст ");
    quick.add_files(&[("a.png".into(), PICTURE.to_vec()), ("b.pdf".into(), b"%PDF".to_vec())]);
    pause(500);
    assert!(saved.lock().unwrap().note.is_none() && saved.lock().unwrap().files.is_empty());

    press(quick.window(), "Save");
    assert!(shows(quick.window(), "Sending the note"));
    assert!(wait(|| !quick.window().is_visible()), "окно закрывается само");
    let saved = saved.lock().unwrap();
    let note = saved.note.as_ref().unwrap();
    assert_eq!((&note["title"], &note["category"]), (&json!("быстрая"), &json!(CATEGORY)));
    assert_eq!(saved.files.len(), 2);
    for file in &saved.files {
        let text = note["text"].as_str().unwrap();
        assert!(text.contains(file["id"].as_str().unwrap()), "{text}");
    }
    drop(quick);
    let quick = setup.open(&base);
    assert_eq!(quick.editor().title(), "", "черновик очищен");
    quick.window().close();
}

#[gtk::test]
fn offline_note_stays_here() {
    let setup = setup("Offline");
    setup.place(None);
    let quick = setup.open(NOWHERE);
    press(quick.window(), "Save");
    pause(100);
    assert_eq!(setup.notes(), 0, "пустая не сохраняется");
    write(&quick, "без сети", "");
    press(quick.window(), "Save");
    assert!(wait(|| shows(quick.window(), "saved on this computer")));
    assert_eq!(setup.notes(), 1);
    press(quick.window(), "Close");
    assert!(wait(|| !quick.window().is_visible()));
}

/// Категорию не выбрали или удалили: окно спрашивает и запоминает ответ.
#[gtk::test]
fn unknown_place_is_asked() {
    let setup = setup("Ask");
    setup.place(Some(Id::new_v4()));
    let quick = setup.open(NOWHERE);
    write(&quick, "куда", "");
    press(quick.window(), "Save");
    pause(300);
    assert_eq!(setup.notes(), 0);
    press(quick.window(), "Choose");
    assert!(wait(|| setup.notes() == 1));
    let places = quick::places(&setup.store).unwrap();
    assert_eq!(quick::place(&setup.store, &places), Some((setup.project, None)));
    assert!(wait(|| shows(quick.window(), "saved on this computer")));
    quick.window().close();
}

#[gtk::test]
fn settings_choose_place_and_corner() {
    let setup = setup("Settings");
    let window = adw::ApplicationWindow::builder()
        .application(&setup.app)
        .default_width(900)
        .default_height(900)
        .content(&gtk::Box::new(gtk::Orientation::Vertical, 0))
        .build();
    window.present();
    settings::show(&window, Some(setup.store.clone()), || ());
    pause(500);
    assert!(shows(&window, "Ask when saving"));
    let rows = all::<adw::ActionRow>(&window);
    let place = rows.iter().find(|r| r.title() == "Category for Quick Notes").unwrap();
    place.emit_by_name::<()>("activated", &[]);
    pause(300);
    press(&window, "Choose");
    assert!(wait(|| place.subtitle().is_some_and(|s| s == "Дом")));
    let combos = all::<adw::ComboRow>(&window);
    let corner = combos.iter().find(|r| r.title() == "Quick Note Window").unwrap();
    corner.set_selected(4);
    assert_eq!(config::get("quick-corner").as_deref(), Some("bottom-right"));
    window.close();
}
