use private_notes_core::history::History;
use private_notes_core::markdown::*;
use proptest::prelude::*;

fn text(text: &str) -> Span {
    Span::Text { text: text.into(), style: Style::default() }
}

fn styled(text: &str, change: impl Fn(&mut Style)) -> Span {
    let mut style = Style::default();
    change(&mut style);
    Span::Text { text: text.into(), style }
}

fn block(kind: Kind, spans: Vec<Span>) -> Block {
    Block { kind, spans, source: None }
}

fn paragraph(t: &str) -> Block {
    block(Kind::Paragraph, vec![text(t)])
}

fn item(level: u8, number: Option<u64>, checked: Option<bool>, t: &str) -> Block {
    block(Kind::Item { level, number, checked }, vec![text(t)])
}

fn table(align: &[Align], rows: &[&[&str]]) -> Block {
    let cell = |t: &&str| if t.is_empty() { vec![] } else { vec![text(t)] };
    let rows = rows.iter().map(|row| row.iter().map(cell).collect()).collect();
    let table = Table { rows, align: align.to_vec(), ..Table::default() };
    normalize(vec![block(Kind::Table(table), vec![])]).remove(0)
}

#[test]
fn table_is_read_and_written() {
    let source = "| a | b | c |\n|:--|:-:|--:|\n| 1<br>2 | x\\|y |\n";
    let blocks = parse(source);
    let align = [Align::Left, Align::Center, Align::Right];
    assert_eq!(blocks, [table(&align, &[&["a", "b", "c"], &["1\u{2028}2", "x|y", ""]])]);
    let bare = vec![Block { source: None, ..blocks[0].clone() }];
    let out = render(&bare);
    assert_eq!(out, "| a      |   b  |  c |\n| :----- | :--: | -: |\n| 1<br>2 | x\\|y |    |\n");
    assert_eq!(parse(&out), bare);
}

/// Лишние ячейки другие программы не показывают. Такая таблица остаётся исходником,
/// иначе правка молча стёрла бы их.
#[test]
fn table_with_extra_cells_stays_raw() {
    for source in ["|a|\n|-|\n|1|2|", "|a|\n|-|\n|<b>x</b>|", "> |a|\n> |-|"] {
        assert_eq!(parse(source), [block(Kind::Raw, vec![text(source)])], "{source:?}");
    }
    assert!(matches!(parse("|a|\n|-|\n|`1\\|2`|")[0].kind, Kind::Table(_)));
}

#[test]
fn untouched_is_identical() {
    for source in [
        "",
        "\n\n",
        "a",
        "\n\n  a  \n\n\n\nb\n",
        "# Заголовок\r\n\r\nтекст\r\n- a\r\n- b\r\n",
        "| a | b |\n|---|---|\n| 1 | 2 |\n\nпосле\n",
        "<div>\n<b>x</b>\n</div>\n\nтекст <i>html</i>\n",
        "Сноска[^1]\n\n[^1]: текст\n",
        "* a\n* b\n- c\n- d\n1) e\n2) f",
        "Title\n===\n\nSub\n---\nтекст\n***\n",
        "[a][x] и [b](http://b \"title\")\n\n[x]: http://x\n",
        "- a\n\n  второй абзац\n- b\n",
        "- - a\n",
        "> a\n> b\n>\n> c\n\n> - d\n",
        "    отступ\n\n~~~rust\nfn x() {}\n~~~\n",
        "a  \nb\\\nc\n",
        "- a\n\n  [x]: http://x\n",
    ] {
        assert_eq!(render(&parse(source)), source, "{source:?}");
    }
}

#[test]
fn kinds() {
    let blocks = parse(
        "# H\n\na\nb  \nc\n\n> q1\n>\n> q2\n\n- a\n  1. b\n  2. c\n- [x] d\n- [ ] e\n\n```rust\nx\n\ny\n```\n\n|x|\n|-|\n",
    );
    assert_eq!(
        blocks,
        [
            block(Kind::Heading(1), vec![text("H")]),
            paragraph("a b\u{2028}c"),
            block(Kind::Quote, vec![text("q1")]),
            block(Kind::Quote, vec![text("q2")]),
            item(0, None, None, "a"),
            item(1, Some(1), None, "b"),
            item(1, Some(2), None, "c"),
            item(0, None, Some(true), "d"),
            item(0, None, Some(false), "e"),
            block(Kind::Code { lang: "rust".into() }, vec![text("x\n\ny")]),
            table(&[Align::None], &[&["x"]]),
        ]
    );
}

#[test]
fn inexpressible_blocks_are_raw() {
    for source in [
        "a <b>b</b>",
        "<div>x</div>",
        "***",
        "[b](http://b \"title\")",
        "- a\n\n  b",
        "> - a",
        "[![a](b)](c)",
        "**![a](b)**",
        "- a\n\n  [x]: http://x",
    ] {
        let blocks = parse(source);
        assert_eq!(blocks, [block(Kind::Raw, vec![text(source)])], "{source:?}");
    }
}

#[test]
fn edit_changes_only_its_block() {
    let source = "Title\n===\n\n* a\n* b\n\n|x|\n|-|\n";
    let original = parse(source);
    let mut edited: Vec<_> = original.iter().map(|b| Block { source: None, ..b.clone() }).collect();
    edited[1].spans = vec![text("c")];
    assert_eq!(render(&reconcile(&original, edited)), "Title\n===\n\n- c\n* b\n\n|x|\n|-|\n");
}

#[test]
fn removing_a_block_does_not_join_its_neighbours() {
    let original = parse("a\n# b\nc\n");
    let edited = vec![paragraph("a"), paragraph("c")];
    assert_eq!(parse(&render(&reconcile(&original, edited))), [paragraph("a"), paragraph("c")]);
}

#[test]
fn nested_item_stays_nested_after_parent_edit() {
    let original = parse("1.  a\n    - b\n\n10. c\n    - d\n");
    for changed in 0..original.len() {
        let mut edited: Vec<_> =
            original.iter().map(|b| Block { source: None, ..b.clone() }).collect();
        edited[changed].spans = vec![text("new")];
        let text = render(&reconcile(&original, edited.clone()));
        assert_eq!(parse(&text), edited, "{text:?}");
    }
}

#[test]
fn typed_specials_stay_text() {
    for typed in [
        "*a*",
        "_b_",
        "# c",
        "1. d",
        "1) d",
        "- e",
        "+ e",
        "[f](g)",
        "[f]",
        "<h>",
        "`i`",
        "&amp;",
        "> j",
        "a\u{2028}- b",
        "a\u{2028}===",
        "~~k~~",
        "![l](m)",
        "\\n",
        "[ ] x",
        "```",
        "~~~",
        "***",
        "http://a_b_c",
        "|a|\u{2028}|-|",
        "2 * 3 * 4",
        "snake_case_name",
        "x!",
    ] {
        for kind in
            [Kind::Paragraph, Kind::Quote, Kind::Item { level: 0, number: None, checked: None }]
        {
            let blocks = vec![block(kind, vec![text(typed)])];
            let out = render(&blocks);
            assert_eq!(parse(&out), blocks, "{typed:?} -> {out:?}");
        }
    }
}

#[test]
fn plain_text_is_not_over_escaped() {
    for typed in ["snake_case_name", "a & b", "5 > 3", "Привет, мир!", "a - b (c) #1 50% ~ x"]
    {
        assert_eq!(render(&[paragraph(typed)]), format!("{typed}\n"));
    }
}

#[test]
fn styles() {
    let cases = [
        (vec![styled("a", |s| s.bold = true)], "**a**\n"),
        (
            vec![
                styled("a", |s| s.bold = true),
                styled("b", |s| {
                    s.bold = true;
                    s.italic = true;
                }),
            ],
            "**a*b***\n",
        ),
        (vec![styled("a", |s| s.strike = true)], "~~a~~\n"),
        (vec![styled("a`b", |s| s.code = true)], "``a`b``\n"),
        (vec![styled("a", |s| s.link = Some("http://b/(c)".into()))], "[a](<http://b/(c)>)\n"),
        (
            vec![text("x "), Span::Image { alt: "План".into(), target: "attachment:1".into() }],
            "x ![План](attachment:1)\n",
        ),
        (
            vec![Span::Image { alt: "a|b|300".into(), target: "attachment:1".into() }],
            "![a\\|b|300](attachment:1)\n",
        ),
    ];
    for (spans, expected) in cases {
        let blocks = [block(Kind::Paragraph, spans)];
        let out = render(&blocks);
        assert_eq!(out, expected);
        assert_eq!(parse(&out), blocks);
    }
}

#[test]
fn checkboxes_and_numbers() {
    let blocks = vec![
        item(0, Some(9), None, "a"),
        item(0, Some(10), None, "b"),
        item(1, None, Some(true), "c"),
        item(1, None, Some(false), "d"),
        item(2, None, None, "e"),
    ];
    let out = render(&blocks);
    assert_eq!(out, "9. a\n10. b\n    - [x] c\n    - [ ] d\n      - e\n");
    assert_eq!(parse(&out), blocks);
}

#[test]
fn empty_items_survive() {
    for checked in [None, Some(false), Some(true)] {
        let blocks = vec![
            item(0, None, None, "a"),
            block(Kind::Item { level: 0, number: None, checked }, vec![]),
            item(1, None, None, "b"),
        ];
        let out = render(&blocks);
        assert_eq!(parse(&out), blocks, "{out:?}");
    }
}

#[test]
fn replace_target_skips_code() {
    let source = "![a](attachment:1) `![a](attachment:1)`\n\n```\n![a](attachment:1)\n```\n\n|![b](attachment:1)|\n|-|\n";
    assert_eq!(
        replace_target(source, "attachment:1", "attachment:22"),
        "![a](attachment:22) `![a](attachment:1)`\n\n```\n![a](attachment:1)\n```\n\n|![b](attachment:22)|\n|-|\n"
    );
}

#[test]
fn history_undo_redo() {
    let mut h = History::new(2);
    assert_eq!(h.undo(0), None);
    h.push(1);
    h.push(2);
    h.push(3); // 1 вытеснено
    assert_eq!(h.undo(4), Some(3));
    assert_eq!(h.undo(3), Some(2));
    assert_eq!(h.undo(2), None);
    assert_eq!(h.redo(2), Some(3));
    assert_eq!(h.redo(3), Some(4));
    assert_eq!(h.redo(4), None);
    h.undo(4);
    h.push(5);
    assert_eq!(h.redo(6), None);
}

fn markdownish() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        Just("\n"),
        Just("\n\n"),
        Just("- "),
        Just("  "),
        Just("1. "),
        Just("> "),
        Just("# "),
        Just("*"),
        Just("**"),
        Just("_"),
        Just("`"),
        Just("```"),
        Just("|"),
        Just("|-|"),
        Just("["),
        Just("]"),
        Just("](x)"),
        Just("[x]: y"),
        Just("<b>"),
        Just("<span style=\"color:#c01c28\">"),
        Just("</span>"),
        Just("<!-- bg:#c5ecc9 -->"),
        Just("---"),
        Just("\\"),
        Just("\r\n"),
        Just("\t"),
        Just("a"),
        Just("б"),
        Just(" "),
        Just("[ ] "),
        Just("&amp;"),
        Just("[^1]"),
        Just("~~"),
        Just("!"),
        Just("===")
    ];
    prop::collection::vec(piece, 0..25).prop_map(|v| v.concat())
}

fn color() -> impl Strategy<Value = Option<Color>> + Clone {
    prop::option::weighted(0.2, prop_oneof!["#[0-9a-f]{6}", Just("#c01c28".to_owned())])
        .prop_map(|color| color.map(|color| color.parse().unwrap()))
}

fn span() -> impl Strategy<Value = Span> {
    let style = (
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        prop::bool::weighted(0.2),
        prop::option::weighted(0.2, "[a-z:/ ()&<>]{0,6}"),
        color(),
        color(),
    )
        .prop_map(|(bold, italic, strike, code, link, ink, marker)| Style {
            bold,
            italic,
            strike,
            code,
            link,
            ink,
            marker,
        });
    prop_oneof![
        8 => ("[ab* _`~\\[\\]()<>&;#!.\\-+=|1\"\u{2028}б\\\\]{1,6}", style)
            .prop_map(|(text, style)| Span::Text { text, style }),
        1 => ("[a*\\] ]{0,4}(\\|[0-9x]{1,3})?", "[a-z:() ]{0,5}").prop_map(|(alt, target)| Span::Image { alt, target }),
    ]
}

fn model() -> impl Strategy<Value = Vec<Block>> {
    let kind = prop_oneof![
        Just(Kind::Paragraph),
        (1..=6u8).prop_map(Kind::Heading),
        Just(Kind::Quote),
        (0..3u8, prop::option::of(0..12u64), prop::option::of(any::<bool>()))
            .prop_map(|(level, number, checked)| Kind::Item { level, number, checked }),
    ];
    let rich = (kind, prop::collection::vec(span(), 0..5)).prop_map(|(k, s)| block(k, s));
    let code = ("[a-z]{0,3}", "[a`~ \n]{0,8}")
        .prop_map(|(lang, t)| block(Kind::Code { lang }, vec![text(&t)]));
    let cell = || prop::collection::vec(span(), 0..3);
    let align =
        prop_oneof![Just(Align::None), Just(Align::Left), Just(Align::Center), Just(Align::Right)];
    let table = (1..4usize).prop_flat_map(move |columns| {
        let rows = prop::collection::vec(prop::collection::vec(cell(), columns), 1..4);
        let colors = prop::collection::vec(prop::collection::vec(color(), columns), 1..4);
        (prop::collection::vec(align.clone(), columns), rows, colors)
    });
    let table = table.prop_map(|(align, rows, colors)| {
        block(Kind::Table(Table { align, rows, colors }), vec![])
    });
    prop::collection::vec(prop_oneof![6 => rich, 1 => code, 1 => table], 0..6)
}

/// Номер пункта может сдвинуться из-за соседей.
fn unnumbered(blocks: Vec<Block>) -> Vec<Block> {
    let blocks = blocks.into_iter().map(|b| Block { source: None, ..b }).collect();
    let mut blocks = normalize(blocks);
    for block in &mut blocks {
        if let Kind::Item { number: Some(n), .. } = &mut block.kind {
            *n = 0;
        }
    }
    blocks
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 3000, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn property_roundtrip(source in markdownish()) {
        prop_assert_eq!(render(&parse(&source)), source);
    }

    #[test]
    fn property_any_string_roundtrip(source in "\\PC*") {
        prop_assert_eq!(render(&parse(&source)), source);
    }

    #[test]
    fn property_model_roundtrip(blocks in model()) {
        let blocks = normalize(blocks);
        let out = render(&blocks);
        prop_assert_eq!(parse(&out), blocks, "{:?}", out);
    }

    /// Правка одного блока не меняет содержимое остальных.
    #[test]
    fn property_edit_keeps_the_rest(source in markdownish(), at in any::<prop::sample::Index>()) {
        let original = parse(&source);
        if original.is_empty() || original.iter().any(|b| b.kind == Kind::Raw) {
            return Ok(());
        }
        let mut edited: Vec<_> = original.iter().map(|b| Block { source: None, ..b.clone() }).collect();
        let at = at.index(edited.len());
        match &mut edited[at].kind {
            // Текст таблицы лежит в ячейках.
            Kind::Table(table) => *table.rows.last_mut().unwrap().last_mut().unwrap() = vec![text("новое")],
            _ => edited[at].spans = vec![text("новое")],
        }
        let out = render(&reconcile(&original, edited.clone()));
        prop_assert_eq!(unnumbered(parse(&out)), unnumbered(edited), "{:?}", out);
    }
}

#[test]
fn image_size_is_read_from_the_caption() {
    for (alt, name, width) in [
        ("План|300", "План", Some(300)),
        ("План|300x200", "План", Some(300)),
        ("|300", "", Some(300)),
        ("a|b|40", "a|b", Some(40)),
        ("План", "План", None),
        ("План|0", "План|0", None),
        ("План|12345", "План|12345", None),
        ("План|300px", "План|300px", None),
        ("План|", "План|", None),
    ] {
        assert_eq!(split_alt(alt), (name, width), "{alt}");
    }
    assert_eq!(with_width("План|300x200", Some(50)), "План|50");
    assert_eq!(with_width("План|300", None), "План");
}

#[test]
fn excerpt_is_the_first_lines_without_markup() {
    for (text, lines) in [
        (
            "# План\n\nкупить **краску** и [кисти](http://a.b)\n\n\nтретья\n\nчетвёртая\n",
            "План\nкупить краску и кисти\nтретья",
        ),
        ("- [x] a\n- [ ] b\n- [ ] c\n- [ ] d", "☑ a\n☐ b\n☐ c"),
        ("3. x\n4. y", "3. x\n4. y"),
        ("| a | b |\n|-|-|\n| 1<br>2 | 3 |", "a · b\n1 2 · 3"),
        ("![План|300](attachment:1)\n\n```\nлс\n\nps\n```", "План\nлс\nps"),
        ("", ""),
    ] {
        assert_eq!(excerpt(text, 3), lines, "{text:?}");
    }
}

#[test]
fn colors_are_read_and_written() {
    let color = |c: &str| Some(c.parse::<Color>().unwrap());
    let source = "Был <span style=\"color:#c01c28\">срок **до** 5</span> и \
        <span style=\"color:#1a5fb4;background-color:#fbeaa0\">оба</span>.\n\n\
        | <!-- bg:#cbdffa -->Имя | Цена |\n| - | - |\n| Краска | <!-- bg:#c5ecc9 --> |\n";
    let blocks = parse(source);
    let red = |t: &str, bold| {
        styled(t, |s| {
            s.ink = color("#c01c28");
            s.bold = bold;
        })
    };
    let both = styled("оба", |s| {
        s.ink = color("#1a5fb4");
        s.marker = color("#fbeaa0");
    });
    assert_eq!(
        blocks[0].spans,
        [
            text("Был "),
            red("срок ", false),
            red("до", true),
            red(" 5", false),
            text(" и "),
            both,
            text(".")
        ]
    );
    let Kind::Table(table) = &blocks[1].kind else { panic!("{blocks:?}") };
    assert_eq!(table.colors, [[color("#cbdffa"), None], [None, color("#c5ecc9")]]);
    assert_eq!(table.rows[0][0], [text("Имя")]);

    let bare = blocks.into_iter().map(|b| Block { source: None, ..b }).collect::<Vec<_>>();
    let out = render(&bare);
    assert!(out.contains("<span style=\"color:#c01c28\">срок **до** 5</span>"), "{out}");
    assert!(
        out.contains("<span style=\"color:#1a5fb4;background-color:#fbeaa0\">оба</span>"),
        "{out}"
    );
    assert!(out.contains("| <!-- bg:#cbdffa -->Имя |"), "{out}");
    assert_eq!(parse(&out), bare);

    // Запись чуть иначе, как её мог бы сделать человек.
    let same = parse("<SPAN STYLE=\"Color : #C01C28 ;\">a</SPAN>");
    assert_eq!(same[0].spans, [styled("a", |s| s.ink = color("#c01c28"))]);
}

/// Ссылку, в которой меняется цвет, приходится делить на две.
#[test]
fn color_changes_inside_a_link() {
    let link = |t: &str, ink: Option<&str>| {
        styled(t, |s| {
            s.link = Some("u".into());
            s.ink = ink.map(|c| c.parse().unwrap());
        })
    };
    let spans = vec![link("a\u{2028}", None), link("b", Some("#c01c28")), link(" c", None)];
    let blocks = normalize(vec![block(Kind::Paragraph, spans)]);
    let out = render(&blocks);
    assert_eq!(out, "[a](u)\\\n<span style=\"color:#c01c28\">[b](u)</span>[ c](u)\n");
    assert_eq!(parse(&out), blocks);
}

/// Понимается только эта запись: остальное показывается исходником.
#[test]
fn other_html_is_not_a_color() {
    for source in [
        "<span>a</span>",
        "<span style=\"color:red\">a</span>",
        "<span style=\"color:#fff\">a</span>",
        "<span style=\"color:#c01c28;position:fixed\">a</span>",
        "<span style=\"color:#c01c28;color:#c01c28\">a</span>",
        "<span style=\"color:url(x)\">a</span>",
        "<span class=\"x\" style=\"color:#c01c28\">a</span>",
        "<span style=\"color:#c01c28\" onclick=\"x\">a</span>",
        "<span style='color:#c01c28'>a</span>",
        "<span style=\"color:#c01c28\">a",
        "a</span>",
        "**<span style=\"color:#c01c28\">a**</span>",
        "| a <!-- bg:#c5ecc9 --> |\n|-|",
        "| <!-- bg:red -->a |\n|-|",
    ] {
        assert_eq!(parse(source)[0].kind, Kind::Raw, "{source}");
    }
    for color in ["#ffff", "c01c28", "#+01c28", "#c01c2", "#c01c288", "#é1c28"] {
        assert!(color.parse::<Color>().is_err(), "{color}");
    }
}
