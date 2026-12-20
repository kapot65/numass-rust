use super::{Band, Chart, FrameView, Message, Preview, Task, Viewer};
use numass_processing::debug_trace::DebugTrace;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy)]
pub enum Layer {
    Raw,
    Pre,
    Process,
    Post,
}

pub(in crate::app) struct WaveformOptions {
    pub(super) raw: bool,
    pub(super) pre: bool,
    pub(super) process: bool,
    pub(super) post: bool,
    pub(super) log_open: bool,
    pub(super) hidden: BTreeSet<u8>,
}

impl Default for WaveformOptions {
    fn default() -> Self {
        Self {
            raw: false,
            pre: true,
            process: true,
            post: true,
            log_open: false,
            hidden: BTreeSet::new(),
        }
    }
}

impl WaveformOptions {
    pub(super) fn toggle(&mut self, layer: Layer) {
        let visible = match layer {
            Layer::Raw => &mut self.raw,
            Layer::Pre => &mut self.pre,
            Layer::Process => &mut self.process,
            Layer::Post => &mut self.post,
        };
        *visible = !*visible;
    }

    pub(super) fn chart(&self, frame: &FrameView, band: Band) -> Result<Chart, String> {
        let visible = |channel: Option<u8>| channel.is_none_or(|id| !self.hidden.contains(&id));
        let mut trace = DebugTrace::default();
        let mut post = Vec::new();
        let mut links = Vec::new();
        if self.raw || frame.details.is_none() {
            for curve in frame
                .trace
                .curves
                .iter()
                .flatten()
                .filter(|c| visible(c.channel))
            {
                let mut raw = curve.clone();
                raw.name = Some(format!("Raw {}", raw.name.as_deref().unwrap_or_default()));
                trace.curve(raw);
            }
        }
        if let Some(d) = &frame.details {
            if self.pre {
                for curve in d.processed.iter().filter(|c| visible(c.channel)) {
                    trace.curve(curve.clone());
                }
            }
            if self.process {
                let geometry = &d.diagnostics;
                for c in geometry
                    .curves
                    .iter()
                    .flatten()
                    .filter(|c| visible(c.channel))
                {
                    trace.curve(c.clone());
                }
                for h in geometry
                    .hlines
                    .iter()
                    .flatten()
                    .filter(|h| visible(h.channel))
                {
                    trace.hline(h.clone());
                }
                for v in geometry
                    .vlines
                    .iter()
                    .flatten()
                    .filter(|v| visible(v.channel))
                {
                    trace.vline(v.clone());
                }
                for m in geometry
                    .markers
                    .iter()
                    .flatten()
                    .filter(|m| visible(m.channel))
                {
                    trace.markers(m.clone());
                }
            }
            if self.post {
                post.extend(
                    d.final_events
                        .iter()
                        .filter(|m| visible(m.channel))
                        .cloned(),
                );
                links.extend(d.links.iter().filter(|l| visible(l.channel)).cloned());
            }
        }
        if trace.is_empty() && post.is_empty() && links.is_empty() {
            return Err("Nothing visible in this frame. Check layers and channels.".into());
        }
        let kev = frame.details.as_ref().is_some_and(|d| d.kev);
        Chart::waveform(trace, post, links, kev, band)
    }
}

impl Preview {
    pub(super) fn set_frame(&mut self, mut frame: Box<FrameView>) {
        self.channels = frame
            .trace
            .curves
            .iter()
            .flatten()
            .filter_map(|c| c.channel)
            .collect();
        self.log.clear();
        if let Some(d) = &mut frame.details {
            let trace = &mut d.diagnostics;
            self.channels.extend(
                d.processed
                    .iter()
                    .chain(&d.links)
                    .chain(trace.curves.iter().flatten())
                    .filter_map(|c| c.channel),
            );
            self.channels
                .extend(trace.hlines.iter().flatten().filter_map(|h| h.channel));
            self.channels
                .extend(trace.vlines.iter().flatten().filter_map(|v| v.channel));
            self.channels.extend(
                d.final_events
                    .iter()
                    .chain(trace.markers.iter().flatten())
                    .filter_map(|m| m.channel),
            );
            for (index, line) in trace.stdout.take().into_iter().flatten().enumerate() {
                if index > 0 {
                    self.log.push('\n');
                }
                if let Some(timestamp) = line.timestamp {
                    self.log.push_str(&timestamp);
                    self.log.push(' ');
                }
                self.log.push_str(&line.message);
            }
        }
        self.timeline.select(frame.index, frame.time_ns);
        self.frame = Some(frame);
    }

    pub(super) fn detach_chart(&mut self, chart: &mut Option<Chart>, id: &mut u64) {
        *id += 1;
        // Keep a manual view even across empty frames or fully hidden layers.
        if let Some(previous) = chart.take() {
            self.camera = previous.manual_camera();
        }
    }
}

impl Viewer {
    pub(super) fn redraw_waveform(&mut self) {
        let Some(p) = self.preview.as_mut() else {
            return;
        };
        if self.chart.is_some() {
            p.detach_chart(&mut self.chart, &mut self.chart_id);
        }
        let Some(frame) = &p.frame else { return };
        // The spectrum is always applied; the draft may use different units.
        let band = p
            .band
            .clone()
            .filter(|_| frame.details.as_ref().is_some_and(|d| d.kev == p.band_kev));
        match self.waveform.chart(frame, band) {
            Ok(mut chart) => {
                chart.reserve_navigation_keys();
                if let Some(camera) = p.camera {
                    chart.restore_camera(camera);
                }
                p.status.clear();
                self.show(chart);
            }
            Err(error) => p.status = error,
        }
    }

    pub(in crate::app) fn copy_log(&self) -> Task<Message> {
        let Some(p) = self.preview.as_ref().filter(|p| !p.log.is_empty()) else {
            return Task::none();
        };
        #[cfg(not(target_arch = "wasm32"))]
        {
            iced::clipboard::write(p.log.clone())
        }
        #[cfg(target_arch = "wasm32")]
        {
            use super::Action;
            use wasm_bindgen_futures::JsFuture;
            let id = self.chart_id;
            // Invoke writeText during the click, before yielding user activation.
            let promise = web_sys::window()
                .map(|window| window.navigator().clipboard())
                .filter(|clipboard| !clipboard.is_undefined() && !clipboard.is_null())
                .map(|clipboard| clipboard.write_text(&p.log));
            Task::perform(
                async move {
                    match promise {
                        Some(promise) => JsFuture::from(promise).await.is_ok(),
                        None => false,
                    }
                },
                move |ok| Message::Inspector(Action::Copied(id, ok)),
            )
        }
    }
}
