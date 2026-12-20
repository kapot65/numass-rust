use super::{Message, Parameters};
use iced::{
    Element, Fill, Font,
    widget::{button, column, row, scrollable, text, text_editor},
};
use numass_processing::viewer::ViewerState;
use std::cell::OnceCell;

pub(super) struct JsonDraft {
    content: text_editor::Content,
    parsed: OnceCell<Result<ViewerState, String>>,
}

impl JsonDraft {
    pub fn new(source: &str) -> Self {
        Self {
            content: text_editor::Content::with_text(source),
            parsed: OnceCell::new(),
        }
    }

    pub fn perform(&mut self, action: text_editor::Action) {
        if action.is_edit() {
            self.parsed.take();
        }
        self.content.perform(action);
    }

    pub fn parsed(&self) -> &Result<ViewerState, String> {
        self.parsed.get_or_init(|| {
            serde_json::from_str(&self.content.text()).map_err(|e| format!("Settings JSON: {e}"))
        })
    }
}

impl Parameters {
    /// A bounded settings pane shared by batch and inspection. Only the inline form scrolls.
    pub fn panel(&self) -> Element<'_, Message> {
        if self.json.is_none()
            && let Some(id) = self.expanded_script
            && let Some(row) = self.steps.iter().find(|row| row.id == id)
            && let Some(script) = &row.script
        {
            return script
                .view(id, true)
                .map(move |action| Message::Luau(id, action));
        }
        scrollable(self.view()).width(Fill).height(Fill).into()
    }

    pub fn view(&self) -> Element<'_, Message> {
        let mut panel = if let Some(json) = &self.json {
            column![
                text("Advanced settings").size(16),
                text("Apply uses this JSON. Return to fields to keep editing with controls.")
                    .size(13),
                text_editor(&json.content)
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
