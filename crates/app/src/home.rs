//! Обзор: первый экран после запуска.

use crate::size::format_size;
use crate::tabs::color_dot;
use crate::{dates, tr};
use adw::prelude::*;
use gtk::{gdk, pango};
use private_notes_core::http::Storage;
use private_notes_core::markdown::excerpt;
use private_notes_core::store::{Category, Id, Note, Project, Result, Store};
use std::cell::{Cell, RefCell};

const NOTES: u32 = 10;
const COLUMNS: i32 = 2;
/// Занятое место и число файлов, чтобы показать их и без сети.
const STORAGE: &str = "storage";

#[derive(PartialEq)]
struct Card {
    note: Note,
    color: String,
    place: String,
}

pub struct Home {
    root: gtk::ScrolledWindow,
    count: gtk::Label,
    files: gtk::Label,
    size: gtk::Label,
    grid: gtk::Grid,
    empty: gtk::Label,
    cards: RefCell<Vec<Card>>,
    redraw: Cell<bool>,
    open: Box<dyn Fn(Id)>,
}

/// Проект и категории от верхней до той, где лежит заметка.
fn place(project: &str, category: Option<Id>, all: &[Category]) -> String {
    let mut names = Vec::new();
    let mut next = category;
    while let Some(category) = next.and_then(|id| all.iter().find(|c| c.id == id)) {
        names.push(category.name.as_str());
        next = category.parent;
    }
    names.push(project);
    names.reverse();
    names.join(" / ")
}

fn lines(text: &str, count: i32, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .lines(count)
        .ellipsize(pango::EllipsizeMode::End)
        .css_classes(classes.to_vec())
        .build()
}

impl Home {
    pub fn new(name: &str, open: impl Fn(Id) + 'static) -> Self {
        let page = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(24)
            .margin_end(24)
            .build();
        page.append(&lines(name, 1, &["title-1"]));
        let summary = gtk::Box::builder().spacing(32).margin_top(12).build();
        let number = |title: &str| {
            let value = gtk::Label::builder().xalign(0.0).css_classes(["title-3"]).build();
            let item = gtk::Box::new(gtk::Orientation::Vertical, 0);
            item.append(&value);
            item.append(&lines(title, 1, &["dim-label", "caption"]));
            value.connect_label_notify({
                let item = item.downgrade();
                move |value| {
                    if let Some(item) = item.upgrade() {
                        item.set_visible(!value.label().is_empty());
                    }
                }
            });
            item.set_visible(false);
            summary.append(&item);
            value
        };
        let count = number(tr!("Notes", "Заметки"));
        let files = number(tr!("Attachments", "Вложения"));
        let size = number(tr!("Space Used", "Занятое место"));
        page.append(&summary);
        let title = lines(tr!("Recent Notes", "Последние заметки"), 1, &["title-4"]);
        title.set_margin_top(28);
        title.set_margin_bottom(12);
        page.append(&title);
        let grid = gtk::Grid::builder()
            .column_homogeneous(true)
            .column_spacing(12)
            .row_spacing(12)
            .build();
        page.append(&grid);
        let empty = lines(tr!("No Notes Yet", "Заметок пока нет"), 1, &["dim-label"]);
        page.append(&empty);

        let clamp = adw::Clamp::builder().maximum_size(1000).child(&page).build();
        let root = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&clamp)
            .build();
        Home {
            root,
            count,
            files,
            size,
            grid,
            empty,
            cards: RefCell::default(),
            redraw: Cell::new(false),
            open: Box::new(open),
        }
    }

    pub fn widget(&self) -> &gtk::ScrolledWindow {
        &self.root
    }

    /// Карточки построятся заново, даже если заметки прежние: изменился вид дат.
    pub fn redraw(&self) {
        self.redraw.set(true);
    }

    pub fn show(this: &std::rc::Rc<Self>, store: &Store, projects: &[Project]) -> Result<()> {
        this.count.set_label(&store.note_count()?.to_string());
        this.show_storage(store);
        let mut categories = Vec::new();
        let mut cards = Vec::new();
        let notes = store.latest(NOTES)?;
        for project in projects {
            if notes.iter().any(|n| n.info.project == project.id) {
                categories.extend(store.categories(project.id)?);
            }
        }
        for note in notes {
            let project = projects.iter().find(|p| p.id == note.info.project);
            let (name, color) = project
                .map_or((String::new(), String::new()), |p| (p.name.clone(), p.color.clone()));
            let place = place(&name, note.info.category, &categories);
            cards.push(Card { note, color, place });
        }
        this.empty.set_visible(cards.is_empty());
        if !this.redraw.take() && *this.cards.borrow() == cards {
            return Ok(());
        }
        // Фокус остаётся на той же заметке, даже если она переехала.
        let focused = this.cards.borrow().iter().enumerate().find_map(|(i, card)| {
            let i = i as i32;
            let button = this.grid.child_at(i % COLUMNS, i / COLUMNS)?;
            button.has_focus().then_some(card.note.info.id)
        });
        while let Some(card) = this.grid.first_child() {
            this.grid.remove(&card);
        }
        for (i, card) in cards.iter().enumerate() {
            let button = card.widget();
            let (weak, id) = (std::rc::Rc::downgrade(this), card.note.info.id);
            button.connect_clicked(move |_| {
                if let Some(home) = weak.upgrade() {
                    (home.open)(id);
                }
            });
            this.grid.attach(&button, i as i32 % COLUMNS, i as i32 / COLUMNS, 1, 1);
            if focused == Some(id) {
                button.grab_focus();
            }
        }
        *this.cards.borrow_mut() = cards;
        Ok(())
    }

    fn show_storage(&self, store: &Store) {
        let saved = store.meta(STORAGE).ok().flatten().unwrap_or_default();
        if let Some((size, files)) = saved.split_once(' ')
            && let Ok(size) = size.parse()
        {
            self.size.set_label(&format_size(size));
            self.files.set_label(files);
        }
    }

    /// Новые данные с сервера.
    pub fn storage_loaded(&self, store: &Store, used: &Storage) {
        // Корзина тоже занимает место.
        let size = used.attachments + used.text + used.trash.unwrap_or(0);
        let _ = store.set_meta(STORAGE, Some(&format!("{size} {}", used.attachments_count)));
        self.show_storage(store);
    }
}

impl Card {
    fn widget(&self) -> gtk::Button {
        let info = &self.note.info;
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        if let Ok(color) = gdk::RGBA::parse(&self.color) {
            head.append(&color_dot(color, 10));
        }
        head.append(&lines(&self.place, 1, &["dim-label", "caption"]));
        let title = match info.title.trim() {
            "" => tr!("Untitled", "Без названия"),
            title => title,
        };
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.append(&head);
        content.append(&lines(title, 3, &["heading"]));
        let text = excerpt(&self.note.text, 3);
        if !text.is_empty() {
            content.append(&lines(&text, 3, &["body"]));
        }
        let date = lines(&dates::short(&info.updated_at), 1, &["dim-label", "caption"]);
        date.set_vexpand(true);
        date.set_valign(gtk::Align::End);
        content.append(&date);
        let button =
            gtk::Button::builder().child(&content).css_classes(["card", "note-card"]).build();
        button.update_property(&[gtk::accessible::Property::Label(title)]);
        // Иначе карточки растянулись бы на всю высоту окна.
        button.set_vexpand(false);
        button
    }
}
