//! Запуск: главное окно, если вход уже выполнен, иначе окно входа.

use crate::login::Account;
use crate::window::Window;
use crate::{APP_ID, i18n, login, tr};
use adw::prelude::*;
use gtk::glib;
use private_notes_core::store::{self, Store};
use std::path::PathBuf;
use std::rc::Rc;

pub fn data_dir() -> PathBuf {
    glib::user_data_dir().join("private-notes")
}

pub fn run() -> glib::ExitCode {
    i18n::load();
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_startup(|_| {
        let css = gtk::CssProvider::new();
        css.load_from_string(
            ".note-text { background: transparent; font-size: 11pt; }
             .note-title, .note-title:focus-within { background: none; outline: none; box-shadow: none;
                 padding: 12px 16px 4px; }
             .note-toolbar { padding: 4px 8px; }
             .note-toolbar button { min-width: 30px; min-height: 30px; padding: 2px 4px; }
             .note-toolbar separator { margin: 6px 3px; }
             .drop-left { box-shadow: inset 3px 0 @accent_bg_color; border-radius: 0; }
             .drop-right { box-shadow: inset -3px 0 @accent_bg_color; border-radius: 0; }
             .drop-above > box { box-shadow: 0 -3px @accent_bg_color; }
             .drop-below > box { box-shadow: 0 3px @accent_bg_color; }
             .drop-above:drop(active), .drop-below:drop(active) { box-shadow: none; }
             .drop-inside { box-shadow: inset 0 0 0 2px @accent_bg_color; }
             .tree-arrow { min-width: 20px; min-height: 20px; padding: 0; }",
        );
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().expect("activate приходит после открытия дисплея"),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    });
    app.connect_activate(activate);
    app.run()
}

fn activate(app: &adw::Application) {
    if let Some(window) = app.active_window().or_else(|| app.windows().into_iter().next()) {
        window.present();
        return;
    }
    match Store::open(&data_dir()) {
        Ok(store) => start(app, Rc::new(store)),
        Err(e) => show_error(app, &e),
    }
}

/// Аккаунт, которому принадлежат локальные данные.
pub fn account(store: &Store) -> Option<Account> {
    let meta = |key| store.meta(key).ok().flatten();
    Some(Account { server: meta("server")?, email: meta("email")?, user_id: meta("user_id")? })
}

pub fn start(app: &adw::Application, store: Rc<Store>) {
    match account(&store) {
        Some(account) => {
            Window::show(app, store, account, None);
        }
        None => show_login(app, store),
    }
}

fn show_login(app: &adw::Application, store: Rc<Store>) {
    let app_ = app.clone();
    let reopen = {
        let (app, store) = (app.clone(), store.clone());
        move || show_login(&app, store.clone())
    };
    login::show(app, None, Some(Rc::new(reopen)), move |server, session| {
        for (key, value) in [
            ("server", server.as_str()),
            ("email", session.email.as_str()),
            ("user_id", &session.user_id.to_string()),
        ] {
            if let Err(e) = store.set_meta(key, Some(value)) {
                show_error(&app_, &e);
                return;
            }
        }
        if let Some(account) = account(&store) {
            Window::show(&app_, store.clone(), account, Some(session.tokens));
        }
    });
}

fn show_error(app: &adw::Application, error: &store::Error) {
    let text = match error {
        store::Error::NewerSchema => tr!(
            "The notes were saved by a newer version of the app. Update it to continue",
            "Заметки сохранены более новой версией приложения. Обновите его"
        )
        .to_owned(),
        e => e.to_string(),
    };
    let dialog = adw::AlertDialog::new(
        Some(tr!("Could not open the notes", "Не удалось открыть заметки")),
        Some(&text),
    );
    dialog.add_response("close", tr!("Close", "Закрыть"));
    let window = adw::ApplicationWindow::builder().application(app).default_width(480).build();
    window.present();
    dialog.connect_response(None, {
        let window = window.clone();
        move |_, _| window.close()
    });
    dialog.present(Some(&window));
}
