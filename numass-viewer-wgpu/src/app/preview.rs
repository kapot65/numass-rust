use super::{Chart, Message, Viewer, navigation::Navigation};
use crate::{
    charts::BandMessage,
    inspection::{Event, Session},
};
use iced::Task;
use numass_processing::{preprocess::PreprocessStep, viewer::ViewerState};
use std::{ops::Range, path::PathBuf};

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
mod view;
pub(super) use view::keyboard;

type Band = Option<Range<f32>>;

#[derive(Debug, Clone)]
pub enum Action {
    ToggleSpectrum,
    Spectrum(u64, Box<BandMessage>),
    EditMin(String),
    EditMax(String),
    Set,
    Clear,
    All(bool),
    Step { forward: bool, physical: bool },
    Process,
    Raw,
}

#[derive(PartialEq)]
enum Phase {
    Opening,
    ConfirmScript,
    Processing,
    OfferRaw,
    Selecting,
    Frame(usize),
    Idle,
}

pub(super) struct Preview {
    pub(super) path: PathBuf,
    previous: Option<Chart>,
    generation: u64,
    session: Option<Session>,
    status: String,
    pub(super) error: Option<String>,
    phase: Phase,
    settings: ViewerState,
    from_batch: bool,
    draft_differs: bool,
    pub(super) spectrum: Option<Chart>,
    spectrum_error: Option<String>,
    pub(super) band: Band,
    min: String,
    max: String,
    events: Option<usize>,
    // A new band supersedes both a pending frame and an older selection.
    pending_selection: bool,
    pub(super) nav: Navigation,
    time_ns: Option<u64>,
}

impl Viewer {
    pub(super) fn inspect(&mut self, path: PathBuf) -> Task<Message> {
        self.inspect_band(path, None)
    }

    pub(super) fn inspect_band(&mut self, path: PathBuf, band: Band) -> Task<Message> {
        if self.preview.is_some() || self.run.loading.is_some() {
            return Task::none();
        }
        let from_batch = self
            .run
            .files
            .values()
            .any(|f| f.path == path && f.result.is_some());
        let draft = self.parameters.settings();
        let draft_differs = from_batch && draft.as_ref().ok() != Some(&self.run.applied);
        let settings = if from_batch {
            self.run.applied.as_ref().clone()
        } else {
            match draft {
                Ok(draft) => draft,
                Err(error) => {
                    self.notice = error;
                    return Task::none();
                }
            }
        };
        self.chart_id += 1;
        let generation = self.chart_id;
        let result = Session::open(
            self.catalog.source.clone(),
            path.clone(),
            settings.preprocess.timestamps,
        );
        let (session, task, error) = match result {
            Ok((session, task)) => (Some(session), task, None),
            Err(reason) => (None, Task::none(), Some(reason)),
        };
        let (min, max) = fields(&band);
        self.preview = Some(Preview {
            path,
            previous: self.chart.take(),
            generation,
            session,
            status: "Opening point…".into(),
            error,
            phase: Phase::Opening,
            settings,
            from_batch,
            draft_differs,
            spectrum: None,
            spectrum_error: None,
            band,
            min,
            max,
            events: None,
            pending_selection: false,
            nav: Navigation::default(),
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
        if self.legend_open && self.chart.is_some() && self.legend_offset.y > 0.0 {
            self.restore_legend = Some(self.legend_offset);
        }
    }

    pub(super) fn seek(&mut self, index: usize) {
        if let Some(p) = self.preview.as_mut()
            && p.navigable()
            && index < p.nav.count
            && p.nav.current != Some(index)
        {
            p.nav.current = Some(index);
            self.refresh_frame();
        }
    }

    fn refresh_frame(&mut self) {
        let Some(p) = self.preview.as_mut() else {
            return;
        };
        self.chart_id += 1;
        self.chart = None;
        p.time_ns = None;
        p.dispatch();
    }

    pub(super) fn inspector(&mut self, action: Action) {
        let Some(p) = self.preview.as_mut().filter(|p| p.session.is_some()) else {
            return;
        };
        match action {
            Action::ToggleSpectrum => {
                self.spectrum_open = !self.spectrum_open;
                self.first_frame = true;
            }
            Action::Spectrum(id, msg) if id == p.generation => match *msg {
                BandMessage::Plot(msg) => {
                    if let Some(chart) = &mut p.spectrum {
                        chart.update(msg);
                    }
                }
                BandMessage::Select(range) => self.change_band(Some(range)),
            },
            Action::EditMin(s) => p.min = s,
            Action::EditMax(s) => p.max = s,
            Action::Set => {
                if let Some(range) = p.input_range() {
                    self.change_band(Some(range));
                }
            }
            Action::Clear => self.change_band(None),
            Action::All(all) if p.navigable() && p.events.is_some() => {
                let previous = p.nav.current;
                p.nav.set_all(all);
                if previous != p.nav.current {
                    self.refresh_frame();
                }
            }
            Action::Step { forward, physical } => {
                if let Some(index) = p.nav.step(forward, physical || p.events.is_none()) {
                    self.seek(index);
                }
            }
            Action::Process if p.phase == Phase::ConfirmScript => p.process(),
            Action::Raw if matches!(p.phase, Phase::ConfirmScript | Phase::OfferRaw) => {
                p.phase = Phase::Idle;
                p.nav.set_all(true);
                self.refresh_frame();
            }
            _ => {}
        }
    }

    fn change_band(&mut self, band: Band) {
        let Some(p) = self.preview.as_mut() else {
            return;
        };
        (p.min, p.max) = fields(&band);
        if p.band == band {
            return;
        }
        if let Some(chart) = &mut p.spectrum {
            chart.set_band(band.clone());
        }
        p.band = band;
        p.pending_selection = true;
        p.events = None;
        self.refresh_frame();
    }

    pub(super) fn inspection_event(&mut self, generation: u64, event: Event) {
        let Some(p) = self
            .preview
            .as_mut()
            .filter(|p| p.generation == generation && p.session.is_some())
        else {
            return;
        };
        match event {
            Event::Failed(reason) => {
                self.chart = None;
                p.fail(reason);
            }
            Event::Ready(count) if p.phase == Phase::Opening => {
                p.nav.count = count;
                if !p.from_batch
                    && p.settings
                        .preprocess
                        .steps
                        .iter()
                        .any(|s| matches!(s, PreprocessStep::Script { .. }))
                {
                    p.phase = Phase::ConfirmScript;
                    p.status = "This draft contains Luau. Run it on this point?".into();
                } else {
                    p.process();
                }
            }
            Event::Processed(result) if p.phase == Phase::Processing => match result {
                Err(error) => {
                    p.phase = Phase::OfferRaw;
                    p.status = format!("Processing failed: {error}");
                }
                Ok(hist) => {
                    match Chart::channels(&hist, &p.settings) {
                        Ok(mut chart) => {
                            chart.set_canvas(self.canvas);
                            chart.set_band(p.band.clone());
                            p.spectrum = Some(chart);
                            self.first_frame = true;
                        }
                        Err(error) => p.spectrum_error = Some(error),
                    }
                    p.pending_selection = true;
                    p.phase = Phase::Idle;
                    p.dispatch();
                }
            },
            Event::Selected(selection) if p.phase == Phase::Selecting => {
                p.phase = Phase::Idle;
                if !p.pending_selection {
                    p.events = Some(selection.events);
                    p.nav.select(selection.frames);
                }
                self.refresh_frame();
            }
            Event::Frame(frame) if p.phase == Phase::Frame(frame.index) => {
                p.phase = Phase::Idle;
                if p.pending_selection || p.nav.current != Some(frame.index) {
                    p.dispatch();
                    return;
                }
                p.time_ns = Some(frame.time_ns);
                p.status.clear();
                match Chart::curves(frame.trace) {
                    Ok(chart) => self.show(chart),
                    Err(error) => p.status = error,
                }
            }
            #[cfg(target_arch = "wasm32")]
            Event::Download { received, total } if p.phase == Phase::Opening => {
                let mib = received as f64 / 1048576.0;
                p.status = match total {
                    Some(n) if n > 0 => format!(
                        "Download · {mib:.1} / {:.1} MiB · {:.1}%",
                        n as f64 / 1048576.0,
                        received as f64 * 100.0 / n as f64
                    ),
                    _ => format!("Download · {mib:.1} MiB"),
                };
            }
            Event::Decode if p.phase == Phase::Opening => {
                p.status = "Reading and decoding point…".into()
            }
            Event::Prepare if p.phase == Phase::Opening => {
                p.status = "Preparing timestamps and indexing frames…".into()
            }
            _ => {}
        }
    }
}

fn fields(band: &Band) -> (String, String) {
    band.as_ref()
        .map(|r| (r.start.to_string(), r.end.to_string()))
        .unwrap_or_default()
}

impl Preview {
    fn input_range(&self) -> Band {
        let start = self.min.trim().parse::<f32>().ok()?;
        let end = self.max.trim().parse::<f32>().ok()?;
        (start.is_finite() && end.is_finite() && start < end).then_some(start..end)
    }

    fn navigable(&self) -> bool {
        self.session.is_some()
            && !self.pending_selection
            && matches!(self.phase, Phase::Idle | Phase::Frame(_))
    }

    fn fail(&mut self, reason: String) {
        self.error = Some(reason);
        self.session = None;
        self.spectrum = None;
        self.events = None;
    }

    fn process(&mut self) {
        self.phase = Phase::Processing;
        self.status = "Processing point…".into();
        if let Some(session) = &self.session
            && let Err(error) = session.process(&self.settings)
        {
            self.fail(error);
        }
    }

    fn dispatch(&mut self) {
        let Some(session) = &self.session else { return };
        if self.phase != Phase::Idle {
            return;
        }
        let result = if self.pending_selection {
            self.pending_selection = false;
            self.phase = Phase::Selecting;
            self.status = "Selecting matching frames…".into();
            session.select(self.band.clone())
        } else if let Some(index) = self.nav.current {
            self.phase = Phase::Frame(index);
            self.status = "Loading frame…".into();
            session.request(index)
        } else {
            self.status = "No matching frames".into();
            return;
        };
        if let Err(error) = result {
            self.fail(error);
        }
    }
}
