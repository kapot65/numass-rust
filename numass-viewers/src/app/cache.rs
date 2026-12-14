use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::SystemTime};

use egui::mutex::Mutex;
use numass_processing::{
    storage::load_modified_time,
    viewer::{EMPTY_POINT, PointState, ViewerState},
};

use super::{DataViewerApp, ProcessingStatus, spawn};

#[derive(Clone, PartialEq)]
struct Applied {
    root: PathBuf,
    params: ViewerState,
}

impl Applied {
    /// None is a hit; empty results and failures still replace stale data.
    async fn refresh(&self, path: PathBuf, candidate: Option<SystemTime>) -> Option<PointState> {
        if candidate.is_none() {
            let params = self.params.clone();
            return Some(
                crate::process_point(
                    path,
                    params.preprocess,
                    params.process,
                    params.post_process,
                    params.histogram,
                )
                .await
                .unwrap_or(EMPTY_POINT),
            );
        }
        let modified = load_modified_time(path.clone()).await;
        if CachedPoint::matches_revision(candidate, modified) {
            return None;
        }

        // process_point would repeat the metadata request (a PROPFIND on web).
        // Reuse its histogram loader and the revision we just read instead.
        let params = self.params.clone();
        Some(
            match crate::load_histogram(
                &path,
                params.preprocess,
                params.process,
                params.post_process,
                params.histogram,
            )
            .await
            {
                Ok(Some((histogram, point))) => {
                    crate::point_from_histogram(histogram, point, modified)
                }
                Ok(None) => EMPTY_POINT,
                Err(error) => PointState {
                    error: Some(error),
                    modified,
                    ..EMPTY_POINT
                },
            },
        )
    }
}

pub(super) struct CachedPoint {
    pub point: PointState,
    applied: Option<Arc<Applied>>,
    pending: bool,
}

impl Default for CachedPoint {
    fn default() -> Self {
        Self {
            point: EMPTY_POINT,
            applied: None,
            pending: false,
        }
    }
}

type Status = Arc<Mutex<ProcessingStatus>>;

#[derive(Default)]
pub(super) struct PointCache {
    pub entries: BTreeMap<String, CachedPoint>,
    pub status: Status,
}

impl PointCache {
    pub(super) fn snapshot(&self) -> BTreeMap<String, PointState> {
        self.entries
            .iter()
            .map(|(name, entry)| (name.clone(), entry.point.clone()))
            .collect()
    }

    fn begin(&mut self) -> Status {
        let mut total = 0;
        for entry in self.entries.values_mut() {
            entry.pending = entry.point.opened;
            total += usize::from(entry.pending);
        }
        // The status allocation also identifies the job. Old tasks can only
        // advance their own counters, even if the same path is selected again.
        self.status = Arc::new(Mutex::new(ProcessingStatus {
            running: total > 0,
            total,
            processed: 0,
        }));
        self.status.clone()
    }

    fn finish(
        &mut self,
        status: Status,
        path: &str,
        applied: Arc<Applied>,
        result: Option<PointState>,
    ) {
        if Arc::ptr_eq(&self.status, &status)
            && let Some(entry) = self.entries.get_mut(path)
            && entry.pending
        {
            entry.pending = false;
            if let Some(result) = result {
                entry.point = PointState {
                    opened: entry.point.opened,
                    ..result
                };
                entry.applied = Some(applied);
            }
        }
        crate::inc_status(status);
    }
}

impl CachedPoint {
    pub(super) fn set_opened(&mut self, opened: bool) {
        if !opened {
            self.pending = false;
        }
        self.point.opened = opened;
    }

    fn matches_revision(candidate: Option<SystemTime>, current: Option<SystemTime>) -> bool {
        current.is_some() && current == candidate
    }

    fn candidate(&self, request: &Applied) -> Option<SystemTime> {
        if self.point.error.is_none()
            && self.point.histogram.is_some()
            && self.applied.as_deref() == Some(request)
        {
            self.point.modified
        } else {
            None
        }
    }
}

impl DataViewerApp {
    pub(super) fn process(&mut self) {
        let Some(root) = self.storage_root_path() else {
            return;
        };
        let applied = Arc::new(Applied {
            root,
            params: ViewerState {
                changed: false,
                ..self.processing_params.clone()
            },
        });
        let mut cache = self.state.lock();
        let status = cache.begin();
        for (path, entry) in &cache.entries {
            if !entry.pending {
                continue;
            }
            let candidate = entry.candidate(&applied);
            let path = path.clone();
            let state = Arc::clone(&self.state);
            let status = Arc::clone(&status);
            let applied = Arc::clone(&applied);
            spawn(async move {
                let result = applied.refresh((&path).into(), candidate).await;
                state.lock().finish(status, &path, applied, result);
            });
        }
    }
}

#[cfg(test)]
mod tests;
