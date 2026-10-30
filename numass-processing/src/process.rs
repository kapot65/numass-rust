//! # Processing
//! This module contains a bunch of built-in processing algorithms
//! (extraction events from waveforms)
//! see [params](crate::process::ProcessParams) for details.
//!

#[cfg(feature = "egui")]
use {
    crate::{
        types::{bin_time, nanosecond, nanoseconds},
        utils::color_for_index,
    },
    egui::Color32,
    egui_plot::{HLine, Line, MarkerShape, PlotUi, Points, VLine},
};

use numass::{NumassMeta, protos::rsb_event};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

use crate::{
    constants::{
        KEV_COEFF_AVERAGE, KEV_COEFF_FIRST_PEAK, KEV_COEFF_LIKHOVID, KEV_COEFF_LONGDIFF,
        KEV_COEFF_MAX, KEV_COEFF_TRAPEZIOD,
    },
    error::PipelineError,
    postprocess::PostProcessParams,
    preprocess::{
        PreprocessParams, ProcessedFrame, ProcessedPoint, StaticPointParams, apply_waveforms_with,
        extract_waveforms,
    },
    types::{FrameEvent, NumassEvent, NumassEvents, NumassFrameFast, NumassWaveformsFast, TICK_NS},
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

/// Стандартизованный кадр и сырые коды АЦП одного триггера.
pub struct FrameIn<'a> {
    pub processed: &'a ProcessedFrame,
    pub raw: &'a NumassFrameFast<'a>,
}

/// Извлечение событий из уже стандартизованного кадра.
pub trait Extract {
    fn extract(
        &self,
        input: &FrameIn<'_>,
        #[cfg(feature = "egui")] ui: &mut Option<&mut PlotUi>,
    ) -> Result<Vec<NumassEvent>, PipelineError>;

    fn to_kev(&self, amplitude: f32, channel: u8) -> Result<f32, PipelineError>;
}

impl Extract for Algorithm {
    fn extract(
        &self,
        input: &FrameIn<'_>,
        #[cfg(feature = "egui")] ui: &mut Option<&mut PlotUi>,
    ) -> Result<Vec<NumassEvent>, PipelineError> {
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
                reset_detection,
            } => extract_trapezoid(
                input,
                *treshold,
                *min_length,
                skip,
                reset_detection,
                #[cfg(feature = "egui")]
                ui,
            ),
            Algorithm::LongDiff { reset_detection } => extract_long_diff(
                input,
                reset_detection,
                #[cfg(feature = "egui")]
                ui,
            ),
            Algorithm::Average {} => extract_average(input),
        }
    }

    fn to_kev(&self, amplitude: f32, channel: u8) -> Result<f32, PipelineError> {
        convert_to_kev(&amplitude, channel, self)
    }
}

/// Built-in processing algorithm.
/// Do not use this function directly without reason, use [process_point](crate::storage::process_point) instead.
pub fn extract_events(
    meta: Option<NumassMeta>,
    point: rsb_event::Point,
    preprocess: &PreprocessParams,
    process: &ProcessParams,
) -> Result<(NumassEvents, StaticPointParams), PipelineError> {
    let meta_params = StaticPointParams::from_point(meta, &point);
    let raw = extract_waveforms(&point);
    let processed = apply_waveforms_with(&raw, &preprocess.steps, Some(&meta_params))?;
    let events = extract_processed(&processed, &raw, process)?;
    Ok((events, meta_params))
}

/// События всех кадров уже предобработанной точки.
///
/// Тот же проход, что [`extract_events`] делает после `apply_waveforms`:
/// [`extract_frame`] и, если `process.convert_to_kev`, перевод амплитуды в кэВ.
/// `processed` и `raw` должны быть одной точкой.
///
/// Первый `Err` останавливает проход по кадрам.
pub fn extract_processed(
    processed: &ProcessedPoint,
    raw: &NumassWaveformsFast<'_>,
    process: &ProcessParams,
) -> Result<NumassEvents, PipelineError> {
    raw.iter()
        .map(|(time, frame)| {
            let mut events = extract_frame(
                &processed[time],
                frame,
                &process.algorithm,
                #[cfg(feature = "egui")]
                &mut None,
            )?;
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

/// События одного кадра. Общие маркеры событий рисует эта обёртка, не тело алгоритма.
pub fn extract_frame(
    processed: &ProcessedFrame,
    raw: &NumassFrameFast<'_>,
    algorithm: &impl Extract,
    #[cfg(feature = "egui")] ui: &mut Option<&mut PlotUi>,
) -> Result<Vec<NumassEvent>, PipelineError> {
    let input = FrameIn { processed, raw };
    let mut events = algorithm.extract(
        &input,
        #[cfg(feature = "egui")]
        ui,
    )?;
    events.sort_by_key(|(pos, _)| *pos);

    #[cfg(feature = "egui")]
    if let Some(ui) = ui {
        draw_process_events(&events, ui);
    }

    Ok(events)
}

/// Built-in keV convertion (according to crate::constants).
/// TODO: make configurable
pub fn convert_to_kev(
    amplitude: &f32,
    ch_id: u8,
    algorithm: &Algorithm,
) -> Result<f32, PipelineError> {
    let calibrated = match algorithm {
        Algorithm::Max {} => KEV_COEFF_MAX.get(ch_id as usize).copied(),
        Algorithm::Likhovid { .. } => KEV_COEFF_LIKHOVID.get(ch_id as usize).copied(),
        Algorithm::FirstPeak { .. } => KEV_COEFF_FIRST_PEAK.get(ch_id as usize).copied(),
        Algorithm::Trapezoid { .. } => KEV_COEFF_TRAPEZIOD.get(ch_id as usize).copied(),
        Algorithm::LongDiff { .. } => KEV_COEFF_LONGDIFF.get(ch_id as usize).copied(),
        Algorithm::Average {} => KEV_COEFF_AVERAGE.get(ch_id as usize).copied(),
    };
    let Some([a, b]) = calibrated else {
        return Err(PipelineError::data(format!(
            "channel {ch_id} is out of the kev calibration (0..=6)"
        )));
    };
    Ok(a * *amplitude + b)
}

/// Каналы, которые есть и в обработанном кадре, и в сырых кодах.
///
/// Кортеж: номер канала, отсчёты `f32`, `delay`, сырой сигнал `i16`.
/// `'a` — время жизни данных кадра, а не короткой ссылки на [`FrameIn`].
fn channels<'a>(input: &FrameIn<'a>) -> Vec<(u8, &'a [f32], usize, &'a [i16])> {
    input
        .processed
        .iter()
        .filter_map(|(channel, samples)| {
            input
                .raw
                .get(channel)
                .map(|raw| (*channel, samples.samples.as_slice(), samples.delay, *raw))
        })
        .collect()
}

fn extract_max(input: &FrameIn<'_>) -> Result<Vec<NumassEvent>, PipelineError> {
    let mut events = vec![];
    for (channel, samples, delay, _) in channels(input) {
        // Канал без отсчётов (например, скрипт вернул пустой канал) — события нет.
        // Сравнение с NaN — Equal: канал с NaN-отсчётами не должен паниковать.
        let Some((index, amplitude)) = samples
            .iter()
            .enumerate()
            .max_by(|first, second| first.1.partial_cmp(second.1).unwrap_or(Ordering::Equal))
        else {
            continue;
        };
        events.push((
            (index + delay) as u16 * TICK_NS,
            FrameEvent::Event {
                channel,
                amplitude: *amplitude,
                size: 1,
            },
        ));
    }
    Ok(events)
}

fn extract_likhovid(
    input: &FrameIn<'_>,
    left: u16,
    right: u16,
) -> Result<Vec<NumassEvent>, PipelineError> {
    let left = left as usize;
    let right = right as usize;
    let mut events = vec![];
    for (channel, samples, delay, _) in channels(input) {
        // Пустой канал — события нет, сравнение с NaN — Equal (см. extract_max).
        let Some((index, _)) = samples
            .iter()
            .enumerate()
            .max_by(|first, second| first.1.partial_cmp(second.1).unwrap_or(Ordering::Equal))
        else {
            continue;
        };
        let start = index.saturating_sub(left);
        let end = std::cmp::min(samples.len(), index + right);
        let crop = &samples[start..end];
        let amplitude = crop.iter().sum::<f32>() / crop.len() as f32;
        events.push((
            (index + delay) as u16 * TICK_NS,
            FrameEvent::Event {
                channel,
                amplitude,
                size: 1,
            },
        ));
    }
    Ok(events)
}

fn extract_first_peak(
    input: &FrameIn<'_>,
    threshold: i16,
    left: u16,
) -> Result<Vec<NumassEvent>, PipelineError> {
    let left = left as usize;
    Ok(channels(input)
        .into_iter()
        .filter_map(|(channel, samples, delay, _)| {
            find_first_peak(samples, threshold as f32).map(|pos| {
                let start = pos.saturating_sub(left);
                let amplitude = samples[start..].iter().sum::<f32>() / 50.0;
                (
                    (pos + delay) as u16 * TICK_NS,
                    FrameEvent::Event {
                        channel,
                        amplitude,
                        size: 1,
                    },
                )
            })
        })
        .collect())
}

fn extract_trapezoid(
    input: &FrameIn<'_>,
    treshold: i16,
    min_length: u16,
    skip: &Option<SkipOption>,
    reset_detection: &HWResetParams,
    #[cfg(feature = "egui")] ui: &mut Option<&mut PlotUi>,
) -> Result<Vec<NumassEvent>, PipelineError> {
    let min_length = min_length as usize;
    let threshold = treshold as f32;
    let reset = detect_reset(input.raw, reset_detection);
    let mut bad_frame = reset.is_some();

    #[cfg(feature = "egui")]
    if let Some(ui) = ui {
        ui.hline(HLine::new("TRIGGER".to_string(), treshold as f64).color(Color32::WHITE));
    }

    let mut events = Vec::new();
    for (channel, samples, delay, raw) in channels(input) {
        if channel == 1
            && let Some((idx, _)) = raw.iter().enumerate().find(|(_, value)| **value == 8189)
        {
            bad_frame = true;
            events.push(overflow_event(channel, idx, raw.len(), reset));
        }
        if channel == 5
            && let Some((idx, _)) = raw.iter().enumerate().find(|(_, value)| **value == 8081)
        {
            bad_frame = true;
            events.push(overflow_event(channel, idx, raw.len(), reset));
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

                if event_end - index >= min_length {
                    events.push((
                        (index + delay) as u16 * TICK_NS,
                        FrameEvent::Event {
                            channel,
                            amplitude: energy / delay as f32,
                            size: (event_end - index) as u16,
                        },
                    ));
                }
                index = event_end;
                continue;
            }
            index += 1;
        }
    }

    if let Some((reset_start, reset_end)) = reset {
        events.push((
            reset_start as u16 * TICK_NS,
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
        idx as u16 * TICK_NS,
        FrameEvent::Overflow {
            channel,
            size: end.abs_diff(idx) as u16,
        },
    )
}

fn extract_long_diff(
    input: &FrameIn<'_>,
    reset_detection: &HWResetParams,
    #[cfg(feature = "egui")] ui: &mut Option<&mut PlotUi>,
) -> Result<Vec<NumassEvent>, PipelineError> {
    const WINDOW: usize = 12;
    let reset = detect_reset(input.raw, reset_detection);
    let mut events = Vec::new();
    if reset.is_none() {
        for (channel, samples, _, _) in channels(input) {
            // Голова и хвост срезом по WINDOW отсчётов: короче некуда — ошибка
            // данных (сломанная точка или скрипт, укоротивший кадр).
            if samples.len() < WINDOW {
                return Err(PipelineError::data(format!(
                    "channel {channel}: frame has {} samples, LongDiff needs at least {WINDOW}",
                    samples.len()
                )));
            }
            let last_idx = samples.len();
            let head = samples[..WINDOW].iter().sum::<f32>() / WINDOW as f32;
            let tail = samples[last_idx - WINDOW..last_idx].iter().sum::<f32>() / WINDOW as f32;

            #[cfg(feature = "egui")]
            if let Some(ui) = ui {
                let x_end = bin_time(last_idx).get::<nanosecond>();
                let name = format!("range ch #{}", channel + 1);
                ui.line(
                    Line::new(name.clone(), vec![[0.0, head as f64], [x_end, head as f64]])
                        .color(color_for_index(channel as usize))
                        .style(egui_plot::LineStyle::Dashed { length: 10.0 }),
                );
                ui.line(
                    Line::new(name, vec![[0.0, tail as f64], [x_end, tail as f64]])
                        .color(color_for_index(channel as usize))
                        .style(egui_plot::LineStyle::Dashed { length: 10.0 }),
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
        }
    }

    if let Some((reset_start, reset_end)) = reset {
        events.push((
            reset_start as u16 * TICK_NS,
            FrameEvent::Reset {
                size: (reset_end - reset_start) as u16,
            },
        ));
    }
    Ok(events)
}

fn extract_average(input: &FrameIn<'_>) -> Result<Vec<NumassEvent>, PipelineError> {
    Ok(channels(input)
        .into_iter()
        // Пустой канал (скрипт вернул пустой кадр) — события нет: среднее
        // вырождается в NaN и было бы отброшено гистограммой всё равно.
        .filter(|(_, samples, ..)| !samples.is_empty())
        .map(|(channel, samples, _, _)| {
            let amplitude = samples.iter().sum::<f32>() / samples.len() as f32;
            (
                0,
                FrameEvent::Event {
                    channel,
                    amplitude,
                    size: samples.len() as u16,
                },
            )
        })
        .collect())
}

fn detect_reset(frame: &NumassFrameFast, params: &HWResetParams) -> Option<(usize, usize)> {
    let HWResetParams {
        window,
        treshold,
        size,
    } = params;

    let window = *window as usize;
    let size = *size as usize;

    let mut reset: Option<(usize, usize)> = None;
    frame.iter().for_each(|(_, waveform)| {
        // Скрипт может укоротить кадр: если окно поиска не влезает в
        // осциллограмму, не ищем в ней сбой (иначе underflow в `len - window`).
        if waveform.len() <= window {
            return;
        }
        for i in 0..(waveform.len() - window) {
            if waveform[i] - waveform[i + window] > *treshold {
                if let Some(reset_last) = reset {
                    reset = Some((i.min(reset_last.0), (i + size).max(reset_last.1)));
                } else {
                    reset = Some((i, i + size))
                }
                break;
            }
        }
    });
    reset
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

#[cfg(feature = "egui")]
/// Конец события: позиция (нс) плюс длина в отсчётах АЦП (бин → время).
fn event_end(pos: u16, size: u16) -> f64 {
    (nanoseconds(pos as f64) + bin_time(size as usize)).get::<nanosecond>()
}

#[cfg(feature = "egui")]
fn draw_process_events(events: &[NumassEvent], ui: &mut PlotUi) {
    for (pos, event) in events.iter() {
        match event {
            FrameEvent::Event {
                channel,
                amplitude,
                size,
            } => {
                // Имя по каналу, не по индексу события: записи легенды одного канала
                // сливаются в один переключатель, который можно спрятать по умолчанию.
                let name = format!("ev ch #{}", channel + 1);
                let color = color_for_index(*channel as usize);
                ui.vline(VLine::new(name.clone(), *pos as f64).color(color));
                ui.vline(VLine::new(name.clone(), event_end(*pos, *size)).color(color));
                ui.points(
                    Points::new(name, vec![[*pos as f64, *amplitude as f64]])
                        .color(color)
                        .shape(MarkerShape::Diamond)
                        .filled(false)
                        .radius(10.0_f32),
                );
            }
            FrameEvent::Reset { size } => {
                ui.vline(VLine::new("RESET", *pos as f64).color(Color32::WHITE));
                ui.vline(VLine::new("RESET", event_end(*pos, *size)).color(Color32::WHITE));
            }
            FrameEvent::Overflow { channel, size } => {
                let color = color_for_index(*channel as usize);
                let style = egui_plot::LineStyle::Dashed { length: 10.0 };
                let name = format!("overflow ch #{}", channel + 1);
                ui.vline(
                    VLine::new(name.clone(), *pos as f64)
                        .color(color)
                        .style(style),
                );
                ui.vline(
                    VLine::new(name, event_end(*pos, *size))
                        .color(color)
                        .style(style),
                );
            }
            FrameEvent::Frame { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::error::PipelineError;
    use crate::preprocess::{ChannelSamples, PreprocessStep, apply_frame};
    use crate::process::{
        Algorithm, HWResetParams, ProcessParams, convert_to_kev, extract_frame, extract_processed,
    };
    use crate::types::{FrameEvent, TICK_NS};

    #[test]
    fn average_reads_mean_of_standardized_frame() {
        let samples = vec![0.0f32, 0.0, 20.0, 0.0];
        let processed =
            BTreeMap::from([(0u8, crate::preprocess::ChannelSamples { samples, delay: 0 })]);
        let raw_samples = [0i16; 4];
        let raw = BTreeMap::from([(0u8, raw_samples.as_slice())]);

        let events = extract_frame(
            &processed,
            &raw,
            &Algorithm::Average {},
            #[cfg(feature = "egui")]
            &mut None,
        )
        .unwrap();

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
        let processed = BTreeMap::from([(
            10u64,
            BTreeMap::from([(
                0u8,
                ChannelSamples {
                    samples: vec![1.0, 4.0, 2.0],
                    delay: 1,
                },
            )]),
        )]);
        let raw_samples = [0i16; 4];
        let raw = BTreeMap::from([(10u64, BTreeMap::from([(0u8, raw_samples.as_slice())]))]);
        let algorithm = Algorithm::Max {};

        let events = extract_processed(
            &processed,
            &raw,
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

        let events = extract_processed(
            &processed,
            &raw,
            &ProcessParams {
                algorithm: algorithm.clone(),
                convert_to_kev: true,
            },
        )
        .unwrap();
        match &events[&10][0] {
            (_, FrameEvent::Event { amplitude, .. }) => {
                assert_eq!(*amplitude, convert_to_kev(&4.0, 0, &algorithm).unwrap());
            }
            other => panic!("expected max event, got {other:?}"),
        }
    }

    /// События канала вне калибровки (0..=6) не паникуют, а дают ошибку данных.
    #[test]
    fn kev_of_unknown_channel_is_data_error() {
        let processed = BTreeMap::from([(
            0u64,
            BTreeMap::from([(
                9u8,
                ChannelSamples {
                    samples: vec![1.0],
                    delay: 0,
                },
            )]),
        )]);
        let raw = BTreeMap::from([(0u64, BTreeMap::from([(9u8, [0i16].as_slice())]))]);

        let events = extract_processed(
            &processed,
            &raw,
            &ProcessParams {
                algorithm: Algorithm::Max {},
                convert_to_kev: true,
            },
        );
        let err = events.expect_err("unknown channel must fail");
        assert!(matches!(err, PipelineError::Data(_)), "{err}");
    }

    /// Кадр короче окна LongDiff (12 отсчётов) — ошибка данных, не паника.
    #[test]
    fn long_diff_on_short_frame_is_data_error() {
        let samples = vec![0.0f32; 8];
        let processed = BTreeMap::from([(0u8, ChannelSamples { samples, delay: 0 })]);
        let raw = BTreeMap::from([(0u8, [0i16; 8].as_slice())]);

        let events = extract_frame(
            &processed,
            &raw,
            &Algorithm::LongDiff {
                reset_detection: HWResetParams::default(),
            },
            #[cfg(feature = "egui")]
            &mut None,
        );
        let err = events.expect_err("short frame must fail");
        assert!(matches!(err, PipelineError::Data(_)), "{err}");
    }

    /// Канал без отсчётов (скрипт вернул пустой канал) — событие нет, не паника.
    #[test]
    fn empty_channel_yields_no_event() {
        let processed = BTreeMap::from([
            (
                0u8,
                ChannelSamples {
                    samples: Vec::new(),
                    delay: 0,
                },
            ),
            (
                1u8,
                ChannelSamples {
                    samples: vec![4.0],
                    delay: 0,
                },
            ),
        ]);
        let raw = BTreeMap::from([(0u8, [0i16; 2].as_slice()), (1u8, [0i16; 2].as_slice())]);

        let events = extract_frame(
            &processed,
            &raw,
            &Algorithm::Max {},
            #[cfg(feature = "egui")]
            &mut None,
        )
        .unwrap();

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
        )
        .unwrap();

        let events = extract_frame(
            &processed,
            &frame,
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
            #[cfg(feature = "egui")]
            &mut None,
        )
        .unwrap();

        let (pos, event) = events
            .iter()
            .find(|(_, event)| matches!(event, FrameEvent::Event { .. }))
            .unwrap();
        // позиция события — в наносекундах: (индекс + задержка) * TICK_NS
        assert_eq!(*pos, (1 + 1 + 1 + 1) * TICK_NS);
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
}
