use super::{Message, Mode, Viewer, panels::Panel};
use crate::action_button;
use iced::{
    Element, Fill,
    widget::{PaneGrid, button, column, container, pane_grid, row, rule, text},
};

pub(super) fn divider() -> Element<'static, Message> {
    rule::vertical(2)
        .style(|theme: &iced::Theme| rule::Style {
            color: theme.palette().text.scale_alpha(0.42),
            ..rule::default(theme)
        })
        .into()
}

impl Viewer {
    fn chart_panel(&self) -> Element<'_, Message> {
        let tabs = row([
            ("Histogram", Mode::Histogram),
            ("PPT · time", Mode::Ppt),
            ("PPV · voltage", Mode::Ppv),
        ]
        .into_iter()
        .map(|(label, mode)| {
            action_button(label)
                .style(if self.mode == mode {
                    button::primary
                } else {
                    button::secondary
                })
                .on_press(Message::Mode(mode))
                .into()
        }))
        .spacing(6);
        let plot = match &self.chart {
            Some(chart)
                if !chart.batch_lines.is_empty()
                    && chart.batch_lines.values().all(|line| !line.visible) =>
            {
                container(text("All curves hidden")).center(Fill).into()
            }
            Some(chart) if self.mode == Mode::Histogram => chart.band_view().map(|m| match m {
                crate::charts::BandMessage::Plot(msg) => {
                    Message::Plot(self.chart_id, Box::new(msg))
                }
                crate::charts::BandMessage::Select(band) => {
                    Message::HistogramBand(self.chart_id, Some(band))
                }
            }),
            Some(chart) => chart
                .view()
                .map(|m| Message::Plot(self.chart_id, Box::new(m))),

            None => container(text(if self.run.loading.is_some() {
                "Processing…"
            } else if !self.run.files.is_empty() {
                "No plot available"
            } else {
                "Select points, then press Apply"
            }))
            .center(Fill)
            .into(),
        };
        let tabs = if let Some(range) = self.chart.as_ref().and_then(|c| c.band()) {
            tabs.push(
                action_button(format!("Clear [{:.2}, {:.2})", range.start, range.end))
                    .on_press(Message::HistogramBand(self.chart_id, None)),
            )
        } else {
            tabs
        };
        let center = column![tabs.wrap(), container(plot).width(Fill).height(Fill)]
            .spacing(8)
            .width(Fill)
            .height(Fill);
        self.chart_details(center).into()
    }

    pub fn view(&self) -> Element<'_, Message> {
        if let Some(preview) = &self.preview {
            return preview.view(self);
        }
        let files = self.panes.open(Panel::Catalog);
        let settings = self.panes.open(Panel::Parameters);
        let toolbar = row![
            text(concat!("NUMASS · ", env!("CARGO_PKG_VERSION"))).size(18),
            action_button(if files { "← Files" } else { "→ Files" })
                .style(button::secondary)
                .on_press(Message::ToggleFiles),
        ];
        #[cfg(not(target_arch = "wasm32"))]
        let toolbar = toolbar.push(
            action_button(if self.catalog.source.is_remote() {
                "WebDAV → Open local"
            } else {
                "Open folder"
            })
            .on_press(Message::Open),
        );
        let inspect_path = self.inspect_path();
        let toolbar = toolbar
            .push(action_button("Reload").on_press(Message::Reload))
            .push(action_button("Apply").on_press(Message::Apply))
            .push(
                action_button("Export TSV")
                    .on_press_maybe(self.can_export().then_some(Message::Export)),
            )
            .push(
                action_button("Inspect point")
                    .on_press_maybe(inspect_path.map(|_| Message::Inspect)),
            )
            .push(text(format!(
                "{} / {} · {} failed",
                self.run.finished(),
                self.run.files.len(),
                self.run.errors.len()
            )))
            .push(
                iced::widget::checkbox(self.canvas)
                    .label("Canvas fallback")
                    .on_toggle(Message::Canvas),
            )
            .width(Fill)
            .spacing(10)
            .align_y(iced::Center)
            .wrap();
        let toolbar = row![
            toolbar,
            action_button(if settings {
                "Settings →"
            } else {
                "Settings ←"
            })
            .style(button::secondary)
            .on_press(Message::ToggleSettings),
        ]
        .spacing(10);
        let body = PaneGrid::new(&self.panes.grid, |_, panel, _| {
            let content = match panel {
                Panel::Catalog => self
                    .catalog
                    .view()
                    .map(|m| Message::Catalog(self.catalog_id, m)),
                Panel::Chart => row![
                    files.then(divider),
                    self.chart_panel(),
                    settings.then(divider)
                ]
                .spacing(5)
                .height(Fill)
                .into(),
                Panel::Parameters => {
                    let draft = self.parameters.panel().map(Message::Parameters);
                    if self.run.files.is_empty() {
                        draft
                    } else {
                        let dirty = self.parameters.differs_from(&self.run.applied);
                        column![
                            draft,
                            row![
                                action_button("Reset")
                                    .on_press_maybe(dirty.then_some(Message::Reset)),
                                text(if dirty {
                                    "Draft differs from batch"
                                } else {
                                    "Batch applied"
                                })
                                .size(13),
                            ]
                            .align_y(iced::Center)
                            .spacing(10),
                        ]
                        .spacing(8)
                        .into()
                    }
                }
            };
            pane_grid::Content::new(content)
        })
        .spacing(10)
        .min_size(160)
        .on_resize(6, Message::Resize);
        let detail = if !self.notice.is_empty() {
            self.notice.clone()
        } else if let Some(path) = inspect_path {
            path.display().to_string()
        } else if let Some(range) = self.chart.as_ref().and_then(|chart| chart.x_range()) {
            let axis = match self.mode {
                Mode::Ppt => "s from first point",
                Mode::Ppv => "V",
                Mode::Histogram if self.run.applied.process.convert_to_kev => "keV",
                Mode::Histogram => "ADC",
            };
            format!(
                "X: {:.3} – {:.3} {axis} · Export uses checked results",
                range.start, range.end
            )
        } else {
            "Expand folders to load files. Apply runs the checked files with the current settings."
                .into()
        };
        column![toolbar, body, text(detail).size(14)]
            .padding(12)
            .spacing(10)
            .into()
    }
}
