use std::ops::Range;

use iced::{
    Color, Element, Fill, Point, Rectangle, Renderer, Size, Theme,
    advanced::text::Renderer as _,
    alignment::{Horizontal, Vertical},
    mouse,
    widget::{Space, canvas, container, text, tooltip},
};
use iced_plot::{
    LineStyle, MarkerStyle, PlotOverlay, PlotUiMessage, PositionTransform, Series, Transform,
};
use numass_processing::{
    debug_trace::{DebugTrace, TraceCurve, TraceMarker, TraceMarkers, TraceStyle, resolve_color},
    palette::palette,
    print_mode,
};

use super::{
    Chart, color,
    lines::{line, lines},
};

fn style(style: Option<TraceStyle>) -> LineStyle {
    match style.unwrap_or(TraceStyle::Solid) {
        TraceStyle::Solid => LineStyle::solid(),
        TraceStyle::Dashed => LineStyle::dashed(6.0),
        TraceStyle::Dotted => LineStyle::dotted(4.0),
    }
}

fn label(name: Option<String>, channel: Option<u8>, fallback: &str) -> String {
    let name = name
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.into());
    if let Some(channel) = channel {
        let suffix = format!("ch #{}", usize::from(channel) + 1);
        if !name.ends_with(&suffix) {
            return format!("{name} {suffix}");
        }
    }
    name
}

fn curves(curves: Vec<TraceCurve>, fallback: &str) -> Vec<Series> {
    curves
        .into_iter()
        .filter(|c| !c.points.is_empty())
        .enumerate()
        .map(|(index, c)| {
            let tint = resolve_color(c.color, c.channel, None, palette())
                .unwrap_or_else(|| palette().channels.color(index));
            line(
                c.points,
                label(c.name, c.channel, fallback),
                tint,
                style(c.style),
            )
        })
        .collect()
}

#[derive(Default)]
pub(super) struct Annotations {
    targets: Vec<Target>,
    energies: Vec<([f64; 2], Color)>,
}

impl Annotations {
    pub(super) fn view<'a>(&'a self, chart: &'a Chart) -> Element<'a, PlotUiMessage> {
        if self.targets.is_empty() && self.energies.is_empty() {
            return chart.plot.view();
        }
        let labels = (!self.energies.is_empty()).then(|| {
            PlotOverlay::new(
                canvas(EnergyLabels(chart)).width(Fill).height(22.),
                [0.5, 1.],
            )
            .with_axes_transform()
            .align_to_anchor_vertical(Vertical::Bottom)
        });
        chart.plot.view_with_shapes(
            std::iter::empty(),
            self.targets.iter().map(Target::overlay).chain(labels),
            std::convert::identity,
        )
    }
}

struct EnergyLabels<'a>(&'a Chart);

impl canvas::Program<PlotUiMessage> for EnergyLabels<'_> {
    type State = ();

    fn draw(
        &self,
        _: &(),
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let Some(x) = self.0.x_range() else {
            return vec![];
        };
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        // Only the text is thinned at high density. Every square stays pickable.
        let mut right = 0.;
        for &([time, energy], color) in &self.0.annotations.energies {
            if !x.contains(&time) {
                continue;
            }
            let px = ((time - x.start) / (x.end - x.start)) as f32 * bounds.width;
            let content = format!("{energy:.2} keV");
            let half = (content.len() as f32 * 3.5 + 3.).min(bounds.width * 0.5);
            let center = px.clamp(half, bounds.width - half);
            if center - half < right {
                continue;
            }
            right = center + half + 3.;
            // Trigger lines often pass straight through the energy label.
            frame.fill_rectangle(
                Point::new(center - half, 3.),
                Size::new(half * 2., bounds.height - 6.),
                theme.palette().background,
            );
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(center, bounds.height * 0.5),
                color,
                font: renderer.default_font(),
                size: 12.0.into(),
                align_x: Horizontal::Center.into(),
                align_y: Vertical::Center,
                ..Default::default()
            });
        }
        vec![frame.into_geometry()]
    }
}

// Point picking cannot reach the middle of a guide or a custom glyph on the GPU.
struct Target {
    point: [f64; 2],
    transform: PositionTransform,
    description: String,
    color: Color,
    glyph: Option<Glyph>,
}

impl Target {
    fn overlay(&self) -> PlotOverlay<'_, PlotUiMessage> {
        let size = print_mode::radius(20.);
        let area: Element<'_, PlotUiMessage> = match self.glyph {
            Some(glyph) => canvas(glyph).width(size).height(size).into(),
            None if self.transform.x.is_some() => Space::new().width(Fill).height(8.).into(),
            None => Space::new().width(8.).height(Fill).into(),
        };
        let tip = tooltip(
            area,
            text(&self.description).size(13).color(self.color),
            tooltip::Position::FollowCursor,
        )
        .style(container::rounded_box);
        PlotOverlay::new(tip, self.point).with_transform(self.transform.clone())
    }
}

// iced_plot supports filled squares and circles, but not diamonds or hollow squares.
#[derive(Clone, Copy)]
struct Glyph {
    shape: TraceMarker,
    filled: bool,
    color: Color,
}

impl canvas::Program<PlotUiMessage> for Glyph {
    type State = ();

    fn draw(
        &self,
        _: &(),
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let Point { x, y } = frame.center();
        let r = print_mode::radius(8.);
        let path = match self.shape {
            TraceMarker::Diamond => canvas::Path::new(|p| {
                p.move_to(Point::new(x, y - r));
                p.line_to(Point::new(x + r, y));
                p.line_to(Point::new(x, y + r));
                p.line_to(Point::new(x - r, y));
                p.close();
            }),
            TraceMarker::Square => {
                canvas::Path::rectangle(Point::new(x - r, y - r), Size::new(2. * r, 2. * r))
            }
            TraceMarker::Circle => canvas::Path::circle(frame.center(), r),
        };
        if self.filled {
            frame.fill(&path, self.color);
        } else {
            frame.stroke(
                &path,
                canvas::Stroke::default()
                    .with_width(print_mode::width(1.5))
                    .with_color(self.color),
            );
        }
        vec![frame.into_geometry()]
    }
}

fn markers(m: TraceMarkers, annotations: &mut Annotations, strip: Option<&Transform>) -> Series {
    let tint =
        color(resolve_color(m.color, m.channel, None, palette()).unwrap_or(palette().selection));
    let name = label(m.name, m.channel, "Event");
    let filled = m.filled.unwrap_or(true);
    let (marker, pickable) = match (m.shape.unwrap_or(TraceMarker::Circle), filled) {
        (TraceMarker::Circle, true) => (MarkerStyle::circle(print_mode::radius(10.)), true),
        (TraceMarker::Circle, false) => (MarkerStyle::ring(print_mode::radius(14.)), true),
        (TraceMarker::Square, true) => (MarkerStyle::square(print_mode::radius(9.)), true),
        (shape, _) => {
            let unit = if strip.is_some() { "keV" } else { "ADC" };
            annotations
                .targets
                .extend(m.points.iter().map(|&[x, y]| Target {
                    point: [x, y],
                    transform: PositionTransform::new(None, strip.cloned()),
                    description: format!("{name}\n{x:.2} ns · {y:.2} {unit}"),
                    color: tint,
                    glyph: Some(Glyph {
                        shape,
                        filled,
                        color: tint,
                    }),
                }));
            // Keep the real coordinates in the plot for auto-fit only.
            (MarkerStyle::circle(0.), false)
        }
    };
    Series::markers_only(m.points, marker)
        .with_color(tint)
        .with_label(name)
        .with_pickable(pickable)
}

// Energy is only a position within the strip, never a data value on the ADC axis.
// Use one transform for survivors, absorbed events, and the matching halos.
fn energy_strip(post: &[TraceMarkers], links: &[TraceCurve]) -> Transform {
    let points = post
        .iter()
        .flat_map(|m| &m.points)
        .chain(links.iter().flat_map(|l| &l.points));
    let (min, max) = points.fold((f64::INFINITY, f64::NEG_INFINITY), |(min, max), &[_, y]| {
        (min.min(y), max.max(y))
    });
    let mapping = if max > min {
        let scale = 0.07 / (max - min);
        Transform::affine(scale, 0.83 - min * scale)
    } else {
        Transform::affine(0., 0.87)
    };
    Transform::axes().then(mapping)
}

fn diagnostics(trace: DebugTrace, annotations: &mut Annotations) -> Vec<Series> {
    let mut series = curves(trace.curves.unwrap_or_default(), "Signal");
    // Unlike iced_plot reference lines, mixed-coordinate series contribute
    // their one data coordinate to auto-fit, including in line-only frames.
    let mut add_guide = |guide: Series, point, description| {
        annotations.targets.push(Target {
            point,
            transform: guide.transform.clone(),
            description,
            color: guide.color,
            glyph: None,
        });
        series.push(guide.with_pickable(false));
    };
    for h in trace.hlines.into_iter().flatten() {
        let tint =
            resolve_color(h.color, h.channel, h.color_role, palette()).unwrap_or(palette().trigger);
        let name = label(h.name, h.channel, "Level");
        let description = format!("{name}: {:.2} ADC", h.y);
        add_guide(
            line(vec![[0., h.y], [1., h.y]], name, tint, style(h.style))
                .with_transform_x(Transform::axes()),
            [0.5, h.y],
            description,
        );
    }
    for v in trace.vlines.into_iter().flatten() {
        let tint = resolve_color(v.color, v.channel, None, palette()).unwrap_or(palette().trigger);
        let name = label(v.name, v.channel, "Time");
        let description = format!("{name}: {:.2} ns", v.x);
        add_guide(
            line(vec![[v.x, 0.], [v.x, 1.]], name, tint, style(v.style))
                .with_transform_y(Transform::axes()),
            [v.x, 0.5],
            description,
        );
    }
    for m in trace
        .markers
        .into_iter()
        .flatten()
        .filter(|m| !m.points.is_empty())
    {
        series.push(markers(m, annotations, None));
    }
    series
}

fn final_events(
    post: Vec<TraceMarkers>,
    links: Vec<TraceCurve>,
    kev: bool,
    band: Option<Range<f32>>,
    annotations: &mut Annotations,
) -> Vec<Series> {
    let strip = kev.then(|| energy_strip(&post, &links));
    let mut series = curves(links, "Merge");
    let mut matches = Vec::new();
    for mut m in post.into_iter().filter(|m| !m.points.is_empty()) {
        if let Some(range) = &band {
            matches.extend(
                m.points
                    .iter()
                    .copied()
                    .filter(|p| range.contains(&(p[1] as f32))),
            );
        }
        m.shape = Some(TraceMarker::Square);
        let group = markers(m, annotations, strip.as_ref());
        if kev {
            annotations
                .energies
                .extend(group.positions.iter().map(|&p| (p, group.color)));
        }
        series.push(group);
    }
    if !matches.is_empty() {
        series.push(
            Series::markers_only(matches, MarkerStyle::ring(print_mode::radius(22.)))
                .with_color(color(palette().selection))
                .with_pickable(false),
        );
    }
    if let Some(transform) = strip {
        for item in &mut series {
            item.transform.y = Some(transform.clone());
        }
        annotations
            .energies
            .sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
    }
    series
}

impl Chart {
    /// Trace geometry stays in ADC. Only postprocessing uses the applied units.
    pub fn waveform(
        trace: DebugTrace,
        post: Vec<TraceMarkers>,
        links: Vec<TraceCurve>,
        kev: bool,
        band: Option<Range<f32>>,
    ) -> Result<Self, String> {
        let mut annotations = Annotations::default();
        let mut series = diagnostics(trace, &mut annotations);
        series.extend(final_events(post, links, kev, band, &mut annotations));
        if series.is_empty() {
            return Err("No waveform samples in this frame".into());
        }
        let builder = lines("Time (ns)", "Amplitude (ADC)")
            .disable_legend()
            .with_hover_highlight_provider(|ctx, p| {
                let unit = if p.transform.y.is_some() {
                    "keV"
                } else {
                    "ADC"
                };
                Some(format!(
                    "{}\n{:.2} ns · {:.2} {unit}",
                    ctx.series_label, p.x, p.y
                ))
            });
        let mut chart = Self::build(
            series.into_iter().fold(builder, |b, s| b.add_series(s)),
            Default::default(),
            72.0,
        )?;
        chart.annotations = annotations;
        Ok(chart)
    }
}
