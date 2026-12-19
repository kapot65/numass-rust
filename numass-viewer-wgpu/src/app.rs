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
mod panels;
mod run;
use run::Run;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
mod view;

type Loaded = Result<Arc<PointHistogramResult>, String>;

#[derive(Debug, Clone)]
pub enum Message {
    Resize(iced::widget::pane_grid::ResizeEvent),
    Catalog(u64, catalog::Message),
    Parameters(parameters::Message),
    Apply,
    Canvas(bool),
    FirstFrame,
    Sample,
    SampleFile(u64, usize),
    Sampled(
        u64,
        Result<Box<numass_processing::debug_trace::DebugTrace>, String>,
    ),
    Export,
    Exported(u64, Result<String, String>),
    Reload,
    #[cfg(not(target_arch = "wasm32"))]
    Open,
    #[cfg(not(target_arch = "wasm32"))]
    Folder(Option<PathBuf>),
    Loaded(u64, usize, Loaded),
    ToggleLegend,
    Mode(Mode),
    Plot(u64, Box<PlotUiMessage>),
}

struct Preview {
    path: PathBuf,
    previous: Chart,
}

pub struct Viewer {
    root: PathBuf,
    catalog_id: u64,
    catalog: Catalog,
    panes: iced::widget::pane_grid::State<panels::Panel>,
    parameters: Parameters,
    run: Run,
    mode: Mode,
    chart: Option<Chart>,
    // Keep the file legend and camera while inspecting one point's channels.
    saved_batch: Option<Chart>,
    chart_id: u64,
    preview: Option<Preview>,
    exporting: bool,
    canvas: bool,
    first_frame: bool,
    scatter_dirty: bool,
    legend_open: bool,
    notice: String,
}

impl Viewer {
    pub fn new(root: PathBuf, source: Source) -> (Self, Task<Message>) {
        let (catalog, list) = Catalog::new(root.clone(), source);
        let viewer = Self {
            root,
            catalog_id: 0,
            catalog,
            panes: panels::initial(),
            parameters: Parameters::default(),
            run: Run::default(),
            mode: Mode::Histogram,
            chart: None,
            saved_batch: None,
            chart_id: 0,
            preview: None,
            exporting: false,
            canvas: false,
            first_frame: false,
            scatter_dirty: false,
            legend_open: true,
            notice: String::new(),
        };
        let startup = list.map(|m| Message::Catalog(0, m));
        // iced::system::information uses a native thread, unavailable on wasm.
        #[cfg(target_arch = "wasm32")]
        let startup = Task::batch([
            startup,
            Task::perform(
                iced::wgpu::util::is_browser_webgpu_supported(),
                |supported| Message::Canvas(!supported),
            ),
        ]);
        (viewer, startup)
    }

    fn can_export(&self) -> bool {
        self.chart.is_some()
            && self.preview.is_none()
            && !self.exporting
            && self.run.loading.is_none()
            && self.run.visible(&self.catalog).next().is_some()
    }

    fn sample_path(&self) -> Option<&std::path::Path> {
        let chart = self.chart.as_ref()?;
        if self.preview.is_some() || self.run.loading.is_some() {
            return None;
        }
        chart.selected().or_else(|| {
            let mut points = self.run.visible(&self.catalog);
            let (path, _) = points.next()?;
            points.next().is_none().then_some(path)
        })
    }

    fn close_preview(&mut self) {
        if let Some(preview) = self.preview.take() {
            self.chart_id += 1;
            self.show(preview.previous);
        }
    }

    fn clear_chart(&mut self) {
        self.chart_id += 1;
        self.preview = None;
        self.first_frame = false;
        self.scatter_dirty = false;
        self.chart = None;
        self.saved_batch = None;
        self.notice.clear();
    }

    fn show(&mut self, mut chart: Chart) {
        chart.set_canvas(self.canvas);
        self.chart = Some(chart);
        self.first_frame = true;
    }

    pub fn subscription(&self) -> iced::Subscription<Message> {
        // iced_plot 0.6 resolves the theme during draw, but constructs tick labels
        // in view. Rebuild once after the first draw, even if the cursor is idle.
        if self.first_frame || self.scatter_dirty {
            iced::window::frames().map(|_| Message::FirstFrame)
        } else {
            iced::Subscription::none()
        }
    }

    pub fn update(&mut self, msg: Message) -> Task<Message> {
        match msg {
            Message::Resize(event) => panels::resize(&mut self.panes, event),
            Message::Catalog(id, m) => {
                if id == self.catalog_id {
                    let before = self.catalog.selection_revision;
                    let listed = matches!(m, catalog::Message::Listed(..));
                    let task = self.catalog.update(m);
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
            Message::FirstFrame => {
                self.first_frame = false;
                if self.scatter_dirty {
                    self.redraw();
                }
            }
            Message::Canvas(enabled) => {
                self.canvas = enabled;
                for chart in self.chart.iter_mut().chain(&mut self.saved_batch) {
                    chart.set_canvas(enabled);
                }
            }
            Message::Sample | Message::SampleFile(..) => {
                let path = match msg {
                    Message::SampleFile(id, index) if id == self.run.id => self
                        .run
                        .files
                        .get(&index)
                        .filter(|file| file.result.is_some())
                        .map(|file| file.path.clone()),
                    Message::Sample => self.sample_path().map(ToOwned::to_owned),
                    _ => None,
                };
                if self.preview.is_none()
                    && self.run.loading.is_none()
                    && let Some(path) = path
                    && let Some(previous) = self.chart.take()
                {
                    self.chart_id += 1;
                    self.notice.clear();
                    self.preview = Some(Preview {
                        path: path.clone(),
                        previous,
                    });
                    let settings = self.run.applied.clone();
                    let source = self.catalog.source.clone();
                    let id = self.chart_id;
                    return Task::perform(
                        async move { source.sample_frame(&path, &settings).await.map(Box::new) },
                        move |result| Message::Sampled(id, result),
                    );
                }
            }
            Message::Sampled(id, result) => {
                if id == self.chart_id {
                    match result.and_then(|trace| Chart::curves(*trace)) {
                        Ok(chart) => self.show(chart),
                        Err(error) => {
                            self.close_preview();
                            self.notice = error;
                        }
                    }
                }
            }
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
            Message::Parameters(m) => return self.parameters.update(m).map(Message::Parameters),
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
                if self.preview.is_some() && self.mode == mode {
                    self.close_preview();
                } else {
                    self.mode = mode;
                    self.redraw();
                }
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
