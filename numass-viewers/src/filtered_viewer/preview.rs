use std::{collections::BTreeMap, ops::Range, path::Path, sync::Arc};

use numass_processing::{
    debug_trace::{DebugTrace, trace_postprocess_events, trace_processed_frame, trace_raw_frame},
    error::NumassError,
    numass::protos::rsb_event,
    postprocess::{PostProcessParams, post_process_with_frame_traces},
    prepare::prepare_point,
    preprocess::{
        PreprocessParams, ProcessedPoint, StaticPointParams, TimestampParams, extract_waveforms,
    },
    process::{ProcessParams, detect_frame, extract_frame, extract_processed},
    storage::{load_meta, load_point},
    types::{FrameEvent, NumassEvents, NumassFrameFast},
};

pub(super) struct Source {
    pub point: Arc<rsb_event::Point>,
    pub params: StaticPointParams,
    pub timestamps: TimestampParams,
}

impl Source {
    async fn load(path: &Path, timestamps: TimestampParams) -> Result<Self, NumassError> {
        let meta = load_meta(path).await?;
        let point = prepare_point(meta.as_ref(), load_point(path).await?, timestamps)?.point;
        let params = StaticPointParams::from_prepared_point(meta, &point)?;
        Ok(Self {
            point: Arc::new(point),
            params,
            timestamps,
        })
    }
}

/// The applied pipeline and its outputs travel together. UI edits are drafts until reapply.
pub(super) struct Preview {
    pub source: Source,
    pub preprocess: PreprocessParams,
    pub process: ProcessParams,
    pub processed: ProcessedPoint,
    pub all_frames: Vec<u64>,
    pub triggers: Vec<u64>,

    events: NumassEvents,
    merges: BTreeMap<u64, DebugTrace>,
}

impl Preview {
    pub async fn load(
        path: &Path,
        previous: Option<Source>,
        preprocess: PreprocessParams,
        process: ProcessParams,
        postprocess: PostProcessParams,
        range: Range<f32>,
    ) -> Result<Self, NumassError> {
        let source = match previous.filter(|source| source.timestamps == preprocess.timestamps) {
            Some(source) => source,
            None => Source::load(path, preprocess.timestamps).await?,
        };
        Self::build(source, preprocess, process, postprocess, range).await
    }

    pub(super) async fn build(
        source: Source,
        preprocess: PreprocessParams,
        process: ProcessParams,
        postprocess: PostProcessParams,
        range: Range<f32>,
    ) -> Result<Self, NumassError> {
        let raw = extract_waveforms(&source.point);
        let processed =
            crate::worker::apply_waveforms_borrowed(&raw, &preprocess.steps, Some(&source.params))
                .await?;
        let all_frames = raw.keys().copied().collect::<Vec<_>>();
        let detection = raw
            .into_iter()
            .map(|(time, frame)| {
                (
                    time,
                    detect_frame(&frame, process.algorithm.reset_detection()),
                )
            })
            .collect();
        let events = extract_processed(&processed, &detection, &process)?;
        drop(detection);
        let mut merges = BTreeMap::new();
        let input = (events, source.params.clone());
        let (events, _) = post_process_with_frame_traces(input, &postprocess, &mut merges)?;
        let triggers = events
            .iter()
            .filter_map(|(&time, records)| {
                records.iter().any(|(_, event)| {
                matches!(event, FrameEvent::Event { amplitude, .. } if range.contains(amplitude))
            }).then_some(time)
            })
            .collect();
        Ok(Self {
            source,
            preprocess,
            process,
            processed,
            all_frames,
            triggers,
            events,
            merges,
        })
    }

    pub fn trace_frame(
        &self,
        time: u64,
        raw: &NumassFrameFast<'_>,
        trace: &mut DebugTrace,
    ) -> Result<(), NumassError> {
        let processed = &self.processed[&time];
        trace_raw_frame(raw, trace);
        trace_processed_frame(processed, trace);
        let detection = detect_frame(raw, self.process.algorithm.reset_detection());
        // Only extraction geometry is frame-local. Final markers come from the applied point.
        extract_frame(processed, &detection, &self.process.algorithm, Some(trace))?;
        if let Some(links) = self.merges.get(&time) {
            for curve in links.curves.iter().flatten() {
                trace.curve(curve.clone());
            }
        }
        if let Some(events) = self.events.get(&time) {
            trace_postprocess_events(events, trace);
        }
        Ok(())
    }
}
