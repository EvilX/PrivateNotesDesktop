//! Строка со ссылкой под курсором: открыть, изменить, убрать.

use super::{ATTACHMENT, Editor};
use crate::online::icon_button;
use crate::tr;
use gtk::pango;
use gtk::prelude::*;
use std::rc::Weak;

pub struct LinkBar {
    root: gtk::Box,
    open: gtk::Button,
    label: gtk::Label,
}

impl LinkBar {
    pub fn new(editor: Weak<Editor>) -> Self {
        let run = |action: fn(&Editor)| {
            let editor = editor.clone();
            move || {
                if let Some(editor) = editor.upgrade() {
                    action(&editor);
                }
            }
        };
        let label = gtk::Label::builder().ellipsize(pango::EllipsizeMode::End).xalign(0.0).build();
        let open = gtk::Button::builder()
            .child(&label)
            .hexpand(true)
            .focus_on_click(false)
            .css_classes(["flat", "link-open"])
            .build();
        let follow = run(|editor| {
            if let Some(url) = editor.active().current_link() {
                editor.follow_link(&url);
            }
        });
        open.connect_clicked(move |_| follow());
        let edit = tr!("Edit Link", "Изменить ссылку");
        let remove = tr!("Remove Link", "Убрать ссылку");
        let edit = icon_button("document-edit-symbolic", edit, run(Editor::ask_link));
        let remove = icon_button(
            "edit-clear-symbolic",
            remove,
            run(|editor| {
                editor.active().set_link("");
                editor.update_bars();
                editor.focus_text();
            }),
        );
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        root.add_css_class("note-toolbar");
        root.add_css_class("link-bar");
        root.append(&open);
        for button in [&edit, &remove] {
            button.set_focus_on_click(false);
            root.append(button);
        }
        root.set_visible(false);
        LinkBar { root, open, label }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    pub fn update(&self, url: Option<&str>) {
        if let Some(url) = url {
            let file = url.starts_with(ATTACHMENT);
            let text = if file { tr!("Open File", "Открыть файл") } else { url };
            self.label.set_label(text);
            self.open.update_property(&[gtk::accessible::Property::Label(text)]);
        }
        self.root.set_visible(url.is_some());
    }
}
