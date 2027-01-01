//! Файлы заметки: список, добавление, открытие, сохранение и удаление.

use crate::dialogs::{confirm, popup_menu};
use crate::online::{Rows, message, request, row, toast};
use crate::tr;
use adw::prelude::*;
use gtk::{gio, glib};
use private_notes_core::http::HttpRemote;
use private_notes_core::remote::{RAttachment, Remote, RemoteError, ServerId};
use std::cell::RefCell;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

/// Имя, которое безопасно для файла на этом компьютере.
pub fn safe_name(name: &str) -> String {
    const MAX: usize = 200;
    let name = name.replace('/', "_");
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    let name = name.trim_start_matches('.').trim();
    if name.is_empty() {
        return "file".into();
    }
    if name.len() <= MAX {
        return name.into();
    }
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if extension.len() < 20 => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    let mut end = (MAX - extension.len()).min(stem.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{extension}", &stem[..end])
}

fn opened_dir() -> PathBuf {
    glib::user_cache_dir().join("private-notes").join("opened")
}

/// Убирает копии файлов, которые открывали в других программах.
pub fn forget_opened() {
    let _ = std::fs::remove_dir_all(opened_dir());
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(true).write(true).mode(0o600).open(path)?.write_all(bytes)
}

/// Скачивает файл и открывает его в программе по умолчанию.
pub fn open(
    parent: &impl IsA<gtk::Widget>,
    remote: &HttpRemote,
    id: ServerId,
    failed: impl Fn(&str) + 'static,
) {
    let window = parent.root().and_downcast::<gtk::Window>();
    let call = move |r: &HttpRemote| {
        // Адрес из списка мог устареть, поэтому берётся новый.
        let file = r.attachment(id)?;
        let path = opened_dir().join(id.to_string()).join(safe_name(&file.filename));
        let bytes = r.download(&file.url)?;
        Ok(write_private(&path, &bytes).map(|()| path))
    };
    request(remote, call, move |result| {
        let path = match result {
            Ok(Ok(path)) => path,
            Ok(Err(e)) => return failed(&e.to_string()),
            Err(e) => return failed(&message(&e)),
        };
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
        launcher.launch(window.as_ref(), gio::Cancellable::NONE, move |result| {
            if let Err(e) = result
                && !e.matches(gtk::DialogError::Dismissed)
            {
                failed(tr!("Could not open the file", "Не удалось открыть файл"));
            }
        });
    });
}

struct Files {
    dialog: adw::PreferencesDialog,
    remote: HttpRemote,
    note: ServerId,
    list: Rows,
    add: gtk::Button,
    insert: Box<dyn Fn(RAttachment)>,
    deleted: Box<dyn Fn(ServerId)>,
    this: Weak<Files>,
}

/// `insert` вставляет файл в текст, `deleted` сообщает, что на сервере его больше нет.
pub fn show(
    parent: &impl IsA<gtk::Widget>,
    remote: HttpRemote,
    note: ServerId,
    insert: impl Fn(RAttachment) + 'static,
    deleted: impl Fn(ServerId) + 'static,
) -> adw::PreferencesDialog {
    let dialog = adw::PreferencesDialog::builder().title(tr!("Files", "Файлы")).build();
    let files = Rc::new_cyclic(|this: &Weak<Files>| Files {
        dialog: dialog.clone(),
        remote,
        note,
        list: Rows::new(""),
        add: gtk::Button::builder()
            .label(tr!("Add File…", "Добавить файл…"))
            .halign(gtk::Align::Center)
            .css_classes(["suggested-action", "pill"])
            .build(),
        insert: Box::new(insert),
        deleted: Box::new(deleted),
        this: this.clone(),
    });
    let buttons = adw::PreferencesGroup::new();
    buttons.add(&files.add);
    let page = adw::PreferencesPage::new();
    page.add(&files.list.group);
    page.add(&buttons);
    dialog.add(&page);
    let add = files.with(Files::choose);
    files.add.connect_clicked(move |_| add());
    files.load();
    let owner = RefCell::new(Some(files));
    dialog.connect_closed(move |_| {
        owner.take();
    });
    dialog.present(Some(parent));
    dialog
}

impl Files {
    fn with(&self, run: impl Fn(&Files) + 'static) -> impl Fn() + 'static {
        let this = self.this.clone();
        move || {
            if let Some(files) = this.upgrade() {
                run(&files);
            }
        }
    }

    fn load(&self) {
        let (this, note) = (self.this.clone(), self.note);
        request(
            &self.remote,
            move |r| Ok(r.note(note)?.attachments),
            move |result| {
                let Some(files) = this.upgrade() else { return };
                match result {
                    Ok(list) if list.is_empty() => {
                        let empty = row(tr!("No files yet", "Файлов пока нет"), "");
                        files.list.show(vec![empty.upcast()]);
                    }
                    Ok(list) => {
                        files.list.show(list.into_iter().map(|file| files.row(file)).collect())
                    }
                    Err(e) => files.list.failed(&e, files.with(Self::load)),
                }
            },
        );
    }

    fn row(&self, file: RAttachment) -> gtk::Widget {
        let row = row(&file.filename, &glib::format_size(file.size));
        let icon =
            if file.is_image { "image-x-generic-symbolic" } else { "mail-attachment-symbolic" };
        row.add_prefix(&gtk::Image::from_icon_name(icon));
        row.set_activatable(true);
        let id = file.id;
        let open = self.with(move |files| files.open(id));
        row.connect_activated(move |_| open());
        let button = gtk::Button::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(tr!("File Actions", "Действия с файлом"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let this = self.this.clone();
        button.connect_clicked(move |button| {
            let Some(files) = this.upgrade() else { return };
            let item = |label, run: fn(&Files, &RAttachment)| {
                let file = file.clone();
                let run: Box<dyn Fn()> = Box::new(files.with(move |files| run(files, &file)));
                (label, true, run)
            };
            popup_menu(
                button,
                None,
                vec![
                    item(tr!("Open", "Открыть"), |files, file| files.open(file.id)),
                    item(
                        tr!("Insert into Text", "Вставить в текст"),
                        |files, file| {
                            (files.insert)(file.clone());
                            files.dialog.close();
                        },
                    ),
                    item(tr!("Save As…", "Сохранить как…"), Self::save),
                    item(tr!("Delete…", "Удалить…"), Self::ask_delete),
                ],
            );
        });
        row.add_suffix(&button);
        row.upcast()
    }

    fn open(&self, id: ServerId) {
        let dialog = self.dialog.downgrade();
        open(&self.dialog, &self.remote, id, move |text| {
            if let Some(dialog) = dialog.upgrade() {
                toast(&dialog, text);
            }
        });
    }

    fn window(&self) -> Option<gtk::Window> {
        self.dialog.root().and_downcast()
    }

    fn choose(&self) {
        let (this, window) = (self.this.clone(), self.window());
        glib::spawn_future_local(async move {
            let dialog = gtk::FileDialog::builder().title(tr!("Add File", "Добавить файл")).build();
            let Ok(file) = dialog.open_future(window.as_ref()).await else { return };
            let bytes = file.load_contents_future().await;
            let Some(files) = this.upgrade() else { return };
            match bytes {
                Ok((bytes, _)) => {
                    let name = file.basename().map_or("file".into(), |n| n.display().to_string());
                    files.upload(name, bytes.to_vec());
                }
                Err(e) => toast(&files.dialog, &e.to_string()),
            }
        });
    }

    fn upload(&self, name: String, bytes: Vec<u8>) {
        let (this, note) = (self.this.clone(), self.note);
        self.add.set_sensitive(false);
        self.add.set_label(tr!("Uploading…", "Загрузка…"));
        request(
            &self.remote,
            move |r| r.upload(note, &name, &bytes),
            move |result| {
                let Some(files) = this.upgrade() else { return };
                files.add.set_sensitive(true);
                files.add.set_label(tr!("Add File…", "Добавить файл…"));
                match result {
                    Ok(_) => files.load(),
                    Err(e) => toast(&files.dialog, &message(&e)),
                }
            },
        );
    }

    fn save(&self, file: &RAttachment) {
        let (this, window, remote) = (self.this.clone(), self.window(), self.remote.clone());
        let (id, name) = (file.id, safe_name(&file.filename));
        glib::spawn_future_local(async move {
            let dialog = gtk::FileDialog::builder()
                .title(tr!("Save File", "Сохранить файл"))
                .initial_name(name)
                .build();
            let Ok(target) = dialog.save_future(window.as_ref()).await else { return };
            request(
                &remote,
                move |r| r.attachment(id).and_then(|file| r.download(&file.url)),
                move |result| {
                    glib::spawn_future_local(async move {
                        let text = match result {
                            Ok(bytes) => {
                                let flags = gio::FileCreateFlags::REPLACE_DESTINATION;
                                let saved =
                                    target.replace_contents_future(bytes, None, false, flags);
                                match saved.await {
                                    Ok(_) => tr!("Saved", "Сохранено").to_owned(),
                                    Err((_, e)) => e.to_string(),
                                }
                            }
                            Err(e) => message(&e),
                        };
                        if let Some(files) = this.upgrade() {
                            toast(&files.dialog, &text);
                        }
                    });
                },
            );
        });
    }

    fn ask_delete(&self, file: &RAttachment) {
        let id = file.id;
        confirm(
            &self.dialog,
            &tr!("Delete “{}”?", "Удалить «{}»?").replace("{}", &file.filename),
            tr!(
                "It will also disappear from the text of the note",
                "Он пропадёт и из текста заметки"
            ),
            tr!("Delete", "Удалить"),
            self.with(move |files| files.delete(id)),
        );
    }

    fn delete(&self, id: ServerId) {
        let this = self.this.clone();
        request(
            &self.remote,
            move |r| r.delete_attachment(id),
            move |result| {
                let Some(files) = this.upgrade() else { return };
                match result {
                    Ok(()) | Err(RemoteError::NotFound) => (files.deleted)(id),
                    Err(e) => toast(&files.dialog, &message(&e)),
                }
                files.load();
            },
        );
    }
}
