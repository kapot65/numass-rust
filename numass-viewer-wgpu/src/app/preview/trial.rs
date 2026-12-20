//! One replaceable waveform request. Point results and navigation stay applied.
use super::{Action, Command, Message, Phase, Preview, Viewer, ViewerState};
use iced::{
    Subscription,
    time::{Duration, Instant},
};
use numass_viewer_core::inspection::FramePreview;

#[derive(Default)]
pub(super) struct Trial {
    revision: u64,
    due: Option<Instant>,
    draft: Option<Result<Box<ViewerState>, String>>,
    experiment: Option<Result<Box<ViewerState>, String>>,
    pub(super) requires_apply: Option<String>,
}

impl Trial {
    pub(super) fn waiting(&self) -> bool {
        self.due.is_some()
    }

    pub(super) fn active(&self) -> bool {
        self.waiting() || self.draft.is_some() || self.isolated()
    }

    pub(super) fn isolated(&self) -> bool {
        self.experiment.is_some()
    }

    pub(super) fn invalidate(&mut self) {
        self.revision += 1;
        self.experiment = None;
        self.requires_apply = None;
    }

    pub(super) fn reset(&mut self) {
        self.invalidate();
        self.due = None;
        self.draft = None;
    }
}

impl Preview {
    pub(in crate::app) fn preview_timer(&self) -> Subscription<Message> {
        if self.trial.due.is_some() {
            iced::time::every(Duration::from_millis(40))
                .map(|_| Message::Inspector(Action::PreviewDue(Instant::now())))
        } else {
            Subscription::none()
        }
    }

    fn snapshot_preview(&mut self, parameters: &crate::parameters::Parameters) {
        self.trial.due = None;
        let draft = parameters.frame_settings(false);
        let same = draft.as_ref().is_ok_and(|d| {
            d.preprocess == self.settings.preprocess
                && d.process == self.settings.process
                && d.post_process == self.settings.post_process
        });
        self.trial.draft = (!same).then(|| draft.map(Box::new));
    }

    pub(super) fn can_run(&self) -> bool {
        self.navigable()
            && self.nav.current.is_some()
            && !(self.trial.isolated() && matches!(self.phase, Phase::Preview(_)))
    }

    pub(super) fn request_frame(&mut self, index: usize) -> Result<(), String> {
        let Some(session) = &self.session else {
            return Ok(());
        };
        // Publish the applied snapshot only after its first frame succeeds, even
        // if a newer edit was queued during processing or initial selection.
        let committing = self.applying || (self.events.is_some() && self.applied.is_none());
        if self.trial.due.is_some() && !committing {
            self.status = "Updating preview…".into();
            return Ok(());
        }
        let request = self.trial.experiment.as_ref().or(self.trial.draft.as_ref());
        match request.filter(|_| !committing) {
            Some(Ok(draft)) => {
                self.phase = Phase::Preview(self.trial.revision);
                self.status = "Computing preview…".into();
                session.send(Command::Preview {
                    revision: self.trial.revision,
                    index,
                    draft: draft.clone(),
                    run_luau: self.trial.isolated(),
                })
            }
            Some(Err(error)) => {
                self.status = format!("Preview failed: {error}");
                Ok(())
            }
            None => {
                self.phase = Phase::Frame(index);
                self.status = "Loading frame…".into();
                session.send(Command::Frame(index))
            }
        }
    }
}

impl Viewer {
    pub(in crate::app) fn queue_preview(&mut self) {
        let Some(p) = &mut self.preview else { return };
        let preparing = matches!(
            p.phase,
            Phase::Opening | Phase::ConfirmScript | Phase::Processing
        );
        if p.error.is_some() || (!preparing && !p.applying && p.spectrum.is_none()) {
            if p.trial.isolated() {
                self.reset_preview();
            }
            return;
        }
        p.trial.invalidate();
        p.trial.due = Some(Instant::now() + Duration::from_millis(120));
        if !p.applying {
            p.detach_chart(&mut self.chart, &mut self.chart_id);
            p.save_position();
            p.dispatch();
        }
    }

    pub(super) fn preview_due(&mut self, now: Instant) {
        let Some(p) = &mut self.preview else { return };
        if p.trial.due.is_none_or(|due| now < due) {
            return;
        }
        p.snapshot_preview(&self.parameters);
        p.dispatch();
    }

    pub(super) fn run_on_frame(&mut self) {
        let Some(p) = self.preview.as_mut().filter(|p| p.can_run()) else {
            return;
        };
        if p.trial.due.is_some() {
            p.snapshot_preview(&self.parameters);
        }
        p.trial.invalidate();
        p.trial.experiment = Some(self.parameters.frame_settings(true).map(Box::new));
        p.detach_chart(&mut self.chart, &mut self.chart_id);
        p.save_position();
        p.dispatch();
    }

    pub(in crate::app) fn reset_preview(&mut self) {
        let Some(p) = &mut self.preview else { return };
        if p.trial.active() {
            p.trial.reset();
            if !p.applying && p.error.is_none() {
                self.refresh_frame();
            }
        }
    }

    pub(super) fn preview_reply(
        &mut self,
        revision: u64,
        result: Result<Box<FramePreview>, String>,
    ) {
        let Some(p) = &mut self.preview else { return };
        if p.phase != Phase::Preview(revision) {
            return;
        }
        p.phase = Phase::Idle;
        if p.trial.revision != revision || p.pending_selection {
            p.dispatch();
            return;
        }
        match result {
            Ok(result) => {
                p.trial.requires_apply = result.requires_apply;
                p.restore_origin = None;
                p.set_frame(Box::new(result.frame));
                self.redraw_waveform();
            }
            Err(error) => p.status = format!("Preview failed: {error}"),
        }
    }
}
