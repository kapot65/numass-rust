use super::{Event, Source};
use iced::futures::channel::mpsc::UnboundedSender;
use numass_processing::{limits, preprocess::TimestampParams, storage};
use numass_viewer_core::inspection::Inspection;
use std::{io::Read, path::PathBuf};
use tokio::sync::mpsc;

pub(super) struct Session {
    requests: mpsc::Sender<usize>,
    task: tokio::task::JoinHandle<()>,
}

impl Session {
    pub(super) fn open(
        source: Source,
        path: PathBuf,
        timestamps: TimestampParams,
        output: UnboundedSender<Event>,
    ) -> Self {
        let (tx, mut requests) = mpsc::channel(1);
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
                let point = Inspection::open(meta, point, timestamps)?;
                let mut index = 0;
                while !requests.is_closed() {
                    send(Event::Frame(Box::new(point.frame(index)?)))?;
                    let Some(next) = requests.blocking_recv() else {
                        break;
                    };
                    index = next;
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

    pub(super) fn request(&self, index: usize) -> Result<(), String> {
        self.requests
            .try_send(index)
            .map_err(|e| format!("Cannot request frame: {e}"))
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
    requests: &'a mpsc::Receiver<usize>,
}

impl Read for Cancellable<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.requests.is_closed() {
            return Err(std::io::Error::other("Inspection closed"));
        }
        self.reader.read(buffer)
    }
}
