//! Advisory, explicit native queries only. No script is sent during editing or Apply.
mod client;
mod document;
mod server;
#[cfg(test)]
mod tests;

use super::{Message, Parameters, PreprocessStep};
pub(super) use client::Client;
use iced::{Task, widget::text_editor};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, Copy)]
pub enum Query {
    Complete,
    Hover,
    Signature,
    Definition,
    Diagnostics,
}
#[derive(Debug, Clone)]
pub enum Action {
    Request(Query),
    Received(u64, Answer),
    Choose(u64, usize),
    Dismiss,
}
#[derive(Debug, Clone)]
pub enum Answer {
    Info(String),
    Completions(Vec<document::Suggestion>),
    Locations(Vec<(text_editor::Position, String)>),
}

#[derive(Default)]
pub(super) struct Assist {
    ticket: u64,
    answer: Option<Answer>,
}

pub(super) fn binding(
    id: usize,
    press: text_editor::KeyPress,
) -> Option<text_editor::Binding<Message>> {
    use iced::keyboard::{Key, key::Named};
    if matches!(press.status, text_editor::Status::Focused { .. })
        && press.modifiers.control()
        && matches!(press.key, Key::Named(Named::Space))
    {
        return Some(text_editor::Binding::Custom(Message::Luau(
            id,
            Action::Request(Query::Complete),
        )));
    }
    text_editor::Binding::from_key_press(press)
}

impl Assist {
    pub(super) fn view(&self, id: usize) -> iced::Element<'_, Message> {
        use iced::widget::{button, column, row, text};
        let request = |label: &'static str, query| {
            button(text(label).size(12))
                .padding([3, 5])
                .on_press(Message::Luau(id, Action::Request(query)))
        };
        let mut panel = column![
            row![
                request("Complete (Ctrl+Space)", Query::Complete),
                request("Hover", Query::Hover),
            ]
            .spacing(4),
            row![
                request("Signature", Query::Signature),
                request("Definition", Query::Definition),
                request("Diagnostics", Query::Diagnostics),
            ]
            .spacing(4)
        ]
        .spacing(3);
        if self.ticket == 0 {
            return panel.into();
        }
        panel = panel.push(
            button(text("Dismiss LSP").size(12))
                .style(button::secondary)
                .on_press(Message::Luau(id, Action::Dismiss)),
        );
        let choice = |index, label: String| {
            button(text(label).size(12))
                .padding([3, 5])
                .style(button::secondary)
                .on_press(Message::Luau(id, Action::Choose(self.ticket, index)))
        };
        match &self.answer {
            None => panel.push(text("Waiting for luau-lsp…").size(12)),
            Some(Answer::Info(info)) => panel.push(text(info.as_str()).size(12)),

            Some(Answer::Completions(items)) if items.is_empty() => {
                panel.push(text("No completions here").size(12))
            }
            Some(Answer::Completions(items)) => {
                for (i, item) in items.iter().enumerate() {
                    panel = panel.push(choice(i, item.label.clone()));
                }
                panel
            }
            Some(Answer::Locations(items)) if items.is_empty() => {
                panel.push(text("No LSP diagnostics").size(12))
            }
            Some(Answer::Locations(items)) => {
                for (i, (at, message)) in items.iter().enumerate() {
                    panel = panel.push(choice(i, format!("Line {}: {message}", at.line + 1)));
                }
                panel
            }
        }
        .into()
    }

    pub(super) fn invalidate(&mut self, edit: bool) {
        if edit || !matches!(self.answer, Some(Answer::Locations(_))) {
            *self = Self::default();
        }
    }
}

impl Parameters {
    pub(super) fn update_luau(&mut self, id: usize, action: Action) -> Task<Message> {
        let Some(row) = self.steps.iter_mut().find(|row| row.id == id) else {
            return Task::none();
        };
        let (Some(script), PreprocessStep::Script { source }) = (&mut row.script, &mut row.step)
        else {
            return Task::none();
        };
        let assist = &mut script.assist;
        match action {
            Action::Request(query) => {
                // IDs of rows can be reused after JSON import. Tickets must not be.
                static NEXT: AtomicU64 = AtomicU64::new(1);
                assist.ticket = NEXT.fetch_add(1, Ordering::Relaxed);
                assist.answer = None;
                return self.luau.request(
                    id,
                    assist.ticket,
                    query,
                    source,
                    script.content.cursor().position,
                );
            }
            Action::Received(ticket, answer) if ticket == assist.ticket => {
                assist.answer = Some(answer)
            }
            Action::Choose(ticket, index) if ticket == assist.ticket => match &assist.answer {
                Some(Answer::Completions(items)) => {
                    if let Some(item) = items.get(index) {
                        item.apply(&mut script.content);
                        *source = script.content.text();
                        script.diagnostic = None;
                        assist.invalidate(true);
                    }
                }
                Some(Answer::Locations(items)) => {
                    if let Some((position, _)) = items.get(index) {
                        script.content.move_to(text_editor::Cursor {
                            position: *position,
                            selection: None,
                        });
                    }
                }
                _ => {}
            },
            Action::Dismiss => assist.invalidate(true),
            _ => {}
        }
        Task::none()
    }
}
