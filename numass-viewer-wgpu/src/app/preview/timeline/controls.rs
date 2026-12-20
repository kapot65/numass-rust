use super::{Layout, Options, Panel, Viewer, camera};
use crate::app::{Message, preview::Action};
use iced::{
    Center, Element, Fill,
    widget::{button, checkbox, column, container, row, scrollable, text, text_input, tooltip},
};

#[derive(Debug, Clone)]
pub enum Control {
    Show(Layout),
    Pick(u64, usize),
    Hover(u64, Option<super::Target>),
    Frames(bool),
    Context(bool),
    Each(bool),
    Bin(String),
    Zoom(f64, f64),
    Pan(f64),
    Fit,
}

impl Control {
    pub(super) fn message(self) -> Message {
        Message::Inspector(Action::Timeline(self))
    }
}

impl Viewer {
    pub(in crate::app::preview) fn timeline_control(&mut self, control: Control) {
        let Some(p) = &mut self.preview else { return };
        let options = &mut self.timeline;
        if let Control::Hover(revision, target) = control {
            if options.layout != Layout::Frame && p.has_timeline() && !p.timeline_needed(options) {
                p.hover(revision, target);
            }
            return;
        }
        p.timeline.clear_hover();
        match control {
            Control::Show(layout) => {
                options.layout = layout;
                self.first_frame = true;
            }
            Control::Pick(revision, index) => {
                if p.navigable()
                    && p.nav.current != Some(index)
                    && index < p.nav.count
                    && p.timeline.revision == revision
                    && p.timeline.loading.is_none()
                    && !p.timeline_needed(options)
                {
                    p.timeline.picked = Some(index);
                    self.seek(index);
                }
            }
            Control::Hover(..) => unreachable!(),
            Control::Frames(value) => {
                options.frames = value;
                p.timeline.cache.clear();
            }
            Control::Context(value) => options.context = value,
            Control::Each(value) => options.each = value,
            Control::Bin(bin) => options.bin = bin,
            Control::Fit => p.timeline.window = None,
            Control::Zoom(..) | Control::Pan(_) => {
                let panel = &mut p.timeline;
                let Some(data) = panel.data() else { return };
                let domain = &data.domain;
                let window = panel.window.as_ref().unwrap_or(domain);
                let next = match control {
                    Control::Zoom(anchor, factor) => camera::zoom(window, domain, anchor, factor),
                    Control::Pan(delta) => camera::pan(window, domain, delta),
                    _ => unreachable!(),
                };
                panel.window = (next != *domain).then_some(next);
            }
        }
    }
}

impl Options {
    pub(in crate::app::preview) fn layouts(&self) -> Element<'_, Message> {
        let mut modes = row![].spacing(2);
        for (layout, name) in [
            (Layout::Frame, "Frame"),
            (Layout::Timeline, "Timeline"),
            (Layout::Split, "Split"),
        ] {
            modes = modes.push(
                button(text(name).size(14))
                    .style(if self.layout == layout {
                        button::primary
                    } else {
                        button::secondary
                    })
                    .on_press(Control::Show(layout).message()),
            );
        }
        modes.into()
    }
}

impl Panel {
    pub(in crate::app::preview) fn zoomed(&self) -> bool {
        self.window.is_some()
    }

    pub(in crate::app::preview) fn sidebar<'a>(
        &'a self,
        options: &'a Options,
    ) -> Element<'a, Message> {
        let toggle = |each: bool, label: &'static str| {
            button(text(label).size(13))
                .padding([3, 7])
                .style(if options.each == each {
                    button::primary
                } else {
                    button::secondary
                })
                .on_press(Control::Each(each).message())
        };
        let hint = |control: Element<'a, Message>, description: String| {
            tooltip(control, text(description).size(13), tooltip::Position::Left)
                .style(container::rounded_box)
        };
        let modes = row![
            hint(
                row![toggle(false, "Sum"), toggle(true, "Each")]
                    .spacing(2)
                    .into(),
                "Hardware frames per bin · sum or separate channels".into()
            ),
            hint(
                button(text("Fit").size(13))
                    .padding([3, 7])
                    .on_press_maybe(self.zoomed().then(|| Control::Fit.message()))
                    .into(),
                "Full point · Scroll to zoom · Drag to pan · Click an event to select its frame"
                    .into()
            ),
        ]
        .spacing(8);
        let bin = row![
            text("Bin").size(13),
            text_input("1–1000", &options.bin)
                .size(13)
                .padding([3, 6])
                .width(64)
                .on_input(|bin| Control::Bin(bin).message()),
            text("ms").size(13),
        ]
        .spacing(6)
        .align_y(Center);
        let context = row![
            hint(
                checkbox(options.context)
                    .label("Context")
                    .size(13)
                    .spacing(4)
                    .text_size(12)
                    .on_toggle(|v| Control::Context(v).message())
                    .into(),
                "Show dimmed events outside the spectrum band".into(),
            ),
            hint(
                checkbox(options.frames)
                    .label("Frames")
                    .size(13)
                    .spacing(4)
                    .text_size(12)
                    .on_toggle(|v| Control::Frames(v).message())
                    .into(),
                "Show every physical frame, including those without events".into()
            )
        ]
        .spacing(8)
        .align_y(Center);
        let mut controls = column![modes, bin, context].spacing(5);
        if let Some(data) = self.data() {
            let density = data.events.iter().any(|dot| dot.frame.is_none())
                || (options.frames && data.frames.iter().any(|mark| mark.frame.is_none()));
            let stats = &data.stats;
            let summary = format!(
                "Acq {} s · BAD {}{}",
                data.acquisition_ns as f64 / 1e9,
                data.bad.len(),
                if stats.is_clean() { "" } else { " *" }
            );
            let mut details = format!(
                "Repaired {} · Dropped {} · Duplicates {}",
                stats.repaired, stats.dropped, stats.duplicates
            );
            if let Some(repair) = stats.label("frame") {
                details.push('\n');
                details.push_str(&repair);
            }
            controls = controls.push(hint(text(summary).size(12).into(), details));
            if density {
                controls = controls.push(text("Density · click to zoom").size(12));
            }
        }
        scrollable(controls).width(144).height(Fill).into()
    }
}
