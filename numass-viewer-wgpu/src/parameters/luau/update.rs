use super::{
    Action, Answer, Client, Completion, Editor, Query, caret, hover, next_ticket, position,
};
use iced::{Task, widget::text_editor};

impl Editor {
    pub fn update(
        &mut self,
        id: usize,
        source: &mut String,
        action: Action,
        client: &mut Client,
    ) -> (Task<Action>, bool) {
        let assist = &mut self.assist;
        match action {
            Action::Edit(input) => {
                let dot = matches!(
                    input,
                    text_editor::Action::Edit(text_editor::Edit::Insert('.'))
                );
                let changed = self.edit(source, input);
                let task = if changed && dot && self.member_access() {
                    self.request(id, source, client, Query::Complete, true)
                } else {
                    Task::none()
                };
                return (task, changed);
            }
            Action::Check => {
                self.diagnostic = Some(super::check(source));
            }

            Action::Due(query, ticket) if assist.hints.start(query, ticket) => {
                let at = self.content.cursor().position;
                if matches!(query, Query::Signature)
                    && !numass_viewer_api::luau::in_arguments(source, caret(at))
                {
                    assist.hints.hide_signature();
                    return (Task::none(), false);
                }
                return (client.request(id, ticket, query, source, at), false);
            }
            Action::DefinitionAt(at) => {
                assist.dismiss();
                assist.ticket = next_ticket();
                return (
                    client.request(id, assist.ticket, Query::Definition, source, at),
                    false,
                );
            }
            Action::Explain(index, point) => {
                if let Some(d) = assist.hints.diagnostics.get(index) {
                    assist.hover = Some(hover::Tip {
                        ticket: next_ticket(),
                        point,
                        text: Some(d.message.clone()),
                    });
                }
            }
            Action::HoverAt(at, point) if assist.completion.is_none() => {
                let ticket = next_ticket();
                assist.hover = Some(hover::Tip {
                    ticket,
                    point,
                    text: None,
                });
                return (client.request(id, ticket, Query::Hover, source, at), false);
            }
            Action::Leave => assist.hover = None,
            Action::Request(query) => {
                return (self.request(id, source, client, query, false), false);
            }
            Action::Received(ticket, answer) => self.receive(ticket, answer),
            Action::Choose(ticket, index) if ticket == assist.ticket => {
                if let Some(Answer::Completions(items)) = &assist.answer
                    && let Some(item) = items.get(index)
                {
                    let mut to = position(item.to);
                    if let Some(menu) = &assist.completion {
                        if !item.label.starts_with(&menu.prefix) {
                            return (Task::none(), false);
                        }
                        to.column += menu.added;
                    }
                    self.content.move_to(text_editor::Cursor {
                        position: to,
                        selection: Some(position(item.from)),
                    });
                    let paste = text_editor::Edit::Paste(item.insert.clone().into());
                    return (
                        Task::none(),
                        self.edit(source, text_editor::Action::Edit(paste)),
                    );
                }
            }
            Action::Navigate(ticket, down) if ticket == assist.ticket => {
                let count = assist.matches().count();
                if count > 0
                    && let Some(menu) = &mut assist.completion
                {
                    menu.selected = (menu.selected + if down { 1 } else { count - 1 }) % count;
                }
            }
            Action::Dismiss => {
                if assist.completion.is_none() {
                    assist.hints.hide_signature();
                }
                assist.dismiss();
            }
            _ => {}
        }
        (Task::none(), false)
    }

    fn request(
        &mut self,
        id: usize,
        source: &str,
        client: &mut Client,
        query: Query,
        automatic: bool,
    ) -> Task<Action> {
        let assist = &mut self.assist;
        assist.hover = None;
        assist.ticket = next_ticket();
        assist.answer = None;
        let at = self.content.cursor().position;
        assist.completion = matches!(query, Query::Complete).then(|| {
            let line = self.content.line(at.line).unwrap();
            let before = &line.text[..at.column];
            let prefix = before
                .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
                .unwrap_or_default();
            Completion {
                prefix: prefix.into(),
                automatic,
                ..Completion::default()
            }
        });
        client.request(id, assist.ticket, query, source, at)
    }

    fn receive(&mut self, ticket: u64, answer: Answer) {
        let assist = &mut self.assist;
        if let Some(tip) = &mut assist.hover
            && tip.ticket == ticket
            && let Answer::Info(info) = answer
        {
            tip.receive(info);
            return;
        }
        if ticket != assist.ticket {
            assist.hints.receive(ticket, answer);
            return;
        }
        if let Answer::Locations(items) = answer {
            if let Some((at, _)) = items.first() {
                // Iced's move_to(None) does not clear a previous selection.
                if self.content.cursor().selection.is_some() {
                    self.content
                        .perform(text_editor::Action::Move(text_editor::Motion::Left));
                }
                self.content.move_to(text_editor::Cursor {
                    position: position(*at),
                    selection: None,
                });
                assist.hints.hide_signature();
            }
            assist.dismiss();
            return;
        }
        if !matches!(&answer, Answer::Completions(items) if !items.is_empty())
            && assist.completion.take().is_some_and(|c| c.automatic)
        {
            assist.dismiss();
        } else {
            assist.answer = Some(answer);
        }
    }
}
