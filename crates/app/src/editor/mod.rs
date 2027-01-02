//! Редактор заметки: заголовок, панель кнопок, текст, автосохранение.

pub mod buffer;
pub mod color_button;
mod images;
mod link_bar;
pub mod table;
mod table_bar;
mod title;
mod toolbar;
mod view;

use crate::dragging;
use crate::size::format_size;
use crate::tr;
use adw::prelude::*;
use buffer::RichBuffer;
use color_button::{ColorButton, Target};
use gtk::{gdk, gio, glib};
use private_notes_core::history::History;
use private_notes_core::markdown::{
    Align, Block, Color, Kind, Span, Style, Table, parse, reconcile, render, split_alt, with_width,
};
use private_notes_core::store::{Error, Id, Note, Store};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use table::{TableCell, TableCommand, TableView};
use view::RichView;

/// Ссылка на файл заметки.
const ATTACHMENT: &str = "attachment:";
const AUTOSAVE: Duration = Duration::from_secs(1);
/// Чем открывать текст: оформленным или исходником.
const MODE: &str = "editor_mode";
const SAVE_RETRY: Duration = Duration::from_secs(10);
/// Ограничения сервера.
const MAX_TEXT: usize = 1_000_000;

/// Сочетание и то, что оно делает.
type Key = (&'static str, fn(&Editor));

/// Клавиши, которые действуют в тексте заметки.
pub const KEYS: [Key; 6] = [
    ("<Control>b", |e| e.active().toggle_style(|s| &mut s.bold)),
    ("<Control>i", |e| e.active().toggle_style(|s| &mut s.italic)),
    ("<Control>k", Editor::ask_link),
    ("<Control>z", Editor::undo),
    ("<Control><Shift>z", Editor::redo),
    ("<Control>y", Editor::redo),
];

type Listener = Box<dyn Fn(EditorEvent)>;

pub enum EditorEvent {
    Saved,
    /// Правка попала в другую заметку: исходную изменили или удалили.
    Moved(Id),
    Message(String),
    /// Открыта другая заметка или ни одной.
    Opened,
    /// Прикрепить к заметке файлы.
    Attach,
    /// Открыть файл, на который ссылается текст.
    OpenFile(Id),
    /// Вложение бросили в текст: вставить его в место курсора.
    DropFile(Id),
    /// В тексте картинки, которых нет на этом компьютере.
    NeedImages(Vec<Id>),
}

struct Snapshot {
    blocks: Vec<Block>,
    cursor: i32,
    place: Option<Place>,
}

/// Курсор в ячейке: номер таблицы в тексте, строка, столбец и место в ячейке.
#[derive(Clone, Copy)]
struct Place {
    table: usize,
    row: usize,
    column: usize,
    offset: i32,
}

/// Ячейка, в которой сейчас пишут.
struct Active {
    table: TableView,
    row: usize,
    column: usize,
    cell: Rc<TableCell>,
}

/// Где стоит курсор в таблице.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableState {
    pub row: usize,
    pub column: usize,
    pub rows: usize,
    pub columns: usize,
    pub align: Align,
    /// Фон ячейки.
    pub color: Option<Color>,
}

/// Заметка в том виде, в каком её знает база.
struct Opened {
    id: Id,
    project: Id,
    category: Option<Id>,
    title: String,
    text: String,
    blocks: Vec<Block>,
}

/// Кнопка панели вложений с их числом и объёмом.
struct FilesButton {
    button: gtk::ToggleButton,
    label: gtk::Label,
    count: gtk::Label,
}

impl FilesButton {
    fn new() -> Self {
        let (label, count) = (gtk::Label::new(None), gtk::Label::new(None));
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        content.append(&gtk::Image::from_icon_name("mail-attachment-symbolic"));
        content.append(&label);
        content.append(&count);
        let button = gtk::ToggleButton::builder()
            .child(&content)
            .focus_on_click(false)
            .valign(gtk::Align::Start)
            .margin_top(6)
            .margin_end(8)
            .css_classes(["flat"])
            .build();
        FilesButton { button, label, count }
    }

    fn update(&self) {
        let text = if self.button.is_active() {
            tr!("Hide attachments", "Скрыть вложения")
        } else {
            tr!("Show attachments", "Показать вложения")
        };
        self.label.set_label(text);
        self.button.set_tooltip_text(Some(text));
        let name = format!("{text} {}", self.count.label());
        self.button.update_property(&[gtk::accessible::Property::Label(name.trim_end())]);
    }
}

fn text_view(view: &gtk::TextView) {
    view.set_wrap_mode(gtk::WrapMode::WordChar);
    view.set_left_margin(buffer::MARGIN);
    view.set_right_margin(buffer::MARGIN);
    view.set_top_margin(8);
    view.set_bottom_margin(80);
    view.add_css_class("note-text");
    let name = tr!("Note text", "Текст заметки");
    view.update_property(&[gtk::accessible::Property::Label(name)]);
}

fn scrolled(view: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        // Не Never: широкая картинка раздвинула бы текст под панель вложений.
        .hscrollbar_policy(gtk::PolicyType::External)
        .vexpand(true)
        .child(view)
        .build()
}

pub struct Editor {
    store: Rc<Store>,
    root: gtk::Stack,
    title: title::Title,
    view: RichView,
    rich: Rc<RichBuffer>,
    /// Исходник. Пока открыт он, оформленный текст отстаёт и обновится при возврате.
    source: gtk::TextView,
    markdown: Cell<bool>,
    /// Переводы строк в заметке как в Windows.
    windows: Cell<bool>,
    pages: gtk::Stack,
    /// Текст и панель вложений справа от него.
    split: adw::OverlaySplitView,
    files: FilesButton,
    toolbar: toolbar::Toolbar,
    table_bar: table_bar::TableBar,
    link_bar: link_bar::LinkBar,
    /// Последняя ячейка, в которой был курсор, если с тех пор он не вернулся в текст.
    active_cell: RefCell<Option<(glib::WeakRef<TableView>, usize, usize)>>,
    warning: gtk::Label,
    opened: RefCell<Option<Opened>>,
    history: RefCell<History<Snapshot>>,
    typed_at: Cell<Option<Instant>>,
    dirty: Cell<bool>,
    save_time: Cell<Duration>,
    loading: Cell<bool>,
    composing: Cell<bool>,
    timer: RefCell<Option<glib::SourceId>>,
    images: RefCell<HashMap<String, gdk::Paintable>>,
    /// Ширина картинки в контекстном меню; 0 — исходная.
    image_size: gio::SimpleAction,
    copied: RefCell<Option<(String, Vec<Block>)>>,
    listener: RefCell<Option<Listener>>,
    this: Weak<Editor>,
}

impl Editor {
    pub fn new(store: Rc<Store>) -> Rc<Self> {
        let rich = RichBuffer::new();
        let view = RichView::new(rich.buffer());
        text_view(view.upcast_ref());
        view.set_pixels_above_lines(6);
        view.set_pixels_below_lines(6);
        view.set_pixels_inside_wrap(5);
        let source = gtk::TextView::builder()
            .monospace(true)
            .pixels_below_lines(5)
            .pixels_inside_wrap(5)
            .build();
        text_view(&source);

        let title = title::Title::new();
        let warning = gtk::Label::builder()
            .wrap(true)
            .xalign(0.0)
            .margin_start(12)
            .margin_end(12)
            .margin_bottom(6)
            .visible(false)
            .css_classes(["error"])
            .build();
        let pages = gtk::Stack::new();
        pages.add_named(&scrolled(&view), Some("rich"));
        pages.add_named(&scrolled(&source), Some("source"));
        let split = adw::OverlaySplitView::builder()
            .content(&pages)
            .sidebar_position(gtk::PackType::End)
            .min_sidebar_width(260.0)
            .max_sidebar_width(300.0)
            .sidebar_width_fraction(0.5)
            .show_sidebar(false)
            // Иначе при расширении окна панель открывалась бы сама.
            .pin_sidebar(true)
            .build();
        let files = FilesButton::new();

        let root = gtk::Stack::new();
        root.add_named(
            &adw::StatusPage::builder()
                .icon_name("document-edit-symbolic")
                .title(tr!("No Note Selected", "Заметка не выбрана"))
                .build(),
            Some("empty"),
        );
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        // В узком окне панель вложений ложится поверх текста, в очень узком на кнопке
        // остаются значок и объём.
        let bin = adw::BreakpointBin::builder()
            .width_request(320)
            .height_request(150)
            .child(&page)
            .build();
        for (width, short) in [(620.0, false), (520.0, true)] {
            let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
                adw::BreakpointConditionLengthType::MaxWidth,
                width,
                adw::LengthUnit::Px,
            ));
            narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
            if short {
                narrow.add_setter(&files.label, "visible", Some(&false.to_value()));
            }
            bin.add_breakpoint(narrow);
        }
        root.add_named(&bin, Some("note"));

        let editor = Rc::new_cyclic(|this: &Weak<Editor>| Editor {
            toolbar: toolbar::Toolbar::new(this.clone()),
            table_bar: table_bar::TableBar::new(this.clone()),
            link_bar: link_bar::LinkBar::new(this.clone()),
            active_cell: RefCell::new(None),
            store,
            root,
            title,
            view,
            rich,
            source,
            markdown: Cell::new(false),
            windows: Cell::new(false),
            pages,
            split,
            files,
            warning,
            opened: RefCell::new(None),
            history: RefCell::new(History::new(200)),
            typed_at: Cell::new(None),
            dirty: Cell::new(false),
            save_time: Cell::new(Duration::ZERO),
            loading: Cell::new(false),
            composing: Cell::new(false),
            timer: RefCell::new(None),
            images: RefCell::new(HashMap::new()),
            image_size: gio::SimpleAction::new_stateful(
                "size",
                Some(glib::VariantTy::INT32),
                &0i32.to_variant(),
            ),
            copied: RefCell::new(None),
            listener: RefCell::new(None),
            this: this.clone(),
        });
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        header.append(editor.title.widget());
        header.append(&editor.files.button);
        page.append(&header);
        page.append(editor.toolbar.widget());
        page.append(editor.table_bar.widget());
        page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        page.append(&editor.split);
        // Под текстом: сверху строка сдвигала бы его при каждом щелчке по ссылке.
        page.append(editor.link_bar.widget());
        page.append(&editor.warning);
        editor.connect();
        editor.files.update();
        if editor.store.meta(MODE).ok().flatten().as_deref() == Some("markdown") {
            editor.show_markdown(true);
        }
        editor
    }

    /// Обработчик, которому достаётся живой редактор.
    fn with<T: Default>(&self, f: impl Fn(&Editor) -> T + 'static) -> impl Fn() -> T + 'static {
        let this = self.this.clone();
        move || this.upgrade().map(|editor| f(&editor)).unwrap_or_default()
    }

    fn connect(&self) {
        self.connect_view(&self.view, &self.rich);
        let changed = Rc::new(self.with(|e| e.changed(&e.rich)));
        self.source.buffer().connect_changed({
            let changed = changed.clone();
            move |_| changed()
        });
        self.title.connect_changed(move || changed());
        let focus = self.with(Self::focus_text);
        self.title.connect_leave(focus);

        let left = self.with(|e| {
            // is_focus в этот момент ещё отвечает по-старому.
            if e.view.has_focus() {
                e.active_cell.take();
                e.update_bars();
            }
        });
        self.view.connect_has_focus_notify(move |_| left());
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let this = self.this.clone();
        keys.connect_key_pressed(move |_, key, _, state| {
            let handled = this.upgrade().is_some_and(|e| e.key(key, state));
            if handled { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        self.view.add_controller(keys);

        // Через триггеры, а не коды клавиш: они действуют и в русской раскладке.
        let shortcuts = gtk::ShortcutController::new();
        shortcuts.set_propagation_phase(gtk::PropagationPhase::Capture);
        let add = |trigger: &str, action: fn(&Editor)| {
            let run = self.with(action);
            shortcuts.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string(trigger),
                Some(gtk::CallbackAction::new(move |_, _| {
                    run();
                    glib::Propagation::Stop
                })),
            ));
        };
        for (trigger, action) in KEYS {
            add(trigger, action);
        }
        self.view.add_controller(shortcuts);

        let (this, editor) = (self.this.clone(), self.this.clone());
        dragging::text_target(
            &self.split,
            move || this.upgrade().map(|editor| editor.text_view().clone()),
            move |id| {
                if let Some(editor) = editor.upgrade() {
                    // Бросили в текст, а не в ячейку, где был курсор.
                    editor.active_cell.take();
                    editor.emit(EditorEvent::DropFile(id));
                }
            },
        );

        let this = self.this.clone();
        self.image_size.connect_activate(move |_, width| {
            let width = width.and_then(|w| w.get::<i32>()).unwrap_or(0);
            if let Some(editor) = this.upgrade() {
                editor.resize_image((width > 0).then_some(width as u32));
            }
        });
        let paste = self.with(|e| e.paste(&e.rich));
        self.source.connect_paste_clipboard(move |view| {
            view.stop_signal_emission_by_name("paste-clipboard");
            paste();
        });

        let button = &self.files.button;
        button
            .bind_property("active", &self.split, "show-sidebar")
            .bidirectional()
            .sync_create()
            .build();
        let update = self.with(|e| e.files.update());
        button.connect_active_notify(move |_| update());
    }

    /// Общее для текста заметки и для ячейки таблицы.
    fn connect_view(&self, view: &RichView, rich: &Rc<RichBuffer>) {
        // Слабая ссылка: обработчики буфера принадлежат ему самому.
        let on = |action: fn(&Editor, &Rc<RichBuffer>)| {
            let (this, rich) = (self.this.clone(), Rc::downgrade(rich));
            move || {
                if let (Some(editor), Some(rich)) = (this.upgrade(), rich.upgrade()) {
                    action(&editor, &rich);
                }
            }
        };
        let buffer = rich.buffer();
        let before = on(|e, rich| e.before_change(rich));
        buffer.connect_begin_user_action(move |_| before());
        let changed = on(|e, rich| e.changed(rich));
        buffer.connect_end_user_action(move |_| changed());
        let changed = on(|e, rich| e.changed(rich));
        buffer.connect_changed(move |_| changed());
        let moved = on(|e, _| e.update_bars());
        buffer.connect_mark_set(move |buffer, _, mark| {
            if *mark == buffer.get_insert() {
                moved();
            }
        });

        let this = self.this.clone();
        view.connect_preedit_changed(move |_, preedit| {
            if let Some(editor) = this.upgrade() {
                editor.composing.set(!preedit.is_empty());
            }
        });

        let click = gtk::GestureClick::new();
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (this, weak) = (self.this.clone(), Rc::downgrade(rich));
        click.connect_pressed(move |gesture, _, x, y| {
            let view = gesture.widget().and_downcast::<RichView>();
            let (Some(editor), Some(rich), Some(view)) = (this.upgrade(), weak.upgrade(), view)
            else {
                return;
            };
            let ctrl = gesture.current_event_state().contains(gdk::ModifierType::CONTROL_MASK);
            if let Some(line) = view.checkbox_at(x, y) {
                rich.toggle_check(line);
            } else if !(ctrl && editor.open_link(&view, &rich, x, y)) {
                return;
            }
            gesture.set_state(gtk::EventSequenceState::Claimed);
        });
        view.add_controller(click);

        // До обработчика GTK, который открывает меню.
        let menu = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let (this, weak) = (self.this.clone(), Rc::downgrade(rich));
        menu.connect_pressed(move |gesture, _, x, y| {
            let view = gesture.widget().and_downcast::<RichView>();
            let (Some(editor), Some(rich), Some(view)) = (this.upgrade(), weak.upgrade(), view)
            else {
                return;
            };
            if let Some(at) = view.image_at(x, y) {
                rich.select_image(&at);
            }
            editor.fill_menu(&view, &rich);
        });
        view.add_controller(menu);
        let actions = gio::SimpleActionGroup::new();
        actions.add_action(&self.image_size);
        view.insert_action_group("image", Some(&actions));

        for signal in ["copy-clipboard", "cut-clipboard"] {
            let copy = on(|e, rich| e.remember_copied(rich));
            view.connect_local(signal, false, move |_| {
                copy();
                None
            });
        }
        let paste = on(|e, rich| e.paste(rich));
        view.connect_paste_clipboard(move |view| {
            view.stop_signal_emission_by_name("paste-clipboard");
            paste();
        });
    }

    /// Поле, в котором сейчас пишут. Ячейки таблиц не считаются: они часть текста.
    pub fn text_view(&self) -> &gtk::TextView {
        if self.markdown.get() { &self.source } else { self.view.upcast_ref() }
    }

    /// Виджет, который показывает вложения.
    pub fn set_files_panel(&self, panel: &impl IsA<gtk::Widget>) {
        self.split.set_sidebar(Some(panel));
    }

    /// Для окна без панели вложений.
    pub fn stand_alone(&self) {
        self.files.button.set_visible(false);
    }

    pub fn show_files(&self, show: bool) {
        self.split.set_show_sidebar(show);
    }

    /// Убирает панель вложений, если она закрывает текст.
    pub fn uncover(&self) {
        if self.split.is_collapsed() {
            self.show_files(false);
        }
    }

    /// Число и объём вложений на кнопке. `None` — неизвестны.
    pub fn show_count(&self, count: Option<(usize, u64)>) {
        self.files.count.set_label(&match count {
            None => String::new(),
            Some((0, _)) => "(0)".into(),
            Some((count, size)) => format!("({count}, {})", format_size(size)),
        });
        self.files.update();
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    pub fn rich(&self) -> &RichBuffer {
        &self.rich
    }

    pub fn note(&self) -> Option<Id> {
        self.opened.borrow().as_ref().map(|o| o.id)
    }

    pub fn title(&self) -> String {
        self.title.text()
    }

    pub fn title_view(&self) -> &gtk::TextView {
        self.title.view()
    }

    pub fn focus_title(&self) {
        self.title.view().grab_focus();
    }

    pub fn focus_text(&self) {
        match self.active_cell() {
            Some(active) => active.cell.view.grab_focus(),
            None => self.text_view().grab_focus(),
        };
    }

    pub fn has_focus(&self) -> bool {
        self.root.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN)
    }

    pub fn scroll_to_cursor(&self) {
        let view = self.text_view();
        view.scroll_to_mark(&view.buffer().get_insert(), 0.0, false, 0.0, 0.0);
    }

    /// Первая видимая строка.
    pub fn top_line(&self) -> i32 {
        let view = self.text_view();
        view.line_at_y(view.visible_rect().y()).0.line()
    }

    pub fn set_listener(&self, f: impl Fn(EditorEvent) + 'static) {
        *self.listener.borrow_mut() = Some(Box::new(f));
    }

    fn emit(&self, event: EditorEvent) {
        if let Some(listener) = &*self.listener.borrow() {
            listener(event);
        }
    }

    fn image(&self, target: &str) -> Option<gdk::Paintable> {
        if let Some(image) = self.images.borrow().get(target) {
            return Some(image.clone());
        }
        let image = images::load(&self.store, target)?;
        self.images.borrow_mut().insert(target.into(), image.clone());
        Some(image)
    }

    /// Картинка в размере, который записан в подписи.
    fn picture(&self, alt: &str, target: &str) -> Option<gdk::Paintable> {
        let image = self.image(target)?;
        let (_, width) = split_alt(alt);
        Some(images::Picture::new(&image, width, self.view.image_limit()).upcast())
    }

    fn show(&self, blocks: &[Block], cursor: i32) {
        self.loading.set(true);
        // Ячейка с курсором сейчас исчезнет, и клавиши не должны уйти в другой виджет.
        if self.active_cell().is_some_and(|active| active.cell.view.is_focus()) {
            self.view.grab_focus();
        }
        self.active_cell.take();
        self.rich.load(blocks, &|alt, target| self.picture(alt, target));
        self.attach_tables();
        let buffer = self.rich.buffer();
        buffer.place_cursor(&buffer.iter_at_offset(cursor.min(buffer.char_count())));
        self.loading.set(false);
        self.update_bars();
        self.ask_images();
    }

    /// Просит картинки, вместо которых показаны заглушки. В исходнике их не видно.
    pub fn ask_images(&self) {
        if self.markdown.get() {
            return;
        }
        let missing: Vec<Id> = buffer::targets(self.rich.buffer())
            .iter()
            .filter(|target| !self.images.borrow().contains_key(*target))
            .filter_map(|target| target.strip_prefix("attachment:")?.parse().ok())
            .filter(|id| self.store.needs_image(*id).unwrap_or(false))
            .collect();
        if !missing.is_empty() {
            self.emit(EditorEvent::NeedImages(missing));
        }
    }

    /// Перерисовывает открытую заметку, не сдвигая курсор и прокрутку.
    fn reshow(&self, blocks: &[Block]) {
        let place = self.place();
        self.keep_place(|| self.show(blocks, self.rich.cursor().offset()));
        self.restore_place(place);
    }

    /// Выполняет `change`, после которого высота строк другая, и возвращает наверх
    /// ту же строку.
    pub fn keep_place<T>(&self, change: impl FnOnce() -> T) -> T {
        let view = self.text_view();
        let scroll = view.vadjustment().map_or(0.0, |a| a.value());
        let (line, y) = view.line_at_y(view.visible_rect().y());
        let (line, shift) = (line.line(), scroll - y as f64);
        let result = change();
        if scroll <= 0.0 {
            return result;
        }
        // Высоту длинного текста GTK досчитывает несколько кадров, до этого дальше
        // посчитанного не прокрутить. scroll_to_mark не подходит: он едет к месту
        // с начала заметки на глазах.
        let frames = Cell::new(30);
        view.add_tick_callback(move |view, _| {
            let (Some(line), Some(a)) = (view.buffer().iter_at_line(line), view.vadjustment())
            else {
                return glib::ControlFlow::Break;
            };
            let wanted = view.line_yrange(&line).0 as f64 + shift;
            // В первых кадрах высота строк может быть ещё прежней.
            let settled = frames.get() < 28 && (a.value() - wanted).abs() < 1.0;
            a.set_value(wanted);
            frames.set(frames.get() - 1);
            if settled || frames.get() == 0 {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
        result
    }

    /// Запоминает заметку из базы как открытую. `shown` — что сейчас в редакторе.
    fn adopt(&self, note: Note, shown: &[Block]) {
        let blocks = parse(&note.text);
        let moved = buffer::moved_targets(shown, &blocks);
        if self.markdown.get() {
            // Отменить можно только свою правку, а не чужую.
            self.set_source(&note.text, moved.is_some());
        }
        match moved {
            Some(moved) if moved.is_empty() => {}
            Some(moved) => self.retarget(&moved),
            None => {
                self.history.borrow_mut().clear();
                self.reshow(&blocks);
            }
        }
        self.update_warning(note.info.error);
        *self.opened.borrow_mut() = Some(Opened {
            id: note.info.id,
            project: note.info.project,
            category: note.info.category,
            title: note.info.title,
            text: note.text,
            blocks,
        });
    }

    /// Картинки сменили адреса: так бывает после загрузки на сервер и в копии заметки.
    fn retarget(&self, moved: &HashMap<String, String>) {
        self.rich.retarget(moved);
        for snapshot in self.history.borrow_mut().iter_mut() {
            for span in snapshot.blocks.iter_mut().flat_map(Block::all_spans_mut) {
                if let Span::Image { target, .. } = span
                    && let Some(new) = moved.get(target)
                {
                    target.clone_from(new);
                }
            }
        }
        let mut images = self.images.borrow_mut();
        for (old, new) in moved {
            if let Some(image) = images.get(old).cloned() {
                images.insert(new.clone(), image);
            }
        }
    }

    // Исходник.

    pub fn is_markdown(&self) -> bool {
        self.markdown.get()
    }

    /// Переключает между оформленным текстом и исходником. Заметку это не меняет.
    pub fn set_markdown(&self, on: bool) {
        // Сначала сохранить: дальше текст берётся из базы байт в байт.
        if on != self.markdown.get() && self.flush() {
            let text = self.opened.borrow().as_ref().map_or(String::new(), |o| o.text.clone());
            if on {
                self.open_source(&text);
            } else {
                let blocks = parse(&text);
                let shown = buffer::read(self.rich.buffer());
                if buffer::moved_targets(&shown, &blocks).is_none_or(|moved| !moved.is_empty()) {
                    self.history.borrow_mut().push(self.snapshot());
                    self.typed_at.set(None);
                    self.show(&blocks, 0);
                }
            }
            self.show_markdown(on);
            let mode = on.then_some("markdown");
            if let Err(e) = self.store.set_meta(MODE, mode) {
                self.emit(EditorEvent::Message(e.to_string()));
            }
            self.focus_text();
        }
        // Кнопка уже нажата, даже если переключить не удалось.
        self.toolbar.set_markdown(self.markdown.get());
    }

    fn show_markdown(&self, on: bool) {
        self.markdown.set(on);
        self.pages.set_visible_child_name(if on { "source" } else { "rich" });
        self.toolbar.set_markdown(on);
        self.show_table_bar();
    }

    fn shown_source(&self) -> String {
        let buffer = self.source.buffer();
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), true).into()
    }

    /// Исходник с переводами строк, как в заметке.
    fn read_source(&self) -> String {
        let text = self.shown_source();
        if self.windows.get() { text.replace('\n', "\r\n") } else { text }
    }

    /// Показывает исходник только что открытой заметки.
    fn open_source(&self, text: &str) {
        self.set_source("", false);
        self.set_source(text, false);
        let buffer = self.source.buffer();
        buffer.place_cursor(&buffer.start_iter());
        self.source.scroll_to_mark(&buffer.get_insert(), 0.0, false, 0.0, 0.0);
    }

    /// Заменяет только изменившееся, чтобы не сбить курсор.
    fn set_source(&self, text: &str, undoable: bool) {
        // Смешанные переводы строк остаются как есть.
        let unix = text.replace("\r\n", "\n");
        let lines = unix.matches('\n').count();
        let windows = lines > 0 && text.matches("\r\n").count() == lines;
        self.windows.set(windows);
        let new: Vec<char> = if windows { &unix } else { text }.chars().collect();
        let old: Vec<char> = self.shown_source().chars().collect();
        if old == new {
            return;
        }
        let same = |(a, b): &(&char, &char)| a == b;
        let start = old.iter().zip(&new).take_while(same).count();
        let (old_rest, new_rest) = (&old[start..], &new[start..]);
        let end = old_rest.iter().rev().zip(new_rest.iter().rev()).take_while(same).count();
        let insert: String = new_rest[..new_rest.len() - end].iter().collect();

        let buffer = self.source.buffer();
        let loading = self.loading.replace(true);
        if undoable {
            buffer.begin_user_action();
        } else {
            buffer.begin_irreversible_action();
        }
        let mut from = buffer.iter_at_offset(start as i32);
        buffer.delete(&mut from, &mut buffer.iter_at_offset((old.len() - end) as i32));
        buffer.insert(&mut buffer.iter_at_offset(start as i32), &insert);
        if undoable {
            buffer.end_user_action();
        } else {
            buffer.end_irreversible_action();
        }
        self.loading.set(loading);
    }

    fn insert_source(&self, text: &str) {
        let buffer = self.source.buffer();
        buffer.begin_user_action();
        buffer.delete_selection(true, true);
        buffer.insert_at_cursor(text);
        buffer.end_user_action();
    }

    /// Вставляет в исходник разметку картинки или ссылки.
    fn insert_markup(&self, span: Span) {
        let block = Block { kind: Kind::Paragraph, spans: vec![span], source: None };
        self.insert_source(render(&[block]).trim_end());
    }

    fn set_title(&self, title: &str) {
        self.loading.set(true);
        self.title.set_text(title);
        self.loading.set(false);
    }

    /// Закрывает заметку без сохранения.
    pub fn discard(&self) {
        self.dirty.set(false);
        self.open(None);
    }

    /// Показывает заметку из базы, сохранив прежнюю. `false`, если сохранить её не
    /// удалось: тогда она остаётся в редакторе.
    pub fn open(&self, id: Option<Id>) -> bool {
        if !self.flush() {
            return false;
        }
        self.history.borrow_mut().clear();
        self.typed_at.set(None);
        self.images.borrow_mut().clear();
        self.load(id);
        true
    }

    fn load(&self, id: Option<Id>) {
        let note = id.and_then(|id| self.store.note(id).ok().flatten());
        self.root.set_visible_child_name(if note.is_some() { "note" } else { "empty" });
        let Some(note) = note else {
            *self.opened.borrow_mut() = None;
            self.show(&[], 0);
            self.open_source("");
            return self.emit(EditorEvent::Opened);
        };
        let blocks = parse(&note.text);
        self.loading.set(true);
        self.title.set_text(&note.info.title);
        self.show(&blocks, 0);
        if self.markdown.get() {
            self.open_source(&note.text);
        }
        *self.opened.borrow_mut() = Some(Opened {
            id: note.info.id,
            project: note.info.project,
            category: note.info.category,
            title: note.info.title,
            text: note.text,
            blocks,
        });
        self.update_warning(note.info.error);
        self.emit(EditorEvent::Opened);
    }

    fn update_warning(&self, error: Option<String>) {
        let too_long = self.text_view().buffer().char_count() as usize > MAX_TEXT;
        let text = if too_long {
            tr!(
                "The note is longer than 1,000,000 characters. It is kept on this computer, but the server will not accept it",
                "Заметка длиннее 1 000 000 символов. Она хранится на этом компьютере, но сервер её не примет"
            )
            .to_owned()
        } else {
            match error {
                Some(e) => {
                    format!(
                        "{}: {e}",
                        tr!("The server rejected the note", "Сервер отклонил заметку")
                    )
                }
                None => String::new(),
            }
        };
        self.warning.set_visible(!text.is_empty());
        self.warning.set_label(&text);
    }

    // Отмена.

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            blocks: buffer::read(self.rich.buffer()),
            cursor: self.rich.cursor().offset(),
            place: self.place(),
        }
    }

    fn before_change(&self, rich: &RichBuffer) {
        if self.loading.get() {
            return;
        }
        // Набранное без пауз отменяется одним шагом.
        let command = rich.is_command();
        let typing = self.typed_at.get().is_some_and(|at| at.elapsed() < AUTOSAVE);
        if command || !typing {
            let snapshot = self.snapshot();
            self.history.borrow_mut().push(snapshot);
        }
        self.typed_at.set(if command { None } else { Some(Instant::now()) });
    }

    pub fn undo(&self) {
        self.travel(History::undo);
    }

    pub fn redo(&self) {
        self.travel(History::redo);
    }

    fn travel(&self, step: fn(&mut History<Snapshot>, Snapshot) -> Option<Snapshot>) {
        let current = self.snapshot();
        let state = step(&mut self.history.borrow_mut(), current);
        if let Some(state) = state {
            self.typed_at.set(None);
            self.show(&state.blocks, state.cursor);
            self.view.scroll_mark_onscreen(&self.rich.buffer().get_insert());
            self.restore_place(state.place);
            self.changed(&self.rich);
        }
    }

    // Сохранение.

    fn changed(&self, rich: &RichBuffer) {
        if self.loading.get() || rich.is_quiet() || self.opened.borrow().is_none() {
            return;
        }
        self.update_bars();
        if let Some(active) = self.active_cell() {
            self.reveal(&active.cell.view);
        }
        self.dirty.set(true);
        if self.timer.borrow().is_none() {
            let save = self.with(|editor| {
                editor.timer.take();
                editor.flush();
            });
            // Очень длинную заметку сохранять каждую секунду мешало бы печатать.
            let delay = AUTOSAVE.max(self.save_time.get() * 10);
            *self.timer.borrow_mut() = Some(glib::timeout_add_local_once(delay, save));
        }
    }

    /// Сохраняет набранное сейчас же. `false`, если не удалось.
    pub fn flush(&self) -> bool {
        self.save(true)
    }

    /// `loud` — сообщить о неудаче.
    fn save(&self, loud: bool) -> bool {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
        if !self.dirty.replace(false) {
            return true;
        }
        let begin = Instant::now();
        let Some(opened) = self.opened.take() else { return true };
        let title = self.title();
        let text = if self.markdown.get() {
            self.read_source()
        } else {
            render(&reconcile(&opened.blocks, buffer::read(self.rich.buffer())))
        };
        if title == opened.title && text == opened.text {
            *self.opened.borrow_mut() = Some(opened);
            return true;
        }
        let suffix = crate::conflict_suffix();
        let saved = self
            .store
            .save_edited(opened.id, (&opened.title, &opened.text), (&title, &text), suffix)
            .or_else(|e| match e {
                Error::NotFound => {
                    self.store.restore_note(opened.project, opened.category, &title, &text)
                }
                e => Err(e),
            });
        let note = match saved.and_then(|id| self.store.note(id)) {
            Ok(Some(note)) => note,
            result => {
                // Набранное остаётся в редакторе.
                *self.opened.borrow_mut() = Some(opened);
                self.dirty.set(true);
                let e = result.err().map_or(String::new(), |e| e.to_string());
                let text = tr!("Could not save the note", "Не удалось сохранить заметку");
                let retry = self.with(|editor| {
                    editor.timer.take();
                    editor.save(false);
                });
                *self.timer.borrow_mut() = Some(glib::timeout_add_local_once(SAVE_RETRY, retry));
                if loud {
                    self.emit(EditorEvent::Message(format!("{text}: {e}")));
                }
                return false;
            }
        };
        let moved = (note.info.id != opened.id).then_some(note.info.id);
        if moved.is_some() {
            self.set_title(&note.info.title);
        }
        let shown = parse(&text);
        self.adopt(note, &shown);
        self.save_time.set(begin.elapsed());
        self.emit(match moved {
            Some(id) => EditorEvent::Moved(id),
            None => EditorEvent::Saved,
        });
        true
    }

    /// Вызывается, когда базу изменила синхронизация.
    pub fn refresh(&self) {
        let Some(id) = self.note() else { return };
        // Набранное сохраняется первым: при чужой правке оно уйдёт в копию.
        if !self.flush() || self.note() != Some(id) {
            return;
        }
        let note = match self.store.note(id) {
            Ok(Some(note)) => note,
            Ok(None) => return self.load(None),
            Err(_) => return,
        };
        let Some(opened) = self.opened.take() else { return };
        if opened.title != note.info.title {
            self.set_title(&note.info.title);
        }
        self.adopt(note, &opened.blocks);
        if !self.markdown.get() && self.has_new_images() {
            self.reshow(&buffer::read(self.rich.buffer()));
        }
    }

    /// Появились файлы картинок, вместо которых показаны заглушки.
    fn has_new_images(&self) -> bool {
        let opened = self.opened.borrow();
        if !opened.as_ref().is_some_and(|o| o.text.contains("](attachment:")) {
            return false;
        }
        let shown = self.images.borrow();
        buffer::targets(self.rich.buffer()).iter().any(|target| {
            !shown.contains_key(target) && images::load(&self.store, target).is_some()
        })
    }

    // Клавиши, ссылки, картинки.

    pub fn key(&self, key: gdk::Key, state: gdk::ModifierType) -> bool {
        if self.composing.get() {
            return false;
        }
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        // Меню с клавиатуры: размеры картинки нужны и в нём.
        if key == gdk::Key::Menu || (shift && key == gdk::Key::F10) {
            self.update_menu();
            return false;
        }
        if let Some(active) = self.active_cell() {
            return self.cell_key(&active, key, ctrl, shift);
        }
        if !ctrl && !shift && self.enter_table(key) {
            return true;
        }
        let handled = match key {
            gdk::Key::Return | gdk::Key::KP_Enter if ctrl => {
                self.rich.toggle_check(self.rich.cursor().line())
            }
            gdk::Key::Return | gdk::Key::KP_Enter if shift => self.rich.insert_break(),
            gdk::Key::Return | gdk::Key::KP_Enter => self.rich.enter(),
            gdk::Key::BackSpace if !ctrl => self.rich.backspace(),
            gdk::Key::Tab if !ctrl => self.rich.indent(1),
            gdk::Key::ISO_Left_Tab => self.rich.indent(-1),
            _ => false,
        };
        if handled {
            self.view.scroll_mark_onscreen(&self.rich.buffer().get_insert());
        }
        handled
    }

    fn open_link(&self, view: &RichView, rich: &RichBuffer, x: f64, y: f64) -> bool {
        let (x, y) = view.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
        let Some(url) = view.iter_at_location(x, y).and_then(|at| rich.link_at(&at)) else {
            return false;
        };
        self.follow_link(&url);
        true
    }

    /// Открывает ссылку в браузере, а файл заметки — в программе по умолчанию.
    fn follow_link(&self, url: &str) {
        if let Some(id) = url.strip_prefix(ATTACHMENT).and_then(|id| id.parse().ok()) {
            return self.emit(EditorEvent::OpenFile(id));
        }
        let lower = url.to_lowercase();
        if !["http://", "https://", "mailto:"].iter().any(|s| lower.starts_with(s)) {
            return self.emit(EditorEvent::Message(
                tr!("This link cannot be opened", "Такую ссылку открыть нельзя").into(),
            ));
        }
        let window = self.view.root().and_downcast::<gtk::Window>();
        gtk::UriLauncher::new(url).launch(window.as_ref(), gio::Cancellable::NONE, |_| ());
    }

    pub(crate) fn ask_link(&self) {
        let rich = self.active();
        let current = rich.current_link().unwrap_or_default();
        let entry = gtk::Entry::builder()
            .text(&current)
            .placeholder_text("https://")
            .activates_default(true)
            .build();
        let dialog = adw::AlertDialog::new(Some(tr!("Link", "Ссылка")), None);
        dialog.set_extra_child(Some(&entry));
        dialog.add_response("cancel", tr!("Cancel", "Отмена"));
        if !current.is_empty() {
            dialog.add_response("remove", tr!("Remove", "Убрать"));
        }
        dialog.add_response("ok", tr!("Apply", "Применить"));
        dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("ok"));
        dialog.set_close_response("cancel");
        let this = self.this.clone();
        dialog.connect_response(None, move |_, response| {
            let Some(editor) = this.upgrade() else { return };
            match response {
                "ok" => rich.set_link(&normalize_url(&entry.text())),
                "remove" => rich.set_link(""),
                _ => {}
            }
            editor.focus_text();
        });
        dialog.present(Some(&self.view));
    }

    pub(crate) fn choose_image(&self) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(tr!("Images", "Картинки")));
        filter.add_mime_type("image/*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder()
            .title(tr!("Insert Image", "Вставить картинку"))
            .filters(&filters)
            .build();
        let window = self.view.root().and_downcast::<gtk::Window>();
        let note = self.note();
        let this = self.this.clone();
        glib::spawn_future_local(async move {
            let Ok(file) = dialog.open_future(window.as_ref()).await else { return };
            let bytes = file.load_contents_future().await;
            let Some(editor) = this.upgrade().filter(|e| e.note() == note) else { return };
            let name = file.basename().map_or("image".into(), |n| n.to_string_lossy().into_owned());
            editor.insert_image(&name, bytes.map(|(bytes, _)| bytes.to_vec()).ok());
        });
    }

    fn insert_image(&self, name: &str, bytes: Option<Vec<u8>>) {
        let Some(note) = self.note() else { return };
        let inserted = bytes.and_then(images::supported).and_then(|bytes| {
            let id = self.store.add_image(note, name, &bytes).ok()?;
            let target = format!("attachment:{id}");
            let alt = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
            let image = self.picture(alt, &target)?;
            if self.markdown.get() {
                self.insert_markup(Span::Image { alt: alt.into(), target });
            } else {
                self.active().insert_image(alt, &target, image);
            }
            Some(())
        });
        if inserted.is_none() {
            self.emit(EditorEvent::Message(
                tr!("Could not insert the image", "Не удалось вставить картинку").into(),
            ));
        }
    }

    /// Меняет ширину выделенной картинки. `None` — исходный размер.
    pub fn resize_image(&self, width: Option<u32>) {
        let rich = self.active();
        let Some((alt, target)) = rich.selected_image() else { return };
        let new = with_width(&alt, width);
        // Файл мог ещё не загрузиться: размер у заглушки не поменять на глаз.
        let Some(image) = self.picture(&new, &target).filter(|_| new != alt) else { return };
        rich.insert_image(&new, &target, image);
        let mut at = rich.cursor();
        at.backward_char();
        rich.select_image(&at);
    }

    /// Добавляет в контекстное меню размеры, если выделена картинка.
    pub fn update_menu(&self) {
        match self.active_cell() {
            Some(active) => self.fill_menu(&active.cell.view, &active.cell.rich),
            None => self.fill_menu(&self.view, &self.rich),
        }
    }

    fn fill_menu(&self, view: &RichView, rich: &RichBuffer) {
        let Some((alt, _)) = rich.selected_image() else {
            return view.set_extra_menu(None::<&gio::MenuModel>);
        };
        let width = split_alt(&alt).1.unwrap_or(0) as i32;
        self.image_size.set_state(&width.to_variant());
        let sizes = gio::Menu::new();
        for (label, width) in [
            (tr!("Small", "Маленькая"), 200),
            (tr!("Medium", "Средняя"), 400),
            (tr!("Full Width", "Во всю ширину"), images::MAX_WIDTH),
            (tr!("Original Size", "Исходный размер"), 0),
        ] {
            sizes.append(Some(label), Some(&format!("image.size({width})")));
        }
        let menu = gio::Menu::new();
        menu.append_section(Some(tr!("Image Size", "Размер картинки")), &sizes);
        view.set_extra_menu(Some(&menu));
    }

    pub(crate) fn attach_files(&self) {
        self.emit(EditorEvent::Attach);
    }

    /// Вставляет файл с сервера: картинку, если она уже есть в базе, иначе ссылку.
    pub fn insert_file(&self, id: Id, filename: &str) {
        self.insert_files(&[(id, filename)]);
    }

    /// Вставляет файлы по порядку. Ссылки подряд разделяет пробелом.
    pub fn insert_files(&self, files: &[(Id, &str)]) {
        let mut after_link = false;
        for (id, filename) in files {
            after_link = self.insert_one(*id, filename, after_link);
        }
        self.focus_text();
    }

    /// Возвращает `true`, если вставлена ссылка.
    fn insert_one(&self, id: Id, filename: &str, after_link: bool) -> bool {
        let target = format!("attachment:{id}");
        let image = self.picture(filename, &target);
        let link = image.is_none();
        let apart = link && after_link;
        let span = if image.is_some() {
            Span::Image { alt: filename.into(), target: target.clone() }
        } else {
            let style = Style { link: Some(target.clone()), ..Style::default() };
            Span::Text { text: filename.into(), style }
        };
        if self.markdown.get() {
            if apart {
                self.insert_source(" ");
            }
            self.insert_markup(span);
        } else if let Some(image) = image {
            self.active().insert_image(filename, &target, image);
        } else {
            let mut spans = vec![span];
            if apart {
                spans.insert(0, Span::Text { text: " ".into(), style: Style::default() });
            }
            let block = Block { kind: Kind::Paragraph, spans, source: None };
            self.active().insert_blocks(&[block], &|_, _| None);
        }
        link
    }

    /// Файла больше нет: картинка в тексте становится заглушкой.
    pub fn forget_file(&self, id: Id) {
        let target = format!("attachment:{id}");
        if self.images.borrow_mut().remove(&target).is_some() {
            self.reshow(&buffer::read(self.rich.buffer()));
        }
    }

    fn remember_copied(&self, rich: &Rc<RichBuffer>) {
        let buffer = rich.buffer();
        let text = buffer
            .selection_bounds()
            .map_or(String::new(), |(start, end)| buffer.text(&start, &end, false).into());
        *self.copied.borrow_mut() = rich.read_selection().map(|blocks| (text, blocks));
    }

    fn paste(&self, rich: &Rc<RichBuffer>) {
        let clipboard = self.view.clipboard();
        let note = self.note();
        let this = self.this.clone();
        let rich = Rc::downgrade(rich);
        glib::spawn_future_local(async move {
            let formats = clipboard.formats();
            let text = match formats.contains_type(glib::Type::STRING) || clipboard.is_local() {
                true => clipboard.read_text_future().await.ok().flatten(),
                false => None,
            };
            let picture = match text {
                None => clipboard.read_texture_future().await.ok().flatten(),
                Some(_) => None,
            };
            let Some(editor) = this.upgrade().filter(|e| e.note() == note) else { return };
            let Some(rich) = rich.upgrade() else { return };
            if let Some(picture) = picture {
                let bytes = picture.save_to_png_bytes().to_vec();
                editor.insert_image("image.png", Some(bytes));
            } else if let Some(text) = text {
                editor.paste_text(&rich, &text, clipboard.is_local());
            }
            if !rich.is_cell() {
                let view = editor.text_view();
                view.scroll_mark_onscreen(&view.buffer().get_insert());
            }
        });
    }

    fn paste_text(&self, rich: &RichBuffer, text: &str, own: bool) {
        let plain = text.replace("\r\n", "\n").replace('\r', "\n").replace('\0', "");
        if self.markdown.get() {
            return self.insert_source(&plain);
        }
        let copied = self.copied.borrow();
        if let Some((_, blocks)) = copied.as_ref().filter(|(copied, _)| own && copied == text) {
            return self.put_blocks(rich, blocks);
        }
        let plain = if rich.is_cell() { plain.trim_end_matches('\n') } else { &plain };
        let buffer = rich.buffer();
        buffer.begin_user_action();
        buffer.delete_selection(true, true);
        buffer.insert_at_cursor(plain);
        buffer.end_user_action();
    }

    fn put_blocks(&self, rich: &RichBuffer, blocks: &[Block]) {
        rich.insert_blocks(blocks, &|alt, target| self.picture(alt, target));
        self.attach_tables();
    }

    /// Вставляет скопированные блоки в место курсора.
    pub fn paste_blocks(&self, blocks: &[Block]) {
        self.put_blocks(&self.active(), blocks);
    }

    // Таблицы.

    /// Показывает таблицы, которые только что появились в тексте.
    fn attach_tables(&self) {
        for (anchor, table) in self.rich.tables() {
            if table.parent().is_none() {
                table.set_available(self.view.image_limit());
                self.view.add_child_at_anchor(&table, &anchor);
                self.connect_cells(&table);
            }
        }
    }

    fn connect_cells(&self, table: &TableView) {
        let (rows, columns) = table.size();
        for (row, column) in (0..rows).flat_map(|row| (0..columns).map(move |c| (row, c))) {
            let Some(cell) = table.cell(row, column) else { continue };
            self.connect_view(&cell.view, &cell.rich);
            let (this, table) = (self.this.clone(), table.downgrade());
            cell.view.connect_has_focus_notify(move |view| {
                if let Some(editor) = this.upgrade()
                    && view.has_focus()
                {
                    *editor.active_cell.borrow_mut() = Some((table.clone(), row, column));
                    editor.update_bars();
                }
            });
        }
    }

    fn active_cell(&self) -> Option<Active> {
        if self.markdown.get() {
            return None;
        }
        let (table, row, column) = self.active_cell.borrow().clone()?;
        let table = table.upgrade().filter(|table| table.parent().is_some())?;
        let cell = table.cell(row, column)?;
        Some(Active { table, row, column, cell })
    }

    /// Текст, в котором стоит курсор: заметки или ячейки.
    pub fn active(&self) -> Rc<RichBuffer> {
        self.active_cell().map_or_else(|| self.rich.clone(), |active| active.cell.rich.clone())
    }

    fn update_bars(&self) {
        let active = self.active();
        // GTK рисует курсор текста, даже когда фокус в ячейке.
        if active.is_cell() {
            self.view.add_css_class("in-table");
        } else {
            self.view.remove_css_class("in-table");
        }
        self.toolbar.update(&active);
        self.table_bar.update(self.table_state());
        let link = active.current_link().filter(|_| !self.markdown.get());
        self.link_bar.update(link.as_deref());
    }

    fn color_button(&self, target: Target) -> Rc<ColorButton> {
        match target {
            Target::Ink => self.toolbar.colors[0].clone(),
            Target::Marker => self.toolbar.colors[1].clone(),
            Target::Cell => self.table_bar.color.clone(),
        }
    }

    pub fn table_state(&self) -> Option<TableState> {
        let active = self.active_cell()?;
        let (rows, columns) = active.table.size();
        let align = active.table.align(active.column);
        let color = active.table.cell_color(active.row, active.column);
        Some(TableState { row: active.row, column: active.column, rows, columns, align, color })
    }

    /// Открывает или прячет инструменты таблицы. В исходнике им нечего делать.
    fn show_table_bar(&self) {
        let show = self.toolbar.wants_table() && !self.markdown.get();
        self.table_bar.widget().set_visible(show);
    }

    /// Ставит курсор в ячейку: в её начало или конец.
    fn focus_cell(&self, table: &TableView, row: usize, column: usize, end: bool) {
        let Some(cell) = table.cell(row, column) else { return };
        *self.active_cell.borrow_mut() = Some((table.downgrade(), row, column));
        cell.view.grab_focus();
        let buffer = cell.rich.buffer();
        buffer.place_cursor(&if end { buffer.end_iter() } else { buffer.start_iter() });
        self.update_bars();
        self.reveal(&cell.view);
    }

    /// Ставит курсор в конец ячейки таблицы с номером `table`.
    pub fn focus_cell_at(&self, table: usize, row: usize, column: usize) -> bool {
        let tables = self.rich.tables();
        let Some((_, table)) = tables.get(table) else { return false };
        self.focus_cell(table, row, column, true);
        self.table_state().is_some_and(|state| (state.row, state.column) == (row, column))
    }

    fn place(&self) -> Option<Place> {
        let active = self.active_cell()?;
        let table = self.rich.tables().iter().position(|(_, table)| *table == active.table)?;
        let offset = active.cell.rich.cursor().offset();
        Some(Place { table, row: active.row, column: active.column, offset })
    }

    fn restore_place(&self, place: Option<Place>) {
        let Some(place) = place else { return };
        if self.focus_cell_at(place.table, place.row, place.column) {
            let rich = self.active();
            rich.buffer().place_cursor(&rich.buffer().iter_at_offset(place.offset));
        }
    }

    /// Прокручивает заметку к курсору в ячейке.
    fn reveal(&self, cell: &RichView) {
        let cell = cell.downgrade();
        // Новый размер таблицы станет известен только после раскладки.
        let frames = Cell::new(3);
        self.view.add_tick_callback(move |view, _| {
            frames.set(frames.get() - 1);
            if frames.get() > 0 {
                return glib::ControlFlow::Continue;
            }
            if let (Some(cell), Some(scroll)) = (cell.upgrade(), view.vadjustment())
                && cell.is_ancestor(view)
            {
                let at =
                    cell.iter_location(&cell.buffer().iter_at_mark(&cell.buffer().get_insert()));
                let (x, y) =
                    cell.buffer_to_window_coords(gtk::TextWindowType::Widget, at.x(), at.y());
                let at_view = cell
                    .compute_point(view, &gtk::graphene::Point::new(x as f32, y as f32))
                    .map(|point| scroll.value() + point.y() as f64);
                if let Some(top) = at_view {
                    scroll.clamp_page(top - 12.0, top + at.height() as f64 + 12.0);
                }
            }
            glib::ControlFlow::Break
        });
    }

    /// Стрелка или Backspace у таблицы переводят курсор в неё.
    fn enter_table(&self, key: gdk::Key) -> bool {
        let cursor = self.rich.cursor();
        if self.rich.buffer().has_selection() {
            return false;
        }
        let line = cursor.line();
        let down = match key {
            gdk::Key::Down | gdk::Key::Right | gdk::Key::Delete => true,
            gdk::Key::Up | gdk::Key::Left | gdk::Key::BackSpace => false,
            _ => return false,
        };
        let here = self.rich.table_at(line);
        if here.is_some() {
            // Курсор стоит сбоку от самой таблицы.
            let inside = if down { cursor.starts_line() } else { !cursor.starts_line() };
            if !inside || matches!(key, gdk::Key::BackSpace | gdk::Key::Delete) {
                return false;
            }
        } else {
            let at_edge = match key {
                gdk::Key::Right | gdk::Key::Delete => cursor.ends_line(),
                gdk::Key::Left | gdk::Key::BackSpace => cursor.starts_line(),
                _ => {
                    let mut next = cursor;
                    let moved = if down {
                        self.view.forward_display_line(&mut next)
                    } else {
                        self.view.backward_display_line(&mut next)
                    };
                    !moved || next.line() != line
                }
            };
            if !at_edge {
                return false;
            }
        }
        // Сначала Backspace снимает вид строки.
        if key == gdk::Key::BackSpace && self.rich.current_kind() != Kind::Paragraph {
            return false;
        }
        let near = here.or_else(|| self.rich.table_at(if down { line + 1 } else { line - 1 }));
        let Some(table) = near else { return false };
        if matches!(key, gdk::Key::BackSpace | gdk::Key::Delete) {
            self.rich.remove_empty_line();
        }
        let (rows, columns) = table.size();
        match key {
            _ if down => self.focus_cell(&table, 0, 0, false),
            gdk::Key::Up => self.focus_cell(&table, rows - 1, 0, true),
            _ => self.focus_cell(&table, rows - 1, columns - 1, true),
        }
        true
    }

    fn cell_key(&self, active: &Active, key: gdk::Key, ctrl: bool, shift: bool) -> bool {
        let Active { table, row, column, cell } = active;
        let (row, column) = (*row, *column);
        let (rows, columns) = table.size();
        let (cursor, free) = (cell.rich.cursor(), !cell.rich.buffer().has_selection());
        let next = (row * columns + column + 1).min(rows * columns);
        let to = |index: usize, end: bool| {
            self.focus_cell(table, index / columns, index % columns, end);
            true
        };
        let leave = |down: bool| {
            self.rich.leave_table(table, down);
            self.active_cell.take();
            self.view.grab_focus();
            self.update_bars();
            true
        };
        let on_edge_line = |down: bool| {
            let mut at = cursor;
            let moved = if down {
                cell.view.forward_display_line(&mut at)
            } else {
                cell.view.backward_display_line(&mut at)
            };
            let same = cell.view.iter_location(&at).y() == cell.view.iter_location(&cursor).y();
            !moved || same
        };
        match key {
            gdk::Key::Return | gdk::Key::KP_Enter if ctrl => true,
            gdk::Key::Return | gdk::Key::KP_Enter if shift => cell.rich.insert_break(),
            gdk::Key::Return | gdk::Key::KP_Enter if row + 1 < rows => {
                to((row + 1) * columns + column, true)
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                self.run_table(TableCommand::RowBelow);
                true
            }
            gdk::Key::ISO_Left_Tab => {
                let index = row * columns + column;
                index == 0 || to(index - 1, true)
            }
            gdk::Key::Tab if ctrl => false,
            gdk::Key::Tab if shift => self.cell_key(active, gdk::Key::ISO_Left_Tab, ctrl, shift),
            gdk::Key::Tab if next < rows * columns => to(next, true),
            gdk::Key::Tab => {
                self.run_table(TableCommand::RowBelow);
                self.focus_cell(table, rows, 0, true);
                true
            }
            // Иначе пустая ячейка отдала бы клавишу тексту заметки.
            gdk::Key::BackSpace if free && cursor.is_start() => true,
            gdk::Key::Delete if free && cursor.is_end() => true,
            _ if ctrl || shift || !free => false,
            gdk::Key::Left if cursor.is_start() => match row * columns + column {
                0 => leave(false),
                index => to(index - 1, true),
            },
            gdk::Key::Right if cursor.is_end() && next < rows * columns => to(next, false),
            gdk::Key::Right if cursor.is_end() => leave(true),
            gdk::Key::Up if on_edge_line(false) => match row {
                0 => leave(false),
                _ => to((row - 1) * columns + column, true),
            },
            gdk::Key::Down if on_edge_line(true) => {
                if row + 1 < rows {
                    to((row + 1) * columns + column, true)
                } else {
                    leave(true)
                }
            }
            _ => false,
        }
    }

    /// Вставляет пустую таблицу. В ячейке таблицы ничего не делает.
    pub fn insert_table(&self, rows: usize, columns: usize) {
        if self.active_cell().is_some() {
            return;
        }
        if let Some(table) = self.rich.insert_table(Table::empty(rows, columns)) {
            self.attach_tables();
            self.focus_cell(&table, 0, 0, false);
        }
    }

    /// Выполняет команду панели в таблице, где стоит курсор.
    pub fn run_table(&self, command: TableCommand) {
        let Some(Active { table, row, column, .. }) = self.active_cell() else { return };
        let mut data = table.read();
        let Some((row, column)) = table::change(&mut data, (row, column), command) else {
            self.active_cell.take();
            self.view.grab_focus();
            self.rich.remove_table(&table);
            return self.update_bars();
        };
        if !table::fits(&data) {
            return self.emit(EditorEvent::Message(
                tr!("The table is too large", "Таблица слишком большая").into(),
            ));
        }
        let snapshot = self.snapshot();
        self.history.borrow_mut().push(snapshot);
        self.typed_at.set(None);
        table.fill(&data, &|alt, target| self.picture(alt, target));
        self.connect_cells(&table);
        self.focus_cell(&table, row, column, true);
        self.changed(&self.rich);
    }
}

fn normalize_url(url: &str) -> String {
    let url = url.trim();
    if url.is_empty() || url.contains(':') || url.starts_with(['/', '#']) {
        url.into()
    } else if url.contains('@') {
        format!("mailto:{url}")
    } else {
        format!("https://{url}")
    }
}
