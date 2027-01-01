//! Главное окно: вкладки проектов, три колонки, строка состояния.

use crate::categories::{Categories, CategoryAction};
use crate::dialogs::{ask_name, choose_category, confirm, on_context_menu, popup_menu};
use crate::editor::{Editor, EditorEvent};
use crate::i18n::lang;
use crate::login::{self, Account};
use crate::notes::{NoteAction, Notes, restore_selection};
use crate::secrets::Keyring;
use crate::{APP_ID, app, conflict_suffix, settings, tr};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use private_notes_core::http::{HttpRemote, TokenStore, Tokens};
use private_notes_core::store::{self, Id, NoteFilter, Pending, Project, Store};
use private_notes_core::worker::{Event, Worker};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

const SYNC_INTERVAL: Duration = Duration::from_secs(60);
const SYNC_DELAY: Duration = Duration::from_secs(2);

pub struct Window {
    app: adw::Application,
    window: adw::ApplicationWindow,
    store: Rc<Store>,
    account: Account,
    keyring: Arc<Keyring>,
    worker: RefCell<Option<Worker>>,
    tabs: gtk::Box,
    content: gtk::Stack,
    banner: adw::Banner,
    toasts: adw::ToastOverlay,
    outer: gtk::Paned,
    inner: gtk::Paned,
    categories: Rc<Categories>,
    notes: Rc<Notes>,
    editor: Rc<Editor>,
    status: gtk::Label,
    projects: RefCell<Vec<Project>>,
    project: Cell<Option<Id>>,
    filter: Cell<NoteFilter>,
    /// `None` до первого ответа.
    online: Cell<Option<bool>>,
    reload_queued: Cell<bool>,
    /// Закрыть, даже если заметка не сохранилась.
    give_up: Cell<bool>,
    logging_out: Cell<bool>,
    this: Weak<Window>,
}

pub fn status_text(online: Option<bool>, pending: Pending) -> String {
    let mut parts = Vec::new();
    if pending.errors > 0 {
        parts.push(format!("{}: {}", tr!("Errors", "Ошибок"), pending.errors));
    }
    if pending.count > 0 {
        parts.push(format!("{}: {}", tr!("Not sent", "Не отправлено"), pending.count));
    }
    parts.push(
        match online {
            Some(true) => "● Online",
            Some(false) => "○ Offline",
            None => tr!("◌ Connecting…", "◌ Подключение…"),
        }
        .to_owned(),
    );
    parts.join("   ")
}

/// Цветная метка проекта, как в веб-клиенте.
fn color_dot(color: gdk::RGBA) -> gtk::DrawingArea {
    let dot = gtk::DrawingArea::builder()
        .content_width(10)
        .content_height(10)
        .valign(gtk::Align::Center)
        .css_name("project-color")
        .build();
    dot.set_draw_func(move |_, cairo, width, height| {
        let (x, y) = (width as f64 / 2.0, height as f64 / 2.0);
        cairo.set_source_color(&color);
        cairo.arc(x, y, x.min(y), 0.0, std::f64::consts::TAU);
        let _ = cairo.fill();
    });
    dot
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
            let on_category = this.clone();
            let on_note = this.clone();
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
                account,
                worker: RefCell::new(None),
                tabs: gtk::Box::new(gtk::Orientation::Horizontal, 4),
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
                status: gtk::Label::new(None),
                projects: RefCell::default(),
                project: Cell::new(
                    store.meta("project").ok().flatten().and_then(|id| id.parse().ok()),
                ),
                filter: Cell::new(match store.meta("category").ok().flatten().as_deref() {
                    Some("none") => NoteFilter::Uncategorized,
                    Some(id) => id.parse().map_or(NoteFilter::All, NoteFilter::Category),
                    None => NoteFilter::All,
                }),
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
        let tabs = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::External)
            .propagate_natural_width(true)
            .child(&self.tabs)
            .build();
        // Обычное колесо мыши листает вкладки вбок.
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let adjustment = tabs.hadjustment();
        wheel.connect_scroll(move |_, _, dy| {
            adjustment.set_value(adjustment.value() + dy * 60.0);
            glib::Propagation::Stop
        });
        tabs.add_controller(wheel);

        let menu = gio::Menu::new();
        menu.append(Some(tr!("Synchronize", "Синхронизировать")), Some("win.sync"));
        menu.append(Some(tr!("Settings", "Настройки")), Some("win.settings"));
        menu.append(Some(tr!("About", "О приложении")), Some("win.about"));
        menu.append(Some(tr!("Log Out…", "Выйти…")), Some("win.logout"));
        let menu_button = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .menu_model(&menu)
            .primary(true)
            .tooltip_text(tr!("Menu", "Меню"))
            .build();

        let header = adw::HeaderBar::new();
        // Пустой заголовок отдаёт всё место вкладкам.
        header.set_title_widget(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));
        header.pack_start(&tabs);
        header.pack_start(&plus);
        header.pack_end(&menu_button);

        self.categories.widget().set_size_request(150, -1);
        self.notes.widget().set_size_request(170, -1);
        self.editor.widget().set_size_request(320, -1);
        self.inner.set_start_child(Some(self.notes.widget()));
        self.inner.set_end_child(Some(self.editor.widget()));
        self.outer.set_start_child(Some(self.categories.widget()));
        self.outer.set_end_child(Some(&self.inner));
        self.content.add_named(&self.outer, Some("project"));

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

        self.status.set_halign(gtk::Align::End);
        self.status.set_margin_end(12);
        self.status.set_margin_top(4);
        self.status.set_margin_bottom(4);
        self.status.add_css_class("caption");

        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.add_top_bar(&self.banner);
        view.add_bottom_bar(&self.status);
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
            }
            window.local_change();
        });

        self.action("sync", &["<Control>r", "F5"], Self::kick);
        self.action("new-note", &["<Control>n"], |w| w.note_action(NoteAction::New));
        self.action("settings", &["<Control>comma"], |w| {
            w.settings();
        });
        self.action("about", &[], Self::about);
        self.action("logout", &[], Self::ask_logout);
        self.action("close", &["<Control>w", "<Control>q"], |w| w.window.close());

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

    fn action(&self, name: &str, keys: &[&str], run: fn(&Window)) {
        let action = gio::SimpleAction::new(name, None);
        let this = self.this.clone();
        action.connect_activate(move |_, _| {
            if let Some(window) = this.upgrade() {
                run(&window);
            }
        });
        self.window.add_action(&action);
        self.app.set_accels_for_action(&format!("win.{name}"), keys);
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

    fn closing(&self) {
        let (width, height) = self.window.default_size();
        let category = match self.filter.get() {
            NoteFilter::All => None,
            NoteFilter::Uncategorized => Some("none".to_owned()),
            NoteFilter::Category(id) => Some(id.to_string()),
        };
        // После выхода из аккаунта база уже стёрта, и писать в неё нечего.
        if app::account(&self.store).is_some() {
            for (key, value) in [
                ("width", Some(width.to_string())),
                ("height", Some(height.to_string())),
                ("categories_width", Some(self.outer.position().to_string())),
                ("notes_width", Some(self.inner.position().to_string())),
                ("project", self.project.get().map(|id| id.to_string())),
                ("category", category),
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
            let suffix = conflict_suffix().to_owned();
            let (worker, events) =
                Worker::spawn(app::data_dir(), Box::new(remote), suffix, SYNC_INTERVAL, SYNC_DELAY);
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
            }
            Event::Changed => self.queue_reload(),
            Event::SessionExpired => {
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

    // Данные.

    fn queue_reload(&self) {
        // Не сразу: вызов мог прийти изнутри редактора или списка.
        if !self.reload_queued.replace(true) {
            let this = self.this.clone();
            glib::idle_add_local_once(move || {
                if let Some(window) = this.upgrade() {
                    window.reload_queued.set(false);
                    window.reload();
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
        if changed || self.tabs.first_child().is_none() {
            *self.projects.borrow_mut() = projects;
            self.rebuild_tabs();
        }
        self.update_status();
        let Some(project) = project else {
            self.content.set_visible_child_name("empty");
            self.editor.open(None);
            return;
        };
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
        let Some(notes) = self.check(self.store.notes(project, self.filter.get())) else { return };
        let new: Vec<Id> = notes.iter().map(|n| n.id).collect();
        let current = self.editor.note();
        let selected = restore_selection(&self.notes.ids(), current, &new).or(new.first().copied());
        self.notes.show(notes, selected);
        if selected != current {
            // Заметку убрали на другом устройстве, пока в ней печатали: продолжение
            // не должно попасть в соседнюю.

            let next = if typing { None } else { selected };
            self.notes.select(if self.editor.open(next) { next } else { current });
        }
    }

    fn update_status(&self) {
        let pending = self.store.pending().unwrap_or_default();
        self.status.set_label(&status_text(self.online.get(), pending));
        self.status.set_tooltip_text((pending.errors > 0).then_some(tr!(
            "The server rejected some changes. They are kept on this computer",
            "Сервер отклонил часть изменений. Они хранятся на этом компьютере"
        )));
    }

    fn rebuild_tabs(&self) {
        while let Some(tab) = self.tabs.first_child() {
            self.tabs.remove(&tab);
        }
        let mut group: Option<gtk::ToggleButton> = None;
        for project in self.projects.borrow().iter() {
            let label = gtk::Label::builder()
                .label(&project.name)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(24)
                .build();
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            if let Ok(color) = gdk::RGBA::parse(&project.color) {
                content.append(&color_dot(color));
            }
            content.append(&label);
            let tab = gtk::ToggleButton::builder()
                .child(&content)
                .tooltip_text(&project.name)
                .active(self.project.get() == Some(project.id))
                .css_classes(["flat"])
                .build();
            tab.set_group(group.as_ref());
            let id = project.id;
            let this = self.this.clone();
            tab.connect_toggled(move |tab| {
                if let Some(window) = this.upgrade().filter(|_| tab.is_active()) {
                    window.select_project(id);
                }
            });
            let this = self.this.clone();
            let weak = tab.downgrade();
            on_context_menu(&tab, move |at| {
                if let (Some(window), Some(tab)) = (this.upgrade(), weak.upgrade()) {
                    window.project_menu(&tab, at, id);
                }
            });
            self.tabs.append(&tab);
            group = Some(tab);
        }
    }

    fn select_project(&self, id: Id) {
        if self.project.get() == Some(id) {
            return;
        }
        if !self.editor.open(None) {
            // Вкладки перестроятся и покажут прежний проект.
            self.projects.borrow_mut().clear();
            return self.queue_reload();
        }
        self.project.set(Some(id));
        self.filter.set(NoteFilter::All);
        self.queue_reload();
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
        popup_menu(
            tab,
            at,
            vec![
                (tr!("Rename…", "Переименовать…"), true, run(Self::rename_project)),
                (tr!("Delete…", "Удалить…"), true, run(Self::delete_project)),
            ],
        );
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
        let create = self.later(|w, name: &str| {
            if let Some(id) = w.check(w.store.create_project(name)) {
                w.select_project(id);
            }
        });
        ask_name(&self.window, tr!("New Project", "Новый проект"), "", create);
    }

    fn rename_project(&self, id: Id) {
        let name = self.projects.borrow().iter().find(|p| p.id == id).map(|p| p.name.clone());
        let rename = self.later(move |w, name: &str| {
            w.check(w.store.rename_project(id, name));
        });
        let title = tr!("Rename Project", "Переименовать проект");
        ask_name(&self.window, title, &name.unwrap_or_default(), rename);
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
                "All its categories and notes will be deleted permanently, on the server too",
                "Все его категории и заметки удалятся безвозвратно, в том числе на сервере"
            ),
            tr!("Delete", "Удалить"),
            move || delete(&()),
        );
    }

    fn category_action(&self, action: CategoryAction) {
        let Some(project) = self.project.get() else { return };
        match action {
            CategoryAction::Select(filter) => {
                if self.filter.get() != filter {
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
                        "Its subcategories and notes will be deleted permanently, on the server too",
                        "Вложенные категории и заметки удалятся безвозвратно, в том числе на сервере"
                    ),
                    tr!("Delete", "Удалить"),
                    move || delete(&()),
                );
            }
        }
    }

    fn note_action(&self, action: NoteAction) {
        let Some(project) = self.project.get() else { return };
        match action {
            NoteAction::Select(id) => {
                if self.editor.note() != Some(id) && !self.editor.open(Some(id)) {
                    self.queue_reload();
                }
            }
            NoteAction::New => {
                if !self.editor.flush() {
                    return;
                }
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
            NoteAction::Move(id) => {
                let (Some(categories), Some(Some(note))) =
                    (self.check(self.store.categories(project)), self.check(self.store.note(id)))
                else {
                    return;
                };
                let change = self.later(move |w, category: &Option<Id>| {
                    w.editor.flush();
                    w.check(w.store.move_note(id, *category));
                });
                choose_category(&self.window, &categories, note.info.category, move |category| {
                    change(&category)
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
                    tr!("It cannot be restored", "Восстановить её нельзя"),
                    tr!("Delete", "Удалить"),
                    move || delete(&()),
                );
            }
        }
    }

    // Меню.

    pub fn settings(&self) -> adw::PreferencesDialog {
        let this = self.this.clone();
        settings::show(&self.window, move || {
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
                Window::show(&window.app, window.store.clone(), window.account.clone(), tokens);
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
            .comments(format!("{}\n{}", self.account.email, self.account.server))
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
