//! Only the latest hovered physical frame matters. Highlighting a different
//! channel of the same frame does not require new samples.
use super::{Command, Panel, Preview, Target};
use numass_viewer_core::inspection::timeline::Thumbnail;

#[derive(Default)]
pub(super) struct Hover {
    pub(super) target: Option<Target>,
    loading: Option<(u64, usize)>,
    pub(super) ready: Option<Result<Thumbnail, String>>,
}

impl Hover {
    fn index(&self) -> Option<usize> {
        match self.target {
            Some(Target::Frame { index, .. }) => Some(index),
            _ => None,
        }
    }
}

impl Panel {
    pub(in crate::app::preview) fn thumbnail(&self) -> Option<&Thumbnail> {
        self.hover.ready.as_ref()?.as_ref().ok()
    }

    pub(in crate::app::preview) fn clear_hover(&mut self) {
        self.hover.target = None;
        self.hover.ready = None;
    }
}

impl Preview {
    pub(super) fn hover(&mut self, revision: u64, target: Option<Target>) {
        let panel = &mut self.timeline;
        if panel.revision != revision || panel.loading.is_some() {
            return;
        }
        let hover = &mut panel.hover;
        let previous = hover.index();
        hover.target = target;
        if previous != hover.index() {
            hover.ready = None;
        }
        self.request_thumbnail();
    }

    fn request_thumbnail(&mut self) {
        let hover = &mut self.timeline.hover;
        let (Some(index), Some(session)) = (hover.index(), &self.session) else {
            return;
        };
        if hover.loading.is_some() || hover.ready.is_some() {
            return;
        }
        let revision = self.timeline.revision;
        match session.send(Command::Thumbnail { revision, index }) {
            Ok(()) => hover.loading = Some((revision, index)),
            Err(error) => self.fail(error),
        }
    }

    pub(in crate::app::preview) fn thumbnail_reply(
        &mut self,
        revision: u64,
        index: usize,
        result: Result<Thumbnail, String>,
    ) {
        let hover = &mut self.timeline.hover;
        if hover.loading != Some((revision, index)) {
            return;
        }
        hover.loading = None;
        if self.timeline.revision == revision && hover.index() == Some(index) {
            hover.ready = Some(result);
        } else {
            self.request_thumbnail();
        }
    }
}
