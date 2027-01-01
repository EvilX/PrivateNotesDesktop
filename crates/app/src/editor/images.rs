//! Картинки заметок.

use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;
use gtk::{gdk, glib};
use private_notes_core::store::{Id, Store};
use std::path::Path;

const MAX_WIDTH: i32 = 640;

/// Картинка из адреса `attachment:<id>`. Картинки с чужих сайтов не загружаются:
/// запрос выдал бы, что заметку открыли.
pub fn load(store: &Store, target: &str) -> Option<gdk::Paintable> {
    let id: Id = target.strip_prefix("attachment:")?.parse().ok()?;
    from_file(&store.attachment(id).ok()??.path)
}

#[allow(deprecated)] // другого способа уменьшить картинку при чтении нет
fn from_file(path: &Path) -> Option<gdk::Paintable> {
    let width = Pixbuf::file_info(path).map_or(0, |(_, width, _)| width);
    if width > MAX_WIDTH
        && let Ok(pixbuf) = Pixbuf::from_file_at_scale(path, MAX_WIDTH, -1, true)
    {
        return Some(gdk::Texture::for_pixbuf(&pixbuf).upcast());
    }
    Some(gdk::Texture::from_filename(path).ok()?.upcast())
}

/// Форматы, которые сервер показывает как картинки; остальные становятся PNG.
pub fn supported(bytes: Vec<u8>) -> Option<Vec<u8>> {
    let known = bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(b"\xff\xd8\xff")
        || bytes.starts_with(b"GIF8")
        || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"));
    let data = glib::Bytes::from_owned(bytes);
    let texture = gdk::Texture::from_bytes(&data).ok()?;
    Some(if known { data.to_vec() } else { texture.save_to_png_bytes().to_vec() })
}
