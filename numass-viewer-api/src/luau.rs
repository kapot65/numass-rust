//! Explicit Luau editor queries, independent of the UI and transport.
use serde::{Deserialize, Serialize};

#[cfg(feature = "lsp")]
mod document;
#[cfg(feature = "lsp")]
mod server;
#[cfg(feature = "lsp")]
pub use server::Session;
#[cfg(feature = "server")]
pub use server::web;

pub const MAX_BYTES: usize = 256 * 1024;

/// luau-lsp may include the callee and the position after `)` in signature help.
/// Only request help inside parentheses; let the server resolve the actual call.
pub fn in_arguments(text: &str, at: Caret) -> bool {
    use ulua_ast::{
        enums::type_lexer::Type as Token,
        records::{
            allocator::Allocator, ast_name_table::AstNameTable, lexer::Lexer, position::Position,
        },
    };
    if text.len() > MAX_BYTES {
        return false;
    }
    let start: usize = text.split_inclusive('\n').take(at.line).map(str::len).sum();
    let Some(prefix) = text.get(..start.saturating_add(at.column)) else {
        return false;
    };
    if !prefix.contains('(') {
        return false;
    }
    let mut allocator = Box::new(Allocator::new());
    let mut names = AstNameTable::new(&mut allocator);
    let mut lexer = Lexer::new(prefix.as_bytes(), &mut names, Position::default());
    let mut depth = 0usize;
    loop {
        let token = lexer.next_lexeme();
        match token.r#type {
            Token::LPAREN => depth += 1,
            Token::RPAREN => depth = depth.saturating_sub(1),
            Token::COMMENT if token.location.end.line as usize == at.line => return false,
            Token::EOF => return depth > 0,
            _ => {}
        }
    }
}

pub const DEFS: &str = numass_processing::script::PreprocessHost::DEFS;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum Query {
    Complete,
    Hover,
    Signature,
    Definition,
    Diagnostics,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Answer {
    Busy,
    Info(String),
    Completions(Vec<Suggestion>),
    Locations(Vec<(Caret, String)>),
    Diagnostics(Vec<Diagnostic>),
    Signature(Option<Signature>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Diagnostic {
    pub from: Caret,
    pub to: Caret,
    pub message: String,
    pub warning: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Signature {
    pub label: String,
    pub active: Option<String>,
}

/// Zero-based line and UTF-8 byte offset within that line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caret {
    pub line: usize,
    pub column: usize,
}

/// Replace the half-open range `from..to` with `insert`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Suggestion {
    pub label: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub documentation: String,
    pub from: Caret,
    pub to: Caret,
    pub insert: String,
}
