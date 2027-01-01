//! То, что синхронизации нужно от сервера.

use crate::store::{Category, Project};
use serde::Deserialize;
use std::time::Duration;

pub type ServerId = uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RProject {
    pub id: ServerId,
    pub name: String,
    pub color: String,
    pub icon: String,
    pub description: String,
    /// Нет у серверов, которые ещё не умеют хранить порядок.
    #[serde(default)]
    pub sort: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RCategory {
    pub id: ServerId,
    pub project: ServerId,
    pub parent: Option<ServerId>,
    pub name: String,
    pub color: String,
    pub icon: String,
    #[serde(default)]
    pub sort: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RNoteInfo {
    pub id: ServerId,
    pub project: ServerId,
    pub category: Option<ServerId>,
    pub title: String,
    pub sort: i64,
    pub version: u32,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RAttachment {
    pub id: ServerId,
    pub filename: String,
    pub content_type: String,
    pub size: u64,
    pub is_image: bool,
    /// Временный адрес относительно сервера.
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RNote {
    #[serde(flatten)]
    pub info: RNoteInfo,
    pub text: String,
    pub attachments: Vec<RAttachment>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NoteFields {
    pub project: ServerId,
    pub category: Option<ServerId>,
    pub title: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RemoteError {
    /// Сервер недоступен или ответил не как сервер заметок.
    Offline,
    RetryAfter(Duration),
    SessionExpired,
    NotFound,
    VersionConflict,
    /// Сервер отказал по существу: повторять тот же запрос бесполезно.
    Rejected {
        code: String,
        detail: String,
    },
}

type Result<T> = std::result::Result<T, RemoteError>;

pub trait Remote {
    fn projects(&self) -> Result<Vec<RProject>>;
    fn create_project(&self, p: &Project) -> Result<RProject>;
    fn update_project(&self, id: ServerId, p: &Project) -> Result<()>;
    /// Вместе с содержимым.
    fn delete_project(&self, id: ServerId) -> Result<()>;
    fn project_exists(&self, id: ServerId) -> Result<bool>;

    /// Родители идут раньше вложенных.
    fn categories(&self, project: ServerId) -> Result<Vec<RCategory>>;
    fn create_category(
        &self,
        project: ServerId,
        parent: Option<ServerId>,
        c: &Category,
    ) -> Result<RCategory>;
    fn update_category(&self, id: ServerId, parent: Option<ServerId>, c: &Category) -> Result<()>;
    /// Вместе с содержимым.
    fn delete_category(&self, id: ServerId) -> Result<()>;

    fn notes(&self) -> Result<Vec<RNoteInfo>>;
    fn note(&self, id: ServerId) -> Result<RNote>;
    fn create_note(&self, f: &NoteFields) -> Result<RNote>;
    fn update_note(&self, id: ServerId, version: u32, f: &NoteFields) -> Result<RNote>;
    fn delete_note(&self, id: ServerId) -> Result<()>;

    fn upload(&self, note: ServerId, filename: &str, bytes: &[u8]) -> Result<RAttachment>;
    fn download(&self, url: &str) -> Result<Vec<u8>>;
}
