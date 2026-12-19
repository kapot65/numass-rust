use super::{Command, Event, PathBuf, TimestampParams, protocol};
use gloo_timers::callback::Timeout;
use iced::futures::channel::mpsc::UnboundedSender;
use js_sys::Uint8Array;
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
        let request = protocol::encode(&protocol::Open { path, timestamps })?;
        let worker = Worker::new("./inspection-bootstrap.js")
            .map_err(|e| format!("Cannot start inspection worker: {e:?}"))?;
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
            let data = event.data();
            if let Some(error) = data.as_string() {
                fail(&messages, error);
                return;
            }
            let Ok(bytes) = data.dyn_into::<Uint8Array>() else {
                fail(&messages, "Invalid worker reply".into());
                return;
            };
            match protocol::decode(&bytes.to_vec()) {
                Ok(event) => {
                    let _ = messages.unbounded_send(event);
                }
                Err(reason) => fail(&messages, reason),
            }
        });
        let error = Closure::<dyn FnMut(web_sys::Event)>::new(move |event: web_sys::Event| {
            event.prevent_default();
            let reason = event
                .dyn_ref::<ErrorEvent>()
                .map(|e| e.message())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| event.type_());
            fail(&output, format!("Inspection worker: {reason}"));
        });
        worker.set_onmessage(Some(message.as_ref().unchecked_ref()));
        worker.set_onerror(Some(error.as_ref().unchecked_ref()));
        worker.set_onmessageerror(Some(error.as_ref().unchecked_ref()));
        let session = Self {
            worker,
            _message: message,
            _error: error,
        };
        session.post(&request)?;
        Ok(session)
    }

    pub(super) fn send(&self, command: Command) -> Result<(), String> {
        self.post(&protocol::encode(&command)?)
    }

    fn post(&self, request: &[u8]) -> Result<(), String> {
        let bytes = Uint8Array::from(request);
        self.worker
            .post_message_with_transfer(&bytes, &js_sys::Array::of1(&bytes.buffer()))
            .map_err(|e| format!("Cannot send inspection request: {e:?}"))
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
