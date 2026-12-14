use iced::{
    Element, Font,
    widget::{button, column, row, text, text_editor},
};

use super::{Message, Parameters, StepAction};

fn editor(
    content: &text_editor::Content,
    height: u32,
    on_action: impl Fn(text_editor::Action) -> Message + 'static,
) -> Element<'_, Message> {
    text_editor(content)
        .font(Font::MONOSPACE)
        .size(13)
        .height(height)
        .wrapping(text::Wrapping::WordOrGlyph)
        .on_action(on_action)
        .into()
}

impl Parameters {
    pub fn view(&self) -> Element<'_, Message> {
        let mut panel = if let Some(json) = &self.json {
            column![
                text("Advanced settings").size(16),
                text("Apply uses this JSON. Return to fields to keep editing with controls.")
                    .size(13),
                editor(json, 370, Message::Json),
                row![
                    button(text("Use in fields").size(13)).on_press(Message::UseJson),
                    button(text("Discard edits").size(13)).on_press(Message::CancelJson),
                ]
                .spacing(6),
            ]
        } else {
            column![
                self.fields_view(),
                button(text("Advanced: edit JSON").size(13)).on_press(Message::OpenJson),
            ]
        }
        .spacing(10);
        if let Some(error) = &self.json_error {
            panel = panel.push(text(error.as_str()).size(13));
        }
        panel.into()
    }
}

pub(super) struct ScriptEditor {
    content: text_editor::Content,
    pub diagnostic: Option<Result<(), String>>,
}

impl ScriptEditor {
    pub fn new(source: &str) -> Self {
        Self {
            content: text_editor::Content::with_text(source),
            diagnostic: None,
        }
    }

    pub fn update(&mut self, source: &mut String, action: StepAction) {
        match action {
            StepAction::Script(action) => {
                let edit = action.is_edit();
                self.content.perform(action);
                if edit {
                    *source = self.content.text();
                    self.diagnostic = None;
                }
            }
            StepAction::Check => self.diagnostic = Some(super::check_script(source)),
            _ => {}
        }
    }

    pub fn view(&self, id: usize) -> Element<'_, Message> {
        let mut panel = column![
            text("Luau: return function(frame, trace) to edit each frame in place.").size(12),
            editor(&self.content, 160, move |a| Message::Step(
                id,
                StepAction::Script(a)
            )),
            button(text("Check Luau").size(13)).on_press(Message::Step(id, StepAction::Check)),
        ]
        .spacing(5);
        if let Some(result) = &self.diagnostic {
            panel = panel.push(
                text(match result {
                    Ok(()) => "Type check passed",
                    Err(error) => error.as_str(),
                })
                .size(13),
            );
        }
        panel.into()
    }
}
