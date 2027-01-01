use private_notes_core::http::*;
use private_notes_core::remote::{NotePatch, Remote, RemoteError};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tiny_http::{Header, Response, Server};

#[derive(Debug, Clone)]
struct Call {
    method: String,
    url: String,
    auth: Option<String>,
    body: Vec<u8>,
}

impl Call {
    fn is(&self, method: &str, url: &str) -> bool {
        self.method == method && self.url == url
    }
}

struct Reply(u16, String, Vec<(&'static str, String)>);

fn reply(status: u16, body: Value) -> Reply {
    Reply(status, body.to_string(), vec![("Content-Type", "application/json".into())])
}

fn html(status: u16) -> Reply {
    Reply(status, "<html>Войдите в Wi-Fi</html>".into(), vec![("Content-Type", "text/html".into())])
}

/// Журнал общий с хранилищем токенов, чтобы проверять порядок действий.
type Log = Arc<Mutex<Vec<String>>>;

struct Site {
    base: String,
    calls: Arc<Mutex<Vec<Call>>>,
    log: Log,
}

fn site(handler: impl Fn(&Call, usize) -> Reply + Send + Sync + 'static) -> Site {
    let server = Arc::new(Server::http("127.0.0.1:0").unwrap());
    let base = format!("http://{}", server.server_addr());
    let calls = Arc::new(Mutex::new(Vec::new()));
    let log: Log = Default::default();
    let handler = Arc::new(handler);
    for _ in 0..3 {
        let (server, calls, log, handler) =
            (server.clone(), calls.clone(), log.clone(), handler.clone());
        std::thread::spawn(move || {
            while let Ok(mut request) = server.recv() {
                let mut body = Vec::new();
                request.as_reader().read_to_end(&mut body).unwrap();
                let call = Call {
                    method: request.method().to_string(),
                    url: request.url().to_owned(),
                    auth: request
                        .headers()
                        .iter()
                        .find(|h| h.field.equiv("Authorization"))
                        .map(|h| h.value.to_string()),
                    body,
                };
                let index = {
                    let mut calls = calls.lock().unwrap();
                    calls.push(call.clone());
                    log.lock().unwrap().push(format!("{} {}", call.method, call.url));
                    calls.iter().filter(|c| c.is(&call.method, &call.url)).count()
                };
                let Reply(status, body, headers) = handler(&call, index);
                let mut response = Response::from_string(body).with_status_code(status);
                for (name, value) in headers {
                    response.add_header(Header::from_bytes(name, value).unwrap());
                }
                let _ = request.respond(response);
            }
        });
    }
    Site { base, calls, log }
}

struct Memory(Mutex<Option<Tokens>>, Log);

impl TokenStore for Memory {
    fn load(&self) -> Option<Tokens> {
        self.0.lock().unwrap().clone()
    }
    fn save(&self, t: &Tokens) {
        self.1.lock().unwrap().push(format!("save {}", t.refresh));
        *self.0.lock().unwrap() = Some(t.clone());
    }
    fn clear(&self) {
        *self.0.lock().unwrap() = None;
    }
}

fn remote(site: &Site) -> (HttpRemote, Arc<Memory>) {
    let tokens = Tokens { access: "old".into(), refresh: "r1".into() };
    let store = Arc::new(Memory(Mutex::new(Some(tokens)), site.log.clone()));
    (HttpRemote::new(site.base.clone(), store.clone(), "ru".into()), store)
}

fn expired() -> Reply {
    reply(401, json!({"code": "token_not_valid", "detail": "x", "fields": {}}))
}

fn page(results: Value, count: usize) -> Reply {
    reply(200, json!({"count": count, "next": null, "previous": null, "results": results}))
}

fn note_json(id: &str) -> Value {
    json!({"id": id, "project": id, "category": null, "title": "t", "sort": 0, "version": 1,
        "created_at": "2027-01-01T00:00:00Z", "updated_at": "2027-01-01T00:00:00Z",
        "updated_by": null})
}

fn user(email: &str, password: &str) -> Credentials {
    Credentials { email: email.into(), password: password.into(), ..Credentials::default() }
}

const A: &str = "0199f000-0000-7000-8000-000000000001";
const B: &str = "0199f000-0000-7000-8000-000000000002";
const C: &str = "0199f000-0000-7000-8000-000000000003";

#[test]
fn address_variants() {
    let urls = |s: &str| server_urls(s).unwrap();
    assert_eq!(urls("notes.example.com"), ["https://notes.example.com"]);
    assert_eq!(urls(" https://a.b/ "), ["https://a.b"]);
    assert_eq!(urls("https://a.b/config/"), ["https://a.b"]);
    assert_eq!(urls("https://a.b/config/login"), ["https://a.b"]);
    assert_eq!(urls("https://a.b/profile/"), ["https://a.b"]);
    assert_eq!(urls("https://a.b/notes/api/v1"), ["https://a.b/notes"]);
    assert_eq!(urls("HTTP://A.b:8000"), ["http://A.b:8000"]);
    assert_eq!(urls("localhost:8000"), ["https://localhost:8000", "http://localhost:8000"]);
    assert_eq!(urls("192.168.1.5:8000"), ["https://192.168.1.5:8000", "http://192.168.1.5:8000"]);
    for bad in ["", "  ", "ftp://x", "https://", "a b", "https://user@host"] {
        assert!(matches!(server_urls(bad), Err(LoginError::BadAddress)), "{bad:?}");
    }
}

#[test]
fn insecure_detection() {
    for url in ["http://notes.example.com", "http://8.8.8.8:8000"] {
        assert!(is_insecure(url), "{url}");
    }
    for url in [
        "https://notes.example.com",
        "http://localhost:8000",
        "http://127.0.0.1",
        "http://[::1]:80",
        "http://192.168.1.5:8000",
        "http://10.0.0.1",
        "http://172.20.1.1",
        "http://nas.local",
    ] {
        assert!(!is_insecure(url), "{url}");
    }
}

#[test]
fn login_returns_session() {
    let site = site(|call, _| match call.url.as_str() {
        "/api/v1/status" => reply(200, json!({"version": "1", "setup_complete": true})),
        "/api/v1/auth/login" => reply(
            200,
            json!({"access": "a", "refresh": "r",
            "user": {"id": A, "email": "me@example.com", "is_superuser": false}}),
        ),
        _ => html(404),
    });
    let (base, session) =
        login(&format!("{}/config/", site.base), &user("me@example.com", "pass"), "ru").unwrap();
    assert_eq!(base, site.base);
    assert_eq!(session.user_id.to_string(), A);
    assert_eq!(session.tokens.refresh, "r");
    let body: Value = serde_json::from_slice(&site.calls.lock().unwrap()[1].body).unwrap();
    assert_eq!(body, json!({"email": "me@example.com", "password": "pass", "client": CLIENT}));
}

#[test]
fn login_errors() {
    let wrong = site(|call, _| match call.url.as_str() {
        "/api/v1/status" => reply(200, json!({"setup_complete": true})),
        _ => reply(401, json!({"code": "invalid_credentials", "detail": "Неверно", "fields": {}})),
    });
    assert!(matches!(
        login(&wrong.base, &user("a", "b"), "ru"),
        Err(LoginError::Rejected { code, detail }) if code == "invalid_credentials" && detail == "Неверно"
    ));
    let other = site(|_, _| html(200));
    assert!(matches!(login(&other.base, &user("a", "b"), "ru"), Err(LoginError::NotAServer)));
    // Пароль чужому сайту не отправлен.
    assert!(other.calls.lock().unwrap().iter().all(|c| c.method == "GET"));
    assert!(matches!(login("http://127.0.0.1:1", &user("a", "b"), "ru"), Err(LoginError::Offline)));
}

#[test]
fn password_goes_to_the_redirect_target() {
    let status = |call: &Call, _| match call.url.as_str() {
        "/api/v1/status" => reply(200, json!({"setup_complete": true})),
        _ => reply(200, json!({"access": "a", "refresh": "r", "user": {"id": A, "email": "e"}})),
    };
    let target = site(status);
    let to = target.base.clone();
    let front = site(move |call, _| {
        Reply(301, String::new(), vec![("Location", format!("{to}{}", call.url))])
    });
    let (base, _) = login(&front.base, &user("a", "secret"), "ru").unwrap();
    assert_eq!(base, target.base);
    assert!(front.calls.lock().unwrap().iter().all(|c| c.method == "GET"));
}

#[test]
fn captive_portal_is_offline() {
    for status in [200, 403, 404, 511] {
        let site = site(move |_, _| html(status));
        let (remote, _) = remote(&site);
        assert_eq!(remote.projects().unwrap_err(), RemoteError::Offline, "{status}");
        assert_eq!(remote.note(A.parse().unwrap()).unwrap_err(), RemoteError::Offline);
        assert_eq!(remote.delete_note(A.parse().unwrap()).unwrap_err(), RemoteError::Offline);
        assert_eq!(remote.project_exists(A.parse().unwrap()).unwrap_err(), RemoteError::Offline);
    }
}

fn refreshing(call: &Call, _: usize) -> Reply {
    if call.url == "/api/v1/auth/refresh" {
        std::thread::sleep(Duration::from_millis(50));
        return reply(200, json!({"access": "new", "refresh": "r2"}));
    }
    match call.auth.as_deref() {
        Some("Bearer new") => page(json!([]), 0),
        _ => expired(),
    }
}

#[test]
fn refresh_saves_before_retry() {
    let site = site(refreshing);
    let (remote, store) = remote(&site);
    assert_eq!(remote.projects().unwrap(), []);
    let list = "GET /api/v1/projects?page=1&page_size=200";
    assert_eq!(*site.log.lock().unwrap(), [list, "POST /api/v1/auth/refresh", "save r2", list]);
    assert_eq!(store.load().unwrap().access, "new");
}

/// Токены обновил другой процесс: старый refresh сервер счёл бы украденным.
#[test]
fn tokens_of_another_process_are_used() {
    let site = site(refreshing);
    let (remote, store) = remote(&site);
    let fresh = |access: &str| Tokens { access: access.into(), refresh: "r2".into() };
    *store.0.lock().unwrap() = Some(fresh("new"));
    assert_eq!(remote.projects().unwrap(), []);
    let refreshes =
        || site.calls.lock().unwrap().iter().filter(|c| c.url.ends_with("/refresh")).count();
    assert_eq!(refreshes(), 0);

    // И они успели устареть.
    let (remote, store) = self::remote(&site);
    *store.0.lock().unwrap() = Some(fresh("newer, but expired"));
    assert_eq!(remote.projects().unwrap(), []);
    assert_eq!(refreshes(), 1);
}

#[test]
fn parallel_requests_refresh_once() {
    let site = site(refreshing);
    let (remote, _) = remote(&site);
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| remote.projects().unwrap());
        }
    });
    let calls = site.calls.lock().unwrap();
    assert_eq!(calls.iter().filter(|c| c.url.ends_with("/refresh")).count(), 1);
}

#[test]
fn refresh_rejected_is_expired() {
    let site = site(|_, _| expired());
    let (remote, store) = remote(&site);
    assert_eq!(remote.projects().unwrap_err(), RemoteError::SessionExpired);
    assert!(store.load().is_none());
}

#[test]
fn refresh_network_failure_keeps_tokens() {
    let site = site(|call, _| if call.url.ends_with("/refresh") { html(502) } else { expired() });
    let (remote, store) = remote(&site);
    assert_eq!(remote.projects().unwrap_err(), RemoteError::Offline);
    assert_eq!(store.load().unwrap().refresh, "r1");
}

#[test]
fn all_pages_are_read() {
    let site = site(|call, _| {
        let (id, next) =
            if call.url.contains("page=1&") { (A, json!("x")) } else { (B, json!(null)) };
        reply(200, json!({"count": 2, "next": next, "previous": null, "results": [note_json(id)]}))
    });
    let (remote, _) = remote(&site);
    assert_eq!(remote.notes().unwrap().len(), 2);
    assert!(site.calls.lock().unwrap()[0].url.contains("ordering=created_at"));
}

#[test]
fn short_page_is_not_a_full_list() {
    let site = site(|_, _| page(json!([note_json(A), note_json(B)]), 3));
    let (remote, _) = remote(&site);
    assert_eq!(remote.notes().unwrap_err(), RemoteError::Offline);
}

#[test]
fn category_tree_is_flattened() {
    let site = site(|_, _| {
        let category = |id: &str, parent: Value, children: Value| {
            json!({"id": id, "project": A, "parent": parent, "name": id, "color": "#000000",
                "icon": "", "children": children})
        };
        let inner = category(C, json!(B), json!([]));
        reply(
            200,
            json!([category(B, json!(null), json!([inner])), category(A, json!(null), json!([]))]),
        )
    });
    let (remote, _) = remote(&site);
    let ids: Vec<_> = remote
        .categories(A.parse().unwrap())
        .unwrap()
        .iter()
        .map(|c| (c.id.to_string(), c.parent.map(|p| p.to_string())))
        .collect();
    assert_eq!(ids, [(B.into(), None), (C.into(), Some(B.into())), (A.into(), None)]);
}

#[test]
fn errors_map() {
    let error = |status: u16, body: Value, headers: Vec<(&'static str, String)>| {
        let site = site(move |_, _| {
            let mut all = vec![("Content-Type", "application/json".to_owned())];
            all.extend(headers.clone());
            Reply(status, body.to_string(), all)
        });
        let fields = NotePatch { text: Some(String::new()), ..NotePatch::default() };
        remote(&site).0.update_note(A.parse().unwrap(), 1, &fields).unwrap_err()
    };
    let body = |code: &str| json!({"code": code, "detail": "d", "fields": {}});
    assert_eq!(error(404, body("not_found"), vec![]), RemoteError::NotFound);
    assert_eq!(error(409, body("version_conflict"), vec![]), RemoteError::VersionConflict);
    assert_eq!(
        error(429, body("throttled"), vec![("Retry-After", "7".into())]),
        RemoteError::RetryAfter(Duration::from_secs(7))
    );
    assert_eq!(
        error(429, body("throttled"), vec![]),
        RemoteError::RetryAfter(Duration::from_secs(60))
    );
    let fields = json!({"code": "validation_error", "detail": "Проверьте данные",
        "fields": {"text": ["Слишком длинный."]}});
    assert_eq!(
        error(400, fields, vec![]),
        RemoteError::Rejected {
            code: "validation_error".into(),
            detail: "Слишком длинный.".into()
        }
    );
    // Сбой на одном объекте не должен выглядеть как отсутствие связи.
    assert!(matches!(
        error(503, body("storage_unavailable"), vec![]),
        RemoteError::Rejected { code, .. } if code == "storage_unavailable"
    ));
}

#[test]
fn upload_is_multipart() {
    let site = site(|_, _| {
        reply(
            201,
            json!({"id": A, "filename": "f", "content_type": "image/png", "size": 3,
            "is_image": true, "url": "/api/v1/files/x", "created_at": "2027-01-01T00:00:00Z"}),
        )
    });
    let (remote, _) = remote(&site);
    let done = remote.upload(B.parse().unwrap(), "мой \"план\"\r\n.png", b"\x00\xff\n").unwrap();
    assert_eq!(done.url, "/api/v1/files/x");
    let calls = site.calls.lock().unwrap();
    let body = String::from_utf8_lossy(&calls[0].body).into_owned();
    assert!(body.contains("name=\"file\"; filename=\"мой %22план%22.png\"\r\n"), "{body}");
    assert!(calls[0].body.windows(7).any(|w| w == b"\r\n\x00\xff\n\r\n"));
}

#[test]
fn download_sends_no_token() {
    let site = site(|_, _| Reply(200, "png".into(), vec![]));
    let (remote, _) = remote(&site);
    assert_eq!(remote.download("/api/v1/files/x").unwrap(), b"png");
    assert_eq!(site.calls.lock().unwrap()[0].auth, None);
}

#[test]
fn debug_hides_tokens() {
    let tokens = Tokens { access: "secret-a".into(), refresh: "secret-r".into() };
    assert!(!format!("{tokens:?}").contains("secret"));
}

/// Закрепление уходит одно: с другими полями сервер сменил бы дату заметки.
#[test]
fn note_patch_has_only_changes() {
    let site = site(|_, _| reply(404, json!({"code": "not_found", "detail": "", "fields": {}})));
    let (remote, _) = remote(&site);
    let id = A.parse().unwrap();
    let _ = remote.update_note(id, 3, &NotePatch { pinned: Some(true), ..NotePatch::default() });
    let _ = remote.update_note(id, 4, &NotePatch { category: Some(None), ..NotePatch::default() });
    let calls = site.calls.lock().unwrap();
    let body = |i: usize| serde_json::from_slice::<Value>(&calls[i].body).unwrap();
    assert_eq!(body(0), json!({"version": 3, "pinned": true}));
    assert_eq!(body(1), json!({"version": 4, "category": null}));
}

/// Код уходит только когда его ввели, восстановление — отдельный метод.
#[test]
fn login_with_a_code_and_restoring() {
    let site = site(|call, _| match call.url.as_str() {
        "/api/v1/status" => reply(200, json!({"setup_complete": true})),
        "/api/v1/auth/login" => {
            reply(403, json!({"code": "two_factor_required", "detail": "Код", "fields": {}}))
        }
        _ => reply(200, json!({"access": "a", "refresh": "r", "user": {"id": A, "email": "e"}})),
    });
    let plain = user("a", "b");
    assert!(matches!(
        login(&site.base, &plain, "ru"),
        Err(LoginError::Rejected { code, .. }) if code == "two_factor_required"
    ));
    let code = Credentials { code: " 123 456 ".into(), restore: true, ..plain };
    login(&site.base, &code, "ru").unwrap();
    let calls = site.calls.lock().unwrap();
    let last = calls.last().unwrap();
    assert!(last.is("POST", "/api/v1/auth/restore"));
    let body: Value = serde_json::from_slice(&last.body).unwrap();
    assert_eq!(body, json!({"email": "a", "password": "b", "code": "123 456", "client": CLIENT}));
}

#[test]
fn share_links() {
    let site = site(|call, _| {
        let share = json!({"id": B, "url": "https://n/s/x", "has_password": true,
            "created_at": "2027-01-01T00:00:00Z"});
        match call.method.as_str() {
            "GET" => reply(200, json!([share])),
            "POST" => reply(201, share),
            _ => Reply(204, String::new(), vec![]),
        }
    });
    let (remote, _) = remote(&site);
    let note = A.parse().unwrap();
    let all = remote.shares(note).unwrap();
    assert_eq!((all[0].url.as_str(), all[0].has_password), ("https://n/s/x", true));
    remote.create_share(note, "").unwrap();
    remote.create_share(note, "секрет").unwrap();
    remote.delete_share(all[0].id).unwrap();
    let calls = site.calls.lock().unwrap();
    let body = |i: usize| serde_json::from_slice::<Value>(&calls[i].body).unwrap();
    assert!(calls[0].is("GET", &format!("/api/v1/notes/{A}/shares")));
    assert_eq!(body(1), json!({"password": null}));
    assert_eq!(body(2), json!({"password": "секрет"}));
    assert!(calls[3].is("DELETE", &format!("/api/v1/shares/{B}")));
}

#[test]
fn files_of_a_note() {
    let site = site(|call, _| match call.method.as_str() {
        "GET" => reply(
            200,
            json!({"id": B, "filename": "a.pdf", "content_type": "application/pdf", "size": 3,
            "is_image": false, "url": "/api/v1/files/x"}),
        ),
        _ => Reply(204, String::new(), vec![]),
    });
    let (remote, _) = remote(&site);
    let id = B.parse().unwrap();
    assert_eq!(remote.attachment(id).unwrap().filename, "a.pdf");
    remote.delete_attachment(id).unwrap();
    let calls = site.calls.lock().unwrap();
    assert!(calls[1].is("DELETE", &format!("/api/v1/attachments/{B}")));
}

#[test]
fn account_requests() {
    let site = site(|call, _| match (call.method.as_str(), call.url.as_str()) {
        ("GET", "/api/v1/me") => {
            reply(200, json!({"email": "e", "two_factor_enabled": true, "recovery_codes_left": 7}))
        }
        ("GET", _) => reply(
            200,
            json!([{"id": B, "client": "Firefox", "ip": null, "is_current": false,
                "last_seen_at": "2027-01-01T00:00:00Z"}]),
        ),
        ("POST", "/api/v1/me/2fa/setup") => reply(200, json!({"secret": "S", "otpauth_url": "o"})),
        ("POST", "/api/v1/me/2fa/enable" | "/api/v1/me/2fa/recovery-codes") => {
            reply(200, json!({"recovery_codes": ["a", "b"]}))
        }
        _ => Reply(204, String::new(), vec![]),
    });
    let (remote, _) = remote(&site);
    let me = remote.me().unwrap();
    assert!(me.two_factor_enabled && me.recovery_codes_left == 7);
    let sessions = remote.sessions().unwrap();
    assert_eq!((sessions[0].client.as_str(), &sessions[0].ip), ("Firefox", &None));
    remote.close_session(sessions[0].id).unwrap();
    remote.close_other_sessions().unwrap();
    remote.change_password("old", "new").unwrap();
    assert_eq!(remote.setup_two_factor().unwrap().secret, "S");
    assert_eq!(remote.enable_two_factor("p", "1").unwrap(), ["a", "b"]);
    assert_eq!(remote.renew_recovery_codes("p", "2").unwrap().len(), 2);
    remote.disable_two_factor("p", "3").unwrap();
    let calls = site.calls.lock().unwrap();
    let body = |i: usize| serde_json::from_slice::<Value>(&calls[i].body).unwrap();
    assert!(calls[2].is("DELETE", &format!("/api/v1/me/sessions/{B}")));
    assert!(calls[3].is("DELETE", "/api/v1/me/sessions"));
    assert_eq!(
        body(4),
        json!({"old_password": "old", "password": "new", "password_confirm": "new"})
    );
    assert_eq!(body(6), json!({"password": "p", "code": "1"}));
    assert!(calls[8].is("POST", "/api/v1/me/2fa/disable"));
}

/// Окно и синхронизация пользуются одной сессией: refresh одноразовый.
#[test]
fn clones_share_the_session() {
    let site = site(refreshing);
    let (remote, _) = remote(&site);
    let other = remote.clone();
    remote.projects().unwrap();
    other.projects().unwrap();
    let calls = site.calls.lock().unwrap();
    assert_eq!(calls.iter().filter(|c| c.url.ends_with("/refresh")).count(), 1);
}

#[test]
fn moving_to_a_project_sends_both_places() {
    let site = site(|_, _| reply(404, json!({"code": "not_found", "detail": "", "fields": {}})));
    let (remote, _) = remote(&site);
    let patch = NotePatch {
        project: Some(B.parse().unwrap()),
        category: Some(None),
        ..NotePatch::default()
    };
    let _ = remote.update_note(A.parse().unwrap(), 3, &patch);
    let calls = site.calls.lock().unwrap();
    let body: Value = serde_json::from_slice(&calls[0].body).unwrap();
    assert_eq!(body, json!({"version": 3, "project": B, "category": null}));
}

#[test]
fn trash_requests() {
    let site = site(|call, _| {
        let note = json!({"id": A, "project": B, "category": null, "title": "t", "sort": 0,
            "version": 1, "updated_at": "", "text": "", "attachments": []});
        let file = json!({"id": A, "filename": "f", "content_type": "x/y", "size": 3,
            "is_image": false, "url": "/f", "note": B});
        let (at, place) = ("2027-01-01T00:00:00Z", "Дом / Кухня");
        let page = |item: Value| json!({"count": 1, "next": null, "results": [item]});
        match (call.method.as_str(), call.url.split('?').next().unwrap()) {
            ("GET", "/api/v1/trash/notes") => reply(
                200,
                page(json!({"id": A, "title": "t", "deleted_at": at, "place": place,
                    "place_exists": true})),
            ),
            ("GET", _) => reply(
                200,
                page(json!({"id": A, "filename": "f", "content_type": "x/y", "size": 3,
                    "is_image": false, "deleted_at": at, "place": "", "place_exists": false})),
            ),
            ("POST", url) if url.contains("notes") => reply(200, note),
            ("POST" | "PATCH", _) => reply(200, file),
            _ => Reply(204, String::new(), vec![]),
        }
    });
    let (remote, _) = remote(&site);
    let (a, b) = (A.parse().unwrap(), B.parse().unwrap());
    let notes = remote.trashed_notes().unwrap();
    assert!(notes[0].place == "Дом / Кухня" && notes[0].place_exists);
    assert!(!remote.trashed_files().unwrap()[0].place_exists);
    assert_eq!(remote.restore_note(a, None).unwrap().info.project, b);
    remote.restore_note(a, Some((b, None))).unwrap();
    assert_eq!(remote.restore_file(a, None).unwrap().note, Some(b));
    remote.restore_file(a, Some(b)).unwrap();
    remote.move_attachment(a, b).unwrap();
    remote.erase_note(Some(a)).unwrap();
    remote.erase_note(None).unwrap();
    remote.erase_file(Some(a)).unwrap();
    remote.erase_file(None).unwrap();
    let calls = site.calls.lock().unwrap();
    let body = |i: usize| serde_json::from_slice::<Value>(&calls[i].body).unwrap();
    assert!(calls[2].is("POST", &format!("/api/v1/trash/notes/{A}/restore")));
    assert_eq!(body(2), json!({}));
    assert_eq!(body(3), json!({"project": B, "category": null}));
    assert!(calls[4].is("POST", &format!("/api/v1/trash/files/{A}/restore")));
    assert_eq!((body(4), body(5)), (json!({}), json!({"note": B})));
    assert!(calls[6].is("PATCH", &format!("/api/v1/attachments/{A}")));
    assert!(calls[7].is("DELETE", &format!("/api/v1/trash/notes/{A}")));
    assert!(calls[8].is("DELETE", "/api/v1/trash/notes"));
    assert!(calls[9].is("DELETE", &format!("/api/v1/trash/files/{A}")));
    assert!(calls[10].is("DELETE", "/api/v1/trash/files"));
}

#[test]
fn share_links_of_all_notes() {
    let site = site(|call, _| {
        let share = json!({"id": B, "url": "https://n/s/x", "has_password": true,
            "created_at": "2027-01-01T00:00:00Z",
            "note": {"id": A, "title": "Борщ", "project": B, "category": null}});
        let next = call.url.contains("page=1&").then_some("x");
        reply(200, json!({"count": 2, "next": next, "results": [share]}))
    });
    let (remote, _) = remote(&site);
    let (list, more) = remote.all_shares(1).unwrap();
    assert_eq!((list[0].note.title.as_str(), list[0].has_password, more), ("Борщ", true, true));
    assert!(!remote.all_shares(2).unwrap().1);
    let calls = site.calls.lock().unwrap();
    assert!(calls[1].is("GET", "/api/v1/shares?page=2&page_size=50"));
}
