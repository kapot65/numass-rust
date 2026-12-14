use std::{fmt, mem::discriminant};

use iced::{
    Alignment::Center,
    Element, Fill,
    widget::{Column, Slider, button, checkbox, column, pick_list, row, slider, text, text_input},
};
use numass_processing::{
    postprocess::{MergeChannelRule, PostProcessStep},
    preprocess::PreprocessParams,
    process::{
        Algorithm, FIRSTPEAK_DEFAULT, HWResetParams, LIKHOVID_DEFAULT, LONGDIFF_DEFAULT,
        SkipOption, TRAPEZOID_DEFAULT,
    },
};

use super::{Message, Parameters};

#[derive(Clone, PartialEq)]
pub(super) struct Choice<T>(pub &'static str, pub T);

impl<T> fmt::Display for Choice<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

pub(super) fn select<T: Clone + PartialEq + 'static, const N: usize>(
    options: [Choice<T>; N],
    selected: impl Fn(&T) -> bool,
    placeholder: &'static str,
    change: impl Fn(T) -> Message + 'static,
) -> Element<'static, Message> {
    let current = options.iter().find(|item| selected(&item.1)).cloned();
    pick_list(options, current, move |item| change(item.1))
        .placeholder(placeholder)
        .width(Fill)
        .text_size(14)
        .into()
}

fn toggle(
    label: &'static str,
    checked: bool,
    change: fn(bool) -> Message,
) -> Element<'static, Message> {
    checkbox(checked)
        .label(label)
        .size(16)
        .text_size(14)
        .on_toggle(change)
        .into()
}

impl Parameters {
    pub(super) fn fields_view(&self) -> Element<'_, Message> {
        let field = |label, value: &str, change: fn(String) -> Message| {
            column![
                text(label).size(12),
                text_input("", value).on_input(change).size(14)
            ]
            .spacing(3)
            .width(Fill)
        };
        let histogram = row![
            field("Min", &self.min, Message::Min),
            field("Max", &self.max, Message::Max),
            field("Bins", &self.bins, Message::Bins),
        ]
        .spacing(5);
        let pre = &self.state.preprocess;
        let mut preprocessing = column![
            text("Preprocessing").size(16),
            select(
                [
                    Choice("Average", PreprocessParams::average()),
                    Choice("Trapezoid", PreprocessParams::trapezoid()),
                    Choice("FIR only", PreprocessParams::trapezoid_fir()),
                    Choice("None", PreprocessParams::empty()),
                ],
                |p| p.timestamps == pre.timestamps
                    && p.steps.iter().eq(self.steps.iter().map(|row| &row.step)),
                "Custom steps",
                Message::Preprocess
            ),
            toggle("Repair timestamps", pre.timestamps.repair, Message::Repair),
        ]
        .spacing(6);
        if pre.timestamps.repair {
            preprocessing = preprocessing.push(toggle(
                "Drop duplicates",
                pre.timestamps.drop_duplicates,
                Message::DropDuplicates,
            ));
        }
        let process = &self.state.process;
        column![
            column![text("Histogram").size(16), histogram].spacing(4),
            preprocessing.push(self.steps_view()),
            extraction(&process.algorithm).push(toggle(
                "Convert to keV",
                process.convert_to_kev,
                Message::Kev
            )),
            postprocessing(&self.state.post_process.steps),
        ]
        .width(Fill)
        .spacing(14)
        .into()
    }
}

fn number<T>(
    label: &'static str,
    value: T,
    max: T,
    change: impl Fn(T) -> Message + 'static,
) -> Element<'static, Message>
where
    T: Copy + From<u8> + PartialOrd + fmt::Display + 'static,
    Slider<'static, T, Message>: Into<Element<'static, Message>>,
{
    let control: Element<'static, Message> = slider(0.into()..=max, value, change).into();
    row![
        text(label).size(13).width(98),
        control,
        text(value.to_string())
            .size(13)
            .width(38)
            .align_x(iced::Alignment::End),
    ]
    .spacing(5)
    .align_y(Center)
    .into()
}

fn extraction(algorithm: &Algorithm) -> Column<'static, Message> {
    use Algorithm::*;
    let mut fields = column![
        text("Extraction").size(16),
        select(
            [
                Choice("Average", Average {}),
                Choice("Max", Max {}),
                Choice("Likhovid", LIKHOVID_DEFAULT),
                Choice("First peak", FIRSTPEAK_DEFAULT),
                Choice("Trapezoid", TRAPEZOID_DEFAULT),
                Choice("Long diff", LONGDIFF_DEFAULT),
            ],
            |a| discriminant(a) == discriminant(algorithm),
            "Algorithm",
            Message::Algorithm
        ),
    ]
    .spacing(6);
    match *algorithm {
        Max {} | Average {} => {}
        Likhovid { left, right } => {
            fields = fields
                .push(number("Left", left, 30, move |left| {
                    Message::Algorithm(Likhovid { left, right })
                }))
                .push(number("Right", right, 40, move |right| {
                    Message::Algorithm(Likhovid { left, right })
                }));
        }
        FirstPeak { threshold, left } => {
            fields = fields
                .push(number("Left", left, 30, move |left| {
                    Message::Algorithm(FirstPeak { threshold, left })
                }))
                .push(number("Threshold", threshold, 400, move |threshold| {
                    Message::Algorithm(FirstPeak { threshold, left })
                }));
        }
        Trapezoid {
            treshold,
            min_length,
            skip,
            reset_detection,
        } => {
            let set = move |treshold, min_length, skip, reset_detection| {
                Message::Algorithm(Trapezoid {
                    treshold,
                    min_length,
                    skip,
                    reset_detection,
                })
            };
            fields = fields
                .push(number("Threshold", treshold, 100, move |v| {
                    set(v, min_length, skip, reset_detection)
                }))
                .push(number("Min length", min_length, 100, move |v| {
                    set(treshold, v, skip, reset_detection)
                }))
                .push(select(
                    [
                        Choice("Keep all frames", None),
                        Choice("Skip bad frames", Some(SkipOption::Bad)),
                        Choice("Skip good frames", Some(SkipOption::Good)),
                    ],
                    |v| *v == skip,
                    "Frames",
                    move |v| set(treshold, min_length, v, reset_detection),
                ))
                .push(reset(reset_detection, move |v| {
                    set(treshold, min_length, skip, v)
                }));
        }
        LongDiff { reset_detection } => {
            fields = fields.push(reset(reset_detection, |reset_detection| {
                Message::Algorithm(LongDiff { reset_detection })
            }));
        }
    }
    fields
}

fn reset(
    params: HWResetParams,
    set: impl Fn(HWResetParams) -> Message + Copy + 'static,
) -> Column<'static, Message> {
    column![
        number("Reset window", params.window, 100, move |window| set(
            HWResetParams { window, ..params }
        )),
        number("Reset threshold", params.treshold, 2000, move |treshold| {
            set(HWResetParams { treshold, ..params })
        }),
        number("Reset size", params.size, 500, move |size| set(
            HWResetParams { size, ..params }
        )),
    ]
    .spacing(6)
}

fn postprocessing(steps: &[PostProcessStep]) -> Column<'static, Message> {
    use PostProcessStep::*;
    let mut fields = column![text("Postprocessing").size(16)].spacing(5);
    for (index, step) in steps.iter().enumerate() {
        let label = match step {
            GroupByTime { max_gap_ns } => format!("Group < {max_gap_ns} ns"),
            SuppressBelowAmplitude { threshold } => format!("Keep amplitude >= {threshold}"),
            MergeEvents { channel_rule } => format!("Merge: {channel_rule:?}"),
            DropChannels { channels } => format!("Drop channels {channels:?}"),
            _ => step.name().to_owned(),
        };
        fields = fields.push(
            row![
                text(label).size(13).width(Fill),
                button(text("Remove").size(12))
                    .padding([3, 6])
                    .on_press(Message::Remove(index)),
            ]
            .spacing(4)
            .align_y(Center),
        );
    }
    fields.push(select(
        [
            Choice("Drop bad blocks", DropBadBlocks {}),
            Choice("Group < 5000 ns", GroupByTime { max_gap_ns: 5000 }),
            Choice(
                "Keep amplitude >= 0",
                SuppressBelowAmplitude { threshold: 0.0 },
            ),
            Choice(
                "Merge all channels",
                MergeEvents {
                    channel_rule: MergeChannelRule::AllChannels,
                },
            ),
            Choice(
                "Merge legacy neighbors",
                MergeEvents {
                    channel_rule: MergeChannelRule::LegacyTopology,
                },
            ),
            Choice("Legacy split merge", LegacySplitMerge {}),
        ],
        |_| false,
        "+ Add step",
        Message::Append,
    ))
}
