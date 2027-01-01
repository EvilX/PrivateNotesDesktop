use private_notes_core::http::*;
use private_notes_core::remote::{NoteFields, Remote, RemoteError};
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
    Reply(
        status,
        body.to_string(),
        vec![("Content-Type", "application/json".into())],
    )
}

fn html(status: u16) -> Reply {
    Reply(
        status,
        "<html>Войдите в Wi-Fi</html>".into(),
        vec![("Content-Type", "text/html".into())],
    )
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
                    log.lock()
                        .unwrap()
                        .push(format!("{} {}", call.method, call.url));
                    calls
                        .iter()
                        .filter(|c| c.is(&call.method, &call.url))
                        .count()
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
    let tokens = Tokens {
        access: "old".into(),
        refresh: "r1".into(),
    };
    let store = Arc::new(Memory(Mutex::new(Some(tokens)), site.log.clone()));
    (
        HttpRemote::new(site.base.clone(), store.clone(), "ru".into()),
        store,
    )
}

fn expired() -> Reply {
    reply(
        401,
        json!({"code": "token_not_valid", "detail": "x", "fields": {}}),
    )
}

fn page(results: Value, count: usize) -> Reply {
    reply(
        200,
        json!({"count": count, "next": null, "previous": null, "results": results}),
    )
}

fn note_json(id: &str) -> Value {
    json!({"id": id, "project": id, "category": null, "title": "t", "sort": 0, "version": 1,
        "created_at": "2027-01-01T00:00:00Z", "updated_at": "2027-01-01T00:00:00Z",
        "updated_by": null})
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
    assert_eq!(urls("https://a.b/notes/api/v1"), ["https://a.b/notes"]);
    assert_eq!(urls("HTTP://A.b:8000"), ["http://A.b:8000"]);
    assert_eq!(
        urls("localhost:8000"),
        ["https://localhost:8000", "http://localhost:8000"]
    );
    assert_eq!(
        urls("192.168.1.5:8000"),
        ["https://192.168.1.5:8000", "http://192.168.1.5:8000"]
    );
    for bad in ["", "  ", "ftp://x", "https://", "a b", "https://user@host"] {
        assert!(
            matches!(server_urls(bad), Err(LoginError::BadAddress)),
            "{bad:?}"
        );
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
    let (base, session) = login(
        &format!("{}/config/", site.base),
        "me@example.com",
        "pass",
        "ru",
    )
    .unwrap();
    assert_eq!(base, site.base);
    assert_eq!(session.user_id.to_string(), A);
    assert_eq!(session.tokens.refresh, "r");
    let body: Value = serde_json::from_slice(&site.calls.lock().unwrap()[1].body).unwrap();
    assert_eq!(body, json!({"email": "me@example.com", "password": "pass"}));
}

#[test]
fn login_errors() {
    let wrong = site(|call, _| match call.url.as_str() {
        "/api/v1/status" => reply(200, json!({"setup_complete": true})),
        _ => reply(
            401,
            json!({"code": "invalid_credentials", "detail": "Неверно", "fields": {}}),
        ),
    });
    assert!(matches!(
        login(&wrong.base, "a", "b", "ru"),
        Err(LoginError::Rejected { code, detail }) if code == "invalid_credentials" && detail == "Неверно"
    ));
    let other = site(|_, _| html(200));
    assert!(matches!(
        login(&other.base, "a", "b", "ru"),
        Err(LoginError::NotAServer)
    ));
    // Пароль чужому сайту не отправлен.
    assert!(
        other
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|c| c.method == "GET")
    );
    assert!(matches!(
        login("http://127.0.0.1:1", "a", "b", "ru"),
        Err(LoginError::Offline)
    ));
}

#[test]
fn password_goes_to_the_redirect_target() {
    let status = |call: &Call, _| match call.url.as_str() {
        "/api/v1/status" => reply(200, json!({"setup_complete": true})),
        _ => reply(
            200,
            json!({"access": "a", "refresh": "r", "user": {"id": A, "email": "e"}}),
        ),
    };
    let target = site(status);
    let to = target.base.clone();
    let front = site(move |call, _| {
        Reply(
            301,
            String::new(),
            vec![("Location", format!("{to}{}", call.url))],
        )
    });
    let (base, _) = login(&front.base, "a", "secret", "ru").unwrap();
    assert_eq!(base, target.base);
    assert!(
        front
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|c| c.method == "GET")
    );
}

#[test]
fn captive_portal_is_offline() {
    for status in [200, 403, 404, 511] {
        let site = site(move |_, _| html(status));
        let (remote, _) = remote(&site);
        assert_eq!(
            remote.projects().unwrap_err(),
            RemoteError::Offline,
            "{status}"
        );
        assert_eq!(
            remote.note(A.parse().unwrap()).unwrap_err(),
            RemoteError::Offline
        );
        assert_eq!(
            remote.project_exists(A.parse().unwrap()).unwrap_err(),
            RemoteError::Offline
        );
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
    assert_eq!(
        *site.log.lock().unwrap(),
        [list, "POST /api/v1/auth/refresh", "save r2", list]
    );
    assert_eq!(store.load().unwrap().access, "new");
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
    assert_eq!(
        calls.iter().filter(|c| c.url.ends_with("/refresh")).count(),
        1
    );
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
    let site = site(|call, _| {
        if call.url.ends_with("/refresh") {
            html(502)
        } else {
            expired()
        }
    });
    let (remote, store) = remote(&site);
    assert_eq!(remote.projects().unwrap_err(), RemoteError::Offline);
    assert_eq!(store.load().unwrap().refresh, "r1");
}

#[test]
fn all_pages_are_read() {
    let site = site(|call, _| {
        let (id, next) = if call.url.contains("page=1&") {
            (A, json!("x"))
        } else {
            (B, json!(null))
        };
        reply(
            200,
            json!({"count": 2, "next": next, "previous": null, "results": [note_json(id)]}),
        )
    });
    let (remote, _) = remote(&site);
    assert_eq!(remote.notes().unwrap().len(), 2);
    assert!(
        site.calls.lock().unwrap()[0]
            .url
            .contains("ordering=created_at")
    );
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
            json!([
                category(B, json!(null), json!([inner])),
                category(A, json!(null), json!([]))
            ]),
        )
    });
    let (remote, _) = remote(&site);
    let ids: Vec<_> = remote
        .categories(A.parse().unwrap())
        .unwrap()
        .iter()
        .map(|c| (c.id.to_string(), c.parent.map(|p| p.to_string())))
        .collect();
    assert_eq!(
        ids,
        [
            (B.into(), None),
            (C.into(), Some(B.into())),
            (A.into(), None)
        ]
    );
}

#[test]
fn errors_map() {
    let error = |status: u16, body: Value, headers: Vec<(&'static str, String)>| {
        let site = site(move |_, _| {
            let mut all = vec![("Content-Type", "application/json".to_owned())];
            all.extend(headers.clone());
            Reply(status, body.to_string(), all)
        });
        let fields = NoteFields {
            project: A.parse().unwrap(),
            category: None,
            title: String::new(),
            text: String::new(),
        };
        remote(&site)
            .0
            .update_note(A.parse().unwrap(), 1, &fields)
            .unwrap_err()
    };
    let body = |code: &str| json!({"code": code, "detail": "d", "fields": {}});
    assert_eq!(error(404, body("not_found"), vec![]), RemoteError::NotFound);
    assert_eq!(
        error(409, body("version_conflict"), vec![]),
        RemoteError::VersionConflict
    );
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
    let done = remote
        .upload(B.parse().unwrap(), "мой \"план\"\r\n.png", b"\x00\xff\n")
        .unwrap();
    assert_eq!(done.url, "/api/v1/files/x");
    let calls = site.calls.lock().unwrap();
    let body = String::from_utf8_lossy(&calls[0].body).into_owned();
    assert!(
        body.contains("name=\"file\"; filename=\"мой %22план%22.png\"\r\n"),
        "{body}"
    );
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
    let tokens = Tokens {
        access: "secret-a".into(),
        refresh: "secret-r".into(),
    };
    assert!(!format!("{tokens:?}").contains("secret"));
}
