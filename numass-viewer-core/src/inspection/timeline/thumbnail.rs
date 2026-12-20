use numass_processing::types::TICK_NS;

use super::{Inspection, MiniCurve, Thumbnail};
use crate::inspection::frame_local;

impl Inspection {
    /// Read the physical frame for hover without building traces or extracting events.
    pub fn thumbnail(&self, index: usize) -> Result<Thumbnail, String> {
        let (time_ns, raw) = self.raw_frame(index)?;
        if let Some(applied) = &self.applied
            // Without retained buffers, processed() would replay the entire chain.
            && (applied.point.is_some() || applied.settings.preprocess.steps.iter().all(frame_local))
            && let Ok(frame) = applied.processed(time_ns, &raw)
            && frame.values().any(|data| !data.samples.is_empty())
        {
            let curves = frame
                .iter()
                .map(|(&channel, data)| {
                    curve(channel, data.delay, data.samples.len(), |i| {
                        data.samples.read(i)
                    })
                })
                .collect();
            return Ok(Thumbnail {
                index,
                time_ns,
                processed: true,
                curves,
            });
        }
        let curves = raw
            .into_iter()
            .map(|(channel, samples)| curve(channel, 0, samples.len(), |i| f32::from(samples[i])))
            .collect();
        Ok(Thumbnail {
            index,
            time_ns,
            processed: false,
            curves,
        })
    }
}

fn curve(channel: u8, delay: usize, len: usize, sample: impl Fn(usize) -> f32) -> MiniCurve {
    let point = |i| [(delay + i) as f32 * f32::from(TICK_NS), sample(i)];
    const LIMIT: usize = 400;
    if len <= LIMIT {
        return MiniCurve {
            channel,
            points: (0..len).map(point).collect(),
        };
    }

    // Reserve the two endpoints, then keep each interior bucket's extrema in sample order.
    let mut points = Vec::with_capacity(LIMIT);
    points.push(point(0));
    let width = (len - 2).div_ceil((LIMIT - 2) / 2);
    for start in (1..len - 1).step_by(width) {
        let mut low = (start, sample(start));
        let mut high = low;
        for i in start + 1..(start + width).min(len - 1) {
            let y = sample(i);
            if y < low.1 {
                low = (i, y);
            } else if y > high.1 {
                high = (i, y);
            }
        }
        points.push(point(low.0.min(high.0)));
        if low.0 != high.0 {
            points.push(point(low.0.max(high.0)));
        }
    }
    points.push(point(len - 1));
    MiniCurve { channel, points }
}
