//! # Postprocessing
//! This module contains built-in postrpocessing
//! (additional processing for events already extracted from waveforms)
//! see [params](crate::postprocess::PostProcessParams) for details.
//!

use serde::{Deserialize, Serialize};

use std::collections::HashSet;

use crate::{
    constants::DETECTOR_BORDERS,
    debug_trace::{
        DebugTrace, TraceCurve, TraceMarker, TraceMarkers, TraceStyle, channel_color,
        trace_postprocess_events,
    },
    error::NumassError,
    preprocess::{CUTOFF_BIN_SIZE, StaticPointParams},
    types::{FrameEvent, NumassEvent, NumassEvents, time_ns},
};

/// Игнорируемые каналы (1–7, нумерация как на детекторе).
#[cfg_attr(feature = "stubgen", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[cfg_attr(
    feature = "python",
    pyo3::pyclass(eq, module = "numass_processing", get_all, set_all, from_py_object)
)]
#[derive(PartialEq, Clone, Copy, Debug, Serialize, Deserialize, Hash, Default)]
pub struct ChannelIgnore {
    pub ch1: bool,
    pub ch2: bool,
    pub ch3: bool,
    pub ch4: bool,
    pub ch5: bool,
    pub ch6: bool,
    pub ch7: bool,
}

impl From<ChannelIgnore> for [bool; 7] {
    fn from(value: ChannelIgnore) -> Self {
        [
            value.ch1, value.ch2, value.ch3, value.ch4, value.ch5, value.ch6, value.ch7,
        ]
    }
}

impl From<[bool; 7]> for ChannelIgnore {
    fn from(value: [bool; 7]) -> Self {
        ChannelIgnore {
            ch1: value[0],
            ch2: value[1],
            ch3: value[2],
            ch4: value[3],
            ch5: value[4],
            ch6: value[5],
            ch7: value[6],
        }
    }
}

#[repr(C)]
/// Postprocessing params.
#[cfg_attr(feature = "stubgen", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[cfg_attr(
    feature = "python",
    pyo3::pyclass(eq, module = "numass_processing", get_all, set_all, from_py_object)
)]
#[derive(PartialEq, Clone, Copy, Debug, Serialize, Deserialize, Hash, Default)]
pub struct PostProcessParams {
    /// remove events inside [bad_blocks](crate::preprocess::StaticPointParams::bad_blocks) timestamps
    pub cut_bad_blocks: bool,
    /// Порог слияния соседних кадров: если расстояние между кадрами меньше
    /// (в наносекундах), их события объединяются в один кадр.
    ///
    /// Тип — целое число, а не [`Time`](crate::types::Time): поле уходит в
    /// pyo3-биндинги и query-string REST без изменений wire-формата.
    pub merge_frames: Option<u16>,
    pub merge_splits_first: bool,
    pub merge_close_events: bool,
    pub ignore_borders: bool,

    /// ignore channels with index in this array set to true. Default is false for all channels.
    pub ignore_channels: ChannelIgnore,
}

fn ignore_channels(ignore_channels: &[bool; 7], amplitudes: &mut NumassEvents) {
    if *ignore_channels != [false; 7] {
        amplitudes.iter_mut().for_each(|(_, events)| {
            events.retain(|(_, event)| match event {
                FrameEvent::Event { channel, .. } => {
                    // Канал вне детекторной сетки (0..=6) не известен списку:
                    // не игнорируем, а сохраняем событие.
                    !ignore_channels
                        .get(*channel as usize)
                        .copied()
                        .unwrap_or(false)
                }
                _ => true,
            });
        });
    }
}

/// combine proccesed events into "frames" bigger length
fn merge_close_frames(
    mut amplitudes: NumassEvents,
    merge_len: u16,
    static_params: &StaticPointParams,
) -> Result<NumassEvents, NumassError> {
    // Нечего сливать: без раннего выхода вычитание `len - 1` вылетает в underflow.
    if amplitudes.len() < 2 {
        return Ok(amplitudes);
    }

    let frame_len = time_ns(static_params.frame_len) as i64;
    let mut amplitudes = amplitudes.iter_mut().collect::<Vec<_>>();

    let mut idx = amplitudes.len() - 1;
    let mut to_remove = Vec::new(); // collect indices to remove to avoid borrowing issues

    while idx > 0 {
        let frames_delta = amplitudes[idx].0 - amplitudes[idx - 1].0;
        if frames_delta < u64::from(merge_len) {
            // Смещение может уйти в минус (дельта меньше длины кадра — обычный
            // случай для слипания): считаем в i128 и переносим в `u64` с проверкой.
            let frame_offset = frames_delta as i128 - frame_len as i128;

            let amplitudes_2 = amplitudes[idx].1.clone(); // clone to avoid borrowing issues
            let shifted = amplitudes_2
                .into_iter()
                .map(|(offset, event)| {
                    let shifted = offset as i128 + frame_offset;
                    u64::try_from(shifted)
                        .map(|shifted| (shifted, event))
                        .map_err(|_| {
                            NumassError::data(format!(
                                "merge frames: shifted position {shifted} ns does not fit u64"
                            ))
                        })
                })
                .collect::<Result<Vec<_>, _>>()?;
            amplitudes[idx - 1].1.extend(shifted);

            to_remove.push(idx);
        }
        idx -= 1;
    }

    let merged = amplitudes
        .iter()
        .enumerate()
        .filter_map(|(idx, (offset, frame))| {
            if to_remove.contains(&idx) {
                None
            } else {
                Some((**offset, frame.to_vec()))
            }
        })
        .collect::<NumassEvents>();
    Ok(merged)
}

/// Built-in postprocessing algorithm.
pub fn post_process(
    process_result: (NumassEvents, StaticPointParams),
    params: &PostProcessParams,
) -> Result<(NumassEvents, StaticPointParams), NumassError> {
    let (mut amplitudes, preprocess_params) = process_result;

    if let Some(frame_len) = params.merge_frames {
        amplitudes = merge_close_frames(amplitudes, frame_len, &preprocess_params)?;
    }

    if params.cut_bad_blocks {
        amplitudes.retain(|timestamp, _| {
            let curr_block = (*timestamp / CUTOFF_BIN_SIZE) as usize;
            !preprocess_params.bad_blocks.contains(&curr_block)
        });
    }

    if params.merge_close_events {
        // Первый `Err` останавливает сборку: кадры дальше не обрабатываются.
        amplitudes = amplitudes
            .into_iter()
            .map(|(time, events)| Ok((time, post_process_frame(events, params, None)?)))
            .collect::<Result<NumassEvents, NumassError>>()?;
    }

    ignore_channels(&params.ignore_channels.into(), &mut amplitudes);

    Ok((amplitudes, preprocess_params))
}

fn is_neighbour(ch_1: u8, ch_2: u8) -> bool {
    if ch_1 == ch_2 {
        return true;
    }

    if ch_1 == 5 || ch_2 == 5 {
        return true;
    }

    let border = if ch_1 < ch_2 {
        [ch_1, ch_2]
    } else {
        [ch_2, ch_1]
    };

    DETECTOR_BORDERS.contains(&border)
}

fn merge_splits(mut events: Vec<NumassEvent>, trace: Option<&mut DebugTrace>) -> Vec<NumassEvent> {
    // Пары слияния нужны только следу: без него не копим.
    let mut merges = Vec::new();
    let record = trace.is_some();

    let mut to_remove = vec![];

    let mut idx = 0;
    while idx < events.len() {
        if to_remove.contains(&idx) {
            idx += 1;
            continue;
        }

        if let (
            offset,
            FrameEvent::Event {
                channel,
                mut amplitude,
                size: _,
            },
        ) = events[idx]
        {
            if channel == 5 {
                let mut idx_past = idx as isize - 1;
                while idx_past >= 0 && events[idx_past as usize].0.abs_diff(offset) < 200 {
                    if let (
                        _offset_past,
                        FrameEvent::Event {
                            channel: channel_past,
                            amplitude: amplitude_past,
                            ..
                        },
                    ) = events[idx_past as usize]
                    {
                        amplitude += amplitude_past;
                        to_remove.push(idx_past as usize);
                        if record {
                            merges.push((idx, (channel_past, _offset_past, amplitude_past)));
                        }
                    }
                    idx_past -= 1;
                }

                if idx != events.len() - 1 {
                    let mut idx_next = idx + 1;
                    while idx_next < events.len() && events[idx_next].0.abs_diff(offset) < 200 {
                        if let (
                            _offset_next,
                            FrameEvent::Event {
                                channel: channel_next,
                                amplitude: amplitude_next,
                                ..
                            },
                        ) = events[idx_next]
                        {
                            amplitude += amplitude_next;
                            to_remove.push(idx_next);
                            if record {
                                merges.push((idx, (channel_next, _offset_next, amplitude_next)));
                            }
                        }
                        idx_next += 1;
                    }
                }
            }

            events[idx] = (
                offset,
                FrameEvent::Event {
                    channel,
                    amplitude,
                    size: 0,
                },
            );
        }

        idx += 1;
    }

    if let Some(trace) = trace {
        for (idx, (channel2, pos2, amplitude2)) in merges {
            if let (pos1, FrameEvent::Event { amplitude, .. }) = events[idx] {
                trace.curve(
                    TraceCurve::new(vec![
                        [pos1 as f64, amplitude as f64],
                        [pos2 as f64, amplitude2 as f64],
                    ])
                    .channel(channel2)
                    .style(TraceStyle::Dotted)
                    .color(channel_color(channel2 as usize)),
                );
            }
        }
    }

    to_remove.sort();
    to_remove.iter().rev().for_each(|&idx| {
        if idx < events.len() {
            // TODO: find solution
            events.remove(idx);
        }
    });

    events
}

pub fn post_process_frame(
    mut events: Vec<NumassEvent>,
    params: &PostProcessParams,
    mut trace: Option<&mut DebugTrace>,
) -> Result<Vec<NumassEvent>, NumassError> {
    if !params.merge_close_events {
        if let Some(trace) = trace {
            trace_postprocess_events(&events, trace);
        }
        return Ok(events);
    }

    // Пустой кадр: без раннего выхода вычитание `len - 1` уходит в underflow.
    if events.is_empty() {
        return Ok(events);
    }

    if params.merge_splits_first {
        events = merge_splits(events, trace.as_deref_mut());
    }

    // Пары слияния нужны только следу: без него не копим.
    let mut merges = Vec::new();
    let record = trace.is_some();

    let mut idx = 0;
    while idx < events.len() {
        if let (
            offset,
            FrameEvent::Event {
                channel,
                mut amplitude,
                size,
            },
        ) = events[idx]
        {
            let mut idx_next = events.len() - 1;
            while idx_next > idx {
                if let (
                    _pos2,
                    FrameEvent::Event {
                        channel: channel_next,
                        amplitude: amplitude_next,
                        ..
                    },
                ) = events[idx_next]
                    && (params.ignore_borders || is_neighbour(channel, channel_next))
                {
                    if record {
                        merges.push((idx, (channel_next, _pos2, amplitude_next)));
                    }

                    amplitude += amplitude_next;
                    events.remove(idx_next);
                }
                idx_next -= 1;
            }
            events[idx] = (
                offset,
                FrameEvent::Event {
                    channel,
                    amplitude,
                    size,
                },
            );
        }
        idx += 1;
    }

    if let Some(trace) = trace.as_mut() {
        let merged_idxs = merges.iter().map(|(idx, _)| *idx).collect::<HashSet<_>>();
        for idx in merged_idxs {
            if let (
                pos,
                FrameEvent::Event {
                    channel, amplitude, ..
                },
            ) = events[idx]
            {
                let name = format!("merged ch #{}", channel + 1);
                trace.markers(
                    TraceMarkers::new(vec![[pos as f64, amplitude as f64]])
                        .named(name)
                        .channel(channel)
                        .shape(TraceMarker::Circle)
                        .filled(false)
                        .color(channel_color(channel as usize)),
                );
            }
        }

        for (idx, (channel2, pos2, amplitude2)) in merges {
            if let (pos1, FrameEvent::Event { amplitude, .. }) = events[idx] {
                trace.curve(
                    TraceCurve::new(vec![
                        [pos1 as f64, amplitude as f64],
                        [pos2 as f64, amplitude2 as f64],
                    ])
                    .channel(channel2)
                    .style(TraceStyle::Dotted)
                    .color(channel_color(channel2 as usize)),
                );
            }
        }

        trace_postprocess_events(&events, trace);
    }

    Ok(events)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{PostProcessParams, merge_close_frames, post_process_frame};
    use crate::debug_trace::{DebugTrace, TraceStyle};
    use crate::preprocess::StaticPointParams;
    use crate::types::FrameEvent;

    fn event(pos: u64, channel: u8, amplitude: f32) -> (u64, FrameEvent) {
        (
            pos,
            FrameEvent::Event {
                channel,
                amplitude,
                size: 1,
            },
        )
    }

    fn static_params(frame_len_bins: usize) -> StaticPointParams {
        use crate::types::{Time, bin_time, second};

        StaticPointParams {
            hv: 16e3,
            start_time: chrono::DateTime::from_timestamp(0, 0).unwrap().naive_utc(),
            acquisition_time: Time::new::<second>(30.0),
            frame_len: bin_time(frame_len_bins),
            bad_blocks: std::collections::BTreeSet::new(),
        }
    }

    /// Соседние кадры сливаются: ключ — первого, позиция сдвигается на
    /// `delta - frame_len`.
    #[test]
    fn merge_close_frames_keeps_first_key_and_shifts_positions() {
        let events = BTreeMap::from([
            (1_000u64, vec![event(0, 0, 1.0)]),
            (1_064u64, vec![event(8, 1, 2.0)]),
        ]);

        let merged = merge_close_frames(events, 100, &static_params(8)).unwrap();

        assert_eq!(merged.len(), 1);
        assert_eq!(merged[&1_000].len(), 2);
        assert_eq!(merged[&1_000][1].0, 8);
    }

    /// Расстояние не меньше порога — кадры остаются раздельными.
    #[test]
    fn merge_close_frames_respects_threshold() {
        let events = BTreeMap::from([
            (1_000u64, vec![event(0, 0, 1.0)]),
            (1_128u64, vec![event(8, 1, 2.0)]),
        ]);

        let merged = merge_close_frames(events, 100, &static_params(8)).unwrap();

        assert_eq!(merged.len(), 2);
    }

    /// Сплит в самом начале кадра: `idx - 1` не должен уходить в underflow.
    #[test]
    fn split_merge_handles_event_at_frame_start() {
        let events = vec![event(0, 5, 7.0), event(8, 0, 3.0)];
        let params = PostProcessParams {
            merge_close_events: true,
            merge_splits_first: true,
            ..PostProcessParams::default()
        };

        let merged = post_process_frame(events, &params, None).unwrap();

        // канал 6 (внутренний 5) суммирует соседа и остаётся в начале кадра
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].0, 0);
        let FrameEvent::Event {
            channel,
            amplitude,
            size,
        } = merged[0].1
        else {
            panic!("split merge must keep an event");
        };
        assert_eq!(channel, 5);
        assert_eq!(amplitude, 10.0);
        assert_eq!(size, 0);
    }

    /// Позиция — `u64`: слияние не заворачивает события за 65 535 нс.
    #[test]
    fn events_beyond_u16_keep_their_position() {
        let events = vec![event(70_000, 0, 10.0), event(70_008, 1, 4.0)];
        let params = PostProcessParams {
            merge_close_events: true,
            ignore_borders: true,
            ..PostProcessParams::default()
        };

        let merged = post_process_frame(events, &params, None).unwrap();

        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].0, 70_000);
    }

    /// След не меняет слияние. Связка пишется только в записывающий след.
    #[test]
    fn merge_link_is_recorded_only_when_traced() {
        let events = vec![event(0, 0, 10.0), event(8, 1, 4.0)];
        let params = PostProcessParams {
            merge_close_events: true,
            ignore_borders: true,
            ..PostProcessParams::default()
        };

        let silent = post_process_frame(events.clone(), &params, None).unwrap();
        let mut trace = DebugTrace::default();
        let recorded = post_process_frame(events, &params, Some(&mut trace)).unwrap();

        assert_eq!(format!("{silent:?}"), format!("{recorded:?}"));
        assert_eq!(silent.len(), 1);
        let curves = trace.curves.as_ref().expect("merge link");
        assert_eq!(curves.len(), 1);
        assert_eq!(curves[0].style, Some(TraceStyle::Dotted));
        assert_eq!(curves[0].points.len(), 2);
    }
}
