//! Перетаскивание вкладок, категорий и заметок.

use gtk::prelude::*;
use gtk::{gdk, glib, graphene};
use private_notes_core::store::Id;
use std::cell::Cell;
use std::rc::Rc;

/// Куда бросают относительно цели: перед ней, внутрь или после неё.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    Before,
    Inside,
    After,
}

impl Zone {
    /// Край или рамка цели, видимые во время перетаскивания.
    fn css(self, horizontal: bool) -> &'static str {
        match (self, horizontal) {
            (Zone::Before, true) => "drop-left",
            (Zone::After, true) => "drop-right",
            (Zone::Before, false) => "drop-above",
            (Zone::After, false) => "drop-below",
            (Zone::Inside, _) => "drop-inside",
        }
    }
}

/// Какие части цели подходят тому, что тянут.
#[derive(Debug, Clone, Copy, Default)]
pub struct Zones {
    pub before: bool,
    pub inside: bool,
    pub after: bool,
}

impl Zones {
    /// `part` — место указателя вдоль цели, от 0 до 1.
    pub fn pick(self, part: f64) -> Option<Zone> {
        let edge = if self.inside { 0.25 } else { 0.5 };
        if self.before && part < edge {
            Some(Zone::Before)
        } else if self.after && part >= 1.0 - edge {
            Some(Zone::After)
        } else {
            self.inside.then_some(Zone::Inside)
        }
    }
}

/// Что тянут.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Project(Id),
    Category(Id),
    /// Заметка и категория, в которой она лежит.
    Note(Id, Option<Id>),
    /// Вложение открытой заметки.
    File(Id),
}

thread_local! {
    static DRAGGED: Cell<Option<Item>> = const { Cell::new(None) };
}

/// `item` спрашивают в начале перетаскивания: строка списка показывает разные заметки.
pub fn source(widget: &impl IsA<gtk::Widget>, item: impl Fn() -> Option<Item> + 'static) {
    // Раньше кнопки: иначе нажатие досталось бы ей. Щелчок без движения остаётся щелчком.
    let source = gtk::DragSource::builder()
        .actions(gdk::DragAction::MOVE)
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    source.connect_prepare(move |_, _, _| {
        let item = item()?;
        DRAGGED.set(Some(item));
        // Свой тип, чтобы не вставиться в текст заметки.
        let value = glib::BoxedAnyObject::new(item).to_value();
        Some(gdk::ContentProvider::for_value(&value))
    });
    source.connect_drag_begin(|source, _| {
        if let Some(widget) = source.widget() {
            // Ниже и правее указателя, чтобы не закрывать место для броска.
            source.set_icon(ghost(&widget).as_ref(), -12, -12);
            // На своём месте бледнеет: видно, что именно переносят.
            widget.set_opacity(0.4);
        }
    });
    source.connect_drag_end(|source, _, _| {
        DRAGGED.set(None);
        if let Some(widget) = source.widget() {
            widget.set_opacity(1.0);
        }
    });
    widget.add_controller(source);
}

/// Полупрозрачный снимок, сквозь который видно место для броска.
fn ghost(widget: &gtk::Widget) -> Option<gdk::Paintable> {
    let (width, height) = (widget.width() as f64, widget.height() as f64);
    let snapshot = gtk::Snapshot::new();
    snapshot.push_opacity(0.6);
    let shade = if adw::StyleManager::default().is_dark() { 0.2 } else { 1.0 };
    let area = graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
    snapshot.append_color(&gdk::RGBA::new(shade, shade, shade, 1.0), &area);
    gtk::WidgetPaintable::new(Some(widget)).current_image().snapshot(&snapshot, width, height);
    snapshot.pop();
    snapshot.to_paintable(Some(&graphene::Size::new(width as f32, height as f32)))
}

/// Метка в тексте, куда встанет вложение. Курсор не годится: пока тянут, окно без фокуса,
/// и его не видно.
const DROP_MARK: &str = "drop";

fn hide_mark(view: &gtk::TextView) {
    if let Some(mark) = view.buffer().mark(DROP_MARK) {
        view.buffer().delete_mark(&mark);
    }
}

/// Принимает вложения в текст и ставит курсор туда, куда их бросили.
///
/// `area` — то, в чём лежат поле и панель: само поле не узнаёт об указателе, если панель
/// над ним исчезла уже во время перетаскивания.
pub fn text_target(
    area: &impl IsA<gtk::Widget>,
    view: impl Fn() -> Option<gtk::TextView> + 'static,
    dropped: impl Fn(Id) + 'static,
) {
    let view = Rc::new(view);
    let locate = {
        let view = view.clone();
        Rc::new(move |target: &gtk::DropTarget, x: f64, y: f64| {
            let Some(Item::File(id)) = DRAGGED.get() else { return None };
            let (area, view) = (target.widget()?, view()?);
            hide_mark(&view);
            let under = area.pick(x, y, gtk::PickFlags::DEFAULT)?;
            if under != *view.upcast_ref::<gtk::Widget>() && !under.is_ancestor(&view) {
                return None;
            }
            let at = area.compute_point(&view, &graphene::Point::new(x as f32, y as f32))?;
            let widget = gtk::TextWindowType::Widget;
            let (x, y) = view.window_to_buffer_coords(widget, at.x() as i32, at.y() as i32);
            let (mut at, trailing) = view.iter_at_position(x, y)?;
            at.forward_chars(trailing);
            Some((id, view, at))
        })
    };
    let target = gtk::DropTarget::new(glib::BoxedAnyObject::static_type(), gdk::DragAction::MOVE);
    let hover = {
        let locate = locate.clone();
        move |target: &gtk::DropTarget, x: f64, y: f64| {
            let Some((_, view, at)) = locate(target, x, y) else {
                return gdk::DragAction::empty();
            };
            view.buffer().create_mark(Some(DROP_MARK), &at, false).set_visible(true);
            gdk::DragAction::MOVE
        }
    };
    target.connect_enter(hover.clone());
    target.connect_motion(hover);
    target.connect_leave(move |_| {
        if let Some(view) = view() {
            hide_mark(&view);
        }
    });
    target.connect_drop(move |target, _, x, y| {
        let Some((id, view, at)) = locate(target, x, y) else { return false };
        view.buffer().place_cursor(&at);
        dropped(id);
        true
    });
    area.add_controller(target);
}

/// `zones` получает то, что тянут, и место указателя.
pub fn target(
    widget: &impl IsA<gtk::Widget>,
    horizontal: bool,
    zones: impl Fn(Item, f64) -> Zones + 'static,
    dropped: impl Fn(Item, Zone) + 'static,
) {
    let target = gtk::DropTarget::new(glib::BoxedAnyObject::static_type(), gdk::DragAction::MOVE);
    let locate = Rc::new(move |target: &gtk::DropTarget, x: f64, y: f64| {
        let (widget, item) = (target.widget()?, DRAGGED.get()?);
        let (at, size) = if horizontal { (x, widget.width()) } else { (y, widget.height()) };
        Some((item, zones(item, at).pick(at / size.max(1) as f64)?))
    });
    let mark = move |target: &gtk::DropTarget, zone: Option<Zone>| {
        let Some(widget) = target.widget() else { return };
        for other in [Zone::Before, Zone::Inside, Zone::After] {
            if Some(other) == zone {
                widget.add_css_class(other.css(horizontal));
            } else {
                widget.remove_css_class(other.css(horizontal));
            }
        }
    };
    let hover = {
        let locate = locate.clone();
        move |target: &gtk::DropTarget, x: f64, y: f64| {
            let zone = locate(target, x, y).map(|(_, zone)| zone);
            mark(target, zone);
            if zone.is_some() { gdk::DragAction::MOVE } else { gdk::DragAction::empty() }
        }
    };
    target.connect_enter(hover.clone());
    target.connect_motion(hover);
    target.connect_leave(move |target| mark(target, None));
    target.connect_drop(move |target, _, x, y| {
        mark(target, None);
        let Some((item, zone)) = locate(target, x, y) else { return false };
        dropped(item, zone);
        true
    });
    widget.add_controller(target);
}
