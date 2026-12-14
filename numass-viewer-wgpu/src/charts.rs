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
use numass_processing::{
    debug_trace::TraceColor, query::PointHistogramResult, viewer::ViewerState,
};

mod lines;
mod scatter;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Histogram,
    Ppt,
    Ppv,
}

type Points = BTreeMap<PathBuf, Arc<PointHistogramResult>>;
type Paths = Arc<HashMap<PointId, PathBuf>>;

pub struct Chart {
    plot: PlotWidget,
    x: AxisLink,
    paths: Paths,
    picked: Option<PointId>,
}

fn color(c: TraceColor) -> Color {
    Color::from_linear_rgba(c.r, c.g, c.b, 1.0)
}

impl Chart {
    pub fn new(mode: Mode, points: &Points, applied: &ViewerState) -> Result<Self, String> {
        match mode {
            Mode::Histogram => Self::histogram(points, applied),
            Mode::Ppt | Mode::Ppv => Self::scatter(mode, points, applied),
        }
    }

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
            plot,
            x,
            paths,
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

    pub fn view(&self) -> Element<'_, PlotUiMessage> {
        self.plot.view()
    }

    pub fn selected(&self) -> Option<&Path> {
        self.paths.get(&self.picked?).map(PathBuf::as_path)
    }

    /// Visible data coordinates after layout. PPT uses seconds from its earliest plotted point.
    pub fn x_range(&self) -> Option<Range<f64>> {
        let (center, half, _) = self.x.get();
        let range = center - half..center + half;
        (range.start.is_finite() && range.end.is_finite() && !range.is_empty()).then_some(range)
    }
}
