use iced_plot::{
    DragAction, LineStyle, MarkerStyle, PlotControls, PlotWidgetBuilder, Series,
    default_tick_producer,
};
use numass_processing::{
    debug_trace::TraceColor, histogram::PointHistogram, palette::palette, print_mode,
    viewer::ViewerState,
};

use super::{Chart, LegendLine, color};

impl LegendLine {
    pub(super) fn new(series: &Series, channel: Option<u8>) -> Self {
        Self {
            shape: series.id,
            channel,
            color: series.color,
            label: series.label.clone().expect("labeled legend series"),
            visible: true,
        }
    }
}

pub(super) fn line(
    points: Vec<[f64; 2]>,
    label: String,
    tint: TraceColor,
    style: LineStyle,
) -> Series {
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

pub(super) fn lines(x: &str, y: &str) -> PlotWidgetBuilder {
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

    fn histogram(applied: &ViewerState) -> PlotWidgetBuilder {
        let x_label = if applied.process.convert_to_kev {
            "Energy (keV)"
        } else {
            "Amplitude (ADC)"
        };
        let mut controls = PlotControls::default();
        controls.set_drag_action(DragAction::Pan, Some(iced::mouse::Button::Middle));
        lines(x_label, "Count")
            .with_controls(controls)
            .with_y_tick_formatter(|tick| format!("{:.0}", tick.value))
            .with_y_tick_producer(|min, max, height| {
                default_tick_producer(min, max, height * 0.6)
                    .into_iter()
                    .filter(|tick| (tick.value - tick.value.round()).abs() < 1e-8)
                    .collect()
            })
    }

    pub fn channels(hist: &PointHistogram, applied: &ViewerState) -> Result<Self, String> {
        Self::channel_plot(hist, applied, true)
    }

    pub fn main_channels(hist: &PointHistogram, applied: &ViewerState) -> Result<Self, String> {
        Self::channel_plot(hist, applied, false)
    }

    fn channel_plot(
        hist: &PointHistogram,
        applied: &ViewerState,
        inline_legend: bool,
    ) -> Result<Self, String> {
        if hist.x.is_empty() || hist.channels.is_empty() {
            return Err("No histogram bins to plot".into());
        }
        let mut builder = Self::histogram(applied);
        let mut legend = Vec::new();
        if !inline_legend {
            builder = builder.disable_legend();
        }
        let mut peak = 1.0_f32;
        for (&channel, counts) in &hist.channels {
            let id = usize::from(channel);
            peak = counts.iter().copied().fold(peak, f32::max);
            let series = line(
                steps(hist, counts),
                format!("ch #{}", id + 1),
                palette().channels.color(id),
                LineStyle::solid(),
            );
            if !inline_legend {
                legend.push(LegendLine::new(&series, Some(channel)));
            }
            builder = builder.add_series(series);
        }
        let mut chart = Self::build(
            builder.with_y_lim(0.0, f64::from(peak)),
            Default::default(),
            64.0,
        )?;
        chart.series_lines = legend;
        Ok(chart)
    }

    pub fn batch(applied: &ViewerState) -> Result<Self, String> {
        // iced_plot's built-in legend is an unscrollable column. Use the file
        // checkboxes as its single source of visibility for multi-file plots.
        Self::build(
            Self::histogram(applied).disable_legend(),
            Default::default(),
            64.0,
        )
    }

    pub fn add_file(
        &mut self,
        index: usize,
        path: &std::path::Path,
        hist: &PointHistogram,
        visible: bool,
    ) -> Result<(), String> {
        let counts = hist.merge_channels();
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        let label = format!("{} · {name}", index + 1);
        let series = line(
            steps(hist, &counts),
            label,
            palette().channels.color(index),
            LineStyle::solid(),
        );
        let entry = LegendLine::new(&series, None);
        self.plot.autoscale_on_updates(true);
        self.plot
            .add_series(series)
            .map_err(|e| format!("Cannot add {name}: {e:?}"))?;
        self.peak = counts.into_iter().fold(self.peak, f32::max);
        self.plot.set_y_lim(0.0, self.peak.into());
        self.batch_lines.insert(index, entry);
        self.set_visible(index, visible);
        Ok(())
    }

    pub fn remove_file(&mut self, index: usize) {
        if let Some(line) = self.batch_lines.remove(&index) {
            self.plot.autoscale_on_updates(false);
            self.plot
                .remove_series(&line.shape)
                .expect("registered batch series");
        }
    }

    pub fn set_visible(&mut self, index: usize, visible: bool) {
        if let Some(line) = self.batch_lines.get_mut(&index)
            && line.visible != visible
        {
            self.plot
                .update(iced_plot::PlotUiMessage::ToggleSeriesVisibility(line.shape));
            line.visible = visible;
            if !visible {
                self.plot.clear_hover();
                self.plot.clear_pick();
            }
        }
    }
}
