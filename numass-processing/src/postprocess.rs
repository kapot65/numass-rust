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
//! A *group* is the unit the group-local steps work on. Without
//! [`PostProcessStep::GroupByTime`] a group is one hardware frame; with it,
//! records are regrouped by effective event time and groups may span frames.
//!
//! [`PostProcessStep::LegacySplitMerge`] and
//! [`MergeChannelRule::LegacyTopology`] describe the old detector layout.
//! They stay explicitly named legacy operations; there is no grouping rule for
//! the current detector yet.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{
    constants::DETECTOR_BORDERS,
    debug_trace::{DebugTrace, trace_merge, trace_postprocess_events},
    error::NumassError,
    preprocess::{CUTOFF_BIN_SIZE, StaticPointParams},
    types::{FrameEvent, NumassEvent, NumassEvents, time_ns},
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
    /// Regroup records by effective event time.
    ///
    /// A record joins the current group when its distance from the previous
    /// record is strictly below `max_gap_ns`. Chaining may make a group longer
    /// than the gap. Amplitude are not summed.
    GroupByTime { max_gap_ns: u64 },
    /// Drop groups assigned to blocks marked bad during preprocessing.
    DropBadBlocks {},
    /// Drop `Event` records of the listed zero-based channels.
    DropChannels { channels: Vec<u8> },
    /// Drop `Event` records with amplitude below `threshold`.
    SuppressBelowAmplitude { threshold: f32 },
    /// Old-detector split merge around channel 6 (internal channel 5).
    LegacySplitMerge {},
    /// Sum eligible events within each group.
    MergeEvents { channel_rule: MergeChannelRule },
}

impl PostProcessStep {
    /// English name used in UI titles, validation and error messages.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::GroupByTime { .. } => "group by time",
            Self::DropBadBlocks {} => "drop bad blocks",
            Self::DropChannels { .. } => "drop channels",
            Self::SuppressBelowAmplitude { .. } => "zero suppression",
            Self::LegacySplitMerge {} => "legacy split merge",
            Self::MergeEvents { .. } => "merge events",
        }
    }

    /// Step needs the whole point: it cannot run on one frame or one group.
    #[must_use]
    pub fn is_point_wide(&self) -> bool {
        matches!(self, Self::GroupByTime { .. } | Self::DropBadBlocks {})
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

/// One group of records and its provenance.
struct Group {
    key: u64,
    records: Vec<NumassEvent>,
    /// Keys of the source hardware frames, ascending.
    ///
    /// `None` means the group still is its own hardware frame: no grouping step
    /// has redefined it, so provenance is just `key`.
    sources: Option<Vec<u64>>,
}

impl Group {
    fn new(key: u64, records: Vec<NumassEvent>) -> Self {
        Self {
            key,
            records,
            sources: None,
        }
    }

    fn source_keys(&self, out: &mut BTreeSet<u64>) {
        match &self.sources {
            Some(sources) => out.extend(sources.iter().copied()),
            None => {
                out.insert(self.key);
            }
        }
    }
}

/// Result of [`post_process_with_provenance`].
pub struct PostProcessedPoint {
    /// The public event map: group key → records.
    pub events: NumassEvents,
    /// For every group, the keys of the hardware frames it came from.
    pub provenance: BTreeMap<u64, Vec<u64>>,
}

/// Built-in whole-point postprocessing.
///
/// Takes the extraction result and returns the same point parameters with the
/// processed events.
pub fn post_process(
    (events, params): (NumassEvents, StaticPointParams),
    postprocess: &PostProcessParams,
) -> Result<(NumassEvents, StaticPointParams), NumassError> {
    let groups = run_steps(events, postprocess, &params, None)?;
    Ok((groups_to_events(groups)?, params))
}

/// Same pass as [`post_process`], keeping group provenance for the preview.
///
/// Provenance is the ordered unique list of source hardware-frame keys per
/// output group. It cannot be reconstructed from the event map after grouping,
/// because absorbed frame keys are gone.
pub fn post_process_with_provenance(
    (events, params): (NumassEvents, StaticPointParams),
    postprocess: &PostProcessParams,
) -> Result<(PostProcessedPoint, StaticPointParams), NumassError> {
    let groups = run_steps(events, postprocess, &params, None)?;
    Ok((with_provenance(groups)?, params))
}

fn with_provenance(groups: Vec<Group>) -> Result<PostProcessedPoint, NumassError> {
    let mut result = PostProcessedPoint {
        events: BTreeMap::new(),
        provenance: BTreeMap::new(),
    };
    for group in groups {
        let mut sources = BTreeSet::new();
        group.source_keys(&mut sources);
        let sources = sources.into_iter().collect::<Vec<_>>();
        let key = group.key;
        if result.events.insert(key, group.records).is_some() {
            return Err(NumassError::data(format!(
                "postprocess: duplicate group key {key}"
            )));
        }
        result.provenance.insert(key, sources);
    }
    Ok(result)
}

/// Like [`post_process_with_provenance`], appending only merge connectors to
/// the corresponding output group traces. Positions are group-relative ns.
/// Groups without merges do not create entries.
pub fn post_process_with_frame_traces(
    (events, params): (NumassEvents, StaticPointParams),
    postprocess: &PostProcessParams,
    traces: &mut BTreeMap<u64, DebugTrace>,
) -> Result<(PostProcessedPoint, StaticPointParams), NumassError> {
    let mut capture = MergeCapture::default();
    let groups = run_steps(events, postprocess, &params, Some(&mut capture))?;
    let result = with_provenance(groups)?;
    for ((key, _, _), links) in capture.links {
        let trace = traces.entry(key).or_default();
        for link in links {
            link.draw(key, trace);
        }
    }
    Ok((result, params))
}

/// Postprocess of one group (one hardware frame).
///
/// Applies only group-local steps. `group by time` and `drop bad blocks` need
/// the whole point; they return an error here instead of silently
/// approximating the production pass. A supplied trace receives both merge
/// connectors and final event markers. For whole points, use
/// [`post_process_with_frame_traces`] and draw markers per selected group.
pub fn post_process_frame(
    events: Vec<NumassEvent>,
    params: &PostProcessParams,
    trace: Option<&mut DebugTrace>,
) -> Result<Vec<NumassEvent>, NumassError> {
    validate_steps(&params.steps)?;
    let mut group = Group::new(0, events);
    let mut capture = trace.as_ref().map(|_| MergeCapture::default());

    for step in &params.steps {
        if step.is_point_wide() {
            return Err(NumassError::data(format!(
                "postprocess: \"{}\" needs the whole point and cannot be applied to one frame",
                step.name()
            )));
        }
        apply_group_step(&mut group, step, capture.as_mut())?;
    }

    if let (Some(trace), Some(capture)) = (trace, capture) {
        for link in capture.links.into_values().flatten() {
            link.draw(group.key, trace);
        }
        trace_postprocess_events(&group.records, trace);
    }

    Ok(group.records)
}

fn run_steps(
    events: NumassEvents,
    params: &PostProcessParams,
    static_params: &StaticPointParams,
    mut capture: Option<&mut MergeCapture>,
) -> Result<Vec<Group>, NumassError> {
    validate_steps(&params.steps)?;

    let mut groups = events
        .into_iter()
        .map(|(key, records)| Group::new(key, records))
        .collect::<Vec<_>>();

    for step in &params.steps {
        apply_step(&mut groups, step, static_params, capture.as_deref_mut())?;
    }

    Ok(groups)
}

/// Rejects invalid step parameters before any data is touched.
///
/// Validation runs in both entry points, so a bad configuration fails
/// even on an empty point.
fn validate_steps(steps: &[PostProcessStep]) -> Result<(), NumassError> {
    for step in steps {
        match step {
            PostProcessStep::GroupByTime { max_gap_ns } if *max_gap_ns == 0 => {
                return Err(NumassError::data(
                    "group by time: max gap must be greater than zero",
                ));
            }
            PostProcessStep::SuppressBelowAmplitude { threshold } if !threshold.is_finite() => {
                return Err(NumassError::data(format!(
                    "zero suppression: threshold {threshold} is not finite"
                )));
            }
            _ => {}
        }
    }
    Ok(())
}

fn apply_step(
    groups: &mut Vec<Group>,
    step: &PostProcessStep,
    static_params: &StaticPointParams,
    mut capture: Option<&mut MergeCapture>,
) -> Result<(), NumassError> {
    match step {
        PostProcessStep::GroupByTime { max_gap_ns } => {
            *groups = group_by_time(std::mem::take(groups), static_params, *max_gap_ns, capture)?;
        }
        PostProcessStep::DropBadBlocks {} => {
            groups.retain(|group| !is_bad_block(group.key, static_params));
            if let Some(capture) = capture {
                capture
                    .links
                    .retain(|(key, _, _), _| !is_bad_block(*key, static_params));
            }
        }
        step => {
            for group in groups.iter_mut() {
                apply_group_step(group, step, capture.as_deref_mut())?;
            }
        }
    }
    Ok(())
}

fn apply_group_step(
    group: &mut Group,
    step: &PostProcessStep,
    capture: Option<&mut MergeCapture>,
) -> Result<(), NumassError> {
    let records = &mut group.records;
    match step {
        PostProcessStep::DropChannels { channels } => drop_channels(records, channels),
        PostProcessStep::SuppressBelowAmplitude { threshold } => {
            suppress_below_amplitude(records, *threshold)?;
        }
        PostProcessStep::LegacySplitMerge {} => legacy_split_merge(group, capture),
        PostProcessStep::MergeEvents { channel_rule } => {
            merge_events(group, *channel_rule, capture)
        }
        PostProcessStep::GroupByTime { .. } | PostProcessStep::DropBadBlocks {} => {
            return Err(NumassError::data(format!(
                "postprocess: \"{}\" needs the whole point and cannot be applied to one group",
                step.name()
            )));
        }
    }
    Ok(())
}

fn groups_to_events(groups: Vec<Group>) -> Result<NumassEvents, NumassError> {
    let mut events = NumassEvents::new();
    for group in groups {
        if events.insert(group.key, group.records).is_some() {
            return Err(NumassError::data(format!(
                "postprocess: duplicate group key {}",
                group.key
            )));
        }
    }
    Ok(events)
}

/// Effective event time in the point timeline, in nanoseconds.
///
/// Computed in `i128`: positions and frame keys are unsigned, but the scratch
/// value is allowed to be negative near the start of the point.
fn effective_time(frame_key: u64, position: u64, frame_len: i128) -> i128 {
    frame_key as i128 + position as i128 - frame_len
}

/// Regroups records by consecutive-gap clustering of effective event times.
///
/// All records, markers included, are stably sorted by effective time; a
/// record joins the current group when its distance from the previous record is
/// strictly below `max_gap_ns`. The output key is `t0 + frame_len` and the
/// output position is `effective - t0`, so the invariant
/// `effective = key + position - frame_len` holds again.
fn group_by_time(
    groups: Vec<Group>,
    static_params: &StaticPointParams,
    max_gap_ns: u64,
    capture: Option<&mut MergeCapture>,
) -> Result<Vec<Group>, NumassError> {
    // A group may split. Move each chain alongside its actual survivor; frame
    // provenance alone cannot tell which output group owns the connector.
    let mut rekey = capture
        .filter(|c| !c.links.is_empty())
        .map(|c| (std::mem::take(&mut c.links), &mut c.links));
    let frame_len = time_ns(static_params.frame_len) as i128;

    // (effective time, group index, record index); flatten order is group key
    // order, then extraction order, which is the stable tie order.
    let mut records = Vec::new();
    for (group_idx, group) in groups.iter().enumerate() {
        for (record_idx, (position, _)) in group.records.iter().enumerate() {
            records.push((
                effective_time(group.key, *position, frame_len),
                group_idx,
                record_idx,
            ));
        }
    }
    records.sort_by_key(|(effective, ..)| *effective);

    let mut output = Vec::new();
    let mut current: Option<(i128, Vec<NumassEvent>, BTreeSet<u64>)> = None;
    let mut previous: Option<i128> = None;

    for (effective, group_idx, record_idx) in records {
        let starts_group =
            previous.is_none_or(|previous| effective - previous >= max_gap_ns as i128);
        if starts_group {
            if let Some((t0, records, sources)) = current.take() {
                output.push(finish_group(t0, records, sources, frame_len)?);
            }
            current = Some((effective, Vec::new(), BTreeSet::new()));
        }
        previous = Some(effective);

        let (t0, records_out, sources) = current.as_mut().expect("group was just started");
        let position = u64::try_from(effective - *t0).map_err(|_| {
            NumassError::data(format!(
                "group by time: position {} ns does not fit u64",
                effective - *t0
            ))
        })?;
        let group = &groups[group_idx];
        let (old_position, event) = &group.records[record_idx];
        if let Some((previous, regrouped)) = &mut rekey
            && let FrameEvent::Event { channel, .. } = event
            && let Some(links) = previous.remove(&(group.key, *old_position, *channel))
        {
            let key = group_key(*t0, frame_len)?;
            regrouped
                .entry((key, position, *channel))
                .or_default()
                .extend(links);
        }
        records_out.push((position, event.clone()));
        group.source_keys(sources);
    }

    if let Some((t0, records, sources)) = current.take() {
        output.push(finish_group(t0, records, sources, frame_len)?);
    }

    Ok(output)
}

fn finish_group(
    t0: i128,
    records: Vec<NumassEvent>,
    sources: BTreeSet<u64>,
    frame_len: i128,
) -> Result<Group, NumassError> {
    Ok(Group {
        key: group_key(t0, frame_len)?,
        records,
        sources: Some(sources.into_iter().collect()),
    })
}

fn group_key(t0: i128, frame_len: i128) -> Result<u64, NumassError> {
    let key = t0 + frame_len;
    u64::try_from(key).map_err(|_| {
        NumassError::data(format!(
            "group by time: group start {key} ns does not fit u64"
        ))
    })
}

/// A group belongs to a bad block if its current key lands into one.
///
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
fn legacy_split_merge(group: &mut Group, mut capture: Option<&mut MergeCapture>) {
    let records = &mut group.records;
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

    finish_merge(group, removed, capture);
}

/// Sums eligible events within one group.
///
/// The first eligible event in stable time order supplies the output time,
/// channel and size; amplitudes of later eligible events are added to it. In
/// [`MergeChannelRule::AllChannels`] every event in the group merges into the
/// first one; with [`MergeChannelRule::LegacyTopology`] a non-neighbouring
/// event becomes a new survivor. Markers are never summed or removed.
fn merge_events(group: &mut Group, rule: MergeChannelRule, mut capture: Option<&mut MergeCapture>) {
    let records = &mut group.records;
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

    finish_merge(group, removed, capture);
}

#[derive(Default)]
struct MergeCapture {
    pairs: Vec<(usize, usize)>,
    // (group key, position, channel) of the current survivor. A later merge
    // transfers its entire chain, without changing the original endpoints.
    links: BTreeMap<(u64, u64, u8), Vec<MergeLink>>,
}

struct MergeLink {
    survivor: i128,
    sum: f32,
    absorbed: i128,
    amplitude: f32,
    channel: u8,
}

impl MergeLink {
    // Subtract the final group key before conversion: an absorbed split can
    // predate the new origin, and absolute timestamps may exceed f64 precision.
    fn draw(&self, key: u64, trace: &mut DebugTrace) {
        trace_merge(
            trace,
            [(self.survivor - key as i128) as f64, self.sum as f64],
            [(self.absorbed - key as i128) as f64, self.amplitude as f64],
            self.channel,
        );
    }
}

fn finish_merge(group: &mut Group, removed: Vec<bool>, capture: Option<&mut MergeCapture>) {
    let records = &mut group.records;
    // Read the final sums before compaction invalidates the captured indices.
    if let Some(capture) = capture {
        for (target, source) in capture.pairs.drain(..) {
            if let (
                x,
                FrameEvent::Event {
                    amplitude: sum,
                    channel: survivor_channel,
                    ..
                },
            ) = records[target]
                && let (
                    y,
                    FrameEvent::Event {
                        channel, amplitude, ..
                    },
                ) = records[source]
            {
                let from = (group.key, y, channel);
                let to = (group.key, x, survivor_channel);
                let previous = if from == to {
                    None
                } else {
                    capture.links.remove(&from)
                };
                let links = capture.links.entry(to).or_default();
                if let Some(previous) = previous {
                    links.extend(previous);
                }
                links.push(MergeLink {
                    survivor: group.key as i128 + x as i128,
                    sum,
                    absorbed: group.key as i128 + y as i128,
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
        post_process_with_frame_traces, post_process_with_provenance,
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
            PostProcessStep::GroupByTime { max_gap_ns: 5_000 },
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
        assert_eq!(
            json["steps"][0],
            serde_json::json!({ "GroupByTime": { "max_gap_ns": 5_000 } })
        );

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
    fn empty_steps_is_noop() {
        let events = BTreeMap::from([
            (0u64, vec![event(0, 0, 1.0), marker(8)]),
            (1_000u64, vec![]),
        ]);
        let processed = run(events.clone(), Vec::new());
        assert_eq!(processed, events);
    }

    #[test]
    fn group_by_time_merges_consecutive_records() {
        // frame_len = 8 ns: effective times are key + position - 8
        let events = BTreeMap::from([
            (100u64, vec![event(0, 0, 1.0)]),
            (108u64, vec![event(0, 1, 2.0)]),
        ]);

        let processed = run(events, vec![PostProcessStep::GroupByTime { max_gap_ns: 9 }]);

        let group = records(&processed, 100);
        assert_eq!(group, [event(0, 0, 1.0), event(8, 1, 2.0)]);
        // 100 + 0 - 8 = 92, 100 + 8 - 8 = 100
        assert_eq!(processed.len(), 1);
    }

    #[test]
    fn group_by_time_gap_at_threshold_starts_new_group() {
        let events = BTreeMap::from([
            (100u64, vec![event(0, 0, 1.0)]),
            (108u64, vec![event(0, 1, 2.0)]),
        ]);

        let processed = run(events, vec![PostProcessStep::GroupByTime { max_gap_ns: 8 }]);

        assert_eq!(processed.len(), 2);
    }

    #[test]
    fn group_by_time_chaining_can_exceed_max_gap() {
        let events = BTreeMap::from([
            (100u64, vec![event(0, 0, 1.0)]),
            (108u64, vec![event(0, 1, 2.0)]),
            (116u64, vec![event(0, 2, 3.0)]),
        ]);

        let processed = run(events, vec![PostProcessStep::GroupByTime { max_gap_ns: 9 }]);

        assert_eq!(processed.len(), 1);
        // span is 16 ns, twice the gap
        assert_eq!(records(&processed, 100).len(), 3);
    }

    #[test]
    fn group_by_time_keeps_stable_order_for_equal_times() {
        // both records have effective time 100
        let events = BTreeMap::from([
            (100u64, vec![event(8, 0, 1.0)]),
            (108u64, vec![event(0, 1, 2.0)]),
        ]);

        let processed = run(events, vec![PostProcessStep::GroupByTime { max_gap_ns: 9 }]);

        let channels = records(&processed, 108)
            .iter()
            .map(|(_, event)| match event {
                FrameEvent::Event { channel, .. } => *channel,
                _ => panic!("expected an event"),
            })
            .collect::<Vec<_>>();
        assert_eq!(channels, [0, 1]);
    }

    #[test]
    fn group_by_time_keeps_markers() {
        let events = BTreeMap::from([
            (100u64, vec![event(0, 0, 1.0), marker(4)]),
            (108u64, vec![event(0, 1, 2.0)]),
        ]);

        let processed = run(events, vec![PostProcessStep::GroupByTime { max_gap_ns: 9 }]);

        let group = records(&processed, 100);
        assert_eq!(group.len(), 3);
        assert!(matches!(group[1].1, FrameEvent::Reset { .. }));
    }

    #[test]
    fn group_by_time_is_idempotent() {
        let events = BTreeMap::from([
            (100u64, vec![event(0, 0, 1.0)]),
            (108u64, vec![event(0, 1, 2.0)]),
        ]);
        let once = run(events, vec![PostProcessStep::GroupByTime { max_gap_ns: 9 }]);
        let twice = run(
            once.clone(),
            vec![PostProcessStep::GroupByTime { max_gap_ns: 9 }],
        );
        assert_eq!(twice, once);
    }

    #[test]
    fn group_by_time_keeps_positions_above_u16() {
        let events = BTreeMap::from([(0u64, vec![event(0, 0, 1.0), event(70_000, 1, 2.0)])]);

        let processed = run(
            events,
            vec![PostProcessStep::GroupByTime { max_gap_ns: 70_001 }],
        );

        let group = records(&processed, 0);
        assert_eq!(group.len(), 2);
        assert_eq!(group[1].0, 70_000);
    }

    #[test]
    fn group_by_time_allows_negative_effective_times() {
        // position 0 of the first frame is before the frame-length origin;
        // the scratch time is negative, the output key and position are not
        let events = BTreeMap::from([(0u64, vec![event(0, 0, 1.0)])]);

        let processed = run(
            events.clone(),
            vec![PostProcessStep::GroupByTime { max_gap_ns: 1 }],
        );

        assert_eq!(processed, BTreeMap::from([(0u64, vec![event(0, 0, 1.0)])]));
    }

    #[test]
    fn group_by_time_rejects_zero_gap() {
        let err = post_process(
            (BTreeMap::new(), static_params(1)),
            &params(vec![PostProcessStep::GroupByTime { max_gap_ns: 0 }]),
        )
        .unwrap_err();
        assert!(err.to_string().contains("greater than zero"), "{err}");
    }

    #[test]
    fn group_by_time_rejects_unrepresentable_group_key() {
        let events = BTreeMap::from([(u64::MAX, vec![event(u64::MAX, 0, 1.0)])]);
        let err = post_process(
            (events, static_params(1)),
            &params(vec![PostProcessStep::GroupByTime {
                max_gap_ns: u64::MAX,
            }]),
        )
        .unwrap_err();
        assert!(err.to_string().contains("does not fit u64"), "{err}");
    }

    #[test]
    fn provenance_lists_source_frames_in_order() {
        let events = BTreeMap::from([
            (100u64, vec![event(0, 0, 1.0)]),
            (108u64, vec![event(0, 1, 2.0)]),
        ]);

        let (processed, _) = post_process_with_provenance(
            (events, static_params(1)),
            &params(vec![PostProcessStep::GroupByTime { max_gap_ns: 9 }]),
        )
        .unwrap();

        assert_eq!(processed.provenance[&100], [100, 108]);
    }

    #[test]
    fn provenance_of_ungrouped_frames_is_their_keys() {
        let events = BTreeMap::from([
            (100u64, vec![event(0, 0, 1.0)]),
            (200u64, vec![event(0, 1, 2.0)]),
        ]);

        let (processed, _) =
            post_process_with_provenance((events, static_params(1)), &PostProcessParams::default())
                .unwrap();

        assert_eq!(processed.provenance[&100], [100]);
        assert_eq!(processed.provenance[&200], [200]);
    }

    #[test]
    fn drop_bad_blocks_uses_the_precomputed_list() {
        let mut point = static_params(1);
        point.bad_blocks.insert(1);

        let events = BTreeMap::from([
            (0u64, vec![event(0, 0, 1.0)]),
            (1_000_000_000u64, vec![event(0, 1, 2.0)]),
        ]);

        let (processed, _) = post_process(
            (events, point),
            &params(vec![PostProcessStep::DropBadBlocks {}]),
        )
        .unwrap();

        assert_eq!(processed.len(), 1);
        assert!(processed.contains_key(&0));
    }

    #[test]
    fn drop_channels_keeps_markers_and_empty_groups() {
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
        let events = BTreeMap::from([(0u64, vec![event(0, 0, 1.0), marker(4), event(8, 0, 2.0)])]);
        let processed = run(
            events,
            vec![PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::AllChannels,
            }],
        );
        assert_eq!(records(&processed, 0), [event(0, 0, 3.0), marker(4)]);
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
    fn frame_traces_are_sparse_and_relative_to_output_groups() {
        let events = BTreeMap::from([
            (100, vec![event(4, 0, 1.0), event(40, 0, 3.0)]),
            (108, vec![event(2, 1, 2.0), event(36, 1, 4.0)]),
            (200, vec![event(0, 0, 5.0), marker(2), event(4, 2, 6.0)]),
        ]);
        let steps = params(vec![
            PostProcessStep::GroupByTime { max_gap_ns: 10 },
            PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::LegacyTopology,
            },
        ]);
        let input = (events, static_params(10));
        let (expected, expected_params) =
            post_process_with_provenance(input.clone(), &steps).unwrap();
        let mut traces = BTreeMap::new();
        let (actual, actual_params) =
            post_process_with_frame_traces(input, &steps, &mut traces).unwrap();

        assert_eq!(actual.events, expected.events);
        assert_eq!(actual.provenance, expected.provenance);
        assert_eq!(
            serde_json::to_value(actual_params).unwrap(),
            serde_json::to_value(expected_params).unwrap()
        );
        assert_eq!(traces.keys().copied().collect::<Vec<_>>(), [104, 140]);
        for (key, points) in [
            (104, [[0.0, 3.0], [6.0, 2.0]]),
            (140, [[0.0, 7.0], [4.0, 4.0]]),
        ] {
            let trace = &traces[&key];
            assert!(trace.markers.is_none());
            let curves = trace.curves.as_ref().unwrap();
            assert_eq!(curves.len(), 1);
            assert_eq!(curves[0].points, points);
        }
    }

    #[test]
    fn frame_traces_follow_survivors_when_a_later_step_splits_the_frame() {
        let events = BTreeMap::from([(
            100,
            vec![
                event(5, 0, 1.0),
                event(10, 5, 2.0),
                event(500, 5, 3.0),
                event(508, 1, 4.0),
            ],
        )]);
        let steps = params(vec![
            PostProcessStep::LegacySplitMerge {},
            PostProcessStep::GroupByTime { max_gap_ns: 20 },
        ]);
        let mut traces = BTreeMap::new();
        let (point, _) =
            post_process_with_frame_traces((events, static_params(1)), &steps, &mut traces)
                .unwrap();

        assert_eq!(point.events.keys().copied().collect::<Vec<_>>(), [110, 600]);
        assert!(traces.keys().eq(point.events.keys()));
        assert_eq!(
            traces[&110].curves.as_ref().unwrap()[0].points,
            [[0.0, 3.0], [-5.0, 1.0]]
        );
        assert_eq!(
            traces[&600].curves.as_ref().unwrap()[0].points,
            [[0.0, 7.0], [8.0, 4.0]]
        );
    }

    #[test]
    fn frame_traces_keep_the_chain_when_a_survivor_is_absorbed_before_regrouping() {
        let events = BTreeMap::from([(
            100,
            vec![event(10, 0, 1.0), event(300, 5, 2.0), event(308, 1, 3.0)],
        )]);
        let steps = params(vec![
            PostProcessStep::LegacySplitMerge {},
            PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::AllChannels,
            },
            PostProcessStep::GroupByTime { max_gap_ns: 20 },
        ]);
        let mut traces = BTreeMap::new();
        post_process_with_frame_traces((events, static_params(1)), &steps, &mut traces).unwrap();
        let curves = traces[&110].curves.as_ref().unwrap();
        assert_eq!(curves.len(), 2);
        assert_eq!(curves[0].points, [[290.0, 5.0], [298.0, 3.0]]);
        assert_eq!(curves[1].points, [[0.0, 6.0], [290.0, 5.0]]);
    }

    #[test]
    fn frame_traces_skip_dropped_groups_and_nonmerges() {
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
        assert_eq!(result.events.len(), 1);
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
            &params(vec![PostProcessStep::GroupByTime { max_gap_ns: 1 }]),
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("whole point"), "{err}");

        let err = post_process_frame(
            vec![event(0, 0, 1.0)],
            &params(vec![PostProcessStep::DropBadBlocks {}]),
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("whole point"), "{err}");
    }
}
