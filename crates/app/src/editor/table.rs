//! Таблица в тексте заметки: сетка текстовых полей, по одному на ячейку.
//!
//! В буфере заметки таблице соответствует одно место для виджета, содержимое хранит
//! сам виджет.

use super::buffer::{Images, RichBuffer};
use super::view::RichView;
use crate::{palette, tr};
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};
use private_notes_core::markdown::{Align, Color, Span, Table};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Таблица крупнее показывается исходником: поле на каждую ячейку заняло бы много
/// памяти и времени.
const MAX_CELLS: usize = 1500;
const LINE: i32 = 1;
const PAD_X: i32 = 10;
const PAD_Y: i32 = 5;
const MIN_TEXT: i32 = 44;
const INSIDE_WRAP: i32 = 5;
/// Ширина поля, пока оно не на экране.
const UNKNOWN_WIDTH: i32 = 700;

pub fn fits(table: &Table) -> bool {
    table.rows.len() * table.align.len() <= MAX_CELLS
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TableCommand {
    RowAbove,
    RowBelow,
    RowUp,
    RowDown,
    RowDelete,
    ColumnLeft,
    ColumnRight,
    ColumnBack,
    ColumnForward,
    ColumnDelete,
    /// Повторный выбор возвращает выравнивание по умолчанию.
    Align(Align),
    /// Фон ячейки.
    Color(Option<Color>),
    Delete,
}

/// Меняет таблицу и возвращает ячейку, куда перейдёт курсор. `None` — от таблицы
/// ничего не осталось.
pub fn change(
    table: &mut Table,
    (row, column): (usize, usize),
    command: TableCommand,
) -> Option<(usize, usize)> {
    let (rows, columns) = (table.rows.len(), table.align.len());
    let mut add_column = |at: usize| {
        table.align.insert(at, Align::None);
        table.rows.iter_mut().for_each(|row| row.insert(at, Vec::new()));
        table.colors.iter_mut().for_each(|row| row.insert(at, None));
    };
    match command {
        TableCommand::RowAbove | TableCommand::RowBelow => {
            let at = if command == TableCommand::RowAbove { row } else { row + 1 };
            table.rows.insert(at, vec![Vec::new(); columns]);
            table.colors.insert(at, vec![None; columns]);
            return Some((at, column));
        }
        TableCommand::ColumnLeft => add_column(column),
        TableCommand::ColumnRight => {
            add_column(column + 1);
            return Some((row, column + 1));
        }
        TableCommand::RowUp if row > 0 => {
            table.rows.swap(row, row - 1);
            table.colors.swap(row, row - 1);
            return Some((row - 1, column));
        }
        TableCommand::RowDown if row + 1 < rows => {
            table.rows.swap(row, row + 1);
            table.colors.swap(row, row + 1);
            return Some((row + 1, column));
        }
        TableCommand::ColumnBack | TableCommand::ColumnForward => {
            let to = match command {
                TableCommand::ColumnBack => column.checked_sub(1),
                _ => Some(column + 1).filter(|to| *to < columns),
            };
            if let Some(to) = to {
                table.align.swap(column, to);
                table.rows.iter_mut().for_each(|row| row.swap(column, to));
                table.colors.iter_mut().for_each(|row| row.swap(column, to));
                return Some((row, to));
            }
        }
        TableCommand::RowDelete => {
            table.rows.remove(row);
            table.colors.remove(row);
            return (rows > 1).then(|| (row.min(rows.saturating_sub(2)), column));
        }
        TableCommand::ColumnDelete => {
            table.align.remove(column);
            table.rows.iter_mut().for_each(|row| drop(row.remove(column)));
            for row in &mut table.colors {
                row.remove(column);
            }
            return (columns > 1).then(|| (row, column.min(columns.saturating_sub(2))));
        }
        TableCommand::Align(align) => {
            let now = &mut table.align[column];
            *now = if *now == align { Align::None } else { align };
        }
        TableCommand::Color(color) => table.colors[row][column] = color,
        TableCommand::Delete => return None,
        TableCommand::RowUp | TableCommand::RowDown => {}
    }
    Some((row, column))
}

pub struct TableCell {
    pub view: RichView,
    pub rich: Rc<RichBuffer>,
    /// Ширина текста без переносов.
    natural: Cell<Option<i32>>,
    /// Высота текста при ширине.
    height: Cell<Option<(i32, i32)>>,
}

impl TableCell {
    fn forget_size(&self) {
        self.natural.set(None);
        self.height.set(None);
    }

    /// Размер поля нужен раньше, чем GTK разложит в нём текст, поэтому тот же текст
    /// раскладывает Pango.
    fn text_size(&self, width: Option<i32>) -> (i32, i32) {
        let layout = self.view.create_pango_layout(None);
        let style = pango::AttrList::new();
        let mut text = String::new();
        let mut offset = 0;
        for span in self.rich.read_cell() {
            let from = text.len() as u32;
            let mark = |mut attribute: pango::Attribute, to: usize| {
                attribute.set_start_index(from);
                attribute.set_end_index(to as u32);
                style.insert(attribute);
            };
            match span {
                Span::Text { text: part, style } => {
                    offset += part.chars().count() as i32;
                    text.push_str(&part);
                    if style.bold {
                        mark(pango::AttrInt::new_weight(pango::Weight::Bold).into(), text.len());
                    }
                    if style.italic {
                        mark(pango::AttrInt::new_style(pango::Style::Italic).into(), text.len());
                    }
                    if style.code {
                        mark(pango::AttrString::new_family("monospace").into(), text.len());
                    }
                }
                Span::Image { .. } => {
                    let picture = self.rich.buffer().iter_at_offset(offset).paintable();
                    offset += 1;
                    text.push('\u{FFFC}');
                    let (width, height) =
                        picture.map_or((0, 0), |p| (p.intrinsic_width(), p.intrinsic_height()));
                    let unit = pango::SCALE;
                    let area =
                        pango::Rectangle::new(0, -height * unit, width * unit, height * unit);
                    mark(pango::AttrShape::new(&area, &area).into(), text.len());
                }
            }
        }
        layout.set_text(&text);
        layout.set_attributes(Some(&style));
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_spacing(INSIDE_WRAP * pango::SCALE);
        if let Some(width) = width {
            layout.set_width(width * pango::SCALE);
        }
        layout.pixel_size()
    }

    fn natural(&self) -> i32 {
        let natural = self.natural.get().unwrap_or_else(|| {
            // Запас на курсор и округление: иначе последнее слово переносилось бы.
            self.text_size(None).0 + 2
        });
        self.natural.set(Some(natural));
        natural
    }

    fn height(&self, width: i32) -> i32 {
        match self.height.get() {
            Some((known, height)) if known == width => height,
            _ => {
                let height = self.text_size(Some(width)).1;
                self.height.set(Some((width, height)));
                height
            }
        }
    }
}

/// Ширины столбцов текста. Широкие сжимаются до общего предела, узкие остаются как есть.
pub fn column_widths(natural: &[i32], room: i32) -> Vec<i32> {
    let mut widths: Vec<i32> = natural.iter().map(|width| (*width).max(MIN_TEXT)).collect();
    if widths.iter().sum::<i32>() <= room {
        return widths;
    }
    let mut sorted = widths.clone();
    sorted.sort_unstable();
    let (mut left, mut limit) = (room, MIN_TEXT);
    for (i, width) in sorted.iter().enumerate() {
        let share = left / (sorted.len() - i) as i32;
        if *width > share {
            limit = share.max(MIN_TEXT);
            break;
        }
        left -= width;
    }
    widths.iter_mut().for_each(|width| *width = (*width).min(limit));
    widths
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct TableView {
        pub cells: RefCell<Vec<Vec<Rc<TableCell>>>>,
        pub align: RefCell<Vec<Align>>,
        pub colors: RefCell<Vec<Vec<Option<Color>>>>,
        /// Ширина поля заметки.
        pub available: RefCell<Option<Rc<Cell<i32>>>>,
        /// Ширина, в которую помещаются картинки.
        pub image_limit: Rc<Cell<i32>>,
        /// Шрифт, для которого посчитаны размеры: он меняется вместе с масштабом.
        pub font: RefCell<Option<pango::FontDescription>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TableView {
        const NAME: &'static str = "PrivateNotesTable";
        type Type = super::TableView;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("note-table");
            class.set_accessible_role(gtk::AccessibleRole::Group);
        }
    }

    impl ObjectImpl for TableView {
        fn dispose(&self) {
            self.obj().clear();
        }
    }

    impl WidgetImpl for TableView {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::ConstantSize
        }

        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let (widths, heights) = self.sizes();
            let (sizes, pad) = match orientation {
                gtk::Orientation::Horizontal => (widths, PAD_X),
                _ => (heights, PAD_Y),
            };
            let total = sizes.iter().map(|size| size + 2 * pad + LINE).sum::<i32>() + LINE;
            (total, total, -1, -1)
        }

        fn size_allocate(&self, _: i32, _: i32, _: i32) {
            let (widths, heights) = self.sizes();
            let mut y = LINE;
            for (row, height) in self.cells.borrow().iter().zip(heights) {
                let mut x = LINE;
                for (cell, width) in row.iter().zip(&widths) {
                    let (width, height) = (width + 2 * PAD_X, height + 2 * PAD_Y);
                    let at = graphene::Point::new(x as f32, y as f32);
                    // GTK требует сначала спросить размер.
                    cell.view.measure(gtk::Orientation::Horizontal, -1);
                    cell.view.allocate(
                        width,
                        height,
                        -1,
                        Some(gsk::Transform::new().translate(&at)),
                    );
                    x += width + LINE;
                }
                y += height + 2 * PAD_Y + LINE;
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let (widths, heights) = self.sizes();
            let table = self.obj();
            let tone = |alpha: f32| {
                let color = table.color();
                gdk::RGBA::new(color.red(), color.green(), color.blue(), color.alpha() * alpha)
            };
            let (total_x, total_y) = (table.width(), table.height());
            let fill = |x: i32, y: i32, width: i32, height: i32, alpha: f32| {
                let area = graphene::Rect::new(x as f32, y as f32, width as f32, height as f32);
                snapshot.append_color(&tone(alpha), &area);
            };
            if let Some(height) = heights.first() {
                fill(0, 0, total_x, height + 2 * PAD_Y + 2 * LINE, 0.06);
            }
            let mut y = LINE;
            for (row, height) in self.colors.borrow().iter().zip(&heights) {
                let (mut x, height) = (LINE, height + 2 * PAD_Y);
                for (color, width) in row.iter().zip(&widths) {
                    let width = width + 2 * PAD_X;
                    if let Some(color) = color {
                        let size = (width as f32, height as f32);
                        let area = graphene::Rect::new(x as f32, y as f32, size.0, size.1);
                        snapshot.append_color(&palette::marker(*color), &area);
                    }
                    x += width + LINE;
                }
                y += height + LINE;
            }
            let (mut x, mut y) = (0, 0);
            fill(x, 0, LINE, total_y, 0.2);
            for width in widths {
                x += width + 2 * PAD_X + LINE;
                fill(x, 0, LINE, total_y, 0.2);
            }
            fill(0, y, total_x, LINE, 0.2);
            for height in heights {
                y += height + 2 * PAD_Y + LINE;
                fill(0, y, total_x, LINE, 0.2);
            }
            self.parent_snapshot(snapshot);
        }
    }

    impl TableView {
        /// Ширины столбцов и высоты строк без отступов.
        fn sizes(&self) -> (Vec<i32>, Vec<i32>) {
            let cells = self.cells.borrow();
            let font = self.obj().pango_context().font_description();
            if *self.font.borrow() != font {
                cells.iter().flatten().for_each(|cell| cell.forget_size());
                *self.font.borrow_mut() = font;
            }
            let columns = self.align.borrow().len() as i32;
            let available = self.available.borrow().as_ref().map_or(i32::MAX, |width| width.get());
            let available = if available == i32::MAX { UNKNOWN_WIDTH } else { available };
            let room = available - columns * (2 * PAD_X + LINE) - LINE;
            self.image_limit.set((room / columns.max(1)).max(MIN_TEXT));
            let natural: Vec<i32> = (0..columns as usize)
                .map(|i| cells.iter().map(|row| row[i].natural()).max().unwrap_or(0))
                .collect();
            let widths = column_widths(&natural, room);
            let heights = cells
                .iter()
                .map(|row| row.iter().zip(&widths).map(|(c, w)| c.height(*w)).max().unwrap_or(0))
                .collect();
            (widths, heights)
        }
    }
}

glib::wrapper! {
    pub struct TableView(ObjectSubclass<imp::TableView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl TableView {
    pub fn new(table: &Table, images: Images) -> Self {
        let view: Self = glib::Object::new();
        view.update_property(&[gtk::accessible::Property::Label(tr!("Table", "Таблица"))]);
        // Ячейка нажатие уже обработала. Дальше текст заметки забрал бы фокус себе.
        let press = gtk::EventControllerLegacy::new();
        press.connect_event(|_, event| match event.event_type() {
            gdk::EventType::ButtonPress | gdk::EventType::TouchBegin => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        });
        view.add_controller(press);
        view.fill(table, images);
        view
    }

    pub fn set_available(&self, width: Rc<Cell<i32>>) {
        *self.imp().available.borrow_mut() = Some(width);
    }

    /// Ширина поля стала другой.
    pub fn refit(&self) {
        for cell in self.imp().cells.borrow().iter().flatten() {
            cell.forget_size();
        }
        self.queue_resize();
    }

    fn clear(&self) {
        for cell in self.imp().cells.take().iter().flatten() {
            cell.view.unparent();
        }
    }

    /// Заменяет содержимое. Поля создаются заново.
    pub fn fill(&self, table: &Table, images: Images) {
        self.clear();
        let imp = self.imp();
        imp.align.borrow_mut().clone_from(&table.align);
        imp.colors.borrow_mut().clone_from(&table.colors);
        let mut cells = Vec::new();
        for (row, line) in table.rows.iter().enumerate() {
            let line = line.iter().zip(&table.align).enumerate();
            cells.push(
                line.map(|(column, (spans, align))| {
                    self.make_cell((row, column), spans, *align, images)
                })
                .collect(),
            );
        }
        *imp.cells.borrow_mut() = cells;
        self.queue_resize();
    }

    fn make_cell(
        &self,
        (row, column): (usize, usize),
        spans: &[Span],
        align: Align,
        images: Images,
    ) -> Rc<TableCell> {
        let rich = RichBuffer::cell(self.imp().image_limit.clone());
        rich.fill_cell(spans, images);
        let view = RichView::cell(rich.buffer());
        view.set_wrap_mode(gtk::WrapMode::WordChar);
        view.set_left_margin(PAD_X);
        view.set_right_margin(PAD_X);
        view.set_top_margin(PAD_Y);
        view.set_bottom_margin(PAD_Y);
        view.set_pixels_inside_wrap(INSIDE_WRAP);
        view.set_justification(match align {
            Align::None | Align::Left => gtk::Justification::Left,
            Align::Center => gtk::Justification::Center,
            Align::Right => gtk::Justification::Right,
        });
        view.add_css_class("note-cell");
        if row == 0 {
            view.add_css_class("note-cell-header");
        }
        match self.cell_color(row, column).and_then(palette::on_marker) {
            Some(0xffffff) => view.add_css_class("on-dark"),
            Some(_) => view.add_css_class("on-light"),
            None => {}
        }
        let (row, column) = (row + 1, column + 1);
        let name =
            tr!(format!("Row {row}, column {column}"), format!("Строка {row}, столбец {column}"));
        view.update_property(&[gtk::accessible::Property::Label(&name)]);
        view.set_parent(self);
        let cell =
            Rc::new(TableCell { view, rich, natural: Cell::new(None), height: Cell::new(None) });
        let changed = {
            let (table, cell) = (self.downgrade(), Rc::downgrade(&cell));
            move || {
                if let (Some(table), Some(cell)) = (table.upgrade(), cell.upgrade()) {
                    cell.forget_size();
                    table.queue_resize();
                }
            }
        };
        let buffer = cell.rich.buffer();
        buffer.connect_changed({
            let changed = changed.clone();
            move |_| changed()
        });
        buffer.connect_apply_tag({
            let changed = changed.clone();
            move |_, _, _, _| changed()
        });
        buffer.connect_remove_tag(move |_, _, _, _| changed());
        cell
    }

    pub fn read(&self) -> Table {
        let imp = self.imp();
        let read = |row: &Vec<Rc<TableCell>>| row.iter().map(|c| c.rich.read_cell()).collect();
        Table {
            align: imp.align.borrow().clone(),
            rows: imp.cells.borrow().iter().map(read).collect(),
            colors: imp.colors.borrow().clone(),
        }
    }

    pub fn size(&self) -> (usize, usize) {
        (self.imp().cells.borrow().len(), self.imp().align.borrow().len())
    }

    pub fn align(&self, column: usize) -> Align {
        self.imp().align.borrow().get(column).copied().unwrap_or_default()
    }

    /// Фон ячейки. Просто `color` у виджета — цвет текста.
    pub fn cell_color(&self, row: usize, column: usize) -> Option<Color> {
        *self.imp().colors.borrow().get(row)?.get(column)?
    }

    pub fn cell(&self, row: usize, column: usize) -> Option<Rc<TableCell>> {
        self.imp().cells.borrow().get(row)?.get(column).cloned()
    }

    pub fn cells(&self) -> Vec<Rc<TableCell>> {
        self.imp().cells.borrow().iter().flatten().cloned().collect()
    }
}
