//! Общее для окон, которые работают прямо с сервером, минуя локальную базу.

use crate::tr;
use adw::prelude::*;
use gtk::{gio, glib};
use private_notes_core::http::HttpRemote;
use private_notes_core::remote::RemoteError;
use std::cell::RefCell;

pub fn message(error: &RemoteError) -> String {
    match error {
        RemoteError::Offline => {
            tr!("Could not connect to the server", "Не удалось подключиться к серверу").into()
        }
        RemoteError::RetryAfter(delay) => tr!(
            "Too many attempts. Try again in {} s",
            "Слишком много попыток. Повторите через {} с"
        )
        .replace("{}", &delay.as_secs().to_string()),
        RemoteError::SessionExpired => {
            tr!("The session has ended. Log in again", "Сессия закончилась. Войдите снова").into()
        }
        RemoteError::NotFound => {
            tr!("It is no longer on the server", "На сервере этого уже нет").into()
        }
        RemoteError::VersionConflict => tr!("Error", "Ошибка").into(),
        RemoteError::Rejected { detail, .. } => detail.clone(),
    }
}

/// Выполняет запрос в другом потоке и отдаёт ответ в поток интерфейса.
pub fn request<T: Send + 'static>(
    remote: &HttpRemote,
    call: impl FnOnce(&HttpRemote) -> Result<T, RemoteError> + Send + 'static,
    done: impl FnOnce(Result<T, RemoteError>) + 'static,
) {
    let remote = remote.clone();
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || call(&remote)).await;
        done(result.unwrap_or(Err(RemoteError::Offline)));
    });
}

pub fn toast(dialog: &adw::PreferencesDialog, text: &str) {
    dialog.add_toast(adw::Toast::new(&glib::markup_escape_text(text)));
}

/// Строка без разметки: имена файлов и устройств приходят с сервера.
pub fn row(title: &str, subtitle: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().use_markup(false).build();
    row.set_title(title);
    row.set_subtitle(subtitle);
    row
}

pub fn icon_button(icon: &str, tip: &str, action: impl Fn() + 'static) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tip)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(tip)]);
    button.connect_clicked(move |_| action());
    button
}

pub fn text_button(text: &str, class: &str, action: impl Fn() + 'static) -> gtk::Button {
    let button = gtk::Button::builder().label(text).valign(gtk::Align::Center).build();
    if !class.is_empty() {
        button.add_css_class(class);
    }
    button.connect_clicked(move |_| action());
    button
}

/// Группа, строки которой приходят с сервера.
pub struct Rows {
    pub group: adw::PreferencesGroup,
    rows: RefCell<Vec<gtk::Widget>>,
}

impl Rows {
    pub fn new(title: &str) -> Self {
        let group = adw::PreferencesGroup::builder().title(title).build();
        let rows = Rows { group, rows: RefCell::default() };
        let spinner = gtk::Spinner::builder().spinning(true).build();
        let loading = row(tr!("Loading…", "Загрузка…"), "");
        loading.add_suffix(&spinner);
        rows.show(vec![loading.upcast()]);
        rows
    }

    pub fn show(&self, new: Vec<gtk::Widget>) {
        for old in self.rows.borrow_mut().drain(..) {
            self.group.remove(&old);
        }
        new.iter().for_each(|row| self.group.add(row));
        *self.rows.borrow_mut() = new;
    }

    pub fn failed(&self, error: &RemoteError, retry: impl Fn() + 'static) {
        let row = row(&message(error), "");
        row.add_suffix(&text_button(tr!("Try Again", "Повторить"), "", retry));
        self.show(vec![row.upcast()]);
    }
}
