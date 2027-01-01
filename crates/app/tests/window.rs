//! Нужен дисплей: xvfb-run -a cargo test -p private-notes --test window

use adw::prelude::*;
use gtk::{gio, glib};
use private_notes::app;
use private_notes::window::Window;
use private_notes_core::http::Tokens;
use private_notes_core::store::Store;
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
    _silent: std::net::TcpListener,
    application: adw::Application,
    store: Rc<Store>,
    window: Rc<Window>,
}

/// Окно с одним проектом и сервером, который принимает соединения и молчит.
fn start(name: &str, fill: impl Fn(&Store)) -> Fixture {
    // Тест не должен видеть настоящие заметки и хранилище ключей. Каталог GLib
    // запоминает один раз, поэтому он общий, а база в нём стирается.
    static HOME: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    let home = HOME.get_or_init(|| tempfile::tempdir().unwrap()).path();
    unsafe {
        std::env::set_var("XDG_DATA_HOME", home);
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent");
    }
    assert!(app::data_dir().starts_with(home));
    adw::init().unwrap();
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let server = format!("http://{}", silent.local_addr().unwrap());

    let store = Rc::new(Store::open(&app::data_dir()).unwrap());
    store.wipe().unwrap();
    fill(&store);
    for (key, value) in [("server", server.as_str()), ("email", "a@example.com"), ("user_id", "1")]
    {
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
    wait(Duration::from_millis(500), || false);
    Fixture { _silent: silent, application, store, window }
}

/// Выход подтверждён, сервер молчит, окно закрыли: данные всё равно стираются.
#[gtk::test]
fn logout_finishes_after_the_window_is_closed() {
    let Fixture { application, store, window, _silent, .. } = start("Logout", |store| {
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
