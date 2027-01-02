//! Корзина на сервере и перенос файлов между заметками.

use super::HttpRemote;
use crate::remote::{RAttachment, RNote, RemoteError, ServerId};
use serde::Deserialize;
use serde_json::json;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TrashedNote {
    pub id: ServerId,
    pub title: String,
    pub deleted_at: String,
    /// Где лежала, словами.
    pub place: String,
    /// `false`: для восстановления нужно новое место.
    pub place_exists: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TrashedFile {
    pub id: ServerId,
    pub filename: String,
    pub size: u64,
    pub is_image: bool,
    pub deleted_at: String,
    /// Заголовок заметки, в которой лежал.
    pub place: String,
    pub place_exists: bool,
}

type Result<T> = std::result::Result<T, RemoteError>;

/// Без `id` — всё сразу.
fn path(kind: &str, id: Option<ServerId>) -> String {
    id.map_or(format!("/trash/{kind}"), |id| format!("/trash/{kind}/{id}"))
}

impl HttpRemote {
    pub fn trashed_notes(&self) -> Result<Vec<TrashedNote>> {
        self.list("/trash/notes", "", |n: &TrashedNote| n.id)
    }

    pub fn trashed_files(&self) -> Result<Vec<TrashedFile>> {
        self.list("/trash/files", "", |f: &TrashedFile| f.id)
    }

    /// `place` — проект и категория, если прежнего места больше нет.
    pub fn restore_note(
        &self,
        id: ServerId,
        place: Option<(ServerId, Option<ServerId>)>,
    ) -> Result<RNote> {
        let body = match place {
            Some((project, category)) => json!({"project": project, "category": category}),
            None => json!({}),
        };
        self.json("POST", &format!("/trash/notes/{id}/restore"), body)
    }

    /// `note` — другая заметка, если прежней больше нет.
    pub fn restore_file(&self, id: ServerId, note: Option<ServerId>) -> Result<RAttachment> {
        let body = note.map_or(json!({}), |note| json!({"note": note}));
        self.json("POST", &format!("/trash/files/{id}/restore"), body)
    }

    /// Навсегда. Без `id` — все заметки в корзине.
    pub fn erase_note(&self, id: Option<ServerId>) -> Result<()> {
        self.delete(&path("notes", id))
    }

    /// Навсегда. Без `id` — все файлы в корзине.
    pub fn erase_file(&self, id: Option<ServerId>) -> Result<()> {
        self.delete(&path("files", id))
    }

    pub fn rename_attachment(&self, id: ServerId, name: &str) -> Result<RAttachment> {
        self.json("PATCH", &format!("/attachments/{id}"), json!({"filename": name}))
    }

    pub fn move_attachment(&self, id: ServerId, note: ServerId) -> Result<RAttachment> {
        self.json("PATCH", &format!("/attachments/{id}"), json!({"note": note}))
    }
}
