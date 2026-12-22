use chrono::{NaiveDateTime, TimeDelta};
use iced_plot::{HighlightPoint, PlotWidgetBuilder, PointId, Series, TooltipContext};
use numass_processing::{palette::palette, print_mode, viewer::ViewerState};
use numass_viewer_core::measurement;
use std::sync::Arc;

use super::{Chart, Mode, Paths, Points, color};

fn utc_label(origin: NaiveDateTime, seconds: f64) -> String {
    let Some(instant) = TimeDelta::try_seconds(seconds.trunc() as i64)
        .and_then(|whole| origin.checked_add_signed(whole))
        .and_then(|t| {
            t.checked_add_signed(TimeDelta::nanoseconds(
                (seconds.fract() * 1e9).round() as i64
            ))
        })
    else {
        return String::new();
    };
    instant.format("%F %T%.f").to_string()
}

impl Chart {
    pub fn scatter(mode: Mode, points: &Points, applied: &ViewerState) -> Result<Self, String> {
        let mut rows: Vec<_> = points
            .iter()
            .filter_map(|(path, result)| {
                let rate = measurement(result, applied).rate()?;
                (rate.is_finite() && (mode == Mode::Ppt || result.point.hv.is_finite()))
                    .then_some((path, &result.point, rate))
            })
            .collect();
        if rows.is_empty() {
            return Err("No points with a defined count rate and X coordinate".into());
        }
        let mut builder = PlotWidgetBuilder::new().with_y_label("Count rate (s⁻¹)");
        let origin = if mode == Mode::Ppt {
            rows.sort_by_key(|(_, point, _)| point.start_time);
            let start = rows[0].1.start_time;
            builder = builder
                .with_x_label("Time (UTC)")
                .with_cursor_provider(move |x, y| {
                    format!("{} UTC · {y:.5} s⁻¹", utc_label(start, x))
                })
                .with_x_tick_formatter(move |tick| utc_label(start, tick.value));
            Some(start)
        } else {
            builder = builder.with_x_label("Voltage (V)");
            None
        };
        let positions: Vec<_> = rows
            .iter()
            .map(|(_, point, rate)| {
                // Subtract before floating-point conversion, never upload epoch timestamps.
                let x = match origin {
                    Some(start) => (point.start_time - start).as_seconds_f64(),
                    None => f64::from(point.hv),
                };
                [x, *rate]
            })
            .collect();
        // Avoid iced_plot's micro-unit autoscale for a single point or a flat scan.
        let [x, y] = positions[0];
        if positions.iter().all(|p| p[0] == x) {
            builder = builder.with_x_lim(x - 1.0, x + 1.0);
        }
        if positions.iter().all(|p| p[1] == y) {
            let margin = (y * 0.05).max(0.1);
            builder = builder.with_y_lim(y - margin, y + margin);
        }
        let series = Series::circles(positions, print_mode::radius(4.0))
            .with_color(color(palette().channels.color(0)))
            .with_label(if origin.is_some() { "PPT" } else { "PPV" });
        let series_id = series.id;
        let legend = super::LegendLine::new(&series, None);
        let paths: Paths = Arc::new(
            rows.into_iter()
                .enumerate()
                .map(|(point_index, (path, _, _))| {
                    (
                        PointId {
                            series_id,
                            point_index,
                        },
                        path.clone(),
                    )
                })
                .collect(),
        );
        let mut chart = Self::build(
            builder.disable_legend().add_series(series),
            paths,
            if origin.is_some() { 190.0 } else { 72.0 },
        )?;
        chart.series_lines.push(legend);
        chart.time_origin = origin;
        chart.scatter_tooltips();
        Ok(chart)
    }

    /// Keep the camera and UTC origin; only the surviving marker indices can change.
    pub fn retain_points(&mut self, points: &Points) -> bool {
        if self.paths.values().all(|path| points.contains_key(path)) {
            return true;
        }
        let series_id = self.plot.series_ids()[0];
        let mut positions = Vec::new();
        let mut paths = std::collections::HashMap::new();
        let mut picked = None;
        for point_index in 0..self.paths.len() {
            let old = PointId {
                series_id,
                point_index,
            };
            let path = &self.paths[&old];
            if !points.contains_key(path) {
                continue;
            }
            let new = PointId {
                series_id,
                point_index: positions.len(),
            };
            positions.push(
                self.plot
                    .point_position(old)
                    .expect("registered scatter point"),
            );
            paths.insert(new, path.clone());
            if self.picked == Some(old) {
                picked = Some(new);
            }
        }
        if positions.is_empty() {
            return false;
        }
        self.plot.clear_hover();
        self.plot.clear_pick();
        self.plot.autoscale_on_updates(false);
        self.plot.set_series_positions(&series_id, &positions);
        self.paths = Arc::new(paths);
        self.scatter_tooltips();
        self.picked = picked;
        if let Some(id) = picked {
            self.plot.add_pick_point(id);
        }
        true
    }

    fn scatter_tooltips(&mut self) {
        let files = self.paths.clone();
        let origin = self.time_origin;
        let tooltip = move |ctx: TooltipContext<'_>, point: &mut HighlightPoint| {
            let path = files.get(&PointId {
                series_id: ctx.series_id,
                point_index: ctx.point_index,
            })?;
            let x = match origin {
                Some(start) => format!("{} UTC", utc_label(start, point.x)),
                None => format!("{} V", point.x),
            };
            point.resize_marker(1.5);
            Some(format!("{}\n{x} · {:.5} s⁻¹", path.display(), point.y))
        };
        self.plot
            .set_hover_highlight_provider(Arc::new(tooltip.clone()));
        self.plot
            .set_pick_highlight_provider(Arc::new(move |ctx, point| {
                point.color = color(palette().selection);
                tooltip(ctx, point)
            }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_ticks_handle_midnight_and_negative_pan() {
        let start = chrono::DateTime::from_timestamp(4_102_444_800, 0)
            .unwrap()
            .naive_utc();
        assert_eq!(utc_label(start, -0.001), "2099-12-31 23:59:59.999");
        assert_eq!(utc_label(start, 0.000001), "2100-01-01 00:00:00.000001");
    }
}
