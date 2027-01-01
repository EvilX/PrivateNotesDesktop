use private_notes_core::history::History;
use private_notes_core::markdown::*;
use proptest::prelude::*;

fn text(text: &str) -> Span {
    Span::Text {
        text: text.into(),
        style: Style::default(),
    }
}

fn styled(text: &str, change: impl Fn(&mut Style)) -> Span {
    let mut style = Style::default();
    change(&mut style);
    Span::Text {
        text: text.into(),
        style,
    }
}

fn block(kind: Kind, spans: Vec<Span>) -> Block {
    Block {
        kind,
        spans,
        source: None,
    }
}

fn paragraph(t: &str) -> Block {
    block(Kind::Paragraph, vec![text(t)])
}

fn item(level: u8, number: Option<u64>, checked: Option<bool>, t: &str) -> Block {
    block(
        Kind::Item {
            level,
            number,
            checked,
        },
        vec![text(t)],
    )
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
            block(
                Kind::Code {
                    lang: "rust".into()
                },
                vec![text("x\n\ny")]
            ),
            block(Kind::Raw, vec![text("|x|\n|-|")]),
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
    let mut edited: Vec<_> = original
        .iter()
        .map(|b| Block {
            source: None,
            ..b.clone()
        })
        .collect();
    edited[1].spans = vec![text("c")];
    assert_eq!(
        render(&reconcile(&original, edited)),
        "Title\n===\n\n- c\n* b\n\n|x|\n|-|\n"
    );
}

#[test]
fn removing_a_block_does_not_join_its_neighbours() {
    let original = parse("a\n# b\nc\n");
    let edited = vec![paragraph("a"), paragraph("c")];
    assert_eq!(
        parse(&render(&reconcile(&original, edited))),
        [paragraph("a"), paragraph("c")]
    );
}

#[test]
fn nested_item_stays_nested_after_parent_edit() {
    let original = parse("1.  a\n    - b\n\n10. c\n    - d\n");
    for changed in 0..original.len() {
        let mut edited: Vec<_> = original
            .iter()
            .map(|b| Block {
                source: None,
                ..b.clone()
            })
            .collect();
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
        for kind in [
            Kind::Paragraph,
            Kind::Quote,
            Kind::Item {
                level: 0,
                number: None,
                checked: None,
            },
        ] {
            let blocks = vec![block(kind, vec![text(typed)])];
            let out = render(&blocks);
            assert_eq!(parse(&out), blocks, "{typed:?} -> {out:?}");
        }
    }
}

#[test]
fn plain_text_is_not_over_escaped() {
    for typed in [
        "snake_case_name",
        "a & b",
        "5 > 3",
        "Привет, мир!",
        "a - b (c) #1 50% ~ x",
    ] {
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
        (
            vec![styled("a", |s| s.link = Some("http://b/(c)".into()))],
            "[a](<http://b/(c)>)\n",
        ),
        (
            vec![
                text("x "),
                Span::Image {
                    alt: "План".into(),
                    target: "attachment:1".into(),
                },
            ],
            "x ![План](attachment:1)\n",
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
            block(
                Kind::Item {
                    level: 0,
                    number: None,
                    checked,
                },
                vec![],
            ),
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

fn span() -> impl Strategy<Value = Span> {
    let style = (
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        prop::bool::weighted(0.2),
        prop::option::weighted(0.2, "[a-z:/ ()&<>]{0,6}"),
    )
        .prop_map(|(bold, italic, strike, code, link)| Style {
            bold,
            italic,
            strike,
            code,
            link,
        });
    prop_oneof![
        8 => ("[ab* _`~\\[\\]()<>&;#!.\\-+=|1\"\u{2028}б\\\\]{1,6}", style)
            .prop_map(|(text, style)| Span::Text { text, style }),
        1 => ("[a*\\] ]{0,4}", "[a-z:() ]{0,5}").prop_map(|(alt, target)| Span::Image { alt, target }),
    ]
}

fn model() -> impl Strategy<Value = Vec<Block>> {
    let kind = prop_oneof![
        Just(Kind::Paragraph),
        (1..=6u8).prop_map(Kind::Heading),
        Just(Kind::Quote),
        (
            0..3u8,
            prop::option::of(0..12u64),
            prop::option::of(any::<bool>())
        )
            .prop_map(|(level, number, checked)| Kind::Item {
                level,
                number,
                checked
            }),
    ];
    let rich = (kind, prop::collection::vec(span(), 0..5)).prop_map(|(k, s)| block(k, s));
    let code = ("[a-z]{0,3}", "[a`~ \n]{0,8}")
        .prop_map(|(lang, t)| block(Kind::Code { lang }, vec![text(&t)]));
    prop::collection::vec(prop_oneof![6 => rich, 1 => code], 0..6)
}

/// Номер пункта может сдвинуться из-за соседей.
fn unnumbered(blocks: Vec<Block>) -> Vec<Block> {
    let mut blocks = normalize(blocks);
    for block in &mut blocks {
        if let Kind::Item {
            number: Some(n), ..
        } = &mut block.kind
        {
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
        edited[at].spans = vec![text("новое")];
        let out = render(&reconcile(&original, edited.clone()));
        prop_assert_eq!(unnumbered(parse(&out)), unnumbered(edited), "{:?}", out);
    }
}
