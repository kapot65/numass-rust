//! The point worker owns the hits. Keep just one visible projection, one
//! outstanding request, and the latest desired camera and display settings.
mod camera;
mod controls;
mod hover;
pub(crate) use plot::Target;
mod plot;
mod widget;
pub use controls::Control;

use super::{Band, Command, Preview, Viewer};
use iced::widget::canvas;
use numass_viewer_core::inspection::timeline::{Timeline, TimelineQuery};
use std::ops::Range;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Frame,
    Timeline,
    #[default]
    Split,
}

pub(in crate::app) struct Options {
    pub(super) layout: Layout,
    bin: String,
    each: bool,
    context: bool,
    frames: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            layout: Layout::Split,
            bin: "10".into(),
            each: false,
            context: true,
            frames: true,
        }
    }
}

type Projection = Result<Box<Timeline>, String>;

#[derive(Default)]
pub(super) struct Panel {
    revision: u64,
    loading: Option<(u64, TimelineQuery)>,
    ready: Option<(TimelineQuery, Projection)>,
    window: Option<Range<i128>>,
    selected: Option<(usize, u64)>,
    picked: Option<usize>,
    cache: canvas::Cache,
    hover: hover::Hover,
}

impl Panel {
    pub(super) fn reset(&mut self) {
        *self = Self {
            revision: self.revision,
            ..Default::default()
        };
    }

    fn query(&self, options: &Options, band: &Band) -> Option<TimelineQuery> {
        let bin_ms = options.bin.parse().ok()?;
        (1..=1000).contains(&bin_ms).then(|| TimelineQuery {
            window: self.window.clone(),
            bin_ms,
            each: options.each,
            band: band.clone(),
            context: options.context,
        })
    }

    fn data(&self) -> Option<&Timeline> {
        self.ready.as_ref()?.1.as_ref().ok().map(Box::as_ref)
    }

    pub(super) fn select(&mut self, index: usize, timestamp: u64) {
        let previous = self.selected.replace((index, timestamp));
        // Event and trigger positions can straddle a window edge. Clicking a
        // visible event must not move the camera to its hardware timestamp.
        if self.picked.take() == Some(index) || previous == self.selected {
            return;
        }
        if let (Some(view), Some(data)) = (&self.window, self.data()) {
            self.window = Some(camera::follow(view, &data.domain, timestamp.into()));
        }
    }
}

impl Preview {
    pub(super) fn has_timeline(&self) -> bool {
        !self.applying && self.spectrum.is_some()
    }

    pub(in crate::app) fn timeline_needed(&self, options: &Options) -> bool {
        self.has_timeline()
            && options.layout != Layout::Frame
            && self.timeline.loading.is_none()
            && self
                .timeline
                .query(options, &self.band)
                .is_some_and(|query| {
                    self.timeline
                        .ready
                        .as_ref()
                        .is_none_or(|(old, _)| *old != query)
                })
    }

    pub(in crate::app) fn request_timeline(&mut self, options: &Options) {
        if !self.timeline_needed(options) {
            return;
        }
        let (Some(session), Some(query)) =
            (&self.session, self.timeline.query(options, &self.band))
        else {
            return;
        };
        self.timeline.clear_hover();
        self.timeline.revision += 1;
        let revision = self.timeline.revision;
        match session.send(Command::Timeline {
            revision,
            query: query.clone(),
        }) {
            Ok(()) => self.timeline.loading = Some((revision, query)),
            Err(error) => self.fail(error),
        }
    }

    pub(super) fn timeline_reply(&mut self, options: &Options, revision: u64, result: Projection) {
        let panel = &mut self.timeline;
        if panel.loading.as_ref().is_none_or(|(id, _)| *id != revision) {
            return;
        }
        let (_, query) = panel.loading.take().unwrap();
        if panel.query(options, &self.band).as_ref() == Some(&query) {
            panel.ready = Some((query, result));
            panel.cache.clear();
        }
    }
}
