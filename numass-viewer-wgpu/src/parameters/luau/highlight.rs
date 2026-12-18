use std::ops::Range;

use iced::{
    Color, Font, Theme,
    advanced::text::{Highlighter, highlighter::Format},
};
use ulua_ast::{
    enums::type_lexer::Type as Token,
    records::{
        allocator::Allocator, ast_name_table::AstNameTable, lexer::Lexer, position::Position,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Keyword,
    Type,
    String,
    Number,
    Comment,
}

pub(super) fn format(kind: &Kind, theme: &Theme) -> Format<Font> {
    let (dark, light) = match kind {
        Kind::Keyword => (0xd2a8ff, 0x7828a3),
        Kind::Type => (0x79c0ff, 0x0550ae),
        Kind::String => (0xa5e6a1, 0x126634),
        Kind::Number => (0xffbd80, 0x994400),
        Kind::Comment => (0x9daab8, 0x576575),
    };
    let rgb = if theme.extended_palette().is_dark {
        dark
    } else {
        light
    };
    Format {
        color: Some(Color::from_rgb8(
            (rgb >> 16) as u8,
            (rgb >> 8) as u8,
            rgb as u8,
        )),
        font: None,
    }
}

// Iced can rewind to any edited line. Replay only the open delimiters, not
// earlier source lines, to restore ulua's private interpolation stack.
#[derive(Default)]
pub(super) struct Luau {
    lines: Vec<String>,
}

type Span = (Range<usize>, Kind);

impl Highlighter for Luau {
    type Settings = ();
    type Highlight = Kind;
    type Iterator<'a> = std::vec::IntoIter<Span>;

    fn new(_: &()) -> Self {
        Self::default()
    }

    fn update(&mut self, _: &()) {
        self.lines.clear();
    }

    fn change_line(&mut self, line: usize) {
        self.lines.truncate(line);
    }

    fn current_line(&self) -> usize {
        self.lines.len()
    }

    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_> {
        let mut spans = Vec::new();
        let prefix = self.lines.last().map_or("", String::as_str);
        let next = if prefix.is_empty() {
            lex(line, 0, &mut spans)
        } else {
            lex(&format!("{prefix}{line}"), prefix.len(), &mut spans)
        };
        self.lines.push(next);
        spans.into_iter()
    }
}

fn lex(line: &str, prefix_len: usize, spans: &mut Vec<Span>) -> String {
    let mut next = String::new();
    let mut expects_type = false;
    if line.trim().is_empty() {
        return next;
    }
    // ulua borrows the allocator, name table and source through raw pointers.
    // Keep them local and only return owned ranges and delimiter text.
    let mut allocator = Box::new(Allocator::new());
    let mut names = AstNameTable::new(&mut allocator);
    let mut lexer = Lexer::new(line.as_bytes(), &mut names, Position::default());
    loop {
        let token = lexer.next_lexeme();
        let ty = token.r#type;
        if ty == Token::EOF {
            return next;
        }
        let start = token.location.begin.column as usize;
        let end = token.location.end.column as usize;
        let Some(text) = line.get(start..end) else {
            continue;
        };
        // Separate braces with spaces so a table at the start of the next
        // line cannot turn an interpolation opener into an invalid `{{`.
        match ty {
            Token::INTERP_STRING_BEGIN => next.push_str("`{ "),
            Token::LBRACE if !next.is_empty() => next.push_str("{ "),
            Token::RBRACE => {
                if let Some(rest) = next.strip_suffix("{ ") {
                    next.truncate(rest.len());
                }
            }
            Token::INTERP_STRING_END | Token::BROKEN_STRING if text.starts_with('}') => {
                if let Some(rest) = next.strip_suffix("`{ ") {
                    next.truncate(rest.len());
                }
            }
            _ => {}
        }
        let type_position = expects_type;
        expects_type = matches!(ty, Token::COLON | Token::DOUBLE_COLON)
            || (ty == Token::NAME && text == "type");
        let kind = match ty {
            Token::COMMENT | Token::BLOCK_COMMENT | Token::BROKEN_COMMENT => Kind::Comment,
            Token::QUOTED_STRING
            | Token::RAW_STRING
            | Token::BROKEN_STRING
            | Token::INTERP_STRING_SIMPLE
            | Token::INTERP_STRING_BEGIN
            | Token::INTERP_STRING_MID
            | Token::INTERP_STRING_END => Kind::String,
            Token::NUMBER => Kind::Number,
            Token::NAME => match text {
                "continue" | "export" | "type" | "typeof" | "declare" => Kind::Keyword,
                "any" | "boolean" | "buffer" | "never" | "number" | "string" | "thread"
                | "unknown" | "userdata" | "vector" => Kind::Type,
                _ if type_position && !line[end..].trim_start().starts_with('(') => Kind::Type,
                _ => continue,
            },
            _ if (Token::RESERVED_BEGIN..Token::RESERVED_END_TOKEN).contains(&ty) => Kind::Keyword,
            _ => continue,
        };
        if end > prefix_len && start < end {
            spans.push((start.saturating_sub(prefix_len)..end - prefix_len, kind));
        }
        if end == line.len() && matches!(ty, Token::BROKEN_COMMENT | Token::BROKEN_STRING) {
            continue_literal(text, &mut next);
        }
    }
}

fn continue_literal(text: &str, next: &mut String) {
    if let Some(rest) = text.strip_prefix("--[").or_else(|| text.strip_prefix('[')) {
        let Some((equals, _)) = rest.split_once('[') else {
            return;
        };
        if equals.bytes().all(|b| b == b'=') {
            next.push_str(if text.starts_with("--") { "--[" } else { "[" });
            next.push_str(equals);
            next.push('[');
        }
        return;
    }

    let quote = match text.as_bytes().first() {
        Some(b'\'') => '\'',
        Some(b'"') => '"',
        Some(b'`' | b'}') => '`',
        _ => return,
    };
    // A backslash escapes one newline; \z consumes whitespace across any
    // number of lines. An escaped backslash does neither.
    let skip_space = text
        .trim_end_matches([' ', '\t', '\r', '\x0b', '\x0c'])
        .strip_suffix('z');
    let tail = skip_space.unwrap_or(text);
    if tail.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1 {
        next.push(quote);
        if skip_space.is_some() {
            next.push_str("\\z");
        }
    }
}
