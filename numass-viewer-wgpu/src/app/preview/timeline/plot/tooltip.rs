use super::{Frame, Path, Point, Size, Stroke, Target, Theme, color, palette, seconds};
use crate::app::{Message, preview::timeline::Panel};
use iced::{
    Element, Rectangle, Renderer, mouse,
    widget::{Space, canvas, column, container, text, tooltip},
};
use numass_viewer_core::inspection::timeline::Thumbnail;

// Canvas text is rendered above all its geometry, including a painted popup.
// Use an actual overlay so axis labels and BAD never bleed through the image.
pub(in crate::app::preview::timeline) fn with_tooltip<'a>(
    tracks: Element<'a, Message>,
    panel: &'a Panel,
) -> Element<'a, Message> {
    let content: Element<'a, Message> = match panel.hover.target {
        Some(Target::Density { count }) => {
            text(format!("×{count} · Click to zoom")).size(13).into()
        }
        Some(Target::Frame { index, channel }) if panel.hover.ready.is_some() => {
            let mut tip = column![].spacing(4);
            if let Some(image) = panel.thumbnail() {
                let source = if image.processed { "Processed" } else { "Raw" };
                let accent = channel
                    .map_or_else(String::new, |ch| format!(" · ch #{}", usize::from(ch) + 1));
                tip = tip
                    .push(text(format!("Frame {} · {source}{accent}", index + 1)).size(13))
                    .push(text(seconds(image.time_ns.into(), 1)).size(12))
                    .push(canvas(Mini { image, channel }).width(248).height(76));
            } else {
                tip = tip.push(text(format!("Frame {} · Unavailable", index + 1)).size(13));
            }
            tip.into()
        }
        _ => {
            return tooltip(tracks, Space::new(), tooltip::Position::FollowCursor)
                .padding(0)
                .into();
        }
    };
    // FollowCursor anchors the content's bottom-left corner at the pointer.
    let card = container(content).padding(8).style(container::rounded_box);
    tooltip(
        tracks,
        container(card).padding(12),
        tooltip::Position::FollowCursor,
    )
    .padding(0)
    .into()
}

struct Mini<'a> {
    image: &'a Thumbnail,
    channel: Option<u8>,
}

impl canvas::Program<Message> for Mini<'_> {
    type State = ();
    fn draw(
        &self,
        _: &(),
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        curves(
            &mut frame,
            self.image,
            self.channel,
            Point::new(2., 2.),
            Size::new(bounds.width - 4., bounds.height - 4.),
        );
        vec![frame.into_geometry()]
    }
}

fn curves(frame: &mut Frame, image: &Thumbnail, channel: Option<u8>, origin: Point, size: Size) {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for point in image.curves.iter().flat_map(|c| &c.points) {
        for i in 0..2 {
            min[i] = min[i].min(point[i]);
            max[i] = max[i].max(point[i]);
        }
    }
    let fraction = |v: f32, i: usize| {
        if max[i] > min[i] {
            (v - min[i]) / (max[i] - min[i])
        } else {
            0.5
        }
    };
    let project = |[x, y]: [f32; 2]| {
        Point::new(
            origin.x + size.width * fraction(x, 0),
            origin.y + size.height * (1. - fraction(y, 1)),
        )
    };
    let colors = palette().channels;
    let focus = channel.filter(|&ch| {
        image
            .curves
            .iter()
            .any(|c| c.channel == ch && !c.points.is_empty())
    });
    // Draw the hovered channel last, even where several baselines overlap.
    for highlighted in [false, true] {
        for curve in image
            .curves
            .iter()
            .filter(|c| (Some(c.channel) == focus) == highlighted)
        {
            let Some((&first, rest)) = curve.points.split_first() else {
                continue;
            };
            let mut tint = color(colors.color(curve.channel as usize));
            if focus.is_some() && !highlighted {
                tint = tint.scale_alpha(0.38);
            }
            if rest.is_empty() {
                frame.fill(&Path::circle(project(first), 1.5), tint);
                continue;
            }
            let path = Path::new(|p| {
                p.move_to(project(first));
                for &point in rest {
                    p.line_to(project(point));
                }
            });
            frame.stroke(
                &path,
                Stroke::default()
                    .with_color(tint)
                    .with_width(if highlighted { 1.8 } else { 1. }),
            );
        }
    }
}
