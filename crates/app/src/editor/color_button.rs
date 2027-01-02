//! Кнопка цвета: сама применяет последний выбранный, стрелка открывает палитру.

use super::Editor;
use super::table::TableCommand;
use crate::{config, palette, tr};
use gtk::prelude::*;
use gtk::{gdk, glib};
use private_notes_core::markdown::Color;
use std::cell::Cell;
use std::rc::{Rc, Weak};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    Ink,
    Marker,
    Cell,
}

impl Target {
    /// Подписи кнопки и её стрелки.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Target::Ink => {
                (tr!("Text Color", "Цвет текста"), tr!("Choose Text Color", "Выбрать цвет текста"))
            }
            Target::Marker => (
                tr!("Highlight Color", "Цвет фона под текстом"),
                tr!("Choose Highlight Color", "Выбрать цвет фона под текстом"),
            ),
            Target::Cell => (
                tr!("Cell Color", "Цвет фона ячейки"),
                tr!("Choose Cell Color", "Выбрать цвет фона ячейки"),
            ),
        }
    }

    fn key(self) -> &'static str {
        match self {
            Target::Ink => "color_ink",
            Target::Marker => "color_marker",
            Target::Cell => "color_cell",
        }
    }

    fn presets(self) -> [Color; 8] {
        let presets = if self == Target::Ink { palette::INKS } else { palette::MARKERS };
        presets.map(|(light, _)| {
            let [_, r, g, b] = light.to_be_bytes();
            Color([r, g, b])
        })
    }

    fn shown(self, color: Color) -> gdk::RGBA {
        if self == Target::Ink { palette::ink(color) } else { palette::marker(color) }
    }
}

fn preset_names() -> [&'static str; 8] {
    [
        tr!("Red", "Красный"),
        tr!("Orange", "Оранжевый"),
        tr!("Yellow", "Жёлтый"),
        tr!("Green", "Зелёный"),
        tr!("Teal", "Бирюзовый"),
        tr!("Blue", "Синий"),
        tr!("Purple", "Фиолетовый"),
        tr!("Gray", "Серый"),
    ]
}

pub struct ColorButton {
    root: gtk::Box,
    button: gtk::Button,
    sample: gtk::DrawingArea,
    popover: gtk::Popover,
    swatches: Vec<gtk::ToggleButton>,
    target: Target,
    last: Cell<Color>,
    current: Cell<Option<Color>>,
    editor: Weak<Editor>,
}

fn sample(
    target: Target,
    size: (i32, i32),
    color: impl Fn() -> Option<Color> + 'static,
) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder().content_width(size.0).content_height(size.1).build();
    area.set_draw_func(move |_, cairo, _, _| {
        if let Some(color) = color() {
            cairo.set_source_color(&target.shown(color));
            // Рисовать здесь больше нечего: ошибку покажет сам GTK.
            let _ = cairo.paint();
        }
    });
    area
}

impl ColorButton {
    pub fn new(target: Target, editor: Weak<Editor>) -> Rc<Self> {
        let (name, choose) = target.names();
        let presets = target.presets();
        let default = presets[if target == Target::Ink { 0 } else { 2 }];
        let last = config::get(target.key()).and_then(|color| color.parse().ok());
        Rc::new_cyclic(|this: &Weak<Self>| {
            let weak = this.clone();
            let strip = sample(target, (16, 4), move || Some(weak.upgrade()?.last.get()));
            let icon = gtk::Image::from_icon_name(match target {
                Target::Ink => "notes-ink-symbolic",
                Target::Marker => "notes-marker-symbolic",
                Target::Cell => "notes-cell-color-symbolic",
            });
            let face = gtk::Box::new(gtk::Orientation::Vertical, 1);
            face.set_valign(gtk::Align::Center);
            face.append(&icon);
            face.append(&strip);
            let button = gtk::Button::builder()
                .child(&face)
                .tooltip_text(name)
                .focus_on_click(false)
                .css_classes(["flat"])
                .build();
            button.update_property(&[gtk::accessible::Property::Label(name)]);
            let popover = gtk::Popover::new();
            let arrow = gtk::MenuButton::builder()
                .tooltip_text(choose)
                .focus_on_click(false)
                .popover(&popover)
                .css_classes(["flat", "color-arrow"])
                .build();
            arrow.set_icon_name("pan-down-symbolic");
            arrow.update_property(&[gtk::accessible::Property::Label(choose)]);
            let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            root.append(&button);
            root.append(&arrow);

            let grid = gtk::Grid::builder().row_spacing(4).column_spacing(4).build();
            let swatches =
                presets.iter().zip(preset_names()).enumerate().map(|(i, (color, name))| {
                    let color = *color;
                    let swatch = gtk::ToggleButton::builder()
                        .child(&sample(target, (24, 24), move || Some(color)))
                        .tooltip_text(name)
                        .css_classes(["flat", "color-swatch"])
                        .build();
                    swatch.update_property(&[gtk::accessible::Property::Label(name)]);
                    let this = this.clone();
                    swatch.connect_clicked(move |_| {
                        if let Some(button) = this.upgrade() {
                            button.choose(Some(color));
                        }
                    });
                    grid.attach(&swatch, i as i32 % 4, i as i32 / 4, 1, 1);
                    swatch
                });
            let swatches = swatches.collect();
            let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
            content.append(&grid);
            let other = gtk::Button::with_label(tr!("Other Color…", "Другой цвет…"));
            let reset = gtk::Button::with_label(tr!("Reset Color", "Сбросить цвет"));
            for button in [&other, &reset] {
                button.add_css_class("flat");
                content.append(button);
            }
            popover.set_child(Some(&content));
            let run = |action: fn(&Self)| {
                let this = this.clone();
                move |_: &gtk::Button| {
                    if let Some(button) = this.upgrade() {
                        action(&button);
                    }
                }
            };
            other.connect_clicked(run(Self::ask));
            reset.connect_clicked(run(|button| button.choose(None)));
            button.connect_clicked(run(|button| {
                // Повторное нажатие снимает тот же цвет.
                let last = Some(button.last.get());
                button.apply(last.filter(|_| button.current.get() != last));
            }));
            let this = this.clone();
            popover.connect_show(move |_| {
                if let Some(button) = this.upgrade() {
                    button.mark();
                }
            });
            ColorButton {
                root,
                button,
                sample: strip,
                popover,
                swatches,
                target,
                last: Cell::new(last.unwrap_or(default)),
                current: Cell::new(None),
                editor,
            }
        })
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    /// Показывает цвет под курсором.
    pub fn update(&self, current: Option<Color>) {
        self.current.set(current);
        if current == Some(self.last.get()) {
            self.button.add_css_class("color-on");
        } else {
            self.button.remove_css_class("color-on");
        }
    }

    fn mark(&self) {
        for (swatch, color) in self.swatches.iter().zip(self.target.presets()) {
            swatch.set_active(self.current.get() == Some(color));
        }
    }

    fn apply(&self, color: Option<Color>) {
        let Some(editor) = self.editor.upgrade() else { return };
        match self.target {
            Target::Ink => editor.active().set_color(false, color),
            Target::Marker => editor.active().set_color(true, color),
            Target::Cell => editor.run_table(TableCommand::Color(color)),
        }
        editor.update_bars();
        editor.focus_text();
    }

    fn choose(&self, color: Option<Color>) {
        self.popover.popdown();
        if let Some(color) = color {
            self.last.set(color);
            self.sample.queue_draw();
            // Не запомнится — при следующем запуске будет прежний.
            let _ = config::set(self.target.key(), &color.to_string());
        }
        self.apply(color);
    }

    fn ask(&self) {
        self.popover.popdown();
        let Some(editor) = self.editor.upgrade() else { return };
        let initial = self.current.get().unwrap_or(self.last.get());
        let [r, g, b] = initial.0.map(|c| c as f32 / 255.0);
        let dialog =
            gtk::ColorDialog::builder().title(self.target.names().1).with_alpha(false).build();
        let window = self.root.root().and_downcast::<gtk::Window>();
        let (note, weak, target) = (editor.note(), self.editor.clone(), self.target);
        glib::spawn_future_local(async move {
            let initial = gdk::RGBA::new(r, g, b, 1.0);
            let Ok(color) = dialog.choose_rgba_future(window.as_ref(), Some(&initial)).await else {
                return;
            };
            let part = |c: f32| (c * 255.0).round() as u8;
            let color = Color([part(color.red()), part(color.green()), part(color.blue())]);
            // За это время могли открыть другую заметку.
            if let Some(editor) = weak.upgrade().filter(|editor| editor.note() == note) {
                editor.color_button(target).choose(Some(color));
            }
        });
    }
}
