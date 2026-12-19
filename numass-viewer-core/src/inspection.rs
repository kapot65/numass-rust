//! Indexed access to raw hardware frames, independent of event extraction.
use numass_processing::{
    debug_trace::{DebugTrace, trace_raw_frame},
    numass::{NumassMeta, protos::rsb_event},
    prepare::prepare_point,
    preprocess::TimestampParams,
    types::NumassFrameFast,
};
use serde::{Deserialize, Serialize};

/// One physical frame, including every channel at its prepared timestamp.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameView {
    /// Zero-based position in chronological order.
    pub index: usize,
    pub count: usize,
    pub time_ns: u64,
    pub trace: DebugTrace,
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
}

impl Inspection {
    pub fn open(
        meta: NumassMeta,
        point: rsb_event::Point,
        timestamps: TimestampParams,
    ) -> Result<Self, String> {
        let prepared = prepare_point(Some(&meta), point, timestamps).map_err(|e| e.to_string())?;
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
        Ok(Self { channels, starts })
    }

    /// Trace only the requested frame. No processing steps or scripts run.
    pub fn frame(&self, index: usize) -> Result<FrameView, String> {
        let count = self.starts.len();
        let Some(&start) = self.starts.get(index) else {
            return Err(format!(
                "frame index {index} out of bounds for {count} frames"
            ));
        };
        let end = self
            .starts
            .get(index + 1)
            .copied()
            .unwrap_or(self.channels.len());
        let mut raw = NumassFrameFast::new();
        for channel in &self.channels[start..end] {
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
        let mut trace = DebugTrace::default();
        trace_raw_frame(&raw, &mut trace);
        Ok(FrameView {
            index,
            count,
            time_ns: self.channels[start].time_ns,
            trace,
        })
    }
}

#[cfg(test)]
mod tests;
