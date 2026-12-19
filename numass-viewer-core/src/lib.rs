//! Shared, UI-independent point operations for desktop and browser viewers.
pub mod inspection;
pub mod load;
use numass_processing::{
    postprocess::PostProcessStep, query::PointHistogramResult, types::second, viewer::ViewerState,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measurement {
    pub counts: usize,
    pub seconds: f64,
}

impl Measurement {
    pub fn rate(self) -> Option<f64> {
        (self.seconds.is_finite() && self.seconds > 0.0).then(|| self.counts as f64 / self.seconds)
    }
}

pub fn measurement(result: &PointHistogramResult, applied: &ViewerState) -> Measurement {
    let params = &result.point;
    let duration = if applied
        .post_process
        .contains(&PostProcessStep::DropBadBlocks {})
    {
        params.effective_time()
    } else {
        params.acquisition_time
    };
    Measurement {
        counts: result.histogram.events_all(None),
        seconds: duration.get::<second>(),
    }
}
