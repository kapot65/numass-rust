use super::{Chart, Message, Viewer};
use crate::inspection::{Event, Session};
use iced::{
    Element, Fill, Subscription, Task, keyboard,
    widget::{button, checkbox, column, container, row, slider, text},
};
use std::path::PathBuf;

pub(super) struct Preview {
    pub(super) path: PathBuf,
    previous: Option<Chart>,
    generation: u64,
    session: Option<Session>,
    status: String,
    pub(super) error: Option<String>,
    count: usize,
    // There is at most one command in transit. The slider only replaces the target.
    active: Option<usize>,
    pub(super) target: usize,
    time_ns: Option<u64>,
}

impl Viewer {
    pub(super) fn inspect(&mut self, path: PathBuf) -> Task<Message> {
        if self.preview.is_some() || self.run.loading.is_some() {
            return Task::none();
        }
        let timestamps = if self
            .run
            .files
            .values()
            .any(|f| f.path == path && f.result.is_some())
        {
            self.run.applied.preprocess.timestamps
        } else {
            match self.parameters.settings() {
                Ok(draft) => draft.preprocess.timestamps,
                Err(error) => {
                    self.notice = error;
                    return Task::none();
                }
            }
        };
        self.chart_id += 1;
        let generation = self.chart_id;
        let result = Session::open(self.catalog.source.clone(), path.clone(), timestamps);
        let (session, task, error) = match result {
            Ok((session, task)) => (Some(session), task, None),
            Err(reason) => (None, Task::none(), Some(reason)),
        };
        self.preview = Some(Preview {
            path,
            previous: self.chart.take(),
            generation,
            session,
            status: "Opening point…".into(),
            error,
            count: 0,
            active: Some(0),
            target: 0,
            time_ns: None,
        });
        task.map(move |event| Message::Inspection(generation, event))
    }

    pub(super) fn back(&mut self) {
        let Some(preview) = self.preview.take() else {
            return;
        };
        self.chart_id += 1;
        self.chart = None;
        drop(preview.session);
        if let Some(parent) = preview.previous {
            self.show(parent);
        }
        self.prune_missing();
        // PaneGrid rebuilds its child states on the first diff after remount.
        // An immediate scroll_to would be lost on the next redraw.
        if self.legend_open && self.chart.is_some() && self.legend_offset.y > 0.0 {
            self.restore_legend = Some(self.legend_offset);
        }
    }

    pub(super) fn seek(&mut self, index: usize) {
        if let Some(preview) = self.preview.as_mut()
            && preview.session.is_some()
            && index < preview.count
            && index != preview.target
        {
            self.chart_id += 1;
            self.chart = None;
            preview.target = index;
            preview.time_ns = None;
            if preview.active.is_none() {
                preview.request_target();
            }
        }
    }

    pub(super) fn inspection_event(&mut self, generation: u64, event: Event) {
        let Some(preview) = self
            .preview
            .as_mut()
            .filter(|p| p.generation == generation && p.session.is_some())
        else {
            return;
        };
        match event {
            Event::Failed(reason) => {
                self.chart = None;
                preview.fail(reason);
            }
            Event::Frame(frame) => {
                if preview.active != Some(frame.index) {
                    return;
                }
                preview.active = None;
                if preview.target != frame.index {
                    preview.request_target();
                    return;
                }
                preview.count = frame.count;
                preview.time_ns = Some(frame.time_ns);
                preview.status.clear();
                match Chart::curves(frame.trace) {
                    Ok(chart) => self.show(chart),
                    Err(error) => preview.status = error,
                }
            }
            _ if preview.count != 0 => {}
            #[cfg(target_arch = "wasm32")]
            Event::Download { received, total } => {
                let mib = received as f64 / 1048576.0;
                preview.status = match total {
                    Some(n) if n > 0 => format!(
                        "Download · {mib:.1} / {:.1} MiB · {:.1}%",
                        n as f64 / 1048576.0,
                        received as f64 * 100.0 / n as f64
                    ),
                    _ => format!("Download · {mib:.1} MiB"),
                };
            }
            Event::Decode => preview.status = "Reading and decoding point…".into(),
            Event::Prepare => preview.status = "Preparing timestamps and indexing frames…".into(),
        }
    }
}

impl Preview {
    fn fail(&mut self, reason: String) {
        self.error = Some(reason);
        self.session = None;
        self.active = None;
        self.count = 0;
    }

    fn request_target(&mut self) {
        let Some(session) = &self.session else { return };
        match session.request(self.target) {
            Ok(()) => {
                self.active = Some(self.target);
                self.status = "Loading frame…".into();
            }
            Err(error) => self.fail(error),
        }
    }

    pub(super) fn view<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
        let toolbar = row![
            button("Back").on_press(Message::Back),
            text("Raw frames · ADC"),
            checkbox(viewer.canvas)
                .label("Canvas fallback")
                .on_toggle(Message::Canvas),
        ]
        .align_y(iced::Center)
        .spacing(16);
        let plot: Element<'_, Message> = match &viewer.chart {
            Some(chart) => chart
                .view()
                .map(|msg| Message::Plot(viewer.chart_id, Box::new(msg))),
            None => container(text(self.error.as_ref().unwrap_or(&self.status)))
                .center(Fill)
                .into(),
        };
        let mut content = column![toolbar, text(self.path.to_string_lossy()).size(14), plot]
            .padding(12)
            .spacing(10);
        if self.count > 0 {
            let timestamp = self
                .time_ns
                .map(|ns| format!("{}.{:09} s", ns / 1_000_000_000, ns % 1_000_000_000))
                .unwrap_or_default();
            let mut controls = row![
                button("←").on_press_maybe((self.target > 0).then_some(Message::Step(false))),
                text(format!("Frame {} / {}", self.target + 1, self.count)),
                button("→")
                    .on_press_maybe((self.target + 1 < self.count).then_some(Message::Step(true))),
            ]
            .spacing(12)
            .align_y(iced::Center);
            if self.count > 1 {
                controls = controls.push(slider(
                    0..=(self.count - 1) as u32,
                    self.target as u32,
                    |n| Message::Seek(n as usize),
                ));
            }
            content = content.push(controls.push(text(timestamp).width(165)));
        }
        content.width(Fill).height(Fill).into()
    }
}

pub(super) fn keyboard() -> Subscription<Message> {
    use keyboard::{Key, key::Named};
    keyboard::listen().filter_map(|event| match event {
        keyboard::Event::KeyPressed {
            key: Key::Named(key),
            modifiers,
            ..
        } if !modifiers.control() && !modifiers.alt() && !modifiers.logo() => match key {
            Named::ArrowLeft => Some(Message::Step(false)),
            Named::ArrowRight => Some(Message::Step(true)),
            Named::Escape => Some(Message::Back),
            _ => None,
        },
        _ => None,
    })
}
