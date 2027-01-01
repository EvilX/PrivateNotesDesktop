//! Список заметок.

use crate::categories::column_header;
use crate::dialogs::{MenuItem, on_context_menu, popup_menu};
use crate::tr;
use gtk::prelude::*;
use gtk::{gio, glib};
use private_notes_core::store::{Id, NoteInfo};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

pub enum NoteAction {
    Select(Id),
    New,
    Move(Id),
    Delete(Id),
}

pub struct Notes {
    root: gtk::Box,
    stack: gtk::Stack,
    model: gio::ListStore,
    selection: gtk::SingleSelection,
    items: RefCell<Vec<NoteInfo>>,
    updating: Cell<bool>,
    listener: Box<dyn Fn(NoteAction)>,
    this: Weak<Notes>,
}

/// Что выбрать, когда список изменился: прежнюю заметку, а если её нет — соседа.
pub fn restore_selection(old: &[Id], selected: Option<Id>, new: &[Id]) -> Option<Id> {
    let selected = selected?;
    if new.contains(&selected) {
        return Some(selected);
    }
    let at = old.iter().position(|id| *id == selected)?;
    let after = old[at + 1..].iter();
    let before = old[..at].iter().rev();
    after.chain(before).find(|id| new.contains(id)).copied()
}

fn date_text(iso: &str) -> String {
    let now = glib::DateTime::now_local();
    let Ok(date) = glib::DateTime::from_iso8601(iso, None).and_then(|d| d.to_local()) else {
        return String::new();
    };
    let format = match now {
        Ok(now) if now.ymd() == date.ymd() => "%H:%M",
        Ok(now) if now.year() == date.year() => "%-d %b",
        _ => "%x",
    };
    date.format(format).map(Into::into).unwrap_or_default()
}

impl Notes {
    pub fn new(listener: impl Fn(NoteAction) + 'static) -> Rc<Self> {
        let model = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::builder()
            .model(&model)
            .autoselect(false)
            .can_unselect(true)
            .build();
        let notes = Rc::new_cyclic(|this: &Weak<Notes>| Notes {
            root: gtk::Box::new(gtk::Orientation::Vertical, 0),
            stack: gtk::Stack::new(),
            model,
            selection,
            items: RefCell::default(),
            updating: Cell::new(false),
            listener: Box::new(listener),
            this: this.clone(),
        });
        let this = notes.this.clone();
        notes.root.append(&column_header(
            tr!("Notes", "Заметки"),
            tr!("New Note (Ctrl+N)", "Новая заметка (Ctrl+N)"),
            move || {
                if let Some(notes) = this.upgrade() {
                    (notes.listener)(NoteAction::New);
                }
            },
        ));

        let factory = gtk::SignalListItemFactory::new();
        let this = notes.this.clone();
        factory.connect_setup(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let title =
                gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build();
            let date =
                gtk::Label::builder().xalign(0.0).css_classes(["caption", "dim-label"]).build();
            let error = gtk::Image::builder()
                .icon_name("dialog-warning-symbolic")
                .css_classes(["error"])
                .build();
            let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
            text.set_hexpand(true);
            text.append(&title);
            text.append(&date);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            row.set_margin_top(4);
            row.set_margin_bottom(4);
            row.append(&text);
            row.append(&error);
            item.set_child(Some(&row));
            let (this, item) = (this.clone(), item.downgrade());
            let weak = row.downgrade();
            on_context_menu(&row, move |at| {
                let info = item.upgrade().and_then(|i| i.item());
                let info = info.and_downcast::<glib::BoxedAnyObject>();
                if let (Some(notes), Some(row), Some(info)) = (this.upgrade(), weak.upgrade(), info)
                {
                    let id = info.borrow::<NoteInfo>().id;
                    popup_menu(&row, at, notes.menu(id));
                }
            });
        });
        factory.connect_bind(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let object = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
            let info = object.borrow::<NoteInfo>();
            let row = item.child().unwrap();
            let text = row.first_child().unwrap();
            let title = text.first_child().and_downcast::<gtk::Label>().unwrap();
            let date = text.last_child().and_downcast::<gtk::Label>().unwrap();
            let error = row.last_child().unwrap();
            let empty = info.title.trim().is_empty();
            title.set_label(if empty {
                tr!("Untitled", "Без названия")
            } else {
                &info.title
            });
            date.set_label(&date_text(&info.updated_at));
            error.set_visible(info.error.is_some());
            error.set_tooltip_text(info.error.as_deref());
        });
        let list = gtk::ListView::builder()
            .model(&notes.selection)
            .factory(&factory)
            .css_classes(["navigation-sidebar"])
            .build();
        // С клавиатуры фокус стоит на строке списка, а не на её содержимом.
        let this = notes.this.clone();
        let weak = list.downgrade();
        on_context_menu(&list, move |at| {
            if let (None, Some(notes), Some(list)) = (at, this.upgrade(), weak.upgrade())
                && let Some(id) = notes.selected()
            {
                let bounds = list.focus_child().and_then(|row| row.compute_bounds(&list));
                let at = bounds.map(|b| (b.x() as f64 + 24.0, (b.y() + b.height()) as f64));
                popup_menu(&list, at, notes.menu(id));
            }
        });
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&list)
            .build();
        notes.stack.add_named(&scroll, Some("list"));
        let empty = gtk::Label::builder()
            .label(tr!("No notes here yet", "Здесь пока нет заметок"))
            .wrap(true)
            .css_classes(["dim-label"])
            .build();
        notes.stack.add_named(&empty, Some("empty"));
        notes.root.append(&notes.stack);

        let this = notes.this.clone();
        notes.selection.connect_selected_notify(move |_| {
            if let Some(notes) = this.upgrade()
                && !notes.updating.get()
                && let Some(id) = notes.selected()
            {
                (notes.listener)(NoteAction::Select(id));
            }
        });
        notes
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    fn selected(&self) -> Option<Id> {
        self.items.borrow().get(self.selection.selected() as usize).map(|n| n.id)
    }

    pub fn ids(&self) -> Vec<Id> {
        self.items.borrow().iter().map(|n| n.id).collect()
    }

    fn menu(&self, id: Id) -> Vec<MenuItem> {
        let item = |label, action: fn(Id) -> NoteAction| -> MenuItem {
            let this = self.this.clone();
            (
                label,
                true,
                Box::new(move || {
                    if let Some(notes) = this.upgrade() {
                        (notes.listener)(action(id));
                    }
                }),
            )
        };
        vec![
            item(tr!("Move to…", "Переместить в…"), NoteAction::Move),
            item(tr!("Delete…", "Удалить…"), NoteAction::Delete),
        ]
    }

    /// Выделяет заметку, не сообщая об этом как о выборе.
    pub fn select(&self, id: Option<Id>) {
        let index = id.and_then(|id| self.items.borrow().iter().position(|n| n.id == id));
        self.updating.set(true);
        self.selection.set_selected(index.map_or(gtk::INVALID_LIST_POSITION, |i| i as u32));
        self.updating.set(false);
    }

    pub fn show(&self, new: Vec<NoteInfo>, selected: Option<Id>) {
        self.updating.set(true);
        {
            // Меняется только отличающаяся середина, чтобы список не прыгал.
            let old = self.items.borrow();
            let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
            let suffix = old[prefix..]
                .iter()
                .rev()
                .zip(new[prefix..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            let added: Vec<_> = new[prefix..new.len() - suffix]
                .iter()
                .map(|n| glib::BoxedAnyObject::new(n.clone()))
                .collect();
            let removed = old.len() - suffix - prefix;
            if removed > 0 || !added.is_empty() {
                self.model.splice(prefix as u32, removed as u32, &added);
            }
        }
        self.stack.set_visible_child_name(if new.is_empty() { "empty" } else { "list" });
        *self.items.borrow_mut() = new;
        self.updating.set(false);
        self.select(selected);
    }
}
