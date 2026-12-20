//! Luau draft editor. The caller owns the source and routes actions by document ID.
//! A single client serves all documents; request tickets reject stale replies.
mod assist;
#[cfg(not(target_arch = "wasm32"))]
mod client;
#[cfg(target_arch = "wasm32")]
#[path = "luau/web.rs"]
mod client;
mod content;
mod highlight;
#[cfg(test)]
mod highlight_tests;
mod hints;
mod hover;
mod indent;
mod popup;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
mod update;

pub(super) use client::Client;
use content::ScriptContent;
use iced::{
    Element, Fill, Font,
    widget::{button, column, container, row, scrollable, text, text_editor},
};
use numass_processing::script::typecheck_script;
use numass_viewer_api::luau::{Answer, Caret, Query};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone)]
pub enum Action {
    Expand,
    Collapse,
    Request(Query),
    Edit(text_editor::Action),
    Check,
    Due(Query, u64),
    DefinitionAt(text_editor::Position),
    Explain(usize, iced::Point),
    HoverAt(text_editor::Position, iced::Point),
    Leave,
    Received(u64, Answer),
    Choose(u64, usize),
    Navigate(u64, bool),
    Dismiss,
}

impl Client {
    fn request(
        &mut self,
        id: usize,
        ticket: u64,
        query: Query,
        text: &str,
        at: text_editor::Position,
    ) -> iced::Task<Action> {
        use numass_viewer_api::luau::MAX_BYTES;
        if text.len() > MAX_BYTES {
            let error = format!("Luau LSP: script exceeds {} KiB", MAX_BYTES / 1024);
            return iced::Task::done(Action::Received(ticket, Answer::Info(error)));
        }
        self.send(id, query, text, caret(at))
            .map(move |answer| Action::Received(ticket, answer))
    }
}

// WASM has no system monospace font. Basic shaping skips font fallback for ASCII.
fn code_text<'a>(label: impl Into<std::borrow::Cow<'a, str>>) -> iced::widget::Text<'a> {
    text(label.into())
        .font(Font::MONOSPACE)
        .shaping(text::Shaping::Advanced)
        .size(13)
}

fn caret(at: text_editor::Position) -> Caret {
    Caret {
        line: at.line,
        column: at.column,
    }
}

// Requests within one document can finish out of order.
fn next_ticket() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn position(at: Caret) -> text_editor::Position {
    text_editor::Position {
        line: at.line,
        column: at.column,
    }
}

#[derive(Default)]
struct Assist {
    ticket: u64,
    answer: Option<Answer>,
    completion: Option<Completion>,
    hover: Option<hover::Tip>,
    hints: hints::Hints,
}

#[derive(Default)]
struct Completion {
    prefix: String,
    added: usize,
    selected: usize,
    automatic: bool,
}

pub(super) struct Editor {
    content: ScriptContent,
    assist: Assist,
    diagnostic: Option<Result<(), String>>,
}

impl Editor {
    pub fn new(source: &str) -> Self {
        Self {
            content: ScriptContent::new(source),
            diagnostic: None,
            assist: Default::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn diagnostic(&self) -> Option<Result<(), String>> {
        self.diagnostic.clone()
    }

    fn edit(&mut self, source: &mut String, action: text_editor::Action) -> bool {
        let edit = action.is_edit();
        let clicked = matches!(action, text_editor::Action::Click(_));
        let before = self.content.cursor();
        let filtering = before.selection.is_none() && self.assist.refine(&action);
        match action {
            text_editor::Action::Edit(text_editor::Edit::Indent) => {
                indent::apply(&mut self.content, false)
            }
            text_editor::Action::Edit(text_editor::Edit::Unindent) => {
                indent::apply(&mut self.content, true)
            }
            _ => self.content.perform(action),
        }
        let updated = edit
            .then(|| self.content.text())
            .filter(|text| text != source);
        let changed = updated.is_some();
        if let Some(text) = updated {
            *source = text;
            self.diagnostic = None;
        }
        if edit || before != self.content.cursor() || clicked {
            self.assist.changed(changed, filtering);
        }
        changed
    }

    fn member_access(&self) -> bool {
        use iced::advanced::text::Highlighter;
        let at = self.content.cursor().position;
        let Some(line) = self.content.line(at.line) else {
            return false;
        };
        let Some(before) = line.text.get(..at.column).and_then(|s| s.strip_suffix('.')) else {
            return false;
        };
        if !before.ends_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | ')' | ']')) {
            return false;
        }
        let mut lexer = highlight::Luau::new(&());
        for previous in self.content.lines().take(at.line) {
            lexer.highlight_line(&previous.text).for_each(drop);
        }
        !lexer.highlight_line(&line.text).any(|(range, kind)| {
            range.contains(&before.len())
                && matches!(
                    kind,
                    highlight::Kind::Comment | highlight::Kind::String | highlight::Kind::Number
                )
        })
    }

    pub fn view(&self, id: usize, expanded: bool) -> Element<'_, Action> {
        let (label, toggle) = if expanded {
            ("Collapse", Action::Collapse)
        } else {
            ("Expand", Action::Expand)
        };
        let input = text_editor(&self.content)
            .font(Font::MONOSPACE)
            .size(content::SIZE)
            .padding(content::PADDING)
            .height(if expanded { Fill } else { 160.into() })
            .wrapping(text::Wrapping::WordOrGlyph)
            .on_action(Action::Edit)
            .highlight_with::<highlight::Luau>((), highlight::format)
            .key_binding(|press| self.assist.binding(press));
        let mut panel = column![
            text("Luau: return function(frame, trace) to edit each frame in place.").size(12),
            self.assist.wrap(id, &self.content, input.into()),
            row![
                button(text("Check Luau").size(13)).on_press(Action::Check),
                button(text(label).size(13)).on_press(toggle),
            ]
            .spacing(6),
        ]
        .spacing(5);
        let mut status = column![self.assist.view()].spacing(5);
        if let Some(result) = &self.diagnostic {
            status = status.push(
                text(match result {
                    Ok(()) => "Type check passed",
                    Err(error) => error.as_str(),
                })
                .size(13),
            );
        }
        if expanded {
            panel = panel.push(container(scrollable(status)).max_height(100));
        } else {
            panel = panel.push(status);
        }
        panel.into()
    }
}

pub(super) fn check(source: &str) -> Result<(), String> {
    if source.trim().is_empty() {
        return Err("Provide a function that accepts a frame".into());
    }
    typecheck_script(source)
}
