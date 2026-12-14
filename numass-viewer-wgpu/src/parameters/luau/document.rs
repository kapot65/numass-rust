use async_lsp::lsp_types::{CompletionItem, CompletionTextEdit, InsertTextFormat, Position};
use iced::widget::text_editor::{Action, Content, Cursor, Edit, Position as Caret};

pub(super) struct Document<'a> {
    pub text: &'a str,
    pub utf8: bool,
}

#[derive(Debug, Clone)]
pub struct Suggestion {
    pub label: String,
    range: Cursor,
    insert: String,
}

impl Suggestion {
    pub fn apply(&self, content: &mut Content) {
        content.move_to(self.range);
        content.perform(Action::Edit(Edit::Paste(self.insert.clone().into())));
    }
}

impl Document<'_> {
    fn line(&self, line: usize) -> Option<&str> {
        let s = self.text.split('\n').nth(line)?;
        Some(s.strip_suffix('\r').unwrap_or(s))
    }

    pub fn position(&self, caret: Caret) -> Option<Position> {
        let prefix = self.line(caret.line)?.get(..caret.column)?;
        let units = if self.utf8 {
            prefix.len()
        } else {
            prefix.encode_utf16().count()
        };
        Some(Position::new(caret.line as u32, units as u32))
    }

    pub fn caret(&self, pos: Position) -> Option<Caret> {
        let line = pos.line as usize;
        let s = self.line(line)?;
        let mut units = pos.character as usize;
        let mut column = 0;
        if self.utf8 {
            s.get(..units)?;
            column = units;
        } else {
            for c in s.chars() {
                if units == 0 {
                    break;
                }
                units = units.checked_sub(c.len_utf16())?;
                column += c.len_utf8();
            }
            if units != 0 {
                return None;
            }
        }
        Some(Caret { line, column })
    }

    pub fn suggestion(&self, at: Caret, item: CompletionItem) -> Option<Suggestion> {
        if item.insert_text_format == Some(InsertTextFormat::SNIPPET)
            || item
                .additional_text_edits
                .is_some_and(|edits| !edits.is_empty())
            || item.label.len() > 128
        {
            return None;
        }
        let before = self.line(at.line)?.get(..at.column)?;
        let start = before
            .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_')
            .len();
        if !item
            .filter_text
            .as_ref()
            .unwrap_or(&item.label)
            .starts_with(&before[start..])
        {
            return None;
        }
        let (from, to, insert) = match item.text_edit {
            Some(CompletionTextEdit::Edit(edit)) => {
                let from = self.caret(edit.range.start)?;
                let to = self.caret(edit.range.end)?;
                if from.line != at.line
                    || to.line != at.line
                    || !(from.column..=to.column).contains(&at.column)
                {
                    return None;
                }
                (from, to, edit.new_text)
            }
            Some(CompletionTextEdit::InsertAndReplace(_)) => return None,
            None => (
                Caret {
                    column: start,
                    ..at
                },
                at,
                item.insert_text.unwrap_or_else(|| item.label.clone()),
            ),
        };
        if insert.is_empty() || insert.len() > 4096 {
            return None;
        }
        Some(Suggestion {
            label: item.label,
            range: Cursor {
                position: to,
                selection: Some(from),
            },
            insert,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_lsp::lsp_types::{Range, TextEdit};

    #[test]
    fn cursor_round_trip_rejects_split_characters_and_line_endings() {
        let text = "abc\r\nя😀\r\n";
        let end = Caret { line: 1, column: 6 };
        for (utf8, units) in [(true, 6), (false, 3)] {
            let doc = Document { text, utf8 };
            let pos = Position::new(1, units);
            assert_eq!(doc.position(end), Some(pos));
            assert_eq!(doc.caret(pos), Some(end));
            assert_eq!(doc.caret(Position::new(1, 2 + u32::from(utf8))), None);
            assert_eq!(doc.position(Caret { line: 1, column: 1 }), None);
            assert_eq!(doc.caret(Position::new(0, 4)), None);
            assert_eq!(
                doc.caret(Position::new(2, 0)),
                Some(Caret { line: 2, column: 0 })
            );
        }
    }

    #[test]
    fn apply_completion_replaces_prefix_or_checked_server_range() {
        let text = "я😀 host.fi()";
        let doc = Document { text, utf8: false };
        let at = Caret {
            line: 0,
            column: 14,
        };
        let mut item = CompletionItem {
            label: "fir".into(),
            ..Default::default()
        };
        let apply = |item| {
            let mut content = Content::with_text(text);
            doc.suggestion(at, item)?.apply(&mut content);
            Some(content.text())
        };
        assert_eq!(apply(item.clone()).as_deref(), Some("я😀 host.fir()"));
        let edit = TextEdit::new(
            Range::new(Position::new(0, 9), Position::new(0, 11)),
            "lpf".into(),
        );
        item.text_edit = Some(CompletionTextEdit::Edit(edit.clone()));
        assert_eq!(apply(item.clone()).as_deref(), Some("я😀 host.lpf()"));
        item.additional_text_edits = Some(vec![edit]);
        assert_eq!(apply(item.clone()), None);
        item.additional_text_edits = None;
        item.insert_text_format = Some(InsertTextFormat::SNIPPET);
        assert_eq!(apply(item), None);
    }
}
