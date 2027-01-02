use super::color;
use super::inline::{STRATEGIES, Strategy, lines};
use super::{Align, Block, Color, Kind, Span, Table, inline, normalize, parse};

/// Какие исходники использовать.
#[derive(Clone, Copy, PartialEq)]
enum Keep {
    All,
    /// Соседние пункты могли измениться так, что прежние отступы не подходят.
    ExceptItems,
    OnlyRaw,
}

fn marker(kind: &Kind) -> String {
    match kind {
        Kind::Heading(level) => format!("{} ", "#".repeat(*level as usize)),
        Kind::Item { number, checked, .. } => {
            let mark = match checked {
                Some(true) => "[x] ",
                Some(false) => "[ ] ",
                None => "",
            };
            match number {
                Some(n) => format!("{n}. {mark}"),
                None => format!("- {mark}"),
            }
        }
        Kind::Quote => "> ".to_owned(),
        _ => String::new(),
    }
}

fn write_rich(block: &Block, strategy: Strategy, indent: usize) -> String {
    let lines = lines(&block.spans, matches!(block.kind, Kind::Heading(_)), strategy);
    let marker = marker(&block.kind);
    let rest = match block.kind {
        Kind::Quote => marker.clone(),
        Kind::Item { .. } => " ".repeat(content_offset(&marker) + indent),
        _ => String::new(),
    };
    let mut out = " ".repeat(indent);
    for (i, line) in lines.iter().enumerate() {
        out.push_str(if i == 0 { &marker } else { &rest });
        out.push_str(line);
        out.push('\n');
    }
    if lines == [""] {
        // Пустой пункт или заголовок, без пробела в конце строки.
        out = format!("{}\n", out.trim_end());
    }
    out
}

/// Как записать черту: сама по себе она закрыла бы ячейку.
#[derive(Clone, Copy, PartialEq)]
enum Pipe {
    /// `\|`, в том числе вместо уже экранированной.
    Escaped,
    /// Обратная черта перед ней — часть текста, так бывает в коде.
    AfterSlash,
    Entity,
}

fn escape_pipes(text: &str, pipe: Pipe) -> String {
    let written = if pipe == Pipe::Entity { "&#124;" } else { "\\|" };
    if pipe == Pipe::AfterSlash {
        return text.replace('|', written);
    }
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '|' => out.push_str(written),
            '\\' => match chars.next() {
                Some('|') => out.push_str(written),
                next => {
                    out.push(c);
                    out.extend(next);
                }
            },
            c => out.push(c),
        }
    }
    out
}

fn write_cell(spans: &[Span], color: Option<Color>) -> String {
    let expected = inline::normalize_cell(spans);
    let spans = expected.as_slice();
    let write = |strategy, pipe| {
        let lines = lines(spans, false, strategy);
        let last = lines.len() - 1;
        let line = |(i, line): (usize, &String)| {
            // Обратная черта в конце означает перенос, в ячейке его пишут иначе.
            let line = if i < last { &line[..line.len() - 1] } else { line };
            escape_pipes(line, pipe)
        };
        let text = lines.iter().enumerate().map(line).collect::<Vec<_>>().join("<br>");
        color.map(color::write_cell).unwrap_or_default() + &text
    };
    let same = |text: &String| match parse(&format!("| {text} |\n| - |\n")).as_slice() {
        [Block { kind: Kind::Table(table), .. }] => {
            table.rows == [[expected.as_slice()]] && table.colors == [[color]]
        }
        _ => false,
    };
    [Pipe::Escaped, Pipe::AfterSlash, Pipe::Entity]
        .into_iter()
        .flat_map(|pipe| STRATEGIES.into_iter().map(move |strategy| (strategy, pipe)))
        .map(|(strategy, pipe)| write(strategy, pipe))
        .find(same)
        .unwrap_or_else(|| write(STRATEGIES[3], Pipe::Entity))
}

fn write_table(table: &Table) -> String {
    let rows: Vec<Vec<String>> = table
        .rows
        .iter()
        .zip(&table.colors)
        .map(|(row, colors)| {
            row.iter().zip(colors).map(|(c, color)| write_cell(c, *color)).collect()
        })
        .collect();
    let length = |text: &str| text.chars().count();
    let widths: Vec<usize> = (0..table.align.len())
        .map(|i| {
            let least = match table.align[i] {
                Align::None => 1,
                Align::Left | Align::Right => 2,
                Align::Center => 3,
            };
            rows.iter().map(|row| length(&row[i])).max().unwrap_or(0).max(least)
        })
        .collect();
    let mut out = String::new();
    for (index, row) in rows.iter().enumerate() {
        for ((text, width), align) in row.iter().zip(&widths).zip(&table.align) {
            let free = width - length(text);
            let left = match align {
                Align::None | Align::Left => 0,
                Align::Center => free.div_ceil(2),
                Align::Right => free,
            };
            out += &format!("| {}{text}{} ", " ".repeat(left), " ".repeat(free - left));
        }
        out += "|\n";
        if index == 0 {
            for (width, align) in widths.iter().zip(&table.align) {
                let line = |colons| "-".repeat(width - colons);
                out += &match align {
                    Align::None => format!("| {} ", line(0)),
                    Align::Left => format!("| :{} ", line(1)),
                    Align::Center => format!("| :{}: ", line(2)),
                    Align::Right => format!("| {}: ", line(1)),
                };
            }
            out += "|\n";
        }
    }
    out
}

fn write(block: &Block, indent: usize) -> String {
    match &block.kind {
        Kind::Table(table) => write_table(table),
        Kind::Raw => format!("{}\n", block.plain()),
        Kind::Code { lang } => {
            let text = block.plain();
            let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
            let fence = "`".repeat(longest.max(2) + 1);
            let lang = lang.replace('\\', "\\\\").replace('&', "&amp;").replace('`', "&#96;");
            let end = if text.is_empty() { "" } else { "\n" };
            format!("{fence}{lang}\n{text}{end}{fence}\n")
        }
        _ => {
            let expected = match &block.kind {
                Kind::Item { number, checked, .. } => {
                    Kind::Item { level: 0, number: *number, checked: *checked }
                }
                kind => kind.clone(),
            };
            STRATEGIES
                .into_iter()
                .find(|strategy| {
                    let parsed = parse(&write_rich(block, *strategy, 0));
                    matches!(parsed.as_slice(), [b] if b.kind == expected && b.spans == block.spans)
                })
                .map(|strategy| write_rich(block, strategy, indent))
                .unwrap_or_else(|| write_rich(block, STRATEGIES[3], indent))
        }
    }
}

/// Ширина маркера списка вместе с пробелами: с этой колонки идёт содержимое.
fn content_offset(line: &str) -> usize {
    let marker = line.find(char::is_whitespace).unwrap_or(line.len());
    let spaces = line[marker..].chars().take_while(|c| *c == ' ').count();
    marker + if (1..=4).contains(&spaces) { spaces } else { 1 }
}

fn assemble(blocks: &[Block], keep: Keep) -> String {
    let mut out = String::new();
    let mut offsets: Vec<usize> = Vec::new(); // колонка содержимого на каждом уровне
    let mut previous: Option<(&Block, Option<usize>)> = None;
    for block in blocks {
        let source = block.source.as_ref().filter(|_| match keep {
            Keep::All => true,
            Keep::ExceptItems => !matches!(block.kind, Kind::Item { .. }),
            Keep::OnlyRaw => block.kind == Kind::Raw,
        });
        let index = source.map(|s| s.index);
        if let Some((before, before_index)) = previous {
            let adjacent = before_index.is_some() && index == before_index.map(|i| i + 1);
            if !adjacent {
                let items = match (&before.kind, &block.kind) {
                    (Kind::Item { level: outer, .. }, Kind::Item { level, number, .. }) => {
                        // Такой пункт не может прервать абзац без пустой строки.
                        let weak = block.spans.is_empty() || number.is_some_and(|n| n != 1);
                        level <= outer || before.spans.is_empty() || !weak
                    }
                    _ => false,
                };
                let line = out.rsplit_once('\n').map_or(out.as_str(), |(_, rest)| rest);
                if !line.trim().is_empty() {
                    out.push('\n');
                }
                let blank = out.lines().next_back().is_none_or(|l| l.trim().is_empty());
                if !items && !blank {
                    out.push('\n');
                }
            }
        }
        let mut indent = 0;
        if let Kind::Item { level, .. } = block.kind {
            offsets.truncate(level as usize);
            indent = offsets.last().copied().unwrap_or(0);
        } else {
            offsets.clear();
        }
        let text = match source {
            Some(source) => source.text.clone(),
            None => write(block, indent),
        };
        if matches!(block.kind, Kind::Item { .. }) {
            let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
            let trimmed = line.trim_start();
            offsets.push(line.len() - trimmed.len() + content_offset(trimmed));
        }
        out.push_str(&text);
        previous = Some((block, index));
    }
    out
}

/// Номера пунктов могут сдвинуться из-за соседей, это не потеря.
fn without_numbers(mut blocks: Vec<Block>) -> Vec<Block> {
    for block in &mut blocks {
        if let Kind::Item { number: Some(n), .. } = &mut block.kind {
            *n = 0;
        }
    }
    blocks
}

/// Блоки с исходником записываются как были, остальные заново.
pub fn render(blocks: &[Block]) -> String {
    let result = assemble(blocks, Keep::All);
    if blocks.iter().all(|b| b.source.is_some())
        && blocks.windows(2).all(|pair| {
            let index = |b: &Block| b.source.as_ref().map_or(0, |s| s.index);
            index(&pair[0]) + 1 == index(&pair[1])
        })
    {
        return result;
    }
    let blocks = normalize(blocks.to_vec());
    let expected = without_numbers(blocks.clone());
    let same = |text: &str| {
        let parsed = without_numbers(parse(text));
        if parsed == expected {
            return true;
        }
        let bare = |blocks: &[Block]| {
            let blocks = blocks.iter().map(|b| Block { source: None, ..b.clone() }).collect();
            without_numbers(normalize(blocks))
        };
        bare(&parsed) == bare(&expected)
    };
    [Keep::All, Keep::ExceptItems, Keep::OnlyRaw]
        .into_iter()
        .map(|keep| assemble(&blocks, keep))
        .find(|text| same(text))
        .unwrap_or_else(|| assemble(&blocks, Keep::All))
}
