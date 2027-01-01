//! Корзина: удалённые заметки и файлы. Лежит на сервере, поэтому нужна сеть.

use crate::dialogs::{ask_project, choose_note, choose_note_place, confirm};
use crate::online::{Rows, icon_button, message, request, row, text_button, toast};
use crate::size::format_size;
use crate::{dates, tr};
use adw::prelude::*;
use private_notes_core::http::{HttpRemote, TrashedFile, TrashedNote};
use private_notes_core::remote::{RAttachment, Remote, RemoteError, ServerId};
use private_notes_core::store::{Category, Project, Store};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

pub enum Restored {
    Note(ServerId),
    File(RAttachment),
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Notes,
    Files,
}

#[derive(Clone)]
struct Item {
    kind: Kind,
    id: ServerId,
    title: String,
    details: String,
    icon: &'static str,
    place_exists: bool,
}

/// Место и, если его больше нет, отметка об этом.
fn place(name: &str, exists: bool) -> String {
    let name = if name.is_empty() { tr!("Untitled", "Без названия") } else { name };
    if exists { name.into() } else { format!("{name} {}", tr!("(deleted)", "(удалено)")) }
}

impl From<TrashedNote> for Item {
    fn from(note: TrashedNote) -> Self {
        let untitled = tr!("Untitled", "Без названия").to_owned();
        Item {
            kind: Kind::Notes,
            id: note.id,
            title: if note.title.is_empty() { untitled } else { note.title },
            details: format!(
                "{} · {}",
                place(&note.place, note.place_exists),
                dates::full(&note.deleted_at)
            ),
            icon: "text-x-generic-symbolic",
            place_exists: note.place_exists,
        }
    }
}

impl From<TrashedFile> for Item {
    fn from(file: TrashedFile) -> Self {
        Item {
            kind: Kind::Files,
            id: file.id,
            title: file.filename,
            details: format!(
                "{} · {} · {}",
                place(&file.place, file.place_exists),
                format_size(file.size),
                dates::full(&file.deleted_at)
            ),
            icon: if file.is_image {
                "image-x-generic-symbolic"
            } else {
                "mail-attachment-symbolic"
            },
            place_exists: file.place_exists,
        }
    }
}

struct Section {
    list: Rows,
    empty: gtk::Button,
}

pub struct Trash {
    pub dialog: adw::PreferencesDialog,
    remote: HttpRemote,
    store: Rc<Store>,
    notes: Section,
    files: Section,
    /// Восстановление уже идёт: повторное нажатие не нужно.
    busy: Cell<bool>,
    restored: Box<dyn Fn(Restored)>,
    this: Weak<Trash>,
}

/// `store` — для выбора заметки. `restored` вызывается, когда корзина уже закрыта.
pub fn show(
    parent: &impl IsA<gtk::Widget>,
    remote: HttpRemote,
    store: Rc<Store>,
    restored: impl Fn(Restored) + 'static,
) -> Rc<Trash> {
    let dialog = adw::PreferencesDialog::builder()
        .title(tr!("Trash", "Корзина"))
        .content_width(640)
        .content_height(parent.as_ref().height() * 9 / 10)
        .build();
    let trash = Rc::new_cyclic(|this: &Weak<Trash>| {
        let section = |kind| {
            let this = this.clone();
            let empty = text_button(tr!("Empty…", "Очистить…"), "flat", move || {
                if let Some(trash) = this.upgrade() {
                    trash.ask_empty(kind);
                }
            });
            empty.add_css_class("error");
            empty.set_visible(false);
            let section = Section { list: Rows::new(""), empty };
            section.list.group.set_header_suffix(Some(&section.empty));
            section
        };
        Trash {
            dialog: dialog.clone(),
            remote,
            store,
            notes: section(Kind::Notes),
            files: section(Kind::Files),
            busy: Cell::default(),
            restored: Box::new(restored),
            this: this.clone(),
        }
    });
    for (kind, title, icon) in [
        (Kind::Notes, tr!("Notes", "Заметки"), "text-x-generic-symbolic"),
        (Kind::Files, tr!("Files", "Файлы"), "mail-attachment-symbolic"),
    ] {
        let page = adw::PreferencesPage::builder().title(title).icon_name(icon).build();
        page.add(&trash.section(kind).list.group);
        dialog.add(&page);
    }
    trash.reload();
    let owner = RefCell::new(Some(trash.clone()));
    dialog.connect_closed(move |_| {
        owner.take();
    });
    dialog.present(Some(parent));
    trash
}

impl Trash {
    fn section(&self, kind: Kind) -> &Section {
        match kind {
            Kind::Notes => &self.notes,
            Kind::Files => &self.files,
        }
    }

    fn with(&self, run: impl Fn(&Trash) + 'static) -> impl Fn() + 'static {
        let this = self.this.clone();
        move || {
            if let Some(trash) = this.upgrade() {
                run(&trash);
            }
        }
    }

    pub fn reload(&self) {
        self.load(Kind::Notes);
        self.load(Kind::Files);
    }

    fn load(&self, kind: Kind) {
        let this = self.this.clone();
        let call = move |r: &HttpRemote| {
            Ok(match kind {
                Kind::Notes => r.trashed_notes()?.into_iter().map(Item::from).collect(),
                Kind::Files => r.trashed_files()?.into_iter().map(Item::from).collect(),
            })
        };
        request(&self.remote, call, move |result: Result<Vec<Item>, _>| {
            let Some(trash) = this.upgrade() else { return };
            let section = trash.section(kind);
            section.empty.set_visible(result.as_ref().is_ok_and(|list| !list.is_empty()));
            match result {
                Ok(list) if list.is_empty() => {
                    section.list.show(vec![row(tr!("Nothing here", "Здесь пусто"), "").upcast()]);
                }
                Ok(list) => {
                    section.list.show(list.into_iter().map(|item| trash.row(item)).collect());
                }
                Err(RemoteError::NotFound) => {
                    let old = tr!(
                        "The server has no trash yet. It needs an update",
                        "На сервере ещё нет корзины. Его нужно обновить"
                    );
                    section.list.show(vec![row(old, "").upcast()]);
                }
                Err(e) => section.list.failed(&e, trash.with(move |trash| trash.load(kind))),
            }
        });
    }

    fn row(&self, item: Item) -> gtk::Widget {
        let row = row(&item.title, &item.details);
        row.add_prefix(&gtk::Image::from_icon_name(item.icon));
        row.set_title_lines(1);
        row.set_tooltip_text(Some(&item.title));
        let (restored, erased) = (item.clone(), item);
        let restore = self.with(move |trash| match restored.place_exists {
            true => trash.restore(&restored),
            false => trash.choose(&restored),
        });
        row.add_suffix(&text_button(tr!("Restore", "Восстановить"), "", restore));
        let tip = tr!("Delete Forever", "Удалить навсегда");
        let erase = self.with(move |trash| trash.ask_erase(&erased));
        row.add_suffix(&icon_button("user-trash-symbolic", tip, erase));
        row.upcast()
    }

    /// На прежнее место.
    fn restore(&self, item: &Item) {
        let id = item.id;
        match item.kind {
            Kind::Notes => self.run(
                item,
                move |r| r.restore_note(id, None).map(|note| note.info.id),
                Restored::Note,
            ),
            Kind::Files => self.run(item, move |r| r.restore_file(id, None), Restored::File),
        }
    }

    fn run<T: Send + 'static>(
        &self,
        item: &Item,
        call: impl FnOnce(&HttpRemote) -> Result<T, RemoteError> + Send + 'static,
        done: fn(T) -> Restored,
    ) {
        if self.busy.replace(true) {
            return;
        }
        let (this, item) = (self.this.clone(), item.clone());
        request(&self.remote, call, move |result| {
            let Some(trash) = this.upgrade() else { return };
            trash.busy.set(false);
            match result {
                Ok(value) => {
                    trash.dialog.close();
                    (trash.restored)(done(value));
                }
                // Место удалили, пока список был открыт.
                Err(RemoteError::Rejected { code, .. }) if code == "place_gone" => {
                    trash.choose(&item);
                }
                Err(e) => {
                    toast(&trash.dialog, &message(&e));
                    trash.load(item.kind);
                }
            }
        });
    }

    /// Прежнего места больше нет: спрашивает новое.
    fn choose(&self, item: &Item) {
        let id = item.id;
        let (this, item) = (self.this.clone(), item.clone());
        if item.kind == Kind::Notes {
            return request(&self.remote, places, move |result| {
                let Some(trash) = this.upgrade() else { return };
                match result {
                    Ok(places) => trash.choose_place(item, places),
                    Err(e) => toast(&trash.dialog, &message(&e)),
                }
            });
        }
        choose_note(
            &self.dialog,
            &self.store,
            tr!("Which Note to Restore the File To?", "В какую заметку восстановить файл?"),
            tr!("Restore", "Восстановить"),
            None,
            None,
            move |note| {
                if let Some(trash) = this.upgrade() {
                    trash.run(&item, move |r| r.restore_file(id, Some(note)), Restored::File);
                }
            },
        );
    }

    fn choose_place(&self, item: Item, places: Vec<(Project, Vec<Category>)>) {
        let (this, id) = (self.this.clone(), item.id);
        let Some((first, _)) = places.first() else {
            // Удалили все проекты: сначала нужен новый.
            let title = tr!("New Project", "Новый проект");
            return ask_project(&self.dialog, title, None, move |name, color| {
                let Some(trash) = this.upgrade() else { return };
                let project = new_project(name, color);
                let create = move |r: &HttpRemote| {
                    let project = r.create_project(&project)?.id;
                    r.restore_note(id, Some((project, None))).map(|note| note.info.id)
                };
                trash.run(&item, create, Restored::Note);
            });
        };
        let current = (first.id, None);
        choose_note_place(
            &self.dialog,
            (
                tr!("Where to Restore the Note?", "Куда восстановить заметку?"),
                tr!("Restore", "Восстановить"),
            ),
            places,
            current,
            move |project, category| {
                let Some(trash) = this.upgrade() else { return };
                let place = Some((project, category));
                let restore =
                    move |r: &HttpRemote| r.restore_note(id, place).map(|note| note.info.id);
                trash.run(&item, restore, Restored::Note);
            },
        );
    }

    fn ask_erase(&self, item: &Item) {
        let (kind, id) = (item.kind, item.id);
        confirm(
            &self.dialog,
            &tr!("Delete “{}” Forever?", "Удалить «{}» навсегда?").replace("{}", &item.title),
            tr!("This cannot be undone", "Отменить это нельзя"),
            tr!("Delete Forever", "Удалить навсегда"),
            self.with(move |trash| trash.erase(kind, Some(id))),
        );
    }

    fn ask_empty(&self, kind: Kind) {
        confirm(
            &self.dialog,
            tr!("Empty the Trash?", "Очистить корзину?"),
            match kind {
                Kind::Notes => tr!(
                    "All notes in the trash will be deleted with their files. This cannot be undone",
                    "Все заметки в корзине удалятся вместе с файлами. Отменить это нельзя"
                ),
                Kind::Files => tr!(
                    "All files in the trash will be deleted. This cannot be undone",
                    "Все файлы в корзине удалятся. Отменить это нельзя"
                ),
            },
            tr!("Empty", "Очистить"),
            self.with(move |trash| trash.erase(kind, None)),
        );
    }

    fn erase(&self, kind: Kind, id: Option<ServerId>) {
        let this = self.this.clone();
        let call = move |r: &HttpRemote| match kind {
            Kind::Notes => r.erase_note(id),
            Kind::Files => r.erase_file(id),
        };
        request(&self.remote, call, move |result| {
            let Some(trash) = this.upgrade() else { return };
            if let Err(e) = result {
                toast(&trash.dialog, &message(&e));
            }
            trash.load(kind);
        });
    }
}

fn new_project(name: &str, color: &str) -> Project {
    Project {
        id: ServerId::nil(),
        name: name.into(),
        color: color.into(),
        icon: String::new(),
        description: String::new(),
        sort: None,
    }
}

/// Проекты и категории, которые есть на сервере, с их серверными id.
fn places(remote: &HttpRemote) -> Result<Vec<(Project, Vec<Category>)>, RemoteError> {
    let projects = remote.projects()?.into_iter();
    projects
        .map(|p| {
            let categories = remote.categories(p.id)?.into_iter().map(|c| Category {
                id: c.id,
                project: c.project,
                parent: c.parent,
                name: c.name,
                color: c.color,
                icon: c.icon,
                sort: c.sort,
            });
            let categories = categories.collect();
            Ok((Project { id: p.id, ..new_project(&p.name, &p.color) }, categories))
        })
        .collect()
}
