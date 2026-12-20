use std::ops::Range;

use iced::{
    Color, Font, Point, Size, Theme, Vector,
    alignment::{Horizontal, Vertical},
    widget::canvas::{Frame, Path, Stroke, Text},
};
use numass_processing::palette::palette;
use numass_viewer_core::inspection::timeline::{Dot, Timeline};

use crate::charts::color;

mod marks;
mod tooltip;
pub(super) use tooltip::with_tooltip;

pub(super) const LEFT: f32 = 72.;
pub(super) const RIGHT: f32 = 14.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Frame { index: usize, channel: Option<u8> },
    Density { count: u32 },
}

struct Plot<'a> {
    data: &'a Timeline,
    width: f32,
    trigger: Range<f32>,
    bundle: Range<f32>,
    frames: Option<Range<f32>>,
}

impl<'a> Plot<'a> {
    fn new(data: &'a Timeline, size: Size, frames: bool) -> Option<Self> {
        let width = size.width - LEFT - RIGHT;
        let (top, margin) = if size.height < 180. {
            (8., 18.)
        } else {
            (9., 24.)
        };
        let bottom = size.height - margin;
        let frames = frames.then(|| bottom - (size.height / 8.).clamp(14., 36.)..bottom);
        let bundle_end = frames.as_ref().map_or(bottom, |track| track.start - 8.);
        let gap = 18.; // Room for BAD labels and both y scales.
        let available = bundle_end - top - gap;
        let split = top + (available * 0.35).max(19.);
        (width > 0. && available >= 38. && !data.window.is_empty()).then_some(Self {
            data,
            width,
            trigger: top..split,
            bundle: split + gap..bundle_end,
            frames,
        })
    }

    fn bottom(&self) -> f32 {
        self.frames
            .as_ref()
            .map_or(self.bundle.end, |track| track.end)
    }

    fn x(&self, ns: i128) -> f32 {
        let window = &self.data.window;
        LEFT + ((ns - window.start) as f64 * self.width as f64 / (window.end - window.start) as f64)
            as f32
    }

    fn visible_x(&self, time: i128) -> Option<f32> {
        self.data.window.contains(&time).then(|| self.x(time))
    }

    fn point(&self, dot: &Dot) -> Option<Point> {
        let a = &self.data.amplitude;
        if !self.data.window.contains(&dot.time_ns) || !(a.start..=a.end).contains(&dot.amplitude) {
            return None;
        }
        let fraction = if a.start == a.end {
            0.5
        } else {
            ((f64::from(dot.amplitude) - f64::from(a.start))
                / (f64::from(a.end) - f64::from(a.start))) as f32
        };
        Some(Point::new(
            self.x(dot.time_ns),
            self.bundle.end - fraction * (self.bundle.end - self.bundle.start),
        ))
    }
}

pub(super) fn pick(data: &Timeline, size: Size, point: Point, frames: bool) -> Option<Target> {
    let plot = Plot::new(data, size, frames)?;
    if !(LEFT..=LEFT + plot.width).contains(&point.x) {
        return None;
    }
    if let Some(track) = &plot.frames
        && (track.start..=track.end).contains(&point.y)
    {
        return plot.pick_frame(point.x);
    }
    if !(plot.bundle.start..=plot.bundle.end).contains(&point.y) {
        return None;
    }
    plot.pick_event(point)
}

pub(super) fn selection(
    frame: &mut Frame,
    theme: &Theme,
    data: &Timeline,
    index: usize,
    timestamp: u64,
    frames: bool,
) {
    let Some(plot) = Plot::new(data, frame.size(), frames) else {
        return;
    };
    let ink = theme.palette();
    let time = i128::from(timestamp);
    if let Some(x) = plot.visible_x(time) {
        for (width, color) in [(4., ink.background.scale_alpha(0.8)), (1.5, ink.text)] {
            frame.fill_rectangle(
                Point::new(x - width / 2., plot.trigger.start),
                Size::new(width, plot.bottom() - plot.trigger.start),
                color,
            );
            if let Some(track) = &plot.frames {
                frame.fill_rectangle(
                    Point::new(x - width / 2. - 1., track.start),
                    Size::new(width + 2., track.end - track.start),
                    color,
                );
            }
        }
    }
    for dot in &data.events {
        if dot.frame.map(|i| i as usize) == Some(index)
            && let Some(p) = plot.point(dot)
        {
            let ring = Path::circle(p, if frame.size().height < 180. { 3.5 } else { 5. });
            for (width, color) in [(3.5, ink.background), (1.7, ink.text)] {
                frame.stroke(&ring, Stroke::default().with_width(width).with_color(color));
            }
        }
    }
}

pub(super) fn draw(
    frame: &mut Frame,
    theme: &Theme,
    font: Font,
    data: &Timeline,
    bin_ms: u16,
    frames: bool,
) {
    let Some(plot) = Plot::new(data, frame.size(), frames) else {
        return;
    };
    let ink = theme.palette();
    let max = data
        .triggers
        .iter()
        .map(|bin| bin.count)
        .max()
        .unwrap_or(1)
        .max(1);
    plot.axes(frame, font, ink.text, max);

    let channels = palette().channels;
    let colors: [Color; 256] = std::array::from_fn(|i| color(channels.color(i)));
    let bin_ns = i128::from(bin_ms) * 1_000_000;
    for bin in &data.triggers {
        let left = bin.start_ns.max(data.window.start);
        let right = (bin.start_ns + bin_ns).min(data.window.end);
        if left >= right || bin.count == 0 {
            continue;
        }
        let x = plot.x(left);
        let width = plot.x(right) - x;
        let height =
            ((plot.trigger.end - plot.trigger.start) * bin.count as f32 / max as f32).max(1.);
        let tint = bin.channel.map_or(ink.primary, |ch| colors[ch as usize]);
        frame.fill_rectangle(
            Point::new(x, plot.trigger.end - height),
            Size::new(width.max(1.), height),
            tint.scale_alpha(if bin.channel.is_some() { 0.34 } else { 0.72 }),
        );
        if bin.channel.is_some() {
            frame.fill_rectangle(
                Point::new(x, plot.trigger.end - height),
                Size::new(width.max(1.), 1.),
                tint,
            );
        }
    }

    plot.intervals(frame, font, ink.text, ink.danger);
    plot.draw_marks(frame, ink.primary, &colors);
}

fn ticks(lo: f64, hi: f64, height: f32, counts: bool) -> Vec<iced_plot::Tick> {
    let mut ticks = iced_plot::default_tick_producer(lo, hi, f64::from(height) / 2.);
    if counts {
        ticks.retain(|tick| tick.value.fract() == 0.);
    }
    // A short Split track may fit only one rounded tick. Label its limits
    // instead, so the count or amplitude scale is still readable.
    if ticks.len() < 2 {
        let step = if counts { 1. } else { (hi - lo) / 100. };
        return [lo, hi]
            .into_iter()
            .map(|v| iced_plot::Tick::new(v, step, iced_plot::TickWeight::Major))
            .collect();
    }
    for tick in &mut ticks {
        if tick.value.abs() < tick.step_size * 1e-8 {
            tick.value = 0.;
        }
    }
    ticks
}

impl Plot<'_> {
    fn axes(&self, frame: &mut Frame, font: Font, text: Color, max: u32) {
        let a = &self.data.amplitude;
        let unit = if self.data.kev { "keV" } else { "ADC" };
        let grid = text.scale_alpha(0.13);
        for (track, title, units, lo, hi) in [
            (&self.trigger, "Trigger", "n/bin", 0., f64::from(max)),
            (
                &self.bundle,
                "Bundle",
                unit,
                f64::from(a.start),
                f64::from(a.end),
            ),
        ] {
            let height = track.end - track.start;
            let middle = track.start + height / 2.;
            let title_size = ((height + 12.) / 3.5).clamp(9., 12.);
            frame.with_save(|frame| {
                frame.translate(Vector::new(15., middle));
                frame.rotate(-std::f32::consts::FRAC_PI_2);
                if height >= 90. {
                    label(
                        frame,
                        font,
                        format!("{title} ({units})"),
                        Point::new(0., 0.),
                        12.,
                        Horizontal::Center,
                        text,
                    );
                } else {
                    label(
                        frame,
                        font,
                        title,
                        Point::new(0., -7.),
                        title_size,
                        Horizontal::Center,
                        text,
                    );
                    label(
                        frame,
                        font,
                        units,
                        Point::new(0., 7.),
                        title_size,
                        Horizontal::Center,
                        text.scale_alpha(0.75),
                    );
                }
            });
            frame.fill_rectangle(
                Point::new(LEFT, track.start),
                Size::new(self.width, height),
                text.scale_alpha(0.035),
            );
            for tick in ticks(lo, hi, height, track == &self.trigger) {
                let value = iced_plot::default_formatter(tick);
                let value = if value.len() > 6 {
                    format!("{:.1e}", tick.value)
                } else {
                    value
                };
                let y = track.end - height * ((tick.value - lo) / (hi - lo)) as f32;
                frame.fill_rectangle(Point::new(LEFT, y), Size::new(self.width, 1.), grid);
                let size = if value.len() > 5 || height < 32. {
                    10.
                } else {
                    12.
                };
                label(
                    frame,
                    font,
                    value,
                    Point::new(LEFT - 6., y),
                    size,
                    Horizontal::Right,
                    text,
                );
            }
        }

        if let Some(track) = &self.frames {
            frame.fill_rectangle(
                Point::new(LEFT, track.start),
                Size::new(self.width, track.end - track.start),
                text.scale_alpha(0.035),
            );
            label(
                frame,
                font,
                "Frames",
                Point::new(LEFT - 6., (track.start + track.end) / 2.),
                12.,
                Horizontal::Right,
                text,
            );
        }
        let window = &self.data.window;
        let span = window.end - window.start;
        let target = (self.width / 100.).floor().max(1.) as i128;
        let raw = (span / target).max(1);
        let base = 10_i128.pow(raw.ilog10());
        let step = [base, 2 * base, 5 * base]
            .into_iter()
            .find(|&n| n >= raw)
            .unwrap_or(10 * base);
        let first = window.start + (-window.start).rem_euclid(step);
        let (offset, size) = if frame.size().height < 180. {
            (11., 10.)
        } else {
            (14., 12.)
        };
        let mut last = 0.;
        for i in 0..=(window.end - first).div_euclid(step) {
            let time = first + i * step;
            let x = self.x(time);
            frame.fill_rectangle(
                Point::new(x, self.trigger.start),
                Size::new(1., self.bottom() - self.trigger.start),
                grid,
            );
            let value = seconds(time, step);
            let half = value.len() as f32 * size * 0.3;
            let center = x.min(LEFT + self.width + RIGHT - half);
            if center - half >= last {
                label(
                    frame,
                    font,
                    value,
                    Point::new(center, self.bottom() + offset),
                    size,
                    Horizontal::Center,
                    text,
                );
                last = center + half + 4.;
            }
        }
    }

    fn intervals(&self, frame: &mut Frame, font: Font, text: Color, danger: Color) {
        let window = &self.data.window;
        let top = self.trigger.start;
        let height = self.bottom() - top;
        let acquisition = i128::from(self.data.acquisition_ns);
        let mut shade = |range: Range<i128>, tint: Color, bad: bool| {
            let start = range.start.max(window.start);
            let end = range.end.min(window.end);
            if start >= end {
                return;
            }
            let x = self.x(start);
            let width = self.x(end) - x;
            frame.fill_rectangle(
                Point::new(x, top),
                Size::new(width, height),
                tint.scale_alpha(0.075),
            );
            if bad && width >= 34. {
                label(
                    frame,
                    font,
                    "BAD",
                    Point::new(x + width / 2., self.trigger.end + 8.),
                    11.,
                    Horizontal::Center,
                    danger,
                );
            }
        };
        shade(window.start..0, text, false);
        shade(acquisition..window.end, text, false);
        for bad in &self.data.bad {
            shade(bad.clone(), danger, true);
        }
        let mut boundary = |time: i128, tint: Color| {
            if (window.start..=window.end).contains(&time) {
                frame.fill_rectangle(
                    Point::new(self.x(time) - 0.75, top),
                    Size::new(1.5, height),
                    tint.scale_alpha(0.8),
                );
            }
        };
        boundary(0, text);
        boundary(acquisition, text);
        for bad in &self.data.bad {
            boundary(bad.start, danger);
            boundary(bad.end, danger);
        }
    }
}

fn seconds(time: i128, step: i128) -> String {
    // Absolute seconds can lose nanoseconds even in f64. Format from integers.
    let sign = if time < 0 { "-" } else { "" };
    let ns = time.unsigned_abs();
    let whole = ns / 1_000_000_000;
    let digits = 9_u32.saturating_sub(step.ilog10()) as usize;
    if digits == 0 {
        return format!("{sign}{whole} s");
    }
    let fraction = format!("{:09}", ns % 1_000_000_000);
    format!("{sign}{whole}.{} s", &fraction[..digits])
}

fn label(
    frame: &mut Frame,
    font: Font,
    content: impl Into<String>,
    position: Point,
    size: f32,
    align: Horizontal,
    color: Color,
) {
    frame.fill_text(Text {
        content: content.into(),
        font,
        position,
        size: size.into(),
        color,
        align_x: align.into(),
        align_y: Vertical::Center,
        ..Text::default()
    });
}

#[cfg(test)]
mod tests;
