//! Запуск: главное окно, если вход уже выполнен, иначе окно входа.

use crate::login::Account;
use crate::window::Window;
use crate::{APP_ID, files, i18n, login, palette, tr};
use adw::prelude::*;
use gtk::glib;
use private_notes_core::store::{self, Store};
use std::path::PathBuf;
use std::rc::Rc;

pub fn data_dir() -> PathBuf {
    glib::user_data_dir().join("private-notes")
}

pub fn run() -> glib::ExitCode {
    gtk::gio::resources_register_include!("app.gresource")
        .expect("ресурсы собраны вместе с программой");
    i18n::load();
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_startup(|_| {
        styles();
        palette::load();
    });
    app.connect_activate(activate);
    app.run()
}

pub fn styles() {
    let css = gtk::CssProvider::new();
    css.load_from_string(
            ".note-text { background: transparent; }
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
             .themes { margin: 9px; }
             .themes checkbutton { min-width: 44px; min-height: 44px; padding: 1px; border-radius: 9999px;
                 background-clip: content-box; box-shadow: inset 0 0 0 1px @borders; }
             .themes checkbutton:checked { box-shadow: inset 0 0 0 2px @accent_bg_color; }
             .themes .system { background-image: linear-gradient(to bottom right, #fff 49.99%, #202020 50.01%); }
             .themes .light { background-color: #fff; }
             .themes .dark { background-color: #202020; }
             .themes radio { min-width: 12px; min-height: 12px; padding: 2px; border: none;
                 background: none; box-shadow: none; -gtk-icon-source: none;
                 transform: translate(27px, 14px); }
             .themes radio:checked { -gtk-icon-source: -gtk-icontheme('object-select-symbolic');
                 background-color: @accent_bg_color; color: @accent_fg_color; }
             .zoom { margin: 3px 9px; }
             .palettes { background: none; }
             .palettes > flowboxchild { padding: 2px; border-radius: 14px; background: none;
                 border: 2px solid transparent; }
             .palettes > flowboxchild:hover { border-color: alpha(currentColor, 0.2); }
             .palettes > flowboxchild:selected { border-color: @accent_bg_color; }
             .palette { padding: 12px; border-radius: 10px;
                 box-shadow: inset 0 0 0 1px alpha(currentColor, 0.12); }
             .palette .swatch { min-height: 16px; border-radius: 5px; }
             .palette-check { min-width: 20px; min-height: 20px; border-radius: 10px; opacity: 0;
                 background: @accent_bg_color; color: @accent_fg_color; -gtk-icon-size: 14px; }
             flowboxchild:selected .palette-check { opacity: 1; }
             .quick-cover { background: @window_bg_color; }
             .note-actions { min-width: 24px; min-height: 24px; padding: 0; }
             .colors { padding: 6px; }
             .colors button { min-width: 34px; min-height: 34px; padding: 0; border-radius: 9999px; }
             .colors button:checked { background: none; box-shadow: inset 0 0 0 2px @accent_bg_color; }
             .tree-arrow { min-width: 20px; min-height: 20px; padding: 0; }",
        );
    gtk::style_context_add_provider_for_display(
        &gtk::gdk::Display::default().expect("activate приходит после открытия дисплея"),
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

fn activate(app: &adw::Application) {
    if let Some(window) = app.active_window().or_else(|| app.windows().into_iter().next()) {
        window.present();
        return;
    }
    files::forget_opened();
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

pub fn show_error(app: &adw::Application, error: &store::Error) {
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
