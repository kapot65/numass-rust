use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use iced::{Color, Element};
use iced_plot::{
    AxisLink, HoverPickEvent, PlotUiMessage, PlotWidget, PlotWidgetBuilder, PointId,
    default_tick_producer,
};
#[cfg(test)]
use numass_processing::viewer::ViewerState;
use numass_processing::{debug_trace::TraceColor, query::PointHistogramResult};

mod band;
mod camera;
mod lines;
mod scatter;
mod waveform;

#[cfg(test)]
mod tests;

pub use camera::Camera;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Histogram,
    Ppt,
    Ppv,
}

pub type Points = BTreeMap<PathBuf, Arc<PointHistogramResult>>;
type Paths = Arc<HashMap<PointId, PathBuf>>;

pub struct LegendLine {
    pub shape: iced_plot::ShapeId,
    pub channel: Option<u8>,
    pub label: String,
    pub color: Color,
    pub visible: bool,
}

#[derive(Debug, Clone)]
pub enum BandMessage {
    Plot(PlotUiMessage),
    Select(Range<f32>),
}

pub struct Chart {
    pub batch_lines: BTreeMap<usize, LegendLine>,
    pub series_lines: Vec<LegendLine>,
    peak: f32,
    plot: PlotWidget,
    annotations: waveform::Annotations,
    x: AxisLink,
    band: Option<Range<f32>>,
    paths: Paths,
    time_origin: Option<chrono::NaiveDateTime>,
    picked: Option<PointId>,
}

pub(crate) fn color(c: TraceColor) -> Color {
    Color::from_linear_rgba(c.r, c.g, c.b, 1.0)
}

impl Chart {
    fn build(builder: PlotWidgetBuilder, paths: Paths, spacing: f64) -> Result<Self, String> {
        let x = AxisLink::new();
        let viewport = x.clone();
        let plot = builder
            .with_x_tick_producer(move |min, max, width| {
                // Observe the actual camera bounds one-way. In 0.6 a two-way axis link
                // can restore zero extents when Iced reuses a previous plot's state.
                viewport.set((min + max) / 2.0, (max - min) / 2.0);
                // The default producer budgets 15px per tick and labels every tick.
                default_tick_producer(min, max, width * 15.0 / spacing)
            })
            .with_tick_label_size(12.0)
            .with_highlight_on_hover(true)
            .with_hover_radius_px(10.0)
            .with_crosshairs(true)
            .build()
            .map_err(|err| format!("Cannot build plot: {err:?}"))?;
        Ok(Self {
            batch_lines: BTreeMap::new(),
            series_lines: Vec::new(),
            peak: 1.0,
            plot,
            annotations: Default::default(),
            x,
            band: None,
            paths,
            time_origin: None,
            picked: None,
        })
    }

    fn on_pick(&mut self, event: HoverPickEvent) {
        match event {
            HoverPickEvent::Pick(id) if self.paths.contains_key(&id) => {
                // Mirror iced_plot's click-to-toggle, but retain just one pick.
                if self.picked == Some(id) {
                    self.picked = None;
                } else {
                    self.plot.clear_pick();
                    self.picked = Some(id);
                }
            }
            HoverPickEvent::ClearPick => self.picked = None,
            _ => {}
        }
    }

    pub fn update(&mut self, msg: PlotUiMessage) {
        if let Some(event) = msg.get_hover_pick_event() {
            self.on_pick(event);
        }
        if let PlotUiMessage::ToggleSeriesVisibility(shape) = &msg
            && let Some(line) = self
                .series_lines
                .iter_mut()
                .find(|line| line.shape == *shape)
        {
            line.visible = !line.visible;
        }
        self.plot.update(msg);
    }

    pub fn set_canvas(&mut self, enabled: bool) {
        use iced_plot::PlotRenderStrategy;
        self.plot.set_render_strategy(if enabled {
            PlotRenderStrategy::Canvas
        } else {
            PlotRenderStrategy::Shader
        });
    }

    pub fn reserve_navigation_keys(&mut self) {
        self.plot.get_controls_mut().unbind_arrow_pan();
    }

    pub fn view(&self) -> Element<'_, PlotUiMessage> {
        self.annotations.view(self)
    }

    pub fn set_band(&mut self, band: Option<Range<f32>>) {
        self.band = band;
    }

    pub fn band(&self) -> Option<Range<f32>> {
        self.band.clone()
    }

    pub fn selected(&self) -> Option<&Path> {
        self.paths.get(&self.picked?).map(PathBuf::as_path)
    }

    /// PPT keeps its original time origin when a reload removes the earliest point.
    pub fn x_range(&self) -> Option<Range<f64>> {
        let (center, half, _) = self.x.get();
        let range = center - half..center + half;
        (range.start.is_finite() && range.end.is_finite() && !range.is_empty()).then_some(range)
    }
}
