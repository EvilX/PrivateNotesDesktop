//! Полоса вкладок проектов: если они не помещаются, её можно прокрутить.

use crate::dragging::{self, Item, Zone, Zones};
use crate::tr;
use adw::prelude::*;
use gtk::{gdk, glib};
use private_notes_core::store::{Id, Project};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// Сколько символов названия видно на вкладке. Полное — в подсказке.
const MAX_NAME: usize = 32;

pub enum TabAction {
    Home,
    Select(Id),
    /// Поставить проект на место, считая без него самого.
    Place(Id, usize),
    /// Категорию открытого проекта бросили на вкладку другого.
    PutCategory(Id, Id),
    Menu(Id, gtk::ToggleButton, Option<(f64, f64)>),
}

pub struct Tabs {
    root: gtk::Box,
    /// Обзор: всегда первый, не прокручивается и не переставляется.
    home: gtk::ToggleButton,
    scroll: gtk::ScrolledWindow,
    list: gtk::Box,
    left: gtk::Button,
    right: gtk::Button,
    animation: RefCell<Option<adw::TimedAnimation>>,
    update_queued: Cell<bool>,
    /// Проект, к которому полоса уже прокручена.
    revealed: Cell<Option<Id>>,
    listener: Box<dyn Fn(TabAction)>,
    this: Weak<Tabs>,
}

pub fn short_name(name: &str) -> String {
    if name.chars().count() <= MAX_NAME {
        return name.to_owned();
    }
    let start: String = name.chars().take(MAX_NAME - 1).collect();
    format!("{}…", start.trim_end())
}

/// Цветная метка проекта, как в веб-клиенте.
pub fn color_dot(color: gdk::RGBA, size: i32) -> gtk::DrawingArea {
    let dot = gtk::DrawingArea::builder()
        .content_width(size)
        .content_height(size)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    dot.set_draw_func(move |_, cairo, width, height| {
        let (x, y) = (width as f64 / 2.0, height as f64 / 2.0);
        cairo.set_source_color(&color);
        cairo.arc(x, y, x.min(y), 0.0, std::f64::consts::TAU);
        let _ = cairo.fill();
    });
    dot
}

impl Tabs {
    pub fn new(listener: impl Fn(TabAction) + 'static) -> Rc<Self> {
        let list = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let scroll = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::External)
            .propagate_natural_width(true)
            .hexpand(true)
            .child(&list)
            .build();
        let arrow = |icon: &str, tip: &str| {
            let button = gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(tip)
                .visible(false)
                .css_classes(["flat"])
                .build();
            button.update_property(&[gtk::accessible::Property::Label(tip)]);
            button
        };
        let tabs = Rc::new_cyclic(|this: &Weak<Tabs>| Tabs {
            root: gtk::Box::new(gtk::Orientation::Horizontal, 2),
            home: gtk::ToggleButton::builder()
                .icon_name("view-grid-symbolic")
                .tooltip_text(tr!("Overview", "Обзор"))
                .css_classes(["flat"])
                .build(),
            scroll,
            list,
            left: arrow("go-previous-symbolic", tr!("Scroll Left", "Прокрутить влево")),
            right: arrow("go-next-symbolic", tr!("Scroll Right", "Прокрутить вправо")),
            animation: RefCell::default(),
            update_queued: Cell::new(false),
            revealed: Cell::new(None),
            listener: Box::new(listener),
            this: this.clone(),
        });
        tabs.home.update_property(&[gtk::accessible::Property::Label(tr!("Overview", "Обзор"))]);
        let this = tabs.this.clone();
        tabs.home.connect_toggled(move |home| {
            if let Some(tabs) = this.upgrade().filter(|_| home.is_active()) {
                (tabs.listener)(TabAction::Home);
            }
        });
        tabs.root.append(&tabs.home);
        tabs.root.append(&tabs.left);
        tabs.root.append(&tabs.scroll);
        tabs.root.append(&tabs.right);
        for (button, direction) in [(&tabs.left, -1.0), (&tabs.right, 1.0)] {
            // Вкладку можно донести и туда, где её место ещё не видно.
            let hover = gtk::DropControllerMotion::new();
            let weak = button.downgrade();
            hover.connect_enter(move |_, _, _| {
                if let Some(button) = weak.upgrade() {
                    button.emit_clicked();
                }
            });
            button.add_controller(hover);
            let this = tabs.this.clone();
            button.connect_clicked(move |_| {
                if let Some(tabs) = this.upgrade() {
                    let a = tabs.scroll.hadjustment();
                    // Краешек прежних вкладок остаётся виден, чтобы не потерять место.
                    tabs.scroll_to(a.value() + direction * a.page_size() * 0.8);
                }
            });
        }
        // Обычное колесо мыши листает вкладки вбок.
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let this = tabs.this.clone();
        wheel.connect_scroll(move |_, _, dy| {
            if let Some(tabs) = this.upgrade() {
                tabs.stop();
                let a = tabs.scroll.hadjustment();
                a.set_value(a.value() + dy * 60.0);
            }
            glib::Propagation::Stop
        });
        tabs.scroll.add_controller(wheel);
        let adjustment = tabs.scroll.hadjustment();
        let this = tabs.this.clone();
        adjustment.connect_changed(move |_| {
            if let Some(tabs) = this.upgrade() {
                tabs.queue_update();
            }
        });
        let this = tabs.this.clone();
        adjustment.connect_value_changed(move |_| {
            if let Some(tabs) = this.upgrade() {
                tabs.queue_update();
            }
        });
        tabs
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    /// Показать текущую вкладку, когда список обновится.
    pub fn reveal_later(&self) {
        self.revealed.set(None);
    }

    pub fn is_empty(&self) -> bool {
        self.list.first_child().is_none()
    }

    /// Выбирает вкладку по месту, считая с нуля.
    pub fn select(&self, place: usize) {
        let mut tabs = std::iter::successors(self.list.first_child(), |tab| tab.next_sibling());
        if let Some(tab) = tabs.nth(place).and_downcast::<gtk::ToggleButton>() {
            tab.set_active(true);
        }
    }

    /// Без `current` открыт обзор.
    pub fn show(&self, projects: &[Project], current: Option<Id>) {
        while let Some(tab) = self.list.first_child() {
            self.list.remove(&tab);
        }
        self.home.set_visible(!projects.is_empty());
        self.home.set_active(current.is_none());
        for project in projects {
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            if let Ok(color) = gdk::RGBA::parse(&project.color) {
                content.append(&color_dot(color, 10));
            }
            content.append(&gtk::Label::new(Some(&short_name(&project.name))));
            let id = project.id;
            let tab = gtk::ToggleButton::builder()
                .child(&content)
                .tooltip_text(&project.name)
                .active(current == Some(id))
                .css_classes(["flat"])
                .build();
            tab.set_group(Some(&self.home));
            let this = self.this.clone();
            tab.connect_toggled(move |tab| {
                if let Some(tabs) = this.upgrade().filter(|_| tab.is_active()) {
                    tabs.revealed.set(Some(id));
                    tabs.reveal(tab);
                    (tabs.listener)(TabAction::Select(id));
                }
            });
            let this = self.this.clone();
            let weak = tab.downgrade();
            crate::dialogs::on_context_menu(&tab, move |at| {
                if let (Some(tabs), Some(tab)) = (this.upgrade(), weak.upgrade()) {
                    (tabs.listener)(TabAction::Menu(id, tab, at));
                }
            });
            dragging::source(&tab, move || Some(Item::Project(id)));
            let ids: Vec<Id> = projects.iter().map(|p| p.id).collect();
            let this = self.this.clone();
            let weak = tab.downgrade();
            dragging::target(
                &tab,
                true,
                move |item, _| {
                    let other = matches!(item, Item::Project(dragged) if dragged != id);
                    // Тянут всегда категорию открытого проекта.
                    let inside = matches!(item, Item::Category(_))
                        && weak.upgrade().is_some_and(|tab| !tab.is_active());
                    Zones { before: other, inside, after: other }
                },
                move |item, zone| {
                    if let (Some(tabs), Item::Category(category)) = (this.upgrade(), item) {
                        return (tabs.listener)(TabAction::PutCategory(category, id));
                    }
                    let Item::Project(dragged) = item else { return };
                    let place =
                        ids.iter().filter(|other| **other != dragged).position(|o| *o == id);
                    if let (Some(tabs), Some(place)) = (this.upgrade(), place) {
                        let place = place + (zone == Zone::After) as usize;
                        (tabs.listener)(TabAction::Place(dragged, place));
                    }
                },
            );
            self.list.append(&tab);
            // Обновление списка не должно уводить от места, куда прокрутил человек.
            if current == Some(id) && self.revealed.replace(current) != current {
                self.reveal(&tab);
            }
        }
    }

    /// Прокручивает полосу, чтобы вкладка была видна целиком.
    fn reveal(&self, tab: &gtk::ToggleButton) {
        // Новая вкладка ещё не размещена, а появление стрелок сужает полосу,
        // поэтому место уточняется несколько кадров.
        let this = self.this.clone();
        let frames = Cell::new(6);
        tab.add_tick_callback(move |tab, _| {
            let Some(tabs) = this.upgrade() else { return glib::ControlFlow::Break };
            let a = tabs.scroll.hadjustment();
            if let Some(bounds) = tab.compute_bounds(&tabs.list).filter(|b| b.width() > 0.0) {
                let (start, end) = (bounds.x() as f64, (bounds.x() + bounds.width()) as f64);
                let value = a.value().max(end - a.page_size()).min(start);
                if (value - a.value()).abs() >= 1.0 {
                    tabs.stop();
                    a.set_value(value);
                }
            }
            frames.set(frames.get() - 1);
            if frames.get() == 0 { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
        });
    }

    fn stop(&self) {
        if let Some(animation) = self.animation.take() {
            animation.pause();
        }
    }

    fn scroll_to(&self, value: f64) {
        self.stop();
        let a = self.scroll.hadjustment();
        let value = value.clamp(a.lower(), (a.upper() - a.page_size()).max(a.lower()));
        let target = adw::PropertyAnimationTarget::new(&a, "value");
        let animation = adw::TimedAnimation::new(&self.scroll, a.value(), value, 250, target);
        animation.play();
        *self.animation.borrow_mut() = Some(animation);
    }

    fn queue_update(&self) {
        // Сигнал приходит посреди размещения, менять размеры в нём нельзя.
        if !self.update_queued.replace(true) {
            let this = self.this.clone();
            glib::idle_add_local_once(move || {
                if let Some(tabs) = this.upgrade() {
                    tabs.update_queued.set(false);
                    tabs.update_arrows();
                }
            });
        }
    }

    fn update_arrows(&self) {
        let a = self.scroll.hadjustment();
        // Место самих стрелок учитывается, иначе они мигали бы на границе.
        let arrows = if self.left.is_visible() {
            self.left.width() + self.right.width() + 2 * self.root.spacing()
        } else {
            0
        };
        let needed = a.upper() > a.page_size() + arrows as f64 + 0.5;
        for button in [&self.left, &self.right] {
            button.set_visible(needed);
        }
        self.left.set_sensitive(a.value() > a.lower() + 0.5);
        self.right.set_sensitive(a.value() < a.upper() - a.page_size() - 0.5);
    }
}
