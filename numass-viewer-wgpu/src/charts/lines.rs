use iced_plot::{LineStyle, MarkerStyle, PlotWidgetBuilder, Series, default_tick_producer};
use numass_processing::{
    debug_trace::{DebugTrace, TraceColor, TraceStyle},
    histogram::PointHistogram,
    palette::palette,
    print_mode,
    viewer::ViewerState,
};

use super::{Chart, Points, color};

fn line(points: Vec<[f64; 2]>, label: String, tint: TraceColor, style: LineStyle) -> Series {
    let series = if points.len() == 1 {
        Series::circles(points, print_mode::radius(3.0))
    } else {
        Series::line_only(points, style.with_pixel_width(print_mode::width(1.5)))
    };
    series.with_label(label).with_color(color(tint))
}

fn steps(hist: &PointHistogram, counts: &[f32]) -> Vec<[f64; 2]> {
    let half = f64::from(hist.step) / 2.0;
    let mut positions = Vec::with_capacity(2 * counts.len());
    for (&center, &count) in hist.x.iter().zip(counts) {
        let (x, y) = (f64::from(center), f64::from(count));
        positions.extend([[x - half, y], [x + half, y]]);
    }
    positions
}

fn lines(x: &str, y: &str) -> PlotWidgetBuilder {
    PlotWidgetBuilder::new()
        .with_x_label(x)
        .with_y_label(y)
        .with_hover_highlight_provider(|ctx, point| {
            point.marker_style = Some(MarkerStyle::circle(print_mode::radius(3.0)));
            PlotWidgetBuilder::default_hover_highlight_provider(ctx, point)
        })
}

impl Chart {
    /// Stage 0: pass the full signal to iced_plot without downsampling.
    #[cfg(test)]
    pub fn stress(samples: usize) -> Result<Self, String> {
        if samples < 2 {
            return Err("A stress line needs at least two samples".into());
        }
        let mut points = Vec::new();
        points
            .try_reserve_exact(samples)
            .map_err(|err| err.to_string())?;
        for i in 0..samples {
            let x = i as f64;
            let phase = x * std::f64::consts::TAU / samples as f64;
            points.push([x, (phase * 7.0).sin() + 0.12 * (x * 0.01).sin()]);
        }
        let signal = line(
            points,
            format!("{samples} samples"),
            palette().channels.color(0),
            LineStyle::solid(),
        );
        Self::build(
            lines("Sample", "Amplitude").add_series(signal),
            Default::default(),
            72.0,
        )
    }

    /// Raw waveform smoke view: draw curves only, without event overlays or logs.
    pub fn curves(trace: DebugTrace) -> Result<Self, String> {
        let mut builder = lines("Time (ns)", "Amplitude (ADC)");
        let mut curves = trace
            .curves
            .into_iter()
            .flatten()
            .filter(|c| !c.points.is_empty())
            .peekable();
        if curves.peek().is_none() {
            return Err("No trace curves to plot".into());
        }
        for (index, curve) in curves.enumerate() {
            let id = curve.channel.map(usize::from).unwrap_or(index);
            let label = curve
                .name
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| format!("ch #{}", id + 1));
            let tint = curve.color.unwrap_or_else(|| palette().channels.color(id));
            let style = match curve.style.unwrap_or(TraceStyle::Solid) {
                TraceStyle::Solid => LineStyle::solid(),
                TraceStyle::Dashed => LineStyle::dashed(6.0),
                TraceStyle::Dotted => LineStyle::dotted(4.0),
            };
            builder = builder.add_series(line(curve.points, label, tint, style));
        }
        Self::build(builder, Default::default(), 72.0)
    }

    pub(super) fn histogram(points: &Points, applied: &ViewerState) -> Result<Self, String> {
        let x_label = if applied.process.convert_to_kev {
            "Energy (keV)"
        } else {
            "Amplitude (ADC)"
        };
        let mut builder = lines(x_label, "Count")
            .with_y_tick_formatter(|tick| format!("{:.0}", tick.value))
            .with_y_tick_producer(|min, max, height| {
                default_tick_producer(min, max, height * 0.6)
                    .into_iter()
                    .filter(|tick| (tick.value - tick.value.round()).abs() < 1e-8)
                    .collect()
            });
        let mut peak = 0.0_f32;
        let mut any = false;
        for (index, (path, result)) in points.iter().enumerate() {
            let hist = &result.histogram;
            if hist.x.is_empty() {
                continue;
            }
            let mut add = |label: String, tint: usize, counts: &[f32]| {
                any = true;
                peak = counts.iter().copied().fold(peak, f32::max);
                line(
                    steps(hist, counts),
                    label,
                    palette().channels.color(tint),
                    LineStyle::solid(),
                )
            };
            if points.len() == 1 {
                for (&channel, counts) in &hist.channels {
                    let id = usize::from(channel);
                    builder = builder.add_series(add(format!("ch #{}", id + 1), id, counts));
                }
            } else {
                let name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy();
                let label = format!("{} · {name}", index + 1);
                builder = builder.add_series(add(label, index, &hist.merge_channels()));
            }
        }
        if !any {
            return Err("No histogram bins to plot".into());
        }
        Self::build(
            builder.with_y_lim(0.0, f64::from(peak.max(1.0))),
            Default::default(),
            64.0,
        )
    }
}
