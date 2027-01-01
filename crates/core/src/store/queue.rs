//! Очередь отправки и применение данных сервера.

use super::{Error, Id, Result, SUBTREE, Store, category, change_project, image_type, project};
use crate::markdown::replace_target;
use crate::remote::*;
use crate::store::{Category, Project};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::time::{Duration, SystemTime};

const MAX_TITLE: usize = 500;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Table {
    Project,
    Category,
    Note,
}

impl Table {
    pub(super) fn name(self) -> &'static str {
        match self {
            Table::Project => "project",
            Table::Category => "category",
            Table::Note => "note",
        }
    }
}

pub(crate) struct ProjectToSend {
    pub project: Project,
    pub server_id: Option<ServerId>,
    pub rev: i64,
}

pub(crate) struct CategoryToSend {
    pub category: Category,
    pub server_id: Option<ServerId>,
    pub project: ServerId,
    pub parent: Option<ServerId>,
    pub rev: i64,
}

pub(crate) struct NoteToSend {
    pub server_id: Option<ServerId>,
    pub version: u32,
    pub rev: i64,
    pub deleted: bool,
    pub fields: NoteFields,
    /// Отличия от того, что на сервере.
    pub patch: NotePatch,
}

/// Что здесь известно о заметке с сервера.
pub(crate) struct KnownNote {
    pub version: u32,
    pub deleted: bool,
    pub pinned: bool,
    pub created_at: String,
}

pub(crate) struct ImageToSend {
    pub id: Id,
    pub filename: String,
    pub bytes: Vec<u8>,
}

fn target(id: Id) -> String {
    format!("attachment:{id}")
}

/// Меняет локальные адреса картинок на серверные, если они уже известны.
pub(super) fn resolve_images(conn: &Connection, note: Id, text: &str) -> Result<String> {
    let mut text = text.to_owned();
    if text.contains("attachment:") {
        let mut query = conn.prepare_cached(
            "SELECT id, server_id FROM attachment WHERE note = ? AND server_id != id",
        )?;
        let pairs = query
            .query_map([note], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<(Id, Id)>>>()?;
        for (local, server) in pairs {
            if text.contains(&target(local)) {
                text = replace_target(&text, &target(local), &target(server));
            }
        }
    }
    Ok(text)
}

/// Забывает, что заметка была на сервере: её удалили там, но изменили здесь.
fn forget_note(tx: &Transaction, id: Id) -> Result<()> {
    let mut text: String =
        tx.query_row("SELECT text FROM note WHERE id = ?", [id], |r| r.get(0))?;
    let pairs = tx
        .prepare("SELECT id, server_id FROM attachment WHERE note = ? AND server_id IS NOT NULL")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(Id, Id)>>>()?;
    for (local, server) in pairs {
        text = replace_target(&text, &target(server), &target(local));
    }
    tx.execute("DELETE FROM attachment WHERE note = ? AND state != 1", [id])?;
    tx.execute("UPDATE attachment SET server_id = NULL WHERE note = ?", [id])?;
    tx.execute(
        "UPDATE note SET server_id = NULL, version = 0, base_title = '', base_text = '',
         base_project = NULL, base_category = NULL, base_pinned = 0, text = ?2, dirty = 1, error = NULL WHERE id = ?1",
        params![id, text],
    )?;
    Ok(())
}

fn local_id(conn: &Connection, table: Table, server: ServerId) -> Result<Option<Id>> {
    Ok(conn
        .query_row(&format!("SELECT id FROM {} WHERE server_id = ?", table.name()), [server], |r| {
            r.get(0)
        })
        .optional()?)
}

/// Убирает категории, которых нет на сервере. Остаются те, где лежат неотправленные
/// заметки: они будут созданы заново.
fn drop_categories(tx: &Transaction, project: Id, alive: &HashSet<ServerId>) -> Result<bool> {
    let gone = tx
        .prepare("SELECT id, server_id FROM category WHERE project = ? AND server_id IS NOT NULL")?
        .query_map([project], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(Id, ServerId)>>>()?;
    let gone: Vec<Id> =
        gone.into_iter().filter(|(_, server)| !alive.contains(server)).map(|(id, _)| id).collect();
    if gone.is_empty() {
        return Ok(false);
    }
    let needed = tx
        .prepare(
            "WITH RECURSIVE chain(id) AS (
                SELECT category FROM note
                  WHERE project = ? AND dirty AND NOT deleted AND category IS NOT NULL
                UNION SELECT c.parent FROM category c JOIN chain ON c.id = chain.id
                  WHERE c.parent IS NOT NULL)
             SELECT id FROM chain",
        )?
        .query_map([project], |r| r.get(0))?
        .collect::<rusqlite::Result<HashSet<Id>>>()?;
    for id in &needed {
        tx.execute("UPDATE category SET error = NULL WHERE id = ?", [id])?;
        tx.execute("UPDATE note SET error = NULL WHERE category = ? AND dirty", [id])?;
    }
    for id in gone {
        if needed.contains(&id) {
            tx.execute(
                "UPDATE category SET server_id = NULL, dirty = 1, rev = rev + 1 WHERE id = ?",
                [id],
            )?;
        } else {
            tx.execute("DELETE FROM category WHERE id = ?", [id])?;
        }
    }
    Ok(true)
}

impl Store {
    pub(crate) fn projects_to_send(&self) -> Result<Vec<ProjectToSend>> {
        let mut query = self.conn.prepare_cached(
            "SELECT * FROM project WHERE dirty AND NOT deleted AND error IS NULL",
        )?;
        let list = query.query_map([], |r| {
            Ok(ProjectToSend {
                project: project(r)?,
                server_id: r.get("server_id")?,
                rev: r.get("rev")?,
            })
        })?;
        Ok(list.collect::<rusqlite::Result<_>>()?)
    }

    /// Следующая категория, родитель которой уже на сервере.
    pub(crate) fn category_to_send(&self, skip: &HashSet<Id>) -> Result<Option<CategoryToSend>> {
        let mut query = self.conn.prepare_cached(
            "SELECT c.*, p.server_id AS project_server, parent.server_id AS parent_server
             FROM category c JOIN project p ON p.id = c.project
             LEFT JOIN category parent ON parent.id = c.parent
             WHERE c.dirty AND NOT c.deleted AND c.error IS NULL AND p.server_id IS NOT NULL
               AND (c.parent IS NULL OR parent.server_id IS NOT NULL)
             -- Сначала переносы: новую вкладывают туда, где родитель уже на месте.
             ORDER BY c.server_id IS NULL",
        )?;
        let list = query.query_map([], |r| {
            Ok(CategoryToSend {
                category: category(r)?,
                server_id: r.get("server_id")?,
                project: r.get("project_server")?,
                parent: r.get("parent_server")?,
                rev: r.get("rev")?,
            })
        })?;
        for item in list {
            let item = item?;
            if !skip.contains(&item.category.id) {
                return Ok(Some(item));
            }
        }
        Ok(None)
    }

    pub(crate) fn notes_to_send(&self) -> Result<Vec<Id>> {
        let mut query = self.conn.prepare_cached(
            "SELECT id FROM note WHERE dirty AND NOT deleted AND error IS NULL ORDER BY updated_at",
        )?;
        let list = query.query_map([], |r| r.get(0))?;
        Ok(list.collect::<rusqlite::Result<_>>()?)
    }

    /// Удалённые здесь заметки, последний текст которых сервер ещё не видел.
    pub(crate) fn deleted_edits(&self) -> Result<Vec<Id>> {
        let mut query = self.conn.prepare_cached(
            "SELECT id FROM note WHERE dirty AND deleted
             AND (title IS NOT ifnull(base_title, '') OR text IS NOT ifnull(base_text, ''))",
        )?;
        let list = query.query_map([], |r| r.get(0))?;
        Ok(list.collect::<rusqlite::Result<_>>()?)
    }

    /// `None`, если отправлять нечего или место заметки ещё не на сервере.
    pub(crate) fn note_to_send(&self, id: Id) -> Result<Option<NoteToSend>> {
        let note = self
            .conn
            .query_row(
                "SELECT n.server_id, n.version, n.rev, p.server_id, c.server_id, n.title, n.text,
                   n.pinned, n.category IS NOT n.base_category, n.base_title, n.base_text,
                   n.base_pinned, n.project IS NOT n.base_project, n.deleted
                 FROM note n JOIN project p ON p.id = n.project
                 LEFT JOIN category c ON c.id = n.category
                 WHERE n.id = ? AND n.dirty AND p.server_id IS NOT NULL
                   AND (n.category IS NULL OR c.server_id IS NOT NULL)",
                [id],
                |r| {
                    let fields = NoteFields {
                        project: r.get(3)?,
                        category: r.get(4)?,
                        title: r.get(5)?,
                        text: r.get(6)?,
                        pinned: r.get(7)?,
                    };
                    let moved: (bool, bool) = (r.get(12)?, r.get(8)?);
                    let (title, text, pinned): (String, String, bool) =
                        (r.get(9)?, r.get(10)?, r.get(11)?);
                    let sent = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(13)?);
                    Ok((sent, fields, moved, title, text, pinned))
                },
            )
            .optional()?;
        let Some((sent, mut fields, moved, title, text, pinned)) = note else {
            return Ok(None);
        };
        fields.text = resolve_images(&self.conn, id, &fields.text)?;
        let (server_id, version, rev, deleted): (Option<ServerId>, u32, i64, bool) = sent;
        // Удалённую переносить незачем: важен только её текст.
        let (new_project, new_category) = if deleted { (false, false) } else { moved };
        let mut patch = NotePatch {
            project: new_project.then_some(fields.project),
            // Без категории сервер при смене проекта оставил бы заметку вне категорий.
            category: (new_project || new_category).then_some(fields.category),
            title: (fields.title != title).then(|| fields.title.clone()),
            text: (fields.text != text).then(|| fields.text.clone()),
            pinned: (fields.pinned != pinned).then_some(fields.pinned),
        };
        if patch == NotePatch::default() {
            // Правку вернули назад. Пустой запрос поменял бы дату.
            patch.pinned = Some(fields.pinned);
        }
        Ok(Some(NoteToSend { server_id, version, rev, deleted, fields, patch }))
    }

    /// Картинки из текста заметки, которых ещё нет на сервере.
    pub(crate) fn images_to_send(&self, note: Id) -> Result<Vec<ImageToSend>> {
        let text: String =
            self.conn.query_row("SELECT text FROM note WHERE id = ?", [note], |r| r.get(0))?;
        let rows = self
            .conn
            .prepare_cached(
                "SELECT id, filename FROM attachment
                 WHERE note = ? AND server_id IS NULL AND state = 1",
            )?
            .query_map([note], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<(Id, String)>>>()?;
        let mut images = Vec::new();
        for (id, filename) in rows {
            if !text.contains(&target(id)) {
                continue;
            }
            match fs::read(self.file(id)) {
                Ok(bytes) => images.push(ImageToSend { id, filename, bytes }),
                Err(_) => {
                    self.conn.execute("UPDATE attachment SET state = 2 WHERE id = ?", [id])?;
                }
            }
        }
        Ok(images)
    }

    pub(crate) fn image_sent(&self, image: Id, server_id: ServerId) -> Result<()> {
        let tx = self.write()?;
        tx.execute("UPDATE attachment SET server_id = ?2 WHERE id = ?1", [image, server_id])?;
        let note = tx
            .query_row(
                "SELECT n.id, n.text FROM note n JOIN attachment a ON a.note = n.id WHERE a.id = ?",
                [image],
                |r| Ok((r.get::<_, Id>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        if let Some((note, text)) = note {
            let text = resolve_images(&tx, note, &text)?;
            tx.execute("UPDATE note SET text = ?2 WHERE id = ?1", params![note, text])?;
        }
        Ok(tx.commit()?)
    }

    /// Проект или категория на сервере. Правка, сделанная во время отправки, остаётся.
    pub(crate) fn sent(&self, table: Table, id: Id, server: ServerId, rev: i64) -> Result<()> {
        self.conn.execute(
            &format!(
                "UPDATE {} SET server_id = ?2, dirty = (rev != ?3), error = NULL WHERE id = ?1",
                table.name()
            ),
            params![id, server, rev],
        )?;
        Ok(())
    }

    /// Объекта на сервере больше нет: чтение списков решит, что с ним делать.
    pub(crate) fn clear_dirty(&self, table: Table, id: Id) -> Result<()> {
        self.conn.execute(&format!("UPDATE {} SET dirty = 0 WHERE id = ?", table.name()), [id])?;
        Ok(())
    }

    pub(crate) fn note_sent(&self, id: Id, sent: &RNote, rev: i64) -> Result<()> {
        let tx = self.write()?;
        let project = local_id(&tx, Table::Project, sent.info.project)?;
        let category = match sent.info.category {
            Some(server) => local_id(&tx, Table::Category, server)?,
            None => None,
        };
        tx.execute(
            "UPDATE note SET server_id = ?2, version = ?3, base_title = ?4, base_text = ?5,
             base_project = ?12, base_category = ?6, sort = ?7, base_pinned = ?10, error = NULL,
             created_at = ifnull(nullif(?11, ''), created_at),
             text = iif(rev = ?9, ?5, text), updated_at = iif(rev = ?9, ?8, updated_at),
             dirty = (rev != ?9)
             WHERE id = ?1",
            params![
                id,
                sent.info.id,
                sent.info.version,
                sent.info.title,
                sent.text,
                category,
                sent.info.sort,
                sent.info.updated_at,
                rev,
                sent.info.pinned,
                sent.info.created_at,
                project
            ],
        )?;
        Ok(tx.commit()?)
    }

    pub(crate) fn mark_dirty(&self, note: Id) -> Result<()> {
        self.conn.execute("UPDATE note SET dirty = 1 WHERE id = ?", [note])?;
        Ok(())
    }

    pub(crate) fn set_error(&self, table: Table, id: Id, rev: Option<i64>, e: &str) -> Result<()> {
        self.conn.execute(
            &format!(
                "UPDATE {} SET error = ?2 WHERE id = ?1 AND rev = coalesce(?3, rev)",
                table.name()
            ),
            params![id, e, rev],
        )?;
        Ok(())
    }

    /// После запуска отклонённое стоит попробовать ещё раз.
    pub(crate) fn clear_errors(&self) -> Result<()> {
        for table in [Table::Project, Table::Category, Table::Note] {
            self.conn.execute(&format!("UPDATE {} SET error = NULL", table.name()), [])?;
        }
        Ok(())
    }

    /// Удалённое здесь. Содержимое удалённых проекта и категории не перечисляется.
    pub(crate) fn deleted(&self, table: Table) -> Result<Vec<(Id, Option<ServerId>, u32)>> {
        let sql = match table {
            Table::Project => {
                "SELECT id, server_id, 0 FROM project WHERE deleted AND error IS NULL"
            }
            Table::Category => {
                "SELECT c.id, c.server_id, 0 FROM category c JOIN project p ON p.id = c.project
                 LEFT JOIN category parent ON parent.id = c.parent
                 WHERE c.deleted AND c.error IS NULL AND NOT p.deleted
                   AND NOT coalesce(parent.deleted, 0)"
            }
            Table::Note => {
                "SELECT n.id, n.server_id, n.version FROM note n JOIN project p ON p.id = n.project
                 LEFT JOIN category c ON c.id = n.category
                 WHERE n.deleted AND n.error IS NULL AND NOT p.deleted
                   AND NOT coalesce(c.deleted, 0)"
            }
        };
        let mut query = self.conn.prepare_cached(sql)?;
        let list = query.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(list.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn purge(&self, table: Table, id: Id) -> Result<()> {
        self.conn.execute(&format!("DELETE FROM {} WHERE id = ?", table.name()), [id])?;
        Ok(())
    }

    /// Возвращает удалённые здесь проект или категорию, но не их содержимое.
    pub(crate) fn revive(&self, table: Table, id: Id) -> Result<()> {
        self.conn
            .execute(&format!("UPDATE {} SET deleted = 0 WHERE id = ?", table.name()), [id])?;
        Ok(())
    }

    pub(crate) fn category_project(&self, category: Id) -> Result<Option<ServerId>> {
        Ok(self.conn.query_row(
            "SELECT p.server_id FROM category c JOIN project p ON p.id = c.project WHERE c.id = ?",
            [category],
            |r| r.get(0),
        )?)
    }

    /// Эту версию заметки здесь не видели, либо заметку уже вернули из удалённых.
    pub(crate) fn is_foreign(&self, note: ServerId, version: u32) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT version < ?2 OR NOT (deleted OR dirty) FROM note WHERE server_id = ?1",
                params![note, version],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(true))
    }

    /// Возвращает удалённую здесь заметку, которую изменили на сервере.
    pub(crate) fn undelete(&self, id: Id) -> Result<()> {
        self.conn.execute(
            "UPDATE note SET deleted = 0, dirty = 0, title = base_title, text = base_text,
             pinned = base_pinned,
             project = coalesce((SELECT id FROM project WHERE id = base_project), project),
             category = (SELECT id FROM category WHERE id = base_category) WHERE id = ?",
            [id],
        )?;
        Ok(())
    }

    pub(super) fn copy_note(
        &self,
        tx: &Transaction,
        from: Id,
        title: &str,
        text: &str,
        suffix: &str,
    ) -> Result<Id> {
        let id = Id::new_v4();
        let keep = MAX_TITLE.saturating_sub(suffix.chars().count() + 1);
        let title: String = title.chars().take(keep).collect();
        let title = format!("{} {suffix}", title.trim_end());
        tx.execute(
            "INSERT INTO note (id, project, category, title, text, sort, created_at, updated_at, dirty)
             SELECT ?2, project, category, ?3, '', sort, strftime('%Y-%m-%dT%H:%M:%fZ'),
               strftime('%Y-%m-%dT%H:%M:%fZ'), 1
             FROM note WHERE id = ?1",
            params![from, id, title.trim_start()],
        )?;
        let images = tx
            .prepare(
                "SELECT id, server_id, filename, content_type FROM attachment
                 WHERE note = ? AND state = 1",
            )?
            .query_map([from], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<Vec<(Id, Option<Id>, String, String)>>>()?;
        let mut text = text.to_owned();
        for (image, server, filename, content_type) in images {
            let used: Vec<String> = [Some(image), server]
                .into_iter()
                .flatten()
                .map(target)
                .filter(|t| text.contains(t))
                .collect();
            if used.is_empty() {
                continue;
            }
            let Ok(bytes) = fs::read(self.file(image)) else {
                continue;
            };
            let copy = Id::new_v4();
            self.write_file(copy, &bytes)?;
            tx.execute(
                "INSERT INTO attachment (id, note, filename, content_type) VALUES (?, ?, ?, ?)",
                params![copy, id, filename, content_type],
            )?;
            for old in used {
                text = replace_target(&text, &old, &target(copy));
            }
        }
        tx.execute("UPDATE note SET text = ?2 WHERE id = ?1", params![id, text])?;
        Ok(id)
    }

    /// Применяет заметку с сервера. Неотправленные правки не теряются: если текст
    /// изменён с обеих сторон, свой уходит в копию. `false`, если место заметки
    /// здесь ещё неизвестно.
    pub(crate) fn apply_note(&self, remote: &RNote, suffix: &str) -> Result<bool> {
        let info = &remote.info;
        let tx = self.write()?;
        let Some(project) = local_id(&tx, Table::Project, info.project)? else {
            return Ok(false);
        };
        let category = match info.category {
            Some(server) => match local_id(&tx, Table::Category, server)? {
                Some(id) => Some(id),
                None => return Ok(false),
            },
            None => None,
        };
        struct Local {
            id: Id,
            dirty: bool,
            title: String,
            text: String,
            place: (Id, Option<Id>),
            base_title: String,
            base_text: String,
            base_project: Option<Id>,
            base_category: Option<Id>,
            pinned: bool,
            base_pinned: bool,
        }
        let local = tx
            .query_row(
                "SELECT id, dirty, title, text, category, base_title, base_text, base_category,
                   pinned, base_pinned, project, base_project
                 FROM note WHERE server_id = ?",
                [info.id],
                |r| {
                    Ok(Local {
                        id: r.get(0)?,
                        dirty: r.get(1)?,
                        title: r.get(2)?,
                        text: r.get(3)?,
                        place: (r.get(10)?, r.get(4)?),
                        base_title: r.get(5)?,
                        base_text: r.get(6)?,
                        base_project: r.get(11)?,
                        base_category: r.get(7)?,
                        pinned: r.get(8)?,
                        base_pinned: r.get(9)?,
                    })
                },
            )
            .optional()?;
        let id = match local {
            None => {
                let id = Id::new_v4();
                tx.execute(
                    "INSERT INTO note (id, server_id, project, category, title, text, sort,
                       updated_at, version, base_title, base_text, base_category, pinned,
                       base_pinned, created_at, base_project)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?5, ?6, ?4, ?10, ?10, ?11, ?3)",
                    params![
                        id,
                        info.id,
                        project,
                        category,
                        info.title,
                        remote.text,
                        info.sort,
                        info.updated_at,
                        info.version,
                        info.pinned,
                        info.created_at
                    ],
                )?;
                id
            }
            Some(mut local) => {
                local.text = resolve_images(&tx, local.id, &local.text)?;
                // Сервер обрезает пробелы заголовка, это не правка.
                let same = |a: &str, b: &str| a.trim() == b.trim();
                let equals =
                    |title: &str, text: &str| same(&local.title, title) && local.text == text;
                let changed_here = local.dirty && !equals(&local.base_title, &local.base_text);
                let changed_there =
                    !same(&info.title, &local.base_title) || remote.text != local.base_text;
                let keep_mine =
                    changed_here && !changed_there && !equals(&info.title, &remote.text);
                if changed_here && changed_there && !equals(&info.title, &remote.text) {
                    self.copy_note(&tx, local.id, &local.title, &local.text, suffix)?;
                }
                let base = (local.base_project.unwrap_or(local.place.0), local.base_category);
                let moved = local.dirty && local.place != base;
                let title = if keep_mine || same(&local.title, &info.title) {
                    &local.title
                } else {
                    &info.title
                };
                let text = if keep_mine { &local.text } else { &remote.text };
                let place = if moved { local.place } else { (project, category) };
                let pin_changed = local.dirty && local.pinned != local.base_pinned;
                let pinned = if pin_changed { local.pinned } else { info.pinned };
                let dirty = keep_mine || place != (project, category) || pinned != info.pinned;
                tx.execute(
                    "UPDATE note SET project = ?2, category = ?3, title = ?4, text = ?5, sort = ?6,
                     updated_at = ?7, version = ?8, base_title = ?9, base_text = ?10,
                     base_category = ?11, dirty = ?12, pinned = ?13, base_pinned = ?14,
                     created_at = ifnull(nullif(?15, ''), created_at), base_project = ?16,
                     rev = rev + 1, error = NULL
                     WHERE id = ?1",
                    params![
                        local.id,
                        place.0,
                        place.1,
                        title,
                        text,
                        info.sort,
                        info.updated_at,
                        info.version,
                        info.title,
                        remote.text,
                        category,
                        dirty,
                        pinned,
                        info.pinned,
                        info.created_at,
                        project
                    ],
                )?;
                local.id
            }
        };
        for image in remote.attachments.iter().filter(|a| a.is_image) {
            tx.execute(
                "INSERT INTO attachment (id, server_id, note, filename, content_type, state)
                 VALUES (?1, ?1, ?2, ?3, ?4, 0) ON CONFLICT DO NOTHING",
                params![image.id, id, image.filename, image.content_type],
            )?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Забирает заметку из другой базы вместе с вложениями, которые есть в её тексте.
    pub fn import_note(
        &self,
        from: &Store,
        note: Id,
        project: Id,
        category: Option<Id>,
    ) -> Result<Id> {
        let super::Note { info, mut text } = from.note(note)?.ok_or(Error::NotFound)?;
        let files = from
            .conn
            .prepare("SELECT id, filename, content_type FROM attachment WHERE note = ?")?
            .query_map([note], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<Vec<(Id, String, String)>>>()?;
        let id = Id::new_v4();
        let mut copies = Vec::new();
        for (file, filename, content_type) in files {
            let copy = Id::new_v4();
            let changed = replace_target(&text, &target(file), &target(copy));
            if changed == text {
                continue;
            }
            self.write_file(copy, &fs::read(from.file(file))?)?;
            text = changed;
            copies.push((copy, filename, content_type));
        }
        // Одной записью: синхронизация не должна увидеть заметку без текста.
        let tx = self.write()?;
        tx.execute(
            "INSERT INTO note (id, project, category, title, text, created_at, updated_at, dirty)
             VALUES (?, ?, ?, ?, ?, strftime('%Y-%m-%dT%H:%M:%fZ'),
               strftime('%Y-%m-%dT%H:%M:%fZ'), 1)",
            params![id, project, category, info.title, text],
        )?;
        for (copy, filename, content_type) in copies {
            tx.execute(
                "INSERT INTO attachment (id, note, filename, content_type) VALUES (?, ?, ?, ?)",
                params![copy, id, filename, content_type],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Заметка на сервере целиком, вместе с вложениями.
    pub fn is_sent(&self, note: Id) -> Result<bool> {
        let clean: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM note
               WHERE id = ? AND server_id IS NOT NULL AND NOT dirty AND NOT deleted)",
            [note],
            |r| r.get(0),
        )?;
        Ok(clean && self.images_to_send(note)?.is_empty())
    }

    /// У заметки есть неотправленные правки.
    pub(crate) fn is_edited(&self, server: ServerId) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM note WHERE server_id = ? AND dirty)",
            [server],
            |r| r.get(0),
        )?)
    }

    /// Картинка есть на сервере, но не на этом компьютере.
    pub fn needs_image(&self, server_id: ServerId) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM attachment WHERE server_id = ? AND state = 0)",
            [server_id],
            |r| r.get(0),
        )?)
    }

    /// `None`: загрузить картинку нельзя, больше не пробовать.
    pub fn image_loaded(&self, server_id: ServerId, bytes: Option<&[u8]>) -> Result<()> {
        // Картинку добавили здесь: файл лежит под своим прежним id.
        let Some(image) = self.attachment(server_id)? else { return Ok(()) };
        // Вместо картинки мог прийти чужой HTML.
        let bytes = bytes.filter(|b| image_type(b) != "application/octet-stream");
        if let Some(bytes) = bytes {
            self.write_file(image.id, bytes)?;
        }
        self.conn.execute(
            "UPDATE attachment SET state = ?2 WHERE server_id = ?1 AND state = 0",
            params![server_id, if bytes.is_some() { 1 } else { 2 }],
        )?;
        Ok(())
    }

    /// Картинки, которые можно скачать снова. Картинки изменённой заметки остаются:
    /// если её удалят на сервере, взять их будет негде.
    fn cached_images(&self) -> Result<Vec<Id>> {
        let mut query = self.conn.prepare_cached(
            "SELECT a.id FROM attachment a JOIN note n ON n.id = a.note
             WHERE a.server_id IS NOT NULL AND a.state = 1 AND NOT n.dirty",
        )?;
        let list = query.query_map([], |r| r.get(0))?;
        Ok(list.collect::<rusqlite::Result<_>>()?)
    }

    /// Сколько байт занимают скачанные картинки.
    pub fn images_size(&self) -> Result<u64> {
        let files = self.cached_images()?.into_iter();
        Ok(files.filter_map(|id| fs::metadata(self.file(id)).ok()).map(|file| file.len()).sum())
    }

    /// Удаляет скачанные картинки. Они загрузятся снова, когда откроют заметку.
    pub fn clear_images(&self) -> Result<()> {
        for id in self.cached_images()? {
            self.conn.execute("UPDATE attachment SET state = 0 WHERE id = ?", [id])?;
            match fs::remove_file(self.file(id)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }

    /// Возвращает `true`, если что-то изменилось.
    pub(crate) fn apply_project(&self, p: &RProject) -> Result<bool> {
        let tx = self.write()?;
        let values = params![p.id, p.name, p.color, p.icon, p.description, p.sort];
        let changed = if local_id(&tx, Table::Project, p.id)?.is_none() {
            let id = Id::new_v4();
            tx.execute(
                "INSERT INTO project (id, server_id, name, color, icon, description, sort)
                 VALUES (?, ?, ?, ?, ?, ?, ?)",
                params![id, p.id, p.name, p.color, p.icon, p.description, p.sort],
            )?
        } else {
            tx.execute(
                "UPDATE project SET name = ?2, color = ?3, icon = ?4, description = ?5,
                   sort = ?6
                 WHERE server_id = ?1 AND NOT dirty
                   AND (name, color, icon, description, sort) IS NOT (?2, ?3, ?4, ?5, ?6)",
                values,
            )?
        };
        tx.commit()?;
        Ok(changed > 0)
    }

    /// Родитель должен быть применён раньше.
    pub(crate) fn apply_category(&self, c: &RCategory) -> Result<bool> {
        let tx = self.write()?;
        let Some(project) = local_id(&tx, Table::Project, c.project)? else {
            return Ok(false);
        };
        let parent = match c.parent {
            Some(server) => local_id(&tx, Table::Category, server)?,
            None => None,
        };
        // Родителя здесь могли уже унести: вложенная остаётся с ним, пока это не отправлено.
        let project = match parent {
            Some(id) => {
                tx.query_row("SELECT project FROM category WHERE id = ?", [id], |r| r.get(0))?
            }
            None => project,
        };
        let mut changed = 0;
        let Some(id) = local_id(&tx, Table::Category, c.id)? else {
            tx.execute(
                "INSERT INTO category (id, server_id, project, parent, name, color, icon, sort)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                params![Id::new_v4(), c.id, project, parent, c.name, c.color, c.icon, c.sort],
            )?;
            tx.commit()?;
            return Ok(true);
        };
        // Здесь могли переставить категории навстречу: в себя вложить нельзя, место
        // решит следующая отправка.
        let (moved, carried): (bool, bool) = tx
            .query_row(
                &format!(
                    "{SUBTREE} SELECT parent IS NOT ?2, project IS NOT ?3 FROM category
                 WHERE id = ?1 AND NOT dirty AND (?2 IS NULL OR ?2 NOT IN (SELECT id FROM tree))"
                ),
                params![id, parent, project],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or_default();
        if carried {
            change_project(&tx, id, project)?;
        }
        if moved {
            tx.execute("UPDATE category SET parent = ?2 WHERE id = ?1", params![id, parent])?;
        }
        changed += (moved || carried) as usize;
        changed += tx.execute(
            "UPDATE category SET name = ?2, color = ?3, icon = ?4, sort = ?5
                 WHERE server_id = ?1 AND NOT dirty
                   AND (name, color, icon, sort) IS NOT (?2, ?3, ?4, ?5)",
            params![c.id, c.name, c.color, c.icon, c.sort],
        )?;
        tx.commit()?;
        Ok(changed > 0)
    }

    pub(crate) fn known_notes(&self) -> Result<HashMap<ServerId, KnownNote>> {
        let mut query = self.conn.prepare_cached(
            "SELECT server_id, version, deleted, base_pinned, created_at FROM note
             WHERE server_id NOTNULL",
        )?;
        let list = query.query_map([], |r| {
            let note = KnownNote {
                version: r.get(1)?,
                deleted: r.get(2)?,
                pinned: r.get(3)?,
                created_at: r.get(4)?,
            };
            Ok((r.get(0)?, note))
        })?;
        Ok(list.collect::<rusqlite::Result<_>>()?)
    }

    /// Закрепление и дата создания заметки той же версии. Базы прежних выпусков
    /// приложения их не хранили.
    pub(crate) fn apply_details(&self, info: &RNoteInfo) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE note SET pinned = iif(pinned = base_pinned, ?3, pinned), base_pinned = ?3,
             created_at = ifnull(nullif(?4, ''), created_at)
             WHERE server_id = ?1 AND version = ?2",
            params![info.id, info.version, info.pinned, info.created_at],
        )? > 0)
    }

    pub(crate) fn server_projects(&self) -> Result<Vec<ServerId>> {
        let mut query =
            self.conn.prepare_cached("SELECT server_id FROM project WHERE server_id NOTNULL")?;
        let list = query.query_map([], |r| r.get(0))?;
        Ok(list.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn note_gone(&self, server_id: ServerId) -> Result<()> {
        let tx = self.write()?;
        let note = tx
            .query_row(
                "SELECT id, dirty AND NOT deleted FROM note WHERE server_id = ?",
                [server_id],
                |r| Ok((r.get::<_, Id>(0)?, r.get::<_, bool>(1)?)),
            )
            .optional()?;
        match note {
            Some((id, true)) => forget_note(&tx, id)?,
            Some((id, false)) => {
                tx.execute("DELETE FROM note WHERE id = ?", [id])?;
            }
            None => {}
        }
        Ok(tx.commit()?)
    }

    pub(crate) fn categories_gone(
        &self,
        project: ServerId,
        alive: &HashSet<ServerId>,
    ) -> Result<bool> {
        let tx = self.write()?;
        let Some(project) = local_id(&tx, Table::Project, project)? else {
            return Ok(false);
        };
        let changed = drop_categories(&tx, project, alive)?;
        tx.commit()?;
        Ok(changed)
    }

    pub(crate) fn project_gone(&self, server_id: ServerId) -> Result<()> {
        let tx = self.write()?;
        let Some(id) = local_id(&tx, Table::Project, server_id)? else {
            return Ok(());
        };
        // Перенесённая сюда заметка на сервере цела: она осталась в прежнем проекте.
        let unsent = tx
            .prepare(
                "SELECT n.id, n.server_id IS NOT NULL AND n.base_project IS NOT p.id FROM note n JOIN project p ON p.id = n.project
                 WHERE p.id = ? AND n.dirty AND NOT n.deleted AND NOT p.deleted",
            )?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<(Id, bool)>>>()?;
        if unsent.is_empty() {
            tx.execute("DELETE FROM project WHERE id = ?", [id])?;
        } else {
            for (note, _) in unsent.into_iter().filter(|(_, alive)| !alive) {
                forget_note(&tx, note)?;
            }
            tx.execute("DELETE FROM note WHERE project = ? AND (deleted OR NOT dirty)", [id])?;
            drop_categories(&tx, id, &HashSet::new())?;
            tx.execute(
                "UPDATE project SET server_id = NULL, dirty = 1, rev = rev + 1, error = NULL
                 WHERE id = ?",
                [id],
            )?;
        }
        Ok(tx.commit()?)
    }

    /// Удаляет файлы картинок, на которые ничего не ссылается. Свежие не трогает:
    /// их запись в базу могла ещё не дойти.
    pub(crate) fn sweep_files(&self) -> Result<()> {
        let used = self
            .conn
            .prepare("SELECT id FROM attachment")?
            .query_map([], |r| r.get::<_, Id>(0))?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        for entry in fs::read_dir(&self.files).map_err(Error::Io)? {
            let entry = entry?;
            let known =
                entry.file_name().to_string_lossy().parse().is_ok_and(|id| used.contains(&id));
            let old = entry.metadata()?.modified()? < SystemTime::now() - Duration::from_secs(3600);
            if !known && old {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }
}
