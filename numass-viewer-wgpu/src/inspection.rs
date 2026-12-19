//! One executor and one event stream per open point. Dropping the session
//! stops its worker; the GUI only ever receives the requested frame.
use crate::source::Source;
use iced::{Task, futures::channel::mpsc};
use numass_processing::preprocess::TimestampParams;
use numass_viewer_core::inspection::FrameView;
use std::path::PathBuf;

#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(not(target_arch = "wasm32"))]
use native as backend;
#[cfg(target_arch = "wasm32")]
use web as backend;

#[derive(Debug, Clone)]
pub enum Event {
    #[cfg(target_arch = "wasm32")]
    Download {
        received: u64,
        total: Option<u64>,
    },
    Decode,
    Prepare,
    Frame(Box<FrameView>),
    Failed(String),
}

pub struct Session {
    worker: backend::Session,
    _events: iced::task::Handle,
}

impl Session {
    pub fn open(
        source: Source,
        path: PathBuf,
        timestamps: TimestampParams,
    ) -> Result<(Self, Task<Event>), String> {
        let (sender, events) = mpsc::unbounded();
        #[cfg(not(target_arch = "wasm32"))]
        let worker = native::Session::open(source, path, timestamps, sender);
        #[cfg(target_arch = "wasm32")]
        let worker = {
            drop(source);
            web::Session::open(path, timestamps, sender)?
        };
        let (task, handle) = Task::run(events, std::convert::identity).abortable();
        Ok((
            Self {
                worker,
                _events: handle.abort_on_drop(),
            },
            task,
        ))
    }

    pub fn request(&self, index: usize) -> Result<(), String> {
        self.worker.request(index)
    }
}
