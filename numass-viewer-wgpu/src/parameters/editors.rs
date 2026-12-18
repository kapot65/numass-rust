use super::{Message, Parameters};
use iced::{
    Element, Font,
    widget::{button, column, row, text, text_editor},
};
impl Parameters {
    pub fn view(&self) -> Element<'_, Message> {
        let mut panel = if let Some(json) = &self.json {
            column![
                text("Advanced settings").size(16),
                text("Apply uses this JSON. Return to fields to keep editing with controls.")
                    .size(13),
                text_editor(json)
                    .font(Font::MONOSPACE)
                    .size(13)
                    .padding(5)
                    .height(370)
                    .wrapping(text::Wrapping::WordOrGlyph)
                    .on_action(Message::Json),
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
