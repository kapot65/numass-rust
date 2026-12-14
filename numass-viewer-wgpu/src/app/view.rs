use super::{Message, Mode, Viewer, panels::Panel};
use iced::{
    Element, Fill,
    widget::{PaneGrid, button, column, container, pane_grid, row, scrollable, text},
};

impl Viewer {
    fn chart_panel(&self) -> Element<'_, Message> {
        let tabs = row([
            ("Histogram", Mode::Histogram),
            ("PPT · time", Mode::Ppt),
            ("PPV · voltage", Mode::Ppv),
        ]
        .into_iter()
        .map(|(label, mode)| {
            button(label)
                .style(if self.preview.is_none() && self.mode == mode {
                    button::primary
                } else {
                    button::secondary
                })
                .on_press(Message::Mode(mode))
                .into()
        }))
        .spacing(6);
        let plot = match &self.chart {
            Some(chart) => chart
                .view()
                .map(|m| Message::Plot(self.chart_id, Box::new(m))),
            None if self.preview.is_some() => {
                container(text("Loading raw frame…")).center(Fill).into()
            }
            None => container(text(if self.run.loading.is_some() {
                "Processing…"
            } else if self.run.total > 0 {
                "No plot available"
            } else {
                "Select points, then press Apply"
            }))
            .center(Fill)
            .into(),
        };
        let mut center = column![tabs, container(plot).width(Fill).height(Fill)]
            .spacing(8)
            .width(Fill)
            .height(Fill);
        if !self.run.errors.is_empty() {
            center = center.push(
                scrollable(column(
                    self.run.errors.iter().map(|e| text(e).size(13).into()),
                ))
                .height(80),
            );
        }
        center.into()
    }

    pub fn view(&self) -> Element<'_, Message> {
        let toolbar = row![text(concat!("NUMASS · ", env!("CARGO_PKG_VERSION"))).size(18)];
        #[cfg(not(target_arch = "wasm32"))]
        let toolbar = toolbar.push(
            button(if self.catalog.source.is_remote() {
                "WebDAV → Open local"
            } else {
                "Open folder"
            })
            .on_press(Message::Open),
        );
        let toolbar = toolbar
            .push(
                row![
                    button("Reload").on_press(Message::Reload),
                    button("Apply").on_press(Message::Apply),
                    button("Export TSV")
                        .on_press_maybe(self.can_export().then_some(Message::Export)),
                    button("Sample frame")
                        .on_press_maybe(self.sample_path().map(|_| Message::Sample)),
                    text(format!(
                        "{} / {} · {} failed",
                        self.run.finished(),
                        self.run.total,
                        self.run.errors.len()
                    )),
                    iced::widget::checkbox(self.canvas)
                        .label("Canvas fallback")
                        .on_toggle(Message::Canvas),
                ]
                .spacing(12)
                .align_y(iced::Center),
            )
            .spacing(12)
            .align_y(iced::Center);
        let body = PaneGrid::new(&self.panes, |_, panel, _| {
            let content = match panel {
                Panel::Catalog => self
                    .catalog
                    .view()
                    .map(|m| Message::Catalog(self.catalog_id, m)),
                Panel::Chart => self.chart_panel(),
                Panel::Parameters => scrollable(self.parameters.view().map(Message::Parameters))
                    .width(Fill)
                    .height(Fill)
                    .into(),
            };
            pane_grid::Content::new(content)
        })
        .spacing(10)
        .min_size(160)
        .on_resize(4, Message::Resize);
        let detail = if !self.notice.is_empty() {
            self.notice.clone()
        } else if let Some(path) = &self.preview {
            format!("Raw frame · {}", path.display())
        } else if let Some(path) = self.sample_path() {
            path.display().to_string()
        } else if let Some(range) = self.chart.as_ref().and_then(|chart| chart.x_range()) {
            let axis = match self.mode {
                Mode::Ppt => "s from first point",
                Mode::Ppv => "V",
                Mode::Histogram if self.run.applied.process.convert_to_kev => "keV",
                Mode::Histogram => "ADC",
            };
            format!(
                "X: {:.3} – {:.3} {axis} · Export uses the last applied selection",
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
