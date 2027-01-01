//! Вкладка аккаунта с публичными ссылками всех заметок.

use crate::dates;
use crate::dialogs::confirm;
use crate::online::{Rows, icon_button, message, request, row, toast};
use crate::tr;
use adw::prelude::*;
use gtk::glib;
use private_notes_core::http::{HttpRemote, NoteShare};
use private_notes_core::remote::{RemoteError, ServerId};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

pub struct Links(Rc<State>);

struct State {
    dialog: glib::WeakRef<adw::PreferencesDialog>,
    remote: HttpRemote,
    page: adw::PreferencesPage,
    rows: Rows,
    shares: RefCell<Vec<NoteShare>>,
    /// Сколько страниц уже показано.
    pages: Cell<u32>,
    open: Box<dyn Fn(ServerId)>,
    this: Weak<State>,
}

impl Links {
    pub fn new(
        dialog: &adw::PreferencesDialog,
        remote: HttpRemote,
        open: impl Fn(ServerId) + 'static,
    ) -> Self {
        let state = Rc::new_cyclic(|this: &Weak<State>| State {
            dialog: dialog.downgrade(),
            remote,
            page: adw::PreferencesPage::builder()
                .title(tr!("Public Links", "Публичные ссылки"))
                .icon_name("insert-link-symbolic")
                .build(),
            rows: Rows::new(""),
            shares: RefCell::default(),
            pages: Cell::new(1),
            open: Box::new(open),
            this: this.clone(),
        });
        state.page.add(&state.rows.group);
        state.load(1, 1);
        Links(state)
    }

    pub fn page(&self) -> &adw::PreferencesPage {
        &self.0.page
    }
}

impl State {
    fn with(&self, run: impl Fn(&State) + 'static) -> impl Fn() + 'static {
        let this = self.this.clone();
        move || {
            if let Some(state) = this.upgrade() {
                run(&state);
            }
        }
    }

    /// Загружает страницы с `first` по `last`. С первой список начинается заново.
    fn load(&self, first: u32, last: u32) {
        let this = self.this.clone();
        let call = move |r: &HttpRemote| {
            let (mut all, mut page) = (Vec::new(), first);
            loop {
                let (list, more) = r.all_shares(page)?;
                all.extend(list);
                if !more || page >= last {
                    return Ok((all, more, page));
                }
                page += 1;
            }
        };
        request(&self.remote, call, move |result| {
            let Some(state) = this.upgrade() else { return };
            match result {
                Ok((list, more, page)) => {
                    let mut shares = state.shares.borrow_mut();
                    if first == 1 {
                        shares.clear();
                    }
                    // Новая ссылка сдвигает страницы, и одна строка может прийти дважды.
                    for share in list {
                        if shares.iter().all(|s| s.id != share.id) {
                            shares.push(share);
                        }
                    }
                    drop(shares);
                    state.pages.set(page);
                    state.show(more);
                }
                // Страницы больше нет: ссылки удалили на другом устройстве.
                Err(RemoteError::NotFound) if first > 1 => state.load(1, state.pages.get()),
                Err(RemoteError::NotFound) => {
                    let old = tr!(
                        "The server cannot list the links yet. It needs an update",
                        "Сервер ещё не умеет показывать список ссылок. Его нужно обновить"
                    );
                    state.rows.show(vec![row(old, "").upcast()]);
                }
                Err(e) if first > 1 => {
                    state.toast(&message(&e));
                    state.show(true);
                }
                Err(e) => state.rows.failed(&e, state.with(move |state| state.load(first, last))),
            }
        });
    }

    fn toast(&self, text: &str) {
        if let Some(dialog) = self.dialog.upgrade() {
            toast(&dialog, text);
        }
    }

    fn show(&self, more: bool) {
        let mut rows: Vec<gtk::Widget> =
            self.shares.borrow().iter().map(|share| self.row(share)).collect();
        if rows.is_empty() {
            rows.push(row(tr!("No public links", "Публичных ссылок нет"), "").upcast());
        }
        if more {
            let this = self.this.clone();
            let button = gtk::Button::builder()
                .label(tr!("Show More", "Показать ещё"))
                .halign(gtk::Align::Center)
                .margin_top(18)
                .css_classes(["pill"])
                .build();
            button.connect_clicked(move |button| {
                button.set_sensitive(false);
                if let Some(state) = this.upgrade() {
                    let next = state.pages.get() + 1;
                    state.load(next, next);
                }
            });
            rows.push(button.upcast());
        }
        self.rows.show(rows);
    }

    fn row(&self, share: &NoteShare) -> gtk::Widget {
        let untitled = tr!("Untitled", "Без названия");
        let name = if share.note.title.is_empty() { untitled } else { &share.note.title };
        let created =
            tr!("Created: {}", "Создана: {}").replace("{}", &dates::full(&share.created_at));
        let row = row(name, &created);
        row.set_title_lines(1);
        let icon = if share.has_password {
            let icon = gtk::Image::from_icon_name("channel-secure-symbolic");
            let tip = tr!("Password protected", "Защищена паролем");
            icon.set_tooltip_text(Some(tip));
            icon.update_property(&[gtk::accessible::Property::Label(tip)]);
            icon
        } else {
            gtk::Image::from_icon_name("insert-link-symbolic")
        };
        row.add_prefix(&icon);
        let (id, title) = (share.id, name.to_owned());
        let delete = self.with(move |state| state.ask_delete(id, &title));
        let tip = tr!("Delete Link", "Удалить ссылку");
        row.add_suffix(&icon_button("user-trash-symbolic", tip, delete));
        row.set_activatable(true);
        let (open, note) = (self.this.clone(), share.note.id);
        row.connect_activated(move |_| {
            let Some(state) = open.upgrade() else { return };
            if let Some(dialog) = state.dialog.upgrade() {
                dialog.force_close();
            }
            (state.open)(note);
        });
        row.upcast()
    }

    fn ask_delete(&self, id: ServerId, name: &str) {
        let Some(dialog) = self.dialog.upgrade() else { return };
        let text = tr!(
            "The public link to “{}” will stop working. The note itself will stay",
            "Публичная ссылка на «{}» перестанет работать. Сама заметка останется"
        );
        confirm(
            &dialog,
            tr!("Delete the Link?", "Удалить ссылку?"),
            &text.replace("{}", name),
            tr!("Delete Link", "Удалить ссылку"),
            self.with(move |state| state.delete(id)),
        );
    }

    fn delete(&self, id: ServerId) {
        let this = self.this.clone();
        request(
            &self.remote,
            move |r| r.delete_share(id),
            move |result| {
                let Some(state) = this.upgrade() else { return };
                match result {
                    // Её могли удалить на другом устройстве.
                    Ok(()) | Err(RemoteError::NotFound) => {}
                    Err(e) => state.toast(&message(&e)),
                }
                state.load(1, state.pages.get());
            },
        );
    }
}
