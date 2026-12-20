//! Raw frame access and optional event extraction for one prepared point.
mod details;
mod preview;
pub mod timeline;

use std::{ops::Range, sync::OnceLock};

use numass_processing::{
    debug_trace::{DebugTrace, TraceCurve, TraceMarkers, trace_raw_frame},
    histogram::PointHistogram,
    numass::{NumassMeta, protos::rsb_event},
    postprocess::post_process,
    prepare::{RepairStats, prepare_point_with_origins},
    preprocess::{
        Baseline, PreprocessStep, ProcessedPoint, StaticPointParams, TimestampParams,
        apply_waveforms_borrowed,
    },
    process::{detect_frame, extract_processed},
    types::{FrameEvent, NumassEvents, NumassFrameFast, NumassWaveformsFast},
    viewer::ViewerState,
};
use serde::{Deserialize, Serialize};

const BATCH_FRAMES: usize = 4096;
const BATCH_BYTES: usize = 16 << 20;

/// One physical frame, including every channel at its prepared timestamp.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameView {
    /// Zero-based position in chronological order.
    pub index: usize,
    /// Zero-based input ordinal of the first retained member in channel/block/frame order.
    pub origin: u64,
    pub count: usize,
    pub time_ns: u64,
    pub trace: DebugTrace,
    pub details: Option<FrameDetails>,
}

/// A draft waveform, or just the raw frame when exact processing is unavailable.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FramePreview {
    pub frame: FrameView,
    /// Present only for raw-only previews (`frame.details == None`), without a UI prefix.
    pub requires_apply: Option<String>,
}

/// Waveform and diagnostics for one frame. Times are frame-relative ns.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameDetails {
    pub processed: Vec<TraceCurve>,
    /// Script and extraction geometry in ADC, with the combined frame log.
    pub diagnostics: DebugTrace,
    pub final_events: Vec<TraceMarkers>,
    pub links: Vec<TraceCurve>,
    /// Only final events and merge links use keV when enabled.
    pub kev: bool,
}

/// Matches in chronological order, with each physical frame listed only once.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Selection {
    pub frames: Vec<u32>,
    pub events: usize,
}

struct RawChannel {
    origin: u64,
    time_ns: u64,
    id: u8,
    data: Vec<u8>,
}

struct Hit {
    frame: u32,
    position: u64,
    channel: u8,
    amplitude: f32,
    // Marker labels use the record index, including resets and overflows.
    ordinal: u32,
}

impl Hit {
    fn matches(&self, band: Option<&Range<f32>>) -> bool {
        band.is_none_or(|range| range.contains(&self.amplitude))
    }
}

struct Applied {
    settings: ViewerState,
    hits: Vec<Hit>,
    timeline_bounds: OnceLock<timeline::Bounds>,
    // Only point-wide pipelines need the applied samples after extraction.
    point: Option<ProcessedPoint>,
}

/// Owns the original sample buffers. Offsets index runs of equal timestamps
/// without storing references into the point or allocating a map per frame.
pub struct Inspection {
    channels: Vec<RawChannel>,
    starts: Vec<usize>,
    timestamps: TimestampParams,
    stats: RepairStats,
    params: Result<StaticPointParams, String>,
    applied: Option<Applied>,
}

impl Inspection {
    pub fn open(
        meta: NumassMeta,
        point: rsb_event::Point,
        timestamps: TimestampParams,
    ) -> Result<Self, String> {
        let mut origins = Vec::new();
        let prepared = prepare_point_with_origins(Some(&meta), point, timestamps, |origin| {
            origins.push(origin)
        })
        .map_err(|e| e.to_string())?;
        // Metadata needs the original block layout. Its failure must not block raw access.
        let params = StaticPointParams::from_prepared_point(Some(meta), &prepared.point)
            .map_err(|e| e.to_string());
        let mut channels = Vec::with_capacity(origins.len());
        for channel in prepared.point.channels {
            // trace_raw_frame uses a one-based u8 channel label.
            if channel.id >= u64::from(u8::MAX) {
                return Err(format!("invalid raw channel id {}", channel.id));
            }
            for block in channel.blocks {
                for frame in block.frames {
                    channels.push(RawChannel {
                        origin: origins[channels.len()],
                        time_ns: frame.time,
                        id: channel.id as u8,
                        data: frame.data,
                    });
                }
            }
        }
        drop(origins);
        if channels.is_empty() {
            return Err("point has no frames after timestamp preparation".into());
        }
        // Keep the first input member as the deterministic representative of a trigger.
        channels.sort_unstable_by_key(|channel| (channel.time_ns, channel.origin));
        let mut starts = vec![0];
        for i in 1..channels.len() {
            if channels[i].time_ns != channels[i - 1].time_ns {
                starts.push(i);
            }
        }
        Ok(Self {
            channels,
            starts,
            timestamps,
            stats: prepared.stats,
            params,
            applied: None,
        })
    }

    /// Number of physical frames, including those without events.
    pub fn count(&self) -> usize {
        self.starts.len()
    }

    /// Find the physical frame containing any retained member after reopening the same source.
    /// Dropped or unknown ordinals return `None`.
    pub fn locate(&self, origin: u64) -> Option<usize> {
        // Only needed once per reload, so scan instead of keeping a reverse index.
        let member = self.channels.iter().position(|c| c.origin == origin)?;
        Some(self.starts.partition_point(|&start| start <= member) - 1)
    }

    /// Run the batch pipeline on the timestamps already prepared by `open`.
    pub fn process(&mut self, settings: &ViewerState) -> Result<PointHistogram, String> {
        self.applied = None;
        let count = u32::try_from(self.count()).map_err(|_| "too many frames for selection")?;
        let params = self.params.clone()?;
        let (events, point) = self.extract(settings, &params)?;
        let (events, _) =
            post_process((events, params), &settings.post_process).map_err(|e| e.to_string())?;
        let mut histogram = PointHistogram::from(settings.histogram.clone());
        let mut hits = Vec::new();
        // Both sequences are chronological, but DropBadBlocks can remove entire frames.
        let mut physical = 0..count;
        for (time, records) in events {
            let index = physical
                .find(|&i| self.channels[self.starts[i as usize]].time_ns == time)
                .ok_or_else(|| format!("no physical frame at {time} ns"))?;
            for (ordinal, (position, event)) in records.into_iter().enumerate() {
                if let FrameEvent::Event {
                    channel, amplitude, ..
                } = event
                {
                    histogram.add(channel, amplitude);
                    hits.push(Hit {
                        frame: index,
                        position,
                        channel,
                        amplitude,
                        ordinal: u32::try_from(ordinal).map_err(|_| "too many records in frame")?,
                    });
                }
            }
        }
        self.applied = Some(Applied {
            settings: settings.clone(),
            hits,
            timeline_bounds: OnceLock::new(),
            point,
        });
        Ok(histogram)
    }

    /// Physical frames without a final event on any channel, independent of the band.
    pub fn empty_frames(&self) -> Vec<u32> {
        let Some(applied) = &self.applied else {
            return Vec::new();
        };
        // Hits are chronological. Emit the gaps once, even for multi-hit frames.
        let mut empty = Vec::new();
        let mut next = 0;
        for hit in &applied.hits {
            if hit.frame >= next {
                empty.extend(next..hit.frame);
                next = hit.frame + 1;
            }
        }
        empty.extend(next..self.count() as u32);
        empty
    }

    /// Match final events in `[min, max)`, or all events regardless of histogram limits.
    /// Empty before processing or after a failed run.
    pub fn select(&self, band: Option<Range<f32>>) -> Selection {
        let mut selection = Selection::default();
        let Some(applied) = &self.applied else {
            return selection;
        };
        for hit in &applied.hits {
            if hit.matches(band.as_ref()) {
                selection.events += 1;
                if selection.frames.last() != Some(&hit.frame) {
                    selection.frames.push(hit.frame);
                }
            }
        }
        selection
    }

    fn batch_end(&self, start: usize) -> usize {
        let limit = (start + BATCH_FRAMES).min(self.count());
        let mut bytes = 0;
        for index in start..limit {
            for channel in self.frame_channels(index) {
                bytes += channel.data.len();
                if bytes > BATCH_BYTES {
                    // An oversized physical frame must run alone, never split by channel.
                    return index.max(start + 1);
                }
            }
        }
        limit
    }

    fn extract(
        &self,
        settings: &ViewerState,
        params: &StaticPointParams,
    ) -> Result<(NumassEvents, Option<ProcessedPoint>), String> {
        if !settings.preprocess.steps.iter().all(frame_local) {
            #[cfg(target_arch = "wasm32")]
            check_wasm_budget(
                self.channels.iter().map(|c| c.data.len() as u64).sum(),
                self.channels.len(),
                self.count(),
            )?;
            let (events, point) = self.extract_frames(0..self.count(), settings, params)?;
            return Ok((events, Some(point)));
        }

        let mut events = NumassEvents::new();
        let mut start = 0;
        while start < self.count() {
            let end = self.batch_end(start);
            let (batch, _) = self.extract_frames(start..end, settings, params)?;
            events.extend(batch);
            start = end;
        }
        Ok((events, None))
    }

    fn extract_frames(
        &self,
        frames: Range<usize>,
        settings: &ViewerState,
        params: &StaticPointParams,
    ) -> Result<(NumassEvents, ProcessedPoint), String> {
        let raw = frames
            .map(|index| self.raw_frame(index))
            .collect::<Result<NumassWaveformsFast<'_>, _>>()?;
        let processed = apply_waveforms_borrowed(&raw, &settings.preprocess.steps, Some(params))
            .map_err(|e| e.to_string())?;
        let reset = settings.process.algorithm.reset_detection();
        let detection = raw
            .into_iter()
            .filter_map(|(time, frame)| {
                let found = detect_frame(&frame, reset);
                (found.reset.is_some() || !found.overflow.is_empty()).then_some((time, found))
            })
            .collect();
        let events = extract_processed(&processed, &detection, &settings.process)
            .map_err(|e| e.to_string())?;
        Ok((events, processed))
    }

    /// Trace only the requested frame, with details from the last successful run.
    pub fn frame(&self, index: usize) -> Result<FrameView, String> {
        let (time_ns, raw) = self.raw_frame(index)?;
        let mut frame = self.raw_view(index, time_ns, &raw);
        frame.details = self
            .applied
            .as_ref()
            .zip(self.params.as_ref().ok())
            .map(|(applied, params)| applied.details(index, time_ns, &raw, params));
        Ok(frame)
    }

    fn raw_view(&self, index: usize, time_ns: u64, raw: &NumassFrameFast<'_>) -> FrameView {
        let mut trace = DebugTrace::default();
        trace_raw_frame(raw, &mut trace);
        FrameView {
            index,
            origin: self.channels[self.starts[index]].origin,
            count: self.count(),
            time_ns,
            trace,
            details: None,
        }
    }

    fn frame_channels(&self, index: usize) -> &[RawChannel] {
        let end = self
            .starts
            .get(index + 1)
            .copied()
            .unwrap_or(self.channels.len());
        &self.channels[self.starts[index]..end]
    }

    fn raw_frame(&self, index: usize) -> Result<(u64, NumassFrameFast<'_>), String> {
        let count = self.count();
        if index >= count {
            return Err(format!(
                "frame index {index} out of bounds for {count} frames"
            ));
        }
        let channels = self.frame_channels(index);
        let mut raw = NumassFrameFast::new();
        for channel in channels {
            let samples = if channel.data.is_empty() {
                &[][..]
            } else {
                bytemuck::try_cast_slice(&channel.data).map_err(|e| {
                    format!(
                        "invalid samples in frame {index}, channel {}: {e}",
                        channel.id
                    )
                })?
            };
            raw.insert(channel.id, samples);
        }
        Ok((channels[0].time_ns, raw))
    }
}

fn frame_local(step: &PreprocessStep) -> bool {
    match step {
        // Merge sums channels within one physical frame. Scripts can share VM state.
        PreprocessStep::Fir { .. }
        | PreprocessStep::Invert {}
        | PreprocessStep::Merge {}
        | PreprocessStep::Baseline(Baseline::Head { .. } | Baseline::Constant(_)) => true,
        PreprocessStep::Baseline(Baseline::Point { .. }) | PreprocessStep::Script { .. } => false,
    }
}

#[cfg(any(target_arch = "wasm32", test))]
fn check_wasm_budget(sample_bytes: u64, channels: usize, frames: usize) -> Result<(), String> {
    // Raw i16 and processed f16 coexist. Estimate channel buffers and per-frame
    // maps separately, leaving 1 GiB of wasm32 address space for scratch and fragmentation.
    let bytes = 2 * sample_bytes + 128 * channels as u64 + 384 * frames as u64;
    if bytes > 3 << 30 {
        return Err(
            "Point too large for browser processing; raw frames are still available".into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests;
