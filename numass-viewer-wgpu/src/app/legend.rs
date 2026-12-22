use super::{Message, Viewer, catalog};
use crate::{action_button, charts::LegendLine};
use iced::{
    Center, Element, Fill,
    widget::{Column, button, checkbox, column, container, row, scrollable, text},
};
use iced_cube::tree::Event;
use iced_plot::PlotUiMessage;

fn entry<'a>(
    line: &'a LegendLine,
    events: Option<usize>,
    inspect: Option<Element<'a, Message>>,
    toggle: impl Fn(bool) -> Message + 'a,
) -> Element<'a, Message> {
    let swatch = container("")
        .width(12)
        .height(12)
        .style(move |_| line.color.into());
    let check = checkbox(line.visible)
        .label(line.label.as_str())
        .text_size(13)
        .width(Fill)
        .size(14)
        .on_toggle(toggle);
    row![
        inspect,
        swatch,
        check,
        events.map(|n| text(if n == 1 {
            "1 event".into()
        } else {
            format!("{n} events")
        })
        .size(13))
    ]
    .align_y(Center)
    .spacing(6)
    .into()
}

impl Viewer {
    pub(super) fn chart_details<'a>(
        &'a self,
        mut center: Column<'a, Message>,
    ) -> Column<'a, Message> {
        let files = self
            .saved_batch
            .as_ref()
            .or(self.chart.as_ref())
            .into_iter()
            .flat_map(|chart| &chart.batch_lines);
        let series = self
            .chart
            .as_ref()
            .into_iter()
            .flat_map(|chart| &chart.series_lines);
        let (shown, total) = files
            .clone()
            .map(|(_, line)| line)
            .chain(series.clone())
            .fold((0, 0), |(shown, total), line| {
                (shown + usize::from(line.visible), total + 1)
            });
        let errors = &self.run.errors;
        if total == 0 && errors.is_empty() {
            return center;
        }
        let mut controls = row![].spacing(6);
        if total > 0 {
            let arrow = if self.legend_open { "↓" } else { "→" };
            controls = controls.push(
                action_button(format!("{arrow} Legend · {shown} / {total}"))
                    .style(button::secondary)
                    .on_press(Message::ToggleLegend),
            );
        }
        if !errors.is_empty() {
            let arrow = if self.run.errors_open { "↓" } else { "→" };
            controls = controls.push(
                action_button(format!("{arrow} Errors · {}", errors.len()))
                    .style(button::danger)
                    .on_press(Message::ToggleErrors),
            );
        }
        center = center.push(controls.wrap());
        if self.legend_open && total > 0 {
            // A batch with one visible file keeps the file toggles below its channels.
            let single = self
                .run
                .files
                .values()
                .find(|file| file.result.is_some() && self.catalog.is_checked(file.node));
            let channels = series.map(|line| {
                let shape = line.shape;
                let events = line
                    .channel
                    .and_then(|id| single?.selected_events(Some(id)));
                entry(line, events, None, move |_| {
                    Message::Plot(
                        self.chart_id,
                        Box::new(PlotUiMessage::ToggleSeriesVisibility(shape)),
                    )
                })
            });
            let points = files.map(|(&index, line)| {
                let file = &self.run.files[&index];
                let inspect = action_button("Inspect")
                    .style(button::secondary)
                    .on_press_maybe(
                        self.run
                            .loading
                            .is_none()
                            .then_some(Message::InspectFile(self.run.id, index)),
                    );
                entry(
                    line,
                    file.selected_events(None),
                    Some(inspect.into()),
                    move |checked| {
                        Message::Catalog(
                            self.catalog_id,
                            catalog::Message::Tree(Event::Check(file.node, checked)),
                        )
                    },
                )
            });
            let entries = column(channels.chain(points))
                .spacing(4)
                .padding(2)
                .width(Fill);
            let legend = scrollable(entries)
                .id("batch-legend")
                .on_scroll(|viewport| Message::LegendScrolled(viewport.absolute_offset()));
            center = center.push(container(legend).max_height(144).width(Fill));
        }
        if self.run.errors_open && !errors.is_empty() {
            center = center.push(
                scrollable(column(errors.values().map(|e| text(e).size(13).into()))).height(80),
            );
        }
        center
    }
}
