//! Верх главного меню: тема и масштаб заметки.

use crate::palette::{self, Theme};
use crate::tr;
use gtk::prelude::*;
use gtk::{gio, glib};

/// Меню `items` с темой и масштабом над ним. Кнопка с процентами возвращается,
/// чтобы окно меняло её текст.
pub fn build(
    items: &gio::Menu,
    failed: impl Fn(glib::Error) + Clone + 'static,
) -> (gtk::PopoverMenu, gtk::Button) {
    let menu = gio::Menu::new();
    for name in ["theme", "zoom"] {
        let item = gio::MenuItem::new(None, None);
        item.set_attribute_value("custom", Some(&name.to_variant()));
        let section = gio::Menu::new();
        section.append_item(&item);
        menu.append_section(None, &section);
    }
    menu.append_section(None, items);
    let popover = gtk::PopoverMenu::from_model(Some(&menu));
    popover.add_child(&themes(failed), "theme");
    let (row, percent) = zoom();
    popover.add_child(&row, "zoom");
    (popover, percent)
}

fn themes(failed: impl Fn(glib::Error) + Clone + 'static) -> gtk::Box {
    let row = gtk::Box::builder().homogeneous(true).css_classes(["themes"]).build();
    let mut first: Option<gtk::CheckButton> = None;
    for (theme, class, name) in [
        (Theme::System, "system", tr!("Follow System", "Как в системе")),
        (Theme::Light, "light", tr!("Light", "Светлая")),
        (Theme::Dark, "dark", tr!("Dark", "Тёмная")),
    ] {
        let button = gtk::CheckButton::builder()
            .css_classes([class])
            .tooltip_text(name)
            .halign(gtk::Align::Center)
            .active(theme == palette::theme())
            .build();
        button.set_group(first.as_ref());
        button.update_property(&[gtk::accessible::Property::Label(name)]);
        let failed = failed.clone();
        button.connect_toggled(move |button| {
            if button.is_active()
                && palette::theme() != theme
                && let Err(e) = palette::set_theme(theme)
            {
                failed(e);
            }
        });
        row.append(&button);
        first.get_or_insert(button);
    }
    row
}

fn zoom() -> (gtk::Box, gtk::Button) {
    let button = |tip: &str, action: &str| {
        let button = gtk::Button::builder()
            .tooltip_text(tip)
            .action_name(action)
            .css_classes(["flat"])
            .halign(gtk::Align::Center)
            .build();
        button.update_property(&[gtk::accessible::Property::Label(tip)]);
        button
    };
    let out = button(tr!("Zoom Out", "Уменьшить"), "win.zoom-out");
    out.set_icon_name("zoom-out-symbolic");
    let reset = button(tr!("Reset Zoom", "Обычный размер"), "win.zoom-reset");
    reset.add_css_class("numeric");
    let into = button(tr!("Zoom In", "Увеличить"), "win.zoom-in");
    into.set_icon_name("zoom-in-symbolic");
    let row = gtk::Box::builder().homogeneous(true).css_classes(["zoom"]).build();
    for button in [&out, &reset, &into] {
        row.append(button);
    }
    (row, reset)
}
