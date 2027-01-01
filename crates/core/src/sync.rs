//! Один цикл синхронизации: отправить своё, принять чужое, отправить то, что
//! появилось или стало возможным за это время.

use crate::remote::{RNote, Remote, RemoteError, ServerId};
use crate::store::{self, Id, Store, Table};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Debug)]
pub enum SyncError {
    Offline,
    RetryAfter(Duration),
    SessionExpired,
    Store(store::Error),
}

impl From<store::Error> for SyncError {
    fn from(e: store::Error) -> Self {
        SyncError::Store(e)
    }
}

type Result<T> = std::result::Result<T, SyncError>;

/// Отказ по одному объекту: остальные синхронизируются дальше.
enum Refusal {
    NotFound,
    Conflict,
    /// Без правки повторять бесполезно.
    Rejected(String),
    /// Сбой сервера, получится позже.
    Later,
}

struct Cycle<'a> {
    store: &'a Store,
    remote: &'a dyn Remote,
    suffix: &'a str,
    on_change: &'a dyn Fn(),
    stop: &'a AtomicBool,
}

/// `conflict_suffix` добавляется к заголовку копии при конфликте. `on_change`
/// вызывается после каждого изменения, которое видно в интерфейсе.
pub fn sync_once(
    store: &Store,
    remote: &dyn Remote,
    conflict_suffix: &str,
    on_change: &dyn Fn(),
) -> Result<()> {
    sync_until(store, remote, conflict_suffix, on_change, &AtomicBool::new(false))
}

/// То же, но после `stop` ответы сервера больше не применяются.
pub(crate) fn sync_until(
    store: &Store,
    remote: &dyn Remote,
    conflict_suffix: &str,
    on_change: &dyn Fn(),
    stop: &AtomicBool,
) -> Result<()> {
    let cycle = Cycle { store, remote, suffix: conflict_suffix, on_change, stop };
    cycle.push()?;
    cycle.pull()?;
    cycle.push()
}

impl Cycle<'_> {
    /// Отделяет отказ по объекту от причин прервать цикл.
    fn split<T>(
        &self,
        result: std::result::Result<T, RemoteError>,
    ) -> Result<std::result::Result<T, Refusal>> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(SyncError::Offline);
        }
        Ok(Err(match result {
            Ok(value) => return Ok(Ok(value)),
            Err(RemoteError::Offline) => return Err(SyncError::Offline),
            Err(RemoteError::RetryAfter(delay)) => return Err(SyncError::RetryAfter(delay)),
            Err(RemoteError::SessionExpired) => return Err(SyncError::SessionExpired),
            Err(RemoteError::NotFound) => Refusal::NotFound,
            Err(RemoteError::VersionConflict) => Refusal::Conflict,
            Err(RemoteError::Rejected { code, .. })
                if code == "server_error" || code == "storage_unavailable" =>
            {
                Refusal::Later
            }
            Err(RemoteError::Rejected { detail, .. }) => Refusal::Rejected(detail),
        }))
    }

    /// Для чтения: любой отказ прерывает цикл, чтобы не принять неполные данные.
    fn require<T>(&self, result: std::result::Result<T, RemoteError>) -> Result<T> {
        self.split(result)?.map_err(|_| SyncError::Offline)
    }

    fn push(&self) -> Result<()> {
        self.push_projects()?;
        self.push_categories()?;
        for id in self.store.notes_to_send()? {
            self.push_note(id)?;
        }
        // Удаления последними: заметку могли вынести из удаляемой категории.
        for table in [Table::Note, Table::Category, Table::Project] {
            self.push_deletions(table)?;
        }
        Ok(())
    }

    fn push_projects(&self) -> Result<()> {
        for item in self.store.projects_to_send()? {
            let id = item.project.id;
            let result = match item.server_id {
                None => self.split(self.remote.create_project(&item.project))?.map(|p| p.id),
                Some(server) => {
                    self.split(self.remote.update_project(server, &item.project))?.map(|()| server)
                }
            };
            self.finish(Table::Project, id, item.rev, result)?;
        }
        Ok(())
    }

    fn push_categories(&self) -> Result<()> {
        // Каждая созданная категория открывает дорогу вложенным.
        let mut seen = HashSet::new();
        while let Some(item) = self.store.category_to_send(&seen)? {
            let c = &item.category;
            seen.insert(c.id);
            let result = match item.server_id {
                None => self
                    .split(self.remote.create_category(item.project, item.parent, c))?
                    .map(|created| created.id),
                Some(server) => self
                    .split(self.remote.update_category(server, item.parent, c))?
                    .map(|()| server),
            };
            self.finish(Table::Category, c.id, item.rev, result)?;
        }
        Ok(())
    }

    fn finish(
        &self,
        table: Table,
        id: Id,
        rev: i64,
        result: std::result::Result<ServerId, Refusal>,
    ) -> Result<()> {
        match result {
            Ok(server) => self.store.sent(table, id, server, rev)?,
            Err(Refusal::NotFound) => self.store.clear_dirty(table, id)?,
            Err(Refusal::Rejected(e)) => self.store.set_error(table, id, Some(rev), &e)?,
            Err(Refusal::Later | Refusal::Conflict) => return Ok(()),
        }
        (self.on_change)();
        Ok(())
    }

    fn push_note(&self, id: Id) -> Result<()> {
        // Каждый проход продвигает заметку на шаг: создать, догнать версию, отправить.
        for _ in 0..4 {
            let Some(note) = self.store.note_to_send(id)? else {
                return Ok(());
            };
            let result = match note.server_id {
                None => self.split(self.remote.create_note(&note.fields))?,
                Some(server) => match self.push_images(id, server)? {
                    Ok(true) => continue, // в тексте новые адреса
                    Ok(false) => {
                        self.split(self.remote.update_note(server, note.version, &note.fields))?
                    }
                    Err(refusal) => Err(refusal),
                },
            };
            match result {
                Ok(sent) => {
                    self.store.note_sent(id, &sent, note.rev)?;
                    // Картинки можно загрузить только в созданную заметку.
                    if note.server_id.is_none() && !self.store.images_to_send(id)?.is_empty() {
                        self.store.mark_dirty(id)?;
                        continue;
                    }
                }
                Err(Refusal::Conflict) => {
                    let Some(server) = note.server_id else {
                        return Ok(());
                    };
                    match self.split(self.remote.note(server))? {
                        Ok(remote) => {
                            self.apply(&remote)?;
                        }
                        Err(Refusal::NotFound) => self.store.note_gone(server)?,
                        Err(_) => return Ok(()),
                    }
                    continue;
                }
                Err(Refusal::NotFound) => {
                    let Some(server) = note.server_id else {
                        return Ok(());
                    };
                    self.store.note_gone(server)?;
                    continue;
                }
                Err(Refusal::Rejected(e)) => {
                    self.store.set_error(Table::Note, id, Some(note.rev), &e)?
                }
                Err(Refusal::Later) => return Ok(()),
            }
            (self.on_change)();
            return Ok(());
        }
        Ok(())
    }

    fn push_images(
        &self,
        note: Id,
        server: ServerId,
    ) -> Result<std::result::Result<bool, Refusal>> {
        let images = self.store.images_to_send(note)?;
        for image in &images {
            match self.split(self.remote.upload(server, &image.filename, &image.bytes))? {
                Ok(sent) => self.store.image_sent(image.id, sent.id)?,
                Err(refusal) => return Ok(Err(refusal)),
            }
        }
        Ok(Ok(!images.is_empty()))
    }

    fn push_deletions(&self, table: Table) -> Result<()> {
        for (id, server, version) in self.store.deleted(table)? {
            let result = match server {
                None => Ok(()),
                Some(server) => match table {
                    Table::Project => self.split(self.remote.delete_project(server))?,
                    Table::Category => self.split(self.remote.delete_category(server))?,
                    Table::Note => match self.split(self.remote.note(server))? {
                        // Сервер удаляет без проверки версии, поэтому её проверяем мы.
                        Ok(remote) if remote.info.version > version => {
                            self.store.undelete(id)?;
                            self.apply(&remote)?;
                            continue;
                        }
                        Ok(_) => self.split(self.remote.delete_note(server))?,
                        Err(refusal) => Err(refusal),
                    },
                },
            };
            match result {
                Ok(()) | Err(Refusal::NotFound) => self.store.purge(table, id)?,
                Err(Refusal::Rejected(e)) => self.store.set_error(table, id, None, &e)?,
                Err(Refusal::Later | Refusal::Conflict) => continue,
            }
            (self.on_change)();
        }
        Ok(())
    }

    fn pull(&self) -> Result<()> {
        let projects = self.require(self.remote.projects())?;
        let alive: HashSet<ServerId> = projects.iter().map(|p| p.id).collect();
        for project in &projects {
            self.changed(self.store.apply_project(project)?);
        }
        for server in self.store.server_projects()? {
            if !alive.contains(&server) && !self.require(self.remote.project_exists(server))? {
                self.store.project_gone(server)?;
                (self.on_change)();
            }
        }

        let mut categories: HashMap<ServerId, HashSet<ServerId>> = HashMap::new();
        for project in &projects {
            let list = match self.split(self.remote.categories(project.id))? {
                Ok(list) => list,
                Err(Refusal::NotFound) => continue, // удалён только что
                Err(_) => return Err(SyncError::Offline),
            };
            for category in &list {
                self.changed(self.store.apply_category(category)?);
            }
            categories.insert(project.id, list.iter().map(|c| c.id).collect());
        }

        self.pull_notes()?;

        // После заметок: их могли вынести из удалённой категории.
        for (project, alive) in &categories {
            self.changed(self.store.categories_gone(*project, alive)?);
        }
        Ok(())
    }

    fn pull_notes(&self) -> Result<()> {
        let notes = self.require(self.remote.notes())?;
        let local: HashMap<ServerId, (u32, bool)> = self
            .store
            .versions()?
            .into_iter()
            .map(|(id, version, deleted)| (id, (version, deleted)))
            .collect();
        for info in &notes {
            let fresh = match local.get(&info.id) {
                None => true,
                Some((_, true)) => false, // решит отправка удалений
                Some((version, false)) => info.version > *version,
            };
            if fresh {
                match self.split(self.remote.note(info.id))? {
                    Ok(note) => self.apply(&note)?,
                    Err(Refusal::NotFound) => {}
                    Err(_) => return Err(SyncError::Offline),
                }
            }
        }
        let alive: HashSet<ServerId> = notes.iter().map(|n| n.id).collect();
        for server in local.keys().filter(|id| !alive.contains(id)) {
            match self.split(self.remote.note(*server))? {
                Err(Refusal::NotFound) => {
                    self.store.note_gone(*server)?;
                    (self.on_change)();
                }
                Ok(_) => {}
                Err(_) => return Err(SyncError::Offline),
            }
        }
        for server in self.store.notes_without_images()? {
            if let Ok(note) = self.split(self.remote.note(server))? {
                self.load_images(&note)?;
            }
        }
        Ok(())
    }

    fn apply(&self, note: &RNote) -> Result<()> {
        if self.store.apply_note(note, self.suffix)? {
            (self.on_change)();
            self.load_images(note)?;
        }
        Ok(())
    }

    fn load_images(&self, note: &RNote) -> Result<()> {
        for image in &note.attachments {
            if !self.store.needs_image(image.id)? {
                continue;
            }
            match self.split(self.remote.download(&image.url))? {
                Ok(bytes) => self.store.image_loaded(image.id, Some(&bytes))?,
                Err(Refusal::NotFound) => self.store.image_loaded(image.id, None)?,
                Err(_) => continue,
            }
            (self.on_change)();
        }
        Ok(())
    }

    fn changed(&self, changed: bool) {
        if changed {
            (self.on_change)();
        }
    }
}
