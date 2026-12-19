use super::Event;
use gloo_timers::callback::Timeout;
use iced::futures::channel::mpsc::UnboundedSender;
use numass_processing::preprocess::TimestampParams;
use std::path::PathBuf;
use wasm_bindgen::prelude::*;
use web_sys::{ErrorEvent, MessageEvent, Worker};

pub(super) struct Session {
    worker: Worker,
    _message: Closure<dyn FnMut(MessageEvent)>,
    _error: Closure<dyn FnMut(web_sys::Event)>,
}

impl Session {
    pub(super) fn open(
        path: PathBuf,
        timestamps: TimestampParams,
        output: UnboundedSender<Event>,
    ) -> Result<Self, String> {
        let request = serde_json::to_string(&(path, timestamps)).map_err(|e| e.to_string())?;
        let worker = Worker::new("./inspection-bootstrap.js").map_err(|e| {
            let reason = format!("Cannot start inspection worker: {e:?}");
            fail(&output, reason.clone());
            reason
        })?;

        let timeout_output = output.clone();
        let mut startup = Some(Timeout::new(60_000, move || {
            fail(
                &timeout_output,
                "Inspection worker startup timed out".into(),
            );
        }));
        let messages = output.clone();
        let message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
            // The first Download arrives before Fetch, so slow files have no startup deadline.
            startup.take();
            match decode(event.data()) {
                Ok(event) => {
                    let _ = messages.unbounded_send(event);
                }
                Err(reason) => fail(&messages, reason),
            }
        });
        let errors = output.clone();
        let error = Closure::<dyn FnMut(web_sys::Event)>::new(move |event: web_sys::Event| {
            event.prevent_default();
            let reason = event
                .dyn_ref::<ErrorEvent>()
                .map(|e| e.message())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| event.type_());
            fail(&errors, format!("Inspection worker: {reason}"));
        });
        worker.set_onmessage(Some(message.as_ref().unchecked_ref()));
        worker.set_onerror(Some(error.as_ref().unchecked_ref()));
        worker.set_onmessageerror(Some(error.as_ref().unchecked_ref()));
        let session = Self {
            worker,
            _message: message,
            _error: error,
        };
        session.worker.post_message(&request.into()).map_err(|e| {
            let reason = format!("Cannot open point in worker: {e:?}");
            fail(&output, reason.clone());
            reason
        })?;
        Ok(session)
    }

    pub(super) fn request(&self, index: usize) -> Result<(), String> {
        self.worker
            .post_message(&JsValue::from_f64(index as f64))
            .map_err(|e| format!("Cannot request frame {index}: {e:?}"))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.worker.set_onmessage(None);
        self.worker.set_onmessageerror(None);
        self.worker.set_onerror(None);
        self.worker.terminate();
    }
}

fn fail(output: &UnboundedSender<Event>, reason: String) {
    let _ = output.unbounded_send(Event::Failed(reason));
    output.close_channel();
}

fn decode(data: JsValue) -> Result<Event, String> {
    #[derive(serde::Deserialize)]
    enum Status {
        Download { received: u64, total: Option<u64> },
        Decode,
        Prepare,
        Failed(String),
    }

    if let Some(text) = data.as_string() {
        return match serde_json::from_str(&text)
            .map_err(|e| format!("Invalid worker status: {e}"))?
        {
            Status::Download { received, total } => Ok(Event::Download { received, total }),
            Status::Decode => Ok(Event::Decode),
            Status::Prepare => Ok(Event::Prepare),
            Status::Failed(reason) => Err(reason),
        };
    }
    let frame = data
        .dyn_into::<js_sys::Uint8Array>()
        .map_err(|_| "Invalid worker reply")?;
    rmp_serde::from_slice(&frame.to_vec())
        .map(Event::Frame)
        .map_err(|e| format!("Invalid worker frame: {e}"))
}
