use super::{
    Chart, Message, Viewer,
    navigation::{FrameMode, Navigation},
};
use crate::{
    charts::{BandMessage, Camera},
    inspection::{Command, Event, Session},
};
use iced::Task;
use numass_processing::{preprocess::PreprocessStep, viewer::ViewerState};
use numass_viewer_core::inspection::FrameView;
use std::{collections::BTreeSet, ops::Range, path::PathBuf, sync::Arc};

mod apply;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
mod timeline;
pub(super) use timeline::Options as TimelineOptions;
mod trial;
mod view;
mod waveform;
pub(super) use view::{Pane, keyboard, panes};
pub use waveform::Layer;
pub(super) use waveform::WaveformOptions;

type Band = Option<Range<f32>>;

#[derive(Debug, Clone)]
pub enum Action {
    Settings,
    Resize(iced::widget::pane_grid::ResizeEvent),
    Apply,
    PreviewDue(iced::time::Instant),
    RunOnFrame,
    Timeline(timeline::Control),
    ToggleSpectrum,
    ToggleLog,
    CopyLog,
    #[cfg(target_arch = "wasm32")]
    Copied(u64, bool),
    ToggleLayer(Layer),
    ToggleChannel(u8),
    Spectrum(u64, Box<BandMessage>),
    EditMin(String),
    EditMax(String),
    Set,
    Clear,
    Mode(FrameMode),
    Step {
        forward: bool,
        physical: bool,
    },
    Process,
    Raw,
}

#[derive(PartialEq)]
enum Phase {
    Opening,
    Locating,
    ConfirmScript,
    Processing,
    OfferRaw,
    Selecting,
    Frame(usize),
    Preview(u64),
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
    trial: trial::Trial,
    timeline: timeline::Panel,
    settings: Arc<ViewerState>,
    pub(super) applied: Option<Arc<ViewerState>>,
    applying: bool,
    restore_origin: Option<u64>,
    from_batch: bool,
    spectrum_id: u64,
    band_kev: bool,
    notice: String,
    spectrum: Option<Result<Chart, String>>,
    pub(super) band: Band,
    min: String,
    max: String,
    events: Option<usize>,
    // A new band supersedes both a pending frame and an older selection.
    pending_selection: bool,
    pub(super) nav: Navigation,
    frame: Option<Box<FrameView>>,
    channels: BTreeSet<u8>,
    camera: Option<Camera>,
    log: String,
    copy_status: &'static str,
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
        let settings = if from_batch {
            self.run.applied.clone()
        } else {
            match self.parameters.settings() {
                Ok(draft) => Arc::new(draft),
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
            trial: trial::Trial::default(),
            timeline: timeline::Panel::default(),
            band_kev: settings.process.convert_to_kev,
            notice: String::new(),
            settings,
            from_batch,
            applied: None,
            applying: false,
            restore_origin: None,
            spectrum_id: generation,
            spectrum: None,
            band,
            min,
            max,
            events: None,
            pending_selection: false,
            nav: Navigation::default(),
            frame: None,
            channels: BTreeSet::new(),
            camera: None,
            log: String::new(),
            copy_status: "Copy",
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
        p.trial.invalidate();
        if !p.applying {
            p.restore_origin = None;
        }
        p.detach_chart(&mut self.chart, &mut self.chart_id);
        p.clear_frame();
        p.dispatch();
    }

    pub(super) fn inspector(&mut self, action: Action) {
        let Some(p) = self.preview.as_mut().filter(|p| p.session.is_some()) else {
            return;
        };
        match action {
            Action::PreviewDue(now) => self.preview_due(now),
            Action::RunOnFrame => self.run_on_frame(),
            Action::Timeline(control) => self.timeline_control(control),
            Action::ToggleLog => {
                self.waveform.log_open = !self.waveform.log_open;
                self.first_frame = true;
            }
            #[cfg(target_arch = "wasm32")]
            Action::Copied(id, ok) if id == self.chart_id => {
                p.copy_status = if ok { "Copied" } else { "Copy failed" };
            }
            Action::ToggleLayer(layer) => {
                self.waveform.toggle(layer);
                self.redraw_waveform();
            }
            Action::ToggleChannel(id) if p.channels.contains(&id) => {
                if !self.waveform.hidden.remove(&id) {
                    self.waveform.hidden.insert(id);
                }
                self.redraw_waveform();
            }
            Action::ToggleSpectrum => {
                self.spectrum_open = !self.spectrum_open;
                self.first_frame = true;
            }
            Action::Spectrum(id, msg)
                if id == p.spectrum_id && matches!(p.spectrum, Some(Ok(_))) && !p.applying =>
            {
                match *msg {
                    BandMessage::Plot(msg) => {
                        if let Some(chart) = p.spectrum_mut() {
                            chart.update(msg);
                        }
                    }
                    BandMessage::Select(range) => self.change_band(Some(range)),
                }
            }
            Action::EditMin(s) => p.min = s,
            Action::EditMax(s) => p.max = s,
            Action::Set => {
                if let Some(range) = p.input_range() {
                    self.change_band(Some(range));
                }
            }
            Action::Clear => self.change_band(None),
            Action::Mode(mode) if p.navigable() && p.events.is_some() && mode != p.nav.mode => {
                let previous = p.nav.current;
                p.nav.set_mode(mode);
                if previous != p.nav.current || p.nav.current.is_none() {
                    self.refresh_frame();
                }
            }
            Action::Step { forward, physical } => {
                if let Some(index) = p.nav.step(forward, physical || p.events.is_none()) {
                    self.seek(index);
                }
            }
            Action::Process if p.can_confirm(&self.parameters) => p.process(),
            Action::Raw if matches!(p.phase, Phase::ConfirmScript | Phase::OfferRaw) => {
                p.trial.reset();
                p.phase = Phase::Idle;
                p.nav.set_mode(FrameMode::All);
                self.refresh_frame();
            }
            _ => {}
        }
    }

    fn change_band(&mut self, band: Band) {
        let Some(p) = self.preview.as_mut() else {
            return;
        };
        if p.applying || p.spectrum.is_none() {
            return;
        }
        p.notice.clear();
        (p.min, p.max) = fields(&band);
        if p.band == band {
            return;
        }
        if let Some(chart) = p.spectrum_mut() {
            chart.set_band(band.clone());
        }
        p.band = band;
        p.timeline.clear_hover();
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
                if p.applying {
                    p.resume_after_reload();
                } else if !p.from_batch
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
            Event::Located(index) if p.phase == Phase::Locating => {
                p.nav.current = index;
                if index.is_none() {
                    p.notice
                        .push_str("Previous frame removed during timestamp preparation. ");
                }
                p.process();
            }
            Event::Processed(result) if p.phase == Phase::Processing => match result {
                Err(error) => {
                    p.trial.reset();
                    p.applying = false;
                    p.phase = Phase::OfferRaw;
                    p.status = format!("Processing failed: {error}");
                }
                Ok(processed) => {
                    p.nav.empty = processed.empty_frames;
                    p.sync_units();
                    p.spectrum = Some(Chart::channels(&processed.histogram, &p.settings).map(
                        |mut chart| {
                            chart.reserve_navigation_keys();
                            chart.set_canvas(self.canvas);
                            chart.set_band(p.band.clone());
                            chart
                        },
                    ));
                    self.first_frame = true;
                    p.pending_selection = true;
                    p.phase = Phase::Idle;
                    p.dispatch();
                }
            },
            Event::Selected(selection) if p.phase == Phase::Selecting => {
                p.phase = Phase::Idle;
                if !p.pending_selection {
                    p.events = Some(selection.events);
                    if p.applying && p.nav.current.is_some() {
                        // Apply preserves the physical frame even if its last event disappeared.
                        p.nav.matches = selection.frames;
                    } else {
                        p.nav.select(selection.frames);
                    }
                    if p.nav.current.is_none() {
                        p.finish_apply();
                    }
                }
                self.refresh_frame();
            }
            Event::Thumbnail {
                revision,
                index,
                result,
            } => {
                p.thumbnail_reply(revision, index, result);
            }
            Event::Timeline { revision, result } => {
                p.timeline_reply(&self.timeline, revision, result);
            }
            Event::Preview { revision, result } => self.preview_reply(revision, result),
            Event::Frame(frame) if p.phase == Phase::Frame(frame.index) => {
                p.phase = Phase::Idle;
                if p.pending_selection || p.nav.current != Some(frame.index) {
                    p.dispatch();
                    return;
                }
                p.finish_apply();
                if p.trial.active() {
                    p.restore_origin = Some(frame.origin);
                    p.dispatch();
                    return;
                }
                p.restore_origin = None;
                p.set_frame(frame);
                self.redraw_waveform();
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
            && self.error.is_none()
            && !self.applying
            && !self.pending_selection
            && matches!(
                self.phase,
                Phase::Idle | Phase::Frame(_) | Phase::Preview(_)
            )
    }

    pub(super) fn spectrum_mut(&mut self) -> Option<&mut Chart> {
        self.spectrum.as_mut()?.as_mut().ok()
    }

    fn invalidate_results(&mut self) {
        self.save_position();
        self.trial.reset();
        self.timeline.reset();
        self.spectrum = None;
        self.pending_selection = false;
        self.events = None;
        self.nav.matches.clear();
        self.nav.empty.clear();
    }

    fn fail(&mut self, reason: String) {
        self.invalidate_results();
        self.applying = false;
        self.error = Some(reason);
        self.session = None;
    }

    fn can_confirm(&self, draft: &crate::parameters::Parameters) -> bool {
        self.phase == Phase::ConfirmScript && !draft.differs_from(&self.settings)
    }

    fn process(&mut self) {
        self.phase = Phase::Processing;
        self.status = "Processing point…".into();
        if let Some(session) = &self.session
            && let Err(error) = session.send(Command::Process(Box::new((*self.settings).clone())))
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
            session.send(Command::Select(self.band.clone()))
        } else if let Some(index) = self.nav.current {
            self.request_frame(index)
        } else {
            self.status = match self.nav.mode {
                FrameMode::Empty => "No empty frames",
                FrameMode::Matches => "No matching frames",
                FrameMode::All => "No frames",
            }
            .into();
            return;
        };
        if let Err(error) = result {
            self.fail(error);
        }
    }
}
