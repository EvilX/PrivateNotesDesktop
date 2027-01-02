//! Заголовок заметки: переносится на экране, но остаётся одной строкой текста.

use crate::tr;
use adw::prelude::*;
use gtk::{gdk, glib};

/// Ограничение сервера.
const MAX_LENGTH: usize = 500;
/// Дальше заголовок прокручивается, иначе он вытеснил бы текст.
const MAX_HEIGHT: i32 = 216;

const MARGIN: i32 = 16;

pub struct Title {
    root: gtk::ScrolledWindow,
    view: gtk::TextView,
}

fn one_line(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\r', '\n', '\u{2028}', '\u{2029}'], " ")
}

impl Title {
    pub fn new() -> Self {
        let name = tr!("Title", "Заголовок");
        let view = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .left_margin(MARGIN)
            .right_margin(MARGIN)
            .top_margin(12)
            .bottom_margin(2)
            .css_classes(["title-2", "note-title"])
            .build();
        view.update_property(&[gtk::accessible::Property::Label(name)]);

        let hint =
            gtk::Label::builder().label(name).can_target(false).css_classes(["dim-label"]).build();
        // Отступ слева на такие виджеты не действует.
        view.add_overlay(&hint, MARGIN, 0);

        let buffer = view.buffer();
        buffer.connect_insert_text(|buffer, at, text| {
            let room = MAX_LENGTH.saturating_sub(buffer.char_count() as usize);
            let fitting: String = one_line(text).chars().take(room).collect();
            if fitting != text {
                buffer.stop_signal_emission_by_name("insert-text");
                buffer.insert(at, &fitting);
            }
        });
        buffer.connect_changed({
            let hint = hint.clone();
            move |buffer| hint.set_visible(buffer.char_count() == 0)
        });
        // Иначе из текста заметки вставилось бы его оформление.
        view.connect_paste_clipboard(|view| {
            view.stop_signal_emission_by_name("paste-clipboard");
            let view = view.clone();
            glib::spawn_future_local(async move {
                if let Ok(Some(text)) = view.clipboard().read_text_future().await {
                    let buffer = view.buffer();
                    buffer.begin_user_action();
                    buffer.delete_selection(true, true);
                    buffer.insert_at_cursor(&text);
                    buffer.end_user_action();
                    view.scroll_mark_onscreen(&buffer.get_insert());
                }
            });
        });

        let root = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(MAX_HEIGHT)
            .hexpand(true)
            // Снаружи: отступ нужен и заголовку, который прокручивается.
            .margin_bottom(8)
            .child(&view)
            .build();
        Title { root, view }
    }

    pub fn widget(&self) -> &gtk::ScrolledWindow {
        &self.root
    }

    pub fn view(&self) -> &gtk::TextView {
        &self.view
    }

    pub fn text(&self) -> String {
        let buffer = self.view.buffer();
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), true).into()
    }

    /// Показывает заголовок из базы. Отменить это нельзя: он мог быть от другой заметки.
    pub fn set_text(&self, text: &str) {
        if self.text() != one_line(text) {
            let buffer = self.view.buffer();
            buffer.begin_irreversible_action();
            buffer.set_text(text);
            buffer.end_irreversible_action();
            buffer.place_cursor(&buffer.start_iter());
        }
    }

    pub fn connect_changed(&self, changed: impl Fn() + 'static) {
        self.view.buffer().connect_changed(move |_| changed());
    }

    /// Enter ведёт в текст.
    pub fn connect_leave(&self, leave: impl Fn() + 'static) {
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, _| {
            if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter) {
                leave();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.view.add_controller(keys);
    }
}
