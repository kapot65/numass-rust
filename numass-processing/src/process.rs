//! # Processing
//! This module contains a bunch of built-in processing algorithms
//! (extraction events from waveforms)
//! see [params](crate::process::ProcessParams) for details.
//!

use numass::{NumassMeta, protos::rsb_event};
use serde::{Deserialize, Serialize};
use std::{cmp::Ordering, collections::BTreeMap};

use crate::{
    constants::{
        KEV_COEFF_AVERAGE, KEV_COEFF_FIRST_PEAK, KEV_COEFF_LIKHOVID, KEV_COEFF_LONGDIFF,
        KEV_COEFF_MAX, KEV_COEFF_TRAPEZIOD,
    },
    debug_trace::{
        DebugTrace, TraceColor, TraceCurve, TraceHLine, TraceStyle, channel_color,
        trace_process_events,
    },
    error::NumassError,
    postprocess::PostProcessParams,
    preprocess::{
        PreprocessParams, ProcessedFrame, ProcessedPoint, StaticPointParams, apply_waveforms_owned,
    },
    types::{
        FrameEvent, NumassEvent, NumassEvents, NumassFrameFast, TICK_NS, bin_time, nanosecond,
    },
};

#[repr(C)]
#[cfg_attr(feature = "stubgen", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[cfg_attr(
    feature = "python",
    pyo3::pyclass(eq, module = "numass_processing", get_all, set_all, from_py_object)
)]
#[derive(PartialEq, Eq, Clone, Copy, Debug, Serialize, Deserialize, Hash)]
#[cfg_attr(feature = "clap", derive(clap::Args))]
pub struct HWResetParams {
    #[cfg_attr(feature = "clap", arg(id = "reset-window", long = "reset-window", default_value_t = HW_RESET_WINDOW))]
    pub window: u16,
    #[cfg_attr(feature = "clap", arg(id = "reset-treshold", long = "reset-treshold", default_value_t = HW_RESET_TRESHOLD))]
    pub treshold: i16,
    #[cfg_attr(feature = "clap", arg(id = "reset-size", long = "reset-size", default_value_t = HW_RESET_SIZE))]
    pub size: u16,
}

/// Какие кадры пропускает [`Algorithm::Trapezoid`], когда фильтр включён.
#[repr(C)]
#[cfg_attr(feature = "stubgen", pyo3_stub_gen::derive::gen_stub_pyclass_enum)]
#[cfg_attr(
    feature = "python",
    pyo3::pyclass(eq, module = "numass_processing", from_py_object)
)]
#[derive(PartialEq, Eq, Clone, Copy, Debug, Serialize, Deserialize, Hash)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
pub enum SkipOption {
    Bad,
    Good,
}

#[repr(C)]
/// Built-in algorithms params for processing the data.
///
/// `Max` and `Average` are empty struct variants: PyO3 rejects a unit variant
/// inside a complex enum, and clap rejects an empty tuple. JSON is
/// `{"Max":{}}` and `{"Average":{}}`.
#[cfg_attr(
    feature = "stubgen",
    pyo3_stub_gen::derive::gen_stub_pyclass_complex_enum
)]
#[cfg_attr(
    feature = "python",
    pyo3::pyclass(eq, module = "numass_processing", from_py_object)
)]
#[derive(PartialEq, Eq, Clone, Debug, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "clap", derive(clap::Subcommand))]
pub enum Algorithm {
    /// Максимум кадра.
    Max {},
    /// Интегрирование в окне `[left, right]` от первого пика.
    Likhovid {
        #[cfg_attr(feature = "clap", arg(long, default_value_t = LIKHOVID_LEFT))]
        left: u16,
        #[cfg_attr(feature = "clap", arg(long, default_value_t = LIKHOVID_RIGHT))]
        right: u16,
    },
    /// Амплитуда первого пика выше `threshold`, поиск от `left`-го отсчёта.
    FirstPeak {
        #[cfg_attr(feature = "clap", arg(long, default_value_t = FIRSTPEAK_THRESHOLD))]
        threshold: i16,
        #[cfg_attr(feature = "clap", arg(long, default_value_t = FIRSTPEAK_LEFT))]
        left: u16,
    },
    /// Трапеция: нарастание до `treshold`, спад до `min_length`.
    Trapezoid {
        #[cfg_attr(feature = "clap", arg(long, default_value_t = TRAPEZOID_TRESHOLD))]
        treshold: i16,
        #[cfg_attr(feature = "clap", arg(long, default_value_t = TRAPEZOID_MIN_LENGTH))]
        min_length: u16,
        /// `None` — не фильтровать кадры.
        #[cfg_attr(feature = "clap", arg(long, value_enum))]
        skip: Option<SkipOption>,
        #[cfg_attr(feature = "clap", command(flatten))]
        reset_detection: HWResetParams,
    },
    /// Длинная производная с детекцией сброса.
    LongDiff {
        #[cfg_attr(feature = "clap", command(flatten))]
        reset_detection: HWResetParams,
    },
    /// Среднее по стандартной части кадра.
    Average {},
}

impl Default for Algorithm {
    fn default() -> Self {
        Self::Average {}
    }
}

// Scalar defaults shared between the `*_DEFAULT` singletons and the clap
// `default_value_t` attributes, so each number is defined in exactly one place.
pub const LIKHOVID_LEFT: u16 = 15;
pub const LIKHOVID_RIGHT: u16 = 36;
pub const FIRSTPEAK_THRESHOLD: i16 = 10;
pub const FIRSTPEAK_LEFT: u16 = 8;
pub const TRAPEZOID_TRESHOLD: i16 = 16;
pub const TRAPEZOID_MIN_LENGTH: u16 = 16;
pub const HW_RESET_WINDOW: u16 = 10;
pub const HW_RESET_TRESHOLD: i16 = 800;
pub const HW_RESET_SIZE: u16 = 110;

pub const HW_RESET_DEFAULT: HWResetParams = HWResetParams {
    window: HW_RESET_WINDOW,
    treshold: HW_RESET_TRESHOLD,
    size: HW_RESET_SIZE,
};

impl Default for HWResetParams {
    fn default() -> Self {
        HW_RESET_DEFAULT
    }
}

pub const LIKHOVID_DEFAULT: Algorithm = Algorithm::Likhovid {
    left: LIKHOVID_LEFT,
    right: LIKHOVID_RIGHT,
};
pub const FIRSTPEAK_DEFAULT: Algorithm = Algorithm::FirstPeak {
    threshold: FIRSTPEAK_THRESHOLD,
    left: FIRSTPEAK_LEFT,
};
pub const TRAPEZOID_DEFAULT: Algorithm = Algorithm::Trapezoid {
    treshold: TRAPEZOID_TRESHOLD,
    min_length: TRAPEZOID_MIN_LENGTH,
    skip: None,
    reset_detection: HW_RESET_DEFAULT,
};
pub const LONGDIFF_DEFAULT: Algorithm = Algorithm::LongDiff {
    reset_detection: HW_RESET_DEFAULT,
};

#[repr(C)]
/// Built-in processing params.
#[cfg_attr(feature = "stubgen", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[cfg_attr(
    feature = "python",
    pyo3::pyclass(eq, module = "numass_processing", get_all, set_all, from_py_object)
)]
#[derive(PartialEq, Eq, Clone, Debug, Serialize, Deserialize, Hash)]
pub struct ProcessParams {
    pub algorithm: Algorithm,
    pub convert_to_kev: bool,
}

impl Default for ProcessParams {
    fn default() -> Self {
        Self {
            algorithm: Algorithm::default(),
            convert_to_kev: true,
        }
    }
}

impl Algorithm {
    /// Параметры детектора сброса, если алгоритм его использует.
    ///
    /// Детектор смотрит на сырые коды кадра, поэтому эти параметры нужны ещё
    /// до материализации — в [`crate::preprocess::apply_waveforms_owned`].
    #[must_use]
    pub fn reset_detection(&self) -> Option<&HWResetParams> {
        match self {
            Self::Trapezoid {
                reset_detection, ..
            }
            | Self::LongDiff { reset_detection } => Some(reset_detection),
            Self::Max {} | Self::Likhovid { .. } | Self::FirstPeak { .. } | Self::Average {} => {
                None
            }
        }
    }
}

/// StaticPointParams, extraction algorithm, and optional postprocess.
#[cfg_attr(feature = "stubgen", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[cfg_attr(
    feature = "python",
    pyo3::pyclass(eq, module = "numass_processing", get_all, set_all, from_py_object)
)]
#[derive(PartialEq, Clone, Debug, Serialize, Deserialize, Default)]
pub struct HistParams {
    pub preprocess: PreprocessParams,
    pub process: ProcessParams,
    pub postprocess: Option<PostProcessParams>,
}

impl HistParams {
    /// Query string for `GET /api/process/hist/{path}`: `params=<json>`.
    ///
    /// The file path is the route wildcard. The JSON payload is the same single
    /// query value as the other GET `/api` routes.
    pub fn to_query_string(&self) -> String {
        crate::query::to_query_string(self)
    }

    pub fn from_query_string(query: &str) -> Result<Self, String> {
        crate::query::from_query_string(query)
    }
}

/// Параметры ручки `GET /api/process/histogram/{path}`: пайплайн + параметры
/// гистограммы. В отличие от [`HistParams`], ответ ручки — уже посчитанная
/// гистограмма, а не сырые события: веб-клиенту события не нужны.
#[derive(PartialEq, Clone, Debug, Serialize, Deserialize)]
pub struct PointHistogramQuery {
    pub preprocess: PreprocessParams,
    pub process: ProcessParams,
    pub postprocess: Option<PostProcessParams>,
    pub histogram: crate::histogram::HistogramParams,
}

impl PointHistogramQuery {
    /// Query string for `GET /api/process/histogram/{path}`: `params=<json>`.
    pub fn to_query_string(&self) -> String {
        crate::query::to_query_string(self)
    }

    pub fn from_query_string(query: &str) -> Result<Self, String> {
        crate::query::from_query_string(query)
    }
}

/// Ответ ручки `GET /api/process/histogram/{path}` (JSON): посчитанная
/// на сервере гистограмма + статические параметры точки. `None` — файл не
/// точка (`AcquirePoint`), как `Ok(None)` у [`crate::storage::process_point`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PointHistogramResult {
    pub histogram: crate::histogram::PointHistogram,
    pub point: StaticPointParams,
}

/// Что детекторы берут из **сырых** кодов кадра.
///
/// Считается один раз, пока сырые коды живы: в batch-пути — при материализации
/// точки (`apply_waveforms_owned`), в превью-путях — [`detect_frame`] по
/// доступному кадру. Дальше извлечение работает только с этим результатом,
/// так что точка освобождается сразу после предобработки.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrameDetection {
    /// Интервал сброса в координатах кадра: индекс отсчёта в **сыром** канале.
    pub reset: Option<(usize, usize)>,
    /// Первый маркер переполнения по каналу: канал, индекс в координатах кадра,
    /// длина сырого канала в отсчётах.
    pub overflow: Vec<(u8, usize, usize)>,
}

impl FrameDetection {
    /// Маркер переполнения `channel`: индекс в координатах кадра и длина сырого
    /// канала (нужна, когда сброса в кадре нет — тогда размер события считается
    /// до длины канала).
    #[must_use]
    pub fn overflow_of(&self, channel: u8) -> Option<(usize, usize)> {
        self.overflow
            .iter()
            .find(|(marked, ..)| *marked == channel)
            .map(|&(_, index, raw_len)| (index, raw_len))
    }
}

/// Кадр для извлечения событий: предобработанные отсчёты и результат
/// детекторов по сырым кодам.
///
/// Извлекаются все каналы `processed`: отдельного списка сырых каналов больше
/// нет, поэтому канал, добавленный скриптом, тоже участвует (раньше молча
/// пропускался).
pub struct FrameIn<'a> {
    pub processed: &'a ProcessedFrame,
    pub detection: &'a FrameDetection,
}

/// Извлечение событий из уже стандартизованного кадра.
pub trait Extract {
    fn extract(
        &self,
        input: &FrameIn<'_>,
        trace: Option<&mut DebugTrace>,
    ) -> Result<Vec<NumassEvent>, NumassError>;

    fn to_kev(&self, amplitude: f32, channel: u8) -> Result<f32, NumassError>;
}

impl Extract for Algorithm {
    fn extract(
        &self,
        input: &FrameIn<'_>,
        trace: Option<&mut DebugTrace>,
    ) -> Result<Vec<NumassEvent>, NumassError> {
        match self {
            Algorithm::Max {} => extract_max(input),
            Algorithm::Likhovid { left, right } => extract_likhovid(input, *left, *right),
            Algorithm::FirstPeak { threshold, left } => {
                extract_first_peak(input, *threshold, *left)
            }
            Algorithm::Trapezoid {
                treshold,
                min_length,
                skip,
                ..
            } => extract_trapezoid(input, *treshold, *min_length, skip, trace),
            Algorithm::LongDiff { .. } => extract_long_diff(input, trace),
            Algorithm::Average {} => extract_average(input),
        }
    }

    fn to_kev(&self, amplitude: f32, channel: u8) -> Result<f32, NumassError> {
        convert_to_kev(amplitude, channel, self)
    }
}

/// Built-in processing algorithm.
/// Do not use this function directly without reason, use [process_point](crate::storage::process_point) instead.
pub fn extract_events(
    meta: Option<NumassMeta>,
    point: rsb_event::Point,
    preprocess: &PreprocessParams,
    process: &ProcessParams,
) -> Result<(NumassEvents, StaticPointParams), NumassError> {
    // Время кадров нормализуется до того, как точка разложена по ключам:
    // после `apply_waveforms_owned` карту `processed` уже нельзя перекинуть.
    let prepared = crate::prepare::prepare_point(meta.as_ref(), point, preprocess.timestamps)?;
    let meta_params = StaticPointParams::from_prepared_point(meta, &prepared.point)?;
    // Предобработка забирает точку: байты кадров освобождаются по ходу
    // материализации, второй полной копии точки в памяти нет. Детекторы
    // сброса и переполнения считаются там же — по сырым кодам, пока они живы.
    let owned = apply_waveforms_owned(
        prepared.point,
        &preprocess.steps,
        Some(&meta_params),
        process.algorithm.reset_detection(),
    )?;
    let events = extract_processed(&owned.processed, &owned.detection, process)?;
    Ok((events, meta_params))
}

/// События всех кадров уже предобработанной точки.
///
/// Тот же проход, что [`extract_events`] делает после предобработки:
/// [`extract_frame`] и, если `process.convert_to_kev`, перевод амплитуды в кэВ.
/// `detection` — результат детекторов по сырым кодам кадров (см.
/// [`FrameDetection`]); кадра без записи — без сброса и переполнений.
///
/// Первый `Err` останавливает проход по кадрам.
pub fn extract_processed(
    processed: &ProcessedPoint,
    detection: &BTreeMap<u64, FrameDetection>,
    process: &ProcessParams,
) -> Result<NumassEvents, NumassError> {
    let no_detection = FrameDetection::default();

    processed
        .iter()
        .map(|(time, frame)| {
            let detection = detection.get(time).unwrap_or(&no_detection);
            let mut events = extract_frame(frame, detection, &process.algorithm, None)?;
            if process.convert_to_kev {
                for (_, event) in events.iter_mut() {
                    if let FrameEvent::Event {
                        amplitude, channel, ..
                    } = event
                    {
                        *amplitude = process.algorithm.to_kev(*amplitude, *channel)?;
                    }
                }
            }
            Ok((*time, events))
        })
        .collect()
}

/// События одного кадра. Общие маркеры событий пишет эта обёртка, не тело алгоритма.
/// `trace = None` — тот же проход, без записи геометрии.
pub fn extract_frame(
    processed: &ProcessedFrame,
    detection: &FrameDetection,
    algorithm: &impl Extract,
    mut trace: Option<&mut DebugTrace>,
) -> Result<Vec<NumassEvent>, NumassError> {
    let input = FrameIn {
        processed,
        detection,
    };
    let mut events = algorithm.extract(&input, trace.as_deref_mut())?;
    events.sort_by_key(|(pos, _)| *pos);

    if let Some(trace) = trace {
        trace_process_events(&events, trace);
    }

    Ok(events)
}

/// Built-in keV convertion (according to crate::constants).
/// TODO: make configurable
pub fn convert_to_kev(
    amplitude: f32,
    ch_id: u8,
    algorithm: &Algorithm,
) -> Result<f32, NumassError> {
    let calibrated = match algorithm {
        Algorithm::Max {} => KEV_COEFF_MAX.get(ch_id as usize).copied(),
        Algorithm::Likhovid { .. } => KEV_COEFF_LIKHOVID.get(ch_id as usize).copied(),
        Algorithm::FirstPeak { .. } => KEV_COEFF_FIRST_PEAK.get(ch_id as usize).copied(),
        Algorithm::Trapezoid { .. } => KEV_COEFF_TRAPEZIOD.get(ch_id as usize).copied(),
        Algorithm::LongDiff { .. } => KEV_COEFF_LONGDIFF.get(ch_id as usize).copied(),
        Algorithm::Average {} => KEV_COEFF_AVERAGE.get(ch_id as usize).copied(),
    };
    let Some([a, b]) = calibrated else {
        return Err(NumassError::data(format!(
            "channel {ch_id} is out of the kev calibration (0..=6)"
        )));
    };
    Ok(a * amplitude + b)
}

/// Позиция отсчёта в событии: номер бина → наносекунды.
///
/// Без сужения до `u16`: позиция события — `u64`, как и ключ кадра.
fn position_ns(bin: usize) -> u64 {
    bin as u64 * u64::from(TICK_NS)
}

/// Каналы кадра с отсчётами, расширенными в `f32`.
///
/// Хранение — `f16` (см. `buffer::Samples`), а математика извлечения остаётся
/// в `f32`, как раньше: канал расширяется одним проходом, буфер потока
/// переиспользуется между кадрами (аллокаций на кадр нет).
fn for_each_channel(input: &FrameIn<'_>, mut f: impl FnMut(u8, &[f32], usize)) {
    for (channel, samples) in input.processed.iter() {
        WIDE.with(|wide| {
            let mut wide = wide.borrow_mut();
            samples.samples.to_f32_into(&mut wide);
            f(*channel, &wide, samples.delay);
        });
    }
}

/// То же, но канал может вернуть ошибку: обход останавливается на первой.
fn try_for_each_channel<E>(
    input: &FrameIn<'_>,
    mut f: impl FnMut(u8, &[f32], usize) -> Result<(), E>,
) -> Result<(), E> {
    for (channel, samples) in input.processed.iter() {
        WIDE.with(|wide| {
            let mut wide = wide.borrow_mut();
            samples.samples.to_f32_into(&mut wide);
            f(*channel, &wide, samples.delay)
        })?;
    }
    Ok(())
}

thread_local! {
    /// Расширенные отсчёты одного канала: переиспользуется между кадрами.
    static WIDE: std::cell::RefCell<Vec<f32>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn extract_max(input: &FrameIn<'_>) -> Result<Vec<NumassEvent>, NumassError> {
    let mut events = vec![];
    for_each_channel(input, |channel, samples, delay| {
        // Канал без отсчётов (например, скрипт вернул пустой канал) — события нет.
        // Сравнение с NaN — Equal: канал с NaN-отсчётами не должен паниковать.
        let Some((index, amplitude)) = samples
            .iter()
            .enumerate()
            .max_by(|first, second| first.1.partial_cmp(second.1).unwrap_or(Ordering::Equal))
        else {
            return;
        };
        events.push((
            position_ns(index + delay),
            FrameEvent::Event {
                channel,
                amplitude: *amplitude,
                size: 1,
            },
        ));
    });
    Ok(events)
}

fn extract_likhovid(
    input: &FrameIn<'_>,
    left: u16,
    right: u16,
) -> Result<Vec<NumassEvent>, NumassError> {
    let left = left as usize;
    let right = right as usize;
    let mut events = vec![];
    for_each_channel(input, |channel, samples, delay| {
        // Пустой канал — события нет, сравнение с NaN — Equal (см. extract_max).
        let Some((index, _)) = samples
            .iter()
            .enumerate()
            .max_by(|first, second| first.1.partial_cmp(second.1).unwrap_or(Ordering::Equal))
        else {
            return;
        };
        let start = index.saturating_sub(left);
        let end = std::cmp::min(samples.len(), index + right);
        let crop = &samples[start..end];
        let amplitude = crop.iter().sum::<f32>() / crop.len() as f32;
        events.push((
            position_ns(index + delay),
            FrameEvent::Event {
                channel,
                amplitude,
                size: 1,
            },
        ));
    });
    Ok(events)
}

fn extract_first_peak(
    input: &FrameIn<'_>,
    threshold: i16,
    left: u16,
) -> Result<Vec<NumassEvent>, NumassError> {
    let left = left as usize;
    let mut events = vec![];
    for_each_channel(input, |channel, samples, delay| {
        if let Some(pos) = find_first_peak(samples, threshold as f32) {
            let start = pos.saturating_sub(left);
            let amplitude = samples[start..].iter().sum::<f32>() / 50.0;
            events.push((
                position_ns(pos + delay),
                FrameEvent::Event {
                    channel,
                    amplitude,
                    size: 1,
                },
            ));
        }
    });
    Ok(events)
}

fn extract_trapezoid(
    input: &FrameIn<'_>,
    treshold: i16,
    min_length: u16,
    skip: &Option<SkipOption>,
    trace: Option<&mut DebugTrace>,
) -> Result<Vec<NumassEvent>, NumassError> {
    let min_length = min_length as usize;
    let threshold = treshold as f32;
    // Детектор сброса уже отработал по сырым кодам (см. [`FrameDetection`]).
    let reset = input.detection.reset;
    let mut bad_frame = reset.is_some();

    if let Some(trace) = trace {
        trace.hline(
            TraceHLine::new(treshold as f64)
                .named("TRIGGER")
                .color(TraceColor::WHITE),
        );
    }

    let mut events = Vec::new();
    for_each_channel(input, |channel, samples, delay| {
        if let Some((idx, raw_len)) = input.detection.overflow_of(channel) {
            bad_frame = true;
            events.push(overflow_event(channel, idx, raw_len, reset));
        }

        let mut index = 0;
        while index < samples.len() {
            if let Some((reset_start, reset_end)) = reset
                && index + delay == reset_start
            {
                index = reset_end - delay;
                continue;
            }

            if (index == 0 || samples[index - 1] < threshold) && samples[index] >= threshold {
                let mut energy = 0.0;
                let mut event_end = index;
                while event_end < samples.len() && samples[event_end] >= threshold {
                    energy += samples[event_end];
                    event_end += 1;
                    if let Some((reset_start, _)) = reset
                        && event_end + delay == reset_start
                    {
                        break;
                    }
                }

                let length = event_end - index;
                if length >= min_length {
                    // Прежний Trapezoid нормировал энергию на offset =
                    // left + center + right (ширина FIR); в новой цепочке эта
                    // ширина лежит в `delay`. Без FIR (например, дефолтный
                    // препроцессинг вьювера) delay == 0, и деление на него даёт
                    // inf. Длина события того же порядка, что ширина окна,
                    // поэтому без FIR нормируем на неё — получаем среднее по
                    // событию в тех же единицах АЦП.
                    let norm = if delay == 0 { length } else { delay };
                    events.push((
                        position_ns(index + delay),
                        FrameEvent::Event {
                            channel,
                            amplitude: energy / norm as f32,
                            size: length as u16,
                        },
                    ));
                }
                index = event_end;
                continue;
            }
            index += 1;
        }
    });

    if let Some((reset_start, reset_end)) = reset {
        events.push((
            position_ns(reset_start),
            FrameEvent::Reset {
                size: (reset_end - reset_start) as u16,
            },
        ));
    }

    match skip {
        None => Ok(events),
        Some(SkipOption::Bad) => Ok(if bad_frame { Vec::new() } else { events }),
        Some(SkipOption::Good) => Ok(if bad_frame { events } else { Vec::new() }),
    }
}

fn overflow_event(
    channel: u8,
    idx: usize,
    raw_len: usize,
    reset: Option<(usize, usize)>,
) -> NumassEvent {
    let end = reset.map(|(reset_start, _)| reset_start).unwrap_or(raw_len);
    (
        position_ns(idx),
        FrameEvent::Overflow {
            channel,
            size: end.abs_diff(idx) as u16,
        },
    )
}

fn extract_long_diff(
    input: &FrameIn<'_>,
    mut trace: Option<&mut DebugTrace>,
) -> Result<Vec<NumassEvent>, NumassError> {
    const WINDOW: usize = 12;
    let reset = input.detection.reset;
    let mut events = Vec::new();
    if reset.is_none() {
        try_for_each_channel(input, |channel, samples, _| {
            // Голова и хвост срезом по WINDOW отсчётов: короче некуда — ошибка
            // данных (сломанная точка или скрипт, укоротивший кадр).
            if samples.len() < WINDOW {
                return Err(NumassError::data(format!(
                    "channel {channel}: frame has {} samples, LongDiff needs at least {WINDOW}",
                    samples.len()
                )));
            }
            let last_idx = samples.len();
            let head = samples[..WINDOW].iter().sum::<f32>() / WINDOW as f32;
            let tail = samples[last_idx - WINDOW..last_idx].iter().sum::<f32>() / WINDOW as f32;

            if let Some(trace) = trace.as_deref_mut() {
                let x_end = bin_time(last_idx).get::<nanosecond>();
                let name = format!("range ch #{}", channel + 1);
                let color = channel_color(channel as usize);
                trace.curve(
                    TraceCurve::new(vec![[0.0, head as f64], [x_end, head as f64]])
                        .named(name.clone())
                        .channel(channel)
                        .style(TraceStyle::Dashed)
                        .color(color),
                );
                trace.curve(
                    TraceCurve::new(vec![[0.0, tail as f64], [x_end, tail as f64]])
                        .named(name)
                        .channel(channel)
                        .style(TraceStyle::Dashed)
                        .color(color),
                );
            }

            events.push((
                0,
                FrameEvent::Event {
                    channel,
                    amplitude: (tail - head) / 4.0,
                    size: last_idx as u16,
                },
            ));
            Ok(())
        })?;
    }

    if let Some((reset_start, reset_end)) = reset {
        events.push((
            position_ns(reset_start),
            FrameEvent::Reset {
                size: (reset_end - reset_start) as u16,
            },
        ));
    }
    Ok(events)
}

fn extract_average(input: &FrameIn<'_>) -> Result<Vec<NumassEvent>, NumassError> {
    let mut events = vec![];
    for_each_channel(input, |channel, samples, _| {
        // Пустой канал (скрипт вернул пустой кадр) — события нет: среднее
        // вырождается в NaN и было бы отброшено гистограммой всё равно.
        if samples.is_empty() {
            return;
        }
        let amplitude = samples.iter().sum::<f32>() / samples.len() as f32;
        events.push((
            0,
            FrameEvent::Event {
                channel,
                amplitude,
                size: samples.len() as u16,
            },
        ));
    });
    Ok(events)
}

/// Маркеры переполнения АЦП в сырых кодах: канал и значение, которое сигнал
/// дать не может.
const OVERFLOW_MARKERS: [(u8, i16); 2] = [(1, 8189), (5, 8081)];

/// Первый маркер переполнения `channel` в сырых кодах канала.
pub(crate) fn detect_overflow(channel: u8, raw: &[i16]) -> Option<usize> {
    let marker = OVERFLOW_MARKERS
        .iter()
        .find_map(|(marked_channel, marker)| (*marked_channel == channel).then_some(*marker))?;
    raw.iter().position(|value| *value == marker)
}

/// Детектор сбоя (reset) по сырым кодам одного канала: спад сигнала больше
/// `treshold` за `window` отсчётов.
///
/// Индексы — в координатах кадра (сырые отсчёты канала), без `delay`:
/// его добавляет trapezoid, сравнивая с `index + delay`.
///
/// Вычитание — в `i16`, как в прежнем детекторе: числа сбросов должны совпадать
/// с ним побитово, поэтому тип не расширяется.
pub(crate) fn detect_reset_channel(raw: &[i16], params: &HWResetParams) -> Option<(usize, usize)> {
    let window = params.window as usize;
    let size = params.size as usize;

    // Скрипт может укоротить кадр: если окно поиска не влезает в
    // осциллограмму, не ищем в ней сбой (иначе underflow в `len - window`).
    if raw.len() <= window {
        return None;
    }
    for i in 0..(raw.len() - window) {
        if raw[i] - raw[i + window] > params.treshold {
            return Some((i, i + size));
        }
    }
    None
}

/// Что детекторы берут из сырого кадра: сброс по всем каналам и маркеры
/// переполнения.
///
/// Превью-пути, у которых сырой кадр под рукой, считают это на месте;
/// batch-путь получает то же самое из материализации точки
/// ([`crate::preprocess::apply_waveforms_owned`]). Числа совпадают с прежним
/// детектором по сырым кодам:
/// - сброс — первый спад больше `treshold` за `window` в каждом канале,
///   интервалы каналов сливаются как `min` начала и `max` конца;
/// - переполнение — первый маркер (`8189` на канале 1, `8081` на канале 5).
#[must_use]
pub fn detect_frame(frame: &NumassFrameFast<'_>, reset: Option<&HWResetParams>) -> FrameDetection {
    let mut detection = FrameDetection::default();

    if let Some(params) = reset {
        for waveform in frame.values() {
            let Some((start, end)) = detect_reset_channel(waveform, params) else {
                continue;
            };
            detection.reset = Some(match detection.reset {
                Some((reset_start, reset_end)) => (start.min(reset_start), end.max(reset_end)),
                None => (start, end),
            });
        }
    }

    for (channel, waveform) in frame {
        if let Some(index) = detect_overflow(*channel, waveform) {
            detection.overflow.push((*channel, index, waveform.len()));
        }
    }

    detection
}

pub fn find_first_peak<T>(waveform: &[T], threshold: T) -> Option<usize>
where
    T: Copy + PartialOrd,
{
    waveform
        .iter()
        .enumerate()
        .find(|(idx, amp)| {
            let amp = **amp;
            amp > threshold
                && (*idx == 0 || waveform[idx - 1] <= amp)
                && (*idx == waveform.len() - 1 || waveform[idx + 1] <= amp)
        })
        .map(|(idx, _)| idx)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::error::NumassError;
    use crate::preprocess::{
        ChannelSamples, PreprocessStep, ProcessedFrame, ProcessedPoint, apply_frame,
    };
    use crate::process::{
        Algorithm, Extract, FrameDetection, HWResetParams, ProcessParams, convert_to_kev,
        detect_frame, extract_frame, extract_processed,
    };
    use crate::types::{FrameEvent, NumassEvent, NumassEvents, NumassFrameFast, TICK_NS};

    /// Кадр без детекции по сырым кодам (у тестов сырого кадра нет).
    fn extract(
        processed: &ProcessedFrame,
        algorithm: &impl Extract,
    ) -> Result<Vec<NumassEvent>, NumassError> {
        extract_frame(processed, &FrameDetection::default(), algorithm, None)
    }

    /// Точка без детекции по сырым кодам.
    fn extract_point(
        processed: &ProcessedPoint,
        process: &ProcessParams,
    ) -> Result<NumassEvents, NumassError> {
        extract_processed(processed, &BTreeMap::new(), process)
    }

    /// Позиция события — `u64`: большой `delay` не режется до 65 535 нс.
    #[test]
    fn extracted_position_is_not_narrowed_to_u16() {
        let processed = ProcessedFrame::from([(
            0u8,
            ChannelSamples {
                samples: (vec![1.0, 2.0, 3.0]).into(),
                delay: 10_000,
            },
        )]);
        let events = extract(&processed, &Algorithm::Max {}).unwrap();

        // максимум — третий отсчёт: (index + delay) * TICK_NS
        assert_eq!(events[0].0, (2 + 10_000) * u64::from(TICK_NS));
    }

    #[test]
    fn average_reads_mean_of_standardized_frame() {
        let samples = vec![0.0f32, 0.0, 20.0, 0.0];
        let processed = ProcessedFrame::from([(
            0u8,
            crate::preprocess::ChannelSamples {
                samples: samples.into(),
                delay: 0,
            },
        )]);
        let events = extract(&processed, &Algorithm::Average {}).unwrap();

        let (pos, event) = &events[0];
        assert_eq!(*pos, 0);
        match event {
            FrameEvent::Event {
                channel,
                amplitude,
                size,
            } => {
                assert_eq!(*channel, 0);
                assert_eq!(*amplitude, 5.0);
                assert_eq!(*size, 4);
            }
            _ => panic!("expected a FrameEvent::Event, got {event:?}"),
        }
    }

    #[test]
    fn extract_processed_keeps_max_and_applies_kev_flag() {
        let processed = ProcessedPoint::from([(
            10u64,
            ProcessedFrame::from([(
                0u8,
                ChannelSamples {
                    samples: (vec![1.0, 4.0, 2.0]).into(),
                    delay: 1,
                },
            )]),
        )]);
        let algorithm = Algorithm::Max {};

        let events = extract_point(
            &processed,
            &ProcessParams {
                algorithm: algorithm.clone(),
                convert_to_kev: false,
            },
        )
        .unwrap();
        let frame = &events[&10];
        assert_eq!(frame.len(), 1);
        match &frame[0] {
            (
                16,
                FrameEvent::Event {
                    channel,
                    amplitude,
                    size,
                },
            ) => {
                assert_eq!(*channel, 0);
                assert_eq!(*amplitude, 4.0);
                assert_eq!(*size, 1);
            }
            other => panic!("expected max event, got {other:?}"),
        }

        let events = extract_point(
            &processed,
            &ProcessParams {
                algorithm: algorithm.clone(),
                convert_to_kev: true,
            },
        )
        .unwrap();
        match &events[&10][0] {
            (_, FrameEvent::Event { amplitude, .. }) => {
                assert_eq!(*amplitude, convert_to_kev(4.0, 0, &algorithm).unwrap());
            }
            other => panic!("expected max event, got {other:?}"),
        }
    }

    /// События канала вне калибровки (0..=6) не паникуют, а дают ошибку данных.
    #[test]
    fn kev_of_unknown_channel_is_data_error() {
        let processed = ProcessedPoint::from([(
            0u64,
            ProcessedFrame::from([(
                9u8,
                ChannelSamples {
                    samples: (vec![1.0]).into(),
                    delay: 0,
                },
            )]),
        )]);
        let events = extract_point(
            &processed,
            &ProcessParams {
                algorithm: Algorithm::Max {},
                convert_to_kev: true,
            },
        );
        let err = events.expect_err("unknown channel must fail");
        assert!(matches!(err, NumassError::Data(_)), "{err}");
    }

    /// Кадр короче окна LongDiff (12 отсчётов) — ошибка данных, не паника.
    #[test]
    fn long_diff_on_short_frame_is_data_error() {
        let samples = vec![0.0f32; 8];
        let processed = ProcessedFrame::from([(
            0u8,
            ChannelSamples {
                samples: samples.into(),
                delay: 0,
            },
        )]);
        let events = extract(
            &processed,
            &Algorithm::LongDiff {
                reset_detection: HWResetParams::default(),
            },
        );
        let err = events.expect_err("short frame must fail");
        assert!(matches!(err, NumassError::Data(_)), "{err}");
    }

    /// Канал без отсчётов (скрипт вернул пустой канал) — событие нет, не паника.
    #[test]
    fn empty_channel_yields_no_event() {
        let processed = ProcessedFrame::from([
            (
                0u8,
                ChannelSamples {
                    samples: Vec::new().into(),
                    delay: 0,
                },
            ),
            (
                1u8,
                ChannelSamples {
                    samples: (vec![4.0]).into(),
                    delay: 0,
                },
            ),
        ]);
        let events = extract(&processed, &Algorithm::Max {}).unwrap();

        assert_eq!(events.len(), 1);
        assert!(matches!(events[0].1, FrameEvent::Event { channel: 1, .. }));
    }

    #[test]
    fn trapezoid_position_uses_recorded_delay() {
        let waveform = vec![0i16, 0, 0, 100, 100, 100, 100, 100];
        let frame = BTreeMap::from([(0u8, waveform.as_slice())]);
        let processed = apply_frame(
            &frame,
            &[PreprocessStep::Fir {
                left: 1,
                center: 1,
                right: 1,
            }],
            None,
        )
        .unwrap();

        let events = extract(
            &processed,
            &Algorithm::Trapezoid {
                treshold: 10,
                min_length: 2,
                skip: None,
                reset_detection: HWResetParams {
                    window: 2,
                    treshold: 800,
                    size: 4,
                },
            },
        )
        .unwrap();

        let (pos, event) = events
            .iter()
            .find(|(_, event)| matches!(event, FrameEvent::Event { .. }))
            .unwrap();
        // позиция события — в наносекундах: (индекс + задержка) * TICK_NS
        assert_eq!(*pos, (1 + 1 + 1 + 1) * u64::from(TICK_NS));
        match event {
            FrameEvent::Event {
                amplitude, size, ..
            } => {
                assert!((*amplitude - 100.0 / 3.0).abs() < 1e-3);
                assert_eq!(*size, 2);
            }
            _ => unreachable!(),
        }
    }

    /// Без FIR (delay == 0) амплитуда — среднее по событию, а не `inf`.
    #[test]
    fn trapezoid_without_fir_keeps_amplitude_finite() {
        let processed = ProcessedFrame::from([(
            0u8,
            ChannelSamples {
                samples: (vec![0.0f32, 20.0, 20.0, 20.0, 0.0]).into(),
                delay: 0,
            },
        )]);
        let events = extract(
            &processed,
            &Algorithm::Trapezoid {
                treshold: 10,
                min_length: 2,
                skip: None,
                reset_detection: HWResetParams {
                    window: 2,
                    treshold: 800,
                    size: 4,
                },
            },
        )
        .unwrap();

        let (_, event) = events
            .iter()
            .find(|(_, event)| matches!(event, FrameEvent::Event { .. }))
            .unwrap();
        match event {
            FrameEvent::Event {
                amplitude, size, ..
            } => {
                assert!(amplitude.is_finite(), "amplitude = {amplitude}");
                // энергия 60 на длину события 3
                assert!((*amplitude - 20.0).abs() < 1e-6);
                assert_eq!(*size, 3);
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn empty_struct_variants_are_json_objects() {
        use crate::preprocess::{Baseline, PreprocessStep};

        assert_eq!(
            serde_json::to_string(&Algorithm::Max {}).unwrap(),
            "{\"Max\":{}}"
        );
        assert_eq!(
            serde_json::to_string(&Algorithm::Average {}).unwrap(),
            "{\"Average\":{}}"
        );
        assert_eq!(
            serde_json::from_str::<Algorithm>("{\"Average\":{}}").unwrap(),
            Algorithm::Average {}
        );
        assert_eq!(
            serde_json::to_string(&super::LIKHOVID_DEFAULT).unwrap(),
            "{\"Likhovid\":{\"left\":15,\"right\":36}}"
        );

        assert_eq!(
            serde_json::to_string(&PreprocessStep::Invert {}).unwrap(),
            "{\"Invert\":{}}"
        );
        assert_eq!(
            serde_json::from_str::<PreprocessStep>("{\"Invert\":{}}").unwrap(),
            PreprocessStep::Invert {}
        );
        assert_eq!(
            serde_json::to_string(&PreprocessStep::Merge {}).unwrap(),
            "{\"Merge\":{}}"
        );
        assert_eq!(
            serde_json::from_str::<PreprocessStep>("{\"Merge\":{}}").unwrap(),
            PreprocessStep::Merge {}
        );
        assert_eq!(
            serde_json::to_string(&Baseline::Constant([1.0; 7])).unwrap(),
            "{\"Constant\":[1.0,1.0,1.0,1.0,1.0,1.0,1.0]}"
        );
        assert_eq!(
            serde_json::to_string(&PreprocessStep::Baseline(Baseline::Head { bins: 30 })).unwrap(),
            "{\"Baseline\":{\"Head\":{\"bins\":30}}}"
        );
    }

    #[test]
    fn hist_params_roundtrip_serde_qs() {
        use crate::postprocess::PostProcessParams;
        use crate::preprocess::PreprocessParams;
        use crate::process::{HistParams, LIKHOVID_DEFAULT, ProcessParams};

        let params = HistParams {
            preprocess: PreprocessParams::default(),
            process: ProcessParams {
                algorithm: LIKHOVID_DEFAULT,
                convert_to_kev: false,
            },
            postprocess: Some(PostProcessParams::default()),
        };
        let decoded = HistParams::from_query_string(&params.to_query_string()).unwrap();
        assert_eq!(params, decoded);

        let params = HistParams {
            preprocess: PreprocessParams::trapezoid(),
            process: ProcessParams::default(),
            postprocess: None,
        };
        let decoded = HistParams::from_query_string(&params.to_query_string()).unwrap();
        assert_eq!(params, decoded);
    }

    /// Ручка `/api/process/histogram`: тот же вид query, что у HistParams, плюс
    /// параметры гистограммы идут в том же JSON.
    #[test]
    fn point_histogram_query_roundtrip_serde_qs() {
        use crate::histogram::HistogramParams;
        use crate::postprocess::PostProcessParams;
        use crate::preprocess::PreprocessParams;
        use crate::process::{PointHistogramQuery, ProcessParams};

        let query = PointHistogramQuery {
            preprocess: PreprocessParams::trapezoid(),
            process: ProcessParams::default(),
            postprocess: Some(PostProcessParams::default()),
            histogram: HistogramParams {
                range: 0.0..1000.0,
                bins: 100,
            },
        };
        let decoded = PointHistogramQuery::from_query_string(&query.to_query_string()).unwrap();
        assert_eq!(query, decoded);
    }

    /// Маркер канала 5 (`8081`): в нынешних данных канал 5 не пишется, поэтому
    /// ветка закрыта синтетическим кадром.
    #[test]
    fn overflow_marker_of_channel_5_is_recognised() {
        let raw_samples = vec![5i16, 5, 5, 8081, 5];
        let raw: NumassFrameFast = BTreeMap::from([(5u8, raw_samples.as_slice())]);

        assert_eq!(
            detect_frame(&raw, None).overflow,
            vec![(5, 3, raw_samples.len())]
        );
        // Ни один другой канал маркером не считается: 8189 — только для канала 1.
        let wrong_channel: NumassFrameFast = BTreeMap::from([(4u8, raw_samples.as_slice())]);
        assert!(detect_frame(&wrong_channel, None).overflow.is_empty());
    }

    /// Маркеры переполнения ищутся в **сырых** кодах кадра и приходят
    /// в извлечение вместе с кадром ([`FrameDetection`]).
    #[test]
    fn overflow_marker_is_taken_from_raw_codes() {
        let raw_samples = vec![0i16, 8189, 0];
        let raw: NumassFrameFast = BTreeMap::from([(1u8, raw_samples.as_slice())]);
        let detection = detect_frame(&raw, None);

        assert_eq!(detection.overflow, vec![(1, 1, raw_samples.len())]);
        assert_eq!(detection.reset, None);

        // Предобработанные отсчёты после FIR/baseline маркер уже не содержат —
        // событие всё равно есть, потому что детектор сработал по сырым кодам.
        let processed = ProcessedFrame::from([(
            1u8,
            ChannelSamples {
                samples: (vec![3.0, 5.0, 7.0]).into(),
                delay: 2,
            },
        )]);
        let events = extract_frame(
            &processed,
            &detection,
            &Algorithm::Trapezoid {
                treshold: 16,
                min_length: 16,
                skip: None,
                reset_detection: HWResetParams::default(),
            },
            None,
        )
        .unwrap();

        let overflow = events
            .iter()
            .find(|(_, event)| matches!(event, FrameEvent::Overflow { .. }))
            .expect("marker 8189 on channel 1 is an overflow");
        assert_eq!(overflow.0, u64::from(TICK_NS));
    }

    /// Сброс ищется в сырых кодах: спад больше порога за `window` отсчётов.
    #[test]
    fn reset_is_taken_from_raw_codes() {
        let raw_samples = vec![1000i16, 1000, 0, 0];
        let raw: NumassFrameFast = BTreeMap::from([(0u8, raw_samples.as_slice())]);
        let params = HWResetParams {
            window: 1,
            treshold: 800,
            size: 2,
        };
        let detection = detect_frame(&raw, Some(&params));

        // Спад на отсчёте 1: интервал (1, 3) в координатах кадра.
        assert_eq!(detection.reset, Some((1, 3)));

        let processed = ProcessedFrame::from([(
            0u8,
            ChannelSamples {
                samples: (vec![0.0, 0.0, 0.0, 0.0]).into(),
                delay: 0,
            },
        )]);
        let events = extract_frame(
            &processed,
            &detection,
            &Algorithm::LongDiff {
                reset_detection: params,
            },
            None,
        )
        .unwrap();

        assert!(
            events
                .iter()
                .any(|(_, event)| matches!(event, FrameEvent::Reset { size: 2 })),
            "reset interval comes from raw codes: {events:?}"
        );
    }

    /// След не меняет события. Trapezoid пишет именованную горизонталь порога.
    #[test]
    fn recording_trace_matches_noop_and_keeps_trigger() {
        use crate::debug_trace::DebugTrace;

        let waveform = vec![0i16, 0, 50, 50, 50, 0];
        let frame = BTreeMap::from([(0u8, waveform.as_slice())]);
        let processed = apply_frame(&frame, &[], None).unwrap();
        let algorithm = Algorithm::Trapezoid {
            treshold: 10,
            min_length: 2,
            skip: None,
            reset_detection: HWResetParams {
                window: 2,
                treshold: 800,
                size: 4,
            },
        };

        let silent = extract(&processed, &algorithm).unwrap();
        let mut trace = DebugTrace::default();
        let recorded = extract_frame(
            &processed,
            &FrameDetection::default(),
            &algorithm,
            Some(&mut trace),
        )
        .unwrap();

        assert_eq!(format!("{silent:?}"), format!("{recorded:?}"));
        assert!(!trace.is_empty());
        assert!(
            trace
                .hlines
                .iter()
                .flatten()
                .any(|line| line.name.as_deref() == Some("TRIGGER") && line.y == 10.0)
        );
        assert!(trace.vlines.is_some());
    }

    #[test]
    fn long_diff_trace_records_range_without_changing_events() {
        use crate::debug_trace::{DebugTrace, TraceStyle};

        let waveform = vec![0i16; 16];
        let frame = BTreeMap::from([(0u8, waveform.as_slice())]);
        let mut processed = apply_frame(&frame, &[], None).unwrap();
        let mut widened = processed[&0].samples.to_f32();
        widened[12..].fill(48.0);
        processed.get_mut(&0).unwrap().samples.assign_f32(&widened);
        let algorithm = Algorithm::LongDiff {
            reset_detection: HWResetParams::default(),
        };

        let silent = extract(&processed, &algorithm).unwrap();
        let mut trace = DebugTrace::default();
        let recorded = extract_frame(
            &processed,
            &FrameDetection::default(),
            &algorithm,
            Some(&mut trace),
        )
        .unwrap();

        assert_eq!(format!("{silent:?}"), format!("{recorded:?}"));
        let curves = trace.curves.as_ref().expect("range curves");
        assert_eq!(curves.len(), 2);
        assert!(curves.iter().all(|curve| {
            curve.name.as_deref() == Some("range ch #1")
                && curve.style == Some(TraceStyle::Dashed)
                && curve.channel == Some(0)
        }));
    }
}
