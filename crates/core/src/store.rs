//! Локальная база. Интерфейс читает и пишет только её; отправкой на сервер
//! занимается `sync` через методы из `store/queue.rs`.

mod queue;

pub(crate) use queue::Table;

use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Локальный идентификатор. Не меняется, когда объект появляется на сервере.
pub type Id = uuid::Uuid;

pub const MAX_CATEGORY_DEPTH: usize = 3;
pub const DEFAULT_COLOR: &str = "#607D8B";

const SCHEMA_VERSION: i64 = 4;
/// Из версии 1 в 2. Порядок придёт с первой же синхронизацией.
const ADD_SORT: &str = "
ALTER TABLE project ADD COLUMN sort INTEGER;
ALTER TABLE category ADD COLUMN sort INTEGER;
";
/// Из версии 2 в 3. Закрепление и точная дата создания придут с синхронизацией.
const ADD_PINNED: &str = "
ALTER TABLE note ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
ALTER TABLE note ADD COLUMN base_pinned INTEGER NOT NULL DEFAULT 0;
ALTER TABLE note ADD COLUMN created_at TEXT NOT NULL DEFAULT '';
UPDATE note SET created_at = updated_at;
";
/// Из версии 3 в 4. До неё заметки между проектами не переносили.
const ADD_BASE_PROJECT: &str = "
ALTER TABLE note ADD COLUMN base_project BLOB;
UPDATE note SET base_project = project WHERE server_id IS NOT NULL;
";
const SCHEMA: &str = "
CREATE TABLE project (
    id BLOB PRIMARY KEY,
    server_id BLOB UNIQUE,
    name TEXT NOT NULL,
    color TEXT NOT NULL,
    icon TEXT NOT NULL,
    description TEXT NOT NULL,
    -- NULL: место ещё не известно, стоит последним.
    sort INTEGER,
    dirty INTEGER NOT NULL DEFAULT 0,
    rev INTEGER NOT NULL DEFAULT 0,
    deleted INTEGER NOT NULL DEFAULT 0,
    error TEXT
);
CREATE TABLE category (
    id BLOB PRIMARY KEY,
    server_id BLOB UNIQUE,
    project BLOB NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    parent BLOB REFERENCES category(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    color TEXT NOT NULL,
    icon TEXT NOT NULL,
    sort INTEGER,
    dirty INTEGER NOT NULL DEFAULT 0,
    rev INTEGER NOT NULL DEFAULT 0,
    deleted INTEGER NOT NULL DEFAULT 0,
    error TEXT
);
CREATE INDEX category_project ON category(project);
CREATE INDEX category_parent ON category(parent);
CREATE TABLE note (
    id BLOB PRIMARY KEY,
    server_id BLOB UNIQUE,
    project BLOB NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    category BLOB REFERENCES category(id) ON DELETE CASCADE,
    title TEXT NOT NULL DEFAULT '',
    text TEXT NOT NULL DEFAULT '',
    sort INTEGER NOT NULL DEFAULT 0,
    pinned INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL,
    -- Последнее известное состояние на сервере.
    version INTEGER NOT NULL DEFAULT 0,
    base_title TEXT NOT NULL DEFAULT '',
    base_text TEXT NOT NULL DEFAULT '',
    base_project BLOB,
    base_category BLOB,
    base_pinned INTEGER NOT NULL DEFAULT 0,
    dirty INTEGER NOT NULL DEFAULT 0,
    rev INTEGER NOT NULL DEFAULT 0,
    deleted INTEGER NOT NULL DEFAULT 0,
    error TEXT
);
CREATE INDEX note_place ON note(project, category);
CREATE TABLE attachment (
    id BLOB PRIMARY KEY,
    server_id BLOB UNIQUE,
    note BLOB NOT NULL REFERENCES note(id) ON DELETE CASCADE,
    filename TEXT NOT NULL,
    content_type TEXT NOT NULL,
    -- 0: файл ещё не загружен с сервера, 1: есть, 2: загрузить нельзя.
    state INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX attachment_note ON attachment(note);
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

/// Категория `?1` со всеми вложенными.
const SUBTREE: &str = "WITH RECURSIVE tree(id) AS (
    SELECT ?1 UNION SELECT c.id FROM category c JOIN tree ON c.parent = tree.id)";

#[derive(Debug)]
pub enum Error {
    /// База создана более новой версией приложения.
    NewerSchema,
    TooDeep,
    NotFound,
    Db(rusqlite::Error),
    Io(std::io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::NewerSchema => f.write_str("the database was created by a newer version"),
            Error::TooDeep => f.write_str("categories can be at most three levels deep"),
            Error::NotFound => f.write_str("not found"),
            Error::Db(e) => e.fmt(f),
            Error::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Db(e)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub id: Id,
    pub name: String,
    pub color: String,
    pub icon: String,
    pub description: String,
    /// Место среди соседей, по возрастанию.
    pub sort: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Category {
    pub id: Id,
    pub project: Id,
    pub parent: Option<Id>,
    pub name: String,
    pub color: String,
    pub icon: String,
    pub sort: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NoteInfo {
    pub id: Id,
    pub project: Id,
    pub category: Option<Id>,
    pub title: String,
    pub pinned: bool,
    pub created_at: String,
    pub updated_at: String,
    pub unsent: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub info: NoteInfo,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Attachment {
    pub id: Id,
    pub note: Id,
    pub filename: String,
    pub content_type: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteFilter {
    All,
    Uncategorized,
    /// Без заметок вложенных категорий.
    Category(Id),
}

/// Порядок списка заметок. Закреплённые всегда первые.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NoteOrder {
    /// Недавно изменённые сверху.
    #[default]
    Updated,
    Created,
    Title,
}

impl NoteOrder {
    pub fn sort(self, notes: &mut [NoteInfo]) {
        match self {
            NoteOrder::Title => notes.sort_by_cached_key(|n| (!n.pinned, sort_key(&n.title), n.id)),
            _ => notes.sort_by(|a, b| {
                let dates = match self {
                    NoteOrder::Created => b.created_at.cmp(&a.created_at),
                    _ => b.updated_at.cmp(&a.updated_at),
                };
                b.pinned.cmp(&a.pinned).then(dates).then(a.id.cmp(&b.id))
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pending {
    /// Всего неотправленных изменений, включая отклонённые.
    pub count: u32,
    /// Отклонены сервером.
    pub errors: u32,
}

pub struct Store {
    conn: Connection,
    files: PathBuf,
}

const NOTE_INFO: &str =
    "id, project, category, title, pinned, created_at, updated_at, dirty, error";

fn note_info(row: &Row) -> rusqlite::Result<NoteInfo> {
    Ok(NoteInfo {
        id: row.get(0)?,
        project: row.get(1)?,
        category: row.get(2)?,
        title: row.get(3)?,
        pinned: row.get(4)?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
        unsent: row.get(7)?,
        error: row.get(8)?,
    })
}

fn project(row: &Row) -> rusqlite::Result<Project> {
    Ok(Project {
        id: row.get("id")?,
        name: row.get("name")?,
        color: row.get("color")?,
        icon: row.get("icon")?,
        description: row.get("description")?,
        sort: row.get("sort")?,
    })
}

fn category(row: &Row) -> rusqlite::Result<Category> {
    Ok(Category {
        id: row.get("id")?,
        project: row.get("project")?,
        parent: row.get("parent")?,
        name: row.get("name")?,
        color: row.get("color")?,
        icon: row.get("icon")?,
        sort: row.get("sort")?,
    })
}

/// SQLite не знает регистр кириллицы, поэтому имена сортируются здесь.
fn sort_key(name: &str) -> String {
    name.to_lowercase().replace('ё', "е")
}

/// Части запроса и нужны ли они в заметке.
fn search_terms(query: &str) -> Vec<(String, bool)> {
    let mut terms = Vec::new();
    for (i, part) in sort_key(query).split('"').enumerate() {
        if i % 2 == 1 {
            terms.push((part.trim().to_owned(), true));
            continue;
        }
        terms.extend(part.split_whitespace().map(|word| match word.strip_prefix('-') {
            Some(word) => (word.to_owned(), false),
            None => (word.to_owned(), true),
        }));
    }
    terms.retain(|(term, _)| !term.is_empty());
    terms
}

pub(crate) fn image_type(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else {
        "application/octet-stream"
    }
}

const SORT_STEP: i64 = 10;
const SORT_MAX: i64 = i32::MAX as i64;

/// Какие номера изменить, чтобы `id` встал среди `others` на место `index`. Обычно
/// хватает его самого: он попадает в промежуток между соседями. Так же считает
/// веб-клиент.
fn arrange(others: &[(Id, Option<i64>)], id: Id, index: usize) -> Vec<(Id, i64)> {
    if others.iter().all(|(_, sort)| sort.is_some()) {
        let before = index.checked_sub(1).and_then(|i| others[i].1);
        let after = others.get(index).and_then(|o| o.1);
        let sort = match (before, after) {
            (None, after) => after.unwrap_or(2 * SORT_STEP) - SORT_STEP,
            (Some(before), None) => before + SORT_STEP,
            (Some(before), Some(after)) => (before + after).div_euclid(2),
        };
        let fits = before.is_none_or(|b| sort > b) && after.is_none_or(|a| sort < a);
        if fits && sort.abs() <= SORT_MAX {
            return vec![(id, sort)];
        }
    }
    let mut all = others.to_vec();
    all.insert(index, (id, None));
    let numbered = all.into_iter().zip(1..).map(|((id, old), i)| (id, old, i * SORT_STEP));
    numbered.filter(|(_, old, sort)| *old != Some(*sort)).map(|(id, _, sort)| (id, sort)).collect()
}

fn changed(rows: usize) -> Result<()> {
    if rows == 0 { Err(Error::NotFound) } else { Ok(()) }
}

fn set_sort(tx: &Transaction, table: Table, places: &[(Id, i64)]) -> Result<()> {
    for (id, sort) in places {
        tx.execute(
            &format!(
                "UPDATE {} SET sort = ?2, dirty = 1, rev = rev + 1, error = NULL WHERE id = ?1",
                table.name()
            ),
            params![id, sort],
        )?;
    }
    Ok(())
}

/// Меняет проект категории со всем содержимым. Сервер сделает то же сам, поэтому
/// вложенные и заметки отправлять не нужно: новый проект для них уже известный.
fn change_project(tx: &Transaction, id: Id, project: Id) -> Result<()> {
    for target in [
        "category SET project = ?2 WHERE id",
        "note SET project = ?2 WHERE category",
        "note SET base_project = ?2 WHERE base_category",
    ] {
        let sql = format!("{SUBTREE} UPDATE {target} IN (SELECT id FROM tree)");
        tx.execute(&sql, params![id, project])?;
    }
    Ok(())
}

/// Можно ли положить категорию `id` в `parent`: не в себя и не глубже трёх уровней.
pub fn check_place(all: &[Category], id: Id, parent: Option<Id>) -> Result<()> {
    fn height(all: &[Category], id: Id) -> usize {
        let children = all.iter().filter(|c| c.parent == Some(id));
        1 + children.map(|c| height(all, c.id)).max().unwrap_or(0)
    }
    let (mut depth, mut current) = (0, parent);
    while let Some(above) = current {
        if above == id {
            return Err(Error::TooDeep);
        }
        depth += 1;
        current = all.iter().find(|c| c.id == above).ok_or(Error::NotFound)?.parent;
    }
    if depth + height(all, id) > MAX_CATEGORY_DEPTH { Err(Error::TooDeep) } else { Ok(()) }
}

impl Store {
    pub fn open(dir: &Path) -> Result<Store> {
        let files = dir.join("files");
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&files)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        let path = dir.join("notes.db");
        // Права задаются до первой записи; файлы -wal и -shm их наследуют.
        fs::OpenOptions::new().create(true).append(true).mode(0o600).open(&path)?;

        let conn = Connection::open(&path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let store = Store { conn, files };
        let tx = store.write()?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(Error::NewerSchema);
        }
        if version < SCHEMA_VERSION {
            let steps = match version {
                0 => &[SCHEMA][..],
                1 => &[ADD_SORT, ADD_PINNED, ADD_BASE_PROJECT],
                2 => &[ADD_PINNED, ADD_BASE_PROJECT],
                _ => &[ADD_BASE_PROJECT],
            };
            for step in steps {
                tx.execute_batch(step)?;
            }
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        tx.commit()?;
        store.conn.pragma_update(None, "journal_mode", "WAL")?;
        store.conn.pragma_update(None, "foreign_keys", true)?;
        Ok(store)
    }

    /// Транзакция записи. IMMEDIATE, чтобы ждать второй поток, а не получать SQLITE_BUSY.
    fn write(&self) -> Result<Transaction<'_>> {
        Ok(Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?)
    }

    fn file(&self, id: Id) -> PathBuf {
        self.files.join(id.to_string())
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        let mut query = self.conn.prepare_cached("SELECT * FROM project WHERE NOT deleted")?;
        let mut list = query.query_map([], project)?.collect::<rusqlite::Result<Vec<_>>>()?;
        list.sort_by_cached_key(|p| (p.sort.unwrap_or(i64::MAX), sort_key(&p.name), p.id));
        Ok(list)
    }

    pub fn create_project(&self, name: &str) -> Result<Id> {
        self.add_project(name, DEFAULT_COLOR)
    }

    pub fn add_project(&self, name: &str, color: &str) -> Result<Id> {
        let id = Id::new_v4();
        self.conn.execute(
            "INSERT INTO project (id, name, color, icon, description, dirty)
             VALUES (?, ?, ?, '', '', 1)",
            params![id, name, color],
        )?;
        Ok(id)
    }

    pub fn edit_project(&self, id: Id, name: &str, color: &str) -> Result<()> {
        changed(self.conn.execute(
            "UPDATE project SET name = ?2, color = ?3, dirty = 1, rev = rev + 1, error = NULL
             WHERE id = ?1 AND NOT deleted",
            params![id, name, color],
        )?)
    }

    /// Ставит проект на место `index`, считая без него самого.
    pub fn place_project(&self, id: Id, index: usize) -> Result<()> {
        let tx = self.write()?;
        let all = self.projects()?;
        let old = all.iter().position(|p| p.id == id).ok_or(Error::NotFound)?;
        let others: Vec<_> = all.iter().filter(|p| p.id != id).map(|p| (p.id, p.sort)).collect();
        let index = index.min(others.len());
        if index != old {
            set_sort(&tx, Table::Project, &arrange(&others, id, index))?;
        }
        Ok(tx.commit()?)
    }

    pub fn delete_project(&self, id: Id) -> Result<()> {
        let tx = self.write()?;
        for sql in [
            "UPDATE note SET deleted = 1, error = NULL WHERE project = ?",
            "UPDATE category SET deleted = 1, error = NULL WHERE project = ?",
            "UPDATE project SET deleted = 1, error = NULL WHERE id = ?",
        ] {
            tx.execute(sql, [id])?;
        }
        Ok(tx.commit()?)
    }

    pub fn categories(&self, project: Id) -> Result<Vec<Category>> {
        let mut query =
            self.conn.prepare_cached("SELECT * FROM category WHERE project = ? AND NOT deleted")?;
        let mut list =
            query.query_map([project], category)?.collect::<rusqlite::Result<Vec<_>>>()?;
        list.sort_by_cached_key(|c| (c.sort.unwrap_or(i64::MAX), sort_key(&c.name), c.id));
        Ok(list)
    }

    pub fn create_category(&self, project: Id, parent: Option<Id>, name: &str) -> Result<Id> {
        let tx = self.write()?;
        let (mut depth, mut current) = (1, parent);
        while let Some(id) = current {
            depth += 1;
            current = tx
                .query_row("SELECT parent FROM category WHERE id = ? AND NOT deleted", [id], |r| {
                    r.get(0)
                })
                .optional()?
                .ok_or(Error::NotFound)?;
        }
        if depth > MAX_CATEGORY_DEPTH {
            return Err(Error::TooDeep);
        }
        let id = Id::new_v4();
        tx.execute(
            "INSERT INTO category (id, project, parent, name, color, icon, dirty)
             VALUES (?, ?, ?, ?, ?, '', 1)",
            params![id, project, parent, name, DEFAULT_COLOR],
        )?;
        tx.commit()?;
        Ok(id)
    }

    pub fn rename_category(&self, id: Id, name: &str) -> Result<()> {
        changed(self.conn.execute(
            "UPDATE category SET name = ?2, dirty = 1, rev = rev + 1, error = NULL
             WHERE id = ?1 AND NOT deleted",
            params![id, name],
        )?)
    }

    /// Ставит категорию внутрь `parent` на место `index`, считая без неё самой.
    /// Без `index` — последней.
    pub fn place_category(&self, id: Id, parent: Option<Id>, index: Option<usize>) -> Result<()> {
        let tx = self.write()?;
        let project: Id = tx
            .query_row("SELECT project FROM category WHERE id = ?", [id], |r| r.get(0))
            .optional()?
            .ok_or(Error::NotFound)?;
        let all = self.categories(project)?;
        let moved = all.iter().find(|c| c.id == id).ok_or(Error::NotFound)?;
        check_place(&all, id, parent)?;
        let siblings: Vec<_> = all.iter().filter(|c| c.parent == parent).collect();
        let others: Vec<_> =
            siblings.iter().filter(|c| c.id != id).map(|c| (c.id, c.sort)).collect();
        let index = index.unwrap_or(others.len()).min(others.len());
        if siblings.iter().position(|c| c.id == id) != Some(index) {
            if moved.parent != parent {
                tx.execute("UPDATE category SET parent = ?2 WHERE id = ?1", params![id, parent])?;
            }
            set_sort(&tx, Table::Category, &arrange(&others, id, index))?;
        }
        Ok(tx.commit()?)
    }

    /// Уносит категорию с вложенными и заметками в проект `project`, внутрь `parent`.
    /// Там она встаёт последней.
    pub fn move_category(&self, id: Id, project: Id, parent: Option<Id>) -> Result<()> {
        let tx = self.write()?;
        let from: Id = tx
            .query_row("SELECT project FROM category WHERE id = ? AND NOT deleted", [id], |r| {
                r.get(0)
            })
            .optional()?
            .ok_or(Error::NotFound)?;
        if from == project {
            drop(tx);
            return self.place_category(id, parent, None);
        }
        tx.query_row("SELECT 1 FROM project WHERE id = ? AND NOT deleted", [project], |_| Ok(()))
            .optional()?
            .ok_or(Error::NotFound)?;
        let there = self.categories(project)?;
        if parent.is_some_and(|parent| !there.iter().any(|c| c.id == parent)) {
            return Err(Error::NotFound);
        }
        let others: Vec<_> =
            there.iter().filter(|c| c.parent == parent).map(|c| (c.id, c.sort)).collect();
        let all = [self.categories(from)?, there].concat();
        check_place(&all, id, parent)?;
        change_project(&tx, id, project)?;
        tx.execute("UPDATE category SET parent = ?2 WHERE id = ?1", params![id, parent])?;
        set_sort(&tx, Table::Category, &arrange(&others, id, others.len()))?;
        Ok(tx.commit()?)
    }

    pub fn delete_category(&self, id: Id) -> Result<()> {
        let tx = self.write()?;
        for target in [
            "note SET deleted = 1, error = NULL WHERE category",
            "category SET deleted = 1, error = NULL WHERE id",
        ] {
            // Вложенные категории ищутся до пометки, поэтому порядок не важен.
            tx.execute(&format!("{SUBTREE} UPDATE {target} IN (SELECT id FROM tree)"), [id])?;
        }
        Ok(tx.commit()?)
    }

    /// Недавно изменённые сверху, перед ними закреплённые.
    pub fn notes(&self, project: Id, filter: NoteFilter) -> Result<Vec<NoteInfo>> {
        let (condition, category) = match filter {
            NoteFilter::All => ("?2 IS NULL", None),
            NoteFilter::Uncategorized => ("category IS ?2", None),
            NoteFilter::Category(id) => ("category IS ?2", Some(id)),
        };
        let mut query = self.conn.prepare_cached(&format!(
            "SELECT {NOTE_INFO} FROM note WHERE project = ?1 AND NOT deleted AND {condition}"
        ))?;
        let list = query.query_map(params![project, category], note_info)?;
        let mut list = list.collect::<rusqlite::Result<Vec<_>>>()?;
        NoteOrder::default().sort(&mut list);
        Ok(list)
    }

    /// Заметки всех проектов, где есть все слова запроса. «"фраза"» ищется целиком,
    /// «-слово» исключает. Сначала совпадения в заголовке, затем недавно изменённые.
    pub fn search(&self, query: &str) -> Result<Vec<NoteInfo>> {
        let terms = search_terms(query);
        if !terms.iter().any(|(_, wanted)| *wanted) {
            return Ok(Vec::new());
        }
        let mut query = self.conn.prepare_cached(&format!(
            "SELECT {NOTE_INFO}, text FROM note WHERE NOT deleted ORDER BY updated_at DESC, id"
        ))?;
        let rows = query.query_map([], |r| Ok((note_info(r)?, r.get::<_, String>(9)?)))?;
        let (mut first, mut rest) = (Vec::new(), Vec::new());
        for row in rows {
            let (info, text) = row?;
            let (title, text) = (sort_key(&info.title), sort_key(&text));
            if terms.iter().all(|(t, wanted)| (title.contains(t) || text.contains(t)) == *wanted) {
                let in_title = terms.iter().all(|(t, wanted)| !wanted || title.contains(t));
                if in_title { &mut first } else { &mut rest }.push(info);
            }
        }
        first.append(&mut rest);
        Ok(first)
    }

    pub fn note(&self, id: Id) -> Result<Option<Note>> {
        let mut query = self.conn.prepare_cached(&format!(
            "SELECT {NOTE_INFO}, text FROM note WHERE id = ? AND NOT deleted"
        ))?;
        Ok(query
            .query_row([id], |r| Ok(Note { info: note_info(r)?, text: r.get(9)? }))
            .optional()?)
    }

    pub fn create_note(&self, project: Id, category: Option<Id>) -> Result<Id> {
        let id = Id::new_v4();
        self.conn.execute(
            "INSERT INTO note (id, project, category, created_at, updated_at, dirty)
             VALUES (?, ?, ?, strftime('%Y-%m-%dT%H:%M:%fZ'), strftime('%Y-%m-%dT%H:%M:%fZ'), 1)",
            params![id, project, category],
        )?;
        Ok(id)
    }

    /// Ничего не меняет, если заголовок и текст прежние.
    pub fn save_note(&self, id: Id, title: &str, text: &str) -> Result<()> {
        let tx = self.write()?;
        let same: bool = tx
            .query_row(
                "SELECT title = ?2 AND text = ?3 FROM note WHERE id = ?1 AND NOT deleted",
                params![id, title, text],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        if !same {
            tx.execute(
                "UPDATE note SET title = ?2, text = ?3, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ'),
                 dirty = 1, rev = rev + 1, error = NULL WHERE id = ?1",
                params![id, title, text],
            )?;
        }
        Ok(tx.commit()?)
    }

    /// Сохраняет правку заметки, открытой с содержимым `opened`. Если с тех пор её
    /// изменила синхронизация, правка уходит в копию. Возвращает id, куда она попала.
    pub fn save_edited(
        &self,
        id: Id,
        opened: (&str, &str),
        edited: (&str, &str),
        conflict_suffix: &str,
    ) -> Result<Id> {
        let tx = self.write()?;
        let (title, text): (String, String) = tx
            .query_row("SELECT title, text FROM note WHERE id = ? AND NOT deleted", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?
            .ok_or(Error::NotFound)?;
        // Адреса картинок могла заменить отправка, это не чужая правка.
        let opened = (opened.0, queue::resolve_images(&tx, id, opened.1)?);
        let edited = (edited.0, queue::resolve_images(&tx, id, edited.1)?);
        let current = (title.as_str(), text);
        let mut saved = id;
        if edited != opened && edited != current {
            if current == opened {
                tx.execute(
                    "UPDATE note SET title = ?2, text = ?3,
                     updated_at = strftime('%Y-%m-%dT%H:%M:%fZ'),
                     dirty = 1, rev = rev + 1, error = NULL WHERE id = ?1",
                    params![id, edited.0, edited.1],
                )?;
            } else {
                saved = self.copy_note(&tx, id, edited.0, &edited.1, conflict_suffix)?;
            }
        }
        tx.commit()?;
        Ok(saved)
    }

    /// Новая заметка с текстом той, которую удалили, пока её редактировали.
    pub fn restore_note(
        &self,
        project: Id,
        category: Option<Id>,
        title: &str,
        text: &str,
    ) -> Result<Id> {
        let exists = |table: &str, id: Id| -> rusqlite::Result<bool> {
            self.conn.query_row(
                &format!("SELECT EXISTS (SELECT 1 FROM {table} WHERE id = ? AND NOT deleted)"),
                [id],
                |r| r.get(0),
            )
        };
        let project = match exists("project", project)? {
            true => project,
            false => match self.projects()?.first() {
                Some(project) => project.id,
                None => self.create_project("…")?,
            },
        };
        let category = match category {
            Some(id) if exists("category", id)? => Some(id),
            _ => None,
        };
        let id = self.create_note(project, category)?;
        self.save_note(id, title, text)?;
        Ok(id)
    }

    /// Категория должна быть из того же проекта.
    pub fn move_note(&self, id: Id, project: Id, category: Option<Id>) -> Result<()> {
        changed(self.conn.execute(
            "UPDATE note SET project = ?2, category = ?3, dirty = 1, rev = rev + 1, error = NULL
             WHERE id = ?1 AND NOT deleted
               AND EXISTS (SELECT 1 FROM project WHERE id = ?2 AND NOT deleted)
               AND (?3 IS NULL OR EXISTS
                 (SELECT 1 FROM category WHERE id = ?3 AND project = ?2 AND NOT deleted))",
            params![id, project, category],
        )?)
    }

    /// Дата изменения остаётся прежней: закрепление не правка.
    pub fn pin_note(&self, id: Id, pinned: bool) -> Result<()> {
        changed(self.conn.execute(
            "UPDATE note SET pinned = ?2, dirty = 1, rev = rev + 1, error = NULL
             WHERE id = ?1 AND NOT deleted",
            params![id, pinned],
        )?)
    }

    pub fn delete_note(&self, id: Id) -> Result<()> {
        changed(self.conn.execute(
            "UPDATE note SET deleted = 1, error = NULL WHERE id = ? AND NOT deleted",
            [id],
        )?)
    }

    fn write_file(&self, id: Id, bytes: &[u8]) -> Result<()> {
        // Через временный файл: прерванная запись не оставит половину картинки.
        let path = self.file(id);
        let partial = path.with_extension("part");
        let mut file = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&partial)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(fs::rename(partial, path)?)
    }

    pub fn add_image(&self, note: Id, filename: &str, bytes: &[u8]) -> Result<Id> {
        let id = Id::new_v4();
        self.write_file(id, bytes)?;
        self.conn.execute(
            "INSERT INTO attachment (id, note, filename, content_type) VALUES (?, ?, ?, ?)",
            params![id, note, filename, image_type(bytes)],
        )?;
        Ok(id)
    }

    /// Картинка, которую уже загрузили на сервер: отправлять её не нужно.
    pub fn remember_image(&self, note: Id, server: Id, filename: &str, bytes: &[u8]) -> Result<()> {
        self.write_file(server, bytes)?;
        self.conn.execute(
            "INSERT INTO attachment (id, server_id, note, filename, content_type)
             VALUES (?1, ?1, ?2, ?3, ?4) ON CONFLICT DO UPDATE SET state = 1, note = ?2",
            params![server, note, filename, image_type(bytes)],
        )?;
        Ok(())
    }

    /// Картинку удалили на сервере.
    pub fn forget_image(&self, server: Id) -> Result<()> {
        self.conn.execute("DELETE FROM attachment WHERE server_id = ?", [server])?;
        Ok(())
    }

    /// Под каким id заметка известна серверу. `None`, пока её туда не отправили.
    pub fn server_note(&self, id: Id) -> Result<Option<Id>> {
        let mut query =
            self.conn.prepare_cached("SELECT server_id FROM note WHERE id = ? AND NOT deleted")?;
        Ok(query.query_row([id], |r| r.get(0)).optional()?.flatten())
    }

    /// Заметка с этим id на сервере, если она уже есть здесь.
    pub fn local_note(&self, server: Id) -> Result<Option<Id>> {
        let mut query =
            self.conn.prepare_cached("SELECT id FROM note WHERE server_id = ? AND NOT deleted")?;
        Ok(query.query_row([server], |r| r.get(0)).optional()?)
    }

    /// Недавно изменённые заметки всех проектов, кроме ещё не отправленных на сервер.
    pub fn recent(&self, limit: u32) -> Result<Vec<NoteInfo>> {
        let mut query = self.conn.prepare_cached(&format!(
            "SELECT {NOTE_INFO} FROM note WHERE NOT deleted AND server_id IS NOT NULL
             ORDER BY updated_at DESC LIMIT ?"
        ))?;
        let list = query.query_map([limit], note_info)?;
        Ok(list.collect::<rusqlite::Result<_>>()?)
    }

    /// Недавно изменённые заметки всех проектов. От текста — только начало.
    pub fn latest(&self, limit: u32) -> Result<Vec<Note>> {
        let mut query = self.conn.prepare_cached(&format!(
            "SELECT {NOTE_INFO}, substr(text, 1, 2000) FROM note WHERE NOT deleted
             ORDER BY updated_at DESC, id LIMIT ?"
        ))?;
        let list = query
            .query_map([limit], |r| Ok(Note { info: note_info(r)?, text: r.get(9)? }))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(list)
    }

    pub fn note_count(&self) -> Result<u64> {
        let count = "SELECT count(*) FROM note WHERE NOT deleted";
        Ok(self.conn.query_row(count, [], |r| r.get::<_, i64>(0))? as u64)
    }

    /// Сколько картинок заметки уже на сервере.
    pub fn sent_images(&self, note: Id) -> Result<usize> {
        let mut query = self.conn.prepare_cached(
            "SELECT count(*) FROM attachment WHERE note = ? AND server_id IS NOT NULL",
        )?;
        Ok(query.query_row([note], |r| r.get::<_, i64>(0))? as usize)
    }

    /// Принимает и локальный, и серверный id: в тексте может быть любой из них.
    pub fn attachment(&self, id: Id) -> Result<Option<Attachment>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, note, filename, content_type FROM attachment
                 WHERE id = ?1 OR server_id = ?1",
                [id],
                |r| {
                    Ok(Attachment {
                        id: r.get(0)?,
                        note: r.get(1)?,
                        filename: r.get(2)?,
                        content_type: r.get(3)?,
                        path: self.file(r.get(0)?),
                    })
                },
            )
            .optional()?)
    }

    pub fn pending(&self) -> Result<Pending> {
        // Удалённое вместе с проектом или категорией считается одним изменением.
        Ok(self.conn.query_row(
            "WITH item(error) AS (
                SELECT error FROM project WHERE dirty OR deleted
                UNION ALL
                SELECT c.error FROM category c JOIN project p ON p.id = c.project
                  LEFT JOIN category parent ON parent.id = c.parent
                  WHERE NOT p.deleted AND NOT coalesce(parent.deleted, 0) AND (c.dirty OR c.deleted)
                UNION ALL
                SELECT n.error FROM note n JOIN project p ON p.id = n.project
                  LEFT JOIN category c ON c.id = n.category
                  WHERE NOT p.deleted AND NOT coalesce(c.deleted, 0) AND (n.dirty OR n.deleted))
             SELECT count(*), count(error) FROM item",
            [],
            |r| Ok(Pending { count: r.get(0)?, errors: r.get(1)? }),
        )?)
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_meta(&self, key: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(value) => self.conn.execute(
                "INSERT INTO meta VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2",
                [key, value],
            )?,
            None => self.conn.execute("DELETE FROM meta WHERE key = ?", [key])?,
        };
        Ok(())
    }

    pub(crate) fn mark_synced(&self) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta VALUES ('synced', strftime('%Y-%m-%dT%H:%M:%SZ'))
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [],
        )?;
        Ok(())
    }

    /// Когда последняя синхронизация дошла до конца.
    pub fn synced(&self) -> Result<Option<String>> {
        self.meta("synced")
    }

    /// Стирает заметки, картинки и настройки.
    pub fn wipe(&self) -> Result<()> {
        let tx = self.write()?;
        tx.execute_batch("DELETE FROM project; DELETE FROM meta;")?;
        tx.commit()?;
        // Иначе удалённый текст остался бы в файле базы.
        self.conn.execute_batch("VACUUM;")?;
        self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        for entry in fs::read_dir(&self.files)? {
            fs::remove_file(entry?.path())?;
        }
        Ok(())
    }
}
