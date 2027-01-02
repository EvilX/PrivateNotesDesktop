//! Список заметок.

use crate::categories::column_header;
use crate::dialogs::{MenuItem, on_context_menu, popup_menu};
use crate::dragging::{self, Item, Zones};
use crate::{config, dates, tr};
use gtk::prelude::*;
use gtk::{gio, glib};
use private_notes_core::store::{Id, NoteInfo, NoteOrder};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

pub enum NoteAction {
    Select(Id),
    New,
    Pin(Id, bool),
    Share(Id),
    Files(Id),
    Move(Id),
    /// Переложить в заметку вложение открытой.
    PutFile(Id, Id),
    Delete(Id),
    /// Выбран другой порядок или изменился запрос поиска.
    Reorder,
    SettingsNotSaved(glib::Error),
}

/// Порядок общий для всех проектов и хранится на этом компьютере.
const KEY: &str = "notes-order";
const ORDERS: [(&str, NoteOrder); 3] =
    [("updated", NoteOrder::Updated), ("created", NoteOrder::Created), ("title", NoteOrder::Title)];

pub struct Notes {
    root: gtk::Box,
    stack: gtk::Stack,
    model: gio::ListStore,
    selection: gtk::SingleSelection,
    title: gtk::Label,
    sort: gtk::MenuButton,
    search: gtk::SearchEntry,
    empty: gtk::Label,
    /// Названия проектов. Есть, пока показаны результаты поиска.
    projects: RefCell<Option<HashMap<Id, String>>>,
    items: RefCell<Vec<NoteInfo>>,
    order: Cell<NoteOrder>,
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

impl Notes {
    pub fn new(listener: impl Fn(NoteAction) + 'static) -> Rc<Self> {
        let model = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::builder()
            .model(&model)
            .autoselect(false)
            .can_unselect(true)
            .build();
        let saved = config::get(KEY);
        let saved = ORDERS.iter().find(|(name, _)| Some(*name) == saved.as_deref());
        let adder: Rc<RefCell<Weak<Notes>>> = Rc::default();
        let weak = adder.clone();
        let header = column_header(
            tr!("Notes", "Заметки"),
            tr!("New Note (Ctrl+N)", "Новая заметка (Ctrl+N)"),
            move || {
                if let Some(notes) = weak.borrow().upgrade() {
                    (notes.listener)(NoteAction::New);
                }
            },
        );
        let title = header.first_child().and_downcast::<gtk::Label>().unwrap();
        let notes = Rc::new_cyclic(|this: &Weak<Notes>| Notes {
            root: gtk::Box::new(gtk::Orientation::Vertical, 0),
            stack: gtk::Stack::new(),
            model,
            selection,
            title,
            sort: gtk::MenuButton::new(),
            search: gtk::SearchEntry::builder()
                .placeholder_text(tr!("Search All Notes", "Поиск по всем заметкам"))
                .tooltip_text(tr!("Search (Ctrl+F)", "Поиск (Ctrl+F)"))
                .search_delay(300)
                .margin_start(12)
                .margin_end(12)
                .margin_bottom(6)
                .build(),
            empty: gtk::Label::builder().wrap(true).css_classes(["dim-label"]).build(),
            projects: RefCell::default(),
            items: RefCell::default(),
            order: Cell::new(saved.map_or(NoteOrder::default(), |(_, order)| *order)),
            updating: Cell::new(false),
            listener: Box::new(listener),
            this: this.clone(),
        });
        *adder.borrow_mut() = notes.this.clone();
        notes.set_up_order_button();
        header.insert_child_after(&notes.sort, header.first_child().as_ref());
        notes.root.append(&header);
        notes.root.append(&notes.search);
        let this = notes.this.clone();
        notes.search.connect_search_changed(move |_| {
            if let Some(notes) = this.upgrade() {
                (notes.listener)(NoteAction::Reorder);
            }
        });
        notes.search.connect_stop_search(|search| search.set_text(""));

        let factory = gtk::SignalListItemFactory::new();
        let this = notes.this.clone();
        factory.connect_setup(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let title = gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .lines(3)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            let date = gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["caption", "dim-label"])
                .build();
            let error = gtk::Image::builder()
                .icon_name("dialog-warning-symbolic")
                .css_classes(["error"])
                .build();
            let pin = gtk::Image::builder()
                .icon_name("view-pin-symbolic")
                .pixel_size(12)
                .valign(gtk::Align::Center)
                .css_classes(["dim-label"])
                .tooltip_text(tr!("Pinned", "Закреплена"))
                .build();
            let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
            text.set_hexpand(true);
            text.append(&title);
            text.append(&date);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            row.set_margin_top(4);
            row.set_margin_bottom(4);
            row.append(&text);
            let button = gtk::Button::builder()
                .icon_name("view-more-symbolic")
                .tooltip_text(tr!("Note Actions", "Действия с заметкой"))
                .valign(gtk::Align::Center)
                .focus_on_click(false)
                .css_classes(["flat", "note-actions"])
                .build();
            button.update_property(&[gtk::accessible::Property::Label(tr!(
                "Note Actions",
                "Действия с заметкой"
            ))]);
            row.append(&error);
            row.append(&pin);
            row.append(&button);
            item.set_child(Some(&row));
            let dragged = item.downgrade();
            dragging::source(&row, move || {
                let info = dragged.upgrade().and_then(|i| i.item());
                let info = info.and_downcast::<glib::BoxedAnyObject>()?;
                let info = info.borrow::<NoteInfo>();
                Some(Item::Note(info.id, info.category))
            });
            let note = {
                let item = item.downgrade();
                move || {
                    let info = item.upgrade().and_then(|i| i.item());
                    let info = info.and_downcast::<glib::BoxedAnyObject>()?;
                    let id = info.borrow::<NoteInfo>().id;
                    Some(id)
                }
            };
            let (notes, over) = (this.clone(), note.clone());
            let action = this.clone();
            dragging::target(
                &row,
                false,
                move |item, _| {
                    let open = notes.upgrade().and_then(|notes| notes.selected());
                    let inside = matches!(item, Item::File(_)) && over() != open;
                    Zones { inside, ..Zones::default() }
                },
                move |item, _| {
                    if let (Some(notes), Some(note), Item::File(file)) =
                        (action.upgrade(), note(), item)
                    {
                        (notes.listener)(NoteAction::PutFile(file, note));
                    }
                },
            );
            let (this, item) = (this.clone(), item.downgrade());
            let open = move |parent: &gtk::Widget, at| {
                let info = item.upgrade().and_then(|i| i.item());
                let info = info.and_downcast::<glib::BoxedAnyObject>();
                if let (Some(notes), Some(info)) = (this.upgrade(), info) {
                    let id = info.borrow::<NoteInfo>().id;
                    popup_menu(parent, at, notes.menu(id));
                }
            };
            let by_button = open.clone();
            button.connect_clicked(move |button| by_button(button.upcast_ref(), None));
            let weak = row.downgrade();
            on_context_menu(&row, move |at| {
                if let Some(row) = weak.upgrade() {
                    open(row.upcast_ref(), at);
                }
            });
        });
        let this = notes.this.clone();
        factory.connect_bind(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let object = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
            let info = object.borrow::<NoteInfo>();
            let row = item.child().unwrap();
            let text = row.first_child().unwrap();
            let title = text.first_child().and_downcast::<gtk::Label>().unwrap();
            let date = text.last_child().and_downcast::<gtk::Label>().unwrap();
            let error = text.next_sibling().unwrap();
            let pin = error.next_sibling().unwrap();
            let empty = info.title.trim().is_empty();
            title.set_label(if empty {
                tr!("Untitled", "Без названия")
            } else {
                &info.title
            });
            let Some(notes) = this.upgrade() else { return };
            let projects = notes.projects.borrow();
            let created = notes.order.get() == NoteOrder::Created && projects.is_none();
            let when = dates::short(if created { &info.created_at } else { &info.updated_at });
            date.set_label(&match projects.as_ref().and_then(|p| p.get(&info.project)) {
                Some(project) => format!("{when} · {project}"),
                None => when,
            });
            pin.set_visible(info.pinned);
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
        notes.stack.add_named(&notes.empty, Some("empty"));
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
        let pinned = self.items.borrow().iter().any(|n| n.id == id && n.pinned);
        vec![
            if pinned {
                item(tr!("Unpin", "Открепить"), |id| NoteAction::Pin(id, false))
            } else {
                item(tr!("Pin", "Закрепить"), |id| NoteAction::Pin(id, true))
            },
            item(tr!("Public Links…", "Публичные ссылки…"), NoteAction::Share),
            item(tr!("Attachments…", "Вложения…"), NoteAction::Files),
            item(tr!("Move to…", "Переместить в…"), NoteAction::Move),
            item(tr!("Delete…", "Удалить…"), NoteAction::Delete),
        ]
    }

    pub fn order(&self) -> NoteOrder {
        self.order.get()
    }

    /// Что ищут. Пусто, если список обычный.
    pub fn query(&self) -> String {
        self.search.text().trim().to_owned()
    }

    pub fn clear_search(&self) {
        self.search.set_text("");
    }

    pub fn focus_search(&self) {
        self.search.grab_focus();
        self.search.select_region(0, -1);
    }

    /// Строки построятся заново, даже если заметки прежние.
    pub fn redraw(&self) {
        self.updating.set(true);
        self.items.borrow_mut().clear();
        self.model.remove_all();
        self.updating.set(false);
    }

    fn set_up_order_button(&self) {
        let name = |order| ORDERS.iter().find(|(_, o)| *o == order).map_or("", |(name, _)| name);
        let action = gio::SimpleAction::new_stateful(
            "order",
            Some(glib::VariantTy::STRING),
            &name(self.order.get()).to_variant(),
        );
        let this = self.this.clone();
        action.connect_activate(move |action, value| {
            let chosen = value.and_then(|v| v.str());
            let chosen = ORDERS.iter().find(|(name, _)| Some(*name) == chosen);
            let (Some(notes), Some((name, order))) = (this.upgrade(), chosen) else { return };
            action.set_state(&name.to_variant());
            if notes.order.replace(*order) == *order {
                return;
            }
            if let Err(e) = config::set(KEY, name) {
                (notes.listener)(NoteAction::SettingsNotSaved(e));
            }
            // Даты в строках меняются, даже если порядок остался прежним.
            notes.redraw();
            (notes.listener)(NoteAction::Reorder);
        });
        let actions = gio::SimpleActionGroup::new();
        actions.add_action(&action);
        let menu = gio::Menu::new();
        for (name, label) in [
            ("updated", tr!("By Date Changed", "По дате изменения")),
            ("created", tr!("By Date Created", "По дате создания")),
            ("title", tr!("By Title", "По названию")),
        ] {
            menu.append(Some(label), Some(&format!("notes.order::{name}")));
        }
        let tip = tr!("Sort Notes", "Порядок заметок");
        let button = &self.sort;
        button.set_icon_name("view-sort-descending-symbolic");
        button.set_menu_model(Some(&menu));
        button.set_tooltip_text(Some(tip));
        button.add_css_class("flat");
        button.update_property(&[gtk::accessible::Property::Label(tip)]);
        button.insert_action_group("notes", Some(&actions));
    }

    /// Выделяет заметку, не сообщая об этом как о выборе.
    pub fn select(&self, id: Option<Id>) {
        let index = id.and_then(|id| self.items.borrow().iter().position(|n| n.id == id));
        self.updating.set(true);
        self.selection.set_selected(index.map_or(gtk::INVALID_LIST_POSITION, |i| i as u32));
        self.updating.set(false);
    }

    /// `found` — названия проектов, если это результаты поиска.
    pub fn show(
        &self,
        new: Vec<NoteInfo>,
        selected: Option<Id>,
        found: Option<HashMap<Id, String>>,
    ) {
        if *self.projects.borrow() != found {
            self.redraw();
        }
        let searching = found.is_some();
        *self.projects.borrow_mut() = found;
        self.sort.set_visible(!searching);
        self.title.set_label(if searching {
            tr!("Search Results", "Результаты поиска")
        } else {
            tr!("Notes", "Заметки")
        });
        self.empty.set_label(if searching {
            tr!("Nothing found", "Ничего не найдено")
        } else {
            tr!("No notes here yet", "Здесь пока нет заметок")
        });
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
