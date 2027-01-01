//! Кнопки оформления.

use super::Editor;
use super::buffer::RichBuffer;
use crate::tr;
use gtk::prelude::*;
use private_notes_core::markdown::Kind;
use std::cell::Cell;
use std::rc::{Rc, Weak};

pub struct Toolbar {
    root: gtk::ScrolledWindow,
    kinds: gtk::DropDown,
    styles: [gtk::ToggleButton; 4],
    /// Маркированный, нумерованный, чекбоксы, цитата.
    blocks: [gtk::ToggleButton; 4],
    /// Кнопки меняет сам редактор, а не пользователь.
    updating: Rc<Cell<bool>>,
}

const HEADINGS: u32 = 6;

fn kind_of(index: u32) -> Kind {
    match index {
        0 => Kind::Paragraph,
        i if i <= HEADINGS => Kind::Heading(i as u8),
        _ => Kind::Code { lang: String::new() },
    }
}

fn item(number: Option<u64>, checked: Option<bool>) -> Kind {
    Kind::Item { level: 0, number, checked }
}

impl Toolbar {
    pub fn new(editor: Weak<Editor>) -> Self {
        let updating = Rc::new(Cell::new(false));
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        bar.add_css_class("note-toolbar");

        let mut names = vec![tr!("Text", "Текст").to_owned()];
        names.extend((1..=HEADINGS).map(|i| format!("{} {i}", tr!("Heading", "Заголовок"))));
        names.push(tr!("Code Block", "Блок кода").into());
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let kinds = gtk::DropDown::from_strings(&names);
        kinds.set_tooltip_text(Some(tr!("Paragraph Style", "Вид абзаца")));
        kinds.connect_selected_notify({
            let (editor, updating) = (editor.clone(), updating.clone());
            move |kinds| {
                if let Some(editor) = editor.upgrade()
                    && !updating.get()
                {
                    editor.rich().set_kind(&kind_of(kinds.selected()));
                    editor.focus_text();
                }
            }
        });
        bar.append(&kinds);

        let separator = || gtk::Separator::new(gtk::Orientation::Vertical);
        let toggle = |label: Result<&str, &str>, tip: &str, action: fn(&RichBuffer, bool)| {
            let button = gtk::ToggleButton::builder()
                .tooltip_text(tip)
                .focus_on_click(false)
                .css_classes(["flat"])
                .build();
            match label {
                Ok(icon) => button.set_icon_name(icon),
                Err(text) => button.set_label(text),
            }
            button.update_property(&[gtk::accessible::Property::Label(tip)]);
            let (editor, updating) = (editor.clone(), updating.clone());
            button.connect_toggled(move |button| {
                if let Some(editor) = editor.upgrade()
                    && !updating.get()
                {
                    action(editor.rich(), button.is_active());
                    editor.focus_text();
                }
            });
            button
        };
        let styles = [
            toggle(
                Ok("format-text-bold-symbolic"),
                tr!("Bold (Ctrl+B)", "Жирный (Ctrl+B)"),
                |r, _| r.toggle_style(|s| &mut s.bold),
            ),
            toggle(
                Ok("format-text-italic-symbolic"),
                tr!("Italic (Ctrl+I)", "Курсив (Ctrl+I)"),
                |r, _| r.toggle_style(|s| &mut s.italic),
            ),
            toggle(
                Ok("format-text-strikethrough-symbolic"),
                tr!("Strikethrough", "Зачёркнутый"),
                |r, _| r.toggle_style(|s| &mut s.strike),
            ),
            toggle(Err("‹›"), tr!("Code", "Код"), |r, _| r.toggle_style(|s| &mut s.code)),
        ];
        fn set(rich: &RichBuffer, on: bool, kind: Kind) {
            rich.set_kind(if on { &kind } else { &Kind::Paragraph });
        }
        let blocks = [
            toggle(
                Ok("view-list-bullet-symbolic"),
                tr!("Bulleted List", "Список"),
                |r, on| set(r, on, item(None, None)),
            ),
            toggle(
                Ok("view-list-ordered-symbolic"),
                tr!("Numbered List", "Нумерованный список"),
                |r, on| set(r, on, item(Some(1), None)),
            ),
            toggle(
                Ok("checkbox-checked-symbolic"),
                tr!("Checklist", "Список дел"),
                |r, on| set(r, on, item(None, Some(false))),
            ),
            toggle(Err("❝"), tr!("Quote", "Цитата"), |r, on| set(r, on, Kind::Quote)),
        ];
        bar.append(&separator());
        styles.iter().for_each(|b| bar.append(b));
        bar.append(&separator());
        blocks.iter().for_each(|b| bar.append(b));
        bar.append(&separator());

        let button = |icon: &str, tip: &str, action: fn(&Editor)| {
            let button = gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(tip)
                .focus_on_click(false)
                .css_classes(["flat"])
                .build();
            button.update_property(&[gtk::accessible::Property::Label(tip)]);
            let editor = editor.clone();
            button.connect_clicked(move |_| {
                if let Some(editor) = editor.upgrade() {
                    action(&editor);
                }
            });
            bar.append(&button);
        };
        button("insert-link-symbolic", tr!("Link (Ctrl+K)", "Ссылка (Ctrl+K)"), Editor::ask_link);
        button("insert-image-symbolic", tr!("Image", "Картинка"), Editor::choose_image);
        bar.append(&separator());
        button("edit-undo-symbolic", tr!("Undo (Ctrl+Z)", "Отменить (Ctrl+Z)"), Editor::undo);
        button(
            "edit-redo-symbolic",
            tr!("Redo (Ctrl+Shift+Z)", "Повторить (Ctrl+Shift+Z)"),
            Editor::redo,
        );

        // В узком окне панель прокручивается, а не растягивает его.
        let root = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::External)
            .child(&bar)
            .build();
        Toolbar { root, kinds, styles, blocks, updating }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    /// Показывает оформление под курсором.
    pub fn update(&self, rich: &RichBuffer) {
        self.updating.set(true);
        let kind = rich.current_kind();
        self.kinds.set_selected(match &kind {
            Kind::Heading(level) => *level as u32,
            Kind::Code { .. } | Kind::Raw => HEADINGS + 1,
            _ => 0,
        });
        let style = rich.current_style();
        for (button, on) in
            self.styles.iter().zip([style.bold, style.italic, style.strike, style.code])
        {
            button.set_active(on);
        }
        let (mut bullet, mut number, mut check) = (false, false, false);
        if let Kind::Item { number: n, checked, .. } = &kind {
            check = checked.is_some();
            number = n.is_some() && !check;
            bullet = !number && !check;
        }
        for (button, on) in self.blocks.iter().zip([bullet, number, check, kind == Kind::Quote]) {
            button.set_active(on);
        }
        self.updating.set(false);
    }
}
