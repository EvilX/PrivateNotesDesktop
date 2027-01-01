//! То, что приложение делает прямо на сервере, без локальной базы: публичные ссылки,
//! файлы заметки, сессии, пароль и двухфакторный вход.

use super::{HttpRemote, Payload};
use crate::remote::{RAttachment, RemoteError, ServerId};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RShare {
    pub id: ServerId,
    pub url: String,
    pub has_password: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SharedNote {
    pub id: ServerId,
    pub title: String,
}

/// Ссылка в общем списке, вместе со своей заметкой.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct NoteShare {
    pub id: ServerId,
    pub has_password: bool,
    pub created_at: String,
    pub note: SharedNote,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RSession {
    pub id: ServerId,
    /// Браузер или приложение.
    pub client: String,
    pub ip: Option<String>,
    pub last_seen_at: String,
    pub is_current: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Me {
    pub email: String,
    pub two_factor_enabled: bool,
    pub recovery_codes_left: u32,
}

/// Занятое место в байтах. `text` — только текст заметок, без заголовков.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Storage {
    pub attachments: u64,
    pub attachments_count: u64,
    pub text: u64,
    pub notes_count: u64,
    /// Нет у серверов без корзины.
    #[serde(default)]
    pub trash: Option<u64>,
    #[serde(default)]
    pub trash_count: u64,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct TwoFactorSetup {
    pub secret: String,
    pub otpauth_url: String,
}

#[derive(Deserialize)]
struct Codes {
    recovery_codes: Vec<String>,
}

type Result<T> = std::result::Result<T, RemoteError>;

impl HttpRemote {
    pub fn shares(&self, note: ServerId) -> Result<Vec<RShare>> {
        self.get(&format!("/notes/{note}/shares"))
    }

    /// Страница ссылок всех заметок, сначала новые, и есть ли следующая.
    pub fn all_shares(&self, page: u32) -> Result<(Vec<NoteShare>, bool)> {
        #[derive(Deserialize)]
        struct Page {
            next: Option<String>,
            results: Vec<NoteShare>,
        }
        let reply: Page = self.get(&format!("/shares?page={page}&page_size=50"))?;
        Ok((reply.results, reply.next.is_some()))
    }

    /// Пустой пароль: ссылка открывается без него.
    pub fn create_share(&self, note: ServerId, password: &str) -> Result<RShare> {
        let password = (!password.is_empty()).then_some(password);
        self.json("POST", &format!("/notes/{note}/shares"), json!({"password": password}))
    }

    pub fn delete_share(&self, id: ServerId) -> Result<()> {
        self.delete(&format!("/shares/{id}"))
    }

    /// Со свежим адресом для скачивания.
    pub fn attachment(&self, id: ServerId) -> Result<RAttachment> {
        self.get(&format!("/attachments/{id}"))
    }

    pub fn delete_attachment(&self, id: ServerId) -> Result<()> {
        self.delete(&format!("/attachments/{id}"))
    }

    pub fn me(&self) -> Result<Me> {
        self.get("/me")
    }

    pub fn storage(&self) -> Result<Storage> {
        self.get("/me/storage")
    }

    pub fn sessions(&self) -> Result<Vec<RSession>> {
        self.get("/me/sessions")
    }

    pub fn close_session(&self, id: ServerId) -> Result<()> {
        self.delete(&format!("/me/sessions/{id}"))
    }

    pub fn close_other_sessions(&self) -> Result<()> {
        self.delete("/me/sessions")
    }

    /// Закрывает все сессии, в том числе эту.
    pub fn change_password(&self, old: &str, new: &str) -> Result<()> {
        let body = json!({"old_password": old, "password": new, "password_confirm": new});
        self.empty("POST", "/me/password", Payload::Json(&body))
    }

    pub fn setup_two_factor(&self) -> Result<TwoFactorSetup> {
        self.json("POST", "/me/2fa/setup", json!({}))
    }

    /// Возвращает резервные коды. Повторно сервер их не покажет.
    pub fn enable_two_factor(&self, password: &str, code: &str) -> Result<Vec<String>> {
        self.json("POST", "/me/2fa/enable", confirmation(password, code))
            .map(|codes: Codes| codes.recovery_codes)
    }

    pub fn renew_recovery_codes(&self, password: &str, code: &str) -> Result<Vec<String>> {
        self.json("POST", "/me/2fa/recovery-codes", confirmation(password, code))
            .map(|codes: Codes| codes.recovery_codes)
    }

    pub fn disable_two_factor(&self, password: &str, code: &str) -> Result<()> {
        let body = confirmation(password, code);
        self.empty("POST", "/me/2fa/disable", Payload::Json(&body))
    }
}

fn confirmation(password: &str, code: &str) -> Value {
    json!({"password": password, "code": code.trim()})
}
