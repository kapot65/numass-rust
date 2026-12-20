use super::timeline::Layout;
use super::{Action, FrameMode, Layer, Message, Phase, Preview, Viewer, WaveformOptions};
use Message::Inspector;
use iced::{
    Center, Element, Fill, FillPortion, Length, Subscription, keyboard,
    widget::{
        PaneGrid, button, checkbox, column, container, pane_grid, responsive, row, scrollable,
        slider, text, text_input, tooltip,
    },
};
use numass_processing::palette::palette;

pub(super) fn toggle<'a>(
    content: impl Into<Element<'a, Message>>,
    selected: bool,
) -> iced::widget::Button<'a, Message> {
    button(content).style(if selected {
        button::primary
    } else {
        button::secondary
    })
}

pub(in crate::app) enum Pane {
    Plots,
    Settings,
}

pub(in crate::app) fn panes() -> pane_grid::State<Pane> {
    use pane_grid::Configuration;
    pane_grid::State::with_configuration(Configuration::Split {
        axis: pane_grid::Axis::Vertical,
        ratio: 0.7,
        a: Box::new(Configuration::Pane(Pane::Plots)),
        b: Box::new(Configuration::Pane(Pane::Settings)),
    })
}

impl Preview {
    pub(in crate::app) fn view<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
        let toolbar = row![
            button("Back").on_press(Message::Back),
            tooltip(
                container(
                    text(self.path.to_string_lossy())
                        .size(14)
                        .wrapping(text::Wrapping::None)
                )
                .width(Fill)
                .clip(true),
                text(self.path.to_string_lossy()).size(14),
                tooltip::Position::Bottom,
            )
            .style(container::rounded_box),
            text(
                match (
                    self.from_batch,
                    viewer
                        .parameters
                        .differs_from(self.applied.as_deref().unwrap_or(&self.settings))
                ) {
                    (true, true) => "Batch settings · draft differs",
                    (true, false) => "Batch settings",
                    (false, true) => "Point settings · draft differs",
                    (false, false) => "Point settings",
                }
            )
            .size(14),
            viewer.timeline.layouts(),
            checkbox(viewer.canvas)
                .label("Canvas fallback")
                .on_toggle(Message::Canvas),
            toggle("Settings", viewer.settings_open).on_press(Inspector(Action::Settings)),
        ]
        .align_y(Center)
        .spacing(16);
        let body: Element<'_, Message> = if viewer.settings_open {
            PaneGrid::new(&viewer.inspection_panes, |_, pane, _| {
                pane_grid::Content::new(match pane {
                    Pane::Plots => self.plots(viewer),
                    Pane::Settings => self.settings_panel(viewer),
                })
            })
            .spacing(10)
            .min_size(240)
            .on_resize(6, |event| Inspector(Action::Resize(event)))
            .into()
        } else {
            self.plots(viewer)
        };
        column![toolbar, body]
            .padding(12)
            .spacing(8)
            .width(Fill)
            .height(Fill)
            .into()
    }

    fn settings_panel<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
        let mut footer = row![
            button("Reset").on_press_maybe(self.applied.is_some().then_some(Message::Reset)),
            tooltip(
                button("Apply to point")
                    .on_press_maybe(self.can_apply().then_some(Inspector(Action::Apply))),
                text("Only this point. Changing timestamp settings reloads the file.").size(13),
                tooltip::Position::Top,
            ),
        ]
        .align_y(Center)
        .spacing(8);
        if viewer.parameters.has_luau() {
            footer = footer.push(tooltip(
                button("Run on frame")
                    .on_press_maybe(self.can_run().then_some(Inspector(Action::RunOnFrame))),
                text("Run the draft in isolation on this frame only. Keep the applied point.")
                    .size(13),
                tooltip::Position::Top,
            ));
        }
        row![
            crate::app::view::divider(),
            column![
                viewer.parameters.panel().map(Message::Parameters),
                footer.wrap()
            ]
            .spacing(8)
            .width(Fill),
        ]
        .spacing(8)
        .height(Fill)
        .into()
    }

    fn plots<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
        let mut content = column![].spacing(8);
        if !self.notice.is_empty() && !self.applying {
            content = content.push(text(&self.notice).size(14));
        }
        let layout = viewer.timeline.layout;
        let show_timeline = self.has_timeline() && layout != Layout::Frame;
        let show_waveform = !show_timeline || layout == Layout::Split;
        if self.has_timeline() {
            content = content.push(self.spectrum_bar(viewer.spectrum_open));
            if viewer.spectrum_open {
                if let Some(Ok(chart)) = &self.spectrum {
                    content =
                        content.push(
                            container(chart.band_view().map(|m| {
                                Inspector(Action::Spectrum(self.spectrum_id, Box::new(m)))
                            }))
                            .width(Fill)
                            .height(FillPortion(3)),
                        );
                } else if let Some(Err(error)) = &self.spectrum {
                    content = content.push(text(error));
                }
            }
        }
        let empty = self.navigable() && self.nav.current.is_none();
        let timeline = move |height: Length| {
            row![
                self.timeline
                    .view(&viewer.timeline, &self.band, self.nav.current),
                self.timeline.sidebar(&viewer.timeline),
            ]
            .spacing(8)
            .width(Fill)
            .height(height)
        };
        if show_timeline && show_waveform && !empty {
            // Reserve the three tracks after Spectrum, Log and wrapped controls
            // have taken their space. A smaller canvas cannot draw or pick frames.
            content = content.push(
                responsive(move |size| {
                    let height = (size.height * 0.22).max(110.);
                    column![timeline(height.into()), self.waveform_view(viewer)]
                        .spacing(8)
                        .into()
                })
                .height(FillPortion(13)),
            );
        } else {
            if show_timeline {
                content = content.push(timeline(FillPortion(10)));
            }
            if show_timeline && empty {
                content = content.push(container(self.frame_plot(viewer)).width(Fill));
            } else if show_waveform {
                content = content.push(self.waveform_view(viewer).height(FillPortion(10)));
            }
        }
        if self.navigable()
            && let Some(index) = self.nav.current
        {
            if show_waveform && viewer.waveform.log_open && self.has_details() {
                content =
                    content.push(scrollable(text(&self.log).size(14).width(Fill)).height(110));
            }
            content = content.push(self.controls(index));
        } else if empty {
            content = content.push(self.mode_selector());
        }
        content.width(Fill).height(Fill).into()
    }

    fn waveform_view<'a>(&'a self, viewer: &'a Viewer) -> iced::widget::Column<'a, Message> {
        let mut content = column![].spacing(8).width(Fill).height(Fill);
        if self.navigable() && self.nav.current.is_some() {
            if let Some(reason) = &self.trial.requires_apply {
                content = content.push(text(format!("Requires Apply · {reason}")).size(14));
            }
            content = content.push(self.waveform_bar(&viewer.waveform));
        }
        content.push(container(self.frame_plot(viewer)).width(Fill).height(Fill))
    }

    fn frame_plot<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
        match (&self.error, &viewer.chart) {
            (Some(error), _) => container(text(error)).center(Fill).into(),
            (_, Some(chart)) => chart
                .view()
                .map(|msg| Message::Plot(viewer.chart_id, Box::new(msg))),
            _ => {
                let confirm = self.can_confirm(&viewer.parameters);
                let status = if self.phase == Phase::ConfirmScript && !confirm {
                    "Draft changed. Use Settings → Apply to point to run the current draft."
                } else {
                    &self.status
                };
                let mut prompt = column![text(status)].align_x(Center).spacing(12);
                if confirm {
                    prompt = prompt
                        .push(button("Process with Luau").on_press(Inspector(Action::Process)));
                }
                if matches!(self.phase, Phase::ConfirmScript | Phase::OfferRaw) {
                    prompt =
                        prompt.push(button("Open raw frames").on_press(Inspector(Action::Raw)));
                } else if self.navigable() && self.nav.current.is_none() {
                    let mut recovery = row![].spacing(12);
                    if self.nav.mode == FrameMode::Matches && self.band.is_some() {
                        recovery = recovery
                            .push(button("Clear selection").on_press(Inspector(Action::Clear)));
                    }
                    prompt = prompt.push(recovery.push(
                        button("Show all frames").on_press(Inspector(Action::Mode(FrameMode::All))),
                    ));
                }
                container(prompt)
                    .center_x(Fill)
                    .center_y(if self.navigable() && self.nav.current.is_none() {
                        iced::Shrink
                    } else {
                        Fill
                    })
                    .into()
            }
        }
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
        .wrap()
        .into()
    }

    fn has_details(&self) -> bool {
        self.frame.as_ref().is_some_and(|f| f.details.is_some())
    }

    fn waveform_bar(&self, options: &WaveformOptions) -> Element<'_, Message> {
        let label = if self.trial.isolated() {
            "Waveform · Isolated run"
        } else if self.trial.active() {
            "Waveform · Preview"
        } else {
            "Waveform"
        };
        let mut bar = row![tooltip(
            text(label),
            text("Drag to pan · Scroll to zoom · Double-click for auto-fit").size(13),
            tooltip::Position::Bottom,
        )]
        .spacing(12)
        .align_y(Center);
        if self.has_details() {
            for (layer, label, visible, hint) in [
                (Layer::Raw, "Raw", options.raw, "Original samples · dashed"),
                (Layer::Pre, "Pre", options.pre, "Preprocessed samples"),
                (
                    Layer::Process,
                    "Process",
                    options.process,
                    "Diagnostics and extracted events · diamonds",
                ),
                (
                    Layer::Post,
                    "Post",
                    options.post,
                    "Final events · squares · rings mark matches",
                ),
            ] {
                bar = bar.push(tooltip(
                    checkbox(visible)
                        .label(label)
                        .on_toggle(move |_| Inspector(Action::ToggleLayer(layer))),
                    text(hint).size(13),
                    tooltip::Position::Bottom,
                ));
            }
            bar = bar
                .push(
                    button(if options.log_open {
                        "↓ Log"
                    } else {
                        "→ Log"
                    })
                    .on_press(Inspector(Action::ToggleLog)),
                )
                .push(
                    button(self.copy_status).on_press_maybe(
                        (!self.log.is_empty()).then_some(Inspector(Action::CopyLog)),
                    ),
                );
        } else if self.frame.is_some() {
            bar = bar.push(text("Raw · ADC"));
        }
        for &id in &self.channels {
            let color = crate::charts::color(palette().channels.color(usize::from(id)));
            let swatch = container("")
                .width(12)
                .height(12)
                .style(move |_| color.into());
            bar = bar.push(
                row![
                    swatch,
                    checkbox(!options.hidden.contains(&id))
                        .label(format!("ch #{}", usize::from(id) + 1))
                        .on_toggle(move |_| Inspector(Action::ToggleChannel(id))),
                ]
                .spacing(5)
                .align_y(Center),
            );
        }
        bar.wrap().into()
    }

    fn mode_selector(&self) -> Element<'_, Message> {
        let mut modes = row![].spacing(2);
        for (mode, label, hint) in [
            (
                FrameMode::Matches,
                "Matches",
                "At least one final event in the spectrum selection",
            ),
            (
                FrameMode::All,
                "All frames",
                "All physical frames, including those without events",
            ),
            (
                FrameMode::Empty,
                "Empty frames",
                "No final events on any channel, regardless of the spectrum selection",
            ),
        ] {
            modes = modes.push(tooltip(
                toggle(text(label).size(14), self.nav.mode == mode)
                    .on_press(Inspector(Action::Mode(mode))),
                text(hint).size(13),
                tooltip::Position::Top,
            ));
        }
        modes.into()
    }

    fn controls(&self, index: usize) -> Element<'_, Message> {
        let nav = &self.nav;
        let raw = self.events.is_none();
        let timestamp = self
            .frame
            .as_ref()
            .map(|frame| frame.time_ns)
            .map(|ns| format!("{}.{:09} s", ns / 1_000_000_000, ns % 1_000_000_000))
            .unwrap_or_default();
        let step = |forward, physical| {
            nav.step(forward, physical)
                .map(|_| Inspector(Action::Step { forward, physical }))
        };
        let mut info = row![].spacing(8).align_y(Center);
        if !raw {
            info = info.push(self.mode_selector());
        }
        info = info
            .push(button("←").on_press_maybe(step(false, true)))
            .push(text(format!("Frame {} / {}", index + 1, nav.count)))
            .push(button("→").on_press_maybe(step(true, true)))
            .push(text(timestamp).width(160));
        if !raw {
            let label = if nav.mode == FrameMode::Empty {
                "Empty"
            } else {
                "Match"
            };
            let position = nav
                .target_position()
                .map(|i| format!("{label} {} / {}", i + 1, nav.targets().len()))
                .unwrap_or_else(|| "Outside selection".into());
            info = info
                .push(button("←").on_press_maybe(step(false, false)))
                .push(text(position))
                .push(button("→").on_press_maybe(step(true, false)));
        }
        let mut controls = column![info.wrap()].spacing(6);
        let len = nav.slider_len();
        if len > 1 {
            let position = nav.position().unwrap_or_else(|| {
                nav.targets()
                    .partition_point(|&n| (n as usize) < index)
                    .min(len - 1)
            });
            controls = controls.push(
                row![
                    slider(0..=(len - 1) as u32, position as u32, move |n| {
                        Message::Seek(nav.slider_frame(n as usize))
                    }),
                    text(if raw {
                        "← / → frame"
                    } else if nav.mode == FrameMode::Empty {
                        "← / → empty · Shift + ← / → frame"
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
