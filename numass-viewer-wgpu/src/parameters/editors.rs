use iced::{
    Element, Font,
    widget::{button, checkbox, column, row, text, text_editor},
};

use super::{Message, Parameters};

fn editor(
    content: &text_editor::Content,
    height: u32,
    on_action: fn(text_editor::Action) -> Message,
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
    pub(super) fn script_view(&self) -> Element<'_, Message> {
        let enabled = checkbox(self.script_enabled)
            .label("Append Luau step")
            .size(16)
            .text_size(14)
            .on_toggle(Message::EnableScript);
        if !self.script_enabled {
            return enabled.into();
        }
        let mut panel = column![
            enabled,
            editor(&self.script, 145, Message::Script),
            button(text("Check Luau").size(13)).on_press(Message::CheckScript),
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
