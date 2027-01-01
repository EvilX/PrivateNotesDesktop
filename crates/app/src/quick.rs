//! Быстрая заметка: маленькое окно, в котором есть только редактор.
//!
//! Это отдельный процесс (`private-notes --quick`): он открывается без главного окна.
//! Черновик лежит в своей базе рядом с основной и переживает закрытие окна.

use crate::app::{self, data_dir};
use crate::dialogs::{category_paths, choose_note_place, confirm};
use crate::editor::{Editor, EditorEvent};
use crate::i18n::lang;
use crate::login::Account;
use crate::secrets::Keyring;
use crate::{APP_ID, config, conflict_suffix, files, i18n, palette, tr};
use adw::prelude::*;
use gdk4_x11::{X11Display, X11Monitor, X11Surface};
use gtk::{gdk, gio, glib};
use private_notes_core::http::{HttpRemote, TokenStore};
use private_notes_core::store::{self, Category, Id, NoteFilter, Project, Store};
use private_notes_core::worker::{Event, Schedule, Worker};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Где на экране открывать окно. Доли свободного места слева и сверху от окна.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Corner(f64, f64);

pub const CORNERS: [(&str, Corner); 5] = [
    ("center", Corner(0.5, 0.5)),
    ("top-left", Corner(0.0, 0.0)),
    ("top-right", Corner(1.0, 0.0)),
    ("bottom-left", Corner(0.0, 1.0)),
    ("bottom-right", Corner(1.0, 1.0)),
];

const CORNER: &str = "quick-corner";
const SIZE: &str = "quick-size";
const PLACE: &str = "quick-place";
/// Действие главного приложения: в базе появилась заметка.
pub const ADDED: &str = "quick-added";

/// Отступ окна от краёв экрана.
const MARGIN: i32 = 20;
const DEFAULT_SIZE: (i32, i32) = (480, 520);
const MIN_SIZE: (i32, i32) = (360, 300);

const POLL: Duration = Duration::from_millis(300);
/// Столько ждём, пока открытое приложение создаст заметку на сервере.
const PATIENCE: Duration = Duration::from_secs(15);

pub fn corner() -> usize {
    let saved = config::get(CORNER).unwrap_or_default();
    CORNERS.iter().position(|(name, _)| *name == saved).unwrap_or(0)
}

pub fn set_corner(index: usize) -> Result<(), glib::Error> {
    config::set(CORNER, CORNERS[index].0)
}

/// Левый верхний угол окна размером `size` в свободной части экрана `area`.
pub fn position(
    Corner(left, top): Corner,
    area: (i32, i32, i32, i32),
    size: (i32, i32),
) -> (i32, i32) {
    let along = |start: i32, room: i32, length: i32, part: f64| {
        let free = (room - length - 2 * MARGIN).max(0);
        start + MARGIN + (free as f64 * part).round() as i32
    };
    (along(area.0, area.2, size.0, left), along(area.1, area.3, size.1, top))
}

fn parse_size(text: &str) -> Option<(i32, i32)> {
    let (width, height) = text.split_once('x')?;
    Some((width.parse().ok()?, height.parse().ok()?))
}

fn size() -> (i32, i32) {
    let (width, height) =
        config::get(SIZE).and_then(|size| parse_size(&size)).unwrap_or(DEFAULT_SIZE);
    (width.max(MIN_SIZE.0), height.max(MIN_SIZE.1))
}

pub type Places = Vec<(Project, Vec<Category>)>;

pub fn places(store: &Store) -> store::Result<Places> {
    let projects = store.projects()?.into_iter();
    projects.map(|project| store.categories(project.id).map(|all| (project, all))).collect()
}

/// Выбранное в настройках место. `None`, если его не выбирали или его больше нет.
pub fn place(store: &Store, places: &Places) -> Option<(Id, Option<Id>)> {
    let saved = store.meta(PLACE).ok()??;
    let (project, category) = saved.split_once(' ')?;
    let project = project.parse().ok()?;
    let (_, categories) = places.iter().find(|(p, _)| p.id == project)?;
    if category.is_empty() {
        return Some((project, None));
    }
    let category = category.parse().ok()?;
    categories.iter().any(|c| c.id == category).then_some((project, Some(category)))
}

/// «Проект / Категория».
pub fn place_name(places: &Places, (project, category): (Id, Option<Id>)) -> String {
    let Some((project, categories)) = places.iter().find(|(p, _)| p.id == project) else {
        return String::new();
    };
    let paths = category_paths(categories);
    match paths.into_iter().find(|(id, _)| Some(*id) == category) {
        Some((_, path)) => format!("{} / {path}", project.name),
        None => project.name.clone(),
    }
}

/// Спрашивает место для быстрых заметок и запоминает его.
pub fn choose_place(
    parent: &impl IsA<gtk::Widget>,
    store: &Rc<Store>,
    done: impl Fn(store::Result<(Id, Option<Id>)>) + 'static,
) {
    let places = match places(store) {
        Ok(places) => places,
        Err(e) => return done(Err(e)),
    };
    let Some((first, _)) = places.first() else { return done(Err(store::Error::NotFound)) };
    let current = place(store, &places).unwrap_or((first.id, None));
    let titles = (
        tr!("Category for Quick Notes", "Категория для быстрых заметок"),
        tr!("Choose", "Выбрать"),
    );
    let store = store.clone();
    choose_note_place(parent, titles, places, current, move |project, category| {
        let text = category.map(|id| id.to_string()).unwrap_or_default();
        let saved = store.set_meta(PLACE, Some(&format!("{project} {text}")));
        done(saved.map(|()| (project, category)));
    });
}

pub fn draft_dir() -> PathBuf {
    data_dir().join("quick")
}

pub fn run() -> glib::ExitCode {
    gio::resources_register_include!("app.gresource").expect("ресурсы собраны вместе с программой");
    i18n::load();
    // В Wayland программа не выбирает место своего окна, поэтому сначала X11.
    gdk::set_allowed_backends("x11,*");
    // По этому имени рабочий стол находит значок.
    glib::set_prgname(Some(APP_ID));
    let app = adw::Application::builder().application_id(format!("{APP_ID}.Quick")).build();
    app.connect_startup(|app| {
        app::styles();
        palette::load();
        app.set_accels_for_action("win.save", &["<Control>s"]);
    });
    app.connect_activate(activate);
    // Свои параметры уже разобраны, а чужих GTK не поймёт.
    app.run_with_args::<&str>(&[])
}

fn activate(app: &adw::Application) {
    // Скрытое окно досылает прошлую заметку.
    if let Some(window) = app.windows().into_iter().find(|w| w.is_visible()) {
        return window.present();
    }
    let store = match Store::open(&data_dir()) {
        Ok(store) => Rc::new(store),
        Err(e) => return app::show_error(app, &e),
    };
    let Some(account) = app::account(&store) else {
        // Сначала вход: им занимается главное приложение.
        if let Ok(program) = std::env::current_exe() {
            let _ = std::process::Command::new(program).spawn();
        }
        return;
    };
    let tokens = Arc::new(Keyring::new(&account.server, &account.email));
    if let Err(e) = Quick::show(app, store, &draft_dir(), account, tokens) {
        app::show_error(app, &e);
    }
}

pub struct Quick {
    window: adw::ApplicationWindow,
    store: Rc<Store>,
    draft: Rc<Store>,
    editor: Rc<Editor>,
    account: Account,
    tokens: Arc<dyn TokenStore>,
    title: adw::WindowTitle,
    toasts: adw::ToastOverlay,
    page: adw::ToolbarView,
    cover: gtk::Box,
    spinner: gtk::Spinner,
    message: gtk::Label,
    leave: gtk::Button,
    /// Сохранённая заметка, которая сейчас отправляется.
    sending: Cell<Option<(Id, Instant)>>,
    worker: RefCell<Option<Worker>>,
    this: Weak<Quick>,
}

/// Черновик один: прежний, если его не сохранили и не отменили.
fn draft_note(draft: &Store) -> store::Result<Id> {
    let project = match draft.projects()?.first() {
        Some(project) => project.id,
        None => draft.create_project("quick")?,
    };
    match draft.notes(project, NoteFilter::All)?.first() {
        Some(note) => Ok(note.id),
        None => draft.create_note(project, None),
    }
}

impl Quick {
    pub fn show(
        app: &adw::Application,
        store: Rc<Store>,
        draft: &Path,
        account: Account,
        tokens: Arc<dyn TokenStore>,
    ) -> store::Result<Rc<Self>> {
        let draft = Rc::new(Store::open(draft)?);
        let note = draft_note(&draft)?;
        let (width, height) = size();
        let quick = Rc::new_cyclic(|this: &Weak<Quick>| Quick {
            window: adw::ApplicationWindow::builder()
                .application(app)
                .title(tr!("Quick Note", "Быстрая заметка"))
                .default_width(width)
                .default_height(height)
                .width_request(MIN_SIZE.0)
                .height_request(MIN_SIZE.1)
                .build(),
            editor: Editor::new(draft.clone()),
            store,
            draft,
            account,
            tokens,
            title: adw::WindowTitle::new(tr!("Quick Note", "Быстрая заметка"), ""),
            toasts: adw::ToastOverlay::new(),
            page: adw::ToolbarView::new(),
            cover: gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(18)
                .css_classes(["quick-cover"])
                .visible(false)
                .build(),
            spinner: gtk::Spinner::builder().width_request(32).height_request(32).build(),
            message: gtk::Label::builder()
                .wrap(true)
                .justify(gtk::Justification::Center)
                .margin_start(24)
                .margin_end(24)
                .build(),
            leave: gtk::Button::builder().halign(gtk::Align::Center).css_classes(["pill"]).build(),
            sending: Cell::default(),
            worker: RefCell::default(),
            this: this.clone(),
        });
        quick.build();
        quick.editor.open(Some(note));
        quick.show_place();
        quick.place_window();
        quick.window.present();
        if quick.editor.title().is_empty() {
            quick.editor.focus_title();
        } else {
            // В заголовке фокус выделил бы его целиком, и первая буква стёрла бы его.
            quick.editor.focus_text();
        }
        Ok(quick)
    }

    pub fn window(&self) -> &adw::ApplicationWindow {
        &self.window
    }

    pub fn editor(&self) -> &Editor {
        &self.editor
    }

    fn with(&self, run: impl Fn(&Quick) + 'static) -> impl Fn() + 'static {
        let this = self.this.clone();
        move || {
            if let Some(quick) = this.upgrade() {
                run(&quick);
            }
        }
    }

    fn build(&self) {
        let header = adw::HeaderBar::builder().title_widget(&self.title).build();
        let cancel = gtk::Button::with_label(tr!("Cancel", "Отмена"));
        let run = self.with(Self::ask_cancel);
        cancel.connect_clicked(move |_| run());
        // На панели редактора скрепка в узкое окно не помещается.
        let attach = gtk::Button::builder()
            .icon_name("mail-attachment-symbolic")
            .tooltip_text(tr!("Attach Files", "Прикрепить файлы"))
            .css_classes(["flat"])
            .build();
        let run = self.with(Self::attach);
        attach.connect_clicked(move |_| run());
        let right = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let save = gtk::Button::builder()
            .label(tr!("Save", "Сохранить"))
            .tooltip_text("Ctrl+S")
            .action_name("win.save")
            .css_classes(["suggested-action"])
            .build();
        right.append(&attach);
        right.append(&save);
        let buttons = gtk::CenterBox::builder()
            .margin_start(12)
            .margin_end(12)
            .margin_top(8)
            .margin_bottom(8)
            .start_widget(&cancel)
            .end_widget(&right)
            .build();
        self.editor.stand_alone();
        self.toasts.set_child(Some(self.editor.widget()));
        self.page.add_top_bar(&header);
        self.page.add_bottom_bar(&buttons);
        self.page.set_bottom_bar_style(adw::ToolbarStyle::RaisedBorder);
        self.page.set_content(Some(&self.toasts));

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .vexpand(true)
            .valign(gtk::Align::Center)
            .build();
        content.append(&self.spinner);
        content.append(&self.message);
        content.append(&self.leave);
        self.cover.append(&content);
        let run = self.with(|quick| quick.window.close());
        self.leave.connect_clicked(move |_| run());
        let overlay = gtk::Overlay::builder().child(&self.page).build();
        overlay.add_overlay(&self.cover);
        self.window.set_content(Some(&overlay));

        let action = gio::SimpleAction::new("save", None);
        let run = self.with(Self::save);
        action.connect_activate(move |_, _| run());
        self.window.add_action(&action);

        let this = self.this.clone();
        self.editor.set_listener(move |event| {
            let Some(quick) = this.upgrade() else { return };
            match event {
                EditorEvent::Message(text) => quick.toast(&text),
                EditorEvent::Attach => quick.attach(),
                EditorEvent::OpenFile(id) => quick.open_file(id),
                // Остальное нужно только заметкам с сервера.
                _ => {}
            }
        });

        // Окно хранит своё состояние, пока его не закроют.
        let keep = RefCell::new(self.this.upgrade());
        self.window.connect_destroy(move |_| {
            keep.take();
        });
        let this = self.this.clone();
        self.window.connect_close_request(move |window| {
            let Some(quick) = this.upgrade() else { return glib::Propagation::Proceed };
            quick.remember_size();
            if quick.sending.get().is_some() {
                // Отправка закончится и без окна.
                window.set_visible(false);
                return glib::Propagation::Stop;
            }
            if quick.editor.flush() { glib::Propagation::Proceed } else { glib::Propagation::Stop }
        });
    }

    fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(&glib::markup_escape_text(text)));
    }

    fn remember_size(&self) {
        let (width, height) = self.window.default_size();
        if !self.window.is_maximized() && (width, height) != size() {
            let _ = config::set(SIZE, &format!("{width}x{height}"));
        }
    }

    /// Куда попадёт заметка — под заголовком окна.
    fn show_place(&self) {
        let places = places(&self.store).unwrap_or_default();
        let name = place(&self.store, &places).map(|place| place_name(&places, place));
        self.title.set_subtitle(&name.unwrap_or_default());
    }

    // Место на экране.

    fn place_window(&self) {
        if !WidgetExt::display(&self.window).is::<X11Display>() {
            return;
        }
        // Пока окно не на своём месте, его не видно: иначе оно бы прыгнуло.
        self.window.set_opacity(0.0);
        let frames = Cell::new(0);
        self.window.add_tick_callback(move |window, _| {
            // Сначала оконный менеджер ставит окно сам.
            frames.set(frames.get() + 1);
            match frames.get() {
                3 => move_window(window),
                6 => {
                    // Размер мог уточниться после первого показа.
                    move_window(window);
                    window.set_opacity(1.0);
                    return glib::ControlFlow::Break;
                }
                _ => {}
            }
            glib::ControlFlow::Continue
        });
    }

    // Вложения.

    fn attach(&self) {
        let (this, window) = (self.this.clone(), self.window.clone());
        glib::spawn_future_local(async move {
            let title = tr!("Attach Files", "Прикрепить файлы");
            let dialog = gtk::FileDialog::builder().title(title).build();
            let Ok(chosen) = dialog.open_multiple_future(Some(&window)).await else { return };
            let mut read = Vec::new();
            for file in chosen.iter::<gio::File>().flatten() {
                let name = file.basename().map_or("file".into(), |n| n.display().to_string());
                match file.load_contents_future().await {
                    Ok((bytes, _)) => read.push((name, bytes.to_vec())),
                    Err(e) => {
                        if let Some(quick) = this.upgrade() {
                            quick.toast(&e.to_string());
                        }
                    }
                }
            }
            if let Some(quick) = this.upgrade() {
                quick.add_files(&read);
            }
        });
    }

    /// Файлы ложатся в черновик и на сервер попадут вместе с заметкой.
    pub fn add_files(&self, files: &[(String, Vec<u8>)]) {
        let Some(note) = self.editor.note() else { return };
        let mut added = Vec::new();
        for (name, bytes) in files {
            match self.draft.add_image(note, name, bytes) {
                Ok(id) => added.push((id, name.as_str())),
                Err(e) => self.toast(&format!("{name}: {e}")),
            }
        }
        self.editor.insert_files(&added);
    }

    fn open_file(&self, id: Id) {
        let Ok(Some(file)) = self.draft.attachment(id) else { return };
        let this = self.this.clone();
        files::open_copy(&self.window, id, &file.filename, &file.path, move |text| {
            if let Some(quick) = this.upgrade() {
                quick.toast(text);
            }
        });
    }

    // Отмена и сохранение.

    /// Текст черновика, если в нём что-то есть.
    fn written(&self) -> Option<store::Note> {
        self.editor.flush();
        let note = self.draft.note(self.editor.note()?).ok()??;
        (!note.info.title.trim().is_empty() || !note.text.trim().is_empty()).then_some(note)
    }

    fn ask_cancel(&self) {
        if self.written().is_none() {
            return self.discard();
        }
        confirm(
            &self.window,
            tr!("Discard the Note?", "Удалить заметку?"),
            tr!("It has not been saved", "Она ещё не сохранена"),
            tr!("Discard", "Удалить"),
            self.with(Self::discard),
        );
    }

    fn discard(&self) {
        self.editor.discard();
        if let Err(e) = self.draft.wipe() {
            return self.toast(&e.to_string());
        }
        self.window.close();
    }

    pub fn save(&self) {
        if self.sending.get().is_some() {
            return;
        }
        if self.written().is_none() {
            return self.toast(tr!("The note is empty", "Заметка пустая"));
        }
        let places = places(&self.store).unwrap_or_default();
        if let Some(place) = place(&self.store, &places) {
            return self.save_to(place);
        }
        let this = self.this.clone();
        choose_place(&self.window, &self.store, move |chosen| {
            let Some(quick) = this.upgrade() else { return };
            match chosen {
                Ok(place) => quick.save_to(place),
                Err(store::Error::NotFound) => quick.toast(tr!(
                    "There are no projects yet. Create one in the app",
                    "Проектов ещё нет. Создайте проект в приложении"
                )),
                Err(e) => quick.toast(&e.to_string()),
            }
        });
    }

    fn save_to(&self, (project, category): (Id, Option<Id>)) {
        let Some(draft) = self.written() else { return };
        let saved = self.store.import_note(&self.draft, draft.info.id, project, category);
        let note = match saved {
            Ok(note) => note,
            Err(e) => return self.toast(&e.to_string()),
        };
        // Заметка уже в основной базе: вторая её копия не нужна.
        self.editor.discard();
        if let Err(e) = self.draft.wipe() {
            eprintln!("черновик: {e}");
        }
        self.sending.set(Some((note, Instant::now())));
        self.page.set_sensitive(false);
        self.cover.set_visible(true);
        self.spinner.start();
        self.message.set_label(tr!("Sending the note…", "Отправка заметки…"));
        self.leave.set_label(tr!("Continue in Background", "Продолжить в фоне"));
        self.leave.grab_focus();
        // Отправляет открытое приложение, а если его нет — этот процесс.
        let helped = tell_app();
        if !helped {
            self.start_worker();
        }
        let this = self.this.clone();
        glib::timeout_add_local(POLL, move || {
            let Some(quick) = this.upgrade() else { return glib::ControlFlow::Break };
            quick.check(helped);
            match quick.sending.get() {
                Some(_) => glib::ControlFlow::Continue,
                None => glib::ControlFlow::Break,
            }
        });
    }

    /// Дошла ли заметка до сервера. `helped` — её отправляет открытое приложение.
    fn check(&self, helped: bool) {
        let Some((note, since)) = self.sending.get() else { return };
        let info = self.store.note(note).ok().flatten().map(|note| note.info);
        if self.store.is_sent(note).unwrap_or(false) || info.is_none() {
            return self.finish();
        }
        if let Some(e) = info.and_then(|info| info.error) {
            let text = tr!("The server rejected the note", "Сервер отклонил заметку");
            return self.give_up(&format!("{text}: {e}"));
        }
        let started = self.store.server_note(note).ok().flatten().is_some();
        if helped && !started && since.elapsed() > PATIENCE {
            self.postpone();
        }
    }

    fn start_worker(&self) {
        let (server, tokens) = (self.account.server.clone(), self.tokens.clone());
        let this = self.this.clone();
        glib::spawn_future_local(async move {
            // Хранилище ключей может ждать, пока пользователь его разблокирует.
            let remote =
                gio::spawn_blocking(move || HttpRemote::new(server, tokens, lang().into())).await;
            let Some(quick) = this.upgrade() else { return };
            let Ok(remote) = remote else { return quick.postpone() };
            let schedule = Schedule {
                interval: None,
                at_start: true,
                delay: Duration::ZERO,
                retry: Duration::from_secs(60),
            };
            let suffix = conflict_suffix().to_owned();
            let (worker, events) = Worker::spawn(data_dir(), Box::new(remote), suffix, schedule);
            *quick.worker.borrow_mut() = Some(worker);
            drop(quick);
            while let Ok(event) = events.recv().await {
                let Some(quick) = this.upgrade() else { return };
                match event {
                    Event::Changed => {}
                    Event::Status { .. } => {
                        quick.check(false);
                        // Синхронизация кончилась, а заметка ещё здесь.
                        if quick.sending.get().is_some() {
                            quick.postpone();
                        }
                    }
                    Event::SessionExpired => quick.give_up(tr!(
                        "The note is saved on this computer. To send it, log in again in the app",
                        "Заметка сохранена на этом компьютере. Чтобы отправить её, войдите в приложении заново"
                    )),
                    Event::Failed(e) => quick.give_up(&e),
                }
            }
        });
    }

    fn postpone(&self) {
        self.give_up(tr!(
            "The note is saved on this computer. The app will send it when the server is available",
            "Заметка сохранена на этом компьютере. Приложение отправит её, когда сервер будет доступен"
        ));
    }

    fn finish(&self) {
        self.stop();
        self.window.destroy();
    }

    /// Заметка останется здесь: сообщает почему.
    fn give_up(&self, text: &str) {
        if self.sending.get().is_none() {
            return;
        }
        self.stop();
        if !self.window.is_visible() {
            return self.window.destroy();
        }
        self.spinner.stop();
        self.spinner.set_visible(false);
        self.message.set_label(text);
        self.leave.set_label(tr!("Close", "Закрыть"));
    }

    fn stop(&self) {
        self.sending.set(None);
        self.remember_size();
        if let Some(worker) = self.worker.take() {
            // Поток мог уже скачать чужие правки: открытое приложение их покажет.
            tell_app();
            let hold = self.window.application().map(|app| app.hold());
            glib::spawn_future_local(async move {
                let _ = gio::spawn_blocking(move || worker.stop()).await;
                drop(hold);
            });
        }
    }
}

/// Говорит главному приложению, что в базе новая заметка. `false`, если оно не запущено.
fn tell_app() -> bool {
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return false;
    };
    let call = |name: &str, path: &str, interface: &str, method: &str, args: glib::Variant| {
        bus.call_sync(
            Some(name),
            path,
            interface,
            method,
            Some(&args),
            None,
            // Не запускать приложение, если его нет.
            gio::DBusCallFlags::NO_AUTO_START,
            2000,
            gio::Cancellable::NONE,
        )
    };
    let bus_name = "org.freedesktop.DBus";
    let owned =
        call(bus_name, "/org/freedesktop/DBus", bus_name, "NameHasOwner", (APP_ID,).to_variant());
    if owned.ok().and_then(|reply| reply.child_value(0).get::<bool>()) != Some(true) {
        return false;
    }
    let path = format!("/{}", APP_ID.replace('.', "/"));
    let args = (ADDED, Vec::<glib::Variant>::new(), HashMap::<String, glib::Variant>::new());
    call(APP_ID, &path, "org.gtk.Actions", "Activate", args.to_variant()).is_ok()
}

fn move_window(window: &adw::ApplicationWindow) {
    let Some(surface) = window.surface().and_downcast::<X11Surface>() else { return };
    let Ok(display) = WidgetExt::display(window).downcast::<X11Display>() else { return };
    let Some(monitor) = display.monitor_at_surface(&surface).and_downcast::<X11Monitor>() else {
        return;
    };
    let area = monitor.workarea();
    let (_, corner) = CORNERS[corner()];
    let (x, y) = position(
        corner,
        (area.x(), area.y(), area.width(), area.height()),
        (window.width(), window.height()),
    );
    // Тень окна входит в его поверхность.
    let (left, top) = window.surface_transform();
    let scale = surface.scale_factor();
    let (x, y) = ((x - left as i32) * scale, (y - top as i32) * scale);
    // SAFETY: дисплей и окно живы, вызов идёт из потока GTK.
    unsafe {
        x11::xlib::XMoveWindow(display.xdisplay().cast(), surface.xid(), x, y);
        x11::xlib::XFlush(display.xdisplay().cast());
    }
}
