use super::{Command, Event, Source};
use iced::futures::channel::mpsc::UnboundedSender;
use numass_processing::{limits, preprocess::TimestampParams, storage};
use numass_viewer_core::inspection::Inspection;
use std::{io::Read, path::PathBuf};
use tokio::sync::mpsc;

pub(super) struct Session {
    requests: mpsc::Sender<Command>,
    task: tokio::task::JoinHandle<()>,
}

impl Session {
    pub(super) fn open(
        source: Source,
        path: PathBuf,
        timestamps: TimestampParams,
        output: UnboundedSender<Event>,
    ) -> Self {
        // At most one command each for navigation, projection and hover.
        let (tx, mut requests) = mpsc::channel(3);
        let task = tokio::spawn(async move {
            let slot = limits::acquire().await;
            let replies = output.clone();
            let result = tokio::task::spawn_blocking(move || -> Result<(), String> {
                let _slot = slot;
                let send = |event| {
                    replies
                        .unbounded_send(event)
                        .map_err(|_| "Inspection closed")
                };
                send(Event::Decode)?;
                let reader = Cancellable {
                    reader: source.reader(path)?,
                    requests: &requests,
                };
                let (meta, point) = storage::read_acquired_point(reader)
                    .map_err(|e| e.to_string())?
                    .ok_or("Not an AcquirePoint file")?;
                if requests.is_closed() {
                    return Ok(());
                }
                send(Event::Prepare)?;
                let mut point = Inspection::open(meta, point, timestamps)?;
                send(Event::Ready(point.count()))?;
                while let Some(command) = requests.blocking_recv() {
                    if requests.is_closed() {
                        break;
                    }
                    send(command.execute(&mut point)?)?;
                }
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(std::convert::identity);
            if let Err(error) = result {
                let _ = output.unbounded_send(Event::Failed(error));
            }
        });
        Self { requests: tx, task }
    }

    pub(super) fn send(&self, command: Command) -> Result<(), String> {
        self.requests
            .try_send(command)
            .map_err(|e| format!("Cannot send inspection command: {e}"))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Cancels a pending slot acquisition. Closing the sender also wakes
        // the blocking worker, whose slot must live until it drops the point.
        self.task.abort();
    }
}

struct Cancellable<'a> {
    reader: Box<dyn Read + Unpin>,
    requests: &'a mpsc::Receiver<Command>,
}

impl Read for Cancellable<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.requests.is_closed() {
            return Err(std::io::Error::other("Inspection closed"));
        }
        self.reader.read(buffer)
    }
}
