//! One executor and one event stream per open point. Dropping the session
//! stops its worker. Navigation, projection and hover each have one slot.
use crate::source::Source;
use iced::{Task, futures::channel::mpsc};
use numass_processing::{preprocess::TimestampParams, viewer::ViewerState};
use std::{ops::Range, path::PathBuf};

mod protocol;
use protocol::Command;
pub use protocol::Event;

#[cfg(not(target_arch = "wasm32"))]
mod native;

#[cfg(not(target_arch = "wasm32"))]
use native as backend;
#[cfg(target_arch = "wasm32")]
use web as backend;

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

    pub fn locate(&self, origin: u64) -> Result<(), String> {
        self.worker.send(Command::Locate(origin))
    }

    pub fn thumbnail(&self, revision: u64, index: usize) -> Result<(), String> {
        self.worker.send(Command::Thumbnail { revision, index })
    }

    pub fn timeline(
        &self,
        revision: u64,
        query: numass_viewer_core::inspection::timeline::TimelineQuery,
    ) -> Result<(), String> {
        self.worker.send(Command::Timeline { revision, query })
    }

    pub fn request(&self, index: usize) -> Result<(), String> {
        self.worker.send(Command::Frame(index))
    }

    pub fn preview(
        &self,
        revision: u64,
        index: usize,
        draft: &ViewerState,
        run_luau: bool,
    ) -> Result<(), String> {
        self.worker.send(Command::Preview {
            revision,
            index,
            draft: Box::new(draft.clone()),
            run_luau,
        })
    }

    pub fn process(&self, settings: &ViewerState) -> Result<(), String> {
        self.worker
            .send(Command::Process(Box::new(settings.clone())))
    }

    pub fn select(&self, band: Option<Range<f32>>) -> Result<(), String> {
        self.worker.send(Command::Select(band))
    }
}

#[cfg(target_arch = "wasm32")]
mod web;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[tokio::test]
async fn processing_failure_keeps_the_prepared_point_for_explicit_requests() {
    use iced::futures::StreamExt;
    use iced_runtime::{Action, task::into_stream};
    use numass_processing::postprocess::PostProcessStep;

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../numass-processing/resources/test/p1(10s)(HV1=5000)+overflow.df");
    let (session, task) =
        Session::open(Source::default(), path, TimestampParams::default()).unwrap();
    let mut events = into_stream(task).unwrap();
    assert!(matches!(
        events.next().await,
        Some(Action::Output(Event::Decode))
    ));
    assert!(matches!(
        events.next().await,
        Some(Action::Output(Event::Prepare))
    ));
    assert!(matches!(
        events.next().await,
        Some(Action::Output(Event::Ready(31)))
    ));

    let mut settings = ViewerState::default();
    settings
        .post_process
        .steps
        .push(PostProcessStep::SuppressBelowAmplitude {
            threshold: f32::NAN,
        });
    session.process(&settings).unwrap();
    assert!(matches!(
        events.next().await,
        Some(Action::Output(Event::Processed(Err(_))))
    ));
    session.request(30).unwrap();
    assert!(
        matches!(events.next().await, Some(Action::Output(Event::Frame(frame))) if frame.index == 30)
    );

    session.process(&ViewerState::default()).unwrap();
    assert!(matches!(
        events.next().await,
        Some(Action::Output(Event::Processed(Ok(_))))
    ));
    session.select(Some(0.0..0.0)).unwrap();
    assert!(
        matches!(events.next().await, Some(Action::Output(Event::Selected(s))) if s.events == 0 && s.frames.is_empty())
    );
}
