//! Публичные ссылки заметки.

use crate::online::{Rows, icon_button, message, request, row, toast};
use crate::tr;
use adw::prelude::*;
use private_notes_core::http::{HttpRemote, RShare};
use private_notes_core::remote::ServerId;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

struct Shares {
    dialog: adw::PreferencesDialog,
    remote: HttpRemote,
    note: ServerId,
    links: Rows,
    password: adw::PasswordEntryRow,
    create: gtk::Button,
    this: Weak<Shares>,
}

pub fn show(
    parent: &impl IsA<gtk::Widget>,
    remote: HttpRemote,
    note: ServerId,
) -> adw::PreferencesDialog {
    let title = tr!("Public Links", "Публичные ссылки");
    let dialog = adw::PreferencesDialog::builder().title(title).build();
    let shares = Rc::new_cyclic(|this: &Weak<Shares>| Shares {
        dialog: dialog.clone(),
        remote,
        note,
        links: Rows::new(""),
        password: adw::PasswordEntryRow::builder()
            .title(tr!("Password (optional)", "Пароль (необязательно)"))
            .build(),
        create: gtk::Button::builder()
            .label(tr!("Create Link", "Создать ссылку"))
            .halign(gtk::Align::Center)
            .margin_top(18)
            .css_classes(["suggested-action", "pill"])
            .build(),
        this: this.clone(),
    });
    shares.links.group.set_description(Some(tr!(
        "Anyone with the link can read the note and its files",
        "По ссылке любой может прочитать заметку и её файлы"
    )));
    let new = adw::PreferencesGroup::builder().title(tr!("New Link", "Новая ссылка")).build();
    new.add(&shares.password);
    new.add(&shares.create);
    let page = adw::PreferencesPage::new();
    page.add(&shares.links.group);
    page.add(&new);
    dialog.add(&page);

    let this = shares.this.clone();
    shares.create.connect_clicked(move |_| {
        if let Some(shares) = this.upgrade() {
            shares.create();
        }
    });
    let button = shares.create.downgrade();
    shares.password.connect_entry_activated(move |_| {
        if let Some(button) = button.upgrade().filter(|b| b.is_sensitive()) {
            button.emit_clicked();
        }
    });
    shares.load();
    // Окно владеет своим состоянием, пока его не закроют.
    let owner = RefCell::new(Some(shares));
    dialog.connect_closed(move |_| {
        owner.take();
    });
    dialog.present(Some(parent));
    dialog
}

impl Shares {
    fn with(&self, run: impl Fn(&Shares) + 'static) -> impl Fn() + 'static {
        let this = self.this.clone();
        move || {
            if let Some(shares) = this.upgrade() {
                run(&shares);
            }
        }
    }

    fn load(&self) {
        let (this, note) = (self.this.clone(), self.note);
        request(
            &self.remote,
            move |r| r.shares(note),
            move |result| {
                let Some(shares) = this.upgrade() else { return };
                match result {
                    Ok(list) if list.is_empty() => {
                        let empty = row(tr!("No links yet", "Ссылок пока нет"), "");
                        shares.links.show(vec![empty.upcast()]);
                    }
                    Ok(list) => {
                        shares.links.show(list.into_iter().map(|share| shares.row(share)).collect())
                    }
                    Err(e) => shares.links.failed(&e, shares.with(Self::load)),
                }
            },
        );
    }

    fn row(&self, share: RShare) -> gtk::Widget {
        let protected = tr!("Password protected", "Защищена паролем");
        let row = row(&share.url, if share.has_password { protected } else { "" });
        row.set_title_selectable(true);
        let copy = self.with(move |shares| {
            shares.dialog.clipboard().set_text(&share.url);
            toast(&shares.dialog, tr!("Copied", "Скопировано"));
        });
        row.add_suffix(&icon_button("edit-copy-symbolic", tr!("Copy Link", "Копировать"), copy));
        let delete = self.with(move |shares| shares.delete(share.id));
        let tip = tr!("Delete Link", "Удалить ссылку");
        row.add_suffix(&icon_button("user-trash-symbolic", tip, delete));
        row.upcast()
    }

    fn create(&self) {
        self.create.set_sensitive(false);
        let (this, note) = (self.this.clone(), self.note);
        let password = self.password.text().to_string();
        request(
            &self.remote,
            move |r| r.create_share(note, &password),
            move |result| {
                let Some(shares) = this.upgrade() else { return };
                shares.create.set_sensitive(true);
                match result {
                    Ok(_) => {
                        shares.password.set_text("");
                        shares.load();
                    }
                    Err(e) => toast(&shares.dialog, &message(&e)),
                }
            },
        );
    }

    fn delete(&self, id: ServerId) {
        let this = self.this.clone();
        request(
            &self.remote,
            move |r| r.delete_share(id),
            move |result| {
                let Some(shares) = this.upgrade() else { return };
                if let Err(e) = result {
                    toast(&shares.dialog, &message(&e));
                }
                shares.load();
            },
        );
    }
}
