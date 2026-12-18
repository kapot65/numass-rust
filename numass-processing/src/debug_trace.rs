//! Отладочный след кадра: геометрия в координатах данных и сообщения stdout.
//!
//! Алгоритм пишет сюда и не знает, чем след рисуют. Адаптеры egui и plotly
//! читают ту же структуру; Python передаёт пустой словарь и получает его
//! обратно заполненным. Пустой [`DebugTrace`] сериализуется в `{}`.

use serde::{Deserialize, Serialize};

use crate::types::{FrameEvent, NumassEvent, bin_time, nanosecond, nanoseconds};

/// Цвет в линейном RGB, каждая компонента в `0..=1`.
///
/// Не sRGB и не `Color32`: перевод в байты и в строку plotly делает адаптер.
/// Генеративные цвета каналов задаёт палитра режима ([`crate::palette`]): там
/// же hue `idx * φ` и параметры HSV, общие для egui и plotly, так что канал
/// получает один цвет во всех бэкендах и обоих режимах печати.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TraceColor {
    pub r: f32,
    pub g: f32,
    pub b: f32,
}

impl TraceColor {
    pub const WHITE: Self = Self {
        r: 1.0,
        g: 1.0,
        b: 1.0,
    };

    pub const BLACK: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
    };

    pub const fn new(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b }
    }

    /// Линейный RGB в `Color32` тем же путём, что `Color32::from(Hsva)`.
    #[cfg(feature = "egui")]
    pub fn to_color32(self) -> egui::Color32 {
        egui::Color32::from(egui::Rgba::from_rgb(self.r, self.g, self.b))
    }
}

/// Цвет канала. `idx` — номер канала, не порядковый номер кривой.
pub fn channel_color(idx: usize) -> TraceColor {
    crate::palette::palette().channels.color(idx)
}

/// Стиль линии. Длина штриха — свойство виджета, в след не пишется.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceStyle {
    Solid,
    Dashed,
    Dotted,
}

/// Форма маркера. Радиус и толщина обводки остаются у виджета.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceMarker {
    Diamond,
    Circle,
    Square,
}

/// Кривая: осциллограмма, диапазон long-diff, связка слияния.
///
/// Обязательны только точки. Имя, канал, стиль и цвет пустые, если алгоритм
/// их не задал; адаптер может взять цвет из канала.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TraceCurve {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<TraceStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<TraceColor>,
    pub points: Vec<[f64; 2]>,
}

impl TraceCurve {
    pub fn new(points: Vec<[f64; 2]>) -> Self {
        Self {
            name: None,
            channel: None,
            style: None,
            color: None,
            points,
        }
    }

    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn channel(mut self, channel: u8) -> Self {
        self.channel = Some(channel);
        self
    }

    pub fn style(mut self, style: TraceStyle) -> Self {
        self.style = Some(style);
        self
    }

    pub fn color(mut self, color: TraceColor) -> Self {
        self.color = Some(color);
        self
    }
}

/// Built-in accents are independent of user-supplied legend names and RGB.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceColorRole {
    Trigger,
}

pub fn resolve_color(
    color: Option<TraceColor>,
    channel: Option<u8>,
    role: Option<TraceColorRole>,
    palette: &crate::palette::Palette,
) -> Option<TraceColor> {
    color.or_else(|| match role {
        Some(TraceColorRole::Trigger) => Some(palette.trigger),
        None => channel.map(|id| palette.channels.color(id as usize)),
    })
}

/// Горизонталь: порог, уровень базы.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TraceHLine {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<TraceStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<TraceColor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_role: Option<TraceColorRole>,
    pub y: f64,
}

impl TraceHLine {
    pub fn new(y: f64) -> Self {
        Self {
            name: None,
            channel: None,
            style: None,
            color: None,
            color_role: None,
            y,
        }
    }

    pub(crate) fn trigger(y: f64) -> Self {
        Self {
            color_role: Some(TraceColorRole::Trigger),
            ..Self::new(y).named("TRIGGER")
        }
    }

    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn channel(mut self, channel: u8) -> Self {
        self.channel = Some(channel);
        self
    }

    pub fn style(mut self, style: TraceStyle) -> Self {
        self.style = Some(style);
        self
    }

    pub fn color(mut self, color: TraceColor) -> Self {
        self.color = Some(color);
        self
    }
}

/// Вертикаль: границы события, reset, overflow.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TraceVLine {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<TraceStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<TraceColor>,
    pub x: f64,
}

impl TraceVLine {
    pub fn new(x: f64) -> Self {
        Self {
            name: None,
            channel: None,
            style: None,
            color: None,
            x,
        }
    }

    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn channel(mut self, channel: u8) -> Self {
        self.channel = Some(channel);
        self
    }

    pub fn style(mut self, style: TraceStyle) -> Self {
        self.style = Some(style);
        self
    }

    pub fn color(mut self, color: TraceColor) -> Self {
        self.color = Some(color);
        self
    }
}

/// Набор маркеров одной формы. `filled` отличает залитый квадрат постпроцесса
/// от контурного круга слияния; радиус задаёт адаптер.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TraceMarkers {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<TraceMarker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<TraceColor>,
    pub points: Vec<[f64; 2]>,
}

impl TraceMarkers {
    pub fn new(points: Vec<[f64; 2]>) -> Self {
        Self {
            name: None,
            channel: None,
            shape: None,
            filled: None,
            color: None,
            points,
        }
    }

    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn channel(mut self, channel: u8) -> Self {
        self.channel = Some(channel);
        self
    }

    pub fn shape(mut self, shape: TraceMarker) -> Self {
        self.shape = Some(shape);
        self
    }

    pub fn filled(mut self, filled: bool) -> Self {
        self.filled = Some(filled);
        self
    }

    pub fn color(mut self, color: TraceColor) -> Self {
        self.color = Some(color);
        self
    }
}

/// Строка stdout. Из скрипта `message` может прийти значением любого типа —
/// писатель следа (`script/trace.rs`) рендерит его в читаемую строку.
/// `timestamp` — произвольная строка (нс кадра, ISO-время);
/// числового типа нет, чтобы пустой словарь Python не упирался в uom.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceLog {
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
}

impl TraceLog {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            timestamp: None,
        }
    }

    pub fn at(mut self, timestamp: impl Into<String>) -> Self {
        self.timestamp = Some(timestamp.into());
        self
    }
}

/// След одного прогона. Каждое поле отсутствует, пока в него ничего не писали:
/// `DebugTrace::default()` и `{}` из Python — одно и то же.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DebugTrace {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curves: Option<Vec<TraceCurve>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hlines: Option<Vec<TraceHLine>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vlines: Option<Vec<TraceVLine>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markers: Option<Vec<TraceMarkers>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout: Option<Vec<TraceLog>>,
}

impl DebugTrace {
    pub fn is_empty(&self) -> bool {
        self.curves.as_ref().is_none_or(Vec::is_empty)
            && self.hlines.as_ref().is_none_or(Vec::is_empty)
            && self.vlines.as_ref().is_none_or(Vec::is_empty)
            && self.markers.as_ref().is_none_or(Vec::is_empty)
            && self.stdout.as_ref().is_none_or(Vec::is_empty)
    }

    pub fn curve(&mut self, curve: TraceCurve) {
        self.curves.get_or_insert_with(Vec::new).push(curve);
    }

    pub fn hline(&mut self, line: TraceHLine) {
        self.hlines.get_or_insert_with(Vec::new).push(line);
    }

    pub fn vline(&mut self, line: TraceVLine) {
        self.vlines.get_or_insert_with(Vec::new).push(line);
    }

    pub fn markers(&mut self, markers: TraceMarkers) {
        self.markers.get_or_insert_with(Vec::new).push(markers);
    }

    /// Сообщение в stdout следа. `timestamp` пустой, если строке не с чем
    /// связаться (нет кадра, нет времени).
    pub fn log(&mut self, message: impl Into<String>, timestamp: Option<String>) {
        let mut entry = TraceLog::new(message);
        entry.timestamp = timestamp;
        self.stdout.get_or_insert_with(Vec::new).push(entry);
    }

    /// Имена записей легенды: `egui_plot` группирует записи по имени и строит
    /// id элемента как `Id::new(имя)`. Пустые имена в легенду не попадают.
    pub fn legend_names(&self) -> Vec<&str> {
        self.curves
            .iter()
            .flatten()
            .filter_map(|item| item.name.as_deref())
            .chain(
                self.hlines
                    .iter()
                    .flatten()
                    .filter_map(|item| item.name.as_deref()),
            )
            .chain(
                self.vlines
                    .iter()
                    .flatten()
                    .filter_map(|item| item.name.as_deref()),
            )
            .chain(
                self.markers
                    .iter()
                    .flatten()
                    .filter_map(|item| item.name.as_deref()),
            )
            .filter(|name| !name.is_empty())
            .collect()
    }
}

/// Общие маркеры событий кадра. Не зависит от алгоритма: вызывающий пишет
/// их после сортировки, адаптер только рисует.
pub fn trace_process_events(events: &[NumassEvent], trace: &mut DebugTrace) {
    for (pos, event) in events {
        match event {
            FrameEvent::Event {
                channel,
                amplitude,
                size,
            } => {
                // Имя по каналу: записи легенды одного канала сливаются в один
                // переключатель.
                let name = format!("ev ch #{}", channel + 1);
                trace.vline(
                    TraceVLine::new(*pos as f64)
                        .named(name.clone())
                        .channel(*channel),
                );
                trace.vline(
                    TraceVLine::new(event_end(*pos, *size))
                        .named(name.clone())
                        .channel(*channel),
                );
                trace.markers(
                    TraceMarkers::new(vec![[*pos as f64, *amplitude as f64]])
                        .named(name)
                        .channel(*channel)
                        .shape(TraceMarker::Diamond)
                        .filled(false),
                );
            }
            FrameEvent::Reset { size } => {
                trace.vline(
                    TraceVLine::new(*pos as f64)
                        .named("RESET")
                        .color(crate::palette::palette().reset),
                );
                trace.vline(
                    TraceVLine::new(event_end(*pos, *size))
                        .named("RESET")
                        .color(crate::palette::palette().reset),
                );
            }
            FrameEvent::Overflow { channel, size } => {
                let name = format!("overflow ch #{}", channel + 1);
                trace.vline(
                    TraceVLine::new(*pos as f64)
                        .named(name.clone())
                        .channel(*channel)
                        .style(TraceStyle::Dashed),
                );
                trace.vline(
                    TraceVLine::new(event_end(*pos, *size))
                        .named(name)
                        .channel(*channel)
                        .style(TraceStyle::Dashed),
                );
            }
            FrameEvent::Frame { .. } => {}
        }
    }
}

/// Сырой кадр: пунктир, имя `ch #N`. Общая геометрия, не шаг алгоритма.
pub fn trace_raw_frame(frame: &crate::types::NumassFrameFast<'_>, trace: &mut DebugTrace) {
    for (channel, waveform) in frame {
        let points: Vec<[f64; 2]> = crate::types::ProcessedWaveform::from(*waveform).into();
        trace.curve(
            TraceCurve::new(points)
                .named(format!("ch #{}", channel + 1))
                .channel(*channel)
                .style(TraceStyle::Dashed),
        );
    }
}

/// Обработанный кадр: сплошная линия `pre ch #N`, x сдвинут на delay канала.
pub fn trace_processed_frame(frame: &crate::preprocess::ProcessedFrame, trace: &mut DebugTrace) {
    for (channel, samples) in frame.iter() {
        let points = (0..samples.samples.len())
            .map(|idx| {
                [
                    bin_time(idx + samples.delay).get::<nanosecond>(),
                    samples.samples.read(idx) as f64,
                ]
            })
            .collect::<Vec<_>>();
        trace.curve(
            TraceCurve::new(points)
                .named(format!("pre ch #{}", channel + 1))
                .channel(*channel),
        );
    }
}

/// Connect the survivor's sum to the absorbed event in the latter's color.
pub(crate) fn trace_merge(
    trace: &mut DebugTrace,
    survivor: [f64; 2],
    absorbed: [f64; 2],
    channel: u8,
) {
    trace.curve(
        TraceCurve::new(vec![survivor, absorbed])
            .channel(channel)
            .style(TraceStyle::Dotted)
            .color(channel_color(channel as usize)),
    );
}

/// Маркеры событий после постпроцесса. Квадрат, залитый — в отличие от ромба
/// извлечения. Имя включает индекс: после слияния порядок в кадре меняется.
pub fn trace_postprocess_events(events: &[NumassEvent], trace: &mut DebugTrace) {
    for (idx, (pos, event)) in events.iter().enumerate() {
        if let FrameEvent::Event {
            channel, amplitude, ..
        } = event
        {
            trace.markers(
                TraceMarkers::new(vec![[*pos as f64, *amplitude as f64]])
                    .named(format!("post #{idx} ch #{}", channel + 1))
                    .channel(*channel)
                    .shape(TraceMarker::Square)
                    .filled(true),
            );
        }
    }
}

/// Конец события: позиция (нс) плюс длина в отсчётах АЦП.
fn event_end(pos: u64, size: u16) -> f64 {
    (nanoseconds(pos as f64) + bin_time(size as usize)).get::<nanosecond>()
}

#[cfg(test)]
mod tests {
    use super::{
        DebugTrace, TraceColor, TraceCurve, TraceHLine, TraceMarker, TraceMarkers, TraceStyle,
        TraceVLine, channel_color,
    };

    #[test]
    fn empty_trace_is_empty_object() {
        let trace = DebugTrace::default();
        assert!(trace.is_empty());
        assert_eq!(serde_json::to_value(&trace).unwrap(), serde_json::json!({}));
        assert_eq!(
            serde_json::from_str::<DebugTrace>("{}").unwrap(),
            DebugTrace::default()
        );
    }

    #[test]
    fn trigger_uses_render_palette_without_reinterpreting_user_lines() {
        use crate::palette::{DARK, PRINT};
        let resolve = |line: &TraceHLine, palette| {
            super::resolve_color(line.color, line.channel, line.color_role, palette)
        };

        let json = serde_json::to_value(TraceHLine::trigger(10.0)).unwrap();
        let trigger: TraceHLine = serde_json::from_value(json).unwrap();
        assert_eq!(resolve(&trigger, &DARK), Some(TraceColor::WHITE));
        assert_eq!(resolve(&trigger, &PRINT), Some(TraceColor::BLACK));

        let user = TraceHLine::new(10.0).named("TRIGGER");
        assert_eq!(resolve(&user, &PRINT), None);
        let user = user.channel(2);
        assert_eq!(resolve(&user, &DARK), Some(DARK.channels.color(2)));
        assert_eq!(resolve(&user, &PRINT), Some(PRINT.channels.color(2)));
        let red = TraceColor::new(1.0, 0.0, 0.0);
        assert_eq!(resolve(&user.color(red), &PRINT), Some(red));
        assert_eq!(resolve(&trigger.color(red), &DARK), Some(red));
    }

    #[test]
    fn native_channel_traces_leave_rgb_to_the_renderer() {
        use crate::types::FrameEvent;
        use std::collections::BTreeMap;

        let waveform = [0i16, 1];
        let frame = BTreeMap::from([(3u8, waveform.as_slice())]);
        let processed = crate::preprocess::apply_frame(&frame, &[], None).unwrap();
        let events = [
            (
                0,
                FrameEvent::Event {
                    channel: 3,
                    amplitude: 1.0,
                    size: 1,
                },
            ),
            (
                1,
                FrameEvent::Overflow {
                    channel: 3,
                    size: 1,
                },
            ),
        ];
        let mut trace = DebugTrace::default();
        super::trace_raw_frame(&frame, &mut trace);
        super::trace_processed_frame(&processed, &mut trace);
        super::trace_process_events(&events, &mut trace);
        super::trace_postprocess_events(&events, &mut trace);
        let json = serde_json::to_value(trace).unwrap();
        for key in ["curves", "vlines", "markers"] {
            for item in json[key].as_array().unwrap() {
                assert_eq!(item["channel"], 3);
                assert!(item.get("color").is_none(), "{item}");
            }
        }
    }

    #[test]
    fn omitted_fields_stay_absent() {
        let trace: DebugTrace = serde_json::from_str(r#"{"curves":[]}"#).unwrap();
        assert_eq!(trace.curves, Some(vec![]));
        assert!(trace.hlines.is_none());
        assert!(trace.stdout.is_none());
    }

    #[test]
    fn roundtrip_keeps_geometry_and_drops_unset_fields() {
        let mut trace = DebugTrace::default();
        trace.curve(
            TraceCurve::new(vec![[0.0, 1.0], [8.0, 2.0]])
                .named("pre ch #1")
                .channel(0)
                .style(TraceStyle::Dashed)
                .color(channel_color(0)),
        );
        trace.hline(
            TraceHLine::new(12.0)
                .named("TRIGGER")
                .color(TraceColor::WHITE),
        );
        trace.vline(TraceVLine::new(40.0).named("RESET"));
        trace.markers(
            TraceMarkers::new(vec![[40.0, 3.5]])
                .named("ev ch #1")
                .channel(0)
                .shape(TraceMarker::Diamond)
                .filled(false),
        );
        trace.log("overflow ch 2", Some("120".to_owned()));

        let json = serde_json::to_value(&trace).unwrap();
        assert!(json.get("curves").unwrap()[0].get("points").is_some());
        assert!(json.get("hlines").unwrap()[0].get("channel").is_none());
        assert_eq!(json["stdout"][0]["message"], "overflow ch 2");
        assert_eq!(json["stdout"][0]["timestamp"], "120");
        assert_eq!(serde_json::from_value::<DebugTrace>(json).unwrap(), trace);
    }

    #[test]
    fn legend_names_skip_missing_and_empty() {
        let mut trace = DebugTrace::default();
        trace.curve(TraceCurve::new(vec![[0.0, 1.0]]).named("pre ch #1"));
        trace.curve(TraceCurve::new(vec![[0.0, 1.0]]));
        trace.vline(TraceVLine::new(1.0).named("RESET"));
        trace.hline(TraceHLine::new(2.0).named(""));

        assert_eq!(trace.legend_names(), ["pre ch #1", "RESET"]);
    }

    #[test]
    fn channel_color_is_stable_and_not_egui() {
        let first = channel_color(0);
        let second = channel_color(1);
        assert_eq!(first, channel_color(0));
        assert_ne!(first, second);
        assert!((0.0..=1.0).contains(&first.r));
        assert!((0.0..=1.0).contains(&first.g));
        assert!((0.0..=1.0).contains(&first.b));
    }
}
