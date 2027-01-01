//! Размер картинки в конце подписи, как в Obsidian: `![План|300](адрес)`.

/// Делит подпись на название и ширину. Высоту (`300x200`) понимаем, но не применяем:
/// пропорции сохраняются.
pub fn split_alt(alt: &str) -> (&str, Option<u32>) {
    let number = |text: &str| {
        let digits = (1..=4).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| text.parse::<u32>().ok()).flatten()
    };
    let Some((name, size)) = alt.rsplit_once('|') else { return (alt, None) };
    let (width, height) = size.split_once('x').unwrap_or((size, "1"));
    match (number(width), number(height)) {
        (Some(width), Some(_)) if width > 0 => (name, Some(width)),
        _ => (alt, None),
    }
}

/// `None` — картинка снова показывается в своём размере.
pub fn with_width(alt: &str, width: Option<u32>) -> String {
    let (name, _) = split_alt(alt);
    width.map_or(name.into(), |width| format!("{name}|{width}"))
}
