use super::{Answer, Caret, Query};
use iced::Task;
use numass_viewer_api::remote_luau;

#[derive(Default)]
pub struct Client;

impl Client {
    pub(super) fn send(&mut self, _id: usize, query: Query, text: &str, at: Caret) -> Task<Answer> {
        Task::perform(remote_luau(query, text.to_owned(), at), |result| {
            result.unwrap_or_else(|error| Answer::Info(error.to_string()))
        })
    }
}
