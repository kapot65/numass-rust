use super::{Action, Answer, Assist, Query, ScriptContent, popup};
use iced::widget::text_editor;

pub(super) fn binding(press: text_editor::KeyPress) -> Option<text_editor::Binding<Action>> {
    use iced::keyboard::{Key, key::Named};
    if matches!(press.status, text_editor::Status::Focused { .. })
        && press.modifiers.control()
        && matches!(press.key, Key::Named(Named::Space))
    {
        return Some(text_editor::Binding::Custom(Action::Request(
            Query::Complete,
        )));
    }
    if matches!(press.status, text_editor::Status::Focused { .. })
        && press.key == Key::Named(Named::Tab)
        && (press.modifiers.is_empty() || press.modifiers == iced::keyboard::Modifiers::SHIFT)
    {
        let edit = if press.modifiers.shift() {
            text_editor::Edit::Unindent
        } else {
            text_editor::Edit::Indent
        };
        return Some(text_editor::Binding::Custom(Action::Edit(
            text_editor::Action::Edit(edit),
        )));
    }
    text_editor::Binding::from_key_press(press)
}

impl Assist {
    pub(super) fn matches(
        &self,
    ) -> impl Iterator<Item = (usize, &numass_viewer_api::luau::Suggestion)> {
        let (items, prefix) = match (&self.answer, &self.completion) {
            (Some(Answer::Completions(items)), Some(menu)) => {
                (items.as_slice(), menu.prefix.as_str())
            }
            _ => (&[][..], ""),
        };
        items
            .iter()
            .enumerate()
            .filter(move |(_, item)| item.label.starts_with(prefix))
    }

    pub(super) fn binding(
        &self,
        press: text_editor::KeyPress,
    ) -> Option<text_editor::Binding<Action>> {
        use iced::keyboard::{Key, key::Named};
        if !matches!(press.status, text_editor::Status::Focused { .. })
            || !press.modifiers.is_empty()
        {
            return binding(press);
        }
        let custom = |action| Some(text_editor::Binding::Custom(action));
        match press.key {
            Key::Named(Named::F12) => return custom(Action::Request(Query::Definition)),
            Key::Named(Named::Escape)
                if self.hints.signature.is_some() || self.completion.is_some() =>
            {
                return custom(Action::Dismiss);
            }
            _ => {}
        }
        if let Some(menu) = &self.completion
            && let Some((index, _)) = self.matches().nth(menu.selected)
        {
            match press.key {
                Key::Named(Named::ArrowDown) => {
                    return custom(Action::Navigate(self.ticket, true));
                }
                Key::Named(Named::ArrowUp) => {
                    return custom(Action::Navigate(self.ticket, false));
                }
                Key::Named(Named::Enter | Named::Tab) => {
                    return custom(Action::Choose(self.ticket, index));
                }
                _ => {}
            }
        }
        binding(press)
    }

    pub(super) fn wrap<'a>(
        &'a self,
        id: usize,
        content: &'a ScriptContent,
        editor: iced::Element<'a, Action>,
    ) -> iced::Element<'a, Action> {
        use iced::widget::{button, column, container, text};
        let menu = self.completion.as_ref().and_then(|state| {
            let count = self.matches().count();
            if count == 0 {
                return None;
            }
            const PAGE: usize = 6;
            let first = state.selected.saturating_sub(PAGE - 1);
            let mut list = column![];
            for (row, (index, item)) in self.matches().enumerate().skip(first).take(PAGE) {
                let label = super::code_text(&item.label).wrapping(text::Wrapping::None);
                list = list.push(
                    button(label)
                        .width(iced::Fill)
                        .padding([3, 7])
                        .style(if row == state.selected {
                            button::primary
                        } else {
                            button::text
                        })
                        .on_press(Action::Choose(self.ticket, index)),
                );
            }
            if count > PAGE {
                list =
                    list.push(text(format!("  ↑ ↓   {} / {count}", state.selected + 1)).size(11));
            }
            let (_, selected) = self.matches().nth(state.selected)?;
            let mut panel = iced::widget::row![list.width(190)].spacing(6);
            if !selected.detail.is_empty() || !selected.documentation.is_empty() {
                let mut info = column![].spacing(6).padding(6);
                if !selected.detail.is_empty() {
                    info = info.push(
                        super::code_text(format!("{}: {}", selected.label, selected.detail))
                            .wrapping(text::Wrapping::WordOrGlyph),
                    );
                }
                if !selected.documentation.is_empty() {
                    info = info.push(
                        text(selected.documentation.as_str())
                            .size(13)
                            .wrapping(text::Wrapping::WordOrGlyph),
                    );
                }
                panel = panel.push(
                    container(iced::widget::scrollable(info.width(iced::Fill)))
                        .width(320)
                        .max_height(180)
                        .style(container::rounded_box),
                );
            }
            Some(
                container(panel)
                    .padding(3)
                    .style(container::bordered_box)
                    .into(),
            )
        });
        let dismiss = self.completion.as_ref().map(|_| Action::Dismiss);
        let menu = match (self.hints.view(), menu) {
            (Some(signature), Some(list)) => Some(column![signature, list].spacing(2).into()),
            (signature, list) => list.or(signature),
        };
        popup::wrap(id, content, editor, menu, dismiss, self)
    }

    pub(super) fn view(&self) -> iced::Element<'_, Action> {
        let status = match &self.answer {
            Some(Answer::Info(info)) => info.as_str(),
            Some(Answer::Busy) => "Luau LSP busy; try again",
            Some(Answer::Completions(items)) if items.is_empty() => "No completions here",
            _ => "Ctrl+Space · Complete     F12 · Go to definition",
        };
        iced::widget::text(status).size(12).into()
    }

    pub(super) fn refine(&mut self, action: &text_editor::Action) -> bool {
        use text_editor::{Action::Edit, Edit::*};
        let Some(menu) = &mut self.completion else {
            return false;
        };
        match action {
            Edit(Insert(c)) if c.is_ascii_alphanumeric() || *c == '_' => {
                menu.prefix.push(*c);
                menu.added += 1;
            }
            Edit(Backspace) if menu.added > 0 => {
                menu.prefix.pop();
                menu.added -= 1;
            }
            _ => return false,
        }
        menu.selected = 0;
        true
    }

    pub(super) fn dismiss(&mut self) {
        self.hover = None;
        self.completion = None;
        self.ticket = 0;
        self.answer = None;
    }

    pub(super) fn changed(&mut self, edit: bool, filtering: bool) {
        if !filtering {
            self.dismiss();
        }
        self.hints.changed(edit, iced::time::Instant::now());
    }
}
