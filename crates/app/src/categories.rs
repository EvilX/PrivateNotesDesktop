//! Дерево категорий проекта.

use crate::dialogs::{MenuItem, on_context_menu, popup_menu};
use crate::dragging::{self, Item, Zone, Zones};
use crate::tr;
use gtk::prelude::*;
use private_notes_core::store::{Category, Id, MAX_CATEGORY_DEPTH, NoteFilter, check_place};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};

pub enum CategoryAction {
    Select(NoteFilter),
    New(Option<Id>),
    Rename(Id),
    /// Спросить, куда вложить категорию.
    Move(Id),
    /// Положить категорию внутрь другой (или на верхний уровень) на место, считая без
    /// неё самой. Без места — последней.
    Place(Id, Option<Id>, Option<usize>),
    Delete(Id),
    /// Переложить заметку.
    PutNote(Id, Option<Id>),
}

pub struct Categories {
    root: gtk::Box,
    list: gtk::ListBox,
    /// Что показывает каждая строка списка.
    rows: RefCell<Vec<NoteFilter>>,
    categories: RefCell<Vec<Category>>,
    selected: Cell<NoteFilter>,
    collapsed: RefCell<HashSet<Id>>,
    updating: Cell<bool>,
    listener: Box<dyn Fn(CategoryAction)>,
    this: Weak<Categories>,
}

/// Заголовок колонки с кнопкой добавления.
pub fn column_header(title: &str, tip: &str, add: impl Fn() + 'static) -> gtk::Box {
    let header = gtk::Box::builder()
        .spacing(6)
        .margin_start(12)
        .margin_end(6)
        .margin_top(6)
        .margin_bottom(6)
        .build();
    let label = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["heading"])
        .build();
    let button = gtk::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text(tip)
        .css_classes(["flat"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(tip)]);
    button.connect_clicked(move |_| add());
    header.append(&label);
    header.append(&button);
    header
}

/// Заметка из другого места.
fn takes_note(item: Item, category: Option<Id>) -> bool {
    matches!(item, Item::Note(_, from) if from != category)
}

impl Categories {
    pub fn new(listener: impl Fn(CategoryAction) + 'static) -> Rc<Self> {
        let list = gtk::ListBox::builder().css_classes(["navigation-sidebar"]).build();
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let tree = Rc::new_cyclic(|this: &Weak<Categories>| Categories {
            root,
            list,
            rows: RefCell::default(),
            categories: RefCell::default(),
            selected: Cell::new(NoteFilter::All),
            collapsed: RefCell::default(),
            updating: Cell::new(false),
            listener: Box::new(listener),
            this: this.clone(),
        });
        let this = tree.this.clone();
        tree.root.append(&column_header(
            tr!("Categories", "Категории"),
            tr!("New Category", "Новая категория"),
            move || {
                if let Some(tree) = this.upgrade() {
                    (tree.listener)(CategoryAction::New(None));
                }
            },
        ));
        tree.root.append(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .child(&tree.list)
                .build(),
        );
        // Мимо строк: категория становится последней на верхнем уровне.
        let (this, action) = (tree.this.clone(), tree.this.clone());
        dragging::target(
            &tree.list,
            false,
            move |item, y| {
                let (Some(tree), Item::Category(id)) = (this.upgrade(), item) else {
                    return Zones::default();
                };
                let last = tree.siblings(None).last() == Some(&id);
                let empty = tree.list.row_at_y(y as i32).is_none();
                Zones { inside: empty && !last, ..Zones::default() }
            },
            move |item, _| {
                if let (Some(tree), Item::Category(id)) = (action.upgrade(), item) {
                    (tree.listener)(CategoryAction::Place(id, None, None));
                }
            },
        );
        let this = tree.this.clone();
        tree.list.connect_row_selected(move |_, row| {
            let Some(tree) = this.upgrade().filter(|t| !t.updating.get()) else { return };
            let filter = row.and_then(|r| tree.rows.borrow().get(r.index() as usize).copied());
            if let Some(filter) = filter {
                tree.selected.set(filter);
                (tree.listener)(CategoryAction::Select(filter));
            }
        });
        tree
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    pub fn show(&self, categories: Vec<Category>, selected: NoteFilter) {
        if !self.rows.borrow().is_empty()
            && *self.categories.borrow() == categories
            && self.selected.get() == selected
        {
            return;
        }
        *self.categories.borrow_mut() = categories;
        self.selected.set(selected);
        self.rebuild();
    }

    fn rebuild(&self) {
        // Перестройка не должна уводить фокус с дерева.
        let focused = self.list.focus_child().is_some();
        self.updating.set(true);
        self.list.remove_all();
        self.rows.borrow_mut().clear();
        self.add_row(NoteFilter::All, tr!("All Notes", "Все заметки"), 0, None);
        self.add_row(NoteFilter::Uncategorized, tr!("No Category", "Без категории"), 0, None);
        self.add_level(None, 0);
        let index = self.rows.borrow().iter().position(|f| *f == self.selected.get());
        let row = self.list.row_at_index(index.unwrap_or(0) as i32);
        self.list.select_row(row.as_ref());
        if let Some(row) = row.filter(|_| focused) {
            row.grab_focus();
        }
        self.updating.set(false);
    }

    fn add_level(&self, parent: Option<Id>, depth: usize) {
        let categories = self.categories.borrow();
        for category in categories.iter().filter(|c| c.parent == parent) {
            let has_children = categories.iter().any(|c| c.parent == Some(category.id));
            self.add_row(
                NoteFilter::Category(category.id),
                &category.name,
                depth,
                has_children.then_some(category.id),
            );
            if !self.collapsed.borrow().contains(&category.id) {
                self.add_level(Some(category.id), depth + 1);
            }
        }
    }

    /// `expander` — категория, которую строка сворачивает.
    fn add_row(&self, filter: NoteFilter, name: &str, depth: usize, expander: Option<Id>) {
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        content.set_margin_start(16 * depth as i32);
        if let NoteFilter::Category(_) = filter {
            let arrow = gtk::Button::builder()
                .css_classes(["flat", "circular", "tree-arrow"])
                .valign(gtk::Align::Center)
                .build();
            match expander {
                None => {
                    // Место под стрелку, чтобы имена стояли ровно.
                    arrow.set_icon_name("pan-end-symbolic");
                    arrow.set_opacity(0.0);
                    arrow.set_sensitive(false);
                    arrow.set_can_target(false);
                }
                Some(id) => {
                    let collapsed = self.collapsed.borrow().contains(&id);
                    let (icon, tip) = if collapsed {
                        ("pan-end-symbolic", tr!("Expand", "Развернуть"))
                    } else {
                        ("pan-down-symbolic", tr!("Collapse", "Свернуть"))
                    };
                    arrow.set_icon_name(icon);
                    arrow.set_tooltip_text(Some(tip));
                    let this = self.this.clone();
                    arrow.connect_clicked(move |_| {
                        if let Some(tree) = this.upgrade() {
                            tree.toggle(id);
                        }
                    });
                }
            }
            content.append(&arrow);
        }
        content.append(
            &gtk::Label::builder()
                .label(name)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .tooltip_text(name)
                .build(),
        );
        let row = gtk::ListBoxRow::builder().child(&content).build();
        if filter == NoteFilter::Uncategorized {
            let action = self.this.clone();
            dragging::target(
                &row,
                false,
                |item, _| Zones { inside: takes_note(item, None), ..Zones::default() },
                move |item, _| {
                    if let (Some(tree), Item::Note(note, _)) = (action.upgrade(), item) {
                        (tree.listener)(CategoryAction::PutNote(note, None));
                    }
                },
            );
        }
        if let NoteFilter::Category(id) = filter {
            dragging::source(&row, move || Some(Item::Category(id)));
            let (this, action) = (self.this.clone(), self.this.clone());
            dragging::target(
                &row,
                false,
                move |item, _| match (this.upgrade(), item) {
                    (Some(tree), Item::Category(dragged)) => tree.zones(dragged, id),
                    _ => Zones { inside: takes_note(item, Some(id)), ..Zones::default() },
                },
                move |item, zone| match (action.upgrade(), item) {
                    (Some(tree), Item::Category(dragged)) => tree.dropped(dragged, zone, id),
                    (Some(tree), Item::Note(note, _)) => {
                        (tree.listener)(CategoryAction::PutNote(note, Some(id)));
                    }
                    _ => {}
                },
            );
            let this = self.this.clone();
            let weak = row.downgrade();
            on_context_menu(&row, move |at| {
                if let (Some(tree), Some(row)) = (this.upgrade(), weak.upgrade()) {
                    popup_menu(&row, at, tree.menu(id, depth));
                }
            });
        }
        self.rows.borrow_mut().push(filter);
        self.list.append(&row);
    }

    fn parent(&self, id: Id) -> Option<Id> {
        self.categories.borrow().iter().find(|c| c.id == id).and_then(|c| c.parent)
    }

    fn siblings(&self, parent: Option<Id>) -> Vec<Id> {
        self.categories.borrow().iter().filter(|c| c.parent == parent).map(|c| c.id).collect()
    }

    /// Куда относительно строки `id` можно бросить категорию `dragged`.
    fn zones(&self, dragged: Id, id: Id) -> Zones {
        let fits = |parent| check_place(&self.categories.borrow(), dragged, parent).is_ok();
        let beside = dragged != id && fits(self.parent(id));
        // Под строкой с раскрытыми вложенными идут они, а не следующий сосед.
        let open = !self.siblings(Some(id)).is_empty() && !self.collapsed.borrow().contains(&id);
        Zones {
            before: beside,
            inside: self.parent(dragged) != Some(id) && fits(Some(id)),
            after: beside && !open,
        }
    }

    fn dropped(&self, dragged: Id, zone: Zone, id: Id) {
        let (parent, place) = if zone == Zone::Inside {
            (Some(id), None)
        } else {
            let parent = self.parent(id);
            let others = self.siblings(parent).into_iter().filter(|other| *other != dragged);
            let place = others.clone().position(|other| other == id);
            (parent, place.map(|place| place + (zone == Zone::After) as usize))
        };
        (self.listener)(CategoryAction::Place(dragged, parent, place));
    }

    fn menu(&self, id: Id, depth: usize) -> Vec<MenuItem> {
        let parent = self.parent(id);
        let siblings = self.siblings(parent);
        let place = siblings.iter().position(|other| *other == id).unwrap_or(0);
        let shift = |label, enabled, place: Option<usize>| -> MenuItem {
            let this = self.this.clone();
            let run = move || {
                if let Some(tree) = this.upgrade() {
                    (tree.listener)(CategoryAction::Place(id, parent, place));
                }
            };
            (label, enabled, Box::new(run))
        };
        let item = |label, enabled, action: fn(Id) -> CategoryAction| -> MenuItem {
            let this = self.this.clone();
            (
                label,
                enabled,
                Box::new(move || {
                    if let Some(tree) = this.upgrade() {
                        (tree.listener)(action(id));
                    }
                }),
            )
        };
        vec![
            item(
                tr!("New Subcategory…", "Новая вложенная…"),
                depth + 1 < MAX_CATEGORY_DEPTH,
                |id| CategoryAction::New(Some(id)),
            ),
            item(tr!("Rename…", "Переименовать…"), true, CategoryAction::Rename),
            item(tr!("Move…", "Переместить…"), true, CategoryAction::Move),
            shift(tr!("Move Up", "Выше"), place > 0, place.checked_sub(1)),
            shift(tr!("Move Down", "Ниже"), place + 1 < siblings.len(), Some(place + 1)),
            item(tr!("Delete…", "Удалить…"), true, CategoryAction::Delete),
        ]
    }

    /// Разворачивает категорию, чтобы было видно вложенную.
    pub fn expand(&self, id: Id) {
        self.collapsed.borrow_mut().remove(&id);
    }

    fn toggle(&self, id: Id) {
        let was_collapsed = self.collapsed.borrow_mut().remove(&id);
        if !was_collapsed {
            self.collapsed.borrow_mut().insert(id);
            if self.is_inside(id) {
                self.selected.set(NoteFilter::Category(id));
                (self.listener)(CategoryAction::Select(NoteFilter::Category(id)));
            }
        }
        self.rebuild();
    }

    /// Выбранная категория вложена в `ancestor`.
    fn is_inside(&self, ancestor: Id) -> bool {
        let NoteFilter::Category(selected) = self.selected.get() else { return false };
        let categories = self.categories.borrow();
        let parent = |id: Id| categories.iter().find(|c| c.id == id).and_then(|c| c.parent);
        std::iter::successors(parent(selected), |id| parent(*id)).any(|id| id == ancestor)
    }
}
