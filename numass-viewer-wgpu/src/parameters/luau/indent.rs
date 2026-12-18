use super::ScriptContent as Content;
use iced::widget::text_editor::{Action, Cursor, Edit, Position};

const STEP: &str = "    ";

// Iced's built-in indent uses eight columns. Make the whole block one edit.
pub(super) fn apply(content: &mut Content, outdent: bool) {
    let mut cursor = content.cursor();
    let at = cursor.position;
    let anchor = cursor.selection.unwrap_or(at);
    if !outdent && anchor == at {
        let column = content.line(at.line).unwrap().text[..at.column]
            .chars()
            .count();
        content.perform(Action::Edit(Edit::Paste(
            STEP[column % STEP.len()..].to_owned().into(),
        )));
        return;
    }
    let first = at.line.min(anchor.line);
    let end = if at.line > anchor.line { at } else { anchor };
    let last = end.line - usize::from(end.line > first && end.column == 0);
    let mut block = String::new();
    let mut last_len = 0;
    for (i, line) in content.lines().enumerate().take(last + 1).skip(first) {
        let removed = if !outdent {
            0
        } else if line.text.starts_with('\t') {
            1
        } else {
            line.text
                .bytes()
                .take(STEP.len())
                .take_while(|&b| b == b' ')
                .count()
        };
        let prefix = if outdent { "" } else { STEP };
        block.push_str(prefix);
        block.push_str(&line.text[removed..]);
        if i != last {
            block.push_str(line.ending.as_str());
        }
        last_len = line.text.len();
        for pos in std::iter::once(&mut cursor.position).chain(cursor.selection.iter_mut()) {
            if pos.line == i {
                pos.column = pos.column.saturating_sub(removed) + prefix.len();
            }
        }
    }
    content.move_to(Cursor {
        position: Position {
            line: last,
            column: last_len,
        },
        selection: Some(Position {
            line: first,
            column: 0,
        }),
    });
    content.perform(Action::Edit(Edit::Paste(block.into())));
    content.move_to(cursor);
}
