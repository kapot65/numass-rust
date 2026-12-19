//! # Postprocessing
//! Built-in postprocessing: additional processing for events already extracted
//! from waveforms.
//!
//! [`PostProcessParams`] is an ordered list of [`PostProcessStep`]. Steps run
//! left to right over the whole point; an empty list is a no-op, repeated steps
//! and several filtering steps are allowed, and the first error stops the chain.
//! The order is part of the configuration: filtering before or after
//! [`PostProcessStep::MergeEvents`] changes the result.
//!
//! Events keep their hardware frame key and frame-relative position. Merges
//! never cross frame boundaries, even if two events coincide in physical time.
//!
//! [`PostProcessStep::LegacySplitMerge`] and
//! [`MergeChannelRule::LegacyTopology`] describe the old detector layout.
//! They stay explicitly named legacy operations.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    constants::DETECTOR_BORDERS,
    debug_trace::{DebugTrace, trace_merge, trace_postprocess_events},
    error::NumassError,
    preprocess::{CUTOFF_BIN_SIZE, StaticPointParams},
    types::{FrameEvent, NumassEvent, NumassEvents},
};

/// Legacy split merge: the special channel of the old detector (channel 6 in
/// the UI), written as the zero-based internal ID.
const LEGACY_SPLIT_CHANNEL: u8 = 5;
/// Legacy split merge: strictly smaller than this distance, in nanoseconds.
const LEGACY_SPLIT_WINDOW_NS: u64 = 200;

/// Which channel pairs [`PostProcessStep::MergeEvents`] may sum together.
#[repr(C)]
#[cfg_attr(feature = "stubgen", pyo3_stub_gen::derive::gen_stub_pyclass_enum)]
#[cfg_attr(
    feature = "python",
    pyo3::pyclass(eq, module = "numass_processing", from_py_object)
)]
#[derive(PartialEq, Eq, Clone, Copy, Debug, Serialize, Deserialize, Hash)]
pub enum MergeChannelRule {
    /// Same channel, the legacy special channel 5, or a pair from
    /// [`DETECTOR_BORDERS`].
    LegacyTopology,
    /// Any pair of channels; replaces the old `ignore borders` flag.
    AllChannels,
}

/// One ordered postprocessing step.
///
/// Data-less variants are empty structs: PyO3 does not accept a unit variant
/// in a complex enum. In JSON they are objects, e.g. `{"DropBadBlocks":{}}`.
#[cfg_attr(
    feature = "stubgen",
    pyo3_stub_gen::derive::gen_stub_pyclass_complex_enum
)]
#[cfg_attr(
    feature = "python",
    pyo3::pyclass(eq, module = "numass_processing", from_py_object)
)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PostProcessStep {
    /// Drop frames assigned to blocks marked bad during preprocessing.
    DropBadBlocks {},
    /// Drop `Event` records of the listed zero-based channels.
    DropChannels { channels: Vec<u8> },
    /// Drop `Event` records with amplitude below `threshold`.
    SuppressBelowAmplitude { threshold: f32 },
    /// Old-detector split merge around channel 6 (internal channel 5).
    LegacySplitMerge {},
    /// Sum eligible events within each frame.
    MergeEvents { channel_rule: MergeChannelRule },
}

impl PostProcessStep {
    /// English name used in UI titles, validation and error messages.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::DropBadBlocks {} => "drop bad blocks",
            Self::DropChannels { .. } => "drop channels",
            Self::SuppressBelowAmplitude { .. } => "zero suppression",
            Self::LegacySplitMerge {} => "legacy split merge",
            Self::MergeEvents { .. } => "merge events",
        }
    }

    /// Step needs metadata not available to the single-frame entry point.
    #[must_use]
    pub fn is_point_wide(&self) -> bool {
        matches!(self, Self::DropBadBlocks {})
    }
}

/// Ordered postprocessing steps. An empty list is a no-op.
#[cfg_attr(feature = "stubgen", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[cfg_attr(
    feature = "python",
    pyo3::pyclass(eq, module = "numass_processing", get_all, set_all, from_py_object)
)]
#[derive(PartialEq, Clone, Debug, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct PostProcessParams {
    pub steps: Vec<PostProcessStep>,
}

impl PostProcessParams {
    pub fn empty() -> Self {
        Self { steps: Vec::new() }
    }

    /// Whether `step` is present exactly as given.
    #[must_use]
    pub fn contains(&self, step: &PostProcessStep) -> bool {
        self.steps.contains(step)
    }
}

/// Built-in whole-point postprocessing.
///
/// Takes the extraction result and returns the same point parameters with the
/// processed events.
pub fn post_process(
    (events, params): (NumassEvents, StaticPointParams),
    postprocess: &PostProcessParams,
) -> Result<(NumassEvents, StaticPointParams), NumassError> {
    let events = run_steps(events, postprocess, &params, None)?;
    Ok((events, params))
}

/// Like [`post_process`], appending frame-relative merge connectors only for
/// frames with merges. Dropped frames contribute no connectors.
pub fn post_process_with_frame_traces(
    (events, params): (NumassEvents, StaticPointParams),
    postprocess: &PostProcessParams,
    traces: &mut BTreeMap<u64, DebugTrace>,
) -> Result<(NumassEvents, StaticPointParams), NumassError> {
    let mut capture = MergeCapture::default();
    let events = run_steps(events, postprocess, &params, Some(&mut capture))?;
    for (key, links) in capture.links {
        let trace = traces.entry(key).or_default();
        for link in links {
            link.draw(trace);
        }
    }
    Ok((events, params))
}

/// Postprocess a single hardware frame and optionally trace both merge
/// connectors and final markers. `DropBadBlocks` requires point metadata
/// and returns an error here.
pub fn post_process_frame(
    mut events: Vec<NumassEvent>,
    params: &PostProcessParams,
    trace: Option<&mut DebugTrace>,
) -> Result<Vec<NumassEvent>, NumassError> {
    validate_steps(&params.steps)?;

    let mut capture = trace.as_ref().map(|_| MergeCapture::default());

    for step in &params.steps {
        apply_frame_step(0, &mut events, step, capture.as_mut())?;
    }

    if let (Some(trace), Some(capture)) = (trace, capture) {
        for link in capture.links.into_values().flatten() {
            link.draw(trace);
        }
        trace_postprocess_events(&events, trace);
    }

    Ok(events)
}

fn run_steps(
    mut events: NumassEvents,
    params: &PostProcessParams,
    static_params: &StaticPointParams,
    mut capture: Option<&mut MergeCapture>,
) -> Result<NumassEvents, NumassError> {
    validate_steps(&params.steps)?;
    for step in &params.steps {
        if let PostProcessStep::DropBadBlocks {} = step {
            events.retain(|key, _| !is_bad_block(*key, static_params));
            if let Some(capture) = &mut capture {
                capture.links.retain(|key, _| events.contains_key(key));
            }
        } else {
            for (&key, records) in &mut events {
                apply_frame_step(key, records, step, capture.as_deref_mut())?;
            }
        }
    }
    Ok(events)
}

/// Rejects invalid step parameters before any data is touched.
///
/// Validation runs in both entry points, so a bad configuration fails
/// even on an empty point.
fn validate_steps(steps: &[PostProcessStep]) -> Result<(), NumassError> {
    for step in steps {
        if let PostProcessStep::SuppressBelowAmplitude { threshold } = step
            && !threshold.is_finite()
        {
            return Err(NumassError::data(format!(
                "zero suppression: threshold {threshold} is not finite"
            )));
        }
    }
    Ok(())
}

fn apply_frame_step(
    key: u64,
    records: &mut Vec<NumassEvent>,
    step: &PostProcessStep,
    capture: Option<&mut MergeCapture>,
) -> Result<(), NumassError> {
    match step {
        PostProcessStep::DropChannels { channels } => drop_channels(records, channels),
        PostProcessStep::SuppressBelowAmplitude { threshold } => {
            suppress_below_amplitude(records, *threshold)?;
        }
        PostProcessStep::LegacySplitMerge {} => legacy_split_merge(key, records, capture),
        PostProcessStep::MergeEvents { channel_rule } => {
            merge_events(key, records, *channel_rule, capture)
        }
        PostProcessStep::DropBadBlocks {} => {
            return Err(NumassError::data(format!(
                "postprocess: \"{}\" needs the whole point and cannot be applied to one frame",
                step.name()
            )));
        }
    }
    Ok(())
}

/// Block membership uses the original frame key, not an event position.
/// The list is precomputed during preprocessing (after optional timestamp
/// repair); this step never recomputes it.
fn is_bad_block(key: u64, static_params: &StaticPointParams) -> bool {
    usize::try_from(key / CUTOFF_BIN_SIZE)
        .is_ok_and(|block| static_params.bad_blocks.contains(&block))
}

fn drop_channels(records: &mut Vec<NumassEvent>, channels: &[u8]) {
    records.retain(|(_, event)| match event {
        FrameEvent::Event { channel, .. } => !channels.contains(channel),
        _ => true,
    });
}

fn suppress_below_amplitude(
    records: &mut Vec<NumassEvent>,
    threshold: f32,
) -> Result<(), NumassError> {
    let mut kept = Vec::with_capacity(records.len());
    for (position, event) in records.drain(..) {
        if let FrameEvent::Event { amplitude, .. } = &event {
            if !amplitude.is_finite() {
                return Err(NumassError::data(format!(
                    "zero suppression: non-finite amplitude {amplitude} at {position} ns"
                )));
            }
            if *amplitude < threshold {
                continue;
            }
        }
        kept.push((position, event));
    }
    *records = kept;
    Ok(())
}

/// Old-detector split merge: sum events around each channel-6 record.
///
/// Records are scanned in stored order; every `Event` within a continuous
/// window strictly below 200 ns around a channel-6 record is added to it and
/// removed. The window ignores channel topology. Split electrons arrive in
/// random order, but this scan is deterministic. The merged record keeps the
/// historical `size = 0`.
fn legacy_split_merge(
    key: u64,
    records: &mut Vec<NumassEvent>,
    mut capture: Option<&mut MergeCapture>,
) {
    let mut removed = vec![false; records.len()];

    for idx in 0..records.len() {
        if removed[idx] {
            continue;
        }
        let (
            offset,
            FrameEvent::Event {
                channel: LEGACY_SPLIT_CHANNEL,
                mut amplitude,
                ..
            },
        ) = records[idx]
        else {
            continue;
        };

        let mut past = idx;
        while past > 0 {
            past -= 1;
            if records[past].0.abs_diff(offset) >= LEGACY_SPLIT_WINDOW_NS {
                break;
            }
            if let FrameEvent::Event {
                amplitude: neighbour,
                ..
            } = &records[past].1
                && !removed[past]
            {
                amplitude += neighbour;
                if let Some(capture) = &mut capture {
                    capture.pairs.push((idx, past));
                }
                removed[past] = true;
            }
        }

        let mut next = idx + 1;
        while next < records.len() {
            if records[next].0.abs_diff(offset) >= LEGACY_SPLIT_WINDOW_NS {
                break;
            }
            if let FrameEvent::Event {
                amplitude: neighbour,
                ..
            } = &records[next].1
                && !removed[next]
            {
                amplitude += neighbour;
                if let Some(capture) = &mut capture {
                    capture.pairs.push((idx, next));
                }
                removed[next] = true;
            }
            next += 1;
        }

        records[idx] = (
            offset,
            FrameEvent::Event {
                channel: LEGACY_SPLIT_CHANNEL,
                amplitude,
                size: 0,
            },
        );
    }

    finish_merge(key, records, removed, capture);
}

/// Sums eligible events within one frame.
///
/// The first eligible event in stable time order supplies the output time,
/// channel and size; amplitudes of later eligible events are added to it. In
/// [`MergeChannelRule::AllChannels`] every event in the frame merges into the
/// first one; with [`MergeChannelRule::LegacyTopology`] a non-neighbouring
/// event becomes a new survivor. Markers are never summed or removed.
fn merge_events(
    key: u64,
    records: &mut Vec<NumassEvent>,
    rule: MergeChannelRule,
    mut capture: Option<&mut MergeCapture>,
) {
    let mut survivors: Vec<usize> = Vec::new();
    let mut removed = vec![false; records.len()];

    for idx in 0..records.len() {
        let (
            _,
            FrameEvent::Event {
                channel, amplitude, ..
            },
        ) = records[idx]
        else {
            continue;
        };

        let target = survivors.iter().copied().find(|&survivor| {
            let (
                _,
                FrameEvent::Event {
                    channel: survivor_channel,
                    ..
                },
            ) = records[survivor]
            else {
                return false;
            };
            match rule {
                MergeChannelRule::AllChannels => true,
                MergeChannelRule::LegacyTopology => is_neighbour(survivor_channel, channel),
            }
        });

        match target {
            Some(survivor) => {
                if let FrameEvent::Event {
                    amplitude: survivor_amplitude,
                    ..
                } = &mut records[survivor].1
                {
                    *survivor_amplitude += amplitude;
                }
                if let Some(capture) = &mut capture {
                    capture.pairs.push((survivor, idx));
                }
                removed[idx] = true;
            }
            None => survivors.push(idx),
        }
    }

    finish_merge(key, records, removed, capture);
}

#[derive(Default)]
struct MergeCapture {
    pairs: Vec<(usize, usize)>,
    links: BTreeMap<u64, Vec<MergeLink>>,
}

struct MergeLink {
    survivor: u64,
    sum: f32,
    absorbed: u64,
    amplitude: f32,
    channel: u8,
}

impl MergeLink {
    fn draw(&self, trace: &mut DebugTrace) {
        trace_merge(
            trace,
            [self.survivor as f64, self.sum as f64],
            [self.absorbed as f64, self.amplitude as f64],
            self.channel,
        );
    }
}

fn finish_merge(
    key: u64,
    records: &mut Vec<NumassEvent>,
    removed: Vec<bool>,
    capture: Option<&mut MergeCapture>,
) {
    // Read the final sums before compaction invalidates the captured indices.
    if let Some(capture) = capture {
        for (target, source) in capture.pairs.drain(..) {
            if let (x, FrameEvent::Event { amplitude: sum, .. }) = records[target]
                && let (
                    y,
                    FrameEvent::Event {
                        channel, amplitude, ..
                    },
                ) = records[source]
            {
                capture.links.entry(key).or_default().push(MergeLink {
                    survivor: x,
                    sum,
                    absorbed: y,
                    amplitude,
                    channel,
                });
            }
        }
    }

    let mut idx = 0;
    records.retain(|_| {
        let keep = !removed[idx];
        idx += 1;
        keep
    });
}

fn is_neighbour(ch_1: u8, ch_2: u8) -> bool {
    if ch_1 == ch_2 {
        return true;
    }

    if ch_1 == LEGACY_SPLIT_CHANNEL || ch_2 == LEGACY_SPLIT_CHANNEL {
        return true;
    }

    let border = if ch_1 < ch_2 {
        [ch_1, ch_2]
    } else {
        [ch_2, ch_1]
    };

    DETECTOR_BORDERS.contains(&border)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::{
        MergeChannelRule, PostProcessParams, PostProcessStep, post_process, post_process_frame,
        post_process_with_frame_traces,
    };
    use crate::debug_trace::{DebugTrace, TraceStyle, channel_color};
    use crate::preprocess::StaticPointParams;
    use crate::types::{FrameEvent, NumassEvent, NumassEvents, Time, bin_time, second};

    fn event(pos: u64, channel: u8, amplitude: f32) -> NumassEvent {
        (
            pos,
            FrameEvent::Event {
                channel,
                amplitude,
                size: 1,
            },
        )
    }

    fn marker(pos: u64) -> NumassEvent {
        (pos, FrameEvent::Reset { size: 3 })
    }

    fn static_params(frame_len_bins: usize) -> StaticPointParams {
        StaticPointParams {
            hv: 16e3,
            start_time: chrono::DateTime::from_timestamp(0, 0).unwrap().naive_utc(),
            acquisition_time: Time::new::<second>(30.0),
            frame_len: bin_time(frame_len_bins),
            bad_blocks: BTreeSet::new(),
        }
    }

    fn params(steps: Vec<PostProcessStep>) -> PostProcessParams {
        PostProcessParams { steps }
    }

    fn run(events: NumassEvents, steps: Vec<PostProcessStep>) -> NumassEvents {
        post_process((events, static_params(1)), &params(steps))
            .unwrap()
            .0
    }

    fn records(events: &NumassEvents, key: u64) -> &[NumassEvent] {
        events.get(&key).map(Vec::as_slice).unwrap_or_default()
    }

    #[test]
    fn serde_uses_step_objects() {
        let params = params(vec![
            PostProcessStep::DropBadBlocks {},
            PostProcessStep::DropChannels {
                channels: vec![0, 3],
            },
            PostProcessStep::SuppressBelowAmplitude { threshold: 0.5 },
            PostProcessStep::LegacySplitMerge {},
            PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::AllChannels,
            },
        ]);

        let json = serde_json::to_value(&params).unwrap();
        assert_eq!(json["steps"][0], serde_json::json!({ "DropBadBlocks": {} }));

        let decoded: PostProcessParams = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, params);
    }

    /// Старые плоские поля не читаются молча: конфиг с ними — ошибка.
    #[test]
    fn old_flat_params_are_rejected() {
        let err =
            serde_json::from_str::<PostProcessParams>(r#"{"cut_bad_blocks":true}"#).unwrap_err();
        assert!(err.to_string().contains("unknown field"), "{err}");
    }

    #[test]
    fn removed_grouping_step_is_rejected() {
        let json = r#"{"steps":[{"DropBadBlocks":{}},{"GroupByTime":{"max_gap_ns":5000}}]}"#;
        let err = serde_json::from_str::<PostProcessParams>(json).unwrap_err();
        assert!(
            err.to_string().contains("unknown variant `GroupByTime`"),
            "{err}"
        );
    }

    #[test]
    fn empty_steps_is_noop() {
        let events = BTreeMap::from([
            (0u64, vec![event(0, 0, 1.0), marker(8)]),
            (1_000u64, vec![]),
        ]);
        let processed = run(events.clone(), Vec::new());
        assert_eq!(processed, events);
    }

    #[test]
    fn coincident_events_merge_only_inside_their_original_frame() {
        let events = BTreeMap::from([
            (0, vec![event(8, 0, 1.0), event(16, 5, 2.0)]),
            (8, vec![event(8, 0, 4.0)]),
        ]);
        for step in [
            PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::LegacyTopology,
            },
            PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::AllChannels,
            },
            PostProcessStep::LegacySplitMerge {},
        ] {
            let split = matches!(step, PostProcessStep::LegacySplitMerge {});
            let point = static_params(10);
            let frame_len = i128::from(crate::types::time_ns(point.frame_len));
            let (actual, _) = post_process((events.clone(), point), &params(vec![step])).unwrap();
            assert_eq!(actual.len(), 2);
            assert_eq!(actual[&8], events[&8]);
            let (pos, channel, size) = if split { (16, 5, 0) } else { (8, 0, 1) };
            assert_eq!(
                actual[&0],
                [(
                    pos,
                    FrameEvent::Event {
                        channel,
                        amplitude: 3.0,
                        size
                    }
                )]
            );
            assert!(i128::from(actual[&0][0].0) - frame_len < 0);
        }
    }

    #[test]
    fn drop_bad_blocks_uses_the_precomputed_list() {
        let mut point = static_params(1);
        point.bad_blocks.insert(1);

        let boundary = super::CUTOFF_BIN_SIZE;
        let events = BTreeMap::from([
            (boundary - 1, vec![event(4, 0, 1.0)]),
            (boundary, vec![event(0, 1, 2.0)]),
        ]);

        let (processed, _) = post_process(
            (events, point),
            &params(vec![PostProcessStep::DropBadBlocks {}]),
        )
        .unwrap();

        assert_eq!(processed.len(), 1);
        assert_eq!(processed[&(boundary - 1)], [event(4, 0, 1.0)]);
    }

    #[test]
    fn drop_channels_keeps_markers_and_empty_frames() {
        let events = BTreeMap::from([
            (0u64, vec![event(0, 0, 1.0), event(8, 1, 2.0), marker(16)]),
            (500u64, vec![]),
        ]);

        let processed = run(
            events,
            vec![PostProcessStep::DropChannels { channels: vec![0] }],
        );

        assert_eq!(processed.len(), 2);
        assert_eq!(records(&processed, 0), [event(8, 1, 2.0), marker(16)]);
        assert!(records(&processed, 500).is_empty());
    }

    #[test]
    fn drop_channels_before_merge_excludes_the_amplitude() {
        let events = BTreeMap::from([(0u64, vec![event(0, 0, 1.0), event(8, 1, 2.0)])]);

        let before = run(
            events.clone(),
            vec![
                PostProcessStep::DropChannels { channels: vec![1] },
                PostProcessStep::MergeEvents {
                    channel_rule: MergeChannelRule::AllChannels,
                },
            ],
        );
        let after = run(
            events,
            vec![
                PostProcessStep::MergeEvents {
                    channel_rule: MergeChannelRule::AllChannels,
                },
                PostProcessStep::DropChannels { channels: vec![1] },
            ],
        );

        assert_eq!(records(&before, 0), [event(0, 0, 1.0)]);
        assert_eq!(records(&after, 0), [event(0, 0, 3.0)]);
    }

    #[test]
    fn zero_suppression_keeps_the_threshold_value() {
        let events = BTreeMap::from([(
            0u64,
            vec![event(0, 0, -1.0), event(8, 0, 0.0), event(16, 0, 2.0)],
        )]);

        let processed = run(
            events,
            vec![PostProcessStep::SuppressBelowAmplitude { threshold: 0.0 }],
        );

        assert_eq!(
            records(&processed, 0),
            [event(8, 0, 0.0), event(16, 0, 2.0)]
        );
    }

    #[test]
    fn zero_suppression_rejects_non_finite_values() {
        let err = post_process(
            (BTreeMap::new(), static_params(1)),
            &params(vec![PostProcessStep::SuppressBelowAmplitude {
                threshold: f32::NAN,
            }]),
        )
        .unwrap_err();
        assert!(err.to_string().contains("not finite"), "{err}");

        let events = BTreeMap::from([(0u64, vec![event(0, 0, f32::NAN)])]);
        let err = post_process(
            (events, static_params(1)),
            &params(vec![PostProcessStep::SuppressBelowAmplitude {
                threshold: 0.0,
            }]),
        )
        .unwrap_err();
        assert!(err.to_string().contains("non-finite amplitude"), "{err}");
    }

    #[test]
    fn merge_events_first_event_supplies_time_channel_and_size() {
        let events = BTreeMap::from([(
            0u64,
            vec![
                (
                    8,
                    FrameEvent::Event {
                        channel: 0,
                        amplitude: 1.0,
                        size: 7,
                    },
                ),
                event(16, 0, 2.0),
            ],
        )]);

        let processed = run(
            events,
            vec![PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::LegacyTopology,
            }],
        );

        assert_eq!(
            records(&processed, 0),
            [(
                8,
                FrameEvent::Event {
                    channel: 0,
                    amplitude: 3.0,
                    size: 7,
                },
            )]
        );
    }

    #[test]
    fn merge_events_legacy_topology_allows_border_pairs() {
        // 0-1 is a detector border, 0-2 is not
        let events = BTreeMap::from([(0u64, vec![event(0, 0, 1.0), event(8, 1, 2.0)])]);
        let processed = run(
            events.clone(),
            vec![PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::LegacyTopology,
            }],
        );
        assert_eq!(records(&processed, 0).len(), 1);

        let events = BTreeMap::from([(0u64, vec![event(0, 0, 1.0), event(8, 2, 2.0)])]);
        let processed = run(
            events,
            vec![PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::LegacyTopology,
            }],
        );
        assert_eq!(records(&processed, 0).len(), 2);
    }

    #[test]
    fn merge_events_legacy_topology_includes_the_special_channel() {
        let events = BTreeMap::from([(0u64, vec![event(0, 5, 1.0), event(8, 2, 2.0)])]);
        let processed = run(
            events,
            vec![PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::LegacyTopology,
            }],
        );
        assert_eq!(records(&processed, 0).len(), 1);
    }

    #[test]
    fn merge_events_all_channels_ignores_topology() {
        let events = BTreeMap::from([(0u64, vec![event(0, 0, 1.0), event(8, 2, 2.0)])]);
        let processed = run(
            events,
            vec![PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::AllChannels,
            }],
        );
        assert_eq!(records(&processed, 0), [event(0, 0, 3.0)]);
    }

    #[test]
    fn merge_events_keeps_markers() {
        let overflow = (
            70_000,
            FrameEvent::Overflow {
                channel: 1,
                size: 2,
            },
        );
        let events = BTreeMap::from([(
            0u64,
            vec![
                event(0, 0, 1.0),
                marker(4),
                event(8, 0, 2.0),
                overflow.clone(),
            ],
        )]);
        let processed = run(
            events,
            vec![PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::AllChannels,
            }],
        );
        assert_eq!(
            records(&processed, 0),
            [event(0, 0, 3.0), marker(4), overflow]
        );
    }

    #[test]
    fn legacy_split_merge_window_and_size() {
        // 199 ns is inside, 200 ns is not; the merged record keeps size = 0
        let events = BTreeMap::from([(
            0u64,
            vec![event(100, 5, 1.0), event(299, 0, 2.0), event(300, 1, 3.0)],
        )]);

        let processed = run(events, vec![PostProcessStep::LegacySplitMerge {}]);

        assert_eq!(
            records(&processed, 0),
            [
                (
                    100,
                    FrameEvent::Event {
                        channel: 5,
                        amplitude: 3.0,
                        size: 0,
                    },
                ),
                event(300, 1, 3.0),
            ]
        );
    }

    #[test]
    fn legacy_split_merge_keeps_markers() {
        let events =
            BTreeMap::from([(0u64, vec![event(0, 5, 1.0), marker(50), event(100, 0, 2.0)])]);
        let processed = run(events, vec![PostProcessStep::LegacySplitMerge {}]);
        assert_eq!(records(&processed, 0).len(), 2);
        assert!(matches!(
            records(&processed, 0)[1].1,
            FrameEvent::Reset { .. }
        ));
    }

    #[test]
    fn legacy_split_merge_does_not_double_sum() {
        // the two channel-6 records are inside one window; every amplitude is
        // counted exactly once
        let events = BTreeMap::from([(
            0u64,
            vec![event(0, 5, 1.0), event(50, 5, 2.0), event(100, 0, 4.0)],
        )]);

        let processed = run(events, vec![PostProcessStep::LegacySplitMerge {}]);
        let group = records(&processed, 0);

        assert_eq!(group.len(), 1);
        if let FrameEvent::Event {
            channel, amplitude, ..
        } = group[0].1
        {
            assert_eq!(channel, 5);
            assert_eq!(amplitude, 7.0);
        } else {
            panic!("expected an event");
        }
    }

    #[test]
    fn legacy_split_merge_handles_event_at_frame_start() {
        let events = BTreeMap::from([(0u64, vec![event(0, 5, 7.0), event(8, 0, 3.0)])]);
        let processed = run(events, vec![PostProcessStep::LegacySplitMerge {}]);
        assert_eq!(
            records(&processed, 0),
            [(
                0,
                FrameEvent::Event {
                    channel: 5,
                    amplitude: 10.0,
                    size: 0,
                },
            )]
        );
    }

    #[test]
    fn step_order_changes_zero_suppression_result() {
        let events = BTreeMap::from([(0u64, vec![event(0, 0, -5.0), event(8, 0, 3.0)])]);
        let merge = PostProcessStep::MergeEvents {
            channel_rule: MergeChannelRule::AllChannels,
        };
        let suppress = PostProcessStep::SuppressBelowAmplitude { threshold: 0.0 };

        let suppressed_first = run(events.clone(), vec![suppress.clone(), merge.clone()]);
        let merged_first = run(events, vec![merge, suppress]);

        assert_eq!(records(&suppressed_first, 0), [event(8, 0, 3.0)]);
        assert!(records(&merged_first, 0).is_empty());
    }

    #[test]
    fn frame_traces_are_sparse_and_relative_to_original_frames() {
        let events = BTreeMap::from([
            (100, vec![event(4, 0, 1.0), event(40, 0, 3.0)]),
            (108, vec![event(2, 1, 2.0), event(36, 1, 4.0)]),
            (200, vec![event(0, 0, 5.0), marker(2), event(4, 2, 6.0)]),
        ]);
        let steps = params(vec![PostProcessStep::MergeEvents {
            channel_rule: MergeChannelRule::LegacyTopology,
        }]);
        let input = (events, static_params(10));
        let (expected, expected_params) = post_process(input.clone(), &steps).unwrap();
        let mut traces = BTreeMap::new();
        let (actual, actual_params) =
            post_process_with_frame_traces(input, &steps, &mut traces).unwrap();

        assert_eq!(actual, expected);
        assert_eq!(
            serde_json::to_value(actual_params).unwrap(),
            serde_json::to_value(expected_params).unwrap()
        );
        assert_eq!(traces.keys().copied().collect::<Vec<_>>(), [100, 108]);
        for (key, points) in [
            (100, [[4.0, 4.0], [40.0, 3.0]]),
            (108, [[2.0, 6.0], [36.0, 4.0]]),
        ] {
            let trace = &traces[&key];
            assert!(trace.markers.is_none());
            let curves = trace.curves.as_ref().unwrap();
            assert_eq!(curves.len(), 1);
            assert_eq!(curves[0].points, points);
        }
    }

    #[test]
    fn frame_traces_keep_both_split_merges_in_one_frame() {
        let events = BTreeMap::from([(
            100,
            vec![
                event(5, 0, 1.0),
                event(10, 5, 2.0),
                event(500, 5, 3.0),
                event(508, 1, 4.0),
            ],
        )]);
        let steps = params(vec![PostProcessStep::LegacySplitMerge {}]);
        let mut traces = BTreeMap::new();
        let (point, _) =
            post_process_with_frame_traces((events, static_params(1)), &steps, &mut traces)
                .unwrap();

        assert_eq!(point[&100].len(), 2);
        assert!(traces.keys().eq(point.keys()));
        let curves = traces[&100].curves.as_ref().unwrap();
        assert_eq!(curves.len(), 2);
        assert_eq!(curves[0].points, [[10.0, 3.0], [5.0, 1.0]]);
        assert_eq!(curves[1].points, [[500.0, 7.0], [508.0, 4.0]]);
    }

    #[test]
    fn frame_traces_keep_the_chain_when_a_survivor_is_absorbed() {
        let events = BTreeMap::from([(
            100,
            vec![event(10, 0, 1.0), event(300, 5, 2.0), event(308, 1, 3.0)],
        )]);
        let steps = params(vec![
            PostProcessStep::LegacySplitMerge {},
            PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::AllChannels,
            },
        ]);
        let mut traces = BTreeMap::new();
        post_process_with_frame_traces((events, static_params(1)), &steps, &mut traces).unwrap();
        let curves = traces[&100].curves.as_ref().unwrap();
        assert_eq!(curves.len(), 2);
        assert_eq!(curves[0].points, [[300.0, 5.0], [308.0, 3.0]]);
        assert_eq!(curves[1].points, [[10.0, 6.0], [300.0, 5.0]]);
    }

    #[test]
    fn frame_traces_skip_dropped_frames_and_nonmerges() {
        let events = BTreeMap::from([
            (100, vec![event(0, 0, 1.0), event(10, 1, 2.0)]),
            (
                super::CUTOFF_BIN_SIZE,
                vec![marker(0), event(1, 2, 3.0), event(201, 0, 4.0)],
            ),
        ]);
        let mut point = static_params(1);
        point.bad_blocks.insert(0);
        let steps = params(vec![
            PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::LegacyTopology,
            },
            PostProcessStep::DropBadBlocks {},
        ]);
        let mut traces = BTreeMap::new();
        let (result, _) =
            post_process_with_frame_traces((events, point), &steps, &mut traces).unwrap();
        assert_eq!(result.len(), 1);
        assert!(traces.is_empty());
    }

    #[test]
    fn frame_trace_connects_absorbed_events_to_the_final_sum() {
        let events = vec![
            event(4, 0, 1.0),
            marker(6),
            event(8, 1, 2.0),
            event(12, 2, 3.0),
        ];
        let steps = params(vec![PostProcessStep::MergeEvents {
            channel_rule: MergeChannelRule::AllChannels,
        }]);
        let expected = post_process_frame(events.clone(), &steps, None).unwrap();
        let mut trace = DebugTrace::default();
        let actual = post_process_frame(events, &steps, Some(&mut trace)).unwrap();

        assert_eq!(actual, expected);
        assert_eq!(trace.markers.unwrap()[0].points, [[4.0, 6.0]]);
        let curves = trace.curves.unwrap_or_default();
        assert_eq!(curves.len(), 2);
        assert_eq!(curves[0].points, [[4.0, 6.0], [8.0, 2.0]]);
        assert_eq!(curves[0].channel, Some(1));
        assert_eq!(curves[0].color, Some(channel_color(1)));
        assert_eq!(curves[0].style, Some(TraceStyle::Dotted));
        assert_eq!(curves[1].points, [[4.0, 6.0], [12.0, 3.0]]);
    }

    #[test]
    fn frame_trace_connects_only_splits_inside_the_window() {
        let events = vec![
            event(0, 0, 1.0),
            event(1, 1, 2.0),
            marker(100),
            event(200, 5, 3.0),
            event(399, 2, 4.0),
            event(400, 3, 5.0),
        ];
        let steps = params(vec![PostProcessStep::LegacySplitMerge {}]);
        let expected = post_process_frame(events.clone(), &steps, None).unwrap();
        let mut trace = DebugTrace::default();
        let actual = post_process_frame(events, &steps, Some(&mut trace)).unwrap();

        assert_eq!(actual, expected);
        let curves = trace.curves.unwrap_or_default();
        assert_eq!(curves.len(), 2);
        assert_eq!(curves[0].points, [[200.0, 9.0], [1.0, 2.0]]);
        assert_eq!(curves[1].points, [[200.0, 9.0], [399.0, 4.0]]);
    }

    #[test]
    fn post_process_frame_rejects_point_wide_steps() {
        let err = post_process_frame(
            vec![event(0, 0, 1.0)],
            &params(vec![PostProcessStep::DropBadBlocks {}]),
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("whole point"), "{err}");
    }
}
