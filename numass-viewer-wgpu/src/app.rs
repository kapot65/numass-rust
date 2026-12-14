use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use crate::source::Source;
use iced::{
    Task,
    futures::{StreamExt, stream},
    task::Handle,
};
use iced_plot::PlotUiMessage;
use numass_processing::{limits, query::PointHistogramResult, viewer::ViewerState};

use crate::{
    catalog::{self, Catalog},
    charts::{Chart, Mode},
    parameters::{self, Parameters},
};

#[cfg(all(test, not(target_arch = "wasm32")))]
mod headless;
mod panels;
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
    Loaded(u64, PathBuf, Loaded),
    Mode(Mode),
    Plot(u64, Box<PlotUiMessage>),
}

#[derive(Default)]
struct Run {
    id: u64,
    applied: Arc<ViewerState>,
    points: BTreeMap<PathBuf, Arc<PointHistogramResult>>,
    errors: Vec<String>,
    total: usize,
    loading: Option<Handle>,
}

impl Run {
    fn finished(&self) -> usize {
        self.points.len() + self.errors.len()
    }

    fn start(
        id: u64,
        paths: Vec<PathBuf>,
        settings: ViewerState,
        source: Source,
    ) -> (Self, Task<Message>) {
        let total = paths.len();
        let applied = Arc::new(settings);
        let settings = applied.clone();
        // On the web the processing semaphore lives on the server. Don't enqueue
        // the entire directory as concurrent HTTP requests in the browser.
        let loads = stream::iter(paths)
            .map(move |path| {
                let settings = settings.clone();
                let source = source.clone();
                async move {
                    let result = source.histogram(&path, &settings).await.map(Arc::new);
                    Message::Loaded(id, path, result)
                }
            })
            .buffer_unordered(limits::limit().unwrap_or(6));
        let (task, handle) = Task::run(loads, std::convert::identity).abortable();
        let run = Self {
            id,
            applied,
            total,
            loading: Some(handle.abort_on_drop()),
            ..Self::default()
        };
        (run, task)
    }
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
    chart_id: u64,
    preview: Option<PathBuf>,
    exporting: bool,
    canvas: bool,
    first_frame: bool,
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
            chart_id: 0,
            preview: None,
            exporting: false,
            canvas: false,
            first_frame: false,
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
        self.chart.is_some() && self.preview.is_none() && !self.exporting
    }

    fn sample_path(&self) -> Option<&std::path::Path> {
        let chart = self.chart.as_ref()?;
        if self.preview.is_some() {
            return None;
        }
        chart.selected().or_else(|| {
            (self.run.points.len() == 1)
                .then(|| self.run.points.first_key_value().unwrap().0.as_path())
        })
    }

    fn clear_chart(&mut self) {
        self.chart_id += 1;
        self.preview = None;
        self.first_frame = false;
        self.chart = None;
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
        if self.first_frame {
            iced::window::frames().map(|_| Message::FirstFrame)
        } else {
            iced::Subscription::none()
        }
    }

    fn redraw(&mut self) {
        self.clear_chart();
        if self.run.loading.is_none() && !self.run.points.is_empty() {
            match Chart::new(self.mode, &self.run.points, &self.run.applied) {
                Ok(chart) => self.show(chart),
                Err(error) => self.notice = error,
            }
        }
    }

    fn apply(&mut self) -> Result<Task<Message>, String> {
        let paths = self.catalog.selected();
        if paths.is_empty() {
            return Err("Select at least one file in an expanded folder".into());
        }
        let (run, task) = Run::start(
            self.run.id + 1,
            paths,
            self.parameters.settings()?,
            self.catalog.source.clone(),
        );
        self.run = run;
        self.clear_chart();
        Ok(task)
    }

    pub fn update(&mut self, msg: Message) -> Task<Message> {
        match msg {
            Message::Resize(event) => panels::resize(&mut self.panes, event),
            Message::Catalog(id, m) => {
                if id == self.catalog_id {
                    return self.catalog.update(m).map(move |m| Message::Catalog(id, m));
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
                    self.catalog.source = Source::default();
                    return self.update(Message::Reload);
                }
            }
            Message::Reload => {
                self.catalog_id += 1;
                let id = self.catalog_id;
                let (catalog, list) = Catalog::new(self.root.clone(), self.catalog.source.clone());
                self.catalog = catalog;
                self.run = Run {
                    id: self.run.id + 1,
                    ..Run::default()
                };
                self.clear_chart();
                return list.map(move |m| Message::Catalog(id, m));
            }
            Message::FirstFrame => self.first_frame = false,
            Message::Canvas(enabled) => {
                self.canvas = enabled;
                if let Some(chart) = &mut self.chart {
                    chart.set_canvas(enabled);
                }
            }
            Message::Sample => {
                if let Some(path) = self.sample_path().map(ToOwned::to_owned) {
                    self.clear_chart();
                    self.preview = Some(path.clone());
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
                            self.redraw();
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
                            self.run.points.clone(),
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
            Message::Loaded(id, path, result) => {
                if id != self.run.id || self.run.loading.is_none() {
                    return Task::none();
                }
                match result {
                    Ok(point) => {
                        self.run.points.insert(path, point);
                    }
                    Err(error) => self.run.errors.push(format!("{}: {error}", path.display())),
                }
                if self.run.finished() == self.run.total {
                    self.run.loading = None;
                    self.redraw();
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
