//! Нужен дисплей: xvfb-run -a cargo test -p private-notes --test editor

use gtk::prelude::*;
use private_notes::editor::Editor;
use private_notes::editor::buffer::{RichBuffer, load, new_buffer, read};
use private_notes::editor::table::TableCommand;
use private_notes_core::markdown::{Align, Block, Color, Kind, Span, Style, parse};
use private_notes_core::store::{Id, NoteFilter, Store};
use std::rc::Rc;

const SAMPLE: &str = "# Заголовок\n\nобычный **жирный *оба*** ~~нет~~ `код` [сайт](http://a.b)\\\nвторая строка\n\n\
    > цитата\n\n- a\n  1. b\n  2. c\n- [x] d\n- [ ] e\n\n```rust\nfn x() {\n\n}\n```\n\n\
    ![План](attachment:0199f000-0000-7000-8000-000000000001)\n\n|a|\n|-|\n\nконец\n";

fn bare(blocks: Vec<Block>) -> Vec<Block> {
    blocks.into_iter().map(|b| Block { source: None, ..b }).collect()
}

fn item(text: &str) -> Block {
    Block {
        kind: Kind::Item { level: 0, number: None, checked: None },
        spans: vec![Span::Text { text: text.into(), style: Style::default() }],
        source: None,
    }
}

#[gtk::test]
fn buffer_roundtrip() {
    let buffer = new_buffer();
    for source in [
        SAMPLE,
        "",
        "a",
        "```\na\n```\n\n```\nb\n```\n",
        "-\n- a\n-\n",
        "#\n",
        "|a|b|\n|:-|-|\n|**x**<br>y|![p](attachment:1)|\n\n|c|\n|-|\n",
    ] {
        let blocks = bare(parse(source));
        load(&buffer, &blocks, &|_, _| None);
        assert_eq!(read(&buffer), blocks, "{source:?}");
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    store: Rc<Store>,
    editor: Rc<Editor>,
    note: Id,
}

impl Fixture {
    fn new(text: &str) -> Self {
        // Настройки пользователя тесты не трогают. Каталог GLib запоминает один раз.
        static HOME: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let home = HOME.get_or_init(|| tempfile::tempdir().unwrap()).path();
        unsafe { std::env::set_var("XDG_CONFIG_HOME", home) };
        assert!(gtk::glib::user_config_dir().starts_with(home));
        let dir = tempfile::tempdir().unwrap();
        let store = Rc::new(Store::open(dir.path()).unwrap());
        let project = store.create_project("Дом").unwrap();
        let note = store.create_note(project, None).unwrap();
        store.save_note(note, "t", text).unwrap();
        let editor = Editor::new(store.clone());
        editor.open(Some(note));
        Fixture { _dir: dir, store, editor, note }
    }

    fn rich(&self) -> &RichBuffer {
        self.editor.rich()
    }

    fn buffer(&self) -> gtk::TextBuffer {
        self.rich().buffer().clone()
    }

    /// Ставит курсор после первого вхождения `text`.
    fn after(&self, text: &str) {
        let buffer = self.buffer();
        let start = buffer.start_iter();
        let (_, end) = start.forward_search(text, gtk::TextSearchFlags::empty(), None).unwrap();
        buffer.place_cursor(&end);
    }

    fn select(&self, text: &str) {
        let buffer = self.buffer();
        let found = buffer.start_iter().forward_search(text, gtk::TextSearchFlags::empty(), None);
        let (start, end) = found.unwrap();
        buffer.select_range(&start, &end);
    }

    fn typed(&self, text: &str) {
        let buffer = self.buffer();
        buffer.begin_user_action();
        buffer.insert_at_cursor(text);
        buffer.end_user_action();
    }

    fn text(&self) -> String {
        self.store.note(self.note).unwrap().unwrap().text
    }

    fn saved(&self) -> String {
        self.editor.flush();
        self.text()
    }
}

#[gtk::test]
fn open_does_not_write() {
    let f = Fixture::new("Title\n===\n\n\n* a\n");
    let before = f.store.note(f.note).unwrap().unwrap();
    f.editor.flush();
    f.editor.open(None);
    f.editor.open(Some(f.note));
    f.editor.flush();
    let after = f.store.note(f.note).unwrap().unwrap();
    assert_eq!(before, after);
}

#[gtk::test]
fn typing_keeps_other_blocks() {
    let f = Fixture::new("Title\n===\n\nабзац\n\n* a\n* b\n\n|x|\n|-|\n");
    f.after("абз");
    f.typed("*");
    assert_eq!(f.saved(), "Title\n===\n\nабз\\*ац\n\n* a\n* b\n\n|x|\n|-|\n");
}

#[gtk::test]
fn bold_toggle_and_undo() {
    let f = Fixture::new("один два\n");
    f.select("два");
    f.rich().toggle_style(|s| &mut s.bold);
    assert_eq!(f.saved(), "один **два**\n");
    f.editor.undo();
    assert_eq!(f.saved(), "один два\n");
    f.editor.redo();
    assert_eq!(f.saved(), "один **два**\n");
    f.select("два");
    f.rich().toggle_style(|s| &mut s.bold);
    assert_eq!(f.saved(), "один два\n");
}

#[gtk::test]
fn typing_continues_the_style() {
    let f = Fixture::new("**ab** c\n");
    f.after("ab");
    f.typed("X");
    assert_eq!(f.saved(), "**abX** c\n");
    f.rich().toggle_style(|s| &mut s.bold);
    f.typed("Y");
    assert_eq!(f.saved(), "**abX**Y c\n");
}

#[gtk::test]
fn typing_after_a_link_is_plain() {
    let f = Fixture::new("[ab](http://x)\n");
    f.after("ab");
    f.typed("X");
    assert_eq!(f.saved(), "[ab](http://x)X\n");
    f.after("a");
    f.typed("Y");
    assert_eq!(f.saved(), "[aYb](http://x)X\n");
}

#[gtk::test]
fn enter_in_list() {
    let f = Fixture::new("- a\n- b\n");
    f.after("a");
    assert!(f.rich().enter());
    f.typed("x");
    assert_eq!(bare(read(&f.buffer())), [item("a"), item("x"), item("b")]);
    f.after("b");
    f.rich().enter();
    f.rich().enter();
    f.typed("конец");
    assert_eq!(f.saved(), "- a\n- x\n- b\n\nконец\n");
}

#[gtk::test]
fn numbers_follow_edits() {
    let f = Fixture::new("1. a\n2. b\n3. c\n");
    f.after("a");
    f.rich().enter();
    f.typed("x");
    assert_eq!(f.saved(), "1. a\n2. x\n3. b\n4. c\n");
}

#[gtk::test]
fn indent_makes_a_nested_item() {
    let f = Fixture::new("- a\n- b\n");
    f.after("b");
    assert!(f.rich().indent(1));
    assert_eq!(f.saved(), "- a\n  - b\n");
    f.rich().indent(-1);
    assert_eq!(f.saved(), "- a\n- b\n");
}

#[gtk::test]
fn backspace_removes_the_block_kind() {
    let f = Fixture::new("# a\n");
    let buffer = f.buffer();
    buffer.place_cursor(&buffer.start_iter());
    assert!(f.rich().backspace());
    assert_eq!(f.saved(), "a\n");
    assert!(!f.rich().backspace());
}

#[gtk::test]
fn joining_keeps_the_first_kind() {
    let f = Fixture::new("# a\n\nb\n");
    let buffer = f.buffer();
    let mut start = buffer.iter_at_line(0).unwrap();
    start.forward_to_line_end();
    let mut end = buffer.iter_at_line(1).unwrap();
    buffer.delete(&mut start, &mut end);
    assert_eq!(f.saved(), "# ab\n");
}

/// Удаление последнего перевода строки не снимает вид с последней строки.
#[gtk::test]
fn delete_at_the_very_end_keeps_the_kind() {
    let f = Fixture::new("# a\n");
    f.after("a");
    let buffer = f.buffer();
    buffer.begin_user_action();
    buffer.delete(&mut f.rich().cursor(), &mut buffer.end_iter());
    buffer.end_user_action();
    assert_eq!(read(&buffer), bare(parse("# a\n")));
    f.typed("b");
    assert_eq!(f.saved(), "# ab\n");
}

#[gtk::test]
fn block_buttons() {
    let f = Fixture::new("a\n\nb\n");
    let buffer = f.buffer();
    buffer.select_range(&buffer.start_iter(), &buffer.end_iter());
    f.rich().set_kind(&Kind::Item { level: 0, number: Some(1), checked: None });
    assert_eq!(f.saved(), "1. a\n2. b\n");
    f.rich().set_kind(&Kind::Paragraph);
    assert_eq!(f.saved(), "a\n\nb\n");
}

#[gtk::test]
fn checkbox_toggles() {
    let f = Fixture::new("- [ ] a\n");
    f.rich().toggle_check(0);
    assert_eq!(f.saved(), "- [x] a\n");
}

#[gtk::test]
fn pasted_lines_stay_text() {
    let f = Fixture::new("x\n");
    f.after("x");
    f.typed("\n# a\n- b");
    assert_eq!(f.saved(), "x\n\n\\# a\n\n\\- b\n");
}

#[gtk::test]
fn typing_in_an_empty_note() {
    let f = Fixture::new("");
    f.typed("привет");
    assert_eq!(f.saved(), "привет\n");
}

#[gtk::test]
fn code_keeps_empty_lines() {
    let f = Fixture::new("");
    f.rich().set_kind(&Kind::Code { lang: String::new() });
    f.typed("a");
    f.rich().enter();
    f.rich().enter();
    f.typed("b");
    assert_eq!(f.saved(), "```\na\n\nb\n```\n");
}

#[gtk::test]
fn remote_update_refreshes_clean_note() {
    let f = Fixture::new("старый\n");
    f.store.save_note(f.note, "новый", "чужой\n").unwrap();
    f.editor.refresh();
    assert_eq!(f.editor.title(), "новый");
    assert_eq!(read(&f.buffer()), bare(parse("чужой\n")));
}

#[gtk::test]
fn remote_update_keeps_typed_text() {
    let f = Fixture::new("старый\n");
    f.after("старый");
    f.typed(" мой");
    f.store.save_note(f.note, "t", "чужой\n").unwrap();
    f.editor.refresh();
    assert_eq!(f.text(), "чужой\n");
    // Редактор остаётся на своей версии, теперь это отдельная заметка.
    let current = f.editor.note().unwrap();
    assert_ne!(current, f.note);
    assert_eq!(f.store.note(current).unwrap().unwrap().text, "старый мой\n");
    assert_eq!(read(&f.buffer()), bare(parse("старый мой\n")));
}

#[gtk::test]
fn deleted_note_with_typed_text_is_restored() {
    let f = Fixture::new("x\n");
    f.after("x");
    f.typed("y");
    f.store.delete_note(f.note).unwrap();
    f.editor.refresh();
    let current = f.editor.note().unwrap();
    assert_eq!(f.store.note(current).unwrap().unwrap().text, "xy\n");
    // Без правок заметка просто закрывается.
    f.store.delete_note(current).unwrap();
    f.editor.refresh();
    assert_eq!(f.editor.note(), None);
}

#[gtk::test]
fn switching_saves_immediately() {
    let f = Fixture::new("x\n");
    let project = f.store.projects().unwrap()[0].id;
    let other = f.store.create_note(project, None).unwrap();
    f.after("x");
    f.typed("y");
    f.editor.open(Some(other));
    assert_eq!(f.text(), "xy\n");
    assert_eq!(f.store.notes(project, NoteFilter::All).unwrap().len(), 2);
}

#[gtk::test]
fn autosave_happens_after_a_second() {
    let f = Fixture::new("x\n");
    f.after("x");
    f.typed("y");
    assert_eq!(f.text(), "x\n");
    let end = std::time::Instant::now() + std::time::Duration::from_millis(1300);
    while std::time::Instant::now() < end {
        gtk::glib::MainContext::default().iteration(false);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(f.text(), "xy\n");
}

#[gtk::test]
fn large_note_is_quick() {
    let f = Fixture::new(&"слово **жирное** и ещё текст в абзаце\n\n".repeat(25_000)); // 1 млн символов
    let begin = std::time::Instant::now();
    f.after("слово");
    f.typed("!");
    f.saved();
    let spent = begin.elapsed();
    assert!(spent.as_secs_f32() < 3.0, "{spent:?}");
}

/// Пока база не записывается, текст остаётся в редакторе.
#[gtk::test]
fn failed_save_keeps_the_text() {
    let f = Fixture::new("a\n");
    let project = f.store.projects().unwrap()[0].id;
    let other = f.store.create_note(project, None).unwrap();
    let db = rusqlite::Connection::open(f._dir.path().join("notes.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER full BEFORE UPDATE ON note BEGIN SELECT raise(ABORT, 'диск полон'); END",
    )
    .unwrap();
    f.after("a");
    f.typed("b");
    f.editor.open(Some(other));
    assert_eq!(f.editor.note(), Some(f.note));
    db.execute_batch("DROP TRIGGER full").unwrap();
    f.editor.open(Some(other));
    assert_eq!(f.editor.note(), Some(other));
    assert_eq!(f.text(), "ab\n");
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage";

/// После конфликта редактор держит копию, и картинки в ней тоже свои.
#[gtk::test]
fn conflict_copy_keeps_its_own_images() {
    let f = Fixture::new("");
    let image = f.store.add_image(f.note, "a.png", PNG).unwrap();
    f.editor.open(None);
    f.store.save_note(f.note, "t", &format!("a\n\n![x](attachment:{image})\n")).unwrap();
    f.editor.open(Some(f.note));
    f.after("a");
    f.typed("b");
    f.store.save_note(f.note, "t", "чужой").unwrap();
    f.editor.flush();
    let copy = f.editor.note().unwrap();
    assert_ne!(copy, f.note);
    f.after("ab");
    f.typed("c");
    f.editor.flush();
    f.editor.undo();
    f.editor.flush();
    let text = f.store.note(copy).unwrap().unwrap().text;
    let id = text.split("attachment:").nth(1).unwrap().split(')').next().unwrap();
    assert_eq!(f.store.attachment(id.parse().unwrap()).unwrap().unwrap().note, copy);
}

/// Картинка загрузилась на сервер и сменила адрес: для человека ничего не изменилось.
#[gtk::test]
fn new_image_address_keeps_undo() {
    let old = "attachment:0199f000-0000-7000-8000-000000000001";
    let new = "attachment:0199f000-0000-7000-8000-000000000002";
    let f = Fixture::new(&format!("a\n\n![x]({old})\n"));
    f.after("a");
    f.typed("b");
    f.editor.flush();
    f.store.save_note(f.note, "t", &format!("ab\n\n![x]({new})\n")).unwrap();
    f.editor.refresh();
    assert_eq!(f.saved(), format!("ab\n\n![x]({new})\n"));
    f.editor.undo();
    assert_eq!(f.saved(), format!("a\n\n![x]({new})\n"));
}

fn wait(ms: u64) {
    let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    while std::time::Instant::now() < end {
        gtk::glib::MainContext::default().iteration(false);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// Ждёт, пока прокрутка остановится: на медленной машине это дольше любой разумной паузы.
fn settled_line(f: &Fixture) -> i32 {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut line = f.editor.top_line();
    loop {
        wait(400);
        let now = f.editor.top_line();
        if now == line || std::time::Instant::now() > end {
            return now;
        }
        line = now;
    }
}

#[gtk::test]
fn remote_update_keeps_the_scroll() {
    let text: String = (0..300).map(|i| format!("строка {i}\n\n")).collect();
    let f = Fixture::new(&text);
    let window = gtk::Window::builder().default_width(500).default_height(400).build();
    window.set_child(Some(f.editor.widget()));
    window.present();
    wait(400);
    let buffer = f.buffer();
    buffer.place_cursor(&buffer.iter_at_line(150).unwrap());
    // Пока высота длинного текста не досчитана, GTK останавливается раньше.
    let mut before = 0;
    for _ in 0..20 {
        f.editor.scroll_to_cursor();
        before = settled_line(&f);
        if before > 50 {
            break;
        }
    }
    assert!(before > 50, "{before}");
    f.store.save_note(f.note, "t", &format!("{text}конец\n")).unwrap();
    f.editor.refresh();
    let after = settled_line(&f);
    assert!(after.abs_diff(before) <= 1, "{before} → {after}");
    window.destroy();
}

/// Заголовок мельче пятого выбрать нельзя, но в чужой заметке он сохраняется.
#[gtk::test]
fn small_headings_are_kept() {
    let f = Fixture::new("###### мелкий\n\nx\n");
    f.after("мелкий");
    f.typed("!");
    assert_eq!(f.saved(), "###### мелкий!\n\nx\n");
}

fn find<T: IsA<gtk::Widget>>(widget: &gtk::Widget, wanted: &impl Fn(&T) -> bool) -> Option<T> {
    if let Some(found) = widget.downcast_ref::<T>().filter(|w| wanted(w)) {
        return Some(found.clone());
    }
    let mut children = std::iter::successors(widget.first_child(), |w| w.next_sibling());
    children.find_map(|child| find(&child, wanted))
}

#[gtk::test]
fn headings_up_to_the_fifth_are_offered() {
    let f = Fixture::new("x\n");
    let kinds = find::<gtk::DropDown>(f.editor.widget(), &|_| true).unwrap();
    for level in [4, 5] {
        kinds.set_selected(level);
        assert_eq!(f.saved(), format!("{} x\n", "#".repeat(level as usize)));
        assert_eq!(kinds.selected(), level);
    }
}

impl Fixture {
    /// Поле с исходником.
    fn source(&self) -> gtk::TextBuffer {
        find::<gtk::TextView>(self.editor.widget(), &|v| v.is_monospace()).unwrap().buffer()
    }

    fn shown(&self) -> String {
        let buffer = self.source();
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), true).into()
    }
}

#[gtk::test]
fn markdown_is_edited_as_is() {
    let f = Fixture::new(SAMPLE);
    let before = f.store.note(f.note).unwrap().unwrap();
    f.editor.set_markdown(true);
    assert_eq!(f.shown(), SAMPLE);
    f.editor.set_markdown(false);
    f.editor.set_markdown(true);
    assert!(f.editor.flush());
    let after = f.store.note(f.note).unwrap().unwrap();
    assert_eq!((before.text, before.info.updated_at), (after.text, after.info.updated_at));

    let source = f.source();
    source.insert(&mut source.end_iter(), "# Итог");
    assert_eq!(f.saved(), format!("{SAMPLE}# Итог"));
    f.editor.set_markdown(false);
    let blocks = read(&f.buffer());
    assert_eq!(blocks.last().unwrap().kind, Kind::Heading(1));
    // Правку исходника можно отменить и после возврата.
    f.editor.undo();
    assert_eq!(f.saved(), SAMPLE);
    f.editor.redo();
    assert_eq!(f.saved(), format!("{SAMPLE}\n# Итог\n"));

    // Выбор запоминается.
    f.editor.set_markdown(true);
    let again = Editor::new(f.store.clone());
    again.open(Some(f.note));
    assert!(again.is_markdown());
}

#[gtk::test]
fn markdown_keeps_windows_line_ends() {
    let f = Fixture::new("a\r\nb");
    f.editor.set_markdown(true);
    assert_eq!(f.shown(), "a\nb");
    f.source().insert(&mut f.source().end_iter(), "\nc");
    assert_eq!(f.saved(), "a\r\nb\r\nc");
}

#[gtk::test]
fn markdown_follows_other_devices() {
    let f = Fixture::new("один\n\nдва\n");
    f.editor.set_markdown(true);
    let source = f.source();
    source.place_cursor(&source.iter_at_offset(8));
    f.store.save_note(f.note, "t", "ноль\n\nодин\n\nдва\n").unwrap();
    f.editor.refresh();
    assert_eq!(f.shown(), "ноль\n\nодин\n\nдва\n");
    assert_eq!(source.cursor_position(), 14);
    // Отмена не возвращает заметку к тексту до чужой правки.
    assert!(!source.can_undo());
    f.editor.set_markdown(false);
    f.editor.undo();
    assert_eq!(f.saved(), "ноль\n\nодин\n\nдва\n");
}

#[gtk::test]
fn markdown_gets_files_as_markup() {
    let f = Fixture::new("x\n");
    f.editor.set_markdown(true);
    let source = f.source();
    source.place_cursor(&source.start_iter());
    let id = "0199f000-0000-7000-8000-000000000001";
    f.editor.insert_file(id.parse().unwrap(), "план [1].pdf");
    let text = f.saved();
    assert!(text.ends_with(&format!("](attachment:{id})x\n")), "{text}");
    let spans = &parse(&text)[0].spans;
    assert!(matches!(&spans[0], Span::Text { text, style }
        if text == "план [1].pdf" && style.link.is_some()));
}

#[gtk::test]
fn many_links_open_quickly() {
    let text: String = (0..10_000).map(|i| format!("[x](https://example.com/{i})\n\n")).collect();
    let begin = std::time::Instant::now();
    let _f = Fixture::new(&text);
    let spent = begin.elapsed();
    println!("10 000 ссылок: {spent:?}");
    assert!(spent.as_secs_f32() < 5.0, "{spent:?}");
}

/// Несколько файлов встают в место курсора по порядку, не слипаясь.
#[gtk::test]
fn files_are_inserted_at_the_cursor() {
    let ids: Vec<Id> = (0..2).map(|_| Id::new_v4()).collect();
    let files = [(ids[0], "а.pdf"), (ids[1], "б.pdf")];
    let links = format!("[а.pdf](attachment:{}) [б.pdf](attachment:{})", ids[0], ids[1]);
    for markdown in [false, true] {
        let f = Fixture::new("до после\n");
        if markdown {
            f.editor.set_markdown(true);
            let source = f.source();
            source.place_cursor(&source.iter_at_offset(3));
        } else {
            f.after("до ");
        }
        f.editor.insert_files(&files);
        assert_eq!(f.saved(), format!("до {links}после\n"), "{markdown}");
    }
}

fn picture(width: i32, height: i32) -> Vec<u8> {
    let bytes = gtk::glib::Bytes::from_owned(vec![200u8; (width * height * 4) as usize]);
    let format = gtk::gdk::MemoryFormat::R8g8b8a8;
    let texture = gtk::gdk::MemoryTexture::new(width, height, format, &bytes, width as usize * 4);
    texture.save_to_png_bytes().to_vec()
}

/// Заметка с одной картинкой 1000×500 и её место в тексте.
fn with_picture(size: &str) -> (Fixture, String, gtk::TextIter) {
    let f = Fixture::new("");
    let id = f.store.add_image(f.note, "a.png", &picture(1000, 500)).unwrap();
    f.editor.open(None);
    f.store.save_note(f.note, "t", &format!("до ![План{size}](attachment:{id}) после\n")).unwrap();
    f.editor.open(Some(f.note));
    let at = f.buffer().iter_at_offset(3);
    (f, format!("attachment:{id}"), at)
}

fn shown(f: &Fixture) -> (i32, i32) {
    let image = f.buffer().iter_at_offset(3).paintable().unwrap();
    (image.intrinsic_width(), image.intrinsic_height())
}

#[gtk::test]
fn image_size_comes_from_the_caption() {
    for (size, expected) in
        [("", (640, 320)), ("|300", (300, 150)), ("|300x9", (300, 150)), ("|5000", (800, 400))]
    {
        assert_eq!(shown(&with_picture(size).0), expected, "{size}");
    }
}

#[gtk::test]
fn image_size_is_changed_and_undone() {
    let (f, target, at) = with_picture("");
    f.editor.resize_image(Some(200));
    assert_eq!(f.saved(), format!("до ![План]({target}) после\n"), "картинка не выделена");
    assert!(f.rich().select_image(&at));
    f.editor.resize_image(Some(200));
    assert_eq!(f.saved(), format!("до ![План|200]({target}) после\n"));
    assert_eq!(shown(&f), (200, 100));
    f.editor.resize_image(Some(400));
    assert_eq!(f.saved(), format!("до ![План|400]({target}) после\n"), "выделение осталось");
    f.editor.undo();
    assert_eq!(f.saved(), format!("до ![План|200]({target}) после\n"));
    assert_eq!(shown(&f), (200, 100));
    f.rich().select_image(&f.buffer().iter_at_offset(3));
    f.editor.resize_image(None);
    assert_eq!(f.saved(), format!("до ![План]({target}) после\n"));
    assert_eq!(shown(&f), (640, 320));
}

#[gtk::test]
fn sizes_are_in_the_menu_of_an_image_only() {
    let (f, target, at) = with_picture("|200");
    let view = f.editor.text_view().clone();
    f.editor.update_menu();
    assert!(view.extra_menu().is_none());
    f.rich().select_image(&at);
    f.editor.update_menu();
    assert!(view.extra_menu().is_some());
    view.activate_action("image.size", Some(&400i32.to_variant())).unwrap();
    assert_eq!(f.saved(), format!("до ![План|400]({target}) после\n"));
}

/// Картинка не шире поля и подстраивается под окно.
#[gtk::test]
fn image_fits_the_window() {
    let (f, _, _) = with_picture("|800");
    let window = gtk::Window::builder().default_width(1000).default_height(600).build();
    window.set_child(Some(f.editor.widget()));
    window.present();
    wait(300);
    assert_eq!(shown(&f), (800, 400));
    window.set_default_size(500, 600);
    wait(500);
    let view = f.editor.text_view().clone();
    let room = view.width() - view.left_margin() - view.right_margin();
    assert!(room < 500);
    assert_eq!(shown(&f), (room, (room as f64 / 2.0).round() as i32));
    let line = view.line_yrange(&f.buffer().start_iter()).1;
    assert!((room / 2..room / 2 + 80).contains(&line), "высота строки {line}");
    window.destroy();
}

const TABLE: &str = "до\n\n| a | b |\n| - | - |\n| 1 | 2 |\n\nпосле\n";

impl Fixture {
    /// Ставит курсор в конец ячейки первой таблицы.
    fn cell(&self, row: usize, column: usize) {
        assert!(self.editor.focus_cell_at(0, row, column));
    }

    fn type_in_cell(&self, text: &str) {
        let buffer = self.editor.active().buffer().clone();
        buffer.begin_user_action();
        buffer.insert_at_cursor(text);
        buffer.end_user_action();
    }

    fn press(&self, key: gtk::gdk::Key) -> bool {
        self.editor.key(key, gtk::gdk::ModifierType::empty())
    }

    fn at(&self) -> Option<(usize, usize)> {
        self.editor.table_state().map(|s| (s.row, s.column))
    }
}

#[gtk::test]
fn cells_are_edited_and_undone() {
    let f = Fixture::new(TABLE);
    f.editor.flush();
    assert_eq!(f.text(), TABLE);
    f.cell(1, 0);
    f.type_in_cell("x|y");
    let text = "до\n\n| a     | b |\n| ----- | - |\n| 1x\\|y | 2 |\n\nпосле\n";
    assert_eq!(f.saved(), text);
    f.editor.undo();
    assert_eq!(f.saved(), TABLE);
    assert_eq!(f.at(), Some((1, 0)));
    f.editor.redo();
    assert_eq!(f.saved(), text);

    f.cell(1, 1);
    f.editor.active().toggle_style(|s| &mut s.bold);
    f.type_in_cell("3");
    f.editor.active().insert_break();
    f.type_in_cell("a\nb");
    assert!(f.saved().contains("| 2**3<br>a<br>b** |"), "{}", f.text());
}

#[gtk::test]
fn table_tools_change_rows_and_columns() {
    let f = Fixture::new("| a | b |\n| - | - |\n| 1 | 2 |\n");
    use TableCommand::*;
    for (from, command, to, text) in [
        ((1, 0), RowAbove, Some((1, 0)), "| a | b |\n| - | - |\n|   |   |\n| 1 | 2 |\n"),
        ((1, 0), RowDelete, Some((1, 0)), "| a | b |\n| - | - |\n| 1 | 2 |\n"),
        ((1, 1), RowUp, Some((0, 1)), "| 1 | 2 |\n| - | - |\n| a | b |\n"),
        ((0, 1), RowDown, Some((1, 1)), "| a | b |\n| - | - |\n| 1 | 2 |\n"),
        ((0, 0), ColumnRight, Some((0, 1)), "| a |   | b |\n| - | - | - |\n| 1 |   | 2 |\n"),
        ((0, 1), ColumnDelete, Some((0, 1)), "| a | b |\n| - | - |\n| 1 | 2 |\n"),
        ((1, 1), Align(self::Align::Right), Some((1, 1)), "| a |  b |\n| - | -: |\n| 1 |  2 |\n"),
        ((1, 1), ColumnBack, Some((1, 0)), "|  b | a |\n| -: | - |\n|  2 | 1 |\n"),
        ((1, 0), Align(self::Align::Right), Some((1, 0)), "| b | a |\n| - | - |\n| 2 | 1 |\n"),
        ((1, 0), RowDelete, Some((0, 0)), "| b | a |\n| - | - |\n"),
        ((0, 0), RowDelete, None, ""),
    ] {
        f.cell(from.0, from.1);
        f.editor.run_table(command);
        assert_eq!(f.saved(), text, "{command:?}");
        assert_eq!(f.at(), to, "{command:?}");
    }
    f.editor.undo();
    assert_eq!(f.saved(), "| b | a |\n| - | - |\n");
}

#[gtk::test]
fn table_is_inserted_after_the_paragraph() {
    let f = Fixture::new("раз\n\nдва\n");
    f.after("ра");
    f.editor.insert_table(2, 2);
    assert_eq!(f.at(), Some((0, 0)));
    f.type_in_cell("x");
    let text = "раз\n\n| x |   |\n| - | - |\n|   |   |\n\nдва\n";
    assert_eq!(f.saved(), text);
    // В таблице новая не вставляется.
    f.editor.insert_table(2, 2);
    assert_eq!(f.saved(), text);
    f.editor.undo();
    f.editor.undo();
    assert_eq!(f.saved(), "раз\n\nдва\n");

    let f = Fixture::new("");
    f.editor.insert_table(1, 1);
    assert_eq!(f.saved(), "|   |\n| - |\n");
}

#[gtk::test]
fn keys_move_between_cells_and_text() {
    use gtk::gdk::Key;
    let f = Fixture::new(TABLE);
    f.after("до");
    assert!(f.press(Key::Down));
    assert_eq!(f.at(), Some((0, 0)));
    for (key, at) in [
        (Key::Tab, (0, 1)),
        (Key::Tab, (1, 0)),
        (Key::ISO_Left_Tab, (0, 1)),
        (Key::Return, (1, 1)),
        (Key::Tab, (2, 0)),
        (Key::Up, (1, 0)),
        (Key::Right, (1, 1)),
    ] {
        assert!(f.press(key), "{key:?}");
        assert_eq!(f.at(), Some(at), "{key:?}");
    }
    assert!(f.press(Key::Return));
    assert!(f.press(Key::Return));
    assert_eq!(f.at(), Some((3, 1)));
    assert!(f.press(Key::Down));
    assert_eq!(f.at(), None);
    f.typed("x");
    assert!(f.saved().ends_with("|   |   |\n|   |   |\n\nxпосле\n"), "{}", f.text());
    f.cell(0, 0);
    f.press(Key::Up);
    f.typed("y");
    assert!(f.saved().starts_with("доy\n\n|"), "{}", f.text());
}

/// Текст рядом с таблицей уходит в свой абзац, а сама она удаляется целиком.
#[gtk::test]
fn text_around_a_table() {
    use gtk::gdk::Key;
    let f = Fixture::new(TABLE);
    let buffer = f.buffer();
    let table = || buffer.iter_at_line(1).unwrap();
    buffer.place_cursor(&table());
    f.typed("x\ny");
    let middle = "| a | b |\n| - | - |\n| 1 | 2 |";
    assert_eq!(f.saved(), format!("до\n\nx\n\ny\n\n{middle}\n\nпосле\n"));
    f.editor.undo();
    let mut end = table();
    end.forward_char();
    buffer.place_cursor(&end);
    f.typed("z");
    assert_eq!(f.saved(), format!("до\n\n{middle}\n\nz\n\nпосле\n"));
    f.editor.undo();

    // Backspace под таблицей ведёт в неё, а не портит её.
    buffer.place_cursor(&buffer.iter_at_line(2).unwrap());
    assert!(f.press(Key::BackSpace));
    assert_eq!(f.at(), Some((1, 1)));
    assert_eq!(f.saved(), TABLE);

    let (mut from, mut to) = (buffer.iter_at_offset(1), buffer.iter_at_line(2).unwrap());
    to.forward_char();
    buffer.begin_user_action();
    buffer.delete(&mut from, &mut to);
    buffer.end_user_action();
    assert_eq!(f.saved(), "досле\n");
}

#[gtk::test]
fn table_is_copied_with_its_text() {
    let f = Fixture::new(TABLE);
    let buffer = f.buffer();
    buffer.select_range(&buffer.start_iter(), &buffer.end_iter());
    let blocks = f.rich().read_selection().unwrap();
    buffer.place_cursor(&buffer.iter_at_offset(1));
    f.editor.paste_blocks(&blocks[1..2]);
    let table = "| a | b |\n| - | - |\n| 1 | 2 |";
    assert_eq!(f.saved(), format!("д\n\n{table}\n\nо\n\n{table}\n\nпосле\n"));
    // В ячейку попадает только текст.
    f.cell(0, 0);
    f.editor.paste_blocks(&blocks[..2]);
    assert!(f.saved().contains("| aдо<br>a b 1 2 |"), "{}", f.text());
}

/// Огромная таблица показана исходником: поле на каждую ячейку заняло бы много памяти.
#[gtk::test]
fn huge_table_stays_source() {
    let text = format!("|a|b|\n|-|-|\n{}\nконец\n", "|1|2|\n".repeat(2000));
    let f = Fixture::new(&text);
    assert_eq!(f.rich().current_kind(), Kind::Raw);
    f.after("конец");
    f.typed("!");
    assert_eq!(f.saved(), text.replace("конец", "конец!"));
}

/// Заголовок переносится на экране, но сам остаётся одной строкой.
#[gtk::test]
fn title_has_no_line_breaks() {
    let f = Fixture::new("x\n");
    let title = f.editor.title_view().buffer();
    title.insert(&mut title.end_iter(), " на\r\nзиму\n");
    assert_eq!(f.editor.title(), "t на зиму ");
    title.insert(&mut title.start_iter(), "б");
    f.editor.flush();
    assert_eq!(f.store.note(f.note).unwrap().unwrap().info.title, "бt на зиму ");

    title.insert(&mut title.end_iter(), &"я".repeat(600));
    assert_eq!(f.editor.title().chars().count(), 500);
    assert!(f.editor.title().starts_with("бt на"));
}

fn color(text: &str) -> Option<Color> {
    Some(text.parse().unwrap())
}

#[gtk::test]
fn color_is_set_changed_and_reset() {
    let f = Fixture::new("один два три\n");
    f.select("два");
    f.rich().set_color(false, color("#c01c28"));
    assert_eq!(f.saved(), "один <span style=\"color:#c01c28\">два</span> три\n");
    f.rich().set_color(false, color("#1a5fb4"));
    f.rich().set_color(true, color("#fbeaa0"));
    let both = "один <span style=\"color:#1a5fb4;background-color:#fbeaa0\">два</span> три\n";
    assert_eq!(f.saved(), both);
    let style = f.rich().current_style();
    assert_eq!((style.ink, style.marker), (color("#1a5fb4"), color("#fbeaa0")));
    f.rich().set_color(true, None);
    assert_eq!(f.saved(), "один <span style=\"color:#1a5fb4\">два</span> три\n");
    f.editor.undo();
    assert_eq!(f.saved(), both);

    // Без выделения сбрасывается весь отрезок.
    f.after("дв");
    f.rich().set_color(false, None);
    f.rich().set_color(true, None);
    assert_eq!(f.saved(), "один два три\n");
    f.typed("!");
    assert_eq!(f.saved(), "один дв!а три\n");
}

#[gtk::test]
fn typing_continues_the_color() {
    let f = Fixture::new("а\n");
    f.after("а");
    f.rich().set_color(false, color("#c01c28"));
    f.typed("б");
    f.typed("в");
    assert_eq!(f.saved(), "а<span style=\"color:#c01c28\">бв</span>\n");
}

/// Цвет текста виден и на своём фоне, и у ссылки, и у выполненного дела, в каком бы
/// порядке их ни создали.
#[gtk::test]
fn text_color_wins() {
    let f = Fixture::new(
        "<span style=\"color:#123456;background-color:#ffff00\">а</span>\n\n\
         - [x] <span style=\"color:#123456\">[б](http://x)</span>\n",
    );
    for text in ["а", "б"] {
        f.after(text);
        let mut at = f.rich().cursor();
        at.backward_char();
        let mut tags = at.tags();
        tags.sort_by_key(|tag| tag.priority());
        let shown = tags.iter().rev().find(|tag| tag.is_foreground_set()).unwrap();
        assert_eq!(shown.name().as_deref(), Some("t:#123456"), "{text}");
    }
}

#[gtk::test]
fn cell_color_moves_with_its_cell() {
    use TableCommand::*;
    let f = Fixture::new("| a | b |\n| - | - |\n| 1 | 2 |\n");
    f.cell(1, 0);
    f.editor.run_table(Color(color("#c5ecc9")));
    assert!(f.saved().contains("| <!-- bg:#c5ecc9 -->1 | 2 |"), "{}", f.text());
    assert_eq!(f.editor.table_state().unwrap().color, color("#c5ecc9"));
    for (command, row) in [
        (RowUp, "| <!-- bg:#c5ecc9 -->1 | 2 |"),
        (ColumnForward, "| 2 | <!-- bg:#c5ecc9 -->1 |"),
        (ColumnLeft, "| 2 |   | <!-- bg:#c5ecc9 -->1 |"),
        (RowAbove, "| 2 |   | <!-- bg:#c5ecc9 -->1 |"),
        (RowDelete, "| 2 |   | <!-- bg:#c5ecc9 -->1 |"),
        (ColumnDelete, "| 2 | <!-- bg:#c5ecc9 -->1 |"),
    ] {
        f.editor.run_table(command);
        assert!(f.saved().contains(row), "{command:?}\n{}", f.text());
    }
    f.editor.undo();
    assert!(f.saved().contains("| 2 |   | <!-- bg:#c5ecc9 -->1 |"), "{}", f.text());
    f.cell(0, 2);
    f.editor.run_table(Color(None));
    assert!(!f.saved().contains("bg:"), "{}", f.text());
}

/// По ссылке на файл щелчок ставит курсор, а открывает её кнопка под текстом.
#[gtk::test]
fn link_under_the_cursor_can_be_opened() {
    use private_notes::editor::EditorEvent;
    let id = Id::new_v4();
    let f = Fixture::new(&format!("до [план.pdf](attachment:{id}) после\n\n| x |\n| - |\n"));
    let opened = Rc::new(std::cell::Cell::new(None));
    let log = opened.clone();
    f.editor.set_listener(move |event| {
        if let EditorEvent::OpenFile(id) = event {
            log.set(Some(id));
        }
    });
    let window = gtk::Window::builder().default_width(900).build();
    window.set_child(Some(f.editor.widget()));
    window.present();
    let open = || {
        find(f.editor.widget(), &|b: &gtk::Button| b.has_css_class("link-open") && b.is_mapped())
    };
    f.after("до");
    wait(50);
    assert!(open().is_none());
    for place in ["пла", "до план.pdf"] {
        f.after(place);
        wait(50);
        open().expect(place).emit_clicked();
        assert_eq!(opened.take(), Some(id), "{place}");
    }
    let remove = find(f.editor.widget(), &|b: &gtk::Button| {
        b.tooltip_text().as_deref() == Some("Remove Link")
    });
    remove.unwrap().emit_clicked();
    wait(50);
    assert!(open().is_none());
    assert!(f.saved().starts_with("до план.pdf после"), "{}", f.text());
    window.destroy();
}

/// Кнопка применяет последний цвет, повторно — снимает, палитра меняет его.
#[gtk::test]
fn color_buttons() {
    let f = Fixture::new("слово\n\n| x |\n| - |\n");
    let window = gtk::Window::builder().default_width(900).build();
    window.set_child(Some(f.editor.widget()));
    window.present();
    let press = |name: &str| {
        let button =
            find(f.editor.widget(), &|b: &gtk::Button| b.tooltip_text().as_deref() == Some(name));
        button.expect(name).emit_clicked();
    };
    f.select("слово");
    press("Text Color");
    assert_eq!(f.saved().lines().next(), Some("<span style=\"color:#c01c28\">слово</span>"));
    press("Text Color");
    assert_eq!(f.saved().lines().next(), Some("слово"));
    press("Blue"); // первая палитра — у цвета текста
    assert_eq!(f.saved().lines().next(), Some("<span style=\"color:#1a5fb4\">слово</span>"));
    let saved =
        std::fs::read_to_string(gtk::glib::user_config_dir().join("private-notes/settings.ini"))
            .unwrap();
    assert!(saved.contains("color_ink=#1a5fb4"), "{saved}");
    f.cell(0, 0);
    press("Cell Color");
    assert!(f.saved().contains("| <!-- bg:#fbeaa0 -->x |"), "{}", f.text());
    window.destroy();
}
