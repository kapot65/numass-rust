//! Continuous trigger, physical frame and final-event views of an applied point.
mod thumbnail;

use std::{collections::BTreeMap, ops::Range};

use numass_processing::{prepare::RepairStats, preprocess::CUTOFF_BIN_SIZE, types::time_ns};
use serde::{Deserialize, Serialize};

use super::{Inspection, RawChannel};

/// Resolution of the time × amplitude density cells in a large projection.
pub const COLUMNS: usize = 512;
pub const ROWS: usize = 64;
const EXACT_LIMIT: usize = COLUMNS * ROWS;

/// Time columns for views with more than two physical frames per column on average.
pub const FRAME_COLUMNS: usize = 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineQuery {
    /// Half-open ns, intersected with the point domain. Empty intersections reset to full.
    pub window: Option<Range<i128>>,
    /// Hardware bin width, clamped to 1–1000 ms. Edge bins count in full.
    pub bin_ms: u16,
    pub each: bool,
    pub band: Option<Range<f32>>,
    pub context: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Timeline {
    pub domain: Range<i128>,
    pub window: Range<i128>,
    pub acquisition_ns: u64,
    pub bad: Vec<Range<i128>>,
    pub stats: RepairStats,
    /// Nonempty bins, or the strongest bin per column and series for large views.
    pub triggers: Vec<Trigger>,
    /// All visible physical frames, independent of the event band and context.
    pub frames: Vec<FrameMark>,
    pub events: Vec<Dot>,
    pub amplitude: Range<f32>,
    pub kev: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameMark {
    pub time_ns: i128,
    /// Physical index for a singleton; a density column has no selectable frame.
    pub frame: Option<u32>,
    pub count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Thumbnail {
    pub index: usize,
    pub time_ns: u64,
    pub processed: bool,
    pub curves: Vec<MiniCurve>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MiniCurve {
    pub channel: u8,
    /// [frame-relative ns including channel delay, ADC].
    pub points: Vec<[f32; 2]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Trigger {
    pub start_ns: i128,
    pub count: u32,
    pub channel: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dot {
    /// For a density cell these coordinates and channel describe its peak amplitude.
    pub time_ns: i128,
    pub amplitude: f32,
    pub channel: u8,
    /// Only an individual hit can be selected. Zoom to resolve a cell.
    pub frame: Option<u32>,
    pub matched: bool,
    pub count: u32,
}

#[derive(Clone)]
pub(super) struct Bounds {
    domain: Range<i128>,
    amplitude: Range<f32>,
}

impl Bounds {
    fn measure(end: i128, dots: impl Iterator<Item = Dot>) -> Self {
        let mut domain = 0..end;
        let mut low = f32::INFINITY;
        let mut high = f32::NEG_INFINITY;
        for dot in dots {
            domain.start = domain.start.min(dot.time_ns);
            domain.end = domain.end.max(dot.time_ns + 1);
            if dot.amplitude.is_finite() {
                low = low.min(dot.amplitude);
                high = high.max(dot.amplitude);
            }
        }
        let amplitude = if low > high {
            0.0..1.0
        } else {
            let padding = if low == high {
                (high.abs() * 0.05).max(0.5)
            } else {
                (high * 0.02 - low * 0.02).max(f32::EPSILON)
            };
            (low - padding).max(f32::MIN)..(high + padding).min(f32::MAX)
        };
        Self { domain, amplitude }
    }
}

impl Inspection {
    /// Read the last successful Apply without running processing or frame diagnostics.
    pub fn timeline(&self, query: &TimelineQuery) -> Result<Timeline, String> {
        let applied = self.applied.as_ref().ok_or("No applied point")?;
        let params = self.params.as_ref().map_err(String::clone)?;
        let acquisition_ns = time_ns(params.acquisition_time);
        let frame_len = i128::from(time_ns(params.frame_len));

        let dots = applied.hits.iter().map(|hit| {
            let frame = &self.channels[self.starts[hit.frame as usize]];
            Dot {
                time_ns: i128::from(frame.time_ns) + i128::from(hit.position) - frame_len,
                amplitude: hit.amplitude,
                channel: hit.channel,
                frame: Some(hit.frame),
                matched: hit.matches(query.band.as_ref()),
                count: 1,
            }
        });
        let Bounds { domain, amplitude } = applied
            .timeline_bounds
            .get_or_init(|| {
                let last = self
                    .channels
                    .last()
                    .expect("open requires a nonempty point");
                let end = i128::from(acquisition_ns).max(i128::from(last.time_ns) + 1);
                Bounds::measure(end, dots.clone())
            })
            .clone();
        let window = query
            .window
            .as_ref()
            .map(|w| w.start.max(domain.start)..w.end.min(domain.end))
            .filter(|w| !w.is_empty())
            .unwrap_or_else(|| domain.clone());
        let visible =
            dots.filter(|dot| window.contains(&dot.time_ns) && (query.context || dot.matched));
        let events = bundle(visible, &window, &amplitude);
        let block = i128::from(CUTOFF_BIN_SIZE);
        let bad = params
            .bad_blocks
            .iter()
            .map(|&index| {
                let start = index as i128 * block;
                start..start + block
            })
            .collect();
        let triggers = triggers(&self.channels, &window, query);
        let frames = self.frame_marks(&window);
        Ok(Timeline {
            window,
            domain,
            acquisition_ns,
            bad,
            stats: self.stats.clone(),
            triggers,
            frames,
            events,
            amplitude,
            kev: applied.settings.process.convert_to_kev,
        })
    }

    fn frame_marks(&self, window: &Range<i128>) -> Vec<FrameMark> {
        let time = |start: usize| i128::from(self.channels[start].time_ns);
        let lower_bound = |t| self.starts.partition_point(|&start| time(start) < t);
        let first = lower_bound(window.start);
        let end = lower_bound(window.end);
        let singleton = |index: usize| FrameMark {
            time_ns: time(self.starts[index]),
            frame: Some(index as u32),
            count: 1,
        };
        if end - first <= 2 * FRAME_COLUMNS {
            return (first..end).map(singleton).collect();
        }

        let span = window.end - window.start;
        let columns = FRAME_COLUMNS as i128;
        let mut marks = Vec::with_capacity(FRAME_COLUMNS);
        let mut index = first;
        while index < end {
            let mut mark = singleton(index);
            let column = density_column(mark.time_ns, window, FRAME_COLUMNS) as i128;
            // Round the exclusive edge up to the first ns in the next column.
            let edge = window.start + ((column + 1) * span + columns - 1) / columns;
            let next = lower_bound(edge);
            if next - index > 1 {
                mark.time_ns = window.start + (2 * column + 1) * span / (2 * columns);
                mark.frame = None;
                mark.count = (next - index) as u32;
            }
            marks.push(mark);
            index = next;
        }
        marks
    }
}

/// Column for a timestamp inside the half-open timeline window.
#[inline]
pub fn density_column(time: i128, window: &Range<i128>, columns: usize) -> usize {
    ((time - window.start) * columns as i128 / (window.end - window.start)) as usize
}

/// Precompute the amplitude scale once per projection so aggregation and
/// rendering round the same way at row boundaries.
pub struct DensityRows {
    low: f64,
    scale: f64,
}

impl DensityRows {
    #[inline]
    pub fn new(amplitude: &Range<f32>) -> Self {
        let low = f64::from(amplitude.start);
        let scale = ROWS as f64 / (f64::from(amplitude.end) - low);
        Self { low, scale }
    }

    #[inline]
    pub fn index(&self, amplitude: f32) -> usize {
        (((f64::from(amplitude) - self.low) * self.scale) as usize).min(ROWS - 1)
    }
}

fn bundle(
    mut visible: impl Iterator<Item = Dot>,
    window: &Range<i128>,
    amplitude: &Range<f32>,
) -> Vec<Dot> {
    let exact: Vec<_> = visible.by_ref().take(EXACT_LIMIT + 1).collect();
    if exact.len() <= EXACT_LIMIT {
        return exact;
    }

    let rows = DensityRows::new(amplitude);
    let mut cells = vec![None::<Dot>; COLUMNS * ROWS * 2];
    for dot in exact.into_iter().chain(visible) {
        let column = density_column(dot.time_ns, window, COLUMNS);
        let cell = column * ROWS + rows.index(dot.amplitude);
        let slot = &mut cells[cell * 2 + usize::from(dot.matched)];
        if let Some(peak) = slot {
            let count = peak.count.saturating_add(1);
            if dot.amplitude > peak.amplitude {
                *peak = dot;
            }
            peak.count = count;
            peak.frame = None;
        } else {
            *slot = Some(dot);
        }
    }
    cells.into_iter().flatten().collect()
}

fn triggers(channels: &[RawChannel], window: &Range<i128>, query: &TimelineQuery) -> Vec<Trigger> {
    let mut bins = trigger_bins(channels, window, query);
    let exact: Vec<_> = bins.by_ref().take(EXACT_LIMIT + 1).collect();
    if exact.len() <= EXACT_LIMIT {
        return exact;
    }

    let mut peaks = BTreeMap::<_, Trigger>::new();
    for bin in exact.into_iter().chain(bins) {
        let x = density_column(bin.start_ns.max(window.start), window, COLUMNS);
        let peak = peaks.entry((x, bin.channel)).or_insert_with(|| bin.clone());
        if bin.count > peak.count {
            *peak = bin;
        }
    }
    let mut result: Vec<_> = peaks.into_values().collect();
    result.sort_unstable_by_key(|bin| (bin.start_ns, bin.channel));
    result
}

fn trigger_bins(
    channels: &[RawChannel],
    window: &Range<i128>,
    query: &TimelineQuery,
) -> impl Iterator<Item = Trigger> {
    let width = i128::from(query.bin_ms.clamp(1, 1000)) * 1_000_000;
    let first = window.start.div_euclid(width) * width;
    let start = channels.partition_point(|c| i128::from(c.time_ns) < first);
    let each = query.each;
    let bin = move |c: &RawChannel| i128::from(c.time_ns) / width * width;
    channels[start..]
        .chunk_by(move |a, b| bin(a) == bin(b))
        .take_while(move |group| bin(&group[0]) < window.end)
        .flat_map(move |group| {
            let start_ns = bin(&group[0]);
            let mut counts = BTreeMap::<_, u32>::new();
            for member in group {
                let count = counts.entry(each.then_some(member.id)).or_default();
                *count = count.saturating_add(1);
            }
            counts.into_iter().map(move |(channel, count)| Trigger {
                start_ns,
                count,
                channel,
            })
        })
}

#[cfg(test)]
mod tests;
