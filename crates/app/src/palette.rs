//! Вид приложения: палитра, светлая или тёмная тема, масштаб заметки.
//! Цвета — из основных палитр терминала Ptyxis.

use crate::config;
use adw::prelude::*;
use gtk::{gdk, glib};
use private_notes_core::markdown::Color;
use std::cell::{Cell, RefCell};
use std::fmt::Write;

pub struct Palette {
    pub id: &'static str,
    pub name: &'static str,
    pub light: Scheme,
    pub dark: Scheme,
}

pub struct Scheme {
    pub text: u32,
    pub back: u32,
    header: Option<u32>,
    /// Красный, зелёный, жёлтый, синий, пурпурный, голубой.
    pub colors: [u32; 6],
}

/// С ней приложение выглядит как остальные программы GNOME.
const DEFAULT: &str = "gnome";
const KEY: &str = "palette";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    System,
    Light,
    Dark,
}

/// Масштаб текста заметки в процентах.
pub const ZOOMS: [u32; 13] = [50, 60, 70, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300];

#[rustfmt::skip]
pub const PALETTES: [Palette; 11] = [
Palette { id: "campbell", name: "Campbell", light: Scheme { text: 0x777777, back: 0xf3f3f3, header: None, colors: [0xc50f1f, 0x13a10e, 0xc19c00, 0x0037da, 0x881798, 0x3a96dd] }, dark: Scheme { text: 0x777777, back: 0x0c0c0c, header: Some(0x202020), colors: [0xc50f1f, 0x13a10e, 0xc19c00, 0x0037da, 0x881798, 0x3a96dd] } },
Palette { id: "dracula", name: "Dracula", light: Scheme { text: 0x282a36, back: 0xffffff, header: None, colors: [0xb60021, 0x006800, 0x515f00, 0x6946a3, 0xa41d74, 0x006274] }, dark: Scheme { text: 0xf8f8f2, back: 0x282a36, header: None, colors: [0xff5555, 0x50fa7b, 0xf1fa8c, 0xbd93f9, 0xff79c6, 0x8be9fd] } },
Palette { id: "gnome", name: "GNOME", light: Scheme { text: 0x1d1d20, back: 0xffffff, header: Some(0xffffff), colors: [0xc01c28, 0x26a269, 0xa2734c, 0x12488b, 0xa347ba, 0x2aa1b3] }, dark: Scheme { text: 0xffffff, back: 0x1c1c1f, header: Some(0x2e2e32), colors: [0xc01c28, 0x2ec27e, 0xf5c211, 0x1e78e4, 0x9841bb, 0x0ab9dc] } },
Palette { id: "high-contrast", name: "High Contrast", light: Scheme { text: 0x000000, back: 0xffffff, header: Some(0xffffff), colors: [0xc01c28, 0x26a269, 0xa2734c, 0x12488b, 0xa347ba, 0x2aa1b3] }, dark: Scheme { text: 0xcfcfcf, back: 0x000000, header: Some(0x303030), colors: [0xc01c28, 0x26a269, 0xa2734c, 0x12488b, 0xa347ba, 0x2aa1b3] } },
Palette { id: "horizon", name: "Horizon", light: Scheme { text: 0x1c1e26, back: 0xfdf0ed, header: None, colors: [0xda103f, 0x1eb980, 0xf6661e, 0x26bbd9, 0xee64ae, 0x1d8991] }, dark: Scheme { text: 0xfdf0ed, back: 0x1c1e26, header: None, colors: [0xe95678, 0x29d398, 0xfab795, 0x26bbd9, 0xee64ae, 0x59e3e3] } },
Palette { id: "linux", name: "Linux", light: Scheme { text: 0x555555, back: 0xffffff, header: None, colors: [0xaa0000, 0x00aa00, 0xaa5500, 0x0000aa, 0xaa00aa, 0x00aaaa] }, dark: Scheme { text: 0xaaaaaa, back: 0x000000, header: None, colors: [0xaa0000, 0x00aa00, 0xaa5500, 0x0000aa, 0xaa00aa, 0x00aaaa] } },
Palette { id: "nord", name: "Nord", light: Scheme { text: 0x414858, back: 0xe5e9f0, header: None, colors: [0xbf6069, 0xa3be8b, 0xeacb8a, 0x81a1c1, 0xb48dac, 0x88c0d0] }, dark: Scheme { text: 0xd8dee9, back: 0x2e3440, header: None, colors: [0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0] } },
Palette { id: "solarized", name: "Solarized", light: Scheme { text: 0x657b83, back: 0xfdf6e3, header: None, colors: [0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198] }, dark: Scheme { text: 0x839496, back: 0x002b36, header: None, colors: [0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198] } },
Palette { id: "tango", name: "Tango", light: Scheme { text: 0x2e3436, back: 0xeeeeec, header: None, colors: [0xcc0000, 0x4e9a06, 0xc4a000, 0x3465a4, 0x75507b, 0x06989a] }, dark: Scheme { text: 0xd3d7cf, back: 0x2e3436, header: None, colors: [0xcc0000, 0x4e9a06, 0xc4a000, 0x3465a4, 0x75507b, 0x06989a] } },
Palette { id: "vs-code", name: "VS Code", light: Scheme { text: 0x020202, back: 0xf9f9f9, header: None, colors: [0xcd3232, 0x00bc00, 0xa5a900, 0x0752a8, 0xbc05bc, 0x0598bc] }, dark: Scheme { text: 0xcccccc, back: 0x1e1e1e, header: None, colors: [0xe9653b, 0x39e9a8, 0xe5b684, 0x44aae6, 0xe17599, 0x3dd5e7] } },
Palette { id: "xterm", name: "XTerm", light: Scheme { text: 0x000000, back: 0xffffff, header: None, colors: [0xcd0000, 0x00cd00, 0xcdcd00, 0x0000ee, 0xcd00cd, 0x00cdcd] }, dark: Scheme { text: 0xffffff, back: 0x000000, header: None, colors: [0xcd0000, 0x00cd00, 0xcdcd00, 0x0000ee, 0xcd00cd, 0x00cdcd] } },
];

/// Готовые цвета заметки: как записаны и как видны в тёмной теме. Те же, что в веб-клиенте.
#[rustfmt::skip]
pub const INKS: [(u32, u32); 8] = [
    (0xc01c28, 0xff7b83), (0xc64600, 0xffa45c), (0x9a6700, 0xe5c04b), (0x26723a, 0x7bd88f),
    (0x0b7285, 0x5fd0e0), (0x1a5fb4, 0x8ab8ff), (0x813d9c, 0xd59cf0), (0x77767b, 0xa9a9b0),
];
#[rustfmt::skip]
pub const MARKERS: [(u32, u32); 8] = [
    (0xf9c6c9, 0x6b2329), (0xffd8b5, 0x6b3d16), (0xfbeaa0, 0x5e4b10), (0xc5ecc9, 0x1f5230),
    (0xbfe9ef, 0x174f59), (0xcbdffa, 0x22457a), (0xe6d0f0, 0x4f2d63), (0xdddde1, 0x4a4a50),
];

thread_local! {
    static CURRENT: Cell<usize> = Cell::new(default());
    static ZOOM: Cell<u32> = const { Cell::new(100) };
    static PROVIDER: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
    /// Теги ссылок: цвет текста в редакторе из CSS не взять.
    static LINKS: RefCell<Vec<glib::WeakRef<gtk::TextTag>>> = const { RefCell::new(Vec::new()) };
    /// Теги цвета: `true` — фон под текстом.
    static COLORS: RefCell<Vec<(glib::WeakRef<gtk::TextTag>, bool, Color)>> =
        const { RefCell::new(Vec::new()) };
    /// Теги с отступом, который растёт вместе с текстом: сам отступ и добавка к нему.
    static INDENTS: RefCell<Vec<(glib::WeakRef<gtk::TextTag>, i32, i32)>> =
        const { RefCell::new(Vec::new()) };
}

fn default() -> usize {
    PALETTES.iter().position(|p| p.id == DEFAULT).unwrap_or(0)
}

pub fn index() -> usize {
    CURRENT.get()
}

/// Читает выбранную палитру при запуске и следит за тёмным режимом системы.
pub fn load() {
    let id = config::get(KEY).unwrap_or_default();
    CURRENT.set(PALETTES.iter().position(|p| p.id == id).unwrap_or_else(default));
    let theme = match config::get("theme").as_deref() {
        Some("light") => Theme::Light,
        Some("dark") => Theme::Dark,
        _ => Theme::System,
    };
    let zoom = config::get("zoom").and_then(|zoom| zoom.parse().ok());
    ZOOM.set(zoom.filter(|zoom| ZOOMS.contains(zoom)).unwrap_or(100));
    show_theme(theme);
    apply();
    adw::StyleManager::default().connect_dark_notify(|_| apply());
}

pub fn theme() -> Theme {
    match adw::StyleManager::default().color_scheme() {
        adw::ColorScheme::ForceLight => Theme::Light,
        adw::ColorScheme::ForceDark => Theme::Dark,
        _ => Theme::System,
    }
}

fn show_theme(theme: Theme) {
    adw::StyleManager::default().set_color_scheme(match theme {
        Theme::System => adw::ColorScheme::Default,
        Theme::Light => adw::ColorScheme::ForceLight,
        Theme::Dark => adw::ColorScheme::ForceDark,
    });
}

/// Меняет тему сразу, даже если запомнить её не удалось.
pub fn set_theme(theme: Theme) -> Result<(), glib::Error> {
    show_theme(theme);
    let name = match theme {
        Theme::System => "system",
        Theme::Light => "light",
        Theme::Dark => "dark",
    };
    config::set("theme", name)
}

pub fn zoom() -> u32 {
    ZOOM.get()
}

/// Меняет масштаб сразу, даже если запомнить его не удалось.
pub fn set_zoom(zoom: u32) -> Result<(), glib::Error> {
    ZOOM.set(zoom);
    apply();
    config::set("zoom", &zoom.to_string())
}

/// `pixels` при обычном размере, с учётом масштаба.
pub fn zoomed(pixels: i32) -> i32 {
    pixels * zoom() as i32 / 100
}

/// Отступ слева: `base` постоянный, `indent` зависит от масштаба.
pub fn indent(tag: &gtk::TextTag, base: i32, indent: i32) {
    tag.set_left_margin(base + zoomed(indent));
    INDENTS.with_borrow_mut(|tags| {
        tags.retain(|(tag, ..)| tag.upgrade().is_some());
        tags.push((tag.downgrade(), base, indent));
    });
}

/// Запоминает палитру и сразу перекрашивает все окна.
pub fn set(index: usize) -> Result<(), glib::Error> {
    config::set(KEY, PALETTES[index].id)?;
    CURRENT.set(index);
    apply();
    Ok(())
}

/// Ссылка в заметке: меняет цвет вместе с палитрой.
pub fn color_link(tag: &gtk::TextTag) {
    tag.set_foreground_rgba(Some(&link_color()));
    LINKS.with_borrow_mut(|links| {
        // Чистка только перед ростом списка: в заметке бывают тысячи ссылок.
        if links.len() == links.capacity() {
            links.retain(|link| link.upgrade().is_some());
        }
        links.push(tag.downgrade());
    });
}

fn link_color() -> gdk::RGBA {
    let palette = &PALETTES[index()];
    if palette.has_accent() {
        rgba(palette.scheme(adw::StyleManager::default().is_dark()).link())
    } else {
        gdk::RGBA::new(0.21, 0.52, 0.89, 1.0)
    }
}

fn number(color: Color) -> u32 {
    let [r, g, b] = color.0;
    u32::from_be_bytes([0, r, g, b])
}

/// Готовый цвет в тёмной теме заменяется близким, но читаемым. Свой остаётся как выбран.
fn shown(presets: &[(u32, u32)], color: Color) -> gdk::RGBA {
    let color = number(color);
    let preset = presets.iter().find(|(light, _)| *light == color);
    let dark = adw::StyleManager::default().is_dark();
    rgba(preset.filter(|_| dark).map_or(color, |(_, dark)| *dark))
}

/// Как выглядит цвет текста.
pub fn ink(color: Color) -> gdk::RGBA {
    shown(&INKS, color)
}

/// Как выглядит цвет фона.
pub fn marker(color: Color) -> gdk::RGBA {
    shown(&MARKERS, color)
}

/// Чёрный или белый текст для своего цвета фона: обычный на нём мог бы не читаться.
pub fn on_marker(color: Color) -> Option<u32> {
    let color = number(color);
    let preset = MARKERS.iter().any(|(light, _)| *light == color);
    let black = contrast(color, 0) >= contrast(color, 0xffffff);
    (!preset).then_some(if black { 0x1d1d20 } else { 0xffffff })
}

/// Цветной текст заметки: меняется вместе с темой.
pub fn color_tag(tag: &gtk::TextTag, back: bool, color: Color) {
    paint(tag, back, color);
    COLORS.with_borrow_mut(|tags| {
        tags.retain(|(tag, ..)| tag.upgrade().is_some());
        tags.push((tag.downgrade(), back, color));
    });
}

fn paint(tag: &gtk::TextTag, back: bool, color: Color) {
    if back {
        tag.set_background_rgba(Some(&marker(color)));
        if let Some(text) = on_marker(color) {
            tag.set_foreground_rgba(Some(&rgba(text)));
        }
    } else {
        tag.set_foreground_rgba(Some(&ink(color)));
    }
}

fn apply() {
    let Some(display) = gdk::Display::default() else { return };
    let provider = PROVIDER.with_borrow_mut(|provider| {
        let new = || {
            let provider = gtk::CssProvider::new();
            let priority = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION;
            gtk::style_context_add_provider_for_display(&display, &provider, priority);
            provider
        };
        provider.get_or_insert_with(new).clone()
    });
    provider.load_from_string(&css(index(), adw::StyleManager::default().is_dark()));
    let color = link_color();
    LINKS.with_borrow(|links| {
        for tag in links.iter().filter_map(|link| link.upgrade()) {
            tag.set_foreground_rgba(Some(&color));
        }
    });
    COLORS.with_borrow(|tags| {
        for (tag, back, color) in tags {
            if let Some(tag) = tag.upgrade() {
                paint(&tag, *back, *color);
            }
        }
    });
    INDENTS.with_borrow(|tags| {
        for (tag, base, indent) in tags {
            if let Some(tag) = tag.upgrade() {
                tag.set_left_margin(base + zoomed(*indent));
            }
        }
    });
}

impl Palette {
    pub fn scheme(&self, dark: bool) -> &Scheme {
        if dark { &self.dark } else { &self.light }
    }

    /// Эти две в Ptyxis берут цвет выделения из системы.
    fn has_accent(&self) -> bool {
        self.id != DEFAULT && self.id != "high-contrast"
    }
}

impl Scheme {
    /// Цвет кнопок и выделения: заметен на фоне.
    fn accent(&self) -> u32 {
        readable(self.colors[3], self.back, 3.0)
    }

    fn link(&self) -> u32 {
        readable(self.colors[3], self.back, 4.5)
    }
}

/// Цвета окон для выбранной палитры и карточки всех палитр для настроек.
fn css(index: usize, dark: bool) -> String {
    let mut css = String::new();
    let zoom = zoom() as f32 / 100.0;
    let _ = writeln!(css, ".note-text {{ font-size: {}pt; }}", 11.0 * zoom);
    let _ = writeln!(css, ".note-title {{ font-size: {}em; }}", 1.36 * zoom);
    let palette = &PALETTES[index];
    let s = palette.scheme(dark);
    if palette.id != DEFAULT {
        let text = readable(s.text, s.back, 4.5);
        let raised = mix(s.back, text, 0.07);
        let header = s.header.unwrap_or(mix(s.back, text, 0.05));
        for (names, color) in [
            (&["window_bg_color", "view_bg_color", "headerbar_backdrop_color"][..], s.back),
            (&["dialog_bg_color", "popover_bg_color", "overview_bg_color"], raised),
            (&["headerbar_bg_color", "sidebar_bg_color", "secondary_sidebar_bg_color"], header),
            (
                &[
                    "window_fg_color",
                    "view_fg_color",
                    "headerbar_fg_color",
                    "sidebar_fg_color",
                    "secondary_sidebar_fg_color",
                    "dialog_fg_color",
                    "popover_fg_color",
                    "card_fg_color",
                ],
                text,
            ),
        ] {
            for name in names {
                let _ = writeln!(css, "@define-color {name} #{color:06x};");
            }
        }
        let _ = writeln!(css, "@define-color card_bg_color alpha(#{text:06x}, 0.08);");
    }
    if palette.has_accent() {
        let accent = s.accent();
        let on_accent = if contrast(accent, 0xffffff) >= 3.0 { 0xffffff } else { 0x000000 };
        let _ = writeln!(css, "@define-color accent_bg_color #{accent:06x};");
        let _ = writeln!(css, "@define-color accent_fg_color #{on_accent:06x};");
        let _ = writeln!(css, "@define-color accent_color #{:06x};", s.link());
    }
    for palette in &PALETTES {
        let (id, s) = (palette.id, palette.scheme(dark));
        let _ = writeln!(
            css,
            ".palette-{id} {{ background-color: #{:06x}; color: #{:06x}; }}",
            s.back, s.text
        );
        let title = if dark { 0xffffff } else { 0x000000 };
        let _ = writeln!(css, ".palette-{id} .heading {{ color: #{title:06x}; }}");
        for (i, color) in s.colors.iter().enumerate() {
            let _ =
                writeln!(css, ".palette-{id} .swatch-{i} {{ background-color: #{color:06x}; }}");
        }
    }
    css
}

fn channels(color: u32) -> [f32; 3] {
    [16, 8, 0].map(|shift| (color >> shift & 0xff) as f32 / 255.0)
}

fn rgba(color: u32) -> gdk::RGBA {
    let [r, g, b] = channels(color);
    gdk::RGBA::new(r, g, b, 1.0)
}

fn mix(from: u32, to: u32, part: f32) -> u32 {
    let (from, to) = (channels(from), channels(to));
    (0..3).fold(0, |color, i| {
        let value = from[i] + (to[i] - from[i]) * part;
        color << 8 | (value * 255.0).round() as u32
    })
}

/// Контраст по WCAG, от 1 до 21.
fn contrast(a: u32, b: u32) -> f32 {
    let light = |color| {
        let [r, g, b] = channels(color)
            .map(|c| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) });
        0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
    };
    let (a, b) = (light(a), light(b));
    a.max(b) / a.min(b)
}

/// Ближайший к `color` оттенок, который различим на фоне `back`. У терминальных
/// палитр встречается тёмно-синий на чёрном.
fn readable(color: u32, back: u32, least: f32) -> u32 {
    let end = if contrast(back, 0xffffff) > contrast(back, 0) { 0xffffff } else { 0 };
    let steps = (0..=20).map(|i| mix(color, end, i as f32 / 20.0));
    steps.into_iter().find(|c| contrast(*c, back) >= least).unwrap_or(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_palette_is_readable() {
        for palette in &PALETTES {
            for s in [&palette.light, &palette.dark] {
                assert!(contrast(readable(s.text, s.back, 4.5), s.back) >= 4.5, "{}", palette.name);
                assert!(contrast(s.accent(), s.back) >= 3.0, "{}", palette.name);
                assert!(contrast(s.link(), s.back) >= 4.5, "{}", palette.name);
            }
        }
        assert_eq!(readable(0xffffff, 0, 4.5), 0xffffff);
    }

    #[test]
    fn default_keeps_system_colors() {
        assert!(!css(default(), true).contains("@define-color"));
        let nord = PALETTES.iter().position(|p| p.id == "nord").unwrap();
        assert!(css(nord, true).contains("@define-color window_bg_color #2e3440;"));
        assert!(css(nord, false).contains("@define-color window_bg_color #e5e9f0;"));
    }
}
