use std::{path::PathBuf, sync::Arc};

use crate::source::Source;
use iced::Task;
use iced_plot::PlotUiMessage;
use numass_processing::query::PointHistogramResult;
#[cfg(test)]
use numass_processing::viewer::ViewerState;

use crate::{
    catalog::{self, Catalog},
    charts::{Chart, Mode},
    parameters::{self, Parameters},
};

#[cfg(all(test, not(target_arch = "wasm32")))]
mod headless;
mod legend;
mod navigation;
mod panels;
mod preview;
use preview::Preview;
mod run;
use run::Run;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
mod view;

type Loaded = Result<Arc<PointHistogramResult>, String>;

#[derive(Debug, Clone)]
pub enum Message {
    Resize(iced::widget::pane_grid::ResizeEvent),
    ToggleFiles,
    ToggleSettings,
    Catalog(u64, catalog::Message),
    Parameters(parameters::Message),
    Apply,
    Reset,
    Canvas(bool),
    FirstFrame,
    Inspect,
    InspectFile(u64, usize),
    Inspection(u64, crate::inspection::Event),
    Seek(usize),
    Inspector(preview::Action),
    HistogramBand(u64, Option<std::ops::Range<f32>>),
    Back,
    LegendScrolled(iced::widget::scrollable::AbsoluteOffset),
    Export,
    Exported(u64, Result<String, String>),
    Reload,
    #[cfg(not(target_arch = "wasm32"))]
    Open,
    #[cfg(not(target_arch = "wasm32"))]
    Folder(Option<PathBuf>),
    Loaded(u64, usize, Loaded),
    ToggleLegend,
    ToggleErrors,
    Mode(Mode),
    Plot(u64, Box<PlotUiMessage>),
}

pub struct Viewer {
    root: PathBuf,
    catalog_id: u64,
    catalog: Catalog,
    panes: panels::Panels,
    parameters: Parameters,
    run: Run,
    mode: Mode,
    chart: Option<Chart>,
    // Keep the file legend and camera while inspecting one point's channels.
    saved_batch: Option<Chart>,
    chart_id: u64,
    preview: Option<Preview>,
    spectrum_open: bool,
    settings_open: bool,
    inspection_panes: iced::widget::pane_grid::State<preview::Pane>,
    waveform: preview::WaveformOptions,
    timeline: preview::TimelineOptions,
    exporting: bool,
    pub(super) canvas: bool,
    first_frame: bool,
    scatter_dirty: bool,
    legend_open: bool,
    legend_offset: iced::widget::scrollable::AbsoluteOffset,
    restore_legend: Option<iced::widget::scrollable::AbsoluteOffset>,
    notice: String,
}

impl Viewer {
    pub fn new(root: PathBuf, source: Source) -> (Self, Task<Message>) {
        let (catalog, list) = Catalog::new(root.clone(), source);
        let viewer = Self {
            root,
            catalog_id: 0,
            catalog,
            panes: panels::Panels::default(),
            parameters: Parameters::default(),
            run: Run::default(),
            mode: Mode::Histogram,
            chart: None,
            saved_batch: None,
            chart_id: 0,
            preview: None,
            spectrum_open: false,
            settings_open: false,
            inspection_panes: preview::panes(),
            waveform: Default::default(),
            timeline: Default::default(),
            exporting: false,
            canvas: false,
            first_frame: false,
            scatter_dirty: false,
            legend_open: false,
            legend_offset: Default::default(),
            restore_legend: None,
            notice: String::new(),
        };
        (viewer, list.map(|m| Message::Catalog(0, m)))
    }

    fn can_export(&self) -> bool {
        self.chart.is_some()
            && self.preview.is_none()
            && !self.exporting
            && self.run.loading.is_none()
            && self.run.visible(&self.catalog).next().is_some()
    }

    fn inspect_path(&self) -> Option<&std::path::Path> {
        if self.preview.is_some() || self.run.loading.is_some() {
            return None;
        }
        if let Some(path) = self.chart.as_ref().and_then(Chart::selected) {
            return Some(path);
        }
        if let Some(path) = self.catalog.highlighted_file() {
            return Some(path);
        }
        if self.chart.is_none() {
            return self.catalog.only_checked_file();
        }
        let mut points = self.run.visible(&self.catalog);
        let (path, _) = points.next()?;
        points.next().is_none().then_some(path)
    }

    fn clear_chart(&mut self) {
        self.chart_id += 1;
        self.preview = None;
        self.first_frame = false;
        self.scatter_dirty = false;
        self.chart = None;
        self.saved_batch = None;
        self.restore_legend = None;
        self.legend_offset = Default::default();
        self.notice.clear();
    }

    fn show(&mut self, mut chart: Chart) {
        if self.preview.is_none() && self.mode == Mode::Histogram {
            chart.set_band(self.run.histogram_band.clone());
        }
        chart.set_canvas(self.canvas);
        self.chart = Some(chart);
        self.first_frame = true;
    }

    pub fn subscription(&self) -> iced::Subscription<Message> {
        // iced_plot 0.6 resolves the theme during draw, but constructs tick labels
        // in view. Rebuild once after the first draw, even if the cursor is idle.
        let refresh = if self.first_frame
            || self.scatter_dirty
            || self
                .preview
                .as_ref()
                .is_some_and(|p| p.timeline_needed(&self.timeline))
        {
            iced::window::frames().map(|_| Message::FirstFrame)
        } else {
            iced::Subscription::none()
        };
        if let Some(point) = &self.preview {
            iced::Subscription::batch([refresh, preview::keyboard(), point.preview_timer()])
        } else {
            refresh
        }
    }

    pub fn update(&mut self, msg: Message) -> Task<Message> {
        if self.preview.is_some()
            && !matches!(
                &msg,
                Message::Back
                    | Message::Reset
                    | Message::Inspection(..)
                    | Message::Seek(_)
                    | Message::Inspector(_)
                    | Message::Plot(..)
                    | Message::FirstFrame
                    | Message::Canvas(_)
                    | Message::Exported(..)
                    | Message::Parameters(_)
                    | Message::Catalog(_, catalog::Message::Listed(..))
            )
        {
            return Task::none();
        }
        match msg {
            Message::Resize(event) => self.panes.resize(event),
            Message::ToggleFiles => self.panes.toggle(panels::Panel::Catalog),
            Message::ToggleSettings => self.panes.toggle(panels::Panel::Parameters),
            Message::Catalog(id, m) => {
                if id == self.catalog_id {
                    let before = self.catalog.selection_revision;
                    let listed = matches!(m, catalog::Message::Listed(..));
                    let task = self.catalog.update(m);
                    if self.preview.is_some() {
                        return task.map(move |m| Message::Catalog(id, m));
                    }
                    if listed {
                        self.prune_missing();
                    }
                    if before != self.catalog.selection_revision && self.run.finished() > 0 {
                        self.selection_changed();
                    }
                    return task.map(move |m| Message::Catalog(id, m));
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Message::Open => {
                return Task::perform(rfd::AsyncFileDialog::new().pick_folder(), |folder| {
                    Message::Folder(folder.map(|file| file.path().to_owned()))
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            Message::Folder(folder) => {
                if let Some(path) = folder {
                    self.root = path;
                    self.catalog_id += 1;
                    let id = self.catalog_id;
                    let (catalog, list) = Catalog::new(self.root.clone(), Source::default());
                    self.catalog = catalog;
                    self.run = Run {
                        id: self.run.id + 1,
                        ..Run::default()
                    };
                    self.clear_chart();
                    return list.map(move |m| Message::Catalog(id, m));
                }
            }
            Message::Reload => {
                self.catalog_id += 1;
                let id = self.catalog_id;
                return self
                    .catalog
                    .reload(&self.root)
                    .map(move |m| Message::Catalog(id, m));
            }
            Message::ToggleLegend => self.legend_open = !self.legend_open,
            Message::ToggleErrors => {
                self.run.errors_open = !self.run.errors.is_empty() && !self.run.errors_open;
            }
            Message::LegendScrolled(offset) => self.legend_offset = offset,
            Message::FirstFrame => {
                self.first_frame = false;
                if let Some(point) = &mut self.preview {
                    point.request_timeline(&self.timeline);
                }
                if self.scatter_dirty && self.preview.is_none() {
                    self.redraw();
                }
                if self.preview.is_none()
                    && let Some(offset) = self.restore_legend.take()
                {
                    return iced::widget::operation::scroll_to("batch-legend", offset);
                }
            }
            Message::Canvas(enabled) => {
                self.canvas = enabled;
                if let Some(chart) = self.preview.as_mut().and_then(Preview::spectrum_mut) {
                    chart.set_canvas(enabled);
                }
                for chart in self.chart.iter_mut().chain(&mut self.saved_batch) {
                    chart.set_canvas(enabled);
                }
            }
            Message::Inspect | Message::InspectFile(..) => {
                let path = match msg {
                    Message::InspectFile(id, index) if id == self.run.id => self
                        .run
                        .files
                        .get(&index)
                        .filter(|file| file.result.is_some())
                        .map(|file| file.path.clone()),
                    Message::Inspect => self.inspect_path().map(ToOwned::to_owned),
                    _ => None,
                };
                if let Some(path) = path {
                    let band = self.chart.as_ref().and_then(Chart::band);
                    return self.inspect_band(path, band);
                }
            }
            Message::Inspection(id, event) => self.inspection_event(id, event),
            Message::Seek(index) => self.seek(index),
            Message::Inspector(preview::Action::Settings) if self.preview.is_some() => {
                self.settings_open = !self.settings_open;
                self.first_frame = true;
            }
            Message::Inspector(preview::Action::Resize(event)) if self.preview.is_some() => {
                self.inspection_panes.resize(event.split, event.ratio);
            }
            Message::Inspector(preview::Action::Apply) => return self.apply_point(),
            Message::Inspector(preview::Action::CopyLog) => return self.copy_log(),
            Message::Inspector(action) => self.inspector(action),
            Message::HistogramBand(id, band) => {
                if id == self.chart_id && self.mode == Mode::Histogram {
                    self.run.set_band(band.clone());
                    if let Some(chart) = &mut self.chart {
                        chart.set_band(band);
                    }
                }
            }
            Message::Back => self.back(),
            Message::Export => {
                if self.can_export() {
                    self.exporting = true;
                    let id = self.run.id;
                    return Task::perform(
                        crate::export::save(
                            self.mode,
                            self.run.points(&self.catalog),
                            self.run.applied.clone(),
                        ),
                        move |result| Message::Exported(id, result),
                    );
                }
            }
            Message::Exported(id, result) => {
                self.exporting = false;
                if id == self.run.id {
                    self.notice = result.unwrap_or_else(|error| format!("Export failed: {error}"));
                }
            }
            Message::Parameters(m) => {
                let edit = self.preview.is_some() && m.edits_frame();
                let task = self.parameters.update(m).map(Message::Parameters);
                if edit {
                    self.queue_preview();
                }
                return task;
            }
            Message::Reset => {
                if let Some(p) = &self.preview {
                    if let Some(applied) = &p.applied {
                        self.parameters.reset(applied.as_ref().clone());
                        self.reset_preview();
                    }
                } else if !self.run.files.is_empty() {
                    self.parameters.reset(self.run.applied.as_ref().clone());
                    self.notice.clear();
                }
            }
            Message::Apply => match self.apply() {
                Ok(task) => return task,
                Err(error) => self.notice = error,
            },
            Message::Loaded(id, index, result) => {
                if id != self.run.id || self.run.loading.is_none() {
                    return Task::none();
                }
                if !self.run.record(index, result) {
                    return Task::none();
                }
                if self.mode == Mode::Histogram && self.run.files.len() > 1 {
                    self.append_histogram(index);
                    self.sync_channels();
                } else if self.run.loading.is_none() || self.chart.is_none() {
                    self.redraw();
                } else {
                    // Scatter uses one series ordered by time; coalesce arrivals per frame.
                    self.scatter_dirty = true;
                }
            }
            Message::Mode(mode) => {
                self.mode = mode;
                self.redraw();
            }
            Message::Plot(id, msg) => {
                if id == self.chart_id
                    && let Some(chart) = &mut self.chart
                {
                    chart.update(*msg);
                }
            }
        }
        Task::none()
    }
}
