//! Текст со стилями внутри блока: нормальная форма и запись в markdown.

use super::color::write_span;
use super::{Color, LINE_BREAK, Span, Style, split_alt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Bold,
    Italic,
    Strike,
}

const MARKS: [Mark; 3] = [Mark::Bold, Mark::Italic, Mark::Strike];

fn has(style: &Style, mark: Mark) -> bool {
    match mark {
        Mark::Bold => style.bold,
        Mark::Italic => style.italic,
        Mark::Strike => style.strike,
    }
}

fn unset(style: &mut Style, mark: Mark) {
    match mark {
        Mark::Bold => style.bold = false,
        Mark::Italic => style.italic = false,
        Mark::Strike => style.strike = false,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Unit {
    Char(char, Style),
    Image { alt: String, target: String },
}

impl Unit {
    fn space(&self) -> bool {
        matches!(self, Unit::Char(c, style) if c.is_whitespace() && !style.code)
    }

    fn is_break(&self) -> bool {
        matches!(self, Unit::Char(LINE_BREAK, _))
    }

    fn style(&self) -> Option<&Style> {
        match self {
            Unit::Char(_, style) => Some(style),
            Unit::Image { .. } => None,
        }
    }
}

fn colors(style: &Style) -> (Option<Color>, Option<Color>) {
    (style.ink, style.marker)
}

/// Выделения, открытые на символе, от внешнего к внутреннему. Число отличает
/// выделение от такого же, но открытого заново.
type Stack = Vec<(Mark, usize)>;

/// Раскладывает пересекающиеся стили во вложенные: первым открывается тот, что
/// длится дольше.
fn stacks(units: &[Unit]) -> Vec<Stack> {
    let same_segment = |a: usize, b: usize| match (units[a].style(), units[b].style()) {
        (Some(a), Some(b)) => a.link == b.link && colors(a) == colors(b),
        _ => false,
    };
    // Где заканчивается стиль, начатый на символе.
    let mut ends = vec![[0usize; 3]; units.len()];
    for i in (0..units.len()).rev() {
        for mark in MARKS {
            if units[i].style().is_some_and(|s| has(s, mark)) {
                let next = i + 1;
                ends[i][mark as usize] = if next < units.len()
                    && same_segment(i, next)
                    && units[next].style().is_some_and(|s| has(s, mark))
                {
                    ends[next][mark as usize]
                } else {
                    next
                };
            }
        }
    }
    let mut result: Vec<Stack> = Vec::with_capacity(units.len());
    for i in 0..units.len() {
        let Some(style) = units[i].style() else {
            result.push(Vec::new());
            continue;
        };
        let mut stack: Stack = match result.last() {
            Some(previous) if same_segment(i - 1, i) => {
                previous.iter().take_while(|(mark, _)| has(style, *mark)).copied().collect()
            }
            _ => Vec::new(),
        };
        let mut opened: Vec<Mark> = MARKS
            .into_iter()
            .filter(|m| has(style, *m) && !stack.iter().any(|(open, _)| open == m))
            .collect();
        opened.sort_by_key(|m| std::cmp::Reverse(ends[i][*m as usize]));
        stack.extend(opened.into_iter().map(|mark| (mark, i)));
        result.push(stack);
    }
    result
}

fn units(spans: &[Span], single_line: bool) -> Vec<Unit> {
    let mut units = Vec::new();
    for span in spans {
        match span {
            Span::Text { text, style } => units.extend(text.chars().map(|c| {
                let c = match c {
                    '\n' | '\r' | '\u{2029}' | '\0' => ' ',
                    LINE_BREAK if single_line || style.code => ' ',
                    c => c,
                };
                Unit::Char(c, style.clone())
            })),
            Span::Image { alt, target } => units.push(Unit::Image {
                alt: alt.replace(|c: char| c.is_whitespace() || c == '\0', " ").trim().to_owned(),
                target: target.replace(|c: char| c.is_control(), "").trim().to_owned(),
            }),
        }
    }
    for unit in &mut units {
        if let Unit::Char(_, Style { link: Some(link), .. }) = unit {
            *link = link.replace(|c: char| c.is_control(), "").trim().to_owned();
        }
    }
    // Markdown не хранит пробелы по краям строк.
    let mut kept: Vec<Unit> = Vec::with_capacity(units.len());
    for unit in units {
        if unit.is_break() {
            while kept.last().is_some_and(|u| u.space() && !u.is_break()) {
                kept.pop();
            }
        }
        if unit.space() && kept.last().is_none_or(|u| u.is_break() && !unit.is_break()) {
            continue;
        }
        kept.push(unit);
    }
    while kept.last().is_some_and(Unit::space) {
        kept.pop();
    }
    kept
}

/// Выносит пробелы и переносы по краям ссылки за её пределы.
fn trim_links(units: &mut [Unit]) {
    let order: Vec<usize> = (0..units.len()).chain((0..units.len()).rev()).collect();
    for (step, i) in order.into_iter().enumerate() {
        let outer = if step < units.len() { i.checked_sub(1) } else { Some(i + 1) };
        let outer = outer.and_then(|j| units.get(j)).and_then(Unit::style);
        // Смена цвета делит ссылку на две, а переносом она заканчиваться не может.
        let same = outer.zip(units[i].style()).is_some_and(|(outer, style)| {
            outer.link == style.link && (!units[i].is_break() || colors(outer) == colors(style))
        });
        if units[i].space()
            && !same
            && let Unit::Char(_, style) = &mut units[i]
        {
            style.link = None;
        }
    }
}

/// Убирает выделение с пробелов по его краям: `** a**` не читается как жирный.
fn trim_marks(units: &mut [Unit]) {
    loop {
        let stacks = stacks(units);
        let mut removed = false;
        for i in 0..units.len() {
            if !units[i].space() {
                continue;
            }
            let at_edge = |entry: &(Mark, usize)| {
                let open_at = |j: Option<usize>| {
                    j.and_then(|j| stacks.get(j)).is_some_and(|s| s.contains(entry))
                };
                !open_at(i.checked_sub(1)) || !open_at(Some(i + 1))
            };
            let edges: Vec<Mark> =
                stacks[i].iter().filter(|e| at_edge(e)).map(|(mark, _)| *mark).collect();
            if let Unit::Char(_, style) = &mut units[i] {
                for mark in edges {
                    unset(style, mark);
                    removed = true;
                }
            }
        }
        if !removed {
            return;
        }
    }
}

fn normal_units(spans: &[Span], single_line: bool) -> Vec<Unit> {
    let mut units = units(spans, single_line);
    trim_links(&mut units);
    trim_marks(&mut units);
    units
}

pub fn normalize(spans: &[Span], single_line: bool) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for unit in normal_units(spans, single_line) {
        match unit {
            Unit::Image { alt, target } => out.push(Span::Image { alt, target }),
            Unit::Char(c, style) => match out.last_mut() {
                Some(Span::Text { text, style: last }) if *last == style => text.push(c),
                _ => out.push(Span::Text { text: c.to_string(), style }),
            },
        }
    }
    out
}

/// Содержимое ячейки таблицы. Нечётное число `\` перед `|` в коде внутри таблицы
/// не записать: текст важнее, поэтому такой отрезок перестаёт быть кодом.
pub fn normalize_cell(spans: &[Span]) -> Vec<Span> {
    let mut spans = normalize(spans, false);
    let mut changed = false;
    for span in &mut spans {
        if let Span::Text { text, style } = span
            && style.code
            && text.match_indices('|').any(|(at, _)| {
                text[..at].bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1
            })
        {
            style.code = false;
            changed = true;
        }
    }
    if changed { normalize(&spans, false) } else { spans }
}

/// Способ записи. Первый самый читаемый, следующие нужны редким сочетаниям.
#[derive(Debug, Clone, Copy)]
pub struct Strategy {
    /// Экранировать всю пунктуацию.
    escape_all: bool,
    /// Чередовать `*` и `_`, а буквы рядом с выделением писать кодами.
    isolate: bool,
}

pub const STRATEGIES: [Strategy; 4] = [
    Strategy { escape_all: false, isolate: false },
    Strategy { escape_all: false, isolate: true },
    Strategy { escape_all: true, isolate: false },
    Strategy { escape_all: true, isolate: true },
];

#[derive(Debug)]
enum Token {
    Mark(String),
    LinkStart,
    LinkEnd(String),
    Char(char, bool),
    Verbatim(String),
}

fn url(target: &str) -> String {
    let simple = |c: char| c.is_alphanumeric() || "-._:/?#@!$'+,;=%".contains(c);
    if !target.is_empty() && target.chars().all(simple) {
        return target.to_owned();
    }
    let mut out = String::from("<");
    for c in target.chars() {
        match c {
            '<' | '>' | '\\' => out.extend(['\\', c]),
            '&' => out.push_str("&amp;"),
            c => out.push(c),
        }
    }
    out.push('>');
    out
}

fn code_span(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let pad = text.starts_with('`')
        || text.ends_with('`')
        || (text.starts_with(' ') && text.ends_with(' ') && !text.trim().is_empty());
    let pad = if pad { " " } else { "" };
    format!("{fence}{pad}{text}{pad}{fence}")
}

fn tokens(units: &[Unit], strategy: Strategy) -> Vec<Token> {
    let stacks = stacks(units);
    let mut out = Vec::new();
    let mut open: Vec<(Mark, usize, String)> = Vec::new();
    let mut link: Option<&String> = None;
    // Цвет снаружи от ссылок и выделений.
    let mut color = (None, None);
    let mut i = 0;
    while i < units.len() {
        let next_link = units[i].style().and_then(|s| s.link.as_ref());
        let next_color = units[i].style().map_or((None, None), colors);
        let recolor = color != next_color;
        let keep = if link == next_link && !recolor {
            open.iter().zip(&stacks[i]).take_while(|(a, b)| (a.0, a.1) == **b).count()
        } else {
            0
        };
        while open.len() > keep {
            out.push(Token::Mark(open.pop().unwrap().2));
        }
        if link != next_link || recolor {
            if let Some(url) = link {
                out.push(Token::LinkEnd(url.clone()));
            }
            if recolor {
                if color != (None, None) {
                    out.push(Token::Verbatim("</span>".into()));
                }
                if next_color != (None, None) {
                    out.push(Token::Verbatim(write_span(next_color.0, next_color.1)));
                }
                color = next_color;
            }
            if next_link.is_some() {
                out.push(Token::LinkStart);
            }
            link = next_link;
        }
        for &(mark, at) in &stacks[i][keep..] {
            let marker = if mark == Mark::Strike {
                "~~".to_owned()
            } else {
                // Рядом стоящие маркеры из одного символа слились бы.
                let parent = open.iter().rev().find(|o| o.0 != Mark::Strike).map(|o| &o.2);
                let neighbour = match out.last() {
                    Some(Token::Mark(m)) if !m.starts_with('~') => Some(m),
                    _ => None,
                };
                let taken = parent.or(neighbour).is_some_and(|m| m.starts_with('*'));
                let symbol = if strategy.isolate && taken { "_" } else { "*" };
                symbol.repeat(if mark == Mark::Bold { 2 } else { 1 })
            };
            out.push(Token::Mark(marker.clone()));
            open.push((mark, at, marker));
        }
        match &units[i] {
            Unit::Image { alt, target } => {
                // Черта перед размером остаётся как есть: так её пишут и читают люди.
                let (name, width) = split_alt(alt);
                let size = if width.is_some() { &alt[name.len()..] } else { "" };
                let name: String = name
                    .chars()
                    .flat_map(|c| c.is_ascii_punctuation().then_some('\\').into_iter().chain([c]))
                    .collect();
                out.push(Token::Verbatim(format!("![{name}{size}]({})", url(target))));
                i += 1;
            }
            Unit::Char(_, style) if style.code => {
                let mut text = String::new();
                while let Some(Unit::Char(c, next)) = units.get(i)
                    && next == style
                {
                    text.push(*c);
                    i += 1;
                }
                out.push(Token::Verbatim(code_span(&text)));
            }
            Unit::Char(c, _) => {
                out.push(Token::Char(*c, false));
                i += 1;
            }
        }
    }
    while let Some((_, _, marker)) = open.pop() {
        out.push(Token::Mark(marker));
    }
    if let Some(url) = link {
        out.push(Token::LinkEnd(url.clone()));
    }
    if color != (None, None) {
        out.push(Token::Verbatim("</span>".into()));
    }
    if strategy.isolate {
        for i in 0..out.len() {
            if !matches!(out[i], Token::Mark(_)) {
                continue;
            }
            for j in [i.wrapping_sub(1), i + 1] {
                // Код символа начинается и заканчивается пунктуацией, поэтому маркер
                // рядом с ним действует и внутри слова.
                if let Some(Token::Char(c, encode)) = out.get_mut(j) {
                    *encode = !c.is_whitespace() && !c.is_ascii_punctuation();
                }
            }
        }
    }
    out
}

fn needs_escape(tokens: &[Token], i: usize, c: char, line_start: bool, in_link: bool) -> bool {
    let char_at = |j: Option<usize>| match j.and_then(|j| tokens.get(j)) {
        Some(Token::Char(c, _)) => Some(*c),
        _ => None,
    };
    let (previous, next) = (char_at(i.checked_sub(1)), char_at(Some(i + 1)));
    let line_end = matches!(tokens.get(i + 1), None | Some(Token::Char(LINE_BREAK, _)));
    let space_after = line_end || next.is_some_and(char::is_whitespace);
    let space_before = line_start || previous.is_some_and(char::is_whitespace);
    match c {
        '`' | '[' => true,
        ']' => in_link,
        '\\' => line_end || next.is_none_or(|n| n.is_ascii_punctuation()),
        '*' => line_start || !(space_before && space_after),
        '~' => !(space_before && space_after) || line_start,
        '_' => {
            let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
            !(word(previous) && word(next))
        }
        '<' => next.is_none_or(|n| n.is_ascii_alphabetic() || "/!?".contains(n)),
        '&' => next.is_none_or(|n| n.is_ascii_alphanumeric() || n == '#'),
        '!' => matches!(tokens.get(i + 1), Some(Token::LinkStart)),
        '>' | '=' | '|' => line_start,
        '-' | '+' => line_start && (space_after || next == Some(c)),
        '#' => (line_start && (space_after || next == Some('#'))) || line_end,
        _ => false,
    }
}

/// Строки текста блока, уже в markdown, без отступов и маркеров блока.
pub fn lines(spans: &[Span], single_line: bool, strategy: Strategy) -> Vec<String> {
    let tokens = tokens(&normal_units(spans, single_line), strategy);
    let mut lines = vec![String::new()];
    let mut in_link = false;
    // Цифры в начале строки: «1.» стало бы пунктом списка.
    let mut leading_digits = true;
    for (i, token) in tokens.iter().enumerate() {
        let line = lines.last_mut().unwrap();
        let line_start = line.is_empty();
        match token {
            Token::Mark(marker) => line.push_str(marker),
            Token::LinkStart => {
                line.push('[');
                in_link = true;
            }
            Token::LinkEnd(target) => {
                line.push_str(&format!("]({})", url(target)));
                in_link = false;
            }
            Token::Verbatim(text) => line.push_str(text),
            Token::Char(LINE_BREAK, _) => {
                line.push('\\');
                lines.push(String::new());
                leading_digits = true;
                continue;
            }
            Token::Char(c, true) => line.push_str(&format!("&#{};", *c as u32)),
            Token::Char(c, false) => {
                let number = leading_digits && !line_start && (*c == '.' || *c == ')');
                if (strategy.escape_all && c.is_ascii_punctuation())
                    || number
                    || needs_escape(&tokens, i, *c, line_start, in_link)
                {
                    line.push('\\');
                }
                line.push(*c);
                leading_digits &= c.is_ascii_digit();
                continue;
            }
        }
        leading_digits = false;
    }
    lines
}
