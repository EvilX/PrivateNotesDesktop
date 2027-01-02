use super::color::{is_end, read_cell, read_span};
use super::{Align, Block, Color, Kind, LINE_BREAK, Source, Span, Style, Table, plain_spans};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, LinkType, OffsetIter, Options, Parser, Tag};
use std::ops::Range;

struct Node<'a> {
    event: Event<'a>,
    range: Range<usize>,
    children: Vec<Node<'a>>,
}

/// Блок ещё без исходника: только место, где он начинается.
struct Piece {
    start: usize,
    kind: Kind,
    spans: Vec<Span>,
}

fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
}

fn nodes<'a>(events: &mut OffsetIter<'a>) -> Vec<Node<'a>> {
    let mut stack: Vec<Node> = Vec::new();
    let mut roots = Vec::new();
    for (event, range) in events {
        let node = match event {
            Event::Start(_) => {
                stack.push(Node { event, range, children: Vec::new() });
                continue;
            }
            Event::End(_) => stack.pop().expect("у каждого End есть Start"),
            _ => Node { event, range, children: Vec::new() },
        };
        stack.last_mut().map_or(&mut roots, |parent| &mut parent.children).push(node);
    }
    roots
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn push(out: &mut Vec<Span>, text: &str, style: Style) {
    if let Some(Span::Text { text: last, style: last_style }) = out.last_mut()
        && *last_style == style
    {
        last.push_str(text);
    } else if !text.is_empty() {
        out.push(Span::Text { text: text.to_owned(), style });
    }
}

/// `None`, если в тексте есть то, чего модель не выражает.
fn inline(nodes: &[Node], style: &Style, out: &mut Vec<Span>) -> Option<()> {
    // Стили снаружи от открытых меток цвета.
    let mut outer: Vec<Style> = Vec::new();
    let mut style = style.clone();
    for node in nodes {
        match &node.event {
            Event::InlineHtml(html) if is_end(html) => style = outer.pop()?,
            Event::InlineHtml(html) => {
                let (ink, marker) = read_span(html)?;
                let inner =
                    Style { ink: ink.or(style.ink), marker: marker.or(style.marker), ..style.clone() };
                outer.push(std::mem::replace(&mut style, inner));
            }
            // Эти символы редактор принял бы за перенос или новый абзац.
            Event::Text(text) | Event::Code(text)
                if text.contains([LINE_BREAK, '\u{2029}', '\r', '\n']) =>
            {
                return None;
            }
            Event::Text(text) => push(out, text, style.clone()),
            Event::Code(text) => push(out, text, Style { code: true, ..style.clone() }),
            Event::SoftBreak => push(out, " ", style.clone()),
            Event::HardBreak => push(out, LINE_BREAK.encode_utf8(&mut [0; 4]), style.clone()),
            Event::Start(Tag::Image { link_type: LinkType::Inline, dest_url, title, .. })
                // Цвет картинке не нужен.
                if title.is_empty()
                    && Style { ink: None, marker: None, ..style.clone() } == Style::default() =>
            {
                let mut spans = Vec::new();
                inline(&node.children, &Style::default(), &mut spans)?;
                let alt = match spans.as_slice() {
                    [] => String::new(),
                    [Span::Text { text, style }] if *style == Style::default() => {
                        text.replace(LINE_BREAK, " ")
                    }
                    _ => return None,
                };
                out.push(Span::Image { alt, target: dest_url.to_string() });
            }
            Event::Start(tag) => {
                let mut inner = style.clone();
                match tag {
                    Tag::Strong => inner.bold = true,
                    Tag::Emphasis => inner.italic = true,
                    Tag::Strikethrough => inner.strike = true,
                    Tag::Link { link_type, dest_url, title, .. } if title.is_empty() => {
                        inner.link = Some(match link_type {
                            LinkType::Inline | LinkType::Autolink => dest_url.to_string(),
                            LinkType::Email => format!("mailto:{dest_url}"),
                            _ => return None,
                        });
                    }
                    _ => return None,
                }
                inline(&node.children, &inner, out)?;
            }
            _ => return None,
        }
    }
    outer.is_empty().then_some(())
}

fn spans(nodes: &[Node]) -> Option<Vec<Span>> {
    let mut out = Vec::new();
    inline(nodes, &Style::default(), &mut out)?;
    Some(out)
}

/// Ячейка таблицы и её фон.
fn cell(nodes: &[Node]) -> Option<(Vec<Span>, Option<Color>)> {
    let Some((Node { event: Event::InlineHtml(html), .. }, rest)) = nodes.split_first() else {
        return Some((spans(nodes)?, None));
    };
    let Some(color) = read_cell(html) else {
        return Some((spans(nodes)?, None));
    };
    let mut spans = spans(rest)?;
    if let (Some(Node { event: Event::Text(_), .. }), Some(Span::Text { text, .. })) =
        (rest.first(), spans.first_mut())
    {
        *text = text.trim_start().to_owned();
        if text.is_empty() {
            spans.remove(0);
        }
    }
    Some((spans, Some(color)))
}

fn list(text: &str, node: &Node, level: u8, out: &mut Vec<Piece>) -> Option<()> {
    let Event::Start(Tag::List(first)) = node.event else {
        return None;
    };
    for (index, item) in node.children.iter().enumerate() {
        let mut children = item.children.as_slice();
        // Вложенные списки могут идти только в конце пункта.
        let lists = children
            .iter()
            .rev()
            .take_while(|n| matches!(n.event, Event::Start(Tag::List(_))))
            .count();
        let nested = &children[children.len() - lists..];
        children = &children[..children.len() - lists];
        if let [Node { event: Event::Start(Tag::Paragraph), children: inner, .. }] = children {
            children = inner;
        }
        let mut checked = None;
        if let [Node { event: Event::TaskListMarker(value), .. }, rest @ ..] = children {
            checked = Some(*value);
            children = rest;
        }
        let start = line_start(text, item.range.start);
        if out.last().is_some_and(|previous| previous.start >= start) {
            return None; // два пункта на одной строке: «- - a»
        }
        out.push(Piece {
            start,
            kind: Kind::Item { level, number: first.map(|n| n + index as u64), checked },
            spans: spans(children)?,
        });
        for node in nested {
            list(text, node, level + 1, out)?;
        }
    }
    Some(())
}

fn pieces(text: &str, node: &Node) -> Option<Vec<Piece>> {
    let start = line_start(text, node.range.start);
    let one = |kind, spans| Some(vec![Piece { start, kind, spans }]);
    match &node.event {
        Event::Start(Tag::Paragraph) => one(Kind::Paragraph, spans(&node.children)?),
        Event::Start(Tag::Heading { level, .. }) => {
            one(Kind::Heading(*level as u8), spans(&node.children)?)
        }
        Event::Start(Tag::CodeBlock(kind)) => {
            let lang = match kind {
                CodeBlockKind::Fenced(lang) => lang.to_string(),
                CodeBlockKind::Indented => String::new(),
            };
            let mut code = String::new();
            for child in &node.children {
                let Event::Text(part) = &child.event else {
                    return None;
                };
                code.push_str(part);
            }
            let code = code.replace("\r\n", "\n");
            let code = code.strip_suffix('\n').unwrap_or(&code);
            if code.contains([LINE_BREAK, '\u{2029}', '\r']) {
                return None;
            }
            one(Kind::Code { lang }, plain_spans(code.to_owned()))
        }
        Event::Start(Tag::BlockQuote(None)) => {
            let mut out: Vec<Piece> = Vec::new();
            for child in &node.children {
                let Event::Start(Tag::Paragraph) = child.event else {
                    return None;
                };
                let start =
                    if out.is_empty() { start } else { line_start(text, child.range.start) };
                out.push(Piece { start, kind: Kind::Quote, spans: spans(&child.children)? });
            }
            if out.is_empty() {
                out.push(Piece { start, kind: Kind::Quote, spans: Vec::new() });
            }
            Some(out)
        }
        Event::Start(Tag::Table(align)) => {
            let align: Vec<Align> = align
                .iter()
                .map(|align| match align {
                    Alignment::None => Align::None,
                    Alignment::Left => Align::Left,
                    Alignment::Center => Align::Center,
                    Alignment::Right => Align::Right,
                })
                .collect();
            let (mut rows, mut colors) = (Vec::new(), Vec::new());
            for row in &node.children {
                if cells(&text[row.range.clone()]) > align.len() {
                    return None;
                }
                let cells: Option<Vec<_>> =
                    row.children.iter().map(|node| cell(&node.children)).collect();
                let (mut cells, mut backgrounds): (Vec<_>, Vec<_>) = cells?.into_iter().unzip();
                cells.resize(align.len(), Vec::new());
                backgrounds.resize(align.len(), None);
                rows.push(cells);
                colors.push(backgrounds);
            }
            one(Kind::Table(Table { align, rows, colors }), Vec::new())
        }
        Event::Start(Tag::List(_)) => {
            let mut out = Vec::new();
            list(text, node, 0, &mut out)?;
            Some(out)
        }
        _ => None,
    }
}

/// Сколько ячеек записано в строке таблицы: лишние парсер отбрасывает.
fn cells(row: &str) -> usize {
    let row = row.trim();
    let row = row.strip_prefix('|').unwrap_or(row);
    let mut count = 1;
    let mut escaped = false;
    for (i, c) in row.char_indices() {
        if c == '|' && !escaped && i + 1 < row.len() {
            count += 1;
        }
        escaped = c == '\\' && !escaped;
    }
    count
}

/// Перенос строки в ячейке записывают как `<br>`.
fn read_breaks(node: &mut Node) {
    if let Event::InlineHtml(html) = &node.event {
        let tag = html.to_ascii_lowercase().replace(' ', "");
        if tag == "<br>" || tag == "<br/>" {
            node.event = Event::HardBreak;
        }
    }
    node.children.iter_mut().for_each(read_breaks);
}

fn raw(text: &str, start: usize, end: usize) -> Piece {
    let text = text[start..end].replace("\r\n", "\n");
    Piece { start, kind: Kind::Raw, spans: plain_spans(text.trim_end().to_owned()) }
}

/// Непустой текст между блоками, например определения ссылок.
fn gap(text: &str, from: usize, to: usize, out: &mut Vec<Piece>) {
    if let Some(at) = text[from..to].find(|c: char| !c.is_whitespace()) {
        out.push(raw(text, line_start(text, from + at).max(from), to));
    }
}

/// Склейка исходников всех блоков равна `text`.
pub fn parse(text: &str) -> Vec<Block> {
    let mut events = Parser::new_ext(text, options()).into_offset_iter();
    // Определения ссылок парсер не выдаёт событиями, но терять их нельзя.
    let definitions: Vec<Range<usize>> =
        events.reference_definitions().iter().map(|(_, def)| def.span.clone()).collect();
    let mut roots = nodes(&mut events);
    for node in &mut roots {
        if let Event::Start(Tag::Table(_)) = node.event {
            read_breaks(node);
        }
    }

    let mut out: Vec<Piece> = Vec::new();
    let mut end = 0;
    for node in &roots {
        let start = line_start(text, node.range.start).max(end);
        gap(text, end, start, &mut out);
        let hides_definition =
            definitions.iter().any(|d| node.range.start <= d.start && d.start < node.range.end);
        end = node.range.end.max(start);
        match pieces(text, node) {
            Some(list) if !hides_definition && list.iter().all(|p| p.start >= start) => {
                out.extend(list)
            }
            _ => out.push(raw(text, start, end)),
        }
    }
    gap(text, end, text.len(), &mut out);
    if out.is_empty() && !text.is_empty() {
        out.push(Piece { start: 0, kind: Kind::Paragraph, spans: Vec::new() });
    }

    let starts: Vec<usize> = out.iter().map(|p| p.start).chain([text.len()]).collect();
    out.into_iter()
        .enumerate()
        .map(|(index, piece)| {
            let from = if index == 0 { 0 } else { starts[index] };
            let source = Source { text: text[from..starts[index + 1]].to_owned(), index };
            Block { kind: piece.kind, spans: piece.spans, source: Some(source) }
        })
        .collect()
}

/// Меняет адрес картинок и ссылок, не трогая остальной текст.
pub fn replace_target(text: &str, from: &str, to: &str) -> String {
    let mut result = text.to_owned();
    let mut places: Vec<usize> = Parser::new_ext(text, options())
        .into_offset_iter()
        .filter_map(|(event, range)| match event {
            Event::Start(Tag::Image { dest_url, .. } | Tag::Link { dest_url, .. })
                if *dest_url == *from =>
            {
                text[range.clone()].rfind(from).map(|at| range.start + at)
            }
            _ => None,
        })
        .collect();
    // Картинка бывает внутри ссылки, и тогда места идут не по порядку.
    places.sort_unstable();
    places.dedup();
    for at in places.into_iter().rev() {
        result.replace_range(at..at + from.len(), to);
    }
    result
}
