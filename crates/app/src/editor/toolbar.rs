//! Кнопки оформления.

use super::Editor;
use super::buffer::{RichBuffer, heading_scale};
use super::color_button::{ColorButton, Target};
use crate::tr;
use gtk::pango;
use gtk::prelude::*;
use private_notes_core::markdown::Kind;
use std::cell::Cell;
use std::rc::{Rc, Weak};

pub struct Toolbar {
    root: gtk::ScrolledWindow,
    kinds: gtk::DropDown,
    styles: [gtk::ToggleButton; 4],
    /// Цвет текста и фон под ним.
    pub colors: [Rc<ColorButton>; 2],
    /// Маркированный, нумерованный, чекбоксы, цитата.
    blocks: [gtk::ToggleButton; 4],
    markdown: gtk::ToggleButton,
    table: gtk::ToggleButton,
    /// Всё, чему нечего делать в исходнике.
    formatting: Vec<gtk::Widget>,
    /// Кнопки меняет сам редактор, а не пользователь.
    updating: Rc<Cell<bool>>,
}

/// Более мелкие заголовки из чужих заметок сохраняются, но выбрать их нельзя.
const HEADINGS: u32 = 5;

fn kind_of(index: u32) -> Kind {
    match index {
        0 => Kind::Paragraph,
        i if i <= HEADINGS => Kind::Heading(i as u8),
        _ => Kind::Code { lang: String::new() },
    }
}

/// Пункты меню выглядят так же, как абзацы этого вида в тексте.
fn preview(kinds: &gtk::DropDown) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let kinds = kinds.downgrade();
    factory.connect_setup(move |_, item| {
        let (Some(item), Some(kinds)) = (item.downcast_ref::<gtk::ListItem>(), kinds.upgrade())
        else {
            return;
        };
        let label = gtk::Label::builder().xalign(0.0).hexpand(true).build();
        let check = gtk::Image::from_icon_name("object-select-symbolic");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.append(&label);
        row.append(&check);
        item.set_child(Some(&row));
        let mark = {
            let (kinds, item) = (kinds.downgrade(), item.downgrade());
            move || {
                if let (Some(kinds), Some(item)) = (kinds.upgrade(), item.upgrade()) {
                    let on = kinds.selected() == item.position();
                    check.set_opacity(if on { 1.0 } else { 0.0 });
                }
            }
        };
        item.connect_position_notify({
            let mark = mark.clone();
            move |_| mark()
        });
        kinds.connect_selected_notify(move |_| mark());
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let label = item.child().and_then(|row| row.first_child()).and_downcast::<gtk::Label>();
        let name = item.item().and_downcast::<gtk::StringObject>();
        let (Some(label), Some(name)) = (label, name) else { return };
        label.set_label(&name.string());
        let style = pango::AttrList::new();
        match kind_of(item.position()) {
            Kind::Heading(level) => {
                style.insert(pango::AttrFloat::new_scale(heading_scale(level)));
                style.insert(pango::AttrInt::new_weight(pango::Weight::Bold));
            }
            Kind::Code { .. } => style.insert(pango::AttrString::new_family("monospace")),
            _ => {}
        }
        label.set_attributes(Some(&style));
    });
    factory
}

fn item(number: Option<u64>, checked: Option<bool>) -> Kind {
    Kind::Item { level: 0, number, checked }
}

impl Toolbar {
    pub fn new(editor: Weak<Editor>) -> Self {
        let updating = Rc::new(Cell::new(false));
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        bar.add_css_class("note-toolbar");

        let markdown = gtk::ToggleButton::builder()
            .label("M↓")
            .focus_on_click(false)
            .css_classes(["flat"])
            .build();
        markdown.connect_toggled({
            let (editor, updating) = (editor.clone(), updating.clone());
            move |button| {
                if let Some(editor) = editor.upgrade()
                    && !updating.get()
                {
                    editor.set_markdown(button.is_active());
                }
            }
        });
        bar.append(&markdown);

        let mut names = vec![tr!("Text", "Текст").to_owned()];
        names.extend((1..=HEADINGS).map(|i| format!("{} {i}", tr!("Heading", "Заголовок"))));
        names.push(tr!("Code Block", "Блок кода").into());
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let kinds = gtk::DropDown::from_strings(&names);
        kinds.set_list_factory(Some(&preview(&kinds)));
        kinds.set_tooltip_text(Some(tr!("Paragraph Style", "Вид абзаца")));
        kinds.connect_selected_notify({
            let (editor, updating) = (editor.clone(), updating.clone());
            move |kinds| {
                if let Some(editor) = editor.upgrade()
                    && !updating.get()
                {
                    editor.active().set_kind(&kind_of(kinds.selected()));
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
                    action(&editor.active(), button.is_active());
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
        let colors = [Target::Ink, Target::Marker].map(|t| ColorButton::new(t, editor.clone()));
        colors.iter().for_each(|b| bar.append(b.widget()));
        bar.append(&separator());
        blocks.iter().for_each(|b| bar.append(b));
        let table = gtk::ToggleButton::builder()
            .icon_name("notes-table-symbolic")
            .tooltip_text(tr!("Table", "Таблица"))
            .focus_on_click(false)
            .css_classes(["flat"])
            .build();
        table.update_property(&[gtk::accessible::Property::Label(tr!("Table", "Таблица"))]);
        let shown = editor.clone();
        table.connect_toggled(move |_| {
            if let Some(editor) = shown.upgrade() {
                editor.show_table_bar();
                editor.focus_text();
            }
        });
        bar.append(&table);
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
            button
        };
        button("insert-link-symbolic", tr!("Link (Ctrl+K)", "Ссылка (Ctrl+K)"), Editor::ask_link);
        let inserts = [
            button("insert-image-symbolic", tr!("Image", "Картинка"), Editor::choose_image),
            button(
                "mail-attachment-symbolic",
                tr!("Attach Files", "Прикрепить файлы"),
                Editor::attach_files,
            ),
        ];
        bar.append(&separator());
        button("edit-undo-symbolic", tr!("Undo (Ctrl+Z)", "Отменить (Ctrl+Z)"), Editor::undo);
        button(
            "edit-redo-symbolic",
            tr!("Redo (Ctrl+Shift+Z)", "Повторить (Ctrl+Shift+Z)"),
            Editor::redo,
        );

        let kept = |widget: &gtk::Widget| {
            widget == markdown.upcast_ref::<gtk::Widget>()
                || inserts.iter().any(|b| widget == b.upcast_ref::<gtk::Widget>())
        };
        let formatting = std::iter::successors(bar.first_child(), |w| w.next_sibling())
            .filter(|widget| !kept(widget))
            .collect();

        // В узком окне панель прокручивается, а не растягивает его.
        let root = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::External)
            .child(&bar)
            .build();
        let toolbar =
            Toolbar { root, kinds, styles, colors, blocks, markdown, table, formatting, updating };
        toolbar.set_markdown(false);
        toolbar
    }

    /// Показывает, что открыт исходник: оформлять в нём нечего.
    pub fn set_markdown(&self, on: bool) {
        self.updating.set(true);
        self.markdown.set_active(on);
        self.updating.set(false);
        let tip = if on {
            tr!("Back to Formatted Text", "Вернуться к оформлению")
        } else {
            tr!("Switch to Markdown", "Переключить на Markdown")
        };
        self.markdown.set_tooltip_text(Some(tip));
        self.markdown.update_property(&[gtk::accessible::Property::Label(tip)]);
        self.formatting.iter().for_each(|widget| widget.set_visible(!on));
    }

    /// Нажата ли кнопка инструментов таблицы.
    pub fn wants_table(&self) -> bool {
        self.table.is_active()
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    /// Показывает оформление под курсором.
    pub fn update(&self, rich: &RichBuffer) {
        self.updating.set(true);
        let kind = rich.current_kind();
        // В ячейке бывает только обычный абзац.
        self.kinds.set_sensitive(!rich.is_cell());
        self.blocks.iter().for_each(|button| button.set_sensitive(!rich.is_cell()));
        self.kinds.set_selected(match &kind {
            Kind::Heading(level) => (*level as u32).min(HEADINGS),
            Kind::Code { .. } | Kind::Raw => HEADINGS + 1,
            _ => 0,
        });
        let style = rich.current_style();
        for (button, on) in
            self.styles.iter().zip([style.bold, style.italic, style.strike, style.code])
        {
            button.set_active(on);
        }
        self.colors[0].update(style.ink);
        self.colors[1].update(style.marker);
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
