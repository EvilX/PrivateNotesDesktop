//! Сервер в памяти с теми же правилами, что у настоящего.
#![allow(dead_code)]

use private_notes_core::remote::*;
use private_notes_core::store::{Category, Project};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

type Hook = Box<dyn FnOnce(&FakeRemote) -> Result<(), RemoteError> + Send>;

#[derive(Default)]
struct State {
    projects: Vec<RProject>,
    categories: Vec<RCategory>,
    notes: Vec<RNote>,
    /// Корзина.
    trash: Vec<RNote>,
    files: HashMap<String, Vec<u8>>,
    hooks: Vec<(&'static str, Hook)>,
    calls: Vec<&'static str>,
    clock: u32,
}

#[derive(Clone, Default)]
pub struct FakeRemote(Arc<Mutex<State>>);

impl State {
    fn now(&mut self) -> String {
        self.clock += 1;
        format!("2027-01-01T00:{:02}:{:02}.000000Z", self.clock / 60, self.clock % 60)
    }

    fn discard(&mut self, gone: impl Fn(&RNote) -> bool) {
        self.trash.extend(self.notes.iter().filter(|n| gone(n)).cloned());
        self.notes.retain(|n| !gone(n));
    }

    fn subtree(&self, id: ServerId) -> Vec<ServerId> {
        let mut ids = vec![id];
        let mut i = 0;
        while i < ids.len() {
            let parent = Some(ids[i]);
            ids.extend(self.categories.iter().filter(|c| c.parent == parent).map(|c| c.id));
            i += 1;
        }
        ids
    }

    /// Содержимое уходит вместе с категорией, версии заметок прежние.
    fn carry(&mut self, id: ServerId, project: ServerId) {
        let ids = self.subtree(id);
        for c in self.categories.iter_mut().filter(|c| ids.contains(&c.id)) {
            c.project = project;
        }
        for n in &mut self.notes {
            if n.info.category.is_some_and(|c| ids.contains(&c)) {
                n.info.project = project;
            }
        }
    }

    fn check(&self, f: &NoteFields) -> Result<(), RemoteError> {
        let rejected =
            |code: &str| Err(RemoteError::Rejected { code: code.into(), detail: code.into() });
        if f.text.chars().count() > 1_000_000 {
            return rejected("validation_error");
        }
        if !self.projects.iter().any(|p| p.id == f.project) {
            return rejected("validation_error");
        }
        if let Some(id) = f.category
            && !self.categories.iter().any(|c| c.id == id && c.project == f.project)
        {
            return rejected("category_wrong_project");
        }
        Ok(())
    }
}

impl FakeRemote {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn fail_next(&self, method: &'static str, error: RemoteError) {
        self.hook(method, Box::new(move |_| Err(error)));
    }

    /// Выполнить `f` посреди следующего запроса, до ответа.
    pub fn on_next(&self, method: &'static str, f: impl FnOnce(&FakeRemote) + Send + 'static) {
        self.hook(
            method,
            Box::new(move |remote| {
                f(remote);
                Ok(())
            }),
        );
    }

    fn hook(&self, method: &'static str, hook: Hook) {
        self.0.lock().unwrap().hooks.push((method, hook));
    }

    pub fn calls(&self) -> Vec<&'static str> {
        self.0.lock().unwrap().calls.clone()
    }

    pub fn clear_calls(&self) {
        self.0.lock().unwrap().calls.clear();
    }

    fn call(&self, method: &'static str) -> Result<(), RemoteError> {
        let hook = {
            let mut state = self.0.lock().unwrap();
            state.calls.push(method);
            let at = state.hooks.iter().position(|(name, _)| *name == method);
            at.map(|at| state.hooks.remove(at).1)
        };
        hook.map_or(Ok(()), |hook| hook(self))
    }

    pub fn add_project(&self, name: &str) -> ServerId {
        let id = ServerId::new_v4();
        let mut state = self.0.lock().unwrap();
        let sort = state.projects.iter().filter_map(|p| p.sort).max().unwrap_or(0) + 10;
        state.projects.push(RProject {
            sort: Some(sort),
            id,
            name: name.into(),
            color: "#607D8B".into(),
            icon: String::new(),
            description: String::new(),
        });
        id
    }

    pub fn add_category(
        &self,
        project: ServerId,
        parent: Option<ServerId>,
        name: &str,
    ) -> ServerId {
        let id = ServerId::new_v4();
        let mut state = self.0.lock().unwrap();
        let siblings =
            state.categories.iter().filter(|c| c.project == project && c.parent == parent);
        let sort = siblings.filter_map(|c| c.sort).max().unwrap_or(0) + 10;
        state.categories.push(RCategory {
            sort: Some(sort),
            id,
            project,
            parent,
            name: name.into(),
            color: "#607D8B".into(),
            icon: String::new(),
        });
        id
    }

    pub fn add_note(
        &self,
        project: ServerId,
        category: Option<ServerId>,
        title: &str,
        text: &str,
    ) -> ServerId {
        let mut state = self.0.lock().unwrap();
        let id = ServerId::new_v4();
        let updated_at = state.now();
        state.notes.push(RNote {
            info: RNoteInfo {
                id,
                project,
                category,
                title: title.into(),
                sort: 0,
                pinned: false,
                version: 1,
                created_at: updated_at.clone(),
                updated_at,
            },
            text: text.into(),
            attachments: Vec::new(),
        });
        id
    }

    /// Правка с другого устройства.
    pub fn edit_note(&self, id: ServerId, title: &str, text: &str) {
        let mut state = self.0.lock().unwrap();
        let now = state.now();
        let note = state.notes.iter_mut().find(|n| n.info.id == id).unwrap();
        note.info.title = title.into();
        note.text = text.into();
        note.info.version += 1;
        note.info.updated_at = now;
    }

    /// Перенос с другого устройства.
    pub fn move_note(&self, id: ServerId, project: ServerId, category: Option<ServerId>) {
        let mut state = self.0.lock().unwrap();
        let note = state.notes.iter_mut().find(|n| n.info.id == id).unwrap();
        (note.info.project, note.info.category) = (project, category);
        note.info.version += 1;
    }

    /// Закрепление, которое не увеличило версию: так выглядит база до обновления.
    pub fn pin_note(&self, id: ServerId, pinned: bool) {
        let mut state = self.0.lock().unwrap();
        state.notes.iter_mut().find(|n| n.info.id == id).unwrap().info.pinned = pinned;
    }

    /// Перестановка с другого устройства.
    /// Категорию унесли в другой проект, на верхний уровень.
    pub fn carry_category(&self, id: ServerId, project: ServerId) {
        let mut state = self.0.lock().unwrap();
        state.categories.iter_mut().find(|c| c.id == id).unwrap().parent = None;
        state.carry(id, project);
    }

    pub fn place_category(&self, id: ServerId, parent: Option<ServerId>, sort: i64) {
        let mut state = self.0.lock().unwrap();
        let category = state.categories.iter_mut().find(|c| c.id == id).unwrap();
        (category.parent, category.sort) = (parent, Some(sort));
    }

    pub fn trash(&self) -> Vec<RNote> {
        self.0.lock().unwrap().trash.clone()
    }

    /// Восстановление с другого устройства.
    pub fn take_from_trash(&self, id: ServerId) {
        let mut state = self.0.lock().unwrap();
        let at = state.trash.iter().position(|n| n.info.id == id).unwrap();
        let note = state.trash.remove(at);
        state.notes.push(note);
    }

    pub fn remove_note(&self, id: ServerId) {
        self.0.lock().unwrap().discard(|n| n.info.id == id);
    }

    pub fn restore(&self, note: RNote) {
        self.0.lock().unwrap().notes.push(note);
    }

    pub fn remove_project(&self, id: ServerId) {
        let mut state = self.0.lock().unwrap();
        state.projects.retain(|p| p.id != id);
        state.categories.retain(|c| c.project != id);
        state.discard(|n| n.info.project == id);
    }

    pub fn all_notes(&self) -> Vec<RNote> {
        self.0.lock().unwrap().notes.clone()
    }

    pub fn all_projects(&self) -> Vec<RProject> {
        self.0.lock().unwrap().projects.clone()
    }

    pub fn all_categories(&self) -> Vec<RCategory> {
        self.0.lock().unwrap().categories.clone()
    }

    pub fn set_file(&self, url: &str, bytes: &[u8]) {
        self.0.lock().unwrap().files.insert(url.into(), bytes.into());
    }

    pub fn file(&self, url: &str) -> Option<Vec<u8>> {
        self.0.lock().unwrap().files.get(url).cloned()
    }
}

impl Remote for FakeRemote {
    fn projects(&self) -> Result<Vec<RProject>, RemoteError> {
        self.call("projects")?;
        Ok(self.all_projects())
    }

    fn create_project(&self, p: &Project) -> Result<RProject, RemoteError> {
        self.call("create_project")?;
        let id = self.add_project(&p.name);
        self.0.lock().unwrap().projects.last_mut().unwrap().color = p.color.clone();
        Ok(self.all_projects().into_iter().find(|p| p.id == id).unwrap())
    }

    fn update_project(&self, id: ServerId, p: &Project) -> Result<(), RemoteError> {
        self.call("update_project")?;
        let mut state = self.0.lock().unwrap();
        let project =
            state.projects.iter_mut().find(|x| x.id == id).ok_or(RemoteError::NotFound)?;
        project.name = p.name.clone();
        project.color = p.color.clone();
        project.sort = p.sort.or(project.sort);
        Ok(())
    }

    fn delete_project(&self, id: ServerId) -> Result<(), RemoteError> {
        self.call("delete_project")?;
        if !self.all_projects().iter().any(|p| p.id == id) {
            return Err(RemoteError::NotFound);
        }
        self.remove_project(id);
        Ok(())
    }

    fn project_exists(&self, id: ServerId) -> Result<bool, RemoteError> {
        self.call("project_exists")?;
        Ok(self.all_projects().iter().any(|p| p.id == id))
    }

    fn categories(&self, project: ServerId) -> Result<Vec<RCategory>, RemoteError> {
        self.call("categories")?;
        let state = self.0.lock().unwrap();
        if !state.projects.iter().any(|p| p.id == project) {
            return Err(RemoteError::NotFound);
        }
        // Как настоящий сервер: родители раньше вложенных, соседи по порядку.
        fn add(all: &[RCategory], parent: Option<ServerId>, out: &mut Vec<RCategory>) {
            let mut level: Vec<_> = all.iter().filter(|c| c.parent == parent).collect();
            level.sort_by_key(|c| (c.sort, c.name.clone()));
            for category in level {
                out.push(category.clone());
                add(all, Some(category.id), out);
            }
        }
        let all: Vec<_> =
            state.categories.iter().filter(|c| c.project == project).cloned().collect();
        let mut out = Vec::new();
        add(&all, None, &mut out);
        Ok(out)
    }

    fn create_category(
        &self,
        project: ServerId,
        parent: Option<ServerId>,
        c: &Category,
    ) -> Result<RCategory, RemoteError> {
        self.call("create_category")?;
        {
            let state = self.0.lock().unwrap();
            if !state.projects.iter().any(|p| p.id == project) {
                return Err(RemoteError::NotFound);
            }
            let (mut depth, mut current) = (1, parent);
            while let Some(id) = current {
                depth += 1;
                let found = state.categories.iter().find(|c| c.id == id);
                let rejected = RemoteError::Rejected {
                    code: "validation_error".into(),
                    detail: "parent".into(),
                };
                current = found.ok_or(rejected)?.parent;
            }
            if depth > 3 {
                return Err(RemoteError::Rejected {
                    code: "category_too_deep".into(),
                    detail: String::new(),
                });
            }
        }
        let id = self.add_category(project, parent, &c.name);
        Ok(self.all_categories().into_iter().find(|c| c.id == id).unwrap())
    }

    fn update_category(
        &self,
        id: ServerId,
        project: ServerId,
        parent: Option<ServerId>,
        c: &Category,
    ) -> Result<(), RemoteError> {
        self.call("update_category")?;
        let mut state = self.0.lock().unwrap();
        let foreign = |p| !state.categories.iter().any(|c| c.id == p && c.project == project);
        if !state.subtree(id).contains(&parent.unwrap_or_default()) && parent.is_some_and(foreign) {
            return Err(RemoteError::Rejected {
                code: "category_wrong_project".into(),
                detail: String::new(),
            });
        }
        if parent.is_some_and(|p| state.subtree(id).contains(&p)) {
            return Err(RemoteError::Rejected {
                code: "category_cycle".into(),
                detail: String::new(),
            });
        }
        let category =
            state.categories.iter_mut().find(|x| x.id == id).ok_or(RemoteError::NotFound)?;
        category.name = c.name.clone();
        category.parent = parent;
        category.sort = c.sort.or(category.sort);
        state.carry(id, project);
        Ok(())
    }

    fn delete_category(&self, id: ServerId) -> Result<(), RemoteError> {
        self.call("delete_category")?;
        let mut state = self.0.lock().unwrap();
        if !state.categories.iter().any(|c| c.id == id) {
            return Err(RemoteError::NotFound);
        }
        let ids = state.subtree(id);
        state.categories.retain(|c| !ids.contains(&c.id));
        state.discard(|n| n.info.category.is_some_and(|c| ids.contains(&c)));
        Ok(())
    }

    fn notes(&self) -> Result<Vec<RNoteInfo>, RemoteError> {
        self.call("notes")?;
        Ok(self.all_notes().into_iter().map(|n| n.info).collect())
    }

    fn note(&self, id: ServerId) -> Result<RNote, RemoteError> {
        self.call("note")?;
        self.all_notes().into_iter().find(|n| n.info.id == id).ok_or(RemoteError::NotFound)
    }

    fn create_note(&self, f: &NoteFields) -> Result<RNote, RemoteError> {
        self.call("create_note")?;
        self.0.lock().unwrap().check(f)?;
        let id = self.add_note(f.project, f.category, f.title.trim(), &f.text);
        self.pin_note(id, f.pinned);
        Ok(self.all_notes().into_iter().find(|n| n.info.id == id).unwrap())
    }

    fn update_note(
        &self,
        id: ServerId,
        version: u32,
        changes: &NotePatch,
    ) -> Result<RNote, RemoteError> {
        self.call("update_note")?;
        let mut state = self.0.lock().unwrap();
        let old = state.notes.iter().find(|n| n.info.id == id).ok_or(RemoteError::NotFound)?;
        let fields = NoteFields {
            project: changes.project.unwrap_or(old.info.project),
            // При переносе в другой проект прежняя категория не действует.
            category: changes.category.unwrap_or(match changes.project {
                Some(project) if project != old.info.project => None,
                _ => old.info.category,
            }),
            title: changes.title.as_deref().unwrap_or(&old.info.title).trim().into(),
            text: changes.text.as_ref().unwrap_or(&old.text).clone(),
            pinned: changes.pinned.unwrap_or(old.info.pinned),
        };
        state.check(&fields)?;
        let now = state.now();
        let note = state.notes.iter_mut().find(|n| n.info.id == id).unwrap();
        if note.info.version != version {
            return Err(RemoteError::VersionConflict);
        }
        note.info.version += 1;
        // Закрепление не правка, дата остаётся.
        if *changes != (NotePatch { pinned: changes.pinned, ..NotePatch::default() }) {
            note.info.updated_at = now;
        }
        (note.info.project, note.info.category) = (fields.project, fields.category);
        note.info.title = fields.title;
        note.info.pinned = fields.pinned;
        note.text = fields.text;
        Ok(note.clone())
    }

    fn delete_note(&self, id: ServerId) -> Result<(), RemoteError> {
        self.call("delete_note")?;
        if !self.all_notes().iter().any(|n| n.info.id == id) {
            return Err(RemoteError::NotFound);
        }
        self.remove_note(id);
        Ok(())
    }

    fn upload(
        &self,
        note: ServerId,
        filename: &str,
        bytes: &[u8],
    ) -> Result<RAttachment, RemoteError> {
        self.call("upload")?;
        let mut state = self.0.lock().unwrap();
        let id = ServerId::new_v4();
        let attachment = RAttachment {
            id,
            filename: filename.into(),
            content_type: "image/png".into(),
            size: bytes.len() as u64,
            is_image: true,
            url: format!("/files/{id}"),
            note: None,
        };
        state.files.insert(attachment.url.clone(), bytes.to_vec());
        let note =
            state.notes.iter_mut().find(|n| n.info.id == note).ok_or(RemoteError::NotFound)?;
        note.attachments.push(attachment.clone());
        Ok(attachment)
    }

    fn download(&self, url: &str) -> Result<Vec<u8>, RemoteError> {
        self.call("download")?;
        self.file(url).ok_or(RemoteError::NotFound)
    }
}
