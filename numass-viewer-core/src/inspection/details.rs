use std::borrow::Cow;

use numass_processing::{
    debug_trace::{DebugTrace, TraceMarker, TraceMarkers, trace_processed_frame},
    error::NumassError,
    postprocess::post_process_with_frame_traces,
    preprocess::{
        Baseline, PreprocessStep, ProcessedFrame, StaticPointParams, apply_frame,
        trace_waveforms_borrowed,
    },
    process::{detect_frame, extract_frame},
    types::{FrameEvent, NumassEvent, NumassFrameFast},
    viewer::ViewerState,
};

use super::{Applied, FrameDetails, Hit};

impl Applied {
    fn frame_hits(&self, index: usize) -> &[Hit] {
        let start = self
            .hits
            .partition_point(|hit| (hit.frame as usize) < index);
        let tail = &self.hits[start..];
        &tail[..tail.partition_point(|hit| hit.frame as usize == index)]
    }

    pub(super) fn details(
        &self,
        index: usize,
        time: u64,
        raw: &NumassFrameFast<'_>,
        params: &StaticPointParams,
    ) -> FrameDetails {
        let trace = self
            .script_trace(time, raw, params)
            .unwrap_or_else(|error| {
                let mut trace = DebugTrace::default();
                trace.log(format!("Luau trace unavailable: {error}"), None);
                trace
            });
        let mut details = FrameDetails::new(&self.settings, trace);
        let result = self
            .processed(time, raw)
            .and_then(|frame| details.diagnose(&self.settings, time, raw, params, &frame));
        if let Err(error) = result {
            details
                .diagnostics
                .log(format!("Frame diagnostics: {error}"), None);
        }
        details.finish(self.frame_hits(index).iter().map(|hit| {
            (
                hit.ordinal as usize,
                hit.position,
                hit.channel,
                hit.amplitude,
            )
        }))
    }

    pub(super) fn script_trace(
        &self,
        time: u64,
        raw: &NumassFrameFast<'_>,
        params: &StaticPointParams,
    ) -> Result<DebugTrace, NumassError> {
        let mut trace = DebugTrace::default();
        let Some(point) = &self.point else {
            return Ok(trace);
        };
        let steps = &self.settings.preprocess.steps;
        // Only the final samples are retained, not intermediate point peaks.
        // A singleton has all the inputs needed to reproduce those peaks.
        let end = steps
            .iter()
            .position(|step| {
                point.len() > 1 && matches!(step, PreprocessStep::Baseline(Baseline::Point { .. }))
            })
            .unwrap_or(steps.len());
        let (available, unavailable) = steps.split_at(end);
        let script = |step: &PreprocessStep| matches!(step, PreprocessStep::Script { .. });
        if available.iter().any(script) {
            // This API discards scratch samples. Pass only one borrowed frame,
            // never the applied buffers or the other frames in the point.
            trace = trace_waveforms_borrowed(
                &[(time, raw.clone())].into(),
                available,
                Some(params),
                time,
            )?;
        }
        if unavailable.iter().any(script) {
            trace.log(
                "Luau trace unavailable after Baseline::Point: point statistics not retained",
                None,
            );
        }
        Ok(trace)
    }

    pub(super) fn processed(
        &self,
        time: u64,
        raw: &NumassFrameFast<'_>,
    ) -> Result<Cow<'_, ProcessedFrame>, NumassError> {
        match &self.point {
            Some(point) => point
                .get(&time)
                .map(Cow::Borrowed)
                .ok_or_else(|| NumassError::data(format!("missing processed frame at {time} ns"))),
            None => apply_frame(raw, &self.settings.preprocess.steps, None).map(Cow::Owned),
        }
    }
}

impl FrameDetails {
    fn new(settings: &ViewerState, diagnostics: DebugTrace) -> Self {
        Self {
            processed: Vec::new(),
            diagnostics,
            final_events: Vec::new(),
            links: Vec::new(),
            kev: settings.process.convert_to_kev,
        }
    }

    pub(super) fn preview(
        settings: &ViewerState,
        time: u64,
        raw: &NumassFrameFast<'_>,
        params: &StaticPointParams,
        frame: &ProcessedFrame,
        diagnostics: DebugTrace,
    ) -> Result<Self, NumassError> {
        let mut details = Self::new(settings, diagnostics);
        let records = details.diagnose(settings, time, raw, params, frame)?;
        Ok(details.finish(records.into_iter().enumerate().filter_map(
            |(ordinal, (position, event))| match event {
                FrameEvent::Event {
                    channel, amplitude, ..
                } => Some((ordinal, position, channel, amplitude)),
                _ => None,
            },
        )))
    }

    fn finish(mut self, hits: impl Iterator<Item = (usize, u64, u8, f32)>) -> Self {
        let unit = if self.kev { "keV" } else { "ADC" };
        for (ordinal, position, channel, amplitude) in hits {
            let label = channel + 1;
            self.final_events.push(
                TraceMarkers::new(vec![[position as f64, amplitude as f64]])
                    .named(format!("post #{ordinal} ch #{label}"))
                    .channel(channel)
                    .shape(TraceMarker::Square)
                    .filled(true),
            );
            self.diagnostics.log(
                format!("Final #{ordinal} ch #{label} at {position} ns: {amplitude} {unit}"),
                None,
            );
        }
        if self.final_events.is_empty() {
            self.diagnostics.log("No final events", None);
        }
        self
    }

    fn diagnose(
        &mut self,
        settings: &ViewerState,
        time: u64,
        raw: &NumassFrameFast<'_>,
        params: &StaticPointParams,
        frame: &ProcessedFrame,
    ) -> Result<Vec<NumassEvent>, NumassError> {
        let mut waveform = DebugTrace::default();
        trace_processed_frame(frame, &mut waveform);
        self.processed = waveform.curves.unwrap_or_default();

        let algorithm = &settings.process.algorithm;
        let detection = detect_frame(raw, algorithm.reset_detection());
        let trace = &mut self.diagnostics;
        let mut events = extract_frame(frame, &detection, algorithm, Some(trace))?;
        let count = event_count(&events);
        trace.log(
            format!("{algorithm:?}: {count} extracted events (ADC)"),
            None,
        );
        for (i, (position, event)) in events.iter().enumerate() {
            let value = match event {
                FrameEvent::Event {
                    channel, amplitude, ..
                } => format!("ch #{}: {amplitude} ADC", channel + 1),
                other => format!("{other:?}"),
            };
            trace.log(format!("Extracted #{i} at {position} ns: {value}"), None);
        }
        settings.process.calibrate_events(&mut events)?;
        if settings.post_process.steps.is_empty() {
            return Ok(events);
        }
        // The single-frame API rejects DropBadBlocks. A singleton with the real
        // time key preserves step order and discards links for excluded frames.
        let mut traces = std::collections::BTreeMap::new();
        let (mut result, _) = post_process_with_frame_traces(
            ([(time, events)].into(), params.clone()),
            &settings.post_process,
            &mut traces,
        )?;
        self.links = traces
            .remove(&time)
            .and_then(|trace| trace.curves)
            .unwrap_or_default();
        if let Some(records) = result.remove(&time) {
            let merged = self.links.len();
            let excluded = count.saturating_sub(event_count(&records) + merged);
            if merged + excluded > 0 {
                trace.log(
                    format!("Postprocessing: {merged} merged, {excluded} excluded"),
                    None,
                );
            }
            Ok(records)
        } else {
            trace.log("DropBadBlocks: frame excluded", None);
            Ok(Vec::new())
        }
    }
}

fn event_count(events: &[NumassEvent]) -> usize {
    events
        .iter()
        .filter(|(_, event)| matches!(event, FrameEvent::Event { .. }))
        .count()
}
