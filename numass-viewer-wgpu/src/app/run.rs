use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use iced::{
    Task,
    futures::{StreamExt, stream},
    task::Handle,
};
use numass_processing::{query::PointHistogramResult, viewer::ViewerState};

use super::{Catalog, Chart, Message, Mode, Source};
use crate::charts::Points;

pub(super) struct File {
    pub node: usize,
    pub path: PathBuf,
    pub result: Option<Arc<PointHistogramResult>>,
    band_events: Option<BTreeMap<u8, usize>>,
}

impl File {
    fn count_band(&mut self, band: Option<&std::ops::Range<f32>>) {
        self.band_events = self.result.as_ref().zip(band).map(|(point, range)| {
            // events() tests both bin centers strictly; the viewer uses [start, end).
            point
                .histogram
                .events(Some(range.start.next_down()..range.end))
        });
    }

    pub fn selected_events(&self, channel: Option<u8>) -> Option<usize> {
        let counts = self.band_events.as_ref()?;
        match channel {
            Some(id) => counts.get(&id).copied(),
            None => Some(counts.values().sum()),
        }
    }
}

#[derive(Default)]
pub(super) struct Run {
    pub id: u64,
    pub applied: Arc<ViewerState>,
    pub histogram_band: Option<std::ops::Range<f32>>,
    // Apply-time indices identify pending messages and curve colors across deletions.
    pub files: BTreeMap<usize, File>,
    pub errors: BTreeMap<usize, String>,
    pub errors_open: bool,
    pub loading: Option<Handle>,
    pub(super) completed: usize,
}

impl Run {
    pub fn finished(&self) -> usize {
        self.completed
    }

    pub fn visible<'a>(
        &'a self,
        catalog: &'a Catalog,
    ) -> impl Iterator<Item = (&'a Path, &'a Arc<PointHistogramResult>)> {
        self.files
            .values()
            .filter(|file| catalog.is_checked(file.node))
            .filter_map(|file| Some((file.path.as_path(), file.result.as_ref()?)))
    }

    pub fn points(&self, catalog: &Catalog) -> Points {
        self.visible(catalog)
            .map(|(path, result)| (path.to_owned(), result.clone()))
            .collect()
    }

    pub fn set_band(&mut self, band: Option<std::ops::Range<f32>>) {
        for file in self.files.values_mut() {
            file.count_band(band.as_ref());
        }
        self.histogram_band = band;
    }

    pub fn record(&mut self, index: usize, result: super::Loaded) -> bool {
        let Some(file) = self.files.get_mut(&index) else {
            return false;
        };
        match result {
            Ok(point) => {
                file.result = Some(point);
                file.count_band(self.histogram_band.as_ref());
            }
            Err(error) => {
                self.errors
                    .insert(index, format!("{}: {error}", file.path.display()));
            }
        }
        self.completed += 1;
        self.finish_if_ready();
        true
    }

    fn finish_if_ready(&mut self) {
        if self.completed == self.files.len() {
            self.loading = None;
        }
    }

    fn prune(&mut self, catalog: &Catalog) -> Vec<usize> {
        let mut removed = Vec::new();
        self.files.retain(|&index, file| {
            if catalog.contains_file(file.node, &file.path) {
                return true;
            }
            if self.errors.remove(&index).is_some() || file.result.is_some() {
                self.completed -= 1;
            }
            removed.push(index);
            false
        });
        if self.errors.is_empty() {
            self.errors_open = false;
        }
        self.finish_if_ready();
        removed
    }

    pub fn start(
        id: u64,
        paths: Vec<(usize, PathBuf)>,
        settings: ViewerState,
        source: Source,
    ) -> (Self, Task<Message>) {
        let files = paths
            .iter()
            .map(|(node, path)| File {
                node: *node,
                path: path.clone(),
                result: None,
                band_events: None,
            })
            .enumerate()
            .collect();
        let applied = Arc::new(settings);
        let settings = applied.clone();
        let limit = source.batch_limit();
        let loads = stream::iter(paths.into_iter().enumerate())
            .map(move |(index, (_, path))| {
                let settings = settings.clone();
                let source = source.clone();
                async move {
                    let result = source.histogram(&path, &settings).await.map(Arc::new);
                    Message::Loaded(id, index, result)
                }
            })
            .buffer_unordered(limit);
        let (task, handle) = Task::run(loads, std::convert::identity).abortable();
        let run = Self {
            id,
            applied,
            files,
            loading: Some(handle.abort_on_drop()),
            ..Self::default()
        };
        (run, task)
    }
}

impl super::Viewer {
    pub(super) fn prune_missing(&mut self) {
        let removed = self.run.prune(&self.catalog);
        if removed.is_empty() {
            return;
        }

        if self.run.files.is_empty() {
            self.clear_chart();
            return;
        }
        if self.mode != Mode::Histogram {
            if let Some(chart) = &mut self.chart
                && !chart.retain_points(&self.run.points(&self.catalog))
            {
                self.redraw();
            }
            return;
        }
        if let Some(batch) = self.saved_batch.as_mut().or(self.chart.as_mut()) {
            for index in removed {
                batch.remove_file(index);
            }
        }
        self.sync_channels();
        if self.run.files.len() == 1 {
            self.saved_batch = None;
            if self.run.visible(&self.catalog).next().is_none() {
                self.clear_chart();
            }
        }
    }

    pub(super) fn redraw(&mut self) {
        self.clear_chart();
        let chart = match self.mode {
            Mode::Histogram if self.run.files.len() > 1 => {
                for index in self.run.files.keys().copied().collect::<Vec<_>>() {
                    self.append_histogram(index);
                }
                self.sync_channels();
                return;
            }
            Mode::Histogram => {
                let Some((_, point)) = self.run.visible(&self.catalog).next() else {
                    return;
                };
                Chart::main_channels(&point.histogram, &self.run.applied)
            }
            mode => {
                let points = self.run.points(&self.catalog);
                if points.is_empty() {
                    return;
                }
                Chart::scatter(mode, &points, &self.run.applied)
            }
        };
        match chart {
            Ok(chart) => self.show(chart),
            Err(error) => self.notice = error,
        }
    }

    pub(super) fn append_histogram(&mut self, index: usize) {
        if self.run.files[&index].result.is_none() {
            return;
        }
        if self.chart.is_none() {
            match Chart::batch(&self.run.applied) {
                Ok(chart) => self.show(chart),
                Err(error) => {
                    self.notice = error;
                    return;
                }
            }
        }
        let file = &self.run.files[&index];
        let batch = self.saved_batch.as_mut().or(self.chart.as_mut());
        if let (Some(chart), Some(point)) = (batch, &file.result)
            && let Err(error) = chart.add_file(
                index,
                &file.path,
                &point.histogram,
                self.catalog.is_checked(file.node),
            )
        {
            self.notice = error;
        }
    }

    pub(super) fn sync_channels(&mut self) {
        // The first result of an ordinary batch is not a single-point selection.
        let mut checked = self.run.files.values().filter(|file| {
            self.catalog.is_checked(file.node)
                && (file.result.is_some() || self.run.loading.is_some())
        });
        let single = checked.next().filter(|_| checked.next().is_none());
        let point = single.and_then(|file| file.result.as_ref());
        if let Some(point) = point {
            if self.saved_batch.is_none() {
                match Chart::main_channels(&point.histogram, &self.run.applied) {
                    Ok(chart) => {
                        self.chart_id += 1;
                        self.saved_batch = self.chart.take();
                        self.show(chart);
                    }
                    Err(error) => self.notice = error,
                }
            }
        } else if let Some(batch) = self.saved_batch.take() {
            self.chart_id += 1;
            self.show(batch);
        }
    }

    pub(super) fn selection_changed(&mut self) {
        if self.preview.is_none() && self.mode == Mode::Histogram && self.run.files.len() > 1 {
            if let Some(chart) = self.saved_batch.as_mut().or(self.chart.as_mut()) {
                for (&index, file) in &self.run.files {
                    chart.set_visible(index, self.catalog.is_checked(file.node));
                }
            }
            self.sync_channels();
        } else {
            self.redraw();
        }
    }

    pub(super) fn apply(&mut self) -> Result<Task<Message>, String> {
        let paths = self.catalog.selected_files();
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
}
