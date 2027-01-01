//! Один цикл синхронизации: отправить своё, принять чужое, отправить то, что
//! появилось или стало возможным за это время.

use crate::remote::{RNote, RNoteInfo, Remote, RemoteError, ServerId};
use crate::store::{self, Id, Store, Table};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU8, Ordering};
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

/// Состояния `stop`: работать; не начинать новых запросов; ещё и не применять ответ.
pub(crate) const RUN: u8 = 0;
pub(crate) const FINISH: u8 = 1;
pub(crate) const ABANDON: u8 = 2;

type Result<T> = std::result::Result<T, SyncError>;

/// Отказ по одному объекту: остальные синхронизируются дальше.
enum Refusal {
    NotFound,
    Conflict,
    /// Сюда категорию не положить: на сервере дерево другое.
    BadPlace(String),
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
    stop: &'a AtomicU8,
}

/// `conflict_suffix` добавляется к заголовку копии при конфликте. `on_change`
/// вызывается после каждого изменения, которое видно в интерфейсе.
pub fn sync_once(
    store: &Store,
    remote: &dyn Remote,
    conflict_suffix: &str,
    on_change: &dyn Fn(),
) -> Result<()> {
    sync_until(store, remote, conflict_suffix, on_change, &AtomicU8::new(RUN))
}

/// То же, но цикл можно прервать из другого потока.
pub(crate) fn sync_until(
    store: &Store,
    remote: &dyn Remote,
    conflict_suffix: &str,
    on_change: &dyn Fn(),
    stop: &AtomicU8,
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
        request: impl FnOnce(&dyn Remote) -> std::result::Result<T, RemoteError>,
    ) -> Result<std::result::Result<T, Refusal>> {
        if self.stop.load(Ordering::Relaxed) != RUN {
            return Err(SyncError::Offline);
        }
        let result = request(self.remote);
        // Ответ на последний запрос ещё нужен: без него созданное создалось бы снова.
        if self.stop.load(Ordering::Relaxed) == ABANDON {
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
            Err(RemoteError::Rejected { code, detail })
                if ["category_cycle", "category_too_deep", "category_wrong_project"]
                    .contains(&code.as_str()) =>
            {
                Refusal::BadPlace(detail)
            }
            Err(RemoteError::Rejected { detail, .. }) => Refusal::Rejected(detail),
        }))
    }

    /// Для чтения: любой отказ прерывает цикл, чтобы не принять неполные данные.
    fn require<T>(
        &self,
        request: impl FnOnce(&dyn Remote) -> std::result::Result<T, RemoteError>,
    ) -> Result<T> {
        self.split(request)?.map_err(|_| SyncError::Offline)
    }

    fn push(&self) -> Result<()> {
        self.push_projects()?;
        self.push_categories()?;
        for id in self.store.notes_to_send()? {
            self.push_note(id)?;
        }
        // В корзину должно попасть то, что было в заметке перед удалением.
        for id in self.store.deleted_edits()? {
            self.push_note(id)?;
        }
        // Удаления последними: заметку могли вынести из удаляемой категории.
        // Возвращённая категория открывает удаления внутри себя.
        loop {
            let mut revived = false;
            for table in [Table::Note, Table::Category, Table::Project] {
                revived |= self.push_deletions(table)?;
            }
            if !revived {
                return Ok(());
            }
        }
    }

    /// Есть ли на сервере внутри удаляемого заметки, которых здесь не видели или
    /// видели старее. Сервер удаляет вместе с содержимым, а вернуть можно только заметки.
    fn has_foreign_changes(&self, table: Table, id: Id, server: ServerId) -> Result<bool> {
        let inside: Box<dyn Fn(&RNoteInfo) -> bool> = match table {
            Table::Project => Box::new(move |n| n.project == server),
            _ => {
                let Some(project) = self.store.category_project(id)? else { return Ok(false) };
                let Ok(all) = self.split(|r| r.categories(project))? else { return Ok(false) };
                let mut tree = HashSet::from([server]);
                // Родитель идёт в списке не обязательно раньше.
                while let Some(c) = all
                    .iter()
                    .find(|c| !tree.contains(&c.id) && c.parent.is_some_and(|p| tree.contains(&p)))
                {
                    tree.insert(c.id);
                }
                Box::new(move |n| n.category.is_some_and(|c| tree.contains(&c)))
            }
        };
        for note in self.require(|r| r.notes())?.iter().filter(|n| inside(n)) {
            if self.store.is_foreign(note.id, note.version)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn push_projects(&self) -> Result<()> {
        for item in self.store.projects_to_send()? {
            let id = item.project.id;
            let result = match item.server_id {
                None => self.split(|r| r.create_project(&item.project))?.map(|p| p.id),
                Some(server) => {
                    self.split(|r| r.update_project(server, &item.project))?.map(|()| server)
                }
            };
            self.finish(Table::Project, id, item.rev, result)?;
        }
        Ok(())
    }

    fn push_categories(&self) -> Result<()> {
        // Каждая созданная категория открывает дорогу вложенным.
        let mut seen = HashSet::new();
        // Перестановка могла стать возможной после отправки остальных.
        let (mut refused, mut progress) = (Vec::new(), false);
        loop {
            let Some(item) = self.store.category_to_send(&seen)? else {
                if refused.is_empty() {
                    break;
                }
                for id in refused.drain(..) {
                    if progress {
                        seen.remove(&id);
                    } else {
                        // Место занял кто-то другой: остаётся порядок сервера.
                        self.store.clear_dirty(Table::Category, id)?;
                    }
                }
                progress = false;
                continue;
            };
            let c = &item.category;
            seen.insert(c.id);
            let result = match item.server_id {
                None => self
                    .split(|r| r.create_category(item.project, item.parent, c))?
                    .map(|created| created.id),
                Some(server) => self
                    .split(|r| r.update_category(server, item.project, item.parent, c))?
                    .map(|()| server),
            };
            if matches!(result, Err(Refusal::BadPlace(_))) && item.server_id.is_some() {
                refused.push(c.id);
                continue;
            }
            progress |= result.is_ok();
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
            Err(Refusal::Rejected(e) | Refusal::BadPlace(e)) => {
                self.store.set_error(table, id, Some(rev), &e)?
            }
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
                None => self.split(|r| r.create_note(&note.fields))?,
                Some(server) => match self.push_images(id, server)? {
                    Ok(true) => continue, // в тексте новые адреса
                    Ok(false) => {
                        self.split(|r| r.update_note(server, note.version, &note.patch))?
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
                // Дальше решит отправка удалений.
                Err(_) if note.deleted => return Ok(()),
                Err(Refusal::Conflict) => {
                    let Some(server) = note.server_id else {
                        return Ok(());
                    };
                    match self.split(|r| r.note(server))? {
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
                Err(Refusal::Rejected(e) | Refusal::BadPlace(e)) => {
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
            match self.split(|r| r.upload(server, &image.filename, &image.bytes))? {
                Ok(sent) => self.store.image_sent(image.id, sent.id)?,
                Err(refusal) => return Ok(Err(refusal)),
            }
        }
        Ok(Ok(!images.is_empty()))
    }

    /// `true`, если что-то пришлось вернуть вместо удаления.
    fn push_deletions(&self, table: Table) -> Result<bool> {
        let mut revived = false;
        for (id, server, version) in self.store.deleted(table)? {
            if let (Some(server), Table::Project | Table::Category) = (server, table)
                && self.has_foreign_changes(table, id, server)?
            {
                self.store.revive(table, id)?;
                (self.on_change)();
                revived = true;
                continue;
            }
            let result = match server {
                None => Ok(()),
                Some(server) => match table {
                    Table::Project => self.split(|r| r.delete_project(server))?,
                    Table::Category => self.split(|r| r.delete_category(server))?,
                    Table::Note => match self.split(|r| r.note(server))? {
                        // Сервер удаляет без проверки версии, поэтому её проверяем мы.
                        Ok(remote) if remote.info.version > version => {
                            self.store.undelete(id)?;
                            self.apply(&remote)?;
                            continue;
                        }
                        Ok(_) => self.split(|r| r.delete_note(server))?,
                        Err(refusal) => Err(refusal),
                    },
                },
            };
            match result {
                Ok(()) | Err(Refusal::NotFound) => self.store.purge(table, id)?,
                Err(Refusal::Rejected(e) | Refusal::BadPlace(e)) => {
                    self.store.set_error(table, id, None, &e)?
                }
                Err(Refusal::Later | Refusal::Conflict) => continue,
            }
            (self.on_change)();
        }
        Ok(revived)
    }

    fn pull(&self) -> Result<()> {
        let projects = self.require(|r| r.projects())?;
        let alive: HashSet<ServerId> = projects.iter().map(|p| p.id).collect();
        for project in &projects {
            self.changed(self.store.apply_project(project)?);
        }

        // Общий список: унесённая в другой проект категория не исчезла.
        let (mut listed, mut categories) = (Vec::new(), HashSet::new());
        for project in &projects {
            let list = match self.split(|r| r.categories(project.id))? {
                Ok(list) => list,
                Err(Refusal::NotFound) => continue, // удалён только что
                Err(_) => return Err(SyncError::Offline),
            };
            for category in &list {
                self.changed(self.store.apply_category(category)?);
            }
            listed.push(project.id);
            categories.extend(list.iter().map(|c| c.id));
        }

        self.pull_notes()?;

        // После заметок: их могли вынести из удалённых проекта или категории.
        for server in self.store.server_projects()? {
            if !alive.contains(&server) && !self.require(|r| r.project_exists(server))? {
                self.store.project_gone(server)?;
                (self.on_change)();
            }
        }
        for project in listed {
            self.changed(self.store.categories_gone(project, &categories)?);
        }
        Ok(())
    }

    fn pull_notes(&self) -> Result<()> {
        let notes = self.require(|r| r.notes())?;
        let local = self.store.known_notes()?;
        for info in &notes {
            let fresh = match local.get(&info.id) {
                None => true,
                Some(known) if known.deleted => false, // решит отправка удалений
                Some(known) => {
                    let same_date =
                        info.created_at.is_empty() || info.created_at == known.created_at;
                    if info.version == known.version && (info.pinned != known.pinned || !same_date)
                    {
                        self.changed(self.store.apply_details(info)?);
                    }
                    info.version > known.version
                }
            };
            if fresh {
                match self.split(|r| r.note(info.id))? {
                    Ok(note) => self.apply(&note)?,
                    Err(Refusal::NotFound) => {}
                    Err(_) => return Err(SyncError::Offline),
                }
            }
        }
        let alive: HashSet<ServerId> = notes.iter().map(|n| n.id).collect();
        for server in local.keys().filter(|id| !alive.contains(id)) {
            match self.split(|r| r.note(*server))? {
                Err(Refusal::NotFound) => {
                    self.store.note_gone(*server)?;
                    (self.on_change)();
                }
                Ok(_) => {}
                Err(_) => return Err(SyncError::Offline),
            }
        }
        for server in self.store.notes_without_images()? {
            if let Ok(note) = self.split(|r| r.note(server))? {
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
            match self.split(|r| r.download(&image.url))? {
                Ok(bytes) if is_page(&bytes) => continue,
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

/// Страница входа в Wi-Fi вместо файла: нужно попробовать позже.
fn is_page(bytes: &[u8]) -> bool {
    let start = bytes.trim_ascii_start();
    [&b"<!doctype html"[..], b"<html"]
        .iter()
        .any(|tag| start.get(..tag.len()).is_some_and(|s| s.eq_ignore_ascii_case(tag)))
}
