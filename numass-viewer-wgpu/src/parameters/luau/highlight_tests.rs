use super::highlight::{Kind, Kind::*, Luau, format};
use iced::{Theme, advanced::text::Highlighter};

fn spans<'a>(lexer: &mut Luau, line: &'a str) -> Vec<(&'a str, Kind)> {
    lexer
        .highlight_line(line)
        .map(|(range, kind)| (&line[range], kind))
        .collect()
}

#[test]
fn luau_tokens_use_utf8_byte_ranges() {
    let mut lexer = Luau::new(&());
    assert_eq!(
        spans(&mut lexer, "export type Row = {x: number}"),
        [
            ("export", Keyword),
            ("type", Keyword),
            ("Row", Type),
            ("number", Type)
        ]
    );
    assert_eq!(
        spans(&mut lexer, "local s: Row = 'λ--' or 0b101 -- café"),
        [
            ("local", Keyword),
            ("Row", Type),
            ("'λ--'", String),
            ("or", Keyword),
            ("0b101", Number),
            ("-- café", Comment),
        ]
    );
    assert_eq!(
        spans(&mut lexer, "continue; return `x={0x2a}`, 1.5e-3"),
        [
            ("continue", Keyword),
            ("return", Keyword),
            ("`x={", String),
            ("0x2a", Number),
            ("}`", String),
            ("1.5e-3", Number),
        ]
    );
}

#[test]
fn multiline_ranges_resume_after_matching_delimiters_and_edits() {
    let mut lexer = Luau::new(&());
    assert_eq!(
        lexer.highlight_line("--[=[").collect::<Vec<_>>(),
        [(0..5, Comment)]
    );
    assert_eq!(
        lexer.highlight_line("]]").collect::<Vec<_>>(),
        [(0..2, Comment)]
    );
    assert_eq!(
        lexer.highlight_line("]=] return [[λ").collect::<Vec<_>>(),
        [(0..3, Comment), (4..10, Keyword), (11..15, String),]
    );
    assert_eq!(
        lexer.highlight_line("end]]").collect::<Vec<_>>(),
        [(0..5, String)]
    );
    lexer.change_line(1);
    assert_eq!(lexer.current_line(), 1);
    assert_eq!(
        lexer.highlight_line("return").collect::<Vec<_>>(),
        [(0..6, Comment)]
    );
    lexer.change_line(0);
    assert_eq!(
        lexer.highlight_line("return").collect::<Vec<_>>(),
        [(0..6, Keyword)]
    );
}

#[test]
fn only_escaped_newlines_continue_quotes() {
    let mut lexer = Luau::new(&());
    spans(&mut lexer, "'unfinished");
    assert_eq!(
        spans(&mut lexer, "return 'a\\"),
        [("return", Keyword), ("'a\\", String)]
    );
    assert_eq!(spans(&mut lexer, "--b'"), [("--b'", String)]);
    spans(&mut lexer, "'a\\z  ");
    assert!(spans(&mut lexer, "").is_empty());
    assert_eq!(spans(&mut lexer, "  end'"), [("  end'", String)]);
    spans(&mut lexer, "'a\\\\");
    assert_eq!(spans(&mut lexer, "return"), [("return", Keyword)]);
}

#[test]
fn interpolation_survives_nested_tables_and_rewinds() {
    let mut lexer = Luau::new(&());
    assert_eq!(spans(&mut lexer, "`x={"), [("`x={", String)]);
    assert_eq!(spans(&mut lexer, "42}`"), [("42", Number), ("}`", String)]);
    lexer.change_line(1);
    assert!(spans(&mut lexer, "{").is_empty());
    assert_eq!(
        spans(&mut lexer, "42}}λ`"),
        [("42", Number), ("}λ`", String)]
    );
    lexer.change_line(1);
    assert_eq!(spans(&mut lexer, "--[==["), [("--[==[", Comment)]);
    assert!(spans(&mut lexer, "").is_empty());
    assert_eq!(
        spans(&mut lexer, "}]==] 42}`"),
        [("}]==]", Comment), ("42", Number), ("}`", String)]
    );
    lexer.update(&());
    assert_eq!(lexer.current_line(), 0);
}

#[test]
fn malformed_long_opener_does_not_hide_following_code() {
    let mut lexer = Luau::new(&());
    assert_eq!(
        spans(&mut lexer, "[= return"),
        [("[=", String), ("return", Keyword)]
    );
}

#[test]
fn colors_follow_theme() {
    for kind in [Keyword, Type, String, Number, Comment] {
        let dark = format(&kind, &Theme::Dark);
        let light = format(&kind, &Theme::Light);
        assert_ne!(dark.color, light.color);
        assert_eq!(dark.font, None);
        assert_eq!(light.font, None);
    }
}
