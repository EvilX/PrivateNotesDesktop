//! Клиент REST API: вход, обновление токенов, разбор ошибок.

mod account;
mod trash;

pub use account::{Me, NoteShare, RSession, RShare, Storage, TwoFactorSetup};
pub use trash::{TrashedFile, TrashedNote};

use crate::remote::*;
use crate::store::{Category, Project};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use ureq::http::{Response, Uri};
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, Body, ResponseExt};

/// Название в списке сессий аккаунта.
pub const CLIENT: &str = "Private Notes Desktop, Linux";

const API: &str = "/api/v1";
const MAX_JSON: u64 = 64 * 1024 * 1024;
const MAX_FILE: u64 = 1024 * 1024 * 1024;
/// Передача файла по медленной сети идёт дольше обычного запроса.
const FILE_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Clone, PartialEq, Deserialize)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
}

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Tokens(…)")
    }
}

pub trait TokenStore: Send + Sync {
    fn load(&self) -> Option<Tokens>;
    fn save(&self, tokens: &Tokens);
    fn clear(&self);
    /// Читает заново: токены мог обновить другой процесс.
    fn reload(&self) -> Option<Tokens> {
        self.load()
    }
}

#[derive(Debug)]
pub struct Session {
    pub user_id: uuid::Uuid,
    pub email: String,
    pub tokens: Tokens,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LoginError {
    BadAddress,
    /// По адресу отвечает что-то другое.
    NotAServer,
    Offline,
    Rejected {
        code: String,
        detail: String,
    },
}

fn host(url: &str) -> Option<String> {
    let uri: Uri = url.parse().ok()?;
    Some(uri.host()?.trim_matches(['[', ']']).to_lowercase())
}

/// Адрес внутри своей сети, где HTTPS обычно нет.
fn is_local(url: &str) -> bool {
    let Some(host) = host(url) else { return false };
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(IpAddr::V6(ip)) => {
            ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()
        }
        Err(_) => host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local"),
    }
}

/// Пароль и заметки пойдут открытым текстом за пределы своей сети.
pub fn is_insecure(url: &str) -> bool {
    url.to_lowercase().starts_with("http://") && !is_local(url)
}

/// Адреса сервера, которые стоит проверить, по порядку.
pub fn server_urls(input: &str) -> Result<Vec<String>, LoginError> {
    let input = input.trim();
    let (schemes, rest): (&[&str], &str) = match input.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => (&["https"], rest),
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => (&["http"], rest),
        Some(_) => return Err(LoginError::BadAddress),
        None if is_local(&format!("http://{input}")) => (&["https", "http"], input),
        None => (&["https"], input),
    };
    // Адрес могли скопировать со страницы настроек.
    let parts: Vec<&str> = rest.split('/').collect();
    let end = parts.iter().skip(1).position(|p| ["config", "profile", "api"].contains(p));
    let base = parts[..end.map_or(parts.len(), |i| i + 1)].join("/");
    let base = base.trim_end_matches('/');
    schemes
        .iter()
        .map(|scheme| {
            let url = format!("{scheme}://{base}");
            let valid = !base.contains(['@', '?', '#', ' ']) && host(&url).is_some();
            if valid { Ok(url) } else { Err(LoginError::BadAddress) }
        })
        .collect()
}

fn agent(lang: &str) -> Agent {
    Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(60)))
        // Сертификаты системы: у своего сервера часто свой центр сертификации.
        .tls_config(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build())
        .user_agent(concat!("private-notes-gnome/", env!("CARGO_PKG_VERSION")))
        .middleware({
            let lang = lang.to_owned();
            move |mut request: ureq::http::Request<ureq::SendBody>,
                  next: ureq::middleware::MiddlewareNext| {
                if let Ok(value) = lang.parse() {
                    request.headers_mut().insert("accept-language", value);
                }
                next.handle(request)
            }
        })
        .build()
        .into()
}

#[derive(Deserialize)]
struct ApiError {
    code: String,
    detail: String,
    #[serde(default)]
    fields: Value,
}

impl ApiError {
    /// Сообщение о конкретном поле полезнее общего «Проверьте данные».
    fn message(self) -> String {
        fn first(value: &Value) -> Option<&str> {
            match value {
                Value::String(text) => Some(text),
                Value::Array(list) => list.iter().find_map(first),
                Value::Object(map) => map.values().find_map(first),
                _ => None,
            }
        }
        first(&self.fields).map_or(self.detail, str::to_owned)
    }
}

enum Failure {
    /// 401 с кодом ошибки.
    Unauthorized(String, String),
    Other(RemoteError),
}

impl From<RemoteError> for Failure {
    fn from(e: RemoteError) -> Self {
        Failure::Other(e)
    }
}

/// Тело успешного ответа. Ошибкой сервера заметок считается только JSON с `code`:
/// всё остальное прислал кто-то по дороге.
fn check(response: Result<Response<Body>, ureq::Error>, limit: u64) -> Result<Vec<u8>, Failure> {
    let mut response = response.map_err(|_| RemoteError::Offline)?;
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok()?.parse().ok())
        .unwrap_or(60);
    let body = response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|_| RemoteError::Offline)?;
    if (200..300).contains(&status) {
        return Ok(body);
    }
    if status == 429 {
        return Err(RemoteError::RetryAfter(Duration::from_secs(retry_after)).into());
    }
    let Ok(error) = serde_json::from_slice::<ApiError>(&body) else {
        // Прокси отклоняет большой файл сам, и повтор не поможет.
        if status == 413 {
            let detail = "413 Payload Too Large".to_owned();
            return Err(RemoteError::Rejected { code: "file_too_large".into(), detail }.into());
        }
        return Err(RemoteError::Offline.into());
    };
    Err(Failure::Other(match (status, error.code.as_str()) {
        (401, _) => return Err(Failure::Unauthorized(error.code.clone(), error.message())),
        (404, "not_found") => RemoteError::NotFound,
        (409, "version_conflict") => RemoteError::VersionConflict,
        _ => RemoteError::Rejected { code: error.code.clone(), detail: error.message() },
    }))
}

fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, RemoteError> {
    serde_json::from_slice(body).map_err(|_| RemoteError::Offline)
}

#[derive(Clone, Default)]
pub struct Credentials {
    pub email: String,
    pub password: String,
    /// Код двухфакторного входа. Пустой, пока сервер его не спросил.
    pub code: String,
    /// Вернуть аккаунт, который ждёт удаления.
    pub restore: bool,
}

pub fn login(input: &str, user: &Credentials, lang: &str) -> Result<(String, Session), LoginError> {
    #[derive(Deserialize)]
    struct Status {
        #[serde(rename = "setup_complete")]
        _setup_complete: bool,
    }
    #[derive(Deserialize)]
    struct User {
        id: uuid::Uuid,
        email: String,
    }
    #[derive(Deserialize)]
    struct LoggedIn {
        #[serde(flatten)]
        tokens: Tokens,
        user: User,
    }

    let agent = agent(lang);
    let mut error = LoginError::Offline;
    for url in server_urls(input)? {
        let response = agent.get(format!("{url}{API}/status")).call();
        // После перенаправления пароль нужно слать сразу на итоговый адрес.
        let target = response.as_ref().ok().map(|r| r.get_uri().to_string());
        let status = match check(response, MAX_JSON) {
            Ok(body) => decode::<Status>(&body).ok(),
            Err(Failure::Other(RemoteError::Offline)) if target.is_none() => continue,
            Err(_) => None,
        };
        let base = target.and_then(|t| t.strip_suffix(&format!("{API}/status")).map(str::to_owned));
        let (Some(_), Some(base)) = (status, base) else {
            error = LoginError::NotAServer;
            continue;
        };
        let mut body =
            json!({"email": user.email.trim(), "password": user.password, "client": CLIENT});
        let code = user.code.trim();
        if !code.is_empty() {
            body["code"] = code.into();
        }
        let action = if user.restore { "restore" } else { "login" };
        let response = agent
            .post(format!("{base}{API}/auth/{action}"))
            .content_type("application/json")
            .send(body.to_string());
        return match check(response, MAX_JSON) {
            Ok(body) => {
                let session: LoggedIn = decode(&body).map_err(|_| LoginError::NotAServer)?;
                let User { id, email } = session.user;
                Ok((base, Session { user_id: id, email, tokens: session.tokens }))
            }
            Err(Failure::Unauthorized(code, detail))
            | Err(Failure::Other(RemoteError::Rejected { code, detail })) => {
                Err(LoginError::Rejected { code, detail })
            }
            Err(Failure::Other(RemoteError::RetryAfter(delay))) => Err(LoginError::Rejected {
                code: "throttled".into(),
                detail: delay.as_secs().to_string(),
            }),
            Err(_) => Err(LoginError::Offline),
        };
    }
    Err(error)
}

enum Payload<'a> {
    None,
    Json(&'a Value),
    Multipart { boundary: &'a str, body: &'a [u8] },
}

/// Копии пользуются одной сессией.
#[derive(Clone)]
pub struct HttpRemote {
    base: String,
    agent: Agent,
    store: Arc<dyn TokenStore>,
    tokens: Arc<Mutex<Option<Tokens>>>,
}

impl HttpRemote {
    pub fn new(base: String, tokens: Arc<dyn TokenStore>, lang: String) -> Self {
        let current = tokens.load();
        HttpRemote {
            base,
            agent: agent(&lang),
            store: tokens,
            tokens: Arc::new(Mutex::new(current)),
        }
    }

    /// Забывает токены и отзывает сессию на сервере, если он доступен.
    pub fn logout(&self) {
        let tokens = self.tokens.lock().unwrap().take();
        // Сначала хранилище: пока сервер отвечает, в него могут войти заново.
        self.store.clear();
        if let Some(tokens) = tokens {
            let body = json!({"refresh": tokens.refresh});
            let _ = self.send("POST", "/auth/logout", &Payload::Json(&body), Some(&tokens.access));
        }
    }

    fn send(
        &self,
        method: &str,
        path: &str,
        payload: &Payload,
        access: Option<&str>,
    ) -> Result<Vec<u8>, Failure> {
        let mut request =
            ureq::http::Request::builder().method(method).uri(format!("{}{API}{path}", self.base));
        if let Some(access) = access {
            request = request.header("Authorization", format!("Bearer {access}"));
        }
        let mut timeout = None;
        let response = match payload {
            Payload::None => request.body(Vec::new()),
            Payload::Json(body) => request
                .header("Content-Type", "application/json")
                .body(body.to_string().into_bytes()),
            Payload::Multipart { boundary, body } => {
                timeout = Some(FILE_TIMEOUT);
                request
                    .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
                    .body(body.to_vec())
            }
        };
        let request = response.map_err(|_| RemoteError::Offline)?;
        let response = match (payload, timeout) {
            (Payload::None, _) => self.agent.run(request.map(|_| ())),
            (_, Some(timeout)) => {
                let request =
                    self.agent.configure_request(request).timeout_global(Some(timeout)).build();
                self.agent.run(request)
            }
            _ => self.agent.run(request),
        };
        check(response, MAX_JSON)
    }

    /// Новые токены. Одновременные запросы ждут одного обновления: refresh одноразовый.
    fn refresh(&self, used: &str) -> Result<String, RemoteError> {
        let mut current = self.tokens.lock().unwrap();
        let tokens = current.as_ref().ok_or(RemoteError::SessionExpired)?;
        if tokens.access != used {
            return Ok(tokens.access.clone());
        }
        // Старый refresh сервер уже не примет, и вход пришлось бы повторить.
        if let Some(fresh) = self.store.reload().filter(|t| t.access != tokens.access) {
            let access = fresh.access.clone();
            *current = Some(fresh);
            return Ok(access);
        }
        let body = json!({"refresh": tokens.refresh});
        match self.send("POST", "/auth/refresh", &Payload::Json(&body), None) {
            Ok(body) => {
                let tokens: Tokens = decode(&body)?;
                self.store.save(&tokens);
                let access = tokens.access.clone();
                *current = Some(tokens);
                Ok(access)
            }
            Err(Failure::Unauthorized(..)) => {
                *current = None;
                self.store.clear();
                Err(RemoteError::SessionExpired)
            }
            Err(Failure::Other(e)) => Err(e),
        }
    }

    fn call(&self, method: &str, path: &str, payload: Payload) -> Result<Vec<u8>, RemoteError> {
        let access = self.tokens.lock().unwrap().as_ref().map(|t| t.access.clone());
        let mut access = access.ok_or(RemoteError::SessionExpired)?;
        // Дважды: токен, взятый у другого процесса, тоже мог устареть.
        for attempt in 0..3 {
            match self.send(method, path, &payload, Some(&access)) {
                Ok(body) => return Ok(body),
                Err(Failure::Other(e)) => return Err(e),
                Err(Failure::Unauthorized(code, _)) if code == "token_not_valid" && attempt < 2 => {
                    access = self.refresh(&access)?;
                }
                Err(Failure::Unauthorized(..)) => break,
            }
        }
        Err(RemoteError::SessionExpired)
    }

    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, RemoteError> {
        decode(&self.call("GET", path, Payload::None)?)
    }

    fn json<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Value,
    ) -> Result<T, RemoteError> {
        decode(&self.call(method, path, Payload::Json(&body))?)
    }

    fn delete(&self, path: &str) -> Result<(), RemoteError> {
        self.empty("DELETE", path, Payload::None)
    }

    fn empty(&self, method: &str, path: &str, payload: Payload) -> Result<(), RemoteError> {
        let body = self.call(method, path, payload)?;
        // Сервер отвечает 204 без тела; страницу мог прислать только портал Wi-Fi.
        if body.is_empty() { Ok(()) } else { Err(RemoteError::Offline) }
    }

    /// Полный список. Если страницы не сошлись с `count`, список менялся во время
    /// чтения: неполный принимать нельзя, по нему определяется удалённое.
    fn list<T: DeserializeOwned>(
        &self,
        path: &str,
        ordering: &str,
        id: fn(&T) -> ServerId,
    ) -> Result<Vec<T>, RemoteError> {
        #[derive(Deserialize)]
        struct Page<T> {
            count: usize,
            next: Option<String>,
            results: Vec<T>,
        }
        for _ in 0..3 {
            let mut items = Vec::new();
            let mut number = 1;
            let count = loop {
                let page: Page<T> =
                    self.get(&format!("{path}?page={number}&page_size=200{ordering}"))?;
                items.extend(page.results);
                number += 1;
                if page.next.is_none() {
                    break page.count;
                }
            };
            if items.iter().map(id).collect::<HashSet<_>>().len() == count && items.len() == count {
                return Ok(items);
            }
        }
        Err(RemoteError::Offline)
    }
}

fn project_json(p: &Project) -> Value {
    let fields =
        json!({"name": p.name, "color": p.color, "icon": p.icon, "description": p.description});
    with_sort(fields, p.sort)
}

/// Без `sort` сервер сам ставит новый объект последним.
fn with_sort(mut fields: Value, sort: Option<i64>) -> Value {
    if let Some(sort) = sort {
        fields["sort"] = sort.into();
    }
    fields
}

fn category_json(parent: Option<ServerId>, c: &Category) -> Value {
    with_sort(json!({"parent": parent, "name": c.name, "color": c.color, "icon": c.icon}), c.sort)
}

fn note_json(f: &NoteFields) -> Value {
    json!({"project": f.project, "category": f.category, "title": f.title, "text": f.text,
        "pinned": f.pinned})
}

impl Remote for HttpRemote {
    fn projects(&self) -> Result<Vec<RProject>, RemoteError> {
        self.list("/projects", "", |p: &RProject| p.id)
    }

    fn create_project(&self, p: &Project) -> Result<RProject, RemoteError> {
        self.json("POST", "/projects", project_json(p))
    }

    fn update_project(&self, id: ServerId, p: &Project) -> Result<(), RemoteError> {
        self.json("PATCH", &format!("/projects/{id}"), project_json(p)).map(|_: RProject| ())
    }

    fn delete_project(&self, id: ServerId) -> Result<(), RemoteError> {
        self.delete(&format!("/projects/{id}?cascade=true"))
    }

    fn project_exists(&self, id: ServerId) -> Result<bool, RemoteError> {
        match self.get::<RProject>(&format!("/projects/{id}")) {
            Ok(_) => Ok(true),
            Err(RemoteError::NotFound) => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn categories(&self, project: ServerId) -> Result<Vec<RCategory>, RemoteError> {
        #[derive(Deserialize)]
        struct Node {
            #[serde(flatten)]
            category: RCategory,
            children: Vec<Node>,
        }
        fn flatten(nodes: Vec<Node>, out: &mut Vec<RCategory>) {
            for node in nodes {
                out.push(node.category);
                flatten(node.children, out);
            }
        }
        let mut out = Vec::new();
        flatten(self.get(&format!("/projects/{project}/categories"))?, &mut out);
        Ok(out)
    }

    fn create_category(
        &self,
        project: ServerId,
        parent: Option<ServerId>,
        c: &Category,
    ) -> Result<RCategory, RemoteError> {
        self.json("POST", &format!("/projects/{project}/categories"), category_json(parent, c))
    }

    fn update_category(
        &self,
        id: ServerId,
        project: ServerId,
        parent: Option<ServerId>,
        c: &Category,
    ) -> Result<(), RemoteError> {
        let mut body = category_json(parent, c);
        body["project"] = json!(project);
        self.json("PATCH", &format!("/categories/{id}"), body).map(|_: RCategory| ())
    }

    fn delete_category(&self, id: ServerId) -> Result<(), RemoteError> {
        self.delete(&format!("/categories/{id}?cascade=true"))
    }

    fn notes(&self) -> Result<Vec<RNoteInfo>, RemoteError> {
        self.list("/notes", "&ordering=created_at", |n: &RNoteInfo| n.id)
    }

    fn note(&self, id: ServerId) -> Result<RNote, RemoteError> {
        self.get(&format!("/notes/{id}"))
    }

    fn create_note(&self, f: &NoteFields) -> Result<RNote, RemoteError> {
        self.json("POST", "/notes", note_json(f))
    }

    fn update_note(
        &self,
        id: ServerId,
        version: u32,
        changes: &NotePatch,
    ) -> Result<RNote, RemoteError> {
        let mut body = json!({"version": version});
        if let Some(project) = changes.project {
            body["project"] = json!(project);
        }
        if let Some(category) = changes.category {
            body["category"] = json!(category);
        }
        if let Some(title) = &changes.title {
            body["title"] = json!(title);
        }
        if let Some(text) = &changes.text {
            body["text"] = json!(text);
        }
        if let Some(pinned) = changes.pinned {
            body["pinned"] = json!(pinned);
        }
        self.json("PATCH", &format!("/notes/{id}"), body)
    }

    fn delete_note(&self, id: ServerId) -> Result<(), RemoteError> {
        self.delete(&format!("/notes/{id}"))
    }

    fn upload(
        &self,
        note: ServerId,
        filename: &str,
        bytes: &[u8],
    ) -> Result<RAttachment, RemoteError> {
        let filename: String = filename.chars().filter(|c| !c.is_control()).collect();
        let filename = filename.replace('"', "%22");
        let boundary = format!("----{}", uuid::Uuid::new_v4().simple());
        let mut body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; \
             filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let payload = Payload::Multipart { boundary: &boundary, body: &body };
        decode(&self.call("POST", &format!("/notes/{note}/attachments"), payload)?)
    }

    fn download(&self, url: &str) -> Result<Vec<u8>, RemoteError> {
        // Адрес подписан и действует без токена. Чужим серверам запрос не уходит.
        if !url.starts_with('/') || url.starts_with("//") {
            return Err(RemoteError::NotFound);
        }
        let response = self
            .agent
            .get(format!("{}{url}", self.base))
            .config()
            .timeout_global(Some(FILE_TIMEOUT))
            .build()
            .call();
        check(response, MAX_FILE).map_err(|e| match e {
            Failure::Other(e) => e,
            Failure::Unauthorized(..) => RemoteError::NotFound,
        })
    }
}
