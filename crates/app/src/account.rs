//! Аккаунт на сервере: двухфакторный вход, занятое место, сессии, пароль и публичные ссылки.

use crate::dates;
use crate::links;
use crate::online::{Rows, icon_button, message, request, row, text_button, toast};
use crate::size::format_size;
use crate::tr;
use adw::prelude::*;
use gtk::{gdk, glib};
use private_notes_core::http::{HttpRemote, Me, RSession, Storage, TwoFactorSetup};
use private_notes_core::remote::{RemoteError, ServerId};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

struct Account {
    dialog: adw::PreferencesDialog,
    remote: HttpRemote,
    two_factor: Rows,
    storage: Rows,
    sessions: Rows,
    others: gtk::Button,
    ended: Box<dyn Fn()>,
    links: links::Links,
    this: Weak<Account>,
}

type Codes = Result<Vec<String>, RemoteError>;

/// `ended` вызывается после смены пароля: сервер закрыл все сессии, и эту тоже.
/// `open` получает заметку, выбранную в списке ссылок, когда окно уже закрыто.
pub fn show(
    parent: &impl IsA<gtk::Widget>,
    remote: HttpRemote,
    ended: impl Fn() + 'static,
    open: impl Fn(ServerId) + 'static,
) -> adw::PreferencesDialog {
    let dialog = adw::PreferencesDialog::builder().title(tr!("Account", "Аккаунт")).build();
    let account = Rc::new_cyclic(|this: &Weak<Account>| {
        let others = this.clone();
        Account {
            dialog: dialog.clone(),
            links: links::Links::new(&dialog, remote.clone(), open),
            remote,
            two_factor: Rows::new(tr!("Two-Factor Login", "Двухфакторный вход")),
            storage: Rows::new(tr!("Space Used", "Занятое место")),
            sessions: Rows::new(tr!("Sessions", "Сессии")),
            others: text_button(
                tr!("Close the Others", "Закрыть остальные"),
                "flat",
                move || {
                    if let Some(account) = others.upgrade() {
                        account.close(None);
                    }
                },
            ),
            ended: Box::new(ended),
            this: this.clone(),
        }
    });
    account.others.set_visible(false);
    account.sessions.group.set_header_suffix(Some(&account.others));
    let page = adw::PreferencesPage::builder()
        .title(tr!("Settings", "Настройки"))
        .icon_name("emblem-system-symbolic")
        .build();
    page.add(&account.two_factor.group);
    page.add(&account.storage.group);
    page.add(&account.sessions.group);
    page.add(&account.password_group());
    dialog.add(&page);
    dialog.add(account.links.page());
    account.load_me();
    account.load_storage();
    account.load_sessions();
    let owner = RefCell::new(Some(account));
    dialog.connect_closed(move |_| {
        owner.take();
    });
    dialog.present(Some(parent));
    dialog
}

impl Account {
    fn with(&self, run: impl Fn(&Account) + 'static) -> impl Fn() + 'static {
        let this = self.this.clone();
        move || {
            if let Some(account) = this.upgrade() {
                run(&account);
            }
        }
    }

    fn load_me(&self) {
        let this = self.this.clone();
        request(&self.remote, HttpRemote::me, move |result| {
            let Some(account) = this.upgrade() else { return };
            match result {
                Ok(me) => account.show_me(&me),
                Err(e) => account.two_factor.failed(&e, account.with(Self::load_me)),
            }
        });
    }

    fn show_me(&self, me: &Me) {
        let email = row(&me.email, "");
        email.set_title_selectable(true);
        if !me.two_factor_enabled {
            let state = row(
                tr!("Off", "Выключен"),
                tr!(
                    "When it is on, login needs your password and a code from an app on your phone",
                    "Когда он включён, для входа нужны пароль и код из приложения на телефоне"
                ),
            );
            let text = tr!("Turn On…", "Включить…");
            state.add_suffix(&text_button(text, "suggested-action", self.with(Self::setup)));
            return self.two_factor.show(vec![email.upcast(), state.upcast()]);
        }
        let left = tr!("On. Recovery codes left: {}", "Включён. Осталось резервных кодов: {}");
        let state = row(&left.replace("{}", &me.recovery_codes_left.to_string()), "");
        let renew = row(
            tr!("New recovery codes", "Новые резервные коды"),
            tr!("The previous codes will stop working", "Прежние коды перестанут действовать"),
        );
        let get = self.with(Self::renew_codes);
        renew.add_suffix(&text_button(tr!("Get Codes…", "Получить…"), "", get));
        let off = text_button(
            tr!("Turn Off…", "Выключить…"),
            "destructive-action",
            self.with(Self::turn_off),
        );
        state.add_suffix(&off);
        self.two_factor.show(vec![email.upcast(), state.upcast(), renew.upcast()]);
    }

    fn setup(&self) {
        let this = self.this.clone();
        request(&self.remote, HttpRemote::setup_two_factor, move |result| {
            let Some(account) = this.upgrade() else { return };
            match result {
                Ok(setup) => account.confirm(
                    tr!("Turn On Two-Factor Login", "Включить двухфакторный вход"),
                    tr!(
                        "Scan the QR code with an authenticator app, then enter the code it shows",
                        "Отсканируйте QR-код приложением-аутентификатором и введите код из него"
                    ),
                    Some(&setup),
                    (tr!("Turn On", "Включить"), "suggested-action"),
                    |r, password, code| r.enable_two_factor(password, code),
                ),
                Err(e) => {
                    toast(&account.dialog, &message(&e));
                    account.load_me();
                }
            }
        });
    }

    fn renew_codes(&self) {
        self.confirm(
            tr!("New Recovery Codes", "Новые резервные коды"),
            tr!("The previous codes will stop working", "Прежние коды перестанут действовать"),
            None,
            (tr!("Get Codes", "Получить коды"), "suggested-action"),
            |r, password, code| r.renew_recovery_codes(password, code),
        );
    }

    fn turn_off(&self) {
        self.confirm(
            tr!("Turn Off Two-Factor Login?", "Выключить двухфакторный вход?"),
            tr!(
                "Only the password will be needed to log in",
                "Для входа будет нужен только пароль"
            ),
            None,
            (tr!("Turn Off", "Выключить"), "destructive-action"),
            |r, password, code| r.disable_two_factor(password, code).map(|()| Vec::new()),
        );
    }

    /// Спрашивает пароль и код и выполняет `call`. При ошибке окно остаётся.
    fn confirm(
        &self,
        title: &str,
        body: &str,
        setup: Option<&TwoFactorSetup>,
        (ok, class): (&str, &str),
        call: fn(&HttpRemote, &str, &str) -> Codes,
    ) {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .margin_start(24)
            .margin_end(24)
            .margin_top(12)
            .margin_bottom(24)
            .build();
        let label = |text: &str| {
            gtk::Label::builder()
                .label(text)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .justify(gtk::Justification::Center)
                .build()
        };
        content.append(&label(body));
        if let Some(setup) = setup {
            if let Some(texture) = qr(&setup.otpauth_url) {
                let picture = gtk::Picture::for_paintable(&texture);
                picture.set_can_shrink(false);
                picture.set_halign(gtk::Align::Center);
                picture.set_alternative_text(Some(tr!("QR code", "QR-код")));
                content.append(&picture);
            }
            let hint = tr!("Cannot scan? Enter this key by hand:", "Не сканируется? Введите ключ:");
            let key = label(&format!("{hint}\n{}", setup.secret));
            key.set_selectable(true);
            key.add_css_class("dim-label");
            content.append(&key);
        }
        let password =
            adw::PasswordEntryRow::builder().title(tr!("Your password", "Ваш пароль")).build();
        let code = adw::EntryRow::builder()
            .title(if setup.is_some() {
                tr!("Code from the app", "Код из приложения")
            } else {
                tr!("Code from the app or a recovery code", "Код из приложения или резервный код")
            })
            .build();
        let fields = adw::PreferencesGroup::new();
        fields.add(&password);
        fields.add(&code);
        content.append(&fields);
        let error = label("");
        error.add_css_class("error");
        error.set_visible(false);
        content.append(&error);
        let button = gtk::Button::builder()
            .label(ok)
            .halign(gtk::Align::Center)
            .css_classes([class, "pill"])
            .build();
        content.append(&button);

        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .child(&content)
            .build();
        view.set_content(Some(&scroll));
        let dialog = adw::Dialog::builder().title(title).content_width(420).child(&view).build();
        dialog.set_focus(Some(&password));
        for entry in [password.upcast_ref::<adw::EntryRow>(), &code] {
            let button = button.downgrade();
            entry.connect_entry_activated(move |_| {
                if let Some(button) = button.upgrade().filter(|b| b.is_sensitive()) {
                    button.emit_clicked();
                }
            });
        }
        let (this, weak) = (self.this.clone(), dialog.downgrade());
        button.connect_clicked(move |button| {
            let Some(account) = this.upgrade() else { return };
            button.set_sensitive(false);
            error.set_visible(false);
            let (secret, digits) = (password.text().to_string(), code.text().to_string());
            let (this, weak, button) = (this.clone(), weak.clone(), button.clone());
            let (error, code) = (error.clone(), code.clone());
            request(
                &account.remote,
                move |r| call(r, &secret, &digits),
                move |result| {
                    button.set_sensitive(true);
                    match result {
                        Ok(codes) => {
                            if let Some(dialog) = weak.upgrade() {
                                dialog.force_close();
                            }
                            if let Some(account) = this.upgrade() {
                                account.load_me();
                                if !codes.is_empty() {
                                    account.show_codes(&codes);
                                }
                            }
                        }
                        Err(e) => {
                            error.set_label(&message(&e));
                            error.set_visible(true);
                            code.grab_focus();
                        }
                    }
                },
            );
        });
        dialog.present(Some(&self.dialog));
    }

    fn show_codes(&self, codes: &[String]) {
        let text = codes.join("\n");
        let list =
            gtk::Label::builder().label(&text).selectable(true).css_classes(["monospace"]).build();
        let dialog = adw::AlertDialog::new(
            Some(tr!("Save the Recovery Codes", "Сохраните резервные коды")),
            Some(tr!(
                "Each code works once in place of the app, for example if you lose your phone. They will not be shown again",
                "Каждый код действует один раз вместо приложения, например если телефон потерян. Больше они не покажутся"
            )),
        );
        let copy = text_button(tr!("Copy", "Копировать"), "pill", {
            let parent = self.dialog.downgrade();
            move || {
                if let Some(parent) = parent.upgrade() {
                    parent.clipboard().set_text(&text);
                }
            }
        });
        copy.set_halign(gtk::Align::Center);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
        content.append(&list);
        content.append(&copy);
        dialog.set_extra_child(Some(&content));
        dialog.add_response("done", tr!("Done", "Готово"));
        dialog.present(Some(&self.dialog));
    }

    fn load_storage(&self) {
        let this = self.this.clone();
        request(&self.remote, HttpRemote::storage, move |result| {
            let Some(account) = this.upgrade() else { return };
            match result {
                Ok(used) => account.show_storage(&used),
                // Сервер старой версии не считает место.
                Err(RemoteError::NotFound) => account.storage.group.set_visible(false),
                Err(e) => account.storage.failed(&e, account.with(Self::load_storage)),
            }
        });
    }

    fn show_storage(&self, used: &Storage) {
        let line = |title: &str, details: &str, count: u64, size: u64| {
            let row = row(title, &details.replace("{}", &count.to_string()));
            row.add_suffix(&gtk::Label::new(Some(&format_size(size))));
            row.upcast()
        };
        let mut rows = vec![
            line(
                tr!("Attachments", "Вложения"),
                tr!("Files: {}", "Файлов: {}"),
                used.attachments_count,
                used.attachments,
            ),
            line(
                tr!("Text of notes", "Текст заметок"),
                tr!("Notes: {}", "Заметок: {}"),
                used.notes_count,
                used.text,
            ),
        ];
        if let Some(trash) = used.trash {
            rows.push(line(
                tr!("Trash", "Корзина"),
                tr!("Notes and files: {}", "Заметок и файлов: {}"),
                used.trash_count,
                trash,
            ));
        }
        self.storage.show(rows);
    }

    fn load_sessions(&self) {
        let this = self.this.clone();
        request(&self.remote, HttpRemote::sessions, move |result| {
            let Some(account) = this.upgrade() else { return };
            match result {
                Ok(list) => {
                    account.others.set_visible(list.iter().any(|s| !s.is_current));
                    account.sessions.show(list.iter().map(|s| account.session(s)).collect());
                }
                Err(e) => account.sessions.failed(&e, account.with(Self::load_sessions)),
            }
        });
    }

    fn session(&self, session: &RSession) -> gtk::Widget {
        let seen = tr!("Last access: {}", "Последний доступ: {}")
            .replace("{}", &dates::full(&session.last_seen_at));
        let current = session.is_current.then(|| tr!("Current", "Текущая").to_owned());
        let details: Vec<String> =
            [current, session.ip.clone(), Some(seen)].into_iter().flatten().collect();
        let unknown = tr!("Unknown device", "Неизвестное устройство");
        let name = if session.client.is_empty() { unknown } else { &session.client };
        let row = row(name, &details.join(" · "));
        if !session.is_current {
            let id = session.id;
            let close = self.with(move |account| account.close(Some(id)));
            let tip = tr!("Close Session", "Закрыть сессию");
            row.add_suffix(&icon_button("window-close-symbolic", tip, close));
        }
        row.upcast()
    }

    /// Закрывает сессию `id`, а без него все, кроме текущей.
    fn close(&self, id: Option<ServerId>) {
        let this = self.this.clone();
        let call = move |r: &HttpRemote| match id {
            Some(id) => r.close_session(id),
            None => r.close_other_sessions(),
        };
        request(&self.remote, call, move |result| {
            let Some(account) = this.upgrade() else { return };
            match result {
                // Её могли закрыть на другом устройстве.
                Ok(()) | Err(RemoteError::NotFound) => {}
                Err(e) => toast(&account.dialog, &message(&e)),
            }
            account.load_sessions();
        });
    }

    fn password_group(&self) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title(tr!("Change Password", "Смена пароля"))
            .description(tr!(
                "All sessions will end. You will need to log in again",
                "Все сессии закроются. Нужно будет войти снова"
            ))
            .build();
        let field = |title: &str| {
            let row = adw::PasswordEntryRow::builder().title(title).build();
            group.add(&row);
            row
        };
        let old = field(tr!("Current password", "Текущий пароль"));
        let new = field(tr!("New password", "Новый пароль"));
        let again = field(tr!("New password again", "Новый пароль ещё раз"));
        let button = gtk::Button::builder()
            .label(tr!("Change Password", "Сменить пароль"))
            .halign(gtk::Align::Center)
            .margin_top(18)
            .css_classes(["pill"])
            .build();
        group.add(&button);
        let this = self.this.clone();
        button.connect_clicked(move |button| {
            let Some(account) = this.upgrade() else { return };
            if new.text() != again.text() {
                let text = tr!("The passwords do not match", "Пароли не совпадают");
                return toast(&account.dialog, text);
            }
            button.set_sensitive(false);
            let (old, new) = (old.text().to_string(), new.text().to_string());
            let (this, button) = (this.clone(), button.clone());
            request(
                &account.remote,
                move |r| r.change_password(&old, &new),
                move |result| {
                    button.set_sensitive(true);
                    let Some(account) = this.upgrade() else { return };
                    match result {
                        Ok(()) => {
                            account.dialog.force_close();
                            (account.ended)();
                        }
                        Err(e) => toast(&account.dialog, &message(&e)),
                    }
                },
            );
        });
        group
    }
}

/// Чёрное на белом с полем: иначе сканеры не читают код в тёмной теме.
fn qr(text: &str) -> Option<gdk::Texture> {
    const SCALE: usize = 5;
    const MARGIN: usize = 4;
    let code = qrcode::QrCode::new(text).ok()?;
    let modules = code.width();
    let size = (modules + 2 * MARGIN) * SCALE;
    let colors = code.to_colors();
    let mut pixels = Vec::with_capacity(size * size * 3);
    for y in 0..size {
        for x in 0..size {
            let inside = |v: usize| (v / SCALE).checked_sub(MARGIN).filter(|v| *v < modules);
            let dark = matches!((inside(x), inside(y)), (Some(x), Some(y))
                if colors[y * modules + x] == qrcode::Color::Dark);
            pixels.extend([if dark { 0 } else { 255 }; 3]);
        }
    }
    let bytes = glib::Bytes::from_owned(pixels);
    let format = gdk::MemoryFormat::R8g8b8;
    Some(gdk::MemoryTexture::new(size as i32, size as i32, format, &bytes, size * 3).upcast())
}
