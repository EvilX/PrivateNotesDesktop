//! Инструменты таблицы под панелью редактора.

use super::color_button::{ColorButton, Target};
use super::table::TableCommand;
use super::{Editor, TableState};
use crate::tr;
use gtk::prelude::*;
use private_notes_core::markdown::Align;
use std::cell::Cell;
use std::rc::{Rc, Weak};

const ROWS: i32 = 8;
const COLUMNS: i32 = 6;

pub struct TableBar {
    root: gtk::ScrolledWindow,
    insert: gtk::MenuButton,
    buttons: Vec<(TableCommand, gtk::Widget)>,
    pub color: Rc<ColorButton>,
    /// Кнопки меняет сам редактор, а не пользователь.
    updating: Rc<Cell<bool>>,
}

impl TableBar {
    pub fn new(editor: Weak<Editor>) -> Self {
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        bar.add_css_class("note-toolbar");
        bar.add_css_class("table-toolbar");
        bar.update_property(&[gtk::accessible::Property::Label(tr!("Table", "Таблица"))]);

        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        content.append(&gtk::Image::from_icon_name("notes-table-symbolic"));
        content.append(&gtk::Label::new(Some(tr!("Insert Table", "Вставить таблицу"))));
        let insert = gtk::MenuButton::builder()
            .child(&content)
            .focus_on_click(false)
            .popover(&size_picker(editor.clone()))
            .css_classes(["flat"])
            .build();
        bar.append(&insert);

        let updating = Rc::new(Cell::new(false));
        let mut buttons = Vec::new();
        let color = ColorButton::new(Target::Cell, editor.clone());
        use TableCommand::*;
        for group in [
            &[
                (RowAbove, "notes-row-above", tr!("Insert Row Above", "Вставить строку выше")),
                (RowBelow, "notes-row-below", tr!("Insert Row Below", "Вставить строку ниже")),
                (RowUp, "go-up", tr!("Move Row Up", "Переместить строку вверх")),
                (RowDown, "go-down", tr!("Move Row Down", "Переместить строку вниз")),
                (RowDelete, "notes-row-delete", tr!("Delete Row", "Удалить строку")),
            ][..],
            &[
                (
                    ColumnLeft,
                    "notes-column-left",
                    tr!("Insert Column Left", "Вставить столбец слева"),
                ),
                (
                    ColumnRight,
                    "notes-column-right",
                    tr!("Insert Column Right", "Вставить столбец справа"),
                ),
                (ColumnBack, "go-previous", tr!("Move Column Left", "Переместить столбец влево")),
                (ColumnForward, "go-next", tr!("Move Column Right", "Переместить столбец вправо")),
                (ColumnDelete, "notes-column-delete", tr!("Delete Column", "Удалить столбец")),
            ],
            &[
                (
                    Align(self::Align::Left),
                    "format-justify-left",
                    tr!("Align Left", "Выровнять по левому краю"),
                ),
                (
                    Align(self::Align::Center),
                    "format-justify-center",
                    tr!("Align Center", "Выровнять по центру"),
                ),
                (
                    Align(self::Align::Right),
                    "format-justify-right",
                    tr!("Align Right", "Выровнять по правому краю"),
                ),
            ],
            &[(Delete, "notes-table-delete", tr!("Delete Table", "Удалить таблицу"))],
        ] {
            bar.append(&gtk::Separator::new(gtk::Orientation::Vertical));
            if group.iter().any(|(command, ..)| *command == Delete) {
                bar.append(color.widget());
                bar.append(&gtk::Separator::new(gtk::Orientation::Vertical));
            }
            for (command, icon, tip) in group {
                let command = *command;
                let (editor, updating) = (editor.clone(), updating.clone());
                let run = move || {
                    if let Some(editor) = editor.upgrade()
                        && !updating.get()
                    {
                        editor.run_table(command);
                        editor.focus_text();
                    }
                };
                let button: gtk::Button = if matches!(command, Align(_)) {
                    let button = gtk::ToggleButton::new();
                    button.connect_toggled(move |_| run());
                    button.upcast()
                } else {
                    let button = gtk::Button::new();
                    button.connect_clicked(move |_| run());
                    button
                };
                button.set_icon_name(&format!("{icon}-symbolic"));
                button.set_tooltip_text(Some(tip));
                button.set_focus_on_click(false);
                button.add_css_class("flat");
                button.update_property(&[gtk::accessible::Property::Label(tip)]);
                bar.append(&button);
                buttons.push((command, button.upcast()));
            }
        }
        let root = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::External)
            .child(&bar)
            .visible(false)
            .build();
        let bar = TableBar { root, insert, buttons, color, updating };
        bar.update(None);
        bar
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    /// `None` — курсор не в таблице.
    pub fn update(&self, state: Option<TableState>) {
        self.updating.set(true);
        self.insert.set_sensitive(state.is_none());
        self.color.widget().set_sensitive(state.is_some());
        self.color.update(state.and_then(|s| s.color));
        for (command, button) in &self.buttons {
            button.set_sensitive(state.is_some_and(|s| match command {
                TableCommand::RowUp => s.row > 0,
                TableCommand::RowDown => s.row + 1 < s.rows,
                TableCommand::ColumnBack => s.column > 0,
                TableCommand::ColumnForward => s.column + 1 < s.columns,
                _ => true,
            }));
            if let (TableCommand::Align(align), Some(toggle)) =
                (command, button.downcast_ref::<gtk::ToggleButton>())
            {
                toggle.set_active(state.is_some_and(|s| s.align == *align));
            }
        }
        self.updating.set(false);
    }
}

/// Сетка: размер новой таблицы показывают мышью или стрелками.
fn size_picker(editor: Weak<Editor>) -> gtk::Popover {
    let grid = gtk::Grid::builder().css_classes(["table-sizes"]).build();
    let label = gtk::Label::new(None);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.append(&grid);
    content.append(&label);
    let popover = gtk::Popover::builder().child(&content).build();
    let choose = {
        let (grid, label) = (grid.downgrade(), label.downgrade());
        move |rows: i32, columns: i32| {
            let (Some(grid), Some(label)) = (grid.upgrade(), label.upgrade()) else { return };
            for (row, column) in (0..ROWS).flat_map(|row| (0..COLUMNS).map(move |c| (row, c))) {
                let Some(button) = grid.child_at(column, row) else { continue };
                if row < rows && column < columns {
                    button.add_css_class("chosen");
                } else {
                    button.remove_css_class("chosen");
                }
            }
            label.set_label(&tr!(
                format!("Rows: {rows}, columns: {columns}"),
                format!("Строк: {rows}, столбцов: {columns}")
            ));
        }
    };
    for (row, column) in (0..ROWS).flat_map(|row| (0..COLUMNS).map(move |c| (row, c))) {
        let (rows, columns) = (row + 1, column + 1);
        let button = gtk::Button::new();
        button.update_property(&[gtk::accessible::Property::Label(&format!("{rows} × {columns}"))]);
        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter({
            let choose = choose.clone();
            move |_, _, _| choose(rows, columns)
        });
        button.add_controller(motion);
        button.connect_has_focus_notify({
            let choose = choose.clone();
            move |button| {
                if button.has_focus() {
                    choose(rows, columns);
                }
            }
        });
        let (editor, popover) = (editor.clone(), popover.downgrade());
        button.connect_clicked(move |_| {
            if let (Some(editor), Some(popover)) = (editor.upgrade(), popover.upgrade()) {
                popover.popdown();
                editor.insert_table(rows as usize, columns as usize);
            }
        });
        grid.attach(&button, column, row, 1, 1);
    }
    popover.connect_show(move |_| {
        choose(3, 3);
        if let Some(button) = grid.child_at(2, 2) {
            button.grab_focus();
        }
    });
    popover
}
