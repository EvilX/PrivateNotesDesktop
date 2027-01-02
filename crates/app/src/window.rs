//! Главное окно: вкладки проектов, три колонки, строка состояния.

use crate::categories::{Categories, CategoryAction};
use crate::dialogs::{
    ask, ask_name, ask_project, choose_category_place, choose_note, choose_note_place, confirm,
    popup_menu,
};
use crate::editor::{Editor, EditorEvent};
use crate::files::{FileEvent, Files};
use crate::home::Home;
use crate::hotkeys::{self, Hotkey};
use crate::i18n::lang;
use crate::login::{self, Account};
use crate::notes::{NoteAction, Notes, restore_selection};
use crate::online::{message, request};
use crate::secrets::Keyring;
use crate::tabs::{TabAction, Tabs};
use crate::trash::{self, Restored, Trash};
use crate::{
    APP_ID, account, app, conflict_suffix, dates, files, palette, placement, quick, schedule,
    settings, shares, tr, view_menu,
};
use adw::prelude::*;
use gtk::{gio, glib};
use private_notes_core::http::{HttpRemote, TokenStore, Tokens};
use private_notes_core::remote::{RAttachment, Remote, RemoteError, ServerId};
use private_notes_core::store::{self, Category, Id, NoteFilter, Pending, Project, Store};
use private_notes_core::worker::{Event, Schedule, Worker};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SYNC_RETRY: Duration = Duration::from_secs(60);
const PLACES: &str = "places";
/// Последнее место, выбранное в диалоге переноса.
const LAST_NOTE_MOVE: &str = "last-note-move";
const LAST_CATEGORY_MOVE: &str = "last-category-move";
const SYNC_DELAY: Duration = Duration::from_secs(2);
/// Дольше ждать восстановленную заметку незачем: человек уже занят другим.
const ARRIVAL: Duration = Duration::from_secs(30);

pub struct Window {
    app: adw::Application,
    window: adw::ApplicationWindow,
    store: Rc<Store>,
    account: Account,
    keyring: Arc<Keyring>,
    worker: RefCell<Option<Worker>>,
    /// Для запросов мимо базы. Сессия общая с `worker`.
    remote: RefCell<Option<HttpRemote>>,
    tabs: Rc<Tabs>,
    home: Rc<Home>,
    /// Открыт обзор, а не проект.
    at_home: Cell<bool>,
    content: gtk::Stack,
    banner: adw::Banner,
    toasts: adw::ToastOverlay,
    outer: gtk::Paned,
    inner: gtk::Paned,
    categories: Rc<Categories>,
    notes: Rc<Notes>,
    editor: Rc<Editor>,
    files: Rc<Files>,
    /// Открытая корзина.
    trash: RefCell<Weak<Trash>>,
    /// Восстановленная заметка, которую нужно открыть, когда она придёт с сервера,
    /// и нужны ли её вложения.
    /// Картинки, которые сейчас скачиваются.
    fetching: RefCell<HashSet<ServerId>>,
    arriving: Cell<Option<(ServerId, bool, Instant)>>,
    synced: gtk::Label,
    status: gtk::Label,
    dot: gtk::Label,
    connection: gtk::Label,
    /// Синхронизация при старте выключена, а другой ещё не было: о связи ничего не известно.
    idle: Cell<bool>,
    /// Масштаб в меню.
    percent: RefCell<Option<gtk::Button>>,
    projects: RefCell<Vec<Project>>,
    project: Cell<Option<Id>>,
    filter: Cell<NoteFilter>,
    /// Что было открыто в каждом проекте.
    places: RefCell<HashMap<Id, Position>>,
    /// `None` до первого ответа.
    online: Cell<Option<bool>>,
    reload_queued: Cell<bool>,
    /// Закрыть, даже если заметка не сохранилась.
    give_up: Cell<bool>,
    logging_out: Cell<bool>,
    this: Weak<Window>,
}

/// Категория и заметка, открытые в проекте.
type Position = (NoteFilter, Option<Id>);

fn filter_text(filter: NoteFilter) -> String {
    match filter {
        NoteFilter::All => "all".into(),
        NoteFilter::Uncategorized => "none".into(),
        NoteFilter::Category(id) => id.to_string(),
    }
}

fn parse_filter(text: &str) -> NoteFilter {
    match text {
        "none" => NoteFilter::Uncategorized,
        id => id.parse().map_or(NoteFilter::All, NoteFilter::Category),
    }
}

/// Строка на проект: проект, категория, заметка.
fn places_text(places: &HashMap<Id, Position>) -> String {
    let line = |(project, (filter, note)): (&Id, &Position)| {
        let note = note.map(|id| id.to_string()).unwrap_or_default();
        format!("{project} {} {note}", filter_text(*filter))
    };
    places.iter().map(line).collect::<Vec<_>>().join("\n")
}

fn parse_places(text: &str) -> HashMap<Id, Position> {
    let parse = |line: &str| {
        let mut parts = line.split(' ');
        let project = parts.next()?.parse().ok()?;
        let filter = parse_filter(parts.next()?);
        Some((project, (filter, parts.next().and_then(|id| id.parse().ok()))))
    };
    text.lines().filter_map(parse).collect()
}

/// Неотправленное. Пусто, если всё на сервере.
pub fn pending_text(pending: Pending) -> String {
    let mut parts = Vec::new();
    if pending.errors > 0 {
        parts.push(format!("{}: {}", tr!("Errors", "Ошибок"), pending.errors));
    }
    if pending.count > 0 {
        parts.push(format!("{}: {}", tr!("Not sent", "Не отправлено"), pending.count));
    }
    parts.join("   ")
}

/// Точка и слово о связи.
fn online_text(online: Option<bool>) -> (&'static str, &'static str) {
    match online {
        Some(true) => ("●", "Online"),
        Some(false) => ("○", "Offline"),
        None => ("◌", tr!("Connecting…", "Подключение…")),
    }
}

impl Window {
    /// `tokens` — новые токены сразу после входа.
    pub fn show(
        app: &adw::Application,
        store: Rc<Store>,
        account: Account,
        tokens: Option<Tokens>,
    ) -> Rc<Self> {
        let window = Rc::new_cyclic(|this: &Weak<Window>| {
            let on_tab = this.clone();
            let on_card = this.clone();
            let on_category = this.clone();
            let on_note = this.clone();
            let on_file = this.clone();
            let number = |key, default| {
                store.meta(key).ok().flatten().and_then(|v| v.parse().ok()).unwrap_or(default)
            };
            let paned = |position| {
                gtk::Paned::builder()
                    .position(position)
                    .shrink_start_child(false)
                    .shrink_end_child(false)
                    .resize_start_child(false)
                    .build()
            };
            Window {
                window: adw::ApplicationWindow::builder()
                    .application(app)
                    .title("Private Notes")
                    .default_width(number("width", 1200))
                    .default_height(number("height", 720))
                    .build(),
                app: app.clone(),
                keyring: Arc::new(Keyring::new(&account.server, &account.email)),
                account: account.clone(),
                worker: RefCell::new(None),
                remote: RefCell::new(None),
                tabs: Tabs::new(move |action| {
                    let Some(window) = on_tab.upgrade() else { return };
                    match action {
                        TabAction::Home => window.show_home(),
                        TabAction::Select(id) => window.select_project(id),
                        TabAction::Place(id, place) => window.place_project(id, place),
                        TabAction::PutCategory(id, project) => {
                            window.carry_category(id, project, None)
                        }
                        TabAction::Menu(id, tab, at) => window.project_menu(&tab, at, id),
                    }
                }),
                home: Rc::new(Home::new(&account.email, move |id| {
                    if let Some(window) = on_card.upgrade() {
                        window.open_note(id);
                    }
                })),
                at_home: Cell::new(true),
                content: gtk::Stack::new(),
                banner: adw::Banner::new(tr!(
                    "The session has ended. Changes are kept on this computer",
                    "Сессия закончилась. Изменения хранятся на этом компьютере"
                )),
                toasts: adw::ToastOverlay::new(),
                outer: paned(number("categories_width", 220)),
                inner: paned(number("notes_width", 260)),
                categories: Categories::new(move |action| {
                    if let Some(window) = on_category.upgrade() {
                        window.category_action(action);
                    }
                }),
                notes: Notes::new(move |action| {
                    if let Some(window) = on_note.upgrade() {
                        window.note_action(action);
                    }
                }),
                editor: Editor::new(store.clone()),
                files: Files::new(move |event| {
                    if let Some(window) = on_file.upgrade() {
                        window.file_event(event);
                    }
                }),
                trash: RefCell::default(),
                fetching: RefCell::default(),
                arriving: Cell::default(),
                synced: gtk::Label::builder()
                    .xalign(0.0)
                    .hexpand(true)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .build(),
                status: gtk::Label::new(None),
                dot: gtk::Label::new(None),
                connection: gtk::Label::new(None),
                idle: Cell::default(),
                percent: RefCell::new(None),
                projects: RefCell::default(),
                project: Cell::new(
                    store.meta("project").ok().flatten().and_then(|id| id.parse().ok()),
                ),
                filter: Cell::new(parse_filter(
                    &store.meta("category").ok().flatten().unwrap_or_default(),
                )),
                places: RefCell::new(parse_places(
                    &store.meta(PLACES).ok().flatten().unwrap_or_default(),
                )),
                online: Cell::new(None),
                reload_queued: Cell::new(false),
                give_up: Cell::new(false),
                logging_out: Cell::new(false),
                store,
                this: this.clone(),
            }
        });
        window.build();
        window.reload();
        window.start_worker(tokens);
        window.restore_place();
        window.window.present();
        window
    }

    pub fn editor(&self) -> &Editor {
        &self.editor
    }

    fn build(&self) {
        let plus = gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text(tr!("New Project", "Новый проект"))
            .build();
        plus.update_property(&[gtk::accessible::Property::Label(tr!(
            "New Project",
            "Новый проект"
        ))]);
        let this = self.this.clone();
        plus.connect_clicked(move |_| {
            if let Some(window) = this.upgrade() {
                window.new_project();
            }
        });
        let menu = gio::Menu::new();
        menu.append(Some(tr!("Synchronize", "Синхронизировать")), Some("win.sync"));
        menu.append(Some(tr!("Account", "Аккаунт")), Some("win.account"));
        menu.append(Some(tr!("Settings", "Настройки")), Some("win.settings"));
        menu.append(Some(tr!("About", "О приложении")), Some("win.about"));
        menu.append(Some(tr!("Log Out…", "Выйти…")), Some("win.logout"));
        let this = self.this.clone();
        let (menu, percent) = view_menu::build(&menu, move |e| {
            if let Some(window) = this.upgrade() {
                window.view_not_saved(&e);
            }
        });
        self.percent.replace(Some(percent));
        let menu_button = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .popover(&menu)
            .primary(true)
            .tooltip_text(tr!("Menu", "Меню"))
            .build();

        let header = adw::HeaderBar::new();
        // Пустой заголовок отдаёт всё место вкладкам.
        header.set_title_widget(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));
        header.pack_start(self.tabs.widget());
        header.pack_start(&plus);
        header.pack_end(&menu_button);
        header.pack_end(
            &gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text(tr!("Trash", "Корзина"))
                .action_name("win.trash")
                .build(),
        );

        self.categories.widget().set_size_request(150, -1);
        self.notes.widget().set_size_request(170, -1);
        self.editor.widget().set_size_request(320, -1);
        self.editor.set_files_panel(self.files.widget());
        self.inner.set_start_child(Some(self.notes.widget()));
        self.inner.set_end_child(Some(self.editor.widget()));
        self.outer.set_start_child(Some(self.categories.widget()));
        self.outer.set_end_child(Some(&self.inner));
        self.content.add_named(&self.outer, Some("project"));
        self.content.add_named(self.home.widget(), Some("home"));

        let create = gtk::Button::builder()
            .label(tr!("Create Project", "Создать проект"))
            .halign(gtk::Align::Center)
            .css_classes(["suggested-action", "pill"])
            .build();
        let this = self.this.clone();
        create.connect_clicked(move |_| {
            if let Some(window) = this.upgrade() {
                window.new_project();
            }
        });
        let empty = adw::StatusPage::builder()
            .icon_name("folder-new-symbolic")
            .title(tr!("No Projects", "Нет проектов"))
            .description(tr!("Notes are kept in projects", "Заметки хранятся в проектах"))
            .child(&create)
            .build();
        self.content.add_named(&empty, Some("empty"));
        self.toasts.set_child(Some(&self.content));

        self.banner.set_button_label(Some(tr!("Log In", "Войти")));
        let this = self.this.clone();
        self.banner.connect_button_clicked(move |_| {
            if let Some(window) = this.upgrade() {
                window.login_again();
            }
        });

        let status = gtk::Box::builder()
            .spacing(6)
            .margin_start(12)
            .margin_end(12)
            .margin_top(4)
            .margin_bottom(4)
            .css_classes(["caption"])
            .build();
        self.status.set_margin_end(6);
        for label in [&self.synced, &self.status, &self.dot, &self.connection] {
            status.append(label);
        }

        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.add_top_bar(&self.banner);
        view.add_bottom_bar(&status);
        view.set_bottom_bar_style(adw::ToolbarStyle::RaisedBorder);
        view.set_top_bar_style(adw::ToolbarStyle::RaisedBorder);
        view.set_content(Some(&self.toasts));
        self.window.set_content(Some(&view));

        let this = self.this.clone();
        self.editor.set_listener(move |event| {
            let Some(window) = this.upgrade() else { return };
            match event {
                EditorEvent::Saved => {}
                EditorEvent::Moved(_) => window.toast(tr!(
                    "The note was changed on another device. Your version is kept as a separate note",
                    "Заметку изменили на другом устройстве. Ваша версия сохранена отдельно"
                )),
                EditorEvent::Message(text) => return window.toast(&text),
                EditorEvent::Opened => return window.follow_files(false),
                EditorEvent::Attach => {
                    if let Some(id) = window.editor.note()
                        && window.on_server(id).is_some()
                    {
                        window.follow_files(false);
                        window.files.choose(true);
                    }
                    return;
                }
                EditorEvent::OpenFile(id) => return window.open_file(id),
                EditorEvent::NeedImages(ids) => return window.fetch_images(ids),
                EditorEvent::DropFile(id) => {
                    if let (Some(note), Some(file)) = (window.editor.note(), window.files.find(id))
                    {
                        window.insert_file(note, file);
                    }
                    return;
                }
            }
            window.local_change();
        });

        self.action("sync", Self::kick);
        // Заметку добавил другой процесс: он вызывает это действие через D-Bus.
        let added = gio::SimpleAction::new(quick::ADDED, None);
        let this = self.this.clone();
        added.connect_activate(move |_, _| {
            if let Some(window) = this.upgrade() {
                window.local_change();
            }
        });
        self.app.add_action(&added);
        self.action("reschedule", |w| {
            if let Some(worker) = &*w.worker.borrow() {
                worker.set_interval(schedule::interval());
            }
        });
        self.action("new-note", |w| w.note_action(NoteAction::New));
        for place in 0..hotkeys::PROJECTS {
            let name = Hotkey::Project(place).action();
            self.action(&name, move |w| w.tabs.select(place));
        }
        self.action("search", |w| {
            w.leave_home();
            w.notes.focus_search();
        });
        self.action("redraw-dates", |w| {
            w.notes.redraw();
            w.home.redraw();
            w.reload();
        });
        self.action("trash", Self::show_trash);
        self.action("account", Self::show_account);
        self.action("settings", |w| {
            w.settings();
        });
        self.action("about", Self::about);
        self.action("logout", Self::ask_logout);
        self.action("close", |w| w.window.close());

        self.action("zoom-in", |w| {
            w.zoom(palette::ZOOMS.into_iter().find(|zoom| *zoom > palette::zoom()));
        });
        self.action("zoom-out", |w| {
            w.zoom(palette::ZOOMS.into_iter().rev().find(|zoom| *zoom < palette::zoom()));
        });
        self.action("zoom-reset", |w| w.zoom(Some(100)));
        self.show_zoom();

        let this = self.this.clone();
        gio::NetworkMonitor::default().connect_network_changed(move |_, available| {
            if let Some(window) = this.upgrade().filter(|_| available) {
                window.kick();
            }
        });

        // Окно владеет собой, пока его не закроют.
        let owner = RefCell::new(self.this.upgrade());
        self.window.connect_close_request(move |_| {
            let Some(window) = owner.take() else { return glib::Propagation::Proceed };
            if !window.editor.flush() && !window.give_up.get() {
                window.ask_give_up();
                owner.replace(Some(window));
                return glib::Propagation::Stop;
            }
            window.closing();
            glib::Propagation::Proceed
        });
    }

    fn zoom(&self, zoom: Option<u32>) {
        let Some(zoom) = zoom.filter(|zoom| *zoom != palette::zoom()) else { return };
        let saved = self.editor.keep_place(|| palette::set_zoom(zoom));
        if let Err(e) = saved {
            self.view_not_saved(&e);
        }
        self.show_zoom();
    }

    fn show_zoom(&self) {
        let zoom = palette::zoom();
        if let Some(percent) = &*self.percent.borrow() {
            percent.set_label(&format!("{zoom}%"));
        }
        let enable = |name, enabled| {
            let action = self.window.lookup_action(name);
            if let Some(action) = action.and_downcast::<gio::SimpleAction>() {
                action.set_enabled(enabled);
            }
        };
        enable("zoom-in", palette::ZOOMS.last() != Some(&zoom));
        enable("zoom-out", palette::ZOOMS.first() != Some(&zoom));
        enable("zoom-reset", zoom != 100);
    }

    fn view_not_saved(&self, e: &glib::Error) {
        let text = tr!("Could not save the settings", "Не удалось сохранить настройки");
        self.toast(&format!("{text}: {e}"));
    }

    fn action(&self, name: &str, run: impl Fn(&Window) + 'static) {
        let action = gio::SimpleAction::new(name, None);
        let this = self.this.clone();
        action.connect_activate(move |_, _| {
            if let Some(window) = this.upgrade() {
                run(&window);
            }
        });
        self.window.add_action(&action);
        hotkeys::apply(&self.app, name);
    }

    fn ask_give_up(&self) {
        let this = self.this.clone();
        confirm(
            &self.window,
            tr!("The Note Is Not Saved", "Заметка не сохранена"),
            tr!(
                "It could not be written to disk. Copy the text or free some space and try again",
                "Её не удалось записать на диск. Скопируйте текст или освободите место и повторите"
            ),
            tr!("Close Without Saving", "Закрыть без сохранения"),
            move || {
                if let Some(window) = this.upgrade() {
                    window.give_up.set(true);
                    window.window.close();
                }
            },
        );
    }

    /// Возвращает окно туда, где его закрыли.
    fn restore_place(&self) {
        let meta = |key| self.store.meta(key).ok().flatten();
        let maximized = meta("maximized").is_some();
        let place = meta("position").and_then(|place| {
            let (x, y) = place.split_once(' ')?;
            Some((x.parse().ok()?, y.parse().ok()?))
        });
        let put = move |window: &adw::ApplicationWindow| {
            let screens = placement::screens(window);
            let size = window.default_size();
            if let Some(at) = place.and_then(|place| placement::on_screen(place, size, &screens)) {
                placement::move_to(window, at);
            }
        };
        if maximized {
            // Сразу, до показа: в окне поменьше колонки сжались бы.
            self.window.maximize();
            let waits = Cell::new(true);
            self.window.connect_maximized_notify(move |window| {
                // Если окно тащат за заголовок, оно остаётся под указателем.
                if !window.is_maximized() && waits.replace(false) && !placement::pressed(window) {
                    placement::after_resize(window, put);
                }
            });
        }
        // Пока размер уточнялся, колонки могли сжаться.
        let columns = [&self.outer, &self.inner].map(|paned| (paned.downgrade(), paned.position()));
        placement::place(&self.window, put, move |_| {
            for (paned, position) in &columns {
                if let Some(paned) = paned.upgrade() {
                    paned.set_position(*position);
                }
            }
        });
    }

    fn closing(&self) {
        let maximized = self.window.is_maximized();
        // У развёрнутого окна остаётся место, с которого его развернули.
        if app::account(&self.store).is_some()
            && !maximized
            && let Some((x, y)) = placement::position(&self.window)
        {
            let _ = self.store.set_meta("position", Some(&format!("{x} {y}")));
        }
        let (width, height) = self.window.default_size();
        // После выхода из аккаунта база уже стёрта, и писать в неё нечего.
        if app::account(&self.store).is_some() {
            for (key, value) in [
                ("width", Some(width.to_string())),
                ("height", Some(height.to_string())),
                ("maximized", maximized.then(|| "1".to_owned())),
                ("categories_width", Some(self.outer.position().to_string())),
                ("notes_width", Some(self.inner.position().to_string())),
                ("project", self.project.get().map(|id| id.to_string())),
                ("category", Some(filter_text(self.filter.get()))),
                (PLACES, Some(places_text(&self.places.borrow()))),
            ] {
                let _ = self.store.set_meta(key, value.as_deref());
            }
        }
        self.window.set_visible(false);
        if let Some(worker) = self.worker.take() {
            worker.stop();
        }
    }

    fn toast(&self, text: &str) {
        let toast = adw::Toast::new(&glib::markup_escape_text(text));
        toast.set_timeout(6);
        self.toasts.add_toast(toast);
    }

    /// Показывает ошибку базы.
    fn check<T>(&self, result: store::Result<T>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(store::Error::TooDeep) => {
                self.toast(tr!(
                    "Categories can be at most three levels deep",
                    "Категории бывают не глубже трёх уровней"
                ));
                None
            }
            Err(e) => {
                self.toast(&format!("{}: {e}", tr!("Error", "Ошибка")));
                None
            }
        }
    }

    // Синхронизация.

    fn start_worker(&self, tokens: Option<Tokens>) {
        let (keyring, server) = (self.keyring.clone(), self.account.server.clone());
        let this = self.this.clone();
        // Токены есть сразу после входа: тогда без синхронизации окно осталось бы пустым.
        let entered = tokens.is_some();
        glib::spawn_future_local(async move {
            // Хранилище ключей может ждать, пока пользователь его разблокирует.
            let remote = gio::spawn_blocking({
                let keyring = keyring.clone();
                move || {
                    if let Some(tokens) = tokens {
                        keyring.save(&tokens);
                    }
                    HttpRemote::new(server, keyring, lang().into())
                }
            })
            .await;
            let Some(window) = this.upgrade() else { return };
            if !window.window.is_visible() || window.logging_out.get() {
                return;
            }
            let Ok(remote) = remote else { return };
            if keyring.failed() {
                window.toast(tr!(
                    "The keyring is unavailable: you will need to log in again next time",
                    "Хранилище ключей недоступно: в следующий раз придётся войти снова"
                ));
            }
            window.remote.replace(Some(remote.clone()));
            window.follow_files(false);
            window.editor.ask_images();
            let suffix = conflict_suffix().to_owned();
            let schedule = Schedule {
                interval: schedule::interval(),
                at_start: entered || schedule::at_start(),
                delay: SYNC_DELAY,
                retry: SYNC_RETRY,
            };
            let pending = window.store.pending().unwrap_or_default();
            window.idle.set(!schedule.at_start && pending.count == 0);
            window.update_status();
            let (worker, events) =
                Worker::spawn(app::data_dir(), Box::new(remote), suffix, schedule);
            *window.worker.borrow_mut() = Some(worker);
            drop(window);
            while let Ok(event) = events.recv().await {
                let Some(window) = this.upgrade() else { return };
                window.event(event);
            }
        });
    }

    fn event(&self, event: Event) {
        match event {
            Event::Status { online, .. } => {
                self.online.set(Some(online));
                self.update_status();
                if online {
                    self.follow_files(false);
                    self.files.retry();
                    self.editor.ask_images();
                    self.load_storage();
                }
            }
            Event::Changed => {
                self.follow_files(true);
                self.queue_reload();
                // Удалённое здесь только что дошло до сервера.
                if let Some(trash) = self.trash.borrow().upgrade() {
                    trash.reload();
                }
            }
            Event::SessionExpired => {
                self.remote.replace(None);
                self.follow_files(false);
                self.online.set(Some(false));
                self.update_status();
                self.banner.set_revealed(true);
            }
            Event::Failed(e) => self.toast(&format!("{}: {e}", tr!("Error", "Ошибка"))),
        }
    }

    fn kick(&self) {
        if let Some(worker) = &*self.worker.borrow() {
            worker.kick();
        }
    }

    fn local_change(&self) {
        self.kick();
        self.queue_reload();
    }

    fn login_again(&self) {
        let this = self.this.clone();
        login::show(&self.app, Some(self.account.clone()), None, move |_, session| {
            if let Some(window) = this.upgrade() {
                window.banner.set_revealed(false);
                window.online.set(None);
                window.update_status();
                window.start_worker(Some(session.tokens));
            }
        });
    }

    /// Пароль сменили: сервер закрыл и эту сессию.
    fn session_ended(&self) {
        self.remote.replace(None);
        let (worker, this) = (self.worker.take(), self.this.clone());
        glib::spawn_future_local(async move {
            // Иначе прежний поток стёр бы токены, полученные при новом входе.
            let stop = move || {
                if let Some(worker) = worker {
                    worker.stop();
                }
            };
            let _ = gio::spawn_blocking(stop).await;
            if let Some(window) = this.upgrade().filter(|w| w.window.is_visible()) {
                window.event(Event::SessionExpired);
                window.login_again();
            }
        });
    }

    // Прямо на сервере.

    fn online(&self) -> Option<HttpRemote> {
        let remote = self.remote.borrow().clone();
        if remote.is_none() {
            self.toast(tr!("There is no connection to the server", "Нет связи с сервером"));
        }
        remote
    }

    /// Сервер и id заметки на нём.
    fn on_server(&self, id: Id) -> Option<(HttpRemote, ServerId)> {
        self.editor.flush();
        let Some(note) = self.check(self.store.server_note(id))? else {
            self.kick();
            self.toast(tr!(
                "The note is not on the server yet. Try again in a few seconds",
                "Заметки ещё нет на сервере. Повторите через несколько секунд"
            ));
            return None;
        };
        Some((self.online()?, note))
    }

    fn show_account(&self) {
        let Some(remote) = self.online() else { return };
        let this = self.this.clone();
        let opener = this.clone();
        account::show(
            &self.window,
            remote,
            move || {
                if let Some(window) = this.upgrade() {
                    window.session_ended();
                }
            },
            move |note| {
                if let Some(window) = opener.upgrade() {
                    window.arrive(note, false);
                }
            },
        );
    }

    fn show_trash(&self) {
        self.editor.flush();
        self.kick();
        let Some(remote) = self.online() else { return };
        let this = self.this.clone();
        let trash = trash::show(&self.window, remote, self.store.clone(), move |restored| {
            if let Some(window) = this.upgrade() {
                window.restored(restored);
            }
        });
        self.trash.replace(Rc::downgrade(&trash));
    }

    /// Открывает восстановленную заметку или заметку с восстановленным файлом.
    fn restored(&self, restored: Restored) {
        let (note, files) = match &restored {
            Restored::Note(id) => (Some(*id), false),
            Restored::File(file) => (file.note, true),
        };
        let Some(note) = note else { return };
        self.arrive(note, files);
        if let Restored::File(file) = restored
            && file.is_image
            && let Some(id) = self.store.local_note(note).ok().flatten()
        {
            // Картинка могла остаться в тексте.
            self.load_image(id, file, |window, _| window.editor.refresh());
        }
    }

    /// Открывает заметку с сервера. Если её здесь ещё нет, ждёт синхронизации.
    fn arrive(&self, note: ServerId, files: bool) {
        self.arriving.set(Some((note, files, Instant::now())));
        self.open_arrived();
        self.kick();
    }

    fn open_arrived(&self) {
        let Some((note, files, since)) = self.arriving.get() else { return };
        if since.elapsed() > ARRIVAL {
            return self.arriving.set(None);
        }
        let Some(id) = self.check(self.store.local_note(note)).flatten() else { return };
        self.arriving.set(None);
        self.notes.clear_search();
        if self.editor.note() != Some(id) && !self.editor.open(Some(id)) {
            return;
        }
        self.show_place(id);
        self.queue_reload();
        if files {
            self.editor.show_files(true);
            self.follow_files(true);
        }
    }

    pub fn share(&self, id: Id) {
        if let Some((remote, note)) = self.on_server(id) {
            shares::show(&self.window, remote, note);
        }
    }

    /// Открывает заметку вместе с её вложениями.
    fn show_files(&self, id: Id) {
        if self.editor.note() != Some(id) {
            self.note_action(NoteAction::Select(id));
            self.notes.select(self.editor.note());
        }
        if self.editor.note() == Some(id) {
            self.editor.show_files(true);
        }
    }

    /// Показывает вложения открытой заметки. `changed` — на сервере были изменения.
    fn follow_files(&self, changed: bool) {
        let note = self.editor.note();
        let sent = note.and_then(|id| self.store.server_note(id).ok().flatten());
        let images = note.and_then(|id| self.store.sent_images(id).ok()).unwrap_or(0);
        self.files.follow(self.remote.borrow().clone(), sent, images, changed);
    }

    fn file_event(&self, event: FileEvent) {
        match event {
            FileEvent::Count(count) => self.editor.show_count(count),
            FileEvent::Insert(file) => {
                if let Some(note) = self.editor.note() {
                    self.editor.uncover();
                    self.insert_file(note, file);
                }
            }
            FileEvent::Uploaded(files) => {
                let Some(note) = self.editor.note() else { return };
                for (file, bytes) in files.iter().filter(|(file, _)| file.is_image) {
                    self.check(self.store.remember_image(note, file.id, &file.filename, bytes));
                }
                let files: Vec<_> =
                    files.iter().map(|(file, _)| (file.id, file.filename.as_str())).collect();
                self.editor.insert_files(&files);
            }
            FileEvent::Move(file) => self.ask_move_file(file),
            FileEvent::Dragged => self.editor.uncover(),
            FileEvent::Deleted(id) => self.file_gone(id),
            FileEvent::Message(text) => self.toast(&text),
            FileEvent::Close => self.editor.show_files(false),
        }
    }

    /// Файла в открытой заметке больше нет.
    fn file_gone(&self, id: ServerId) {
        self.check(self.store.forget_image(id));
        self.editor.forget_file(id);
    }

    /// Предупреждение, если файл виден в тексте открытой заметки.
    fn file_hint(&self, id: ServerId) -> Option<&'static str> {
        self.editor.flush();
        let text = self.store.note(self.editor.note()?).ok()??.text;
        text.contains(&format!("attachment:{id}")).then_some(tr!(
            "The text of this note will no longer show the file",
            "В тексте этой заметки файла не станет видно"
        ))
    }

    /// Файл открытой заметки бросили на другую.
    fn put_file(&self, id: ServerId, note: Id) {
        let Some(file) = self.files.find(id) else { return };
        let Some((_, target)) = self.on_server(note) else { return };
        let Some(hint) = self.file_hint(id) else { return self.move_file(id, target) };
        let this = self.this.clone();
        ask(
            &self.window,
            &tr!("Move “{}”", "Перенести «{}»").replace("{}", &file.filename),
            hint,
            tr!("Move", "Перенести"),
            move || {
                if let Some(window) = this.upgrade() {
                    window.move_file(id, target);
                }
            },
        );
    }

    fn move_file(&self, id: ServerId, target: ServerId) {
        let Some(remote) = self.online() else { return };
        let this = self.this.clone();
        request(
            &remote,
            move |r| r.move_attachment(id, target),
            move |result| {
                let Some(window) = this.upgrade() else { return };
                match result {
                    Ok(_) => window.file_gone(id),
                    Err(e) => window.toast(&message(&e)),
                }
                window.follow_files(true);
            },
        );
    }

    fn ask_move_file(&self, file: RAttachment) {
        let Some(note) = self.editor.note() else { return };
        let (this, id) = (self.this.clone(), file.id);
        choose_note(
            &self.window,
            &self.store,
            &tr!("Move “{}”", "Перенести «{}»").replace("{}", &file.filename),
            tr!("Move", "Перенести"),
            self.file_hint(id),
            Some(note),
            move |target| {
                if let Some(window) = this.upgrade() {
                    window.move_file(id, target);
                }
            },
        );
    }

    fn insert_file(&self, note: Id, file: RAttachment) {
        let here = self.store.attachment(file.id).ok().flatten().is_some_and(|a| a.path.exists());
        if !file.is_image || here {
            if self.editor.note() == Some(note) {
                self.editor.insert_file(file.id, &file.filename);
            }
            return;
        }
        self.load_image(note, file, move |window, file| {
            if window.editor.note() == Some(note) {
                window.editor.insert_file(file.id, &file.filename);
            }
        });
    }

    /// Скачивает картинку заметки в базу.
    fn load_image(
        &self,
        note: Id,
        file: RAttachment,
        done: impl FnOnce(&Window, &RAttachment) + 'static,
    ) {
        let Some(remote) = self.online() else { return };
        let (this, url) = (self.this.clone(), file.url.clone());
        request(
            &remote,
            move |r| r.download(&url),
            move |result| {
                let Some(window) = this.upgrade() else { return };
                match result {
                    Ok(bytes) => {
                        let saved =
                            window.store.remember_image(note, file.id, &file.filename, &bytes);
                        if window.check(saved).is_some() {
                            done(&window, &file);
                        }
                    }
                    Err(e) => window.toast(&message(&e)),
                }
            },
        );
    }

    /// Скачивает картинки открытой заметки. О неудаче говорят заглушки, а повтор будет
    /// при следующей синхронизации.
    fn fetch_images(&self, ids: Vec<ServerId>) {
        let Some(remote) = self.remote.borrow().clone() else { return };
        for id in ids {
            if !self.fetching.borrow_mut().insert(id) {
                continue;
            }
            let this = self.this.clone();
            request(
                &remote,
                move |r| files::download(r, id),
                move |result| {
                    let Some(window) = this.upgrade() else { return };
                    window.fetching.borrow_mut().remove(&id);
                    let saved = match result {
                        Ok((_, bytes)) => window.store.image_loaded(id, Some(&bytes)),
                        Err(RemoteError::NotFound) => window.store.image_loaded(id, None),
                        Err(_) => return,
                    };
                    if window.check(saved).is_some() {
                        window.queue_reload();
                    }
                },
            );
        }
    }

    fn open_file(&self, id: Id) {
        let Some(remote) = self.online() else { return };
        let this = self.this.clone();
        files::open(&self.window, &remote, id, move |text| {
            if let Some(window) = this.upgrade() {
                window.toast(text);
            }
        });
    }

    // Данные.

    fn queue_reload(&self) {
        // Не сразу: вызов мог прийти изнутри редактора или списка.
        if !self.reload_queued.replace(true) {
            let this = self.this.clone();
            glib::idle_add_local_once(move || {
                if let Some(window) = this.upgrade() {
                    window.reload_queued.set(false);
                    window.reload();
                    window.open_arrived();
                }
            });
        }
    }

    /// Перечитывает базу, сохраняя выбранное.
    pub fn reload(&self) {
        let Some(projects) = self.check(self.store.projects()) else { return };
        let ids = |list: &[Project]| list.iter().map(|p| p.id).collect::<Vec<_>>();
        let new = ids(&projects);
        let project = restore_selection(&ids(&self.projects.borrow()), self.project.get(), &new)
            .or(new.first().copied());
        if project != self.project.get() {
            self.filter.set(NoteFilter::All);
        }
        let changed = project != self.project.get() || *self.projects.borrow() != projects;
        self.project.set(project);
        if changed || self.tabs.is_empty() {
            *self.projects.borrow_mut() = projects;
            let tab = project.filter(|_| !self.at_home.get());
            self.tabs.show(&self.projects.borrow(), tab);
        }
        self.update_status();
        let Some(project) = project else {
            self.content.set_visible_child_name("empty");
            self.editor.open(None);
            return;
        };
        if self.at_home.get() {
            self.check(Home::show(&self.home, &self.store, &self.projects.borrow()));
            return self.content.set_visible_child_name("home");
        }
        self.content.set_visible_child_name("project");

        let Some(categories) = self.check(self.store.categories(project)) else { return };
        if let NoteFilter::Category(id) = self.filter.get()
            && !categories.iter().any(|c| c.id == id)
        {
            self.filter.set(NoteFilter::All);
        }
        self.categories.show(categories, self.filter.get());

        let typing = self.editor.note().is_some() && self.editor.has_focus();
        self.editor.refresh();
        let query = self.notes.query();
        if !query.is_empty() {
            let Some(found) = self.check(self.store.search(&query)) else { return };
            let projects = self.projects.borrow();
            let names = projects.iter().map(|p| (p.id, p.name.clone())).collect();
            // Открытая заметка остаётся, даже если её нет среди найденных.
            let selected = self.editor.note().filter(|id| found.iter().any(|n| n.id == *id));
            return self.notes.show(found, selected, Some(names));
        }
        let notes = self.store.notes(project, self.filter.get());
        let Some(mut notes) = self.check(notes) else { return };
        self.notes.order().sort(&mut notes);
        let new: Vec<Id> = notes.iter().map(|n| n.id).collect();
        let current = self.editor.note();
        let selected = restore_selection(&self.notes.ids(), current, &new).or(new.first().copied());
        self.notes.show(notes, selected, None);
        if selected != current {
            // Заметку убрали на другом устройстве, пока в ней печатали: продолжение
            // не должно попасть в соседнюю.

            let next = if typing { None } else { selected };
            self.notes.select(if self.editor.open(next) { next } else { current });
        }
        self.remember_position();
    }

    /// Запоминает, что открыто в проекте, чтобы вернуться на то же место.
    fn remember_position(&self) {
        let Some(project) = self.project.get() else { return };
        // Найденная поиском заметка бывает из другого проекта.
        let note = self.editor.note().filter(|id| self.project_of(*id) == Some(project));
        self.places.borrow_mut().insert(project, (self.filter.get(), note));
    }

    fn project_of(&self, note: Id) -> Option<Id> {
        self.store.note(note).ok().flatten().map(|note| note.info.project)
    }

    fn update_status(&self) {
        let pending = self.store.pending().unwrap_or_default();
        self.status.set_label(&pending_text(pending));
        let online = self.online.get();
        let (dot, word) = online_text(online);
        self.dot.set_label(dot);
        self.connection.set_label(word);
        let known = online.is_some() || !self.idle.get();
        self.dot.set_visible(known);
        self.connection.set_visible(known);
        if online == Some(true) {
            self.dot.add_css_class("success");
        } else {
            self.dot.remove_css_class("success");
        }
        let synced = self.store.synced().ok().flatten().map(|at| dates::full(&at));
        self.synced.set_label(&synced.map_or(String::new(), |at| {
            format!("{}: {at}", tr!("Synchronized", "Синхронизировано"))
        }));
        self.status.set_tooltip_text((pending.errors > 0).then_some(tr!(
            "The server rejected some changes. They are kept on this computer",
            "Сервер отклонил часть изменений. Они хранятся на этом компьютере"
        )));
    }

    pub fn select_project(&self, id: Id) {
        let from_home = self.at_home.get();
        if self.project.get() == Some(id) && !from_home {
            return;
        }
        self.arriving.set(None);
        if self.project.get() == Some(id) && self.editor.note().is_some() {
            self.at_home.set(false);
            self.projects.borrow_mut().clear();
            return self.queue_reload();
        }
        // На обзоре при запуске в проекте ещё ничего не открыто.
        if !from_home || self.editor.note().is_some() {
            self.remember_position();
        }
        let place = self.places.borrow().get(&id).copied();
        let (filter, note) = place.unwrap_or((NoteFilter::All, None));
        // Заметку могли удалить или унести: тогда список выберет другую.
        let note = note.filter(|note| self.project_of(*note) == Some(id));
        if !self.editor.open(note) {
            // Вкладки перестроятся и покажут прежний проект.
            self.projects.borrow_mut().clear();
            return self.queue_reload();
        }
        self.project.set(Some(id));
        self.filter.set(filter);
        self.notes.clear_search();
        if self.at_home.replace(false) {
            self.projects.borrow_mut().clear();
        }
        self.queue_reload();
    }

    fn show_home(&self) {
        if self.at_home.get() {
            return;
        }
        // Вкладки перестроятся: сохранить заметку могло и не получиться.
        self.projects.borrow_mut().clear();
        if self.editor.flush() {
            self.arriving.set(None);
            self.remember_position();
            self.at_home.set(true);
            self.load_storage();
        }
        self.queue_reload();
    }

    /// Возвращает из обзора в проект, где были до него. Не для обработчиков вкладок:
    /// они перестраиваются сразу.
    pub fn leave_home(&self) {
        if self.at_home.replace(false) {
            self.projects.borrow_mut().clear();
            self.reload();
        }
    }

    /// Открывает заметку с обзора.
    fn open_note(&self, id: Id) {
        self.arriving.set(None);
        self.notes.clear_search();
        if self.editor.note() == Some(id) || self.editor.open(Some(id)) {
            self.show_place(id);
        }
        self.queue_reload();
    }

    /// Занятое место знает только сервер.
    fn load_storage(&self) {
        let Some(remote) = self.remote.borrow().clone().filter(|_| self.at_home.get()) else {
            return;
        };
        let this = self.this.clone();
        request(&remote, HttpRemote::storage, move |result| {
            if let (Some(window), Ok(used)) = (this.upgrade(), result)
                && !window.logging_out.get()
            {
                window.home.storage_loaded(&window.store, &used);
            }
        });
    }

    fn project_menu(&self, tab: &gtk::ToggleButton, at: Option<(f64, f64)>, id: Id) {
        let run = |action: fn(&Window, Id)| -> Box<dyn Fn()> {
            let this = self.this.clone();
            Box::new(move || {
                if let Some(window) = this.upgrade() {
                    action(&window, id);
                }
            })
        };
        let place = self.projects.borrow().iter().position(|p| p.id == id).unwrap_or(0);
        popup_menu(
            tab,
            at,
            vec![
                (tr!("Edit…", "Изменить…"), true, run(Self::edit_project)),
                (tr!("Move Left", "Левее"), place > 0, run(|w, id| w.shift_project(id, -1))),
                (
                    tr!("Move Right", "Правее"),
                    place + 1 < self.projects.borrow().len(),
                    run(|w, id| w.shift_project(id, 1)),
                ),
                (tr!("Delete…", "Удалить…"), true, run(Self::delete_project)),
            ],
        );
    }

    fn place_project(&self, id: Id, place: usize) {
        self.check(self.store.place_project(id, place));
        if self.project.get() == Some(id) {
            self.tabs.reveal_later();
        }
        self.local_change();
    }

    fn shift_project(&self, id: Id, by: isize) {
        let old = self.projects.borrow().iter().position(|p| p.id == id);
        if let Some(place) = old.and_then(|old| old.checked_add_signed(by)) {
            self.place_project(id, place);
        }
    }

    /// Действие диалога, которому достаётся живое окно.
    fn later<A: ?Sized>(&self, run: impl Fn(&Window, &A) + 'static) -> impl Fn(&A) + 'static {
        let this = self.this.clone();
        move |value| {
            if let Some(window) = this.upgrade() {
                run(&window, value);
                window.local_change();
            }
        }
    }

    fn new_project(&self) {
        let create = self.later(|w, (name, color): &(String, String)| {
            if let Some(id) = w.check(w.store.add_project(name, color)) {
                w.select_project(id);
            }
        });
        let title = tr!("New Project", "Новый проект");
        ask_project(&self.window, title, None, move |name, color| {
            create(&(name.to_owned(), color.to_owned()))
        });
    }

    fn edit_project(&self, id: Id) {
        let Some(project) = self.projects.borrow().iter().find(|p| p.id == id).cloned() else {
            return;
        };
        let edit = self.later(move |w, (name, color): &(String, String)| {
            w.check(w.store.edit_project(id, name, color));
        });
        let title = tr!("Edit Project", "Изменить проект");
        let current = Some((project.name.as_str(), project.color.as_str()));
        ask_project(&self.window, title, current, move |name, color| {
            edit(&(name.to_owned(), color.to_owned()))
        });
    }

    fn delete_project(&self, id: Id) {
        let delete = self.later(move |w, _: &()| {
            w.editor.flush();
            w.check(w.store.delete_project(id));
        });
        confirm(
            &self.window,
            tr!("Delete Project?", "Удалить проект?"),
            tr!(
                "Its categories will be deleted too. All their notes will go to the trash",
                "Его категории тоже удалятся. Все заметки попадут в корзину"
            ),
            tr!("Delete", "Удалить"),
            move || delete(&()),
        );
    }

    /// Все проекты с их категориями.
    fn places(&self) -> Option<Vec<(Project, Vec<Category>)>> {
        let projects = self.projects.borrow().clone();
        let places = projects.into_iter().map(|project| {
            self.store.categories(project.id).map(|categories| (project, categories))
        });
        self.check(places.collect())
    }

    /// Куда перенесли в прошлый раз. Если того проекта больше нет — `None`.
    fn last_place(
        &self,
        key: &str,
        places: &[(Project, Vec<Category>)],
    ) -> Option<(Id, Option<Id>)> {
        let saved = self.store.meta(key).ok()??;
        let (project, category) = saved.split_once(' ')?;
        let project = project.parse().ok()?;
        places.iter().any(|(p, _)| p.id == project).then(|| (project, category.parse().ok()))
    }

    fn remember_place(&self, key: &str, (project, category): (Id, Option<Id>)) {
        let category = category.map(|id| id.to_string()).unwrap_or_default();
        self.check(self.store.set_meta(key, Some(&format!("{project} {category}"))));
    }

    /// Уносит категорию в другой проект. Если открыта она сама или вложенная в неё,
    /// окно переходит следом.
    pub fn carry_category(&self, id: Id, project: Id, parent: Option<Id>) {
        self.editor.flush();
        if self.check(self.store.move_category(id, project, parent)).is_none() {
            return;
        }
        if let NoteFilter::Category(opened) = self.filter.get()
            && self.store.categories(project).is_ok_and(|all| all.iter().any(|c| c.id == opened))
        {
            self.project.set(Some(project));
            // Вкладки перестроятся и покажут новый проект.
            self.projects.borrow_mut().clear();
        }
        self.local_change();
    }

    pub fn category_action(&self, action: CategoryAction) {
        let Some(project) = self.project.get() else { return };
        match action {
            CategoryAction::Select(filter) => {
                self.arriving.set(None);
                let searching = !self.notes.query().is_empty();
                self.notes.clear_search();
                if self.filter.get() != filter || searching {
                    if self.editor.open(None) {
                        self.filter.set(filter);
                    }
                    self.queue_reload();
                }
            }
            CategoryAction::New(parent) => {
                let create = self.later(move |w, name: &str| {
                    let created = w.store.create_category(project, parent, name);
                    if let Some(id) = w.check(created) {
                        if let Some(parent) = parent {
                            w.categories.expand(parent);
                        }
                        w.category_action(CategoryAction::Select(NoteFilter::Category(id)));
                    }
                });
                ask_name(&self.window, tr!("New Category", "Новая категория"), "", create);
            }
            CategoryAction::Place(id, parent, place) => {
                if let (Some(_), Some(parent)) =
                    (self.check(self.store.place_category(id, parent, place)), parent)
                {
                    self.categories.expand(parent);
                }
                self.local_change();
            }
            CategoryAction::PutNote(id, category) => {
                self.editor.flush();
                self.check(self.store.move_note(id, project, category));
                self.local_change();
            }
            CategoryAction::Move(id) => {
                let Some(places) = self.places() else { return };
                let all = places.iter().flat_map(|(_, categories)| categories);
                let Some(category) = all.into_iter().find(|c| c.id == id).cloned() else { return };
                let current = (category.project, category.parent);
                let place = self.later(move |w, place @ (target, parent): &(Id, Option<Id>)| {
                    w.remember_place(LAST_CATEGORY_MOVE, *place);
                    if *place == current {
                        // То же место: порядок среди соседей не меняется.
                    } else if *target == project {
                        w.category_action(CategoryAction::Place(id, *parent, None));
                    } else {
                        w.carry_category(id, *target, *parent);
                    }
                });
                let first = self.last_place(LAST_CATEGORY_MOVE, &places).unwrap_or(current);
                choose_category_place(&self.window, places, id, first, move |project, parent| {
                    place(&(project, parent));
                });
            }
            CategoryAction::Rename(id) => {
                let categories = self.store.categories(project).unwrap_or_default();
                let name = categories.into_iter().find(|c| c.id == id).map(|c| c.name);
                let rename = self.later(move |w, name: &str| {
                    w.check(w.store.rename_category(id, name));
                });
                let title = tr!("Rename Category", "Переименовать категорию");
                ask_name(&self.window, title, &name.unwrap_or_default(), rename);
            }
            CategoryAction::Delete(id) => {
                let delete = self.later(move |w, _: &()| {
                    w.editor.flush();
                    w.check(w.store.delete_category(id));
                });
                confirm(
                    &self.window,
                    tr!("Delete Category?", "Удалить категорию?"),
                    tr!(
                        "Its subcategories will be deleted too. All their notes will go to the trash",
                        "Вложенные категории тоже удалятся. Все заметки попадут в корзину"
                    ),
                    tr!("Delete", "Удалить"),
                    move || delete(&()),
                );
            }
        }
    }

    pub fn note_action(&self, action: NoteAction) {
        let Some(project) = self.project.get() else { return };
        match action {
            NoteAction::Select(id) => {
                self.arriving.set(None);
                if self.editor.note() != Some(id) && !self.editor.open(Some(id)) {
                    return self.queue_reload();
                }
                if !self.notes.query().is_empty() {
                    self.show_place(id);
                } else {
                    self.remember_position();
                }
            }
            NoteAction::New => {
                self.arriving.set(None);
                self.leave_home();
                if !self.editor.flush() {
                    return;
                }
                self.notes.clear_search();
                let category = match self.filter.get() {
                    NoteFilter::Category(id) => Some(id),
                    _ => None,
                };
                if let Some(id) = self.check(self.store.create_note(project, category)) {
                    self.editor.open(Some(id));
                    self.editor.focus_title();
                    self.local_change();
                }
            }
            NoteAction::Pin(id, pinned) => {
                self.editor.flush();
                self.check(self.store.pin_note(id, pinned));
                self.local_change();
            }
            NoteAction::Share(id) => self.share(id),
            NoteAction::Files(id) => self.show_files(id),
            NoteAction::PutFile(file, note) => self.put_file(file, note),
            NoteAction::Reorder => self.reload(),
            NoteAction::SettingsNotSaved(e) => self.view_not_saved(&e),
            NoteAction::Move(id) => {
                let Some(Some(note)) = self.check(self.store.note(id)) else { return };
                let Some(places) = self.places() else { return };
                let current = (note.info.project, note.info.category);
                let change = self.later(move |w, place: &(Id, Option<Id>)| {
                    w.remember_place(LAST_NOTE_MOVE, *place);
                    if *place != current {
                        w.editor.flush();
                        w.check(w.store.move_note(id, place.0, place.1));
                    }
                });
                let first = self.last_place(LAST_NOTE_MOVE, &places).unwrap_or(current);
                let titles = (tr!("Move Note", "Переместить заметку"), tr!("Move", "Переместить"));
                choose_note_place(&self.window, titles, places, first, move |project, category| {
                    change(&(project, category));
                });
            }
            NoteAction::Delete(id) => {
                let delete = self.later(move |w, _: &()| {
                    w.editor.flush();
                    w.check(w.store.delete_note(id));
                });
                confirm(
                    &self.window,
                    tr!("Delete Note?", "Удалить заметку?"),
                    tr!(
                        "It will go to the trash with its files. Public links will stop working",
                        "Она попадёт в корзину вместе с файлами. Публичные ссылки перестанут открываться"
                    ),
                    tr!("Delete", "Удалить"),
                    move || delete(&()),
                );
            }
        }
    }

    /// Переходит туда, где лежит найденная заметка, если сейчас открыто другое место.
    fn show_place(&self, id: Id) {
        let Some(Some(note)) = self.check(self.store.note(id)) else { return };
        if self.at_home.replace(false) {
            self.projects.borrow_mut().clear();
            self.queue_reload();
        }
        let category = note.info.category;
        let visible = match self.filter.get() {
            NoteFilter::All => true,
            NoteFilter::Uncategorized => category.is_none(),
            NoteFilter::Category(filter) => category == Some(filter),
        };
        if self.project.get() == Some(note.info.project) && visible {
            return;
        }
        self.filter.set(NoteFilter::All);
        if self.project.replace(Some(note.info.project)) != Some(note.info.project) {
            // Вкладки перестроятся и покажут новый проект.
            self.projects.borrow_mut().clear();
        }
        self.queue_reload();
    }

    // Меню.

    pub fn settings(&self) -> adw::PreferencesDialog {
        let this = self.this.clone();
        settings::show(&self.window, Some(self.store.clone()), move || {
            if let Some(window) = this.upgrade() {
                window.reopen();
            }
        })
    }

    /// Открывает окно заново, уже на другом языке.
    fn reopen(&self) {
        let Some(window) = self.this.upgrade().filter(|w| !w.logging_out.get()) else { return };
        if !self.editor.flush() {
            return;
        }
        self.window.set_sensitive(false);
        let (worker, keyring) = (self.worker.take(), self.keyring.clone());
        let hold = self.app.hold();
        glib::spawn_future_local(async move {
            let tokens = gio::spawn_blocking(move || {
                if let Some(worker) = worker {
                    worker.stop();
                }
                // Без хранилища ключей сессия живёт только в памяти этого окна.
                if keyring.failed() { keyring.load() } else { None }
            })
            .await
            .unwrap_or_default();
            // Пока поток останавливался, окно могли закрыть.
            if window.window.is_visible() {
                window.window.close();
                let next =
                    Window::show(&window.app, window.store.clone(), window.account.clone(), tokens);
                if !window.at_home.get() {
                    next.leave_home();
                }
            }
            drop(hold);
        });
    }

    fn about(&self) {
        adw::AboutDialog::builder()
            .application_name("Private Notes")
            .application_icon(APP_ID)
            .version(env!("CARGO_PKG_VERSION"))
            .website("https://github.com/EvilX/PrivateNotesDesktop")
            .build()
            .present(Some(&self.window));
    }

    fn ask_logout(&self) {
        self.editor.flush();
        let pending = self.store.pending().unwrap_or_default().count;
        let body = if pending > 0 {
            tr!(
                "{} changes have not reached the server and will be lost. Notes on this computer will be deleted",
                "Не отправлено изменений: {}. Они пропадут. Заметки на этом компьютере будут удалены"
            )
            .replace("{}", &pending.to_string())
        } else {
            tr!(
                "Notes on this computer will be deleted. They stay on the server",
                "Заметки на этом компьютере будут удалены. На сервере они останутся"
            )
            .to_owned()
        };
        let this = self.this.clone();
        confirm(
            &self.window,
            tr!("Log Out?", "Выйти из аккаунта?"),
            &body,
            tr!("Log Out", "Выйти"),
            move || {
                if let Some(window) = this.upgrade() {
                    window.logout();
                }
            },
        );
    }

    /// Доводится до конца, даже если окно закроют: стереть заметки уже обещано.
    pub fn logout(&self) {
        let Some(window) = self.this.upgrade() else { return };
        self.logging_out.set(true);
        self.window.set_sensitive(false);
        self.editor.discard();
        let worker = self.worker.take();
        let (keyring, server) = (self.keyring.clone(), self.account.server.clone());
        let hold = self.app.hold();
        glib::spawn_future_local(async move {
            let remote = gio::spawn_blocking(move || {
                if let Some(worker) = worker {
                    worker.stop();
                }
                let remote = HttpRemote::new(server, keyring.clone(), lang().into());
                keyring.clear();
                remote
            })
            .await;
            files::forget_opened();
            let _ = files::clear_cache(&files::cache_dir());
            let _ = std::fs::remove_dir_all(quick::draft_dir());
            window.remote.replace(None);
            let wiped = window.check(window.store.wipe()).is_some();
            if wiped && window.window.is_visible() {
                app::start(&window.app, window.store.clone());
                window.window.close();
            } else if !wiped {
                // Сессии уже нет, но заметки на месте.
                window.logging_out.set(false);
                window.window.set_sensitive(true);
                window.event(Event::SessionExpired);
                window.queue_reload();
            }
            drop(window);
            // Сервер может долго не отвечать, ждать его в окне незачем.
            if let Ok(remote) = remote {
                let _ = gio::spawn_blocking(move || remote.logout()).await;
            }
            drop(hold);
        });
    }
}
