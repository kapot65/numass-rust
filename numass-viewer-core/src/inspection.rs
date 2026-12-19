//! Raw frame access and optional event extraction for one prepared point.
use std::ops::Range;

use numass_processing::{
    debug_trace::{DebugTrace, trace_raw_frame},
    histogram::PointHistogram,
    numass::{NumassMeta, protos::rsb_event},
    postprocess::post_process,
    prepare::prepare_point,
    preprocess::{
        Baseline, PreprocessStep, StaticPointParams, TimestampParams, apply_waveforms_borrowed,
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
    pub count: usize,
    pub time_ns: u64,
    pub trace: DebugTrace,
}

/// Matches in chronological order, with each physical frame listed only once.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Selection {
    pub frames: Vec<u32>,
    pub events: usize,
}

struct RawChannel {
    time_ns: u64,
    id: u8,
    data: Vec<u8>,
}

/// Owns the original sample buffers. Offsets index runs of equal timestamps
/// without storing references into the point or allocating a map per frame.
pub struct Inspection {
    channels: Vec<RawChannel>,
    starts: Vec<usize>,
    params: Result<StaticPointParams, String>,
    hits: Vec<(u32, f32)>,
}

impl Inspection {
    pub fn open(
        meta: NumassMeta,
        point: rsb_event::Point,
        timestamps: TimestampParams,
    ) -> Result<Self, String> {
        let prepared = prepare_point(Some(&meta), point, timestamps).map_err(|e| e.to_string())?;
        // Metadata needs the original block layout. Its failure must not block raw access.
        let params = StaticPointParams::from_prepared_point(Some(meta), &prepared.point)
            .map_err(|e| e.to_string());
        let mut channels = Vec::new();
        for channel in prepared.point.channels {
            // trace_raw_frame uses a one-based u8 channel label.
            if channel.id >= u64::from(u8::MAX) {
                return Err(format!("invalid raw channel id {}", channel.id));
            }
            for block in channel.blocks {
                for frame in block.frames {
                    channels.push(RawChannel {
                        time_ns: frame.time,
                        id: channel.id as u8,
                        data: frame.data,
                    });
                }
            }
        }
        if channels.is_empty() {
            return Err("point has no frames after timestamp preparation".into());
        }
        channels.sort_unstable_by_key(|channel| channel.time_ns);
        let mut starts = vec![0];
        for i in 1..channels.len() {
            if channels[i].time_ns != channels[i - 1].time_ns {
                starts.push(i);
            }
        }
        Ok(Self {
            channels,
            starts,
            params,
            hits: Vec::new(),
        })
    }

    /// Number of physical frames, including those without events.
    pub fn count(&self) -> usize {
        self.starts.len()
    }

    /// Run the batch pipeline on the timestamps already prepared by `open`.
    pub fn process(&mut self, settings: &ViewerState) -> Result<PointHistogram, String> {
        self.hits = Vec::new();
        let params = self.params.clone()?;
        let events = self.extract(settings, &params)?;
        let (events, _) =
            post_process((events, params), &settings.post_process).map_err(|e| e.to_string())?;
        let mut histogram = PointHistogram::from(settings.histogram.clone());
        let mut hits = Vec::new();
        // Both sequences are chronological, but DropBadBlocks can remove entire frames.
        let mut physical = 0..self.count();
        for (time, records) in events {
            let index = physical
                .find(|&i| self.channels[self.starts[i]].time_ns == time)
                .ok_or_else(|| format!("no physical frame at {time} ns"))?;
            let index = u32::try_from(index).map_err(|_| "too many frames for selection")?;
            for (_, event) in records {
                if let FrameEvent::Event {
                    channel, amplitude, ..
                } = event
                {
                    histogram.add(channel, amplitude);
                    hits.push((index, amplitude));
                }
            }
        }
        self.hits = hits;
        Ok(histogram)
    }

    /// Match final events in `[min, max)`, or all events regardless of histogram limits.
    /// Empty before processing or after a failed run.
    pub fn select(&self, band: Option<Range<f32>>) -> Selection {
        let mut selection = Selection::default();
        for &(index, amplitude) in &self.hits {
            if band.as_ref().is_none_or(|range| range.contains(&amplitude)) {
                selection.events += 1;
                if selection.frames.last() != Some(&index) {
                    selection.frames.push(index);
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
    ) -> Result<NumassEvents, String> {
        if !settings.preprocess.steps.iter().all(frame_local) {
            #[cfg(target_arch = "wasm32")]
            check_wasm_budget(
                self.channels.iter().map(|c| c.data.len() as u64).sum(),
                self.channels.len(),
                self.count(),
            )?;
            return self.extract_frames(0..self.count(), settings, params);
        }

        let mut events = NumassEvents::new();
        let mut start = 0;
        while start < self.count() {
            let end = self.batch_end(start);
            events.extend(self.extract_frames(start..end, settings, params)?);
            start = end;
        }
        Ok(events)
    }

    fn extract_frames(
        &self,
        frames: Range<usize>,
        settings: &ViewerState,
        params: &StaticPointParams,
    ) -> Result<NumassEvents, String> {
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
        extract_processed(&processed, &detection, &settings.process).map_err(|e| e.to_string())
    }

    /// Trace only the requested frame. No processing steps or scripts run.
    pub fn frame(&self, index: usize) -> Result<FrameView, String> {
        let (time_ns, raw) = self.raw_frame(index)?;
        let mut trace = DebugTrace::default();
        trace_raw_frame(&raw, &mut trace);
        Ok(FrameView {
            index,
            count: self.count(),
            time_ns,
            trace,
        })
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
