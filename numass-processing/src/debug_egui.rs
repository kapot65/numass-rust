//! Сброс [`DebugTrace`](crate::debug_trace::DebugTrace) в `egui_plot`.
//!
//! Толщина, радиус и длина штриха живут здесь: это свойства виджета, не следа.
//! Записи следа разобраны без `..`: новое поле или вариант не соберётся с фичей
//! `egui`, пока этот файл его не нарисует.

use egui::{Color32, Rgba};
use egui_plot::{HLine, Line, LineStyle, MarkerShape, PlotUi, Points, VLine};

use crate::debug_trace::{
    DebugTrace, TraceColor, TraceCurve, TraceHLine, TraceLog, TraceMarker, TraceMarkers,
    TraceStyle, TraceVLine, channel_color,
};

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
///
/// Структуры следа разобраны без `..`: новое поле или вариант не соберётся,
/// пока этот адаптер его не нарисует.
pub fn draw_egui(trace: &DebugTrace, ui: &mut PlotUi) {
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
        let mut line = Line::new(name.clone().unwrap_or_default(), points.clone());
        if let Some(color) = resolved(*color, *channel) {
            line = line.color(color);
        }
        if let Some(style) = line_style(*style) {
            line = line.style(style);
        }
        line = line.width(crate::print_mode::width(1.0));
        ui.line(line);
    }

    for line in hlines.iter().flatten() {
        let TraceHLine {
            name,
            channel,
            style,
            color,
            y,
        } = line;
        let mut hline = HLine::new(name.clone().unwrap_or_default(), *y);
        if let Some(color) = resolved(*color, *channel) {
            hline = hline.color(color);
        }
        if let Some(style) = line_style(*style) {
            hline = hline.style(style);
        }
        hline = hline.width(crate::print_mode::width(1.0));
        ui.hline(hline);
    }

    for line in vlines.iter().flatten() {
        let TraceVLine {
            name,
            channel,
            style,
            color,
            x,
        } = line;
        let mut vline = VLine::new(name.clone().unwrap_or_default(), *x);
        if let Some(color) = resolved(*color, *channel) {
            vline = vline.color(color);
        }
        if let Some(style) = line_style(*style) {
            vline = vline.style(style);
        }
        vline = vline.width(crate::print_mode::width(1.0));
        ui.vline(vline);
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
        let mut points = Points::new(name.clone().unwrap_or_default(), points.clone());
        if let Some(color) = resolved(*color, *channel) {
            points = points.color(color);
        }
        if let Some(shape) = shape {
            let (shape, radius) = marker_shape(*shape);
            points = points
                .shape(shape)
                .radius(crate::print_mode::radius(radius));
        } else {
            // egui_plot по умолчанию рисует радиусом 1.0.
            points = points.radius(crate::print_mode::radius(1.0));
        }
        if let Some(filled) = filled {
            points = points.filled(*filled);
        }
        ui.points(points);
    }

    // У графика нет консоли. Поле всё равно разобрано: смена TraceLog
    // ломает этот адаптер, а не теряется молча.
    note_logs(stdout);
}

fn note_logs(logs: &Option<Vec<TraceLog>>) {
    for log in logs.iter().flatten() {
        let TraceLog { message, timestamp } = log;
        let _ = (message.as_str(), timestamp.as_deref());
    }
}
