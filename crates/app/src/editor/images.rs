//! Картинки заметок.

use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};
use private_notes_core::store::{Id, Store};
use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

/// Ширина картинки, для которой размер не выбран.
const NATURAL_WIDTH: i32 = 640;
/// Больше этого в памяти не держим и не показываем.
pub const MAX_WIDTH: i32 = 800;

mod imp {
    use super::*;
    use std::cell::OnceCell;

    #[derive(Default)]
    pub struct Picture {
        pub image: OnceCell<gdk::Paintable>,
        pub width: Cell<i32>,
        pub limit: OnceCell<Rc<Cell<i32>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Picture {
        const NAME: &'static str = "PrivateNotesPicture";
        type Type = super::Picture;
        type Interfaces = (gdk::Paintable,);
    }

    impl ObjectImpl for Picture {}

    impl PaintableImpl for Picture {
        fn intrinsic_width(&self) -> i32 {
            self.limit.get().map_or(0, |limit| self.width.get().min(limit.get()).max(1))
        }

        fn intrinsic_height(&self) -> i32 {
            let Some(image) = self.image.get() else { return 0 };
            let (width, height) = (image.intrinsic_width().max(1), image.intrinsic_height());
            (self.intrinsic_width() as f64 * height as f64 / width as f64).round().max(1.0) as i32
        }

        fn snapshot(&self, snapshot: &gdk::Snapshot, width: f64, height: f64) {
            if let Some(image) = self.image.get() {
                image.snapshot(snapshot, width, height);
            }
        }
    }
}

glib::wrapper! {
    /// Картинка выбранной ширины, которая не бывает шире поля.
    pub struct Picture(ObjectSubclass<imp::Picture>) @implements gdk::Paintable;
}

impl Picture {
    /// `limit` — ширина поля: она меняется вместе с окном.
    pub fn new(image: &gdk::Paintable, width: Option<u32>, limit: Rc<Cell<i32>>) -> Self {
        let width = match width {
            Some(width) => (width as i32).min(MAX_WIDTH),
            None => image.intrinsic_width().min(NATURAL_WIDTH),
        };
        let picture: Self = glib::Object::new();
        let imp = picture.imp();
        imp.width.set(width);
        let _ = (imp.image.set(image.clone()), imp.limit.set(limit));
        picture
    }

    /// Та же картинка для поля другой ширины.
    pub fn with_limit(&self, limit: Rc<Cell<i32>>) -> Self {
        let imp = self.imp();
        let picture: Self = glib::Object::new();
        picture.imp().width.set(imp.width.get());
        if let Some(image) = imp.image.get() {
            let _ = picture.imp().image.set(image.clone());
        }
        let _ = picture.imp().limit.set(limit);
        picture
    }
}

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
