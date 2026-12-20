use super::{Arc, Command, Message, Phase, Preview, Session, Task, Viewer};

impl Viewer {
    pub(in crate::app) fn apply_point(&mut self) -> Task<Message> {
        let Some(p) = self.preview.as_mut().filter(|p| p.can_apply()) else {
            return Task::none();
        };
        p.detach_chart(&mut self.chart, &mut self.chart_id);
        p.spectrum_id = self.chart_id;
        p.invalidate_results();
        p.error = None;
        p.notice.clear();
        let settings = match self.parameters.settings() {
            Ok(settings) => settings,
            Err(error) => {
                p.error = Some(error);
                p.phase = Phase::Idle;
                return Task::none();
            }
        };
        p.applying = true;
        p.from_batch = false;
        let timestamps = settings.preprocess.timestamps;
        let reload = p.session.is_none() || timestamps != p.settings.preprocess.timestamps;
        p.settings = Arc::new(settings);
        if reload {
            // Preparation consumes the original timestamps and may discard frames.
            // Release the old worker before allocating a replacement for large points.
            p.session = None;
            p.generation = self.chart_id;
            p.nav.current = None;
            p.nav.count = 0;
            p.phase = Phase::Opening;
            p.status = "Reloading point…".into();
            match Session::open(self.catalog.source.clone(), p.path.clone(), timestamps) {
                Ok((session, task)) => {
                    p.session = Some(session);
                    let generation = p.generation;
                    return task.map(move |event| Message::Inspection(generation, event));
                }
                Err(error) => p.fail(error),
            }
        } else {
            p.process();
        }
        Task::none()
    }
}

impl Preview {
    pub(super) fn can_apply(&self) -> bool {
        if self.error.is_some() || matches!(self.phase, Phase::ConfirmScript | Phase::OfferRaw) {
            return true;
        }
        // A seek during debounce changes the index before its source identity arrives.
        self.phase == Phase::Idle
            && (self.nav.current.is_none()
                || self.restore_origin.is_some()
                || self.frame.is_some()
                || !self.trial.waiting())
    }

    pub(super) fn save_position(&mut self) {
        if let Some(frame) = &self.frame {
            self.restore_origin = Some(frame.origin);
        }
        self.clear_frame();
    }

    pub(super) fn clear_frame(&mut self) {
        self.frame = None;
        self.channels.clear();
        self.log.clear();
        self.copy_status = "Copy";
    }

    pub(super) fn resume_after_reload(&mut self) {
        if let (Some(origin), Some(session)) = (self.restore_origin, &self.session) {
            self.phase = Phase::Locating;
            self.status = "Locating original frame…".into();
            if let Err(error) = session.send(Command::Locate(origin)) {
                self.fail(error);
            }
        } else {
            self.process();
        }
    }

    pub(super) fn sync_units(&mut self) {
        let kev = self.settings.process.convert_to_kev;
        if self.band_kev != kev {
            self.band_kev = kev;
            self.min.clear();
            self.max.clear();
            if self.band.take().is_some() {
                self.notice
                    .push_str("Spectrum filter cleared: units changed.");
            }
        }
    }

    pub(super) fn finish_apply(&mut self) {
        if self.events.is_some() && (self.applying || self.applied.is_none()) {
            self.applied = Some(self.settings.clone());
            self.restore_origin = None;
            self.applying = false;
        }
    }
}
