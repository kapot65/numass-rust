//! Сброс [`DebugTrace`](crate::debug_trace::DebugTrace) в `plotly::Plot`.
//!
//! Горизонталь и вертикаль — кривые из двух точек на краях уже записанной
//! геометрии, не `Shape`: у следа нет viewport, а shape без `x0..x1` не
//! протянется. Сообщения stdout в график не попадают.
//!
//! Записи следа разобраны без `..`: новое поле или вариант не соберётся с фичей
//! `plotly`, пока этот файл его не нарисует.

use plotly::{
    Plot, Scatter,
    common::{DashType, Line, Marker, MarkerSymbol, Mode},
};

use crate::debug_trace::{
    DebugTrace, TraceColor, TraceCurve, TraceHLine, TraceLog, TraceMarker, TraceMarkers,
    TraceStyle, TraceVLine, resolve_color,
};

/// Линейный RGB следа в sRGB-строку plotly. Та же гамма, что у `Color32`,
/// чтобы канал совпал с egui (там v = 0.5, не старые 0.66).
fn color_str(color: TraceColor) -> String {
    let [r, g, b] = [gamma_u8(color.r), gamma_u8(color.g), gamma_u8(color.b)];
    format!("rgb({r}, {g}, {b})")
}

fn gamma_u8(l: f32) -> u8 {
    if l <= 0.0 {
        0
    } else if l <= 0.0031308 {
        (3294.6 * l + 0.5) as u8
    } else if l <= 1.0 {
        (269.025 * l.powf(1.0 / 2.4) - 14.025 + 0.5) as u8
    } else {
        255
    }
}

fn resolved(color: Option<TraceColor>, channel: Option<u8>) -> Option<String> {
    resolve_color(color, channel, None, crate::palette::palette()).map(color_str)
}

fn dash(style: Option<TraceStyle>) -> Option<DashType> {
    match style {
        Some(TraceStyle::Dashed) => Some(DashType::Dash),
        Some(TraceStyle::Dotted) => Some(DashType::Dot),
        Some(TraceStyle::Solid) | None => None,
    }
}

fn marker_symbol(shape: TraceMarker, filled: Option<bool>) -> (MarkerSymbol, usize) {
    let open = filled == Some(false);
    match shape {
        TraceMarker::Diamond => (
            if open {
                MarkerSymbol::DiamondOpen
            } else {
                MarkerSymbol::Diamond
            },
            10,
        ),
        TraceMarker::Circle => (
            if open {
                MarkerSymbol::CircleOpen
            } else {
                MarkerSymbol::Circle
            },
            10,
        ),
        TraceMarker::Square => (
            if open {
                MarkerSymbol::SquareOpen
            } else {
                MarkerSymbol::Square
            },
            6,
        ),
    }
}

fn line_of(style: Option<TraceStyle>, color: Option<String>) -> Line {
    let mut line = Line::new();
    if let Some(dash) = dash(style) {
        line = line.dash(dash);
    }
    if let Some(color) = color {
        line = line.color(color);
    }
    line
}

/// Добавляет геометрию следа в уже созданный `Plot`.
///
/// Структуры следа разобраны без `..`: новое поле или вариант не соберётся,
/// пока этот адаптер его не нарисует. stdout в график не идёт, но его поля
/// разобраны по типам.
pub fn draw_plotly(trace: &DebugTrace, plot: &mut Plot) {
    let DebugTrace {
        curves,
        hlines,
        vlines,
        markers,
        stdout,
    } = trace;

    for curve in curves.iter().flatten() {
        let TraceCurve {
            name,
            channel,
            style,
            color,
            points,
        } = curve;
        let (xs, ys) = split(points);
        let scatter = Scatter::new(xs, ys)
            .mode(Mode::Lines)
            .line(line_of(*style, resolved(*color, *channel)));
        named(plot, name.as_deref(), scatter);
    }

    let (x_min, x_max, y_min, y_max) = bounds(trace);
    for line in hlines.iter().flatten() {
        let TraceHLine {
            name,
            style,
            y,
            color,
            channel,
            color_role,
        } = line;
        let color =
            resolve_color(*color, *channel, *color_role, crate::palette::palette()).map(color_str);
        let scatter = Scatter::new(vec![x_min, x_max], vec![*y, *y])
            .mode(Mode::Lines)
            .line(line_of(*style, color));
        named(plot, name.as_deref(), scatter);
    }
    for line in vlines.iter().flatten() {
        let TraceVLine {
            name,
            channel,
            style,
            color,
            x,
        } = line;
        let scatter = Scatter::new(vec![*x, *x], vec![y_min, y_max])
            .mode(Mode::Lines)
            .line(line_of(*style, resolved(*color, *channel)));
        named(plot, name.as_deref(), scatter);
    }

    for group in markers.iter().flatten() {
        let TraceMarkers {
            name,
            channel,
            shape,
            filled,
            color,
            points,
        } = group;
        let (xs, ys) = split(points);
        let color = resolved(*color, *channel);
        let mut marker = Marker::new();
        if let Some(shape) = shape {
            let (symbol, size) = marker_symbol(*shape, *filled);
            marker = marker.symbol(symbol).size(size);
        }
        if let Some(color) = color {
            marker = marker.color(color);
        }
        let scatter = Scatter::new(xs, ys).mode(Mode::Markers).marker(marker);
        named(plot, name.as_deref(), scatter);
    }

    note_logs(stdout);
}

fn note_logs(logs: &Option<Vec<TraceLog>>) {
    for log in logs.iter().flatten() {
        let TraceLog { message, timestamp } = log;
        let _ = (message.as_str(), timestamp.as_deref());
    }
}

fn named(plot: &mut Plot, name: Option<&str>, mut scatter: Box<Scatter<f64, f64>>) {
    if let Some(name) = name {
        scatter = scatter.name(name);
    }
    plot.add_trace(scatter);
}

fn split(points: &[[f64; 2]]) -> (Vec<f64>, Vec<f64>) {
    (
        points.iter().map(|point| point[0]).collect(),
        points.iter().map(|point| point[1]).collect(),
    )
}

/// Края уже записанных точек. Бесконечную прямую без viewport не нарисовать.
fn bounds(trace: &DebugTrace) -> (f64, f64, f64, f64) {
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    for curve in trace.curves.iter().flatten() {
        for point in &curve.points {
            xs.push(point[0]);
            ys.push(point[1]);
        }
    }
    for markers in trace.markers.iter().flatten() {
        for point in &markers.points {
            xs.push(point[0]);
            ys.push(point[1]);
        }
    }
    for line in trace.hlines.iter().flatten() {
        ys.push(line.y);
    }
    for line in trace.vlines.iter().flatten() {
        xs.push(line.x);
    }
    let span = |values: &[f64]| {
        let (min, max) = values
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), value| {
                (lo.min(*value), hi.max(*value))
            });
        if min.is_finite() && max > min {
            (min, max)
        } else if min.is_finite() {
            (min - 1.0, min + 1.0)
        } else {
            (0.0, 1.0)
        }
    };
    let (x_min, x_max) = span(&xs);
    let (y_min, y_max) = span(&ys);
    (x_min, x_max, y_min, y_max)
}

#[cfg(test)]
mod tests {
    use super::draw_plotly;
    use crate::debug_trace::{DebugTrace, TraceCurve, TraceHLine, TraceStyle};

    #[test]
    fn curve_and_trigger_become_named_traces() {
        let mut trace = DebugTrace::default();
        trace.curve(
            TraceCurve::new(vec![[0.0, 1.0], [8.0, 2.0]])
                .named("pre ch #1")
                .style(TraceStyle::Dashed),
        );
        trace.hline(TraceHLine::trigger(10.0));
        trace.hline(TraceHLine::new(11.0).named("TRIGGER"));

        let mut plot = plotly::Plot::new();
        draw_plotly(&trace, &mut plot);

        let json = plot.to_json();
        assert!(json.contains("pre ch #1"), "{json}");
        assert!(json.contains("TRIGGER"), "{json}");
        assert!(json.contains("dash"), "{json}");
        let plot: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            plot["data"][1]["line"]["color"],
            super::color_str(crate::palette::palette().trigger)
        );
        assert!(plot["data"][2]["line"].get("color").is_none());
    }
}
