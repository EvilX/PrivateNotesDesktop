//! Текстовое поле, которое рисует маркеры списков слева от пунктов.

use super::buffer::{INDENT, line_kind};
use super::table::TableView;
use crate::palette::zoomed;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene};
use private_notes_core::markdown::Kind;
use std::cell::Cell;
use std::rc::Rc;

mod imp {
    use super::*;

    pub struct RichView {
        pub image_limit: Rc<Cell<i32>>,
        /// Размер поля в таблице задаёт она сама.
        pub cell: Cell<bool>,
    }

    impl Default for RichView {
        fn default() -> Self {
            // Пока поле не на экране, его ширина неизвестна.
            Self { image_limit: Rc::new(Cell::new(i32::MAX)), cell: Cell::new(false) }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RichView {
        const NAME: &'static str = "PrivateNotesRichView";
        type Type = super::RichView;
        type ParentType = gtk::TextView;
    }

    impl ObjectImpl for RichView {}
    impl WidgetImpl for RichView {
        fn measure(&self, orientation: gtk::Orientation, size: i32) -> (i32, i32, i32, i32) {
            let measured = self.parent_measure(orientation, size);
            if self.cell.get() { (1, 1, -1, -1) } else { measured }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            // До раскладки: при новой ширине GTK пересчитывает все строки, и картинки
            // сразу получают нужный размер.
            let view = self.obj();
            let limit = (width - view.left_margin() - view.right_margin()).max(1);
            if self.image_limit.replace(limit) != limit && !self.cell.get() {
                // Менять размер дочерних виджетов прямо во время раскладки нельзя.
                let view = view.downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(view) = view.upgrade() {
                        view.tables().iter().for_each(TableView::refit);
                    }
                });
            }
            self.parent_size_allocate(width, height, baseline);
        }
    }

    impl TextViewImpl for RichView {
        fn snapshot_layer(&self, layer: gtk::TextViewLayer, snapshot: gtk::Snapshot) {
            self.parent_snapshot_layer(layer, snapshot.clone());
            // В слое под текстом высота новых строк ещё не посчитана, и маркеры слиплись бы.
            let view = self.obj();
            let visible = view.visible_rect();
            if layer != gtk::TextViewLayer::AboveText {
                // GTK перерисовывает только изменившееся, и верх букв прежнего размера
                // оставался на экране. Невидимая заливка, которая зависит от масштаба,
                // обновляет поле целиком.
                let alpha = crate::palette::zoom() as f32 / 1_000_000.0;
                let area = graphene::Rect::new(
                    visible.x() as f32,
                    visible.y() as f32,
                    visible.width() as f32,
                    visible.height() as f32,
                );
                snapshot.append_color(&gdk::RGBA::new(0.5, 0.5, 0.5, alpha), &area);
                return;
            }
            let (mut line, _) = view.line_at_y(visible.y());
            loop {
                let location = view.iter_location(&line);
                if location.y() > visible.y() + visible.height() {
                    return;
                }
                let marker = match line_kind(&line) {
                    Kind::Item { checked: Some(true), .. } => "☑".to_owned(),
                    Kind::Item { checked: Some(false), .. } => "☐".to_owned(),
                    Kind::Item { number: Some(n), .. } => format!("{n}."),
                    Kind::Item { level, .. } => ["•", "◦", "▪"][level as usize % 3].to_owned(),
                    Kind::Quote => "┃".to_owned(),
                    _ => String::new(),
                };
                if !marker.is_empty() {
                    let layout = view.create_pango_layout(Some(&marker));
                    let (width, height) = layout.pixel_size();
                    let x = location.x() - width - 8;
                    let y = location.y() + (location.height() - height) / 2;
                    snapshot.save();
                    snapshot.translate(&graphene::Point::new(x as f32, y as f32));
                    snapshot.append_layout(&layout, &view.color());
                    snapshot.restore();
                }
                if !line.forward_line() {
                    return;
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct RichView(ObjectSubclass<imp::RichView>)
        @extends gtk::TextView, gtk::Widget,
        @implements gtk::Accessible, gtk::AccessibleText, gtk::Buildable, gtk::ConstraintTarget,
            gtk::Scrollable;
}

impl RichView {
    pub fn new(buffer: &gtk::TextBuffer) -> Self {
        glib::Object::builder().property("buffer", buffer).build()
    }

    /// Поле ячейки таблицы.
    pub fn cell(buffer: &gtk::TextBuffer) -> Self {
        let view = Self::new(buffer);
        view.imp().cell.set(true);
        view
    }

    fn tables(&self) -> Vec<TableView> {
        std::iter::successors(self.first_child(), |widget| widget.next_sibling())
            .filter_map(|widget| widget.downcast().ok())
            .collect()
    }

    /// Ширина, в которую должны помещаться картинки.
    pub fn image_limit(&self) -> Rc<Cell<i32>> {
        self.imp().image_limit.clone()
    }

    /// Картинка под указателем. Координаты виджета.
    pub fn image_at(&self, x: f64, y: f64) -> Option<gtk::TextIter> {
        let (x, y) = self.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
        // iter_at_location над правой половиной картинки отвечает так же, как над левой.
        self.iter_at_location(x, y).filter(|at| at.paintable().is_some())
    }

    /// Строка, по чекбоксу которой щёлкнули. Координаты виджета.
    pub fn checkbox_at(&self, x: f64, y: f64) -> Option<i32> {
        let (x, y) = self.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
        let (line, _) = self.line_at_y(y);
        let left = self.iter_location(&line).x();
        let on_marker = (left - zoomed(INDENT)..left).contains(&x);
        let checkbox = matches!(line_kind(&line), Kind::Item { checked: Some(_), .. });
        (on_marker && checkbox).then(|| line.line())
    }
}
