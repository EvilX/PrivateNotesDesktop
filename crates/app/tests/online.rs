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

#[gtk::test]
fn files_are_listed() {
    let (base, _) = serve(|_, _| {
        let info = json!({"id": ID, "project": ID, "category": null, "title": "t", "sort": 0,
            "version": 1, "updated_at": "", "text": "", "attachments": [
            {"id": ID, "filename": "a <b>.pdf", "content_type": "application/pdf",
             "size": 2048, "is_image": false, "url": "/x"}]});
        (200, info)
    });
    let window = window("Files");
    let dialog = files::show(&window, remote(base), ID.parse().unwrap(), |_| (), |_| ());
    assert!(wait(|| shows(&dialog, "a <b>.pdf")));
    assert!(button(&dialog, "Add File…").is_some());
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
    let dialog = account::show(&window, remote(base), || ());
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
    let dialog = account::show(&window, remote(base), move || result.set(true));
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
