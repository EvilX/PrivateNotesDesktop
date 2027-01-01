//! Окно входа.

use crate::dialogs::ask;
use crate::i18n::lang;
use crate::{settings, tr};
use adw::prelude::*;
use gtk::{gio, glib};
use private_notes_core::http::{Credentials, LoginError, Session, is_insecure, login, server_urls};
use std::cell::Cell;
use std::rc::Rc;

/// Аккаунт, в который нужно войти снова.
#[derive(Clone)]
pub struct Account {
    pub server: String,
    pub email: String,
    pub user_id: String,
}

pub fn login_message(error: &LoginError) -> String {
    match error {
        LoginError::BadAddress => tr!(
            "Check the server address, for example https://notes.example.com",
            "Проверьте адрес сервера, например https://notes.example.com"
        )
        .into(),
        LoginError::NotAServer => tr!(
            "There is no Private Notes server at this address",
            "По этому адресу нет сервера Private Notes"
        )
        .into(),
        LoginError::Offline => tr!(
            "Could not connect to the server. Check the address and the network",
            "Не удалось подключиться к серверу. Проверьте адрес и сеть"
        )
        .into(),
        LoginError::Rejected { code, detail } if code == "throttled" => tr!(
            "Too many attempts. Try again in {} s",
            "Слишком много попыток. Повторите через {} с"
        )
        .replace("{}", detail),
        LoginError::Rejected { detail, .. } => detail.clone(),
    }
}

/// Показывает окно и вызывает `done` с адресом сервера и сессией. При повторном
/// входе (`expired`) годится только тот же аккаунт. `reopen` открывает такое же окно
/// на другом языке; без него настроек в окне нет.
pub fn show(
    app: &adw::Application,
    expired: Option<Account>,
    reopen: Option<Rc<dyn Fn()>>,
    done: impl Fn(String, Session) + 'static,
) -> adw::ApplicationWindow {
    let server = adw::EntryRow::builder()
        .title(tr!("Server address", "Адрес сервера"))
        .input_purpose(gtk::InputPurpose::Url)
        .build();
    let email =
        adw::EntryRow::builder().title("Email").input_purpose(gtk::InputPurpose::Email).build();
    let password = adw::PasswordEntryRow::builder().title(tr!("Password", "Пароль")).build();
    let fields = adw::PreferencesGroup::new();
    fields.add(&server);
    fields.add(&email);
    fields.add(&password);
    let code = adw::EntryRow::builder()
        .title(tr!("Code from the app or a recovery code", "Код из приложения или резервный код"))
        .visible(false)
        .build();
    fields.add(&code);

    let message = |class: &str| {
        gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .visible(false)
            .css_classes([class])
            .build()
    };
    let error = message("error");
    let insecure = message("warning");
    insecure.set_label(tr!(
        "The connection is not encrypted: the password and notes can be intercepted",
        "Соединение не защищено: пароль и заметки можно перехватить"
    ));

    let spinner = gtk::Spinner::builder().visible(false).build();
    let button_content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    button_content.set_halign(gtk::Align::Center);
    button_content.append(&spinner);
    button_content.append(&gtk::Label::new(Some(tr!("Log In", "Войти"))));
    let button = gtk::Button::builder()
        .child(&button_content)
        .halign(gtk::Align::Center)
        .css_classes(["suggested-action", "pill"])
        .build();

    let form = gtk::Box::new(gtk::Orientation::Vertical, 18);
    form.append(&fields);
    form.append(&insecure);
    form.append(&error);
    form.append(&button);
    let page = adw::StatusPage::builder()
        .icon_name(crate::APP_ID)
        .title("Private Notes")
        .child(&adw::Clamp::builder().maximum_size(420).child(&form).build())
        .build();
    if let Some(account) = &expired {
        page.set_description(Some(tr!(
            "The session has ended. Log in again, your notes are still here",
            "Сессия закончилась. Войдите снова, заметки на месте"
        )));
        server.set_text(&account.server);
        email.set_text(&account.email);
        server.set_sensitive(false);
        email.set_sensitive(false);
    }

    let view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    view.add_top_bar(&header);
    view.set_content(Some(&page));
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Private Notes")
        .default_width(480)
        .default_height(720)
        .content(&view)
        .build();

    if let Some(reopen) = reopen {
        let button = gtk::Button::builder()
            .icon_name("emblem-system-symbolic")
            .tooltip_text(tr!("Settings", "Настройки"))
            .build();
        let window = window.downgrade();
        button.connect_clicked(move |_| {
            let Some(parent) = window.upgrade() else { return };
            let (window, reopen) = (window.clone(), reopen.clone());
            settings::show(&parent, None, move || {
                reopen();
                if let Some(window) = window.upgrade() {
                    window.close();
                }
            });
        });
        header.pack_start(&button);
    }

    server.connect_changed({
        let insecure = insecure.clone();
        move |server| {
            let urls = server_urls(&server.text()).unwrap_or_default();
            insecure.set_visible(urls.iter().any(|url| is_insecure(url)));
        }
    });

    // Согласие вернуть аккаунт, который ждёт удаления. Для другого не действует.
    let restore = Rc::new(Cell::new(false));
    email.connect_changed({
        let restore = restore.clone();
        move |_| restore.set(false)
    });
    let submit = {
        let code = code.clone();
        let (window, server, email, password, button) =
            (window.clone(), server.clone(), email.clone(), password.clone(), button.clone());
        let done = Rc::new(done);
        move || {
            if !fields.is_sensitive() {
                return;
            }
            let address = server.text().to_string();
            let user = Credentials {
                email: email.text().into(),
                password: password.text().into(),
                code: if code.is_visible() { code.text().into() } else { String::new() },
                restore: restore.get(),
            };
            if user.email.trim().is_empty() || user.password.is_empty() {
                error.set_label(tr!("Enter the email and password", "Введите email и пароль"));
                error.set_visible(true);
                return;
            }
            let busy = {
                let (fields, button, spinner) = (fields.clone(), button.clone(), spinner.clone());
                move |busy: bool| {
                    fields.set_sensitive(!busy);
                    button.set_sensitive(!busy);
                    spinner.set_visible(busy);
                    spinner.set_spinning(busy);
                }
            };
            busy(true);
            error.set_visible(false);
            let (code, restore, button) = (code.clone(), restore.clone(), button.clone());
            let (window, error, password, done, expired) =
                (window.clone(), error.clone(), password.clone(), done.clone(), expired.clone());
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(move || login(&address, &user, lang()))
                    .await
                    .unwrap_or(Err(LoginError::Offline));
                busy(false);
                let message = match result {
                    Ok((base, session)) => {
                        let same = expired.is_none_or(|a| a.user_id == session.user_id.to_string());
                        if same {
                            done(base, session);
                            window.close();
                            return;
                        }
                        tr!("This is a different account", "Это другой аккаунт").to_owned()
                    }
                    Err(LoginError::Rejected { code: reason, .. })
                        if reason == "two_factor_required" && !code.is_visible() =>
                    {
                        code.set_visible(true);
                        code.grab_focus();
                        return;
                    }
                    Err(LoginError::Rejected { code: reason, .. })
                        if reason == "account_pending_deletion" && !restore.get() =>
                    {
                        ask(
                            &window,
                            tr!("Restore the Account?", "Вернуть аккаунт?"),
                            tr!(
                                "It is scheduled for deletion. Restoring it cancels the deletion",
                                "Он ожидает удаления. Если его вернуть, удаление отменится"
                            ),
                            tr!("Restore Account", "Вернуть аккаунт"),
                            move || {
                                restore.set(true);
                                button.emit_clicked();
                            },
                        );
                        return;
                    }
                    Err(e) => login_message(&e),
                };
                error.set_label(&message);
                error.set_visible(true);
                if code.is_visible() {
                    code.grab_focus();
                } else {
                    password.grab_focus();
                }
            });
        }
    };
    let submit = Rc::new(submit);
    for row in [server.upcast_ref::<adw::EntryRow>(), &email, password.upcast_ref(), &code] {
        let submit = submit.clone();
        row.connect_entry_activated(move |_| submit());
    }
    button.connect_clicked(move |_| submit());
    window.present();
    window
}
