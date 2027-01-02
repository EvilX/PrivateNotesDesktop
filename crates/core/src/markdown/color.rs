//! Цвет в markdown: `<span style="color:#…;background-color:#…">` для текста и
//! `<!-- bg:#… -->` в начале ячейки. Другая запись цветом не считается.

use std::fmt;
use std::str::FromStr;

/// Цвет `#rrggbb`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color(pub [u8; 3]);

impl FromStr for Color {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let digits = text.strip_prefix('#').ok_or(())?;
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(());
        }
        let number = u32::from_str_radix(digits, 16).map_err(|_| ())?;
        let [_, r, g, b] = number.to_be_bytes();
        Ok(Color([r, g, b]))
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let [r, g, b] = self.0;
        write!(f, "#{r:02x}{g:02x}{b:02x}")
    }
}

impl fmt::Debug for Color {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Цвет текста и фон под ним из открывающего тега.
pub(super) fn read_span(html: &str) -> Option<(Option<Color>, Option<Color>)> {
    let html = html.to_ascii_lowercase();
    let style = html.strip_prefix("<span style=\"")?.strip_suffix("\">")?.trim_end();
    let (mut ink, mut marker) = (None, None);
    for rule in style.strip_suffix(';').unwrap_or(style).split(';') {
        let (name, color) = rule.split_once(':')?;
        let place = match name.trim() {
            "color" => &mut ink,
            "background-color" => &mut marker,
            _ => return None,
        };
        if place.replace(color.trim().parse().ok()?).is_some() {
            return None;
        }
    }
    Some((ink, marker))
}

pub(super) fn is_end(html: &str) -> bool {
    html.eq_ignore_ascii_case("</span>")
}

pub(super) fn write_span(ink: Option<Color>, marker: Option<Color>) -> String {
    let ink = ink.map(|c| format!("color:{c}"));
    let marker = marker.map(|c| format!("background-color:{c}"));
    let style: Vec<String> = ink.into_iter().chain(marker).collect();
    format!("<span style=\"{}\">", style.join(";"))
}

pub(super) fn read_cell(html: &str) -> Option<Color> {
    let html = html.to_ascii_lowercase();
    let text = html.strip_prefix("<!--")?.strip_suffix("-->")?.trim();
    text.strip_prefix("bg:")?.parse().ok()
}

pub(super) fn write_cell(color: Color) -> String {
    format!("<!-- bg:{color} -->")
}
