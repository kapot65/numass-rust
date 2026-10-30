//! Сброс [`DebugTrace`](crate::debug_trace::DebugTrace) в `egui_plot`.
//!
//! Толщина, радиус и длина штриха живут здесь: это свойства виджета, не следа.

use egui::{Color32, Rgba};
use egui_plot::{HLine, Line, LineStyle, MarkerShape, PlotUi, Points, VLine};

use crate::debug_trace::{DebugTrace, TraceColor, TraceMarker, TraceStyle, channel_color};

/// Линейный RGB следа в sRGB байты, тем же путём, что `Color32::from(Rgba)`.
fn color32(color: TraceColor) -> Color32 {
    Color32::from(Rgba::from_rgb(color.r, color.g, color.b))
}

fn resolved(color: Option<TraceColor>, channel: Option<u8>) -> Option<Color32> {
    color
        .or_else(|| channel.map(|channel| channel_color(channel as usize)))
        .map(color32)
}

fn line_style(style: Option<TraceStyle>) -> Option<LineStyle> {
    match style {
        Some(TraceStyle::Dashed) => Some(LineStyle::Dashed { length: 10.0 }),
        Some(TraceStyle::Dotted) => Some(LineStyle::dotted_loose()),
        Some(TraceStyle::Solid) | None => None,
    }
}

fn marker_shape(shape: TraceMarker) -> (MarkerShape, f32) {
    match shape {
        TraceMarker::Diamond => (MarkerShape::Diamond, 10.0),
        TraceMarker::Circle => (MarkerShape::Circle, 10.0),
        TraceMarker::Square => (MarkerShape::Square, 6.0),
    }
}

/// Рисует записанный след. Пустой след не трогает виджет.
pub fn draw_egui(trace: &DebugTrace, ui: &mut PlotUi) {
    for curve in trace.curves.iter().flatten() {
        let mut line = Line::new(curve.name.clone().unwrap_or_default(), curve.points.clone());
        if let Some(color) = resolved(curve.color, curve.channel) {
            line = line.color(color);
        }
        if let Some(style) = line_style(curve.style) {
            line = line.style(style);
        }
        ui.line(line);
    }

    for line in trace.hlines.iter().flatten() {
        let mut hline = HLine::new(line.name.clone().unwrap_or_default(), line.y);
        if let Some(color) = resolved(line.color, line.channel) {
            hline = hline.color(color);
        }
        if let Some(style) = line_style(line.style) {
            hline = hline.style(style);
        }
        ui.hline(hline);
    }

    for line in trace.vlines.iter().flatten() {
        let mut vline = VLine::new(line.name.clone().unwrap_or_default(), line.x);
        if let Some(color) = resolved(line.color, line.channel) {
            vline = vline.color(color);
        }
        if let Some(style) = line_style(line.style) {
            vline = vline.style(style);
        }
        ui.vline(vline);
    }

    for markers in trace.markers.iter().flatten() {
        let mut points = Points::new(
            markers.name.clone().unwrap_or_default(),
            markers.points.clone(),
        );
        if let Some(color) = resolved(markers.color, markers.channel) {
            points = points.color(color);
        }
        if let Some(shape) = markers.shape {
            let (shape, radius) = marker_shape(shape);
            points = points.shape(shape).radius(radius);
        }
        if let Some(filled) = markers.filled {
            points = points.filled(filled);
        }
        ui.points(points);
    }
}
