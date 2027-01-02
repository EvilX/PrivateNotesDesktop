//! Окна, которые работают прямо с сервером. Нужен дисплей:
//! xvfb-run -a cargo test -p private-notes --test online

use adw::prelude::*;
use gtk::{gio, glib};
use private_notes::{account, files, login, shares};
use private_notes_core::http::{HttpRemote, TokenStore, Tokens};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const ID: &str = "0199f000-0000-7000-8000-000000000001";

type Calls = Arc<Mutex<Vec<(String, Value)>>>;

/// Сервер, который отвечает через `handler` и записывает запросы.
fn serve(handler: impl Fn(&str, &Value) -> (u16, Value) + Send + 'static) -> (String, Calls) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let calls = Calls::default();
    let log = calls.clone();
    std::thread::spawn(move || {
        while let Ok(mut request) = server.recv() {
            let mut body = Vec::new();
            request.as_reader().read_to_end(&mut body).unwrap();
            let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let path = request.url().trim_start_matches("/api/v1").to_owned();
            let call = format!("{} {path}", request.method());
            let (status, answer) = handler(&call, &body);
            log.lock().unwrap().push((call, body));
            let text = if answer.is_null() { String::new() } else { answer.to_string() };
            let _ =
                request.respond(tiny_http::Response::from_string(text).with_status_code(status));
        }
    });
    (base, calls)
}

fn error(status: u16, code: &str) -> (u16, Value) {
    (status, json!({"code": code, "detail": format!("detail {code}"), "fields": {}}))
}

struct Fixed;

impl TokenStore for Fixed {
    fn load(&self) -> Option<Tokens> {
        Some(Tokens { access: "a".into(), refresh: "r".into() })
    }
    fn save(&self, _: &Tokens) {}
    fn clear(&self) {}
}

fn remote(base: String) -> HttpRemote {
    HttpRemote::new(base, Arc::new(Fixed), "en".into())
}

fn wait(done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while !done() {
        if Instant::now() > end {
            return false;
        }
        glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

fn app(name: &str) -> adw::Application {
    adw::init().unwrap();
    let app = adw::Application::builder()
        .application_id(format!("io.github.evilx.PrivateNotes.Online{name}"))
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    app
}

fn window(name: &str) -> adw::ApplicationWindow {
    let window = adw::ApplicationWindow::builder()
        .application(&app(name))
        .default_width(900)
        .default_height(700)
        .content(&gtk::Box::new(gtk::Orientation::Vertical, 0))
        .build();
    window.present();
    window
}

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

/// Кнопка по подписи или подсказке.
fn button(widget: &impl IsA<gtk::Widget>, name: &str) -> Option<gtk::Button> {
    all::<gtk::Button>(widget).into_iter().find(|b| {
        b.label().is_some_and(|l| l == name)
            || b.tooltip_text().is_some_and(|t| t == name)
            || all::<gtk::Label>(b).iter().any(|l| l.label() == name)
    })
}

fn press(widget: &impl IsA<gtk::Widget>, name: &str) {
    button(widget, name).unwrap_or_else(|| panic!("нет кнопки {name}")).emit_clicked();
}

fn fill(widget: &impl IsA<gtk::Widget>, title: &str, text: &str) {
    let rows = all::<adw::EntryRow>(widget);
    let row = rows.iter().find(|r| r.title() == title);
    row.unwrap_or_else(|| panic!("нет поля {title}")).set_text(text);
}

const CODE: &str = "Code from the app or a recovery code";

/// Сервер спрашивает код, неверный можно ввести заново.
#[gtk::test]
fn login_asks_for_the_code() {
    let (base, calls) = serve(|call, body| match (call, body["code"].as_str()) {
        ("GET /status", _) => (200, json!({"setup_complete": true})),
        (_, None) => error(403, "two_factor_required"),
        (_, Some("123456")) => {
            (200, json!({"access": "a", "refresh": "r", "user": {"id": ID, "email": "e"}}))
        }
        _ => error(400, "invalid_code"),
    });
    let done = Rc::new(RefCell::new(None));
    let result = done.clone();
    let window = login::show(&app("Login"), None, None, move |_, session| {
        result.replace(Some(session.email));
    });
    fill(&window, "Server address", &base);
    fill(&window, "Email", "me@example.com");
    fill(&window, "Password", "secret");
    assert!(!all::<adw::EntryRow>(&window).iter().any(|r| r.title() == CODE));
    press(&window, "Log In");
    assert!(wait(|| all::<adw::EntryRow>(&window).iter().any(|r| r.title() == CODE)));
    fill(&window, CODE, "000000");
    press(&window, "Log In");
    assert!(wait(|| shows(&window, "detail invalid_code")));
    fill(&window, CODE, "123456");
    press(&window, "Log In");
    assert!(wait(|| done.borrow().is_some()));
    assert_eq!(done.take().unwrap(), "e");
    assert_eq!(calls.lock().unwrap().last().unwrap().1["code"], "123456");
}

/// Аккаунт ждёт удаления: вернуть его можно только после вопроса.
#[gtk::test]
fn login_restores_an_account() {
    let (base, calls) = serve(|call, _| match call {
        "GET /status" => (200, json!({"setup_complete": true})),
        "POST /auth/login" => error(403, "account_pending_deletion"),
        _ => (200, json!({"access": "a", "refresh": "r", "user": {"id": ID, "email": "e"}})),
    });
    let done = Rc::new(Cell::new(false));
    let result = done.clone();
    let window = login::show(&app("Restore"), None, None, move |_, _| result.set(true));
    fill(&window, "Server address", &base);
    fill(&window, "Email", "me@example.com");
    fill(&window, "Password", "secret");
    press(&window, "Log In");
    assert!(wait(|| window.visible_dialog().is_some()));
    assert!(calls.lock().unwrap().iter().all(|(call, _)| call != "POST /auth/restore"));
    press(&window.visible_dialog().unwrap(), "Restore Account");
    assert!(wait(|| done.get()));
}

#[gtk::test]
fn links_are_created_and_deleted() {
    let exists = Mutex::new(false);
    let (base, calls) = serve(move |call, _| {
        let share = json!({"id": ID, "url": "https://n.example/s/x", "has_password": true});
        let mut exists = exists.lock().unwrap();
        match call.split(' ').next().unwrap() {
            "GET" if *exists => (200, json!([share])),
            "GET" => (200, json!([])),
            "POST" => {
                *exists = true;
                (201, share)
            }
            _ => {
                *exists = false;
                (204, Value::Null)
            }
        }
    });
    let window = window("Shares");
    let dialog = shares::show(&window, remote(base), ID.parse().unwrap());
    assert!(wait(|| shows(&dialog, "No links yet")));
    fill(&dialog, "Password (optional)", "секрет");
    press(&dialog, "Create Link");
    assert!(wait(
        || shows(&dialog, "https://n.example/s/x") && shows(&dialog, "Password protected")
    ));
    assert_eq!(calls.lock().unwrap()[1].1, json!({"password": "секрет"}));
    // Пароль не достаётся следующей ссылке.
    assert!(all::<adw::EntryRow>(&dialog).iter().all(|r| r.text().is_empty()));
    press(&dialog, "Delete Link");
    assert!(wait(|| shows(&dialog, "No links yet")));
}

#[gtk::test]
fn failed_list_can_be_retried() {
    let failed = Mutex::new(false);
    let (base, _) = serve(move |_, _| {
        if std::mem::replace(&mut *failed.lock().unwrap(), true) {
            (200, json!([]))
        } else {
            error(503, "storage_unavailable")
        }
    });
    let window = window("Retry");
    let dialog = shares::show(&window, remote(base), ID.parse().unwrap());
    assert!(wait(|| shows(&dialog, "detail storage_unavailable")));
    press(&dialog, "Try Again");
    assert!(wait(|| shows(&dialog, "No links yet")));
}

/// Список следует за заметкой, число и объём сообщаются кнопке над ней.
#[gtk::test]
fn attachments_follow_the_note() {
    use private_notes::files::{FileEvent, Files};
    const OTHER: &str = "0199f000-0000-7000-8000-000000000002";
    let (base, calls) = serve(|call, _| {
        let files = match call.ends_with(OTHER) {
            true => json!([]),
            false => json!([{"id": ID, "filename": "a <b>.pdf", "content_type": "application/pdf",
                "size": 2048, "is_image": false, "url": "/x"}]),
        };
        let info = json!({"id": ID, "project": ID, "category": null, "title": "t", "sort": 0,
            "version": 1, "updated_at": "", "text": "", "attachments": files});
        (200, info)
    });
    let window = window("Files");
    let counts = Rc::new(RefCell::new(Vec::new()));
    let log = counts.clone();
    let files = Files::new(move |event| {
        if let FileEvent::Count(count) = event {
            log.borrow_mut().push(count);
        }
    });
    window.set_content(Some(files.widget()));
    let add = || button(files.widget(), "Attach Files…").unwrap();
    files.follow(None, None, 0, false);
    assert!(shows(files.widget(), "There is no connection") && !add().is_sensitive());

    let remote = remote(base);
    files.follow(Some(remote.clone()), None, 0, false);
    assert!(shows(files.widget(), "not on the server yet") && !add().is_sensitive());
    files.follow(Some(remote.clone()), ID.parse().ok(), 0, false);
    assert!(wait(|| shows(files.widget(), "a <b>.pdf") && shows(files.widget(), "2KB")));
    assert!(add().is_sensitive());
    assert_eq!(counts.borrow().last(), Some(&Some((1, 2048))));

    // Без изменений повторного запроса нет, новая картинка на сервере его вызывает.
    let asked = || calls.lock().unwrap().len();
    files.follow(Some(remote.clone()), ID.parse().ok(), 0, false);
    let later = Instant::now() + Duration::from_millis(500);
    wait(|| Instant::now() > later);
    assert_eq!(asked(), 1);
    files.follow(Some(remote.clone()), ID.parse().ok(), 1, false);
    assert!(wait(|| asked() == 2));

    files.follow(Some(remote), OTHER.parse().ok(), 0, false);
    assert!(!shows(files.widget(), "a <b>.pdf"));
    assert_eq!(counts.borrow().last(), Some(&None));
    assert!(wait(|| shows(files.widget(), "No attachments yet")));
    assert_eq!(counts.borrow().last(), Some(&Some((0, 0))));
}

#[gtk::test]
fn attachment_is_renamed() {
    use private_notes::files::Files;
    let name = Mutex::new("план.pdf".to_owned());
    let (base, calls) = serve(move |call, body| {
        let mut name = name.lock().unwrap();
        if call.starts_with("PATCH") {
            *name = body["filename"].as_str().unwrap().into();
        }
        let file = json!({"id": ID, "filename": *name, "content_type": "application/pdf",
            "size": 2048, "is_image": false, "url": "/x"});
        if call.starts_with("PATCH") {
            return (200, file);
        }
        (
            200,
            json!({"id": ID, "project": ID, "category": null, "title": "t", "sort": 0,
            "version": 1, "updated_at": "", "text": "", "attachments": [file]}),
        )
    });
    let window = window("Rename");
    let files = Files::new(|_| ());
    window.set_content(Some(files.widget()));
    files.follow(Some(remote(base)), ID.parse().ok(), 0, false);
    assert!(wait(|| shows(files.widget(), "план.pdf")));
    files.rename(ID.parse().unwrap(), "проект.pdf");
    assert!(wait(|| shows(files.widget(), "проект.pdf") && !shows(files.widget(), "план.pdf")));
    let calls = calls.lock().unwrap();
    let call = calls.iter().find(|(call, _)| call.starts_with("PATCH")).unwrap();
    assert!(call.0.ends_with(&format!("/attachments/{ID}")), "{}", call.0);
    assert_eq!(call.1, json!({"filename": "проект.pdf"}));
}

/// Занятое место в аккаунте. Старый сервер его не считает, тогда раздела нет.
#[gtk::test]
fn account_shows_used_space() {
    for known in [true, false] {
        let (base, _) = serve(move |call, _| match call {
            "GET /me/storage" if known => (
                200,
                json!({"attachments": 1_572_864, "attachments_count": 3, "text": 2048,
                    "notes_count": 12, "trash": 3072, "trash_count": 4}),
            ),
            "GET /me" => {
                (200, json!({"email": "e", "two_factor_enabled": false, "recovery_codes_left": 0}))
            }
            "GET /me/sessions" => (200, json!([])),
            _ => error(404, "not_found"),
        });
        let window = window(if known { "Space" } else { "OldServer" });
        let dialog = account::show(&window, remote(base), || (), |_| ());
        if known {
            assert!(wait(|| shows(&dialog, "1.5MB") && shows(&dialog, "2KB")));
            assert!(shows(&dialog, "Files: 3") && shows(&dialog, "Notes: 12"));
            assert!(shows(&dialog, "3KB") && shows(&dialog, "Notes and files: 4"));
        } else {
            assert!(wait(|| !shows(&dialog, "Space Used")));
        }
    }
}

#[gtk::test]
fn file_names_are_safe() {
    assert_eq!(files::safe_name("отчёт 1.pdf"), "отчёт 1.pdf");
    assert_eq!(files::safe_name("../../.bashrc"), "_.._.bashrc");
    assert_eq!(files::safe_name("a/b\n\0.txt"), "a_b.txt");
    assert_eq!(files::safe_name(".."), "file");
    assert_eq!(files::safe_name(""), "file");
    let long = files::safe_name(&format!("{}.pdf", "я".repeat(300)));
    assert!(long.len() <= 200 && long.ends_with(".pdf"), "{long}");
}

/// QR-код, пароль и код, затем резервные коды; после этого защита включена.
#[gtk::test]
fn two_factor_is_turned_on() {
    let on = Mutex::new(false);
    let (base, calls) = serve(move |call, body| {
        let mut on = on.lock().unwrap();
        match call {
            "GET /me" => (
                200,
                json!({"email": "me@example.com", "two_factor_enabled": *on,
                    "recovery_codes_left": if *on { 2 } else { 0 }}),
            ),
            "GET /me/sessions" => (
                200,
                json!([{"id": ID, "client": "This", "ip": "192.0.2.1", "is_current": true,
                        "last_seen_at": "2027-01-01T10:00:00Z"},
                       {"id": ID, "client": "Firefox, Linux", "ip": null, "is_current": false,
                        "last_seen_at": "2027-01-01T09:00:00Z"}]),
            ),
            "POST /me/2fa/setup" => {
                (200, json!({"secret": "KEY234", "otpauth_url": "otpauth://totp/x?secret=KEY234"}))
            }
            "POST /me/2fa/enable" if body["code"] == "123456" => {
                *on = true;
                (200, json!({"recovery_codes": ["aaaa-1111", "bbbb-2222"]}))
            }
            "POST /me/2fa/enable" => error(400, "invalid_code"),
            _ => (204, Value::Null),
        }
    });
    let window = window("TwoFactor");
    let dialog = account::show(&window, remote(base), || (), |_| ());
    assert!(wait(|| shows(&dialog, "me@example.com") && shows(&dialog, "Firefox, Linux")));
    // Текущую сессию отсюда не закрыть.
    let close = all::<gtk::Button>(&dialog);
    let close = close.iter().filter(|b| b.tooltip_text().is_some_and(|t| t == "Close Session"));
    assert_eq!(close.count(), 1);

    press(&dialog, "Turn On…");
    assert!(wait(|| shows(&window, "KEY234")));
    assert!(all::<gtk::Picture>(&window).iter().any(|p| p.paintable().is_some()));
    fill(&window, "Your password", "secret");
    fill(&window, "Code from the app", "000000");
    press(&window, "Turn On");
    assert!(wait(|| shows(&window, "detail invalid_code")));
    fill(&window, "Code from the app", "123456");
    press(&window, "Turn On");
    assert!(wait(|| shows(&window, "aaaa-1111")));
    assert!(wait(|| shows(&dialog, "On. Recovery codes left: 2")));
    let calls = calls.lock().unwrap();
    let sent = calls.iter().rfind(|(call, _)| call == "POST /me/2fa/enable").unwrap();
    assert_eq!(sent.1, json!({"password": "secret", "code": "123456"}));
}

/// После смены пароля сессия закрыта: нужно войти снова.
#[gtk::test]
fn password_change_ends_the_session() {
    let (base, calls) = serve(|call, _| match call {
        "GET /me" => {
            (200, json!({"email": "e", "two_factor_enabled": false, "recovery_codes_left": 0}))
        }
        "GET /me/sessions" => (200, json!([])),
        _ => (204, Value::Null),
    });
    let window = window("Password");
    let ended = Rc::new(Cell::new(false));
    let result = ended.clone();
    let dialog = account::show(&window, remote(base), move || result.set(true), |_| ());
    fill(&dialog, "Current password", "old");
    fill(&dialog, "New password", "new-1");
    fill(&dialog, "New password again", "new-2");
    press(&dialog, "Change Password");
    assert!(wait(|| shows(&dialog, "The passwords do not match")));
    fill(&dialog, "New password again", "new-1");
    press(&dialog, "Change Password");
    assert!(wait(|| ended.get()));
    let calls = calls.lock().unwrap();
    assert!(calls.iter().filter(|(call, _)| call == "POST /me/password").count() == 1);
}

const OTHER: &str = "0199f000-0000-7000-8000-000000000002";

fn page(items: Value) -> (u16, Value) {
    (200, json!({"count": items.as_array().unwrap().len(), "next": null, "results": items}))
}

fn file(name: &str) -> Value {
    json!({"id": OTHER, "filename": name, "content_type": "x/y", "size": 2048,
        "is_image": false, "url": "/x", "note": ID})
}

fn store() -> (tempfile::TempDir, Rc<private_notes_core::store::Store>) {
    let dir = tempfile::tempdir().unwrap();
    let store = Rc::new(private_notes_core::store::Store::open(dir.path()).unwrap());
    (dir, store)
}

/// Заметка возвращается на место сразу, а если места нет — в выбранное.
#[gtk::test]
fn trash_restores_notes() {
    use private_notes::trash::{self, Restored};
    for exists in [true, false] {
        // Корзина думает, что место есть, даже если его уже удалили.
        let (base, calls) = serve(move |call, body| match call.split('?').next().unwrap() {
            "GET /trash/notes" => page(json!([{"id": ID, "title": "Борщ <b>",
                "deleted_at": "2027-01-01T10:00:00Z", "place": "Дом / Кухня", "place_exists": true}])),
            "GET /trash/files" => page(json!([])),
            "GET /projects" => page(json!([{"id": OTHER, "name": "Дача", "color": "#1C71D8",
                "icon": "", "description": "", "sort": 10}])),
            call if call.ends_with("/categories") => (
                200,
                json!([{"id": ID, "project": OTHER,
                "parent": null, "name": "Полка", "color": "#1C71D8", "icon": "", "children": []}]),
            ),
            _ if !exists && body["project"].is_null() => error(409, "place_gone"),
            _ => (
                200,
                json!({"id": ID, "project": OTHER, "category": null, "title": "t",
                "sort": 0, "version": 1, "updated_at": "", "text": "", "attachments": []}),
            ),
        });
        let window = window(if exists { "TrashNote" } else { "TrashPlace" });
        let done = Rc::new(Cell::new(None));
        let (result, (_dir, store)) = (done.clone(), store());
        let trash = trash::show(&window, remote(base), store, move |restored| {
            if let Restored::Note(id) = restored {
                result.set(Some(id));
            }
        });
        let dialog = trash.dialog.clone();
        drop(trash);
        assert!(wait(|| shows(&dialog, "Борщ <b>") && shows(&dialog, "Дом / Кухня")));
        press(&dialog, "Restore");
        if !exists {
            assert!(wait(|| shows(&window, "Where to Restore the Note?")));
            let question = window.visible_dialog().unwrap();
            assert!(shows(&question, "Дача"));
            let rows = all::<adw::ComboRow>(&question);
            rows.iter().find(|r| r.title() == "Category").unwrap().set_selected(1);
            press(&question, "Restore");
        }
        assert!(wait(|| done.get().is_some()), "{exists}");
        assert_eq!(done.get().unwrap().to_string(), ID);
        let last = calls.lock().unwrap().last().unwrap().clone();
        assert_eq!(last.0, format!("POST /trash/notes/{ID}/restore"));
        let place = json!({"project": OTHER, "category": ID});
        assert_eq!(last.1, if exists { json!({}) } else { place });
    }
}

#[gtk::test]
fn trash_is_emptied_after_a_question() {
    let gone = Mutex::new(false);
    let (base, calls) = serve(move |call, _| {
        let mut gone = gone.lock().unwrap();
        match call.split('?').next().unwrap() {
            "GET /trash/files" if !*gone => page(json!([{"id": ID, "filename": "a.pdf",
                "content_type": "x/y", "size": 2048, "is_image": false, "place": "Борщ",
                "deleted_at": "2027-01-01T10:00:00Z", "place_exists": false}])),
            "DELETE /trash/files" => {
                *gone = true;
                (204, Value::Null)
            }
            call if call.starts_with("DELETE") => (204, Value::Null),
            _ => page(json!([])),
        }
    });
    let window = window("TrashEmpty");
    let (_dir, store) = store();
    let trash = private_notes::trash::show(&window, remote(base), store, |_| ());
    let dialog = trash.dialog.clone();
    drop(trash);
    let pages = all::<adw::PreferencesPage>(&dialog);
    let page = |title: &str| pages.iter().find(|p| p.title() == title).unwrap();
    let (notes, files) = (page("Notes"), page("Files"));
    assert!(wait(|| shows(notes, "Nothing here")));
    assert!(button(notes, "Empty…").is_none());
    dialog.set_visible_page(files);
    assert!(wait(|| shows(files, "a.pdf") && shows(files, "Борщ (deleted) · 2KB")));
    press(files, "Delete Forever");
    assert!(wait(|| shows(&window, "Delete “a.pdf” Forever?")));
    press(&window.visible_dialog().unwrap(), "Delete Forever");
    let sent = |call: &str| calls.lock().unwrap().iter().any(|(c, _)| c == call);
    assert!(wait(|| sent(&format!("DELETE /trash/files/{ID}"))));
    press(files, "Empty…");
    assert!(wait(|| shows(&window, "Empty the Trash?")));
    press(&window.visible_dialog().unwrap(), "Empty");
    assert!(wait(|| sent("DELETE /trash/files") && shows(files, "Nothing here")));
}

/// Загруженное кнопкой над текстом сообщается по порядку, даже если дальше сбой.
#[gtk::test]
fn uploaded_files_are_reported_in_order() {
    use private_notes::files::{FileEvent, Files};
    let sent = Mutex::new(0);
    let (base, _) = serve(move |call, _| {
        if call.starts_with("GET") {
            return error(404, "not_found");
        }
        let mut sent = sent.lock().unwrap();
        *sent += 1;
        if *sent == 3 {
            error(503, "storage_unavailable")
        } else {
            (201, file(&format!("{sent}.pdf")))
        }
    });
    let window = window("Upload");
    let log = Rc::new(RefCell::new(Vec::new()));
    let events = log.clone();
    let files = Files::new(move |event| match event {
        FileEvent::Uploaded(files) => {
            events.borrow_mut().extend(files.into_iter().map(|(file, _)| file.filename))
        }
        FileEvent::Message(text) => events.borrow_mut().push(text),
        _ => {}
    });
    window.set_content(Some(files.widget()));
    let (remote, note) = (remote(base), ID.parse().unwrap());
    files.follow(Some(remote.clone()), Some(note), 0, false);
    let chosen = || ["a", "b", "c"].map(|name| (name.to_owned(), vec![1])).to_vec();
    files.upload(&remote, note, chosen(), true);
    assert!(wait(|| log.borrow().len() == 4));
    assert_eq!(*log.borrow(), ["Uploading…", "1.pdf", "2.pdf", "detail storage_unavailable"]);
    // С панели файлы в текст не попадают.
    log.borrow_mut().clear();
    files.upload(&remote, note, chosen(), false);
    wait(|| button(files.widget(), "Attach Files…").is_some());
    assert!(log.borrow().is_empty());
}

/// Ссылки всех заметок: замок, следующая страница, удаление и переход к заметке.
#[gtk::test]
fn account_lists_public_links() {
    const LAST: &str = "0199f000-0000-7000-8000-000000000003";
    let share = |id: &str, title: &str, locked: bool| {
        json!({"id": id, "url": "https://n/s/x", "has_password": locked,
            "created_at": "2027-01-01T10:00:00Z",
            "note": {"id": id, "title": title, "project": ID, "category": null}})
    };
    let left = Mutex::new(vec![
        share(ID, "Secret <b>soup</b>", true),
        share("0199f000-0000-7000-8000-000000000002", "", false),
        share(LAST, "Plain", false),
    ]);
    let (base, calls) = serve(move |call, _| {
        let mut left = left.lock().unwrap();
        // По две на странице.
        let page = |left: &[Value], n: usize| {
            let results: Vec<_> = left.iter().skip(n * 2 - 2).take(2).cloned().collect();
            let next = (left.len() > n * 2).then_some("x");
            (200, json!({"count": left.len(), "next": next, "results": results}))
        };
        match call {
            "GET /shares?page=1&page_size=50" => page(&left, 1),
            "GET /shares?page=2&page_size=50" => page(&left, 2),
            _ if call.starts_with("DELETE /shares/") => {
                left.remove(0);
                (204, Value::Null)
            }
            _ => error(404, "not_found"),
        }
    });
    let window = window("Links");
    let opened = Rc::new(Cell::new(None));
    let result = opened.clone();
    let dialog = account::show(&window, remote(base), || (), move |id| result.set(Some(id)));
    assert!(wait(|| shows(&dialog, "Secret <b>soup</b>") && shows(&dialog, "Untitled")));
    let locks = || {
        let images = all::<gtk::Image>(&dialog);
        let tip = Some("Password protected".into());
        images.iter().filter(|i| i.tooltip_text() == tip).count()
    };
    assert_eq!(locks(), 1);
    assert!(!shows(&dialog, "Plain"));
    press(&dialog, "Show More");
    assert!(wait(|| shows(&dialog, "Plain")));
    assert!(button(&dialog, "Show More").is_none());

    press(&dialog, "Delete Link");
    let question = || {
        all::<gtk::Button>(&window)
            .into_iter()
            .find(|b| all::<gtk::Label>(b).iter().any(|l| l.label() == "Delete Link"))
    };
    assert!(wait(|| question().is_some()));
    let deleted = || calls.lock().unwrap().iter().any(|c| c.0 == format!("DELETE /shares/{ID}"));
    assert!(!deleted());
    question().unwrap().emit_clicked();
    assert!(wait(|| deleted() && !shows(&dialog, "Secret")));
    assert!(wait(|| shows(&dialog, "Plain")));
    assert_eq!(locks(), 0);

    let rows = all::<adw::ActionRow>(&dialog);
    let row = rows.iter().find(|r| r.title() == "Plain").unwrap();
    adw::prelude::ActionRowExt::activate(row);
    assert_eq!(opened.get(), Some(LAST.parse().unwrap()));
}

/// Сервер старой версии списка ссылок не даёт.
#[gtk::test]
fn old_server_has_no_list_of_links() {
    let (base, _) = serve(|_, _| error(404, "not_found"));
    let dialog = account::show(&window("OldLinks"), remote(base), || (), |_| ());
    assert!(wait(|| shows(&dialog, "The server cannot list the links yet")));
}

/// Корзина занимает 90 % высоты окна программы.
#[gtk::test]
fn trash_is_tall() {
    let (base, _) = serve(|_, _| (200, json!({"count": 0, "next": null, "results": []})));
    for height in [600, 900] {
        let window = window(&format!("Tall{height}"));
        window.set_default_size(1000, height);
        // Тени оконного менеджера уменьшают заданный размер.
        let before = Instant::now();
        wait(|| before.elapsed() > Duration::from_millis(300));
        let height = window.height();
        let (_dir, store) = store();
        let trash = private_notes::trash::show(&window, remote(base.clone()), store, |_| ());
        let shown = || {
            let view = all::<adw::ToolbarView>(&trash.dialog).first().map(|v| v.height());
            view == Some(height * 9 / 10)
        };
        let done = wait(shown);
        let heights: Vec<_> =
            all::<adw::ToolbarView>(&trash.dialog).iter().map(|v| v.height()).collect();
        assert!(done, "{height}: {heights:?}");
    }
}

/// Файл скачивается один раз, дальше берётся из кэша, даже без сервера.
#[test]
fn files_are_cached() {
    use private_notes::files::{cache_size, clear_cache, fetch};
    let body = json!({"a": 1});
    let size = body.to_string().len();
    let (base, calls) = serve(move |call, _| match call {
        "GET /x" => (200, body.clone()),
        _ => (
            200,
            json!({"id": ID, "filename": "a/b.json", "content_type": "x/y", "size": size,
            "is_image": false, "url": "/x", "note": ID}),
        ),
    });
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("files");
    let (remote, id) = (remote(base), ID.parse().unwrap());
    assert_eq!(cache_size(&cache), 0);
    let first = fetch(&remote, id, &cache).unwrap();
    assert_eq!(first, ("a_b.json".to_owned(), br#"{"a":1}"#.to_vec()));
    let asked = calls.lock().unwrap().len();
    assert_eq!(fetch(&remote, id, &cache).unwrap(), first);
    assert_eq!(calls.lock().unwrap().len(), asked);
    assert_eq!(cache_size(&cache), size as u64);
    clear_cache(&cache).unwrap();
    assert_eq!(cache_size(&cache), 0);
    fetch(&remote, id, &cache).unwrap();
    assert!(calls.lock().unwrap().len() > asked);
}

/// Страница входа в Wi-Fi вместо файла в кэш не попадает.
#[test]
fn wrong_answer_is_not_cached() {
    use private_notes::files::{cache_size, fetch};
    let (base, _) = serve(|call, _| match call {
        "GET /x" => (200, json!("Wi-Fi")),
        _ => (200, file("a.pdf")),
    });
    let dir = tempfile::tempdir().unwrap();
    assert!(fetch(&remote(base), ID.parse().unwrap(), dir.path()).is_err());
    assert_eq!(cache_size(dir.path()), 0);
}
