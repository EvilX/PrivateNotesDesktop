//! Вложения заметки: список, добавление, открытие, сохранение и удаление.

use crate::dialogs::{ask_name, confirm, popup_menu};
use crate::dragging::{self, Item};
use crate::online::{Rows, icon_button, message, request, row};
use crate::size::format_size;
use crate::tr;
use adw::prelude::*;
use gtk::{gio, glib};
use private_notes_core::http::HttpRemote;
use private_notes_core::remote::{RAttachment, Remote, RemoteError, ServerId};
use std::cell::{Cell, RefCell};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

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

/// Скачанные файлы, кроме картинок заметок: те хранит база. У каждого свой каталог.
pub fn cache_dir() -> PathBuf {
    glib::user_cache_dir().join("private-notes").join("files")
}

fn cached(dir: &Path) -> Option<(String, PathBuf)> {
    let file = std::fs::read_dir(dir).ok()?.flatten().next()?;
    Some((file.file_name().into_string().ok()?, file.path()))
}

pub fn cache_size(cache: &Path) -> u64 {
    let Ok(dirs) = std::fs::read_dir(cache) else { return 0 };
    let files = dirs.flatten().filter_map(|dir| cached(&dir.path()));
    files.filter_map(|(_, path)| path.metadata().ok()).map(|file| file.len()).sum()
}

pub fn clear_cache(cache: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(cache) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Скачивает файл по свежему адресу: адрес из списка мог устареть.
pub fn download(remote: &HttpRemote, id: ServerId) -> Result<(RAttachment, Vec<u8>), RemoteError> {
    let file = remote.attachment(id)?;
    let bytes = remote.download(&file.url)?;
    // Вместо файла могла прийти страница входа в Wi-Fi.
    if bytes.len() as u64 != file.size {
        return Err(RemoteError::Offline);
    }
    Ok((file, bytes))
}

/// Имя и содержимое файла из кэша, а если его там нет — с сервера.
pub fn fetch(
    remote: &HttpRemote,
    id: ServerId,
    cache: &Path,
) -> Result<(String, Vec<u8>), RemoteError> {
    let dir = cache.join(id.to_string());
    if let Some((name, path)) = cached(&dir)
        && let Ok(bytes) = std::fs::read(path)
    {
        return Ok((name, bytes));
    }
    let (file, bytes) = download(remote, id)?;
    let name = safe_name(&file.filename);
    // Сначала рядом: прерванная запись не должна сойти за целый файл.
    let partial = cache.join(format!("{id}.part"));
    let saved = write_private(&partial, &bytes)
        .and_then(|()| std::fs::create_dir_all(&dir))
        .and_then(|()| std::fs::rename(&partial, dir.join(&name)));
    if let Err(e) = saved {
        // Файл уже скачан, кэш только ускорил бы следующее открытие.
        eprintln!("кэш: {e}");
        let _ = std::fs::remove_file(partial);
    }
    Ok((name, bytes))
}

/// Открывает копию файла, который лежит на этом компьютере.
pub fn open_copy(
    window: &impl IsA<gtk::Window>,
    id: ServerId,
    name: &str,
    file: &Path,
    failed: impl Fn(&str) + 'static,
) {
    let path = opened_dir().join(id.to_string()).join(safe_name(name));
    match std::fs::read(file).and_then(|bytes| write_private(&path, &bytes)) {
        Ok(()) => launch(Some(window.upcast_ref()), &path, failed),
        Err(e) => failed(&e.to_string()),
    }
}

fn launch(window: Option<&gtk::Window>, path: &Path, failed: impl Fn(&str) + 'static) {
    let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
    launcher.launch(window, gio::Cancellable::NONE, move |result| {
        if let Err(e) = result
            && !e.matches(gtk::DialogError::Dismissed)
        {
            failed(tr!("Could not open the file", "Не удалось открыть файл"));
        }
    });
}

/// Открывает файл в программе по умолчанию.
pub fn open(
    parent: &impl IsA<gtk::Widget>,
    remote: &HttpRemote,
    id: ServerId,
    failed: impl Fn(&str) + 'static,
) {
    let window = parent.root().and_downcast::<gtk::Window>();
    let call = move |r: &HttpRemote| {
        let (name, bytes) = fetch(r, id, &cache_dir())?;
        // Копия: программа может изменить файл, а в кэше он должен остаться как на сервере.
        let path = opened_dir().join(id.to_string()).join(name);
        Ok(write_private(&path, &bytes).map(|()| path))
    };
    request(remote, call, move |result| {
        let path = match result {
            Ok(Ok(path)) => path,
            Ok(Err(e)) => return failed(&e.to_string()),
            Err(e) => return failed(&message(&e)),
        };
        launch(window.as_ref(), &path, failed);
    });
}

pub enum FileEvent {
    /// Число и общий объём файлов. `None`, пока они неизвестны.
    Count(Option<(usize, u64)>),
    /// Вставить файл в текст.
    Insert(RAttachment),
    /// Файлы выбрали кнопкой над текстом и загрузили: вставить их по порядку.
    Uploaded(Vec<(RAttachment, Vec<u8>)>),
    /// Перенести в другую заметку.
    Move(RAttachment),
    /// Файл потянули.
    Dragged,
    /// Файла в заметке больше нет.
    Deleted(ServerId),
    Message(String),
    Close,
}

/// Ждём, пока перестанут листать заметки, чтобы не запрашивать каждую.
const LOAD_DELAY: Duration = Duration::from_millis(200);

/// Панель с файлами открытой заметки.
pub struct Files {
    root: gtk::ScrolledWindow,
    list: Rows,
    files: RefCell<Vec<RAttachment>>,
    add: gtk::Button,
    remote: RefCell<Option<HttpRemote>>,
    note: Cell<Option<ServerId>>,
    /// Для какого состояния показан список: есть ли сервер и сколько на нём картинок.
    shown: Cell<Option<(bool, usize)>>,
    /// Номер последнего запроса: ответы на прежние не нужны.
    turn: Cell<u32>,
    failed: Cell<bool>,
    listener: Box<dyn Fn(FileEvent)>,
    this: Weak<Files>,
}

impl Files {
    pub fn new(listener: impl Fn(FileEvent) + 'static) -> Rc<Self> {
        let files = Rc::new_cyclic(|this: &Weak<Files>| Files {
            root: gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).build(),
            list: Rows::new(""),
            files: RefCell::default(),
            add: gtk::Button::with_label(tr!("Attach Files…", "Прикрепить файлы…")),
            remote: RefCell::default(),
            note: Cell::default(),
            shown: Cell::default(),
            turn: Cell::default(),
            failed: Cell::default(),
            listener: Box::new(listener),
            this: this.clone(),
        });
        let title = gtk::Label::builder()
            .label(tr!("Attachments", "Вложения"))
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["heading"])
            .build();
        let close = files.with(|files| (files.listener)(FileEvent::Close));
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        header.append(&title);
        header.append(&icon_button("window-close-symbolic", tr!("Close", "Закрыть"), close));
        let add = files.with(|files| files.choose(false));
        files.add.connect_clicked(move |_| add());
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(12)
            .build();
        content.append(&header);
        content.append(&files.add);
        content.append(&files.list.group);
        files.root.set_child(Some(&content));
        files.add.set_sensitive(false);
        files
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    fn with(&self, run: impl Fn(&Files) + 'static) -> impl Fn() + 'static {
        let this = self.this.clone();
        move || {
            if let Some(files) = this.upgrade() {
                run(&files);
            }
        }
    }

    fn message(&self, text: &str) {
        (self.listener)(FileEvent::Message(text.into()));
    }

    /// Показывает файлы заметки `note`. `images` — сколько её картинок уже отправлено,
    /// `changed` — на сервере что-то изменилось.
    pub fn follow(
        &self,
        remote: Option<HttpRemote>,
        note: Option<ServerId>,
        images: usize,
        changed: bool,
    ) {
        let online = remote.is_some();
        let old = self.shown.replace(Some((online, images)));
        let same = self.note.replace(note) == note && old.is_some_and(|(was, _)| was == online);
        if same && !changed && old == Some((online, images)) {
            return;
        }
        *self.remote.borrow_mut() = remote;
        if !same {
            self.turn.set(self.turn.get() + 1);
            self.failed.set(false);
            self.files.borrow_mut().clear();
            self.add.set_sensitive(online && note.is_some());
            (self.listener)(FileEvent::Count(None));
            self.list.show(vec![
                row(
                    match (online, note) {
                        (false, _) => {
                            tr!("There is no connection to the server", "Нет связи с сервером")
                        }
                        (_, None) => {
                            tr!("The note is not on the server yet", "Заметки ещё нет на сервере")
                        }
                        _ => tr!("Loading…", "Загрузка…"),
                    },
                    "",
                )
                .upcast(),
            ]);
        }
        if online && note.is_some() {
            let turn = self.turn.get() + 1;
            self.turn.set(turn);
            let load = self.with(move |files| {
                if files.turn.get() == turn {
                    files.load();
                }
            });
            glib::timeout_add_local_once(LOAD_DELAY, load);
        }
    }

    /// Связь появилась: повторяет неудавшийся запрос.
    pub fn retry(&self) {
        if self.failed.get() {
            self.load();
        }
    }

    fn load(&self) {
        let (Some(remote), Some(note)) = (self.remote.borrow().clone(), self.note.get()) else {
            return;
        };
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        let this = self.this.clone();
        request(
            &remote,
            move |r| Ok(r.note(note)?.attachments),
            move |result| {
                let Some(files) = this.upgrade().filter(|f| f.turn.get() == turn) else { return };
                files.failed.set(result.is_err());
                let count = result.as_ref().ok();
                let count = count.map(|l| (l.len(), l.iter().map(|file| file.size).sum()));
                (files.listener)(FileEvent::Count(count));
                *files.files.borrow_mut() = result.as_ref().cloned().unwrap_or_default();
                match result {
                    Ok(list) if list.is_empty() => {
                        let empty = row(tr!("No attachments yet", "Вложений пока нет"), "");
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

    /// Файл открытой заметки.
    pub fn find(&self, id: ServerId) -> Option<RAttachment> {
        self.files.borrow().iter().find(|file| file.id == id).cloned()
    }

    fn row(&self, file: RAttachment) -> gtk::Widget {
        let row = row(&file.filename, &format_size(file.size));
        let icon =
            if file.is_image { "image-x-generic-symbolic" } else { "mail-attachment-symbolic" };
        row.add_prefix(&gtk::Image::from_icon_name(icon));
        row.set_activatable(true);
        row.set_title_lines(1);
        row.set_tooltip_text(Some(&file.filename));
        let id = file.id;
        let open = self.with(move |files| files.open(id));
        row.connect_activated(move |_| open());
        let drag = self.with(|files| (files.listener)(FileEvent::Dragged));
        let drag = Rc::new(drag);
        dragging::source(&row, move || {
            // Не сразу: сначала со строки снимают изображение для указателя.
            let drag = drag.clone();
            glib::idle_add_local_once(move || drag());
            Some(Item::File(id))
        });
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
                        |files, file| (files.listener)(FileEvent::Insert(file.clone())),
                    ),
                    item(tr!("Save As…", "Сохранить как…"), Self::save),
                    item(tr!("Rename…", "Переименовать…"), Self::ask_rename),
                    item(
                        tr!("Move to Another Note…", "Перенести в другую заметку…"),
                        |files, file| (files.listener)(FileEvent::Move(file.clone())),
                    ),
                    item(tr!("Delete…", "Удалить…"), Self::ask_delete),
                ],
            );
        });
        row.add_suffix(&button);
        row.upcast()
    }

    fn open(&self, id: ServerId) {
        let Some(remote) = self.remote.borrow().clone() else { return };
        let this = self.this.clone();
        open(&self.root, &remote, id, move |text| {
            if let Some(files) = this.upgrade() {
                files.message(text);
            }
        });
    }

    fn window(&self) -> Option<gtk::Window> {
        self.root.root().and_downcast()
    }

    /// Спрашивает, какие файлы добавить к заметке. `insert` — вставить их и в текст.
    pub fn choose(&self, insert: bool) {
        let (Some(remote), Some(note)) = (self.remote.borrow().clone(), self.note.get()) else {
            return;
        };
        let (this, window) = (self.this.clone(), self.window());
        glib::spawn_future_local(async move {
            let title = tr!("Attach Files", "Прикрепить файлы");
            let dialog = gtk::FileDialog::builder().title(title).build();
            let Ok(chosen) = dialog.open_multiple_future(window.as_ref()).await else { return };
            let mut read = Vec::new();
            for file in chosen.iter::<gio::File>().flatten() {
                let name = file.basename().map_or("file".into(), |n| n.display().to_string());
                match file.load_contents_future().await {
                    Ok((bytes, _)) => read.push((name, bytes.to_vec())),
                    Err(e) => {
                        if let Some(files) = this.upgrade() {
                            files.message(&e.to_string());
                        }
                    }
                }
            }
            if let Some(files) = this.upgrade().filter(|_| !read.is_empty()) {
                files.upload(&remote, note, read, insert);
            }
        });
    }

    pub fn upload(
        &self,
        remote: &HttpRemote,
        note: ServerId,
        chosen: Vec<(String, Vec<u8>)>,
        insert: bool,
    ) {
        let this = self.this.clone();
        if insert {
            // Панель, где видно загрузку, может быть закрыта.
            self.message(tr!("Uploading…", "Загрузка…"));
        }
        self.add.set_sensitive(false);
        self.add.set_label(tr!("Uploading…", "Загрузка…"));
        request(
            remote,
            move |r| {
                let mut sent = Vec::new();
                for (name, bytes) in chosen {
                    match r.upload(note, &name, &bytes) {
                        Ok(file) => sent.push((file, bytes)),
                        // Загруженное до сбоя уже лежит в заметке.
                        Err(e) => return Ok((sent, Some(e))),
                    }
                }
                Ok((sent, None))
            },
            move |result| {
                let Some(files) = this.upgrade() else { return };
                files.add.set_label(tr!("Attach Files…", "Прикрепить файлы…"));
                files
                    .add
                    .set_sensitive(files.remote.borrow().is_some() && files.note.get().is_some());
                let (sent, error) = match result {
                    Ok((sent, error)) => (sent, error),
                    Err(e) => (Vec::new(), Some(e)),
                };
                // В другую заметку, открытую за это время, вставлять нельзя.
                if insert && !sent.is_empty() && files.note.get() == Some(note) {
                    (files.listener)(FileEvent::Uploaded(sent));
                }
                if let Some(e) = error {
                    files.message(&message(&e));
                }
                // Часть файлов могла загрузиться и до ошибки.
                files.load();
            },
        );
    }

    fn save(&self, file: &RAttachment) {
        let Some(remote) = self.remote.borrow().clone() else { return };
        let (this, window) = (self.this.clone(), self.window());
        let (id, name) = (file.id, safe_name(&file.filename));
        glib::spawn_future_local(async move {
            let dialog = gtk::FileDialog::builder()
                .title(tr!("Save File", "Сохранить файл"))
                .initial_name(name)
                .build();
            let Ok(target) = dialog.save_future(window.as_ref()).await else { return };
            request(
                &remote,
                move |r| fetch(r, id, &cache_dir()),
                move |result| {
                    glib::spawn_future_local(async move {
                        let text = match result {
                            Ok((_, bytes)) => {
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
                            files.message(&text);
                        }
                    });
                },
            );
        });
    }

    fn ask_rename(&self, file: &RAttachment) {
        let (this, id, old) = (self.this.clone(), file.id, file.filename.clone());
        let heading = tr!("Rename File", "Переименовать файл");
        ask_name(&self.root, heading, &file.filename, move |name| {
            if let Some(files) = this.upgrade()
                && name != old
            {
                files.rename(id, name);
            }
        });
    }

    pub fn rename(&self, id: ServerId, name: &str) {
        let Some(remote) = self.remote.borrow().clone() else { return };
        let (this, name) = (self.this.clone(), name.to_owned());
        request(
            &remote,
            move |r| r.rename_attachment(id, &name),
            move |result| {
                // Имя хранит и скачанная копия: с прежним она открывалась бы дальше.
                let _ = std::fs::remove_dir_all(cache_dir().join(id.to_string()));
                let Some(files) = this.upgrade() else { return };
                if let Err(e) = result {
                    files.message(&message(&e));
                }
                files.load();
            },
        );
    }

    fn ask_delete(&self, file: &RAttachment) {
        let id = file.id;
        confirm(
            &self.root,
            &tr!("Delete “{}”?", "Удалить «{}»?").replace("{}", &file.filename),
            tr!(
                "It will go to the trash. The text of the note will no longer show it",
                "Он попадёт в корзину. В тексте заметки его не станет видно"
            ),
            tr!("Delete", "Удалить"),
            self.with(move |files| files.delete(id)),
        );
    }

    fn delete(&self, id: ServerId) {
        let Some(remote) = self.remote.borrow().clone() else { return };
        let this = self.this.clone();
        request(
            &remote,
            move |r| r.delete_attachment(id),
            move |result| {
                let Some(files) = this.upgrade() else { return };
                match result {
                    Ok(()) | Err(RemoteError::NotFound) => {
                        let _ = std::fs::remove_dir_all(cache_dir().join(id.to_string()));
                        (files.listener)(FileEvent::Deleted(id))
                    }
                    Err(e) => files.message(&message(&e)),
                }
                files.load();
            },
        );
    }
}
