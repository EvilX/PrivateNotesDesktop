use super::{Kind, LINE_BREAK, Span, parse, split_alt};

/// Первые непустые строки заметки, без разметки.
pub fn excerpt(text: &str, count: usize) -> String {
    let mut lines = Vec::new();
    for block in parse(text) {
        let mark = match block.kind {
            Kind::Item { checked: Some(true), .. } => "☑ ".to_owned(),
            Kind::Item { checked: Some(false), .. } => "☐ ".to_owned(),
            Kind::Item { number: Some(n), .. } => format!("{n}. "),
            Kind::Item { .. } => "• ".to_owned(),
            _ => String::new(),
        };
        let text = match &block.kind {
            Kind::Table(table) => {
                let row = |row: &Vec<Vec<Span>>| {
                    row.iter().map(|cell| plain(cell, " ")).collect::<Vec<_>>().join(" · ")
                };
                table.rows.iter().map(row).collect::<Vec<_>>().join("\n")
            }
            _ => plain(&block.spans, "\n"),
        };
        let text = mark + &text;
        lines.extend(text.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned));
        if lines.len() >= count {
            break;
        }
    }
    lines.truncate(count);
    lines.join("\n")
}

fn plain(spans: &[Span], line_break: &str) -> String {
    let text = |span: &Span| match span {
        Span::Text { text, .. } => text.replace(LINE_BREAK, line_break),
        Span::Image { alt, .. } => split_alt(alt).0.to_owned(),
    };
    spans.iter().map(text).collect()
}
