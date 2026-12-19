use super::{Action, Message, Phase, Preview, Viewer};
use Message::Inspector;
use iced::{
    Center, Element, Fill, FillPortion, Subscription, keyboard,
    widget::{button, checkbox, column, container, row, slider, text, text_input, tooltip},
};

impl Preview {
    pub(in crate::app) fn view<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
        let toolbar = row![
            button("Back").on_press(Message::Back),
            text("Raw frames · ADC"),
            text(if self.draft_differs {
                "Batch settings · draft differs"
            } else if self.from_batch {
                "Batch settings"
            } else {
                "Point settings"
            })
            .size(14),
            checkbox(viewer.canvas)
                .label("Canvas fallback")
                .on_toggle(Message::Canvas),
        ]
        .align_y(Center)
        .spacing(16);
        let mut content = column![toolbar, text(self.path.to_string_lossy()).size(14)]
            .padding(12)
            .spacing(8);
        if self.spectrum.is_some() || self.spectrum_error.is_some() {
            content = content.push(self.spectrum_bar(viewer.spectrum_open));
            if viewer.spectrum_open {
                if let Some(chart) = &self.spectrum {
                    content =
                        content.push(
                            container(chart.band_view().map(|m| {
                                Inspector(Action::Spectrum(self.generation, Box::new(m)))
                            }))
                            .width(Fill)
                            .height(FillPortion(2)),
                        );
                } else if let Some(error) = &self.spectrum_error {
                    content = content.push(text(error));
                }
            }
        }
        let plot: Element<'_, Message> = match (&self.error, &viewer.chart) {
            (Some(error), _) => container(text(error)).center(Fill).into(),
            (_, Some(chart)) => chart
                .view()
                .map(|msg| Message::Plot(viewer.chart_id, Box::new(msg))),
            _ => {
                let mut prompt = column![text(&self.status)].align_x(Center).spacing(12);
                if self.phase == Phase::ConfirmScript {
                    prompt = prompt
                        .push(button("Process with Luau").on_press(Inspector(Action::Process)));
                }
                if matches!(self.phase, Phase::ConfirmScript | Phase::OfferRaw) {
                    prompt =
                        prompt.push(button("Open raw frames").on_press(Inspector(Action::Raw)));
                } else if self.navigable() && self.nav.current.is_none() {
                    prompt = prompt.push(
                        row![
                            button("Clear selection").on_press_maybe(
                                self.band.is_some().then_some(Inspector(Action::Clear))
                            ),
                            button("Show all frames").on_press(Inspector(Action::All(true))),
                        ]
                        .spacing(12),
                    );
                }
                container(prompt).center(Fill).into()
            }
        };
        content = content.push(container(plot).width(Fill).height(FillPortion(3)));
        if self.navigable()
            && let Some(index) = self.nav.current
        {
            content = content.push(self.controls(index));
        }
        content.width(Fill).height(Fill).into()
    }

    fn spectrum_bar(&self, open: bool) -> Element<'_, Message> {
        let unit = if self.settings.process.convert_to_kev {
            "keV"
        } else {
            "ADC"
        };
        let toggle = button(if open { "↓ Spectrum" } else { "→ Spectrum" })
            .on_press(Inspector(Action::ToggleSpectrum));
        let mut bar = row![tooltip(
            toggle,
            text("Drag to select · Middle drag to pan · Right drag to zoom").size(13),
            tooltip::Position::Bottom,
        )]
        .spacing(8)
        .align_y(Center);
        if open {
            let range = self.input_range();
            bar = bar
                .push(
                    text_input("Min", &self.min)
                        .width(110)
                        .on_input(|s| Inspector(Action::EditMin(s)))
                        .on_submit(Inspector(Action::Set)),
                )
                .push(
                    text_input("Max", &self.max)
                        .width(110)
                        .on_input(|s| Inspector(Action::EditMax(s)))
                        .on_submit(Inspector(Action::Set)),
                )
                .push(text(unit))
                .push(button("Set").on_press_maybe(range.as_ref().map(|_| Inspector(Action::Set))));
            if range.is_none() && (!self.min.is_empty() || !self.max.is_empty()) {
                bar = bar.push(text("Enter finite limits with min < max").size(13));
            }
        } else {
            let label = self
                .band
                .as_ref()
                .map(|r| format!("[{}, {}) {unit}", r.start, r.end))
                .unwrap_or_else(|| format!("All amplitudes · {unit}"));
            bar = bar.push(text(label));
        }
        let summary = self
            .events
            .map(|n| format!("Events: {n} · Matching frames: {}", self.nav.matches.len()))
            .unwrap_or_else(|| "Selecting…".into());
        bar.push(tooltip(
            button("Clear").on_press_maybe(self.band.is_some().then_some(Inspector(Action::Clear))),
            text("Remove the amplitude filter. Matches still require an event.").size(13),
            tooltip::Position::Bottom,
        ))
        .push(text(summary))
        .into()
    }

    fn controls(&self, index: usize) -> Element<'_, Message> {
        let nav = &self.nav;
        let raw = self.events.is_none();
        let timestamp = self
            .time_ns
            .map(|ns| format!("{}.{:09} s", ns / 1_000_000_000, ns % 1_000_000_000))
            .unwrap_or_default();
        let step = |forward, physical| {
            nav.step(forward, physical)
                .map(|_| Inspector(Action::Step { forward, physical }))
        };
        let mut info = row![
            button("←").on_press_maybe(step(false, true)),
            text(format!("Frame {} / {}", index + 1, nav.count)),
            button("→").on_press_maybe(step(true, true)),
            text(timestamp).width(160),
        ]
        .spacing(8)
        .align_y(Center);
        if !raw {
            let position = nav
                .match_position()
                .map(|i| format!("Match {} / {}", i + 1, nav.matches.len()))
                .unwrap_or_else(|| "Outside selection".into());
            info = info
                .push(button("←").on_press_maybe(step(false, false)))
                .push(text(position))
                .push(button("→").on_press_maybe(step(true, false)))
                .push(tooltip(
                    checkbox(nav.all)
                        .label("All frames")
                        .on_toggle(|all| Inspector(Action::All(all))),
                    text("Include frames without events on the slider. Keep the amplitude filter.")
                        .size(13),
                    tooltip::Position::Top,
                ));
        }
        let mut controls = column![info].spacing(6);
        let len = if nav.all {
            nav.count
        } else {
            nav.matches.len()
        };
        if len > 1 {
            let position = nav.position().unwrap_or_else(|| {
                nav.matches
                    .partition_point(|&n| (n as usize) < index)
                    .min(len - 1)
            });
            controls = controls.push(
                row![
                    text(if nav.all { "All frames" } else { "Matches" }).size(14),
                    slider(0..=(len - 1) as u32, position as u32, move |n| {
                        Message::Seek(if nav.all {
                            n as usize
                        } else {
                            nav.matches[n as usize] as usize
                        })
                    }),
                    text(if raw {
                        "← / → frame"
                    } else {
                        "← / → match · Shift + ← / → frame"
                    })
                    .size(13),
                ]
                .align_y(Center)
                .spacing(10),
            );
        }
        controls.into()
    }
}

pub(in crate::app) fn keyboard() -> Subscription<Message> {
    use keyboard::{Key, key::Named};
    keyboard::listen().filter_map(|event| match event {
        keyboard::Event::KeyPressed {
            key: Key::Named(key),
            modifiers,
            ..
        } if !modifiers.control() && !modifiers.alt() && !modifiers.logo() => match key {
            Named::ArrowLeft | Named::ArrowRight => Some(Inspector(Action::Step {
                forward: key == Named::ArrowRight,
                physical: modifiers.shift(),
            })),
            Named::Escape => Some(Message::Back),
            _ => None,
        },
        _ => None,
    })
}
