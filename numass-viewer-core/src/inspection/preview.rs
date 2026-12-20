use std::borrow::Cow;

use numass_processing::{
    debug_trace::DebugTrace,
    error::NumassError,
    preprocess::{Baseline, PreprocessStep, StaticPointParams, apply_frame, apply_frame_steps},
    types::NumassFrameFast,
    viewer::ViewerState,
};

use super::{Applied, FrameDetails, FramePreview, FrameView, Inspection};

impl FramePreview {
    fn raw(frame: FrameView, reason: &str) -> Self {
        Self {
            frame,
            requires_apply: Some(reason.into()),
        }
    }
}

impl Inspection {
    /// Evaluate only the requested waveform, leaving point selections and hits untouched.
    /// `run_luau` requests an isolated experiment. Otherwise only unchanged scripts
    /// with unchanged inputs may run. Missing point context returns a raw-only preview.
    pub fn preview(
        &self,
        index: usize,
        draft: &ViewerState,
        run_luau: bool,
    ) -> Result<FramePreview, String> {
        let (time, raw) = self.raw_frame(index)?;
        let mut frame = self.raw_view(index, time, &raw);
        if draft.preprocess.timestamps != self.timestamps {
            return Ok(FramePreview::raw(
                frame,
                "Changing timestamp repair needs the whole point",
            ));
        }

        // Only the final applied samples are retained, not intermediate steps.
        let steps = &draft.preprocess.steps;
        let script = |step: &PreprocessStep| matches!(step, PreprocessStep::Script { .. });
        let cached = self.applied.as_ref().filter(|a| {
            a.point.is_some()
                && steps.starts_with(&a.settings.preprocess.steps)
                && !(run_luau && a.settings.preprocess.steps.iter().any(script))
        });
        let remaining = &steps[cached.map_or(0, |a| a.settings.preprocess.steps.len())..];
        if self.count() > 1
            && remaining
                .iter()
                .any(|step| matches!(step, PreprocessStep::Baseline(Baseline::Point { .. })))
        {
            return Ok(FramePreview::raw(
                frame,
                "This baseline needs point statistics at the same preprocessing step",
            ));
        }
        // Edits after the last script cannot affect its input.
        if !run_luau
            && let Some(last) = steps.iter().rposition(script)
            && !self
                .applied
                .as_ref()
                .is_some_and(|a| a.settings.preprocess.steps.starts_with(&steps[..=last]))
        {
            return Ok(FramePreview::raw(
                frame,
                "Luau or its input changed. Use Run on frame to try it",
            ));
        }
        let params = self.params.as_ref().map_err(Clone::clone)?;
        frame.details = Some(
            preview_details(draft, time, &raw, params, cached, remaining)
                .map_err(|e| e.to_string())?,
        );
        Ok(FramePreview {
            frame,
            requires_apply: None,
        })
    }
}

fn preview_details(
    draft: &ViewerState,
    time: u64,
    raw: &NumassFrameFast<'_>,
    params: &StaticPointParams,
    cached: Option<&Applied>,
    remaining: &[PreprocessStep],
) -> Result<FrameDetails, NumassError> {
    if cached.is_none() && remaining.iter().all(super::frame_local) {
        let frame = apply_frame(raw, remaining, None)?;
        return FrameDetails::preview(draft, time, raw, params, &frame, DebugTrace::default());
    }
    let (mut processed, mut trace) = match cached {
        Some(applied) => (
            applied.processed(time, raw)?,
            applied.script_trace(time, raw, params)?,
        ),
        None => (
            Cow::Owned(apply_frame(raw, &[], None)?),
            DebugTrace::default(),
        ),
    };
    if !remaining.is_empty() {
        processed = Cow::Owned(apply_frame_steps(
            processed.into_owned(),
            remaining,
            Some(params),
            Some(&mut trace),
        )?);
    }
    FrameDetails::preview(draft, time, raw, params, &processed, trace)
}
