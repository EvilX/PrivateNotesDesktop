//! Модель markdown для редактора: плоский список блоков.
//!
//! Каждый блок помнит свой исходник, поэтому незатронутые блоки записываются байт
//! в байт. То, что модель не выражает, остаётся блоком `Raw` с исходным markdown.

mod color;
mod excerpt;
mod image_size;
mod inline;
mod parse;
mod render;

pub use color::Color;
pub use excerpt::excerpt;
pub use image_size::{split_alt, with_width};
pub use parse::{parse, replace_target};
pub use render::render;

/// Перенос строки внутри абзаца.
pub const LINE_BREAK: char = '\u{2028}';

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<String>,
    /// Цвет текста.
    pub ink: Option<Color>,
    /// Цвет фона под текстом.
    pub marker: Option<Color>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Span {
    Text { text: String, style: Style },
    Image { alt: String, target: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Paragraph,
    Heading(u8),
    Quote,
    Code {
        lang: String,
    },
    Item {
        level: u8,
        number: Option<u64>,
        checked: Option<bool>,
    },
    /// Таблица. Текст лежит в ячейках, у самого блока его нет.
    Table(Table),
    /// Исходный markdown, который редактор показывает как есть.
    Raw,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    None,
    Left,
    Center,
    Right,
}

/// Первая строка — шапка. Все строки одной длины, по числу столбцов.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Table {
    pub align: Vec<Align>,
    pub rows: Vec<Vec<Vec<Span>>>,
    /// Фон ячеек.
    pub colors: Vec<Vec<Option<Color>>>,
}

impl Table {
    pub fn empty(rows: usize, columns: usize) -> Self {
        Table {
            align: vec![Align::None; columns],
            rows: vec![vec![Vec::new(); columns]; rows],
            colors: vec![vec![None; columns]; rows],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub text: String,
    /// Место в исходном документе: соседние блоки не нужно разделять заново.
    pub index: usize,
}

/// При сравнении исходник не учитывается.
#[derive(Debug, Clone)]
pub struct Block {
    pub kind: Kind,
    pub spans: Vec<Span>,
    pub source: Option<Source>,
}

impl PartialEq for Block {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.spans == other.spans
    }
}

impl Block {
    /// Все отрезки текста, у таблицы — из ячеек.
    pub fn all_spans(&self) -> Vec<&Span> {
        match &self.kind {
            Kind::Table(table) => table.rows.iter().flatten().flatten().collect(),
            _ => self.spans.iter().collect(),
        }
    }

    pub fn all_spans_mut(&mut self) -> Vec<&mut Span> {
        match &mut self.kind {
            Kind::Table(table) => table.rows.iter_mut().flatten().flatten().collect(),
            _ => self.spans.iter_mut().collect(),
        }
    }

    /// Текст блока `Code` или `Raw`.
    pub fn plain(&self) -> String {
        self.spans
            .iter()
            .map(|s| match s {
                Span::Text { text, .. } => text.as_str(),
                Span::Image { .. } => "",
            })
            .collect()
    }
}

/// Приводит блоки к виду, который можно записать в markdown: без пустых абзацев,
/// пробелов по краям выделения и пропусков в уровнях списка.
pub fn normalize(blocks: Vec<Block>) -> Vec<Block> {
    let mut result: Vec<Block> = Vec::with_capacity(blocks.len());
    let mut numbers: Vec<Option<u64>> = Vec::new();
    for mut block in blocks {
        match &mut block.kind {
            // Разобранный исходник уже в нужном виде, а посимвольный обход дорог.
            _ if block.source.is_some() => {}
            Kind::Code { lang } => {
                *lang = lang.replace(['\n', '\r'], "").trim().to_owned();
                let text = block.plain().replace("\r\n", "\n");
                block.spans = plain_spans(text);
            }
            Kind::Raw => {
                if block.plain().trim().is_empty() {
                    continue;
                }
            }
            Kind::Table(table) => {
                let columns = table.rows.iter().map(Vec::len).max().unwrap_or(0);
                if columns == 0 {
                    continue;
                }
                table.align.resize(columns, Align::None);
                table.colors.resize(table.rows.len(), Vec::new());
                for row in &mut table.colors {
                    row.resize(columns, None);
                }
                for row in &mut table.rows {
                    row.resize(columns, Vec::new());
                    for cell in row {
                        *cell = inline::normalize_cell(cell);
                    }
                }
            }
            kind => block.spans = inline::normalize(&block.spans, matches!(kind, Kind::Heading(_))),
        }
        if block.kind == Kind::Paragraph && block.spans.is_empty() {
            continue;
        }
        if let Kind::Item { level, number, .. } = &mut block.kind {
            *level = (*level).min(numbers.len() as u8);
            numbers.truncate(*level as usize + 1);
            if let Some(previous) = numbers.get(*level as usize) {
                if let (Some(previous), Some(number)) = (previous, number.as_mut()) {
                    *number = previous + 1;
                }
                numbers.pop();
            }
            numbers.push(*number);
        } else {
            numbers.clear();
        }
        result.push(block);
    }
    result
}

fn plain_spans(text: String) -> Vec<Span> {
    if text.is_empty() { Vec::new() } else { vec![Span::Text { text, style: Style::default() }] }
}

/// Возвращает исходник блокам, которые не изменились.
pub fn reconcile(original: &[Block], mut edited: Vec<Block>) -> Vec<Block> {
    let prefix = original.iter().zip(&edited).take_while(|(a, b)| a == b).count();
    let suffix = original[prefix..]
        .iter()
        .rev()
        .zip(edited[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    for i in 0..prefix {
        edited[i].source = original[i].source.clone();
    }
    let (old_end, new_end) = (original.len() - suffix, edited.len() - suffix);
    for i in 0..suffix {
        edited[new_end + i].source = original[old_end + i].source.clone();
    }

    // Наибольшая общая подпоследовательность середины.
    let old = &original[prefix..old_end];
    let new = &mut edited[prefix..new_end];
    if old.is_empty() || new.is_empty() || old.len().saturating_mul(new.len()) > 4_000_000 {
        return edited;
    }
    let width = new.len() + 1;
    let mut table = vec![0u32; (old.len() + 1) * width];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            table[i * width + j] = if old[i] == new[j] {
                table[(i + 1) * width + j + 1] + 1
            } else {
                table[(i + 1) * width + j].max(table[i * width + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < old.len() && j < new.len() {
        if old[i] == new[j] {
            new[j].source = old[i].source.clone();
            i += 1;
            j += 1;
        } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    edited
}
