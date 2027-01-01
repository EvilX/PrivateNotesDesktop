//! Блоки markdown в `GtkTextBuffer`.
//!
//! Вид строки хранит тег на её переводе строки, стили текста — свои теги. Данные
//! записаны в имени тега, отдельных таблиц нет. Последняя строка буфера всегда
//! пустая и в документ не входит: так у каждой строки документа есть перевод.

use crate::palette;
use gtk::prelude::*;
use gtk::{gdk, glib};
use private_notes_core::markdown::{Block, Kind, Span, Style, split_alt};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// Отступ текста от края поля и ширина уровня списка.
pub const MARGIN: i32 = 16;
pub const INDENT: i32 = 28;
const GREY: gdk::RGBA = gdk::RGBA::new(0.5, 0.5, 0.5, 0.15);

/// Картинка по подписи, в которой записан размер, и адресу.
pub type Images<'a> = &'a dyn Fn(&str, &str) -> Option<gdk::Paintable>;

pub fn new_buffer() -> gtk::TextBuffer {
    // Своя отмена: встроенная не помнит тегов.
    gtk::TextBuffer::builder().enable_undo(false).build()
}

fn kind_name(kind: &Kind, serial: u32) -> Option<String> {
    Some(match kind {
        Kind::Paragraph => return None,
        Kind::Heading(level) => format!("k:h:{level}"),
        Kind::Quote => "k:q".into(),
        Kind::Item { level, number, checked } => format!(
            "k:i:{level}:{}:{}",
            number.map_or("-".into(), |n| n.to_string()),
            match checked {
                None => "-",
                Some(false) => "0",
                Some(true) => "1",
            }
        ),
        // Номер отличает соседние блоки кода друг от друга.
        Kind::Code { lang } => format!("k:c:{serial}:{lang}"),
        Kind::Raw => format!("k:r:{serial}"),
    })
}

fn parse_kind(name: &str) -> Option<Kind> {
    let mut parts = name.strip_prefix("k:")?.splitn(3, ':');
    Some(match (parts.next()?, parts.next(), parts.next()) {
        ("h", Some(level), _) => Kind::Heading(level.parse().ok()?),
        ("q", ..) => Kind::Quote,
        ("i", Some(level), Some(rest)) => {
            let (number, checked) = rest.split_once(':')?;
            Kind::Item {
                level: level.parse().ok()?,
                number: number.parse().ok(),
                checked: match checked {
                    "1" => Some(true),
                    "0" => Some(false),
                    _ => None,
                },
            }
        }
        ("c", _, Some(lang)) => Kind::Code { lang: lang.into() },
        ("r", ..) => Kind::Raw,
        _ => return None,
    })
}

/// Во сколько раз заголовок крупнее обычного текста.
pub fn heading_scale(level: u8) -> f64 {
    [1.8, 1.5, 1.25, 1.1, 1.0, 0.9][(level as usize - 1).min(5)]
}

fn is_plain(kind: &Kind) -> bool {
    matches!(kind, Kind::Code { .. } | Kind::Raw)
}

fn tag(buffer: &gtk::TextBuffer, name: &str) -> gtk::TextTag {
    let table = buffer.tag_table();
    if let Some(tag) = table.lookup(name) {
        return tag;
    }
    let tag = gtk::TextTag::new(Some(name));
    match parse_kind(name) {
        Some(Kind::Heading(level)) => {
            tag.set_scale(heading_scale(level));
            tag.set_weight(700);
            tag.set_pixels_above_lines(12);
        }
        Some(Kind::Quote) => {
            palette::indent(&tag, MARGIN, INDENT);
            tag.set_style(gtk::pango::Style::Italic);
        }
        Some(Kind::Item { level, checked, .. }) => {
            palette::indent(&tag, MARGIN, INDENT * (level as i32 + 1));
            tag.set_pixels_above_lines(4);
            tag.set_pixels_below_lines(4);
            if checked == Some(true) {
                tag.set_foreground_rgba(Some(&gdk::RGBA::new(0.5, 0.5, 0.5, 1.0)));
            }
        }
        Some(kind @ (Kind::Code { .. } | Kind::Raw)) => {
            tag.set_family(Some("monospace"));
            if kind == Kind::Raw {
                // Разметка, которую редактор показывает как есть, отличается от кода.
                tag.set_foreground_rgba(Some(&gdk::RGBA::new(0.5, 0.5, 0.5, 1.0)));
            } else {
                tag.set_paragraph_background_rgba(Some(&GREY));
            }
            tag.set_left_margin(MARGIN + 8);
            tag.set_pixels_above_lines(2);
            tag.set_pixels_below_lines(2);
            tag.set_pixels_inside_wrap(4);
        }
        _ => match name {
            "b" => tag.set_weight(700),
            "i" => tag.set_style(gtk::pango::Style::Italic),
            "s" => tag.set_strikethrough(true),
            "c" => {
                tag.set_family(Some("monospace"));
                tag.set_background_rgba(Some(&GREY));
            }
            _ if name.starts_with("l:") => {
                palette::color_link(&tag);
                tag.set_underline(gtk::pango::Underline::Single);
            }
            _ => {}
        },
    }
    table.add(&tag);
    tag
}

fn style_tags(buffer: &gtk::TextBuffer, style: &Style) -> Vec<gtk::TextTag> {
    let mut names = Vec::new();
    for (on, name) in
        [(style.bold, "b"), (style.italic, "i"), (style.strike, "s"), (style.code, "c")]
    {
        if on {
            names.push(name.to_owned());
        }
    }
    if let Some(link) = &style.link {
        names.push(format!("l:{link}"));
    }
    names.iter().map(|name| tag(buffer, name)).collect()
}

fn names(tags: &[gtk::TextTag]) -> impl Iterator<Item = glib::GString> + '_ {
    tags.iter().filter_map(|t| t.name())
}

fn style_of(tags: &[gtk::TextTag]) -> Style {
    let mut style = Style::default();
    for name in names(tags) {
        match name.as_str() {
            "b" => style.bold = true,
            "i" => style.italic = true,
            "s" => style.strike = true,
            "c" => style.code = true,
            name => {
                if let Some(link) = name.strip_prefix("l:") {
                    style.link = Some(link.into());
                }
            }
        }
    }
    style
}

/// Имя тега картинки: длина адреса отделяет его от подписи.
fn image_name(alt: &str, target: &str) -> String {
    format!("p:{}:{target}{alt}", target.len())
}

fn parse_image(name: &str) -> Option<Span> {
    let (length, rest) = name.strip_prefix("p:")?.split_once(':')?;
    let (target, alt) = rest.split_at_checked(length.parse().ok()?)?;
    Some(Span::Image { alt: alt.into(), target: target.into() })
}

/// Имя тега вида у строки, на которой стоит `iter`.
fn line_tag(iter: &gtk::TextIter) -> Option<glib::GString> {
    let mut end = *iter;
    if !end.ends_line() {
        end.forward_to_line_end();
    }
    names(&end.tags()).find(|n| n.starts_with("k:"))
}

pub fn line_kind(iter: &gtk::TextIter) -> Kind {
    line_tag(iter).and_then(|name| parse_kind(&name)).unwrap_or(Kind::Paragraph)
}

fn line_start(iter: &gtk::TextIter) -> gtk::TextIter {
    let mut start = *iter;
    start.set_line_offset(0);
    start
}

/// Конец текста строки, перед переводом.
fn line_end(iter: &gtk::TextIter) -> gtk::TextIter {
    let mut end = *iter;
    if !end.ends_line() {
        end.forward_to_line_end();
    }
    end
}

fn is_empty_line(iter: &gtk::TextIter) -> bool {
    iter.starts_line() && iter.ends_line()
}

fn set_line_tag(buffer: &gtk::TextBuffer, iter: &gtk::TextIter, name: Option<&str>) {
    let start = line_start(iter);
    let mut end = line_end(iter);
    end.forward_char();
    let mut old = Vec::new();
    let mut at = start;
    loop {
        old.extend(at.tags().into_iter().filter(|t| t.name().is_some_and(|n| n.starts_with("k:"))));
        if !at.forward_to_tag_toggle(None::<&gtk::TextTag>) || at >= end {
            break;
        }
    }
    for old in old {
        if old.name().as_deref() != name {
            buffer.remove_tag(&old, &start, &end);
        }
    }
    if let Some(name) = name {
        buffer.apply_tag(&tag(buffer, name), &start, &end);
    }
}

fn insert_span(buffer: &gtk::TextBuffer, at: &mut gtk::TextIter, span: &Span, images: Images) {
    let start = at.offset();
    let tags = match span {
        Span::Text { text, style } => {
            buffer.insert(at, text);
            style_tags(buffer, style)
        }
        Span::Image { alt, target } => {
            buffer.insert_paintable(at, &images(alt, target).unwrap_or_else(|| placeholder(alt)));
            vec![tag(buffer, &image_name(alt, target))]
        }
    };
    let start = buffer.iter_at_offset(start);
    // Вставка внутри чужого выделения унаследовала бы его.
    buffer.remove_all_tags(&start, at);
    for tag in tags {
        buffer.apply_tag(&tag, &start, at);
    }
}

/// Картинка ещё не загружена: рамка с подписью.
fn placeholder(alt: &str) -> gdk::Paintable {
    let (alt, _) = split_alt(alt);
    let (width, height) = (240.0, 48.0);
    let snapshot = gtk::Snapshot::new();
    let bounds = gtk::graphene::Rect::new(0.0, 0.0, width, height);
    snapshot.append_color(&GREY, &bounds);
    let layout = gtk::Label::new(None).create_pango_layout(Some(&format!("🖼 {alt}")));
    layout.set_width((width as i32 - 24) * gtk::pango::SCALE);
    layout.set_ellipsize(gtk::pango::EllipsizeMode::End);
    snapshot.translate(&gtk::graphene::Point::new(12.0, 14.0));
    snapshot.append_layout(&layout, &gdk::RGBA::new(0.5, 0.5, 0.5, 1.0));
    snapshot
        .to_paintable(Some(&gtk::graphene::Size::new(width, height)))
        .unwrap_or_else(|| gdk::Paintable::new_empty(240, 48))
}

thread_local!(static SERIAL: Cell<u32> = const { Cell::new(0) });

fn new_name(kind: &Kind) -> Option<String> {
    SERIAL.set(SERIAL.get() + 1);
    kind_name(kind, SERIAL.get())
}

pub fn load(buffer: &gtk::TextBuffer, blocks: &[Block], images: Images) {
    buffer.set_text("");
    let mut at = buffer.end_iter();
    for block in blocks {
        let start = at.offset();
        if is_plain(&block.kind) {
            buffer.insert(&mut at, &block.plain());
        } else {
            for span in &block.spans {
                insert_span(buffer, &mut at, span, images);
            }
        }
        buffer.insert(&mut at, "\n");
        if let Some(name) = new_name(&block.kind) {
            buffer.apply_tag(&tag(buffer, &name), &buffer.iter_at_offset(start), &at);
        }
    }
    buffer.place_cursor(&buffer.start_iter());
}

fn read_spans(start: &gtk::TextIter, end: &gtk::TextIter) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    let mut at = *start;
    while at < *end {
        let mut next = at;
        next.forward_to_tag_toggle(None::<&gtk::TextTag>);
        if next > *end || next <= at {
            next = *end;
        }
        let tags = at.tags();
        // Одинаковые картинки подряд — один отрезок с одним тегом.
        if let Some(image) = names(&tags).find_map(|n| parse_image(&n)) {
            for _ in at.offset()..next.offset() {
                spans.push(image.clone());
            }
        } else {
            let style = style_of(&tags);
            // Картинки, вставленные мимо редактора, пропускаются.
            let text = at.slice(&next).replace('\u{FFFC}', "");
            match spans.last_mut() {
                Some(Span::Text { text: last, style: last_style }) if *last_style == style => {
                    last.push_str(&text)
                }
                _ if text.is_empty() => {}
                _ => spans.push(Span::Text { text, style }),
            }
        }
        at = next;
    }
    spans
}

pub fn read(buffer: &gtk::TextBuffer) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut previous: Option<glib::GString> = None;
    let mut line = buffer.start_iter();
    loop {
        let end = line_end(&line);
        if end.is_end() && is_empty_line(&line) {
            return blocks;
        }
        let name = line_tag(&line);
        let kind = name.as_ref().and_then(|n| parse_kind(n)).unwrap_or(Kind::Paragraph);
        if is_plain(&kind) {
            let text = line.slice(&end).replace('\u{FFFC}', "");
            if name == previous
                && let Some(block) = blocks.last_mut()
            {
                let joined = format!("{}\n{text}", block.plain());
                block.spans = vec![Span::Text { text: joined, style: Style::default() }];
            } else {
                let span = Span::Text { text: text.clone(), style: Style::default() };
                let spans = if text.is_empty() { vec![] } else { vec![span] };
                blocks.push(Block { kind, spans, source: None });
            }
        } else {
            blocks.push(Block { kind, spans: read_spans(&line, &end), source: None });
        }
        previous = name;
        if !line.forward_line() {
            return blocks;
        }
    }
}

/// Буфер, который сохраняет виды строк и стили при правках.
pub struct RichBuffer {
    buffer: gtk::TextBuffer,
    /// Идёт программная правка: обработчики молчат.
    quiet: Cell<bool>,
    /// Стиль следующих символов, выбранный кнопкой без выделения.
    typing: RefCell<Option<Style>>,
    /// Идёт команда, а не набор текста: для отмены это отдельный шаг.
    command: Cell<bool>,
    /// Вид строки, который должен пережить удаление через границу строк.
    joined: RefCell<Option<Option<glib::GString>>>,
}

impl RichBuffer {
    pub fn new() -> Rc<Self> {
        let rich = Rc::new(RichBuffer {
            buffer: new_buffer(),
            quiet: Cell::new(false),
            typing: RefCell::new(None),
            command: Cell::new(false),
            joined: RefCell::new(None),
        });
        let weak = Rc::downgrade(&rich);
        rich.buffer.connect_local("insert-text", true, {
            let weak = weak.clone();
            move |values| {
                let at: gtk::TextIter = values[1].get().unwrap();
                let text: String = values[2].get().unwrap();
                if let Some(rich) = weak.upgrade()
                    && !rich.quiet.get()
                {
                    rich.after_insert(at.offset(), text.chars().count() as i32);
                }
                None
            }
        });
        rich.buffer.connect_delete_range({
            let weak = weak.clone();
            move |_, start, end| {
                if let Some(rich) = weak.upgrade()
                    && !rich.quiet.get()
                {
                    let keep = start.line() != end.line() && !start.starts_line();
                    *rich.joined.borrow_mut() = keep.then(|| line_tag(start));
                }
            }
        });
        rich.buffer.connect_local("delete-range", true, {
            let weak = weak.clone();
            move |values| {
                let at: gtk::TextIter = values[1].get().unwrap();
                if let Some(rich) = weak.upgrade()
                    && !rich.quiet.get()
                {
                    rich.after_delete(at.offset());
                }
                None
            }
        });
        rich.buffer.connect_end_user_action({
            let weak = weak.clone();
            move |_| {
                if let Some(rich) = weak.upgrade()
                    && !rich.quiet.get()
                {
                    rich.finish();
                }
            }
        });
        rich.buffer.connect_mark_set(move |buffer, _, mark| {
            if let Some(rich) = weak.upgrade()
                && !rich.quiet.get()
                && *mark == buffer.get_insert()
            {
                *rich.typing.borrow_mut() = None;
            }
        });
        rich
    }

    pub fn buffer(&self) -> &gtk::TextBuffer {
        &self.buffer
    }

    fn quietly<T>(&self, f: impl FnOnce() -> T) -> T {
        let was = self.quiet.replace(true);
        let result = f();
        self.quiet.set(was);
        result
    }

    /// Правка из кода, которую можно отменить.
    fn edit<T>(&self, f: impl FnOnce() -> T) -> T {
        self.command.set(true);
        self.buffer.begin_user_action();
        self.command.set(false);
        let result = self.quietly(f);
        self.buffer.end_user_action();
        result
    }

    pub fn load(&self, blocks: &[Block], images: Images) {
        self.quietly(|| load(&self.buffer, blocks, images));
        *self.typing.borrow_mut() = None;
    }

    /// Меняет адреса картинок, не трогая текст и курсор.
    pub fn retarget(&self, moved: &HashMap<String, String>) {
        let mut at = self.buffer.start_iter();
        loop {
            for old in at.tags() {
                let image = old.name().and_then(|name| parse_image(&name));
                if let Some(Span::Image { alt, target }) = image
                    && let Some(target) = moved.get(&target)
                {
                    let mut end = at;
                    end.forward_to_tag_toggle(Some(&old));
                    self.buffer.remove_tag(&old, &at, &end);
                    let new = tag(&self.buffer, &image_name(&alt, target));
                    self.buffer.apply_tag(&new, &at, &end);
                }
            }
            if !at.forward_to_tag_toggle(None::<&gtk::TextTag>) {
                return;
            }
        }
    }

    pub fn is_quiet(&self) -> bool {
        self.quiet.get()
    }

    pub fn is_command(&self) -> bool {
        self.command.get()
    }

    pub fn cursor(&self) -> gtk::TextIter {
        self.buffer.iter_at_mark(&self.buffer.get_insert())
    }

    fn ensure_last_line(&self) {
        let mut end = self.buffer.end_iter();
        if !end.starts_line() {
            let keep = self.cursor().offset();
            self.buffer.insert(&mut end, "\n");
            self.buffer.place_cursor(&self.buffer.iter_at_offset(keep));
        }
    }

    // Обработчики вставки и удаления меняют только теги: сами GTK и программы чтения
    // с экрана ещё пользуются указателем на место правки. Текст дополняет `finish`.

    fn after_insert(&self, end: i32, count: i32) {
        let start = end - count;
        self.quietly(|| {
            let buffer = &self.buffer;
            let (from, to) = (buffer.iter_at_offset(start), buffer.iter_at_offset(end));
            let name = line_tag(&to);
            let plain = name.as_ref().and_then(|n| parse_kind(n)).is_some_and(|k| is_plain(&k));
            let chosen = self.typing.borrow().clone();
            let style = if plain || (count > 1 && chosen.is_none() && from.line() != to.line()) {
                Style::default()
            } else {
                chosen.unwrap_or_else(|| style_at(&from, &to))
            };
            buffer.remove_all_tags(&from, &to);
            for tag in style_tags(buffer, &style) {
                buffer.apply_tag(&tag, &from, &to);
            }
            for line in from.line()..=to.line() {
                let iter = buffer.iter_at_line(line).unwrap();
                set_line_tag(buffer, &iter, name.as_deref());
            }
            let (first, last) = (from.line(), to.line());
            if first != last {
                self.renumber(first, last);
            }
        });
    }

    fn after_delete(&self, at: i32) {
        self.quietly(|| {
            let line = self.buffer.iter_at_offset(at);
            if line_end(&line).is_end() {
                return; // у строки нет перевода, на котором держится вид
            }
            if let Some(name) = self.joined.take() {
                set_line_tag(&self.buffer, &line, name.as_deref());
            }
            self.renumber(line.line(), line.line());
        });
    }

    fn finish(&self) {
        self.quietly(|| {
            self.ensure_last_line();
            if let Some(name) = self.joined.take() {
                let mut line = self.buffer.end_iter();
                line.backward_line();
                set_line_tag(&self.buffer, &line, name.as_deref());
                self.renumber(line.line(), line.line());
            }
        });
    }

    fn lines(&self) -> std::ops::RangeInclusive<i32> {
        let (start, mut end) = self.buffer.selection_bounds().unwrap_or_else(|| {
            let cursor = self.cursor();
            (cursor, cursor)
        });
        if end > start && end.starts_line() {
            end.backward_char();
        }
        start.line()..=end.line()
    }

    /// Выравнивает номера и уровни списков, которых коснулась правка строк.
    fn renumber(&self, first: i32, last: i32) {
        let mut numbers: Vec<Option<u64>> = Vec::new();
        let mut line = self.buffer.iter_at_line(first).unwrap_or(self.buffer.end_iter());
        line.set_line_offset(0);
        while line.backward_line() {
            if !matches!(line_kind(&line), Kind::Item { .. }) {
                break;
            }
        }
        loop {
            if let Kind::Item { level, number, checked } = line_kind(&line) {
                let new_level = level.min(numbers.len() as u8);
                numbers.truncate(new_level as usize + 1);
                let previous = numbers.get(new_level as usize).copied();
                let new_number = match (previous, number) {
                    (Some(Some(previous)), Some(_)) => Some(previous + 1),
                    _ => number,
                };
                numbers.truncate(new_level as usize);
                numbers.push(new_number);
                if (new_level, new_number) != (level, number) {
                    let kind = Kind::Item { level: new_level, number: new_number, checked };
                    let offset = line.offset();
                    set_line_tag(&self.buffer, &line, kind_name(&kind, 0).as_deref());
                    line = self.buffer.iter_at_offset(offset);
                }
            } else {
                numbers.clear();
                if line.line() > last {
                    return;
                }
            }
            if !line.forward_line() {
                return;
            }
        }
    }

    pub fn current_kind(&self) -> Kind {
        line_kind(&self.cursor())
    }

    /// Меняет вид выделенных строк.
    pub fn set_kind(&self, kind: &Kind) {
        self.edit(|| {
            let lines = self.lines();
            let (first, last) = (*lines.start(), *lines.end());
            let many = lines.start() != lines.end();
            let name = new_name(kind);
            for line in lines {
                let Some(iter) = self.buffer.iter_at_line(line) else { continue };
                if iter.is_end() {
                    if many {
                        continue;
                    }
                    // Последней строке нужен перевод, на котором держится вид.
                    self.buffer.insert(&mut self.buffer.end_iter(), "\n");
                    let at = self.buffer.iter_at_line(line).unwrap();
                    self.buffer.place_cursor(&at);
                }
                let iter = self.buffer.iter_at_line(line).unwrap();
                // Уровень списка сохраняется.
                let name = match (kind, line_kind(&iter)) {
                    (Kind::Item { number, checked, .. }, Kind::Item { level, .. }) => {
                        kind_name(&Kind::Item { level, number: *number, checked: *checked }, 0)
                    }
                    _ => name.clone(),
                };
                if is_plain(kind) {
                    let mut end = line_end(&iter);
                    end.forward_char();
                    self.buffer.remove_all_tags(&iter, &end);
                }
                set_line_tag(&self.buffer, &iter, name.as_deref());
            }
            self.renumber(first, last);
        });
    }

    /// Стиль под курсором или у всего выделения.
    pub fn current_style(&self) -> Style {
        if let Some((start, end)) = self.buffer.selection_bounds() {
            let mut common: Option<Style> = None;
            let mut at = start;
            while at < end {
                if !at.ends_line() {
                    let style = style_of(&at.tags());
                    common = Some(match common {
                        None => style,
                        Some(c) => Style {
                            bold: c.bold && style.bold,
                            italic: c.italic && style.italic,
                            strike: c.strike && style.strike,
                            code: c.code && style.code,
                            link: if c.link == style.link { c.link } else { None },
                        },
                    });
                }
                if !at.forward_to_tag_toggle(None::<&gtk::TextTag>) {
                    break;
                }
            }
            return common.unwrap_or_default();
        }
        let chosen = self.typing.borrow().clone();
        chosen.unwrap_or_else(|| style_at(&self.cursor(), &self.cursor()))
    }

    pub fn toggle_style(&self, field: impl Fn(&mut Style) -> &mut bool) {
        if is_plain(&self.current_kind()) {
            return;
        }
        let mut style = self.current_style();
        let on = !*field(&mut style);
        *field(&mut style) = on;
        let Some((start, end)) = self.buffer.selection_bounds() else {
            *self.typing.borrow_mut() = Some(style);
            return;
        };
        let mut only = Style::default();
        *field(&mut only) = true;
        let tag = &style_tags(&self.buffer, &only)[0];
        self.edit(|| {
            if on {
                self.buffer.apply_tag(tag, &start, &end);
            } else {
                self.buffer.remove_tag(tag, &start, &end);
            }
        });
    }

    /// Ссылка на выделение, на ссылку под курсором или новым текстом. Пустой адрес
    /// убирает ссылку.
    pub fn set_link(&self, url: &str) {
        self.edit(|| {
            let (start, end) = match self.buffer.selection_bounds() {
                Some(bounds) => bounds,
                None => match self.link_bounds(&self.cursor()) {
                    Some(bounds) => bounds,
                    None if url.is_empty() => return,
                    None => {
                        let start = self.cursor().offset();
                        let span = Span::Text { text: url.into(), style: Style::default() };
                        let name = line_tag(&self.cursor());
                        insert_span(&self.buffer, &mut self.cursor(), &span, &|_, _| None);
                        set_line_tag(&self.buffer, &self.cursor(), name.as_deref());
                        (self.buffer.iter_at_offset(start), self.cursor())
                    }
                },
            };
            let mut old = Vec::new();
            let mut at = start;
            while at < end {
                old.extend(
                    at.tags().into_iter().filter(|t| t.name().is_some_and(|n| n.starts_with("l:"))),
                );
                if !at.forward_to_tag_toggle(None::<&gtk::TextTag>) {
                    break;
                }
            }
            for tag in old {
                self.buffer.remove_tag(&tag, &start, &end);
            }
            if !url.is_empty() {
                self.buffer.apply_tag(&tag(&self.buffer, &format!("l:{url}")), &start, &end);
            }
            self.ensure_last_line();
        });
    }

    fn link_bounds(&self, at: &gtk::TextIter) -> Option<(gtk::TextIter, gtk::TextIter)> {
        let find = |iter: &gtk::TextIter| {
            iter.tags().into_iter().find(|t| t.name().is_some_and(|n| n.starts_with("l:")))
        };
        let mut start = *at;
        let tag = find(&start).or_else(|| {
            start.backward_char();
            find(&start)
        })?;
        let mut end = start;
        if !start.starts_tag(Some(&tag)) {
            start.backward_to_tag_toggle(Some(&tag));
        }
        end.forward_to_tag_toggle(Some(&tag));
        Some((start, end))
    }

    pub fn link_at(&self, at: &gtk::TextIter) -> Option<String> {
        style_of(&at.tags()).link
    }

    pub fn insert_image(&self, alt: &str, target: &str, paintable: gdk::Paintable) {
        self.edit(|| {
            self.buffer.delete_selection(false, true);
            self.ensure_last_line();
            if is_plain(&self.current_kind()) {
                return;
            }
            let name = line_tag(&self.cursor());
            let span = Span::Image { alt: alt.into(), target: target.into() };
            insert_span(&self.buffer, &mut self.cursor(), &span, &|_, _| Some(paintable.clone()));
            self.ensure_last_line();
            set_line_tag(&self.buffer, &self.cursor(), name.as_deref());
        });
    }

    /// Выделяет картинку, по которой щёлкнули.
    pub fn select_image(&self, at: &gtk::TextIter) -> bool {
        let found = names(&at.tags()).any(|n| n.starts_with("p:"));
        if found {
            let mut end = *at;
            end.forward_char();
            self.buffer.select_range(at, &end);
        }
        found
    }

    /// Подпись и адрес картинки, если выделена только она.
    pub fn selected_image(&self) -> Option<(String, String)> {
        let (start, end) = self.buffer.selection_bounds()?;
        match read_spans(&start, &end).as_slice() {
            [Span::Image { alt, target }] => Some((alt.clone(), target.clone())),
            _ => None,
        }
    }

    /// Перенос строки внутри абзаца.
    pub fn insert_break(&self) -> bool {
        if is_plain(&self.current_kind()) || matches!(self.current_kind(), Kind::Heading(_)) {
            return false;
        }
        self.buffer.begin_user_action();
        self.buffer.delete_selection(true, true);
        self.buffer.insert_at_cursor("\u{2028}");
        self.buffer.end_user_action();
        true
    }

    pub fn enter(&self) -> bool {
        self.buffer.begin_user_action();
        self.buffer.delete_selection(true, true);
        self.quietly(|| {
            self.ensure_last_line();
            let buffer = &self.buffer;
            let cursor = self.cursor();
            let name = line_tag(&cursor);
            let kind = self.current_kind();
            let line = cursor.line();
            let empty = is_empty_line(&cursor);
            let set = |line: i32, name: Option<&str>| {
                set_line_tag(buffer, &buffer.iter_at_line(line).unwrap(), name)
            };
            if empty && !is_plain(&kind) && kind != Kind::Paragraph {
                // Пустой пункт завершает список или поднимается на уровень.
                let next = match kind {
                    Kind::Item { level, number, checked } if level > 0 => {
                        Kind::Item { level: level - 1, number, checked }
                    }
                    _ => Kind::Paragraph,
                };
                set(line, kind_name(&next, 0).as_deref());
            } else if empty && is_plain(&kind) && line > 0 && {
                // Второй пустой строкой в конце блок кода завершается.
                let other = |line: i32| {
                    let iter = buffer.iter_at_line(line).unwrap();
                    (line_tag(&iter), is_empty_line(&iter))
                };
                let (above, above_empty) = other(line - 1);
                above == name && above_empty && other(line + 1).0 != name
            } {
                set(line, None);
            } else {
                let at_start = cursor.starts_line() && !empty;
                buffer.insert(&mut self.cursor(), "\n");
                let (first, second) = match &kind {
                    Kind::Heading(_) if at_start => (None, name.clone().map(String::from)),
                    Kind::Heading(_) => (name.clone().map(String::from), None),
                    Kind::Item { level, number, checked } => {
                        let next = Kind::Item {
                            level: *level,
                            number: number.map(|n| n + 1),
                            checked: checked.map(|_| false),
                        };
                        (name.clone().map(String::from), kind_name(&next, 0))
                    }
                    _ => (name.clone().map(String::from), name.clone().map(String::from)),
                };
                set(line, first.as_deref());
                set(line + 1, second.as_deref());
            }
            self.renumber(line, line + 1);
        });
        self.buffer.end_user_action();
        true
    }

    /// Backspace в начале строки снимает её вид. `false` — удалять как обычно.
    pub fn backspace(&self) -> bool {
        let cursor = self.cursor();
        let kind = self.current_kind();
        if self.buffer.has_selection() || !cursor.starts_line() || kind == Kind::Paragraph {
            return false;
        }
        if is_plain(&kind) && !is_empty_line(&cursor) {
            return false;
        }
        self.edit(|| {
            set_line_tag(&self.buffer, &cursor, None);
            self.renumber(cursor.line(), cursor.line());
        });
        true
    }

    /// Меняет уровень выделенных пунктов. `false`, если это не список.
    pub fn indent(&self, by: i8) -> bool {
        if !matches!(self.current_kind(), Kind::Item { .. }) {
            return false;
        }
        let lines = self.lines();
        let (first, last) = (*lines.start(), *lines.end());
        self.edit(|| {
            for line in lines {
                let iter = self.buffer.iter_at_line(line).unwrap();
                if let Kind::Item { level, number, checked } = line_kind(&iter) {
                    let level = level.saturating_add_signed(by);
                    // Вложенный список нумеруется сначала.
                    let number = number.map(|n| if by > 0 { 1 } else { n });
                    let kind = Kind::Item { level, number, checked };
                    set_line_tag(&self.buffer, &iter, kind_name(&kind, 0).as_deref());
                }
            }
            self.renumber(first, last);
        });
        true
    }

    pub fn toggle_check(&self, line: i32) -> bool {
        let Some(iter) = self.buffer.iter_at_line(line) else { return false };
        let Kind::Item { level, number, checked: Some(checked) } = line_kind(&iter) else {
            return false;
        };
        self.edit(|| {
            let kind = Kind::Item { level, number, checked: Some(!checked) };
            set_line_tag(&self.buffer, &iter, kind_name(&kind, 0).as_deref());
        });
        true
    }

    /// Выделенное вместе с оформлением.
    pub fn read_selection(&self) -> Option<Vec<Block>> {
        let (start, end) = self.buffer.selection_bounds()?;
        let mut blocks = Vec::new();
        for line in start.line()..=end.line() {
            let first = self.buffer.iter_at_line(line)?.max(start);
            let last = line_end(&first).min(end);
            blocks.push(Block {
                kind: line_kind(&first),
                spans: read_spans(&first, &last),
                source: None,
            });
        }
        Some(blocks)
    }

    /// Вставляет скопированное в редакторе, сохраняя оформление.
    pub fn insert_blocks(&self, blocks: &[Block], images: Images) {
        self.edit(|| {
            self.buffer.delete_selection(false, true);
            self.ensure_last_line();
            let first = self.cursor().line();
            for (i, block) in blocks.iter().enumerate() {
                let cursor = self.cursor();
                let here = line_tag(&cursor);
                let replace = cursor.starts_line() && (i > 0 || is_empty_line(&cursor));
                for span in &block.spans {
                    insert_span(&self.buffer, &mut self.cursor(), span, images);
                }
                self.ensure_last_line();
                let name = if replace && blocks.len() > 1 {
                    new_name(&block.kind)
                } else {
                    here.map(String::from)
                };
                if i + 1 < blocks.len() {
                    self.buffer.insert(&mut self.cursor(), "\n");
                    let mut line = self.cursor();
                    line.backward_char();
                    set_line_tag(&self.buffer, &line, name.as_deref());
                } else {
                    set_line_tag(&self.buffer, &self.cursor(), name.as_deref());
                }
            }
            self.renumber(first, self.cursor().line());
        });
    }
}

/// Стиль вставки между `from` и `to`: как у символа слева, но ссылка продолжается
/// только внутри неё самой.
fn style_at(from: &gtk::TextIter, to: &gtk::TextIter) -> Style {
    if from.starts_line() {
        return Style::default();
    }
    let mut left = *from;
    left.backward_char();
    let mut style = style_of(&left.tags());
    if names(&left.tags()).any(|n| n.starts_with("p:")) {
        return Style::default();
    }
    if style.link != style_of(&to.tags()).link {
        style.link = None;
    }
    style
}

/// Если документы отличаются только адресами картинок, возвращает замены.
pub fn moved_targets(old: &[Block], new: &[Block]) -> Option<HashMap<String, String>> {
    let mut moved = HashMap::new();
    if old.len() != new.len() {
        return None;
    }
    for (old, new) in old.iter().zip(new) {
        if old.kind != new.kind || old.spans.len() != new.spans.len() {
            return None;
        }
        for pair in old.spans.iter().zip(&new.spans) {
            match pair {
                (Span::Image { alt, target }, Span::Image { alt: new_alt, target: new_target })
                    if alt == new_alt =>
                {
                    if target != new_target {
                        moved.insert(target.clone(), new_target.clone());
                    }
                }
                (old, new) if old == new => {}
                _ => return None,
            }
        }
    }
    Some(moved)
}

/// Адреса картинок в документе.
pub fn targets(buffer: &gtk::TextBuffer) -> Vec<String> {
    read(buffer)
        .into_iter()
        .flat_map(|block| block.spans)
        .filter_map(|span| match span {
            Span::Image { target, .. } => Some(target),
            Span::Text { .. } => None,
        })
        .collect()
}
